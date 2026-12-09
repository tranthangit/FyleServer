//! Điều phối tải lên: quyền ghi độc quyền trên tệp đích và trạng thái tải dở.
//!
//! Quy tắc:
//!
//! * Mỗi tệp đích chỉ có một phiên được ghi tại một thời điểm ([`ClaimGuard`]).
//!   Phiên thứ hai bị từ chối ngay khi mở tệp.
//! * Tệp mới hoặc tệp bị ghi đè được ghi vào tệp tạm cùng thư mục. Trạng thái tải
//!   dở ([`PendingUpload`]) gắn với **tài khoản và đường dẫn đích**, được lưu bền
//!   để có thể tiếp tục sau khi mất kết nối hoặc service khởi động lại.
//! * Chỉ tài khoản đang tải mới thấy bản dở dưới tên đích; mọi tài khoản khác tiếp
//!   tục thấy bản đã công bố gần nhất cho tới khi máy khách đóng tệp thành công.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;

use crate::registry::now_ms;
use crate::vpath::{fold_case, staging_name, VPath};

/// Nơi lưu bền trạng thái tải dở. Service cài đặt bằng SQLite.
pub trait PendingStore: Send + Sync {
    fn save(&self, pending: &PendingUpload) -> Result<(), String>;
    fn remove(&self, id: &str) -> Result<(), String>;
}

/// Kho không lưu gì, dùng cho kiểm thử.
pub struct MemoryStore;

impl PendingStore for MemoryStore {
    fn save(&self, _pending: &PendingUpload) -> Result<(), String> {
        Ok(())
    }

