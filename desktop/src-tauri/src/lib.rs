//! Phần Rust của ứng dụng desktop FyleServer.
//!
//! Desktop không giữ trạng thái nghiệp vụ nào: nó nối tới service qua Named Pipe,
//! chuyển tiếp yêu cầu của giao diện và đẩy sự kiện của service vào webview. Đóng
//! cửa sổ chỉ đóng kết nối điều khiển; máy chủ SFTP và các phiên truyền vẫn chạy
//! trong service.

mod elevation;
mod lang;
mod notify;
mod tray;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fyle_shared::client::{ClientError, IpcClient};
use fyle_shared::{CallerInfo, IpcError, Request, Response, SERVICE_EXE_NAME, SERVICE_NAME};
use parking_lot::RwLock;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use windows_service::service::{ServiceAccess, ServiceState};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use lang::tr;

const EVENT_CONNECTION: &str = "fyle://connection";
const EVENT_SERVICE: &str = "fyle://event";
const RECONNECT_DELAY: Duration = Duration::from_millis(1500);

/// Tình trạng kết nối tới service, đủ chi tiết để giao diện phân biệt các trường hợp.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConnectionInfo {
    /// `connected`, `not_installed`, `stopped`, `starting`, `access_denied`,
    /// `incompatible`, `untrusted` hoặc `unreachable`.
    pub state: &'static str,
    pub message: Option<String>,
    pub caller: Option<CallerInfo>,
    pub server_version: Option<String>,
    /// Ứng dụng desktop đang chạy với quyền quản trị đã nâng.
    pub elevated: bool,
    pub pipe: String,
}

pub struct Link {
    client: RwLock<Option<Arc<IpcClient>>>,
    info: RwLock<ConnectionInfo>,
}

impl Link {
    fn new() -> Self {
        Self {
            client: RwLock::new(None),
            info: RwLock::new(ConnectionInfo {
                state: "unreachable",
                message: None,
                caller: None,
                server_version: None,
                elevated: elevation::is_elevated(),
                pipe: fyle_shared::pipe_name(),
            }),
        }
    }

    fn client(&self) -> Option<Arc<IpcClient>> {
        self.client.read().clone()
    }

    fn update(&self, app: &AppHandle, info: ConnectionInfo) {
        let changed = {
            let mut current = self.info.write();
            let changed = *current != info;
            *current = info.clone();
            changed
        };
        if changed {
            let _ = app.emit(EVENT_CONNECTION, info);
        }
    }
}

/// Trạng thái cài đặt của Windows Service, hỏi Service Control Manager.
fn service_state() -> &'static str {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
    else {
        return "unreachable";
    };
    match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
        Ok(service) => match service.query_status().map(|status| status.current_state) {
            Ok(ServiceState::StartPending) => "starting",
            // Service báo đang chạy nhưng chưa mở kênh điều khiển: vẫn đang khởi động.
            Ok(ServiceState::Running) => "starting",
            Ok(_) => "stopped",
            Err(_) => "unreachable",
        },
        Err(_) => "not_installed",
    }
}

async fn link_loop(app: AppHandle, link: Arc<Link>) {
    let pipe = fyle_shared::pipe_name();
    let base = |state: &'static str, message: Option<String>| ConnectionInfo {
        state,
        message,
        caller: None,
        server_version: None,
        elevated: elevation::is_elevated(),
        pipe: pipe.clone(),
    };
    loop {
        match IpcClient::connect(&pipe, "fyleserver-desktop").await {
            Ok((client, mut events)) => {
                let hello = client.hello().clone();
                *link.client.write() = Some(client);
                link.update(
                    &app,
                    ConnectionInfo {
                        caller: Some(hello.caller),
                        server_version: Some(hello.server_version),
                        ..base("connected", None)
                    },
                );
                while let Some((seq, event)) = events.recv().await {
                    let _ = app.emit(
                        EVENT_SERVICE,
                        serde_json::json!({ "seq": seq, "event": event }),
                    );
                }
                *link.client.write() = None;
                link.update(&app, base(service_state(), None));
            }
            Err(error) => {
                let info = match &error {
                    ClientError::NotRunning => base(service_state(), None),
                    ClientError::AccessDenied => base("access_denied", Some(error.to_string())),
                    ClientError::Incompatible { .. } => {
                        base("incompatible", Some(error.to_string()))
                    }
                    // Service đời khác từ chối ngay ở bước bắt tay.
                    ClientError::Api(api)
                        if api.code == fyle_shared::codes::UNSUPPORTED_VERSION =>
                    {
                        base("incompatible", Some(api.message.clone()))
                    }
                    ClientError::UntrustedServer => base("untrusted", Some(error.to_string())),
                    other => base("unreachable", Some(other.to_string())),
                };
                link.update(&app, info);
            }
        }
        tokio::time::sleep(RECONNECT_DELAY).await;
    }
}

