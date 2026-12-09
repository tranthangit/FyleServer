//! Service của FyleServer: SQLite, listener SFTP và FTP/FTPS, IPC qua Named Pipe và vòng đời
//! Windows Service. Service là nguồn dữ liệu chính; desktop chỉ là một máy khách IPC.

pub mod app;
pub mod ctl;
pub mod db;
pub mod firewall;
pub mod ftp_endpoint;
pub mod hooks;
pub mod internet;
pub mod ipc;
pub mod listener;
pub mod logging;
pub mod netinfo;
pub mod service;
pub mod winsec;
