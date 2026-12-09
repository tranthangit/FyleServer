//! Máy chủ SSH: xác thực mật khẩu, giới hạn kết nối và nối kênh với xử lý SFTP.
//!
//! Chỉ subsystem `sftp` được phục vụ. Shell, exec, pty, chuyển tiếp cổng, X11 và
//! agent đều bị từ chối.

use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use russh::keys::PrivateKey;
use russh::server::{Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, ChannelOpenFailure, MethodKind, MethodSet, Pty, SshId};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Semaphore};

use fyle_shared::{Direction, Protocol};

use crate::accounts::{Account, AccountTable};
use crate::auth::{verify_decoy, verify_password, LoginLimiter};
use crate::channel_io::GuardedStream;
use crate::limits::{Throttle, UsageCache};
use crate::registry::{now_ms, CoreEvent, EndReason, LoginFailure, Registry, SessionState};
use crate::sftp::SftpSession;
use crate::uploads::{PendingStore, Uploads};

/// Thời gian tối đa để một kết nối hoàn tất bắt tay và đăng nhập.
pub const LOGIN_GRACE: Duration = Duration::from_secs(60);
/// Số lần thử đăng nhập tối đa trên một kết nối.
pub const MAX_AUTH_ATTEMPTS: usize = 6;
/// Mọi lần từ chối đăng nhập mất ít nhất chừng này thời gian.
pub const AUTH_REJECTION_TIME: Duration = Duration::from_millis(800);
/// Số kênh phiên tối đa trên một kết nối (OpenSSH có thể ghép nhiều kênh).
const MAX_CHANNELS: usize = 8;
/// Số phép so khớp Argon2 chạy đồng thời, để một đợt dò mật khẩu không chiếm hết CPU và bộ nhớ.
const MAX_CONCURRENT_VERIFICATIONS: usize = 4;
/// Gửi keepalive khi máy khách im lặng, để phát hiện kết nối đã chết trong khoảng một phút.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const KEEPALIVE_MAX: usize = 3;
/// Gói SFTP lớn nhất chấp nhận từ máy khách.
const MAX_SFTP_PACKET: u32 = 256 * 1024;

/// Tham số vận hành lấy từ cấu hình của quản trị viên.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub max_connections: u32,
    pub idle_timeout: Duration,
    pub login_max_failures: u32,
    pub login_lockout: Duration,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            max_connections: 50,
            idle_timeout: Duration::from_secs(900),
            login_max_failures: 5,
            login_lockout: Duration::from_secs(300),
        }
    }
}

/// Vì sao một kết nối mới bị từ chối ngay khi accept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    TooManyConnections,
    AddressBlocked,
    Draining,
}

/// Trạng thái dùng chung của máy chủ.
pub struct Core {
    pub accounts: AccountTable,
    pub registry: Registry,
    pub uploads: Arc<Uploads>,
    pub limiter: LoginLimiter,
    /// Dung lượng đang dùng của các thư mục có hạn mức.
    pub usage: UsageCache,
    /// Bộ hãm tốc độ của từng tài khoản theo từng chiều truyền.
    throttles: Mutex<HashMap<(i64, Direction), Arc<Throttle>>>,
    tuning: RwLock<Tuning>,
    draining: AtomicBool,
    verify_slots: Semaphore,
    host_key: PrivateKey,
    server_id: String,
}

impl Core {
    pub fn new(
        host_key: PrivateKey,
        store: Arc<dyn PendingStore>,
        events: mpsc::UnboundedSender<CoreEvent>,
        first_transfer_id: i64,
        tuning: Tuning,
    ) -> Arc<Self> {
        Arc::new(Self {
            accounts: AccountTable::new(),
            registry: Registry::new(events, first_transfer_id),
            uploads: Uploads::new(store),
            limiter: LoginLimiter::new(),
            usage: UsageCache::default(),
            throttles: Mutex::new(HashMap::new()),
            tuning: RwLock::new(tuning),
            draining: AtomicBool::new(false),
            verify_slots: Semaphore::new(MAX_CONCURRENT_VERIFICATIONS),
            host_key,
            server_id: format!("SSH-2.0-FyleServer_{}", env!("CARGO_PKG_VERSION")),
        })
    }

    pub fn tuning(&self) -> Tuning {
        self.tuning.read().clone()
    }

    pub fn set_tuning(&self, tuning: Tuning) {
        *self.tuning.write() = tuning;
    }

