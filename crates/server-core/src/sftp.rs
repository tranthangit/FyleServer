//! Xử lý giao thức SFTP (phiên bản 3) cho một kênh của một phiên đã đăng nhập.
//!
//! Mọi thao tác đều kiểm tra lại trạng thái hiện hành của tài khoản, nên việc tắt
//! tài khoản hay hạ quyền xuống Chỉ đọc có hiệu lực ngay với phiên đang mở.
//!
//! Hành vi tải lên:
//!
//! * Tệp mới, hoặc tệp đã có nhưng được mở kèm cờ TRUNCATE, được ghi vào tệp tạm
//!   cùng thư mục. Tên đích chỉ xuất hiện (hoặc bị thay) khi máy khách gửi CLOSE
//!   thành công. Nếu phiên đứt trước đó, bản cũ còn nguyên và phần đã nhận được
//!   giữ lại để tiếp tục.
//! * Tệp đã có được mở ghi mà không có TRUNCATE thì ghi tại chỗ: đó là ngữ nghĩa
//!   máy khách yêu cầu (ghi tiếp, ghi ngẫu nhiên, tiếp tục tệp `.filepart`).
//! * Tài khoản đang tải thấy bản dở của chính mình dưới tên đích (stat, liệt kê,
//!   đọc, mở ghi tiếp); tài khoản khác chỉ thấy bản đã công bố.
//! * Hai phiên không thể cùng ghi một tệp đích: phiên đến sau bị từ chối khi mở.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::sync::Arc;

use fyle_shared::{Access, Direction, Protocol, TransferStatus};
use russh_sftp::protocol::{
    Attrs, Data, ExtendedReply, File as SftpFile, FileAttributes, Handle, Name, OpenFlags, Packet,
    SftpHandle, SftpString, Status, StatusCode, Version,
};
use russh_sftp::server::StatusReply;

use crate::accounts::Account;
use crate::fileops::{self, Failure, Listing, OpError, Opened, StagedUpload, WriteMode};
use crate::registry::{now_ms, SessionState, TransferSpec, TransferState};
use crate::server::Core;
use crate::uploads::ClaimGuard;
use crate::vpath::{VPath, VPathError};
use crate::winfs::{self, DirEntry, FsError, FsErrorKind, Meta, Sandbox};

/// Số handle tệp và thư mục tối đa mỗi kênh SFTP.
const MAX_HANDLES: usize = 256;
/// Giới hạn công bố qua `limits@openssh.com`, khớp với kích thước gói mà thư viện chấp nhận.
const MAX_PACKET_LEN: u64 = 256 * 1024;
const MAX_READ_LEN: u32 = 255 * 1024;
const MAX_WRITE_LEN: u64 = 255 * 1024;
const READDIR_MAX_ENTRIES: usize = 100;
const READDIR_MAX_BYTES: usize = 48 * 1024;

const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
/// Cờ `ST_RDONLY` trong trả lời statvfs.
const ST_RDONLY: u64 = 1;

/// Lỗi trả về máy khách dưới dạng SSH_FXP_STATUS.
#[derive(Debug)]
pub struct SftpError(StatusReply);

impl From<SftpError> for StatusReply {
    fn from(error: SftpError) -> Self {
        error.0
    }
}

impl SftpError {
    fn new(code: StatusCode, message: impl Into<String>) -> Self {
        Self(StatusReply::new(code).with_message(message))
    }

    fn failure(message: impl Into<String>) -> Self {
        Self::new(StatusCode::Failure, message)
    }

    fn denied(message: impl Into<String>) -> Self {
        Self::new(StatusCode::PermissionDenied, message)
    }

    fn not_found() -> Self {
        Self::new(StatusCode::NoSuchFile, "No such file or directory")
    }

    fn eof() -> Self {
        Self::new(StatusCode::Eof, "End of file")
    }

    fn unsupported() -> Self {
        Self::new(StatusCode::OpUnsupported, "Operation unsupported")
    }

    fn bad_handle() -> Self {
        Self::failure("Invalid handle")
    }

    fn busy() -> Self {
        Self::failure("The file is being written by another session")
    }

    fn read_only() -> Self {
        Self::denied("This account has read-only access")
    }

    fn from_fs(error: &FsError) -> Self {
        let code = match error.kind {
            FsErrorKind::NotFound | FsErrorKind::NotADirectory => StatusCode::NoSuchFile,
            FsErrorKind::AccessDenied | FsErrorKind::Blocked => StatusCode::PermissionDenied,
            _ => StatusCode::Failure,
        };
        // Lỗi ở thư mục gốc không phải lỗi "không tìm thấy tệp" của máy khách.
        let code = if error.at_root {
            StatusCode::Failure
        } else {
            code
        };
        Self::new(code, error.client_message())
    }

    #[cfg(test)]
    pub(crate) fn code(&self) -> StatusCode {
        self.0.status_code
    }
}

impl From<FsError> for SftpError {
    fn from(error: FsError) -> Self {
        Self::from_fs(&error)
    }
}

