//! Bảng tài khoản trong bộ nhớ. Service nạp từ SQLite và cập nhật mỗi khi quản
//! trị viên thay đổi; các phiên SFTP đọc lại trạng thái hiện hành ở từng thao tác
//! nên thay đổi quyền có hiệu lực ngay với phiên đang mở.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fyle_shared::Access;
use parking_lot::RwLock;

use crate::auth::username_key;
use crate::limits::Limits;
use crate::vpath::{fold_case, VPath};
use crate::winfs::Sandbox;

#[derive(Clone, Debug)]
pub struct Account {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub enabled: bool,
    /// Thư mục Windows mà tài khoản nhìn thấy dưới dạng `/`.
    pub root: PathBuf,
    pub access: Access,
    /// Các thư mục bổ sung, hiện ra cho máy khách dưới dạng thư mục con cấp một của `/`.
    pub mounts: Vec<Mount>,
    /// Fingerprint SHA-256 (kiểu OpenSSH) của các khóa công khai được phép đăng nhập SFTP.
    pub key_fingerprints: Vec<String>,
    pub limits: Limits,
}

/// Một thư mục bổ sung của tài khoản. Máy khách thấy nó tại `/<name>`, cạnh nội dung của
/// thư mục chính; một thư mục thật trùng tên trong thư mục chính bị nó che đi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    /// Tên thư mục con của `/` mà máy khách nhìn thấy.
    pub name: String,
    pub root: PathBuf,
    pub access: Access,
}

/// Thư mục phục vụ một đường dẫn của máy khách, cùng quyền của tài khoản trên thư mục đó.
#[derive(Clone, Debug)]
pub struct Place {
    pub sandbox: Sandbox,
    pub access: Access,
}

/// `inner` là chính `outer` hoặc nằm bên trong nó (so tên không phân biệt hoa thường).
pub fn path_within(inner: &Path, outer: &Path) -> bool {
    let fold = |path: &Path| PathBuf::from(fold_case(&path.to_string_lossy()));
    fold(inner).starts_with(fold(outer))
}

impl Account {
    /// Tài khoản đang bật và chưa hết hạn.
    pub fn usable(&self, now_ms: i64) -> bool {
        self.enabled && !self.limits.expired(now_ms)
    }

    /// Thư mục bổ sung mang tên này, không phân biệt hoa thường.
    pub fn mount_named(&self, name: &str) -> Option<&Mount> {
        if self.mounts.is_empty() {
            return None;
        }
        let key = fold_case(name);
        self.mounts
            .iter()
            .find(|mount| fold_case(&mount.name) == key)
    }

    /// Thư mục phục vụ đường dẫn `path` mà máy khách gửi: thư mục bổ sung nếu thành phần
    /// đầu là tên của nó, nếu không là thư mục chính.
    pub fn place(&self, path: &VPath) -> Place {
        let mount = path
            .components()
            .first()
            .and_then(|first| self.mount_named(first));
        match mount {
            Some(mount) => Place {
                sandbox: Sandbox::mounted(&mount.root),
                access: mount.access,
            },
            None => Place {
                sandbox: Sandbox::new(&self.root),
                access: self.access,
            },
        }
    }

    /// Tài khoản có quyền ghi ở ít nhất một thư mục.
    pub fn can_write_somewhere(&self) -> bool {
        self.access.can_write() || self.mounts.iter().any(|mount| mount.access.can_write())
    }

    /// Mọi thư mục Windows được cấp: thư mục chính rồi tới các thư mục bổ sung.
    pub fn roots(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.root.as_path())
            .chain(self.mounts.iter().map(|mount| mount.root.as_path()))
    }

    /// Các thư mục được tính vào hạn mức dung lượng: mọi thư mục được cấp, trừ thư mục nằm
    /// trong một thư mục khác của chính tài khoản (để không tính hai lần).
    pub fn quota_roots(&self) -> Vec<&Path> {
        let all: Vec<&Path> = self.roots().collect();
        all.iter()
            .enumerate()
            .filter(|(index, root)| {
                !all.iter().enumerate().any(|(other_index, other)| {
                    other_index != *index
                        && path_within(root, other)
                        // Hai thư mục trùng nhau: giữ lại cái đứng trước.
                        && (!path_within(other, root) || other_index < *index)
                })
            })
            .map(|(_, root)| *root)
            .collect()
    }
}

#[derive(Default)]
struct Inner {
    by_id: HashMap<i64, Arc<Account>>,
    by_name: HashMap<String, i64>,
}

#[derive(Default)]
pub struct AccountTable {
    inner: RwLock<Inner>,
}

impl AccountTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn replace_all(&self, accounts: Vec<Account>) {
        let mut inner = Inner::default();
        for account in accounts {
            inner
                .by_name
                .insert(username_key(&account.username), account.id);
            inner.by_id.insert(account.id, Arc::new(account));
        }
        *self.inner.write() = inner;
    }

    pub fn upsert(&self, account: Account) {
        let mut inner = self.inner.write();
        if let Some(previous) = inner.by_id.get(&account.id) {
            let old_key = username_key(&previous.username);
            inner.by_name.remove(&old_key);
        }
        inner
            .by_name
            .insert(username_key(&account.username), account.id);
        inner.by_id.insert(account.id, Arc::new(account));
    }

    pub fn remove(&self, id: i64) -> Option<Arc<Account>> {
        let mut inner = self.inner.write();
        let removed = inner.by_id.remove(&id)?;
        inner.by_name.remove(&username_key(&removed.username));
        Some(removed)
    }

    /// Mọi tài khoản hiện có.
    pub fn all(&self) -> Vec<Arc<Account>> {
        self.inner.read().by_id.values().cloned().collect()
    }

    pub fn get(&self, id: i64) -> Option<Arc<Account>> {
        self.inner.read().by_id.get(&id).cloned()
    }

    /// Tìm theo tên đăng nhập, không phân biệt hoa thường.
    pub fn find(&self, username: &str) -> Option<Arc<Account>> {
        let inner = self.inner.read();
        let id = inner.by_name.get(&username_key(username))?;
        inner.by_id.get(id).cloned()
    }

    pub fn len(&self) -> usize {
        self.inner.read().by_id.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(id: i64, username: &str) -> Account {
        Account {
            id,
            username: username.to_string(),
            password_hash: String::new(),
            enabled: true,
            root: PathBuf::from(r"D:\Share"),
            access: Access::ReadOnly,
            key_fingerprints: Vec::new(),
            limits: Default::default(),
            mounts: Vec::new(),
        }
    }

    #[test]
    fn lookup_is_case_insensitive_and_follows_renames() {
        let table = AccountTable::new();
        table.replace_all(vec![account(1, "KeToan"), account(2, "kho")]);
        assert_eq!(table.find("ketoan").unwrap().id, 1);
        assert_eq!(table.find("KETOAN").unwrap().id, 1);
        assert!(table.find("ke toan").is_none());

        table.upsert(account(1, "taichinh"));
        assert!(table.find("ketoan").is_none());
        assert_eq!(table.find("TaiChinh").unwrap().id, 1);
        assert_eq!(table.len(), 2);

        assert_eq!(table.remove(2).unwrap().username, "kho");
        assert!(table.find("kho").is_none());
        assert!(table.get(2).is_none());
        assert!(table.remove(2).is_none());
    }
}
