//! Kiểm thử đầu-cuối của máy chủ FTP/FTPS qua kết nối TCP và TLS thật trên loopback,
//! bằng một máy khách FTP tối giản viết ngay trong tệp này. Mỗi bài dựng một máy
//! chủ riêng với thư mục tạm riêng.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fyle_core::accounts::Account;
use fyle_core::auth::hash_password;
use fyle_core::ftp::{self, FtpConfig};
use fyle_core::hostkey;
use fyle_core::registry::{CoreEvent, EndReason, LoginFailure, TransferRecord};
use fyle_core::server::{Core, Tuning};
use fyle_core::tlscert::{self, TlsMaterial};
use fyle_core::uploads::MemoryStore;
use fyle_core::vpath::is_staging_name;
use fyle_shared::{Access, Direction, Protocol, TransferStatus};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::ring::default_provider;
use tokio_rustls::rustls::crypto::{
    verify_tls12_signature, verify_tls13_signature, CryptoProvider,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};
use tokio_rustls::TlsConnector;

const PASSWORD: &str = "mật-khẩu-kiểm-thử-1";
const VN_NAME: &str = "Báo cáo quý 3 – bản cuối.txt";

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Chấp nhận mọi chứng chỉ (máy chủ dùng chứng chỉ tự ký) nhưng ghi lại chứng chỉ
/// đã nhận để bài kiểm thử đối chiếu fingerprint.
#[derive(Debug)]
struct RecordingVerifier {
    provider: Arc<CryptoProvider>,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl ServerCertVerifier for RecordingVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        self.seen.lock().unwrap().push(end_entity.as_ref().to_vec());
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct Server {
    core: Arc<Core>,
    addr: SocketAddr,
    /// Cổng FTPS ngầm định: TLS ngay từ đầu, bắt buộc mã hóa.
    implicit_addr: SocketAddr,
    events: UnboundedReceiver<CoreEvent>,
    roots: HashMap<&'static str, PathBuf>,
    tls: TlsMaterial,
    seen_certs: Arc<Mutex<Vec<Vec<u8>>>>,
    connector: TlsConnector,
    _tmp: tempfile::TempDir,
}

impl Server {
    async fn start(require_tls: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = fyle_core::winfs::canonical_root_path(tmp.path()).unwrap();
        let (events_tx, events) = tokio::sync::mpsc::unbounded_channel();
        let core = Core::new(
            hostkey::generate().unwrap(),
            Arc::new(MemoryStore),
            events_tx,
            1,
            Tuning {
                login_max_failures: 0,
                ..Tuning::default()
            },
        );
        let hash = hash_password(PASSWORD).unwrap();
        let mut roots = HashMap::new();
        let specs = [
            ("rw", Access::ReadWrite, true),
            ("rw2", Access::ReadWrite, true),
            ("ro", Access::ReadOnly, true),
            ("off", Access::ReadWrite, false),
        ];
        for (index, (name, access, enabled)) in specs.into_iter().enumerate() {
            // `rw2` dùng chung thư mục với `rw` để kiểm tra hai tài khoản cùng một đích.
            let dir = base.join(if name == "rw2" { "rw" } else { name });
            std::fs::create_dir_all(&dir).unwrap();
            roots.insert(name, dir.clone());
            core.accounts.upsert(Account {
                id: index as i64 + 1,
                username: name.to_string(),
                password_hash: hash.clone(),
                enabled,
                root: dir,
                access,
                key_fingerprints: Vec::new(),
                limits: Default::default(),
                mounts: Vec::new(),
            });
        }
        let tls = tlscert::load(&tlscert::generate("ftp-test").unwrap()).unwrap();
        let config = Arc::new(FtpConfig {
            tls: Some(tls.clone()),
            require_tls,
            passive_ports: None,
            implicit_tls: false,
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept_core = core.clone();
        tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                match accept_core.admit(peer) {
                    Ok(()) => {
                        tokio::spawn(ftp::serve(
                            accept_core.clone(),
                            stream,
                            peer,
                            config.clone(),
                        ));
                    }
                    Err(_) => ftp::refuse(stream, "Too many connections").await,
                }
            }
        });

        let implicit_config = Arc::new(FtpConfig {
            tls: Some(tls.clone()),
            require_tls: true,
            passive_ports: None,
            implicit_tls: true,
        });
        let implicit_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let implicit_addr = implicit_listener.local_addr().unwrap();
        let implicit_core = core.clone();
        tokio::spawn(async move {
            while let Ok((stream, peer)) = implicit_listener.accept().await {
                if implicit_core.admit(peer).is_ok() {
                    let config = implicit_config.clone();
                    tokio::spawn(ftp::serve(implicit_core.clone(), stream, peer, config));
                }
            }
        });

        let provider = Arc::new(default_provider());
        let seen_certs = Arc::new(Mutex::new(Vec::new()));
        let client = ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(RecordingVerifier {
                provider,
                seen: seen_certs.clone(),
            }))
            .with_no_client_auth();
        Self {
            core,
            addr,
            implicit_addr,
            events,
            roots,
            tls,
            seen_certs,
            connector: TlsConnector::from(Arc::new(client)),
            _tmp: tmp,
        }
    }

    /// Kết nối và đọc lời chào 220.
    async fn connect(&self) -> Ftp {
        let stream = TcpStream::connect(self.addr).await.unwrap();
        let mut ftp = Ftp {
            control: Box::new(stream),
            inbox: Vec::new(),
            connector: self.connector.clone(),
            protect: false,
        };
        let (code, text) = ftp.reply().await;
        assert_eq!(code, 220, "{text}");
        ftp
    }

    async fn login(&self, user: &str) -> Ftp {
        let mut ftp = self.connect().await;
        assert_eq!(ftp.cmd(&format!("USER {user}")).await.0, 331);
        let (code, text) = ftp.cmd(&format!("PASS {PASSWORD}")).await;
        assert_eq!(code, 230, "{text}");
        ftp
    }

    /// Kết nối, nâng cấp lên TLS, bật mã hóa kết nối dữ liệu rồi đăng nhập.
    async fn login_tls(&self, user: &str) -> Ftp {
        let mut ftp = self.connect().await;
        ftp.auth_tls().await;
        assert_eq!(ftp.cmd("PBSZ 0").await.0, 200);
        assert_eq!(ftp.cmd("PROT P").await.0, 200);
        ftp.protect = true;
        assert_eq!(ftp.cmd(&format!("USER {user}")).await.0, 331);
        assert_eq!(ftp.cmd(&format!("PASS {PASSWORD}")).await.0, 230);
        ftp
    }

    /// Đợi tới khi một lượt truyền kết thúc và trả bản ghi của nó.
    async fn finished(&mut self) -> TransferRecord {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(CoreEvent::TransferFinished(record)) = self.events.recv().await {
                    return record;
                }
            }
        })
        .await
        .expect("a transfer must finish")
    }

    fn drain_events(&mut self) -> Vec<CoreEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }

    fn disk(&self, user: &str, relative: &str) -> PathBuf {
        self.roots[user].join(relative)
    }

    /// Tên các tệp tạm tải dở đang nằm trong một thư mục trên đĩa.
    fn staging_files(&self, user: &str) -> Vec<String> {
        std::fs::read_dir(&self.roots[user])
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| is_staging_name(name))
            .collect()
    }
}

/// Máy khách FTP tối giản.
struct Ftp {
    control: Box<dyn Io>,
    inbox: Vec<u8>,
    connector: TlsConnector,
    /// Kết nối dữ liệu được bọc TLS (sau PROT P).
    protect: bool,
}