impl From<OpError> for SftpError {
    fn from(error: OpError) -> Self {
        match &error {
            OpError::Fs(fs) => Self::from_fs(fs),
            OpError::Busy => Self::busy(),
            OpError::NotFound => Self::not_found(),
            OpError::ReservedName
            | OpError::ReadOnlyFile
            | OpError::ReadOnly
            | OpError::Root(_) => Self::denied(error.client_message()),
            OpError::AlreadyExists
            | OpError::CrossFolder
            | OpError::IsDirectory
            | OpError::IncompleteUpload
            | OpError::InvalidName
            | OpError::QuotaExceeded
            | OpError::StateStore => Self::failure(error.client_message()),
        }
    }
}

enum FileKind {
    /// Chỉ đọc: một lượt tải xuống.
    Read,
    /// Ghi thẳng vào tệp đã có.
    InPlace,
    /// Ghi vào tệp tạm, công bố thành `target_name` khi đóng.
    Staged { target_name: String, replace: bool },
}

struct FileHandle {
    file: Arc<File>,
    path: VPath,
    sandbox: Sandbox,
    readable: bool,
    writable: bool,
    append: bool,
    kind: FileKind,
    transfer: Option<Arc<TransferState>>,
    size_at_open: u64,
    declared_size: Option<u64>,
    saw_eof: bool,
    failure: Option<Failure>,
    /// Giữ quyền ghi độc quyền trên tệp đích cho tới khi handle đóng.
    _claim: Option<ClaimGuard>,
}

struct DirHandle {
    path: VPath,
    listing: Option<Listing>,
    queue: VecDeque<SftpFile>,
    dir_attrs: FileAttributes,
    sent_dots: bool,
}

enum OpenHandle {
    File(Box<FileHandle>),
    Dir(Box<DirHandle>),
}

/// Trạng thái của một kênh SFTP.
pub struct SftpSession {
    core: Arc<Core>,
    session: Arc<SessionState>,
    account_id: i64,
    username: String,
    handles: HashMap<Vec<u8>, OpenHandle>,
    next_handle: u64,
    initialized: bool,
}

impl SftpSession {
    pub fn new(
        core: Arc<Core>,
        session: Arc<SessionState>,
        account_id: i64,
        username: String,
    ) -> Self {
        Self {
            core,
            session,
            account_id,
            username,
            handles: HashMap::new(),
            next_handle: 1,
            initialized: false,
        }
    }

    /// Trạng thái hiện hành của tài khoản. Tài khoản bị tắt hoặc xóa thì mọi thao tác bị từ chối.
    fn account(&self) -> Result<Arc<Account>, SftpError> {
        self.session.touch();
        if self.core.expire_session(&self.session, self.account_id) {
            return Err(SftpError::denied("This account has expired"));
        }
        match self.core.accounts.get(self.account_id) {
            Some(account) if account.usable(now_ms()) => Ok(account),
            _ => Err(SftpError::denied("This account is disabled")),
        }
    }

    fn writable_account(&self) -> Result<Arc<Account>, SftpError> {
        let account = self.account()?;
        if account.can_write_somewhere() {
            Ok(account)
        } else {
            Err(SftpError::read_only())
        }
    }

