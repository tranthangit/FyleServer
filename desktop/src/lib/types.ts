// Kiểu dữ liệu phản chiếu hợp đồng IPC trong crates/shared. Khi sửa một bên phải sửa bên kia.

export type Access = "read_only" | "read_write";
export type Direction = "upload" | "download";
export type TransferStatus = "active" | "completed" | "interrupted" | "failed";
export type ListenerState = "stopped" | "starting" | "running" | "draining" | "failed";
export type ListenerErrorCode =
  | "port_in_use"
  | "address_unavailable"
  | "access_denied"
  | "invalid_address"
  | "other";
export type FolderState =
  | "ok"
  | "read_only"
  | "not_found"
  | "access_denied"
  | "not_a_directory"
  | "unavailable";
export type StopMode = "graceful" | "immediate";

export type Protocol = "sftp" | "ftp" | "ftps";
/** Tắt, chỉ nhận FTPS (bắt buộc TLS), hoặc nhận cả FTP không mã hóa lẫn FTPS. */
export type FtpMode = "off" | "tls_required" | "tls_optional";

export interface Settings {
  listen_address: string;
  port: number;
  start_with_windows: boolean;
  max_connections: number;
  idle_timeout_secs: number;
  login_max_failures: number;
  login_lockout_secs: number;
  ftp_mode: FtpMode;
  ftp_port: number;
  ftp_passive_min: number;
  ftp_passive_max: number;
  /** Mở thêm một cổng FTPS ngầm định (TLS ngay từ đầu), cho thiết bị và phần mềm cũ. */
  ftps_implicit: boolean;
  ftps_implicit_port: number;
  /** Dòng lệnh chạy sau mỗi lượt tải lên hoàn tất; rỗng là không chạy gì. */
  hook_command: string;
  /** Địa chỉ http(s) nhận POST JSON sau mỗi lượt tải lên hoàn tất; rỗng là không gọi. */
  hook_url: string;
}

/** Kết quả một lần chạy chương trình hoặc gọi webhook sau tải lên. */
export interface HookOutcome {
  ok: boolean;
  detail: string;
}

export interface ListenerError {
  code: ListenerErrorCode;
  message: string;
  os_code: number | null;
  address: string;
  port: number;
  holder: { pid: number; process_name: string | null } | null;
}

export interface ConnectHost {
  address: string;
  interface: string;
  primary: boolean;
}

export interface ListenerStatus {
  state: ListenerState;
  bound_address: string | null;
  port: number | null;
  connect_hosts: ConnectHost[];
  since_ms: number | null;
  error: ListenerError | null;
  draining_sessions: number;
  draining_transfers: number;
}

export interface ServerStatus {
  version: string;
  run_mode: "service" | "console";
  pid: number;
  started_at_ms: number;
  data_dir: string;
  log_dir: string;
  service_account: string;
  host_key: { algorithm: string; fingerprint_sha256: string; public_key: string };
  listener: ListenerStatus;
  ftp: FtpStatus;
  settings: Settings;
}

export interface FtpStatus {
  /** disabled: chưa bật trong cấu hình; stopped: đã bật nhưng máy chủ đang tắt. */
  state: "disabled" | "stopped" | "running" | "failed";
  mode: FtpMode;
  bound_address: string | null;
  port: number | null;
  error: ListenerError | null;
  certificate: TlsCertInfo;
  /** Cổng FTPS ngầm định đang lắng nghe, nếu được bật. */
  implicit_port: number | null;
  /** Lỗi khi mở cổng FTPS ngầm định; cổng FTP thường vẫn chạy. */
  implicit_error: ListenerError | null;
}

/** Chứng chỉ TLS mà FTPS trình cho máy khách. */
export interface TlsCertInfo {
  /** SHA-256 của chứng chỉ, dạng `ab:cd:…`. */
  fingerprint_sha256: string;
  subject: string;
  issuer: string;
  not_after_ms: number;
  /** Chứng chỉ tự ký: máy khách sẽ hỏi có tin chứng chỉ này không. */
  self_signed: boolean;
}

