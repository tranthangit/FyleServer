//! Máy chủ FTP và FTPS (TLS tường minh theo RFC 4217).
//!
//! Dùng chung tài khoản, quyền, sandbox, quy tắc tải lên ([`crate::fileops`]) và sổ
//! đăng ký phiên với SFTP. Phần riêng của FTP:
//!
//! * Một kết nối điều khiển nhận lệnh dạng văn bản. Mỗi lượt truyền hoặc liệt kê
//!   mở một kết nối dữ liệu riêng: thụ động (PASV, EPSV) hoặc chủ động (PORT,
//!   EPRT). Kết nối dữ liệu chỉ được nhận từ, hoặc mở tới, đúng địa chỉ của máy
//!   khách trên kết nối điều khiển.
//! * FTP không có lệnh "đóng tệp". Một tệp tải lên được coi là hoàn tất khi máy
//!   khách đóng kết nối dữ liệu trong lúc kết nối điều khiển vẫn còn sống. Mọi trường
//!   hợp khác là Bị ngắt: phần đã nhận được giữ lại để tiếp tục bằng REST hoặc APPE.
//!   Với FTPS, quy tắc vẫn vậy kể cả khi máy khách đóng kết nối dữ liệu mà không gửi
//!   TLS close_notify, vì nhiều máy khách phổ biến không gửi được (như mặc định của
//!   vsftpd); mọi bản ghi dữ liệu thì vẫn được xác thực.
//! * `AUTH TLS` nâng kết nối điều khiển lên TLS, `PROT P` mã hóa kết nối dữ liệu.
//!   Ở chế độ bắt buộc TLS, đăng nhập và kết nối dữ liệu không mã hóa bị từ chối.
//! * Dữ liệu luôn được truyền nguyên dạng nhị phân, kể cả khi máy khách chọn TYPE A.

pub mod data;
pub mod listing;

use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use fyle_shared::{Direction, Protocol, TransferStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;

use crate::accounts::{Account, Place};
use crate::fileops::{self, Failure, Listing, OpError, OpResult, Opened, StagedUpload, WriteMode};
use crate::registry::{now_ms, EndReason, SessionState, TransferSpec, TransferState};
use crate::server::{Core, AUTH_REJECTION_TIME, LOGIN_GRACE, MAX_AUTH_ATTEMPTS};
use crate::tlscert::TlsMaterial;
use crate::vpath::{VPath, VPathError};
use crate::winfs::{FsError, FsErrorKind, Meta, Sandbox};

use data::{Endpoint, Stream};
use listing::Item;

/// Dòng lệnh dài nhất chấp nhận từ máy khách.
const MAX_LINE: usize = 8 * 1024;
/// Số lệnh máy khách được gửi trước trong lúc một lượt truyền đang chạy.
const MAX_QUEUED: usize = 16;
/// Kích thước khối đọc và ghi tệp; cũng là bộ nhớ đệm tối đa của một lượt truyền.
const CHUNK: usize = 256 * 1024;
/// Phần nhỏ nhất được truyền trong một nhịp khi tài khoản bị giới hạn tốc độ.
const MIN_PACED_PIECE: usize = 4 * 1024;
/// Sau lỗi đọc trên kết nối dữ liệu TLS, đợi tối đa chừng này cho mỗi lần lấy nốt phần
/// dữ liệu đã giải mã.
const TLS_DRAIN_TIMEOUT: Duration = Duration::from_millis(500);
/// Sau khi kết nối dữ liệu TLS kết thúc không sạch, đợi chừng này xem kết nối điều khiển
/// còn sống không trước khi công bố tệp.
const UNCLEAN_END_SETTLE: Duration = Duration::from_millis(250);
const REPLY_TIMEOUT: Duration = Duration::from_secs(20);
const DATA_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Cấu hình của máy chủ FTP, lấy từ cấu hình của quản trị viên.
pub struct FtpConfig {
    /// Chứng chỉ cho `AUTH TLS`. Không có thì máy chủ chỉ phục vụ FTP không mã hóa.
    pub tls: Option<TlsMaterial>,
    /// Từ chối đăng nhập và kết nối dữ liệu không mã hóa.
    pub require_tls: bool,
    /// Dải cổng thụ động (tính cả hai đầu); `None` để hệ điều hành tự chọn.
    pub passive_ports: Option<(u16, u16)>,
    /// FTPS ngầm định: bắt tay TLS ngay khi kết nối, trước lời chào 220, không cần
    /// `AUTH TLS`. Kết nối dữ liệu được mã hóa sẵn.
    pub implicit_tls: bool,
}

/// Phục vụ một kết nối điều khiển FTP đã được nhận cho tới khi nó kết thúc.
pub async fn serve(core: Arc<Core>, stream: TcpStream, peer: SocketAddr, config: Arc<FtpConfig>) {
    let _ = stream.set_nodelay(true);
    let Ok(local) = stream.local_addr() else {
        return;
    };
    let implicit = config.implicit_tls.then(|| config.tls.clone()).flatten();
    let protocol = match implicit {
        Some(_) => Protocol::Ftps,
        None => Protocol::Ftp,
    };
    let state = core.registry.open_session(protocol, peer, None);
    let protect_data = implicit.is_some();
    let stream = match implicit {
        Some(tls) => {
            let handshake = TlsAcceptor::from(tls.control).accept(stream);
            match tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, handshake).await {
                Ok(Ok(stream)) => Stream::Tls(Box::new(stream)),
                failed => {
                    let reason = match failed {
                        Ok(Err(error)) => error.to_string(),
                        _ => "timed out".to_string(),
                    };
                    tracing::debug!(session = state.id, client = %peer, reason = %reason,
                        "bắt tay TLS của FTPS ngầm định thất bại");
                    core.registry.close_session(state.id);
                    return;
                }
            }
        }
        None => Stream::Plain(stream),
    };
    let mut session = Session {
        core: core.clone(),
        config,
        state: state.clone(),
        control: Control {
            stream,
            inbox: Vec::new(),
        },
        local_ip: local.ip(),
        peer_ip: peer.ip(),
        pending_user: None,
        identity: None,
        failed_logins: 0,
        cwd: VPath::root(),
        restart: 0,
        allocate: None,
        rename_from: None,
        endpoint: Endpoint::None,
        protect_data,
        epsv_only: false,
        queued: VecDeque::new(),
    };
    if let Err(error) = session.run().await {
        tracing::debug!(session = state.id, client = %peer, error = %error, "phiên FTP kết thúc");
    }
    drop(session);
    core.registry.close_session(state.id);
}

/// Từ chối lịch sự một kết nối không được nhận (quá số kết nối, địa chỉ bị khóa).
pub async fn refuse(mut stream: TcpStream, message: &str) {
    let line = format!("421 {message}\r\n");
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.write_all(line.as_bytes())).await;
}

/// Kết nối điều khiển và phần đã đọc nhưng chưa thành một dòng lệnh.
struct Control {
    stream: Stream,
    inbox: Vec<u8>,
}

impl Control {
    /// Đọc một dòng lệnh (không gồm CRLF). `None` khi máy khách đã đóng kết nối.
    /// Hủy giữa chừng không làm mất dữ liệu đã đọc.
    async fn read_line(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            if let Some(end) = self.inbox.iter().position(|byte| *byte == b'\n') {
                let mut line: Vec<u8> = self.inbox.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            if self.inbox.len() > MAX_LINE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "command line is too long",
                ));
            }
            let mut chunk = [0u8; 2048];
            let read = self.stream.read(&mut chunk).await?;
            if read == 0 {
                return Ok(None);
            }
            self.inbox.extend_from_slice(&chunk[..read]);
        }
    }
}

