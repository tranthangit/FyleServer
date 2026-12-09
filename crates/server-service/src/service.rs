//! Tích hợp Windows Service: chạy dưới Service Control Manager, cài đặt, gỡ và
//! điều khiển service.
//!
//! Service chạy bằng tài khoản `NT AUTHORITY\LocalService` với danh sách đặc quyền
//! rút gọn. Thư mục dữ liệu (cơ sở dữ liệu, SSH host key, log) chỉ cấp cho SYSTEM,
//! Administrators và SID riêng của service, nên các service khác cùng chạy bằng
//! LocalService cũng không đọc được host key.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use fyle_shared::{RunMode, DEFAULT_PIPE_NAME, SERVICE_DISPLAY_NAME, SERVICE_NAME};
use tokio::sync::watch;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceDependency, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceSidType, ServiceStartType, ServiceState,
    ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::app::{App, AppOptions};
use crate::ipc::IpcServer;
use crate::{logging, winsec};

const SERVICE_DESCRIPTION: &str =
    "Máy chủ truyền tệp FyleServer (SFTP, FTPS, FTP). Chia sẻ thư mục trên máy này cho các tài khoản được cấp quyền.";
const SERVICE_ACCOUNT: &str = "NT AUTHORITY\\LocalService";
/// 1060 = ERROR_SERVICE_DOES_NOT_EXIST.
const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;

/// Thư mục dữ liệu khi chạy dưới dạng Windows Service.
pub fn service_data_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").unwrap_or_else(|| OsString::from("C:\\ProgramData"));
    PathBuf::from(base).join("FyleServer")
}

/// Thư mục dữ liệu mặc định ở chế độ console.
pub fn console_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FyleServer").join("console")
}

define_windows_service!(ffi_service_main, service_main);

/// Trao quyền điều khiển cho Service Control Manager. Chỉ thành công khi tiến
/// trình do SCM khởi chạy.
pub fn dispatch() -> anyhow::Result<()> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
        .context("không kết nối được Service Control Manager (lệnh `run` chỉ dành cho Windows gọi)")
}

fn service_main(_arguments: Vec<OsString>) {
    let data_dir = service_data_dir();
    let _ = std::fs::create_dir_all(data_dir.join("logs"));
    let _log = logging::init(Some(&data_dir.join("logs")), false);
    if let Err(err) = run_service(data_dir) {
        tracing::error!(error = format!("{err:#}"), "service dừng do lỗi");
    }
}

fn run_service(data_dir: PathBuf) -> anyhow::Result<()> {
    let (stop_tx, stop_rx) = watch::channel(false);
    let handler = move |control: ServiceControl| -> ServiceControlHandlerResult {
        match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = stop_tx.send(true);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        }
    };
    let status_handle = service_control_handler::register(SERVICE_NAME, handler)?;
    let report = |state: ServiceState, exit_code: u32, wait: Duration| {
        let accepted = if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        };
        let pending = matches!(
            state,
            ServiceState::StartPending | ServiceState::StopPending
        );
        let _ = status_handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            exit_code: ServiceExitCode::Win32(exit_code),
            checkpoint: u32::from(pending),
            wait_hint: wait,
            process_id: None,
        });
    };

    report(ServiceState::StartPending, 0, Duration::from_secs(20));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("fyle-worker")
        .build()?;
    let outcome: anyhow::Result<()> = runtime.block_on(async {
        let app = App::start(AppOptions {
            data_dir,
            mode: RunMode::Service,
            force_listen: false,
        })
        .await?;
        // Ở chế độ service luôn dùng tên pipe cố định, không nhận từ biến môi trường.
        let ipc = IpcServer::bind(app.clone(), DEFAULT_PIPE_NAME)
            .context("không mở được kênh điều khiển")?;
        report(ServiceState::Running, 0, Duration::ZERO);

        let ipc_task = tokio::spawn(ipc.run(stop_rx.clone()));
        let mut stop = stop_rx;
        let _ = stop.changed().await;
        report(ServiceState::StopPending, 0, Duration::from_secs(20));
        app.shutdown().await;
        let _ = ipc_task.await;
        Ok(())
    });
    runtime.shutdown_timeout(Duration::from_secs(5));
    report(
        ServiceState::Stopped,
        u32::from(outcome.is_err()),
        Duration::ZERO,
    );
    outcome
}

