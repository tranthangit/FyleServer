//! Hành động tự động sau mỗi lượt tải lên hoàn tất: chạy một chương trình và gọi webhook.
//!
//! * Chương trình được chạy trực tiếp, không qua `cmd.exe`. Thông tin về tệp chỉ được
//!   truyền qua biến môi trường `FYLE_*`, không bao giờ được ghép vào dòng lệnh, nên tên
//!   tệp do máy khách đặt không thể chèn thêm lệnh.
//! * Webhook là một yêu cầu `POST` mang JSON, gửi bằng WinHTTP của Windows (dùng kho
//!   chứng chỉ và cấu hình proxy của hệ thống).
//!
//! Mọi hàm ở đây đều chặn: gọi từ `spawn_blocking`.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use fyle_shared::HookOutcome;
use serde::Serialize;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Độ dài tối đa của dòng lệnh và của địa chỉ webhook trong cấu hình.
pub const MAX_HOOK_TEXT: usize = 1000;

/// Một lượt tải lên vừa hoàn tất.
#[derive(Clone, Debug, Serialize)]
pub struct UploadEvent {
    pub event: &'static str,
    /// Đường dẫn Windows của tệp trên máy chủ.
    pub file: String,
    /// Đường dẫn máy khách nhìn thấy.
    pub path: String,
    pub username: String,
    pub client: String,
    pub protocol: String,
    pub bytes: u64,
    pub finished_at_ms: i64,
}

impl UploadEvent {
    /// Sự kiện mẫu cho nút "Chạy thử".
    pub fn sample(now_ms: i64) -> Self {
        Self {
            event: "upload_completed",
            file: r"C:\FyleServer\thu-nghiem.txt".to_string(),
            path: "/thu-nghiem.txt".to_string(),
            username: "thu-nghiem".to_string(),
            client: "127.0.0.1:50000".to_string(),
            protocol: "sftp".to_string(),
            bytes: 1024,
            finished_at_ms: now_ms,
        }
    }
}

fn outcome(ok: bool, detail: impl Into<String>) -> HookOutcome {
    HookOutcome {
        ok,
        detail: detail.into(),
    }
}

/// Tách dòng lệnh thành chương trình và các tham số. Phần trong dấu nháy kép giữ nguyên
/// khoảng trắng; dấu `\` không có nghĩa đặc biệt vì nó là dấu phân cách đường dẫn Windows.
pub fn split_command(line: &str) -> Result<Vec<String>, &'static str> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut started) = (false, false);
    for ch in line.trim().chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                if started {
                    parts.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ch => {
                current.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return Err("The command has an unclosed quotation mark");
    }
    if started {
        parts.push(current);
    }
    if parts.is_empty() || parts[0].is_empty() {
        return Err("The command is empty");
    }
    Ok(parts)
}

/// Chạy chương trình đã cấu hình cho một lượt tải lên và đợi nó kết thúc.
pub fn run_command(line: &str, event: &UploadEvent, timeout: Duration) -> HookOutcome {
    let parts = match split_command(line) {
        Ok(parts) => parts,
        Err(message) => return outcome(false, message),
    };
    let mut command = Command::new(&parts[0]);
    command
        .args(&parts[1..])
        .env("FYLE_EVENT", event.event)
        .env("FYLE_FILE", &event.file)
        .env("FYLE_PATH", &event.path)
        .env("FYLE_USERNAME", &event.username)
        .env("FYLE_CLIENT", &event.client)
        .env("FYLE_PROTOCOL", &event.protocol)
        .env("FYLE_BYTES", event.bytes.to_string())
        .env("FYLE_FINISHED_AT_MS", event.finished_at_ms.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    if let Some(folder) = Path::new(&event.file).parent().filter(|dir| dir.is_dir()) {
        command.current_dir(folder);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return outcome(false, format!("Could not start `{}`: {error}", parts[0])),
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return outcome(true, "Exit code 0"),
            Ok(Some(status)) => {
                let code = status
                    .code()
                    .map_or("?".to_string(), |code| code.to_string());
                return outcome(false, format!("Exit code {code}"));
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return outcome(
                    false,
                    format!(
                        "Stopped after running for more than {} seconds",
                        timeout.as_secs()
                    ),
                );
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                return outcome(false, format!("Could not wait for the program: {error}"))
            }
        }
    }
}

/// Các phần của một địa chỉ webhook.
#[derive(Debug, PartialEq, Eq)]
pub struct WebhookUrl {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Đường dẫn kèm chuỗi truy vấn, luôn bắt đầu bằng `/`.
    pub target: String,
}

