//! Cổng FTP/FTPS chạy cạnh listener SFTP.
//!
//! FTP dùng chung địa chỉ lắng nghe, tài khoản, giới hạn kết nối và sổ đăng ký phiên
//! với SFTP, nên việc ngắt phiên và hai kiểu dừng máy chủ do [`crate::listener`] lo
//! cho cả hai. Phần ở đây chỉ mở và đóng cổng FTP theo cấu hình:
//!
//! * FTP chỉ nhận kết nối khi máy chủ đang bật và FTP được bật trong cấu hình.
//! * Không mở được cổng FTP thì SFTP vẫn chạy; lỗi nằm trong [`FtpStatus`].
//! * Đổi cổng khi đang chạy: cổng mới được mở trước, thất bại thì cổng cũ vẫn phục vụ.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use fyle_core::ftp::{self, FtpConfig};
use fyle_core::server::{Core, Rejection};
use fyle_core::tlscert::TlsMaterial;
use fyle_shared::{
    FtpMode, FtpState, FtpStatus, ListenerError, ListenerErrorCode, Settings, TlsCertInfo,
};
use parking_lot::RwLock;
use tokio::net::TcpListener;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;

use crate::listener::bind;

struct Active {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    bound: SocketAddr,
    /// Cấu hình cho các kết nối mới; đổi được mà không cần mở lại cổng.
    config: Arc<RwLock<Arc<FtpConfig>>>,
}

/// Cổng nào của FTP: cổng thường (FTP và FTPS qua `AUTH TLS`) hay cổng FTPS ngầm định.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FtpPort {
    Explicit,
    Implicit,
}

pub struct FtpEndpoint {
    core: Arc<Core>,
    tls: RwLock<TlsMaterial>,
    active: Mutex<Option<Active>>,
    implicit: Mutex<Option<Active>>,
    status: watch::Sender<FtpStatus>,
}

fn certificate_info(tls: &TlsMaterial) -> TlsCertInfo {
    TlsCertInfo {
        fingerprint_sha256: tls.fingerprint_sha256.clone(),
        subject: tls.details.subject.clone(),
        issuer: tls.details.issuer.clone(),
        not_after_ms: tls.details.not_after_ms,
        self_signed: tls.details.self_signed,
    }
}

impl FtpEndpoint {
    pub fn new(core: Arc<Core>, tls: TlsMaterial, settings: &Settings) -> Arc<Self> {
        let (status, _) = watch::channel(FtpStatus {
            state: idle_state(settings.ftp_mode),
            mode: settings.ftp_mode,
            bound_address: None,
            port: None,
            error: None,
            certificate: certificate_info(&tls),
            implicit_port: None,
            implicit_error: None,
        });
        Arc::new(Self {
            core,
            tls: RwLock::new(tls),
            active: Mutex::new(None),
            implicit: Mutex::new(None),
            status,
        })
    }