    fn remove(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Một lượt tải lên chưa được công bố.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingUpload {
    /// 16 ký tự hex, cũng là phần định danh trong tên tệp tạm.
    pub id: String,
    pub account_id: i64,
    /// Đường dẫn ảo của tệp đích, ví dụ `/Hồ sơ/bản vẽ.dwg`.
    pub path: String,
    /// Tên tệp tạm nằm cùng thư mục với tệp đích.
    pub staging_name: String,
    /// Số byte đã nhận tại lần cập nhật gần nhất.
    pub bytes: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl PendingUpload {
    pub fn new(account_id: i64, target: &VPath) -> Self {
        let id = format!("{:016x}", rand::random::<u64>());
        let now = now_ms();
        Self {
            staging_name: staging_name(&id),
            id,
            account_id,
            path: target.to_string(),
            bytes: 0,
            created_at_ms: now,
            updated_at_ms: now,
        }
    }

    fn key(&self) -> String {
        fold_case(&self.path)
    }

    fn dir_key(&self) -> String {
        dir_key_of(&self.key())
    }
}

fn dir_key_of(path_key: &str) -> String {
    match path_key.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(index) => path_key[..index].to_string(),
    }
}

struct Entry {
    pending: PendingUpload,
    /// Đang có handle mở ghi vào tệp tạm này.
    active: bool,
}

#[derive(Default)]
struct Inner {
    by_key: HashMap<(i64, String), Entry>,
    claims: HashSet<String>,
}

pub struct Uploads {
    inner: Mutex<Inner>,
    store: Arc<dyn PendingStore>,
}

/// Quyền ghi độc quyền trên một tệp đích. Tự nhả khi bị hủy.
pub struct ClaimGuard {
    uploads: Arc<Uploads>,
    key: String,
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        self.uploads.inner.lock().claims.remove(&self.key);
    }
}

impl Uploads {
    pub fn new(store: Arc<dyn PendingStore>) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner::default()),
            store,
        })
    }

    /// Nạp các lượt tải dở đã lưu khi service khởi động. Tất cả đều ở trạng thái
    /// bị ngắt vì chưa có phiên nào.
    pub fn load(&self, pending: Vec<PendingUpload>) {
        let mut inner = self.inner.lock();
        for item in pending {
            inner.by_key.insert(
                (item.account_id, item.key()),
                Entry {
                    pending: item,
                    active: false,
                },
            );
        }
    }

    /// Giành quyền ghi trên tệp đích nhận diện bằng `real_key` (đường dẫn Windows
    /// đã gập hoa thường). Trả `None` nếu phiên khác đang ghi.
    pub fn claim(self: &Arc<Self>, real_key: String) -> Option<ClaimGuard> {
        let mut inner = self.inner.lock();
        if !inner.claims.insert(real_key.clone()) {
            return None;
        }
        Some(ClaimGuard {
            uploads: self.clone(),
            key: real_key,
        })
    }

    pub fn is_claimed(&self, real_key: &str) -> bool {
        self.inner.lock().claims.contains(real_key)
    }

    /// Lượt tải dở của tài khoản cho đường dẫn đích, kèm cờ đang hoạt động.
    pub fn get(&self, account_id: i64, target: &VPath) -> Option<(PendingUpload, bool)> {
        let inner = self.inner.lock();
        inner
            .by_key
            .get(&(account_id, target.key()))
            .map(|entry| (entry.pending.clone(), entry.active))
    }

    /// Các lượt tải dở của tài khoản nằm trực tiếp trong một thư mục.
    pub fn in_dir(&self, account_id: i64, dir: &VPath) -> Vec<PendingUpload> {
        let dir_key = dir.key();
        let inner = self.inner.lock();
        inner
            .by_key
            .iter()
            .filter(|((owner, _), entry)| {
                *owner == account_id && entry.pending.dir_key() == dir_key
            })
            .map(|(_, entry)| entry.pending.clone())
            .collect()
    }

    /// Ghi nhận lượt tải lên mới đang hoạt động và lưu bền ngay để một lần dừng
    /// đột ngột vẫn để lại dấu vết dọn dẹp được.
    pub fn begin(&self, pending: PendingUpload) -> Result<(), String> {
        self.store.save(&pending)?;
        self.inner.lock().by_key.insert(
            (pending.account_id, pending.key()),
            Entry {
                pending,
                active: true,
            },
        );
        Ok(())
    }

    /// Đánh dấu một lượt tải dở đang được tiếp tục.
    pub fn resume(&self, account_id: i64, target: &VPath) {
        if let Some(entry) = self
            .inner
            .lock()
            .by_key
            .get_mut(&(account_id, target.key()))
        {
            entry.active = true;
        }
    }

    /// Phiên kết thúc khi tệp chưa được công bố: giữ lại để tiếp tục sau.
    pub fn interrupt(&self, account_id: i64, target: &VPath, bytes: u64) {
        let snapshot = {
            let mut inner = self.inner.lock();
            let Some(entry) = inner.by_key.get_mut(&(account_id, target.key())) else {
                return;
            };
            entry.active = false;
            entry.pending.bytes = bytes;
            entry.pending.updated_at_ms = now_ms();
            entry.pending.clone()
        };
        if let Err(err) = self.store.save(&snapshot) {
            tracing::warn!(pending = %snapshot.id, error = %err, "không lưu được trạng thái tải dở");
        }
    }

    /// Xóa trạng thái tải dở sau khi công bố hoặc hủy bỏ.
    pub fn remove(&self, account_id: i64, target: &VPath) -> Option<PendingUpload> {
        let removed = self
            .inner
            .lock()
            .by_key
            .remove(&(account_id, target.key()))
            .map(|entry| entry.pending)?;
        if let Err(err) = self.store.remove(&removed.id) {
            tracing::warn!(pending = %removed.id, error = %err, "không xóa được trạng thái tải dở");
        }
        Some(removed)
    }

    /// Các lượt tải dở không hoạt động và cũ hơn `cutoff_ms`, để dọn định kỳ.
    pub fn stale(&self, cutoff_ms: i64) -> Vec<PendingUpload> {
        let inner = self.inner.lock();
        inner
            .by_key
            .values()
            .filter(|entry| !entry.active && entry.pending.updated_at_ms < cutoff_ms)
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Mọi lượt tải dở không hoạt động của một tài khoản.
    pub fn idle_of_account(&self, account_id: i64) -> Vec<PendingUpload> {
        let inner = self.inner.lock();
        inner
            .by_key
            .values()
            .filter(|entry| !entry.active && entry.pending.account_id == account_id)
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Số lượt tải dở đang chờ tiếp tục.
    pub fn waiting_count(&self) -> usize {
        self.inner
            .lock()
            .by_key
            .values()
            .filter(|entry| !entry.active)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Recorder {
        log: Mutex<Vec<String>>,
    }

    impl PendingStore for Recorder {
        fn save(&self, pending: &PendingUpload) -> Result<(), String> {
            self.log
                .lock()
                .push(format!("save {} {}", pending.path, pending.bytes));
            Ok(())
        }

        fn remove(&self, id: &str) -> Result<(), String> {
            self.log.lock().push(format!("remove {}", id.len()));
            Ok(())
        }
    }

    fn vp(raw: &str) -> VPath {
        VPath::parse(raw).unwrap()
    }

    #[test]
    fn only_one_writer_per_target() {
        let uploads = Uploads::new(Arc::new(MemoryStore));
        let first = uploads
            .claim("d:\\share\\a.bin".into())
            .expect("first claim");
        assert!(uploads.claim("d:\\share\\a.bin".into()).is_none());
        assert!(uploads.is_claimed("d:\\share\\a.bin"));
        let other = uploads.claim("d:\\share\\b.bin".into());
        assert!(other.is_some());
        drop(first);
        assert!(!uploads.is_claimed("d:\\share\\a.bin"));
        assert!(uploads.claim("d:\\share\\a.bin".into()).is_some());
    }

    #[test]
    fn pending_is_bound_to_account_and_case_folded_target() {
        let store = Arc::new(Recorder::default());
        let uploads = Uploads::new(store.clone());
        let target = vp("/Hồ sơ/Bản Vẽ.dwg");
        let pending = PendingUpload::new(1, &target);
        assert!(crate::vpath::is_staging_name(&pending.staging_name));
        uploads.begin(pending.clone()).unwrap();

        let (found, active) = uploads.get(1, &vp("/hồ sơ/bản vẽ.DWG")).unwrap();
        assert_eq!(found.id, pending.id);
        assert!(active);
        assert!(
            uploads.get(2, &target).is_none(),
            "other accounts must not see it"
        );
        assert_eq!(uploads.waiting_count(), 0);

        uploads.interrupt(1, &target, 4096);
        let (found, active) = uploads.get(1, &target).unwrap();
        assert_eq!((found.bytes, active), (4096, false));
        assert_eq!(uploads.waiting_count(), 1);

        uploads.resume(1, &target);
        assert!(uploads.get(1, &target).unwrap().1);

        assert_eq!(uploads.remove(1, &target).unwrap().id, pending.id);
        assert!(uploads.get(1, &target).is_none());
        assert!(uploads.remove(1, &target).is_none());
        assert_eq!(
            *store.log.lock(),
            [
                "save /Hồ sơ/Bản Vẽ.dwg 0",
                "save /Hồ sơ/Bản Vẽ.dwg 4096",
                "remove 16"
            ]
        );
    }

    #[test]
    fn listing_by_directory_and_staleness() {
        let uploads = Uploads::new(Arc::new(MemoryStore));
        for path in ["/a.bin", "/dir/b.bin", "/dir/c.bin", "/dir/sub/d.bin"] {
            uploads.begin(PendingUpload::new(1, &vp(path))).unwrap();
            uploads.interrupt(1, &vp(path), 10);
        }
        uploads
            .begin(PendingUpload::new(2, &vp("/dir/e.bin")))
            .unwrap();

        let mut in_dir: Vec<String> = uploads
            .in_dir(1, &vp("/DIR"))
            .into_iter()
            .map(|pending| pending.path)
            .collect();
        in_dir.sort();
        assert_eq!(in_dir, ["/dir/b.bin", "/dir/c.bin"]);
        assert_eq!(uploads.in_dir(1, &VPath::root()).len(), 1);
        assert_eq!(uploads.in_dir(2, &vp("/dir")).len(), 1);

        assert_eq!(
            uploads.stale(now_ms() + 1_000).len(),
            4,
            "active upload is never stale"
        );
        assert!(uploads.stale(now_ms() - 60_000).is_empty());
        assert_eq!(uploads.idle_of_account(1).len(), 4);
        assert!(uploads.idle_of_account(2).is_empty());
    }

    #[test]
    fn loaded_entries_start_interrupted() {
        let uploads = Uploads::new(Arc::new(MemoryStore));
        let mut saved = PendingUpload::new(5, &vp("/x.iso"));
        saved.bytes = 123;
        uploads.load(vec![saved.clone()]);
        assert_eq!(uploads.get(5, &vp("/x.iso")), Some((saved, false)));
        assert_eq!(uploads.waiting_count(), 1);
    }

    #[test]
    fn directory_keys() {
        assert_eq!(dir_key_of("/a.bin"), "/");
        assert_eq!(dir_key_of("/dir/b.bin"), "/dir");
        assert_eq!(dir_key_of("/dir/sub/c"), "/dir/sub");
    }
}
