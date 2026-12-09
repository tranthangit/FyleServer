//! Hợp đồng IPC giữa desktop/công cụ dòng lệnh và service.
//!
//! Mỗi khung là JSON có tiền tố độ dài (xem [`crate::frame`]). Máy khách gửi
//! [`ClientFrame`], service trả [`ServerFrame`]. Sau `Hello`, service tự đẩy
//! [`Event`] mỗi khi trạng thái thay đổi.

use serde::{Deserialize, Serialize};

use crate::model::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    /// Ngừng nhận kết nối mới, đợi các tệp đang truyền hoàn tất rồi mới ngắt phiên.
    Graceful,
    /// Ngắt mọi phiên ngay lập tức.
    Immediate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Bắt buộc là yêu cầu đầu tiên trên mỗi kết nối.
    Hello {
        protocol_version: u32,
        client: String,
    },
    GetSnapshot,
    StartListener,
    StopListener {
        mode: StopMode,
    },
    UpdateSettings {
        settings: Settings,
    },
    ListInterfaces,
    CreateAccount {
        username: String,
        password: String,
        folder_path: String,
        access: Access,
    },
    /// Tạo tài khoản khách: tên đăng nhập và mật khẩu do service sinh ngẫu nhiên, tài khoản
    /// tự hết hạn sau `expires_in_secs` giây.
    CreateGuestAccount {
        folder_path: String,
        access: Access,
        expires_in_secs: u32,
    },
    UpdateAccount {
        id: i64,
        #[serde(default)]
        enabled: Option<bool>,
        #[serde(default)]
        access: Option<Access>,
        #[serde(default)]
        folder_path: Option<String>,
        /// Thay toàn bộ giới hạn của tài khoản.
        #[serde(default)]
        limits: Option<AccountLimits>,
        /// Thay toàn bộ danh sách thư mục bổ sung của tài khoản.
        #[serde(default)]
        mounts: Option<Vec<MountSpec>>,
    },
    ResetPassword {
        id: i64,
        password: String,
        /// Ngắt các phiên đang mở của tài khoản sau khi đổi mật khẩu.
        #[serde(default)]
        disconnect_sessions: bool,
    },
    DeleteAccount {
        id: i64,
    },
    /// Cho phép một khóa SSH công khai đăng nhập SFTP bằng tài khoản này.
    AddAccountKey {
        id: i64,
        /// Dòng khóa công khai kiểu OpenSSH, hoặc tệp RFC 4716 của PuTTYgen.
        public_key: String,
    },
    RemoveAccountKey {
        id: i64,
        key_id: i64,
        /// Ngắt các phiên đang mở của tài khoản sau khi gỡ khóa.
        #[serde(default)]
        disconnect_sessions: bool,
    },
    AddFolder {
        path: String,
    },
    RemoveFolder {
        id: i64,
    },
    /// Kiểm tra quyền truy cập của service lên một đường dẫn mà chưa lưu.
    CheckFolder {
        path: String,
    },
    RecheckFolders,
    ListHistory {
        limit: u32,
        #[serde(default)]
        before_id: Option<i64>,
        #[serde(default)]
        status: Option<TransferStatus>,
        #[serde(default)]
        query: Option<String>,
    },
    ClearHistory,
    DisconnectSession {
        id: u64,
    },
    /// Mở khóa một địa chỉ đang bị khóa tạm do đăng nhập sai.
    UnblockAddress {
        address: String,
    },
    /// Thay chứng chỉ TLS của FTPS bằng chứng chỉ (kèm chuỗi trung gian) và khóa riêng dạng
    /// PEM, ví dụ do một CA cấp. Có hiệu lực ngay cho kết nối mới.
    ImportTlsCertificate {
        certificate_pem: String,
        private_key_pem: String,
    },
    /// Bỏ chứng chỉ hiện tại và tạo một chứng chỉ tự ký mới.
    ResetTlsCertificate,
    /// Lưu lượng theo ngày và theo tài khoản trong `days` ngày gần nhất. Ngày được tính
    /// theo giờ địa phương của bên yêu cầu, lệch `utc_offset_minutes` phút so với UTC.
    TrafficStats {
        days: u32,
        #[serde(default)]
        utc_offset_minutes: i32,
    },
    /// Xuất cài đặt, thư mục và tài khoản (kèm băm mật khẩu) để sao lưu.
    ExportConfig,
    /// Thay toàn bộ tài khoản, thư mục và cài đặt bằng nội dung một bản sao lưu.
    ImportConfig {
        backup: Box<Backup>,
    },
    /// Chạy thử hành động sau tải lên với một sự kiện mẫu, dùng các giá trị được gửi kèm
    /// (chưa cần lưu vào cấu hình).
    TestHook {
        #[serde(default)]
        command: String,
        #[serde(default)]
        url: String,
    },
}

impl Request {
    /// Yêu cầu có làm thay đổi cấu hình, tài khoản, quyền hoặc trạng thái máy chủ không.
    /// Service chỉ chấp nhận các yêu cầu này từ quản trị viên cục bộ.
    pub fn is_mutation(&self) -> bool {
        !matches!(
            self,
            Request::Hello { .. }
                | Request::GetSnapshot
                | Request::ListInterfaces
                | Request::CheckFolder { .. }
                | Request::RecheckFolders
                | Request::ListHistory { .. }
                | Request::TrafficStats { .. }
        )
    }

