//! Truy cập hệ thống tệp Windows giới hạn trong thư mục gốc của một tài khoản.
//!
//! Nguyên tắc:
//!
//! * Mỗi thao tác mở lại thư mục gốc theo đường dẫn cấu hình rồi mở phần còn lại
//!   bằng `NtCreateFile` **tương đối theo handle** của thư mục gốc, với cờ
//!   `OBJ_DONT_REPARSE`. Kernel từ chối ngay trong lúc phân giải tên nếu bất kỳ
//!   thành phần nào là junction, symlink hay mount point, nên không có khoảng hở
//!   giữa lúc kiểm tra và lúc mở.
//! * Tên tương đối đến từ [`VPath`] đã lọc `..`, dấu phân cách, `:` (ổ đĩa, ADS)
//!   và tên thiết bị, nên không thể leo ra ngoài handle gốc.
//! * Xóa và đổi tên thực hiện **trên handle** đã mở và đã kiểm tra, không theo
//!   đường dẫn.
//! * Reparse point phục vụ quản lý dữ liệu (tệp đám mây, nén, dedup) không đổi
//!   hướng tên nên vẫn mở bình thường qua driver lọc của Windows.

use std::borrow::Cow;
use std::ffi::c_void;
use std::fmt;
use std::fs::File;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;

