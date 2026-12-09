//! Kiểm thử kênh điều khiển Named Pipe thật giữa `IpcServer` và `IpcClient` trong
//! cùng tiến trình: bắt tay, phân quyền, thứ tự sự kiện và ảnh chụp trạng thái.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use fyle_core::hostkey;
use fyle_service::app::{App, AppOptions};
use fyle_service::ipc::IpcServer;
use fyle_shared::client::{ClientError, IpcClient};
use fyle_shared::frame::{read_frame, write_frame};
use fyle_shared::{
    codes, Access, AccountLimits, Backup, CallerInfo, ClientFrame, Direction, Event, FtpMode,
    FtpState, ListenerState, MountSpec, Outcome, Request, Response, RunMode, ServerFrame, Settings,
    StopMode, TransferStatus, BACKUP_FORMAT, BACKUP_VERSION, PROTOCOL_VERSION,
};
use tokio::net::windows::named_pipe::ClientOptions;
use tokio::sync::watch;

static NEXT_PIPE: AtomicU32 = AtomicU32::new(0);

struct Fixture {
    app: Arc<App>,
    pipe: String,
    stop: watch::Sender<bool>,
    share: std::path::PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    async fn start(mode: RunMode) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let share = dir.path().join("Chia sẻ");
        std::fs::create_dir_all(&share).unwrap();
        let app = App::start(AppOptions {
            data_dir: dir.path().join("data"),
            mode,
            force_listen: false,
        })
        .await
        .unwrap();
        let pipe = format!(
            r"\\.\pipe\FyleServer.Test.{}.{}",
            std::process::id(),
            NEXT_PIPE.fetch_add(1, Ordering::SeqCst)
        );
        let server = IpcServer::bind(app.clone(), &pipe).unwrap();
        let (stop, stop_rx) = watch::channel(false);
        tokio::spawn(server.run(stop_rx));
        Self {
            app,
            pipe,
            stop,
            share,
            _dir: dir,
        }
    }

    async fn finish(self) {
        let _ = self.stop.send(true);
        self.app.shutdown().await;
    }
}