/// Đọc địa chỉ `http://` hoặc `https://`. Không nhận tên đăng nhập trong địa chỉ.
pub fn parse_webhook_url(url: &str) -> Result<WebhookUrl, &'static str> {
    let url = url.trim();
    let (secure, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (false, rest)
    } else {
        return Err("The webhook address must start with http:// or https://");
    };
    let (authority, target) = match rest.find(['/', '?']) {
        Some(index) if rest[index..].starts_with('/') => {
            (&rest[..index], rest[index..].to_string())
        }
        Some(index) => (&rest[..index], format!("/{}", &rest[index..])),
        None => (rest, "/".to_string()),
    };
    if authority.contains('@') || authority.chars().any(char::is_whitespace) {
        return Err("The webhook address must not contain a user name or spaces");
    }
    let default_port = if secure { 443 } else { 80 };
    // Địa chỉ IPv6 nằm trong ngoặc vuông: `[::1]:8080`.
    let (host, port) = match authority
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
    {
        Some((host, "")) => (host, default_port),
        Some((host, port)) => match port.strip_prefix(':').and_then(|port| port.parse().ok()) {
            Some(port) => (host, port),
            None => return Err("The webhook address has an invalid port"),
        },
        None => match authority.rsplit_once(':') {
            Some((host, port)) => match port.parse() {
                Ok(port) => (host, port),
                Err(_) => return Err("The webhook address has an invalid port"),
            },
            None => (authority, default_port),
        },
    };
    if host.is_empty() || port == 0 {
        return Err("The webhook address has no host name");
    }
    Ok(WebhookUrl {
        secure,
        host: host.to_string(),
        port,
        target,
    })
}

/// Handle WinHTTP tự đóng khi ra khỏi phạm vi.
struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: handle do WinHTTP cấp và chỉ được đóng một lần ở đây.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// Gửi sự kiện tới webhook bằng `POST` với thân JSON. Thành công khi máy chủ trả mã 2xx.
pub fn post_webhook(url: &str, event: &UploadEvent, timeout: Duration) -> HookOutcome {
    let parsed = match parse_webhook_url(url) {
        Ok(parsed) => parsed,
        Err(message) => return outcome(false, message),
    };
    let body = match serde_json::to_vec(event) {
        Ok(body) => body,
        Err(error) => return outcome(false, error.to_string()),
    };
    match send(&parsed, &body, timeout) {
        Ok(status @ 200..=299) => outcome(true, format!("HTTP {status}")),
        Ok(status) => outcome(false, format!("HTTP {status}")),
        Err(error) => outcome(
            false,
            format!("Could not reach the webhook: {}", error.message()),
        ),
    }
}

