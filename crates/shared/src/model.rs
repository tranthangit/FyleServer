//! Mô hình dữ liệu nghiệp vụ. Tài khoản, quyền thư mục và lịch sử truyền không phụ
//! thuộc giao thức: SFTP, FTP và FTPS dùng chung.

use serde::{Deserialize, Serialize};

/// Mức quyền của một tài khoản trên thư mục gốc được cấp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

impl Access {
    pub fn as_db(self) -> &'static str {
        match self {
            Access::ReadOnly => "ro",
            Access::ReadWrite => "rw",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "ro" => Some(Access::ReadOnly),
            "rw" => Some(Access::ReadWrite),
            _ => None,
        }
    }

    pub fn can_write(self) -> bool {
        matches!(self, Access::ReadWrite)
    }
}

/// Giao thức mà một phiên hoặc một lượt truyền đi qua.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Sftp,
    /// FTP không mã hóa.
    Ftp,
    /// FTP qua TLS (FTPS tường minh, lệnh `AUTH TLS`).
    Ftps,
}

impl Protocol {
    pub fn as_db(self) -> &'static str {
        match self {
            Protocol::Sftp => "sftp",
            Protocol::Ftp => "ftp",
            Protocol::Ftps => "ftps",
        }
    }
}

/// Chế độ của máy chủ FTP chạy cạnh SFTP.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtpMode {
    /// Không mở cổng FTP.
    #[default]
    Off,
    /// Chỉ nhận FTPS: máy khách phải nâng cấp lên TLS trước khi đăng nhập và phải
    /// mã hóa cả kết nối dữ liệu.
    TlsRequired,
    /// Nhận cả FTP không mã hóa lẫn FTPS.
    TlsOptional,
}

impl FtpMode {
    pub fn as_db(self) -> &'static str {
        match self {
            FtpMode::Off => "off",
            FtpMode::TlsRequired => "tls_required",
            FtpMode::TlsOptional => "tls_optional",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "off" => Some(FtpMode::Off),
            "tls_required" => Some(FtpMode::TlsRequired),
            "tls_optional" => Some(FtpMode::TlsOptional),
            _ => None,
        }
    }

    pub fn is_enabled(self) -> bool {
        self != FtpMode::Off
    }
}

/// Chiều truyền nhìn từ phía máy chủ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Máy khách gửi tệp lên máy chủ.
    Upload,
    /// Máy khách tải tệp từ máy chủ.
    Download,
}

impl Direction {
    pub fn as_db(self) -> &'static str {
        match self {
            Direction::Upload => "upload",
            Direction::Download => "download",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "upload" => Some(Direction::Upload),
            "download" => Some(Direction::Download),
            _ => None,
        }
    }
}

/// Kết quả của một lượt truyền.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    /// Tệp đang mở và đang truyền.
    Active,
    /// Máy khách đã đóng tệp và máy chủ ghi nhận xong.
    Completed,
    /// Phiên bị ngắt hoặc máy khách dừng trước khi hoàn tất.
    Interrupted,
    /// Lỗi phía máy chủ: đĩa đầy, mất quyền NTFS, không công bố được tệp...
    Failed,
}

impl TransferStatus {
    pub fn as_db(self) -> &'static str {
        match self {
            TransferStatus::Active => "active",
            TransferStatus::Completed => "completed",
            TransferStatus::Interrupted => "interrupted",
            TransferStatus::Failed => "failed",
        }
    }

    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "active" => Some(TransferStatus::Active),
            "completed" => Some(TransferStatus::Completed),
            "interrupted" => Some(TransferStatus::Interrupted),
            "failed" => Some(TransferStatus::Failed),
            _ => None,
        }
    }
}