    fn insert_handle(&mut self, handle: OpenHandle) -> Result<SftpHandle, SftpError> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(SftpError::failure("Too many open handles"));
        }
        let name = format!("{:08x}", self.next_handle);
        self.next_handle += 1;
        self.handles.insert(name.clone().into_bytes(), handle);
        Ok(SftpHandle::from(name))
    }

    fn start_transfer(
        &self,
        direction: Direction,
        path: &VPath,
        sandbox: &Sandbox,
        total_bytes: Option<u64>,
        start_offset: u64,
    ) -> Arc<TransferState> {
        self.core.registry.begin_transfer(
            &self.session,
            self.account_id,
            &self.username,
            TransferSpec {
                protocol: Protocol::Sftp,
                direction,
                path: path.to_string(),
                real_path: sandbox.display(path),
                total_bytes,
                start_offset,
            },
        )
    }

    fn log_blocked(&self, operation: &str, path: &VPath, error: &FsError) {
        if error.kind == FsErrorKind::Blocked {
            tracing::warn!(
                session = self.session.id,
                user = %self.username,
                client = %self.session.peer,
                operation,
                path = %path,
                "chặn truy cập ra ngoài thư mục được cấp"
            );
        }
    }

    /// Chuyển lỗi của thao tác tệp thành trả lời SFTP, ghi log nếu đó là một lần bị chặn.
    fn op_error(&self, operation: &str, path: &VPath, error: OpError) -> SftpError {
        if let OpError::Fs(fs) = &error {
            self.log_blocked(operation, path, fs);
        }
        error.into()
    }

    /// Kết thúc các tệp còn mở khi kênh đóng mà máy khách chưa gửi CLOSE.
    fn abandon(&self, handle: FileHandle) {
        let (code, detail) = match self.session.end_reason() {
            Some(reason) => (reason.code(), fileops::end_reason_detail(reason)),
            None => (
                "connection_lost",
                "Connection closed before the client closed the file",
            ),
        };
        let registry = &self.core.registry;
        match &handle.kind {
            FileKind::Read => {
                if let Some(transfer) = &handle.transfer {
                    if handle.saw_eof {
                        // Máy khách đã nhận trọn dữ liệu, chỉ thiếu lệnh đóng.
                        registry.finish_transfer(transfer, TransferStatus::Completed, None, None);
                    } else {
                        registry.finish_transfer(
                            transfer,
                            TransferStatus::Interrupted,
                            Some(code),
                            Some(detail.to_string()),
                        );
                    }
                }
            }
            FileKind::InPlace => {
                if let Some(transfer) = &handle.transfer {
                    fileops::finish_unsuccessful(registry, transfer, &handle.failure, code, detail);
                }
            }
            FileKind::Staged { .. } => fileops::abandon_staged(
                &self.core,
                &StagedUpload {
                    account_id: self.account_id,
                    sandbox: &handle.sandbox,
                    path: &handle.path,
                    file: &handle.file,
                    transfer: handle.transfer.as_deref(),
                },
                &handle.failure,
                code,
                detail,
            ),
        }
        registry.bump();
    }

    async fn close_file(&mut self, id: u32, handle: FileHandle) -> Result<Status, SftpError> {
        let registry = &self.core.registry;
        match &handle.kind {
            FileKind::Read => {
                if let Some(transfer) = &handle.transfer {
                    if handle.saw_eof || transfer.position() >= handle.size_at_open {
                        registry.finish_transfer(transfer, TransferStatus::Completed, None, None);
                    } else {
                        registry.finish_transfer(
                            transfer,
                            TransferStatus::Interrupted,
                            Some("closed_early"),
                            Some(format!(
                                "Client closed the file after reading up to byte {} of {}",
                                transfer.position(),
                                handle.size_at_open
                            )),
                        );
                    }
                }
                Ok(ok_status(id))
            }
            FileKind::InPlace => {
                if let Some(transfer) = &handle.transfer {
                    match &handle.failure {
                        Some(failure) => registry.finish_transfer(
                            transfer,
                            TransferStatus::Failed,
                            Some(failure.code),
                            Some(failure.detail.clone()),
                        ),
                        None => registry.finish_transfer(
                            transfer,
                            TransferStatus::Completed,
                            None,
                            None,
                        ),
                    }
                }
                Ok(ok_status(id))
            }
            FileKind::Staged {
                target_name,
                replace,
            } => {
                let core = self.core.clone();
                let account_id = self.account_id;
                let (file, path) = (handle.file.clone(), handle.path.clone());
                let sandbox = handle.sandbox.clone();
                let (name, replace) = (target_name.clone(), *replace);
                let (failure, transfer) = (handle.failure.clone(), handle.transfer.clone());
                let committed = blocking(move || {
                    let upload = StagedUpload {
                        account_id,
                        sandbox: &sandbox,
                        path: &path,
                        file: &file,
                        transfer: transfer.as_deref(),
                    };
                    fileops::commit_staged(&core, &upload, &name, replace, failure)
                })
                .await?;
                committed.map(|()| ok_status(id)).map_err(|failure| {
                    SftpError::failure(format!(
                        "Upload was not published ({}): {}",
                        failure.code, failure.detail
                    ))
                })
            }
        }
    }

    async fn rename_impl(
        &mut self,
        old: SftpString,
        new: SftpString,
        replace: bool,
    ) -> Result<(), SftpError> {
        let account = self.writable_account()?;
        let from = parse_lookup(&old)?;
        let to = parse_target(&new)?;
        let core = self.core.clone();
        let (from_task, to_task) = (from.clone(), to.clone());
        blocking(move || fileops::rename(&core, &account, &from_task, &to_task, replace))
            .await?
            .map_err(|error| self.op_error("rename", &from, error))
    }

    /// Dung lượng của ổ đĩa chứa thư mục phục vụ `path`.
    async fn statvfs_reply(&self, id: u32, path: &VPath) -> Result<Packet, SftpError> {
        let place = self.account()?.place(path);
        let sandbox = place.sandbox;
        let space = blocking(move || sandbox.disk_space()).await??;
        const BLOCK: u64 = 4096;
        let flags = if place.access.can_write() {
            0
        } else {
            ST_RDONLY
        };
        let fields = [
            BLOCK,                   // f_bsize
            BLOCK,                   // f_frsize
            space.total / BLOCK,     // f_blocks
            space.free / BLOCK,      // f_bfree
            space.available / BLOCK, // f_bavail
            0,                       // f_files
            0,                       // f_ffree
            0,                       // f_favail
            0,                       // f_fsid
            flags,                   // f_flag
            255,                     // f_namemax
        ];
        let mut data = Vec::with_capacity(fields.len() * 8);
        for field in fields {
            data.extend_from_slice(&field.to_be_bytes());
        }
        Ok(Packet::ExtendedReply(ExtendedReply { id, data }))
    }
}