use windows::core::{PCWSTR, PWSTR};
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FileDispositionInformation, FileDispositionInformationEx, FileRenameInformation,
    FileRenameInformationEx, NtCreateFile, NtSetInformationFile, FILE_CREATE, FILE_DIRECTORY_FILE,
    FILE_INFORMATION_CLASS, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_SYNCHRONOUS_IO_NONALERT,
    NTCREATEFILE_CREATE_DISPOSITION, NTCREATEFILE_CREATE_OPTIONS,
};
use windows::Win32::Foundation::{
    RtlNtStatusToDosError, HANDLE, NTSTATUS, OBJECT_ATTRIBUTE_FLAGS, OBJ_CASE_INSENSITIVE,
    OBJ_DONT_REPARSE, UNICODE_STRING,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileBasicInfo, FileFullDirectoryInfo,
    FileFullDirectoryRestartInfo, FileNormalizedNameInfo, GetDiskFreeSpaceExW,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    GetFullPathNameW, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ACCESS_RIGHTS,
    FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FULL_DIR_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_NAME_INFO, FILE_SHARE_MODE,
    GETFINALPATHNAMEBYHANDLE_FLAGS, OPEN_EXISTING,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;

use crate::vpath::{is_staging_name, may_be_short_name, VPath};

// Quyền truy cập (ABI ổn định của Windows).
const FILE_READ_DATA: u32 = 0x0001;
const FILE_LIST_DIRECTORY: u32 = 0x0001;
const FILE_WRITE_DATA: u32 = 0x0002;
const FILE_ADD_FILE: u32 = 0x0002;
const FILE_APPEND_DATA: u32 = 0x0004;
const FILE_ADD_SUBDIRECTORY: u32 = 0x0004;
const FILE_READ_EA: u32 = 0x0008;
const FILE_WRITE_EA: u32 = 0x0010;
const FILE_TRAVERSE: u32 = 0x0020;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
const DELETE: u32 = 0x0001_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const SYNCHRONIZE: u32 = 0x0010_0000;
const FILE_GENERIC_READ: u32 =
    READ_CONTROL | FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_READ_EA | SYNCHRONIZE;
const FILE_GENERIC_WRITE: u32 = READ_CONTROL
    | FILE_WRITE_DATA
    | FILE_WRITE_ATTRIBUTES
    | FILE_WRITE_EA
    | FILE_APPEND_DATA
    | SYNCHRONIZE;

const SHARE_READ: u32 = 0x1;
const SHARE_WRITE: u32 = 0x2;
const SHARE_DELETE: u32 = 0x4;
const SHARE_ALL: u32 = SHARE_READ | SHARE_WRITE | SHARE_DELETE;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x0001;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0002;
pub const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0004;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Bit "name surrogate" của reparse tag: junction, symlink, mount point...
const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

const FILE_RENAME_REPLACE_IF_EXISTS: u32 = 0x1;
const FILE_RENAME_POSIX_SEMANTICS: u32 = 0x2;
const FILE_DISPOSITION_DELETE: u32 = 0x1;
const FILE_DISPOSITION_POSIX_SEMANTICS: u32 = 0x2;

const ERROR_NO_MORE_FILES: u32 = 18;

const fn nt(code: u32) -> i32 {
    code as i32
}
const STATUS_NOT_IMPLEMENTED: i32 = nt(0xC000_0002);
const STATUS_INVALID_INFO_CLASS: i32 = nt(0xC000_0003);
const STATUS_INVALID_PARAMETER: i32 = nt(0xC000_000D);
const STATUS_NO_SUCH_FILE: i32 = nt(0xC000_000F);
const STATUS_ACCESS_DENIED: i32 = nt(0xC000_0022);
const STATUS_OBJECT_NAME_INVALID: i32 = nt(0xC000_0033);
const STATUS_OBJECT_NAME_NOT_FOUND: i32 = nt(0xC000_0034);
const STATUS_OBJECT_NAME_COLLISION: i32 = nt(0xC000_0035);
const STATUS_OBJECT_PATH_INVALID: i32 = nt(0xC000_0039);
const STATUS_OBJECT_PATH_NOT_FOUND: i32 = nt(0xC000_003A);
const STATUS_OBJECT_PATH_SYNTAX_BAD: i32 = nt(0xC000_003B);
const STATUS_SHARING_VIOLATION: i32 = nt(0xC000_0043);
const STATUS_DELETE_PENDING: i32 = nt(0xC000_0056);
const STATUS_DISK_FULL: i32 = nt(0xC000_007F);
const STATUS_FILE_IS_A_DIRECTORY: i32 = nt(0xC000_00BA);
const STATUS_NOT_SUPPORTED: i32 = nt(0xC000_00BB);
const STATUS_DIRECTORY_NOT_EMPTY: i32 = nt(0xC000_0101);
const STATUS_NOT_A_DIRECTORY: i32 = nt(0xC000_0103);
const STATUS_NAME_TOO_LONG: i32 = nt(0xC000_0106);
const STATUS_CANNOT_DELETE: i32 = nt(0xC000_0121);
const STATUS_IO_REPARSE_TAG_NOT_HANDLED: i32 = nt(0xC000_0279);
const STATUS_REPARSE_POINT_ENCOUNTERED: i32 = nt(0xC000_050B);
const STATUS_DISK_QUOTA_EXCEEDED: i32 = nt(0xC000_0802);

pub type FsResult<T> = Result<T, FsError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FsErrorKind {
    NotFound,
    /// NTFS từ chối quyền của tài khoản chạy service.
    AccessDenied,
    /// Chính sách sandbox chặn: đi qua junction/symlink hoặc chạm vào tệp nội bộ.
    Blocked,
    AlreadyExists,
    NotADirectory,
    IsADirectory,
    NotEmpty,
    /// Tệp đang được tiến trình khác mở theo cách không cho chia sẻ.
    Busy,
    DiskFull,
    InvalidName,
    TooLarge,
    Other,
}

#[derive(Clone, Debug)]
pub struct FsError {
    pub kind: FsErrorKind,
    /// Mã lỗi Win32 nếu có.
    pub os_code: Option<i32>,
    /// Lỗi xảy ra khi mở chính thư mục gốc của tài khoản.
    pub at_root: bool,
    pub op: &'static str,
}

impl FsError {
    pub fn new(kind: FsErrorKind, op: &'static str) -> Self {
        Self {
            kind,
            os_code: None,
            at_root: false,
            op,
        }
    }

    fn at_root(mut self) -> Self {
        self.at_root = true;
        self
    }

    pub fn from_ntstatus(status: NTSTATUS, op: &'static str) -> Self {
        let kind = match status.0 {
            STATUS_OBJECT_NAME_NOT_FOUND
            | STATUS_OBJECT_PATH_NOT_FOUND
            | STATUS_NO_SUCH_FILE
            | STATUS_DELETE_PENDING => FsErrorKind::NotFound,
            STATUS_ACCESS_DENIED | STATUS_CANNOT_DELETE => FsErrorKind::AccessDenied,
            STATUS_REPARSE_POINT_ENCOUNTERED | STATUS_IO_REPARSE_TAG_NOT_HANDLED => {
                FsErrorKind::Blocked
            }
            STATUS_OBJECT_NAME_COLLISION => FsErrorKind::AlreadyExists,
            STATUS_NOT_A_DIRECTORY => FsErrorKind::NotADirectory,
            STATUS_FILE_IS_A_DIRECTORY => FsErrorKind::IsADirectory,
            STATUS_DIRECTORY_NOT_EMPTY => FsErrorKind::NotEmpty,
            STATUS_SHARING_VIOLATION => FsErrorKind::Busy,
            STATUS_DISK_FULL | STATUS_DISK_QUOTA_EXCEEDED => FsErrorKind::DiskFull,
            STATUS_OBJECT_NAME_INVALID
            | STATUS_OBJECT_PATH_INVALID
            | STATUS_OBJECT_PATH_SYNTAX_BAD
            | STATUS_NAME_TOO_LONG => FsErrorKind::InvalidName,
            _ => FsErrorKind::Other,
        };
        // SAFETY: hàm thuần, chỉ tra bảng mã lỗi.
        let dos = unsafe { RtlNtStatusToDosError(status) };
        // 317 = ERROR_MR_MID_NOT_FOUND: không có mã Win32 tương ứng.
        let os_code = if dos == 317 { None } else { Some(dos as i32) };
        Self {
            kind,
            os_code,
            at_root: false,
            op,
        }
    }

    pub fn from_win32(code: u32, op: &'static str) -> Self {
        let kind = match code {
            2 | 3 | 15 | 53 | 67 => FsErrorKind::NotFound,
            5 | 19 => FsErrorKind::AccessDenied,
            32 | 33 => FsErrorKind::Busy,
            80 | 183 => FsErrorKind::AlreadyExists,
            39 | 112 | 1295 => FsErrorKind::DiskFull,
            123 | 161 | 206 => FsErrorKind::InvalidName,
            145 => FsErrorKind::NotEmpty,
            267 => FsErrorKind::NotADirectory,
            223 => FsErrorKind::TooLarge,
            _ => FsErrorKind::Other,
        };
        Self {
            kind,
            os_code: Some(code as i32),
            at_root: false,
            op,
        }
    }

    pub fn from_io(err: &std::io::Error, op: &'static str) -> Self {
        match err.raw_os_error() {
            Some(code) => Self::from_win32(code as u32, op),
            None => Self::new(FsErrorKind::Other, op),
        }
    }

    fn from_windows(err: &windows::core::Error, op: &'static str) -> Self {
        let hr = err.code().0 as u32;
        if hr >> 16 == 0x8007 {
            Self::from_win32(hr & 0xFFFF, op)
        } else {
            Self::new(FsErrorKind::Other, op)
        }
    }

    /// Thông báo của hệ điều hành, ví dụ `Access is denied. (os error 5)`.
    pub fn os_message(&self) -> Option<String> {
        self.os_code
            .map(|code| std::io::Error::from_raw_os_error(code).to_string())
    }

    /// Mô tả ngắn bằng tiếng Anh để gửi cho máy khách SFTP.
    pub fn client_message(&self) -> String {
        let base = match self.kind {
            FsErrorKind::NotFound => "No such file or directory",
            FsErrorKind::AccessDenied => "Access is denied by the server's file system",
            FsErrorKind::Blocked => "Access through links is not allowed",
            FsErrorKind::AlreadyExists => "File already exists",
            FsErrorKind::NotADirectory => "Not a directory",
            FsErrorKind::IsADirectory => "Is a directory",
            FsErrorKind::NotEmpty => "Directory is not empty",
            FsErrorKind::Busy => "The file is in use by another program",
            FsErrorKind::DiskFull => "Not enough space on the server disk",
            FsErrorKind::InvalidName => "Invalid file name",
            FsErrorKind::TooLarge => "File is too large for the server's file system",
            FsErrorKind::Other => "File system error",
        };
        if self.at_root {
            format!("Shared folder is unavailable: {base}")
        } else if self.kind == FsErrorKind::Other {
            match self.os_message() {
                Some(message) => format!("{base}: {message}"),
                None => base.to_string(),
            }
        } else {
            base.to_string()
        }
    }
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scope = if self.at_root {
            " (thư mục gốc)"
        } else {
            ""
        };
        match self.os_message() {
            Some(message) => write!(f, "{}{scope}: {message}", self.op),
            None => write!(f, "{}{scope}: {:?}", self.op, self.kind),
        }
    }
}

