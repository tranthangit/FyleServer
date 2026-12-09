//! Sổ đăng ký phiên và lượt truyền đang hoạt động.
//!
//! Tiến độ tức thời (số byte, vị trí, tốc độ) sống ở đây, trong bộ nhớ. Service
//! chỉ ghi SQLite khi một lượt truyền bắt đầu và kết thúc, qua [`CoreEvent`].

use std::collections::HashMap;
use std::net::{Shutdown, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fyle_shared::{
    file_name_of, Direction, Live, Protocol, SessionView, TransferStatus, TransferView,
};
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

/// Thời điểm hiện tại, mili giây Unix.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// Lý do máy chủ chủ động kết thúc một phiên.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Quản trị viên dừng máy chủ.
    ServerStopped,
    /// Quản trị viên ngắt riêng phiên này.
    AdminDisconnected,
    AccountDisabled,
    AccountDeleted,
    /// Thư mục gốc hoặc mật khẩu của tài khoản vừa đổi.
    AccountChanged,
    IdleTimeout,
    /// Không đăng nhập xong trong thời gian cho phép.
    LoginTimeout,
    /// Tài khoản vừa tới hạn dùng.
    AccountExpired,
}

impl EndReason {
    /// Mã ổn định ghi vào lịch sử truyền.
    pub fn code(self) -> &'static str {
        match self {
            EndReason::ServerStopped => "server_stopped",
            EndReason::AdminDisconnected => "admin_disconnected",
            EndReason::AccountDisabled => "account_disabled",
            EndReason::AccountDeleted => "account_deleted",
            EndReason::AccountChanged => "account_changed",
            EndReason::IdleTimeout => "idle_timeout",
            EndReason::LoginTimeout => "login_timeout",
            EndReason::AccountExpired => "account_expired",
        }
    }

    /// Thông điệp gửi cho máy khách trong gói SSH disconnect.
    pub fn disconnect_message(self) -> &'static str {
        match self {
            EndReason::ServerStopped => "The server is shutting down",
            EndReason::AdminDisconnected => "Disconnected by the server administrator",
            EndReason::AccountDisabled => "This account has been disabled",
            EndReason::AccountDeleted => "This account has been removed",
            EndReason::AccountChanged => "Account settings changed, please sign in again",
            EndReason::IdleTimeout => "Disconnected after being idle for too long",
            EndReason::LoginTimeout => "Login timed out",
            EndReason::AccountExpired => "This account has expired",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginFailure {
    UnknownUser,
    WrongPassword,
    AccountDisabled,
    /// Địa chỉ đang bị khóa tạm do sai quá nhiều lần.
    AddressBlocked,
    UnsupportedMethod,
    /// Khóa SSH hợp lệ nhưng không còn được phép cho tài khoản này.
    KeyNotAuthorized,
    AccountExpired,
    /// Đăng nhập đúng nhưng từ địa chỉ không nằm trong danh sách được phép của tài khoản.
    AddressNotAllowed,
}

/// Một lượt truyền như service sẽ lưu vào lịch sử.
#[derive(Clone, Debug)]
pub struct TransferRecord {
    pub id: i64,
    pub protocol: Protocol,
    pub session_id: u64,
    pub account_id: i64,
    pub username: String,
    pub client_addr: String,
    pub direction: Direction,
    pub path: String,
    pub real_path: String,
    pub total_bytes: Option<u64>,
    pub start_offset: u64,
    pub bytes: u64,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub status: TransferStatus,
    pub reason_code: Option<String>,
    pub reason: Option<String>,
    pub avg_speed_bps: u64,
}

/// Sự kiện lõi phát ra cho service để ghi log, lưu lịch sử và báo cho giao diện.
#[derive(Clone, Debug)]
pub enum CoreEvent {
    SessionOpened {
        session_id: u64,
        client_addr: String,
    },
    LoginSucceeded {
        session_id: u64,
        account_id: i64,
        username: String,
        client_addr: String,
    },
    LoginFailed {
        session_id: u64,
        username: String,
        client_addr: String,
        failure: LoginFailure,
        /// Lần sai này vừa khiến địa chỉ bị khóa tạm.
        blocked_now: bool,
    },
    SessionClosed {
        session_id: u64,
        client_addr: String,
        username: Option<String>,
        reason: Option<EndReason>,
    },
    TransferStarted(TransferRecord),
    TransferFinished(TransferRecord),
    /// Máy khách đổi tên một tệp, có thể là tệp vừa tải lên bằng tên tạm.
    Renamed {
        account_id: i64,
        from: String,
        to: String,
    },
}

struct Killer {
    handle: Option<russh::server::Handle>,
    socket: Option<std::net::TcpStream>,
}

/// Trạng thái của một kết nối máy khách (một kết nối SSH hoặc một kết nối điều khiển FTP).
pub struct SessionState {
    pub id: u64,
    pub peer: SocketAddr,
    pub connected_at_ms: i64,
    protocol: Mutex<Protocol>,
    client_software: Mutex<String>,
    identity: Mutex<Option<(i64, String)>>,
    end_reason: Mutex<Option<EndReason>>,
    killer: Mutex<Killer>,
    killed: AtomicBool,
    /// Kích hoạt khi phiên kết thúc để mọi kênh SFTP của nó dừng ngay.
    cancel: CancellationToken,
    epoch: Instant,
    last_activity_ms: AtomicU64,
    open_transfers: AtomicU32,
}

impl SessionState {
    pub fn client_addr(&self) -> String {
        self.peer.to_string()
    }

    pub fn set_client_software(&self, software: &str) {
        *self.client_software.lock() = software.to_string();
    }

    pub fn protocol(&self) -> Protocol {
        *self.protocol.lock()
    }

    /// Một kết nối FTP chuyển thành FTPS sau khi nâng cấp lên TLS.
    pub fn set_protocol(&self, protocol: Protocol) {
        *self.protocol.lock() = protocol;
    }

    pub fn identity(&self) -> Option<(i64, String)> {
        self.identity.lock().clone()
    }

    pub fn is_authenticated(&self) -> bool {
        self.identity.lock().is_some()
    }

    pub fn end_reason(&self) -> Option<EndReason> {
        *self.end_reason.lock()
    }

    /// Ghi nhận có hoạt động, dùng cho giới hạn thời gian rảnh.
    pub fn touch(&self) {
        self.last_activity_ms
            .store(self.epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    pub fn idle_for(&self) -> Duration {
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        let now = self.epoch.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(last))
    }

    pub fn open_transfers(&self) -> u32 {
        self.open_transfers.load(Ordering::Relaxed)
    }

    /// Tín hiệu hủy của phiên: dừng các kênh SFTP đang chờ đọc hoặc ghi, và báo cho
    /// vòng xử lý FTP gửi lời từ biệt rồi đóng kết nối.
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Gắn handle của phiên SSH để có thể gửi gói disconnect tử tế.
    pub fn attach_handle(&self, handle: russh::server::Handle) {
        self.killer.lock().handle = Some(handle);
        if self.killed.load(Ordering::SeqCst) {
            // Lệnh ngắt đến trước khi bắt tay xong.
            self.shutdown_socket();
        }
    }

    fn shutdown_socket(&self) {
        if let Some(socket) = self.killer.lock().socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Kết thúc phiên. Với SSH: gửi gói disconnect rồi đóng hẳn socket. Với FTP
    /// (không có handle lẫn socket ở đây): vòng xử lý của phiên nhận tín hiệu hủy,
    /// trả lời 421 và tự đóng. Lý do đầu tiên được giữ lại để giải thích cho các
    /// lượt truyền bị ngắt. Phải gọi trong ngữ cảnh runtime tokio.
    pub fn kill(self: &Arc<Self>, reason: EndReason) {
        {
            let mut slot = self.end_reason.lock();
            if slot.is_none() {
                *slot = Some(reason);
            }
        }
        if self.killed.swap(true, Ordering::SeqCst) {
            return;
        }
        // Dừng xử lý SFTP trước: các tệp đang mở được kết thúc ngay với đúng lý do,
        // và vòng lặp của phiên SSH không còn bị chặn bởi hàng đợi của kênh.
        self.cancel.cancel();
        let handle = self.killer.lock().handle.take();
        let session = self.clone();
        tokio::spawn(async move {
            if let Some(handle) = handle {
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    handle.disconnect(
                        russh::Disconnect::ByApplication,
                        reason.disconnect_message().to_string(),
                        "en".to_string(),
                    ),
                )
                .await;
                // Cho gói disconnect kịp ra khỏi bộ đệm trước khi đóng socket.
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            session.shutdown_socket();
        });
    }
}

/// Thông số khi bắt đầu một lượt truyền.
pub struct TransferSpec {
    pub protocol: Protocol,
    pub direction: Direction,
    pub path: String,
    pub real_path: String,
    pub total_bytes: Option<u64>,
    pub start_offset: u64,
}

/// Một lượt truyền đang chạy. Bộ đếm là atomic để đường đọc/ghi không phải khóa.
pub struct TransferState {
    pub id: i64,
    pub protocol: Protocol,
    pub session_id: u64,
    pub account_id: i64,
    pub username: String,
    pub client_addr: String,
    pub direction: Direction,
    pub path: String,
    pub real_path: String,
    pub total_bytes: Option<u64>,
    pub start_offset: u64,
    pub started_at_ms: i64,
    started: Instant,
    bytes: AtomicU64,
    position: AtomicU64,
    speed_bps: AtomicU64,
    sample: Mutex<(Instant, u64)>,
    finished: AtomicBool,
    session: Arc<SessionState>,
}

impl TransferState {
    /// Ghi nhận `len` byte vừa đọc hoặc ghi tại `offset`.
    pub fn record(&self, offset: u64, len: u64) {
        self.bytes.fetch_add(len, Ordering::Relaxed);
        self.position
            .fetch_max(offset.saturating_add(len), Ordering::Relaxed);
    }

    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub fn position(&self) -> u64 {
        self.position.load(Ordering::Relaxed)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    fn view(&self) -> TransferView {
        TransferView {
            id: self.id,
            protocol: self.protocol,
            session_id: self.session_id,
            account_id: self.account_id,
            username: self.username.clone(),
            client_addr: self.client_addr.clone(),
            direction: self.direction,
            path: self.path.clone(),
            file_name: file_name_of(&self.path),
            total_bytes: self.total_bytes,
            start_offset: self.start_offset,
            position: self.position(),
            bytes: self.bytes(),
            speed_bps: self.speed_bps.load(Ordering::Relaxed),
            started_at_ms: self.started_at_ms,
        }
    }

    fn record_snapshot(
        &self,
        status: TransferStatus,
        reason_code: Option<&str>,
        reason: Option<String>,
    ) -> TransferRecord {
        let finished = status != TransferStatus::Active;
        let bytes = self.bytes();
        let elapsed = self.started.elapsed().as_secs_f64();
        let avg_speed_bps = if finished && elapsed > 0.0 {
            (bytes as f64 / elapsed.max(0.001)) as u64
        } else {
            0
        };
        TransferRecord {
            id: self.id,
            protocol: self.protocol,
            session_id: self.session_id,
            account_id: self.account_id,
            username: self.username.clone(),
            client_addr: self.client_addr.clone(),
            direction: self.direction,
            path: self.path.clone(),
            real_path: self.real_path.clone(),
            total_bytes: self.total_bytes,
            start_offset: self.start_offset,
            bytes,
            started_at_ms: self.started_at_ms,
            finished_at_ms: finished.then(now_ms),
            status,
            reason_code: reason_code.map(str::to_string),
            reason,
            avg_speed_bps,
        }
    }
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<u64, Arc<SessionState>>,
    transfers: HashMap<i64, Arc<TransferState>>,
}

pub struct Registry {
    inner: Mutex<Inner>,
    version: watch::Sender<u64>,
    events: mpsc::UnboundedSender<CoreEvent>,
    next_session: AtomicU64,
    next_transfer: AtomicI64,
    epoch: Instant,
}

impl Registry {
    /// `first_transfer_id` là id lịch sử kế tiếp còn trống để id không trùng sau khi
    /// service khởi động lại.
    pub fn new(events: mpsc::UnboundedSender<CoreEvent>, first_transfer_id: i64) -> Self {
        let (version, _) = watch::channel(0);
        Self {
            inner: Mutex::new(Inner::default()),
            version,
            events,
            next_session: AtomicU64::new(1),
            next_transfer: AtomicI64::new(first_transfer_id.max(1)),
            epoch: Instant::now(),
        }
    }

    /// Bộ đếm phiên bản tăng mỗi khi trạng thái tức thời thay đổi.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }

    pub fn bump(&self) {
        self.version.send_modify(|version| *version += 1);
    }

    pub fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    pub fn open_session(
        &self,
        protocol: Protocol,
        peer: SocketAddr,
        socket: Option<std::net::TcpStream>,
    ) -> Arc<SessionState> {
        let id = self.next_session.fetch_add(1, Ordering::Relaxed);
        let session = Arc::new(SessionState {
            id,
            peer,
            connected_at_ms: now_ms(),
            protocol: Mutex::new(protocol),
            client_software: Mutex::new(String::new()),
            identity: Mutex::new(None),
            end_reason: Mutex::new(None),
            killer: Mutex::new(Killer {
                handle: None,
                socket,
            }),
            killed: AtomicBool::new(false),
            cancel: CancellationToken::new(),
            epoch: self.epoch,
            last_activity_ms: AtomicU64::new(self.epoch.elapsed().as_millis() as u64),
            open_transfers: AtomicU32::new(0),
        });
        self.inner.lock().sessions.insert(id, session.clone());
        self.emit(CoreEvent::SessionOpened {
            session_id: id,
            client_addr: session.client_addr(),
        });
        self.bump();
        session
    }

    pub fn close_session(&self, id: u64) {
        let removed = self.inner.lock().sessions.remove(&id);
        if let Some(session) = removed {
            // Phiên đã hết: dừng mọi kênh SFTP còn treo và nhả handle socket thứ hai
            // để kết nối thực sự đóng.
            session.cancel.cancel();
            session.shutdown_socket();
            self.emit(CoreEvent::SessionClosed {
                session_id: id,
                client_addr: session.client_addr(),
                username: session.identity().map(|(_, name)| name),
                reason: session.end_reason(),
            });
            self.bump();
        }
    }

    pub fn authenticate(&self, session: &SessionState, account_id: i64, username: &str) {
        *session.identity.lock() = Some((account_id, username.to_string()));
        session.touch();
        self.emit(CoreEvent::LoginSucceeded {
            session_id: session.id,
            account_id,
            username: username.to_string(),
            client_addr: session.client_addr(),
        });
        self.bump();
    }

    pub fn session(&self, id: u64) -> Option<Arc<SessionState>> {
        self.inner.lock().sessions.get(&id).cloned()
    }

    pub fn sessions(&self) -> Vec<Arc<SessionState>> {
        self.inner.lock().sessions.values().cloned().collect()
    }

    pub fn sessions_of(&self, account_id: i64) -> Vec<Arc<SessionState>> {
        self.inner
            .lock()
            .sessions
            .values()
            .filter(|session| session.identity().is_some_and(|(id, _)| id == account_id))
            .cloned()
            .collect()
    }

    pub fn session_count(&self) -> usize {
        self.inner.lock().sessions.len()
    }

    pub fn transfer_count(&self) -> usize {
        self.inner.lock().transfers.len()
    }

    /// Số phiên đang có ít nhất một tệp đang truyền.
    pub fn busy_session_count(&self) -> usize {
        self.inner
            .lock()
            .sessions
            .values()
            .filter(|session| session.open_transfers() > 0)
            .count()
    }

    pub fn begin_transfer(
        &self,
        session: &Arc<SessionState>,
        account_id: i64,
        username: &str,
        spec: TransferSpec,
    ) -> Arc<TransferState> {
        let now = Instant::now();
        let transfer = Arc::new(TransferState {
            id: self.next_transfer.fetch_add(1, Ordering::Relaxed),
            protocol: spec.protocol,
            session_id: session.id,
            account_id,
            username: username.to_string(),
            client_addr: session.client_addr(),
            direction: spec.direction,
            path: spec.path,
            real_path: spec.real_path,
            total_bytes: spec.total_bytes,
            start_offset: spec.start_offset,
            started_at_ms: now_ms(),
            started: now,
            bytes: AtomicU64::new(0),
            position: AtomicU64::new(spec.start_offset),
            speed_bps: AtomicU64::new(0),
            sample: Mutex::new((now, 0)),
            finished: AtomicBool::new(false),
            session: session.clone(),
        });
        session.open_transfers.fetch_add(1, Ordering::Relaxed);
        self.inner
            .lock()
            .transfers
            .insert(transfer.id, transfer.clone());
        self.emit(CoreEvent::TransferStarted(transfer.record_snapshot(
            TransferStatus::Active,
            None,
            None,
        )));
        self.bump();
        transfer
    }

    /// Kết thúc một lượt truyền. Gọi nhiều lần cũng chỉ có hiệu lực lần đầu.
    pub fn finish_transfer(
        &self,
        transfer: &TransferState,
        status: TransferStatus,
        reason_code: Option<&str>,
        reason: Option<String>,
    ) {
        if transfer.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        self.inner.lock().transfers.remove(&transfer.id);
        transfer
            .session
            .open_transfers
            .fetch_sub(1, Ordering::Relaxed);
        self.emit(CoreEvent::TransferFinished(transfer.record_snapshot(
            status,
            reason_code,
            reason,
        )));
        self.bump();
    }

    /// Ảnh chụp trạng thái tức thời cho giao diện.
    pub fn snapshot(&self, pending_uploads: u32) -> Live {
        let inner = self.inner.lock();
        let mut sessions: Vec<SessionView> = inner
            .sessions
            .values()
            .map(|session| {
                let identity = session.identity();
                SessionView {
                    id: session.id,
                    protocol: session.protocol(),
                    client_addr: session.client_addr(),
                    client_software: session.client_software.lock().clone(),
                    connected_at_ms: session.connected_at_ms,
                    account_id: identity.as_ref().map(|(id, _)| *id),
                    username: identity.map(|(_, name)| name),
                    open_transfers: session.open_transfers(),
                }
            })
            .collect();
        sessions.sort_by_key(|session| session.id);
        let mut transfers: Vec<TransferView> = inner
            .transfers
            .values()
            .map(|transfer| transfer.view())
            .collect();
        transfers.sort_by_key(|transfer| transfer.id);
        Live {
            sessions,
            transfers,
            pending_uploads,
            blocked: Vec::new(),
        }
    }

    /// Cập nhật tốc độ của các lượt truyền đang chạy. Trả `true` nếu có lượt nào
    /// đang chạy, khi đó phiên bản cũng được tăng để giao diện nhận số liệu mới.
    pub fn sample_speeds(&self) -> bool {
        let transfers: Vec<Arc<TransferState>> =
            self.inner.lock().transfers.values().cloned().collect();
        if transfers.is_empty() {
            return false;
        }
        let now = Instant::now();
        for transfer in &transfers {
            let mut sample = transfer.sample.lock();
            let elapsed = now.duration_since(sample.0).as_secs_f64();
            if elapsed < 0.2 {
                continue;
            }
            let bytes = transfer.bytes();
            let instant_speed = (bytes.saturating_sub(sample.1) as f64 / elapsed) as u64;
            let previous = transfer.speed_bps.load(Ordering::Relaxed);
            // Làm mượt để con số không nhảy theo từng khối dữ liệu.
            let smoothed = if previous == 0 || instant_speed == 0 {
                instant_speed
            } else {
                (previous * 6 + instant_speed * 4) / 10
            };
            transfer.speed_bps.store(smoothed, Ordering::Relaxed);
            *sample = (now, bytes);
        }
        self.bump();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry() -> (Registry, mpsc::UnboundedReceiver<CoreEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Registry::new(tx, 100), rx)
    }

    fn spec(path: &str, total: Option<u64>) -> TransferSpec {
        TransferSpec {
            protocol: Protocol::Sftp,
            direction: Direction::Download,
            path: path.to_string(),
            real_path: format!("D:\\Share{}", path.replace('/', "\\")),
            total_bytes: total,
            start_offset: 0,
        }
    }

    #[test]
    fn session_and_transfer_lifecycle_emits_events() {
        let (registry, mut events) = registry();
        let versions = registry.subscribe();
        let peer: SocketAddr = "192.168.1.20:50123".parse().unwrap();
        let session = registry.open_session(Protocol::Sftp, peer, None);
        assert!(!session.is_authenticated());
        registry.authenticate(&session, 7, "ketoan");
        assert_eq!(registry.sessions_of(7).len(), 1);
        assert!(registry.sessions_of(8).is_empty());

        let transfer =
            registry.begin_transfer(&session, 7, "ketoan", spec("/Báo cáo/q3.xlsx", Some(1000)));
        assert_eq!(transfer.id, 100);
        transfer.record(0, 400);
        transfer.record(400, 300);
        assert_eq!((transfer.bytes(), transfer.position()), (700, 700));
        assert_eq!(session.open_transfers(), 1);
        assert_eq!(registry.busy_session_count(), 1);

        let live = registry.snapshot(2);
        assert_eq!(live.pending_uploads, 2);
        assert_eq!(live.sessions[0].username.as_deref(), Some("ketoan"));
        assert_eq!(live.transfers[0].file_name, "q3.xlsx");
        assert_eq!(live.transfers[0].total_bytes, Some(1000));

        registry.finish_transfer(&transfer, TransferStatus::Completed, None, None);
        registry.finish_transfer(&transfer, TransferStatus::Failed, Some("late"), None);
        assert_eq!(registry.transfer_count(), 0);
        assert_eq!(session.open_transfers(), 0);
        registry.close_session(session.id);
        assert_eq!(registry.session_count(), 0);
        assert!(versions.has_changed().unwrap());

        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            kinds.push(match event {
                CoreEvent::SessionOpened { .. } => "opened".to_string(),
                CoreEvent::LoginSucceeded { username, .. } => format!("login:{username}"),
                CoreEvent::TransferStarted(record) => format!("start:{:?}", record.status),
                CoreEvent::TransferFinished(record) => {
                    assert!(record.finished_at_ms.is_some());
                    format!("finish:{:?}:{}", record.status, record.bytes)
                }
                CoreEvent::SessionClosed { username, .. } => format!("closed:{username:?}"),
                other => format!("{other:?}"),
            });
        }
        assert_eq!(
            kinds,
            [
                "opened",
                "login:ketoan",
                "start:Active",
                "finish:Completed:700",
                "closed:Some(\"ketoan\")"
            ]
        );
    }

    #[test]
    fn resumed_transfer_starts_at_its_offset() {
        let (registry, _events) = registry();
        let session = registry.open_session(Protocol::Sftp, "10.0.0.2:4000".parse().unwrap(), None);
        let mut resumed = spec("/big.iso", Some(10_000));
        resumed.start_offset = 6_000;
        let transfer = registry.begin_transfer(&session, 1, "u", resumed);
        assert_eq!(transfer.position(), 6_000);
        transfer.record(6_000, 1_000);
        assert_eq!((transfer.bytes(), transfer.position()), (1_000, 7_000));
    }

    #[test]
    fn speed_sampling_reports_activity() {
        let (registry, _events) = registry();
        assert!(!registry.sample_speeds());
        let session = registry.open_session(Protocol::Sftp, "10.0.0.3:4000".parse().unwrap(), None);
        let transfer = registry.begin_transfer(&session, 1, "u", spec("/f", None));
        std::thread::sleep(Duration::from_millis(250));
        transfer.record(0, 500_000);
        assert!(registry.sample_speeds());
        let speed = registry.snapshot(0).transfers[0].speed_bps;
        assert!(speed > 500_000 && speed < 3_000_000, "{speed}");
    }

    #[test]
    fn idle_time_resets_on_touch() {
        let (registry, _events) = registry();
        let session = registry.open_session(Protocol::Sftp, "10.0.0.4:4000".parse().unwrap(), None);
        std::thread::sleep(Duration::from_millis(60));
        assert!(session.idle_for() >= Duration::from_millis(50));
        session.touch();
        assert!(session.idle_for() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn kill_keeps_first_reason_and_closes_the_socket() {
        let (registry, _events) = registry();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server_side, peer) = listener.accept().unwrap();
        let session =
            registry.open_session(Protocol::Sftp, peer, Some(server_side.try_clone().unwrap()));

        session.kill(EndReason::AccountDisabled);
        session.kill(EndReason::ServerStopped);
        assert_eq!(session.end_reason(), Some(EndReason::AccountDisabled));

        // Phía máy khách phải thấy kết nối đóng.
        let closed = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut client = client;
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buffer = [0u8; 8];
            matches!(client.read(&mut buffer), Ok(0))
        })
        .await
        .unwrap();
        assert!(closed);
        drop(server_side);
    }
}
