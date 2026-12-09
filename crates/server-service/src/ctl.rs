//! Công cụ dòng lệnh quản trị: gửi yêu cầu tới service qua cùng kênh Named Pipe
//! mà desktop sử dụng và in kết quả dạng JSON.

use std::io::BufRead;

use anyhow::{anyhow, bail, Context};
use clap::{Args, Subcommand};
use fyle_core::registry::now_ms;
use fyle_shared::client::{ClientError, IpcClient};
use fyle_shared::{Access, AccountView, FtpMode, MountSpec, Request, Response, Settings, StopMode};

#[derive(Subcommand, Debug)]
pub enum CtlCommand {
    /// Trạng thái service và listener.
    Status,
    /// Toàn bộ trạng thái: cấu hình, tài khoản, thư mục, phiên và tệp đang truyền.
    Snapshot,
    /// Bật máy chủ SFTP.
    Start,
    /// Dừng máy chủ SFTP. Mặc định đợi các tệp đang truyền hoàn tất.
    Stop {
        /// Ngắt mọi phiên ngay lập tức.
        #[arg(long)]
        now: bool,
    },
    /// Tạo tài khoản SFTP.
    AddAccount(AddAccount),
    /// Bật/tắt tài khoản, đổi quyền hoặc đổi thư mục.
    SetAccount(SetAccount),
    /// Đặt lại mật khẩu.
    Passwd(Passwd),
    /// Tạo tài khoản khách: tên và mật khẩu ngẫu nhiên, tự hết hạn. Mật khẩu chỉ được in
    /// ra ở đây một lần.
    AddGuest {
        /// Thư mục Windows mà tài khoản thấy dưới dạng `/`.
        #[arg(long)]
        folder: String,
        /// `ro` (chỉ đọc) hoặc `rw` (đọc/ghi).
        #[arg(long, default_value = "ro")]
        access: String,
        /// Thời hạn, ví dụ `90s`, `30m`, `12h`, `7d`.
        #[arg(long, default_value = "1d")]
        expires_in: String,
    },
    /// Thêm một thư mục bổ sung cho tài khoản; máy khách thấy nó tại `/<name>`.
    AddMount {
        username: String,
        /// Tên thư mục mà máy khách nhìn thấy.
        #[arg(long)]
        name: String,
        /// Thư mục Windows được chia sẻ.
        #[arg(long)]
        folder: String,
        /// `ro` (chỉ đọc) hoặc `rw` (đọc/ghi).
        #[arg(long, default_value = "ro")]
        access: String,
    },
    /// Gỡ một thư mục bổ sung khỏi tài khoản theo tên mà máy khách nhìn thấy.
    DelMount { username: String, name: String },
    /// Xóa tài khoản.
    DelAccount { username: String },
    /// Sao lưu cài đặt, thư mục và tài khoản (kèm băm mật khẩu) ra một tệp JSON.
    Backup {
        /// Tệp sẽ được ghi; bị ghi đè nếu đã có.
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Thay toàn bộ tài khoản, thư mục và cài đặt bằng nội dung một tệp sao lưu.
    Restore {
        #[arg(long)]
        file: std::path::PathBuf,
    },
    /// Thay chứng chỉ TLS của FTPS bằng chứng chỉ và khóa riêng dạng PEM (ví dụ do CA cấp).
    ImportCert {
        /// Tệp chứng chỉ, kèm chuỗi trung gian nếu có.
        #[arg(long)]
        cert: std::path::PathBuf,
        /// Tệp khóa riêng không có mật khẩu.
        #[arg(long)]
        key: std::path::PathBuf,
    },
    /// Bỏ chứng chỉ hiện tại của FTPS và tạo một chứng chỉ tự ký mới.
    ResetCert,
    /// Lưu lượng theo ngày và theo tài khoản.
    Traffic {
        /// Số ngày gần nhất, tính cả hôm nay.
        #[arg(long, default_value_t = 14)]
        days: u32,
    },
    /// Cho phép một khóa SSH công khai đăng nhập SFTP bằng tài khoản.
    AddKey {
        username: String,
        /// Dòng khóa công khai, ví dụ nội dung của `id_ed25519.pub`.
        #[arg(long, conflicts_with = "file")]
        key: Option<String>,
        /// Tệp khóa công khai (`.pub` của OpenSSH hoặc tệp PuTTYgen lưu ra).
        #[arg(long)]
        file: Option<std::path::PathBuf>,
    },
    /// Gỡ một khóa SSH khỏi tài khoản, theo fingerprint `SHA256:…` hoặc số thứ tự của khóa.
    DelKey {
        username: String,
        key: String,
        /// Ngắt các phiên đang mở của tài khoản.
        #[arg(long)]
        disconnect: bool,
    },
    /// Thay đổi cấu hình máy chủ. Chỉ các tham số được chỉ định mới đổi.
    Settings(SettingsArgs),
    /// Liệt kê địa chỉ mạng có thể bind.
    Interfaces,
    /// Kiểm tra quyền của service trên một thư mục.
    CheckFolder { path: String },
    /// Lịch sử truyền gần nhất.
    History {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        /// Lọc theo tên tệp, tài khoản hoặc địa chỉ máy khách.
        #[arg(long)]
        query: Option<String>,
    },
    /// Ngắt một phiên đang kết nối.
    Kick { session: u64 },
    /// Mở khóa một địa chỉ đang bị khóa tạm do đăng nhập sai.
    Unblock { address: String },
    /// Theo dõi sự kiện service phát ra (Ctrl+C để thoát).
    Watch,
    /// Gửi một yêu cầu JSON thô theo hợp đồng IPC.
    Raw { json: String },
}

#[derive(Args, Debug)]
pub struct AddAccount {
    pub username: String,
    /// Thư mục Windows mà tài khoản thấy dưới dạng `/`.
    #[arg(long)]
    pub folder: String,
    /// `ro` (chỉ đọc) hoặc `rw` (đọc/ghi).
    #[arg(long, default_value = "ro")]
    pub access: String,
    /// Mật khẩu. Nếu bỏ trống, đọc một dòng từ stdin để mật khẩu không nằm trong lịch sử lệnh.
    #[arg(long)]
    pub password: Option<String>,
}

#[derive(Args, Debug)]
pub struct SetAccount {
    pub username: String,
    #[arg(long, conflicts_with = "disable")]
    pub enable: bool,
    #[arg(long)]
    pub disable: bool,
    #[arg(long)]
    pub access: Option<String>,
    #[arg(long)]
    pub folder: Option<String>,
    /// Hạn dùng tính từ bây giờ, ví dụ `90s`, `30m`, `12h`, `7d`; `never` để bỏ hạn dùng.
    #[arg(long)]
    pub expires_in: Option<String>,
    /// Địa chỉ hoặc dải CIDR được phép đăng nhập, ngăn cách bằng dấu phẩy; `any` để cho
    /// phép mọi địa chỉ.
    #[arg(long)]
    pub allow_ip: Option<String>,
    /// Tốc độ tải lên tối đa, KB/giây; 0 để bỏ giới hạn.
    #[arg(long)]
    pub max_upload: Option<u64>,
    /// Tốc độ tải xuống tối đa, KB/giây; 0 để bỏ giới hạn.
    #[arg(long)]
    pub max_download: Option<u64>,
    /// Hạn mức dung lượng của thư mục, MB; 0 để bỏ hạn mức.
    #[arg(long)]
    pub quota: Option<u64>,
}

/// Danh sách thư mục bổ sung hiện có của một tài khoản, ở dạng gửi lại được cho service.
fn mount_specs(account: &AccountView) -> Vec<MountSpec> {
    account
        .mounts
        .iter()
        .map(|mount| MountSpec {
            name: mount.name.clone(),
            folder_path: mount.folder_path.clone(),
            access: mount.access,
        })
        .collect()
}

fn mounts_request(id: i64, mounts: Vec<MountSpec>) -> Request {
    Request::UpdateAccount {
        id,
        enabled: None,
        access: None,
        folder_path: None,
        limits: None,
        mounts: Some(mounts),
    }
}

/// Đọc khoảng thời gian dạng `90s`, `30m`, `12h`, `7d` thành mili giây.
fn parse_span(text: &str) -> anyhow::Result<i64> {
    let text = text.trim();
    let split = text.len().saturating_sub(1);
    let (number, unit) = (text.get(..split), text.get(split..));
    let seconds = match (number.and_then(|number| number.parse::<i64>().ok()), unit) {
        (Some(count), Some("s")) if count > 0 => count,
        (Some(count), Some("m")) if count > 0 => count * 60,
        (Some(count), Some("h")) if count > 0 => count * 3600,
        (Some(count), Some("d")) if count > 0 => count * 86_400,
        _ => bail!("khoảng thời gian cần dạng <số><s|m|h|d>, ví dụ 90s, 30m, 12h, 7d"),
    };
    Ok(seconds * 1000)
}

#[derive(Args, Debug)]
pub struct Passwd {
    pub username: String,
    #[arg(long)]
    pub password: Option<String>,
    /// Ngắt các phiên đang mở của tài khoản.
    #[arg(long)]
    pub disconnect: bool,
}

#[derive(Args, Debug)]
pub struct SettingsArgs {
    #[arg(long)]
    pub listen: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
    #[arg(long)]
    pub start_with_windows: Option<bool>,
    #[arg(long)]
    pub max_connections: Option<u32>,
    #[arg(long)]
    pub idle_timeout: Option<u32>,
    #[arg(long)]
    pub login_max_failures: Option<u32>,
    #[arg(long)]
    pub login_lockout: Option<u32>,
    /// Máy chủ FTP: `off`, `ftps` (bắt buộc TLS) hoặc `ftp` (nhận cả kết nối không mã hóa).
    #[arg(long)]
    pub ftp: Option<String>,
    #[arg(long)]
    pub ftp_port: Option<u16>,
    /// Dải cổng thụ động của FTP, ví dụ `50000-50099`.
    #[arg(long)]
    pub ftp_passive: Option<String>,
    /// Cổng FTPS ngầm định (TLS ngay từ đầu, thường là 990); 0 để tắt.
    #[arg(long)]
    pub ftps_implicit_port: Option<u16>,
    /// Dòng lệnh chạy sau mỗi lượt tải lên hoàn tất; chuỗi rỗng để tắt.
    #[arg(long)]
    pub hook_command: Option<String>,
    /// Địa chỉ webhook nhận POST JSON sau mỗi lượt tải lên hoàn tất; chuỗi rỗng để tắt.
    #[arg(long)]
    pub hook_url: Option<String>,
}

fn parse_access(text: &str) -> anyhow::Result<Access> {
    match text.to_ascii_lowercase().as_str() {
        "ro" | "read" | "readonly" | "read-only" => Ok(Access::ReadOnly),
        "rw" | "write" | "readwrite" | "read-write" => Ok(Access::ReadWrite),
        other => bail!("quyền không hợp lệ `{other}`: dùng `ro` hoặc `rw`"),
    }
}

fn password_or_stdin(password: Option<String>) -> anyhow::Result<String> {
    if let Some(password) = password {
        return Ok(password);
    }
    eprint!("Mật khẩu: ");
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("không đọc được mật khẩu từ stdin")?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

async fn account_view(client: &IpcClient, username: &str) -> anyhow::Result<AccountView> {
    match client
        .request(Request::GetSnapshot)
        .await
        .map_err(describe)?
    {
        Response::Snapshot { snapshot } => snapshot
            .accounts
            .into_iter()
            .find(|account| account.username.eq_ignore_ascii_case(username))
            .ok_or_else(|| anyhow!("không có tài khoản `{username}`")),
        _ => bail!("phản hồi không mong đợi từ service"),
    }
}

async fn account_id(client: &IpcClient, username: &str) -> anyhow::Result<i64> {
    Ok(account_view(client, username).await?.id)
}

fn describe(err: ClientError) -> anyhow::Error {
    match err {
        ClientError::NotRunning => anyhow!(
            "không nối được service: FyleServer chưa chạy (không thấy kênh điều khiển)"
        ),
        ClientError::AccessDenied => anyhow!("bị từ chối truy cập kênh điều khiển"),
        ClientError::Api(api) if api.code == fyle_shared::codes::NOT_ADMIN => anyhow!(
            "thao tác này cần quyền quản trị: hãy chạy lại trong cửa sổ lệnh \"Run as administrator\""
        ),
        ClientError::Api(api) => anyhow!("{}: {}", api.code, api.message),
        other => anyhow!(other),
    }
}

fn print_json<T: serde::Serialize>(value: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub async fn run(pipe_name: &str, command: CtlCommand) -> anyhow::Result<()> {
    let (client, mut events) = IpcClient::connect(pipe_name, "fyleserver-ctl")
        .await
        .map_err(describe)?;

    let request = match command {
        CtlCommand::Status => {
            return match client
                .request(Request::GetSnapshot)
                .await
                .map_err(describe)?
            {
                Response::Snapshot { snapshot } => print_json(&serde_json::json!({
                    "status": snapshot.status,
                    "caller": snapshot.caller,
                    "accounts": snapshot.accounts.len(),
                    "sessions": snapshot.live.sessions.len(),
                    "transfers": snapshot.live.transfers.len(),
                    "pending_uploads": snapshot.live.pending_uploads,
                })),
                other => print_json(&other),
            };
        }
        CtlCommand::Watch => {
            eprintln!("Đang theo dõi sự kiện. Ctrl+C để thoát.");
            while let Some((seq, event)) = events.recv().await {
                println!("{}", serde_json::json!({ "seq": seq, "event": event }));
            }
            bail!("mất kết nối với service");
        }
        CtlCommand::Snapshot => Request::GetSnapshot,
        CtlCommand::Start => Request::StartListener,
        CtlCommand::Stop { now } => Request::StopListener {
            mode: if now {
                StopMode::Immediate
            } else {
                StopMode::Graceful
            },
        },
        CtlCommand::AddAccount(args) => Request::CreateAccount {
            access: parse_access(&args.access)?,
            password: password_or_stdin(args.password)?,
            username: args.username,
            folder_path: args.folder,
        },
        CtlCommand::SetAccount(args) => {
            let account = account_view(&client, &args.username).await?;
            // Chỉ các giới hạn được chỉ định mới đổi; phần còn lại giữ nguyên.
            let mut limits = account.limits.clone();
            if let Some(span) = &args.expires_in {
                limits.expires_at_ms = match span.as_str() {
                    "never" => None,
                    span => Some(now_ms() + parse_span(span)?),
                };
            }
            if let Some(list) = &args.allow_ip {
                limits.allowed_ips = if list == "any" {
                    String::new()
                } else {
                    list.clone()
                };
            }
            let unlimited_if_zero = |value: u64, unit: u64| (value > 0).then(|| value * unit);
            if let Some(rate) = args.max_upload {
                limits.max_upload_bps = unlimited_if_zero(rate, 1024);
            }
            if let Some(rate) = args.max_download {
                limits.max_download_bps = unlimited_if_zero(rate, 1024);
            }
            if let Some(quota) = args.quota {
                limits.quota_bytes = unlimited_if_zero(quota, 1024 * 1024);
            }
            Request::UpdateAccount {
                id: account.id,
                enabled: match (args.enable, args.disable) {
                    (true, _) => Some(true),
                    (_, true) => Some(false),
                    _ => None,
                },
                access: args.access.as_deref().map(parse_access).transpose()?,
                folder_path: args.folder,
                limits: (limits != account.limits).then_some(limits),
                mounts: None,
            }
        }
        CtlCommand::Passwd(args) => Request::ResetPassword {
            id: account_id(&client, &args.username).await?,
            password: password_or_stdin(args.password)?,
            disconnect_sessions: args.disconnect,
        },
        CtlCommand::AddGuest {
            folder,
            access,
            expires_in,
        } => Request::CreateGuestAccount {
            folder_path: folder,
            access: parse_access(&access)?,
            expires_in_secs: u32::try_from(parse_span(&expires_in)? / 1000)
                .context("thời hạn quá dài")?,
        },
        CtlCommand::AddMount {
            username,
            name,
            folder,
            access,
        } => {
            let account = account_view(&client, &username).await?;
            let mut mounts = mount_specs(&account);
            mounts.push(MountSpec {
                name,
                folder_path: folder,
                access: parse_access(&access)?,
            });
            mounts_request(account.id, mounts)
        }
        CtlCommand::DelMount { username, name } => {
            let account = account_view(&client, &username).await?;
            let mut mounts = mount_specs(&account);
            let before = mounts.len();
            mounts.retain(|mount| mount.name.to_lowercase() != name.to_lowercase());
            if mounts.len() == before {
                bail!("tài khoản {username} không có thư mục bổ sung tên `{name}`");
            }
            mounts_request(account.id, mounts)
        }
        CtlCommand::DelAccount { username } => Request::DeleteAccount {
            id: account_id(&client, &username).await?,
        },
        CtlCommand::Backup { out } => {
            let response = client
                .request(Request::ExportConfig)
                .await
                .map_err(describe)?;
            let Response::Backup { backup } = response else {
                bail!("phản hồi không mong đợi từ service");
            };
            let text = serde_json::to_string_pretty(&backup)?;
            std::fs::write(&out, text)
                .with_context(|| format!("không ghi được {}", out.display()))?;
            return print_json(&serde_json::json!({
                "type": "backup_written",
                "path": out,
                "accounts": backup.accounts.len(),
            }));
        }
        CtlCommand::Restore { file } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("không đọc được {}", file.display()))?;
            let backup = serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .context("tệp không phải bản sao lưu FyleServer hợp lệ")?;
            Request::ImportConfig { backup }
        }
        CtlCommand::ImportCert { cert, key } => {
            let read = |path: &std::path::Path| {
                std::fs::read_to_string(path)
                    .with_context(|| format!("không đọc được {}", path.display()))
            };
            Request::ImportTlsCertificate {
                certificate_pem: read(&cert)?,
                private_key_pem: read(&key)?,
            }
        }
        CtlCommand::ResetCert => Request::ResetTlsCertificate,
        CtlCommand::Traffic { days } => Request::TrafficStats {
            days,
            utc_offset_minutes: 0,
        },
        CtlCommand::AddKey {
            username,
            key,
            file,
        } => {
            let public_key = match (key, file) {
                (Some(key), _) => key,
                (None, Some(path)) => std::fs::read_to_string(&path)
                    .with_context(|| format!("không đọc được {}", path.display()))?,
                (None, None) => bail!("cần --key hoặc --file"),
            };
            Request::AddAccountKey {
                id: account_id(&client, &username).await?,
                public_key,
            }
        }
        CtlCommand::DelKey {
            username,
            key,
            disconnect,
        } => {
            let account = account_view(&client, &username).await?;
            let found = account
                .keys
                .iter()
                .find(|item| item.fingerprint == key || item.id.to_string() == key);
            let Some(found) = found else {
                bail!("tài khoản `{username}` không có khóa `{key}`");
            };
            Request::RemoveAccountKey {
                id: account.id,
                key_id: found.id,
                disconnect_sessions: disconnect,
            }
        }
        CtlCommand::Settings(args) => {
            let mut settings: Settings = match client
                .request(Request::GetSnapshot)
                .await
                .map_err(describe)?
            {
                Response::Snapshot { snapshot } => snapshot.status.settings,
                _ => bail!("phản hồi không mong đợi từ service"),
            };
            if let Some(listen) = args.listen {
                settings.listen_address = listen;
            }
            if let Some(port) = args.port {
                settings.port = port;
            }
            if let Some(value) = args.start_with_windows {
                settings.start_with_windows = value;
            }
            if let Some(value) = args.max_connections {
                settings.max_connections = value;
            }
            if let Some(value) = args.idle_timeout {
                settings.idle_timeout_secs = value;
            }
            if let Some(value) = args.login_max_failures {
                settings.login_max_failures = value;
            }
            if let Some(value) = args.login_lockout {
                settings.login_lockout_secs = value;
            }
            if let Some(value) = args.ftp {
                settings.ftp_mode = match value.to_ascii_lowercase().as_str() {
                    "off" => FtpMode::Off,
                    "ftps" | "tls" => FtpMode::TlsRequired,
                    "ftp" | "plain" => FtpMode::TlsOptional,
                    _ => bail!("--ftp nhận off, ftps hoặc ftp"),
                };
            }
            if let Some(value) = args.ftp_port {
                settings.ftp_port = value;
            }
            if let Some(value) = args.ftps_implicit_port {
                settings.ftps_implicit = value != 0;
                if value != 0 {
                    settings.ftps_implicit_port = value;
                }
            }
            if let Some(value) = args.hook_command {
                settings.hook_command = value;
            }
            if let Some(value) = args.hook_url {
                settings.hook_url = value;
            }
            if let Some(value) = args.ftp_passive {
                let range = value.split_once('-').and_then(|(low, high)| {
                    Some((low.trim().parse().ok()?, high.trim().parse().ok()?))
                });
                let Some((low, high)) = range else {
                    bail!("--ftp-passive cần dạng <cổng đầu>-<cổng cuối>, ví dụ 50000-50099");
                };
                settings.ftp_passive_min = low;
                settings.ftp_passive_max = high;
            }
            Request::UpdateSettings { settings }
        }
        CtlCommand::Interfaces => Request::ListInterfaces,
        CtlCommand::CheckFolder { path } => Request::CheckFolder { path },
        CtlCommand::History { limit, query } => Request::ListHistory {
            limit,
            before_id: None,
            status: None,
            query,
        },
        CtlCommand::Kick { session } => Request::DisconnectSession { id: session },
        CtlCommand::Unblock { address } => Request::UnblockAddress { address },
        CtlCommand::Raw { json } => {
            serde_json::from_str(&json).context("JSON không đúng hợp đồng IPC")?
        }
    };

    let response = client.request(request).await.map_err(describe)?;
    print_json(&response)
}
