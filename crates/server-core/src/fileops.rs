//! Thao tác tệp dùng chung cho mọi giao thức (SFTP, FTP/FTPS).
//!
//! Các quy tắc về tải lên qua tệp tạm, tải dở, quyền ghi độc quyền và những tên
//! bị ẩn nằm ở đây, để mọi giao thức có cùng một hành vi và cùng một lớp chặn:
//!
//! * Tệp mới, hoặc tệp bị ghi đè, được ghi vào tệp tạm cùng thư mục và chỉ được
//!   công bố dưới tên đích khi lượt tải lên kết thúc thành công.
//! * Tệp đã có được mở ghi mà không ghi đè thì ghi tại chỗ.
//! * Tài khoản đang tải thấy bản dở của chính mình dưới tên đích; tài khoản khác
//!   chỉ thấy bản đã công bố.
//! * Hai phiên không thể cùng ghi một tệp đích.
//!
//! Mọi hàm ở đây đều chặn (gọi hệ thống tệp): gọi từ `spawn_blocking`.

use std::collections::HashSet;
use std::fs::File;
use std::os::windows::fs::FileExt;
use std::time::Duration;

use fyle_shared::TransferStatus;

use crate::accounts::{path_within, Account, Mount, Place};
use crate::registry::{now_ms, CoreEvent, EndReason, Registry, TransferState};
use crate::server::Core;
use crate::uploads::{ClaimGuard, PendingUpload};
use crate::vpath::{fold_case, is_staging_name, validate_component, VPath};
use crate::winfs::{self, DirEntry, DirReader, FsError, FsErrorKind, FsResult, Meta, Sandbox};

const QUOTA_MESSAGE: &str = "The account's storage quota has been reached";
const SHARED_FOLDER_MESSAGE: &str =
    "This is one of the account's shared folders: it cannot be removed, renamed or replaced";
/// Số liệu dung lượng cũ hơn mức này được quét lại khi có lượt tải lên mới, để tính cả
/// những thay đổi do chương trình khác gây ra trong thư mục.
const USAGE_MAX_AGE: Duration = Duration::from_secs(60);

/// Lý do một lượt truyền thất bại, ghi vào lịch sử.
#[derive(Clone, Debug)]
pub struct Failure {
    pub code: &'static str,
    pub detail: String,
}

impl Failure {
    pub fn from_fs(error: &FsError) -> Self {
        let code = match error.kind {
            FsErrorKind::DiskFull => "disk_full",
            FsErrorKind::AccessDenied => "access_denied",
            FsErrorKind::Busy => "target_busy",
            FsErrorKind::TooLarge => "file_too_large",
            FsErrorKind::NotFound | FsErrorKind::Blocked | FsErrorKind::NotADirectory => {
                "path_unavailable"
            }
            _ => "io_error",
        };
        Self {
            code,
            detail: error.to_string(),
        }
    }

    /// Thư mục của tài khoản đã chạm hạn mức dung lượng.
    pub fn quota_exceeded() -> Self {
        Self {
            code: "quota_exceeded",
            detail: QUOTA_MESSAGE.to_string(),
        }
    }

    /// Quyền ghi bị thu hồi trong lúc tệp đang được tải lên.
    pub fn permission_revoked(detail: &str) -> Self {
        Self {
            code: "permission_revoked",
            detail: detail.to_string(),
        }
    }
}