impl Ftp {
    async fn line(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.inbox.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.inbox.drain(..=end).collect();
                return Some(String::from_utf8_lossy(&line).trim_end().to_string());
            }
            let mut chunk = [0u8; 4096];
            let read = tokio::time::timeout(Duration::from_secs(20), self.control.read(&mut chunk))
                .await
                .expect("the server must answer")
                .unwrap_or(0);
            if read == 0 {
                return None;
            }
            self.inbox.extend_from_slice(&chunk[..read]);
        }
    }

    /// Đọc một trả lời đầy đủ (kể cả nhiều dòng). Mã 0 nghĩa là kết nối đã đóng.
    async fn reply(&mut self) -> (u16, String) {
        let Some(first) = self.line().await else {
            return (0, String::new());
        };
        let code: u16 = first
            .get(..3)
            .and_then(|code| code.parse().ok())
            .unwrap_or(0);
        let mut text = first.clone();
        if first.as_bytes().get(3) == Some(&b'-') {
            let end = format!("{code} ");
            loop {
                let line = self.line().await.expect("multi-line reply must end");
                text.push('\n');
                text.push_str(&line);
                if line.starts_with(&end) {
                    break;
                }
            }
        }
        (code, text)
    }

    async fn send(&mut self, line: &str) {
        self.control
            .write_all(format!("{line}\r\n").as_bytes())
            .await
            .unwrap();
        self.control.flush().await.unwrap();
    }

    async fn cmd(&mut self, line: &str) -> (u16, String) {
        self.send(line).await;
        self.reply().await
    }

    async fn auth_tls(&mut self) {
        let (code, text) = self.cmd("AUTH TLS").await;
        assert_eq!(code, 234, "{text}");
        let plain = std::mem::replace(&mut self.control, Box::new(tokio::io::empty()));
        let name = ServerName::try_from("localhost").unwrap();
        let stream = self.connector.connect(name, plain).await.unwrap();
        self.control = Box::new(stream);
    }

    /// Xin cổng thụ động bằng EPSV và mở kết nối TCP tới đó.
    async fn passive(&mut self) -> TcpStream {
        let (code, text) = self.cmd("EPSV").await;
        assert_eq!(code, 229, "{text}");
        let port: u16 = text
            .split("|||")
            .nth(1)
            .and_then(|rest| rest.split('|').next())
            .and_then(|port| port.parse().ok())
            .expect("EPSV port");
        TcpStream::connect(("127.0.0.1", port)).await.unwrap()
    }

    /// Bọc TLS cho kết nối dữ liệu nếu đang ở chế độ PROT P.
    async fn wrap(&self, stream: TcpStream) -> Box<dyn Io> {
        if self.protect {
            let name = ServerName::try_from("localhost").unwrap();
            Box::new(self.connector.connect(name, stream).await.unwrap())
        } else {
            Box::new(stream)
        }
    }

    /// Chạy một lệnh trả dữ liệu (LIST, NLST, MLSD, RETR). Trả mã đầu, dữ liệu và mã cuối.
    async fn download(&mut self, command: &str) -> (u16, Vec<u8>, u16) {
        let tcp = self.passive().await;
        let (first, text) = self.cmd(command).await;
        if first != 150 {
            return (first, text.into_bytes(), 0);
        }
        let mut data = self.wrap(tcp).await;
        let mut received = Vec::new();
        data.read_to_end(&mut received).await.unwrap();
        let _ = data.shutdown().await;
        drop(data);
        let (last, _) = self.reply().await;
        (first, received, last)
    }

    async fn lines(&mut self, command: &str) -> Vec<String> {
        let (first, data, last) = self.download(command).await;
        assert_eq!(
            (first, last),
            (150, 226),
            "{command}: {}",
            String::from_utf8_lossy(&data)
        );
        String::from_utf8(data)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Chạy STOR hoặc APPE với toàn bộ `content`. Trả mã đầu và mã cuối.
    async fn upload(&mut self, command: &str, content: &[u8]) -> (u16, u16, String) {
        let tcp = self.passive().await;
        let (first, text) = self.cmd(command).await;
        if first != 150 {
            return (first, 0, text);
        }
        let mut data = self.wrap(tcp).await;
        data.write_all(content).await.unwrap();
        data.shutdown().await.unwrap();
        // Đợi máy chủ đóng phía của nó (với TLS là close_notify đáp lại).
        let mut rest = Vec::new();
        let _ = data.read_to_end(&mut rest).await;
        drop(data);
        let (last, text) = self.reply().await;
        (first, last, text)
    }

    /// Bắt đầu một lượt tải lên và gửi `content` nhưng chưa đóng kết nối dữ liệu.
    async fn begin_upload(&mut self, command: &str, content: &[u8]) -> Box<dyn Io> {
        let tcp = self.passive().await;
        let (first, text) = self.cmd(command).await;
        assert_eq!(first, 150, "{text}");
        let mut data = self.wrap(tcp).await;
        data.write_all(content).await.unwrap();
        data.flush().await.unwrap();
        data
    }
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn random_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|_| rand::random::<u8>()).collect()
}