impl std::error::Error for FsError {}

/// Thuộc tính của một tệp hoặc thư mục, đọc từ handle đã mở.
#[derive(Clone, Debug)]
pub struct Meta {
    pub attributes: u32,
    pub size: u64,
    /// Giây Unix.
    pub modified: i64,
    pub accessed: i64,
    pub created: i64,
    pub volume_serial: u32,
    pub file_index: u64,
}

impl Meta {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    pub fn is_readonly(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_READONLY != 0
    }
}

#[derive(Clone, Debug)]
pub struct DirEntry {
    pub name: String,
    pub attributes: u32,
    pub size: u64,
    pub modified: i64,
    pub accessed: i64,
    /// Reparse tag nếu mục này là reparse point.
    pub reparse_tag: Option<u32>,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    pub fn is_readonly(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_READONLY != 0
    }

    /// Junction, symlink hoặc mount point: không bao giờ được phục vụ.
    pub fn is_link(&self) -> bool {
        self.reparse_tag
            .is_some_and(|tag| tag & REPARSE_TAG_NAME_SURROGATE != 0)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DiskSpace {
    pub total: u64,
    pub free: u64,
    /// Dung lượng trống mà tài khoản chạy service được dùng (tính cả quota).
    pub available: u64,
}

/// Kết quả thăm dò quyền của service trên thư mục gốc.
#[derive(Clone, Debug)]
pub struct RootProbe {
    pub can_read: bool,
    pub can_write: bool,
    pub error: Option<FsError>,
}

struct OpenSpec {
    access: u32,
    share: u32,
    disposition: NTCREATEFILE_CREATE_DISPOSITION,
    options: u32,
}

/// Một thư mục gốc được chia sẻ. Rẻ để sao chép: chỉ giữ đường dẫn cấu hình.
///
/// Mọi hàm nhận đường dẫn đúng như máy khách thấy. Với thư mục bổ sung của tài khoản, hiện
/// ra tại `/Tên`, thành phần đầu của đường dẫn là tên đó và được bỏ đi trước khi chạm vào
/// hệ thống tệp.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sandbox {
    root: PathBuf,
    /// Số thành phần đầu của đường dẫn máy khách thấy ứng với nơi thư mục này hiện ra:
    /// 0 với thư mục chính của tài khoản (`/`), 1 với một thư mục bổ sung (`/Tên`).
    skip: usize,
}

impl Sandbox {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            skip: 0,
        }
    }

    /// Thư mục gốc hiện ra dưới dạng một thư mục con cấp một trong cây thư mục của máy khách.
    pub fn mounted(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            skip: 1,
        }
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    /// `path` chính là nơi thư mục gốc này hiện ra, không phải thứ gì bên trong nó.
    pub fn is_root(&self, path: &VPath) -> bool {
        path.components().len() <= self.skip
    }

    /// Phần của đường dẫn máy khách thấy nằm bên trong thư mục gốc này.
    fn local<'a>(&self, path: &'a VPath) -> Cow<'a, VPath> {
        if self.skip == 0 {
            Cow::Borrowed(path)
        } else {
            Cow::Owned(path.skip(self.skip))
        }
    }

    /// Đường dẫn Windows tương ứng, chỉ để hiển thị.
    pub fn display(&self, path: &VPath) -> String {
        self.local(path).display_under(&self.root)
    }

    /// Khóa nhận diện tệp đích để phát hiện hai phiên cùng ghi một đích.
    pub fn real_key(&self, path: &VPath) -> String {
        crate::vpath::fold_case(&self.display(path))
    }

    fn open_root(&self, access: u32) -> FsResult<OwnedHandle> {
        let wide = verbatim_wide(&self.root);
        // SAFETY: `wide` kết thúc bằng NUL và sống tới hết lời gọi.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_MODE(SHARE_ALL),
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|err| FsError::from_windows(&err, "open root").at_root())?;
        // SAFETY: handle vừa được CreateFileW trả về và chưa có chủ sở hữu nào khác.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        let meta = meta_of(&handle).map_err(FsError::at_root)?;
        if !meta.is_dir() {
            return Err(FsError::from_win32(267, "open root").at_root());
        }
        Ok(handle)
    }

    fn root(&self) -> FsResult<OwnedHandle> {
        self.open_root(FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
    }

    fn open(&self, path: &VPath, spec: OpenSpec, op: &'static str) -> FsResult<OwnedHandle> {
        let root = self.root()?;
        nt_open(&root, &path.to_nt_relative(), spec, op)
    }

    /// Kiểm tra bổ sung trên handle vừa mở: không phải liên kết đổi hướng tên và
    /// không phải tệp tạm nội bộ được gọi qua bí danh 8.3.
    fn guard(&self, path: &VPath, handle: &OwnedHandle, meta: &Meta) -> FsResult<()> {
        if meta.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            let tag = reparse_tag_of(handle)?;
            if tag & REPARSE_TAG_NAME_SURROGATE != 0 {
                return Err(FsError::new(FsErrorKind::Blocked, "reparse point"));
            }
        }
        if let Some(name) = path.file_name() {
            if may_be_short_name(name) {
                let actual = normalized_leaf_name(handle)
                    .map_err(|_| FsError::new(FsErrorKind::Blocked, "resolve name"))?;
                if is_staging_name(&actual) {
                    return Err(FsError::new(FsErrorKind::NotFound, "open"));
                }
            }
        }
        Ok(())
    }

    pub fn stat(&self, path: &VPath) -> FsResult<Meta> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: 0,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: 0,
            },
            "stat",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        Ok(meta)
    }

    pub fn open_dir(&self, path: &VPath) -> FsResult<DirReader> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_LIST_DIRECTORY,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: FILE_DIRECTORY_FILE.0,
            },
            "open directory",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        Ok(DirReader {
            handle,
            buffer: vec![0u64; DIR_BUFFER_WORDS],
            restart: true,
            done: false,
            meta,
        })
    }

    /// Mở tệp để đọc. Cho phép tiến trình khác đọc, ghi, xóa hoặc thay thế tệp
    /// trong lúc đang tải xuống; người đọc vẫn thấy nội dung cũ tới khi đóng.
    pub fn open_read(&self, path: &VPath) -> FsResult<(File, Meta)> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_GENERIC_READ,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "open",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        Ok((File::from(handle), meta))
    }

    /// Mở tệp đã có để ghi tại chỗ. Không cho tiến trình khác ghi hay xóa cùng lúc.
    pub fn open_write_existing(&self, path: &VPath, also_read: bool) -> FsResult<(File, Meta)> {
        let path = self.local(path);
        let path = path.as_ref();
        let mut access = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES;
        if also_read {
            access |= FILE_GENERIC_READ;
        }
        let handle = self.open(
            path,
            OpenSpec {
                access,
                share: SHARE_READ,
                disposition: FILE_OPEN,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "open for write",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        Ok((File::from(handle), meta))
    }

    /// Tạo tệp mới, lỗi nếu đã tồn tại. Handle có quyền đọc, ghi và xóa/đổi tên
    /// để sau đó công bố bằng [`publish`].
    pub fn create_new_file(&self, path: &VPath) -> FsResult<File> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
                share: SHARE_READ,
                disposition: FILE_CREATE,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "create",
        )?;
        Ok(File::from(handle))
    }

    /// Mở lại một tệp tạm còn dở với cùng quyền như lúc tạo.
    pub fn open_staging(&self, path: &VPath) -> FsResult<(File, Meta)> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE,
                share: SHARE_READ,
                disposition: FILE_OPEN,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "open partial upload",
        )?;
        let meta = meta_of(&handle)?;
        Ok((File::from(handle), meta))
    }

    pub fn create_dir(&self, path: &VPath) -> FsResult<()> {
        let path = self.local(path);
        let path = path.as_ref();
        if path.is_root() {
            return Err(FsError::new(FsErrorKind::AlreadyExists, "create directory"));
        }
        self.open(
            path,
            OpenSpec {
                access: FILE_LIST_DIRECTORY,
                share: SHARE_ALL,
                disposition: FILE_CREATE,
                options: FILE_DIRECTORY_FILE.0,
            },
            "create directory",
        )
        .map(drop)
    }

    pub fn remove_file(&self, path: &VPath) -> FsResult<()> {
        let path = self.local(path);
        let path = path.as_ref();
        if path.is_root() {
            return Err(FsError::new(FsErrorKind::IsADirectory, "remove"));
        }
        let handle = self.open(
            path,
            OpenSpec {
                access: DELETE,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "remove",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        delete_by_handle(&handle, "remove")
    }

    pub fn remove_dir(&self, path: &VPath) -> FsResult<()> {
        let path = self.local(path);
        let path = path.as_ref();
        if path.is_root() {
            return Err(FsError::new(FsErrorKind::Blocked, "remove directory"));
        }
        let handle = self.open(
            path,
            OpenSpec {
                access: DELETE | FILE_LIST_DIRECTORY,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: FILE_DIRECTORY_FILE.0,
            },
            "remove directory",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        delete_by_handle(&handle, "remove directory")
    }

    /// Đổi tên hoặc di chuyển trong cùng thư mục gốc. Nguồn được mở và kiểm tra
    /// trước, sau đó đổi tên trên chính handle đó vào handle thư mục đích.
    pub fn rename(&self, from: &VPath, to: &VPath, replace: bool) -> FsResult<()> {
        let (from, to) = (self.local(from), self.local(to));
        let (from, to) = (from.as_ref(), to.as_ref());
        let (Some(_), Some(to_parent), Some(to_name)) =
            (from.file_name(), to.parent(), to.file_name())
        else {
            return Err(FsError::new(FsErrorKind::Blocked, "rename"));
        };
        let root = self.root()?;
        let source = nt_open(
            &root,
            &from.to_nt_relative(),
            OpenSpec {
                access: DELETE,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: 0,
            },
            "rename",
        )?;
        let meta = meta_of(&source)?;
        self.guard(from, &source, &meta)?;

        let target_dir = if to_parent.is_root() {
            None
        } else {
            Some(nt_open(
                &root,
                &to_parent.to_nt_relative(),
                OpenSpec {
                    access: FILE_LIST_DIRECTORY,
                    share: SHARE_ALL,
                    disposition: FILE_OPEN,
                    options: FILE_DIRECTORY_FILE.0,
                },
                "rename",
            )?)
        };
        let target_dir = Some(target_dir.as_ref().unwrap_or(&root));
        match rename_by_handle(&source, target_dir, to_name, replace, "rename") {
            // Đổi tên chỉ khác hoa/thường: đích "đã tồn tại" chính là tệp nguồn. Đổi tên
            // cổ điển của Windows xử lý đúng trường hợp này mà không ghi đè tệp nào khác.
            Err(err)
                if err.kind == FsErrorKind::AlreadyExists
                    && !replace
                    && is_case_only_change(from, to) =>
            {
                let wide: Vec<u16> = to_name.encode_utf16().collect();
                let status = set_rename_info(&source, FileRenameInformation, 0, target_dir, &wide);
                if status.is_ok() {
                    Ok(())
                } else {
                    Err(FsError::from_ntstatus(status, "rename"))
                }
            }
            other => other,
        }
    }

    /// Đặt thời gian truy cập và sửa đổi (giây Unix). `None` giữ nguyên.
    pub fn set_times(
        &self,
        path: &VPath,
        accessed: Option<i64>,
        modified: Option<i64>,
    ) -> FsResult<()> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_WRITE_ATTRIBUTES,
                share: SHARE_ALL,
                disposition: FILE_OPEN,
                options: 0,
            },
            "set times",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        set_handle_times(&handle, accessed, modified)
    }

    pub fn truncate(&self, path: &VPath, len: u64) -> FsResult<()> {
        let path = self.local(path);
        let path = path.as_ref();
        let handle = self.open(
            path,
            OpenSpec {
                access: FILE_WRITE_DATA,
                share: SHARE_READ,
                disposition: FILE_OPEN,
                options: FILE_NON_DIRECTORY_FILE.0,
            },
            "truncate",
        )?;
        let meta = meta_of(&handle)?;
        self.guard(path, &handle, &meta)?;
        File::from(handle)
            .set_len(len)
            .map_err(|err| FsError::from_io(&err, "truncate"))
    }

    pub fn disk_space(&self) -> FsResult<DiskSpace> {
        let wide = verbatim_wide(&self.root);
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: các con trỏ ra trỏ tới biến cục bộ; `wide` kết thúc bằng NUL.
        unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide.as_ptr()),
                Some(&mut available),
                Some(&mut total),
                Some(&mut free),
            )
        }
        .map_err(|err| FsError::from_windows(&err, "disk space").at_root())?;
        Ok(DiskSpace {
            total,
            free,
            available,
        })
    }

    /// Thăm dò quyền mà tài khoản đang chạy service có trên thư mục gốc, không
    /// tạo hay sửa gì trên đĩa.
    pub fn probe(&self) -> RootProbe {
        let mut reader = match self.open_dir(&VPath::root()) {
            Ok(reader) => reader,
            Err(error) => {
                return RootProbe {
                    can_read: false,
                    can_write: false,
                    error: Some(error),
                }
            }
        };
        if let Err(error) = reader.next_batch() {
            return RootProbe {
                can_read: false,
                can_write: false,
                error: Some(error),
            };
        }
        match self
            .open_root(FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        {
            Ok(_) => RootProbe {
                can_read: true,
                can_write: true,
                error: None,
            },
            Err(error) => RootProbe {
                can_read: true,
                can_write: false,
                error: Some(error),
            },
        }
    }
}