    pub fn host_key(&self) -> &PrivateKey {
        &self.host_key
    }

    /// Đang trong giai đoạn "đợi các phiên hoàn tất": không mở thêm tệp mới.
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::SeqCst)
    }

    pub fn set_draining(&self, draining: bool) {
        self.draining.store(draining, Ordering::SeqCst);
    }

    /// Quyết định có nhận một kết nối TCP mới hay không.
    pub fn admit(&self, peer: SocketAddr) -> Result<(), Rejection> {
        if self.is_draining() {
            return Err(Rejection::Draining);
        }
        if self
            .limiter
            .blocked_for(peer.ip(), Instant::now())
            .is_some()
        {
            return Err(Rejection::AddressBlocked);
        }
        let limit = self.tuning.read().max_connections as usize;
        if limit > 0 && self.registry.session_count() >= limit {
            return Err(Rejection::TooManyConnections);
        }
        Ok(())
    }

    /// Ghi nhận một lần đăng nhập thất bại để service ghi log và báo cho giao diện.
    pub fn login_failed(
        &self,
        session: &SessionState,
        username: &str,
        failure: LoginFailure,
        blocked_now: bool,
    ) {
        self.registry.emit(CoreEvent::LoginFailed {
            session_id: session.id,
            username: printable_username(username),
            client_addr: session.client_addr(),
            failure,
            blocked_now,
        });
    }

    /// Kiểm tra tên đăng nhập và mật khẩu của một phiên; mọi giao thức dùng chung.
    ///
    /// Áp dụng khóa tạm theo địa chỉ, luôn tốn đúng một lần băm Argon2 dù tài khoản
    /// có tồn tại hay không, và phát sự kiện khi thất bại. Người gọi tự làm cho mọi
    /// lần từ chối mất cùng một khoảng thời gian.
    pub async fn verify_login(
        &self,
        session: &SessionState,
        username: &str,
        password: &str,
    ) -> Result<Arc<Account>, LoginFailure> {
        session.touch();
        let ip = session.peer.ip();
        let now = Instant::now();
        if self.limiter.blocked_for(ip, now).is_some() {
            self.login_failed(session, username, LoginFailure::AddressBlocked, false);
            return Err(LoginFailure::AddressBlocked);
        }

        let account = self.accounts.find(username);
        let now_ms = now_ms();
        let stored_hash = account
            .as_ref()
            .filter(|account| account.usable(now_ms))
            .map(|account| account.password_hash.clone());
        let candidate = password.to_string();
        let matched = {
            let Ok(_permit) = self.verify_slots.acquire().await else {
                return Err(LoginFailure::WrongPassword);
            };
            tokio::task::spawn_blocking(move || match stored_hash {
                Some(hash) => verify_password(&hash, &candidate),
                None => {
                    // Tài khoản không tồn tại, bị tắt hoặc hết hạn: vẫn tốn đúng một lần băm.
                    verify_decoy(&candidate);
                    false
                }
            })
            .await
            .unwrap_or(false)
        };

        match account {
            Some(account) if matched && account.limits.allows_ip(ip) => {
                self.limiter.record_success(ip);
                Ok(account)
            }
            other => {
                let failure = match &other {
                    None => LoginFailure::UnknownUser,
                    Some(account) if !account.enabled => LoginFailure::AccountDisabled,
                    Some(account) if account.limits.expired(now_ms) => LoginFailure::AccountExpired,
                    // Mật khẩu đúng nhưng địa chỉ không được phép: máy khách nhận cùng một câu
                    // từ chối như khi sai mật khẩu.
                    Some(_) if matched => LoginFailure::AddressNotAllowed,
                    Some(_) => LoginFailure::WrongPassword,
                };
                let tuning = self.tuning();
                let blocked_now = self.limiter.record_failure(
                    ip,
                    now,
                    tuning.login_max_failures,
                    tuning.login_lockout,
                );
                self.login_failed(session, username, failure, blocked_now);
                Err(failure)
            }
        }
    }

    /// Tài khoản đang bật có cho phép khóa công khai này không.
    fn account_for_key(
        &self,
        username: &str,
        key: &russh::keys::PublicKey,
    ) -> Option<Arc<Account>> {
        let fingerprint = crate::hostkey::fingerprint_of(key);
        self.accounts.find(username).filter(|account| {
            account.usable(now_ms()) && account.key_fingerprints.contains(&fingerprint)
        })
    }

    /// Đăng nhập bằng khóa SSH sau khi chữ ký đã được kiểm chứng.
    pub fn verify_key_login(
        &self,
        session: &SessionState,
        username: &str,
        key: &russh::keys::PublicKey,
    ) -> Result<Arc<Account>, LoginFailure> {
        session.touch();
        let ip = session.peer.ip();
        if self.limiter.blocked_for(ip, Instant::now()).is_some() {
            self.login_failed(session, username, LoginFailure::AddressBlocked, false);
            return Err(LoginFailure::AddressBlocked);
        }
        let failure = match self.account_for_key(username, key) {
            Some(account) if account.limits.allows_ip(ip) => {
                self.limiter.record_success(ip);
                return Ok(account);
            }
            Some(_) => LoginFailure::AddressNotAllowed,
            None => LoginFailure::KeyNotAuthorized,
        };
        self.login_failed(session, username, failure, false);
        Err(failure)
    }

    fn ssh_config(&self) -> Arc<russh::server::Config> {
        let idle = self.tuning.read().idle_timeout;
        let mut methods = MethodSet::empty();
        methods.push(MethodKind::Password);
        methods.push(MethodKind::PublicKey);
        Arc::new(russh::server::Config {
            server_id: SshId::Standard(Cow::Owned(self.server_id.clone())),
            methods,
            // Từ chối đăng nhập luôn mất cùng một khoảng thời gian.
            auth_rejection_time: AUTH_REJECTION_TIME,
            auth_rejection_time_initial: Some(Duration::ZERO),
            keys: vec![self.host_key.clone()],
            max_auth_attempts: MAX_AUTH_ATTEMPTS,
            // Chốt chặn ở tầng truyền tải. Thời gian rảnh theo hoạt động SFTP do
            // `reap_idle` xử lý vì keepalive của máy khách cũng làm mới bộ đếm này.
            inactivity_timeout: Some(idle + Duration::from_secs(120)),
            keepalive_interval: Some(KEEPALIVE_INTERVAL),
            keepalive_max: KEEPALIVE_MAX,
            ..Default::default()
        })
    }

    /// Phục vụ một kết nối TCP đã được nhận cho tới khi nó kết thúc.
    pub async fn serve(self: Arc<Self>, stream: TcpStream, peer: SocketAddr) {
        let _ = stream.set_nodelay(true);
        // Giữ một handle thứ hai tới socket để có thể đóng dứt khoát khi cần ngắt phiên.
        let (stream, twin) = match duplicate_socket(stream) {
            Ok(pair) => pair,
            Err(err) => {
                tracing::warn!(client = %peer, error = %err, "không chuẩn bị được socket");
                return;
            }
        };
        let session = self.registry.open_session(Protocol::Sftp, peer, Some(twin));
        let handler = SshHandler {
            core: self.clone(),
            session: session.clone(),
            identity: None,
            channels: HashMap::new(),
        };

        let config = self.ssh_config();
        let started = tokio::time::timeout(
            LOGIN_GRACE,
            russh::server::run_stream(config, stream, handler),
        )
        .await;
        let mut running = match started {
            Ok(Ok(running)) => running,
            Ok(Err(err)) => {
                tracing::debug!(session = session.id, client = %peer, error = %err, "bắt tay SSH thất bại");
                self.registry.close_session(session.id);
                return;
            }
            Err(_) => {
                tracing::debug!(session = session.id, client = %peer, "máy khách không gửi định danh SSH");
                self.registry.close_session(session.id);
                return;
            }
        };
        session.attach_handle(running.handle());

        let grace = tokio::time::sleep(LOGIN_GRACE);
        tokio::pin!(grace);
        let mut grace_checked = false;
        let result = loop {
            tokio::select! {
                result = &mut running => break result,
                () = &mut grace, if !grace_checked => {
                    grace_checked = true;
                    if !session.is_authenticated() {
                        session.kill(EndReason::LoginTimeout);
                    }
                }
            }
        };
        if let Err(err) = result {
            tracing::debug!(session = session.id, client = %peer, error = %err, "phiên SSH kết thúc");
        }
        self.registry.close_session(session.id);
    }

    /// Ngắt mọi phiên. Trả số phiên bị ngắt.
    pub fn disconnect_all(&self, reason: EndReason) -> u32 {
        let sessions = self.registry.sessions();
        for session in &sessions {
            session.kill(reason);
        }
        sessions.len() as u32
    }

    pub fn disconnect_account(&self, account_id: i64, reason: EndReason) -> u32 {
        let sessions = self.registry.sessions_of(account_id);
        for session in &sessions {
            session.kill(reason);
        }
        sessions.len() as u32
    }

    pub fn disconnect_session(&self, session_id: u64, reason: EndReason) -> bool {
        match self.registry.session(session_id) {
            Some(session) => {
                session.kill(reason);
                true
            }
            None => false,
        }
    }

    /// Ngắt các phiên đã đăng nhập nhưng không có hoạt động SFTP quá thời gian cho phép.
    pub fn reap_idle(&self) -> u32 {
        let idle_timeout = self.tuning.read().idle_timeout;
        let mut reaped = 0;
        for session in self.registry.sessions() {
            if !session.is_authenticated() {
                continue;
            }
            let reason = self
                .limit_violation(&session)
                .or_else(|| (session.idle_for() > idle_timeout).then_some(EndReason::IdleTimeout));
            if let Some(reason) = reason {
                session.kill(reason);
                reaped += 1;
            }
        }
        reaped
    }

    /// Phiên đã đăng nhập này có còn hợp lệ theo giới hạn của tài khoản không.
    fn limit_violation(&self, session: &SessionState) -> Option<EndReason> {
        let (account_id, _) = session.identity()?;
        let account = self.accounts.get(account_id)?;
        if account.limits.expired(now_ms()) {
            Some(EndReason::AccountExpired)
        } else if !account.limits.allows_ip(session.peer.ip()) {
            // Danh sách địa chỉ được phép vừa đổi và không còn chứa địa chỉ của phiên này.
            Some(EndReason::AccountChanged)
        } else {
            None
        }
    }

    /// Nếu tài khoản của phiên vừa tới hạn dùng, kết thúc phiên với đúng lý do, để các
    /// lượt truyền đang chạy được ghi là bị ngắt do hết hạn thay vì do máy khách bỏ dở.
    /// Trả `true` khi tài khoản đã hết hạn.
    pub fn expire_session(&self, session: &Arc<SessionState>, account_id: i64) -> bool {
        let expired = self
            .accounts
            .get(account_id)
            .is_some_and(|account| account.enabled && account.limits.expired(now_ms()));
        if expired {
            session.kill(EndReason::AccountExpired);
        }
        expired
    }

    /// Ngắt ngay các phiên đang mở của một tài khoản không còn hợp lệ theo giới hạn mới
    /// (đã hết hạn, hoặc từ địa chỉ không còn được phép). Trả số phiên bị ngắt.
    pub fn enforce_limits(&self, account_id: i64) -> u32 {
        let mut cut = 0;
        for session in self.registry.sessions() {
            if session.identity().is_some_and(|(id, _)| id == account_id) {
                if let Some(reason) = self.limit_violation(&session) {
                    session.kill(reason);
                    cut += 1;
                }
            }
        }
        cut
    }

    /// Đợi theo giới hạn tốc độ của tài khoản trước khi truyền `bytes` theo chiều
    /// `direction`. Giới hạn tính gộp trên mọi phiên của tài khoản. Trả về ngay nếu tài
    /// khoản không bị giới hạn, hoặc khi phiên bị ngắt trong lúc đợi.
    pub async fn throttle(
        &self,
        session: &SessionState,
        account_id: i64,
        direction: Direction,
        bytes: u64,
    ) {
        let rate = self
            .accounts
            .get(account_id)
            .and_then(|account| account.limits.rate(direction));
        let Some(rate) = rate else {
            return;
        };
        if bytes == 0 {
            return;
        }
        let throttle = self
            .throttles
            .lock()
            .entry((account_id, direction))
            .or_default()
            .clone();
        let mut wait = throttle.charge(bytes, rate, Instant::now());
        while !wait.is_zero() {
            let step = wait.min(Duration::from_secs(1));
            tokio::select! {
                () = tokio::time::sleep(step) => {}
                () = session.cancel_token().cancelled() => return,
            }
            // Phiên đang bị hãm tốc độ không phải là phiên rảnh.
            session.touch();
            wait -= step;
        }
    }

    /// Dùng khi đang đợi các phiên hoàn tất: ngắt những phiên không còn tệp nào
    /// đang truyền. Trả số phiên còn lại.
    pub fn disconnect_finished_sessions(&self, reason: EndReason) -> u32 {
        let mut remaining = 0;
        for session in self.registry.sessions() {
            if session.open_transfers() == 0 {
                session.kill(reason);
            } else {
                remaining += 1;
            }
        }
        remaining
    }
}

