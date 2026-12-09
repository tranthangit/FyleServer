//! Kiểm thử sandbox hệ thống tệp trên NTFS thật.

use super::*;
use std::os::windows::fs::FileExt;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn vp(raw: &str) -> VPath {
    VPath::parse(raw).unwrap()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
    sandbox: Sandbox,
}

/// Tạo `root` (thư mục được chia sẻ) và `outside` (nằm ngoài, chứa bí mật).
fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let base = canonical_root_path(tmp.path()).expect("temp dir must be accessible");
    let root = base.join("root");
    let outside = base.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), b"OUTSIDE").unwrap();
    let sandbox = Sandbox::new(&root);
    Fixture {
        _tmp: tmp,
        root,
        outside,
        sandbox,
    }
}

fn junction(link: &Path, target: &Path) {
    let output = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "mklink /J failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn read_all(file: &File) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let n = file.seek_read(&mut buffer, data.len() as u64).unwrap();
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..n]);
    }
    data
}

fn write_new(sandbox: &Sandbox, path: &str, data: &[u8]) {
    let file = sandbox.create_new_file(&vp(path)).unwrap();
    file.seek_write(data, 0).unwrap();
}

fn kind<T>(result: FsResult<T>) -> FsErrorKind {
    match result {
        Ok(_) => panic!("operation must fail"),
        Err(error) => error.kind,
    }
}

fn list_names(sandbox: &Sandbox, path: &str) -> Vec<String> {
    let mut reader = sandbox.open_dir(&vp(path)).unwrap();
    let mut names = Vec::new();
    loop {
        let batch = reader.next_batch().unwrap();
        if batch.is_empty() {
            break;
        }
        names.extend(batch.into_iter().map(|entry| entry.name));
    }
    names.sort();
    names
}

#[test]
fn create_write_publish_read_remove() {
    let fx = fixture();
    let staging = vp("/.~fyle-00000000000000aa.part");
    let file = fx.sandbox.create_new_file(&staging).unwrap();
    file.seek_write(b"hello ", 0).unwrap();
    file.seek_write(b"world", 6).unwrap();
    // Tên cuối chưa xuất hiện cho tới khi công bố.
    assert_eq!(
        kind(fx.sandbox.stat(&vp("/greeting.txt"))),
        FsErrorKind::NotFound
    );
    publish(&file, "greeting.txt", false).unwrap();
    drop(file);

    assert_eq!(kind(fx.sandbox.stat(&staging)), FsErrorKind::NotFound);
    let meta = fx.sandbox.stat(&vp("/greeting.txt")).unwrap();
    assert_eq!(meta.size, 11);
    assert!(!meta.is_dir());
    let (reader, _) = fx.sandbox.open_read(&vp("/greeting.txt")).unwrap();
    assert_eq!(read_all(&reader), b"hello world");
    drop(reader);

    fx.sandbox.remove_file(&vp("/greeting.txt")).unwrap();
    assert_eq!(
        kind(fx.sandbox.stat(&vp("/greeting.txt"))),
        FsErrorKind::NotFound
    );
    assert!(list_names(&fx.sandbox, "/").is_empty());
}

#[test]
fn root_itself_can_be_inspected() {
    let fx = fixture();
    let meta = fx.sandbox.stat(&VPath::root()).unwrap();
    assert!(meta.is_dir());
    assert_eq!(
        kind(fx.sandbox.remove_dir(&VPath::root())),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.remove_file(&VPath::root())),
        FsErrorKind::IsADirectory
    );
    assert_eq!(
        kind(fx.sandbox.create_dir(&VPath::root())),
        FsErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(fx.sandbox.open_read(&VPath::root())),
        FsErrorKind::IsADirectory
    );
    let space = fx.sandbox.disk_space().unwrap();
    assert!(space.total > 0 && space.free <= space.total);
}