fn is_case_only_change(from: &VPath, to: &VPath) -> bool {
    from != to && from.key() == to.key()
}

const DIR_BUFFER_WORDS: usize = 8 * 1024;

/// Liệt kê thư mục trên handle đã mở, theo từng lô có giới hạn bộ nhớ.
pub struct DirReader {
    handle: OwnedHandle,
    buffer: Vec<u64>,
    restart: bool,
    done: bool,
    meta: Meta,
}

impl DirReader {
    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Đọc lô kế tiếp. Trả danh sách rỗng khi đã hết. Không trả `.` và `..`.
    pub fn next_batch(&mut self) -> FsResult<Vec<DirEntry>> {
        if self.done {
            return Ok(Vec::new());
        }
        let class = if self.restart {
            FileFullDirectoryRestartInfo
        } else {
            FileFullDirectoryInfo
        };
        self.restart = false;
        let byte_len = self.buffer.len() * size_of::<u64>();
        // SAFETY: bộ đệm đủ `byte_len` byte, căn 8 byte, sống tới hết lời gọi.
        let result = unsafe {
            GetFileInformationByHandleEx(
                HANDLE(self.handle.as_raw_handle()),
                class,
                self.buffer.as_mut_ptr().cast(),
                byte_len as u32,
            )
        };
        if let Err(err) = result {
            let hr = err.code().0 as u32;
            if hr == 0x8007_0000 | ERROR_NO_MORE_FILES {
                self.done = true;
                return Ok(Vec::new());
            }
            return Err(FsError::from_windows(&err, "read directory"));
        }

        let base = self.buffer.as_ptr() as *const u8;
        let name_offset = offset_of!(FILE_FULL_DIR_INFO, FileName);
        let mut entries = Vec::new();
        let mut offset = 0usize;
        loop {
            if offset + name_offset > byte_len {
                break;
            }
            // SAFETY: kernel ghi các bản ghi FILE_FULL_DIR_INFO nối tiếp trong bộ đệm;
            // offset luôn nằm trong bộ đệm nhờ kiểm tra ở trên và bên dưới.
            let info =
                unsafe { ptr::read_unaligned(base.add(offset) as *const FILE_FULL_DIR_INFO) };
            let name_bytes = info.FileNameLength as usize;
            if offset + name_offset + name_bytes > byte_len {
                break;
            }
            // SAFETY: vùng tên nằm trọn trong bộ đệm (đã kiểm tra) và căn 2 byte.
            let wide = unsafe {
                std::slice::from_raw_parts(
                    base.add(offset + name_offset) as *const u16,
                    name_bytes / 2,
                )
            };
            // Tên không phải UTF-16 hợp lệ không thể biểu diễn qua SFTP nên bỏ qua.
            if let Ok(name) = String::from_utf16(wide) {
                if name != "." && name != ".." {
                    let is_reparse = info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
                    entries.push(DirEntry {
                        name,
                        attributes: info.FileAttributes,
                        size: info.EndOfFile.max(0) as u64,
                        modified: filetime_to_unix(info.LastWriteTime),
                        accessed: filetime_to_unix(info.LastAccessTime),
                        reparse_tag: is_reparse.then_some(info.EaSize),
                    });
                }
            }
            if info.NextEntryOffset == 0 {
                break;
            }
            offset += info.NextEntryOffset as usize;
        }
        Ok(entries)
    }
}