impl Drop for SftpSession {
    fn drop(&mut self) {
        let handles: Vec<OpenHandle> = self.handles.drain().map(|(_, handle)| handle).collect();
        for handle in handles {
            if let OpenHandle::File(file) = handle {
                self.abandon(*file);
            }
        }
    }
}

impl russh_sftp::server::Handler for SftpSession {
    type Error = SftpError;

    fn unimplemented(&self) -> Self::Error {
        SftpError::unsupported()
    }

    async fn init(
        &mut self,
        version: u32,
        _extensions: HashMap<String, String>,
    ) -> Result<Version, Self::Error> {
        if self.initialized {
            return Err(SftpError::new(
                StatusCode::BadMessage,
                "Duplicate SSH_FXP_INIT",
            ));
        }
        self.initialized = true;
        self.session.touch();
        tracing::debug!(session = self.session.id, version, "sftp init");
        let mut reply = Version::new();
        for (name, value) in [
            ("posix-rename@openssh.com", "1"),
            ("statvfs@openssh.com", "2"),
            ("fstatvfs@openssh.com", "2"),
            ("fsync@openssh.com", "1"),
            ("limits@openssh.com", "1"),
        ] {
            reply.extensions.insert(name.to_string(), value.to_string());
        }
        Ok(reply)
    }

    async fn open(
        &mut self,
        id: u32,
        filename: SftpString,
        pflags: OpenFlags,
        attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let account = self.account()?;
        let wants_write = pflags.intersects(
            OpenFlags::WRITE | OpenFlags::APPEND | OpenFlags::CREATE | OpenFlags::TRUNCATE,
        );
        let path = if wants_write {
            parse_target(&filename)?
        } else {
            parse_lookup(&filename)?
        };
        if path.is_root() {
            return Err(SftpError::failure("Is a directory"));
        }
        if fileops::hidden_leaf(&path) {
            return Err(if wants_write {
                OpError::ReservedName.into()
            } else {
                SftpError::not_found()
            });
        }
        let place = account.place(&path);
        if wants_write {
            if !place.access.can_write() {
                return Err(SftpError::read_only());
            }
            if !pflags.intersects(OpenFlags::WRITE | OpenFlags::APPEND) {
                return Err(SftpError::failure(
                    "Unsupported open flags: CREAT and TRUNC require WRITE",
                ));
            }
        }
        if self.core.is_draining() {
            return Err(SftpError::failure("The server is shutting down"));
        }
        if self.handles.len() >= MAX_HANDLES {
            return Err(SftpError::failure("Too many open handles"));
        }

        let sandbox = place.sandbox.clone();
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        let mode = WriteMode {
            create: pflags.contains(OpenFlags::CREATE),
            truncate: pflags.contains(OpenFlags::TRUNCATE),
            exclusive: pflags.contains(OpenFlags::EXCLUDE),
            also_read: pflags.contains(OpenFlags::READ),
        };
        let opened = blocking(move || {
            if wants_write {
                fileops::open_for_write(&core, &place, account_id, &task_path, mode)
            } else {
                fileops::open_for_read(&core, &place, account_id, &task_path)
            }
        })
        .await?
        .map_err(|error| self.op_error("open", &path, error))?;

        let readable = pflags.contains(OpenFlags::READ);
        let declared_size = attrs.size.filter(|size| *size > 0);
        let handle = match opened {
            Opened::Read { file, meta } => FileHandle {
                file: Arc::new(file),
                path,
                sandbox,
                readable: true,
                writable: false,
                append: false,
                kind: FileKind::Read,
                transfer: None,
                size_at_open: meta.size,
                declared_size: None,
                saw_eof: false,
                failure: None,
                _claim: None,
            },
            Opened::InPlace { file, meta, claim } => FileHandle {
                file: Arc::new(file),
                path,
                sandbox,
                readable,
                writable: true,
                append: pflags.contains(OpenFlags::APPEND),
                kind: FileKind::InPlace,
                transfer: None,
                size_at_open: meta.size,
                declared_size,
                saw_eof: false,
                failure: None,
                _claim: Some(claim),
            },
            Opened::Staged {
                file,
                claim,
                target_name,
                replace,
                resumed_bytes,
            } => {
                let total = declared_size.filter(|size| *size >= resumed_bytes);
                let transfer =
                    self.start_transfer(Direction::Upload, &path, &sandbox, total, resumed_bytes);
                FileHandle {
                    file: Arc::new(file),
                    path,
                    sandbox,
                    readable: true,
                    writable: true,
                    append: pflags.contains(OpenFlags::APPEND),
                    kind: FileKind::Staged {
                        target_name,
                        replace,
                    },
                    transfer: Some(transfer),
                    size_at_open: resumed_bytes,
                    declared_size,
                    saw_eof: false,
                    failure: None,
                    _claim: Some(claim),
                }
            }
        };
        let handle = self.insert_handle(OpenHandle::File(Box::new(handle)))?;
        Ok(Handle { id, handle })
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.session.touch();
        match self.handles.remove(handle.as_bytes()) {
            Some(OpenHandle::Dir(_)) => Ok(ok_status(id)),
            Some(OpenHandle::File(file)) => self.close_file(id, *file).await,
            None => Err(SftpError::bad_handle()),
        }
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        self.account()?;
        let entry = file_handle(&mut self.handles, &handle)?;
        if !entry.readable {
            return Err(SftpError::denied("The file was not opened for reading"));
        }
        let len = len.min(MAX_READ_LEN) as usize;
        let file = entry.file.clone();
        let data = blocking(move || fileops::read_at(&file, offset, len))
            .await?
            .map_err(|err| SftpError::from_fs(&FsError::from_io(&err, "read")))?;
        self.core
            .throttle(
                &self.session,
                self.account_id,
                Direction::Download,
                data.len() as u64,
            )
            .await;

        let entry = file_handle(&mut self.handles, &handle)?;
        if data.len() < len {
            entry.saw_eof = true;
        }
        if data.is_empty() && len > 0 {
            return Err(SftpError::eof());
        }
        if matches!(entry.kind, FileKind::Read) {
            if entry.transfer.is_none() {
                let transfer = self.core.registry.begin_transfer(
                    &self.session,
                    self.account_id,
                    &self.username,
                    TransferSpec {
                        protocol: Protocol::Sftp,
                        direction: Direction::Download,
                        path: entry.path.to_string(),
                        real_path: entry.sandbox.display(&entry.path),
                        total_bytes: Some(entry.size_at_open),
                        start_offset: offset,
                    },
                );
                entry.transfer = Some(transfer);
            }
            if let Some(transfer) = &entry.transfer {
                transfer.record(offset, data.len() as u64);
            }
        }
        Ok(Data { id, data })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        self.account()?;
        let entry = file_handle(&mut self.handles, &handle)?;
        if !entry.writable {
            return Err(SftpError::denied("The file was not opened for writing"));
        }
        if let Some(failure) = &entry.failure {
            return Err(SftpError::failure(format!(
                "An earlier write failed: {}",
                failure.detail
            )));
        }
        let charged = fileops::charge_write(
            &self.core,
            &entry.sandbox,
            self.account_id,
            &entry.path,
            data.len() as u64,
        );
        if let Err(failure) = charged {
            let error = match failure.code {
                "quota_exceeded" => SftpError::failure(failure.detail.clone()),
                _ => SftpError::read_only(),
            };
            entry.failure = Some(failure);
            return Err(error);
        }

        let (file, append, len) = (entry.file.clone(), entry.append, data.len() as u64);
        self.core
            .throttle(&self.session, self.account_id, Direction::Upload, len)
            .await;
        let result = blocking(move || fileops::write_at(&file, offset, &data, append)).await?;
        let entry = file_handle(&mut self.handles, &handle)?;
        match result {
            Ok(start) => {
                if entry.transfer.is_none() {
                    let transfer = self.core.registry.begin_transfer(
                        &self.session,
                        self.account_id,
                        &self.username,
                        TransferSpec {
                            protocol: Protocol::Sftp,
                            direction: Direction::Upload,
                            path: entry.path.to_string(),
                            real_path: entry.sandbox.display(&entry.path),
                            total_bytes: entry.declared_size.filter(|size| *size >= start),
                            start_offset: start,
                        },
                    );
                    entry.transfer = Some(transfer);
                }
                if let Some(transfer) = &entry.transfer {
                    transfer.record(start, len);
                }
                Ok(ok_status(id))
            }
            Err(err) => {
                let fs_error = FsError::from_io(&err, "write");
                tracing::warn!(
                    session = self.session.id,
                    user = %self.username,
                    path = %entry.path,
                    error = %fs_error,
                    "ghi tệp thất bại"
                );
                entry.failure = Some(Failure::from_fs(&fs_error));
                Err(SftpError::from_fs(&fs_error))
            }
        }
    }

