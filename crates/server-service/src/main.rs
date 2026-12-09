//! Tệp thực thi của service FyleServer.
//!
//! * `run` do Service Control Manager gọi.
//! * `console` chạy máy chủ trong cửa sổ lệnh để phát triển và kiểm thử.
//! * `install`, `uninstall`, `start`, `stop` quản lý Windows Service (cần quyền quản trị).
//! * `firewall` quản lý quy tắc Tường lửa Windows cho mạng LAN.
//! * `internet` hỏi router địa chỉ WAN và mở hoặc đóng cổng chuyển tiếp (UPnP).
//! * `ctl` gửi lệnh quản trị tới service đang chạy.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use fyle_service::ctl::{self, CtlCommand};
use fyle_service::{firewall, internet, service};

#[derive(Parser, Debug)]
#[command(
    name = "fyleserver-service",
    version,
    about = "FyleServer - SFTP, FTPS & FTP Server for Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Chạy dưới Service Control Manager (do Windows gọi).
    Run,
    /// Chạy ở chế độ console để phát triển và kiểm thử.
    Console {
        /// Thư mục chứa cơ sở dữ liệu, host key và log.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Tên Named Pipe của kênh điều khiển.
        #[arg(long)]
        pipe: Option<String>,
        /// Bật listener SFTP ngay khi khởi động.
        #[arg(long)]
        listen: bool,
    },
    /// Đăng ký Windows Service và chuẩn bị thư mục dữ liệu.
    Install {
        /// Không khởi động service sau khi đăng ký.
        #[arg(long)]
        no_start: bool,
    },
    /// Dừng và gỡ Windows Service.
    Uninstall {
        /// Xóa cả cấu hình, tài khoản, lịch sử và host key.
        #[arg(long)]
        purge_data: bool,
    },
    /// Khởi động Windows Service.
    Start,
    /// Dừng Windows Service.
    Stop,
    /// In trạng thái cài đặt của Windows Service.
    ServiceStatus,
    /// Quy tắc Tường lửa Windows cho kết nối từ mạng LAN.
    Firewall {
        #[command(subcommand)]
        action: FirewallAction,
    },
    /// Kết nối từ Internet: địa chỉ WAN của router và cổng chuyển tiếp (UPnP).
    Internet {
        #[command(subcommand)]
        action: InternetAction,
    },
    /// Gửi lệnh quản trị tới service đang chạy.
    Ctl {
        /// Tên Named Pipe của kênh điều khiển.
        #[arg(long)]
        pipe: Option<String>,
        #[command(subcommand)]
        command: CtlCommand,
    },
}

#[derive(Subcommand, Debug)]
enum FirewallAction {
    /// Kiểm tra quy tắc đã tồn tại chưa.
    Status,
    /// Cho phép máy khác kết nối tới service qua Tường lửa Windows.
    Allow {
        /// `lan`: chỉ máy cùng mạng con trên mạng Riêng tư và Miền. `any`: mọi địa chỉ
        /// trên mọi hồ sơ mạng, kể cả từ Internet.
        #[arg(long, value_enum, default_value_t = firewall::Scope::Lan)]
        scope: firewall::Scope,
    },
    /// Gỡ quy tắc.
    Remove,
}

#[derive(Subcommand, Debug)]
enum InternetAction {
    /// In địa chỉ WAN của router và tình trạng cổng chuyển tiếp, dạng JSON.
    Status {
        /// Cổng SFTP của máy chủ.
        #[arg(long)]
        port: u16,
    },
    /// Nhờ router chuyển tiếp cổng này về máy này.
    Open {
        #[arg(long)]
        port: u16,
    },
    /// Gỡ cổng chuyển tiếp trên router.
    Close {
        #[arg(long)]
        port: u16,
    },
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Run => service::dispatch(),
        Command::Console {
            data_dir,
            pipe,
            listen,
        } => service::run_console(
            data_dir.unwrap_or_else(service::console_data_dir),
            pipe.unwrap_or_else(fyle_shared::pipe_name),
            listen,
        ),
        Command::Install { no_start } => service::install(!no_start),
        Command::Uninstall { purge_data } => service::uninstall(purge_data),
        Command::Start => service::start(),
        Command::Stop => service::stop(),
        Command::ServiceStatus => {
            let state = service::install_state()?;
            println!("{}", serde_json::to_string(&state)?);
            Ok(())
        }
        Command::Firewall { action } => {
            match action {
                FirewallAction::Status => {
                    println!("{}", serde_json::to_string(&firewall::status()?)?);
                }
                FirewallAction::Allow { scope } => {
                    firewall::allow(scope)?;
                    println!(
                        "{}",
                        if scope == firewall::Scope::Any {
                            "Đã cho phép kết nối từ mọi mạng qua Tường lửa Windows."
                        } else {
                            "Đã cho phép kết nối từ mạng LAN qua Tường lửa Windows."
                        }
                    );
                }
                FirewallAction::Remove => {
                    firewall::remove()?;
                    println!("Đã gỡ quy tắc Tường lửa Windows của FyleServer.");
                }
            }
            Ok(())
        }
        Command::Internet { action } => {
            match action {
                InternetAction::Status { port } => {
                    println!("{}", serde_json::to_string(&internet::status(port))?);
                }
                InternetAction::Open { port } => {
                    internet::open(port)?;
                    println!("Router đã chuyển tiếp cổng {port} về máy này.");
                }
                InternetAction::Close { port } => {
                    internet::close(port)?;
                    println!("Đã gỡ cổng chuyển tiếp {port} trên router.");
                }
            }
            Ok(())
        }
        Command::Ctl { pipe, command } => {
            let pipe = pipe.unwrap_or_else(fyle_shared::pipe_name);
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(ctl::run(&pipe, command))
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Lỗi: {err:#}");
            ExitCode::FAILURE
        }
    }
}