fn nt_open(
    root: &OwnedHandle,
    relative: &[u16],
    spec: OpenSpec,
    op: &'static str,
) -> FsResult<OwnedHandle> {
    let byte_len = relative.len() * 2;
    if byte_len > u16::MAX as usize - 2 {
        return Err(FsError::new(FsErrorKind::InvalidName, op));
    }
    let name = UNICODE_STRING {
        Length: byte_len as u16,
        MaximumLength: byte_len as u16,
        Buffer: PWSTR(relative.as_ptr() as *mut u16),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: HANDLE(root.as_raw_handle()),
        ObjectName: &name,
        Attributes: OBJECT_ATTRIBUTE_FLAGS(OBJ_CASE_INSENSITIVE.0 | OBJ_DONT_REPARSE.0),
        SecurityDescriptor: ptr::null(),
        SecurityQualityOfService: ptr::null(),
    };
    let mut io_status = IO_STATUS_BLOCK::default();
    let mut handle = HANDLE::default();
    // SAFETY: mọi con trỏ trỏ tới biến cục bộ còn sống; `relative` không bị kernel
    // sửa đổi dù UNICODE_STRING khai báo con trỏ mutable.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_ACCESS_RIGHTS(spec.access | SYNCHRONIZE | FILE_READ_ATTRIBUTES),
            &attributes,
            &mut io_status,
            None,
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_MODE(spec.share),
            spec.disposition,
            NTCREATEFILE_CREATE_OPTIONS(spec.options | FILE_SYNCHRONOUS_IO_NONALERT.0),
            None,
            0,
        )
    };
    if status.is_ok() {
        // SAFETY: NtCreateFile thành công trả về handle mới do ta sở hữu.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
    } else {
        Err(FsError::from_ntstatus(status, op))
    }
}