export interface AccountView {
  id: number;
  username: string;
  enabled: boolean;
  folder_id: number;
  folder_path: string;
  access: Access;
  created_at_ms: number;
  password_changed_at_ms: number;
  last_login_at_ms: number | null;
  /** Các khóa SSH công khai được phép đăng nhập SFTP bằng tài khoản này. */
  keys: AccountKeyView[];
  limits: AccountLimits;
  /** Dung lượng thư mục đang dùng (byte), khi tài khoản có hạn mức và đã đo được. */
  quota_used_bytes: number | null;
  /** Tài khoản khách: có hạn dùng và tự bị xóa một ngày sau khi hết hạn. */
  guest: boolean;
  /** Các thư mục bổ sung, hiện ra cho máy khách tại `/<name>` cạnh nội dung thư mục chính. */
  mounts: AccountMount[];
}

/** Lưu lượng đã truyền trong một ngày (theo giờ của máy đang xem). */
export interface DayTraffic {
  day_start_ms: number;
  upload_bytes: number;
  download_bytes: number;
  transfers: number;
}

export interface AccountTraffic {
  username: string;
  upload_bytes: number;
  download_bytes: number;
  transfers: number;
}

export interface Traffic {
  /** Mỗi ngày một mục, từ cũ tới mới, kể cả ngày không có lượt truyền nào. */
  days: DayTraffic[];
  /** Các tài khoản truyền nhiều nhất, giảm dần theo tổng lưu lượng. */
  accounts: AccountTraffic[];
}

/** Bản sao lưu cấu hình: cài đặt, thư mục và tài khoản (mật khẩu ở dạng băm). */
export interface Backup {
  format: string;
  version: number;
  app_version: string;
  created_at_ms: number;
  settings: Settings;
  folders: string[];
  accounts: BackupAccount[];
}

export interface BackupAccount {
  username: string;
  password_hash: string;
  enabled: boolean;
  folder_path: string;
  access: Access;
  limits: AccountLimits;
  guest: boolean;
  keys: string[];
  mounts: MountSpec[];
}

/** Một thư mục bổ sung của tài khoản. */
export interface AccountMount extends MountSpec {
  folder_id: number;
}

/** Một thư mục bổ sung do quản trị viên khai báo cho tài khoản. */
export interface MountSpec {
  /** Tên thư mục con của `/` mà máy khách nhìn thấy. */
  name: string;
  folder_path: string;
  access: Access;
}

/** Giới hạn riêng của một tài khoản. `null` hoặc chuỗi rỗng nghĩa là không giới hạn. */
export interface AccountLimits {
  expires_at_ms: number | null;
  /** Địa chỉ hoặc dải CIDR được phép đăng nhập, ngăn cách bằng dấu phẩy. */
  allowed_ips: string;
  /** Byte/giây, tính gộp trên mọi phiên của tài khoản. */
  max_upload_bps: number | null;
  max_download_bps: number | null;
  /** Dung lượng tối đa (byte) của thư mục tài khoản. */
  quota_bytes: number | null;
}

export interface AccountKeyView {
  id: number;
  algorithm: string;
  /** Fingerprint kiểu OpenSSH, bắt đầu bằng `SHA256:`. */
  fingerprint: string;
  comment: string;
  added_at_ms: number;
}

export interface FolderStatus {
  state: FolderState;
  can_read: boolean;
  can_write: boolean;
  message: string | null;
  os_code: number | null;
  checked_at_ms: number;
  /** Dung lượng ổ đĩa chứa thư mục; chỉ có khi service mở được thư mục. */
  disk: { total_bytes: number; free_bytes: number } | null;
}

export interface FolderView {
  id: number;
  path: string;
  accounts: { id: number; username: string; access: Access; enabled: boolean }[];
  status: FolderStatus;
}

export interface SessionView {
  id: number;
  protocol: Protocol;
  client_addr: string;
  client_software: string;
  connected_at_ms: number;
  account_id: number | null;
  username: string | null;
  open_transfers: number;
}

export interface TransferView {
  id: number;
  protocol: Protocol;
  session_id: number;
  account_id: number;
  username: string;
  client_addr: string;
  direction: Direction;
  path: string;
  file_name: string;
  total_bytes: number | null;
  start_offset: number;
  position: number;
  bytes: number;
  speed_bps: number;
  started_at_ms: number;
}

export interface Live {
  sessions: SessionView[];
  transfers: TransferView[];
  pending_uploads: number;
  /** Địa chỉ đang bị khóa tạm do đăng nhập sai quá nhiều lần. */
  blocked: { address: string; remaining_secs: number }[];
}