#[tauri::command]
fn connection_state(link: State<'_, Arc<Link>>) -> ConnectionInfo {
    link.info.read().clone()
}

/// Chuyển một yêu cầu theo hợp đồng IPC tới service và trả nguyên phản hồi.
#[tauri::command]
async fn ipc(link: State<'_, Arc<Link>>, request: serde_json::Value) -> Result<Response, IpcError> {
    let request: Request = serde_json::from_value(request)
        .map_err(|err| IpcError::new(fyle_shared::codes::INVALID_REQUEST, err.to_string()))?;
    let client = link
        .client()
        .ok_or_else(|| IpcError::new("not_connected", "The FyleServer service is not connected"))?;
    match client.request(request).await {
        Ok(response) => Ok(response),
        Err(ClientError::Api(error)) => Err(error),
        Err(other) => Err(IpcError::new("not_connected", other.to_string())),
    }
}

/// Tệp thực thi của service: nằm cạnh ứng dụng khi đã cài, hoặc trong `target`
/// khi phát triển.
fn service_executable() -> Result<PathBuf, String> {
    if let Some(custom) = std::env::var_os("FYLESERVER_SERVICE_EXE") {
        return Ok(PathBuf::from(custom));
    }
    let current = std::env::current_exe().map_err(|err| err.to_string())?;
    let sibling = current.with_file_name(SERVICE_EXE_NAME);
    if sibling.exists() {
        Ok(sibling)
    } else {
        Err(if lang::english() {
            format!("{SERVICE_EXE_NAME} was not found next to the app")
        } else {
            format!("Không tìm thấy {SERVICE_EXE_NAME} cạnh ứng dụng")
        })
    }
}

/// Thao tác cần quyền quản trị trên chính máy này. Windows hiện hộp thoại UAC nếu
/// ứng dụng chưa được nâng quyền.
#[tauri::command]
async fn service_action(action: String) -> Result<(), String> {
    let arguments: &[&str] = match action.as_str() {
        "install" => &["install"],
        "start" => &["start"],
        "firewall_allow" => &["firewall", "allow"],
        "firewall_allow_any" => &["firewall", "allow", "--scope", "any"],
        "firewall_remove" => &["firewall", "remove"],
        _ => return Err(format!("Thao tác không hợp lệ: {action}")),
    };
    let executable = service_executable()?;
    let arguments: Vec<String> = arguments.iter().map(|part| part.to_string()).collect();
    tauri::async_runtime::spawn_blocking(move || elevation::run_elevated(&executable, &arguments))
        .await
        .map_err(|err| err.to_string())?
}

#[derive(Serialize)]
struct FirewallInfo {
    rule_present: bool,
    /// `none`, `lan` hoặc `any`.
    scope: String,
    /// Các mạng đang kết nối: `[{ name, category }]`.
    networks: serde_json::Value,
    /// Tên các mạng mà quy tắc hiện tại không áp dụng.
    blocked_networks: serde_json::Value,
}