/// Đọc thuộc tính từ handle.
pub fn meta_of(handle: &impl AsRawHandle) -> FsResult<Meta> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: `info` là biến cục bộ hợp lệ, handle còn mở trong suốt lời gọi.
    unsafe { GetFileInformationByHandle(HANDLE(handle.as_raw_handle()), &mut info) }
        .map_err(|err| FsError::from_windows(&err, "query attributes"))?;
    let filetime = |ft: windows::Win32::Foundation::FILETIME| {
        filetime_to_unix(((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64)
    };
    Ok(Meta {
        attributes: info.dwFileAttributes,
        size: ((info.nFileSizeHigh as u64) << 32) | info.nFileSizeLow as u64,
        modified: filetime(info.ftLastWriteTime),
        accessed: filetime(info.ftLastAccessTime),
        created: filetime(info.ftCreationTime),
        volume_serial: info.dwVolumeSerialNumber,
        file_index: ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    })
}

fn query_info<T: Default>(
    handle: &impl AsRawHandle,
    class: FILE_INFO_BY_HANDLE_CLASS,
    op: &'static str,
) -> FsResult<T> {
    let mut info = T::default();
    // SAFETY: `info` có đúng kích thước của lớp thông tin được yêu cầu.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(handle.as_raw_handle()),
            class,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )
    }
    .map_err(|err| FsError::from_windows(&err, op))?;
    Ok(info)
}

fn reparse_tag_of(handle: &impl AsRawHandle) -> FsResult<u32> {
    let info: FILE_ATTRIBUTE_TAG_INFO =
        query_info(handle, FileAttributeTagInfo, "query reparse tag")?;
    Ok(info.ReparseTag)
}

