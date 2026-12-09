//! Listener SFTP: bind, nhận kết nối và hai kiểu dừng.
//!
//! Trạng thái của listener tách khỏi trạng thái tiến trình service: service vẫn
//! chạy và nhận lệnh cấu hình khi listener đang tắt hoặc bật thất bại.
//!
//! Dừng máy chủ:
//!
//! * **Đợi** (`StopMode::Graceful`): đóng socket lắng nghe ngay, không mở thêm tệp
//!   mới, ngắt từng phiên khi nó không còn tệp nào đang truyền.
//! * **Dừng ngay** (`StopMode::Immediate`): đóng socket lắng nghe và ngắt mọi
//!   phiên. Các tệp đang tải lên được giữ ở dạng dở để tiếp tục sau.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use fyle_core::registry::{now_ms, EndReason};
use fyle_core::server::Core;
use fyle_shared::{ListenerError, ListenerErrorCode, ListenerState, ListenerStatus, StopMode};
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;

use crate::netinfo;

const WSAEACCES: i32 = 10013;
const WSAEADDRINUSE: i32 = 10048;
const WSAEADDRNOTAVAIL: i32 = 10049;
/// Thời gian chờ các phiên đóng hẳn sau khi bị ngắt.
const DISCONNECT_WAIT: Duration = Duration::from_secs(4);

struct Active {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    bound: SocketAddr,
    since_ms: i64,
}

enum State {
    Stopped,
    Running(Active),
    Draining(JoinHandle<()>),
}

/// Số phiên và số tệp bị ảnh hưởng tại thời điểm ra lệnh dừng.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StopSummary {
    pub sessions: u32,
    pub transfers: u32,
}

pub struct Listener {
    core: Arc<Core>,
    state: Mutex<State>,
    status: watch::Sender<ListenerStatus>,
}

impl Listener {
    pub fn new(core: Arc<Core>) -> Arc<Self> {
        let (status, _) = watch::channel(ListenerStatus::stopped());
        Arc::new(Self {
            core,
            state: Mutex::new(State::Stopped),
            status,
        })
    }

    pub fn status(&self) -> ListenerStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<ListenerStatus> {
        self.status.subscribe()
    }

    fn publish(&self, status: ListenerStatus) {
        self.status.send_replace(status);
    }

    fn running_status(bound: SocketAddr, since_ms: i64) -> ListenerStatus {
        ListenerStatus {
            state: ListenerState::Running,
            bound_address: Some(bound.to_string()),
            port: Some(bound.port()),
            connect_hosts: netinfo::connect_hosts(&bound),
            since_ms: Some(since_ms),
            error: None,
            draining_sessions: 0,
            draining_transfers: 0,
        }
    }

    fn spawn_accept(&self, listener: TcpListener, bound: SocketAddr) -> Active {
        let (stop, stop_rx) = watch::channel(false);
        let task = tokio::spawn(accept_loop(self.core.clone(), listener, stop_rx));
        Active {
            stop,
            task,
            bound,
            since_ms: now_ms(),
        }
    }

    async fn halt_accept(active: Active) {
        let _ = active.stop.send(true);
        let _ = active.task.await;
    }

    /// Bật listener. Nếu đang chạy thì không làm gì.
    pub async fn start(&self, address: &str, port: u16) -> Result<ListenerStatus, ListenerError> {
        let mut state = self.state.lock().await;
        match &*state {
            State::Running(_) => return Ok(self.status()),
            State::Draining(_) => {
                return Err(ListenerError {
                    code: ListenerErrorCode::Other,
                    message: "The server is still stopping; wait for it or stop it immediately"
                        .to_string(),
                    os_code: None,
                    address: address.to_string(),
                    port,
                    holder: None,
                })
            }
            State::Stopped => {}
        }
        self.publish(ListenerStatus {
            state: ListenerState::Starting,
            ..ListenerStatus::stopped()
        });
        match bind(address, port) {
            Ok((listener, bound)) => {
                self.core.set_draining(false);
                let active = self.spawn_accept(listener, bound);
                let status = Self::running_status(bound, active.since_ms);
                *state = State::Running(active);
                self.publish(status.clone());
                tracing::info!(address = %bound, "listener SFTP đang lắng nghe");
                Ok(status)
            }
            Err(error) => {
                tracing::error!(
                    address,
                    port,
                    code = ?error.code,
                    message = %error.message,
                    "không bật được listener SFTP"
                );
                self.publish(ListenerStatus {
                    state: ListenerState::Failed,
                    error: Some(error.clone()),
                    ..ListenerStatus::stopped()
                });
                Err(error)
            }
        }
    }