#[tauri::command]
async fn firewall_status() -> Result<FirewallInfo, String> {
    let executable = service_executable()?;
    tauri::async_runtime::spawn_blocking(move || {
        let output = elevation::run_hidden(&executable, &["firewall", "status"])?;
        let value: serde_json::Value =
            serde_json::from_slice(&output).map_err(|err| err.to_string())?;
        let list = |key: &str| {
            value
                .get(key)
                .filter(|found| found.is_array())
                .cloned()
                .unwrap_or_else(|| serde_json::json!([]))
        };
        Ok(FirewallInfo {
            rule_present: value["rule_present"].as_bool().unwrap_or(false),
            scope: value["scope"].as_str().unwrap_or("none").to_string(),
            networks: list("networks"),
            blocked_networks: list("blocked_networks"),
        })
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Hỏi router địa chỉ WAN và tình trạng cổng chuyển tiếp của cổng SFTP (UPnP).
#[tauri::command]
async fn internet_status(port: u16) -> Result<serde_json::Value, String> {
    let executable = service_executable()?;
    tauri::async_runtime::spawn_blocking(move || {
        let port = port.to_string();
        let output = elevation::run_hidden(&executable, &["internet", "status", "--port", &port])?;
        serde_json::from_slice(&output).map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Mở hoặc đóng cổng chuyển tiếp trên router (UPnP). Không cần quyền quản trị.
#[tauri::command]
async fn internet_action(action: String, port: u16) -> Result<(), String> {
    let verb = match action.as_str() {
        "open" => "open",
        "close" => "close",
        _ => return Err(format!("Thao tác không hợp lệ: {action}")),
    };
    let executable = service_executable()?;
    tauri::async_runtime::spawn_blocking(move || {
        let port = port.to_string();
        elevation::run_hidden(&executable, &["internet", verb, "--port", &port]).map(|_| ())
    })
    .await
    .map_err(|err| err.to_string())?
}

/// Mở lại ứng dụng với quyền quản trị rồi thoát bản hiện tại.
#[tauri::command]
fn relaunch_as_admin(app: AppHandle) -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|err| err.to_string())?;
    elevation::launch_elevated(&executable)?;
    app.exit(0);
    Ok(())
}

/// Mở một thư mục trong File Explorer.
#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    if !path.is_dir() {
        return Err(tr(
            "Thư mục không tồn tại hoặc ứng dụng không có quyền xem",
            "The folder does not exist or the app is not allowed to view it",
        )
        .to_string());
    }
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map(drop)
        .map_err(|err| err.to_string())
}

/// Kích thước tối đa của một tệp văn bản mà giao diện được đọc (bản sao lưu, khóa công khai).
const MAX_TEXT_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Ghi một tệp văn bản tại nơi người dùng vừa chọn trong hộp thoại lưu tệp.
#[tauri::command(async)]
fn save_text_file(path: String, contents: String) -> Result<(), String> {
    std::fs::write(&path, contents).map_err(|err| err.to_string())
}

/// Giải mã nội dung một tệp văn bản: UTF-8 (có hoặc không có BOM) hoặc UTF-16 có BOM.
fn decode_text(bytes: &[u8]) -> Option<String> {
    let utf16 = |bytes: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| read([pair[0], pair[1]]))
            .collect();
        String::from_utf16(&units).ok()
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8(rest.to_vec()).ok(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8(bytes.to_vec()).ok(),
    }
}

/// Đọc một tệp văn bản người dùng vừa chọn trong hộp thoại mở tệp.
#[tauri::command(async)]
fn read_text_file(path: String) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err(tr("Đây không phải một tệp", "This is not a file").to_string());
    }
    if meta.len() > MAX_TEXT_FILE_BYTES {
        return Err(tr("Tệp quá lớn", "The file is too large").to_string());
    }
    let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
    decode_text(&bytes)
        .ok_or_else(|| tr("Tệp không phải văn bản", "The file is not text").to_string())
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let link = Arc::new(Link::new());
            app.manage(link.clone());
            tauri::async_runtime::spawn(link_loop(app.handle().clone(), link));
            tray::install(app.handle())?;
            Ok(())
        })
        .on_window_event(|window, event| {
            // Tùy chọn "thu về khay": đóng cửa sổ chỉ ẩn nó; thoát hẳn từ menu của khay.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let to_tray = window
                    .try_state::<tray::Tray>()
                    .is_some_and(|tray| tray.closes_to_tray());
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            connection_state,
            ipc,
            service_action,
            firewall_status,
            internet_status,
            internet_action,
            relaunch_as_admin,
            open_folder,
            save_text_file,
            read_text_file,
            notify::notify,
            tray::set_tray_state
        ])
        .run(tauri::generate_context!())
        .expect("không khởi chạy được FyleServer");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_files_are_decoded_from_utf8_and_utf16() {
        let text = "ssh-ed25519 AAAA máy-trạm";
        assert_eq!(decode_text(text.as_bytes()).as_deref(), Some(text));
        let with_bom = [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat();
        assert_eq!(decode_text(&with_bom).as_deref(), Some(text));
        let utf16 = |order: fn(u16) -> [u8; 2], bom: [u8; 2]| {
            let mut bytes = bom.to_vec();
            bytes.extend(text.encode_utf16().flat_map(order));
            bytes
        };
        assert_eq!(
            decode_text(&utf16(u16::to_le_bytes, [0xFF, 0xFE])).as_deref(),
            Some(text)
        );
        assert_eq!(
            decode_text(&utf16(u16::to_be_bytes, [0xFE, 0xFF])).as_deref(),
            Some(text)
        );
        assert_eq!(decode_text(&[0xC3, 0x28]), None);
    }
}