/// Tên thật (dạng dài) của thành phần cuối, lấy từ handle.
fn normalized_leaf_name(handle: &impl AsRawHandle) -> FsResult<String> {
    let mut buffer = vec![0u64; 4200];
    let byte_len = buffer.len() * size_of::<u64>();
    // SAFETY: bộ đệm đủ lớn cho đường dẫn dài nhất (32767 ký tự UTF-16) và căn 8 byte.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(handle.as_raw_handle()),
            FileNormalizedNameInfo,
            buffer.as_mut_ptr().cast(),
            byte_len as u32,
        )
    }
    .map_err(|err| FsError::from_windows(&err, "resolve name"))?;
    let base = buffer.as_ptr() as *const u8;
    // SAFETY: kernel đã ghi FILE_NAME_INFO vào đầu bộ đệm.
    let name_bytes = unsafe { ptr::read_unaligned(base as *const u32) } as usize;
    let name_offset = offset_of!(FILE_NAME_INFO, FileName);
    if name_offset + name_bytes > byte_len {
        return Err(FsError::new(FsErrorKind::Other, "resolve name"));
    }
    // SAFETY: vùng tên nằm trọn trong bộ đệm và căn 2 byte.
    let wide =
        unsafe { std::slice::from_raw_parts(base.add(name_offset) as *const u16, name_bytes / 2) };
    let full = String::from_utf16_lossy(wide);
    Ok(full.rsplit('\\').next().unwrap_or("").to_string())
}

/// Công bố tệp tạm: đổi tên ngay trong thư mục chứa nó, trên handle đang mở.
/// Với `replace`, tệp đích bị thay nguyên tử kể cả khi đang có người đọc.
pub fn publish(file: &File, final_name: &str, replace: bool) -> FsResult<()> {
    rename_by_handle(file, None, final_name, replace, "publish")
}

/// Xóa tệp qua handle đang mở (handle phải có quyền `DELETE`).
pub fn delete_open_file(file: &File) -> FsResult<()> {
    delete_by_handle(file, "remove")
}

fn rename_by_handle(
    handle: &impl AsRawHandle,
    target_dir: Option<&OwnedHandle>,
    name: &str,
    replace: bool,
    op: &'static str,
) -> FsResult<()> {
    let wide: Vec<u16> = name.encode_utf16().collect();
    let posix_flags = FILE_RENAME_POSIX_SEMANTICS
        | if replace {
            FILE_RENAME_REPLACE_IF_EXISTS
        } else {
            0
        };
    let status = set_rename_info(
        handle,
        FileRenameInformationEx,
        posix_flags,
        target_dir,
        &wide,
    );
    if status.is_ok() {
        return Ok(());
    }
    if !is_unsupported_info_class(status) {
        return Err(FsError::from_ntstatus(status, op));
    }
    // Hệ thống tệp không hỗ trợ ngữ nghĩa POSIX (FAT, exFAT): dùng đổi tên cổ điển.
    let status = set_rename_info(
        handle,
        FileRenameInformation,
        replace as u32,
        target_dir,
        &wide,
    );
    if status.is_ok() {
        Ok(())
    } else {
        Err(FsError::from_ntstatus(status, op))
    }
}

fn set_rename_info(
    handle: &impl AsRawHandle,
    class: FILE_INFORMATION_CLASS,
    flags: u32,
    target_dir: Option<&OwnedHandle>,
    name: &[u16],
) -> NTSTATUS {
    // Bố cục FILE_RENAME_INFORMATION trên x64: Flags/ReplaceIfExists (0), RootDirectory (8),
    // FileNameLength (16), FileName (20).
    const ROOT_OFFSET: usize = 8;
    const LENGTH_OFFSET: usize = 16;
    const NAME_OFFSET: usize = 20;
    let name_bytes = name.len() * 2;
    let total = (NAME_OFFSET + name_bytes).max(24).next_multiple_of(8);
    let mut buffer = vec![0u64; total / 8];
    let base = buffer.as_mut_ptr() as *mut u8;
    let root_raw = target_dir.map_or(ptr::null_mut(), |dir| dir.as_raw_handle());
    // SAFETY: mọi lần ghi nằm trong `total` byte của bộ đệm vừa cấp phát và đã căn 8 byte.
    unsafe {
        (base as *mut u32).write(flags);
        (base.add(ROOT_OFFSET) as *mut *mut c_void).write(root_raw);
        (base.add(LENGTH_OFFSET) as *mut u32).write(name_bytes as u32);
        ptr::copy_nonoverlapping(
            name.as_ptr() as *const u8,
            base.add(NAME_OFFSET),
            name_bytes,
        );
    }
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: bộ đệm hợp lệ trong suốt lời gọi; handle còn mở.
    unsafe {
        NtSetInformationFile(
            HANDLE(handle.as_raw_handle()),
            &mut io_status,
            buffer.as_ptr().cast(),
            total as u32,
            class,
        )
    }
}

fn delete_by_handle(handle: &impl AsRawHandle, op: &'static str) -> FsResult<()> {
    let mut io_status = IO_STATUS_BLOCK::default();
    let flags: u32 = FILE_DISPOSITION_DELETE | FILE_DISPOSITION_POSIX_SEMANTICS;
    // SAFETY: truyền con trỏ tới biến cục bộ `flags` với đúng kích thước.
    let status = unsafe {
        NtSetInformationFile(
            HANDLE(handle.as_raw_handle()),
            &mut io_status,
            (&flags as *const u32).cast(),
            size_of::<u32>() as u32,
            FileDispositionInformationEx,
        )
    };
    if status.is_ok() {
        return Ok(());
    }
    if !is_unsupported_info_class(status) {
        return Err(FsError::from_ntstatus(status, op));
    }
    let delete_file: u8 = 1;
    let mut io_status = IO_STATUS_BLOCK::default();
    // SAFETY: như trên, với FILE_DISPOSITION_INFORMATION một byte.
    let status = unsafe {
        NtSetInformationFile(
            HANDLE(handle.as_raw_handle()),
            &mut io_status,
            (&delete_file as *const u8).cast(),
            size_of::<u8>() as u32,
            FileDispositionInformation,
        )
    };
    if status.is_ok() {
        Ok(())
    } else {
        Err(FsError::from_ntstatus(status, op))
    }
}