/// Lỗi của một thao tác tệp, chưa gắn với mã trả lời của giao thức nào.
#[derive(Debug)]
pub enum OpError {
    Fs(FsError),
    /// Tệp đang được một phiên khác ghi.
    Busy,
    AlreadyExists,
    IsDirectory,
    /// Tên trùng với tệp tạm nội bộ của máy chủ.
    ReservedName,
    NotFound,
    /// Tệp mang thuộc tính chỉ đọc trên máy chủ.
    ReadOnlyFile,
    /// Bản tải dở chưa hoàn tất nên chưa đổi tên được.
    IncompleteUpload,
    InvalidName,
    /// Không lưu được trạng thái tải lên.
    StateStore,
    /// Thao tác không áp dụng cho thư mục gốc; kèm thông điệp cho máy khách.
    Root(&'static str),
    /// Thư mục của tài khoản đã chạm hạn mức dung lượng.
    QuotaExceeded,
    /// Tài khoản chỉ có quyền đọc trên thư mục chứa đường dẫn này.
    ReadOnly,
    /// Nguồn và đích của lượt đổi tên nằm ở hai thư mục được cấp khác nhau.
    CrossFolder,
}

impl From<FsError> for OpError {
    fn from(error: FsError) -> Self {
        OpError::Fs(error)
    }
}

impl OpError {
    /// Thông điệp tiếng Anh gửi cho máy khách.
    pub fn client_message(&self) -> String {
        match self {
            OpError::Fs(error) => error.client_message(),
            OpError::Busy => "The file is being written by another session".to_string(),
            OpError::AlreadyExists => "File already exists".to_string(),
            OpError::IsDirectory => "Is a directory".to_string(),
            OpError::ReservedName => "This file name is reserved by the server".to_string(),
            OpError::NotFound => "No such file or directory".to_string(),
            OpError::ReadOnlyFile => "The file is read-only on the server".to_string(),
            OpError::IncompleteUpload => {
                "This upload is incomplete: resume or delete it before renaming".to_string()
            }
            OpError::InvalidName => "Invalid file name".to_string(),
            OpError::StateStore => "The server could not record the upload state".to_string(),
            OpError::Root(message) => (*message).to_string(),
            OpError::QuotaExceeded => QUOTA_MESSAGE.to_string(),
            OpError::ReadOnly => "This account has read-only access".to_string(),
            OpError::CrossFolder => {
                "Items cannot be moved from one shared folder to another".to_string()
            }
        }
    }
}

pub type OpResult<T> = Result<T, OpError>;

/// Tài khoản phải có quyền ghi trên thư mục này.
fn require_write(place: &Place) -> OpResult<()> {
    if place.access.can_write() {
        Ok(())
    } else {
        Err(OpError::ReadOnly)
    }
}

/// Cách mở một tệp để ghi.
#[derive(Clone, Copy, Debug, Default)]
pub struct WriteMode {
    /// Tạo tệp nếu chưa có.
    pub create: bool,
    /// Bỏ nội dung cũ: tệp được ghi lại từ đầu qua tệp tạm.
    pub truncate: bool,
    /// Thất bại nếu tệp đã tồn tại (chỉ có nghĩa cùng `create`).
    pub exclusive: bool,
    /// Mở tệp đã có để vừa đọc vừa ghi.
    pub also_read: bool,
}

pub enum Opened {
    /// Chỉ đọc: một lượt tải xuống.
    Read { file: File, meta: Meta },
    /// Ghi thẳng vào tệp đã có.
    InPlace {
        file: File,
        meta: Meta,
        claim: ClaimGuard,
    },
    /// Ghi vào tệp tạm, công bố thành `target_name` khi hoàn tất.
    Staged {
        file: File,
        claim: ClaimGuard,
        target_name: String,
        replace: bool,
        /// Số byte đã có sẵn trong tệp tạm khi tiếp tục một lượt tải dở.
        resumed_bytes: u64,
    },
}

/// Một thành phần của đường dẫn là tệp tạm nội bộ của FyleServer.
pub fn hidden_leaf(path: &VPath) -> bool {
    path.components().iter().any(|part| is_staging_name(part))
}

/// Mục thư mục có được đưa cho máy khách không.
pub fn is_visible(entry: &DirEntry) -> bool {
    !entry.is_link() && !is_staging_name(&entry.name) && validate_component(&entry.name).is_ok()
}

pub fn open_for_read(
    core: &Core,
    place: &Place,
    account_id: i64,
    path: &VPath,
) -> OpResult<Opened> {
    let sandbox = &place.sandbox;
    if sandbox.is_root(path) {
        return Err(OpError::IsDirectory);
    }
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    // Tài khoản đang có bản tải dở cho tên này thì đọc đúng bản đó.
    if let Some((pending, active)) = core.uploads.get(account_id, path) {
        if let Ok(staging) = path.with_file_name(&pending.staging_name) {
            match sandbox.open_read(&staging) {
                Ok((file, meta)) => return Ok(Opened::Read { file, meta }),
                Err(error) if error.kind == FsErrorKind::NotFound && !active => {
                    core.uploads.remove(account_id, path);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    let (file, meta) = sandbox.open_read(path)?;
    Ok(Opened::Read { file, meta })
}

pub fn open_for_write(
    core: &Core,
    place: &Place,
    account_id: i64,
    path: &VPath,
    mode: WriteMode,
) -> OpResult<Opened> {
    require_write(place)?;
    let sandbox = &place.sandbox;
    if sandbox.is_root(path) {
        return Err(OpError::IsDirectory);
    }
    let target_name = path.file_name().ok_or(OpError::IsDirectory)?.to_string();
    if hidden_leaf(path) {
        return Err(OpError::ReservedName);
    }
    let exclusive = mode.create && mode.exclusive;
    if quota_reached(core, account_id) {
        return Err(OpError::QuotaExceeded);
    }

    // Quy tắc "hai phiên cùng ghi một đích": phiên đến sau bị từ chối ngay.
    let claim = core
        .uploads
        .claim(sandbox.real_key(path))
        .ok_or(OpError::Busy)?;

    if let Some((pending, active)) = core.uploads.get(account_id, path) {
        if active {
            return Err(OpError::Busy);
        }
        if exclusive {
            return Err(OpError::AlreadyExists);
        }
        let staging = path
            .with_file_name(&pending.staging_name)
            .map_err(|_| OpError::InvalidName)?;
        if mode.truncate {
            // Máy khách muốn tải lại từ đầu: bỏ phần dở cũ.
            discard_pending(core, sandbox, account_id, path, &pending);
        } else {
            match sandbox.open_staging(&staging) {
                Ok((file, meta)) => {
                    core.uploads.resume(account_id, path);
                    return Ok(Opened::Staged {
                        file,
                        claim,
                        target_name,
                        replace: true,
                        resumed_bytes: meta.size,
                    });
                }
                Err(error) if error.kind == FsErrorKind::NotFound => {
                    // Tệp tạm đã bị xóa ngoài FyleServer: coi như chưa có gì.
                    core.uploads.remove(account_id, path);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    let replace = match sandbox.stat(path) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(OpError::IsDirectory);
            }
            if exclusive {
                return Err(OpError::AlreadyExists);
            }
            if meta.is_readonly() {
                return Err(OpError::ReadOnlyFile);
            }
            if !mode.truncate {
                let (file, meta) = sandbox.open_write_existing(path, mode.also_read)?;
                return Ok(Opened::InPlace { file, meta, claim });
            }
            true
        }
        Err(error) if error.kind == FsErrorKind::NotFound && !error.at_root => {
            if !mode.create {
                return Err(error.into());
            }
            !exclusive
        }
        Err(error) => return Err(error.into()),
    };

    let pending = PendingUpload::new(account_id, path);
    let staging = path
        .with_file_name(&pending.staging_name)
        .map_err(|_| OpError::InvalidName)?;
    let file = sandbox.create_new_file(&staging)?;
    if let Err(error) = core.uploads.begin(pending) {
        let _ = winfs::delete_open_file(&file);
        tracing::error!(error = %error, "không lưu được trạng thái tải lên");
        return Err(OpError::StateStore);
    }
    Ok(Opened::Staged {
        file,
        claim,
        target_name,
        replace,
        resumed_bytes: 0,
    })
}

/// Tài khoản có hạn mức và các thư mục của nó đã dùng hết hạn mức đó. Hạn mức tính gộp
/// trên mọi thư mục được cấp cho tài khoản; số liệu cũ được quét lại (chặn).
fn quota_reached(core: &Core, account_id: i64) -> bool {
    let Some(account) = core.accounts.get(account_id) else {
        return false;
    };
    let Some(quota) = account.limits.quota_bytes else {
        return false;
    };
    let mut used = 0u64;
    for root in account.quota_roots() {
        let usage = core.usage.of(root);
        usage.refresh(root, USAGE_MAX_AGE);
        used = used.saturating_add(usage.bytes());
    }
    used >= quota
}

/// Có tệp vừa bị xóa, thay thế hoặc cắt ngắn trong thư mục này: dung lượng của các thư mục
/// có hạn mức liên quan được quét lại ở lần kiểm tra kế tiếp.
pub fn usage_changed(core: &Core, sandbox: &Sandbox) {
    core.usage.mark_dirty_near(sandbox.root_path());
}

/// Kiểm tra ngay trước mỗi lần ghi dữ liệu tải lên vào `path`: tài khoản còn quyền ghi ở
/// đúng thư mục đang nhận tệp, và `bytes` sắp ghi không làm tài khoản vượt hạn mức. Không chặn.
pub fn charge_write(
    core: &Core,
    sandbox: &Sandbox,
    account_id: i64,
    path: &VPath,
    bytes: u64,
) -> Result<(), Failure> {
    // Thư mục có thể vừa bị gỡ khỏi tài khoản, đổi quyền hoặc trỏ sang nơi khác.
    let account = core.accounts.get(account_id).filter(|account| {
        let place = account.place(path);
        account.usable(now_ms()) && place.access.can_write() && place.sandbox == *sandbox
    });
    let Some(account) = account else {
        return Err(Failure::permission_revoked(
            "Write access was revoked while the file was being uploaded",
        ));
    };
    let Some(quota) = account.limits.quota_bytes else {
        return Ok(());
    };
    // Byte mới được ghi nhận vào thư mục ngoài cùng chứa nơi đang ghi; phần còn lại của hạn
    // mức là hạn mức trừ đi dung lượng ở các thư mục khác của tài khoản.
    let roots = account.quota_roots();
    let home = roots
        .iter()
        .copied()
        .find(|root| path_within(sandbox.root_path(), root))
        .unwrap_or(sandbox.root_path());
    let elsewhere = roots
        .iter()
        .filter(|root| **root != home)
        .fold(0u64, |sum, root| {
            sum.saturating_add(core.usage.of(root).bytes())
        });
    if core
        .usage
        .of(home)
        .reserve(bytes, quota.saturating_sub(elsewhere))
    {
        Ok(())
    } else {
        Err(Failure::quota_exceeded())
    }
}

/// Bỏ một bản tải dở không còn ai ghi: xóa tệp tạm và trạng thái đã lưu.
pub fn discard_pending(
    core: &Core,
    sandbox: &Sandbox,
    account_id: i64,
    target: &VPath,
    pending: &PendingUpload,
) {
    if let Ok(staging) = target.with_file_name(&pending.staging_name) {
        if let Err(error) = sandbox.remove_file(&staging) {
            if error.kind != FsErrorKind::NotFound {
                tracing::warn!(pending = %pending.id, error = %error, "không xóa được tệp tạm");
            }
        }
    }
    core.uploads.remove(account_id, target);
    usage_changed(core, sandbox);
}

pub fn staged_meta(sandbox: &Sandbox, target: &VPath, pending: &PendingUpload) -> Option<Meta> {
    let staging = target.with_file_name(&pending.staging_name).ok()?;
    sandbox.stat(&staging).ok()
}

/// Đường dẫn thật mà máy khách đang nhìn thấy dưới tên `path`: tệp tạm của bản
/// tải dở nếu tài khoản có một bản cho tên này, nếu không là chính `path`.
fn visible_target(core: &Core, sandbox: &Sandbox, account_id: i64, path: &VPath) -> VPath {
    core.uploads
        .get(account_id, path)
        .and_then(|(pending, _)| {
            let staging = path.with_file_name(&pending.staging_name).ok()?;
            sandbox.stat(&staging).ok().map(|_| staging)
        })
        .unwrap_or_else(|| path.clone())
}

/// Thông tin của một tệp hoặc thư mục như tài khoản nhìn thấy.
pub fn stat(core: &Core, place: &Place, account_id: i64, path: &VPath) -> OpResult<Meta> {
    let sandbox = &place.sandbox;
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    if let Some((pending, _)) = core.uploads.get(account_id, path) {
        if let Some(meta) = staged_meta(sandbox, path, &pending) {
            return Ok(meta);
        }
    }
    Ok(sandbox.stat(path)?)
}

/// Đặt kích thước và thời gian của một tệp như tài khoản nhìn thấy.
pub fn set_attrs(
    core: &Core,
    place: &Place,
    account_id: i64,
    path: &VPath,
    size: Option<u64>,
    accessed: Option<i64>,
    modified: Option<i64>,
) -> OpResult<()> {
    require_write(place)?;
    let sandbox = &place.sandbox;
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    // Bản tải dở của chính tài khoản là "tệp" mà máy khách đang nhìn thấy.
    let target = visible_target(core, sandbox, account_id, path);
    if let Some(size) = size {
        sandbox.truncate(&target, size)?;
        usage_changed(core, sandbox);
    }
    if accessed.is_some() || modified.is_some() {
        sandbox.set_times(&target, accessed, modified)?;
    }
    Ok(())
}

/// Nội dung một thư mục như tài khoản nhìn thấy: các mục thật được phép hiển thị,
/// rồi tới các bản tải dở của chính tài khoản dưới tên đích. Ở thư mục gốc còn có các
/// thư mục bổ sung của tài khoản, che thư mục thật trùng tên.
pub struct Listing {
    reader: Option<DirReader>,
    overlay: Vec<DirEntry>,
    overlay_names: HashSet<String>,
    dir_meta: Meta,
}

impl Listing {
    /// Thông tin của chính thư mục.
    pub fn dir_meta(&self) -> &Meta {
        &self.dir_meta
    }

    /// Lô mục kế tiếp. Lô rỗng nghĩa là đã hết.
    pub fn next_batch(&mut self) -> FsResult<Vec<DirEntry>> {
        loop {
            let Some(reader) = self.reader.as_mut() else {
                return Ok(std::mem::take(&mut self.overlay));
            };
            let batch = reader.next_batch()?;
            if batch.is_empty() {
                self.reader = None;
                continue;
            }
            let visible: Vec<DirEntry> = batch
                .into_iter()
                .filter(|entry| {
                    is_visible(entry) && !self.overlay_names.contains(&fold_case(&entry.name))
                })
                .collect();
            if !visible.is_empty() {
                return Ok(visible);
            }
        }
    }
}

/// Mục đại diện cho một thư mục bổ sung của tài khoản trong danh sách của `/`.
fn mount_entry(mount: &Mount) -> DirEntry {
    let meta = Sandbox::new(&mount.root).stat(&VPath::root()).ok();
    DirEntry {
        name: mount.name.clone(),
        attributes: winfs::FILE_ATTRIBUTE_DIRECTORY,
        size: 0,
        modified: meta.as_ref().map_or(0, |meta| meta.modified),
        accessed: meta.as_ref().map_or(0, |meta| meta.accessed),
        reparse_tag: None,
    }
}

pub fn open_listing(
    core: &Core,
    place: &Place,
    account_id: i64,
    path: &VPath,
) -> OpResult<Listing> {
    let sandbox = &place.sandbox;
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    let pendings = core.uploads.in_dir(account_id, path);
    let reader = sandbox.open_dir(path)?;
    let mut overlay: Vec<DirEntry> = pendings
        .iter()
        .filter_map(|pending| {
            let target = VPath::parse(&pending.path).ok()?;
            let meta = staged_meta(sandbox, &target, pending)?;
            Some(DirEntry {
                name: target.file_name()?.to_string(),
                attributes: meta.attributes,
                size: meta.size,
                modified: meta.modified,
                accessed: meta.accessed,
                reparse_tag: None,
            })
        })
        .collect();
    if path.is_root() {
        if let Some(account) = core.accounts.get(account_id) {
            overlay.retain(|entry| account.mount_named(&entry.name).is_none());
            overlay.extend(account.mounts.iter().map(mount_entry));
        }
    }
    Ok(Listing {
        overlay_names: overlay.iter().map(|entry| fold_case(&entry.name)).collect(),
        overlay,
        dir_meta: reader.meta().clone(),
        reader: Some(reader),
    })
}

pub fn remove_file(core: &Core, place: &Place, account_id: i64, path: &VPath) -> OpResult<()> {
    require_write(place)?;
    let sandbox = &place.sandbox;
    if sandbox.is_root(path) {
        return Err(OpError::IsDirectory);
    }
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    if core.uploads.is_claimed(&sandbox.real_key(path)) {
        return Err(OpError::Busy);
    }
    let had_pending = match core.uploads.get(account_id, path) {
        Some((pending, _)) => {
            discard_pending(core, sandbox, account_id, path, &pending);
            true
        }
        None => false,
    };
    let result = match sandbox.remove_file(path) {
        // Chỉ có bản tải dở, chưa từng được công bố.
        Err(error) if had_pending && error.kind == FsErrorKind::NotFound => Ok(()),
        other => other,
    };
    usage_changed(core, sandbox);
    core.registry.bump();
    Ok(result?)
}

pub fn make_dir(core: &Core, place: &Place, account_id: i64, path: &VPath) -> OpResult<()> {
    require_write(place)?;
    let sandbox = &place.sandbox;
    if sandbox.is_root(path) {
        return Err(OpError::AlreadyExists);
    }
    if hidden_leaf(path) {
        return Err(OpError::ReservedName);
    }
    if core.uploads.get(account_id, path).is_some() {
        return Err(OpError::AlreadyExists);
    }
    Ok(sandbox.create_dir(path)?)
}

pub fn remove_dir(core: &Core, place: &Place, path: &VPath) -> OpResult<()> {
    require_write(place)?;
    let sandbox = &place.sandbox;
    if path.is_root() {
        return Err(OpError::Root("The root folder cannot be removed"));
    }
    if sandbox.is_root(path) {
        return Err(OpError::Root(SHARED_FOLDER_MESSAGE));
    }
    if hidden_leaf(path) {
        return Err(OpError::NotFound);
    }
    match sandbox.remove_dir(path) {
        Err(error) if error.kind == FsErrorKind::NotEmpty => {
            // Máy khách thấy thư mục rỗng vì tệp tạm bị ẩn. Nếu chỉ còn các bản
            // tải dở không ai đang ghi thì dọn chúng rồi xóa thư mục.
            if purge_idle_staging(core, sandbox, path) {
                Ok(sandbox.remove_dir(path)?)
            } else {
                Err(error.into())
            }
        }
        other => Ok(other?),
    }
}

/// Đổi tên hoặc di chuyển. Với `replace`, tệp đích đã có bị thay thế.
pub fn rename(
    core: &Core,
    account: &Account,
    from: &VPath,
    to: &VPath,
    replace: bool,
) -> OpResult<()> {
    let account_id = account.id;
    let (place, target_place) = (account.place(from), account.place(to));
    require_write(&place)?;
    let sandbox = &place.sandbox;
    if from.is_root() || to.is_root() {
        return Err(OpError::Root("The root folder cannot be renamed"));
    }
    if sandbox.is_root(from) || target_place.sandbox.is_root(to) {
        return Err(OpError::Root(SHARED_FOLDER_MESSAGE));
    }
    if target_place.sandbox != *sandbox {
        return Err(OpError::CrossFolder);
    }
    if hidden_leaf(from) {
        return Err(OpError::NotFound);
    }
    if hidden_leaf(to) {
        return Err(OpError::ReservedName);
    }
    if from == to {
        return Ok(());
    }
    let uploads = &core.uploads;
    if uploads.is_claimed(&sandbox.real_key(from)) || uploads.is_claimed(&sandbox.real_key(to)) {
        return Err(OpError::Busy);
    }
    if uploads.get(account_id, from).is_some() {
        return Err(OpError::IncompleteUpload);
    }
    let target_pending = uploads.get(account_id, to);
    if target_pending.is_some() && !replace {
        return Err(OpError::AlreadyExists);
    }
    if let Some((pending, _)) = target_pending {
        discard_pending(core, sandbox, account_id, to, &pending);
    }
    sandbox.rename(from, to, replace)?;
    usage_changed(core, sandbox);
    core.registry.emit(CoreEvent::Renamed {
        account_id,
        from: from.to_string(),
        to: to.to_string(),
    });
    Ok(())
}

/// Xóa các tệp tạm không hoạt động trong một thư mục nếu thư mục không còn gì khác.
pub fn purge_idle_staging(core: &Core, sandbox: &Sandbox, dir: &VPath) -> bool {
    let Ok(mut reader) = sandbox.open_dir(dir) else {
        return false;
    };
    let mut staging = Vec::new();
    loop {
        match reader.next_batch() {
            Ok(batch) if batch.is_empty() => break,
            Ok(batch) => {
                for entry in batch {
                    if entry.is_dir() || !is_staging_name(&entry.name) {
                        return false;
                    }
                    staging.push(entry.name);
                }
            }
            Err(_) => return false,
        }
    }
    drop(reader);
    let Some(paths) = staging
        .iter()
        .map(|name| dir.join(name).ok())
        .collect::<Option<Vec<VPath>>>()
    else {
        return false;
    };
    // Tệp tạm đang được ghi bị từ chối chia sẻ nên không xóa được: dừng lại, giữ thư mục.
    for path in &paths {
        if sandbox.remove_file(path).is_err() {
            return false;
        }
    }
    usage_changed(core, sandbox);
    core.registry.bump();
    true
}

/// Một lượt tải lên qua tệp tạm đang mở.
pub struct StagedUpload<'a> {
    pub account_id: i64,
    /// Thư mục được cấp đang nhận tệp.
    pub sandbox: &'a Sandbox,
    /// Đường dẫn đích mà máy khách yêu cầu.
    pub path: &'a VPath,
    /// Tệp tạm đang mở.
    pub file: &'a File,
    pub transfer: Option<&'a TransferState>,
}

/// Kết thúc thành công một lượt tải lên qua tệp tạm: công bố tệp dưới tên đích.
///
/// Quyền ghi của tài khoản được kiểm tra lại ngay trước khi công bố. Nếu không
/// công bố được, phần đã nhận được giữ lại để máy khách tiếp tục, lượt truyền
/// được ghi là Thất bại và lý do được trả về.
pub fn commit_staged(
    core: &Core,
    upload: &StagedUpload<'_>,
    target_name: &str,
    replace: bool,
    failure: Option<Failure>,
) -> Result<(), Failure> {
    let StagedUpload {
        account_id,
        sandbox,
        path,
        file,
        transfer,
    } = *upload;
    let still_allowed = core.accounts.get(account_id).is_some_and(|account| {
        let place = account.place(path);
        account.usable(now_ms()) && place.access.can_write() && place.sandbox == *sandbox
    });
    let blocker = match (failure, still_allowed) {
        (Some(failure), _) => Some(failure),
        (None, false) => Some(Failure::permission_revoked(
            "Write access was revoked before the upload finished",
        )),
        (None, true) => None,
    };
    let failure = match blocker {
        Some(failure) => Some(failure),
        None => match winfs::publish(file, target_name, replace) {
            Ok(()) => None,
            Err(error) => {
                if error.kind == FsErrorKind::Blocked {
                    tracing::warn!(path = %path, "chặn công bố tệp ra ngoài thư mục được cấp");
                }
                let mut failure = Failure::from_fs(&error);
                if failure.code == "io_error" {
                    failure.code = "publish_failed";
                }
                Some(failure)
            }
        },
    };
    let registry = &core.registry;
    match failure {
        None => {
            core.uploads.remove(account_id, path);
            // Bản mới có thể vừa thay một tệp cũ: dung lượng thư mục cần được tính lại.
            usage_changed(core, sandbox);
            if let Some(transfer) = transfer {
                registry.finish_transfer(transfer, TransferStatus::Completed, None, None);
            }
            registry.bump();
            Ok(())
        }
        Some(failure) => {
            // Giữ phần đã nhận để máy khách thử lại mà không phải gửi lại từ đầu.
            let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
            core.uploads.interrupt(account_id, path, size);
            if let Some(transfer) = transfer {
                registry.finish_transfer(
                    transfer,
                    TransferStatus::Failed,
                    Some(failure.code),
                    Some(failure.detail.clone()),
                );
            }
            registry.bump();
            Err(failure)
        }
    }
}

/// Kết thúc dở dang một lượt tải lên qua tệp tạm (mất kết nối, bị ngắt, lỗi ghi):
/// giữ phần đã nhận để tiếp tục, trừ khi chưa nhận được byte nào.
pub fn abandon_staged(
    core: &Core,
    upload: &StagedUpload<'_>,
    failure: &Option<Failure>,
    code: &str,
    detail: &str,
) {
    let StagedUpload {
        account_id,
        path,
        file,
        transfer,
        ..
    } = *upload;
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    if size == 0 {
        // Không có gì để tiếp tục: bỏ tệp tạm rỗng.
        let _ = winfs::delete_open_file(file);
        core.uploads.remove(account_id, path);
    } else {
        core.uploads.interrupt(account_id, path, size);
    }
    if let Some(transfer) = transfer {
        finish_unsuccessful(&core.registry, transfer, failure, code, detail);
    }
    core.registry.bump();
}

/// Ghi nhận một lượt truyền không hoàn tất: Thất bại nếu có lỗi phía máy chủ,
/// Bị ngắt nếu do phiên kết thúc.
pub fn finish_unsuccessful(
    registry: &Registry,
    transfer: &TransferState,
    failure: &Option<Failure>,
    code: &str,
    detail: &str,
) {
    match failure {
        Some(failure) => registry.finish_transfer(
            transfer,
            TransferStatus::Failed,
            Some(failure.code),
            Some(failure.detail.clone()),
        ),
        None => registry.finish_transfer(
            transfer,
            TransferStatus::Interrupted,
            Some(code),
            Some(detail.to_string()),
        ),
    }
}

pub fn end_reason_detail(reason: EndReason) -> &'static str {
    match reason {
        EndReason::ServerStopped => "The administrator stopped the server",
        EndReason::AdminDisconnected => "The administrator disconnected this session",
        EndReason::AccountDisabled => "The account was disabled",
        EndReason::AccountDeleted => "The account was deleted",
        EndReason::AccountChanged => "The account settings were changed",
        EndReason::IdleTimeout => "The session was idle for too long",
        EndReason::LoginTimeout => "Login timed out",
        EndReason::AccountExpired => "The account expired",
    }
}

/// Đọc tối đa `len` byte tại `offset`. Kết quả ngắn hơn `len` nghĩa là đã tới cuối tệp.
pub fn read_at(file: &File, mut offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buffer = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match file.seek_read(&mut buffer[filled..], offset) {
            Ok(0) => break,
            Ok(read) => {
                filled += read;
                offset += read as u64;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    buffer.truncate(filled);
    Ok(buffer)
}

/// Ghi toàn bộ `data`. Với `append`, ghi tại cuối tệp bất kể `offset`.
/// Trả vị trí bắt đầu thực tế.
pub fn write_at(file: &File, offset: u64, data: &[u8], append: bool) -> std::io::Result<u64> {
    let start = if append {
        file.metadata()?.len()
    } else {
        offset
    };
    let mut written = 0usize;
    while written < data.len() {
        match file.seek_write(&data[written..], start + written as u64) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(count) => written += count,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_names_are_hidden_anywhere_in_the_path() {
        let name = crate::vpath::staging_name("00000000000000ab");
        assert!(hidden_leaf(&VPath::parse(&format!("/{name}")).unwrap()));
        assert!(hidden_leaf(&VPath::parse(&format!("/dir/{name}")).unwrap()));
        assert!(!hidden_leaf(&VPath::parse("/dir/report.part").unwrap()));
    }

    #[test]
    fn positional_read_and_write_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        assert_eq!(write_at(&file, 0, b"hello", false).unwrap(), 0);
        assert_eq!(write_at(&file, 10, b"world", false).unwrap(), 10);
        // Ghi nối bỏ qua offset máy khách gửi và ghi tại cuối tệp.
        assert_eq!(write_at(&file, 0, b"!", true).unwrap(), 15);
        assert_eq!(read_at(&file, 0, 5).unwrap(), b"hello");
        assert_eq!(read_at(&file, 5, 5).unwrap(), [0u8; 5]);
        assert_eq!(read_at(&file, 10, 100).unwrap(), b"world!");
        assert!(read_at(&file, 16, 10).unwrap().is_empty());
        assert!(read_at(&file, 1_000_000, 10).unwrap().is_empty());
    }
}