/// Cấu hình máy chủ do quản trị viên chỉnh.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    /// Địa chỉ bind. `0.0.0.0` nghĩa là mọi giao diện IPv4.
    pub listen_address: String,
    pub port: u16,
    /// Tự bật lại listener khi service khởi động cùng Windows (nếu trước đó đang bật).
    pub start_with_windows: bool,
    /// Số kết nối SSH đồng thời tối đa.
    pub max_connections: u32,
    /// Ngắt kết nối không hoạt động sau số giây này.
    pub idle_timeout_secs: u32,
    /// Số lần đăng nhập sai từ một địa chỉ trước khi bị khóa tạm.
    pub login_max_failures: u32,
    /// Thời gian khóa tạm một địa chỉ sau khi vượt ngưỡng đăng nhập sai.
    pub login_lockout_secs: u32,
    /// Máy chủ FTP/FTPS chạy cạnh SFTP trên cùng địa chỉ lắng nghe.
    #[serde(default)]
    pub ftp_mode: FtpMode,
    #[serde(default = "Settings::default_ftp_port")]
    pub ftp_port: u16,
    /// Dải cổng (tính cả hai đầu) cho kết nối dữ liệu FTP ở chế độ thụ động.
    #[serde(default = "Settings::default_ftp_passive_min")]
    pub ftp_passive_min: u16,
    #[serde(default = "Settings::default_ftp_passive_max")]
    pub ftp_passive_max: u16,
    /// Mở thêm một cổng FTPS ngầm định: TLS bắt đầu ngay khi kết nối, không qua `AUTH TLS`.
    /// Dành cho thiết bị và phần mềm cũ; chỉ có hiệu lực khi FTP đang bật.
    #[serde(default)]
    pub ftps_implicit: bool,
    #[serde(default = "Settings::default_ftps_implicit_port")]
    pub ftps_implicit_port: u16,
    /// Dòng lệnh chạy sau mỗi lượt tải lên hoàn tất; rỗng là không chạy gì. Chương trình
    /// nhận thông tin về tệp qua các biến môi trường `FYLE_*`.
    #[serde(default)]
    pub hook_command: String,
    /// Địa chỉ `http(s)://` nhận một yêu cầu POST mang JSON sau mỗi lượt tải lên hoàn tất.
    #[serde(default)]
    pub hook_url: String,
}

/// Kết quả một lần chạy chương trình hoặc gọi webhook sau tải lên.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookOutcome {
    pub ok: bool,
    /// Mã thoát, mã HTTP hoặc mô tả lỗi.
    pub detail: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            listen_address: "0.0.0.0".to_string(),
            port: 2222,
            start_with_windows: true,
            max_connections: 50,
            idle_timeout_secs: 900,
            login_max_failures: 5,
            login_lockout_secs: 300,
            ftp_mode: FtpMode::Off,
            ftp_port: Self::default_ftp_port(),
            ftp_passive_min: Self::default_ftp_passive_min(),
            ftp_passive_max: Self::default_ftp_passive_max(),
            ftps_implicit: false,
            ftps_implicit_port: Self::default_ftps_implicit_port(),
            hook_command: String::new(),
            hook_url: String::new(),
        }
    }
}

impl Settings {
    pub const MIN_IDLE_TIMEOUT_SECS: u32 = 30;
    pub const MAX_IDLE_TIMEOUT_SECS: u32 = 24 * 60 * 60;
    pub const MAX_CONNECTIONS_LIMIT: u32 = 1000;
    pub const MAX_LOGIN_FAILURES_LIMIT: u32 = 100;
    pub const MAX_LOCKOUT_SECS: u32 = 24 * 60 * 60;

    /// Số cổng tối thiểu trong dải cổng thụ động của FTP.
    pub const MIN_FTP_PASSIVE_PORTS: u16 = 10;

    pub fn default_ftp_port() -> u16 {
        21
    }

    pub fn default_ftp_passive_min() -> u16 {
        50000
    }

    pub fn default_ftps_implicit_port() -> u16 {
        990
    }

    pub fn default_ftp_passive_max() -> u16 {
        50099
    }

    /// Thay đổi giữa hai cấu hình có buộc listener bind lại không.
    pub fn requires_rebind(&self, other: &Settings) -> bool {
        self.listen_address != other.listen_address || self.port != other.port
    }

