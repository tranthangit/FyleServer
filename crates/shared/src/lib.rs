//! Kiểu dữ liệu và hợp đồng IPC dùng chung giữa service và desktop của FyleServer.
//!
//! Service là nguồn dữ liệu chính. Desktop và công cụ dòng lệnh chỉ trao đổi với
//! service qua Named Pipe bằng các kiểu trong crate này.

pub mod frame;
pub mod model;
pub mod protocol;

#[cfg(all(windows, feature = "client"))]
pub mod client;

pub use model::*;
pub use protocol::*;

/// Tên Named Pipe mặc định của kênh điều khiển.
pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\FyleServer.Control";

/// Biến môi trường cho phép desktop và `ctl` trỏ sang một pipe khác (dùng khi phát triển).
pub const PIPE_ENV_VAR: &str = "FYLESERVER_PIPE";

/// Phiên bản hợp đồng IPC. Tăng khi có thay đổi không tương thích ngược.
///
/// * 2: sự kiện và ảnh chụp trạng thái mang số thứ tự (`seq`).
/// * 3: cấu hình và trạng thái FTP/FTPS; phiên và lượt truyền mang giao thức.
/// * 4: khóa SSH, giới hạn và thư mục bổ sung của tài khoản, tài khoản khách, hành động sau
///   tải lên, FTPS ngầm định và chứng chỉ FTPS, thống kê lưu lượng, sao lưu và khôi phục.
pub const PROTOCOL_VERSION: u32 = 4;

/// Tên Windows Service.
pub const SERVICE_NAME: &str = "FyleServer";

/// Tên hiển thị của Windows Service.
pub const SERVICE_DISPLAY_NAME: &str = "FyleServer";

/// Tên tệp thực thi của service nằm cạnh ứng dụng desktop.
pub const SERVICE_EXE_NAME: &str = "fyleserver-service.exe";

/// Trả về tên pipe đang dùng, ưu tiên biến môi trường.
pub fn pipe_name() -> String {
    std::env::var(PIPE_ENV_VAR)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string())
}
