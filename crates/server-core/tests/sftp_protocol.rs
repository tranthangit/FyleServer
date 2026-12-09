//! Kiểm thử đầu-cuối của máy chủ SFTP qua kết nối SSH thật trên loopback, dùng
//! client của russh. Mỗi bài dựng một máy chủ riêng với thư mục tạm riêng.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fyle_core::accounts::Account;
use fyle_core::auth::hash_password;
use fyle_core::hostkey;
use fyle_core::registry::{CoreEvent, EndReason, LoginFailure, TransferRecord};
use fyle_core::server::{Core, Rejection, Tuning};
use fyle_core::uploads::MemoryStore;
use fyle_core::vpath::is_staging_name;
use fyle_shared::{Access, Direction, TransferStatus};
use russh::client;
use russh::keys::PublicKeyOrCertificate;
use russh::ChannelMsg;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::RawSftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::mpsc::UnboundedReceiver;

const PASSWORD: &str = "mật-khẩu-kiểm-thử-1";

struct Client;

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

struct Server {
    core: Arc<Core>,
    addr: SocketAddr,
    events: UnboundedReceiver<CoreEvent>,
    roots: HashMap<&'static str, PathBuf>,
    _tmp: tempfile::TempDir,
}

impl Server {
    async fn start() -> Self {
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
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept_core = core.clone();
        tokio::spawn(async move {
            while let Ok((stream, peer)) = listener.accept().await {
                if accept_core.admit(peer).is_ok() {
                    tokio::spawn(accept_core.clone().serve(stream, peer));
                }
            }
        });
        Self {
            core,
            addr,
            events,
            roots,
            _tmp: tmp,
        }
    }

    async fn ssh(&self, user: &str, password: &str) -> Option<client::Handle<Client>> {
        let config = Arc::new(client::Config::default());
        let mut handle = client::connect(config, self.addr, Client).await.ok()?;
        let auth = handle.authenticate_password(user, password).await.ok()?;
        auth.success().then_some(handle)
    }

