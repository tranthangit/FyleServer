//! Lưu trữ SQLite: cấu hình, thư mục, tài khoản, quyền, lịch sử truyền và trạng
//! thái tải dở. Lược đồ được nâng cấp bằng migration có đánh số phiên bản
//! (`PRAGMA user_version`).

use std::path::Path;

use fyle_core::auth::username_key;
use fyle_core::hostkey::UserKey;
use fyle_core::registry::TransferRecord;
use fyle_core::uploads::{PendingStore, PendingUpload};
use fyle_core::vpath::fold_case;
use fyle_shared::{
    file_name_of, Access, AccountLimits, Direction, FtpMode, HistoryEntry, MountSpec, Settings,
    TransferStatus,
};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Row};

/// Mỗi phần tử là một bước nâng cấp. Không sửa bước đã phát hành, chỉ thêm bước mới.
const MIGRATIONS: &[&str] = &[
    // v1: lược đồ ban đầu.
    r#"
    CREATE TABLE settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;

    CREATE TABLE folders (
        id         INTEGER PRIMARY KEY,
        path       TEXT NOT NULL,
        path_key   TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL
    );

    CREATE TABLE accounts (
        id                  INTEGER PRIMARY KEY,
        username            TEXT NOT NULL,
        username_key        TEXT NOT NULL UNIQUE,
        password_hash       TEXT NOT NULL,
        enabled             INTEGER NOT NULL DEFAULT 1,
        created_at          INTEGER NOT NULL,
        updated_at          INTEGER NOT NULL,
        password_changed_at INTEGER NOT NULL,
        last_login_at       INTEGER
    );

    -- Quyền của tài khoản trên thư mục. `mount` là đường dẫn ảo nơi thư mục xuất
    -- hiện; bản đầu mỗi tài khoản có đúng một quyền tại '/'.
    CREATE TABLE grants (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        mount      TEXT NOT NULL DEFAULT '/',
        folder_id  INTEGER NOT NULL REFERENCES folders(id) ON DELETE RESTRICT,
        access     TEXT NOT NULL CHECK (access IN ('ro', 'rw')),
        PRIMARY KEY (account_id, mount)
    ) WITHOUT ROWID;
    CREATE INDEX grants_folder ON grants(folder_id);

    CREATE TABLE transfers (
        id           INTEGER PRIMARY KEY,
        protocol     TEXT NOT NULL,
        session_id   TEXT NOT NULL,
        account_id   INTEGER,
        username     TEXT NOT NULL,
        client_addr  TEXT NOT NULL,
        direction    TEXT NOT NULL CHECK (direction IN ('upload', 'download')),
        path         TEXT NOT NULL,
        renamed_to   TEXT,
        real_path    TEXT NOT NULL,
        total_bytes  INTEGER,
        start_offset INTEGER NOT NULL DEFAULT 0,
        bytes        INTEGER NOT NULL DEFAULT 0,
        started_at   INTEGER NOT NULL,
        finished_at  INTEGER,
        status       TEXT NOT NULL CHECK (status IN ('active', 'completed', 'interrupted', 'failed')),
        reason_code  TEXT,
        reason       TEXT,
        avg_speed    INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX transfers_status ON transfers(status, id);
    CREATE INDEX transfers_account_path ON transfers(account_id, path, id);

    CREATE TABLE pending_uploads (
        id           TEXT PRIMARY KEY,
        account_id   INTEGER NOT NULL,
        path         TEXT NOT NULL,
        path_key     TEXT NOT NULL,
        staging_name TEXT NOT NULL,
        bytes        INTEGER NOT NULL,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL,
        UNIQUE (account_id, path_key)
    ) WITHOUT ROWID;
    "#,
    // v2: khóa SSH công khai được phép đăng nhập SFTP cho từng tài khoản.
    r#"
    CREATE TABLE account_keys (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        public_key  TEXT NOT NULL,
        algorithm   TEXT NOT NULL,
        fingerprint TEXT NOT NULL,
        comment     TEXT NOT NULL,
        added_at    INTEGER NOT NULL,
        UNIQUE (account_id, fingerprint)
    );
    "#,
    // v3: giới hạn riêng của từng tài khoản và cờ tài khoản khách.
    r#"
    ALTER TABLE accounts ADD COLUMN expires_at INTEGER;
    ALTER TABLE accounts ADD COLUMN allowed_ips TEXT NOT NULL DEFAULT '';
    ALTER TABLE accounts ADD COLUMN max_upload_bps INTEGER;
    ALTER TABLE accounts ADD COLUMN max_download_bps INTEGER;
    ALTER TABLE accounts ADD COLUMN quota_bytes INTEGER;
    ALTER TABLE accounts ADD COLUMN guest INTEGER NOT NULL DEFAULT 0;
    "#,
];

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("username is already taken")]
    UsernameTaken,
    #[error("folder is still granted to an account")]
    FolderInUse,
    #[error("record not found")]
    NotFound,
    #[error("the account already has this key")]
    KeyExists,
    #[error("the account has too many keys")]
    KeyLimit,
    #[error("key not found")]
    KeyNotFound,
    #[error(
        "database was created by a newer FyleServer (schema v{found}, supported v{supported})"
    )]
    SchemaTooNew { found: u32, supported: u32 },
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

pub type DbResult<T> = Result<T, DbError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderRow {
    pub id: i64,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRow {
    pub id: i64,
    pub username: String,
    pub password_hash: String,
    pub enabled: bool,
    pub folder_id: i64,
    pub folder_path: String,
    pub access: Access,
    pub created_at_ms: i64,
    pub password_changed_at_ms: i64,
    pub last_login_at_ms: Option<i64>,
    pub limits: AccountLimits,
    /// Tài khoản khách: tự bị xóa sau khi hết hạn.
    pub guest: bool,
    /// Các thư mục bổ sung, xếp theo tên.
    pub mounts: Vec<MountRow>,
}

/// Một tài khoản lấy từ bản sao lưu, đã được kiểm tra.
#[derive(Clone, Debug)]
pub struct RestoreAccount {
    pub username: String,
    pub password_hash: String,
    pub enabled: bool,
    pub folder_path: String,
    pub access: Access,
    pub limits: AccountLimits,
    pub guest: bool,
    pub keys: Vec<UserKey>,
    pub mounts: Vec<MountSpec>,
}

/// Lưu lượng gộp theo ngày (số ngày kể từ mốc Unix) và theo tài khoản; mỗi dòng là một
/// chiều truyền kèm tổng số byte và số lượt.
#[derive(Clone, Debug, Default)]
pub struct TrafficRows {
    pub by_day: Vec<(i64, Direction, u64, u32)>,
    pub by_account: Vec<(String, Direction, u64, u32)>,
}

/// Một thư mục bổ sung của một tài khoản, hiện ra cho máy khách tại `/<name>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MountRow {
    pub name: String,
    pub folder_id: i64,
    pub folder_path: String,
    pub access: Access,
}

/// Số khóa SSH tối đa của một tài khoản.
pub const MAX_KEYS_PER_ACCOUNT: i64 = 20;

/// Một khóa SSH công khai của một tài khoản.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRow {
    pub id: i64,
    pub account_id: i64,
    pub public_key: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub comment: String,
    pub added_at_ms: i64,
}

pub struct Db {
    conn: Mutex<Connection>,
}

const ACCOUNT_COLUMNS: &str = "a.id, a.username, a.password_hash, a.enabled, g.folder_id, f.path, \
     g.access, a.created_at, a.password_changed_at, a.last_login_at, a.expires_at, a.allowed_ips, \
     a.max_upload_bps, a.max_download_bps, a.quota_bytes, a.guest";
const ACCOUNT_FROM: &str = "FROM accounts a \
     JOIN grants g ON g.account_id = a.id AND g.mount = '/' \
     JOIN folders f ON f.id = g.folder_id";
const HISTORY_COLUMNS: &str = "id, protocol, session_id, account_id, username, client_addr, \
     direction, path, renamed_to, real_path, total_bytes, start_offset, bytes, started_at, \
     finished_at, status, reason_code, reason, avg_speed";