    async fn lstat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        self.stat(id, path).await
    }

    async fn stat(&mut self, id: u32, path: SftpString) -> Result<Attrs, Self::Error> {
        let account = self.account()?;
        let path = parse_lookup(&path)?;
        let place = account.place(&path);
        let viewer = Viewer::new(&account, place.access);
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        let meta = blocking(move || fileops::stat(&core, &place, account_id, &task_path))
            .await?
            .map_err(|error| self.op_error("stat", &path, error))?;
        Ok(Attrs {
            id,
            attrs: attrs_from_meta(&meta, viewer),
        })
    }

    async fn fstat(&mut self, id: u32, handle: SftpHandle) -> Result<Attrs, Self::Error> {
        let account = self.account()?;
        match self.handles.get(handle.as_bytes()) {
            Some(OpenHandle::File(entry)) => {
                let file = entry.file.clone();
                let access = account.place(&entry.path).access;
                let meta = blocking(move || winfs::meta_of(&*file)).await??;
                Ok(Attrs {
                    id,
                    attrs: attrs_from_meta(&meta, Viewer::new(&account, access)),
                })
            }
            Some(OpenHandle::Dir(dir)) => Ok(Attrs {
                id,
                attrs: dir.dir_attrs.clone(),
            }),
            None => Err(SftpError::bad_handle()),
        }
    }

    async fn setstat(
        &mut self,
        id: u32,
        path: SftpString,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let account = self.writable_account()?;
        let path = parse_lookup(&path)?;
        let place = account.place(&path);
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        // Quyền POSIX và chủ sở hữu không có nghĩa trên NTFS: bỏ qua, không báo lỗi.
        blocking(move || {
            fileops::set_attrs(
                &core,
                &place,
                account_id,
                &task_path,
                attrs.size,
                attrs.atime.map(i64::from),
                attrs.mtime.map(i64::from),
            )
        })
        .await?
        .map_err(|error| self.op_error("setstat", &path, error))?;
        Ok(ok_status(id))
    }

    async fn fsetstat(
        &mut self,
        id: u32,
        handle: SftpHandle,
        attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        self.writable_account()?;
        let entry = file_handle(&mut self.handles, &handle)?;
        if !entry.writable {
            return Err(SftpError::denied("The file was not opened for writing"));
        }
        let file = entry.file.clone();
        blocking(move || {
            if let Some(size) = attrs.size {
                file.set_len(size)
                    .map_err(|err| FsError::from_io(&err, "truncate"))?;
            }
            if attrs.mtime.is_some() || attrs.atime.is_some() {
                winfs::set_handle_times(
                    &*file,
                    attrs.atime.map(i64::from),
                    attrs.mtime.map(i64::from),
                )?;
            }
            Ok::<(), FsError>(())
        })
        .await??;
        Ok(ok_status(id))
    }

    async fn opendir(&mut self, id: u32, path: SftpString) -> Result<Handle, Self::Error> {
        let account = self.account()?;
        let path = parse_lookup(&path)?;
        if self.handles.len() >= MAX_HANDLES {
            return Err(SftpError::failure("Too many open handles"));
        }
        let place = account.place(&path);
        let viewer = Viewer::new(&account, place.access);
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        let listing =
            blocking(move || fileops::open_listing(&core, &place, account_id, &task_path))
                .await?
                .map_err(|error| self.op_error("opendir", &path, error))?;
        let dir_attrs = attrs_from_meta(listing.dir_meta(), viewer);
        let handle = self.insert_handle(OpenHandle::Dir(Box::new(DirHandle {
            path,
            listing: Some(listing),
            queue: VecDeque::new(),
            dir_attrs,
            sent_dots: false,
        })))?;
        Ok(Handle { id, handle })
    }

    async fn readdir(&mut self, id: u32, handle: SftpHandle) -> Result<Name, Self::Error> {
        let account = self.account()?;
        let dir = match self.handles.get_mut(handle.as_bytes()) {
            Some(OpenHandle::Dir(dir)) => dir,
            _ => return Err(SftpError::bad_handle()),
        };

        if !dir.sent_dots {
            dir.sent_dots = true;
            dir.queue
                .push_back(SftpFile::new(".", dir.dir_attrs.clone()));
            dir.queue
                .push_back(SftpFile::new("..", dir.dir_attrs.clone()));
        }
        while dir.queue.len() < READDIR_MAX_ENTRIES {
            let Some(mut listing) = dir.listing.take() else {
                break;
            };
            let (listing, batch) = blocking(move || {
                let batch = listing.next_batch();
                (listing, batch)
            })
            .await?;
            let batch = batch?;
            if batch.is_empty() {
                break;
            }
            dir.listing = Some(listing);
            let access = account.place(&dir.path).access;
            for entry in batch {
                // Ở thư mục gốc, mỗi thư mục bổ sung mang quyền riêng của nó.
                let access = match account.mount_named(&entry.name) {
                    Some(mount) if dir.path.is_root() => mount.access,
                    _ => access,
                };
                let attrs = attrs_from_entry(&entry, Viewer::new(&account, access));
                dir.queue.push_back(SftpFile::new(entry.name, attrs));
            }
        }

        if dir.queue.is_empty() {
            return Err(SftpError::eof());
        }
        let mut files = Vec::new();
        let mut budget = READDIR_MAX_BYTES;
        while files.len() < READDIR_MAX_ENTRIES {
            let Some(next) = dir.queue.front() else {
                break;
            };
            let cost = next.filename.as_bytes().len() + next.longname.len() + 64;
            if !files.is_empty() && cost > budget {
                break;
            }
            budget = budget.saturating_sub(cost);
            files.extend(dir.queue.pop_front());
        }
        Ok(Name { id, files })
    }

    async fn remove(&mut self, id: u32, filename: SftpString) -> Result<Status, Self::Error> {
        let account = self.writable_account()?;
        let path = parse_lookup(&filename)?;
        let place = account.place(&path);
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        blocking(move || fileops::remove_file(&core, &place, account_id, &task_path))
            .await?
            .map_err(|error| self.op_error("remove", &path, error))?;
        Ok(ok_status(id))
    }

    async fn mkdir(
        &mut self,
        id: u32,
        path: SftpString,
        _attrs: FileAttributes,
    ) -> Result<Status, Self::Error> {
        let account = self.writable_account()?;
        let path = parse_target(&path)?;
        let place = account.place(&path);
        let core = self.core.clone();
        let account_id = self.account_id;
        let task_path = path.clone();
        blocking(move || fileops::make_dir(&core, &place, account_id, &task_path))
            .await?
            .map_err(|error| self.op_error("mkdir", &path, error))?;
        Ok(ok_status(id))
    }

    async fn rmdir(&mut self, id: u32, path: SftpString) -> Result<Status, Self::Error> {
        let account = self.writable_account()?;
        let path = parse_lookup(&path)?;
        let place = account.place(&path);
        let core = self.core.clone();
        let task_path = path.clone();
        blocking(move || fileops::remove_dir(&core, &place, &task_path))
            .await?
            .map_err(|error| self.op_error("rmdir", &path, error))?;
        Ok(ok_status(id))
    }

    async fn realpath(&mut self, id: u32, path: SftpString) -> Result<Name, Self::Error> {
        self.account()?;
        let path = parse_target(&path)?;
        let text = path.to_string();
        Ok(Name {
            id,
            files: vec![SftpFile {
                filename: SftpString::from(text.clone()),
                longname: text,
                attrs: FileAttributes::dummy(),
            }],
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: SftpString,
        newpath: SftpString,
    ) -> Result<Status, Self::Error> {
        // SFTP v3: đổi tên thất bại nếu đích đã tồn tại.
        self.rename_impl(oldpath, newpath, false).await?;
        Ok(ok_status(id))
    }

    async fn extended(
        &mut self,
        id: u32,
        request: String,
        data: Vec<u8>,
    ) -> Result<Packet, Self::Error> {
        let mut reader = WireReader::new(&data);
        match request.as_str() {
            "posix-rename@openssh.com" => {
                let old = SftpString::from(reader.string()?);
                let new = SftpString::from(reader.string()?);
                self.rename_impl(old, new, true).await?;
                Ok(Packet::Status(ok_status(id)))
            }
            "statvfs@openssh.com" => {
                let path = SftpString::from(reader.string()?);
                let path = parse_lookup(&path)?;
                // Kiểm tra đường dẫn tồn tại trong sandbox rồi trả dung lượng của ổ chứa thư mục gốc.
                let sandbox = self.account()?.place(&path).sandbox;
                let task_path = path.clone();
                blocking(move || sandbox.stat(&task_path)).await??;
                self.statvfs_reply(id, &path).await
            }
            "fstatvfs@openssh.com" => {
                let handle = reader.string()?;
                let path = match self.handles.get(&handle) {
                    Some(OpenHandle::File(file)) => file.path.clone(),
                    Some(OpenHandle::Dir(dir)) => dir.path.clone(),
                    None => return Err(SftpError::bad_handle()),
                };
                self.statvfs_reply(id, &path).await
            }
            "fsync@openssh.com" => {
                self.account()?;
                let handle = SftpHandle::from(reader.string()?);
                let entry = file_handle(&mut self.handles, &handle)?;
                let file = entry.file.clone();
                blocking(move || file.sync_all())
                    .await?
                    .map_err(|err| SftpError::from_fs(&FsError::from_io(&err, "fsync")))?;
                Ok(Packet::Status(ok_status(id)))
            }
            "limits@openssh.com" => {
                self.account()?;
                let mut reply = Vec::with_capacity(32);
                for field in [
                    MAX_PACKET_LEN,
                    u64::from(MAX_READ_LEN),
                    MAX_WRITE_LEN,
                    MAX_HANDLES as u64,
                ] {
                    reply.extend_from_slice(&field.to_be_bytes());
                }
                Ok(Packet::ExtendedReply(ExtendedReply { id, data: reply }))
            }
            _ => Err(SftpError::unsupported()),
        }
    }
}

fn ok_status(id: u32) -> Status {
    Status {
        id,
        status_code: StatusCode::Ok,
        error_message: "Ok".to_string(),
        language_tag: "en-US".to_string(),
    }
}

async fn blocking<T, F>(task: F) -> Result<T, SftpError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|_| SftpError::failure("Internal server error"))
}