enum Flow {
    Continue,
    Quit,
}

enum ListKind {
    /// LIST: dòng kiểu `ls -l`.
    Unix,
    /// NLST: chỉ tên.
    Names,
    /// MLSD: facts theo RFC 3659.
    Facts,
}

enum Source {
    Directory(Listing),
    File(Meta),
}

/// Nơi dữ liệu tải lên được ghi vào.
enum Sink {
    /// Ghi thẳng vào tệp đã có.
    InPlace,
    /// Ghi vào tệp tạm, công bố thành `target_name` khi hoàn tất.
    Staged { target_name: String, replace: bool },
}

struct Upload {
    account_id: i64,
    sandbox: Sandbox,
    path: VPath,
    file: Arc<File>,
    sink: Sink,
}

/// Cách một lượt truyền kết thúc.
enum End {
    /// Toàn bộ dữ liệu đã đi qua và kết nối dữ liệu được đóng đúng cách.
    Complete,
    /// Máy khách gửi ABOR.
    Aborted,
    /// Kết nối dữ liệu hoặc kết nối điều khiển đứt giữa chừng.
    Lost(String),
    /// Máy chủ ngắt phiên.
    Killed,
    /// Lỗi phía máy chủ khi đọc hoặc ghi tệp.
    Failed(Failure),
}

/// Trạng thái của một kết nối điều khiển FTP.
struct Session {
    core: Arc<Core>,
    config: Arc<FtpConfig>,
    state: Arc<SessionState>,
    control: Control,
    local_ip: IpAddr,
    peer_ip: IpAddr,
    /// Tên đăng nhập của lệnh USER đang chờ PASS.
    pending_user: Option<String>,
    identity: Option<(i64, String)>,
    failed_logins: usize,
    cwd: VPath,
    /// Vị trí của lệnh REST, áp dụng cho lượt truyền kế tiếp.
    restart: u64,
    /// Kích thước máy khách khai bằng ALLO cho lượt tải lên kế tiếp.
    allocate: Option<u64>,
    rename_from: Option<VPath>,
    endpoint: Endpoint,
    /// PROT P: kết nối dữ liệu được mã hóa.
    protect_data: bool,
    /// Sau `EPSV ALL` chỉ còn EPSV được chấp nhận.
    epsv_only: bool,
    /// Các lệnh máy khách gửi trong lúc một lượt truyền đang chạy.
    queued: VecDeque<Vec<u8>>,
}

async fn blocking<T, F>(task: F) -> io::Result<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(io::Error::other)
}

/// Lệnh ABOR, có thể đứng sau các byte Telnet IAC mà máy khách gửi kèm.
fn is_abort(line: &[u8]) -> bool {
    let start = line
        .iter()
        .position(u8::is_ascii_alphabetic)
        .unwrap_or(line.len());
    line[start..]
        .get(..4)
        .is_some_and(|verb| verb.eq_ignore_ascii_case(b"ABOR"))
}

/// Mã trả lời cho một lượt truyền thất bại ở phía máy chủ.
fn failure_code(failure: &Failure) -> u16 {
    match failure.code {
        "disk_full" | "quota_exceeded" => 552,
        "permission_revoked" | "access_denied" => 550,
        "target_busy" => 450,
        _ => 451,
    }
}