fn account_from_row(row: &Row<'_>) -> rusqlite::Result<AccountRow> {
    let access: String = row.get(6)?;
    Ok(AccountRow {
        id: row.get(0)?,
        username: row.get(1)?,
        password_hash: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        folder_id: row.get(4)?,
        folder_path: row.get(5)?,
        access: Access::from_db(&access).unwrap_or(Access::ReadOnly),
        created_at_ms: row.get(7)?,
        password_changed_at_ms: row.get(8)?,
        last_login_at_ms: row.get(9)?,
        limits: AccountLimits {
            expires_at_ms: row.get(10)?,
            allowed_ips: row.get(11)?,
            max_upload_bps: unsigned(row.get(12)?),
            max_download_bps: unsigned(row.get(13)?),
            quota_bytes: unsigned(row.get(14)?),
        },
        guest: row.get::<_, i64>(15)? != 0,
        mounts: Vec::new(),
    })
}

fn unsigned(value: Option<i64>) -> Option<u64> {
    value.map(|value| value.max(0) as u64)
}

fn signed(value: Option<u64>) -> Option<i64> {
    value.map(|value| i64::try_from(value).unwrap_or(i64::MAX))
}

fn history_from_row(row: &Row<'_>) -> rusqlite::Result<HistoryEntry> {
    let direction: String = row.get(6)?;
    let status: String = row.get(15)?;
    let path: String = row.get(7)?;
    let renamed_to: Option<String> = row.get(8)?;
    let file_name = file_name_of(renamed_to.as_deref().unwrap_or(&path));
    Ok(HistoryEntry {
        id: row.get(0)?,
        protocol: row.get(1)?,
        session_id: row.get(2)?,
        account_id: row.get(3)?,
        username: row.get(4)?,
        client_addr: row.get(5)?,
        direction: Direction::from_db(&direction).unwrap_or(Direction::Download),
        file_name,
        path,
        renamed_to,
        real_path: row.get(9)?,
        total_bytes: row.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
        start_offset: row.get::<_, i64>(11)?.max(0) as u64,
        bytes: row.get::<_, i64>(12)?.max(0) as u64,
        started_at_ms: row.get(13)?,
        finished_at_ms: row.get(14)?,
        status: TransferStatus::from_db(&status).unwrap_or(TransferStatus::Failed),
        reason_code: row.get(16)?,
        reason: row.get(17)?,
        avg_speed_bps: row.get::<_, i64>(18)?.max(0) as u64,
    })
}

fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