fn file_handle<'a>(
    handles: &'a mut HashMap<Vec<u8>, OpenHandle>,
    handle: &SftpHandle,
) -> Result<&'a mut FileHandle, SftpError> {
    match handles.get_mut(handle.as_bytes()) {
        Some(OpenHandle::File(file)) => Ok(file),
        _ => Err(SftpError::bad_handle()),
    }
}

fn path_text(raw: &SftpString) -> Result<&str, SftpError> {
    raw.to_str()
        .map_err(|_| SftpError::failure("File names must be valid UTF-8"))
}

/// Đường dẫn tới thứ phải đang tồn tại: tên không hợp lệ đồng nghĩa không tìm thấy.
fn parse_lookup(raw: &SftpString) -> Result<VPath, SftpError> {
    VPath::parse(path_text(raw)?).map_err(|error| match error {
        VPathError::InvalidName { .. } => SftpError::not_found(),
        other => SftpError::failure(other.to_string()),
    })
}

/// Đường dẫn sắp được tạo: giải thích rõ vì sao tên bị từ chối.
fn parse_target(raw: &SftpString) -> Result<VPath, SftpError> {
    VPath::parse(path_text(raw)?).map_err(|error| SftpError::failure(error.to_string()))
}

fn unix_time(seconds: i64) -> u32 {
    seconds.clamp(0, i64::from(u32::MAX)) as u32
}