fn send(url: &WebhookUrl, body: &[u8], timeout: Duration) -> windows::core::Result<u32> {
    let failed = || windows::core::Error::from_thread();
    let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let (host, target) = (HSTRING::from(&url.host), HSTRING::from(&url.target));
    let headers: Vec<u16> = "Content-Type: application/json\r\n"
        .encode_utf16()
        .collect();
    let flags = WINHTTP_OPEN_REQUEST_FLAGS(if url.secure { WINHTTP_FLAG_SECURE.0 } else { 0 });
    // SAFETY: mọi con trỏ truyền vào đều trỏ tới dữ liệu còn sống tới hết lời gọi; các
    // handle được đóng bởi `Handle` kể cả khi có lỗi giữa chừng.
    unsafe {
        let session = Handle(WinHttpOpen(
            w!("FyleServer"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(failed());
        }
        WinHttpSetTimeouts(session.0, millis, millis, millis, millis)?;
        let connection = Handle(WinHttpConnect(session.0, &host, url.port, 0));
        if connection.0.is_null() {
            return Err(failed());
        }
        let request = Handle(WinHttpOpenRequest(
            connection.0,
            w!("POST"),
            &target,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            return Err(failed());
        }
        let length = u32::try_from(body.len()).unwrap_or(u32::MAX);
        WinHttpSendRequest(
            request.0,
            Some(&headers),
            Some(body.as_ptr().cast()),
            length,
            length,
            0,
        )?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let mut status = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )?;
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn commands_are_split_like_a_windows_command_line() {
        let parts = split_command(
            r#"  powershell.exe -NoProfile -File "C:\Kịch bản\sau khi tải.ps1" -Mode  full "#,
        );
        assert_eq!(
            parts.unwrap(),
            [
                "powershell.exe",
                "-NoProfile",
                "-File",
                r"C:\Kịch bản\sau khi tải.ps1",
                "-Mode",
                "full"
            ]
        );
        assert_eq!(
            split_command(r#""C:\Program Files\tool.exe""#).unwrap(),
            [r"C:\Program Files\tool.exe"]
        );
        assert_eq!(split_command(r#"a "" b"#).unwrap(), ["a", "", "b"]);
        assert!(split_command("   ").is_err());
        assert!(split_command(r#"tool.exe "chưa đóng"#).is_err());
    }

    #[test]
    fn the_program_receives_the_event_through_environment_variables_only() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ghi lại.ps1");
        let output = dir.path().join("kết quả.txt");
        // Tên tệp chứa ký tự mà cmd.exe sẽ hiểu là lệnh nếu bị ghép vào dòng lệnh.
        let hostile = r"C:\Chia sẻ\a & echo HACKED > hacked.txt & %PATH% (1).txt";
        std::fs::write(
            &script,
            format!(
                "\u{feff}Set-Content -LiteralPath '{}' -Encoding UTF8 -Value \"$env:FYLE_EVENT|$env:FYLE_FILE|$env:FYLE_PATH|$env:FYLE_USERNAME|$env:FYLE_BYTES\"\n",
                output.display()
            ),
        )
        .unwrap();
        let event = UploadEvent {
            file: hostile.to_string(),
            path: "/a & b.txt".to_string(),
            username: "ketoan".to_string(),
            bytes: 42,
            ..UploadEvent::sample(1)
        };
        let line = format!(
            r#"powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{}""#,
            script.display()
        );
        let result = run_command(&line, &event, Duration::from_secs(60));
        assert!(result.ok, "{result:?}");
        let written = std::fs::read_to_string(&output).unwrap();
        assert_eq!(
            written.trim_start_matches('\u{feff}').trim(),
            format!("upload_completed|{hostile}|/a & b.txt|ketoan|42")
        );
        assert!(!dir.path().join("hacked.txt").exists());

        // Mã thoát khác 0, chương trình không tồn tại và chạy quá lâu đều được báo rõ.
        let failed = run_command("cmd.exe /C exit 7", &event, Duration::from_secs(30));
        assert_eq!((failed.ok, failed.detail.as_str()), (false, "Exit code 7"));
        let missing = run_command(r"C:\khong-co\tool.exe", &event, Duration::from_secs(5));
        assert!(
            !missing.ok && missing.detail.contains("Could not start"),
            "{missing:?}"
        );
        let slow = run_command(
            "powershell.exe -NoProfile -Command Start-Sleep 30",
            &event,
            Duration::from_secs(1),
        );
        assert!(
            !slow.ok && slow.detail.contains("more than 1 seconds"),
            "{slow:?}"
        );
    }

    #[test]
    fn webhook_addresses_are_parsed_strictly() {
        let url = |secure, host: &str, port, target: &str| WebhookUrl {
            secure,
            host: host.to_string(),
            port,
            target: target.to_string(),
        };
        assert_eq!(
            parse_webhook_url("http://192.168.1.5:8080/hook?x=1"),
            Ok(url(false, "192.168.1.5", 8080, "/hook?x=1"))
        );
        assert_eq!(
            parse_webhook_url(" https://example.com "),
            Ok(url(true, "example.com", 443, "/"))
        );
        assert_eq!(
            parse_webhook_url("http://may-chu?token=a"),
            Ok(url(false, "may-chu", 80, "/?token=a"))
        );
        assert_eq!(
            parse_webhook_url("http://[::1]:9000/a"),
            Ok(url(false, "::1", 9000, "/a"))
        );
        assert_eq!(
            parse_webhook_url("https://[fd00::1]/"),
            Ok(url(true, "fd00::1", 443, "/"))
        );
        for bad in [
            "",
            "ftp://a/",
            "example.com/hook",
            "http://",
            "http://:80/",
            "http://a:b/",
            "http://user:pw@a/",
            "http://a:0/",
            "http://[::1]x/",
        ] {
            assert!(parse_webhook_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_webhook_receives_a_json_post() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            // Lượt đầu trả 204, lượt sau trả 500.
            for reply in ["HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let read = stream.read(&mut chunk).unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        continue;
                    };
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|value| value.trim().parse().unwrap()))
                        .unwrap_or(0);
                    if body.len() >= length || read == 0 {
                        break;
                    }
                }
                stream.write_all(reply.as_bytes()).unwrap();
                seen.push(String::from_utf8(request).unwrap());
            }
            seen
        });
        let event = UploadEvent {
            file: r"D:\Chia sẻ\Báo cáo quý 3.txt".to_string(),
            path: "/Báo cáo quý 3.txt".to_string(),
            ..UploadEvent::sample(1_796_000_000_000)
        };
        let address = format!("http://127.0.0.1:{port}/hooks/upload?source=fyle");
        let ok = post_webhook(&address, &event, Duration::from_secs(10));
        assert_eq!((ok.ok, ok.detail.as_str()), (true, "HTTP 204"));
        let failed = post_webhook(&address, &event, Duration::from_secs(10));
        assert_eq!((failed.ok, failed.detail.as_str()), (false, "HTTP 500"));
        let seen = server.join().unwrap();
        let (head, body) = seen[0].split_once("\r\n\r\n").unwrap();
        assert!(
            head.starts_with("POST /hooks/upload?source=fyle HTTP/1.1"),
            "{head}"
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: application/json"),
            "{head}"
        );
        let json: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(json["event"], "upload_completed");
        assert_eq!(json["file"], r"D:\Chia sẻ\Báo cáo quý 3.txt");
        assert_eq!(json["path"], "/Báo cáo quý 3.txt");
        assert_eq!(json["bytes"], 1024);
        assert_eq!(json["finished_at_ms"], 1_796_000_000_000i64);

        // Không có gì lắng nghe ở cổng này: báo lỗi kết nối thay vì treo.
        drop(seen);
        let closed = post_webhook(
            &format!("http://127.0.0.1:{port}/"),
            &event,
            Duration::from_secs(5),
        );
        assert!(
            !closed.ok && closed.detail.starts_with("Could not reach the webhook"),
            "{closed:?}"
        );
        assert!(!post_webhook("ftp://a/", &event, Duration::from_secs(1)).ok);
    }
}