fn duplicate_socket(stream: TcpStream) -> std::io::Result<(TcpStream, std::net::TcpStream)> {
    let std_stream = stream.into_std()?;
    let twin = std_stream.try_clone()?;
    Ok((TcpStream::from_std(std_stream)?, twin))
}

/// Tên đăng nhập do máy khách gửi, rút gọn và làm sạch trước khi đưa vào log.
fn printable_username(raw: &str) -> String {
    raw.chars()
        .take(64)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum SshError {
    #[error(transparent)]
    Ssh(#[from] russh::Error),
}

/// Xử lý sự kiện SSH của một kết nối.
struct SshHandler {
    core: Arc<Core>,
    session: Arc<SessionState>,
    identity: Option<(i64, String)>,
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl SshHandler {
    async fn check_password(&mut self, username: &str, password: &str) -> Auth {
        match self
            .core
            .verify_login(&self.session, username, password)
            .await
        {
            Ok(account) => {
                self.identity = Some((account.id, account.username.clone()));
                Auth::Accept
            }
            Err(_) => Auth::reject(),
        }
    }
}

impl russh::server::Handler for SshHandler {
    type Error = SshError;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        Ok(self.check_password(user, password).await)
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        // Máy khách thường chào nhiều khóa trước khi thử mật khẩu: khóa lạ bị từ chối
        // lặng lẽ, không tính vào giới hạn đăng nhập sai.
        Ok(match self.core.account_for_key(user, offer.public_key) {
            Some(_) => Auth::Accept,
            None => Auth::reject(),
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(
            match self
                .core
                .verify_key_login(&self.session, user, key.public_key)
            {
                Ok(account) => {
                    self.identity = Some((account.id, account.username.clone()));
                    Auth::Accept
                }
                Err(_) => Auth::reject(),
            },
        )
    }

    async fn auth_succeeded(&mut self, session: &mut Session) -> Result<(), Self::Error> {
        let software = String::from_utf8_lossy(session.remote_sshid())
            .trim()
            .chars()
            .take(120)
            .collect::<String>();
        self.session.set_client_software(&software);
        if let Some((account_id, username)) = &self.identity {
            self.core
                .registry
                .authenticate(&self.session, *account_id, username);
        }
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.identity.is_none() {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
        } else if self.channels.len() >= MAX_CHANNELS {
            reply.reject(ChannelOpenFailure::ResourceShortage).await;
        } else {
            self.channels.insert(channel.id(), channel);
            reply.accept().await;
        }
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel_id: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let identity = self.identity.clone();
        match (name, self.channels.remove(&channel_id), identity) {
            ("sftp", Some(channel), Some((account_id, username))) => {
                session.channel_success(channel_id)?;
                let sftp = SftpSession::new(
                    self.core.clone(),
                    self.session.clone(),
                    account_id,
                    username,
                );
                let config = russh_sftp::server::Config {
                    max_client_packet_len: MAX_SFTP_PACKET,
                };
                // Kênh tự đóng sau khi phản hồi cuối cùng được gửi, lúc máy khách báo EOF.
                let stream = GuardedStream::new(channel, self.session.cancel_token());
                russh_sftp::server::run_with_config(stream, sftp, config).await;
            }
            (_, channel, _) => {
                if let Some(channel) = channel {
                    self.channels.insert(channel_id, channel);
                }
                tracing::debug!(
                    session = self.session.id,
                    subsystem = name,
                    "từ chối subsystem"
                );
                session.channel_failure(channel_id)?;
            }
        }
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _variable_name: &str,
        _variable_value: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _single_connection: bool,
        _x11_auth_protocol: &str,
        _x11_auth_cookie: &str,
        _x11_screen_number: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)?;
        Ok(())
    }

    // Các yêu cầu mở kênh direct-tcpip, forwarded-tcpip, streamlocal, x11 và các
    // yêu cầu tcpip-forward dùng hành vi mặc định của russh: bị từ chối.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_sanitised_for_logs() {
        assert_eq!(printable_username("ketoan"), "ketoan");
        assert_eq!(printable_username("a\nb\x1b[31m"), "a?b?[31m");
        assert_eq!(printable_username(&"x".repeat(500)).len(), 64);
    }
}