async fn snapshot_of(client: &IpcClient) -> fyle_shared::Snapshot {
    match client.request(Request::GetSnapshot).await.unwrap() {
        Response::Snapshot { snapshot } => *snapshot,
        other => panic!("unexpected response: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn console_mode_round_trip_with_ordered_events() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, mut events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let hello = client.hello();
    assert_eq!(hello.protocol_version, PROTOCOL_VERSION);
    // Chế độ console: chính người dùng chạy service được quản trị.
    assert!(hello.caller.can_administer, "{:?}", hello.caller);
    assert!(!hello.caller.user.is_empty());

    let before = snapshot_of(&client).await;
    assert!(before.accounts.is_empty() && before.folders.is_empty());

    let created = client
        .request(Request::CreateAccount {
            username: "ketoan".into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadWrite,
        })
        .await
        .unwrap();
    assert!(
        matches!(created, Response::Account { ref account, .. } if account.username == "ketoan")
    );

    // Sự kiện tới theo đúng thứ tự, mang số thứ tự tăng dần và lớn hơn ảnh chụp trước đó.
    let mut last = before.seq;
    let (mut saw_accounts, mut saw_folders) = (false, false);
    while !(saw_accounts && saw_folders) {
        let (seq, event) = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("events must arrive")
            .expect("event stream stays open");
        assert!(seq > last, "seq {seq} must follow {last}");
        last = seq;
        match event {
            Event::Accounts { accounts } => saw_accounts = accounts.len() == 1,
            Event::Folders { folders } => saw_folders = folders.len() == 1,
            _ => {}
        }
    }

    // Ảnh chụp lấy sau đó bao gồm mọi sự kiện đã phát.
    let after = snapshot_of(&client).await;
    assert!(after.seq >= last, "{} >= {last}", after.seq);
    assert_eq!(after.accounts.len(), 1);
    assert_eq!(after.folders.len(), 1);
    assert_eq!(after.folders[0].accounts[0].username, "ketoan");

    // Lỗi nghiệp vụ được trả nguyên mã và trường liên quan.
    let duplicate = client
        .request(Request::CreateAccount {
            username: "KETOAN".into(),
            password: "mat-khau-kiem-thu-2".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadOnly,
        })
        .await;
    match duplicate {
        Err(ClientError::Api(error)) => {
            assert_eq!(error.code, codes::USERNAME_TAKEN);
            assert_eq!(error.field.as_deref(), Some("username"));
        }
        other => panic!("expected username_taken, got {other:?}"),
    }
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn service_mode_refuses_changes_from_a_non_administrator() {
    // Tiến trình kiểm thử chạy không nâng quyền; ở chế độ service nó chỉ được xem.
    let fixture = Fixture::start(RunMode::Service).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let caller = client.hello().caller.clone();
    if caller.is_admin {
        // Chạy trong cửa sổ đã nâng quyền (ví dụ trên CI): không có gì để kiểm tra ở đây.
        fixture.finish().await;
        return;
    }
    assert!(!caller.can_administer);
    assert_eq!(snapshot_of(&client).await.caller, caller);

    let requests = [
        Request::StartListener,
        Request::CreateAccount {
            username: "x".into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadWrite,
        },
        Request::ClearHistory,
        Request::DisconnectSession { id: 1 },
        // Bản sao lưu chứa băm mật khẩu nên chỉ quản trị viên được xuất.
        Request::ExportConfig,
    ];
    for request in requests {
        match client.request(request.clone()).await {
            Err(ClientError::Api(error)) => assert_eq!(error.code, codes::NOT_ADMIN, "{request:?}"),
            other => panic!("{request:?} must be refused, got {other:?}"),
        }
    }
    let after = snapshot_of(&client).await;
    assert!(after.accounts.is_empty());
    assert_eq!(
        after.status.listener.state,
        fyle_shared::ListenerState::Stopped
    );
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn handshake_rules_are_enforced() {
    let fixture = Fixture::start(RunMode::Console).await;

    // Yêu cầu đầu tiên không phải hello.
    let mut pipe = ClientOptions::new().open(&fixture.pipe).unwrap();
    write_frame(
        &mut pipe,
        &ClientFrame {
            id: 7,
            request: Request::GetSnapshot,
        },
    )
    .await
    .unwrap();
    match read_frame::<_, ServerFrame>(&mut pipe).await.unwrap() {
        ServerFrame::Response {
            id: 7,
            outcome: Outcome::Err(error),
        } => assert_eq!(error.code, codes::HELLO_REQUIRED),
        other => panic!("unexpected frame: {other:?}"),
    }
    // Kết nối bị đóng sau khi từ chối.
    assert!(read_frame::<_, ServerFrame>(&mut pipe).await.is_err());

    // Phiên bản giao thức khác.
    let mut pipe = ClientOptions::new().open(&fixture.pipe).unwrap();
    write_frame(
        &mut pipe,
        &ClientFrame {
            id: 1,
            request: Request::Hello {
                protocol_version: PROTOCOL_VERSION + 1,
                client: "future".into(),
            },
        },
    )
    .await
    .unwrap();
    match read_frame::<_, ServerFrame>(&mut pipe).await.unwrap() {
        ServerFrame::Response {
            outcome: Outcome::Err(error),
            ..
        } => assert_eq!(error.code, codes::UNSUPPORTED_VERSION),
        other => panic!("unexpected frame: {other:?}"),
    }

    // Tên pipe đang dùng không thể bị một tiến trình service thứ hai chiếm.
    assert!(IpcServer::bind(fixture.app.clone(), &fixture.pipe).is_err());
    fixture.finish().await;
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn ftp_greeting(port: u16) -> String {
    use tokio::io::AsyncReadExt;
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut buffer = [0u8; 128];
    let read = stream.read(&mut buffer).await.unwrap();
    String::from_utf8_lossy(&buffer[..read]).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_follows_the_settings_and_its_certificate_survives_a_restart() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let before = snapshot_of(&client).await;
    assert_eq!(before.status.ftp.state, FtpState::Disabled);
    let fingerprint = before.status.ftp.certificate.fingerprint_sha256.clone();
    assert_eq!(fingerprint.len(), 95, "{fingerprint}");

    // Bật FTP trong cấu hình khi máy chủ đang tắt: chưa mở cổng nào.
    let (sftp_port, ftp_port) = (free_port(), free_port());
    let settings = Settings {
        listen_address: "127.0.0.1".into(),
        port: sftp_port,
        ftp_mode: FtpMode::TlsOptional,
        ftp_port,
        ..before.status.settings.clone()
    };
    client
        .request(Request::UpdateSettings {
            settings: settings.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        snapshot_of(&client).await.status.ftp.state,
        FtpState::Stopped
    );

    // FTP và SFTP không được dùng chung cổng.
    let clash = Settings {
        ftp_port: sftp_port,
        ..settings.clone()
    };
    match client
        .request(Request::UpdateSettings { settings: clash })
        .await
    {
        Err(ClientError::Api(error)) => {
            assert_eq!(error.code, codes::SETTINGS_INVALID);
            assert_eq!(error.field.as_deref(), Some("ftp_port"));
        }
        other => panic!("expected settings_invalid, got {other:?}"),
    }

    // Bật máy chủ: cả hai cổng cùng mở.
    client.request(Request::StartListener).await.unwrap();
    let status = snapshot_of(&client).await.status;
    assert_eq!(status.listener.state, ListenerState::Running);
    assert_eq!(
        (status.ftp.state, status.ftp.mode, status.ftp.port),
        (FtpState::Running, FtpMode::TlsOptional, Some(ftp_port))
    );
    assert!(ftp_greeting(ftp_port).await.starts_with("220 "));

    // Đổi sang cổng đang bị chiếm: báo lỗi tại ô cổng FTP, không lưu, cổng cũ vẫn chạy.
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let busy = Settings {
        ftp_port: blocker.local_addr().unwrap().port(),
        ..settings.clone()
    };
    match client
        .request(Request::UpdateSettings { settings: busy })
        .await
    {
        Err(ClientError::Api(error)) => {
            assert_eq!(error.code, codes::PORT_IN_USE);
            assert_eq!(error.field.as_deref(), Some("ftp_port"));
        }
        other => panic!("expected port_in_use, got {other:?}"),
    }
    let status = snapshot_of(&client).await.status;
    assert_eq!(status.settings, settings);
    assert_eq!(
        (status.ftp.state, status.ftp.port),
        (FtpState::Running, Some(ftp_port))
    );

    // Tắt FTP khi đang chạy: cổng FTP đóng, SFTP không bị ảnh hưởng.
    let off = Settings {
        ftp_mode: FtpMode::Off,
        ..settings.clone()
    };
    client
        .request(Request::UpdateSettings { settings: off })
        .await
        .unwrap();
    let status = snapshot_of(&client).await.status;
    assert_eq!(status.ftp.state, FtpState::Disabled);
    assert_eq!(status.listener.state, ListenerState::Running);
    client
        .request(Request::UpdateSettings {
            settings: settings.clone(),
        })
        .await
        .unwrap();
    assert!(ftp_greeting(ftp_port).await.starts_with("220 "));

    // Dừng máy chủ đóng cả cổng FTP.
    client
        .request(Request::StopListener {
            mode: StopMode::Immediate,
        })
        .await
        .unwrap();
    let status = snapshot_of(&client).await.status;
    assert_eq!(status.listener.state, ListenerState::Stopped);
    assert_eq!(
        (status.ftp.state, status.ftp.port),
        (FtpState::Stopped, None)
    );

    // Khởi động lại service trên cùng thư mục dữ liệu: cấu hình và chứng chỉ giữ nguyên.
    let data_dir = fixture._dir.path().join("data");
    let _ = fixture.stop.send(true);
    fixture.app.shutdown().await;
    let restarted = App::start(AppOptions {
        data_dir,
        mode: RunMode::Console,
        force_listen: false,
    })
    .await
    .unwrap();
    let status = restarted.status();
    assert_eq!(status.settings, settings);
    assert_eq!(status.ftp.certificate.fingerprint_sha256, fingerprint);
    assert_eq!(status.ftp.state, FtpState::Stopped);
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn blocked_addresses_are_reported_and_can_be_unblocked() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    assert!(snapshot_of(&client).await.live.blocked.is_empty());

    let address: std::net::IpAddr = "192.168.50.7".parse().unwrap();
    let now = std::time::Instant::now();
    let lockout = Duration::from_secs(300);
    assert!(!fixture
        .app
        .core
        .limiter
        .record_failure(address, now, 2, lockout));
    assert!(fixture
        .app
        .core
        .limiter
        .record_failure(address, now, 2, lockout));
    let blocked = snapshot_of(&client).await.live.blocked;
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].address, "192.168.50.7");
    assert!(
        (290..=300).contains(&blocked[0].remaining_secs),
        "{blocked:?}"
    );

    // Địa chỉ không hợp lệ hoặc không bị khóa: không lỗi, không đổi gì.
    for address in ["khong-phai-ip", "192.168.50.8"] {
        let request = Request::UnblockAddress {
            address: address.into(),
        };
        assert!(matches!(client.request(request).await, Ok(Response::Done)));
    }
    assert_eq!(snapshot_of(&client).await.live.blocked.len(), 1);
    let request = Request::UnblockAddress {
        address: " 192.168.50.7 ".into(),
    };
    assert!(matches!(client.request(request).await, Ok(Response::Done)));
    assert!(snapshot_of(&client).await.live.blocked.is_empty());
    fixture.finish().await;
}

// Khóa công khai do `ssh-keygen` của OpenSSH tạo ra.
const ED25519_KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBw8VrkgCBrzGlMPw8wR/hcWButiqGjDYoCKCEq5Vthr an@may-van-phong";
const ED25519_FINGERPRINT: &str = "SHA256:yZgvAC294f0vpSDh1oYnljyEGvdqu4bjvCVRzWOcZ+c";
const RSA_1024_KEY: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC0y/GuChbQlEcgZyaUCWIbHiCPWtK6zjHEIwEzzEZoccvPInola54Mymf/DmIAmUVPddWsKv8QV0eb7hgkaRSCZqlSHg6LKbhV4l0zvvWvr4sYUxoOO4u1PVWGyjm96uOtu7892aJ84pNe1AS4PM5/YHJBmyHMowD1a6lV8eEHHw== rsa-1024";

#[tokio::test(flavor = "multi_thread")]
async fn ssh_keys_are_managed_over_ipc_and_survive_a_restart() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let created = client
        .request(Request::CreateAccount {
            username: "ketoan".into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadWrite,
        })
        .await
        .unwrap();
    let Response::Account { account, .. } = created else {
        panic!("expected an account, got {created:?}");
    };
    assert!(account.keys.is_empty());
    let id = account.id;
    let add = |public_key: &str| {
        client.request(Request::AddAccountKey {
            id,
            public_key: public_key.to_string(),
        })
    };

    let added = add(&format!("  {ED25519_KEY}\r\n")).await.unwrap();
    let Response::Account { account, .. } = added else {
        panic!("expected an account, got {added:?}");
    };
    assert_eq!(account.keys.len(), 1);
    let key = &account.keys[0];
    assert_eq!(
        (
            key.algorithm.as_str(),
            key.fingerprint.as_str(),
            key.comment.as_str()
        ),
        ("ssh-ed25519", ED25519_FINGERPRINT, "an@may-van-phong")
    );
    let key_id = key.id;
    assert_eq!(snapshot_of(&client).await.accounts[0].keys, account.keys);
    let authorized = |app: &App| app.core.accounts.get(id).unwrap().key_fingerprints.clone();
    assert_eq!(authorized(&fixture.app), [ED25519_FINGERPRINT]);

    // Mỗi kiểu khóa không dùng được có mã lỗi riêng, gắn với ô nhập khóa.
    let private_key =
        "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----";
    for (input, code) in [
        (ED25519_KEY, codes::KEY_EXISTS),
        ("khong phai khoa", codes::KEY_INVALID),
        (private_key, codes::KEY_IS_PRIVATE),
        (RSA_1024_KEY, codes::KEY_TOO_WEAK),
    ] {
        match add(input).await {
            Err(ClientError::Api(error)) => {
                assert_eq!(error.code, code, "{input}");
                assert_eq!(error.field.as_deref(), Some("public_key"));
                assert!(
                    !error.message.contains("AAAA"),
                    "errors must not echo key material"
                );
            }
            other => panic!("expected {code}, got {other:?}"),
        }
    }
    let remove = |id: i64, key_id: i64| {
        client.request(Request::RemoveAccountKey {
            id,
            key_id,
            disconnect_sessions: false,
        })
    };
    for (account, key, code) in [
        (id, key_id + 100, codes::KEY_NOT_FOUND),
        (id + 100, key_id, codes::ACCOUNT_NOT_FOUND),
    ] {
        match remove(account, key).await {
            Err(ClientError::Api(error)) => assert_eq!(error.code, code),
            other => panic!("expected {code}, got {other:?}"),
        }
    }
    assert_eq!(authorized(&fixture.app), [ED25519_FINGERPRINT]);

    // Khởi động lại service trên cùng thư mục dữ liệu: khóa vẫn được phép.
    let data_dir = fixture._dir.path().join("data");
    let _ = fixture.stop.send(true);
    fixture.app.shutdown().await;
    let restarted = App::start(AppOptions {
        data_dir,
        mode: RunMode::Console,
        force_listen: false,
    })
    .await
    .unwrap();
    assert_eq!(authorized(&restarted), [ED25519_FINGERPRINT]);
    let caller = CallerInfo {
        user: "kiem-thu".into(),
        is_admin: false,
        can_administer: true,
    };
    let removed = restarted
        .handle(
            Request::RemoveAccountKey {
                id,
                key_id,
                disconnect_sessions: true,
            },
            &caller,
        )
        .await
        .unwrap();
    assert!(matches!(removed, Response::Account { ref account, .. } if account.keys.is_empty()));
    assert!(authorized(&restarted).is_empty());
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn account_limits_are_validated_stored_and_applied() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    std::fs::write(fixture.share.join("sẵn có.bin"), vec![0u8; 4096]).unwrap();
    let created = client
        .request(Request::CreateAccount {
            username: "ketoan".into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadWrite,
        })
        .await
        .unwrap();
    let Response::Account { account, .. } = created else {
        panic!("expected an account, got {created:?}");
    };
    assert_eq!(account.limits, AccountLimits::default());
    assert_eq!(account.quota_used_bytes, None);
    let id = account.id;
    let update = |limits: AccountLimits| {
        client.request(Request::UpdateAccount {
            id,
            enabled: None,
            access: None,
            folder_path: None,
            limits: Some(limits),
            mounts: None,
        })
    };
    let future = fyle_core::registry::now_ms() + 3_600_000;

    // Mỗi giá trị không hợp lệ bị từ chối tại đúng trường của nó, không lưu gì.
    let invalid = [
        (
            "allowed_ips",
            AccountLimits {
                allowed_ips: "192.168.1.0/24, van-phong".into(),
                ..AccountLimits::default()
            },
        ),
        (
            "max_upload_bps",
            AccountLimits {
                max_upload_bps: Some(100),
                ..AccountLimits::default()
            },
        ),
        (
            "max_download_bps",
            AccountLimits {
                max_download_bps: Some(0),
                ..AccountLimits::default()
            },
        ),
        (
            "quota_bytes",
            AccountLimits {
                quota_bytes: Some(1000),
                ..AccountLimits::default()
            },
        ),
        (
            "expires_at_ms",
            AccountLimits {
                expires_at_ms: Some(1_000),
                ..AccountLimits::default()
            },
        ),
    ];
    for (field, limits) in invalid {
        match update(limits).await {
            Err(ClientError::Api(error)) => {
                assert_eq!(error.code, codes::LIMITS_INVALID, "{field}");
                assert_eq!(error.field.as_deref(), Some(field));
            }
            other => panic!("expected limits_invalid at {field}, got {other:?}"),
        }
    }
    assert_eq!(
        snapshot_of(&client).await.accounts[0].limits,
        AccountLimits::default()
    );

    let limits = AccountLimits {
        expires_at_ms: Some(future),
        allowed_ips: " 192.168.1.77/24;10.0.0.5 ".into(),
        max_upload_bps: Some(512 * 1024),
        max_download_bps: None,
        quota_bytes: Some(10 * 1024 * 1024),
    };
    let updated = update(limits.clone()).await.unwrap();
    let Response::Account { account, .. } = updated else {
        panic!("expected an account, got {updated:?}");
    };
    // Danh sách địa chỉ được chuẩn hóa; dung lượng đang dùng được đo ngay.
    let stored = AccountLimits {
        allowed_ips: "192.168.1.0/24, 10.0.0.5".into(),
        ..limits
    };
    assert_eq!(account.limits, stored);
    assert_eq!(account.quota_used_bytes, Some(4096));
    assert_eq!(snapshot_of(&client).await.accounts[0], account);
    let core = fixture.app.core.accounts.get(id).unwrap();
    assert_eq!(core.limits.expires_at_ms, Some(future));
    assert_eq!(core.limits.max_upload_bps, Some(512 * 1024));
    assert_eq!(core.limits.quota_bytes, Some(10 * 1024 * 1024));
    assert!(core.limits.allows_ip("192.168.1.200".parse().unwrap()));
    assert!(!core.limits.allows_ip("127.0.0.1".parse().unwrap()));

    // Sửa quyền mà không gửi giới hạn thì giới hạn giữ nguyên.
    client
        .request(Request::UpdateAccount {
            id,
            enabled: None,
            access: Some(Access::ReadOnly),
            folder_path: None,
            limits: None,
            mounts: None,
        })
        .await
        .unwrap();
    assert_eq!(snapshot_of(&client).await.accounts[0].limits, stored);

    // Khởi động lại service: giới hạn vẫn được áp dụng.
    let data_dir = fixture._dir.path().join("data");
    let _ = fixture.stop.send(true);
    fixture.app.shutdown().await;
    let restarted = App::start(AppOptions {
        data_dir,
        mode: RunMode::Console,
        force_listen: false,
    })
    .await
    .unwrap();
    let core = restarted.core.accounts.get(id).unwrap();
    assert_eq!(core.limits.expires_at_ms, Some(future));
    assert!(!core.limits.allows_ip("127.0.0.1".parse().unwrap()));
    assert_eq!(core.limits.quota_bytes, Some(10 * 1024 * 1024));
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn guest_accounts_get_random_credentials_and_are_purged_after_expiry() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let guest = |expires_in_secs: u32| {
        client.request(Request::CreateGuestAccount {
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadOnly,
            expires_in_secs,
        })
    };
    match guest(30).await {
        Err(ClientError::Api(error)) => {
            assert_eq!(error.code, codes::GUEST_DURATION_INVALID);
            assert_eq!(error.field.as_deref(), Some("expires_in_secs"));
        }
        other => panic!("expected guest_duration_invalid, got {other:?}"),
    }

    let before = fyle_core::registry::now_ms();
    let created = guest(3600).await.unwrap();
    let Response::GuestAccount { account, password } = created else {
        panic!("expected a guest account, got {created:?}");
    };
    assert!(account.guest && account.enabled);
    assert!(
        account.username.starts_with("khach-"),
        "{}",
        account.username
    );
    assert_eq!(account.access, Access::ReadOnly);
    let expires = account.limits.expires_at_ms.unwrap();
    assert!(
        (before + 3_600_000..=before + 3_660_000).contains(&expires),
        "{expires}"
    );
    assert_eq!(password.len(), 12);
    // Mật khẩu trả về đúng là mật khẩu của tài khoản, và không nằm trong ảnh chụp trạng thái.
    let core = fixture.app.core.accounts.get(account.id).unwrap();
    assert!(fyle_core::auth::verify_password(
        &core.password_hash,
        &password
    ));
    assert_eq!(core.limits.expires_at_ms, Some(expires));
    let snapshot = snapshot_of(&client).await;
    assert_eq!(snapshot.accounts, std::slice::from_ref(&account));
    assert!(!serde_json::to_string(&snapshot)
        .unwrap()
        .contains(&password));

    // Hai tài khoản khách có tên và mật khẩu khác nhau.
    let Response::GuestAccount {
        account: second,
        password: second_password,
    } = guest(60).await.unwrap()
    else {
        panic!("expected a guest account");
    };
    assert_ne!(second.username, account.username);
    assert_ne!(second_password, password);

    // Còn trong thời gian lưu lại sau hạn thì chưa bị xóa; quá một ngày thì bị xóa hẳn.
    assert!(!fixture.app.purge_expired_guests());
    let day = 24 * 3600 * 1000;
    fixture
        .app
        .db
        .make_guest(account.id, before - day + 60_000)
        .unwrap();
    assert!(!fixture.app.purge_expired_guests());
    fixture
        .app
        .db
        .make_guest(account.id, before - day - 60_000)
        .unwrap();
    assert!(fixture.app.purge_expired_guests());
    assert!(fixture.app.core.accounts.get(account.id).is_none());
    let left = snapshot_of(&client).await.accounts;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].username, second.username);
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_hooks_are_validated_and_can_be_tried_out() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let base = snapshot_of(&client).await.status.settings;
    assert!(base.hook_command.is_empty() && base.hook_url.is_empty());

    let invalid = [
        (
            "hook_command",
            Settings {
                hook_command: r#"tool.exe "chưa đóng"#.into(),
                ..base.clone()
            },
        ),
        (
            "hook_url",
            Settings {
                hook_url: "ftp://may-chu/hook".into(),
                ..base.clone()
            },
        ),
        (
            "hook_url",
            Settings {
                hook_url: "http://user:pw@may-chu/".into(),
                ..base.clone()
            },
        ),
    ];
    for (field, settings) in invalid {
        match client.request(Request::UpdateSettings { settings }).await {
            Err(ClientError::Api(error)) => {
                assert_eq!(error.code, codes::SETTINGS_INVALID, "{field}");
                assert_eq!(error.field.as_deref(), Some(field));
            }
            other => panic!("expected settings_invalid at {field}, got {other:?}"),
        }
    }
    let saved = Settings {
        hook_command: r#"powershell.exe -NoProfile -File "C:\Kịch bản\sau khi tải.ps1""#.into(),
        hook_url: "http://192.168.1.5:8080/hook".into(),
        ..base
    };
    client
        .request(Request::UpdateSettings {
            settings: saved.clone(),
        })
        .await
        .unwrap();
    assert_eq!(snapshot_of(&client).await.status.settings, saved);

    // Chạy thử dùng giá trị gửi kèm, không cần lưu; phần để trống thì không chạy.
    let tried = client
        .request(Request::TestHook {
            command: "cmd.exe /C exit 3".into(),
            url: String::new(),
        })
        .await
        .unwrap();
    let Response::HookResult { command, webhook } = tried else {
        panic!("expected a hook result, got {tried:?}");
    };
    let command = command.unwrap();
    assert_eq!(
        (command.ok, command.detail.as_str()),
        (false, "Exit code 3")
    );
    assert_eq!(webhook, None);
    let tried = client
        .request(Request::TestHook {
            command: "cmd.exe /C exit 0".into(),
            url: "http://127.0.0.1:9/".into(),
        })
        .await
        .unwrap();
    let Response::HookResult { command, webhook } = tried else {
        panic!("expected a hook result, got {tried:?}");
    };
    assert!(command.unwrap().ok);
    let webhook = webhook.unwrap();
    assert!(
        !webhook.ok && webhook.detail.starts_with("Could not reach the webhook"),
        "{webhook:?}"
    );
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn extra_folders_are_validated_stored_and_applied() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let base = fixture._dir.path().to_path_buf();
    let (archive, inbox) = (base.join("lưu trữ"), base.join("hộp thư"));
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(archive.join("cũ.bin"), vec![0u8; 3000]).unwrap();
    std::fs::write(fixture.share.join("gốc.bin"), vec![0u8; 2000]).unwrap();
    let created = client
        .request(Request::CreateAccount {
            username: "ketoan".into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access: Access::ReadOnly,
        })
        .await
        .unwrap();
    let Response::Account { account, .. } = created else {
        panic!("expected an account, got {created:?}");
    };
    assert!(account.mounts.is_empty());
    let id = account.id;
    let spec = |name: &str, folder: &std::path::Path, access| MountSpec {
        name: name.to_string(),
        folder_path: folder.display().to_string(),
        access,
    };
    let update = |mounts: Vec<MountSpec>| {
        client.request(Request::UpdateAccount {
            id,
            enabled: None,
            access: None,
            folder_path: None,
            limits: None,
            mounts: Some(mounts),
        })
    };

    // Mỗi lỗi chỉ đúng dòng và ô sai; không có gì được lưu.
    let rw = Access::ReadWrite;
    let invalid = [
        (
            codes::MOUNT_NAME_INVALID,
            "mounts.0.name",
            vec![spec("a/b", &inbox, rw)],
        ),
        (
            codes::MOUNT_NAME_INVALID,
            "mounts.0.name",
            vec![spec("  ", &inbox, rw)],
        ),
        (
            codes::MOUNT_NAME_INVALID,
            "mounts.1.name",
            vec![spec("Hộp thư", &inbox, rw), spec("CON", &archive, rw)],
        ),
        (
            codes::MOUNT_NAME_TAKEN,
            "mounts.1.name",
            vec![spec("Hộp thư", &inbox, rw), spec("hộp THƯ", &archive, rw)],
        ),
        (
            codes::FOLDER_NOT_FOUND,
            "mounts.1.folder_path",
            vec![
                spec("Hộp thư", &inbox, rw),
                spec("Khác", &base.join("không có"), rw),
            ],
        ),
    ];
    for (code, field, mounts) in invalid {
        match update(mounts).await {
            Err(ClientError::Api(error)) => {
                assert_eq!(
                    (error.code.as_str(), error.field.as_deref()),
                    (code, Some(field))
                );
            }
            other => panic!("expected {code} at {field}, got {other:?}"),
        }
    }
    let too_many: Vec<MountSpec> = (0..21)
        .map(|index| spec(&format!("Thư mục {index}"), &inbox, rw))
        .collect();
    assert!(
        matches!(update(too_many).await, Err(ClientError::Api(error)) if error.code == codes::TOO_MANY_MOUNTS)
    );
    assert!(snapshot_of(&client).await.accounts[0].mounts.is_empty());

    let updated = update(vec![
        spec(" Lưu trữ ", &archive, Access::ReadOnly),
        spec("Hộp thư", &inbox, Access::ReadWrite),
    ])
    .await
    .unwrap();
    let Response::Account { account, .. } = updated else {
        panic!("expected an account, got {updated:?}");
    };
    let seen: Vec<(&str, Access)> = account
        .mounts
        .iter()
        .map(|mount| (mount.name.as_str(), mount.access))
        .collect();
    assert_eq!(
        seen,
        [
            ("Hộp thư", Access::ReadWrite),
            ("Lưu trữ", Access::ReadOnly)
        ]
    );
    let snapshot = snapshot_of(&client).await;
    assert_eq!(snapshot.accounts[0], account);
    // Trang Thư mục liệt kê tài khoản ở cả thư mục chính lẫn thư mục bổ sung, kèm quyền riêng.
    let access_in = |folder_id: i64| {
        let folder = snapshot
            .folders
            .iter()
            .find(|folder| folder.id == folder_id)
            .unwrap();
        folder
            .accounts
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.access)
    };
    assert_eq!(access_in(account.folder_id), Some(Access::ReadOnly));
    assert_eq!(
        access_in(account.mounts[0].folder_id),
        Some(Access::ReadWrite)
    );
    assert_eq!(snapshot.folders.len(), 3);

    // Lõi phục vụ đường dẫn theo đúng thư mục và quyền.
    let core = fixture.app.core.accounts.get(id).unwrap();
    let place = |path: &str| core.place(&fyle_core::vpath::VPath::parse(path).unwrap());
    assert_eq!(place("/gốc.bin").access, Access::ReadOnly);
    assert_eq!(place("/hộp thư/a.txt").access, Access::ReadWrite);
    assert_eq!(
        place("/Lưu trữ").sandbox.root_path(),
        fyle_core::winfs::canonical_root_path(&archive).unwrap()
    );

    // Hạn mức đo gộp mọi thư mục của tài khoản.
    let limited = client
        .request(Request::UpdateAccount {
            id,
            enabled: None,
            access: None,
            folder_path: None,
            limits: Some(AccountLimits {
                quota_bytes: Some(10 * 1024 * 1024),
                ..AccountLimits::default()
            }),
            mounts: None,
        })
        .await
        .unwrap();
    let Response::Account {
        account: limited, ..
    } = limited
    else {
        panic!("expected an account, got {limited:?}");
    };
    assert_eq!(limited.quota_used_bytes, Some(5000));
    assert_eq!(limited.mounts, account.mounts);

    // Khởi động lại service: thư mục bổ sung vẫn còn.
    let data_dir = fixture._dir.path().join("data");
    let _ = fixture.stop.send(true);
    fixture.app.shutdown().await;
    let restarted = App::start(AppOptions {
        data_dir,
        mode: RunMode::Console,
        force_listen: false,
    })
    .await
    .unwrap();
    let core = restarted.core.accounts.get(id).unwrap();
    let names: Vec<&str> = core
        .mounts
        .iter()
        .map(|mount| mount.name.as_str())
        .collect();
    assert_eq!(names, ["Hộp thư", "Lưu trữ"]);
    assert_eq!(core.mounts[0].access, Access::ReadWrite);
    restarted.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn configuration_can_be_backed_up_and_restored() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let extra = fixture._dir.path().join("dùng chung");
    std::fs::create_dir_all(&extra).unwrap();
    let create = |username: &str, access| {
        client.request(Request::CreateAccount {
            username: username.into(),
            password: "mat-khau-kiem-thu-1".into(),
            folder_path: fixture.share.display().to_string(),
            access,
        })
    };
    let Response::Account { account, .. } = create("ketoan", Access::ReadWrite).await.unwrap()
    else {
        panic!("expected an account");
    };
    let id = account.id;
    create("kho", Access::ReadOnly).await.unwrap();
    let key = hostkey::generate().unwrap();
    let key_line = key.public_key().to_openssh().unwrap();
    client
        .request(Request::AddAccountKey {
            id,
            public_key: key_line.clone(),
        })
        .await
        .unwrap();
    let limits = AccountLimits {
        allowed_ips: "192.168.1.0/24".into(),
        max_download_bps: Some(256 * 1024),
        quota_bytes: Some(8 * 1024 * 1024),
        ..AccountLimits::default()
    };
    client
        .request(Request::UpdateAccount {
            id,
            enabled: Some(false),
            access: None,
            folder_path: None,
            limits: Some(limits.clone()),
            mounts: Some(vec![MountSpec {
                name: "Dùng chung".into(),
                folder_path: extra.display().to_string(),
                access: Access::ReadOnly,
            }]),
        })
        .await
        .unwrap();
    let original = snapshot_of(&client).await;

    let exported = client.request(Request::ExportConfig).await.unwrap();
    let Response::Backup { backup } = exported else {
        panic!("expected a backup, got {exported:?}");
    };
    assert_eq!(
        (backup.format.as_str(), backup.version),
        (BACKUP_FORMAT, BACKUP_VERSION)
    );
    assert_eq!(backup.settings, original.status.settings);
    assert_eq!(backup.folders.len(), 2);
    let saved = &backup.accounts[0];
    assert_eq!((saved.username.as_str(), saved.enabled), ("ketoan", false));
    assert!(
        saved.password_hash.starts_with("$argon2id$"),
        "{}",
        saved.password_hash
    );
    assert_eq!(saved.limits, limits);
    assert_eq!(saved.keys.len(), 1);
    assert_eq!(saved.mounts.len(), 1);
    // Tệp sao lưu là JSON: đọc lại phải ra đúng nội dung cũ.
    let text = serde_json::to_string_pretty(&backup).unwrap();
    assert!(!text.contains("mat-khau-kiem-thu-1"));
    let reread: Backup = serde_json::from_str(&text).unwrap();
    assert_eq!(reread, *backup);

    // Cấu hình đổi sau khi sao lưu: xóa một tài khoản, thêm tài khoản khác, đổi cài đặt.
    client.request(Request::DeleteAccount { id }).await.unwrap();
    create("moi", Access::ReadWrite).await.unwrap();
    let changed = Settings {
        max_connections: 7,
        ..original.status.settings.clone()
    };
    client
        .request(Request::UpdateSettings { settings: changed })
        .await
        .unwrap();
    let before_restore = snapshot_of(&client).await;

    // Bản sao lưu hỏng bị từ chối toàn bộ, không thay đổi gì.
    let broken = |change: &dyn Fn(&mut Backup)| {
        let mut copy = (*backup).clone();
        change(&mut copy);
        client.request(Request::ImportConfig {
            backup: Box::new(copy),
        })
    };
    let cases: [&dyn Fn(&mut Backup); 7] = [
        &|backup| backup.format = "khac".into(),
        &|backup| backup.version = BACKUP_VERSION + 1,
        &|backup| backup.accounts[1].username = "KETOAN".into(),
        &|backup| backup.accounts[0].password_hash = "mat-khau-tho".into(),
        &|backup| backup.accounts[0].mounts[0].name = "a/b".into(),
        &|backup| backup.accounts[0].keys[0] = "ssh-ed25519 khong-phai-khoa".into(),
        &|backup| backup.accounts[0].limits.allowed_ips = "van-phong".into(),
    ];
    for (index, case) in cases.into_iter().enumerate() {
        match broken(case).await {
            Err(ClientError::Api(error)) => {
                assert_eq!(error.code, codes::BACKUP_INVALID, "{index}")
            }
            other => panic!("case {index}: expected backup_invalid, got {other:?}"),
        }
    }
    let untouched = snapshot_of(&client).await;
    assert_eq!(untouched.accounts, before_restore.accounts);
    assert_eq!(untouched.status.settings.max_connections, 7);

    let restored = client
        .request(Request::ImportConfig {
            backup: backup.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        restored,
        Response::Restored {
            accounts: 2,
            settings_applied: true,
            disconnected_sessions: 0,
        }
    );
    let after = snapshot_of(&client).await;
    assert_eq!(after.status.settings, original.status.settings);
    let describe = |snapshot: &fyle_shared::Snapshot| -> Vec<_> {
        snapshot
            .accounts
            .iter()
            .map(|account| {
                (
                    account.username.clone(),
                    account.enabled,
                    account.access,
                    account.folder_path.clone(),
                    account.limits.clone(),
                    account
                        .keys
                        .iter()
                        .map(|key| key.fingerprint.clone())
                        .collect::<Vec<_>>(),
                    account
                        .mounts
                        .iter()
                        .map(|mount| (mount.name.clone(), mount.folder_path.clone(), mount.access))
                        .collect::<Vec<_>>(),
                )
            })
            .collect()
    };
    assert_eq!(describe(&after), describe(&original));
    assert_eq!(after.folders.len(), 2);
    // Mật khẩu cũ vẫn dùng được, khóa SSH cũ vẫn được phép.
    let restored_id = after.accounts[0].id;
    let core = fixture.app.core.accounts.get(restored_id).unwrap();
    assert!(fyle_core::auth::verify_password(
        &core.password_hash,
        "mat-khau-kiem-thu-1"
    ));
    assert_eq!(
        core.key_fingerprints,
        [hostkey::fingerprint_of(key.public_key())]
    );
    assert_eq!(core.mounts.len(), 1);
    assert!(fixture.app.core.accounts.find("moi").is_none());

    // Cài đặt không hợp với máy này (địa chỉ không có trên máy): tài khoản vẫn được khôi phục,
    // cài đặt hiện tại được giữ nguyên.
    let mut foreign = (*backup).clone();
    foreign.settings.listen_address = "203.0.113.77".into();
    foreign.accounts.truncate(1);
    let partial = client
        .request(Request::ImportConfig {
            backup: Box::new(foreign),
        })
        .await
        .unwrap();
    assert!(matches!(
        partial,
        Response::Restored {
            accounts: 1,
            settings_applied: false,
            ..
        }
    ));
    let last = snapshot_of(&client).await;
    assert_eq!(last.accounts.len(), 1);
    assert_eq!(last.status.settings, original.status.settings);
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn traffic_is_reported_per_day_with_empty_days_filled_in() {
    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let now = fyle_core::registry::now_ms();
    let day = 86_400_000i64;
    let record = |id: i64, username: &str, direction, finished_at_ms: i64, bytes: u64| {
        fyle_core::registry::TransferRecord {
            id,
            protocol: fyle_shared::Protocol::Sftp,
            session_id: 1,
            account_id: 1,
            username: username.into(),
            client_addr: "127.0.0.1:50000".into(),
            direction,
            path: format!("/tệp {id}"),
            real_path: format!("D:\\tệp {id}"),
            total_bytes: Some(bytes),
            start_offset: 0,
            bytes,
            started_at_ms: finished_at_ms - 1000,
            finished_at_ms: Some(finished_at_ms),
            status: TransferStatus::Completed,
            reason_code: None,
            reason: None,
            avg_speed_bps: bytes,
        }
    };
    let rows = [
        record(1, "ketoan", Direction::Upload, now - 1000, 500),
        record(2, "ketoan", Direction::Download, now - 2000, 300),
        record(3, "kho", Direction::Upload, now - 2 * day, 9000),
        // Quá cũ so với khoảng thống kê 7 ngày.
        record(4, "kho", Direction::Upload, now - 30 * day, 1),
    ];
    for row in &rows {
        fixture.app.db.insert_transfer(row).unwrap();
    }
    let reply = client
        .request(Request::TrafficStats {
            days: 7,
            utc_offset_minutes: 0,
        })
        .await
        .unwrap();
    let Response::Traffic { traffic } = reply else {
        panic!("expected traffic, got {reply:?}");
    };
    assert_eq!(traffic.days.len(), 7);
    assert!(traffic
        .days
        .windows(2)
        .all(|pair| pair[1].day_start_ms - pair[0].day_start_ms == day));
    let today = traffic.days.last().unwrap();
    assert!(today.day_start_ms <= now && now < today.day_start_ms + day);
    let total_up: u64 = traffic.days.iter().map(|entry| entry.upload_bytes).sum();
    let total_down: u64 = traffic.days.iter().map(|entry| entry.download_bytes).sum();
    let transfers: u32 = traffic.days.iter().map(|entry| entry.transfers).sum();
    assert_eq!((total_up, total_down, transfers), (9500, 300, 3));
    let quiet = traffic
        .days
        .iter()
        .filter(|entry| entry.transfers == 0)
        .count();
    assert!(quiet >= 4, "{traffic:?}");
    // Tài khoản truyền nhiều nhất đứng đầu.
    let accounts: Vec<(&str, u64, u64)> = traffic
        .accounts
        .iter()
        .map(|entry| {
            (
                entry.username.as_str(),
                entry.upload_bytes,
                entry.download_bytes,
            )
        })
        .collect();
    assert_eq!(accounts, [("kho", 9000, 0), ("ketoan", 500, 300)]);
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ftps_certificate_can_be_replaced_and_regenerated() {
    use fyle_core::tlscert;

    let fixture = Fixture::start(RunMode::Console).await;
    let (client, _events) = IpcClient::connect(&fixture.pipe, "ipc-test").await.unwrap();
    let original = snapshot_of(&client).await.status.ftp.certificate;
    assert!(original.self_signed);
    assert_eq!(original.subject, "FyleServer");
    assert!(original.not_after_ms > fyle_core::registry::now_ms());

    let issued = tlscert::generate("ftp.cong-ty.example").unwrap();
    let other = tlscert::generate("may-khac").unwrap();
    let import = |certificate: &str, key: &str| {
        client.request(Request::ImportTlsCertificate {
            certificate_pem: certificate.to_string(),
            private_key_pem: key.to_string(),
        })
    };
    // Mỗi lỗi chỉ đúng ô sai; chứng chỉ đang dùng không đổi.
    let invalid = [
        (
            "certificate_pem",
            "không phải chứng chỉ",
            issued.private_key.as_str(),
        ),
        (
            "private_key_pem",
            issued.certificate.as_str(),
            "không phải khóa",
        ),
        (
            "private_key_pem",
            issued.certificate.as_str(),
            other.private_key.as_str(),
        ),
        (
            "private_key_pem",
            issued.certificate.as_str(),
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
        ),
    ];
    for (field, certificate, key) in invalid {
        match import(certificate, key).await {
            Err(ClientError::Api(error)) => assert_eq!(
                (error.code.as_str(), error.field.as_deref()),
                (codes::CERTIFICATE_INVALID, Some(field))
            ),
            other => panic!("expected certificate_invalid at {field}, got {other:?}"),
        }
    }
    assert_eq!(snapshot_of(&client).await.status.ftp.certificate, original);

    let imported = import(&issued.certificate, &issued.private_key)
        .await
        .unwrap();
    let Response::Status { status } = imported else {
        panic!("expected a status, got {imported:?}");
    };
    let expected = tlscert::load(&issued).unwrap().fingerprint_sha256;
    assert_eq!(status.ftp.certificate.fingerprint_sha256, expected);
    assert_ne!(expected, original.fingerprint_sha256);
    // Chứng chỉ mới nằm trên đĩa nên còn nguyên sau khi khởi động lại.
    let keys = fixture._dir.path().join("data").join("keys");
    assert_eq!(
        std::fs::read_to_string(keys.join("ftps_cert.pem")).unwrap(),
        issued.certificate
    );

    let reset = client.request(Request::ResetTlsCertificate).await.unwrap();
    let Response::Status { status } = reset else {
        panic!("expected a status, got {reset:?}");
    };
    let fresh = status.ftp.certificate;
    assert!(fresh.self_signed);
    assert!(
        fresh.fingerprint_sha256 != expected
            && fresh.fingerprint_sha256 != original.fingerprint_sha256
    );
    assert_eq!(snapshot_of(&client).await.status.ftp.certificate, fresh);

    let data_dir = fixture._dir.path().join("data");
    let _ = fixture.stop.send(true);
    fixture.app.shutdown().await;
    let restarted = App::start(AppOptions {
        data_dir,
        mode: RunMode::Console,
        force_listen: false,
    })
    .await
    .unwrap();
    assert_eq!(restarted.ftp.status().certificate, fresh);
    restarted.shutdown().await;
}