/// Người đang xem một mục: tên hiển thị làm chủ sở hữu và quyền của tài khoản trên thư
/// mục chứa mục đó.
#[derive(Clone, Copy)]
struct Viewer<'a> {
    username: &'a str,
    can_write: bool,
}

impl<'a> Viewer<'a> {
    fn new(account: &'a Account, access: Access) -> Self {
        Self {
            username: &account.username,
            can_write: access.can_write(),
        }
    }
}

fn build_attrs(
    is_dir: bool,
    size: u64,
    modified: i64,
    accessed: i64,
    readonly: bool,
    viewer: Viewer<'_>,
) -> FileAttributes {
    let writable = viewer.can_write && !readonly;
    let mode = match (is_dir, writable) {
        (true, true) => S_IFDIR | 0o755,
        (true, false) => S_IFDIR | 0o555,
        (false, true) => S_IFREG | 0o644,
        (false, false) => S_IFREG | 0o444,
    };
    FileAttributes {
        size: Some(if is_dir { 0 } else { size }),
        uid: Some(0),
        user: Some(viewer.username.to_string()),
        gid: Some(0),
        group: Some("fyle".to_string()),
        permissions: Some(mode),
        atime: Some(unix_time(accessed)),
        mtime: Some(unix_time(modified)),
    }
}

