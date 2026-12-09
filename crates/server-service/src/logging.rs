//! Log có cấu trúc bằng `tracing`.
//!
//! Tệp log là JSON mỗi dòng một bản ghi, xoay theo ngày và giữ 14 ngày. Ở chế độ
//! console có thêm bản rút gọn ra stderr. Mật khẩu và khóa riêng không bao giờ
//! được đưa vào trường log nào.

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

/// Biến môi trường chỉnh mức log, cú pháp của `EnvFilter` (ví dụ `debug` hoặc
/// `info,fyle_core=debug`).
pub const LOG_ENV_VAR: &str = "FYLESERVER_LOG";
/// Thư viện SFTP ghi cảnh báo mỗi khi một kênh đóng giữa chừng; các trường hợp đó
/// đã được FyleServer ghi nhận ở mức phiên và lượt truyền.
const DEFAULT_FILTER: &str = "info,russh=warn,russh_sftp=error";

/// Giữ luồng ghi log nền sống; hủy nó sẽ đẩy nốt các dòng còn trong bộ đệm.
pub struct LogGuard {
    _file: Option<WorkerGuard>,
}

pub fn init(log_dir: Option<&Path>, console: bool) -> LogGuard {
    let filter =
        EnvFilter::try_from_env(LOG_ENV_VAR).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));

    let (file_layer, guard) = match log_dir.and_then(|dir| {
        RollingFileAppender::builder()
            .rotation(Rotation::DAILY)
            .filename_prefix("fyleserver")
            .filename_suffix("log")
            .max_log_files(14)
            .build(dir)
            .ok()
    }) {
        Some(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            let layer = fmt::layer().json().with_ansi(false).with_writer(writer);
            (Some(layer), Some(guard))
        }
        None => (None, None),
    };
    let console_layer = console.then(|| {
        fmt::layer()
            .compact()
            .with_target(false)
            .with_writer(std::io::stderr)
    });

    // `try_init` để kiểm thử gọi nhiều lần không gây panic.
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(console_layer)
        .try_init();
    LogGuard { _file: guard }
}