    /// Tên ngắn để ghi log. Không bao giờ chứa mật khẩu.
    pub fn name(&self) -> &'static str {
        match self {
            Request::Hello { .. } => "hello",
            Request::GetSnapshot => "get_snapshot",
            Request::StartListener => "start_listener",
            Request::StopListener { .. } => "stop_listener",
            Request::UpdateSettings { .. } => "update_settings",
            Request::ListInterfaces => "list_interfaces",
            Request::CreateAccount { .. } => "create_account",
            Request::CreateGuestAccount { .. } => "create_guest_account",
            Request::UpdateAccount { .. } => "update_account",
            Request::ResetPassword { .. } => "reset_password",
            Request::DeleteAccount { .. } => "delete_account",
            Request::AddAccountKey { .. } => "add_account_key",
            Request::RemoveAccountKey { .. } => "remove_account_key",
            Request::AddFolder { .. } => "add_folder",
            Request::RemoveFolder { .. } => "remove_folder",
            Request::CheckFolder { .. } => "check_folder",
            Request::RecheckFolders => "recheck_folders",
            Request::ListHistory { .. } => "list_history",
            Request::ClearHistory => "clear_history",
            Request::DisconnectSession { .. } => "disconnect_session",
            Request::UnblockAddress { .. } => "unblock_address",
            Request::TestHook { .. } => "test_hook",
            Request::ImportTlsCertificate { .. } => "import_tls_certificate",
            Request::ResetTlsCertificate => "reset_tls_certificate",
            Request::TrafficStats { .. } => "traffic_stats",
            Request::ExportConfig => "export_config",
            Request::ImportConfig { .. } => "import_config",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Hello {
        protocol_version: u32,
        server_version: String,
        caller: CallerInfo,
    },
    Snapshot {
        snapshot: Box<Snapshot>,
    },
    /// Thao tác thành công và không có dữ liệu trả về.
    Done,
    Status {
        status: Box<ServerStatus>,
    },
    SettingsSaved {
        status: Box<ServerStatus>,
        /// Listener đã được bind lại sang địa chỉ hoặc cổng mới.
        listener_rebound: bool,
    },
    Interfaces {
        interfaces: Vec<NetInterface>,
    },
    Account {
        account: AccountView,
        /// Số phiên đang mở đã bị ngắt do thay đổi này.
        disconnected_sessions: u32,
    },
    /// Tài khoản khách vừa tạo. Mật khẩu chỉ được trả về ở đây, đúng một lần.
    GuestAccount {
        account: AccountView,
        password: String,
    },
    Folder {
        folder: FolderView,
    },
    FolderStatus {
        status: FolderStatus,
    },
    History {
        entries: Vec<HistoryEntry>,
        has_more: bool,
    },
    Disconnected {
        sessions: u32,
    },
    Traffic {
        traffic: Traffic,
    },
    Backup {
        backup: Box<Backup>,
    },
    /// Đã khôi phục từ bản sao lưu. Cài đặt không hợp với máy này (địa chỉ, cổng) thì bị bỏ qua.
    Restored {
        accounts: u32,
        settings_applied: bool,
        disconnected_sessions: u32,
    },
    /// Kết quả chạy thử; phần nào không được cấu hình thì để trống.
    HookResult {
        command: Option<HookOutcome>,
        webhook: Option<HookOutcome>,
    },
}

/// Lỗi trả về cho máy khách. `code` ổn định để giao diện dịch sang tiếng Việt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct IpcError {
    pub code: String,
    pub message: String,
    /// Trường nhập liệu liên quan, nếu là lỗi kiểm tra dữ liệu.
    #[serde(default)]
    pub field: Option<String>,
}

impl IpcError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            field: None,
        }
    }

    pub fn field(code: &str, field: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            field: Some(field.to_string()),
        }
    }

    pub fn not_admin() -> Self {
        Self::new(
            codes::NOT_ADMIN,
            "Only local administrators can change FyleServer configuration",
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(codes::INTERNAL, message)
    }
}

/// Mã lỗi ổn định dùng trong [`IpcError::code`].
pub mod codes {
    pub const NOT_ADMIN: &str = "not_admin";
    pub const HELLO_REQUIRED: &str = "hello_required";
    pub const UNSUPPORTED_VERSION: &str = "unsupported_version";
    pub const INVALID_REQUEST: &str = "invalid_request";
    pub const INTERNAL: &str = "internal";

