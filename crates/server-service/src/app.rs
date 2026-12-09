//! Trạng thái và nghiệp vụ của service: nạp dữ liệu, xử lý yêu cầu IPC, lưu lịch
//! sử và phát sự kiện cho giao diện.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use fyle_core::accounts::{Account, Mount};
use fyle_core::auth::{self, CredentialError};
use fyle_core::hostkey::{self, PrivateKey, UserKeyError};
use fyle_core::limits::{format_ip_list, parse_ip_list, IpRange, Limits};
use fyle_core::registry::{now_ms, CoreEvent, EndReason};
use fyle_core::server::{Core, Tuning};
use fyle_core::tlscert::{self, TlsMaterial, TlsPem};
use fyle_core::uploads::{PendingStore, PendingUpload};
use fyle_core::vpath::{fold_case, VPath};
use fyle_core::winfs::{self, FsErrorKind, Sandbox};
use fyle_shared::codes;
use fyle_shared::{
    AccountLimits, AccountMount, AccountTraffic, AccountView, Backup, BackupAccount,
    BlockedAddress, CallerInfo, DayTraffic, Direction, DiskUsage, Event, FolderAccount,
    FolderState, FolderStatus, FolderView, HostKeyInfo, IpcError, ListenerErrorCode, ListenerState,
    Live, MountSpec, Request, Response, RunMode, ServerStatus, Settings, Snapshot, Traffic,
    BACKUP_FORMAT, BACKUP_VERSION,
};
use parking_lot::{Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::db::{AccountRow, Db, DbError, RestoreAccount};
use crate::ftp_endpoint::{self, FtpEndpoint};
use crate::hooks::{self, UploadEvent};
use crate::listener::Listener;
use crate::netinfo;
use crate::winsec::{self, Identity};

/// Dung lượng thư mục của tài khoản có hạn mức được đo lại khi số liệu cũ hơn mức này.
const QUOTA_RESCAN_AGE: Duration = Duration::from_secs(60);
/// Tài khoản khách được giữ lại chừng này sau khi hết hạn rồi mới bị xóa.
const GUEST_RETENTION_MS: i64 = 24 * 60 * 60 * 1000;
/// Thời gian tối đa cho một lần chạy lệnh hoặc gọi webhook sau tải lên.
const HOOK_TIMEOUT: Duration = Duration::from_secs(60);
const HOOK_TEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Khoảng đợi trước khi chạy hành động, để kịp biết tên cuối của tệp.
const HOOK_SETTLE: Duration = Duration::from_millis(1500);
const HOOK_QUEUE: usize = 1000;
/// Số tài khoản tối đa trong bảng thống kê lưu lượng.
const MAX_TRAFFIC_ACCOUNTS: usize = 10;
const DB_FILE: &str = "fyleserver.db";
const HOST_KEY_FILE: &str = "ssh_host_ed25519_key";
const TLS_CERT_FILE: &str = "ftps_cert.pem";
const TLS_KEY_FILE: &str = "ftps_key.pem";
/// Giữ bản tải dở tối đa bao lâu trước khi dọn.
const PENDING_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Số dòng lịch sử giữ lại.
const HISTORY_KEEP: u32 = 100_000;
/// Khoảng thời gian tối thiểu giữa hai lần đẩy trạng thái tức thời cho giao diện.
const LIVE_PUSH_INTERVAL: Duration = Duration::from_millis(400);
/// Đổi tên trong khoảng này sau khi tải lên xong được coi là bước đặt tên cuối của máy khách.
const RENAME_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

pub struct AppOptions {
    pub data_dir: PathBuf,
    pub mode: RunMode,
    /// Bật listener ngay khi khởi động, bất kể trạng thái đã lưu (dùng khi phát triển).
    pub force_listen: bool,
}

pub struct App {
    pub core: Arc<Core>,
    pub db: Arc<Db>,
    pub listener: Arc<Listener>,
    pub ftp: Arc<FtpEndpoint>,
    pub mode: RunMode,
    pub identity: Identity,
    data_dir: PathBuf,
    log_dir: PathBuf,
    started_at_ms: i64,
    host_key: HostKeyInfo,
    settings: RwLock<Settings>,
    events: broadcast::Sender<(u64, Event)>,
    /// Số thứ tự của sự kiện gần nhất đã phát. Khóa này cũng tuần tự hóa việc phát để
    /// thứ tự gửi trùng với thứ tự đánh số.
    seq: Mutex<u64>,
    folder_status: Mutex<HashMap<i64, FolderStatus>>,
    /// Dung lượng đã báo cho giao diện ở lần đo gần nhất, theo tài khoản.
    quota_seen: Mutex<HashMap<i64, u64>>,
    /// Các lượt tải lên vừa hoàn tất đang chờ chạy hành động sau tải lên.
    hook_queue: mpsc::Sender<i64>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

fn tuning_of(settings: &Settings) -> Tuning {
    Tuning {
        max_connections: settings.max_connections,
        idle_timeout: Duration::from_secs(u64::from(settings.idle_timeout_secs)),
        login_max_failures: settings.login_max_failures,
        login_lockout: Duration::from_secs(u64::from(settings.login_lockout_secs)),
    }
}

fn core_account(row: &AccountRow, keys: &[crate::db::KeyRow]) -> Account {
    Account {
        id: row.id,
        username: row.username.clone(),
        password_hash: row.password_hash.clone(),
        enabled: row.enabled,
        root: PathBuf::from(&row.folder_path),
        access: row.access,
        key_fingerprints: keys
            .iter()
            .filter(|key| key.account_id == row.id)
            .map(|key| key.fingerprint.clone())
            .collect(),
        limits: core_limits(row),
        mounts: row
            .mounts
            .iter()
            .map(|mount| Mount {
                name: mount.name.clone(),
                root: PathBuf::from(&mount.folder_path),
                access: mount.access,
            })
            .collect(),
    }
}

/// Kiểm tra danh sách thư mục bổ sung do quản trị viên nhập và đưa đường dẫn về dạng chuẩn.
/// Lỗi chỉ rõ dòng và ô sai bằng trường `mounts.<số thứ tự>.<name|folder_path>`.
fn normalize_mounts(
    mounts: Vec<MountSpec>,
    folder: impl Fn(&str) -> Result<String, IpcError>,
) -> Result<Vec<MountSpec>, IpcError> {
    if mounts.len() > MountSpec::MAX_PER_ACCOUNT {
        return Err(IpcError::field(
            codes::TOO_MANY_MOUNTS,
            "mounts",
            "An account can have at most 20 extra folders",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::with_capacity(mounts.len());
    for (index, mount) in mounts.into_iter().enumerate() {
        let name = mount.name.trim().to_string();
        let name_field = format!("mounts.{index}.name");
        let valid = !name.is_empty()
            && name.chars().count() <= MountSpec::MAX_NAME_CHARS
            && fyle_core::vpath::validate_component(&name).is_ok()
            && !fyle_core::vpath::is_staging_name(&name);
        if !valid {
            return Err(IpcError::field(
                codes::MOUNT_NAME_INVALID,
                &name_field,
                "The folder name must be a valid Windows file name of at most 64 characters",
            ));
        }
        if !seen.insert(fold_case(&name)) {
            return Err(IpcError::field(
                codes::MOUNT_NAME_TAKEN,
                &name_field,
                format!("Another extra folder is already named `{name}`"),
            ));
        }
        let folder_path = folder(&mount.folder_path).map_err(|mut error| {
            error.field = Some(format!("mounts.{index}.folder_path"));
            error
        })?;
        normalized.push(MountSpec {
            name,
            folder_path,
            access: mount.access,
        });
    }
    Ok(normalized)
}

/// Đường dẫn thư mục trong bản sao lưu ở dạng chuẩn. Khác lúc thêm bằng tay, thư mục chưa
/// tồn tại vẫn được nhận (khôi phục sang máy khác); trang Thư mục sẽ báo tình trạng của nó.
fn backup_folder(input: &str) -> Result<String, IpcError> {
    let normalized = winfs::normalize_root_path(input).map_err(|err| {
        IpcError::field(codes::FOLDER_PATH_INVALID, "folder_path", err.to_string())
    })?;
    let path = winfs::canonical_root_path(&normalized).unwrap_or(normalized);
    Ok(path.display().to_string())
}

/// Kiểm tra toàn bộ nội dung một bản sao lưu trước khi ghi bất cứ gì.
fn restore_plan(
    accounts: Vec<BackupAccount>,
    folders: Vec<String>,
) -> Result<(Vec<RestoreAccount>, Vec<String>), IpcError> {
    let invalid = |username: &str, message: String| {
        let name: String = username
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        IpcError::new(
            codes::BACKUP_INVALID,
            format!("Account `{name}`: {message}"),
        )
    };
    let folders = folders
        .iter()
        .map(|path| backup_folder(path))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| IpcError::new(codes::BACKUP_INVALID, error.message))?;
    let mut seen = std::collections::HashSet::new();
    let mut plan = Vec::with_capacity(accounts.len());
    for account in accounts {
        let name = account.username.trim().to_string();
        if auth::validate_username(&name).is_err() {
            return Err(invalid(&name, "the user name is not valid".to_string()));
        }
        if !seen.insert(auth::username_key(&name)) {
            return Err(invalid(&name, "the user name appears twice".to_string()));
        }
        if !auth::is_password_hash(&account.password_hash) {
            return Err(invalid(&name, "the password hash is not valid".to_string()));
        }
        let folder_path =
            backup_folder(&account.folder_path).map_err(|error| invalid(&name, error.message))?;
        // Hạn dùng đã qua được giữ nguyên: tài khoản vẫn hết hạn sau khi khôi phục.
        let limits = normalize_limits(account.limits.clone(), &account.limits, now_ms())
            .map_err(|error| invalid(&name, error.message))?;
        let mounts = normalize_mounts(account.mounts, backup_folder)
            .map_err(|error| invalid(&name, error.message))?;
        let mut keys: Vec<hostkey::UserKey> = Vec::new();
        for line in &account.keys {
            let key = hostkey::parse_user_key(line)
                .map_err(|error| invalid(&name, format!("an SSH key is not valid: {error}")))?;
            if !keys
                .iter()
                .any(|known| known.fingerprint == key.fingerprint)
            {
                keys.push(key);
            }
        }
        if keys.len() as i64 > crate::db::MAX_KEYS_PER_ACCOUNT {
            return Err(invalid(&name, "too many SSH keys".to_string()));
        }
        plan.push(RestoreAccount {
            username: name,
            password_hash: account.password_hash,
            enabled: account.enabled,
            folder_path,
            access: account.access,
            limits,
            guest: account.guest,
            keys,
            mounts,
        });
    }
    Ok((plan, folders))
}

/// Bố cục thư mục mà máy khách của một tài khoản nhìn thấy: tên và nơi đặt của từng thư mục.
fn layout_of(account: &Account) -> Vec<(String, String)> {
    std::iter::once((String::new(), &account.root))
        .chain(
            account
                .mounts
                .iter()
                .map(|mount| (fold_case(&mount.name), &mount.root)),
        )
        .map(|(name, root)| (name, fold_case(&root.to_string_lossy())))
        .collect()
}

fn core_limits(row: &AccountRow) -> Limits {
    let allowed_ips = match parse_ip_list(&row.limits.allowed_ips) {
        Ok(ranges) => ranges,
        Err(entry) => {
            // Danh sách đã được kiểm tra trước khi lưu nên chỉ hỏng khi tệp dữ liệu bị sửa tay.
            // Không đọc được thì chặn mọi địa chỉ, không lặng lẽ mở cho tất cả.
            tracing::error!(account = %row.username, entry = %entry,
                "danh sách địa chỉ được phép không đọc được: tài khoản bị chặn đăng nhập cho tới khi sửa");
            IpRange::parse("255.255.255.255").into_iter().collect()
        }
    };
    Limits {
        expires_at_ms: row.limits.expires_at_ms,
        allowed_ips,
        max_upload_bps: row.limits.max_upload_bps,
        max_download_bps: row.limits.max_download_bps,
        quota_bytes: row.limits.quota_bytes,
    }
}

/// Kiểm tra giới hạn do quản trị viên nhập và chuẩn hóa danh sách địa chỉ.
fn normalize_limits(
    limits: AccountLimits,
    before: &AccountLimits,
    now_ms: i64,
) -> Result<AccountLimits, IpcError> {
    let invalid =
        |field: &str, message: String| IpcError::field(codes::LIMITS_INVALID, field, message);
    let ranges = parse_ip_list(&limits.allowed_ips).map_err(|entry| {
        invalid(
            "allowed_ips",
            format!("`{entry}` is not an IP address or a CIDR range"),
        )
    })?;
    if ranges.len() > AccountLimits::MAX_ALLOWED_IPS {
        return Err(invalid(
            "allowed_ips",
            "At most 50 addresses or ranges are allowed".to_string(),
        ));
    }
    let rates = [
        ("max_upload_bps", limits.max_upload_bps),
        ("max_download_bps", limits.max_download_bps),
    ];
    for (field, rate) in rates {
        if rate.is_some_and(|rate| rate < AccountLimits::MIN_RATE_BPS) {
            return Err(invalid(
                field,
                "The speed limit must be at least 1 KB/s".to_string(),
            ));
        }
    }
    if limits
        .quota_bytes
        .is_some_and(|quota| quota < AccountLimits::MIN_QUOTA_BYTES)
    {
        return Err(invalid(
            "quota_bytes",
            "The storage quota must be at least 1 MB".to_string(),
        ));
    }
    // Hạn dùng mới phải ở tương lai; hạn cũ đã qua được giữ nguyên khi chỉ sửa giới hạn khác.
    let expiry_changed = limits.expires_at_ms != before.expires_at_ms;
    if expiry_changed && limits.expires_at_ms.is_some_and(|at| at <= now_ms) {
        return Err(invalid(
            "expires_at_ms",
            "The expiry time must be in the future".to_string(),
        ));
    }
    Ok(AccountLimits {
        allowed_ips: format_ip_list(&ranges),
        ..limits
    })
}

fn account_view(
    row: &AccountRow,
    keys: &[crate::db::KeyRow],
    quota_used_bytes: Option<u64>,
) -> AccountView {
    AccountView {
        id: row.id,
        username: row.username.clone(),
        enabled: row.enabled,
        folder_id: row.folder_id,
        folder_path: row.folder_path.clone(),
        access: row.access,
        created_at_ms: row.created_at_ms,
        password_changed_at_ms: row.password_changed_at_ms,
        last_login_at_ms: row.last_login_at_ms,
        keys: keys
            .iter()
            .filter(|key| key.account_id == row.id)
            .map(|key| fyle_shared::AccountKeyView {
                id: key.id,
                algorithm: key.algorithm.clone(),
                fingerprint: key.fingerprint.clone(),
                comment: key.comment.clone(),
                added_at_ms: key.added_at_ms,
            })
            .collect(),
        limits: row.limits.clone(),
        quota_used_bytes,
        guest: row.guest,
        mounts: row
            .mounts
            .iter()
            .map(|mount| AccountMount {
                name: mount.name.clone(),
                folder_id: mount.folder_id,
                folder_path: mount.folder_path.clone(),
                access: mount.access,
            })
            .collect(),
    }
}

fn internal(err: impl std::fmt::Display) -> IpcError {
    IpcError::internal(err.to_string())
}

fn account_db_error(err: DbError) -> IpcError {
    match err {
        DbError::UsernameTaken => IpcError::field(
            codes::USERNAME_TAKEN,
            "username",
            "This username is already in use",
        ),
        DbError::NotFound => IpcError::new(codes::ACCOUNT_NOT_FOUND, "Account not found"),
        DbError::KeyExists => IpcError::field(
            codes::KEY_EXISTS,
            "public_key",
            "This key is already authorized for the account",
        ),
        DbError::KeyLimit => IpcError::field(
            codes::KEY_LIMIT,
            "public_key",
            "The account already has the maximum number of keys",
        ),
        DbError::KeyNotFound => {
            IpcError::new(codes::KEY_NOT_FOUND, "The key is no longer authorized")
        }
        other => internal(other),
    }
}

fn key_error(err: UserKeyError) -> IpcError {
    let code = match err {
        UserKeyError::Invalid(_) => codes::KEY_INVALID,
        UserKeyError::PrivateKey => codes::KEY_IS_PRIVATE,
        UserKeyError::Unsupported(_) => codes::KEY_UNSUPPORTED,
        UserKeyError::WeakRsa(_) => codes::KEY_TOO_WEAK,
    };
    IpcError::field(code, "public_key", err.to_string())
}

fn credential_error(err: CredentialError) -> IpcError {
    match err {
        CredentialError::PasswordTooShort => {
            IpcError::field(codes::PASSWORD_TOO_SHORT, "password", err.to_string())
        }
        CredentialError::PasswordTooLong => {
            IpcError::field(codes::PASSWORD_TOO_LONG, "password", err.to_string())
        }
        CredentialError::UsernameInvalid => {
            IpcError::field(codes::USERNAME_INVALID, "username", err.to_string())
        }
        CredentialError::Hash(_) => internal(err),
    }
}

/// Dung lượng trống đổi đủ nhiều để đáng báo cho giao diện (hơn 0,5% ổ đĩa hoặc 64 MB).
fn disk_moved(old: Option<DiskUsage>, new: Option<DiskUsage>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => {
            let threshold = (new.total_bytes / 200).max(64 * 1024 * 1024);
            old.total_bytes != new.total_bytes
                || old.free_bytes.abs_diff(new.free_bytes) > threshold
        }
        (None, None) => false,
        _ => true,
    }
}

/// Thăm dò quyền của tài khoản chạy service trên một thư mục.
pub fn probe_folder(path: &Path) -> FolderStatus {
    let sandbox = Sandbox::new(path);
    let probe = sandbox.probe();
    let disk = if probe.can_read {
        sandbox.disk_space().ok().map(|space| DiskUsage {
            total_bytes: space.total,
            free_bytes: space.available,
        })
    } else {
        None
    };
    let state = match (probe.can_read, probe.can_write, &probe.error) {
        (true, true, _) => FolderState::Ok,
        (true, false, _) => FolderState::ReadOnly,
        (false, _, Some(error)) => match error.kind {
            FsErrorKind::NotFound => FolderState::NotFound,
            FsErrorKind::AccessDenied => FolderState::AccessDenied,
            FsErrorKind::NotADirectory => FolderState::NotADirectory,
            _ => FolderState::Unavailable,
        },
        (false, _, None) => FolderState::Unavailable,
    };
    FolderStatus {
        state,
        can_read: probe.can_read,
        can_write: probe.can_write,
        message: probe.error.as_ref().and_then(|error| error.os_message()),
        os_code: probe.error.as_ref().and_then(|error| error.os_code),
        checked_at_ms: now_ms(),
        disk,
    }
}

/// Chuẩn hóa đường dẫn thư mục do quản trị viên nhập và kiểm tra nó tồn tại.
/// Thư mục mà service chưa có quyền NTFS vẫn được chấp nhận; trạng thái truy cập
/// sẽ hiển thị ở màn hình Thư mục.
fn resolve_folder(input: &str) -> Result<String, IpcError> {
    let invalid =
        |message: String| IpcError::field(codes::FOLDER_PATH_INVALID, "folder_path", message);
    let normalized = winfs::normalize_root_path(input).map_err(|err| invalid(err.to_string()))?;
    let path = winfs::canonical_root_path(&normalized).unwrap_or(normalized);
    let status = probe_folder(&path);
    match status.state {
        FolderState::NotFound => Err(IpcError::field(
            codes::FOLDER_NOT_FOUND,
            "folder_path",
            format!("Folder does not exist: {}", path.display()),
        )),
        FolderState::NotADirectory => Err(invalid(format!(
            "The path is not a folder: {}",
            path.display()
        ))),
        _ => Ok(path.display().to_string()),
    }
}

fn validate_settings(settings: &Settings) -> Result<(), IpcError> {
    let invalid =
        |field: &str, message: &str| Err(IpcError::field(codes::SETTINGS_INVALID, field, message));
    let Ok(address) = settings.listen_address.trim().parse::<std::net::IpAddr>() else {
        return invalid("listen_address", "The listen address must be an IP address");
    };
    if !netinfo::is_local_address(&address) {
        return invalid(
            "listen_address",
            "This address is not assigned to any active network interface on this computer",
        );
    }
    if settings.port == 0 {
        return invalid("port", "The port must be between 1 and 65535");
    }
    if let Err((field, message)) = ftp_endpoint::validate(settings) {
        return invalid(field, message);
    }
    if settings.hook_command.len() > hooks::MAX_HOOK_TEXT {
        return invalid("hook_command", "The command is too long");
    }
    if !settings.hook_command.trim().is_empty() {
        if let Err(message) = hooks::split_command(&settings.hook_command) {
            return invalid("hook_command", message);
        }
    }
    if settings.hook_url.len() > hooks::MAX_HOOK_TEXT {
        return invalid("hook_url", "The webhook address is too long");
    }
    if !settings.hook_url.trim().is_empty() {
        if let Err(message) = hooks::parse_webhook_url(&settings.hook_url) {
            return invalid("hook_url", message);
        }
    }
    if settings.max_connections == 0 || settings.max_connections > Settings::MAX_CONNECTIONS_LIMIT {
        return invalid(
            "max_connections",
            "Maximum connections must be between 1 and 1000",
        );
    }
    if !(Settings::MIN_IDLE_TIMEOUT_SECS..=Settings::MAX_IDLE_TIMEOUT_SECS)
        .contains(&settings.idle_timeout_secs)
    {
        return invalid(
            "idle_timeout_secs",
            "Idle timeout must be between 30 seconds and 24 hours",
        );
    }
    if settings.login_max_failures > Settings::MAX_LOGIN_FAILURES_LIMIT {
        return invalid(
            "login_max_failures",
            "Failed login limit must be at most 100",
        );
    }
    if settings.login_max_failures > 0
        && !(10..=Settings::MAX_LOCKOUT_SECS).contains(&settings.login_lockout_secs)
    {
        return invalid(
            "login_lockout_secs",
            "Lockout must be between 10 seconds and 24 hours",
        );
    }
    Ok(())
}

fn load_or_create_host_key(keys_dir: &Path) -> anyhow::Result<PrivateKey> {
    let path = keys_dir.join(HOST_KEY_FILE);
    if path.exists() {
        let pem = std::fs::read_to_string(&path)
            .with_context(|| format!("không đọc được host key {}", path.display()))?;
        // Không tự tạo khóa mới khi tệp hỏng: fingerprint đổi âm thầm sẽ khiến mọi
        // máy khách báo động. Quản trị viên phải chủ động xóa tệp để tạo lại.
        return hostkey::from_openssh(&pem)
            .with_context(|| format!("host key {} không hợp lệ", path.display()));
    }
    let key = hostkey::generate()?;
    let pem = hostkey::to_openssh(&key)?;
    let temp = keys_dir.join(format!("{HOST_KEY_FILE}.tmp"));
    std::fs::write(&temp, pem.as_bytes())
        .with_context(|| format!("không ghi được host key vào {}", temp.display()))?;
    std::fs::rename(&temp, &path)?;
    let info = hostkey::describe(&key);
    let _ = std::fs::write(
        keys_dir.join(format!("{HOST_KEY_FILE}.pub")),
        format!("{}\n", info.public_key),
    );
    tracing::info!(fingerprint = %info.fingerprint_sha256, "đã tạo SSH host key mới");
    Ok(key)
}

/// Chứng chỉ TLS của FTPS, tạo ở lần chạy đầu và lưu cạnh SSH host key. Quản trị
/// viên có thể thay hai tệp PEM bằng chứng chỉ riêng.
fn load_or_create_tls(keys_dir: &Path) -> anyhow::Result<TlsMaterial> {
    let cert_path = keys_dir.join(TLS_CERT_FILE);
    let key_path = keys_dir.join(TLS_KEY_FILE);
    if cert_path.exists() || key_path.exists() {
        let read = |path: &Path| {
            std::fs::read_to_string(path)
                .with_context(|| format!("không đọc được {}", path.display()))
        };
        let pem = TlsPem {
            certificate: read(&cert_path)?,
            private_key: read(&key_path)?,
        };
        // Như host key: không tự tạo chứng chỉ mới khi tệp hỏng, vì fingerprint đổi
        // âm thầm sẽ khiến mọi máy khách FTPS báo động.
        return tlscert::load(&pem)
            .with_context(|| format!("chứng chỉ TLS trong {} không hợp lệ", keys_dir.display()));
    }
    let material = create_self_signed_tls(keys_dir)?;
    tracing::info!(fingerprint = %material.fingerprint_sha256, "đã tạo chứng chỉ TLS mới cho FTPS");
    Ok(material)
}

/// Tạo một chứng chỉ tự ký mới cho máy này và lưu nó làm chứng chỉ của FTPS.
fn create_self_signed_tls(keys_dir: &Path) -> anyhow::Result<TlsMaterial> {
    let host_name = std::env::var("COMPUTERNAME").unwrap_or_default();
    let pem = tlscert::generate(&host_name)?;
    let material = tlscert::load(&pem)?;
    store_tls(keys_dir, &pem)?;
    Ok(material)
}

/// Ghi chứng chỉ và khóa riêng của FTPS ra đĩa, thay các tệp cũ.
fn store_tls(keys_dir: &Path, pem: &TlsPem) -> anyhow::Result<()> {
    // Ghi khóa trước: chỉ khi cả hai tệp đã nằm trên đĩa thì lần chạy sau mới dùng chúng.
    for (name, content) in [
        (TLS_KEY_FILE, &pem.private_key),
        (TLS_CERT_FILE, &pem.certificate),
    ] {
        let path = keys_dir.join(name);
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, content.as_bytes())
            .with_context(|| format!("không ghi được {}", temp.display()))?;
        std::fs::rename(&temp, &path)
            .with_context(|| format!("không ghi được {}", path.display()))?;
    }
    Ok(())
}

impl App {
    pub async fn start(options: AppOptions) -> anyhow::Result<Arc<App>> {
        let data_dir = options.data_dir;
        let keys_dir = data_dir.join("keys");
        let log_dir = data_dir.join("logs");
        std::fs::create_dir_all(&keys_dir)
            .with_context(|| format!("không tạo được thư mục dữ liệu {}", data_dir.display()))?;
        std::fs::create_dir_all(&log_dir)?;

        let identity = winsec::process_identity()?;
        if options.mode == RunMode::Console {
            // Ở chế độ service, ACL do trình cài đặt đặt bằng quyền quản trị.
            if let Err(err) = winsec::restrict_directory(&data_dir, &identity.sid) {
                tracing::warn!(error = %err, "không siết được ACL của thư mục dữ liệu");
            }
        }

        let db = Arc::new(Db::open(&data_dir.join(DB_FILE))?);
        let dangling = db.close_dangling_transfers(now_ms())?;
        if dangling > 0 {
            tracing::warn!(
                count = dangling,
                "đánh dấu các lượt truyền bị cắt do service dừng đột ngột"
            );
        }
        let _ = db.prune_history(HISTORY_KEEP);

        let key = load_or_create_host_key(&keys_dir)?;
        let host_key = hostkey::describe(&key);
        let tls = load_or_create_tls(&keys_dir)?;
        let settings = db.load_settings()?;

        let (core_events, core_events_rx) = mpsc::unbounded_channel();
        let (hook_queue, hook_rx) = mpsc::channel(HOOK_QUEUE);
        let store: Arc<dyn PendingStore> = db.clone();
        let core = Core::new(
            key,
            store,
            core_events,
            db.next_transfer_id()?,
            tuning_of(&settings),
        );
        let accounts = db.accounts()?;
        let keys = db.account_keys()?;
        core.accounts.replace_all(
            accounts
                .iter()
                .map(|row| core_account(row, &keys))
                .collect(),
        );
        core.uploads.load(db.pending_uploads()?);

        let (events, _) = broadcast::channel(256);
        let app = Arc::new(App {
            listener: Listener::new(core.clone()),
            ftp: FtpEndpoint::new(core.clone(), tls, &settings),
            core,
            db,
            mode: options.mode,
            identity,
            data_dir,
            log_dir,
            started_at_ms: now_ms(),
            host_key,
            settings: RwLock::new(settings.clone()),
            events,
            seq: Mutex::new(0),
            folder_status: Mutex::new(HashMap::new()),
            quota_seen: Mutex::new(HashMap::new()),
            hook_queue,
            tasks: Mutex::new(Vec::new()),
        });
        app.refresh_folder_status();

        let tasks = vec![
            tokio::spawn(app.clone().core_event_loop(core_events_rx)),
            tokio::spawn(app.clone().live_push_loop()),
            tokio::spawn(app.clone().listener_status_loop()),
            tokio::spawn(app.clone().maintenance_loop()),
            tokio::spawn(app.clone().hook_loop(hook_rx)),
        ];
        *app.tasks.lock() = tasks;
        // Đo dung lượng của các thư mục có hạn mức ở nền để giao diện có số liệu ngay.
        let scanner = app.clone();
        tokio::task::spawn_blocking(move || {
            if scanner.refresh_quota_usage() {
                if let Ok(accounts) = scanner.accounts_view() {
                    scanner.emit(Event::Accounts { accounts });
                }
            }
        });

        tracing::info!(
            mode = ?app.mode,
            account = %app.identity.account,
            data_dir = %app.data_dir.display(),
            fingerprint = %app.host_key.fingerprint_sha256,
            accounts = accounts.len(),
            "FyleServer service đã sẵn sàng"
        );

        let wanted = app.db.listener_wanted()?;
        if options.force_listen || (settings.start_with_windows && wanted) {
            // Lỗi bật listener không làm service dừng: giao diện vẫn vào cấu hình được.
            let started = app
                .listener
                .start(&settings.listen_address, settings.port)
                .await;
            if started.is_ok() {
                let _ = app.ftp.sync(&settings, true).await;
            }
        }
        Ok(app)
    }

    fn account_view_of(&self, row: &AccountRow) -> AccountView {
        account_view(
            row,
            &self.db.account_keys().unwrap_or_default(),
            self.quota_used(row),
        )
    }

    /// Dung lượng đang dùng ở mọi thư mục của một tài khoản có hạn mức, nếu đã đo được.
    fn quota_used(&self, row: &AccountRow) -> Option<u64> {
        row.limits.quota_bytes?;
        let account = self.core.accounts.get(row.id)?;
        let mut used = 0u64;
        for root in account.quota_roots() {
            let usage = self.core.usage.tracked(root)?;
            if !usage.scanned() {
                return None;
            }
            used = used.saturating_add(usage.bytes());
        }
        Some(used)
    }

    /// Đo dung lượng ở mọi thư mục của một tài khoản có hạn mức nếu số liệu cũ hơn
    /// `max_age` (chặn). Trả tổng dung lượng và ghi các thư mục đã đo vào `roots`.
    fn measure_quota(
        &self,
        account_id: i64,
        max_age: Duration,
        roots: &mut std::collections::HashSet<PathBuf>,
    ) -> u64 {
        let Some(account) = self.core.accounts.get(account_id) else {
            return 0;
        };
        let mut used = 0u64;
        for root in account.quota_roots() {
            let usage = self.core.usage.of(root);
            usage.refresh(root, max_age);
            used = used.saturating_add(usage.bytes());
            roots.insert(root.to_path_buf());
        }
        used
    }

    /// Đo lại dung lượng thư mục của các tài khoản có hạn mức (chặn). Trả `true` nếu
    /// có con số nào đổi so với lần đo trước.
    fn refresh_quota_usage(&self) -> bool {
        let Ok(accounts) = self.db.accounts() else {
            return false;
        };
        let mut seen = HashMap::new();
        let mut roots = std::collections::HashSet::new();
        for row in accounts
            .iter()
            .filter(|row| row.limits.quota_bytes.is_some())
        {
            let used = self.measure_quota(row.id, QUOTA_RESCAN_AGE, &mut roots);
            seen.insert(row.id, used);
        }
        self.core.usage.retain(&roots);
        let mut last = self.quota_seen.lock();
        let changed = *last != seen;
        *last = seen;
        changed
    }

    /// Đưa trạng thái mới nhất của một tài khoản (kèm các khóa SSH của nó) vào lõi.
    fn sync_core_account(&self, row: &AccountRow) {
        let keys = self.db.account_keys().unwrap_or_default();
        self.core.accounts.upsert(core_account(row, &keys));
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(u64, Event)> {
        self.events.subscribe()
    }

    fn emit(&self, event: Event) {
        let mut seq = self.seq.lock();
        *seq += 1;
        let _ = self.events.send((*seq, event));
    }

    /// Số thứ tự của sự kiện gần nhất đã phát. Trạng thái đọc **sau** khi lấy số này
    /// luôn bao gồm mọi thay đổi của các sự kiện có số thứ tự nhỏ hơn hoặc bằng nó.
    pub fn current_seq(&self) -> u64 {
        *self.seq.lock()
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().clone()
    }

    pub fn status(&self) -> ServerStatus {
        ServerStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            run_mode: self.mode,
            pid: std::process::id(),
            started_at_ms: self.started_at_ms,
            data_dir: self.data_dir.display().to_string(),
            log_dir: self.log_dir.display().to_string(),
            service_account: self.identity.account.clone(),
            host_key: self.host_key.clone(),
            listener: self.listener.status(),
            ftp: self.ftp.status(),
            settings: self.settings(),
        }
    }

    pub fn live(&self) -> Live {
        let mut live = self
            .core
            .registry
            .snapshot(self.core.uploads.waiting_count() as u32);
        live.blocked = self
            .core
            .limiter
            .blocked(Instant::now())
            .into_iter()
            .map(|(address, left)| BlockedAddress {
                address: address.to_string(),
                remaining_secs: left.as_secs().max(1),
            })
            .collect();
        live
    }

    pub fn accounts_view(&self) -> Result<Vec<AccountView>, IpcError> {
        let keys = self.db.account_keys().map_err(internal)?;
        Ok(self
            .db
            .accounts()
            .map_err(internal)?
            .iter()
            .map(|row| account_view(row, &keys, self.quota_used(row)))
            .collect())
    }

    /// Thăm dò lại mọi thư mục. Trả `true` nếu có trạng thái nào đổi.
    fn refresh_folder_status(&self) -> bool {
        let Ok(folders) = self.db.folders() else {
            return false;
        };
        let mut fresh = HashMap::new();
        for folder in &folders {
            fresh.insert(folder.id, probe_folder(Path::new(&folder.path)));
        }
        let mut cache = self.folder_status.lock();
        let changed = fresh.len() != cache.len()
            || fresh.iter().any(|(id, status)| {
                cache.get(id).is_none_or(|old| {
                    old.state != status.state
                        || old.os_code != status.os_code
                        || old.can_write != status.can_write
                        || disk_moved(old.disk, status.disk)
                })
            });
        *cache = fresh;
        changed
    }

    pub fn folders_view(&self) -> Result<Vec<FolderView>, IpcError> {
        let folders = self.db.folders().map_err(internal)?;
        let accounts = self.db.accounts().map_err(internal)?;
        let mut views = Vec::with_capacity(folders.len());
        for folder in folders {
            let cached = self.folder_status.lock().get(&folder.id).cloned();
            let status = match cached {
                Some(status) => status,
                None => {
                    let status = probe_folder(Path::new(&folder.path));
                    self.folder_status.lock().insert(folder.id, status.clone());
                    status
                }
            };
            views.push(FolderView {
                accounts: accounts
                    .iter()
                    .filter_map(|account| {
                        // Thư mục chính trước; nếu không thì thư mục bổ sung đầu tiên trỏ tới đây.
                        let access = if account.folder_id == folder.id {
                            Some(account.access)
                        } else {
                            let mount = account.mounts.iter().find(|m| m.folder_id == folder.id);
                            mount.map(|mount| mount.access)
                        };
                        access.map(|access| FolderAccount {
                            id: account.id,
                            username: account.username.clone(),
                            access,
                            enabled: account.enabled,
                        })
                    })
                    .collect(),
                id: folder.id,
                path: folder.path,
                status,
            });
        }
        Ok(views)
    }

    pub fn snapshot(&self, caller: CallerInfo) -> Result<Snapshot, IpcError> {
        let seq = self.current_seq();
        Ok(Snapshot {
            seq,
            status: self.status(),
            accounts: self.accounts_view()?,
            folders: self.folders_view()?,
            live: self.live(),
            caller,
        })
    }

    fn emit_status(&self) {
        self.emit(Event::Status {
            status: Box::new(self.status()),
        });
    }

    fn emit_accounts_and_folders(&self) {
        if let Ok(accounts) = self.accounts_view() {
            self.emit(Event::Accounts { accounts });
        }
        if let Ok(folders) = self.folders_view() {
            self.emit(Event::Folders { folders });
        }
    }

    async fn blocking<T, F>(self: &Arc<Self>, task: F) -> Result<T, IpcError>
    where
        F: FnOnce(&App) -> T + Send + 'static,
        T: Send + 'static,
    {
        let app = self.clone();
        tokio::task::spawn_blocking(move || task(&app))
            .await
            .map_err(internal)
    }

    /// Xử lý một yêu cầu IPC. Yêu cầu thay đổi trạng thái chỉ được chấp nhận từ
    /// quản trị viên cục bộ (đã được xác minh ở tầng pipe).
    pub async fn handle(
        self: &Arc<Self>,
        request: Request,
        caller: &CallerInfo,
    ) -> Result<Response, IpcError> {
        if request.is_mutation() && !caller.can_administer {
            tracing::warn!(user = %caller.user, request = request.name(), "từ chối: không phải quản trị viên");
            return Err(IpcError::not_admin());
        }
        if request.is_mutation() {
            tracing::info!(user = %caller.user, request = request.name(), "yêu cầu quản trị");
        }
        match request {
            Request::Hello { .. } => Err(IpcError::new(
                codes::INVALID_REQUEST,
                "hello is only valid as the first request",
            )),
            Request::GetSnapshot => {
                let caller = caller.clone();
                let snapshot = self.blocking(move |app| app.snapshot(caller)).await??;
                Ok(Response::Snapshot {
                    snapshot: Box::new(snapshot),
                })
            }
            Request::StartListener => self.start_listener().await,
            Request::StopListener { mode } => {
                // Đóng cổng FTP trước; các phiên FTP đang mở được ngắt cùng các phiên SFTP.
                let _ = self.ftp.sync(&self.settings(), false).await;
                let summary = self.listener.stop(mode).await;
                self.db.set_listener_wanted(false).map_err(internal)?;
                tracing::info!(
                    ?mode,
                    sessions = summary.sessions,
                    transfers = summary.transfers,
                    "quản trị viên dừng máy chủ"
                );
                Ok(Response::Status {
                    status: Box::new(self.status()),
                })
            }
            Request::UpdateSettings { settings } => self.update_settings(settings).await,
            Request::ListInterfaces => {
                let interfaces = self.blocking(|_| netinfo::interfaces()).await?;
                Ok(Response::Interfaces { interfaces })
            }
            Request::CreateAccount {
                username,
                password,
                folder_path,
                access,
            } => {
                let username = username.trim().to_string();
                auth::validate_username(&username).map_err(credential_error)?;
                auth::validate_password(&password).map_err(credential_error)?;
                let row = self
                    .blocking(move |app| {
                        let folder = resolve_folder(&folder_path)?;
                        let hash = auth::hash_password(&password).map_err(credential_error)?;
                        app.db
                            .create_account(&username, &hash, &folder, access, now_ms())
                            .map_err(account_db_error)
                    })
                    .await??;
                self.sync_core_account(&row);
                self.blocking(|app| {
                    app.refresh_folder_status();
                    app.emit_accounts_and_folders();
                })
                .await?;
                tracing::info!(account = %row.username, folder = %row.folder_path, access = ?row.access,
                    "đã tạo tài khoản");
                Ok(Response::Account {
                    account: self.account_view_of(&row),
                    disconnected_sessions: 0,
                })
            }
            Request::CreateGuestAccount {
                folder_path,
                access,
                expires_in_secs,
            } => {
                let allowed = AccountLimits::MIN_GUEST_SECS..=AccountLimits::MAX_GUEST_SECS;
                if !allowed.contains(&expires_in_secs) {
                    return Err(IpcError::field(
                        codes::GUEST_DURATION_INVALID,
                        "expires_in_secs",
                        "A guest account must last between one minute and 90 days",
                    ));
                }
                let password = auth::generate_password();
                let secret = password.clone();
                let row = self
                    .blocking(move |app| {
                        let folder = resolve_folder(&folder_path)?;
                        let hash = auth::hash_password(&secret).map_err(credential_error)?;
                        let now = now_ms();
                        // Tên ngẫu nhiên có thể trùng tên đã có: thử lại với tên khác.
                        let mut created = Err(DbError::UsernameTaken);
                        for _ in 0..8 {
                            let name = auth::generate_guest_name();
                            created = app.db.create_account(&name, &hash, &folder, access, now);
                            if !matches!(created, Err(DbError::UsernameTaken)) {
                                break;
                            }
                        }
                        let row = created.map_err(account_db_error)?;
                        app.db
                            .make_guest(row.id, now + i64::from(expires_in_secs) * 1000)
                            .map_err(account_db_error)
                    })
                    .await??;
                self.sync_core_account(&row);
                self.blocking(|app| {
                    app.refresh_folder_status();
                    app.emit_accounts_and_folders();
                })
                .await?;
                tracing::info!(account = %row.username, folder = %row.folder_path, access = ?row.access,
                    expires_in_secs, "đã tạo tài khoản khách");
                Ok(Response::GuestAccount {
                    account: self.account_view_of(&row),
                    password,
                })
            }
            Request::UpdateAccount {
                id,
                enabled,
                access,
                folder_path,
                limits,
                mounts,
            } => {
                self.update_account(id, enabled, access, folder_path, limits, mounts)
                    .await
            }
            Request::ResetPassword {
                id,
                password,
                disconnect_sessions,
            } => {
                auth::validate_password(&password).map_err(credential_error)?;
                let row = self
                    .blocking(move |app| {
                        let hash = auth::hash_password(&password).map_err(credential_error)?;
                        app.db
                            .set_password(id, &hash, now_ms())
                            .map_err(account_db_error)
                    })
                    .await??;
                self.sync_core_account(&row);
                let disconnected = if disconnect_sessions {
                    self.core.disconnect_account(id, EndReason::AccountChanged)
                } else {
                    0
                };
                self.emit_accounts_and_folders();
                tracing::info!(account = %row.username, disconnected, "đã đặt lại mật khẩu");
                Ok(Response::Account {
                    account: self.account_view_of(&row),
                    disconnected_sessions: disconnected,
                })
            }
            Request::AddAccountKey { id, public_key } => {
                let key = hostkey::parse_user_key(&public_key).map_err(key_error)?;
                let fingerprint = key.fingerprint.clone();
                let row = self
                    .blocking(move |app| {
                        app.db
                            .add_account_key(
                                id,
                                &key.openssh,
                                &key.algorithm,
                                &key.fingerprint,
                                &key.comment,
                                now_ms(),
                            )
                            .map_err(account_db_error)
                    })
                    .await??;
                self.sync_core_account(&row);
                self.emit_accounts_and_folders();
                tracing::info!(account = %row.username, key = %fingerprint, "đã thêm khóa SSH");
                Ok(Response::Account {
                    account: self.account_view_of(&row),
                    disconnected_sessions: 0,
                })
            }
            Request::RemoveAccountKey {
                id,
                key_id,
                disconnect_sessions,
            } => {
                let row = self
                    .blocking(move |app| {
                        app.db
                            .remove_account_key(id, key_id)
                            .map_err(account_db_error)
                    })
                    .await??;
                self.sync_core_account(&row);
                let disconnected = if disconnect_sessions {
                    self.core.disconnect_account(id, EndReason::AccountChanged)
                } else {
                    0
                };
                self.emit_accounts_and_folders();
                tracing::info!(account = %row.username, key = key_id, disconnected, "đã gỡ khóa SSH");
                Ok(Response::Account {
                    account: self.account_view_of(&row),
                    disconnected_sessions: disconnected,
                })
            }
            Request::DeleteAccount { id } => {
                let row = self
                    .blocking(move |app| app.db.delete_account(id).map_err(account_db_error))
                    .await??;
                let removed = self.core.accounts.remove(id);
                let disconnected = self.core.disconnect_account(id, EndReason::AccountDeleted);
                self.blocking(move |app| {
                    if let Some(removed) = removed {
                        app.discard_moved_pending(&removed, None);
                    }
                    app.emit_accounts_and_folders();
                })
                .await?;
                tracing::info!(account = %row.username, disconnected, "đã xóa tài khoản");
                Ok(Response::Disconnected {
                    sessions: disconnected,
                })
            }
            Request::AddFolder { path } => {
                let folder = self
                    .blocking(move |app| {
                        let path = resolve_folder(&path)?;
                        let (id, created) =
                            app.db.ensure_folder(&path, now_ms()).map_err(internal)?;
                        if !created {
                            return Err(IpcError::field(
                                codes::FOLDER_EXISTS,
                                "folder_path",
                                "This folder is already in the list",
                            ));
                        }
                        app.refresh_folder_status();
                        let folders = app.folders_view()?;
                        app.emit(Event::Folders {
                            folders: folders.clone(),
                        });
                        folders
                            .into_iter()
                            .find(|folder| folder.id == id)
                            .ok_or_else(|| internal("folder vanished"))
                    })
                    .await??;
                Ok(Response::Folder { folder })
            }
            Request::RemoveFolder { id } => {
                self.blocking(move |app| {
                    app.db.remove_folder(id).map_err(|err| match err {
                        DbError::FolderInUse => IpcError::new(
                            codes::FOLDER_IN_USE,
                            "The folder is still assigned to an account",
                        ),
                        DbError::NotFound => {
                            IpcError::new(codes::FOLDER_NOT_FOUND, "Folder not found")
                        }
                        other => internal(other),
                    })?;
                    app.refresh_folder_status();
                    app.emit_accounts_and_folders();
                    Ok::<(), IpcError>(())
                })
                .await??;
                Ok(Response::Done)
            }
            Request::CheckFolder { path } => {
                let status = self
                    .blocking(move |_| {
                        let normalized = winfs::normalize_root_path(&path).map_err(|err| {
                            IpcError::field(
                                codes::FOLDER_PATH_INVALID,
                                "folder_path",
                                err.to_string(),
                            )
                        })?;
                        Ok::<_, IpcError>(probe_folder(&normalized))
                    })
                    .await??;
                Ok(Response::FolderStatus { status })
            }
            Request::RecheckFolders => {
                self.blocking(|app| {
                    app.refresh_folder_status();
                    app.emit_accounts_and_folders();
                })
                .await?;
                Ok(Response::Done)
            }
            Request::ListHistory {
                limit,
                before_id,
                status,
                query,
            } => {
                let (entries, has_more) = self
                    .blocking(move |app| app.db.history(limit, before_id, status, query.as_deref()))
                    .await?
                    .map_err(internal)?;
                Ok(Response::History { entries, has_more })
            }
            Request::ClearHistory => {
                self.blocking(|app| app.db.clear_history())
                    .await?
                    .map_err(internal)?;
                self.emit(Event::HistoryCleared);
                Ok(Response::Done)
            }
            Request::UnblockAddress { address } => {
                let unblocked = address
                    .trim()
                    .parse()
                    .is_ok_and(|ip| self.core.limiter.unblock(ip));
                if unblocked {
                    tracing::info!(address = %address.trim(), "quản trị viên mở khóa địa chỉ");
                }
                self.core.registry.bump();
                Ok(Response::Done)
            }
            Request::ImportTlsCertificate {
                certificate_pem,
                private_key_pem,
            } => {
                let pem = TlsPem {
                    certificate: certificate_pem,
                    private_key: private_key_pem,
                };
                let keys_dir = self.data_dir.join("keys");
                let material = self
                    .blocking(move |_| {
                        let invalid = |field: &str, message: String| {
                            IpcError::field(codes::CERTIFICATE_INVALID, field, message)
                        };
                        if pem.private_key.contains("ENCRYPTED") {
                            return Err(invalid(
                                "private_key_pem",
                                "The private key is protected by a passphrase; export it without one"
                                    .to_string(),
                            ));
                        }
                        let material = tlscert::load(&pem).map_err(|error| {
                            let field = match error {
                                tlscert::TlsCertError::Config(_) => "private_key_pem",
                                _ if !pem.certificate.contains("BEGIN CERTIFICATE") => {
                                    "certificate_pem"
                                }
                                _ if !pem.private_key.contains("PRIVATE KEY") => "private_key_pem",
                                _ => "certificate_pem",
                            };
                            invalid(field, error.to_string())
                        })?;
                        if material.details.not_after_ms <= now_ms() {
                            return Err(invalid(
                                "certificate_pem",
                                "The certificate has expired".to_string(),
                            ));
                        }
                        store_tls(&keys_dir, &pem).map_err(internal)?;
                        Ok(material)
                    })
                    .await??;
                tracing::info!(fingerprint = %material.fingerprint_sha256,
                    subject = %material.details.subject, issuer = %material.details.issuer,
                    "đã nhập chứng chỉ TLS mới cho FTPS");
                self.apply_tls(material).await
            }
            Request::ResetTlsCertificate => {
                let keys_dir = self.data_dir.join("keys");
                let material = self
                    .blocking(move |_| create_self_signed_tls(&keys_dir).map_err(internal))
                    .await??;
                tracing::info!(fingerprint = %material.fingerprint_sha256,
                    "đã tạo lại chứng chỉ TLS tự ký cho FTPS");
                self.apply_tls(material).await
            }
            Request::TrafficStats {
                days,
                utc_offset_minutes,
            } => {
                let traffic = self
                    .blocking(move |app| app.traffic(days, utc_offset_minutes))
                    .await?
                    .map_err(internal)?;
                Ok(Response::Traffic { traffic })
            }
            Request::ExportConfig => {
                let backup = self.blocking(|app| app.export_config()).await??;
                tracing::info!(
                    accounts = backup.accounts.len(),
                    "đã xuất cấu hình để sao lưu"
                );
                Ok(Response::Backup {
                    backup: Box::new(backup),
                })
            }
            Request::ImportConfig { backup } => self.import_config(*backup).await,
            Request::TestHook { command, url } => {
                let (command, url) = (command.trim().to_string(), url.trim().to_string());
                let run = move || {
                    let event = UploadEvent::sample(now_ms());
                    let command = (!command.is_empty())
                        .then(|| hooks::run_command(&command, &event, HOOK_TEST_TIMEOUT));
                    let webhook = (!url.is_empty())
                        .then(|| hooks::post_webhook(&url, &event, HOOK_TEST_TIMEOUT));
                    (command, webhook)
                };
                let (command, webhook) =
                    tokio::task::spawn_blocking(run).await.map_err(internal)?;
                Ok(Response::HookResult { command, webhook })
            }
            Request::DisconnectSession { id } => {
                if self
                    .core
                    .disconnect_session(id, EndReason::AdminDisconnected)
                {
                    Ok(Response::Disconnected { sessions: 1 })
                } else {
                    Err(IpcError::new(
                        codes::SESSION_NOT_FOUND,
                        "The session is no longer connected",
                    ))
                }
            }
        }
    }

    async fn start_listener(self: &Arc<Self>) -> Result<Response, IpcError> {
        let settings = self.settings();
        match self
            .listener
            .start(&settings.listen_address, settings.port)
            .await
        {
            Ok(_) => {
                self.db.set_listener_wanted(true).map_err(internal)?;
                // Không mở được cổng FTP thì SFTP vẫn chạy; lỗi nằm trong trạng thái FTP.
                let _ = self.ftp.sync(&settings, true).await;
                Ok(Response::Status {
                    status: Box::new(self.status()),
                })
            }
            Err(error) => Err(listener_error(&error)),
        }
    }

    async fn update_settings(self: &Arc<Self>, mut new: Settings) -> Result<Response, IpcError> {
        new.listen_address = new.listen_address.trim().to_string();
        let checked = new.clone();
        self.blocking(move |_| validate_settings(&checked))
            .await??;

        let old = self.settings();
        let serving = self.listener.status().state == ListenerState::Running;
        // Mở thử các cổng mới trước khi lưu: nếu thất bại thì không có gì thay đổi.
        // Cổng FTP đi trước; nếu sau đó listener SFTP không chuyển được thì trả FTP về như cũ.
        let ftp_changed = old.ftp_differs(&new);
        if ftp_changed {
            self.ftp
                .sync(&new, serving)
                .await
                .map_err(|(port, error)| {
                    let (code, field) = ftp_endpoint::error_code(port, &error);
                    listener_error_as(&error, code, field)
                })?;
        }
        let mut rebound = false;
        if old.requires_rebind(&new) {
            rebound = match self.listener.rebind(&new.listen_address, new.port).await {
                Ok(rebound) => rebound,
                Err(error) => {
                    if ftp_changed {
                        let _ = self.ftp.sync(&old, serving).await;
                    }
                    return Err(listener_error(&error));
                }
            };
        }
        let saved = new.clone();
        self.blocking(move |app| app.db.save_settings(&saved))
            .await?
            .map_err(internal)?;
        *self.settings.write() = new.clone();
        self.core.set_tuning(tuning_of(&new));
        self.emit_status();
        tracing::info!(address = %new.listen_address, port = new.port, rebound, "đã lưu cấu hình");
        Ok(Response::SettingsSaved {
            status: Box::new(self.status()),
            listener_rebound: rebound,
        })
    }

    async fn update_account(
        self: &Arc<Self>,
        id: i64,
        enabled: Option<bool>,
        access: Option<fyle_shared::Access>,
        folder_path: Option<String>,
        limits: Option<AccountLimits>,
        mounts: Option<Vec<MountSpec>>,
    ) -> Result<Response, IpcError> {
        let (before, old, row) = self
            .blocking(move |app| {
                let before = app.db.account(id).map_err(account_db_error)?;
                // Kiểm tra mọi thứ trước khi ghi bất cứ gì.
                let folder = folder_path.as_deref().map(resolve_folder).transpose()?;
                let limits = limits
                    .map(|limits| normalize_limits(limits, &before.limits, now_ms()))
                    .transpose()?;
                let mounts = mounts
                    .map(|mounts| normalize_mounts(mounts, resolve_folder))
                    .transpose()?;
                let mut row = app
                    .db
                    .update_account(
                        id,
                        enabled,
                        access,
                        folder.as_deref(),
                        limits.as_ref(),
                        now_ms(),
                    )
                    .map_err(account_db_error)?;
                if let Some(mounts) = &mounts {
                    row = app
                        .db
                        .set_account_mounts(id, mounts, now_ms())
                        .map_err(account_db_error)?;
                }
                let old = app.core.accounts.get(id);
                app.sync_core_account(&row);
                if row.limits.quota_bytes.is_some() {
                    // Đo ngay để giao diện thấy dung lượng đang dùng cùng lúc với hạn mức mới.
                    app.measure_quota(id, Duration::ZERO, &mut Default::default());
                }
                Ok::<_, IpcError>((before, old, row))
            })
            .await??;

        // Thư mục chính hoặc danh sách thư mục bổ sung đổi: đường dẫn của máy khách trỏ sang
        // nơi khác, nên các phiên đang mở phải kết nối lại.
        let new = self.core.accounts.get(id);
        let layout_changed = match (&old, &new) {
            (Some(old), Some(new)) => layout_of(old) != layout_of(new),
            _ => false,
        };
        let disconnected = if before.enabled && !row.enabled {
            self.core.disconnect_account(id, EndReason::AccountDisabled)
        } else if layout_changed {
            self.core.disconnect_account(id, EndReason::AccountChanged)
        } else {
            // Giới hạn mới (hạn dùng, địa chỉ được phép) áp dụng ngay cho phiên đang mở.
            self.core.enforce_limits(id)
        };
        self.blocking(move |app| {
            if let (true, Some(old)) = (layout_changed, old) {
                // Bản tải dở nằm ở thư mục không còn phục vụ đường dẫn của nó thì hết ý nghĩa.
                app.discard_moved_pending(&old, new.as_deref());
            }
            app.refresh_folder_status();
            app.emit_accounts_and_folders();
        })
        .await?;
        tracing::info!(account = %row.username, enabled = row.enabled, access = ?row.access,
            folder = %row.folder_path, extra_folders = row.mounts.len(), disconnected,
            "đã cập nhật tài khoản");
        Ok(Response::Account {
            account: self.account_view_of(&row),
            disconnected_sessions: disconnected,
        })
    }

    /// Đưa chứng chỉ TLS mới vào các cổng FTP đang mở. Kết nối mới dùng chứng chỉ mới ngay;
    /// kết nối đang mở giữ chứng chỉ cũ tới khi đóng.
    async fn apply_tls(self: &Arc<Self>, material: TlsMaterial) -> Result<Response, IpcError> {
        self.ftp.set_tls(material);
        let serving = self.listener.status().state == ListenerState::Running;
        // Các cổng đang ở đúng địa chỉ chỉ đổi cấu hình, không mở lại.
        let _ = self.ftp.sync(&self.settings(), serving).await;
        self.emit_status();
        Ok(Response::Status {
            status: Box::new(self.status()),
        })
    }

    /// Lưu lượng của `days` ngày gần nhất (tính cả hôm nay), theo ngày địa phương của bên hỏi.
    fn traffic(&self, days: u32, utc_offset_minutes: i32) -> crate::db::DbResult<Traffic> {
        const DAY_MS: i64 = 86_400_000;
        let days = i64::from(days.clamp(1, 90));
        let offset_ms = i64::from(utc_offset_minutes.clamp(-14 * 60, 14 * 60)) * 60_000;
        let today = (now_ms() + offset_ms).div_euclid(DAY_MS);
        let first = today - days + 1;
        let rows = self.db.traffic(first * DAY_MS - offset_ms, offset_ms)?;
        let mut by_day: Vec<DayTraffic> = (first..=today)
            .map(|day| DayTraffic {
                day_start_ms: day * DAY_MS - offset_ms,
                ..DayTraffic::default()
            })
            .collect();
        for (day, direction, bytes, count) in rows.by_day {
            let Some(slot) = usize::try_from(day - first)
                .ok()
                .and_then(|at| by_day.get_mut(at))
            else {
                continue;
            };
            match direction {
                Direction::Upload => slot.upload_bytes += bytes,
                Direction::Download => slot.download_bytes += bytes,
            }
            slot.transfers += count;
        }
        let mut accounts: Vec<AccountTraffic> = Vec::new();
        for (username, direction, bytes, count) in rows.by_account {
            let at = match accounts.iter().position(|entry| entry.username == username) {
                Some(at) => at,
                None => {
                    accounts.push(AccountTraffic {
                        username,
                        ..AccountTraffic::default()
                    });
                    accounts.len() - 1
                }
            };
            match direction {
                Direction::Upload => accounts[at].upload_bytes += bytes,
                Direction::Download => accounts[at].download_bytes += bytes,
            }
            accounts[at].transfers += count;
        }
        accounts.sort_by(|a, b| {
            let total = |entry: &AccountTraffic| entry.upload_bytes + entry.download_bytes;
            total(b)
                .cmp(&total(a))
                .then_with(|| a.username.cmp(&b.username))
        });
        accounts.truncate(MAX_TRAFFIC_ACCOUNTS);
        Ok(Traffic {
            days: by_day,
            accounts,
        })
    }

    /// Cài đặt, thư mục và tài khoản hiện tại ở dạng sao lưu được.
    fn export_config(&self) -> Result<Backup, IpcError> {
        let rows = self.db.accounts().map_err(internal)?;
        let keys = self.db.account_keys().map_err(internal)?;
        let folders = self.db.folders().map_err(internal)?;
        Ok(Backup {
            format: BACKUP_FORMAT.to_string(),
            version: BACKUP_VERSION,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            created_at_ms: now_ms(),
            settings: self.settings(),
            folders: folders.into_iter().map(|folder| folder.path).collect(),
            accounts: rows
                .iter()
                .map(|row| BackupAccount {
                    username: row.username.clone(),
                    password_hash: row.password_hash.clone(),
                    enabled: row.enabled,
                    folder_path: row.folder_path.clone(),
                    access: row.access,
                    limits: row.limits.clone(),
                    guest: row.guest,
                    keys: keys
                        .iter()
                        .filter(|key| key.account_id == row.id)
                        .map(|key| key.public_key.clone())
                        .collect(),
                    mounts: row
                        .mounts
                        .iter()
                        .map(|mount| MountSpec {
                            name: mount.name.clone(),
                            folder_path: mount.folder_path.clone(),
                            access: mount.access,
                        })
                        .collect(),
                })
                .collect(),
        })
    }

    /// Thay toàn bộ tài khoản, thư mục và cài đặt bằng nội dung một bản sao lưu.
    async fn import_config(self: &Arc<Self>, backup: Backup) -> Result<Response, IpcError> {
        let invalid = |message: String| IpcError::new(codes::BACKUP_INVALID, message);
        if backup.format != BACKUP_FORMAT {
            return Err(invalid("This file is not a FyleServer backup".to_string()));
        }
        if backup.version == 0 || backup.version > BACKUP_VERSION {
            return Err(invalid(format!(
                "Backup format {} is not supported by this version of FyleServer",
                backup.version
            )));
        }
        let Backup {
            settings,
            folders,
            accounts,
            ..
        } = backup;
        let (plan, folders) = self
            .blocking(move |_| restore_plan(accounts, folders))
            .await??;
        let restored = plan.len() as u32;

        // Mọi phiên đang mở thuộc về cấu hình cũ: ngắt trước khi thay tài khoản.
        let old = self.core.accounts.all();
        let disconnected: u32 = old
            .iter()
            .map(|account| {
                self.core
                    .disconnect_account(account.id, EndReason::AccountChanged)
            })
            .sum();
        self.blocking(move |app| {
            for account in &old {
                app.discard_moved_pending(account, None);
            }
            app.db
                .replace_accounts(&plan, &folders, now_ms())
                .map_err(account_db_error)?;
            let rows = app.db.accounts().map_err(internal)?;
            let keys = app.db.account_keys().map_err(internal)?;
            app.core
                .accounts
                .replace_all(rows.iter().map(|row| core_account(row, &keys)).collect());
            app.refresh_folder_status();
            app.refresh_quota_usage();
            Ok::<_, IpcError>(())
        })
        .await??;

        // Cài đặt được áp dụng sau cùng. Nếu không hợp với máy này (địa chỉ không có, cổng đang
        // bị chiếm) thì giữ cài đặt hiện tại và báo lại cho người dùng.
        let settings_applied = match self.update_settings(settings).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(code = %error.code, detail = %error.message,
                    "không áp dụng được cài đặt trong bản sao lưu");
                false
            }
        };
        self.emit_accounts_and_folders();
        self.emit_status();
        tracing::info!(
            accounts = restored,
            settings_applied,
            disconnected,
            "đã khôi phục cấu hình từ bản sao lưu"
        );
        Ok(Response::Restored {
            accounts: restored,
            settings_applied,
            disconnected_sessions: disconnected,
        })
    }

    fn hooks_configured(&self) -> bool {
        let settings = self.settings.read();
        !settings.hook_command.trim().is_empty() || !settings.hook_url.trim().is_empty()
    }

    /// Chạy lần lượt hành động sau tải lên cho từng lượt trong hàng đợi.
    async fn hook_loop(self: Arc<Self>, mut queue: mpsc::Receiver<i64>) {
        while let Some(transfer_id) = queue.recv().await {
            // Máy khách như WinSCP tải lên bằng tên tạm rồi đổi sang tên cuối ngay sau đó:
            // đợi một nhịp để hành động nhận được tên cuối.
            tokio::time::sleep(HOOK_SETTLE).await;
            let app = self.clone();
            let _ = tokio::task::spawn_blocking(move || app.run_hooks(transfer_id)).await;
        }
    }

    fn run_hooks(&self, transfer_id: i64) {
        let Ok(Some(entry)) = self.db.history_entry(transfer_id) else {
            return;
        };
        let (command, url) = {
            let settings = self.settings.read();
            (
                settings.hook_command.trim().to_string(),
                settings.hook_url.trim().to_string(),
            )
        };
        let path = entry
            .renamed_to
            .clone()
            .unwrap_or_else(|| entry.path.clone());
        // Tên cuối nằm trong thư mục của tài khoản đang phục vụ đường dẫn đó.
        let account = entry.account_id.and_then(|id| self.core.accounts.get(id));
        let file = match (account, VPath::parse(&path)) {
            (Some(account), Ok(target)) if path != entry.path => {
                account.place(&target).sandbox.display(&target)
            }
            _ => entry.real_path.clone(),
        };
        let event = UploadEvent {
            event: "upload_completed",
            file,
            path,
            username: entry.username.clone(),
            client: entry.client_addr.clone(),
            protocol: entry.protocol.clone(),
            bytes: entry.start_offset + entry.bytes,
            finished_at_ms: entry.finished_at_ms.unwrap_or_else(now_ms),
        };
        if !command.is_empty() {
            let result = hooks::run_command(&command, &event, HOOK_TIMEOUT);
            if result.ok {
                tracing::info!(transfer = transfer_id, file = %event.file, "đã chạy lệnh sau tải lên");
            } else {
                tracing::warn!(transfer = transfer_id, file = %event.file, detail = %result.detail,
                    "lệnh sau tải lên thất bại");
            }
        }
        if !url.is_empty() {
            let result = hooks::post_webhook(&url, &event, HOOK_TIMEOUT);
            if result.ok {
                tracing::info!(transfer = transfer_id, file = %event.file, "đã gọi webhook sau tải lên");
            } else {
                tracing::warn!(transfer = transfer_id, file = %event.file, detail = %result.detail,
                    "gọi webhook sau tải lên thất bại");
            }
        }
    }

    /// Xóa các tài khoản khách đã hết hạn quá thời gian lưu lại (chặn). Trả `true` nếu có
    /// tài khoản bị xóa.
    pub fn purge_expired_guests(&self) -> bool {
        let Ok(due) = self.db.expired_guests(now_ms() - GUEST_RETENTION_MS) else {
            return false;
        };
        let mut purged = false;
        for row in due {
            if self.db.delete_account(row.id).is_err() {
                continue;
            }
            let removed = self.core.accounts.remove(row.id);
            self.core
                .disconnect_account(row.id, EndReason::AccountDeleted);
            if let Some(removed) = removed {
                self.discard_moved_pending(&removed, None);
            }
            tracing::info!(account = %row.username, "đã xóa tài khoản khách hết hạn");
            purged = true;
        }
        purged
    }

    /// Xóa các bản tải dở không hoạt động của tài khoản `old` cùng tệp tạm của chúng, trừ
    /// những bản mà theo cấu hình mới `new` vẫn do đúng thư mục cũ phục vụ.
    fn discard_moved_pending(&self, old: &Account, new: Option<&Account>) {
        for pending in self.core.uploads.idle_of_account(old.id) {
            let Ok(target) = VPath::parse(&pending.path) else {
                continue;
            };
            let sandbox = old.place(&target).sandbox;
            if new.is_some_and(|new| new.place(&target).sandbox == sandbox) {
                continue;
            }
            self.discard_pending(&sandbox, &pending);
        }
        self.core.registry.bump();
    }

    fn discard_pending(&self, sandbox: &Sandbox, pending: &PendingUpload) {
        let Ok(target) = VPath::parse(&pending.path) else {
            return;
        };
        if let Ok(staging) = target.with_file_name(&pending.staging_name) {
            match sandbox.remove_file(&staging) {
                Ok(()) => {}
                Err(error) if error.kind == FsErrorKind::NotFound => {}
                Err(error) => {
                    tracing::warn!(pending = %pending.id, error = %error, "không xóa được tệp tạm")
                }
            }
        }
        self.core.uploads.remove(pending.account_id, &target);
    }

    /// Dọn các bản tải dở quá hạn.
    fn purge_stale_pending(&self) {
        let cutoff = now_ms() - PENDING_TTL_MS;
        let stale = self.core.uploads.stale(cutoff);
        if stale.is_empty() {
            return;
        }
        for pending in &stale {
            let target = VPath::parse(&pending.path);
            match (self.core.accounts.get(pending.account_id), target) {
                (Some(account), Ok(target)) => {
                    self.discard_pending(&account.place(&target).sandbox, pending)
                }
                (None, Ok(target)) => {
                    self.core.uploads.remove(pending.account_id, &target);
                }
                (_, Err(_)) => {}
            }
        }
        tracing::info!(count = stale.len(), "đã dọn các bản tải lên dở quá hạn");
        self.core.registry.bump();
    }

    async fn core_event_loop(self: Arc<Self>, mut events: mpsc::UnboundedReceiver<CoreEvent>) {
        while let Some(event) = events.recv().await {
            match event {
                CoreEvent::SessionOpened {
                    session_id,
                    client_addr,
                } => tracing::debug!(session = session_id, client = %client_addr, "kết nối mới"),
                CoreEvent::LoginSucceeded {
                    session_id,
                    account_id,
                    username,
                    client_addr,
                } => {
                    tracing::info!(session = session_id, user = %username, client = %client_addr, "đăng nhập thành công");
                    if let Err(err) = self.db.touch_login(account_id, now_ms()) {
                        tracing::warn!(error = %err, "không ghi được thời điểm đăng nhập");
                    }
                    if let Ok(accounts) = self.accounts_view() {
                        self.emit(Event::Accounts { accounts });
                    }
                }
                CoreEvent::LoginFailed {
                    session_id,
                    username,
                    client_addr,
                    failure,
                    blocked_now,
                } => {
                    tracing::warn!(session = session_id, user = %username, client = %client_addr,
                        reason = ?failure, blocked_now, "đăng nhập thất bại");
                    if blocked_now {
                        // Giao diện hiện ngay địa chỉ vừa bị khóa.
                        self.core.registry.bump();
                    }
                }
                CoreEvent::SessionClosed {
                    session_id,
                    client_addr,
                    username,
                    reason,
                } => {
                    tracing::info!(session = session_id, client = %client_addr,
                        user = username.as_deref().unwrap_or("-"), reason = ?reason, "phiên kết thúc");
                }
                CoreEvent::TransferStarted(record) => {
                    tracing::info!(transfer = record.id, session = record.session_id, user = %record.username,
                        direction = ?record.direction, path = %record.path, "bắt đầu truyền");
                    if let Err(err) = self.db.insert_transfer(&record) {
                        tracing::error!(error = %err, "không ghi được lịch sử truyền");
                    }
                }
                CoreEvent::TransferFinished(record) => {
                    tracing::info!(transfer = record.id, session = record.session_id, user = %record.username,
                        direction = ?record.direction, path = %record.path, bytes = record.bytes,
                        status = ?record.status, reason = record.reason_code.as_deref().unwrap_or("-"),
                        "kết thúc truyền");
                    let uploaded = record.direction == fyle_shared::Direction::Upload
                        && record.status == fyle_shared::TransferStatus::Completed;
                    if uploaded
                        && self.hooks_configured()
                        && self.hook_queue.try_send(record.id).is_err()
                    {
                        tracing::warn!(
                            transfer = record.id,
                            "hàng đợi hành động sau tải lên đã đầy: bỏ qua lượt này"
                        );
                    }
                    match self.db.finish_transfer(&record) {
                        Ok(Some(entry)) => self.emit(Event::History {
                            entry: Box::new(entry),
                        }),
                        Ok(None) => {}
                        Err(err) => tracing::error!(error = %err, "không ghi được lịch sử truyền"),
                    }
                }
                CoreEvent::Renamed {
                    account_id,
                    from,
                    to,
                } => {
                    let since = now_ms() - RENAME_WINDOW_MS;
                    match self.db.mark_renamed(account_id, &from, &to, since) {
                        Ok(Some(entry)) => {
                            tracing::info!(transfer = entry.id, from = %from, to = %to,
                                "máy khách đổi tệp vừa tải lên sang tên cuối");
                            self.emit(Event::History {
                                entry: Box::new(entry),
                            });
                        }
                        Ok(None) => {}
                        Err(err) => tracing::warn!(error = %err, "không cập nhật được lịch sử"),
                    }
                }
            }
        }
    }

    /// Đẩy trạng thái tức thời cho giao diện, giới hạn tần suất để danh sách vẫn
    /// mượt khi có nhiều tệp truyền đồng thời.
    async fn live_push_loop(self: Arc<Self>) {
        let mut version = self.core.registry.subscribe();
        loop {
            if version.changed().await.is_err() {
                break;
            }
            self.emit(Event::Live { live: self.live() });
            tokio::time::sleep(LIVE_PUSH_INTERVAL).await;
        }
    }

    async fn listener_status_loop(self: Arc<Self>) {
        let mut status = self.listener.subscribe();
        let mut ftp = self.ftp.subscribe();
        loop {
            let changed = tokio::select! {
                changed = status.changed() => changed,
                changed = ftp.changed() => changed,
            };
            if changed.is_err() {
                break;
            }
            // Listener SFTP tự dừng (hết phiên đang đợi) thì cổng FTP cũng về trạng thái nghỉ.
            self.emit_status();
        }
    }

    async fn maintenance_loop(self: Arc<Self>) {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let started = Instant::now();
        let (mut last_reap, mut last_slow, mut last_hourly) = (started, started, started);
        loop {
            tick.tick().await;
            self.core.registry.sample_speeds();
            let now = Instant::now();
            if now.duration_since(last_reap) >= Duration::from_secs(5) {
                last_reap = now;
                self.core.reap_idle();
            }
            if now.duration_since(last_slow) >= Duration::from_secs(30) {
                last_slow = now;
                let lockout = self.core.tuning().login_lockout;
                self.core.limiter.sweep(now, lockout);
                if self.core.limiter.tracked() > 0 {
                    // Để giao diện cập nhật thời gian khóa còn lại và các địa chỉ vừa hết khóa.
                    self.core.registry.bump();
                }
                self.listener.refresh_hosts().await;
                let app = self.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if app.refresh_folder_status() {
                        if let Ok(folders) = app.folders_view() {
                            app.emit(Event::Folders { folders });
                        }
                    }
                    let purged = app.purge_expired_guests();
                    if purged || app.refresh_quota_usage() {
                        app.emit_accounts_and_folders();
                    }
                })
                .await;
            }
            if now.duration_since(last_hourly) >= Duration::from_secs(3600) {
                last_hourly = now;
                let app = self.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    app.purge_stale_pending();
                    let _ = app.db.prune_history(HISTORY_KEEP);
                })
                .await;
            }
        }
    }

    /// Dừng service: ngắt mọi phiên ngay và chờ lịch sử được ghi xong.
    pub async fn shutdown(self: &Arc<Self>) {
        tracing::info!("service đang dừng");
        let _ = self.ftp.sync(&self.settings(), false).await;
        self.listener.stop(fyle_shared::StopMode::Immediate).await;
        // Cho vòng xử lý sự kiện ghi nốt các lượt truyền vừa bị ngắt.
        tokio::time::sleep(Duration::from_millis(300)).await;
        for task in self.tasks.lock().drain(..) {
            task.abort();
        }
    }
}

fn listener_error(error: &fyle_shared::ListenerError) -> IpcError {
    let (code, field) = match error.code {
        ListenerErrorCode::PortInUse => (codes::PORT_IN_USE, Some("port")),
        ListenerErrorCode::AddressUnavailable | ListenerErrorCode::InvalidAddress => {
            (codes::ADDRESS_UNAVAILABLE, Some("listen_address"))
        }
        ListenerErrorCode::AccessDenied => (codes::BIND_DENIED, Some("port")),
        ListenerErrorCode::Other => (codes::LISTENER_FAILED, None),
    };
    listener_error_as(error, code, field)
}

fn listener_error_as(
    error: &fyle_shared::ListenerError,
    code: &str,
    field: Option<&str>,
) -> IpcError {
    let holder = error
        .holder
        .as_ref()
        .map(|holder| match &holder.process_name {
            Some(name) => format!(" (in use by {name}, PID {})", holder.pid),
            None => format!(" (in use by PID {})", holder.pid),
        })
        .unwrap_or_default();
    IpcError {
        code: code.to_string(),
        message: format!(
            "{}:{} - {}{holder}",
            error.address, error.port, error.message
        ),
        field: field.map(str::to_string),
    }
}