impl Db {
    pub fn open(path: &Path) -> DbResult<Self> {
        let conn = Connection::open(path)?;
        Self::prepare(conn)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> DbResult<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut conn: Connection) -> DbResult<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn schema_version(&self) -> DbResult<u32> {
        let conn = self.conn.lock();
        Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    // ----- Cấu hình -----

    fn get_value(conn: &Connection, key: &str) -> DbResult<Option<String>> {
        Ok(conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    fn set_value(conn: &Connection, key: &str, value: &str) -> DbResult<()> {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Đọc cấu hình; khóa nào chưa có thì dùng giá trị mặc định.
    pub fn load_settings(&self) -> DbResult<Settings> {
        let conn = self.conn.lock();
        let mut settings = Settings::default();
        let text = |key: &str| Self::get_value(&conn, key);
        fn number<T: std::str::FromStr>(value: Option<String>, fallback: T) -> T {
            value.and_then(|v| v.parse().ok()).unwrap_or(fallback)
        }
        if let Some(address) = text("listen_address")? {
            settings.listen_address = address;
        }
        settings.port = number(text("port")?, settings.port);
        settings.start_with_windows = text("start_with_windows")?
            .map(|v| v == "1")
            .unwrap_or(settings.start_with_windows);
        settings.max_connections = number(text("max_connections")?, settings.max_connections);
        settings.idle_timeout_secs = number(text("idle_timeout_secs")?, settings.idle_timeout_secs);
        settings.login_max_failures =
            number(text("login_max_failures")?, settings.login_max_failures);
        settings.login_lockout_secs =
            number(text("login_lockout_secs")?, settings.login_lockout_secs);
        if let Some(mode) = text("ftp_mode")?.as_deref().and_then(FtpMode::from_db) {
            settings.ftp_mode = mode;
        }
        settings.ftp_port = number(text("ftp_port")?, settings.ftp_port);
        settings.ftp_passive_min = number(text("ftp_passive_min")?, settings.ftp_passive_min);
        settings.ftp_passive_max = number(text("ftp_passive_max")?, settings.ftp_passive_max);
        settings.ftps_implicit = text("ftps_implicit")?.as_deref() == Some("1");
        settings.ftps_implicit_port =
            number(text("ftps_implicit_port")?, settings.ftps_implicit_port);
        settings.hook_command = text("hook_command")?.unwrap_or_default();
        settings.hook_url = text("hook_url")?.unwrap_or_default();
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &Settings) -> DbResult<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let pairs = [
            ("listen_address", settings.listen_address.clone()),
            ("port", settings.port.to_string()),
            (
                "start_with_windows",
                if settings.start_with_windows {
                    "1"
                } else {
                    "0"
                }
                .to_string(),
            ),
            ("max_connections", settings.max_connections.to_string()),
            ("idle_timeout_secs", settings.idle_timeout_secs.to_string()),
            (
                "login_max_failures",
                settings.login_max_failures.to_string(),
            ),
            (
                "login_lockout_secs",
                settings.login_lockout_secs.to_string(),
            ),
            ("ftp_mode", settings.ftp_mode.as_db().to_string()),
            ("ftp_port", settings.ftp_port.to_string()),
            ("ftp_passive_min", settings.ftp_passive_min.to_string()),
            ("ftp_passive_max", settings.ftp_passive_max.to_string()),
            (
                "ftps_implicit",
                if settings.ftps_implicit { "1" } else { "0" }.to_string(),
            ),
            (
                "ftps_implicit_port",
                settings.ftps_implicit_port.to_string(),
            ),
            ("hook_command", settings.hook_command.clone()),
            ("hook_url", settings.hook_url.clone()),
        ];
        for (key, value) in pairs {
            Self::set_value(&tx, key, &value)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Quản trị viên muốn listener ở trạng thái bật hay tắt. Dùng để bật lại sau khi
    /// service khởi động cùng Windows.
    pub fn listener_wanted(&self) -> DbResult<bool> {
        let conn = self.conn.lock();
        Ok(Self::get_value(&conn, "listener_wanted")?.as_deref() == Some("1"))
    }

    pub fn set_listener_wanted(&self, wanted: bool) -> DbResult<()> {
        let conn = self.conn.lock();
        Self::set_value(&conn, "listener_wanted", if wanted { "1" } else { "0" })
    }

    // ----- Thư mục -----

    pub fn folders(&self) -> DbResult<Vec<FolderRow>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT id, path FROM folders ORDER BY path_key")?;
        let rows = stmt.query_map([], |row| {
            Ok(FolderRow {
                id: row.get(0)?,
                path: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn folder(&self, id: i64) -> DbResult<Option<FolderRow>> {
        let conn = self.conn.lock();
        Ok(conn
            .query_row("SELECT id, path FROM folders WHERE id = ?1", [id], |row| {
                Ok(FolderRow {
                    id: row.get(0)?,
                    path: row.get(1)?,
                })
            })
            .optional()?)
    }

    fn ensure_folder_tx(conn: &Connection, path: &str, now_ms: i64) -> DbResult<(i64, bool)> {
        let key = fold_case(path);
        let existing: Option<i64> = conn
            .query_row(
                "SELECT id FROM folders WHERE path_key = ?1",
                [&key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok((id, false));
        }
        conn.execute(
            "INSERT INTO folders (path, path_key, created_at) VALUES (?1, ?2, ?3)",
            params![path, key, now_ms],
        )?;
        Ok((conn.last_insert_rowid(), true))
    }

    /// Trả id của thư mục có đường dẫn này, tạo mới nếu chưa có. Giá trị thứ hai cho
    /// biết thư mục vừa được tạo.
    pub fn ensure_folder(&self, path: &str, now_ms: i64) -> DbResult<(i64, bool)> {
        let conn = self.conn.lock();
        Self::ensure_folder_tx(&conn, path, now_ms)
    }

    pub fn remove_folder(&self, id: i64) -> DbResult<()> {
        let conn = self.conn.lock();
        let used: i64 = conn.query_row(
            "SELECT COUNT(*) FROM grants WHERE folder_id = ?1",
            [id],
            |row| row.get(0),
        )?;
        if used > 0 {
            return Err(DbError::FolderInUse);
        }
        match conn.execute("DELETE FROM folders WHERE id = ?1", [id])? {
            0 => Err(DbError::NotFound),
            _ => Ok(()),
        }
    }

    // ----- Tài khoản -----

    pub fn accounts(&self) -> DbResult<Vec<AccountRow>> {
        let conn = self.conn.lock();
        let sql = format!("SELECT {ACCOUNT_COLUMNS} {ACCOUNT_FROM} ORDER BY a.username_key");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], account_from_row)?;
        let mut accounts: Vec<AccountRow> = rows.collect::<Result<_, _>>()?;
        Self::attach_mounts(&conn, None, &mut accounts)?;
        Ok(accounts)
    }

    fn account_tx(conn: &Connection, id: i64) -> DbResult<AccountRow> {
        let sql = format!("SELECT {ACCOUNT_COLUMNS} {ACCOUNT_FROM} WHERE a.id = ?1");
        let mut row = conn
            .query_row(&sql, [id], account_from_row)
            .optional()?
            .ok_or(DbError::NotFound)?;
        Self::attach_mounts(conn, Some(id), std::slice::from_mut(&mut row))?;
        Ok(row)
    }

    /// Gắn các thư mục bổ sung (quyền tại `/<tên>`) vào các tài khoản vừa đọc.
    fn attach_mounts(
        conn: &Connection,
        only: Option<i64>,
        accounts: &mut [AccountRow],
    ) -> DbResult<()> {
        let mut stmt = conn.prepare(
            "SELECT g.account_id, g.mount, g.folder_id, f.path, g.access \
             FROM grants g JOIN folders f ON f.id = g.folder_id \
             WHERE g.mount <> '/' AND (?1 IS NULL OR g.account_id = ?1) \
             ORDER BY g.account_id, g.mount",
        )?;
        let rows = stmt.query_map([only], |row| {
            let (mount, access): (String, String) = (row.get(1)?, row.get(4)?);
            Ok((
                row.get::<_, i64>(0)?,
                MountRow {
                    name: mount.trim_start_matches('/').to_string(),
                    folder_id: row.get(2)?,
                    folder_path: row.get(3)?,
                    access: Access::from_db(&access).unwrap_or(Access::ReadOnly),
                },
            ))
        })?;
        for row in rows {
            let (account_id, mount) = row?;
            if let Some(account) = accounts.iter_mut().find(|account| account.id == account_id) {
                account.mounts.push(mount);
            }
        }
        Ok(())
    }

    /// Thay toàn bộ thư mục bổ sung của một tài khoản. Tên và đường dẫn đã được kiểm tra.
    pub fn set_account_mounts(
        &self,
        id: i64,
        mounts: &[MountSpec],
        now_ms: i64,
    ) -> DbResult<AccountRow> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        Self::account_tx(&tx, id)?;
        tx.execute(
            "DELETE FROM grants WHERE account_id = ?1 AND mount <> '/'",
            [id],
        )?;
        for mount in mounts {
            let (folder_id, _) = Self::ensure_folder_tx(&tx, &mount.folder_path, now_ms)?;
            tx.execute(
                "INSERT INTO grants (account_id, mount, folder_id, access) VALUES (?1, ?2, ?3, ?4)",
                params![
                    id,
                    format!("/{}", mount.name),
                    folder_id,
                    mount.access.as_db()
                ],
            )?;
        }
        tx.execute(
            "UPDATE accounts SET updated_at = ?2 WHERE id = ?1",
            params![id, now_ms],
        )?;
        let row = Self::account_tx(&tx, id)?;
        tx.commit()?;
        Ok(row)
    }

    pub fn account(&self, id: i64) -> DbResult<AccountRow> {
        let conn = self.conn.lock();
        Self::account_tx(&conn, id)
    }

    pub fn create_account(
        &self,
        username: &str,
        password_hash: &str,
        folder_path: &str,
        access: Access,
        now_ms: i64,
    ) -> DbResult<AccountRow> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let inserted = tx.execute(
            "INSERT INTO accounts (username, username_key, password_hash, enabled, created_at, \
             updated_at, password_changed_at) VALUES (?1, ?2, ?3, 1, ?4, ?4, ?4)",
            params![username, username_key(username), password_hash, now_ms],
        );
        match inserted {
            Ok(_) => {}
            Err(err) if is_unique_violation(&err) => return Err(DbError::UsernameTaken),
            Err(err) => return Err(err.into()),
        }
        let account_id = tx.last_insert_rowid();
        let (folder_id, _) = Self::ensure_folder_tx(&tx, folder_path, now_ms)?;
        tx.execute(
            "INSERT INTO grants (account_id, mount, folder_id, access) VALUES (?1, '/', ?2, ?3)",
            params![account_id, folder_id, access.as_db()],
        )?;
        let row = Self::account_tx(&tx, account_id)?;
        tx.commit()?;
        Ok(row)
    }

    pub fn update_account(
        &self,
        id: i64,
        enabled: Option<bool>,
        access: Option<Access>,
        folder_path: Option<&str>,
        limits: Option<&AccountLimits>,
        now_ms: i64,
    ) -> DbResult<AccountRow> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        Self::account_tx(&tx, id)?;
        if let Some(limits) = limits {
            tx.execute(
                "UPDATE accounts SET expires_at = ?2, allowed_ips = ?3, max_upload_bps = ?4, \
                 max_download_bps = ?5, quota_bytes = ?6 WHERE id = ?1",
                params![
                    id,
                    limits.expires_at_ms,
                    limits.allowed_ips,
                    signed(limits.max_upload_bps),
                    signed(limits.max_download_bps),
                    signed(limits.quota_bytes),
                ],
            )?;
        }
        if let Some(enabled) = enabled {
            tx.execute(
                "UPDATE accounts SET enabled = ?2 WHERE id = ?1",
                params![id, enabled as i64],
            )?;
        }
        if let Some(access) = access {
            tx.execute(
                "UPDATE grants SET access = ?2 WHERE account_id = ?1 AND mount = '/'",
                params![id, access.as_db()],
            )?;
        }
        if let Some(path) = folder_path {
            let (folder_id, _) = Self::ensure_folder_tx(&tx, path, now_ms)?;
            tx.execute(
                "UPDATE grants SET folder_id = ?2 WHERE account_id = ?1 AND mount = '/'",
                params![id, folder_id],
            )?;
        }
        tx.execute(
            "UPDATE accounts SET updated_at = ?2 WHERE id = ?1",
            params![id, now_ms],
        )?;
        let row = Self::account_tx(&tx, id)?;
        tx.commit()?;
        Ok(row)
    }

    /// Đánh dấu một tài khoản là tài khoản khách với hạn dùng cho trước.
    pub fn make_guest(&self, id: i64, expires_at_ms: i64) -> DbResult<AccountRow> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE accounts SET guest = 1, expires_at = ?2 WHERE id = ?1",
            params![id, expires_at_ms],
        )?;
        if changed == 0 {
            return Err(DbError::NotFound);
        }
        Self::account_tx(&conn, id)
    }

    /// Các tài khoản khách đã hết hạn từ trước thời điểm `before_ms`.
    pub fn expired_guests(&self, before_ms: i64) -> DbResult<Vec<AccountRow>> {
        let conn = self.conn.lock();
        let sql = format!(
            "SELECT {ACCOUNT_COLUMNS} {ACCOUNT_FROM} \
             WHERE a.guest = 1 AND a.expires_at IS NOT NULL AND a.expires_at <= ?1"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([before_ms], account_from_row)?;
        let mut accounts: Vec<AccountRow> = rows.collect::<Result<_, _>>()?;
        Self::attach_mounts(&conn, None, &mut accounts)?;
        Ok(accounts)
    }

    pub fn set_password(&self, id: i64, password_hash: &str, now_ms: i64) -> DbResult<AccountRow> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE accounts SET password_hash = ?2, password_changed_at = ?3, updated_at = ?3 \
             WHERE id = ?1",
            params![id, password_hash, now_ms],
        )?;
        if changed == 0 {
            return Err(DbError::NotFound);
        }
        Self::account_tx(&conn, id)
    }

    /// Mọi khóa SSH đã lưu, xếp theo tài khoản rồi theo thứ tự thêm.
    pub fn account_keys(&self) -> DbResult<Vec<KeyRow>> {
        let conn = self.conn.lock();
        let mut statement = conn.prepare(
            "SELECT id, account_id, public_key, algorithm, fingerprint, comment, added_at \
             FROM account_keys ORDER BY account_id, id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(KeyRow {
                id: row.get(0)?,
                account_id: row.get(1)?,
                public_key: row.get(2)?,
                algorithm: row.get(3)?,
                fingerprint: row.get(4)?,
                comment: row.get(5)?,
                added_at_ms: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Thêm một khóa SSH cho tài khoản.
    pub fn add_account_key(
        &self,
        account_id: i64,
        public_key: &str,
        algorithm: &str,
        fingerprint: &str,
        comment: &str,
        now_ms: i64,
    ) -> DbResult<AccountRow> {
        let conn = self.conn.lock();
        let row = Self::account_tx(&conn, account_id)?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM account_keys WHERE account_id = ?1",
            [account_id],
            |row| row.get(0),
        )?;
        if count >= MAX_KEYS_PER_ACCOUNT {
            return Err(DbError::KeyLimit);
        }
        let added = conn.execute(
            "INSERT OR IGNORE INTO account_keys \
             (account_id, public_key, algorithm, fingerprint, comment, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                account_id,
                public_key,
                algorithm,
                fingerprint,
                comment,
                now_ms
            ],
        )?;
        if added == 0 {
            return Err(DbError::KeyExists);
        }
        Ok(row)
    }

    pub fn remove_account_key(&self, account_id: i64, key_id: i64) -> DbResult<AccountRow> {
        let conn = self.conn.lock();
        let row = Self::account_tx(&conn, account_id)?;
        let removed = conn.execute(
            "DELETE FROM account_keys WHERE id = ?1 AND account_id = ?2",
            params![key_id, account_id],
        )?;
        if removed == 0 {
            return Err(DbError::KeyNotFound);
        }
        Ok(row)
    }

    pub fn delete_account(&self, id: i64) -> DbResult<AccountRow> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let row = Self::account_tx(&tx, id)?;
        tx.execute("DELETE FROM pending_uploads WHERE account_id = ?1", [id])?;
        tx.execute("DELETE FROM accounts WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(row)
    }

    pub fn touch_login(&self, id: i64, now_ms: i64) -> DbResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE accounts SET last_login_at = ?2 WHERE id = ?1",
            params![id, now_ms],
        )?;
        Ok(())
    }