    /// Thay đổi giữa hai cấu hình có buộc cổng FTP mở lại không.
    pub fn ftp_differs(&self, other: &Settings) -> bool {
        self.listen_address != other.listen_address
            || self.ftp_mode != other.ftp_mode
            || self.ftp_port != other.ftp_port
            || self.ftp_passive_min != other.ftp_passive_min
            || self.ftp_passive_max != other.ftp_passive_max
            || self.ftps_implicit != other.ftps_implicit
            || self.ftps_implicit_port != other.ftps_implicit_port
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunMode {
    /// Chạy dưới Service Control Manager.
    Service,
    /// Chạy ở chế độ console để phát triển và kiểm thử.
    Console,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerState {
    Stopped,
    Starting,
    Running,
    /// Đã ngừng nhận kết nối mới, đang đợi các tệp đang truyền hoàn tất.
    Draining,
    /// Lần bật gần nhất thất bại, xem `error`.
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenerErrorCode {
    PortInUse,
    AddressUnavailable,
    AccessDenied,
    InvalidAddress,
    Other,
}

/// Tiến trình đang giữ cổng, nếu service xác định được.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortHolder {
    pub pid: u32,
    pub process_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerError {
    pub code: ListenerErrorCode,
    pub message: String,
    pub os_code: Option<i32>,
    pub address: String,
    pub port: u16,
    pub holder: Option<PortHolder>,
}

/// Một địa chỉ mà máy khác trong mạng có thể dùng để kết nối.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectHost {
    pub address: String,
    pub interface: String,
    /// Giao diện có default gateway, nhiều khả năng là mạng LAN chính.
    pub primary: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerStatus {
    pub state: ListenerState,
    /// Địa chỉ socket thực tế đang lắng nghe, ví dụ `0.0.0.0:2222`.
    pub bound_address: Option<String>,
    pub port: Option<u16>,
    /// Địa chỉ nên đưa cho người dùng sao chép. Không bao giờ chứa `0.0.0.0`.
    pub connect_hosts: Vec<ConnectHost>,
    pub since_ms: Option<i64>,
    pub error: Option<ListenerError>,
    /// Số phiên và số tệp còn đang truyền khi ở trạng thái `Draining`.
    pub draining_sessions: u32,
    pub draining_transfers: u32,
}

impl ListenerStatus {
    pub fn stopped() -> Self {
        Self {
            state: ListenerState::Stopped,
            bound_address: None,
            port: None,
            connect_hosts: Vec::new(),
            since_ms: None,
            error: None,
            draining_sessions: 0,
            draining_transfers: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostKeyInfo {
    /// Tên thuật toán, hiện là `ssh-ed25519`.
    pub algorithm: String,
    /// Fingerprint kiểu OpenSSH, bắt đầu bằng `SHA256:`.
    pub fingerprint_sha256: String,
    /// Khóa công khai trên một dòng theo định dạng OpenSSH.
    pub public_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FtpState {
    /// FTP chưa được bật trong cấu hình.
    Disabled,
    /// Đã bật trong cấu hình nhưng máy chủ đang tắt.
    Stopped,
    Running,
    /// Không mở được cổng FTP, xem `error`. SFTP vẫn chạy bình thường.
    Failed,
}

/// Chứng chỉ TLS mà FTPS trình cho máy khách: tự ký lúc cài đặt, hoặc do quản trị viên nhập.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TlsCertInfo {
    /// SHA-256 của chứng chỉ, viết thành các cặp hex ngăn bằng dấu hai chấm như
    /// FileZilla và WinSCP hiển thị.
    pub fingerprint_sha256: String,
    /// Tên chung (CN) của chủ thể chứng chỉ.
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub issuer: String,
    /// Thời điểm hết hạn (ms Unix).
    #[serde(default)]
    pub not_after_ms: i64,
    /// Chứng chỉ tự ký: máy khách sẽ hỏi có tin chứng chỉ này không.
    #[serde(default)]
    pub self_signed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtpStatus {
    pub state: FtpState,
    pub mode: FtpMode,
    /// Địa chỉ socket thực tế đang lắng nghe, ví dụ `0.0.0.0:21`.
    pub bound_address: Option<String>,
    pub port: Option<u16>,
    pub error: Option<ListenerError>,
    pub certificate: TlsCertInfo,
    /// Cổng FTPS ngầm định đang lắng nghe, nếu được bật.
    #[serde(default)]
    pub implicit_port: Option<u16>,
    /// Lỗi khi mở cổng FTPS ngầm định; cổng FTP thường vẫn chạy.
    #[serde(default)]
    pub implicit_error: Option<ListenerError>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerStatus {
    pub version: String,
    pub run_mode: RunMode,
    pub pid: u32,
    pub started_at_ms: i64,
    pub data_dir: String,
    pub log_dir: String,
    /// Tài khoản Windows mà tiến trình service đang chạy.
    pub service_account: String,
    pub host_key: HostKeyInfo,
    pub listener: ListenerStatus,
    pub ftp: FtpStatus,
    pub settings: Settings,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    pub id: i64,
    pub username: String,
    pub enabled: bool,
    pub folder_id: i64,
    pub folder_path: String,
    pub access: Access,
    pub created_at_ms: i64,
    pub password_changed_at_ms: i64,
    pub last_login_at_ms: Option<i64>,
    /// Các khóa SSH công khai được phép đăng nhập SFTP bằng tài khoản này.
    #[serde(default)]
    pub keys: Vec<AccountKeyView>,
    #[serde(default)]
    pub limits: AccountLimits,
    /// Dung lượng thư mục đang dùng (byte), khi tài khoản có hạn mức và đã đo được.
    #[serde(default)]
    pub quota_used_bytes: Option<u64>,
    /// Tài khoản khách: có hạn dùng và tự bị xóa một ngày sau khi hết hạn.
    #[serde(default)]
    pub guest: bool,
    /// Các thư mục bổ sung, hiện ra cho máy khách tại `/<name>` cạnh nội dung thư mục chính.
    #[serde(default)]
    pub mounts: Vec<AccountMount>,
}

/// Một thư mục bổ sung của tài khoản.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMount {
    /// Tên thư mục con của `/` mà máy khách nhìn thấy.
    pub name: String,
    pub folder_id: i64,
    pub folder_path: String,
    pub access: Access,
}

/// Lưu lượng đã truyền trong một ngày.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayTraffic {
    /// Đầu ngày (ms Unix) theo múi giờ của bên yêu cầu thống kê.
    pub day_start_ms: i64,
    pub upload_bytes: u64,
    pub download_bytes: u64,
    /// Số lượt truyền đã kết thúc trong ngày.
    pub transfers: u32,
}

/// Lưu lượng của một tài khoản trong khoảng thời gian thống kê.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTraffic {
    pub username: String,
    pub upload_bytes: u64,
    pub download_bytes: u64,
    pub transfers: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Traffic {
    /// Mỗi ngày một mục, từ cũ tới mới, kể cả ngày không có lượt truyền nào.
    pub days: Vec<DayTraffic>,
    /// Các tài khoản truyền nhiều nhất, giảm dần theo tổng lưu lượng.
    pub accounts: Vec<AccountTraffic>,
}

pub const BACKUP_FORMAT: &str = "fyleserver-backup";
pub const BACKUP_VERSION: u32 = 1;

/// Bản sao lưu cấu hình: cài đặt, thư mục và tài khoản. Không chứa khóa máy chủ, chứng chỉ
/// TLS hay lịch sử truyền. Mật khẩu chỉ có ở dạng băm.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    pub format: String,
    pub version: u32,
    pub app_version: String,
    pub created_at_ms: i64,
    pub settings: Settings,
    /// Mọi thư mục đã khai báo, kể cả thư mục chưa cấp cho tài khoản nào.
    #[serde(default)]
    pub folders: Vec<String>,
    pub accounts: Vec<BackupAccount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupAccount {
    pub username: String,
    /// Chuỗi băm Argon2id của mật khẩu.
    pub password_hash: String,
    pub enabled: bool,
    pub folder_path: String,
    pub access: Access,
    #[serde(default)]
    pub limits: AccountLimits,
    #[serde(default)]
    pub guest: bool,
    /// Các khóa SSH công khai, mỗi khóa một dòng kiểu OpenSSH.
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub mounts: Vec<MountSpec>,
}

/// Một thư mục bổ sung do quản trị viên khai báo cho tài khoản.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountSpec {
    pub name: String,
    pub folder_path: String,
    pub access: Access,
}

impl MountSpec {
    pub const MAX_PER_ACCOUNT: usize = 20;
    pub const MAX_NAME_CHARS: usize = 64;
}

/// Giới hạn riêng của một tài khoản. Trường để trống nghĩa là không giới hạn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLimits {
    /// Thời điểm (ms Unix) tài khoản hết hạn: từ lúc đó không đăng nhập được nữa.
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    /// Địa chỉ hoặc dải CIDR được phép đăng nhập, ngăn cách bằng dấu phẩy. Rỗng là mọi địa chỉ.
    #[serde(default)]
    pub allowed_ips: String,
    /// Tốc độ tối đa (byte/giây), tính gộp trên mọi phiên của tài khoản.
    #[serde(default)]
    pub max_upload_bps: Option<u64>,
    #[serde(default)]
    pub max_download_bps: Option<u64>,
    /// Dung lượng tối đa (byte) của thư mục tài khoản.
    #[serde(default)]
    pub quota_bytes: Option<u64>,
}

impl AccountLimits {
    /// Thời hạn ngắn nhất và dài nhất của một tài khoản khách, tính bằng giây.
    pub const MIN_GUEST_SECS: u32 = 60;
    pub const MAX_GUEST_SECS: u32 = 90 * 24 * 3600;
    pub const MIN_RATE_BPS: u64 = 1024;
    pub const MIN_QUOTA_BYTES: u64 = 1024 * 1024;
    pub const MAX_ALLOWED_IPS: usize = 50;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountKeyView {
    pub id: i64,
    pub algorithm: String,
    /// Fingerprint kiểu OpenSSH, bắt đầu bằng `SHA256:`.
    pub fingerprint: String,
    pub comment: String,
    pub added_at_ms: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderState {
    /// Service đọc và ghi được.
    Ok,
    /// Service chỉ đọc được.
    ReadOnly,
    NotFound,
    /// Service bị NTFS từ chối.
    AccessDenied,
    NotADirectory,
    /// Lỗi khác mà service quan sát được (ổ đĩa chưa sẵn sàng, đường dẫn mạng...).
    Unavailable,
}

/// Dung lượng của ổ đĩa chứa một thư mục chia sẻ, theo quan sát của service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskUsage {
    pub total_bytes: u64,
    /// Số byte tài khoản chạy service còn ghi được.
    pub free_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderStatus {
    pub state: FolderState,
    pub can_read: bool,
    pub can_write: bool,
    /// Thông báo lỗi của hệ điều hành mà service nhận được.
    pub message: Option<String>,
    pub os_code: Option<i32>,
    pub checked_at_ms: i64,
    /// Chỉ có khi service mở được thư mục.
    #[serde(default)]
    pub disk: Option<DiskUsage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderAccount {
    pub id: i64,
    pub username: String,
    pub access: Access,
    pub enabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderView {
    pub id: i64,
    pub path: String,
    pub accounts: Vec<FolderAccount>,
    pub status: FolderStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionView {
    pub id: u64,
    #[serde(default)]
    pub protocol: Protocol,
    pub client_addr: String,
    /// Chuỗi nhận diện phần mềm do máy khách tự khai (bắt tay SSH hoặc lệnh `CLNT` của FTP).
    pub client_software: String,
    pub connected_at_ms: i64,
    pub account_id: Option<i64>,
    pub username: Option<String>,
    pub open_transfers: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferView {
    pub id: i64,
    #[serde(default)]
    pub protocol: Protocol,
    pub session_id: u64,
    pub account_id: i64,
    pub username: String,
    pub client_addr: String,
    pub direction: Direction,
    /// Đường dẫn ảo nhìn từ máy khách, bắt đầu bằng `/`.
    pub path: String,
    pub file_name: String,
    /// Tổng kích thước nếu biết chắc. Tải lên thường không có.
    pub total_bytes: Option<u64>,
    /// Vị trí bắt đầu, khác 0 khi tiếp tục một lượt truyền dở.
    pub start_offset: u64,
    /// Vị trí xa nhất đã đọc hoặc ghi trong tệp.
    pub position: u64,
    /// Số byte thực sự đi qua trong lượt này.
    pub bytes: u64,
    pub speed_bps: u64,
    pub started_at_ms: i64,
}

/// Một địa chỉ máy khách đang bị khóa tạm do đăng nhập sai quá nhiều lần.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedAddress {
    pub address: String,
    /// Số giây còn lại trước khi tự mở khóa, tính tại lúc gửi.
    pub remaining_secs: u64,
}

/// Trạng thái tức thời đọc từ các phiên đang mở.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    pub sessions: Vec<SessionView>,
    pub transfers: Vec<TransferView>,
    /// Số tệp tải lên còn dở đang được giữ để tiếp tục.
    pub pending_uploads: u32,
    #[serde(default)]
    pub blocked: Vec<BlockedAddress>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub protocol: String,
    pub session_id: String,
    pub account_id: Option<i64>,
    pub username: String,
    pub client_addr: String,
    pub direction: Direction,
    pub path: String,
    pub file_name: String,
    /// Tên cuối nếu máy khách tải lên bằng tên tạm rồi đổi tên.
    pub renamed_to: Option<String>,
    /// Đường dẫn Windows thực tế tại thời điểm truyền.
    pub real_path: String,
    pub total_bytes: Option<u64>,
    pub start_offset: u64,
    pub bytes: u64,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub status: TransferStatus,
    /// Mã lý do ổn định để giao diện dịch, ví dụ `connection_lost`.
    pub reason_code: Option<String>,
    /// Chi tiết kỹ thuật, thường là thông báo lỗi của Windows.
    pub reason: Option<String>,
    pub avg_speed_bps: u64,
}

/// Một giao diện mạng có thể chọn để bind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetInterface {
    pub name: String,
    pub address: String,
    pub is_loopback: bool,
    pub has_gateway: bool,
    pub is_ipv6: bool,
}

/// Danh tính của tiến trình đang nối vào pipe, do service xác minh từ Windows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerInfo {
    pub user: String,
    /// Thuộc nhóm Administrators với token đã nâng quyền.
    pub is_admin: bool,
    /// Được phép thay đổi cấu hình, tài khoản và quyền.
    pub can_administer: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Số thứ tự của sự kiện mới nhất đã được phản ánh trong ảnh chụp này.
    pub seq: u64,
    pub status: ServerStatus,
    pub accounts: Vec<AccountView>,
    pub folders: Vec<FolderView>,
    pub live: Live,
    pub caller: CallerInfo,
}

/// Tách tên tệp khỏi đường dẫn ảo.
pub fn file_name_of(path: &str) -> String {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("/")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_handles_vietnamese_and_root() {
        assert_eq!(file_name_of("/Báo cáo/tháng 5.xlsx"), "tháng 5.xlsx");
        assert_eq!(file_name_of("/a/b/"), "b");
        assert_eq!(file_name_of("/"), "/");
    }

    #[test]
    fn rebind_only_for_address_or_port() {
        let base = Settings::default();
        let mut other = base.clone();
        other.max_connections = 5;
        other.idle_timeout_secs = 60;
        assert!(!base.requires_rebind(&other));
        other.port = 22;
        assert!(base.requires_rebind(&other));
    }

    #[test]
    fn enums_round_trip_through_db_strings() {
        for access in [Access::ReadOnly, Access::ReadWrite] {
            assert_eq!(Access::from_db(access.as_db()), Some(access));
        }
        for status in [
            TransferStatus::Active,
            TransferStatus::Completed,
            TransferStatus::Interrupted,
            TransferStatus::Failed,
        ] {
            assert_eq!(TransferStatus::from_db(status.as_db()), Some(status));
        }
        for direction in [Direction::Upload, Direction::Download] {
            assert_eq!(Direction::from_db(direction.as_db()), Some(direction));
        }
    }
}