    pub const USERNAME_INVALID: &str = "username_invalid";
    pub const USERNAME_TAKEN: &str = "username_taken";
    pub const PASSWORD_TOO_SHORT: &str = "password_too_short";
    pub const PASSWORD_TOO_LONG: &str = "password_too_long";
    pub const ACCOUNT_NOT_FOUND: &str = "account_not_found";
    pub const LIMITS_INVALID: &str = "limits_invalid";
    pub const BACKUP_INVALID: &str = "backup_invalid";
    pub const CERTIFICATE_INVALID: &str = "certificate_invalid";
    pub const MOUNT_NAME_INVALID: &str = "mount_name_invalid";
    pub const MOUNT_NAME_TAKEN: &str = "mount_name_taken";
    pub const TOO_MANY_MOUNTS: &str = "too_many_mounts";
    pub const GUEST_DURATION_INVALID: &str = "guest_duration_invalid";
    pub const KEY_INVALID: &str = "key_invalid";
    pub const KEY_IS_PRIVATE: &str = "key_is_private";
    pub const KEY_UNSUPPORTED: &str = "key_unsupported";
    pub const KEY_TOO_WEAK: &str = "key_too_weak";
    pub const KEY_EXISTS: &str = "key_exists";
    pub const KEY_LIMIT: &str = "key_limit";
    pub const KEY_NOT_FOUND: &str = "key_not_found";

    pub const FOLDER_PATH_INVALID: &str = "folder_path_invalid";
    pub const FOLDER_NOT_FOUND: &str = "folder_not_found";
    pub const FOLDER_IN_USE: &str = "folder_in_use";
    pub const FOLDER_EXISTS: &str = "folder_exists";

    pub const SETTINGS_INVALID: &str = "settings_invalid";
    pub const LISTENER_BUSY: &str = "listener_busy";
    pub const LISTENER_FAILED: &str = "listener_failed";
    pub const PORT_IN_USE: &str = "port_in_use";
    pub const ADDRESS_UNAVAILABLE: &str = "address_unavailable";
    pub const BIND_DENIED: &str = "bind_denied";
    pub const SESSION_NOT_FOUND: &str = "session_not_found";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Status {
        status: Box<ServerStatus>,
    },
    Accounts {
        accounts: Vec<AccountView>,
    },
    Folders {
        folders: Vec<FolderView>,
    },
    Live {
        live: Live,
    },
    /// Một dòng lịch sử vừa được thêm hoặc cập nhật.
    History {
        entry: Box<HistoryEntry>,
    },
    HistoryCleared,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientFrame {
    pub id: u64,
    pub request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerFrame {
    Response {
        id: u64,
        #[serde(flatten)]
        outcome: Outcome,
    },
    Event {
        /// Số thứ tự tăng dần của sự kiện trong một lần chạy service. Ảnh chụp trạng
        /// thái ([`crate::Snapshot::seq`]) mang số thứ tự của sự kiện mới nhất mà nó đã
        /// bao gồm, nhờ đó máy khách bỏ qua được sự kiện cũ hơn ảnh chụp.
        seq: u64,
        event: Event,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Box<Response>),
    Err(IpcError),
}

impl From<Result<Response, IpcError>> for Outcome {
    fn from(result: Result<Response, IpcError>) -> Self {
        match result {
            Ok(response) => Outcome::Ok(Box::new(response)),
            Err(error) => Outcome::Err(error),
        }
    }
}

impl From<Outcome> for Result<Response, IpcError> {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Ok(response) => Ok(*response),
            Outcome::Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_json_shape_is_stable() {
        let frame = ClientFrame {
            id: 7,
            request: Request::StopListener {
                mode: StopMode::Graceful,
            },
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert_eq!(
            json,
            r#"{"id":7,"request":{"type":"stop_listener","mode":"graceful"}}"#
        );
        let back: ClientFrame = serde_json::from_str(&json).unwrap();
        assert_eq!(back, frame);
    }

    #[test]
    fn response_frames_round_trip() {
        let ok = ServerFrame::Response {
            id: 1,
            outcome: Outcome::Ok(Box::new(Response::Done)),
        };
        let json = serde_json::to_string(&ok).unwrap();
        assert_eq!(json, r#"{"kind":"response","id":1,"ok":{"type":"done"}}"#);
        assert_eq!(serde_json::from_str::<ServerFrame>(&json).unwrap(), ok);

        let err = ServerFrame::Response {
            id: 2,
            outcome: Outcome::Err(IpcError::not_admin()),
        };
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains(r#""err":{"code":"not_admin""#), "{json}");
        assert_eq!(serde_json::from_str::<ServerFrame>(&json).unwrap(), err);
    }

    #[test]
    fn optional_fields_may_be_omitted() {
        let request: Request =
            serde_json::from_str(r#"{"type":"update_account","id":3,"enabled":false}"#).unwrap();
        assert_eq!(
            request,
            Request::UpdateAccount {
                id: 3,
                enabled: Some(false),
                access: None,
                folder_path: None,
                limits: None,
                mounts: None,
            }
        );
    }

    #[test]
    fn read_only_requests_are_not_mutations() {
        assert!(!Request::GetSnapshot.is_mutation());
        assert!(!Request::ListHistory {
            limit: 10,
            before_id: None,
            status: None,
            query: None
        }
        .is_mutation());
        assert!(Request::StartListener.is_mutation());
        assert!(Request::ClearHistory.is_mutation());
        assert!(Request::DisconnectSession { id: 1 }.is_mutation());
    }
}