/// Chạy ở chế độ console cho tới khi nhận Ctrl+C.
pub fn run_console(data_dir: PathBuf, pipe_name: String, force_listen: bool) -> anyhow::Result<()> {
    let data_dir = std::path::absolute(&data_dir).unwrap_or(data_dir);
    std::fs::create_dir_all(data_dir.join("logs"))
        .with_context(|| format!("không tạo được thư mục dữ liệu {}", data_dir.display()))?;
    let _log = logging::init(Some(&data_dir.join("logs")), true);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("fyle-worker")
        .build()?;
    runtime.block_on(async {
        let app: Arc<App> = App::start(AppOptions {
            data_dir,
            mode: RunMode::Console,
            force_listen,
        })
        .await?;
        let ipc = IpcServer::bind(app.clone(), &pipe_name).with_context(|| {
            format!("không mở được kênh điều khiển {pipe_name} (service hoặc bản console khác đang chạy?)")
        })?;
        let (stop_tx, stop_rx) = watch::channel(false);
        let ipc_task = tokio::spawn(ipc.run(stop_rx));

        let status = app.status();
        println!("FyleServer {} - chế độ console", status.version);
        println!("  Thư mục dữ liệu : {}", status.data_dir);
        println!("  Kênh điều khiển : {pipe_name}");
        println!("  Host key        : {} {}", status.host_key.algorithm, status.host_key.fingerprint_sha256);
        println!("  Listener        : {:?}", status.listener.state);
        println!("Nhấn Ctrl+C để dừng.");

        tokio::signal::ctrl_c().await?;
        let _ = stop_tx.send(true);
        app.shutdown().await;
        let _ = ipc_task.await;
        Ok(())
    })
}

fn manager(access: ServiceManagerAccess) -> anyhow::Result<ServiceManager> {
    ServiceManager::local_computer(None::<&str>, access)
        .context("không mở được Service Control Manager; hãy chạy bằng quyền quản trị")
}

fn is_missing(err: &windows_service::Error) -> bool {
    matches!(err, windows_service::Error::Winapi(io) if io.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST))
}

fn wait_for_state(
    service: &windows_service::service::Service,
    wanted: ServiceState,
    limit: Duration,
) -> anyhow::Result<bool> {
    let deadline = Instant::now() + limit;
    loop {
        if service.query_status()?.current_state == wanted {
            return Ok(true);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Chỉ định danh sách đặc quyền tối thiểu cho service.
fn set_required_privileges(service: &windows_service::service::Service) -> anyhow::Result<()> {
    use windows::core::PWSTR;
    use windows::Win32::System::Services::{
        ChangeServiceConfig2W, SC_HANDLE, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
        SERVICE_REQUIRED_PRIVILEGES_INFOW,
    };
    // Chuỗi multi-sz: mỗi đặc quyền kết thúc bằng NUL, cả danh sách kết thúc bằng NUL nữa.
    let mut privileges: Vec<u16> = "SeChangeNotifyPrivilege\0\0".encode_utf16().collect();
    let info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: PWSTR(privileges.as_mut_ptr()),
    };
    // SAFETY: handle service còn mở; `info` và chuỗi đặc quyền sống tới hết lời gọi.
    unsafe {
        ChangeServiceConfig2W(
            SC_HANDLE(service.raw_handle() as *mut _),
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            Some((&info as *const SERVICE_REQUIRED_PRIVILEGES_INFOW).cast()),
        )
    }
    .context("không đặt được danh sách đặc quyền của service")
}

/// Tạo thư mục dữ liệu với ACL chặt trước khi service chạy lần đầu.
fn prepare_data_dir() -> anyhow::Result<PathBuf> {
    let dir = service_data_dir();
    if dir.exists() && !winsec::owned_by_trusted_account(&dir).unwrap_or(false) {
        // Thư mục do tài khoản không đáng tin tạo sẵn: không dùng nội dung của nó.
        let aside = dir.with_file_name(format!(
            "FyleServer.untrusted-{}",
            fyle_core::registry::now_ms()
        ));
        std::fs::rename(&dir, &aside).with_context(|| {
            format!(
                "thư mục dữ liệu {} không đáng tin và không dời đi được",
                dir.display()
            )
        })?;
        eprintln!(
            "Cảnh báo: đã dời thư mục dữ liệu không đáng tin sang {}",
            aside.display()
        );
    }
    std::fs::create_dir_all(dir.join("keys"))?;
    std::fs::create_dir_all(dir.join("logs"))?;
    let service_sid = winsec::account_sid(&format!("NT SERVICE\\{SERVICE_NAME}"))
        .context("không tra được SID của service")?;
    winsec::restrict_directory_for_service(&dir, &service_sid)
        .with_context(|| format!("không đặt được ACL cho {}", dir.display()))?;
    Ok(dir)
}

/// Đăng ký (hoặc cập nhật) Windows Service và chuẩn bị thư mục dữ liệu.
pub fn install(start: bool) -> anyhow::Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let executable = std::env::current_exe()?;
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: executable.clone(),
        launch_arguments: vec![OsString::from("run")],
        dependencies: vec![ServiceDependency::Service(OsString::from("Tcpip"))],
        account_name: Some(OsString::from(SERVICE_ACCOUNT)),
        account_password: None,
    };
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::QUERY_CONFIG
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(existing) => {
            // Cập nhật bản đã cài: dừng, đổi cấu hình rồi chạy lại.
            if existing.query_status()?.current_state != ServiceState::Stopped {
                let _ = existing.stop();
                if !wait_for_state(&existing, ServiceState::Stopped, Duration::from_secs(30))? {
                    bail!("service đang chạy và không dừng được trong 30 giây");
                }
            }
            existing.change_config(&info)?;
            existing
        }
        Err(err) if is_missing(&err) => manager.create_service(&info, access)?,
        Err(err) => return Err(err).context("không mở được service đã cài"),
    };

    service.set_description(SERVICE_DESCRIPTION)?;
    service.set_config_service_sid_info(ServiceSidType::Unrestricted)?;
    set_required_privileges(&service)?;
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(5),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(30),
            },
            ServiceAction {
                action_type: ServiceActionType::Restart,
                delay: Duration::from_secs(60),
            },
        ]),
    })?;
    service.set_failure_actions_on_non_crash_failures(true)?;

    let data_dir = prepare_data_dir()?;
    println!("Đã đăng ký service `{SERVICE_NAME}`");
    println!("  Tệp thực thi    : {}", executable.display());
    println!("  Tài khoản chạy  : {SERVICE_ACCOUNT}");
    println!("  Thư mục dữ liệu : {}", data_dir.display());

    if start {
        service.start::<&OsStr>(&[])?;
        if wait_for_state(&service, ServiceState::Running, Duration::from_secs(30))? {
            println!("Service đang chạy.");
        } else {
            bail!(
                "service không chuyển sang trạng thái chạy; xem log trong {}",
                data_dir.join("logs").display()
            );
        }
    }
    Ok(())
}