    /// Thay toàn bộ thư mục và tài khoản (cùng khóa SSH và thư mục bổ sung) bằng danh sách
    /// cho trước, trong một giao dịch: hoặc tất cả, hoặc không gì cả.
    pub fn replace_accounts(
        &self,
        accounts: &[RestoreAccount],
        folders: &[String],
        now_ms: i64,
    ) -> DbResult<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM pending_uploads; DELETE FROM account_keys; DELETE FROM grants; \
             DELETE FROM accounts; DELETE FROM folders;",
        )?;
        for folder in folders {
            Self::ensure_folder_tx(&tx, folder, now_ms)?;
        }
        for account in accounts {
            let limits = &account.limits;
            let inserted = tx.execute(
                "INSERT INTO accounts (username, username_key, password_hash, enabled, created_at, \
                 updated_at, password_changed_at, expires_at, allowed_ips, max_upload_bps, \
                 max_download_bps, quota_bytes, guest) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    account.username,
                    username_key(&account.username),
                    account.password_hash,
                    account.enabled as i64,
                    now_ms,
                    limits.expires_at_ms,
                    limits.allowed_ips,
                    signed(limits.max_upload_bps),
                    signed(limits.max_download_bps),
                    signed(limits.quota_bytes),
                    account.guest as i64,
                ],
            );
            match inserted {
                Ok(_) => {}
                Err(err) if is_unique_violation(&err) => return Err(DbError::UsernameTaken),
                Err(err) => return Err(err.into()),
            }
            let id = tx.last_insert_rowid();
            let (folder_id, _) = Self::ensure_folder_tx(&tx, &account.folder_path, now_ms)?;
            tx.execute(
                "INSERT INTO grants (account_id, mount, folder_id, access) VALUES (?1, '/', ?2, ?3)",
                params![id, folder_id, account.access.as_db()],
            )?;
            for mount in &account.mounts {
                let (folder_id, _) = Self::ensure_folder_tx(&tx, &mount.folder_path, now_ms)?;
                tx.execute(
                    "INSERT INTO grants (account_id, mount, folder_id, access) VALUES (?1, ?2, ?3, ?4)",
                    params![id, format!("/{}", mount.name), folder_id, mount.access.as_db()],
                )?;
            }
            for key in &account.keys {
                tx.execute(
                    "INSERT OR IGNORE INTO account_keys \
                     (account_id, public_key, algorithm, fingerprint, comment, added_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id,
                        key.openssh,
                        key.algorithm,
                        key.fingerprint,
                        key.comment,
                        now_ms
                    ],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ----- Lịch sử truyền -----

    /// Lưu lượng của các lượt truyền kết thúc từ `since_ms`, gộp theo ngày và theo tài khoản.
    /// Ngày là số ngày kể từ mốc Unix sau khi cộng `offset_ms` (giờ địa phương của bên hỏi).
    pub fn traffic(&self, since_ms: i64, offset_ms: i64) -> DbResult<TrafficRows> {
        let conn = self.conn.lock();
        let finished = "COALESCE(finished_at, started_at)";
        let filter = format!("status <> 'active' AND {finished} >= ?1");
        let read =
            |sql: String, with_offset: bool| -> DbResult<Vec<(String, Direction, u64, u32)>> {
                let mut stmt = conn.prepare(&sql)?;
                let map = |row: &Row<'_>| {
                    let direction: String = row.get(1)?;
                    Ok((
                        row.get::<_, String>(0)?,
                        Direction::from_db(&direction).unwrap_or(Direction::Download),
                        row.get::<_, i64>(2)?.max(0) as u64,
                        row.get::<_, i64>(3)?.max(0) as u32,
                    ))
                };
                let rows = if with_offset {
                    stmt.query_map(params![since_ms, offset_ms], map)?
                        .collect::<Result<_, _>>()?
                } else {
                    stmt.query_map(params![since_ms], map)?
                        .collect::<Result<_, _>>()?
                };
                Ok(rows)
            };
        let by_day = read(
            format!(
                "SELECT CAST(({finished} + ?2) / 86400000 AS TEXT), direction, SUM(bytes), COUNT(*) \
                 FROM transfers WHERE {filter} GROUP BY 1, 2"
            ),
            true,
        )?;
        let by_account = read(
            format!(
                "SELECT username, direction, SUM(bytes), COUNT(*) \
                 FROM transfers WHERE {filter} GROUP BY 1, 2"
            ),
            false,
        )?;
        Ok(TrafficRows {
            by_day: by_day
                .into_iter()
                .filter_map(|(day, direction, bytes, count)| {
                    Some((day.parse().ok()?, direction, bytes, count))
                })
                .collect(),
            by_account,
        })
    }

    /// Id còn trống kế tiếp cho bảng lịch sử.
    pub fn next_transfer_id(&self) -> DbResult<i64> {
        let conn = self.conn.lock();
        let max: Option<i64> =
            conn.query_row("SELECT MAX(id) FROM transfers", [], |row| row.get(0))?;
        Ok(max.unwrap_or(0) + 1)
    }

    pub fn insert_transfer(&self, record: &TransferRecord) -> DbResult<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR REPLACE INTO transfers (id, protocol, session_id, account_id, username, \
             client_addr, direction, path, real_path, total_bytes, start_offset, bytes, \
             started_at, finished_at, status, reason_code, reason, avg_speed) \
             VALUES (?1, ?18, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                record.id,
                record.session_id.to_string(),
                record.account_id,
                record.username,
                record.client_addr,
                record.direction.as_db(),
                record.path,
                record.real_path,
                record.total_bytes.map(|v| v as i64),
                record.start_offset as i64,
                record.bytes as i64,
                record.started_at_ms,
                record.finished_at_ms,
                record.status.as_db(),
                record.reason_code,
                record.reason,
                record.avg_speed_bps as i64,
                record.protocol.as_db(),
            ],
        )?;
        Ok(())
    }

    pub fn finish_transfer(&self, record: &TransferRecord) -> DbResult<Option<HistoryEntry>> {
        let conn = self.conn.lock();
        let changed = conn.execute(
            "UPDATE transfers SET bytes = ?2, finished_at = ?3, status = ?4, reason_code = ?5, \
             reason = ?6, avg_speed = ?7 WHERE id = ?1",
            params![
                record.id,
                record.bytes as i64,
                record.finished_at_ms,
                record.status.as_db(),
                record.reason_code,
                record.reason,
                record.avg_speed_bps as i64,
            ],
        )?;
        if changed == 0 {
            drop(conn);
            self.insert_transfer(record)?;
            return self.history_entry(record.id);
        }
        Self::history_entry_tx(&conn, record.id)
    }

    fn history_entry_tx(conn: &Connection, id: i64) -> DbResult<Option<HistoryEntry>> {
        let sql = format!("SELECT {HISTORY_COLUMNS} FROM transfers WHERE id = ?1");
        Ok(conn.query_row(&sql, [id], history_from_row).optional()?)
    }

    pub fn history_entry(&self, id: i64) -> DbResult<Option<HistoryEntry>> {
        let conn = self.conn.lock();
        Self::history_entry_tx(&conn, id)
    }

    /// Ghi nhận máy khách đã đổi tên một tệp vừa tải lên xong (ví dụ `x.filepart`
    /// thành `x`). Chỉ khớp lượt tải lên thành công gần nhất của đúng tài khoản và
    /// đúng đường dẫn, kết thúc sau `since_ms`.
    pub fn mark_renamed(
        &self,
        account_id: i64,
        from: &str,
        to: &str,
        since_ms: i64,
    ) -> DbResult<Option<HistoryEntry>> {
        let conn = self.conn.lock();
        let id: Option<i64> = conn
            .query_row(
                "SELECT id FROM transfers WHERE account_id = ?1 AND direction = 'upload' \
                 AND status = 'completed' AND COALESCE(renamed_to, path) = ?2 \
                 AND finished_at >= ?3 ORDER BY id DESC LIMIT 1",
                params![account_id, from, since_ms],
                |row| row.get(0),
            )
            .optional()?;
        let Some(id) = id else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE transfers SET renamed_to = ?2 WHERE id = ?1",
            params![id, to],
        )?;
        Self::history_entry_tx(&conn, id)
    }

    /// Khi service khởi động, mọi lượt còn ghi là đang chạy thực ra đã bị cắt ngang
    /// do service dừng đột ngột.
    pub fn close_dangling_transfers(&self, now_ms: i64) -> DbResult<usize> {
        let conn = self.conn.lock();
        Ok(conn.execute(
            "UPDATE transfers SET status = 'interrupted', finished_at = ?1, \
             reason_code = 'service_stopped', \
             reason = 'The service stopped while this transfer was running' \
             WHERE status = 'active'",
            [now_ms],
        )?)
    }

    /// Trang lịch sử mới nhất trước, không gồm lượt đang chạy.
    pub fn history(
        &self,
        limit: u32,
        before_id: Option<i64>,
        status: Option<TransferStatus>,
        query: Option<&str>,
    ) -> DbResult<(Vec<HistoryEntry>, bool)> {
        let conn = self.conn.lock();
        let limit = limit.clamp(1, 500) as i64;
        let pattern = query.map(str::trim).filter(|q| !q.is_empty()).map(|q| {
            format!(
                "%{}%",
                q.replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )
        });
        let sql = format!(
            "SELECT {HISTORY_COLUMNS} FROM transfers \
             WHERE status != 'active' \
             AND (?1 IS NULL OR id < ?1) \
             AND (?2 IS NULL OR status = ?2) \
             AND (?3 IS NULL OR path LIKE ?3 ESCAPE '\\' OR renamed_to LIKE ?3 ESCAPE '\\' \
                  OR username LIKE ?3 ESCAPE '\\' OR client_addr LIKE ?3 ESCAPE '\\') \
             ORDER BY id DESC LIMIT ?4"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            params![
                before_id,
                status.map(TransferStatus::as_db),
                pattern,
                limit + 1
            ],
            history_from_row,
        )?;
        let mut entries: Vec<HistoryEntry> = rows.collect::<Result<_, _>>()?;
        let has_more = entries.len() as i64 > limit;
        entries.truncate(limit as usize);
        Ok((entries, has_more))
    }

    pub fn clear_history(&self) -> DbResult<usize> {
        let conn = self.conn.lock();
        Ok(conn.execute("DELETE FROM transfers WHERE status != 'active'", [])?)
    }

    /// Giữ lại `keep` dòng lịch sử mới nhất.
    pub fn prune_history(&self, keep: u32) -> DbResult<usize> {
        let conn = self.conn.lock();
        Ok(conn.execute(
            "DELETE FROM transfers WHERE status != 'active' AND id <= \
             (SELECT id FROM transfers ORDER BY id DESC LIMIT 1 OFFSET ?1)",
            [keep as i64],
        )?)
    }

    // ----- Tải dở -----

    pub fn pending_uploads(&self) -> DbResult<Vec<PendingUpload>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, account_id, path, staging_name, bytes, created_at, updated_at \
             FROM pending_uploads",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PendingUpload {
                id: row.get(0)?,
                account_id: row.get(1)?,
                path: row.get(2)?,
                staging_name: row.get(3)?,
                bytes: row.get::<_, i64>(4)?.max(0) as u64,
                created_at_ms: row.get(5)?,
                updated_at_ms: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

