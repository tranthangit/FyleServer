//! Lõi của FyleServer: xác thực, tài khoản, chính sách quyền, sandbox hệ thống
//! tệp và xử lý phiên SFTP. Không phụ thuộc vào Windows Service, IPC hay SQLite.

#[cfg(not(windows))]
compile_error!("FyleServer chỉ hỗ trợ Windows.");

pub mod accounts;
pub mod auth;
pub mod channel_io;
pub mod fileops;
pub mod ftp;
pub mod hostkey;
pub mod limits;
pub mod net;
pub mod registry;
pub mod server;
pub mod sftp;
pub mod timefmt;
pub mod tlscert;
pub mod uploads;
pub mod vpath;
pub mod winfs;