    async fn sftp(&self, user: &str) -> (client::Handle<Client>, RawSftpSession) {
        let handle = self.ssh(user, PASSWORD).await.expect("login must succeed");
        let channel = handle.channel_open_session().await.unwrap();
        channel.request_subsystem(true, "sftp").await.unwrap();
        let sftp = RawSftpSession::new(channel.into_stream());
        sftp.init().await.unwrap();
        (handle, sftp)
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

    async fn settle(&self) {
        for _ in 0..200 {
            if self.core.registry.session_count() == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("sessions did not close");
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, SftpError>) -> StatusCode {
    match result {
        Err(SftpError::Status(status)) => status.status_code,
        other => panic!("expected an SFTP status error, got {other:?}"),
    }
}

fn sha(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

const WRITE_NEW: OpenFlags = OpenFlags::WRITE
    .union(OpenFlags::CREATE)
    .union(OpenFlags::TRUNCATE);

async fn upload(sftp: &RawSftpSession, path: &str, data: &[u8]) {
    let handle = sftp
        .open(path, WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    for (index, chunk) in data.chunks(32 * 1024).enumerate() {
        sftp.write(handle.clone(), (index * 32 * 1024) as u64, chunk.to_vec())
            .await
            .unwrap();
    }
    sftp.close(handle).await.unwrap();
}

async fn download(sftp: &RawSftpSession, path: &str) -> Vec<u8> {
    let handle = sftp
        .open(path, OpenFlags::READ, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    let mut data = Vec::new();
    loop {
        match sftp
            .read(handle.clone(), data.len() as u64, 64 * 1024)
            .await
        {
            Ok(chunk) => data.extend_from_slice(&chunk.data),
            Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
            Err(other) => panic!("read failed: {other:?}"),
        }
    }
    sftp.close(handle).await.unwrap();
    data
}

async fn list(sftp: &RawSftpSession, path: &str) -> Vec<(String, u64)> {
    let handle = sftp.opendir(path).await.unwrap().handle;
    let mut entries = Vec::new();
    while let Ok(batch) = sftp.readdir(handle.clone()).await {
        for file in batch.files {
            let name = file.filename.to_string();
            if name != "." && name != ".." {
                entries.push((name, file.attrs.size.unwrap_or(0)));
            }
        }
    }
    sftp.close(handle).await.unwrap();
    entries.sort();
    entries
}

fn staging_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| is_staging_name(name))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn login_outcomes_are_distinguished() {
    let mut server = Server::start().await;
    assert!(server.ssh("rw", PASSWORD).await.is_some());
    assert!(
        server.ssh("RW", PASSWORD).await.is_some(),
        "usernames are case-insensitive"
    );
    assert!(server.ssh("rw", "sai mật khẩu 123").await.is_none());
    assert!(server.ssh("nobody", PASSWORD).await.is_none());
    assert!(server.ssh("off", PASSWORD).await.is_none());

    let mut failures = Vec::new();
    while let Ok(event) = server.events.try_recv() {
        if let CoreEvent::LoginFailed {
            username, failure, ..
        } = event
        {
            failures.push((username, failure));
        }
    }
    assert_eq!(
        failures,
        [
            ("rw".to_string(), LoginFailure::WrongPassword),
            ("nobody".to_string(), LoginFailure::UnknownUser),
            ("off".to_string(), LoginFailure::AccountDisabled),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn repeated_failures_lock_the_address_out() {
    let server = Server::start().await;
    server.core.set_tuning(Tuning {
        login_max_failures: 3,
        login_lockout: Duration::from_secs(60),
        ..Tuning::default()
    });
    for _ in 0..3 {
        assert!(server.ssh("rw", "đoán-mò-12345").await.is_none());
    }
    // Đúng mật khẩu cũng không vào được khi địa chỉ đang bị khóa, kể cả kết nối mới.
    assert!(server.ssh("rw", PASSWORD).await.is_none());
    assert_eq!(
        server.core.admit("127.0.0.1:1".parse().unwrap()),
        Err(Rejection::AddressBlocked)
    );
    server.core.limiter.clear();
    assert!(server.ssh("rw", PASSWORD).await.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_sftp_subsystem_is_available() {
    let server = Server::start().await;
    let handle = server.ssh("rw", PASSWORD).await.unwrap();

    let mut shell = handle.channel_open_session().await.unwrap();
    shell.request_shell(true).await.unwrap();
    assert!(matches!(shell.wait().await, Some(ChannelMsg::Failure)));

    let mut exec = handle.channel_open_session().await.unwrap();
    exec.exec(true, "cmd /c whoami").await.unwrap();
    assert!(matches!(exec.wait().await, Some(ChannelMsg::Failure)));

    let mut other = handle.channel_open_session().await.unwrap();
    other.request_subsystem(true, "netconf").await.unwrap();
    assert!(matches!(other.wait().await, Some(ChannelMsg::Failure)));

    assert!(handle
        .channel_open_direct_tcpip("127.0.0.1", 445, "127.0.0.1", 50000)
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_is_published_on_close_and_downloads_match() {
    let mut server = Server::start().await;
    let (_ssh, sftp) = server.sftp("rw").await;
    let root = server.roots["rw"].clone();
    let data = pattern(300_000);
    let path = "/Thư mục dự án/Báo cáo quý 3 – bản cuối.bin";
    sftp.mkdir("/Thư mục dự án", FileAttributes::empty())
        .await
        .unwrap();

    let handle = sftp
        .open(path, WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 0, data[..150_000].to_vec())
        .await
        .unwrap();
    // Trong lúc đang tải: tên đích chưa có trên đĩa, chỉ có tệp tạm bị ẩn khỏi danh sách.
    let on_disk = root
        .join("Thư mục dự án")
        .join("Báo cáo quý 3 – bản cuối.bin");
    assert!(!on_disk.exists());
    assert_eq!(staging_files(&root.join("Thư mục dự án")).len(), 1);
    assert_eq!(
        list(&sftp, "/Thư mục dự án").await,
        [("Báo cáo quý 3 – bản cuối.bin".to_string(), 150_000)]
    );
    sftp.write(handle.clone(), 150_000, data[150_000..].to_vec())
        .await
        .unwrap();
    sftp.close(handle).await.unwrap();

    assert_eq!(sha(&std::fs::read(&on_disk).unwrap()), sha(&data));
    assert!(staging_files(&root.join("Thư mục dự án")).is_empty());
    let record = server.finished().await;
    assert_eq!(
        (
            record.direction,
            record.status,
            record.bytes,
            record.path.as_str()
        ),
        (Direction::Upload, TransferStatus::Completed, 300_000, path)
    );

    assert_eq!(sha(&download(&sftp, path).await), sha(&data));
    let record = server.finished().await;
    assert_eq!(
        (record.direction, record.status, record.total_bytes),
        (
            Direction::Download,
            TransferStatus::Completed,
            Some(300_000)
        )
    );
    // Tệp tạm không thể bị gọi tên trực tiếp.
    assert_eq!(
        code(sftp.stat("/.~fyle-0123456789abcdef.part").await),
        StatusCode::NoSuchFile
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn read_only_accounts_cannot_change_anything() {
    let server = Server::start().await;
    std::fs::write(server.roots["ro"].join("có sẵn.txt"), b"data").unwrap();
    std::fs::create_dir(server.roots["ro"].join("thư mục")).unwrap();
    let (_ssh, sftp) = server.sftp("ro").await;

    assert_eq!(download(&sftp, "/có sẵn.txt").await, b"data");
    let denied = StatusCode::PermissionDenied;
    assert_eq!(
        code(
            sftp.open("/mới.txt", WRITE_NEW, FileAttributes::empty())
                .await
        ),
        denied
    );
    assert_eq!(
        code(
            sftp.open("/có sẵn.txt", OpenFlags::WRITE, FileAttributes::empty())
                .await
        ),
        denied
    );
    assert_eq!(
        code(
            sftp.open(
                "/có sẵn.txt",
                OpenFlags::READ | OpenFlags::APPEND,
                FileAttributes::empty()
            )
            .await
        ),
        denied
    );
    assert_eq!(
        code(sftp.mkdir("/x", FileAttributes::empty()).await),
        denied
    );
    assert_eq!(code(sftp.remove("/có sẵn.txt").await), denied);
    assert_eq!(code(sftp.rmdir("/thư mục").await), denied);
    assert_eq!(code(sftp.rename("/có sẵn.txt", "/khác.txt").await), denied);
    assert_eq!(
        code(sftp.posix_rename("/có sẵn.txt", "/khác.txt").await),
        denied
    );
    let mut attrs = FileAttributes::empty();
    attrs.size = Some(0);
    assert_eq!(code(sftp.setstat("/có sẵn.txt", attrs).await), denied);
    assert_eq!(
        std::fs::read(server.roots["ro"].join("có sẵn.txt")).unwrap(),
        b"data"
    );
    assert_eq!(list(&sftp, "/").await.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn accounts_are_confined_to_their_own_folder() {
    let server = Server::start().await;
    std::fs::write(server.roots["rw"].join("bí mật.txt"), b"secret").unwrap();
    let (_ssh, sftp) = server.sftp("ro").await;

    assert!(list(&sftp, "/").await.is_empty());
    let root = sftp.realpath("/../../..").await.unwrap();
    assert_eq!(root.files[0].filename.to_string(), "/");
    let outside = server.roots["rw"].join("bí mật.txt");
    let attempts = [
        "/../rw/bí mật.txt".to_string(),
        "../rw/bí mật.txt".to_string(),
        outside.display().to_string(),
        format!("/{}", outside.display()),
        outside.display().to_string().replace('\\', "/"),
        "\\\\127.0.0.1\\c$\\Windows\\win.ini".to_string(),
        "/bí mật.txt::$DATA".to_string(),
        "/NUL".to_string(),
    ];
    for path in attempts {
        let opened = sftp
            .open(path.clone(), OpenFlags::READ, FileAttributes::empty())
            .await;
        assert!(opened.is_err(), "{path} must not be readable");
        assert!(
            sftp.stat(path.clone()).await.is_err(),
            "{path} must not be visible"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_target_and_competing_writers() {
    let server = Server::start().await;
    let (_a, first) = server.sftp("rw").await;
    let (_b, second) = server.sftp("rw2").await;
    let on_disk = server.roots["rw"].join("chung.bin");
    upload(&first, "/chung.bin", b"old version").await;

    // Ghi đè: bản cũ còn nguyên cho tới khi đóng tệp, kể cả với tài khoản khác.
    let handle = first
        .open("/chung.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    first
        .write(handle.clone(), 0, b"new".to_vec())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"old version");
    assert_eq!(download(&second, "/chung.bin").await, b"old version");
    // Tài khoản đang tải thấy bản của chính mình.
    assert_eq!(first.stat("/chung.bin").await.unwrap().attrs.size, Some(3));

    // Phiên khác (kể cả tài khoản khác cùng thư mục) không ghi cùng đích được.
    for flags in [WRITE_NEW, OpenFlags::WRITE] {
        assert_eq!(
            code(
                second
                    .open("/chung.bin", flags, FileAttributes::empty())
                    .await
            ),
            StatusCode::Failure
        );
    }
    assert_eq!(code(second.remove("/chung.bin").await), StatusCode::Failure);
    first.close(handle).await.unwrap();
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"new");

    // Tạo độc quyền thất bại khi đích đã có.
    let exclusive = WRITE_NEW | OpenFlags::EXCLUDE;
    assert_eq!(
        code(
            second
                .open("/chung.bin", exclusive, FileAttributes::empty())
                .await
        ),
        StatusCode::Failure
    );
    // Mở ghi không TRUNCATE trên tệp đã có là ghi tại chỗ.
    let handle = second
        .open("/chung.bin", OpenFlags::WRITE, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    second
        .write(handle.clone(), 3, b"+tail".to_vec())
        .await
        .unwrap();
    second.close(handle).await.unwrap();
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"new+tail");
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_upload_resumes_from_its_offset() {
    let mut server = Server::start().await;
    let data = pattern(200_000);
    let on_disk = server.roots["rw"].join("lớn.bin");
    {
        let (ssh, sftp) = server.sftp("rw").await;
        let handle = sftp
            .open("/lớn.bin", WRITE_NEW, FileAttributes::empty())
            .await
            .unwrap()
            .handle;
        sftp.write(handle, 0, data[..80_000].to_vec())
            .await
            .unwrap();
        // Mất kết nối: không có lệnh đóng tệp.
        drop(sftp);
        drop(ssh);
    }
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.reason_code.as_deref(), record.bytes),
        (TransferStatus::Interrupted, Some("connection_lost"), 80_000)
    );
    server.settle().await;
    assert!(
        !on_disk.exists(),
        "an interrupted upload must not publish the final name"
    );
    assert_eq!(server.core.uploads.waiting_count(), 1);

    // Tài khoản khác cùng thư mục không thấy bản dở; tài khoản đang tải thì thấy.
    let (other_ssh, other) = server.sftp("rw2").await;
    assert!(list(&other, "/").await.is_empty());
    assert_eq!(code(other.stat("/lớn.bin").await), StatusCode::NoSuchFile);
    drop(other);
    drop(other_ssh);

    let (_ssh, sftp) = server.sftp("rw").await;
    assert_eq!(list(&sftp, "/").await, [("lớn.bin".to_string(), 80_000)]);
    // Luồng tiếp tục kiểu PuTTY/FileZilla: mở ghi không tạo mới, hỏi kích thước rồi ghi tiếp.
    let handle = sftp
        .open("/lớn.bin", OpenFlags::WRITE, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    let offset = sftp
        .fstat(handle.clone())
        .await
        .unwrap()
        .attrs
        .size
        .unwrap();
    assert_eq!(offset, 80_000);
    sftp.write(handle.clone(), offset, data[80_000..].to_vec())
        .await
        .unwrap();
    sftp.close(handle).await.unwrap();

    assert_eq!(sha(&std::fs::read(&on_disk).unwrap()), sha(&data));
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.start_offset, record.bytes),
        (TransferStatus::Completed, 80_000, 120_000)
    );
    assert_eq!(server.core.uploads.waiting_count(), 0);
    assert!(staging_files(&server.roots["rw"]).is_empty());

    // Tải lại từ đầu (TRUNCATE) sau một lần dở thì bỏ phần dở cũ.
    let handle = sftp
        .open("/khác.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle, 0, vec![1; 10]).await.unwrap();
    drop(sftp);
    drop(_ssh);
    server.finished().await;
    server.settle().await;
    let (_ssh, sftp) = server.sftp("rw").await;
    upload(&sftp, "/khác.bin", b"fresh").await;
    assert_eq!(
        std::fs::read(server.roots["rw"].join("khác.bin")).unwrap(),
        b"fresh"
    );
    assert_eq!(server.core.uploads.waiting_count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_semantics_and_cleanup_of_hidden_partials() {
    let mut server = Server::start().await;
    let (ssh, sftp) = server.sftp("rw").await;
    upload(&sftp, "/a.filepart", b"A").await;
    upload(&sftp, "/b.txt", b"B").await;
    server.finished().await;
    server.finished().await;

    assert_eq!(
        code(sftp.rename("/a.filepart", "/b.txt").await),
        StatusCode::Failure
    );
    sftp.posix_rename("/a.filepart", "/b.txt").await.unwrap();
    assert_eq!(
        std::fs::read(server.roots["rw"].join("b.txt")).unwrap(),
        b"A"
    );
    let renamed = loop {
        if let Some(CoreEvent::Renamed { from, to, .. }) = server.events.recv().await {
            break (from, to);
        }
    };
    assert_eq!(renamed, ("/a.filepart".to_string(), "/b.txt".to_string()));
    assert_eq!(
        code(sftp.rename("/", "/x").await),
        StatusCode::PermissionDenied
    );

    // Thư mục chỉ còn bản tải dở (máy khách thấy rỗng) vẫn xóa được.
    sftp.mkdir("/tạm", FileAttributes::empty()).await.unwrap();
    let handle = sftp
        .open("/tạm/dở.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle, 0, vec![7; 100]).await.unwrap();
    drop(sftp);
    drop(ssh);
    server.finished().await;
    server.settle().await;
    let (_ssh, sftp) = server.sftp("rw2").await;
    assert!(list(&sftp, "/tạm").await.is_empty());
    sftp.rmdir("/tạm").await.unwrap();
    assert!(!server.roots["rw"].join("tạm").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn account_changes_apply_to_open_sessions() {
    let mut server = Server::start().await;
    let (_ssh, sftp) = server.sftp("rw").await;
    let handle = sftp
        .open("/đang tải.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 0, vec![1; 1000]).await.unwrap();

    // Hạ quyền: lần ghi kế tiếp bị từ chối và tệp không được công bố.
    let mut account = (*server.core.accounts.get(1).unwrap()).clone();
    account.access = Access::ReadOnly;
    server.core.accounts.upsert(account.clone());
    assert_eq!(
        code(sftp.write(handle.clone(), 1000, vec![2; 10]).await),
        StatusCode::PermissionDenied
    );
    assert_eq!(code(sftp.close(handle).await), StatusCode::Failure);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.reason_code.as_deref()),
        (TransferStatus::Failed, Some("permission_revoked"))
    );
    assert!(!server.roots["rw"].join("đang tải.bin").exists());

    // Tắt tài khoản: mọi thao tác của phiên đang mở bị từ chối.
    account.enabled = false;
    server.core.accounts.upsert(account);
    assert_eq!(code(sftp.stat("/").await), StatusCode::PermissionDenied);
    assert_eq!(code(sftp.opendir("/").await), StatusCode::PermissionDenied);
}

#[tokio::test(flavor = "multi_thread")]
async fn pipelined_download_does_not_stall() {
    let mut server = Server::start().await;
    let data = pattern(48 * 1024 * 1024);
    std::fs::write(server.roots["ro"].join("lớn.bin"), &data).unwrap();
    let (_ssh, sftp) = server.sftp("ro").await;
    let handle: SftpHandle = sftp
        .open("/lớn.bin", OpenFlags::READ, FileAttributes::empty())
        .await
        .unwrap()
        .handle;

    // Gửi dồn toàn bộ yêu cầu đọc trước khi nhận phản hồi nào, như máy khách thật.
    let chunk = 255 * 1024u32;
    let sftp = Arc::new(sftp);
    let mut pending = Vec::new();
    for offset in (0..data.len() as u64).step_by(chunk as usize) {
        let (sftp, handle) = (sftp.clone(), handle.clone());
        pending.push(tokio::spawn(async move {
            (offset, sftp.read(handle, offset, chunk).await.unwrap().data)
        }));
    }
    let mut received = vec![0u8; data.len()];
    tokio::time::timeout(Duration::from_secs(60), async {
        for task in pending {
            let (offset, bytes) = task.await.unwrap();
            received[offset as usize..offset as usize + bytes.len()].copy_from_slice(&bytes);
        }
    })
    .await
    .expect("pipelined reads must not deadlock");
    assert_eq!(sha(&received), sha(&data));
    sftp.close(handle).await.unwrap();
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
}

#[tokio::test(flavor = "multi_thread")]
async fn killing_a_session_finishes_its_transfers_with_the_reason() {
    let mut server = Server::start().await;
    std::fs::write(server.roots["ro"].join("f.bin"), pattern(500_000)).unwrap();
    let (_ssh, sftp) = server.sftp("ro").await;
    let handle = sftp
        .open("/f.bin", OpenFlags::READ, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.read(handle, 0, 1000).await.unwrap();
    assert_eq!(server.core.registry.transfer_count(), 1);

    assert_eq!(server.core.disconnect_all(EndReason::ServerStopped), 1);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.reason_code.as_deref(), record.bytes),
        (TransferStatus::Interrupted, Some("server_stopped"), 1000)
    );
    server.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connection_limit_idle_reaping_and_extensions() {
    let server = Server::start().await;
    server.core.set_tuning(Tuning {
        max_connections: 1,
        idle_timeout: Duration::from_millis(200),
        login_max_failures: 0,
        ..Tuning::default()
    });
    let (_ssh, sftp) = server.sftp("rw").await;
    assert_eq!(
        server.core.admit("127.0.0.1:2".parse().unwrap()),
        Err(Rejection::TooManyConnections)
    );

    let limits = sftp.limits().await.unwrap();
    assert_eq!(
        (limits.max_read_len, limits.max_packet_len),
        (255 * 1024, 256 * 1024)
    );
    let space = sftp.statvfs("/").await.unwrap();
    assert!(space.blocks > 0 && space.blocks_avail <= space.blocks);
    let handle = sftp
        .open("/sync.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 0, vec![9; 10]).await.unwrap();
    sftp.fsync(handle.clone()).await.unwrap();
    sftp.close(handle).await.unwrap();

    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(server.core.reap_idle(), 1);
    server.settle().await;
    assert!(server.core.admit("127.0.0.1:2".parse().unwrap()).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn ssh_keys_log_in_only_for_the_account_that_lists_them() {
    use russh::keys::PrivateKeyWithHashAlg;
    let mut server = Server::start().await;
    let key = Arc::new(hostkey::generate().unwrap());
    let stranger = Arc::new(hostkey::generate().unwrap());
    let fingerprint = hostkey::fingerprint_of(key.public_key());

    // Dòng khóa công khai dán vào được chuẩn hóa và cho cùng fingerprint.
    let line = format!("{} ghi-chu@may", key.public_key().to_openssh().unwrap());
    let parsed = hostkey::parse_user_key(&line).unwrap();
    assert_eq!(
        (parsed.fingerprint.as_str(), parsed.algorithm.as_str()),
        (fingerprint.as_str(), "ssh-ed25519")
    );
    assert!(hostkey::parse_user_key("ssh-ed25519 khong-phai-base64").is_err());

    let mut account = (*server.core.accounts.get(1).unwrap()).clone();
    account.key_fingerprints = vec![fingerprint];
    server.core.accounts.upsert(account.clone());

    let login = |user: &'static str, key: Arc<russh::keys::PrivateKey>| {
        let addr = server.addr;
        async move {
            let config = Arc::new(client::Config::default());
            let mut handle = client::connect(config, addr, Client).await.unwrap();
            let auth = handle
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, None))
                .await
                .unwrap();
            auth.success().then_some(handle)
        }
    };
    // Khóa được cấp cho `rw`: vào được `rw`, không vào được tài khoản khác.
    let handle = login("rw", key.clone())
        .await
        .expect("the listed key must log in");
    let channel = handle.channel_open_session().await.unwrap();
    channel.request_subsystem(true, "sftp").await.unwrap();
    assert!(login("ro", key.clone()).await.is_none());
    assert!(login("rw", stranger).await.is_none());
    // Khóa lạ bị từ chối lặng lẽ: không sinh sự kiện đăng nhập sai nào.
    let failures = std::iter::from_fn(|| server.events.try_recv().ok())
        .filter(|event| matches!(event, CoreEvent::LoginFailed { .. }))
        .count();
    assert_eq!(failures, 0);

    // Mật khẩu vẫn dùng được song song; gỡ khóa thì khóa đó hết hiệu lực; tắt tài khoản thì không vào được.
    assert!(server.ssh("rw", PASSWORD).await.is_some());
    account.key_fingerprints.clear();
    server.core.accounts.upsert(account.clone());
    assert!(login("rw", key.clone()).await.is_none());
    account.key_fingerprints = vec![hostkey::fingerprint_of(key.public_key())];
    account.enabled = false;
    server.core.accounts.upsert(account);
    assert!(login("rw", key).await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn account_limits_apply_to_sftp_sessions() {
    use fyle_core::limits::{parse_ip_list, Limits};
    use fyle_core::registry::now_ms;
    use russh::keys::PrivateKeyWithHashAlg;
    use std::time::Instant;

    let mut server = Server::start().await;
    let core = server.core.clone();
    let modify = move |change: &dyn Fn(&mut Account)| {
        let mut account = (*core.accounts.get(1).unwrap()).clone();
        change(&mut account);
        core.accounts.upsert(account);
    };
    let root = server.roots["rw"].clone();

    // ----- Hạn mức dung lượng: 100 000 byte, thư mục đang trống -----
    modify(&|account| account.limits.quota_bytes = Some(100_000));
    let (_ssh, sftp) = server.sftp("rw").await;
    upload(&sftp, "/vừa.bin", &pattern(60_000)).await;
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    // Còn 40 000 byte: khối 32 000 đầu tiên được nhận, khối thứ hai bị từ chối.
    let handle = sftp
        .open("/quá.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 0, vec![7; 32_000])
        .await
        .unwrap();
    match sftp.write(handle.clone(), 32_000, vec![7; 32_000]).await {
        Err(SftpError::Status(status)) => {
            assert_eq!(status.status_code, StatusCode::Failure);
            assert!(status.error_message.contains("storage quota"), "{status:?}");
        }
        other => panic!("expected a quota failure, got {other:?}"),
    }
    assert_eq!(code(sftp.close(handle).await), StatusCode::Failure);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.reason_code.as_deref(), record.bytes),
        (TransferStatus::Failed, Some("quota_exceeded"), 32_000)
    );
    assert!(!root.join("quá.bin").exists());
    // Lấp đầy đúng phần còn lại, rồi mọi lượt mở tệp để ghi đều bị từ chối.
    upload(&sftp, "/đầy.bin", &pattern(8_000)).await;
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    match sftp
        .open("/thêm.bin", WRITE_NEW, FileAttributes::empty())
        .await
    {
        Err(SftpError::Status(status)) => {
            assert_eq!(status.status_code, StatusCode::Failure);
            assert!(status.error_message.contains("storage quota"), "{status:?}");
        }
        other => panic!("expected a quota failure, got {other:?}"),
    }
    // Đọc và xóa vẫn được; xóa bớt thì ghi lại được.
    assert_eq!(download(&sftp, "/vừa.bin").await.len(), 60_000);
    server.finished().await;
    sftp.remove("/vừa.bin").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    upload(&sftp, "/sau-khi-xóa.bin", &pattern(50_000)).await;
    assert_eq!(server.finished().await.status, TransferStatus::Completed);

    // ----- Giới hạn tốc độ: 100 000 byte/giây mỗi chiều -----
    modify(&|account| {
        account.limits = Limits {
            max_upload_bps: Some(100_000),
            max_download_bps: Some(100_000),
            ..Limits::default()
        }
    });
    let content = pattern(250_000);
    std::fs::write(root.join("chậm.bin"), &content).unwrap();
    let started = Instant::now();
    assert_eq!(sha(&download(&sftp, "/chậm.bin").await), sha(&content));
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(1500) && took < Duration::from_secs(8),
        "download took {took:?}"
    );
    let started = Instant::now();
    upload(&sftp, "/chậm-lên.bin", &content).await;
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(1500) && took < Duration::from_secs(8),
        "upload took {took:?}"
    );
    assert_eq!(
        sha(&std::fs::read(root.join("chậm-lên.bin")).unwrap()),
        sha(&content)
    );
    server.finished().await;
    server.finished().await;

    // ----- Địa chỉ được phép: áp dụng cho cả mật khẩu lẫn khóa SSH -----
    let key = Arc::new(hostkey::generate().unwrap());
    let fingerprint = hostkey::fingerprint_of(key.public_key());
    modify(&|account| {
        account.key_fingerprints = vec![fingerprint.clone()];
        account.limits = Limits {
            allowed_ips: parse_ip_list("10.0.0.0/8").unwrap(),
            ..Limits::default()
        };
    });
    let key_login = |key: Arc<russh::keys::PrivateKey>| {
        let addr = server.addr;
        async move {
            let config = Arc::new(client::Config::default());
            let mut handle = client::connect(config, addr, Client).await.unwrap();
            let auth = handle
                .authenticate_publickey("rw", PrivateKeyWithHashAlg::new(key, None))
                .await
                .unwrap();
            auth.success()
        }
    };
    while server.events.try_recv().is_ok() {}
    assert!(server.ssh("rw", PASSWORD).await.is_none());
    assert!(!key_login(key.clone()).await);
    let failures: Vec<LoginFailure> = std::iter::from_fn(|| server.events.try_recv().ok())
        .filter_map(|event| match event {
            CoreEvent::LoginFailed { failure, .. } => Some(failure),
            _ => None,
        })
        .collect();
    assert_eq!(
        failures,
        [
            LoginFailure::AddressNotAllowed,
            LoginFailure::AddressNotAllowed
        ]
    );
    // Phiên đang mở từ địa chỉ không còn được phép bị ngắt ở lượt kiểm tra kế tiếp.
    assert_eq!(server.core.reap_idle(), 1);
    server.settle().await;
    modify(&|account| account.limits.allowed_ips = parse_ip_list("127.0.0.1, ::1").unwrap());
    assert!(key_login(key).await);
    server.settle().await;

    // ----- Hạn dùng -----
    modify(&|account| {
        account.limits = Limits {
            expires_at_ms: Some(now_ms() + 400),
            ..Limits::default()
        }
    });
    let (_ssh, sftp) = server.sftp("rw").await;
    sftp.stat("/").await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    while server.events.try_recv().is_ok() {}
    // Thao tác đầu tiên sau hạn dùng bị từ chối và phiên bị ngắt với lý do hết hạn.
    assert!(sftp.stat("/").await.is_err());
    server.settle().await;
    assert!(server.ssh("rw", PASSWORD).await.is_none());
    let events: Vec<CoreEvent> = std::iter::from_fn(|| server.events.try_recv().ok()).collect();
    assert!(events.iter().any(|event| matches!(
        event,
        CoreEvent::SessionClosed {
            reason: Some(EndReason::AccountExpired),
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        CoreEvent::LoginFailed {
            failure: LoginFailure::AccountExpired,
            ..
        }
    )));
}

#[tokio::test(flavor = "multi_thread")]
async fn extra_folders_appear_under_the_root_with_their_own_access() {
    use fyle_core::accounts::Mount;
    use fyle_core::limits::Limits;

    let mut server = Server::start().await;
    let root = server.roots["rw"].clone();
    let base = root.parent().unwrap().to_path_buf();
    let (archive, inbox) = (base.join("lưu trữ"), base.join("hộp thư"));
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(archive.join("năm 2024.txt"), b"du lieu cu").unwrap();
    std::fs::write(root.join("ở gốc.txt"), b"goc").unwrap();
    // Một thư mục thật trùng tên với thư mục bổ sung bị che đi.
    std::fs::create_dir_all(root.join("Lưu trữ")).unwrap();
    std::fs::write(root.join("Lưu trữ").join("bị che.txt"), b"x").unwrap();

    let core = server.core.clone();
    let modify = move |change: &dyn Fn(&mut Account)| {
        let mut account = (*core.accounts.get(1).unwrap()).clone();
        change(&mut account);
        core.accounts.upsert(account);
    };
    modify(&|account| {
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
    });
    let (_ssh, sftp) = server.sftp("rw").await;
    let (denied, failure) = (StatusCode::PermissionDenied, StatusCode::Failure);
    let mode = |attrs: FileAttributes| attrs.permissions.unwrap() & 0o777;

    // Thư mục gốc gồm nội dung thư mục chính và hai thư mục bổ sung.
    let names: Vec<String> = list(&sftp, "/")
        .await
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["Hộp thư", "Lưu trữ", "ở gốc.txt"]);
    // Tên thư mục bổ sung không phân biệt hoa thường; nội dung là của thư mục được gắn.
    assert_eq!(
        list(&sftp, "/lưu TRỮ").await,
        [("năm 2024.txt".to_string(), 10)]
    );
    let archive_attrs = sftp.stat("/Lưu trữ").await.unwrap().attrs;
    assert!(archive_attrs.is_dir());
    assert_eq!(mode(archive_attrs), 0o555);
    assert_eq!(mode(sftp.stat("/Hộp thư").await.unwrap().attrs), 0o755);
    assert_eq!(
        code(sftp.stat("/Lưu trữ/bị che.txt").await),
        StatusCode::NoSuchFile
    );

    // Thư mục chỉ đọc: tải xuống được, mọi thay đổi bị từ chối.
    assert_eq!(
        download(&sftp, "/Lưu trữ/năm 2024.txt").await,
        b"du lieu cu"
    );
    let record = server.finished().await;
    assert_eq!(record.path, "/Lưu trữ/năm 2024.txt");
    assert_eq!(
        record.real_path,
        archive.join("năm 2024.txt").display().to_string()
    );
    let refused = sftp.open("/Lưu trữ/mới.txt", WRITE_NEW, FileAttributes::empty());
    assert_eq!(code(refused.await), denied);
    assert_eq!(code(sftp.remove("/Lưu trữ/năm 2024.txt").await), denied);
    assert_eq!(
        code(
            sftp.mkdir("/Lưu trữ/thư mục con", FileAttributes::empty())
                .await
        ),
        denied
    );
    assert_eq!(
        code(sftp.rename("/Lưu trữ/năm 2024.txt", "/Lưu trữ/x.txt").await),
        denied
    );

    // Thư mục đọc/ghi: tệp nằm trong thư mục Windows của thư mục bổ sung.
    let data = pattern(70_000);
    upload(&sftp, "/Hộp thư/báo cáo.bin", &data).await;
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.path.as_str()),
        (TransferStatus::Completed, "/Hộp thư/báo cáo.bin")
    );
    assert_eq!(
        record.real_path,
        inbox.join("báo cáo.bin").display().to_string()
    );
    assert_eq!(std::fs::read(inbox.join("báo cáo.bin")).unwrap(), data);
    assert!(!root.join("Hộp thư").exists());

    // Chính thư mục bổ sung không xóa, đổi tên hay ghi đè được; không tạo được thư mục trùng tên.
    assert_eq!(code(sftp.rmdir("/Hộp thư").await), denied);
    assert_eq!(code(sftp.rename("/Hộp thư", "/Khác").await), denied);
    assert_eq!(code(sftp.rename("/ở gốc.txt", "/Hộp thư").await), denied);
    assert_eq!(
        code(sftp.mkdir("/hộp thư", FileAttributes::empty()).await),
        failure
    );
    assert_eq!(code(sftp.remove("/Hộp thư").await), failure);
    assert!(inbox.is_dir() && root.join("ở gốc.txt").exists());

    // Đổi tên trong cùng một thư mục thì được; chuyển giữa hai thư mục thì không.
    sftp.rename("/Hộp thư/báo cáo.bin", "/Hộp thư/đã nhận.bin")
        .await
        .unwrap();
    assert!(inbox.join("đã nhận.bin").exists());
    match sftp.rename("/Hộp thư/đã nhận.bin", "/đã nhận.bin").await {
        Err(SftpError::Status(status)) => {
            assert_eq!(status.status_code, failure);
            assert!(status.error_message.contains("shared folder"), "{status:?}");
        }
        other => panic!("expected a cross-folder failure, got {other:?}"),
    }
    assert!(inbox.join("đã nhận.bin").exists() && !root.join("đã nhận.bin").exists());

    // Bản tải dở trong thư mục bổ sung được giữ lại và tiếp tục được.
    let large = pattern(120_000);
    let handle = sftp
        .open("/Hộp thư/lớn.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle, 0, large[..50_000].to_vec())
        .await
        .unwrap();
    drop(sftp);
    drop(_ssh);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.bytes),
        (TransferStatus::Interrupted, 50_000)
    );
    server.settle().await;
    assert!(!inbox.join("lớn.bin").exists());
    let (_ssh, sftp) = server.sftp("rw").await;
    assert!(list(&sftp, "/Hộp thư")
        .await
        .contains(&("lớn.bin".to_string(), 50_000)));
    let handle = sftp
        .open(
            "/Hộp thư/lớn.bin",
            OpenFlags::WRITE,
            FileAttributes::empty(),
        )
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 50_000, large[50_000..].to_vec())
        .await
        .unwrap();
    sftp.close(handle).await.unwrap();
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.start_offset),
        (TransferStatus::Completed, 50_000)
    );
    assert_eq!(
        sha(&std::fs::read(inbox.join("lớn.bin")).unwrap()),
        sha(&large)
    );
    sftp.remove("/Hộp thư/lớn.bin").await.unwrap();

    // Quyền của thư mục bổ sung bị hạ trong lúc đang tải lên: lần ghi kế tiếp bị từ chối.
    let handle = sftp
        .open("/Hộp thư/đang tải.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    sftp.write(handle.clone(), 0, vec![1; 1000]).await.unwrap();
    modify(&|account| account.mounts[1].access = Access::ReadOnly);
    assert_eq!(
        code(sftp.write(handle.clone(), 1000, vec![2; 10]).await),
        denied
    );
    assert_eq!(code(sftp.close(handle).await), failure);
    let record = server.finished().await;
    assert_eq!(
        (record.status, record.reason_code.as_deref()),
        (TransferStatus::Failed, Some("permission_revoked"))
    );
    assert!(!inbox.join("đang tải.bin").exists());
    // Thư mục chính vẫn ghi được như cũ.
    upload(&sftp, "/vẫn ghi được.bin", &data[..10]).await;
    assert_eq!(server.finished().await.status, TransferStatus::Completed);

    // Hạn mức tính gộp trên mọi thư mục của tài khoản: riêng từng thư mục chưa chạm
    // 100 000 byte, nhưng cộng lại thì vượt.
    modify(&|account| {
        account.mounts[1].access = Access::ReadWrite;
        account.limits = Limits {
            quota_bytes: Some(100_000),
            ..Limits::default()
        };
    });
    upload(&sftp, "/thêm ở gốc.bin", &data[..20_000]).await;
    assert_eq!(server.finished().await.status, TransferStatus::Completed);
    let handle = sftp
        .open("/Hộp thư/vượt.bin", WRITE_NEW, FileAttributes::empty())
        .await
        .unwrap()
        .handle;
    match sftp.write(handle.clone(), 0, data[..20_000].to_vec()).await {
        Err(SftpError::Status(status)) => {
            assert_eq!(status.status_code, failure);
            assert!(status.error_message.contains("storage quota"), "{status:?}");
        }
        other => panic!("expected a quota failure, got {other:?}"),
    }
    assert_eq!(code(sftp.close(handle).await), failure);
    assert!(!inbox.join("vượt.bin").exists());
}