impl PendingStore for Db {
    fn save(&self, pending: &PendingUpload) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO pending_uploads (id, account_id, path, path_key, staging_name, bytes, \
             created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(id) DO UPDATE SET bytes = excluded.bytes, updated_at = excluded.updated_at",
            params![
                pending.id,
                pending.account_id,
                pending.path,
                fold_case(&pending.path),
                pending.staging_name,
                pending.bytes as i64,
                pending.created_at_ms,
                pending.updated_at_ms,
            ],
        )
        .map(|_| ())
        .map_err(|err| err.to_string())
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM pending_uploads WHERE id = ?1", [id])
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

fn migrate(conn: &mut Connection) -> DbResult<()> {
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let supported = MIGRATIONS.len() as u32;
    if current > supported {
        return Err(DbError::SchemaTooNew {
            found: current,
            supported,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
        tx.commit()?;
        tracing::info!(version = index + 1, "đã nâng cấp lược đồ cơ sở dữ liệu");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyle_core::vpath::VPath;

    fn record(id: i64, account_id: i64, path: &str, direction: Direction) -> TransferRecord {
        TransferRecord {
            id,
            protocol: fyle_shared::Protocol::Sftp,
            session_id: 9,
            account_id,
            username: "ketoan".into(),
            client_addr: "192.168.1.30:51000".into(),
            direction,
            path: path.into(),
            real_path: format!("D:\\Share{}", path.replace('/', "\\")),
            total_bytes: Some(1000),
            start_offset: 0,
            bytes: 0,
            started_at_ms: 1_000 + id,
            finished_at_ms: None,
            status: TransferStatus::Active,
            reason_code: None,
            reason: None,
            avg_speed_bps: 0,
        }
    }

    fn finished(mut record: TransferRecord, status: TransferStatus, bytes: u64) -> TransferRecord {
        record.status = status;
        record.bytes = bytes;
        record.finished_at_ms = Some(record.started_at_ms + 500);
        record.avg_speed_bps = bytes * 2;
        record
    }

    #[test]
    fn migrations_are_versioned_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fyle.db");
        {
            let db = Db::open(&path).unwrap();
            assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
            db.set_listener_wanted(true).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        assert!(db.listener_wanted().unwrap());

        // Cơ sở dữ liệu từ phiên bản mới hơn bị từ chối thay vì bị ghi đè.
        drop(db);
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        assert!(matches!(
            Db::open(&path),
            Err(DbError::SchemaTooNew { found: 99, .. })
        ));
    }

    #[test]
    fn a_database_from_the_first_release_is_upgraded_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fyle.db");
        {
            // Cơ sở dữ liệu như bản phát hành đầu để lại: chỉ có lược đồ v1 và dữ liệu của nó.
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(MIGRATIONS[0]).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
            conn.execute_batch(
                "INSERT INTO settings (key, value) VALUES ('port', '2200'), ('listener_wanted', '1');
                 INSERT INTO folders (id, path, path_key, created_at) VALUES (1, 'D:\\Chia sẻ', 'd:\\chia sẻ', 5);
                 INSERT INTO accounts (id, username, username_key, password_hash, enabled, created_at, updated_at, password_changed_at)
                     VALUES (1, 'KeToan', 'ketoan', '$hash', 1, 5, 5, 5);
                 INSERT INTO grants (account_id, mount, folder_id, access) VALUES (1, '/', 1, 'rw');",
            )
            .unwrap();
        }

        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), MIGRATIONS.len() as u32);
        assert_eq!(db.load_settings().unwrap().port, 2200);
        assert!(db.listener_wanted().unwrap());
        let accounts = db.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        let account = &accounts[0];
        assert_eq!(
            (account.username.as_str(), account.enabled, account.access),
            ("KeToan", true, Access::ReadWrite)
        );
        assert_eq!(account.folder_path, "D:\\Chia sẻ");
        // Cột mới nhận giá trị mặc định: không giới hạn, không phải tài khoản khách.
        assert_eq!(account.limits, AccountLimits::default());
        assert!(!account.guest && account.mounts.is_empty());
        assert!(db.account_keys().unwrap().is_empty());

        // Các tính năng mới dùng được ngay trên dữ liệu cũ.
        db.add_account_key(
            account.id,
            "ssh-ed25519 AAAA",
            "ssh-ed25519",
            "SHA256:x",
            "",
            9,
        )
        .unwrap();
        let guest = db.make_guest(account.id, 1_000).unwrap();
        assert!(guest.guest);
        assert_eq!(guest.limits.expires_at_ms, Some(1_000));
    }

    #[test]
    fn settings_round_trip_with_defaults() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.load_settings().unwrap(), Settings::default());
        assert!(!db.listener_wanted().unwrap());
        let custom = Settings {
            listen_address: "192.168.1.17".into(),
            port: 2022,
            start_with_windows: false,
            max_connections: 7,
            idle_timeout_secs: 120,
            login_max_failures: 3,
            login_lockout_secs: 60,
            ftp_mode: FtpMode::TlsRequired,
            ftp_port: 2121,
            ftp_passive_min: 40_000,
            ftp_passive_max: 40_050,
            ftps_implicit: true,
            ftps_implicit_port: 9990,
            hook_command: r#"powershell.exe -File "C:\Kịch bản\sau khi tải.ps1""#.into(),
            hook_url: "http://192.168.1.5:8080/hook".into(),
        };
        db.save_settings(&custom).unwrap();
        assert_eq!(db.load_settings().unwrap(), custom);
    }

    #[test]
    fn account_keys_are_stored_per_account_and_removed_with_it() {
        let db = Db::open_in_memory().unwrap();
        let a = db
            .create_account("a", "$hash", "D:\\A", Access::ReadWrite, 10)
            .unwrap();
        let b = db
            .create_account("b", "$hash", "D:\\B", Access::ReadOnly, 10)
            .unwrap();
        let add = |account: i64, fingerprint: &str| {
            db.add_account_key(
                account,
                "ssh-ed25519 AAAA",
                "ssh-ed25519",
                fingerprint,
                "ghi chú",
                20,
            )
        };
        assert_eq!(add(a.id, "SHA256:one").unwrap().id, a.id);
        assert!(matches!(add(a.id, "SHA256:one"), Err(DbError::KeyExists)));
        // Cùng một khóa được phép dùng cho tài khoản khác.
        add(b.id, "SHA256:one").unwrap();
        add(a.id, "SHA256:two").unwrap();
        assert!(matches!(add(999, "SHA256:x"), Err(DbError::NotFound)));

        let keys = db.account_keys().unwrap();
        let of_a: Vec<&KeyRow> = keys.iter().filter(|key| key.account_id == a.id).collect();
        assert_eq!(of_a.len(), 2);
        assert_eq!(
            (
                of_a[0].fingerprint.as_str(),
                of_a[0].comment.as_str(),
                of_a[0].added_at_ms
            ),
            ("SHA256:one", "ghi chú", 20)
        );

        // Khóa của tài khoản này không gỡ được qua tài khoản khác.
        assert!(matches!(
            db.remove_account_key(b.id, of_a[0].id),
            Err(DbError::KeyNotFound)
        ));
        assert!(matches!(
            db.remove_account_key(999, of_a[0].id),
            Err(DbError::NotFound)
        ));
        db.remove_account_key(a.id, of_a[0].id).unwrap();
        assert!(matches!(
            db.remove_account_key(a.id, of_a[0].id),
            Err(DbError::KeyNotFound)
        ));

        for index in 0..MAX_KEYS_PER_ACCOUNT - 1 {
            add(a.id, &format!("SHA256:more-{index}")).unwrap();
        }
        assert!(matches!(
            add(a.id, "SHA256:too-many"),
            Err(DbError::KeyLimit)
        ));

        db.delete_account(a.id).unwrap();
        let left = db.account_keys().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].account_id, b.id);
    }

    #[test]
    fn accounts_folders_and_grants() {
        let db = Db::open_in_memory().unwrap();
        let a = db
            .create_account(
                "KeToan",
                "$hash1",
                "D:\\Share\\Kế toán",
                Access::ReadWrite,
                10,
            )
            .unwrap();
        assert_eq!(
            (a.username.as_str(), a.enabled, a.access),
            ("KeToan", true, Access::ReadWrite)
        );
        assert_eq!(a.folder_path, "D:\\Share\\Kế toán");
        assert_eq!(a.last_login_at_ms, None);

        // Tên đăng nhập trùng, không phân biệt hoa thường.
        assert!(matches!(
            db.create_account("ketoan", "$x", "D:\\Other", Access::ReadOnly, 11),
            Err(DbError::UsernameTaken)
        ));
        assert_eq!(
            db.folders().unwrap().len(),
            1,
            "failed insert must not leave a folder"
        );

        // Hai tài khoản dùng chung một thư mục (đường dẫn so không phân biệt hoa thường).
        let b = db
            .create_account("kho", "$hash2", "d:\\share\\kế toán", Access::ReadOnly, 12)
            .unwrap();
        assert_eq!(b.folder_id, a.folder_id);
        assert_eq!(db.folders().unwrap().len(), 1);

        let b = db
            .update_account(
                b.id,
                Some(false),
                Some(Access::ReadWrite),
                Some("E:\\Kho"),
                None,
                20,
            )
            .unwrap();
        assert_eq!(b.limits, AccountLimits::default());
        let limits = AccountLimits {
            expires_at_ms: Some(99_000),
            allowed_ips: "192.168.1.0/24, 10.0.0.5".into(),
            max_upload_bps: Some(500_000),
            max_download_bps: None,
            quota_bytes: Some(5 << 30),
        };
        let limited = db
            .update_account(b.id, None, None, None, Some(&limits), 30)
            .unwrap();
        assert_eq!(limited.limits, limits);
        assert!(!limited.guest);
        assert_eq!(db.account(b.id).unwrap().limits, limits);
        // Thay giới hạn là thay toàn bộ: trường để trống trở về không giới hạn.
        let cleared = db
            .update_account(b.id, None, None, None, Some(&AccountLimits::default()), 31)
            .unwrap();
        assert_eq!(cleared.limits, AccountLimits::default());

        // Thư mục bổ sung: mỗi thư mục một tên và một quyền riêng; thay là thay toàn bộ.
        assert!(cleared.mounts.is_empty());
        let spec = |name: &str, path: &str, access| MountSpec {
            name: name.to_string(),
            folder_path: path.to_string(),
            access,
        };
        let mounted = db
            .set_account_mounts(
                b.id,
                &[
                    spec("Lưu trữ", "F:\\Lưu trữ", Access::ReadOnly),
                    spec("Hộp thư", "d:\\SHARE\\Kế toán", Access::ReadWrite),
                ],
                40,
            )
            .unwrap();
        let seen: Vec<(&str, &str, Access)> = mounted
            .mounts
            .iter()
            .map(|mount| {
                (
                    mount.name.as_str(),
                    mount.folder_path.as_str(),
                    mount.access,
                )
            })
            .collect();
        // Thư mục đã có (so không phân biệt hoa thường) được dùng lại, không tạo bản ghi mới.
        assert_eq!(
            seen,
            [
                ("Hộp thư", "D:\\Share\\Kế toán", Access::ReadWrite),
                ("Lưu trữ", "F:\\Lưu trữ", Access::ReadOnly),
            ]
        );
        assert_eq!(mounted.mounts[0].folder_id, a.folder_id);
        assert_eq!(db.account(b.id).unwrap().mounts, mounted.mounts);
        let listed = db.accounts().unwrap();
        assert_eq!(
            listed.iter().find(|row| row.id == b.id).unwrap().mounts,
            mounted.mounts
        );
        assert!(listed
            .iter()
            .find(|row| row.id == a.id)
            .unwrap()
            .mounts
            .is_empty());
        // Thư mục đang được một thư mục bổ sung dùng thì không xóa được.
        let archive = mounted.mounts[1].folder_id;
        assert!(matches!(
            db.remove_folder(archive),
            Err(DbError::FolderInUse)
        ));
        let reduced = db
            .set_account_mounts(b.id, &[spec("Hộp thư", "E:\\Kho", Access::ReadOnly)], 41)
            .unwrap();
        assert_eq!(reduced.mounts.len(), 1);
        assert_eq!(
            (
                reduced.mounts[0].folder_path.as_str(),
                reduced.mounts[0].access
            ),
            ("E:\\Kho", Access::ReadOnly)
        );
        db.remove_folder(archive).unwrap();
        assert!(matches!(
            db.set_account_mounts(999, &[], 42),
            Err(DbError::NotFound)
        ));

        // Tài khoản khách: có cờ riêng và hạn dùng; chỉ khách đã quá hạn mới nằm trong danh sách dọn.
        assert!(db.expired_guests(i64::MAX).unwrap().is_empty());
        let guest = db.make_guest(b.id, 5_000).unwrap();
        assert!(guest.guest);
        assert_eq!(guest.limits.expires_at_ms, Some(5_000));
        assert!(db.expired_guests(4_999).unwrap().is_empty());
        let due = db.expired_guests(5_000).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, b.id);
        assert!(matches!(db.make_guest(999, 1), Err(DbError::NotFound)));
        assert_eq!(
            (b.enabled, b.access, b.folder_path.as_str()),
            (false, Access::ReadWrite, "E:\\Kho")
        );
        assert_eq!(db.folders().unwrap().len(), 2);

        let a = db.set_password(a.id, "$hash3", 30).unwrap();
        assert_eq!(
            (a.password_hash.as_str(), a.password_changed_at_ms),
            ("$hash3", 30)
        );
        db.touch_login(a.id, 40).unwrap();
        assert_eq!(db.account(a.id).unwrap().last_login_at_ms, Some(40));

        assert!(matches!(
            db.remove_folder(a.folder_id),
            Err(DbError::FolderInUse)
        ));
        db.delete_account(a.id).unwrap();
        db.remove_folder(a.folder_id).unwrap();
        assert!(matches!(
            db.remove_folder(a.folder_id),
            Err(DbError::NotFound)
        ));
        assert!(matches!(db.account(a.id), Err(DbError::NotFound)));
        assert!(matches!(
            db.set_password(999, "$h", 1),
            Err(DbError::NotFound)
        ));
        assert_eq!(db.accounts().unwrap().len(), 1);
    }

    #[test]
    fn transfer_history_lifecycle() {
        let db = Db::open_in_memory().unwrap();
        assert_eq!(db.next_transfer_id().unwrap(), 1);
        for id in 1..=5 {
            let direction = if id % 2 == 0 {
                Direction::Upload
            } else {
                Direction::Download
            };
            db.insert_transfer(&record(
                id,
                1,
                &format!("/Báo cáo/tệp {id}.xlsx"),
                direction,
            ))
            .unwrap();
        }
        assert_eq!(db.next_transfer_id().unwrap(), 6);
        // Lượt đang chạy không nằm trong lịch sử.
        assert!(db.history(10, None, None, None).unwrap().0.is_empty());

        let done = db
            .finish_transfer(&finished(
                record(1, 1, "/Báo cáo/tệp 1.xlsx", Direction::Download),
                TransferStatus::Completed,
                1000,
            ))
            .unwrap()
            .unwrap();
        assert_eq!(
            (done.status, done.bytes, done.avg_speed_bps),
            (TransferStatus::Completed, 1000, 2000)
        );
        assert_eq!(done.file_name, "tệp 1.xlsx");

        let mut failed = finished(
            record(2, 1, "/Báo cáo/tệp 2.xlsx", Direction::Upload),
            TransferStatus::Failed,
            300,
        );
        failed.reason_code = Some("disk_full".into());
        failed.reason = Some("There is not enough space on the disk.".into());
        db.finish_transfer(&failed).unwrap();

        // Service khởi động lại: ba lượt còn dang dở được đánh dấu bị ngắt.
        assert_eq!(db.close_dangling_transfers(9_999).unwrap(), 3);
        let (all, more) = db.history(10, None, None, None).unwrap();
        assert!(!more);
        assert_eq!(
            all.iter().map(|e| e.id).collect::<Vec<_>>(),
            [5, 4, 3, 2, 1]
        );
        assert_eq!(all[0].reason_code.as_deref(), Some("service_stopped"));

        let (page, more) = db.history(2, None, None, None).unwrap();
        assert!(more);
        assert_eq!(page.iter().map(|e| e.id).collect::<Vec<_>>(), [5, 4]);
        let (page, more) = db.history(2, Some(4), None, None).unwrap();
        assert!(more);
        assert_eq!(page.iter().map(|e| e.id).collect::<Vec<_>>(), [3, 2]);

        let (only_failed, _) = db
            .history(10, None, Some(TransferStatus::Failed), None)
            .unwrap();
        assert_eq!(only_failed.len(), 1);
        assert_eq!(only_failed[0].reason_code.as_deref(), Some("disk_full"));
        let (search, _) = db.history(10, None, None, Some("tệp 3")).unwrap();
        assert_eq!(search.iter().map(|e| e.id).collect::<Vec<_>>(), [3]);
        let (literal, _) = db.history(10, None, None, Some("%")).unwrap();
        assert!(literal.is_empty(), "wildcards in the query are literal");

        assert_eq!(db.prune_history(2).unwrap(), 3);
        assert_eq!(db.history(10, None, None, None).unwrap().0.len(), 2);
        assert_eq!(db.clear_history().unwrap(), 2);
        assert_eq!(db.next_transfer_id().unwrap(), 1);
    }

    #[test]
    fn finish_without_start_still_records_the_transfer() {
        let db = Db::open_in_memory().unwrap();
        let entry = db
            .finish_transfer(&finished(
                record(42, 3, "/x.bin", Direction::Upload),
                TransferStatus::Interrupted,
                10,
            ))
            .unwrap()
            .unwrap();
        assert_eq!((entry.id, entry.status), (42, TransferStatus::Interrupted));
    }

    #[test]
    fn client_side_rename_is_attached_to_the_upload() {
        let db = Db::open_in_memory().unwrap();
        let upload = finished(
            record(1, 7, "/ảnh/IMG_001.jpg.filepart", Direction::Upload),
            TransferStatus::Completed,
            500,
        );
        db.finish_transfer(&upload).unwrap();
        let download = finished(
            record(2, 7, "/ảnh/khác.jpg", Direction::Download),
            TransferStatus::Completed,
            500,
        );
        db.finish_transfer(&download).unwrap();

        // Tài khoản khác hoặc đường dẫn khác thì không khớp.
        assert!(db
            .mark_renamed(8, "/ảnh/IMG_001.jpg.filepart", "/ảnh/IMG_001.jpg", 0)
            .unwrap()
            .is_none());
        assert!(db
            .mark_renamed(7, "/ảnh/khác.jpg", "/ảnh/x.jpg", 0)
            .unwrap()
            .is_none());
        // Lượt tải lên quá cũ cũng không khớp.
        assert!(db
            .mark_renamed(7, "/ảnh/IMG_001.jpg.filepart", "/ảnh/IMG_001.jpg", i64::MAX)
            .unwrap()
            .is_none());

        let entry = db
            .mark_renamed(7, "/ảnh/IMG_001.jpg.filepart", "/ảnh/IMG_001.jpg", 0)
            .unwrap()
            .unwrap();
        assert_eq!(entry.renamed_to.as_deref(), Some("/ảnh/IMG_001.jpg"));
        assert_eq!(entry.file_name, "IMG_001.jpg");
        assert_eq!(entry.path, "/ảnh/IMG_001.jpg.filepart");

        // Đổi tên lần nữa nối tiếp từ tên mới.
        let entry = db
            .mark_renamed(7, "/ảnh/IMG_001.jpg", "/ảnh/bìa.jpg", 0)
            .unwrap()
            .unwrap();
        assert_eq!(entry.renamed_to.as_deref(), Some("/ảnh/bìa.jpg"));
    }

    #[test]
    fn traffic_is_grouped_by_local_day_and_by_account() {
        const DAY: i64 = 86_400_000;
        let db = Db::open_in_memory().unwrap();
        let add = |id: i64, username: &str, direction: Direction, finished_at: i64, bytes: u64| {
            let mut entry = record(id, 1, &format!("/tệp {id}"), direction);
            entry.username = username.into();
            entry.started_at_ms = finished_at - 500;
            db.insert_transfer(&entry).unwrap();
            db.finish_transfer(&finished(entry, TransferStatus::Completed, bytes))
                .unwrap();
        };
        add(1, "ketoan", Direction::Upload, 10 * DAY + 1000, 100);
        add(2, "ketoan", Direction::Download, 10 * DAY + 2000, 40);
        add(3, "ketoan", Direction::Upload, 10 * DAY + 3000, 5);
        // 23:00 UTC của ngày 11.
        add(4, "kho", Direction::Upload, 11 * DAY + 23 * 3_600_000, 7);
        // Lượt còn đang chạy không được tính.
        db.insert_transfer(&record(5, 1, "/đang chạy", Direction::Upload))
            .unwrap();

        let rows = db.traffic(0, 0).unwrap();
        let mut by_day = rows.by_day.clone();
        by_day.sort_by_key(|row| (row.0, row.1 == Direction::Download));
        assert_eq!(
            by_day,
            [
                (10, Direction::Upload, 105, 2),
                (10, Direction::Download, 40, 1),
                (11, Direction::Upload, 7, 1),
            ]
        );
        let mut by_account = rows.by_account;
        by_account.sort_by_key(|row| (row.0.clone(), row.1 == Direction::Download));
        assert_eq!(
            by_account,
            [
                ("ketoan".to_string(), Direction::Upload, 105, 2),
                ("ketoan".to_string(), Direction::Download, 40, 1),
                ("kho".to_string(), Direction::Upload, 7, 1),
            ]
        );
        // Lệch +7 giờ: lượt lúc 23:00 UTC thuộc về ngày hôm sau theo giờ địa phương.
        let shifted = db.traffic(0, 7 * 3_600_000).unwrap();
        assert!(shifted.by_day.contains(&(12, Direction::Upload, 7, 1)));
        // Chỉ tính các lượt kết thúc từ mốc cho trước.
        let recent = db.traffic(11 * DAY, 0).unwrap();
        assert_eq!(recent.by_day, [(11, Direction::Upload, 7, 1)]);
        assert_eq!(recent.by_account.len(), 1);
    }

    #[test]
    fn restoring_replaces_every_account_in_one_transaction() {
        let db = Db::open_in_memory().unwrap();
        let old = db
            .create_account("cu", "$hash", "D:\\Cũ", Access::ReadWrite, 1)
            .unwrap();
        db.add_account_key(
            old.id,
            "ssh-ed25519 AAAA cũ",
            "ssh-ed25519",
            "SHA256:cu",
            "",
            1,
        )
        .unwrap();
        db.ensure_folder("D:\\Không dùng", 1).unwrap();

        let account = |name: &str, folder: &str| RestoreAccount {
            username: name.into(),
            password_hash: "$hash".into(),
            enabled: true,
            folder_path: folder.into(),
            access: Access::ReadOnly,
            limits: AccountLimits::default(),
            guest: false,
            keys: Vec::new(),
            mounts: Vec::new(),
        };
        let mut first = account("KeToan", "D:\\Share\\Kế toán");
        first.enabled = false;
        first.guest = true;
        first.limits.quota_bytes = Some(5 << 20);
        first.limits.allowed_ips = "10.0.0.0/8".into();
        first.keys = vec![UserKey {
            openssh: "ssh-ed25519 AAAA máy-trạm".into(),
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:moi".into(),
            comment: "máy-trạm".into(),
        }];
        first.mounts = vec![MountSpec {
            name: "Kho".into(),
            folder_path: "E:\\Kho".into(),
            access: Access::ReadWrite,
        }];
        // Tài khoản thứ hai dùng chính thư mục bổ sung ở trên làm thư mục chính.
        let second = account("kho", "e:\\kho");
        db.replace_accounts(&[first, second], &["F:\\Trống".to_string()], 50)
            .unwrap();

        let rows = db.accounts().unwrap();
        let names: Vec<&str> = rows.iter().map(|row| row.username.as_str()).collect();
        assert_eq!(names, ["KeToan", "kho"]);
        let restored = &rows[0];
        assert_eq!(
            (restored.enabled, restored.guest, restored.access),
            (false, true, Access::ReadOnly)
        );
        assert_eq!(restored.limits.quota_bytes, Some(5 << 20));
        assert_eq!(restored.limits.allowed_ips, "10.0.0.0/8");
        assert_eq!(restored.folder_path, "D:\\Share\\Kế toán");
        assert_eq!(restored.mounts.len(), 1);
        assert_eq!(
            (restored.mounts[0].name.as_str(), restored.mounts[0].access),
            ("Kho", Access::ReadWrite)
        );
        assert_eq!(rows[1].folder_id, restored.mounts[0].folder_id);
        let keys = db.account_keys().unwrap();
        assert_eq!(keys.len(), 1);
        assert_eq!(
            (keys[0].account_id, keys[0].fingerprint.as_str()),
            (restored.id, "SHA256:moi")
        );
        // Thư mục cũ không còn; thư mục trong bản sao lưu có mặt kể cả khi chưa cấp cho ai.
        let folders: Vec<String> = db.folders().unwrap().into_iter().map(|f| f.path).collect();
        assert_eq!(folders, ["D:\\Share\\Kế toán", "E:\\Kho", "F:\\Trống"]);

        // Một tên xuất hiện hai lần: không có gì thay đổi.
        let twice = [account("a", "D:\\A"), account("A", "D:\\B")];
        assert!(matches!(
            db.replace_accounts(&twice, &[], 60),
            Err(DbError::UsernameTaken)
        ));
        assert_eq!(db.accounts().unwrap().len(), 2);
        assert_eq!(db.folders().unwrap().len(), 3);
    }

    #[test]
    fn pending_uploads_persist_and_follow_account_deletion() {
        let db = Db::open_in_memory().unwrap();
        let account = db
            .create_account("u1", "$h", "D:\\Share", Access::ReadWrite, 1)
            .unwrap();
        let mut pending =
            PendingUpload::new(account.id, &VPath::parse("/Video/buổi họp.mp4").unwrap());
        PendingStore::save(&db, &pending).unwrap();
        pending.bytes = 4096;
        pending.updated_at_ms += 5;
        PendingStore::save(&db, &pending).unwrap();
        assert_eq!(db.pending_uploads().unwrap(), vec![pending.clone()]);

        let other = PendingUpload::new(account.id, &VPath::parse("/b.bin").unwrap());
        PendingStore::save(&db, &other).unwrap();
        PendingStore::remove(&db, &other.id).unwrap();
        assert_eq!(db.pending_uploads().unwrap().len(), 1);

        db.delete_account(account.id).unwrap();
        assert!(db.pending_uploads().unwrap().is_empty());
    }
}