export interface HistoryEntry {
  id: number;
  protocol: string;
  session_id: string;
  account_id: number | null;
  username: string;
  client_addr: string;
  direction: Direction;
  path: string;
  file_name: string;
  renamed_to: string | null;
  real_path: string;
  total_bytes: number | null;
  start_offset: number;
  bytes: number;
  started_at_ms: number;
  finished_at_ms: number | null;
  status: TransferStatus;
  reason_code: string | null;
  reason: string | null;
  avg_speed_bps: number;
}

export interface NetInterface {
  name: string;
  address: string;
  is_loopback: boolean;
  has_gateway: boolean;
  is_ipv6: boolean;
}

export interface CallerInfo {
  user: string;
  is_admin: boolean;
  can_administer: boolean;
}

export interface Snapshot {
  /** Số thứ tự của sự kiện mới nhất đã nằm trong ảnh chụp này. */
  seq: number;
  status: ServerStatus;
  accounts: AccountView[];
  folders: FolderView[];
  live: Live;
  caller: CallerInfo;
}

export type Request =
  | { type: "get_snapshot" }
  | { type: "start_listener" }
  | { type: "stop_listener"; mode: StopMode }
  | { type: "update_settings"; settings: Settings }
  | { type: "list_interfaces" }
  | { type: "create_account"; username: string; password: string; folder_path: string; access: Access }
  | { type: "create_guest_account"; folder_path: string; access: Access; expires_in_secs: number }
  | { type: "update_account"; id: number; enabled?: boolean; access?: Access; folder_path?: string; limits?: AccountLimits; mounts?: MountSpec[] }
  | { type: "reset_password"; id: number; password: string; disconnect_sessions: boolean }
  | { type: "delete_account"; id: number }
  | { type: "add_account_key"; id: number; public_key: string }
  | { type: "remove_account_key"; id: number; key_id: number; disconnect_sessions: boolean }
  | { type: "add_folder"; path: string }
  | { type: "remove_folder"; id: number }
  | { type: "check_folder"; path: string }
  | { type: "recheck_folders" }
  | { type: "list_history"; limit: number; before_id?: number; status?: TransferStatus; query?: string }
  | { type: "clear_history" }
  | { type: "disconnect_session"; id: number }
  | { type: "unblock_address"; address: string }
  | { type: "test_hook"; command: string; url: string }
  | { type: "import_tls_certificate"; certificate_pem: string; private_key_pem: string }
  | { type: "reset_tls_certificate" }
  | { type: "traffic_stats"; days: number; utc_offset_minutes: number }
  | { type: "export_config" }
  | { type: "import_config"; backup: Backup };

export type Response =
  | { type: "snapshot"; snapshot: Snapshot }
  | { type: "done" }
  | { type: "status"; status: ServerStatus }
  | { type: "settings_saved"; status: ServerStatus; listener_rebound: boolean }
  | { type: "interfaces"; interfaces: NetInterface[] }
  | { type: "account"; account: AccountView; disconnected_sessions: number }
  | { type: "guest_account"; account: AccountView; password: string }
  | { type: "folder"; folder: FolderView }
  | { type: "folder_status"; status: FolderStatus }
  | { type: "history"; entries: HistoryEntry[]; has_more: boolean }
  | { type: "disconnected"; sessions: number }
  | { type: "hook_result"; command: HookOutcome | null; webhook: HookOutcome | null }
  | { type: "traffic"; traffic: Traffic }
  | { type: "backup"; backup: Backup }
  | { type: "restored"; accounts: number; settings_applied: boolean; disconnected_sessions: number };

export type ServiceEvent =
  | { type: "status"; status: ServerStatus }
  | { type: "accounts"; accounts: AccountView[] }
  | { type: "folders"; folders: FolderView[] }
  | { type: "live"; live: Live }
  | { type: "history"; entry: HistoryEntry }
  | { type: "history_cleared" };

export interface IpcError {
  code: string;
  message: string;
  field?: string | null;
}

export type ConnectionState =
  | "connected"
  | "not_installed"
  | "stopped"
  | "starting"
  | "access_denied"
  | "incompatible"
  | "untrusted"
  | "unreachable";

export interface ConnectionInfo {
  state: ConnectionState;
  message: string | null;
  caller: CallerInfo | null;
  server_version: string | null;
  elevated: boolean;
  pipe: string;
}