    pub fn status(&self) -> FtpStatus {
        self.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<FtpStatus> {
        self.status.subscribe()
    }

    /// Đổi chứng chỉ TLS. Gọi [`Self::sync`] sau đó để các cổng đang mở dùng chứng chỉ mới
    /// cho kết nối kế tiếp; kết nối đang mở giữ chứng chỉ cũ tới khi đóng.
    pub fn set_tls(&self, tls: TlsMaterial) {
        let certificate = certificate_info(&tls);
        *self.tls.write() = tls;
        self.status.send_if_modified(|status| {
            let changed = status.certificate != certificate;
            status.certificate = certificate;
            changed
        });
    }

    fn publish(&self, next: FtpStatus) {
        self.status.send_if_modified(|status| {
            let changed = *status != next;
            *status = next;
            changed
        });
    }

    fn config_of(&self, settings: &Settings, port: FtpPort) -> Arc<FtpConfig> {
        let implicit = port == FtpPort::Implicit;
        Arc::new(FtpConfig {
            tls: Some(self.tls.read().clone()),
            // Cổng ngầm định luôn mã hóa nên không có gì để "không bắt buộc".
            require_tls: implicit || settings.ftp_mode == FtpMode::TlsRequired,
            passive_ports: Some((settings.ftp_passive_min, settings.ftp_passive_max)),
            implicit_tls: implicit,
        })
    }

    async fn halt(active: Active) {
        let _ = active.stop.send(true);
        let _ = active.task.await;
    }

    /// Đưa một cổng về đúng trạng thái: đóng nếu `wanted` là `None`, giữ nguyên và chỉ đổi cấu
    /// hình nếu đang ở đúng địa chỉ, nếu không thì mở cổng mới rồi mới đóng cổng cũ. Khi mở
    /// thất bại, cổng cũ (nếu có) vẫn phục vụ.
    async fn sync_port(
        &self,
        slot: &mut Option<Active>,
        address: &str,
        wanted: Option<u16>,
        config: Arc<FtpConfig>,
        label: &'static str,
    ) -> Result<Option<SocketAddr>, ListenerError> {
        let Some(port) = wanted else {
            if let Some(old) = slot.take() {
                tracing::info!(address = %old.bound, port = label, "đóng cổng");
                Self::halt(old).await;
            }
            return Ok(None);
        };
        let target: Option<SocketAddr> = address
            .trim()
            .parse::<IpAddr>()
            .ok()
            .map(|ip| SocketAddr::new(ip, port));
        if let Some(current) = slot.as_ref() {
            if target == Some(current.bound) {
                // Cùng địa chỉ: chỉ đổi cấu hình cho các kết nối mới.
                *current.config.write() = config;
                return Ok(Some(current.bound));
            }
        }
        match bind(address, port) {
            Ok((listener, bound)) => {
                let config = Arc::new(RwLock::new(config));
                let (stop, stop_rx) = watch::channel(false);
                let task = tokio::spawn(accept_loop(
                    self.core.clone(),
                    listener,
                    config.clone(),
                    stop_rx,
                ));
                let replaced = slot.replace(Active {
                    stop,
                    task,
                    bound,
                    config,
                });
                if let Some(old) = replaced {
                    tracing::info!(from = %old.bound, to = %bound, port = label, "cổng chuyển địa chỉ");
                    Self::halt(old).await;
                }
                tracing::info!(address = %bound, port = label, "cổng đang lắng nghe");
                Ok(Some(bound))
            }
            Err(error) => {
                tracing::error!(address = %address, number = port, port = label, code = ?error.code,
                    message = %error.message, "không mở được cổng");
                Err(error)
            }
        }
    }

    /// Đưa các cổng FTP về đúng trạng thái mà cấu hình và trạng thái máy chủ yêu cầu.
    ///
    /// `serving` cho biết máy chủ (listener SFTP) có đang nhận kết nối không. Khi lỗi xảy
    /// ra lúc một cổng đang chạy ở địa chỉ cũ, cổng cũ được giữ nguyên. Lỗi trả về nêu rõ
    /// cổng nào không mở được; cổng còn lại vẫn được xử lý.
    pub async fn sync(
        &self,
        settings: &Settings,
        serving: bool,
    ) -> Result<(), (FtpPort, ListenerError)> {
        let mut active = self.active.lock().await;
        let mut implicit = self.implicit.lock().await;
        let mode = settings.ftp_mode;
        let enabled = serving && mode.is_enabled();
        let address = settings.listen_address.as_str();

        let explicit = self
            .sync_port(
                &mut active,
                address,
                enabled.then_some(settings.ftp_port),
                self.config_of(settings, FtpPort::Explicit),
                "FTP",
            )
            .await;
        let implicit_wanted =
            (enabled && settings.ftps_implicit).then_some(settings.ftps_implicit_port);
        let implicit_result = self
            .sync_port(
                &mut implicit,
                address,
                implicit_wanted,
                self.config_of(settings, FtpPort::Implicit),
                "FTPS ngầm định",
            )
            .await;

        let bound = active.as_ref().map(|current| current.bound);
        let state = match (&explicit, bound) {
            _ if !enabled => idle_state(mode),
            (_, Some(_)) => FtpState::Running,
            (Err(_), None) => FtpState::Failed,
            (Ok(_), None) => idle_state(mode),
        };
        // Đọc xong mới ghi: giữ khóa đọc của kênh trạng thái trong lúc ghi sẽ tự khóa chết.
        let certificate = self.status.borrow().certificate.clone();
        self.publish(FtpStatus {
            state,
            mode,
            bound_address: bound.map(|address| address.to_string()),
            port: bound.map(|address| address.port()),
            // Lỗi chỉ được nêu khi không còn cổng nào phục vụ.
            error: explicit.as_ref().err().filter(|_| bound.is_none()).cloned(),
            certificate,
            implicit_port: implicit.as_ref().map(|current| current.bound.port()),
            implicit_error: implicit_result
                .as_ref()
                .err()
                .filter(|_| implicit.is_none())
                .cloned(),
        });
        match (explicit, implicit_result) {
            (Err(error), _) => Err((FtpPort::Explicit, error)),
            (_, Err(error)) => Err((FtpPort::Implicit, error)),
            _ => Ok(()),
        }
    }
}

/// Trạng thái khi cổng FTP không mở.
fn idle_state(mode: FtpMode) -> FtpState {
    if mode.is_enabled() {
        FtpState::Stopped
    } else {
        FtpState::Disabled
    }
}

async fn accept_loop(
    core: Arc<Core>,
    listener: TcpListener,
    config: Arc<RwLock<Arc<FtpConfig>>>,
    mut stop: watch::Receiver<bool>,
) {
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => match core.admit(peer) {
                    Ok(()) => {
                        let config = config.read().clone();
                        tokio::spawn(ftp::serve(core.clone(), stream, peer, config));
                    }
                    Err(rejection) => {
                        tracing::info!(client = %peer, reason = ?rejection, "từ chối kết nối FTP mới");
                        let message = match rejection {
                            Rejection::TooManyConnections => "Too many connections, try again later",
                            Rejection::AddressBlocked => {
                                "Too many failed logins from your address, try again later"
                            }
                            Rejection::Draining => "The server is shutting down",
                        };
                        tokio::spawn(async move { ftp::refuse(stream, message).await });
                    }
                },
                Err(err) => {
                    tracing::warn!(error = %err, "lỗi khi nhận kết nối FTP");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }
}

/// Cấu hình FTP có hợp lệ không; trả tên trường và lý do nếu không.
pub fn validate(settings: &Settings) -> Result<(), (&'static str, &'static str)> {
    if !settings.ftp_mode.is_enabled() {
        return Ok(());
    }
    if settings.ftp_port == 0 {
        return Err(("ftp_port", "The FTP port must be between 1 and 65535"));
    }
    if settings.ftp_port == settings.port {
        return Err(("ftp_port", "FTP and SFTP cannot share the same port"));
    }
    let (low, high) = (settings.ftp_passive_min, settings.ftp_passive_max);
    if low < 1024 || high < low {
        return Err((
            "ftp_passive_min",
            "The passive port range must start at 1024 or above and end after it starts",
        ));
    }
    if high - low + 1 < Settings::MIN_FTP_PASSIVE_PORTS {
        return Err((
            "ftp_passive_max",
            "The passive port range needs at least 10 ports",
        ));
    }
    let range = low..=high;
    if range.contains(&settings.ftp_port) || range.contains(&settings.port) {
        return Err((
            "ftp_passive_min",
            "The passive port range must not include the SFTP or FTP port",
        ));
    }
    if settings.ftps_implicit {
        let port = settings.ftps_implicit_port;
        if port == 0 {
            return Err((
                "ftps_implicit_port",
                "The implicit FTPS port must be between 1 and 65535",
            ));
        }
        if port == settings.port || port == settings.ftp_port {
            return Err((
                "ftps_implicit_port",
                "The implicit FTPS port must differ from the SFTP and FTP ports",
            ));
        }
        if range.contains(&port) {
            return Err((
                "ftps_implicit_port",
                "The implicit FTPS port must not be inside the passive port range",
            ));
        }
    }
    Ok(())
}

/// Lỗi mở cổng FTP dưới dạng mã mà giao diện hiển thị được.
pub fn error_code(port: FtpPort, error: &ListenerError) -> (&'static str, Option<&'static str>) {
    use fyle_shared::codes;
    let field = match port {
        FtpPort::Explicit => "ftp_port",
        FtpPort::Implicit => "ftps_implicit_port",
    };
    match error.code {
        ListenerErrorCode::PortInUse => (codes::PORT_IN_USE, Some(field)),
        ListenerErrorCode::AddressUnavailable | ListenerErrorCode::InvalidAddress => {
            (codes::ADDRESS_UNAVAILABLE, Some("listen_address"))
        }
        ListenerErrorCode::AccessDenied => (codes::BIND_DENIED, Some(field)),
        ListenerErrorCode::Other => (codes::LISTENER_FAILED, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyle_core::hostkey;
    use fyle_core::server::Tuning;
    use fyle_core::tlscert;
    use fyle_core::uploads::MemoryStore;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpStream;

    fn endpoint(settings: &Settings) -> Arc<FtpEndpoint> {
        let (events, rx) = tokio::sync::mpsc::unbounded_channel();
        // Giữ đầu nhận sống suốt bài kiểm thử.
        std::mem::forget(rx);
        let core = Core::new(
            hostkey::generate().unwrap(),
            Arc::new(MemoryStore),
            events,
            1,
            Tuning::default(),
        );
        let tls = tlscert::load(&tlscert::generate("test").unwrap()).unwrap();
        FtpEndpoint::new(core, tls, settings)
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    fn settings(mode: FtpMode, port: u16) -> Settings {
        Settings {
            listen_address: "127.0.0.1".into(),
            ftp_mode: mode,
            ftp_port: port,
            ..Settings::default()
        }
    }

    async fn greeting(port: u16) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut buffer = [0u8; 128];
        let read = stream.read(&mut buffer).await.unwrap();
        String::from_utf8_lossy(&buffer[..read]).into_owned()
    }

    #[tokio::test]
    async fn the_port_follows_the_configuration_and_the_server_state() {
        let port = free_port();
        let off = settings(FtpMode::Off, port);
        let on = settings(FtpMode::TlsOptional, port);
        let ftp = endpoint(&off);
        assert_eq!(ftp.status().state, FtpState::Disabled);
        assert_eq!(ftp.status().certificate.fingerprint_sha256.len(), 95);

        // Tắt trong cấu hình: không mở cổng dù máy chủ đang chạy.
        ftp.sync(&off, true).await.unwrap();
        assert_eq!(ftp.status().state, FtpState::Disabled);
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

        // Bật trong cấu hình nhưng máy chủ đang tắt.
        ftp.sync(&on, false).await.unwrap();
        assert_eq!(ftp.status().state, FtpState::Stopped);
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

        ftp.sync(&on, true).await.unwrap();
        let status = ftp.status();
        assert_eq!(
            (status.state, status.mode, status.port),
            (FtpState::Running, FtpMode::TlsOptional, Some(port))
        );
        assert_eq!(
            status.bound_address.as_deref(),
            Some(&*format!("127.0.0.1:{port}"))
        );
        assert!(greeting(port).await.starts_with("220 "));

        // Đổi chế độ không mở lại cổng; kết nối mới dùng cấu hình mới.
        let strict = settings(FtpMode::TlsRequired, port);
        ftp.sync(&strict, true).await.unwrap();
        assert_eq!(ftp.status().mode, FtpMode::TlsRequired);
        assert!(greeting(port).await.starts_with("220 "));

        ftp.sync(&strict, false).await.unwrap();
        assert_eq!(ftp.status().state, FtpState::Stopped);
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }

    #[tokio::test]
    async fn the_implicit_port_runs_beside_the_plain_one() {
        let port = free_port();
        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = blocker.local_addr().unwrap().port();
        let mut wanted = settings(FtpMode::TlsOptional, port);
        let ftp = endpoint(&wanted);

        // Cổng ngầm định bị chiếm: cổng thường vẫn chạy, lỗi được nêu riêng.
        wanted.ftps_implicit = true;
        wanted.ftps_implicit_port = busy;
        let (failed, error) = ftp.sync(&wanted, true).await.unwrap_err();
        assert_eq!(failed, FtpPort::Implicit);
        assert_eq!(
            error_code(failed, &error),
            (fyle_shared::codes::PORT_IN_USE, Some("ftps_implicit_port"))
        );
        let status = ftp.status();
        assert_eq!(
            (status.state, status.port, status.implicit_port),
            (FtpState::Running, Some(port), None)
        );
        assert_eq!(status.implicit_error.map(|error| error.port), Some(busy));

        // Cổng ngầm định trống: mở được; không có lời chào trước khi bắt tay TLS.
        let implicit = free_port();
        wanted.ftps_implicit_port = implicit;
        ftp.sync(&wanted, true).await.unwrap();
        let status = ftp.status();
        assert_eq!(
            (status.port, status.implicit_port, status.implicit_error),
            (Some(port), Some(implicit), None)
        );
        assert!(greeting(port).await.starts_with("220 "));
        let mut stream = TcpStream::connect(("127.0.0.1", implicit)).await.unwrap();
        let mut buffer = [0u8; 16];
        let quiet =
            tokio::time::timeout(Duration::from_millis(300), stream.read(&mut buffer)).await;
        assert!(
            quiet.is_err(),
            "the implicit port must wait for a TLS handshake"
        );

        // Tắt cổng ngầm định hoặc dừng máy chủ: cổng đóng lại.
        wanted.ftps_implicit = false;
        ftp.sync(&wanted, true).await.unwrap();
        assert_eq!(ftp.status().implicit_port, None);
        assert!(TcpStream::connect(("127.0.0.1", implicit)).await.is_err());
        assert!(greeting(port).await.starts_with("220 "));
    }

    #[tokio::test]
    async fn a_busy_port_fails_cleanly_and_keeps_the_old_port_serving() {
        let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let busy = blocker.local_addr().unwrap().port();
        let ftp = endpoint(&settings(FtpMode::TlsOptional, busy));

        // Chưa chạy mà cổng bị chiếm: trạng thái Failed kèm lý do.
        let (failed, error) = ftp
            .sync(&settings(FtpMode::TlsOptional, busy), true)
            .await
            .unwrap_err();
        assert_eq!(failed, FtpPort::Explicit);
        assert_eq!(error.code, ListenerErrorCode::PortInUse);
        assert_eq!(
            error_code(failed, &error),
            (fyle_shared::codes::PORT_IN_USE, Some("ftp_port"))
        );
        let status = ftp.status();
        assert_eq!(status.state, FtpState::Failed);
        assert_eq!(status.error.as_ref().map(|error| error.port), Some(busy));

        // Đang chạy ở cổng tốt, chuyển sang cổng bị chiếm: cổng cũ vẫn phục vụ.
        let good = free_port();
        ftp.sync(&settings(FtpMode::TlsOptional, good), true)
            .await
            .unwrap();
        assert!(ftp
            .sync(&settings(FtpMode::TlsOptional, busy), true)
            .await
            .is_err());
        let status = ftp.status();
        assert_eq!(
            (status.state, status.port, status.error),
            (FtpState::Running, Some(good), None)
        );
        assert!(greeting(good).await.starts_with("220 "));

        // Chuyển sang cổng trống khác: cổng cũ đóng lại.
        let next = free_port();
        ftp.sync(&settings(FtpMode::TlsOptional, next), true)
            .await
            .unwrap();
        assert_eq!(ftp.status().port, Some(next));
        assert!(TcpStream::connect(("127.0.0.1", good)).await.is_err());
        assert!(greeting(next).await.starts_with("220 "));
    }

    #[test]
    fn ftp_settings_are_validated_only_when_ftp_is_enabled() {
        let base = Settings::default();
        assert!(
            validate(&Settings {
                ftp_port: 0,
                ..base.clone()
            })
            .is_ok(),
            "FTP is off"
        );
        let on = Settings {
            ftp_mode: FtpMode::TlsRequired,
            ..base
        };
        assert!(validate(&on).is_ok());
        let field = |settings: Settings| validate(&settings).unwrap_err().0;
        assert_eq!(
            field(Settings {
                ftp_port: 0,
                ..on.clone()
            }),
            "ftp_port"
        );
        assert_eq!(
            field(Settings {
                ftp_port: on.port,
                ..on.clone()
            }),
            "ftp_port"
        );
        assert_eq!(
            field(Settings {
                ftp_passive_min: 80,
                ..on.clone()
            }),
            "ftp_passive_min"
        );
        assert_eq!(
            field(Settings {
                ftp_passive_min: 50_010,
                ftp_passive_max: 50_000,
                ..on.clone()
            }),
            "ftp_passive_min"
        );
        assert_eq!(
            field(Settings {
                ftp_passive_min: 50_000,
                ftp_passive_max: 50_004,
                ..on.clone()
            }),
            "ftp_passive_max"
        );
        assert_eq!(
            field(Settings {
                ftp_port: 50_050,
                ..on.clone()
            }),
            "ftp_passive_min"
        );
        assert_eq!(field(Settings { port: 50_050, ..on }), "ftp_passive_min");
    }
}