impl Session {
    async fn send(&mut self, text: String) -> io::Result<()> {
        let stream = &mut self.control.stream;
        let write = async {
            stream.write_all(text.as_bytes()).await?;
            stream.flush().await
        };
        match tokio::time::timeout(REPLY_TIMEOUT, write).await {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the client is not reading replies",
            )),
        }
    }

    async fn reply(&mut self, code: u16, text: &str) -> io::Result<()> {
        // Một trả lời là đúng một dòng: không để tên tệp chèn thêm dòng vào kết nối điều khiển.
        let text = text.replace(['\r', '\n'], " ");
        self.send(format!("{code} {text}\r\n")).await
    }

    async fn run(&mut self) -> io::Result<()> {
        self.reply(220, "FyleServer FTP ready").await?;
        let cancel = self.state.cancel_token().clone();
        let login_deadline = Instant::now() + LOGIN_GRACE;
        loop {
            let line = match self.queued.pop_front() {
                Some(line) if !cancel.is_cancelled() => line,
                _ => {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {
                            self.farewell().await;
                            return Ok(());
                        }
                        () = tokio::time::sleep_until(login_deadline), if self.identity.is_none() => {
                            return self.reply(421, "Login timed out").await;
                        }
                        line = self.control.read_line() => match line? {
                            Some(line) => line,
                            None => return Ok(()),
                        },
                    }
                }
            };
            if let Flow::Quit = self.dispatch(&line).await? {
                return Ok(());
            }
        }
    }

    /// Lời từ biệt khi máy chủ chủ động ngắt phiên.
    async fn farewell(&mut self) {
        let message = self.state.end_reason().map_or(
            "Service not available, closing control connection",
            EndReason::disconnect_message,
        );
        let _ = tokio::time::timeout(Duration::from_secs(2), self.reply(421, message)).await;
    }

    async fn dispatch(&mut self, raw: &[u8]) -> io::Result<Flow> {
        self.state.touch();
        // Bỏ các byte Telnet IAC mà máy khách có thể gửi trước lệnh.
        let start = raw
            .iter()
            .position(u8::is_ascii_alphabetic)
            .unwrap_or(raw.len());
        let Ok(line) = std::str::from_utf8(&raw[start..]) else {
            self.reply(501, "Commands must be valid UTF-8").await?;
            return Ok(Flow::Continue);
        };
        let (verb, argument) = line.split_once(' ').unwrap_or((line, ""));
        let verb = verb.to_ascii_uppercase();
        if verb != "RNTO" {
            self.rename_from = None;
        }
        tracing::trace!(session = self.state.id, command = %verb, "lệnh FTP");

        match verb.as_str() {
            "" => self.reply(500, "Syntax error").await?,
            "QUIT" => {
                self.reply(221, "Goodbye").await?;
                return Ok(Flow::Quit);
            }
            "NOOP" => self.reply(200, "OK").await?,
            "FEAT" => self.features().await?,
            "SYST" => self.reply(215, "UNIX Type: L8").await?,
            "OPTS" => self.options(argument).await?,
            "HELP" => {
                self.reply(214, "See RFC 959, RFC 3659 and RFC 4217")
                    .await?
            }
            "CLNT" => {
                let software: String = argument
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(120)
                    .collect();
                self.state.set_client_software(&software);
                self.core.registry.bump();
                self.reply(200, "Noted").await?;
            }
            "AUTH" => self.auth(argument).await?,
            "PBSZ" => {
                if self.control.stream.is_tls() {
                    self.reply(200, "PBSZ=0").await?;
                } else {
                    self.reply(503, "PBSZ requires a TLS session: send AUTH TLS first")
                        .await?;
                }
            }
            "PROT" => self.protection(argument).await?,
            "USER" => self.user(argument).await?,
            "PASS" => return self.password(argument).await,
            _ if self.identity.is_none() => {
                self.reply(530, "Please log in with USER and PASS").await?
            }
            "PWD" | "XPWD" => {
                let text = format!(
                    "{} is the current directory",
                    listing::quoted(&self.cwd.to_string())
                );
                self.reply(257, &text).await?;
            }
            "CWD" | "XCWD" => self.change_directory(argument).await?,
            "CDUP" | "XCUP" => self.change_directory("..").await?,
            "TYPE" => {
                let kind = argument.trim().to_ascii_uppercase();
                if kind.starts_with('A') || kind.starts_with('I') || kind == "L 8" {
                    self.reply(200, "Type set; data is always sent unchanged")
                        .await?;
                } else {
                    self.reply(504, "Only TYPE A and TYPE I are supported")
                        .await?;
                }
            }
            "MODE" => {
                if argument.trim().eq_ignore_ascii_case("S") {
                    self.reply(200, "Mode set to Stream").await?;
                } else {
                    self.reply(504, "Only stream mode is supported").await?;
                }
            }
            "STRU" => {
                if argument.trim().eq_ignore_ascii_case("F") {
                    self.reply(200, "Structure set to File").await?;
                } else {
                    self.reply(504, "Only file structure is supported").await?;
                }
            }
            "ALLO" => {
                self.allocate = argument
                    .split_whitespace()
                    .next()
                    .and_then(|size| size.parse().ok());
                self.reply(202, "No storage allocation is necessary")
                    .await?;
            }
            "PASV" => self.passive(false, argument).await?,
            "EPSV" => self.passive(true, argument).await?,
            "PORT" => self.active(data::parse_port(argument)).await?,
            "EPRT" => self.active(data::parse_eprt(argument)).await?,
            "REST" => match argument.trim().parse::<u64>() {
                Ok(offset) => {
                    self.restart = offset;
                    let text = format!("Restarting at {offset}. Send STOR, APPE or RETR");
                    self.reply(350, &text).await?;
                }
                Err(_) => self.reply(501, "REST needs a byte offset").await?,
            },
            "RETR" => self.retrieve(argument).await?,
            "STOR" => self.store(argument, false).await?,
            "APPE" => self.store(argument, true).await?,
            "LIST" => self.list(ListKind::Unix, argument).await?,
            "NLST" => self.list(ListKind::Names, argument).await?,
            "MLSD" => self.list(ListKind::Facts, argument).await?,
            "MLST" => self.facts(argument).await?,
            "SIZE" => self.size(argument).await?,
            "MDTM" => self.modified(argument).await?,
            "MFMT" => self.set_modified(argument).await?,
            "DELE" => self.delete(argument).await?,
            "MKD" | "XMKD" => self.make_directory(argument).await?,
            "RMD" | "XRMD" => self.remove_directory(argument).await?,
            "RNFR" => self.rename_source(argument).await?,
            "RNTO" => self.rename_target(argument).await?,
            "ABOR" => {
                self.endpoint = Endpoint::None;
                self.reply(226, "No transfer in progress").await?;
            }
            "STAT" if argument.is_empty() => {
                let user = self.identity.as_ref().map_or("", |(_, name)| name.as_str());
                let text = format!("FyleServer FTP: logged in as {user}");
                self.reply(211, &text).await?;
            }
            _ => self.reply(502, "Command not implemented").await?,
        }
        Ok(Flow::Continue)
    }

    // ----- Phiên, TLS và đăng nhập -----

    async fn features(&mut self) -> io::Result<()> {
        let mut text = String::from("211-Features:\r\n");
        if self.config.tls.is_some() {
            text.push_str(" AUTH TLS\r\n");
        }
        text.push_str(" EPRT\r\n EPSV\r\n MDTM\r\n MFMT\r\n MLST type*;size*;modify*;perm*;\r\n");
        if self.config.tls.is_some() {
            text.push_str(" PBSZ\r\n PROT\r\n");
        }
        text.push_str(" REST STREAM\r\n SIZE\r\n TVFS\r\n UTF8\r\n211 End\r\n");
        self.send(text).await
    }

    async fn options(&mut self, argument: &str) -> io::Result<()> {
        let argument = argument.trim().to_ascii_uppercase();
        if argument == "UTF8 ON" || argument == "UTF-8 ON" {
            self.reply(200, "UTF-8 is always on").await
        } else if argument.starts_with("MLST") {
            self.reply(200, "MLST OPTS type;size;modify;perm;").await
        } else {
            self.reply(501, "Option not supported").await
        }
    }

    async fn auth(&mut self, argument: &str) -> io::Result<()> {
        let mechanism = argument.trim().to_ascii_uppercase();
        if !matches!(mechanism.as_str(), "TLS" | "TLS-C") {
            return self.reply(504, "Only AUTH TLS is supported").await;
        }
        let Some(tls) = self.config.tls.clone() else {
            return self.reply(502, "TLS is not available on this server").await;
        };
        if self.control.stream.is_tls() {
            return self.reply(503, "TLS is already active").await;
        }
        if self.identity.is_some() {
            return self.reply(503, "AUTH must be sent before logging in").await;
        }
        self.reply(234, "Proceed with TLS negotiation").await?;
        // Mọi byte gửi kèm trước khi bắt tay là dấu hiệu chèn lệnh vào trước TLS:
        // không được chạy chúng như thể đã được mã hóa.
        if !self.control.inbox.is_empty() || !self.queued.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "plaintext was sent after AUTH TLS",
            ));
        }
        let Stream::Plain(tcp) = std::mem::replace(&mut self.control.stream, Stream::Closed) else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let acceptor = TlsAcceptor::from(tls.control);
        let stream = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timed out"))??;
        self.control.stream = Stream::Tls(Box::new(stream));
        self.pending_user = None;
        self.state.set_protocol(Protocol::Ftps);
        self.core.registry.bump();
        Ok(())
    }

    async fn protection(&mut self, argument: &str) -> io::Result<()> {
        if !self.control.stream.is_tls() {
            return self
                .reply(503, "PROT requires a TLS session: send AUTH TLS first")
                .await;
        }
        match argument.trim().to_ascii_uppercase().as_str() {
            "P" => {
                self.protect_data = true;
                self.reply(200, "Data connections are now protected").await
            }
            "C" if self.config.require_tls => {
                self.reply(534, "This server requires protected data connections")
                    .await
            }
            "C" => {
                self.protect_data = false;
                self.reply(200, "Data connections are now clear").await
            }
            _ => {
                self.reply(536, "Only PROT P and PROT C are supported")
                    .await
            }
        }
    }

    async fn user(&mut self, argument: &str) -> io::Result<()> {
        if self.identity.is_some() {
            return self.reply(503, "Already logged in").await;
        }
        if self.config.require_tls && !self.control.stream.is_tls() {
            return self
                .reply(
                    530,
                    "This server requires TLS: send AUTH TLS before logging in",
                )
                .await;
        }
        if argument.is_empty() {
            return self.reply(501, "USER needs a user name").await;
        }
        self.pending_user = Some(argument.to_string());
        self.reply(331, "Password required").await
    }

    async fn password(&mut self, argument: &str) -> io::Result<Flow> {
        if self.identity.is_some() {
            self.reply(503, "Already logged in").await?;
            return Ok(Flow::Continue);
        }
        let Some(username) = self.pending_user.take() else {
            self.reply(503, "Send USER first").await?;
            return Ok(Flow::Continue);
        };
        let started = Instant::now();
        match self
            .core
            .verify_login(&self.state, &username, argument)
            .await
        {
            Ok(account) => {
                self.identity = Some((account.id, account.username.clone()));
                self.cwd = VPath::root();
                self.core
                    .registry
                    .authenticate(&self.state, account.id, &account.username);
                self.reply(230, "Logged in").await?;
                Ok(Flow::Continue)
            }
            Err(_) => {
                // Mọi lần từ chối mất cùng một khoảng thời gian, dù vì lý do gì.
                tokio::time::sleep_until(started + AUTH_REJECTION_TIME).await;
                self.failed_logins += 1;
                if self.failed_logins >= MAX_AUTH_ATTEMPTS {
                    self.reply(421, "Too many failed logins").await?;
                    return Ok(Flow::Quit);
                }
                self.reply(530, "Login incorrect").await?;
                Ok(Flow::Continue)
            }
        }
    }

    /// Tài khoản hiện hành của phiên. Nếu tài khoản vừa bị tắt hoặc xóa thì máy
    /// khách đã được trả lời và kết quả là `None`.
    async fn account(&mut self) -> io::Result<Option<Arc<Account>>> {
        if self.expired() {
            // Vòng lặp chính sẽ gửi lời từ biệt 421 rồi đóng kết nối.
            self.reply(530, "This account has expired").await?;
            return Ok(None);
        }
        let account = self
            .identity
            .as_ref()
            .and_then(|(id, _)| self.core.accounts.get(*id))
            .filter(|account| account.usable(now_ms()));
        if account.is_none() {
            self.reply(530, "This account is disabled").await?;
        }
        Ok(account)
    }

    /// Tài khoản của phiên vừa tới hạn dùng: phiên được kết thúc với đúng lý do.
    fn expired(&self) -> bool {
        self.identity
            .as_ref()
            .is_some_and(|(id, _)| self.core.expire_session(&self.state, *id))
    }

    async fn writable_account(&mut self) -> io::Result<Option<Arc<Account>>> {
        let Some(account) = self.account().await? else {
            return Ok(None);
        };
        // Quyền trên từng thư mục được kiểm tra trong `fileops`.
        if account.can_write_somewhere() {
            Ok(Some(account))
        } else {
            self.reply(550, "This account has read-only access").await?;
            Ok(None)
        }
    }

    // ----- Đường dẫn và thao tác tệp -----

    fn resolve(&self, argument: &str) -> Result<VPath, VPathError> {
        if argument.starts_with('/') {
            VPath::parse(argument)
        } else {
            VPath::parse(&format!("{}/{argument}", self.cwd))
        }
    }

    /// Đường dẫn tới thứ phải đang tồn tại: tên không hợp lệ đồng nghĩa không tìm thấy.
    async fn lookup(&mut self, argument: &str) -> io::Result<Option<VPath>> {
        if argument.is_empty() {
            self.reply(501, "Missing path").await?;
            return Ok(None);
        }
        match self.resolve(argument) {
            Ok(path) => Ok(Some(path)),
            Err(VPathError::InvalidName { .. }) => {
                self.reply(550, "No such file or directory").await?;
                Ok(None)
            }
            Err(error) => {
                self.reply(553, &error.to_string()).await?;
                Ok(None)
            }
        }
    }

    /// Đường dẫn sắp được tạo: giải thích rõ vì sao tên bị từ chối.
    async fn target(&mut self, argument: &str) -> io::Result<Option<VPath>> {
        if argument.is_empty() {
            self.reply(501, "Missing file name").await?;
            return Ok(None);
        }
        match self.resolve(argument) {
            Ok(path) => Ok(Some(path)),
            Err(error) => {
                self.reply(553, &error.to_string()).await?;
                Ok(None)
            }
        }
    }

    async fn fail_op(&mut self, operation: &str, path: &VPath, error: &OpError) -> io::Result<()> {
        let code = match error {
            OpError::Fs(fs) => {
                if fs.kind == FsErrorKind::Blocked {
                    let user = self.identity.as_ref().map_or("", |(_, name)| name.as_str());
                    tracing::warn!(
                        session = self.state.id,
                        user,
                        client = %self.state.peer,
                        operation,
                        path = %path,
                        "chặn truy cập ra ngoài thư mục được cấp"
                    );
                }
                match fs.kind {
                    FsErrorKind::Busy => 450,
                    FsErrorKind::DiskFull => 552,
                    FsErrorKind::InvalidName => 553,
                    _ => 550,
                }
            }
            OpError::Busy => 450,
            OpError::QuotaExceeded => 552,
            OpError::ReservedName | OpError::InvalidName | OpError::CrossFolder => 553,
            _ => 550,
        };
        self.reply(code, &error.client_message()).await
    }

    /// Chạy một thao tác tệp trong thư mục của tài khoản phục vụ `path`. Nếu thất bại, máy
    /// khách đã được trả lời và kết quả là `None`.
    async fn run_op<T, F>(
        &mut self,
        operation: &'static str,
        account: &Account,
        path: &VPath,
        task: F,
    ) -> io::Result<Option<T>>
    where
        F: FnOnce(&Core, &Place, i64) -> OpResult<T> + Send + 'static,
        T: Send + 'static,
    {
        let core = self.core.clone();
        let place = account.place(path);
        let account_id = account.id;
        match blocking(move || task(&core, &place, account_id)).await? {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                self.fail_op(operation, path, &error).await?;
                Ok(None)
            }
        }
    }

    async fn stat(&mut self, account: &Account, path: &VPath) -> io::Result<Option<Meta>> {
        let task_path = path.clone();
        self.run_op("stat", account, path, move |core, place, id| {
            fileops::stat(core, place, id, &task_path)
        })
        .await
    }

    async fn change_directory(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        let Some(meta) = self.stat(&account, &path).await? else {
            return Ok(());
        };
        if !meta.is_dir() {
            return self.reply(550, "Not a directory").await;
        }
        self.cwd = path;
        self.reply(250, "Directory changed").await
    }

    async fn size(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        match self.stat(&account, &path).await? {
            Some(meta) if meta.is_dir() => self.reply(550, "Not a regular file").await,
            Some(meta) => self.reply(213, &meta.size.to_string()).await,
            None => Ok(()),
        }
    }

    async fn modified(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        match self.stat(&account, &path).await? {
            Some(meta) => self.reply(213, &listing::timestamp(meta.modified)).await,
            None => Ok(()),
        }
    }

    async fn set_modified(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let parsed = argument
            .split_once(' ')
            .and_then(|(time, name)| Some((listing::parse_timestamp(time)?, name)));
        let Some((seconds, name)) = parsed else {
            return self
                .reply(501, "MFMT needs YYYYMMDDHHMMSS and a path")
                .await;
        };
        let Some(path) = self.lookup(name).await? else {
            return Ok(());
        };
        let task_path = path.clone();
        let done = self
            .run_op("mfmt", &account, &path, move |core, place, id| {
                fileops::set_attrs(core, place, id, &task_path, None, None, Some(seconds))
            })
            .await?;
        if done.is_some() {
            let text = format!("Modify={}; {path}", listing::timestamp(seconds));
            self.reply(213, &text).await?;
        }
        Ok(())
    }

    async fn facts(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let path = if argument.is_empty() {
            self.cwd.clone()
        } else {
            match self.lookup(argument).await? {
                Some(path) => path,
                None => return Ok(()),
            }
        };
        let Some(meta) = self.stat(&account, &path).await? else {
            return Ok(());
        };
        let name = path.to_string();
        let line = listing::facts_line(&Item {
            name: &name,
            is_dir: meta.is_dir(),
            size: meta.size,
            modified: meta.modified,
            writable: account.place(&path).access.can_write() && !meta.is_readonly(),
        });
        self.send(format!("250-Listing {name}\r\n {line}\r\n250 End\r\n"))
            .await
    }

    async fn delete(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        let task_path = path.clone();
        let done = self
            .run_op("delete", &account, &path, move |core, place, id| {
                fileops::remove_file(core, place, id, &task_path)
            })
            .await?;
        if done.is_some() {
            self.reply(250, "File deleted").await?;
        }
        Ok(())
    }

    async fn make_directory(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(path) = self.target(argument).await? else {
            return Ok(());
        };
        let task_path = path.clone();
        let done = self
            .run_op("mkdir", &account, &path, move |core, place, id| {
                fileops::make_dir(core, place, id, &task_path)
            })
            .await?;
        if done.is_some() {
            let text = format!("{} created", listing::quoted(&path.to_string()));
            self.reply(257, &text).await?;
        }
        Ok(())
    }

    async fn remove_directory(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        let task_path = path.clone();
        let done = self
            .run_op("rmdir", &account, &path, move |core, place, _| {
                fileops::remove_dir(core, place, &task_path)
            })
            .await?;
        if done.is_some() {
            self.reply(250, "Directory removed").await?;
        }
        Ok(())
    }

    async fn rename_source(&mut self, argument: &str) -> io::Result<()> {
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        if self.stat(&account, &path).await?.is_some() {
            self.rename_from = Some(path);
            self.reply(350, "Ready for RNTO").await?;
        }
        Ok(())
    }

    async fn rename_target(&mut self, argument: &str) -> io::Result<()> {
        let Some(from) = self.rename_from.take() else {
            return self.reply(503, "Send RNFR first").await;
        };
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(to) = self.target(argument).await? else {
            return Ok(());
        };
        let (task_from, task_to) = (from.clone(), to);
        let task_account = account.clone();
        // Như các máy chủ FTP trên Unix: tệp đích đã có bị thay thế.
        let done = self
            .run_op("rename", &account, &from, move |core, _, _| {
                fileops::rename(core, &task_account, &task_from, &task_to, true)
            })
            .await?;
        if done.is_some() {
            self.reply(250, "Rename successful").await?;
        }
        Ok(())
    }

    // ----- Kết nối dữ liệu -----

    async fn passive(&mut self, extended: bool, argument: &str) -> io::Result<()> {
        let argument = argument.trim();
        if extended && argument.eq_ignore_ascii_case("ALL") {
            self.epsv_only = true;
            return self
                .reply(200, "Only EPSV will be accepted from now on")
                .await;
        }
        if !extended && self.epsv_only {
            return self.reply(501, "PASV is not allowed after EPSV ALL").await;
        }
        let family_ok = match argument {
            "" => true,
            "1" => self.local_ip.is_ipv4(),
            "2" => self.local_ip.is_ipv6(),
            _ => false,
        };
        if extended && !family_ok {
            let family = if self.local_ip.is_ipv4() { 1 } else { 2 };
            let text = format!("Network protocol not supported, use ({family})");
            return self.reply(522, &text).await;
        }
        let IpAddr::V4(ipv4) = self.local_ip.to_canonical() else {
            if !extended {
                return self.reply(425, "Use EPSV on IPv6 connections").await;
            }
            return self.listen_passive(None).await;
        };
        self.listen_passive((!extended).then_some(ipv4)).await
    }

    /// Mở socket chờ kết nối dữ liệu và báo cổng cho máy khách: trả lời 227 kèm
    /// địa chỉ IPv4 cho PASV, 229 cho EPSV.
    async fn listen_passive(&mut self, pasv_address: Option<std::net::Ipv4Addr>) -> io::Result<()> {
        // Bỏ socket chờ cũ trước để cổng của nó dùng lại được ngay.
        self.endpoint = Endpoint::None;
        let listener = match data::bind_passive(self.local_ip, self.config.passive_ports) {
            Ok(listener) => listener,
            Err(error) => {
                tracing::warn!(session = self.state.id, error = %error, "không mở được cổng dữ liệu thụ động");
                return self.reply(425, "No data port is available").await;
            }
        };
        let port = listener.local_addr()?.port();
        self.endpoint = Endpoint::Passive(listener);
        match pasv_address {
            Some(ip) => {
                let text = format!("Entering Passive Mode ({})", data::pasv_tuple(ip, port));
                self.reply(227, &text).await
            }
            None => {
                let text = format!("Entering Extended Passive Mode (|||{port}|)");
                self.reply(229, &text).await
            }
        }
    }

    async fn active(&mut self, target: Option<SocketAddr>) -> io::Result<()> {
        if self.epsv_only {
            return self.reply(501, "PORT is not allowed after EPSV ALL").await;
        }
        let Some(target) = target else {
            return self.reply(501, "Invalid address").await;
        };
        // Chỉ kết nối về chính máy khách và không vào các cổng hệ thống, để máy chủ
        // không bị lợi dụng làm bàn đạp kết nối tới máy khác (FTP bounce).
        if target.ip().to_canonical() != self.peer_ip.to_canonical() || target.port() < 1024 {
            return self
                .reply(
                    501,
                    "The data connection must go back to the client's own address",
                )
                .await;
        }
        self.endpoint = Endpoint::Active(target);
        self.reply(200, "PORT command successful").await
    }

    /// Báo 150 rồi mở kết nối dữ liệu theo lệnh PASV/EPSV/PORT/EPRT gần nhất. Nếu
    /// không mở được, máy khách đã được trả lời và kết quả là `None`.
    async fn open_data(&mut self) -> io::Result<Option<Stream>> {
        let endpoint = std::mem::replace(&mut self.endpoint, Endpoint::None);
        if matches!(endpoint, Endpoint::None) {
            self.reply(425, "Use PASV, EPSV or PORT first").await?;
            return Ok(None);
        }
        if self.config.require_tls && !self.protect_data {
            self.reply(
                521,
                "Data connections must be protected: send PBSZ 0 and PROT P",
            )
            .await?;
            return Ok(None);
        }
        self.reply(150, "Opening data connection").await?;

        let acceptor = match (&self.config.tls, self.protect_data) {
            (Some(tls), true) => Some(TlsAcceptor::from(tls.data.clone())),
            _ => None,
        };
        let (local_ip, peer_ip) = (self.local_ip, self.peer_ip);
        let connect = async move {
            let tcp = match endpoint {
                Endpoint::Passive(listener) => data::accept_from(&listener, peer_ip).await?,
                Endpoint::Active(target) => data::connect_active(local_ip, target).await?,
                Endpoint::None => return Err(io::ErrorKind::NotConnected.into()),
            };
            let _ = tcp.set_nodelay(true);
            match acceptor {
                // Máy chủ luôn là phía TLS server, kể cả khi chính nó mở kết nối (chế độ chủ động).
                Some(acceptor) => {
                    let stream = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
                        .await
                        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
                    Ok(Stream::Tls(Box::new(stream)))
                }
                None => Ok::<_, io::Error>(Stream::Plain(tcp)),
            }
        };
        let cancel = self.state.cancel_token().clone();
        let opened = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(None),
            opened = tokio::time::timeout(DATA_CONNECT_TIMEOUT, connect) => opened,
        };
        match opened {
            Ok(Ok(stream)) => Ok(Some(stream)),
            Ok(Err(error)) => {
                tracing::debug!(session = self.state.id, error = %error, "không mở được kết nối dữ liệu FTP");
                self.reply(425, "Cannot open the data connection").await?;
                Ok(None)
            }
            Err(_) => {
                self.reply(425, "Timed out waiting for the data connection")
                    .await?;
                Ok(None)
            }
        }
    }

    /// Một dòng lệnh đến trên kết nối điều khiển trong lúc đang truyền. Trả lý do
    /// kết thúc nếu lượt truyền phải dừng.
    fn control_event(
        &mut self,
        line: io::Result<Option<Vec<u8>>>,
        control_open: &mut bool,
    ) -> Option<End> {
        match line {
            Ok(Some(line)) if is_abort(&line) => Some(End::Aborted),
            Ok(Some(line)) => {
                // Lệnh gửi trước (NOOP giữ kết nối, QUIT...) được chạy sau khi truyền xong.
                self.queued.push_back(line);
                *control_open = self.queued.len() < MAX_QUEUED;
                None
            }
            Ok(None) | Err(_) => Some(End::Lost(
                "The client disconnected during the transfer".to_string(),
            )),
        }
    }

    // ----- Liệt kê -----

    async fn list(&mut self, kind: ListKind, argument: &str) -> io::Result<()> {
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let mut argument = argument.trim_start();
        if !matches!(kind, ListKind::Facts) {
            // "LIST -la" và tương tự: bỏ các tùy chọn kiểu `ls` mà máy khách cũ hay gửi.
            while argument.starts_with('-') {
                argument = argument
                    .split_once(' ')
                    .map_or("", |(_, rest)| rest.trim_start());
            }
        }
        let path = if argument.is_empty() {
            self.cwd.clone()
        } else {
            match self.lookup(argument).await? {
                Some(path) => path,
                None => return Ok(()),
            }
        };
        let task_path = path.clone();
        let source = self
            .run_op("list", &account, &path, move |core, place, id| {
                let meta = fileops::stat(core, place, id, &task_path)?;
                if meta.is_dir() {
                    fileops::open_listing(core, place, id, &task_path).map(Source::Directory)
                } else {
                    Ok(Source::File(meta))
                }
            })
            .await?;
        let Some(source) = source else {
            return Ok(());
        };
        if matches!((&kind, &source), (ListKind::Facts, Source::File(_))) {
            return self.reply(501, "Not a directory").await;
        }
        let Some(mut data) = self.open_data().await? else {
            return Ok(());
        };
        let sent = self
            .send_listing(&mut data, source, &kind, &account, &path)
            .await;
        let finished = match sent {
            Ok(()) => data::finish_sending(data).await,
            Err(error) => Err(error),
        };
        match finished {
            Ok(()) => self.reply(226, "Directory send OK").await,
            Err(_) => self.reply(426, "Connection closed; listing aborted").await,
        }
    }

    async fn send_listing(
        &self,
        data: &mut Stream,
        source: Source,
        kind: &ListKind,
        account: &Account,
        path: &VPath,
    ) -> io::Result<()> {
        let now = now_ms() / 1000;
        let access = account.place(path).access;
        let render = |item: &Item<'_>| match kind {
            ListKind::Unix => listing::unix_line(item, &account.username, now),
            ListKind::Names => item.name.to_string(),
            ListKind::Facts => listing::facts_line(item),
        };
        let cancel = self.state.cancel_token().clone();
        let mut listing = match source {
            Source::File(meta) => {
                let line = render(&Item {
                    name: path.file_name().unwrap_or("/"),
                    is_dir: false,
                    size: meta.size,
                    modified: meta.modified,
                    writable: access.can_write() && !meta.is_readonly(),
                });
                return data.write_all(format!("{line}\r\n").as_bytes()).await;
            }
            Source::Directory(listing) => listing,
        };
        loop {
            let (returned, batch) = blocking(move || {
                let batch = listing.next_batch();
                (listing, batch)
            })
            .await?;
            listing = returned;
            let batch = batch.map_err(|error| io::Error::other(error.to_string()))?;
            if batch.is_empty() {
                return Ok(());
            }
            let mut text = String::new();
            for entry in &batch {
                // Ở thư mục gốc, mỗi thư mục bổ sung mang quyền riêng của nó.
                let access = match account.mount_named(&entry.name) {
                    Some(mount) if path.is_root() => mount.access,
                    _ => access,
                };
                text.push_str(&render(&Item {
                    name: &entry.name,
                    is_dir: entry.is_dir(),
                    size: entry.size,
                    modified: entry.modified,
                    writable: access.can_write() && !entry.is_readonly(),
                }));
                text.push_str("\r\n");
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(io::ErrorKind::ConnectionAborted.into()),
                written = data.write_all(text.as_bytes()) => written?,
            }
            self.state.touch();
        }
    }

    // ----- Tải xuống -----

    async fn retrieve(&mut self, argument: &str) -> io::Result<()> {
        let restart = std::mem::take(&mut self.restart);
        let Some(account) = self.account().await? else {
            return Ok(());
        };
        let Some(path) = self.lookup(argument).await? else {
            return Ok(());
        };
        if self.core.is_draining() {
            return self.reply(450, "The server is shutting down").await;
        }
        let task_path = path.clone();
        let opened = self
            .run_op("retrieve", &account, &path, move |core, place, id| {
                fileops::open_for_read(core, place, id, &task_path)
            })
            .await?;
        let (file, meta) = match opened {
            Some(Opened::Read { file, meta }) if !meta.is_dir() => (Arc::new(file), meta),
            Some(_) => return self.reply(550, "Not a regular file").await,
            None => return Ok(()),
        };
        let Some(data) = self.open_data().await? else {
            return Ok(());
        };
        // REST vượt quá cuối tệp: không còn gì để gửi.
        let offset = restart.min(meta.size);
        let transfer = self.core.registry.begin_transfer(
            &self.state,
            account.id,
            &account.username,
            TransferSpec {
                protocol: if data.is_tls() {
                    Protocol::Ftps
                } else {
                    Protocol::Ftp
                },
                direction: Direction::Download,
                path: path.to_string(),
                real_path: account.place(&path).sandbox.display(&path),
                total_bytes: Some(meta.size),
                start_offset: offset,
            },
        );
        let end = self
            .send_file(data, file, account.id, offset, &transfer)
            .await;
        let registry = &self.core.registry;
        match &end {
            End::Complete => {
                registry.finish_transfer(&transfer, TransferStatus::Completed, None, None);
                self.reply(226, "Transfer complete").await
            }
            other => {
                let failure = match other {
                    End::Failed(failure) => Some(failure.clone()),
                    _ => None,
                };
                let (code, detail) = self.interruption(other);
                fileops::finish_unsuccessful(registry, &transfer, &failure, code, &detail);
                self.reply_interrupted(other).await
            }
        }
    }

    /// Giới hạn tốc độ hiện hành của tài khoản theo một chiều truyền, nếu có.
    fn rate_limit(&self, account_id: i64, direction: Direction) -> Option<usize> {
        let rate = self.core.accounts.get(account_id)?.limits.rate(direction)?;
        Some(usize::try_from(rate).unwrap_or(usize::MAX))
    }

    /// Đợi theo giới hạn tốc độ của tài khoản trước khi truyền `bytes`, trong lúc vẫn
    /// nghe kết nối điều khiển. Trả lý do kết thúc nếu lượt truyền phải dừng khi đang đợi.
    async fn pace(
        &mut self,
        account_id: i64,
        direction: Direction,
        bytes: usize,
        control_open: &mut bool,
    ) -> Option<End> {
        let (core, state) = (self.core.clone(), self.state.clone());
        let cancel = state.cancel_token().clone();
        let wait = core.throttle(&state, account_id, direction, bytes as u64);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Some(End::Killed),
                line = self.control.read_line(), if *control_open => {
                    if let Some(end) = self.control_event(line, control_open) {
                        return Some(end);
                    }
                }
                () = &mut wait => return None,
            }
        }
    }

    async fn send_file(
        &mut self,
        mut data: Stream,
        file: Arc<File>,
        account_id: i64,
        mut offset: u64,
        transfer: &TransferState,
    ) -> End {
        let cancel = self.state.cancel_token().clone();
        let mut control_open = true;
        loop {
            if self.expired() {
                return End::Killed;
            }
            let task_file = file.clone();
            let chunk = match blocking(move || fileops::read_at(&task_file, offset, CHUNK)).await {
                Ok(Ok(chunk)) => chunk,
                Ok(Err(error)) | Err(error) => {
                    return End::Failed(Failure::from_fs(&FsError::from_io(&error, "read")))
                }
            };
            if chunk.is_empty() {
                break;
            }
            let mut sent = 0;
            // Khi tài khoản bị giới hạn tốc độ, dữ liệu được gửi theo từng phần khoảng một
            // giây để tốc độ đều và phiên vẫn phản hồi nhanh.
            let mut stop = 0;
            while sent < chunk.len() {
                if sent == stop {
                    stop = chunk.len();
                    if let Some(rate) = self.rate_limit(account_id, Direction::Download) {
                        stop = stop.min(sent + rate.max(MIN_PACED_PIECE));
                        let paused = self
                            .pace(
                                account_id,
                                Direction::Download,
                                stop - sent,
                                &mut control_open,
                            )
                            .await;
                        if let Some(end) = paused {
                            return end;
                        }
                    }
                }
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return End::Killed,
                    line = self.control.read_line(), if control_open => {
                        if let Some(end) = self.control_event(line, &mut control_open) {
                            return end;
                        }
                    }
                    written = data.write(&chunk[sent..stop]) => match written {
                        Ok(0) => {
                            return End::Lost("The client closed the data connection".to_string())
                        }
                        Ok(count) => {
                            self.state.touch();
                            transfer.record(offset + sent as u64, count as u64);
                            sent += count;
                        }
                        Err(error) => {
                            return End::Lost(format!("The data connection failed: {error}"))
                        }
                    },
                }
            }
            offset += chunk.len() as u64;
        }
        match data::finish_sending(data).await {
            Ok(()) => End::Complete,
            Err(error) => End::Lost(format!("The data connection failed: {error}")),
        }
    }

    // ----- Tải lên -----

    async fn store(&mut self, argument: &str, append: bool) -> io::Result<()> {
        let restart = std::mem::take(&mut self.restart);
        let declared = self.allocate.take();
        let Some(account) = self.writable_account().await? else {
            return Ok(());
        };
        let Some(path) = self.target(argument).await? else {
            return Ok(());
        };
        if self.core.is_draining() {
            return self.reply(450, "The server is shutting down").await;
        }
        // STOR không kèm REST là tải lại từ đầu; STOR sau REST và APPE là ghi tiếp.
        let mode = WriteMode {
            create: true,
            truncate: !append && restart == 0,
            exclusive: false,
            also_read: false,
        };
        let task_path = path.clone();
        let opened = self
            .run_op("store", &account, &path, move |core, place, id| {
                fileops::open_for_write(core, place, id, &task_path, mode)
            })
            .await?;
        // `_claim` giữ quyền ghi độc quyền trên tệp đích cho tới hết hàm này.
        let (file, sink, existing, _claim) = match opened {
            Some(Opened::Staged {
                file,
                claim,
                target_name,
                replace,
                resumed_bytes,
            }) => (
                file,
                Sink::Staged {
                    target_name,
                    replace,
                },
                resumed_bytes,
                claim,
            ),
            Some(Opened::InPlace { file, meta, claim }) => (file, Sink::InPlace, meta.size, claim),
            Some(Opened::Read { .. }) => return self.reply(451, "Internal server error").await,
            None => return Ok(()),
        };
        let upload = Upload {
            account_id: account.id,
            sandbox: account.place(&path).sandbox,
            path: path.clone(),
            file: Arc::new(file),
            sink,
        };
        let offset = if append { existing } else { restart };
        if offset > existing {
            // Máy chủ không có đủ dữ liệu để ghi tiếp từ vị trí đó: từ chối thay vì
            // để lại một khoảng trống toàn byte 0 trong tệp.
            self.abandon(&upload, None, &None, "", "").await?;
            let text = format!(
                "Cannot resume at byte {offset}: the server only has {existing} bytes of this file"
            );
            return self.reply(554, &text).await;
        }
        let Some(data) = self.open_data().await? else {
            return self.abandon(&upload, None, &None, "", "").await;
        };
        if matches!(upload.sink, Sink::Staged { .. }) && offset < existing {
            // Máy khách gửi lại từ `offset`: phần đã nhận sau vị trí đó bị thay thế.
            let file = upload.file.clone();
            fileops::usage_changed(&self.core, &upload.sandbox);
            if let Err(error) = blocking(move || file.set_len(offset)).await? {
                let failure = Failure::from_fs(&FsError::from_io(&error, "truncate"));
                self.abandon(&upload, None, &None, "", "").await?;
                return self.reply(failure_code(&failure), &failure.detail).await;
            }
        }
        let transfer = self.core.registry.begin_transfer(
            &self.state,
            account.id,
            &account.username,
            TransferSpec {
                protocol: if data.is_tls() {
                    Protocol::Ftps
                } else {
                    Protocol::Ftp
                },
                direction: Direction::Upload,
                path: path.to_string(),
                real_path: upload.sandbox.display(&path),
                // FTP chỉ biết tổng kích thước khi máy khách khai trước bằng ALLO.
                total_bytes: declared.filter(|_| offset == 0),
                start_offset: offset,
            },
        );
        let end = self.receive(data, &upload, offset, &transfer).await;
        self.finish_upload(upload, transfer, end).await
    }

    async fn receive(
        &mut self,
        mut data: Stream,
        upload: &Upload,
        mut offset: u64,
        transfer: &TransferState,
    ) -> End {
        let cancel = self.state.cancel_token().clone();
        let mut control_open = true;
        let mut buffer = vec![0u8; CHUNK];
        // Lỗi đọc đầu tiên trên kết nối TLS. Từ lúc đó chỉ còn lấy nốt phần dữ liệu đã được
        // giải mã: bản ghi hợp lệ đến cùng lượt với một bản ghi hỏng vẫn nằm trong bộ đệm TLS.
        let mut tls_error: Option<io::Error> = None;
        loop {
            // Khi tài khoản bị giới hạn tốc độ, mỗi lần chỉ nhận khoảng một giây dữ liệu.
            let rate = self.rate_limit(upload.account_id, Direction::Upload);
            let room = rate.map_or(CHUNK, |rate| rate.clamp(MIN_PACED_PIECE, CHUNK));
            let read = if tls_error.is_some() {
                tokio::time::timeout(TLS_DRAIN_TIMEOUT, data.read(&mut buffer[..room]))
                    .await
                    .unwrap_or(Ok(0))
            } else {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return End::Killed,
                    line = self.control.read_line(), if control_open => {
                        match self.control_event(line, &mut control_open) {
                            Some(end) => return end,
                            None => continue,
                        }
                    }
                    read = data.read(&mut buffer[..room]) => read,
                }
            };
            let count = match read {
                Ok(0) => break,
                Ok(count) => count,
                // Đã lấy hết phần giải mã được.
                Err(_) if tls_error.is_some() => break,
                Err(error) if data.is_tls() => {
                    tls_error = Some(error);
                    continue;
                }
                Err(error) => {
                    return End::Lost(format!(
                        "The data connection was lost before the upload finished: {error}"
                    ))
                }
            };
            self.state.touch();
            if self.expired() {
                return End::Killed;
            }
            // Quyền ghi có thể vừa bị thu hồi, hoặc thư mục vừa chạm hạn mức: dừng ngay,
            // không công bố tệp.
            let charged = fileops::charge_write(
                &self.core,
                &upload.sandbox,
                upload.account_id,
                &upload.path,
                count as u64,
            );
            if let Err(failure) = charged {
                return End::Failed(failure);
            }
            let file = upload.file.clone();
            let written = blocking(move || {
                let result = fileops::write_at(&file, offset, &buffer[..count], false);
                (buffer, result)
            })
            .await;
            match written {
                Ok((returned, Ok(_))) => {
                    buffer = returned;
                    transfer.record(offset, count as u64);
                    offset += count as u64;
                }
                Ok((_, Err(error))) | Err(error) => {
                    let error = FsError::from_io(&error, "write");
                    tracing::warn!(
                        session = self.state.id,
                        path = %upload.path,
                        error = %error,
                        "ghi tệp thất bại"
                    );
                    return End::Failed(Failure::from_fs(&error));
                }
            }
            if rate.is_some() && tls_error.is_none() {
                let paused = self
                    .pace(
                        upload.account_id,
                        Direction::Upload,
                        count,
                        &mut control_open,
                    )
                    .await;
                if let Some(end) = paused {
                    return end;
                }
            }
        }
        let unclean = tls_error.is_some();
        if let Some(error) = tls_error {
            // Kết nối TLS không được kết thúc bằng close_notify hợp lệ. Nếu máy khách đã
            // đóng kết nối dữ liệu thì coi như hết dữ liệu, như với FTP không mã hóa; mọi
            // trường hợp khác là mất kết nối giữa chừng.
            if !data.peer_finished_uncleanly(&error).await {
                return End::Lost(format!(
                    "The data connection was lost before the upload finished: {error}"
                ));
            }
            tracing::debug!(
                session = self.state.id,
                path = %upload.path,
                error = %error,
                "kết nối dữ liệu TLS kết thúc mà không có close_notify hợp lệ"
            );
        }
        data::finish_receiving(data).await;

        // Máy khách đã đóng kết nối dữ liệu. Nếu nó còn sống thì kết nối điều khiển vẫn mở
        // để chờ trả lời 226; nếu kết nối điều khiển cũng đã đóng thì máy khách đã thoát
        // giữa chừng và tệp chưa trọn vẹn.
        // Sau một kết thúc TLS không sạch, chờ thêm một nhịp: máy khách gặp lỗi thật sẽ kịp
        // đóng kết nối điều khiển hoặc gửi ABOR.
        let settle = if unclean {
            UNCLEAN_END_SETTLE
        } else {
            Duration::ZERO
        };
        tokio::task::yield_now().await;
        match tokio::time::timeout(settle, self.control.read_line()).await {
            Ok(Ok(Some(line))) if is_abort(&line) => return End::Aborted,
            Ok(Ok(Some(line))) => self.queued.push_back(line),
            Ok(Ok(None)) | Ok(Err(_)) => {
                return End::Lost(
                    "The client disconnected before the upload was confirmed".to_string(),
                )
            }
            Err(_) => {}
        }
        End::Complete
    }

    /// Bỏ dở một lượt tải lên: phần đã nhận qua tệp tạm được giữ để tiếp tục.
    async fn abandon(
        &mut self,
        upload: &Upload,
        transfer: Option<Arc<TransferState>>,
        failure: &Option<Failure>,
        code: &'static str,
        detail: &str,
    ) -> io::Result<()> {
        match &upload.sink {
            Sink::InPlace => {
                if let Some(transfer) = &transfer {
                    fileops::finish_unsuccessful(
                        &self.core.registry,
                        transfer,
                        failure,
                        code,
                        detail,
                    );
                }
            }
            Sink::Staged { .. } => {
                let core = self.core.clone();
                let (account_id, path, file) =
                    (upload.account_id, upload.path.clone(), upload.file.clone());
                let sandbox = upload.sandbox.clone();
                let (failure, detail) = (failure.clone(), detail.to_string());
                blocking(move || {
                    let staged = StagedUpload {
                        account_id,
                        sandbox: &sandbox,
                        path: &path,
                        file: &file,
                        transfer: transfer.as_deref(),
                    };
                    fileops::abandon_staged(&core, &staged, &failure, code, &detail);
                })
                .await?;
            }
        }
        self.core.registry.bump();
        Ok(())
    }

    async fn finish_upload(
        &mut self,
        upload: Upload,
        transfer: Arc<TransferState>,
        end: End,
    ) -> io::Result<()> {
        if !matches!(end, End::Complete) {
            let failure = match &end {
                End::Failed(failure) => Some(failure.clone()),
                _ => None,
            };
            let (code, detail) = self.interruption(&end);
            self.abandon(&upload, Some(transfer), &failure, code, &detail)
                .await?;
            return self.reply_interrupted(&end).await;
        }
        match &upload.sink {
            Sink::InPlace => {
                self.core.registry.finish_transfer(
                    &transfer,
                    TransferStatus::Completed,
                    None,
                    None,
                );
                self.reply(226, "Transfer complete").await
            }
            Sink::Staged {
                target_name,
                replace,
            } => {
                let core = self.core.clone();
                let (account_id, path, file) =
                    (upload.account_id, upload.path.clone(), upload.file.clone());
                let sandbox = upload.sandbox.clone();
                let (name, replace) = (target_name.clone(), *replace);
                let committed = blocking(move || {
                    let staged = StagedUpload {
                        account_id,
                        sandbox: &sandbox,
                        path: &path,
                        file: &file,
                        transfer: Some(&transfer),
                    };
                    fileops::commit_staged(&core, &staged, &name, replace, None)
                })
                .await?;
                match committed {
                    Ok(()) => self.reply(226, "Transfer complete").await,
                    Err(failure) => {
                        let text = format!(
                            "Upload was not published ({}): {}",
                            failure.code, failure.detail
                        );
                        self.reply(failure_code(&failure), &text).await
                    }
                }
            }
        }
    }

    /// Mã và mô tả ghi vào lịch sử cho một lượt truyền không hoàn tất.
    fn interruption(&self, end: &End) -> (&'static str, String) {
        match end {
            End::Aborted => ("aborted", "The client aborted the transfer".to_string()),
            End::Lost(detail) => ("connection_lost", detail.clone()),
            End::Killed => match self.state.end_reason() {
                Some(reason) => (
                    reason.code(),
                    fileops::end_reason_detail(reason).to_string(),
                ),
                None => (
                    "connection_lost",
                    "The session ended during the transfer".to_string(),
                ),
            },
            End::Complete | End::Failed(_) => ("io_error", String::new()),
        }
    }

    async fn reply_interrupted(&mut self, end: &End) -> io::Result<()> {
        match end {
            End::Aborted => {
                self.reply(426, "Transfer aborted").await?;
                self.reply(226, "ABOR command successful").await
            }
            End::Lost(_) => self.reply(426, "Connection closed; transfer aborted").await,
            End::Failed(failure) => {
                let text = format!("Transfer failed ({}): {}", failure.code, failure.detail);
                self.reply(failure_code(failure), &text).await
            }
            // Vòng lặp chính sẽ gửi lời từ biệt 421.
            End::Killed | End::Complete => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abort_is_recognised_behind_telnet_bytes() {
        assert!(is_abort(b"ABOR"));
        assert!(is_abort(b"abor"));
        assert!(is_abort(b"\xff\xf4\xff\xf2ABOR"));
        assert!(!is_abort(b"NOOP"));
        assert!(!is_abort(b"AB"));
        assert!(!is_abort(b""));
    }

    #[test]
    fn failures_map_to_ftp_reply_codes() {
        let code = |code| {
            failure_code(&Failure {
                code,
                detail: String::new(),
            })
        };
        assert_eq!(code("disk_full"), 552);
        assert_eq!(code("permission_revoked"), 550);
        assert_eq!(code("target_busy"), 450);
        assert_eq!(code("publish_failed"), 451);
    }
}