fn is_unsupported_info_class(status: NTSTATUS) -> bool {
    matches!(
        status.0,
        STATUS_INVALID_INFO_CLASS
            | STATUS_INVALID_PARAMETER
            | STATUS_NOT_SUPPORTED
            | STATUS_NOT_IMPLEMENTED
    )
}

/// Đặt thời gian trên handle đã mở với quyền ghi thuộc tính.
pub fn set_handle_times(
    handle: &impl AsRawHandle,
    accessed: Option<i64>,
    modified: Option<i64>,
) -> FsResult<()> {
    let info = FILE_BASIC_INFO {
        CreationTime: 0,
        LastAccessTime: accessed.map_or(0, unix_to_filetime),
        LastWriteTime: modified.map_or(0, unix_to_filetime),
        ChangeTime: 0,
        FileAttributes: 0,
    };
    // SAFETY: `info` là biến cục bộ đúng kiểu của lớp FileBasicInfo.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(handle.as_raw_handle()),
            FileBasicInfo,
            (&info as *const FILE_BASIC_INFO).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(|err| FsError::from_windows(&err, "set times"))
}

const FILETIME_UNIX_EPOCH: i64 = 116_444_736_000_000_000;

fn filetime_to_unix(filetime: i64) -> i64 {
    (filetime - FILETIME_UNIX_EPOCH).div_euclid(10_000_000)
}

fn unix_to_filetime(seconds: i64) -> i64 {
    seconds
        .saturating_mul(10_000_000)
        .saturating_add(FILETIME_UNIX_EPOCH)
        .max(1)
}

/// Chuyển đường dẫn tuyệt đối sang dạng `\\?\` để không bị giới hạn MAX_PATH và
/// không bị Win32 diễn giải lại.
fn verbatim_wide(path: &Path) -> Vec<u16> {
    let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let starts_with = |prefix: &str| {
        let prefix: Vec<u16> = prefix.encode_utf16().collect();
        wide.starts_with(&prefix)
    };
    let mut out: Vec<u16> = if starts_with(r"\\?\") {
        wide
    } else if starts_with(r"\\") {
        let mut unc: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
        unc.extend_from_slice(&wide[2..]);
        unc
    } else {
        let mut verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
        verbatim.extend_from_slice(&wide);
        verbatim
    };
    out.push(0);
    out
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RootPathError {
    #[error("the folder path is empty")]
    Empty,
    #[error("the folder path must be absolute, for example D:\\Share")]
    NotAbsolute,
    #[error("device paths are not supported")]
    DevicePath,
    #[error("the folder path is not valid")]
    Invalid,
}

/// Chuẩn hóa đường dẫn thư mục do quản trị viên nhập: tuyệt đối, dùng `\`, bỏ
/// `.`/`..` và dấu `\` thừa ở cuối.
pub fn normalize_root_path(input: &str) -> Result<PathBuf, RootPathError> {
    let trimmed = input.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err(RootPathError::Empty);
    }
    let unified = trimmed.replace('/', "\\");
    let unified = match unified.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => unified
            .strip_prefix(r"\\?\")
            .map(str::to_string)
            .unwrap_or(unified),
    };
    if unified.starts_with(r"\\.\") || unified.starts_with(r"\\?") {
        return Err(RootPathError::DevicePath);
    }
    let bytes = unified.as_bytes();
    let is_drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    let is_unc = unified.starts_with(r"\\") && unified.len() > 2;
    if !is_drive && !is_unc {
        return Err(RootPathError::NotAbsolute);
    }
    if unified.contains('\0') {
        return Err(RootPathError::Invalid);
    }

    let wide: Vec<u16> = unified.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: `wide` kết thúc bằng NUL; bộ đệm ra là slice hợp lệ.
        let len =
            unsafe { GetFullPathNameW(PCWSTR(wide.as_ptr()), Some(&mut buffer), None) } as usize;
        if len == 0 {
            return Err(RootPathError::Invalid);
        }
        if len < buffer.len() {
            buffer.truncate(len);
            break;
        }
        buffer.resize(len + 1, 0);
    }
    let mut full = String::from_utf16(&buffer).map_err(|_| RootPathError::Invalid)?;
    // Giữ `C:\` nhưng bỏ dấu `\` cuối của `D:\Share\`.
    while full.ends_with('\\') && !(full.len() == 3 && full.as_bytes()[1] == b':') {
        full.pop();
    }
    if full.is_empty() {
        return Err(RootPathError::Invalid);
    }
    Ok(PathBuf::from(full))
}

/// Đường dẫn thật sau khi phân giải junction, bí danh 8.3 và chữ hoa/thường.
/// Trả `None` nếu tài khoản chạy service không mở được thư mục.
pub fn canonical_root_path(path: &Path) -> Option<PathBuf> {
    let sandbox = Sandbox::new(path);
    let handle = sandbox.open_root(FILE_READ_ATTRIBUTES | SYNCHRONIZE).ok()?;
    let mut buffer = vec![0u16; 1024];
    loop {
        // SAFETY: handle còn mở; bộ đệm ra là slice hợp lệ.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                HANDLE(handle.as_raw_handle()),
                &mut buffer,
                GETFINALPATHNAMEBYHANDLE_FLAGS(0),
            )
        } as usize;
        if len == 0 {
            return None;
        }
        if len < buffer.len() {
            buffer.truncate(len);
            break;
        }
        buffer.resize(len + 1, 0);
    }
    let text = std::ffi::OsString::from_wide(&buffer)
        .to_string_lossy()
        .into_owned();
    let plain = match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    };
    Some(PathBuf::from(plain))
}

#[cfg(test)]
#[path = "winfs_tests.rs"]
mod tests;