/// Dừng và gỡ service. Dữ liệu chỉ bị xóa khi được yêu cầu rõ ràng.
pub fn uninstall(purge_data: bool) -> anyhow::Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    match manager.open_service(SERVICE_NAME, access) {
        Ok(service) => {
            if service.query_status()?.current_state != ServiceState::Stopped {
                let _ = service.stop();
                if !wait_for_state(&service, ServiceState::Stopped, Duration::from_secs(30))? {
                    bail!("service không dừng được trong 30 giây");
                }
            }
            service.delete()?;
            println!("Đã gỡ service `{SERVICE_NAME}`.");
        }
        Err(err) if is_missing(&err) => println!("Service `{SERVICE_NAME}` chưa được cài."),
        Err(err) => return Err(err).context("không mở được service; hãy chạy bằng quyền quản trị"),
    }
    let data_dir = service_data_dir();
    if purge_data {
        if data_dir.exists() {
            remove_data_dir(&data_dir)?;
            println!("Đã xóa dữ liệu trong {}.", data_dir.display());
        }
    } else if data_dir.exists() {
        println!(
            "Giữ lại cấu hình, tài khoản, lịch sử và host key trong {}.",
            data_dir.display()
        );
    }
    Ok(())
}

fn remove_data_dir(dir: &Path) -> anyhow::Result<()> {
    // Chỉ xóa đúng thư mục dữ liệu của FyleServer, không bao giờ một đường dẫn tùy ý.
    if dir != service_data_dir() || dir.file_name() != Some(OsStr::new("FyleServer")) {
        bail!("từ chối xóa {}", dir.display());
    }
    std::fs::remove_dir_all(dir).with_context(|| format!("không xóa được {}", dir.display()))
}

pub fn start() -> anyhow::Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::START,
        )
        .context("service chưa được cài hoặc thiếu quyền quản trị")?;
    if service.query_status()?.current_state == ServiceState::Running {
        println!("Service đang chạy.");
        return Ok(());
    }
    service.start::<&OsStr>(&[])?;
    if !wait_for_state(&service, ServiceState::Running, Duration::from_secs(30))? {
        bail!("service không khởi động được trong 30 giây");
    }
    println!("Service đang chạy.");
    Ok(())
}

pub fn stop() -> anyhow::Result<()> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP,
        )
        .context("service chưa được cài hoặc thiếu quyền quản trị")?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        service.stop()?;
        if !wait_for_state(&service, ServiceState::Stopped, Duration::from_secs(30))? {
            bail!("service không dừng được trong 30 giây");
        }
    }
    println!("Service đã dừng.");
    Ok(())
}

/// Trạng thái cài đặt của service, không cần quyền quản trị.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    NotInstalled,
    Stopped,
    StartPending,
    Running,
    StopPending,
    Other,
}

pub fn install_state() -> anyhow::Result<InstallState> {
    let manager = manager(ServiceManagerAccess::CONNECT)?;
    match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
        Ok(service) => Ok(match service.query_status()?.current_state {
            ServiceState::Stopped => InstallState::Stopped,
            ServiceState::StartPending => InstallState::StartPending,
            ServiceState::Running => InstallState::Running,
            ServiceState::StopPending => InstallState::StopPending,
            _ => InstallState::Other,
        }),
        Err(err) if is_missing(&err) => Ok(InstallState::NotInstalled),
        Err(err) => Err(err.into()),
    }
}