fn attrs_from_meta(meta: &Meta, viewer: Viewer<'_>) -> FileAttributes {
    build_attrs(
        meta.is_dir(),
        meta.size,
        meta.modified,
        meta.accessed,
        meta.is_readonly(),
        viewer,
    )
}

fn attrs_from_entry(entry: &DirEntry, viewer: Viewer<'_>) -> FileAttributes {
    build_attrs(
        entry.is_dir(),
        entry.size,
        entry.modified,
        entry.accessed,
        entry.is_readonly(),
        viewer,
    )
}

/// Đọc các trường kiểu SSH trong phần dữ liệu của yêu cầu mở rộng.
struct WireReader<'a> {
    data: &'a [u8],
}

impl<'a> WireReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    fn string(&mut self) -> Result<Vec<u8>, SftpError> {
        let malformed = || SftpError::new(StatusCode::BadMessage, "Malformed extended request");
        let (prefix, rest) = self.data.split_at_checked(4).ok_or_else(malformed)?;
        let len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
        let (value, rest) = rest.split_at_checked(len).ok_or_else(malformed)?;
        self.data = rest;
        Ok(value.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_reader_parses_two_strings_and_rejects_truncation() {
        let mut data = Vec::new();
        for text in ["/cũ.txt", "/mới.txt"] {
            data.extend_from_slice(&(text.len() as u32).to_be_bytes());
            data.extend_from_slice(text.as_bytes());
        }
        let mut reader = WireReader::new(&data);
        assert_eq!(reader.string().unwrap(), "/cũ.txt".as_bytes());
        assert_eq!(reader.string().unwrap(), "/mới.txt".as_bytes());
        assert!(reader.string().is_err());

        let mut truncated = WireReader::new(&data[..6]);
        assert_eq!(
            truncated.string().unwrap_err().code(),
            StatusCode::BadMessage
        );
        let mut huge = WireReader::new(&[0xff, 0xff, 0xff, 0xff, 1]);
        assert!(huge.string().is_err());
    }

    #[test]
    fn lookup_and_target_parsing_differ_on_invalid_names() {
        let bad = SftpString::from("/a:b".to_string());
        assert_eq!(
            parse_lookup(&bad).unwrap_err().code(),
            StatusCode::NoSuchFile
        );
        assert_eq!(parse_target(&bad).unwrap_err().code(), StatusCode::Failure);
        let not_utf8 = SftpString::from(vec![b'/', 0xff, 0xfe]);
        assert_eq!(
            parse_lookup(&not_utf8).unwrap_err().code(),
            StatusCode::Failure
        );
        let escape = SftpString::from("/../../Windows".to_string());
        assert_eq!(parse_lookup(&escape).unwrap().to_string(), "/Windows");
    }

    #[test]
    fn fs_errors_map_to_sftp_status_codes() {
        let code = |kind| SftpError::from_fs(&FsError::new(kind, "test")).code();
        assert_eq!(code(FsErrorKind::NotFound), StatusCode::NoSuchFile);
        assert_eq!(code(FsErrorKind::NotADirectory), StatusCode::NoSuchFile);
        assert_eq!(
            code(FsErrorKind::AccessDenied),
            StatusCode::PermissionDenied
        );
        assert_eq!(code(FsErrorKind::Blocked), StatusCode::PermissionDenied);
        assert_eq!(code(FsErrorKind::DiskFull), StatusCode::Failure);
        assert_eq!(code(FsErrorKind::AlreadyExists), StatusCode::Failure);
    }
}