/// Đợi tới khi điều kiện đúng (trạng thái phía máy chủ cập nhật không đồng bộ).
async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn login_rules_and_commands_before_login() {
    let mut server = Server::start(false).await;
    let mut ftp = server.connect().await;

    // Trước khi đăng nhập chỉ có các lệnh thương lượng được trả lời.
    assert_eq!(ftp.cmd("PWD").await.0, 530);
    assert_eq!(ftp.cmd("LIST").await.0, 530);
    assert_eq!(ftp.cmd("SYST").await.0, 215);
    let (code, features) = ftp.cmd("FEAT").await;
    assert_eq!(code, 211);
    for feature in [
        "AUTH TLS",
        "EPSV",
        "MLST type*;size*;modify*;perm*;",
        "REST STREAM",
        "UTF8",
        "MFMT",
        "PROT",
    ] {
        assert!(
            features.contains(feature),
            "{feature} missing in {features}"
        );
    }
    assert_eq!(ftp.cmd("OPTS UTF8 ON").await.0, 200);
    assert_eq!(ftp.cmd("PASS x").await.0, 503, "PASS needs USER first");

    // Sai mật khẩu, tài khoản không tồn tại và tài khoản bị tắt đều trả cùng một câu
    // và mất cùng một khoảng thời gian.
    for user in ["rw", "khong-co", "off"] {
        assert_eq!(ftp.cmd(&format!("USER {user}")).await.0, 331);
        let started = Instant::now();
        let password = if user == "off" {
            PASSWORD
        } else {
            "sai-mat-khau"
        };
        let (code, text) = ftp.cmd(&format!("PASS {password}")).await;
        assert_eq!(
            (code, text.as_str()),
            (530, "530 Login incorrect"),
            "{user}"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(700),
            "{user}: {:?}",
            started.elapsed()
        );
    }
    let failures: Vec<LoginFailure> = server
        .drain_events()
        .into_iter()
        .filter_map(|event| match event {
            CoreEvent::LoginFailed { failure, .. } => Some(failure),
            _ => None,
        })
        .collect();
    assert_eq!(
        failures,
        [
            LoginFailure::WrongPassword,
            LoginFailure::UnknownUser,
            LoginFailure::AccountDisabled
        ]
    );

    assert_eq!(ftp.cmd("USER rw").await.0, 331);
    assert_eq!(ftp.cmd(&format!("PASS {PASSWORD}")).await.0, 230);
    assert_eq!(
        ftp.cmd("USER ro").await.0,
        503,
        "no re-login on the same connection"
    );
    assert_eq!(
        ftp.cmd("PWD").await,
        (257, "257 \"/\" is the current directory".to_string())
    );
    let live = server.core.registry.snapshot(0);
    assert_eq!(live.sessions.len(), 1);
    assert_eq!(live.sessions[0].protocol, Protocol::Ftp);
    assert_eq!(live.sessions[0].username.as_deref(), Some("rw"));

    assert_eq!(ftp.cmd("SITE CHMOD 777 x").await.0, 502);
    assert_eq!(ftp.cmd("QUIT").await.0, 221);
    eventually("session closed", || {
        server.core.registry.session_count() == 0
    })
    .await;

    // Quá số lần thử trên một kết nối thì bị ngắt.
    let mut brute = server.connect().await;
    for attempt in 1..=6 {
        assert_eq!(brute.cmd("USER rw").await.0, 331);
        let (code, _) = brute.cmd("PASS sai").await;
        assert_eq!(
            code,
            if attempt < 6 { 530 } else { 421 },
            "attempt {attempt}"
        );
    }
    assert_eq!(brute.reply().await.0, 0, "connection must be closed");
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_list_and_download_with_vietnamese_names() {
    let mut server = Server::start(false).await;
    let mut ftp = server.login("rw").await;
    let content = random_bytes(700_000);

    assert_eq!(
        ftp.cmd("MKD Thư mục – kế toán").await,
        (257, "257 \"/Thư mục – kế toán\" created".to_string())
    );
    assert_eq!(
        ftp.cmd("MKD Thư mục – kế toán").await.0,
        550,
        "already exists"
    );
    assert_eq!(ftp.cmd("CWD Thư mục – kế toán").await.0, 250);
    assert_eq!(
        ftp.cmd("PWD").await.1,
        "257 \"/Thư mục – kế toán\" is the current directory"
    );
    assert_eq!(ftp.cmd("TYPE I").await.0, 200);

    // Lệnh gửi trước trong lúc truyền được trả lời sau khi truyền xong, đúng thứ tự.
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd(&format!("STOR {VN_NAME}")).await.0, 150);
    ftp.send("NOOP").await;
    let mut data = ftp.wrap(tcp).await;
    data.write_all(&content).await.unwrap();
    // Trong lúc đang tải lên, tên đích chưa xuất hiện trên đĩa.
    let on_disk = server.disk("rw", "Thư mục – kế toán").join(VN_NAME);
    eventually("upload in progress", || {
        server.core.registry.transfer_count() == 1
    })
    .await;
    assert!(
        !on_disk.exists(),
        "the target name must not exist before the upload completes"
    );
    data.shutdown().await.unwrap();
    drop(data);
    assert_eq!(ftp.reply().await.0, 226);
    assert_eq!(ftp.reply().await, (200, "200 OK".to_string()));

    let record = server.finished().await;
    assert_eq!(record.protocol, Protocol::Ftp);
    assert_eq!(record.direction, Direction::Upload);
    assert_eq!(record.status, TransferStatus::Completed);
    assert_eq!(record.path, format!("/Thư mục – kế toán/{VN_NAME}"));
    assert_eq!(
        (record.bytes, record.start_offset, record.total_bytes),
        (700_000, 0, None)
    );
    assert_eq!(sha256(&std::fs::read(&on_disk).unwrap()), sha256(&content));

    assert_eq!(
        ftp.cmd(&format!("SIZE {VN_NAME}")).await,
        (213, "213 700000".to_string())
    );
    assert_eq!(ftp.cmd("MFMT 20231114221320 ").await.0, 501);
    let (code, text) = ftp.cmd(&format!("MFMT 20231114221320 {VN_NAME}")).await;
    assert_eq!(code, 213, "{text}");
    assert_eq!(
        ftp.cmd(&format!("MDTM {VN_NAME}")).await.1,
        "213 20231114221320"
    );

    let unix = ftp.lines("LIST").await;
    assert_eq!(unix.len(), 1, "{unix:?}");
    assert_eq!(
        unix[0],
        format!("-rw-r--r-- 1 rw fyle       700000 Nov 14  2023 {VN_NAME}")
    );
    assert_eq!(
        ftp.lines("LIST -la").await,
        unix,
        "ls-style options are ignored"
    );
    assert_eq!(
        ftp.lines(&format!("LIST {VN_NAME}")).await,
        unix,
        "listing a single file"
    );
    assert_eq!(ftp.lines("NLST").await, [VN_NAME]);
    assert_eq!(
        ftp.lines("MLSD").await,
        [format!(
            "type=file;size=700000;modify=20231114221320;perm=adfrw; {VN_NAME}"
        )]
    );
    let (code, facts) = ftp.cmd("MLST /Thư mục – kế toán").await;
    assert_eq!(code, 250);
    assert!(
        facts.contains(" type=dir;modify=") && facts.contains(";perm=cdeflmp; /Thư mục – kế toán"),
        "{facts}"
    );
    assert_eq!(
        ftp.download(&format!("MLSD {VN_NAME}")).await.0,
        501,
        "MLSD needs a directory"
    );

    let (first, received, last) = ftp.download(&format!("RETR {VN_NAME}")).await;
    assert_eq!((first, last), (150, 226));
    assert_eq!(sha256(&received), sha256(&content));
    let record = server.finished().await;
    assert_eq!(record.direction, Direction::Download);
    assert_eq!(record.status, TransferStatus::Completed);
    assert_eq!((record.bytes, record.total_bytes), (700_000, Some(700_000)));

    // Tải xuống từ giữa tệp bằng REST.
    assert_eq!(ftp.cmd("REST 600000").await.0, 350);
    let (_, tail, last) = ftp.download(&format!("RETR {VN_NAME}")).await;
    assert_eq!(last, 226);
    assert_eq!(tail, &content[600_000..]);
    let record = server.finished().await;
    assert_eq!((record.start_offset, record.bytes), (600_000, 100_000));
    // REST chỉ áp dụng cho một lượt truyền.
    let (_, whole, _) = ftp.download(&format!("RETR {VN_NAME}")).await;
    assert_eq!(whole.len(), 700_000);

    // Thư mục nhiều mục được gửi theo nhiều lô.
    assert_eq!(ftp.cmd("CWD /").await.0, 250);
    assert_eq!(ftp.cmd("MKD nhiều").await.0, 257);
    for index in 0..300 {
        std::fs::write(
            server
                .disk("rw", "nhiều")
                .join(format!("tệp-{index:03}.txt")),
            b"x",
        )
        .unwrap();
    }
    let mut names = ftp.lines("NLST nhiều").await;
    names.sort();
    assert_eq!(names.len(), 300);
    assert_eq!(
        (names[0].as_str(), names[299].as_str()),
        ("tệp-000.txt", "tệp-299.txt")
    );

    assert_eq!(ftp.cmd("CDUP").await.0, 250);
    assert_eq!(ftp.cmd("PWD").await.1, "257 \"/\" is the current directory");
    assert_eq!(
        ftp.download("RETR khong-co.bin").await.0,
        550,
        "a missing file"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_accounts_and_escape_attempts_are_refused() {
    let server = Server::start(false).await;
    std::fs::write(server.disk("ro", "tồn kho.txt"), b"so lieu").unwrap();
    std::fs::write(server.disk("rw", "bí mật.txt"), b"cua rw").unwrap();
    let mut ro = server.login("ro").await;

    let (first, data, last) = ro.download("RETR tồn kho.txt").await;
    assert_eq!(
        (first, data.as_slice(), last),
        (150, b"so lieu".as_slice(), 226)
    );
    assert_eq!(
        ro.lines("MLSD").await,
        [format!(
            "type=file;size=7;modify={};perm=r; tồn kho.txt",
            ro.cmd("MDTM tồn kho.txt")
                .await
                .1
                .trim_start_matches("213 ")
        )]
    );
    for command in [
        "STOR mới.txt",
        "APPE tồn kho.txt",
        "MKD thư-mục",
        "DELE tồn kho.txt",
        "RMD x",
        "RNFR tồn kho.txt",
        "MFMT 20231114221320 tồn kho.txt",
    ] {
        let (code, text) = ro.cmd(command).await;
        assert_eq!(
            (code, text.as_str()),
            (550, "550 This account has read-only access"),
            "{command}"
        );
    }
    assert_eq!(
        std::fs::read(server.disk("ro", "tồn kho.txt")).unwrap(),
        b"so lieu"
    );

    // Không ra được ngoài thư mục gốc của tài khoản.
    assert_eq!(ro.cmd("CWD ..").await.0, 250);
    assert_eq!(ro.cmd("CWD ../../..").await.0, 250);
    assert_eq!(ro.cmd("PWD").await.1, "257 \"/\" is the current directory");
    let root = server.roots["rw"].display().to_string();
    for path in [
        "../rw/bí mật.txt".to_string(),
        "/../rw/bí mật.txt".to_string(),
        "..\\rw\\bí mật.txt".to_string(),
        format!("{root}\\bí mật.txt"),
        format!("//?/{root}/bí mật.txt"),
        "tồn kho.txt::$DATA".to_string(),
        "tồn kho.txt:luồng".to_string(),
        "CON".to_string(),
    ] {
        let (code, text) = ro.cmd(&format!("SIZE {path}")).await;
        assert!(code == 550 || code == 553, "{path}: {code} {text}");
        let (first, body, _) = ro.download(&format!("RETR {path}")).await;
        assert!(
            first == 550 || first == 553,
            "{path}: {first} {}",
            String::from_utf8_lossy(&body)
        );
    }

    // Junction trỏ ra ngoài thư mục gốc không được phục vụ và không hiện trong danh sách.
    let link = server.disk("ro", "lối-tắt");
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&server.roots["rw"])
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    assert_eq!(ro.lines("NLST").await, ["tồn kho.txt"]);
    assert_eq!(ro.cmd("CWD lối-tắt").await.0, 550);
    assert_eq!(ro.download("RETR lối-tắt/bí mật.txt").await.0, 550);
    assert_eq!(ro.download("LIST lối-tắt").await.0, 550);

    // Tệp tạm nội bộ của máy chủ không đọc được và không đặt tên trùng được.
    let staging = fyle_core::vpath::staging_name("00000000000000ab");
    std::fs::write(server.disk("rw", &staging), b"noi bo").unwrap();
    let mut rw = server.login("rw").await;
    assert_eq!(rw.cmd(&format!("SIZE {staging}")).await.0, 550);
    assert_eq!(rw.download(&format!("RETR {staging}")).await.0, 550);
    assert_eq!(rw.upload(&format!("STOR {staging}"), b"x").await.0, 553);
    assert_eq!(rw.cmd(&format!("MKD {staging}")).await.0, 553);
    assert_eq!(rw.lines("NLST").await, ["bí mật.txt"]);
    assert_eq!(
        rw.upload("STOR a:b.txt", b"x").await.0,
        553,
        "invalid Windows name"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_uploads_are_kept_and_resumed() {
    let mut server = Server::start(false).await;
    let content = random_bytes(900_000);
    let on_disk = server.disk("rw", "lớn.bin");

    // Máy khách thoát giữa chừng: kết nối điều khiển đóng trước khi tải lên xong.
    let mut ftp = server.login("rw").await;
    let data = ftp.begin_upload("STOR lớn.bin", &content[..300_000]).await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|t| t.bytes == 300_000)
    })
    .await;
    drop(ftp);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(data);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("connection_lost"));
    assert_eq!(record.bytes, 300_000);
    assert!(
        !on_disk.exists(),
        "an interrupted upload must not be published"
    );
    assert_eq!(server.staging_files("rw").len(), 1);
    assert_eq!(server.core.uploads.waiting_count(), 1);

    // Chủ của bản tải dở thấy nó dưới tên đích; tài khoản khác thì không.
    let mut ftp = server.login("rw").await;
    assert_eq!(ftp.cmd("SIZE lớn.bin").await.1, "213 300000");
    assert_eq!(ftp.lines("NLST").await, ["lớn.bin"]);
    let mut other = server.login("rw2").await;
    assert_eq!(other.cmd("SIZE lớn.bin").await.0, 550);
    assert!(other.lines("NLST").await.is_empty());

    // Không thể tiếp tục từ vị trí máy chủ chưa có dữ liệu.
    assert_eq!(ftp.cmd("REST 400000").await.0, 350);
    let (first, _, text) = ftp.upload("STOR lớn.bin", b"x").await;
    assert_eq!(first, 554, "{text}");
    assert_eq!(
        ftp.cmd("SIZE lớn.bin").await.1,
        "213 300000",
        "the partial upload is untouched"
    );

    // Tiếp tục bằng REST + STOR: chỉ gửi phần còn thiếu.
    assert_eq!(ftp.cmd("REST 300000").await.0, 350);
    let (first, last, text) = ftp.upload("STOR lớn.bin", &content[300_000..]).await;
    assert_eq!((first, last), (150, 226), "{text}");
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Completed);
    assert_eq!((record.start_offset, record.bytes), (300_000, 600_000));
    assert_eq!(sha256(&std::fs::read(&on_disk).unwrap()), sha256(&content));
    assert!(server.staging_files("rw").is_empty());
    assert_eq!(server.core.uploads.waiting_count(), 0);
    assert_eq!(other.cmd("SIZE lớn.bin").await.1, "213 900000");

    // Tiếp tục bằng APPE sau một lần ABOR.
    let data = ftp.begin_upload("STOR nối.bin", &content[..100_000]).await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|t| t.bytes == 100_000)
    })
    .await;
    ftp.send("ABOR").await;
    assert_eq!(ftp.reply().await.0, 426);
    assert_eq!(ftp.reply().await.0, 226);
    drop(data);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("aborted"));
    assert!(!server.disk("rw", "nối.bin").exists());
    assert_eq!(ftp.cmd("SIZE nối.bin").await.1, "213 100000");
    let (first, last, text) = ftp.upload("APPE nối.bin", &content[100_000..250_000]).await;
    assert_eq!((first, last), (150, 226), "{text}");
    assert_eq!(server.finished().await.start_offset, 100_000);
    assert_eq!(
        std::fs::read(server.disk("rw", "nối.bin")).unwrap(),
        &content[..250_000]
    );

    // APPE trên tệp đã công bố ghi nối tại chỗ.
    let (_, last, _) = ftp.upload("APPE nối.bin", &content[250_000..300_000]).await;
    assert_eq!(last, 226);
    assert_eq!(
        std::fs::read(server.disk("rw", "nối.bin")).unwrap(),
        &content[..300_000]
    );

    // STOR không kèm REST bỏ phần dở cũ và tải lại từ đầu.
    let data = ftp.begin_upload("STOR lại.bin", &content[..50_000]).await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|t| t.bytes == 50_000)
    })
    .await;
    ftp.send("ABOR").await;
    assert_eq!(ftp.reply().await.0, 426);
    assert_eq!(ftp.reply().await.0, 226);
    drop(data);
    server.finished().await;
    let (_, last, _) = ftp.upload("STOR lại.bin", b"noi dung moi").await;
    assert_eq!(last, 226);
    assert_eq!(
        std::fs::read(server.disk("rw", "lại.bin")).unwrap(),
        b"noi dung moi"
    );
    assert!(server.staging_files("rw").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_target_survives_until_the_upload_completes() {
    let mut server = Server::start(false).await;
    let on_disk = server.disk("rw", "báo cáo.txt");
    std::fs::write(&on_disk, b"ban cu").unwrap();
    let mut writer = server.login("rw").await;
    let mut reader = server.login("rw2").await;

    let mut data = writer.begin_upload("STOR báo cáo.txt", b"ban moi, ").await;
    eventually("upload started", || {
        server.core.registry.transfer_count() == 1
    })
    .await;

    // Phiên thứ hai không ghi được cùng đích, nhưng vẫn đọc được bản cũ nguyên vẹn.
    let (first, _, text) = reader.upload("STOR báo cáo.txt", b"chen ngang").await;
    assert_eq!(first, 450, "{text}");
    assert_eq!(reader.cmd("DELE báo cáo.txt").await.0, 450);
    assert_eq!(reader.cmd("RNFR báo cáo.txt").await.0, 350);
    assert_eq!(reader.cmd("RNTO khác.txt").await.0, 450);
    let (_, old, last) = reader.download("RETR báo cáo.txt").await;
    assert_eq!((old.as_slice(), last), (b"ban cu".as_slice(), 226));
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"ban cu");

    data.write_all("dài hơn bản cũ".as_bytes()).await.unwrap();
    data.shutdown().await.unwrap();
    drop(data);
    assert_eq!(writer.reply().await.0, 226);
    assert_eq!(
        std::fs::read(&on_disk).unwrap(),
        "ban moi, dài hơn bản cũ".as_bytes()
    );
    assert!(server.staging_files("rw").is_empty());
    let statuses: Vec<TransferStatus> = [server.finished().await, server.finished().await]
        .iter()
        .map(|record| record.status)
        .collect();
    assert_eq!(
        statuses,
        [TransferStatus::Completed, TransferStatus::Completed]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_delete_and_directory_semantics() {
    let server = Server::start(false).await;
    let mut ftp = server.login("rw").await;
    std::fs::write(server.disk("rw", "a.txt"), b"a").unwrap();
    std::fs::write(server.disk("rw", "b.txt"), b"b").unwrap();

    assert_eq!(ftp.cmd("RNTO c.txt").await.0, 503, "RNTO needs RNFR");
    assert_eq!(ftp.cmd("RNFR khong-co.txt").await.0, 550);
    assert_eq!(ftp.cmd("RNFR a.txt").await.0, 350);
    assert_eq!(ftp.cmd("NOOP").await.0, 200);
    assert_eq!(
        ftp.cmd("RNTO c.txt").await.0,
        503,
        "RNTO must directly follow RNFR"
    );

    // Như máy chủ FTP trên Unix: đổi tên đè lên tệp đã có.
    assert_eq!(ftp.cmd("RNFR a.txt").await.0, 350);
    assert_eq!(ftp.cmd("RNTO b.txt").await.0, 250);
    assert!(!server.disk("rw", "a.txt").exists());
    assert_eq!(std::fs::read(server.disk("rw", "b.txt")).unwrap(), b"a");

    assert_eq!(ftp.cmd("MKD thư mục").await.0, 257);
    assert_eq!(ftp.cmd("RNFR b.txt").await.0, 350);
    assert_eq!(ftp.cmd("RNTO thư mục/đã chuyển.txt").await.0, 250);
    assert_eq!(
        ftp.cmd("RMD thư mục").await.0,
        550,
        "directory is not empty"
    );
    assert_eq!(ftp.cmd("DELE thư mục").await.0, 550, "DELE is for files");
    assert_eq!(ftp.cmd("DELE thư mục/đã chuyển.txt").await.0, 250);
    assert_eq!(ftp.cmd("DELE thư mục/đã chuyển.txt").await.0, 550);
    assert_eq!(ftp.cmd("RMD thư mục").await.0, 250);
    assert_eq!(ftp.cmd("RMD /").await.0, 550);
    assert_eq!(ftp.cmd("RNFR /").await.0, 350);
    assert_eq!(
        ftp.cmd("RNTO /x").await.0,
        550,
        "the root cannot be renamed"
    );
    assert!(ftp.lines("NLST").await.is_empty());

    // Tên tệp chứa dấu nháy kép không hợp lệ trên Windows; trả lời không bị chèn dòng.
    assert_eq!(ftp.cmd("MKD a\"b").await.0, 553);
    assert_eq!(ftp.cmd("TYPE A").await.0, 200);
    assert_eq!(ftp.cmd("TYPE E").await.0, 504);
    assert_eq!(ftp.cmd("MODE S").await.0, 200);
    assert_eq!(ftp.cmd("MODE B").await.0, 504);
    assert_eq!(ftp.cmd("STRU F").await.0, 200);
    assert_eq!(ftp.cmd("ALLO 100").await.0, 202);
    assert_eq!(ftp.cmd("ABOR").await.0, 226);
    assert_eq!(ftp.cmd("STAT").await.0, 211);
    assert_eq!(ftp.cmd("").await.0, 500);
    assert_eq!(ftp.cmd("RETR").await.0, 501);
    assert_eq!(
        ftp.cmd("LIST").await.0,
        425,
        "no data connection was set up"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_tls_is_enforced_when_required() {
    let mut server = Server::start(true).await;
    let content = random_bytes(400_000);

    // Chưa có TLS thì không được đăng nhập.
    let mut plain = server.connect().await;
    let (code, text) = plain.cmd("USER rw").await;
    assert_eq!(code, 530, "{text}");
    assert!(text.contains("AUTH TLS"), "{text}");
    assert_eq!(plain.cmd("PBSZ 0").await.0, 503);
    assert_eq!(plain.cmd("PROT P").await.0, 503);
    assert_eq!(plain.cmd("AUTH SSL").await.0, 504);

    let mut ftp = server.connect().await;
    ftp.auth_tls().await;
    let seen = server.seen_certs.lock().unwrap().clone();
    let fingerprint = Sha256::digest(&seen[0])
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(":");
    assert_eq!(
        fingerprint, server.tls.fingerprint_sha256,
        "the server presents the stored certificate"
    );
    assert_eq!(ftp.cmd("AUTH TLS").await.0, 503, "TLS is already active");
    assert_eq!(ftp.cmd("USER rw").await.0, 331);
    assert_eq!(ftp.cmd(&format!("PASS {PASSWORD}")).await.0, 230);
    eventually("session is FTPS", || {
        server
            .core
            .registry
            .snapshot(0)
            .sessions
            .iter()
            .any(|s| s.protocol == Protocol::Ftps && s.username.is_some())
    })
    .await;

    // Kết nối dữ liệu không mã hóa bị từ chối.
    assert_eq!(ftp.cmd("PROT C").await.0, 534);
    assert_eq!(ftp.cmd("PROT X").await.0, 536);
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("LIST").await.0, 521);
    drop(tcp);
    assert_eq!(ftp.cmd("PBSZ 0").await.0, 200);
    assert_eq!(ftp.cmd("PROT P").await.0, 200);
    ftp.protect = true;

    let (first, last, text) = ftp.upload(&format!("STOR {VN_NAME}"), &content).await;
    assert_eq!((first, last), (150, 226), "{text}");
    let record = server.finished().await;
    assert_eq!(
        (record.protocol, record.status, record.bytes),
        (Protocol::Ftps, TransferStatus::Completed, 400_000)
    );
    assert_eq!(
        sha256(&std::fs::read(server.disk("rw", VN_NAME)).unwrap()),
        sha256(&content)
    );
    assert_eq!(ftp.lines("NLST").await, [VN_NAME]);
    let (_, received, last) = ftp.download(&format!("RETR {VN_NAME}")).await;
    assert_eq!(last, 226);
    assert_eq!(sha256(&received), sha256(&content));
    assert_eq!(server.finished().await.protocol, Protocol::Ftps);

    // Nhiều máy khách đóng kết nối dữ liệu TLS mà không gửi close_notify. Khi kết nối điều
    // khiển còn sống (máy khách đang chờ trả lời), lượt tải lên vẫn hoàn tất như với FTP thường.
    let data = ftp
        .begin_upload("STOR không-close-notify.bin", &content[..100_000])
        .await;
    drop(data);
    assert_eq!(ftp.reply().await.0, 226);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.bytes),
        (TransferStatus::Completed, 100_000)
    );
    assert_eq!(
        std::fs::read(server.disk("rw", "không-close-notify.bin")).unwrap(),
        &content[..100_000]
    );

    // curl với Schannel đôi khi để lại một bản ghi không giải mã được ngay trước khi đóng.
    // Bản ghi dữ liệu hợp lệ đến cùng lượt với bản ghi hỏng đó không được mất.
    let name = ServerName::try_from("localhost").unwrap();
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("STOR bản-ghi-cuối-hỏng.bin").await.0, 150);
    let mut tls = server.connector.connect(name.clone(), tcp).await.unwrap();
    tls.write_all(&content[..150_000]).await.unwrap();
    tls.flush().await.unwrap();
    let (mut raw, _) = tls.into_inner();
    // Một cảnh báo close_notify không mã hóa: không hợp lệ sau khi đã bắt tay xong.
    raw.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x01, 0x00])
        .await
        .unwrap();
    // Máy khách đóng hẳn socket: cảnh báo TLS mà máy chủ gửi lại có thể bị trả bằng RST.
    drop(raw);
    assert_eq!(ftp.reply().await.0, 226);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.bytes),
        (TransferStatus::Completed, 150_000)
    );
    assert_eq!(
        sha256(&std::fs::read(server.disk("rw", "bản-ghi-cuối-hỏng.bin")).unwrap()),
        sha256(&content[..150_000])
    );

    // Bản ghi hỏng mà máy khách chưa đóng chiều gửi thì không phải là kết thúc: tệp chưa trọn vẹn.
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("STOR hỏng-giữa-chừng.bin").await.0, 150);
    let mut tls = server.connector.connect(name, tcp).await.unwrap();
    tls.write_all(&content[..50_000]).await.unwrap();
    tls.flush().await.unwrap();
    let (mut raw, _) = tls.into_inner();
    raw.write_all(&[0x15, 0x03, 0x03, 0x00, 0x02, 0x01, 0x00])
        .await
        .unwrap();
    assert_eq!(ftp.reply().await.0, 426);
    drop(raw);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("connection_lost"));
    assert!(!server.disk("rw", "hỏng-giữa-chừng.bin").exists());
    assert_eq!(ftp.cmd("SIZE hỏng-giữa-chừng.bin").await.1, "213 50000");

    // Máy khách thoát giữa chừng: cả kết nối dữ liệu lẫn kết nối điều khiển cùng đóng.
    let mut dying = server.login_tls("rw").await;
    let data = dying
        .begin_upload("STOR đứt.bin", &content[..100_000])
        .await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|t| t.bytes == 100_000)
    })
    .await;
    drop(dying);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(data);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("connection_lost"));
    assert!(!server.disk("rw", "đứt.bin").exists());
    assert_eq!(ftp.cmd("SIZE đứt.bin").await.1, "213 100000");

    // Lệnh gửi kèm sau AUTH TLS (trước khi bắt tay) không được thực thi.
    let mut injected = TcpStream::connect(server.addr).await.unwrap();
    let mut buffer = [0u8; 256];
    let read = injected.read(&mut buffer).await.unwrap();
    assert!(buffer[..read].starts_with(b"220"));
    injected
        .write_all(b"AUTH TLS\r\nUSER rw\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), injected.read_to_end(&mut answer)).await;
    let answer = String::from_utf8_lossy(&answer);
    assert!(answer.starts_with("234"), "{answer}");
    assert_eq!(
        answer.lines().count(),
        1,
        "the injected USER must not be answered: {answer}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_is_optional_when_not_required() {
    let mut server = Server::start(false).await;
    let content = random_bytes(50_000);

    // FTPS với kết nối dữ liệu được bảo vệ.
    let mut secure = server.login_tls("rw").await;
    let (_, last, text) = secure.upload("STOR an-toàn.bin", &content).await;
    assert_eq!(last, 226, "{text}");
    assert_eq!(server.finished().await.protocol, Protocol::Ftps);

    // Kết nối điều khiển có TLS nhưng dữ liệu để trần (PROT C) vẫn được phép và được ghi là FTP.
    assert_eq!(secure.cmd("PROT C").await.0, 200);
    secure.protect = false;
    let (_, received, last) = secure.download("RETR an-toàn.bin").await;
    assert_eq!((last, sha256(&received)), (226, sha256(&content)));
    assert_eq!(server.finished().await.protocol, Protocol::Ftp);

    // FTP hoàn toàn không mã hóa.
    let mut plain = server.login("rw").await;
    let (_, received, last) = plain.download("RETR an-toàn.bin").await;
    assert_eq!((last, received.len()), (226, 50_000));
    let protocols: Vec<Protocol> = server
        .core
        .registry
        .snapshot(0)
        .sessions
        .iter()
        .map(|s| s.protocol)
        .collect();
    assert_eq!(protocols, [Protocol::Ftps, Protocol::Ftp]);
}

#[tokio::test(flavor = "multi_thread")]
async fn active_mode_only_connects_back_to_the_client() {
    let server = Server::start(false).await;
    std::fs::write(server.disk("rw", "a.txt"), b"noi dung").unwrap();
    let mut ftp = server.login("rw").await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_eq!(
        ftp.cmd(&format!("PORT 127,0,0,1,{},{}", port >> 8, port & 0xff))
            .await
            .0,
        200
    );
    assert_eq!(ftp.cmd("RETR a.txt").await.0, 150);
    let (mut data, from) = listener.accept().await.unwrap();
    assert!(from.ip().is_loopback());
    let mut received = Vec::new();
    data.read_to_end(&mut received).await.unwrap();
    drop(data);
    assert_eq!(received, b"noi dung");
    assert_eq!(ftp.reply().await.0, 226);

    assert_eq!(ftp.cmd(&format!("EPRT |1|127.0.0.1|{port}|")).await.0, 200);
    assert_eq!(ftp.cmd("NLST").await.0, 150);
    let (mut data, _) = listener.accept().await.unwrap();
    let mut names = String::new();
    data.read_to_string(&mut names).await.unwrap();
    assert_eq!(names, "a.txt\r\n");
    assert_eq!(ftp.reply().await.0, 226);

    // Không kết nối tới máy khác hay cổng hệ thống (FTP bounce).
    for argument in [
        "PORT 10,0,0,5,200,10",
        "PORT 127,0,0,1,0,22",
        "EPRT |1|192.168.50.50|50000|",
        "EPRT |2|::1|50000|",
        "PORT 1,2,3",
    ] {
        assert_eq!(ftp.cmd(argument).await.0, 501, "{argument}");
    }
    assert_eq!(
        ftp.cmd("LIST").await.0,
        425,
        "a refused PORT leaves no data endpoint"
    );

    // PASV trả địa chỉ của chính kết nối điều khiển.
    let (code, text) = ftp.cmd("PASV").await;
    assert_eq!(code, 227);
    assert!(text.contains("(127,0,0,1,"), "{text}");
    assert_eq!(ftp.cmd("EPSV 2").await.0, 522);
    assert_eq!(ftp.cmd("EPSV ALL").await.0, 200);
    assert_eq!(ftp.cmd("PASV").await.0, 501);
    assert_eq!(
        ftp.cmd(&format!("PORT 127,0,0,1,{},{}", port >> 8, port & 0xff))
            .await
            .0,
        501
    );
    assert_eq!(ftp.lines("NLST").await, ["a.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn administrator_actions_apply_to_open_sessions() {
    let mut server = Server::start(false).await;
    let content = random_bytes(6_000_000);
    std::fs::write(server.disk("rw", "lớn.bin"), &content).unwrap();
    let hash = server.core.accounts.get(1).unwrap().password_hash.clone();
    let root = server.roots["rw"].clone();
    let account = move |access, enabled| Account {
        id: 1,
        username: "rw".to_string(),
        password_hash: hash.clone(),
        enabled,
        root: root.clone(),
        access,
        key_fingerprints: Vec::new(),
        limits: Default::default(),
        mounts: Vec::new(),
    };

    // Hạ quyền xuống Chỉ đọc khi đang tải lên: lượt tải dừng, tệp không được công bố.
    let mut ftp = server.login("rw").await;
    let mut data = ftp
        .begin_upload("STOR đang-tải.bin", &content[..200_000])
        .await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|t| t.bytes == 200_000)
    })
    .await;
    server.core.accounts.upsert(account(Access::ReadOnly, true));
    data.write_all(&content[200_000..400_000]).await.unwrap();
    data.flush().await.unwrap();
    let (code, text) = ftp.reply().await;
    assert_eq!(code, 550, "{text}");
    assert!(text.contains("permission_revoked"), "{text}");
    drop(data);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Failed);
    assert_eq!(record.reason_code.as_deref(), Some("permission_revoked"));
    assert!(!server.disk("rw", "đang-tải.bin").exists());
    assert_eq!(
        ftp.cmd("MKD x").await.0,
        550,
        "the session is read-only from now on"
    );
    server
        .core
        .accounts
        .upsert(account(Access::ReadWrite, true));

    // Đang đợi các phiên hoàn tất: không bắt đầu lượt truyền mới.
    server.core.set_draining(true);
    assert_eq!(ftp.download("RETR lớn.bin").await.0, 450);
    assert_eq!(ftp.upload("STOR mới.bin", b"x").await.0, 450);
    server.core.set_draining(false);

    // Vô hiệu hóa tài khoản khi đang tải xuống: phiên bị ngắt với lý do rõ ràng.
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("RETR lớn.bin").await.0, 150);
    eventually("download started", || {
        server.core.registry.transfer_count() == 1
    })
    .await;
    server
        .core
        .accounts
        .upsert(account(Access::ReadWrite, false));
    assert_eq!(
        server
            .core
            .disconnect_account(1, EndReason::AccountDisabled),
        1
    );
    let (code, text) = ftp.reply().await;
    assert_eq!(
        (code, text.as_str()),
        (421, "421 This account has been disabled")
    );
    assert_eq!(ftp.reply().await.0, 0, "the control connection is closed");
    drop(tcp);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("account_disabled"));
    eventually("session closed", || {
        server.core.registry.session_count() == 0
    })
    .await;
    let closed = server.drain_events().into_iter().any(|event| {
        matches!(
            event,
            CoreEvent::SessionClosed {
                reason: Some(EndReason::AccountDisabled),
                ..
            }
        )
    });
    assert!(
        closed,
        "the session must be closed with the administrator's reason"
    );

    // Tài khoản đã tắt thì phiên mới không đăng nhập được.
    let mut again = server.connect().await;
    assert_eq!(again.cmd("USER rw").await.0, 331);
    assert_eq!(again.cmd(&format!("PASS {PASSWORD}")).await.0, 530);

    // Phiên rảnh quá lâu bị ngắt.
    let mut idle = server.login("ro").await;
    server.core.set_tuning(Tuning {
        idle_timeout: Duration::from_millis(50),
        login_max_failures: 0,
        ..Tuning::default()
    });
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(server.core.reap_idle() >= 1);
    assert_eq!(
        idle.reply().await,
        (
            421,
            "421 Disconnected after being idle for too long".to_string()
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_can_be_aborted_and_connection_limits_apply() {
    let mut server = Server::start(false).await;
    std::fs::write(server.disk("rw", "lớn.bin"), random_bytes(8_000_000)).unwrap();
    let mut ftp = server.login("rw").await;

    // Máy khách không đọc dữ liệu rồi gửi ABOR.
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("RETR lớn.bin").await.0, 150);
    eventually("download started", || {
        server.core.registry.transfer_count() == 1
    })
    .await;
    ftp.send("ABOR").await;
    assert_eq!(ftp.reply().await.0, 426);
    assert_eq!(ftp.reply().await.0, 226);
    drop(tcp);
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Interrupted);
    assert_eq!(record.reason_code.as_deref(), Some("aborted"));
    assert!(record.bytes < 8_000_000);
    assert_eq!(
        ftp.cmd("NOOP").await.0,
        200,
        "the session survives an abort"
    );

    // Máy khách đóng kết nối dữ liệu giữa chừng.
    let mut tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("RETR lớn.bin").await.0, 150);
    let mut some = [0u8; 1000];
    tcp.read_exact(&mut some).await.unwrap();
    drop(tcp);
    assert_eq!(ftp.reply().await.0, 426);
    assert_eq!(
        server.finished().await.reason_code.as_deref(),
        Some("connection_lost")
    );

    // Quá số kết nối tối đa: kết nối mới nhận 421 thay cho lời chào.
    server.core.set_tuning(Tuning {
        max_connections: 1,
        login_max_failures: 0,
        ..Tuning::default()
    });
    let mut refused = TcpStream::connect(server.addr).await.unwrap();
    let mut answer = String::new();
    refused.read_to_string(&mut answer).await.unwrap();
    assert_eq!(answer, "421 Too many connections\r\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn account_limits_apply_to_logins_and_transfers() {
    use fyle_core::limits::{parse_ip_list, Limits};
    use fyle_core::registry::now_ms;

    let mut server = Server::start(false).await;
    let core = server.core.clone();
    let set_limits = move |limits: Limits| {
        let mut account = (*core.accounts.get(1).unwrap()).clone();
        account.limits = limits;
        core.accounts.upsert(account);
    };
    let login_failures = |server: &mut Server| -> Vec<LoginFailure> {
        server
            .drain_events()
            .into_iter()
            .filter_map(|event| match event {
                CoreEvent::LoginFailed { failure, .. } => Some(failure),
                _ => None,
            })
            .collect()
    };

    // ----- Địa chỉ được phép -----
    set_limits(Limits {
        allowed_ips: parse_ip_list("10.0.0.0/8").unwrap(),
        ..Limits::default()
    });
    let mut refused = server.connect().await;
    assert_eq!(refused.cmd("USER rw").await.0, 331);
    // Mật khẩu đúng nhưng địa chỉ không được phép: cùng một câu từ chối như khi sai mật khẩu.
    assert_eq!(
        refused.cmd(&format!("PASS {PASSWORD}")).await.1,
        "530 Login incorrect"
    );
    assert_eq!(
        login_failures(&mut server),
        [LoginFailure::AddressNotAllowed]
    );
    set_limits(Limits {
        allowed_ips: parse_ip_list("10.0.0.0/8, 127.0.0.0/8").unwrap(),
        ..Limits::default()
    });
    let mut ftp = server.login("rw").await;
    assert_eq!(ftp.cmd("NOOP").await.0, 200);
    // Danh sách đổi khi phiên đang mở: phiên từ địa chỉ không còn được phép bị ngắt.
    set_limits(Limits {
        allowed_ips: parse_ip_list("10.0.0.0/8").unwrap(),
        ..Limits::default()
    });
    assert_eq!(server.core.reap_idle(), 1);
    let (code, text) = ftp.reply().await;
    assert_eq!(code, 421, "{text}");
    assert!(text.contains("Account settings changed"), "{text}");

    // ----- Hạn dùng -----
    set_limits(Limits {
        expires_at_ms: Some(now_ms() + 400),
        ..Limits::default()
    });
    let mut ftp = server.login("rw").await;
    assert_eq!(ftp.cmd("CWD /").await.0, 250);
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Tới hạn: thao tác của phiên đang mở bị từ chối, rồi phiên bị ngắt với lý do rõ ràng.
    assert_eq!(ftp.cmd("CWD /").await.0, 530);
    assert_eq!(
        ftp.reply().await,
        (421, "421 This account has expired".to_string())
    );
    let mut late = server.connect().await;
    assert_eq!(late.cmd("USER rw").await.0, 331);
    assert_eq!(
        late.cmd(&format!("PASS {PASSWORD}")).await.1,
        "530 Login incorrect"
    );
    assert_eq!(login_failures(&mut server), [LoginFailure::AccountExpired]);

    // ----- Giới hạn tốc độ -----
    let content = random_bytes(300_000);
    std::fs::write(server.disk("rw", "chậm.bin"), &content).unwrap();
    set_limits(Limits {
        max_download_bps: Some(100_000),
        max_upload_bps: Some(100_000),
        ..Limits::default()
    });
    let mut ftp = server.login("rw").await;
    let started = Instant::now();
    let (_, received, last) = ftp.download("RETR chậm.bin").await;
    let took = started.elapsed();
    assert_eq!((last, sha256(&received)), (226, sha256(&content)));
    // 300 KB ở 100 KB/giây: phần đầu đi ngay, hai phần sau mỗi phần đợi một giây.
    assert!(
        took >= Duration::from_millis(1800) && took < Duration::from_secs(8),
        "download took {took:?}"
    );
    let started = Instant::now();
    let (_, last, text) = ftp.upload("STOR chậm-lên.bin", &content).await;
    let took = started.elapsed();
    assert_eq!(last, 226, "{text}");
    assert!(
        took >= Duration::from_millis(1800) && took < Duration::from_secs(8),
        "upload took {took:?}"
    );
    assert_eq!(
        sha256(&std::fs::read(server.disk("rw", "chậm-lên.bin")).unwrap()),
        sha256(&content)
    );
    // Bỏ giới hạn: có hiệu lực ngay với phiên đang mở.
    set_limits(Limits::default());
    let started = Instant::now();
    let (_, received, _) = ftp.download("RETR chậm.bin").await;
    assert_eq!(received.len(), 300_000);
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    server.drain_events();

    // ----- Hạn mức dung lượng: thư mục đang có 600 000 byte -----
    set_limits(Limits {
        quota_bytes: Some(700_000),
        ..Limits::default()
    });
    // Vừa khít hạn mức thì được.
    let (_, last, text) = ftp.upload("STOR vừa.bin", &content[..100_000]).await;
    assert_eq!(last, 226, "{text}");
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    // Đã chạm hạn mức: lượt tải lên mới bị từ chối ngay khi mở tệp, kể cả ghi đè tệp cũ.
    let (first, _, text) = ftp.upload("STOR thêm.bin", b"x").await;
    assert_eq!(first, 552, "{text}");
    assert!(text.contains("storage quota"), "{text}");
    assert_eq!(ftp.upload("STOR vừa.bin", b"y").await.0, 552);
    assert_eq!(ftp.upload("APPE vừa.bin", b"y").await.0, 552);
    // Đọc, liệt kê và xóa vẫn được; xóa bớt thì tải lên lại được.
    assert_eq!(ftp.lines("NLST").await.len(), 3);
    assert_eq!(ftp.cmd("DELE chậm-lên.bin").await.0, 250);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, last, text) = ftp
        .upload("STOR sau-khi-xóa.bin", &content[..200_000])
        .await;
    assert_eq!(last, 226, "{text}");
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    // Còn trống 100 000 byte: tệp 250 000 byte bị dừng giữa chừng và không được công bố.
    let tcp = ftp.passive().await;
    assert_eq!(ftp.cmd("STOR quá-lớn.bin").await.0, 150);
    let mut data = ftp.wrap(tcp).await;
    // Máy chủ ngừng đọc khi chạm hạn mức nên các lệnh ghi còn lại có thể báo lỗi kết nối.
    let _ = data.write_all(&content[..250_000]).await;
    let _ = data.shutdown().await;
    drop(data);
    let (code, text) = ftp.reply().await;
    assert_eq!(code, 552, "{text}");
    assert!(text.contains("quota_exceeded"), "{text}");
    let record = server.finished().await;
    assert_eq!(record.status, TransferStatus::Failed);
    assert_eq!(record.reason_code.as_deref(), Some("quota_exceeded"));
    assert!(record.bytes <= 100_000, "{}", record.bytes);
    assert!(!server.disk("rw", "quá-lớn.bin").exists());
    // Tài khoản khác dùng chung thư mục nhưng không có hạn mức thì không bị chặn.
    let mut other = server.login("rw2").await;
    let (_, last, text) = other.upload("STOR của-rw2.bin", &content).await;
    assert_eq!(last, 226, "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn extra_folders_appear_under_the_root_with_their_own_access() {
    use fyle_core::accounts::Mount;

    let mut server = Server::start(false).await;
    let root = server.roots["rw"].clone();
    let base = root.parent().unwrap().to_path_buf();
    let (archive, inbox) = (base.join("lưu trữ"), base.join("hộp thư"));
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(archive.join("năm 2024.txt"), b"du lieu cu").unwrap();
    std::fs::write(root.join("ở gốc.txt"), b"goc").unwrap();
    // Một thư mục thật trùng tên với thư mục bổ sung bị che đi.
    std::fs::create_dir_all(root.join("lưu trữ")).unwrap();
    let mut account = (*server.core.accounts.get(1).unwrap()).clone();
    account.mounts = vec![
        Mount {
            name: "Lưu trữ".to_string(),
            root: archive.clone(),
            access: Access::ReadOnly,
        },
        Mount {
            name: "Hộp thư".to_string(),
            root: inbox.clone(),
            access: Access::ReadWrite,
        },
    ];
    server.core.accounts.upsert(account);
    let mut ftp = server.login("rw").await;

    // Thư mục gốc gồm nội dung thư mục chính và hai thư mục bổ sung.
    let mut names = ftp.lines("NLST").await;
    names.sort();
    assert_eq!(names, ["Hộp thư", "Lưu trữ", "ở gốc.txt"]);
    let facts = ftp.lines("MLSD").await;
    let fact_of = |name: &str| {
        facts
            .iter()
            .find(|line| line.ends_with(&format!("; {name}")))
            .unwrap_or_else(|| panic!("{name} is missing from {facts:?}"))
            .to_ascii_lowercase()
    };
    assert!(fact_of("Lưu trữ").contains("type=dir") && fact_of("Hộp thư").contains("type=dir"));
    // Quyền hiển thị theo từng thư mục: chỉ thư mục đọc/ghi mới cho tạo tệp (c).
    let perm = |line: String| {
        line.split(';')
            .find(|fact| fact.starts_with("perm="))
            .unwrap()
            .to_string()
    };
    assert!(!perm(fact_of("Lưu trữ")).contains('c'), "{facts:?}");
    assert!(perm(fact_of("Hộp thư")).contains('c'), "{facts:?}");

    // Vào thư mục bổ sung bằng tên không phân biệt hoa thường; nội dung là của thư mục được gắn.
    assert_eq!(ftp.cmd("CWD /lưu TRỮ").await.0, 250);
    assert_eq!(ftp.lines("NLST").await, ["năm 2024.txt"]);
    assert_eq!(ftp.cmd("SIZE năm 2024.txt").await.1, "213 10");

    // Thư mục chỉ đọc: tải xuống được, mọi thay đổi bị từ chối.
    let (_, data, last) = ftp.download("RETR năm 2024.txt").await;
    assert_eq!((last, data.as_slice()), (226, b"du lieu cu".as_slice()));
    let record = server.finished().await;
    assert_eq!(
        record.real_path,
        archive.join("năm 2024.txt").display().to_string()
    );
    let (first, _, text) = ftp.upload("STOR mới.txt", b"x").await;
    assert_eq!(first, 550, "{text}");
    assert!(text.contains("read-only access"), "{text}");
    assert_eq!(ftp.cmd("DELE năm 2024.txt").await.0, 550);
    assert_eq!(ftp.cmd("MKD thư mục con").await.0, 550);
    assert!(archive.join("năm 2024.txt").exists() && !archive.join("mới.txt").exists());

    // Thư mục đọc/ghi: tệp nằm trong thư mục Windows của thư mục bổ sung.
    assert_eq!(ftp.cmd("CWD /Hộp thư").await.0, 250);
    let content = random_bytes(90_000);
    let (_, last, text) = ftp.upload("STOR báo cáo.bin", &content).await;
    assert_eq!(last, 226, "{text}");
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.path.as_str()),
        (TransferStatus::Completed, "/Hộp thư/báo cáo.bin")
    );
    assert_eq!(
        record.real_path,
        inbox.join("báo cáo.bin").display().to_string()
    );
    assert_eq!(
        sha256(&std::fs::read(inbox.join("báo cáo.bin")).unwrap()),
        sha256(&content)
    );
    assert!(!root.join("Hộp thư").exists());

    // Bản tải dở trong thư mục bổ sung được giữ lại và tiếp tục được bằng APPE.
    let data = ftp.begin_upload("STOR lớn.bin", &content[..40_000]).await;
    eventually("partial data written", || {
        server
            .core
            .registry
            .snapshot(0)
            .transfers
            .first()
            .is_some_and(|transfer| transfer.bytes == 40_000)
    })
    .await;
    drop(ftp);
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(data);
    assert_eq!(server.finished().await.status, TransferStatus::Interrupted);
    assert!(!inbox.join("lớn.bin").exists());
    let mut ftp = server.login("rw").await;
    assert_eq!(ftp.cmd("SIZE /Hộp thư/lớn.bin").await.1, "213 40000");
    let (_, last, text) = ftp
        .upload("APPE /Hộp thư/lớn.bin", &content[40_000..])
        .await;
    assert_eq!(last, 226, "{text}");
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    assert_eq!(
        sha256(&std::fs::read(inbox.join("lớn.bin")).unwrap()),
        sha256(&content)
    );

    // Chính thư mục bổ sung không xóa, đổi tên hay ghi đè được; không tạo được thư mục trùng tên.
    assert_eq!(ftp.cmd("RMD /Hộp thư").await.0, 550);
    assert_eq!(ftp.cmd("DELE /Hộp thư").await.0, 550);
    assert_eq!(ftp.cmd("MKD /hộp thư").await.0, 550);
    assert_eq!(ftp.cmd("RNFR /Hộp thư").await.0, 350);
    assert_eq!(ftp.cmd("RNTO /Khác").await.0, 550);
    assert_eq!(ftp.cmd("RNFR /ở gốc.txt").await.0, 350);
    assert_eq!(ftp.cmd("RNTO /Hộp thư").await.0, 550);
    assert!(inbox.is_dir() && root.join("ở gốc.txt").exists());

    // Đổi tên trong cùng một thư mục thì được; chuyển giữa hai thư mục thì không.
    assert_eq!(ftp.cmd("RNFR /Hộp thư/báo cáo.bin").await.0, 350);
    assert_eq!(ftp.cmd("RNTO /Hộp thư/đã nhận.bin").await.0, 250);
    assert_eq!(ftp.cmd("RNFR /Hộp thư/đã nhận.bin").await.0, 350);
    let (code, text) = ftp.cmd("RNTO /đã nhận.bin").await;
    assert_eq!(code, 553, "{text}");
    assert!(text.contains("shared folder"), "{text}");
    assert!(inbox.join("đã nhận.bin").exists() && !root.join("đã nhận.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn implicit_ftps_starts_tls_before_the_greeting() {
    let mut server = Server::start(false).await;
    // TLS ngay từ đầu: lời chào 220 chỉ đến sau khi bắt tay xong, không có AUTH TLS.
    let tcp = TcpStream::connect(server.implicit_addr).await.unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let tls = server.connector.connect(name, tcp).await.unwrap();
    let mut ftp = Ftp {
        control: Box::new(tls),
        inbox: Vec::new(),
        connector: server.connector.clone(),
        protect: true,
    };
    assert_eq!(ftp.reply().await.0, 220);
    assert_eq!(ftp.cmd("AUTH TLS").await.0, 503);
    assert_eq!(ftp.cmd("USER rw").await.0, 331);
    assert_eq!(ftp.cmd(&format!("PASS {PASSWORD}")).await.0, 230);
    let sessions = server.core.registry.snapshot(0).sessions;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].protocol, Protocol::Ftps);

    // Kết nối dữ liệu được mã hóa sẵn, không cần PROT P; PROT C bị từ chối vì bắt buộc mã hóa.
    let content = random_bytes(120_000);
    let (_, last, text) = ftp.upload("STOR ngầm định.bin", &content).await;
    assert_eq!(last, 226, "{text}");
    let record = server.finished().await;
    assert_eq!(
        (record.protocol, record.status),
        (Protocol::Ftps, TransferStatus::Completed)
    );
    let (_, data, last) = ftp.download("RETR ngầm định.bin").await;
    assert_eq!((last, sha256(&data)), (226, sha256(&content)));
    assert_eq!(ftp.cmd("PROT C").await.0, 534);
    assert_eq!(ftp.cmd("PROT P").await.0, 200);

    // Máy khách nói FTP thường vào cổng ngầm định: không có lời chào, kết nối bị đóng.
    let mut plain = TcpStream::connect(server.implicit_addr).await.unwrap();
    plain
        .write_all(
            b"USER rw
",
        )
        .await
        .unwrap();
    let mut buffer = [0u8; 64];
    let read = tokio::time::timeout(Duration::from_secs(25), plain.read(&mut buffer))
        .await
        .expect("the server must close a plaintext connection on the implicit port")
        .unwrap_or(0);
    assert!(!buffer[..read].starts_with(b"220"), "{:?}", &buffer[..read]);
}
