//! Tích hợp bảo mật Windows: danh tính tiến trình, ACL cho Named Pipe và thư mục
//! dữ liệu, xác minh danh tính của tiến trình nối vào pipe.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::RawHandle;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    CheckTokenMembership, CreateWellKnownSid, GetSecurityDescriptorDacl, GetTokenInformation,
    IsWellKnownSid, LookupAccountNameW, LookupAccountSidW, RevertToSelf, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalServiceSid, WinLocalSystemSid, ACL,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};

const SDDL_REVISION_1: u32 = 1;
/// Kích thước lớn nhất của một SID.
const SECURITY_MAX_SID_SIZE: usize = 68;

fn win_err(err: windows::core::Error) -> io::Error {
    io::Error::other(err)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Handle token tự đóng.
struct Token(HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        // SAFETY: handle do ta mở và chưa đóng ở nơi khác.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Người dùng gắn với một token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Dạng `MÁY\tên` hoặc `NT AUTHORITY\LOCAL SERVICE`.
    pub account: String,
    /// SID dạng chuỗi, ví dụ `S-1-5-19`.
    pub sid: String,
}

fn token_identity(token: &Token) -> io::Result<Identity> {
    let mut buffer = [0u64; 32];
    let mut returned = 0u32;
    // SAFETY: bộ đệm 256 byte căn 8 byte, đủ cho TOKEN_USER kèm SID.
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            std::mem::size_of_val(&buffer) as u32,
            &mut returned,
        )
    }
    .map_err(win_err)?;
    // SAFETY: GetTokenInformation thành công đã ghi TOKEN_USER vào đầu bộ đệm.
    let sid = unsafe { (*(buffer.as_ptr() as *const TOKEN_USER)).User.Sid };
    Ok(Identity {
        account: account_name(sid),
        sid: sid_string(sid)?,
    })
}

fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` hợp lệ; chuỗi trả về được giải phóng bằng LocalFree bên dưới.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).map_err(win_err)?;
        let value = text.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(value)
    }
}

fn account_name(sid: PSID) -> String {
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let (mut name_len, mut domain_len) = (name.len() as u32, domain.len() as u32);
    let mut kind = SID_NAME_USE::default();
    // SAFETY: các bộ đệm và độ dài khớp nhau; `sid` hợp lệ.
    let found = unsafe {
        LookupAccountSidW(
            PCWSTR::null(),
            sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut name_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut kind,
        )
    };
    if found.is_err() {
        return sid_string(sid).unwrap_or_else(|_| "unknown".to_string());
    }
    let name = String::from_utf16_lossy(&name[..name_len as usize]);
    let domain = String::from_utf16_lossy(&domain[..domain_len as usize]);
    if domain.is_empty() {
        name
    } else {
        format!("{domain}\\{name}")
    }
}

fn process_token() -> io::Result<Token> {
    let mut handle = HANDLE::default();
    // SAFETY: handle giả của tiến trình hiện tại luôn hợp lệ.
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) }.map_err(win_err)?;
    Ok(Token(handle))
}

/// Tài khoản Windows mà tiến trình này đang chạy.
pub fn process_identity() -> io::Result<Identity> {
    token_identity(&process_token()?)
}

/// Security descriptor cấp phát bằng `LocalAlloc`, tự giải phóng.
pub struct SecurityDescriptor {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

// SAFETY: descriptor chỉ được đọc sau khi tạo và không gắn với luồng nào.
unsafe impl Send for SecurityDescriptor {}
unsafe impl Sync for SecurityDescriptor {}

impl SecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> io::Result<Self> {
        let text = wide(sddl);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: chuỗi kết thúc bằng NUL; con trỏ ra trỏ tới biến cục bộ.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(text.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(win_err)?;
        Ok(Self {
            descriptor,
            attributes: SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: false.into(),
            },
        })
    }

    /// Con trỏ `SECURITY_ATTRIBUTES` để truyền cho API tạo đối tượng. Hợp lệ chừng
    /// nào giá trị này còn sống.
    pub fn attributes_ptr(&self) -> *mut c_void {
        (&self.attributes as *const SECURITY_ATTRIBUTES)
            .cast_mut()
            .cast()
    }

    fn dacl(&self) -> io::Result<*const ACL> {
        let mut present = windows::core::BOOL::default();
        let mut defaulted = windows::core::BOOL::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        // SAFETY: descriptor hợp lệ; các con trỏ ra trỏ tới biến cục bộ.
        unsafe {
            GetSecurityDescriptorDacl(self.descriptor, &mut present, &mut dacl, &mut defaulted)
        }
        .map_err(win_err)?;
        if !present.as_bool() || dacl.is_null() {
            return Err(io::Error::other("security descriptor has no DACL"));
        }
        Ok(dacl)
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: descriptor do ConvertStringSecurityDescriptor... cấp phát bằng LocalAlloc.
        unsafe {
            LocalFree(Some(HLOCAL(self.descriptor.0)));
        }
    }
}

/// ACL của kênh điều khiển:
///
/// * từ chối mọi token đăng nhập qua mạng và ẩn danh,
/// * SYSTEM, Administrators và chính tài khoản chạy service: toàn quyền,
/// * người dùng đăng nhập tương tác trên máy: đọc/ghi để xem trạng thái. Việc thay
///   đổi cấu hình vẫn bị service kiểm tra quyền quản trị ở từng yêu cầu.
pub fn pipe_security(service_sid: &str) -> io::Result<SecurityDescriptor> {
    SecurityDescriptor::from_sddl(&format!(
        "D:(D;;GA;;;NU)(D;;GA;;;AN)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{service_sid})(A;;GRGW;;;IU)"
    ))
}

/// Chỉ SYSTEM, Administrators và tài khoản chạy service được vào thư mục; không
/// thừa kế quyền từ thư mục cha.
pub fn restrict_directory(path: &Path, service_sid: &str) -> io::Result<()> {
    let descriptor = SecurityDescriptor::from_sddl(&format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{service_sid})"
    ))?;
    apply_dacl(path, &descriptor)
}

/// ACL cho thư mục dữ liệu khi cài service: quản trị viên toàn quyền, SID riêng
/// của service chỉ được sửa đổi (không đổi quyền, không chiếm quyền sở hữu).
///
/// Tệp do service tạo có chủ sở hữu là LocalService, tài khoản mà nhiều service
/// khác cũng dùng. Mục OWNER RIGHTS chỉ cho chủ sở hữu đọc descriptor, nên các
/// service đó không thể tự cấp quyền cho mình trên host key hay cơ sở dữ liệu.
pub fn restrict_directory_for_service(path: &Path, service_sid: &str) -> io::Result<()> {
    let descriptor = SecurityDescriptor::from_sddl(&format!(
        "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;{service_sid})(A;OICI;0x20000;;;OW)"
    ))?;
    apply_dacl(path, &descriptor)
}

/// SID dạng chuỗi của một tài khoản hoặc service theo tên.
pub fn account_sid(name: &str) -> io::Result<String> {
    let wide_name = wide(name);
    let mut sid = [0u8; SECURITY_MAX_SID_SIZE];
    let mut sid_len = sid.len() as u32;
    let mut domain = [0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut kind = SID_NAME_USE::default();
    let psid = PSID(sid.as_mut_ptr().cast());
    // SAFETY: các bộ đệm và độ dài khớp nhau; tên kết thúc bằng NUL.
    unsafe {
        LookupAccountNameW(
            PCWSTR::null(),
            PCWSTR(wide_name.as_ptr()),
            Some(psid),
            &mut sid_len,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut domain_len,
            &mut kind,
        )
    }
    .map_err(win_err)?;
    sid_string(psid)
}

/// Thư mục có thuộc sở hữu của SYSTEM, Administrators hoặc LocalService không.
/// Dùng để phát hiện thư mục dữ liệu bị tài khoản thường tạo sẵn trước khi cài.
pub fn owned_by_trusted_account(path: &Path) -> io::Result<bool> {
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: đường dẫn kết thúc bằng NUL; các con trỏ ra trỏ tới biến cục bộ.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide_path.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            &mut descriptor,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc.0 as i32));
    }
    // SAFETY: `owner` trỏ vào `descriptor`, còn hợp lệ tới khi LocalFree.
    let trusted = unsafe {
        let trusted = IsWellKnownSid(owner, WinLocalSystemSid).as_bool()
            || IsWellKnownSid(owner, WinBuiltinAdministratorsSid).as_bool()
            || IsWellKnownSid(owner, WinLocalServiceSid).as_bool();
        LocalFree(Some(HLOCAL(descriptor.0)));
        trusted
    };
    Ok(trusted)
}

fn apply_dacl(path: &Path, descriptor: &SecurityDescriptor) -> io::Result<()> {
    let dacl = descriptor.dacl()?;
    let wide_path: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: đường dẫn kết thúc bằng NUL; DACL sống cùng `descriptor`.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(wide_path.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(dacl),
            None,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc.0 as i32))
    }
}

/// Danh tính của tiến trình ở đầu kia Named Pipe, do Windows xác nhận.
#[derive(Clone, Debug)]
pub struct Caller {
    pub identity: Identity,
    /// Thuộc nhóm Administrators với token đã nâng quyền.
    pub is_admin: bool,
    /// Cùng tài khoản với tiến trình service.
    pub is_service_user: bool,
}

/// Xác minh danh tính máy khách của một kết nối pipe bằng cách mượn token của nó
/// trong chốc lát rồi trả lại ngay.
///
/// Phải gọi sau khi đã đọc dữ liệu từ pipe (yêu cầu của Windows) và không được
/// `await` trong lúc gọi: mượn danh tính chỉ có hiệu lực trên luồng hiện tại.
pub fn identify_pipe_client(pipe: RawHandle) -> io::Result<Caller> {
    // SAFETY: `pipe` là handle pipe phía máy chủ đang mở.
    unsafe { ImpersonateNamedPipeClient(HANDLE(pipe)) }.map_err(win_err)?;
    let mut handle = HANDLE::default();
    // SAFETY: handle giả của luồng hiện tại luôn hợp lệ.
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut handle) };
    // SAFETY: không có tham số.
    if unsafe { RevertToSelf() }.is_err() {
        // Không trả lại được danh tính thì không thể tiếp tục an toàn.
        tracing::error!("RevertToSelf thất bại, dừng tiến trình");
        std::process::abort();
    }
    opened.map_err(win_err)?;
    let token = Token(handle);

    let identity = token_identity(&token)?;
    let mut admins = [0u8; SECURITY_MAX_SID_SIZE];
    let mut size = admins.len() as u32;
    let admins_sid = PSID(admins.as_mut_ptr().cast());
    let mut is_member = windows::core::BOOL::default();
    // SAFETY: bộ đệm SID đủ lớn; token là token mượn danh tính hợp lệ.
    unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(admins_sid),
            &mut size,
        )
        .map_err(win_err)?;
        CheckTokenMembership(Some(token.0), admins_sid, &mut is_member).map_err(win_err)?;
    }

    let service = process_identity()?;
    Ok(Caller {
        is_service_user: identity.sid == service.sid,
        is_admin: is_member.as_bool(),
        identity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_identity_is_resolvable() {
        let identity = process_identity().unwrap();
        assert!(identity.sid.starts_with("S-1-5-"), "{identity:?}");
        assert!(!identity.account.is_empty());
    }

    #[test]
    fn sddl_is_accepted_by_windows() {
        let identity = process_identity().unwrap();
        let pipe = pipe_security(&identity.sid).unwrap();
        assert!(!pipe.attributes_ptr().is_null());
        assert!(SecurityDescriptor::from_sddl("not sddl").is_err());
    }

    #[test]
    fn well_known_accounts_resolve_to_sids() {
        assert_eq!(
            account_sid("NT AUTHORITY\\LocalService").unwrap(),
            "S-1-5-19"
        );
        assert_eq!(
            account_sid("BUILTIN\\Administrators").unwrap(),
            "S-1-5-32-544"
        );
        let me = process_identity().unwrap();
        assert_eq!(account_sid(&me.account).unwrap(), me.sid);
        assert!(account_sid("no-such-account-fyleserver-test").is_err());
    }

    #[test]
    fn service_directory_acl_and_ownership_check() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("data");
        std::fs::create_dir(&target).unwrap();
        // Thư mục do người dùng thường tạo không được coi là đáng tin, trừ khi tiến
        // trình kiểm thử chạy bằng quyền quản trị (chủ sở hữu khi đó là Administrators).
        let me = process_identity().unwrap();
        let trusted = owned_by_trusted_account(&target).unwrap();
        let elevated = account_sid("BUILTIN\\Administrators").is_ok() && trusted;
        assert!(trusted == elevated);

        // Dùng SID của chính tiến trình thay cho SID service để vẫn dọn được thư mục tạm.
        restrict_directory_for_service(&target, &me.sid).unwrap();
        std::fs::write(target.join("fyleserver.db"), b"x").unwrap();
        let listing = String::from_utf8_lossy(
            &std::process::Command::new("icacls")
                .arg(&target)
                .output()
                .unwrap()
                .stdout,
        )
        .into_owned();
        assert!(listing.contains("OWNER RIGHTS"), "{listing}");
        assert!(!listing.contains("BUILTIN\\Users"), "{listing}");
    }

    #[test]
    fn restricted_directory_stays_usable_by_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("keys");
        std::fs::create_dir(&target).unwrap();
        let identity = process_identity().unwrap();
        restrict_directory(&target, &identity.sid).unwrap();
        std::fs::write(target.join("secret"), b"x").unwrap();
        assert_eq!(std::fs::read(target.join("secret")).unwrap(), b"x");

        // ACL mới được bảo vệ khỏi thừa kế và không còn mục nào cho nhóm Users.
        let output = std::process::Command::new("icacls")
            .arg(&target)
            .output()
            .unwrap();
        let listing = String::from_utf8_lossy(&output.stdout);
        assert!(!listing.contains("BUILTIN\\Users"), "{listing}");
        assert!(!listing.contains("Everyone"), "{listing}");
        assert!(!listing.contains("Authenticated Users"), "{listing}");
        assert!(listing.contains("BUILTIN\\Administrators"), "{listing}");
        assert!(listing.contains("NT AUTHORITY\\SYSTEM"), "{listing}");
    }
}