    /// Chuyển listener đang chạy sang địa chỉ hoặc cổng mới. Socket mới được bind
    /// trước khi đóng socket cũ, nên nếu thất bại listener cũ vẫn phục vụ. Các
    /// phiên đang kết nối không bị ảnh hưởng. Trả `false` nếu listener không chạy.
    pub async fn rebind(&self, address: &str, port: u16) -> Result<bool, ListenerError> {
        let mut state = self.state.lock().await;
        let State::Running(current) = &*state else {
            return Ok(false);
        };
        let wanted: Option<SocketAddr> = address
            .trim()
            .parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, port));
        if wanted == Some(current.bound) {
            return Ok(false);
        }
        let (listener, bound) = bind(address, port)?;
        let replacement = self.spawn_accept(listener, bound);
        let status = Self::running_status(bound, replacement.since_ms);
        if let State::Running(old) = std::mem::replace(&mut *state, State::Running(replacement)) {
            tracing::info!(from = %old.bound, to = %bound, "listener SFTP chuyển địa chỉ");
            Self::halt_accept(old).await;
        }
        self.publish(status);
        Ok(true)
    }

    /// Dừng listener theo một trong hai kiểu. Trả số phiên và số tệp đang truyền
    /// tại thời điểm ra lệnh.
    pub async fn stop(self: &Arc<Self>, mode: StopMode) -> StopSummary {
        let mut state = self.state.lock().await;
        let summary = StopSummary {
            sessions: self.core.registry.session_count() as u32,
            transfers: self.core.registry.transfer_count() as u32,
        };
        match std::mem::replace(&mut *state, State::Stopped) {
            State::Stopped => {
                // Có thể còn phiên sót lại sau một lần bật thất bại; dọn cho chắc.
                if mode == StopMode::Immediate {
                    self.disconnect_everyone().await;
                }
                self.core.set_draining(false);
                self.publish(ListenerStatus::stopped());
            }
            State::Running(active) => {
                tracing::info!(address = %active.bound, ?mode, sessions = summary.sessions,
                    transfers = summary.transfers, "dừng listener SFTP");
                Self::halt_accept(active).await;
                match mode {
                    StopMode::Immediate => {
                        self.disconnect_everyone().await;
                        self.publish(ListenerStatus::stopped());
                    }
                    StopMode::Graceful => {
                        self.core.set_draining(true);
                        self.publish(self.draining_status());
                        let this = self.clone();
                        *state = State::Draining(tokio::spawn(async move { this.drain().await }));
                    }
                }
            }
            State::Draining(task) => match mode {
                StopMode::Immediate => {
                    task.abort();
                    let _ = task.await;
                    self.disconnect_everyone().await;
                    self.core.set_draining(false);
                    self.publish(ListenerStatus::stopped());
                }
                StopMode::Graceful => *state = State::Draining(task),
            },
        }
        summary
    }

    fn draining_status(&self) -> ListenerStatus {
        ListenerStatus {
            state: ListenerState::Draining,
            draining_sessions: self.core.registry.busy_session_count() as u32,
            draining_transfers: self.core.registry.transfer_count() as u32,
            since_ms: Some(now_ms()),
            ..ListenerStatus::stopped()
        }
    }

    async fn disconnect_everyone(&self) {
        self.core.disconnect_all(EndReason::ServerStopped);
        self.wait_for_sessions(DISCONNECT_WAIT).await;
    }

    async fn wait_for_sessions(&self, limit: Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        while self.core.registry.session_count() > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Vòng "đợi các phiên hoàn tất".
    async fn drain(self: Arc<Self>) {
        loop {
            let remaining = self
                .core
                .disconnect_finished_sessions(EndReason::ServerStopped);
            let status = self.draining_status();
            if *self.status.borrow() != status {
                // Giữ nguyên mốc thời gian bắt đầu để giao diện không nhảy.
                let since_ms = self.status.borrow().since_ms;
                self.publish(ListenerStatus { since_ms, ..status });
            }
            if remaining == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        self.wait_for_sessions(DISCONNECT_WAIT).await;
        let mut state = self.state.lock().await;
        if matches!(*state, State::Draining(_)) {
            *state = State::Stopped;
            self.core.set_draining(false);
            self.publish(ListenerStatus::stopped());
            tracing::info!("mọi phiên đã hoàn tất, listener SFTP đã dừng");
        }
    }

    /// Cập nhật danh sách địa chỉ kết nối khi mạng của máy thay đổi.
    pub async fn refresh_hosts(&self) {
        let state = self.state.lock().await;
        if let State::Running(active) = &*state {
            let status = Self::running_status(active.bound, active.since_ms);
            if *self.status.borrow() != status {
                self.publish(status);
            }
        }
    }
}

async fn accept_loop(core: Arc<Core>, listener: TcpListener, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => match core.admit(peer) {
                    Ok(()) => {
                        tokio::spawn(core.clone().serve(stream, peer));
                    }
                    Err(rejection) => {
                        tracing::info!(client = %peer, reason = ?rejection, "từ chối kết nối mới");
                    }
                },
                Err(err) => {
                    tracing::warn!(error = %err, "lỗi khi nhận kết nối");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

fn bind_error(address: &str, port: u16, err: &std::io::Error) -> ListenerError {
    let os_code = err.raw_os_error();
    let holder = netinfo::port_holder(port);
    let code = match os_code {
        Some(WSAEADDRINUSE) => ListenerErrorCode::PortInUse,
        Some(WSAEADDRNOTAVAIL) => ListenerErrorCode::AddressUnavailable,
        // Windows trả WSAEACCES khi cổng đang bị socket khác giữ độc quyền, và cả
        // khi cổng nằm trong dải bị hệ thống dành riêng.
        Some(WSAEACCES) if holder.is_some() => ListenerErrorCode::PortInUse,
        Some(WSAEACCES) => ListenerErrorCode::AccessDenied,
        _ => ListenerErrorCode::Other,
    };
    ListenerError {
        code,
        message: err.to_string(),
        os_code,
        address: address.to_string(),
        port,
        holder: if code == ListenerErrorCode::PortInUse {
            holder
        } else {
            None
        },
    }
}

/// Bind socket lắng nghe với `SO_EXCLUSIVEADDRUSE` để tiến trình khác không thể
/// chen vào cùng cổng trên một địa chỉ cụ thể hơn.
pub(crate) fn bind(address: &str, port: u16) -> Result<(TcpListener, SocketAddr), ListenerError> {
    let ip: IpAddr = address.trim().parse().map_err(|_| ListenerError {
        code: ListenerErrorCode::InvalidAddress,
        message: format!("`{address}` is not a valid IP address"),
        os_code: None,
        address: address.to_string(),
        port,
        holder: None,
    })?;
    let target = SocketAddr::new(ip, port);
    let attempt = || -> std::io::Result<(TcpListener, SocketAddr)> {
        let listener = fyle_core::net::bind_exclusive(target, 512)?;
        let bound = listener.local_addr()?;
        Ok((listener, bound))
    };
    let mut result = attempt();
    // Cổng vừa được chính service nhả ra có thể chưa mở lại được ngay: Windows chỉ
    // giải phóng cổng sau khi vòng I/O xử lý xong việc đóng socket cũ. Thử lại trong
    // chốc lát thay vì báo "cổng đang bị chiếm" bởi chính mình.
    for _ in 0..20 {
        let own_socket_lingers = matches!(&result, Err(err)
            if matches!(err.raw_os_error(), Some(WSAEADDRINUSE | WSAEACCES))
                && netinfo::port_holder(port)
                    .is_some_and(|holder| holder.pid == std::process::id()));
        if !own_socket_lingers {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
        result = attempt();
    }
    result.map_err(|err| bind_error(address, port, &err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyle_core::hostkey;
    use fyle_core::server::Tuning;
    use fyle_core::uploads::MemoryStore;

    fn core() -> Arc<Core> {
        let (events, rx) = tokio::sync::mpsc::unbounded_channel();
        // Giữ đầu nhận sống suốt bài kiểm thử.
        std::mem::forget(rx);
        Core::new(
            hostkey::generate().unwrap(),
            Arc::new(MemoryStore),
            events,
            1,
            Tuning::default(),
        )
    }

    #[tokio::test]
    async fn start_stop_and_report_real_bound_address() {
        let listener = Listener::new(core());
        assert_eq!(listener.status().state, ListenerState::Stopped);

        let status = listener.start("127.0.0.1", 0).await.unwrap();
        assert_eq!(status.state, ListenerState::Running);
        let port = status.port.unwrap();
        assert_ne!(port, 0);
        assert_eq!(
            status.bound_address.as_deref(),
            Some(&*format!("127.0.0.1:{port}"))
        );
        assert_eq!(status.connect_hosts[0].address, "127.0.0.1");
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();

        // Bật lần nữa không đổi gì.
        assert_eq!(
            listener.start("127.0.0.1", 0).await.unwrap().port,
            Some(port)
        );

        listener.stop(StopMode::Immediate).await;
        assert_eq!(listener.status().state, ListenerState::Stopped);
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn occupied_port_is_reported_with_its_holder() {
        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = blocker.local_addr().unwrap().port();
        let listener = Listener::new(core());
        let error = listener.start("127.0.0.1", port).await.unwrap_err();
        assert_eq!(error.code, ListenerErrorCode::PortInUse, "{error:?}");
        assert_eq!(error.port, port);
        assert_eq!(
            error.holder.as_ref().map(|h| h.pid),
            Some(std::process::id())
        );

        let status = listener.status();
        assert_eq!(status.state, ListenerState::Failed);
        assert_eq!(status.error.unwrap().code, ListenerErrorCode::PortInUse);

        // Cổng được nhả thì bật lại thành công.
        drop(blocker);
        assert_eq!(
            listener.start("127.0.0.1", port).await.unwrap().state,
            ListenerState::Running
        );
        listener.stop(StopMode::Immediate).await;
    }

    #[tokio::test]
    async fn invalid_and_foreign_addresses_are_classified() {
        let listener = Listener::new(core());
        let error = listener.start("not-an-ip", 2222).await.unwrap_err();
        assert_eq!(error.code, ListenerErrorCode::InvalidAddress);
        // TEST-NET-3 không thuộc máy này.
        let error = listener.start("203.0.113.77", 0).await.unwrap_err();
        assert_eq!(
            error.code,
            ListenerErrorCode::AddressUnavailable,
            "{error:?}"
        );
        assert_eq!(listener.status().state, ListenerState::Failed);
        listener.stop(StopMode::Immediate).await;
        assert_eq!(listener.status().state, ListenerState::Stopped);
    }

    #[tokio::test]
    async fn rebind_keeps_the_old_socket_when_the_new_one_fails() {
        let listener = Listener::new(core());
        assert!(
            !listener.rebind("127.0.0.1", 0).await.unwrap(),
            "not running yet"
        );
        let first = listener.start("127.0.0.1", 0).await.unwrap().port.unwrap();

        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taken = blocker.local_addr().unwrap().port();
        let error = listener.rebind("127.0.0.1", taken).await.unwrap_err();
        assert_eq!(error.code, ListenerErrorCode::PortInUse);
        assert_eq!(listener.status().port, Some(first));
        tokio::net::TcpStream::connect(("127.0.0.1", first))
            .await
            .unwrap();

        drop(blocker);
        assert!(listener.rebind("127.0.0.1", taken).await.unwrap());
        assert_eq!(listener.status().port, Some(taken));
        tokio::net::TcpStream::connect(("127.0.0.1", taken))
            .await
            .unwrap();
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", first))
            .await
            .is_err());
        assert!(
            !listener.rebind("127.0.0.1", taken).await.unwrap(),
            "same address"
        );
        listener.stop(StopMode::Immediate).await;
    }

    #[tokio::test]
    async fn graceful_stop_with_no_sessions_finishes_by_itself() {
        let listener = Listener::new(core());
        let port = listener.start("127.0.0.1", 0).await.unwrap().port.unwrap();
        let mut updates = listener.subscribe();
        let summary = listener.stop(StopMode::Graceful).await;
        assert_eq!(summary, StopSummary::default());
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
        tokio::time::timeout(Duration::from_secs(5), async {
            while updates.borrow_and_update().state != ListenerState::Stopped {
                updates.changed().await.unwrap();
            }
        })
        .await
        .expect("drain must finish");
        // Sau khi dừng xong có thể bật lại.
        listener.start("127.0.0.1", 0).await.unwrap();
        listener.stop(StopMode::Immediate).await;
    }
}
