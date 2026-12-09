//! Chạy tệp thực thi của service với quyền quản trị (qua hộp thoại UAC của Windows).

use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject, INFINITE,
};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

use crate::lang::tr;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 1223 = ERROR_CANCELLED: người dùng từ chối hộp thoại UAC.
const ERROR_CANCELLED: u32 = 1223;

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Tiến trình hiện tại có đang chạy với token quản trị đã nâng quyền không.
pub fn is_elevated() -> bool {
    let mut token = HANDLE::default();
    // SAFETY: handle giả của tiến trình hiện tại luôn hợp lệ; token được đóng bên dưới.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Ghép tham số thành một dòng lệnh, bọc ngoặc kép phần có khoảng trắng.
fn command_line(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|part| {
            if part.contains(' ') {
                format!("\"{part}\"")
            } else {
                part.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_execute(executable: &Path, arguments: &str, show: i32, wait: bool) -> Result<u32, String> {
    let file = wide(executable.as_os_str());
    let params = wide(std::ffi::OsStr::new(arguments));
    let verb = wide(std::ffi::OsStr::new("runas"));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: show,
        ..Default::default()
    };
    // SAFETY: mọi chuỗi kết thúc bằng NUL và sống tới hết lời gọi.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        return if error.code().0 as u32 & 0xFFFF == ERROR_CANCELLED {
            Err(tr(
                "Bạn đã từ chối yêu cầu quyền quản trị",
                "You declined the administrator prompt",
            )
            .to_string())
        } else {
            let what = tr(
                "Không chạy được với quyền quản trị",
                "Could not run as administrator",
            );
            Err(format!("{what}: {error}"))
        };
    }
    if info.hProcess.is_invalid() {
        return Ok(0);
    }
    let mut exit_code = 0u32;
    // SAFETY: hProcess hợp lệ nhờ SEE_MASK_NOCLOSEPROCESS và được đóng tại đây.
    unsafe {
        if wait {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = GetExitCodeProcess(info.hProcess, &mut exit_code);
        }
        let _ = CloseHandle(info.hProcess);
    }
    Ok(exit_code)
}

/// Chạy tệp thực thi của service với quyền quản trị và đợi nó kết thúc.
pub fn run_elevated(executable: &Path, arguments: &[String]) -> Result<(), String> {
    match shell_execute(executable, &command_line(arguments), SW_HIDE.0, true)? {
        0 => Ok(()),
        code if crate::lang::english() => Err(format!(
            "The administrative action failed (exit code {code}). See the service log for details."
        )),
        code => Err(format!(
            "Thao tác quản trị thất bại (mã thoát {code}). Xem log của service để biết chi tiết."
        )),
    }
}

/// Mở ứng dụng với quyền quản trị, không đợi.
pub fn launch_elevated(executable: &Path) -> Result<(), String> {
    shell_execute(executable, "", SW_SHOWNORMAL.0, false).map(drop)
}

/// Chạy lệnh không cần nâng quyền, không hiện cửa sổ, trả stdout.
pub fn run_hidden(executable: &Path, arguments: &[&str]) -> Result<Vec<u8>, String> {
    let output = std::process::Command::new(executable)
        .args(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|err| err.to_string())?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}