#[test]
fn junction_inside_root_cannot_be_traversed() {
    let fx = fixture();
    junction(&fx.root.join("j"), &fx.outside);
    write_new(&fx.sandbox, "/inside.txt", b"inside");

    // Bản thân Windows cho phép đi qua junction; đây là điều sandbox phải chặn.
    assert_eq!(
        std::fs::read(fx.root.join("j").join("secret.txt")).unwrap(),
        b"OUTSIDE"
    );

    let secret = vp("/j/secret.txt");
    assert_eq!(kind(fx.sandbox.stat(&secret)), FsErrorKind::Blocked);
    assert_eq!(kind(fx.sandbox.open_read(&secret)), FsErrorKind::Blocked);
    assert_eq!(
        kind(fx.sandbox.open_write_existing(&secret, true)),
        FsErrorKind::Blocked
    );
    assert_eq!(kind(fx.sandbox.remove_file(&secret)), FsErrorKind::Blocked);
    assert_eq!(
        kind(fx.sandbox.set_times(&secret, Some(1), Some(1))),
        FsErrorKind::Blocked
    );
    assert_eq!(kind(fx.sandbox.truncate(&secret, 0)), FsErrorKind::Blocked);
    assert_eq!(
        kind(fx.sandbox.create_new_file(&vp("/j/planted.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.create_dir(&vp("/j/planted-dir"))),
        FsErrorKind::Blocked
    );
    assert_eq!(kind(fx.sandbox.open_dir(&vp("/j"))), FsErrorKind::Blocked);
    assert_eq!(kind(fx.sandbox.stat(&vp("/j"))), FsErrorKind::Blocked);
    assert_eq!(kind(fx.sandbox.remove_dir(&vp("/j"))), FsErrorKind::Blocked);
    assert_eq!(
        kind(
            fx.sandbox
                .rename(&vp("/inside.txt"), &vp("/j/moved.txt"), true)
        ),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.rename(&secret, &vp("/stolen.txt"), true)),
        FsErrorKind::Blocked
    );

    // Bên ngoài không bị đụng tới.
    assert_eq!(
        std::fs::read(fx.outside.join("secret.txt")).unwrap(),
        b"OUTSIDE"
    );
    let mut outside_names: Vec<_> = std::fs::read_dir(&fx.outside)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    outside_names.sort();
    assert_eq!(outside_names, ["secret.txt"]);
    assert!(fx.root.join("inside.txt").exists());

    // Mục junction được đánh dấu là liên kết để tầng SFTP ẩn đi.
    let mut reader = fx.sandbox.open_dir(&VPath::root()).unwrap();
    let entries = reader.next_batch().unwrap();
    let link = entries.iter().find(|entry| entry.name == "j").unwrap();
    assert!(link.is_link());
    let plain = entries
        .iter()
        .find(|entry| entry.name == "inside.txt")
        .unwrap();
    assert!(!plain.is_link());
}

#[test]
fn symlinks_are_blocked_when_the_test_may_create_them() {
    let fx = fixture();
    let file_link = fx.root.join("link.txt");
    let dir_link = fx.root.join("linkdir");
    let made_file = std::os::windows::fs::symlink_file(fx.outside.join("secret.txt"), &file_link);
    let made_dir = std::os::windows::fs::symlink_dir(&fx.outside, &dir_link);
    if made_file.is_err() || made_dir.is_err() {
        eprintln!("skipped: creating symlinks needs Developer Mode or elevation");
        return;
    }
    assert_eq!(std::fs::read(&file_link).unwrap(), b"OUTSIDE");
    assert_eq!(
        kind(fx.sandbox.open_read(&vp("/link.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.stat(&vp("/link.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.open_write_existing(&vp("/link.txt"), false)),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.remove_file(&vp("/link.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.open_read(&vp("/linkdir/secret.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        kind(fx.sandbox.create_new_file(&vp("/linkdir/x.txt"))),
        FsErrorKind::Blocked
    );
    assert_eq!(
        std::fs::read(fx.outside.join("secret.txt")).unwrap(),
        b"OUTSIDE"
    );
}

/// Đổi qua lại liên tục giữa thư mục thật và junction cùng tên trong khi luồng
/// khác mở tệp bên dưới. Vì kernel phân giải tên trong một lời gọi duy nhất có
/// `OBJ_DONT_REPARSE`, không lần mở nào được phép trả về nội dung bên ngoài.
#[test]
fn swapping_a_directory_for_a_junction_never_leaks() {
    let fx = fixture();
    let real = fx.root.join("d_real");
    let link = fx.root.join("d_link");
    let live = fx.root.join("d");
    std::fs::create_dir(&real).unwrap();
    std::fs::write(real.join("secret.txt"), b"inside").unwrap();
    junction(&link, &fx.outside);

    let stop = Arc::new(AtomicBool::new(false));
    let swapper = {
        let stop = stop.clone();
        let (real, link, live) = (real.clone(), link.clone(), live.clone());
        std::thread::spawn(move || {
            let mut swaps = 0u32;
            while !stop.load(Ordering::Relaxed) {
                // Lỗi chia sẻ thoáng qua là bình thường khi luồng kia đang giữ handle.
                if std::fs::rename(&real, &live).is_ok() {
                    while std::fs::rename(&live, &real).is_err() {
                        std::thread::yield_now();
                    }
                }
                if std::fs::rename(&link, &live).is_ok() {
                    while std::fs::rename(&live, &link).is_err() {
                        std::thread::yield_now();
                    }
                    swaps += 1;
                }
            }
            swaps
        })
    };

    let target = vp("/d/secret.txt");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    let (mut inside, mut blocked, mut missing) = (0u32, 0u32, 0u32);
    while std::time::Instant::now() < deadline {
        match fx.sandbox.open_read(&target) {
            Ok((file, _)) => {
                assert_eq!(read_all(&file), b"inside", "sandbox leaked outside content");
                inside += 1;
            }
            Err(err) => match err.kind {
                FsErrorKind::Blocked => blocked += 1,
                FsErrorKind::NotFound | FsErrorKind::Busy | FsErrorKind::AccessDenied => {
                    missing += 1
                }
                other => panic!("unexpected error {other:?}: {err}"),
            },
        }
    }
    stop.store(true, Ordering::Relaxed);
    let swaps = swapper.join().unwrap();
    eprintln!("race: inside={inside} blocked={blocked} missing={missing} swaps={swaps}");
    assert!(swaps > 0, "the swapper never managed to swap");
    assert!(inside + blocked + missing > 0);
}

#[test]
fn vietnamese_names_and_case_insensitive_lookup() {
    let fx = fixture();
    let dir = "/Thư mục dự án";
    let name = "Báo cáo tài chính quý 3 – bản cuối.xlsx";
    fx.sandbox.create_dir(&vp(dir)).unwrap();
    write_new(
        &fx.sandbox,
        &format!("{dir}/{name}"),
        "nội dung có dấu".as_bytes(),
    );

    assert_eq!(list_names(&fx.sandbox, "/"), ["Thư mục dự án"]);
    assert_eq!(list_names(&fx.sandbox, dir), [name]);
    assert!(fx.root.join("Thư mục dự án").join(name).exists());

    // NTFS so tên không phân biệt hoa thường, kể cả chữ có dấu.
    let upper = "/THƯ MỤC DỰ ÁN/BÁO CÁO TÀI CHÍNH QUÝ 3 – BẢN CUỐI.XLSX";
    let (file, meta) = fx.sandbox.open_read(&vp(upper)).unwrap();
    assert_eq!(read_all(&file), "nội dung có dấu".as_bytes());
    assert_eq!(meta.size, "nội dung có dấu".len() as u64);

    // Dạng tổ hợp (NFD) là một tên khác đối với NTFS và được giữ nguyên.
    let nfd = "/a\u{302}\u{301}m.txt";
    write_new(&fx.sandbox, nfd, b"nfd");
    assert!(fx.sandbox.stat(&vp(nfd)).is_ok());
    assert_eq!(kind(fx.sandbox.stat(&vp("/ấm.txt"))), FsErrorKind::NotFound);
}

#[test]
fn long_paths_beyond_max_path() {
    let fx = fixture();
    let mut path = String::new();
    for index in 0..6 {
        path.push_str(&format!("/{index}-{}", "thư-mục-dài-".repeat(8)));
        fx.sandbox.create_dir(&vp(&path)).unwrap();
    }
    let file_path = format!("{path}/{}.bin", "tệp".repeat(60));
    assert!(fx.sandbox.display(&vp(&file_path)).encode_utf16().count() > 700);

    write_new(&fx.sandbox, &file_path, b"deep");
    assert_eq!(fx.sandbox.stat(&vp(&file_path)).unwrap().size, 4);
    assert_eq!(list_names(&fx.sandbox, &path).len(), 1);
    let renamed = format!("{path}/đã-đổi-tên.bin");
    fx.sandbox
        .rename(&vp(&file_path), &vp(&renamed), false)
        .unwrap();
    let (file, _) = fx.sandbox.open_read(&vp(&renamed)).unwrap();
    assert_eq!(read_all(&file), b"deep");
    drop(file);
    fx.sandbox.remove_file(&vp(&renamed)).unwrap();
    fx.sandbox.remove_dir(&vp(&path)).unwrap();

    // Tên dài tối đa 255 đơn vị UTF-16 được NTFS chấp nhận.
    let max_name = format!("/{}", "ờ".repeat(255));
    write_new(&fx.sandbox, &max_name, b"x");
    assert!(fx.sandbox.stat(&vp(&max_name)).is_ok());
}

#[test]
fn rename_semantics() {
    let fx = fixture();
    write_new(&fx.sandbox, "/a.txt", b"A");
    write_new(&fx.sandbox, "/b.txt", b"B");
    fx.sandbox.create_dir(&vp("/sub")).unwrap();

    assert_eq!(
        kind(fx.sandbox.rename(&vp("/a.txt"), &vp("/b.txt"), false)),
        FsErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(fx.root.join("b.txt")).unwrap(), b"B");

    fx.sandbox
        .rename(&vp("/a.txt"), &vp("/b.txt"), true)
        .unwrap();
    assert_eq!(std::fs::read(fx.root.join("b.txt")).unwrap(), b"A");
    assert!(!fx.root.join("a.txt").exists());

    fx.sandbox
        .rename(&vp("/b.txt"), &vp("/sub/c.txt"), false)
        .unwrap();
    assert_eq!(
        std::fs::read(fx.root.join("sub").join("c.txt")).unwrap(),
        b"A"
    );
    fx.sandbox
        .rename(&vp("/sub/c.txt"), &vp("/c.txt"), false)
        .unwrap();
    assert!(fx.root.join("c.txt").exists());

    fx.sandbox
        .rename(&vp("/sub"), &vp("/renamed"), false)
        .unwrap();
    assert!(fx.root.join("renamed").is_dir());

    // Chỉ đổi hoa thường vẫn là đổi tên hợp lệ.
    fx.sandbox
        .rename(&vp("/c.txt"), &vp("/C.TXT"), false)
        .unwrap();
    assert_eq!(list_names(&fx.sandbox, "/"), ["C.TXT", "renamed"]);

    assert_eq!(
        kind(fx.sandbox.rename(&vp("/missing"), &vp("/x"), false)),
        FsErrorKind::NotFound
    );
    assert_eq!(
        kind(
            fx.sandbox
                .rename(&vp("/C.TXT"), &vp("/no-such-dir/x"), false)
        ),
        FsErrorKind::NotFound
    );
    assert_eq!(
        kind(fx.sandbox.rename(&VPath::root(), &vp("/x"), false)),
        FsErrorKind::Blocked
    );
}

#[test]
fn publish_replaces_atomically_while_a_reader_is_open() {
    let fx = fixture();
    write_new(&fx.sandbox, "/data.bin", b"old content");
    let (reader, _) = fx.sandbox.open_read(&vp("/data.bin")).unwrap();

    let staged = fx
        .sandbox
        .create_new_file(&vp("/.~fyle-00000000000000bb.part"))
        .unwrap();
    staged.seek_write(b"new", 0).unwrap();
    assert_eq!(
        kind(publish(&staged, "data.bin", false)),
        FsErrorKind::AlreadyExists
    );
    publish(&staged, "data.bin", true).unwrap();
    drop(staged);

    // Người đang tải xuống vẫn đọc trọn bản cũ.
    assert_eq!(read_all(&reader), b"old content");
    drop(reader);
    let (fresh, meta) = fx.sandbox.open_read(&vp("/data.bin")).unwrap();
    assert_eq!(read_all(&fresh), b"new");
    assert_eq!(meta.size, 3);
    assert_eq!(list_names(&fx.sandbox, "/"), ["data.bin"]);
}

#[test]
fn delete_while_open_and_discard_of_partial_upload() {
    let fx = fixture();
    write_new(&fx.sandbox, "/gone.txt", b"bye");
    let (reader, _) = fx.sandbox.open_read(&vp("/gone.txt")).unwrap();
    fx.sandbox.remove_file(&vp("/gone.txt")).unwrap();
    assert_eq!(
        kind(fx.sandbox.stat(&vp("/gone.txt"))),
        FsErrorKind::NotFound
    );
    assert_eq!(read_all(&reader), b"bye");

    let staging = vp("/.~fyle-00000000000000cc.part");
    let partial = fx.sandbox.create_new_file(&staging).unwrap();
    partial.seek_write(b"partial", 0).unwrap();
    delete_open_file(&partial).unwrap();
    drop(partial);
    assert_eq!(kind(fx.sandbox.stat(&staging)), FsErrorKind::NotFound);
}

#[test]
fn in_place_writers_exclude_each_other_but_allow_readers() {
    let fx = fixture();
    write_new(&fx.sandbox, "/shared.bin", b"0123456789");
    let (writer, meta) = fx
        .sandbox
        .open_write_existing(&vp("/shared.bin"), true)
        .unwrap();
    assert_eq!(meta.size, 10);
    assert_eq!(
        kind(fx.sandbox.open_write_existing(&vp("/shared.bin"), false)),
        FsErrorKind::Busy
    );
    assert_eq!(
        kind(fx.sandbox.remove_file(&vp("/shared.bin"))),
        FsErrorKind::Busy
    );
    let (reader, _) = fx.sandbox.open_read(&vp("/shared.bin")).unwrap();
    writer.seek_write(b"AB", 4).unwrap();
    assert_eq!(read_all(&reader), b"0123AB6789");
}

#[test]
fn read_only_files_follow_windows_semantics() {
    let fx = fixture();
    write_new(&fx.sandbox, "/locked.txt", b"keep");
    let on_disk = fx.root.join("locked.txt");
    let mut perms = std::fs::metadata(&on_disk).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&on_disk, perms.clone()).unwrap();

    assert!(fx.sandbox.stat(&vp("/locked.txt")).unwrap().is_readonly());
    assert_eq!(
        kind(fx.sandbox.remove_file(&vp("/locked.txt"))),
        FsErrorKind::AccessDenied
    );
    assert_eq!(
        kind(fx.sandbox.open_write_existing(&vp("/locked.txt"), false)),
        FsErrorKind::AccessDenied
    );
    let staged = fx
        .sandbox
        .create_new_file(&vp("/.~fyle-00000000000000dd.part"))
        .unwrap();
    assert_eq!(
        kind(publish(&staged, "locked.txt", true)),
        FsErrorKind::AccessDenied
    );
    delete_open_file(&staged).unwrap();
    drop(staged);
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"keep");

    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&on_disk, perms).unwrap();
}

#[test]
fn directory_operations() {
    let fx = fixture();
    fx.sandbox.create_dir(&vp("/d")).unwrap();
    assert_eq!(
        kind(fx.sandbox.create_dir(&vp("/d"))),
        FsErrorKind::AlreadyExists
    );
    assert_eq!(
        kind(fx.sandbox.create_dir(&vp("/missing/child"))),
        FsErrorKind::NotFound
    );
    write_new(&fx.sandbox, "/d/f.txt", b"1");

    assert_eq!(
        kind(fx.sandbox.remove_dir(&vp("/d"))),
        FsErrorKind::NotEmpty
    );
    assert_eq!(
        kind(fx.sandbox.remove_file(&vp("/d"))),
        FsErrorKind::IsADirectory
    );
    assert_eq!(
        kind(fx.sandbox.remove_dir(&vp("/d/f.txt"))),
        FsErrorKind::NotADirectory
    );
    assert_eq!(
        kind(fx.sandbox.open_read(&vp("/d"))),
        FsErrorKind::IsADirectory
    );
    assert_eq!(
        kind(fx.sandbox.open_dir(&vp("/d/f.txt"))),
        FsErrorKind::NotADirectory
    );
    assert_eq!(
        kind(fx.sandbox.stat(&vp("/d/f.txt/x"))),
        FsErrorKind::NotFound
    );
    assert_eq!(
        kind(fx.sandbox.create_new_file(&vp("/d/f.txt"))),
        FsErrorKind::AlreadyExists
    );

    fx.sandbox.remove_file(&vp("/d/f.txt")).unwrap();
    fx.sandbox.remove_dir(&vp("/d")).unwrap();
    assert!(!fx.root.join("d").exists());
}

#[test]
fn large_directory_is_listed_in_batches_without_duplicates() {
    let fx = fixture();
    let count = 1500usize;
    for index in 0..count {
        std::fs::write(fx.root.join(format!("tệp-số-{index:05}.dat")), b"").unwrap();
    }
    let mut reader = fx.sandbox.open_dir(&VPath::root()).unwrap();
    let mut names = Vec::new();
    let mut batches = 0;
    loop {
        let batch = reader.next_batch().unwrap();
        if batch.is_empty() {
            break;
        }
        batches += 1;
        names.extend(batch.into_iter().map(|entry| entry.name));
    }
    assert!(reader.is_done());
    assert!(batches > 1, "expected more than one batch, got {batches}");
    assert_eq!(names.len(), count);
    names.sort();
    names.dedup();
    assert_eq!(names.len(), count);
    assert!(!names.iter().any(|name| name == "." || name == ".."));
}

#[test]
fn times_and_truncate() {
    let fx = fixture();
    write_new(&fx.sandbox, "/t.bin", b"0123456789");
    fx.sandbox
        .set_times(&vp("/t.bin"), Some(1_500_000_000), Some(1_600_000_000))
        .unwrap();
    let meta = fx.sandbox.stat(&vp("/t.bin")).unwrap();
    assert_eq!(meta.modified, 1_600_000_000);
    assert_eq!(meta.accessed, 1_500_000_000);

    // Chỉ đổi thời gian sửa đổi, giữ nguyên thời gian truy cập.
    fx.sandbox
        .set_times(&vp("/t.bin"), None, Some(1_700_000_000))
        .unwrap();
    let meta = fx.sandbox.stat(&vp("/t.bin")).unwrap();
    assert_eq!(meta.modified, 1_700_000_000);
    assert_eq!(meta.accessed, 1_500_000_000);

    fx.sandbox.truncate(&vp("/t.bin"), 4).unwrap();
    assert_eq!(std::fs::read(fx.root.join("t.bin")).unwrap(), b"0123");

    let file = fx
        .sandbox
        .create_new_file(&vp("/.~fyle-00000000000000ee.part"))
        .unwrap();
    set_handle_times(&file, None, Some(1_234_567_890)).unwrap();
    file.seek_write(b"written after the timestamp was set", 0)
        .unwrap();
    publish(&file, "stamped.txt", false).unwrap();
    drop(file);
    // Thời gian đặt qua handle được giữ nguyên dù sau đó còn ghi dữ liệu.
    assert_eq!(
        fx.sandbox.stat(&vp("/stamped.txt")).unwrap().modified,
        1_234_567_890
    );
}

#[test]
fn staging_file_cannot_be_reached_through_its_short_name() {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;

    let fx = fixture();
    let staging_name = ".~fyle-00000000000000ff.part";
    write_new(&fx.sandbox, &format!("/{staging_name}"), b"partial");
    let long: Vec<u16> = fx
        .root
        .join(staging_name)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut buffer = vec![0u16; 1024];
    // SAFETY: `long` kết thúc bằng NUL và bộ đệm ra là slice hợp lệ.
    let len = unsafe { GetShortPathNameW(PCWSTR(long.as_ptr()), Some(&mut buffer)) } as usize;
    let short = String::from_utf16_lossy(&buffer[..len]);
    let alias = short.rsplit('\\').next().unwrap().to_string();
    if len == 0 || alias.eq_ignore_ascii_case(staging_name) {
        eprintln!("skipped: 8.3 short names are disabled on this volume");
        return;
    }
    eprintln!("short name alias: {alias}");
    let aliased = vp(&format!("/{alias}"));
    assert_eq!(kind(fx.sandbox.stat(&aliased)), FsErrorKind::NotFound);
    assert_eq!(kind(fx.sandbox.open_read(&aliased)), FsErrorKind::NotFound);
    assert_eq!(
        kind(fx.sandbox.remove_file(&aliased)),
        FsErrorKind::NotFound
    );
    assert_eq!(
        kind(fx.sandbox.rename(&aliased, &vp("/taken.txt"), true)),
        FsErrorKind::NotFound
    );
    assert!(fx.root.join(staging_name).exists());
}

#[test]
fn probe_reports_what_the_process_can_do() {
    let fx = fixture();
    let probe = fx.sandbox.probe();
    assert!(probe.can_read && probe.can_write, "{:?}", probe.error);

    let missing = Sandbox::new(fx.root.join("does-not-exist"));
    let probe = missing.probe();
    assert!(!probe.can_read && !probe.can_write);
    let error = probe.error.unwrap();
    assert_eq!(error.kind, FsErrorKind::NotFound);
    assert!(error.at_root);
    assert_eq!(error.os_code, Some(2));

    std::fs::write(fx.root.join("plain.txt"), b"x").unwrap();
    let not_a_dir = Sandbox::new(fx.root.join("plain.txt"));
    let error = not_a_dir.probe().error.unwrap();
    assert_eq!(error.kind, FsErrorKind::NotADirectory);
    assert!(error.at_root);
    assert_eq!(kind(not_a_dir.stat(&vp("/x"))), FsErrorKind::NotADirectory);
}

#[test]
fn root_reached_through_a_junction_is_allowed() {
    // Quản trị viên được quyền cấu hình thư mục gốc là junction; chỉ các liên kết
    // nằm bên dưới thư mục gốc mới bị chặn.
    let fx = fixture();
    let alias = fx.root.parent().unwrap().join("alias");
    junction(&alias, &fx.root);
    write_new(&fx.sandbox, "/via-real.txt", b"1");
    let through = Sandbox::new(&alias);
    assert_eq!(list_names(&through, "/"), ["via-real.txt"]);
    assert_eq!(canonical_root_path(&alias).unwrap(), fx.root);
}

#[test]
fn normalizes_root_paths_from_the_admin() {
    let ok = |input: &str| normalize_root_path(input).unwrap().display().to_string();
    assert_eq!(ok("D:/Share/"), "D:\\Share");
    assert_eq!(ok("  \"D:\\Share\\Tài liệu\"  "), "D:\\Share\\Tài liệu");
    assert_eq!(ok("C:\\"), "C:\\");
    assert_eq!(ok("D:\\a\\..\\b\\.\\c"), "D:\\b\\c");
    assert_eq!(ok("\\\\?\\D:\\Share"), "D:\\Share");
    assert_eq!(ok("\\\\nas\\public\\media\\"), "\\\\nas\\public\\media");
    assert_eq!(ok("\\\\?\\UNC\\nas\\public"), "\\\\nas\\public");

    assert_eq!(normalize_root_path("   "), Err(RootPathError::Empty));
    assert_eq!(
        normalize_root_path("Share\\x"),
        Err(RootPathError::NotAbsolute)
    );
    assert_eq!(normalize_root_path("D:"), Err(RootPathError::NotAbsolute));
    assert_eq!(
        normalize_root_path("D:Share"),
        Err(RootPathError::NotAbsolute)
    );
    assert_eq!(
        normalize_root_path("\\Share"),
        Err(RootPathError::NotAbsolute)
    );
    assert_eq!(
        normalize_root_path("\\\\.\\pipe\\x"),
        Err(RootPathError::DevicePath)
    );
    assert_eq!(
        normalize_root_path("\\\\?\\GLOBALROOT\\Device"),
        Err(RootPathError::NotAbsolute)
    );
}

#[test]
fn error_messages_do_not_expose_server_paths() {
    let fx = fixture();
    let error = fx.sandbox.stat(&vp("/nope")).unwrap_err();
    assert_eq!(error.client_message(), "No such file or directory");
    let root_error = Sandbox::new(fx.root.join("gone"))
        .stat(&vp("/x"))
        .unwrap_err();
    let message = root_error.client_message();
    assert!(
        message.starts_with("Shared folder is unavailable"),
        "{message}"
    );
    assert!(!message.contains(&fx.root.display().to_string()));
}
