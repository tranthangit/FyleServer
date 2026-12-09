//! Băm và kiểm tra mật khẩu bằng Argon2id, cùng bộ giới hạn tốc độ thử đăng nhập.
//!
//! Mật khẩu chỉ tồn tại trong bộ nhớ trong lúc băm hoặc so khớp và không bao giờ
//! được ghi vào log.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use argon2::Argon2;
use parking_lot::Mutex;

pub const MIN_PASSWORD_CHARS: usize = 8;
pub const MAX_PASSWORD_BYTES: usize = 256;
pub const MAX_USERNAME_CHARS: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    #[error("password must have at least {MIN_PASSWORD_CHARS} characters")]
    PasswordTooShort,
    #[error("password must not exceed {MAX_PASSWORD_BYTES} bytes")]
    PasswordTooLong,
    #[error("username must be 1-{MAX_USERNAME_CHARS} characters: letters, digits, '.', '_' or '-', starting with a letter or digit")]
    UsernameInvalid,
    #[error("password hashing failed: {0}")]
    Hash(String),
}

pub fn validate_password(password: &str) -> Result<(), CredentialError> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(CredentialError::PasswordTooShort);
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(CredentialError::PasswordTooLong);
    }
    Ok(())
}

/// Tên đăng nhập chỉ gồm ASCII để mọi máy khách gõ và mã hóa giống nhau.
pub fn validate_username(username: &str) -> Result<(), CredentialError> {
    let mut chars = username.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if first_ok && rest_ok && username.len() <= MAX_USERNAME_CHARS {
        Ok(())
    } else {
        Err(CredentialError::UsernameInvalid)
    }
}

/// Khóa tra cứu tên đăng nhập, không phân biệt hoa thường.
pub fn username_key(username: &str) -> String {
    username.to_ascii_lowercase()
}

/// Băm mật khẩu thành chuỗi PHC (`$argon2id$v=19$...`) với salt ngẫu nhiên.
pub fn hash_password(password: &str) -> Result<String, CredentialError> {
    validate_password(password)?;
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|err| CredentialError::Hash(err.to_string()))
}

/// `text` có phải một chuỗi băm Argon2 dạng PHC mà máy chủ này kiểm tra được không.
pub fn is_password_hash(text: &str) -> bool {
    PasswordHash::new(text).is_ok_and(|parsed| {
        parsed.algorithm.as_str().starts_with("argon2") && parsed.hash.is_some()
    })
}

/// So khớp mật khẩu với chuỗi PHC đã lưu. Tham số Argon2 lấy từ chính chuỗi băm.
pub fn verify_password(stored_hash: &str, password: &str) -> bool {
    if password.len() > MAX_PASSWORD_BYTES {
        return false;
    }
    match PasswordHash::new(stored_hash) {
        Ok(parsed) => Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

/// Thực hiện một lần so khớp giả có cùng chi phí khi tên đăng nhập không tồn tại
/// hoặc bị vô hiệu hóa, để thời gian phản hồi không tiết lộ tài khoản nào có thật.
pub fn verify_decoy(password: &str) {
    static DECOY: OnceLock<String> = OnceLock::new();
    let hash = DECOY.get_or_init(|| {
        let seed: [u8; 16] = rand::random();
        let secret: String = seed.iter().map(|b| format!("{b:02x}")).collect();
        Argon2::default()
            .hash_password(secret.as_bytes())
            .map(|hash| hash.to_string())
            .unwrap_or_default()
    });
    let _ = verify_password(hash, password);
}

// Bỏ các ký tự dễ nhầm khi đọc hoặc gõ lại: 0/O, 1/l/I.
const GUEST_NAME_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
const PASSWORD_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz23456789";

fn random_text(alphabet: &[u8], len: usize) -> String {
    (0..len)
        .map(|_| alphabet[rand::random_range(0..alphabet.len())] as char)
        .collect()
}

/// Tên đăng nhập cho một tài khoản khách: `khach-` kèm bốn ký tự ngẫu nhiên.
pub fn generate_guest_name() -> String {
    format!("khach-{}", random_text(GUEST_NAME_ALPHABET, 4))
}

/// Mật khẩu ngẫu nhiên 12 ký tự chữ và số (khoảng 69 bit), lấy từ bộ sinh số ngẫu nhiên
/// mật mã của hệ điều hành.
pub fn generate_password() -> String {
    random_text(PASSWORD_ALPHABET, 12)
}

#[derive(Default)]
struct Attempts {
    failures: VecDeque<Instant>,
    blocked_until: Option<Instant>,
}

/// Giới hạn số lần đăng nhập sai theo địa chỉ máy khách.
#[derive(Default)]
pub struct LoginLimiter {
    entries: Mutex<HashMap<IpAddr, Attempts>>,
}

impl LoginLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Địa chỉ còn bị khóa bao lâu nữa, nếu đang bị khóa.
    pub fn blocked_for(&self, ip: IpAddr, now: Instant) -> Option<Duration> {
        let entries = self.entries.lock();
        let until = entries.get(&ip)?.blocked_until?;
        until.checked_duration_since(now).filter(|d| !d.is_zero())
    }

    /// Ghi nhận một lần đăng nhập sai. Trả `true` nếu địa chỉ vừa bị khóa.
    /// `max_failures == 0` nghĩa là tắt giới hạn.
    pub fn record_failure(
        &self,
        ip: IpAddr,
        now: Instant,
        max_failures: u32,
        lockout: Duration,
    ) -> bool {
        if max_failures == 0 || lockout.is_zero() {
            return false;
        }
        let window = lockout.max(Duration::from_secs(60));
        let mut entries = self.entries.lock();
        let entry = entries.entry(ip).or_default();
        while entry
            .failures
            .front()
            .is_some_and(|at| now.duration_since(*at) > window)
        {
            entry.failures.pop_front();
        }
        entry.failures.push_back(now);
        if entry.failures.len() as u32 >= max_failures {
            entry.failures.clear();
            entry.blocked_until = Some(now + lockout);
            true
        } else {
            false
        }
    }

    pub fn record_success(&self, ip: IpAddr) {
        self.entries.lock().remove(&ip);
    }

    /// Các địa chỉ đang bị khóa và thời gian khóa còn lại, xếp theo địa chỉ.
    pub fn blocked(&self, now: Instant) -> Vec<(IpAddr, Duration)> {
        let mut blocked: Vec<(IpAddr, Duration)> = self
            .entries
            .lock()
            .iter()
            .filter_map(|(ip, entry)| {
                let left = entry.blocked_until?.checked_duration_since(now)?;
                (!left.is_zero()).then_some((*ip, left))
            })
            .collect();
        blocked.sort();
        blocked
    }

    /// Mở khóa một địa chỉ. Trả `true` nếu địa chỉ đang bị khóa.
    pub fn unblock(&self, ip: IpAddr) -> bool {
        self.entries
            .lock()
            .remove(&ip)
            .is_some_and(|entry| entry.blocked_until.is_some())
    }

    /// Dọn các mục đã hết hạn để bảng không phình ra khi bị quét.
    pub fn sweep(&self, now: Instant, lockout: Duration) {
        let window = lockout.max(Duration::from_secs(60));
        self.entries.lock().retain(|_, entry| {
            let blocked = entry.blocked_until.is_some_and(|until| until > now);
            let recent = entry
                .failures
                .back()
                .is_some_and(|at| now.duration_since(*at) <= window);
            blocked || recent
        });
    }

    pub fn clear(&self) {
        self.entries.lock().clear();
    }

    pub fn tracked(&self) -> usize {
        self.entries.lock().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_guest_credentials_are_valid_and_differ() {
        let (name, other) = (generate_guest_name(), generate_guest_name());
        assert!(name.starts_with("khach-") && name.len() == 10, "{name}");
        validate_username(&name).unwrap();
        let (password, another) = (generate_password(), generate_password());
        assert_eq!(password.len(), 12);
        validate_password(&password).unwrap();
        assert!(password
            .bytes()
            .all(|byte| PASSWORD_ALPHABET.contains(&byte)));
        assert_ne!(password, another);
        // 31^4 tên khác nhau: hai tên liên tiếp trùng nhau là gần như không thể.
        assert_ne!(name, other);
    }

    #[test]
    fn blocked_addresses_are_listed_and_can_be_unblocked() {
        let limiter = LoginLimiter::new();
        let now = Instant::now();
        let lockout = Duration::from_secs(300);
        let (bad, other): (IpAddr, IpAddr) =
            ("10.0.0.9".parse().unwrap(), "10.0.0.8".parse().unwrap());
        assert!(limiter.blocked(now).is_empty());
        assert!(!limiter.record_failure(bad, now, 2, lockout));
        assert!(limiter.record_failure(bad, now, 2, lockout));
        // Mới sai một lần thì chưa bị khóa và không nằm trong danh sách.
        assert!(!limiter.record_failure(other, now, 2, lockout));
        let blocked = limiter.blocked(now + Duration::from_secs(100));
        assert_eq!(blocked, [(bad, Duration::from_secs(200))]);
        assert!(
            limiter.blocked(now + lockout).is_empty(),
            "the lock expires by itself"
        );

        assert!(!limiter.unblock(other), "not blocked");
        assert!(limiter.unblock(bad));
        assert!(limiter.blocked(now).is_empty());
        assert!(limiter.blocked_for(bad, now).is_none());
        assert!(!limiter.unblock(bad));
    }

    #[test]
    fn argon2id_round_trip_with_unique_salts() {
        let hash = hash_password("mật khẩu Đủ-dài 123").unwrap();
        assert!(hash.starts_with("$argon2id$v=19$"), "{hash}");
        assert!(verify_password(&hash, "mật khẩu Đủ-dài 123"));
        assert!(!verify_password(&hash, "mật khẩu Đủ-dài 124"));
        assert!(!verify_password(&hash, ""));
        let again = hash_password("mật khẩu Đủ-dài 123").unwrap();
        assert_ne!(hash, again, "salt must differ between hashes");
        assert!(!hash.contains("mật khẩu"));
    }

    #[test]
    fn malformed_hashes_never_verify() {
        assert!(!verify_password("", "whatever-password"));
        assert!(!verify_password("plaintext", "plaintext"));
        assert!(!verify_password(
            "$argon2id$v=19$broken",
            "whatever-password"
        ));
        verify_decoy("anything at all");
    }

    #[test]
    fn password_and_username_rules() {
        assert_eq!(
            hash_password("short").unwrap_err(),
            CredentialError::PasswordTooShort
        );
        // Tám ký tự có dấu là đủ dài dù tính theo ký tự chứ không theo byte.
        assert!(validate_password("ấấấấấấấấ").is_ok());
        assert_eq!(
            validate_password(&"x".repeat(MAX_PASSWORD_BYTES + 1)),
            Err(CredentialError::PasswordTooLong)
        );
        for ok in ["a", "ketoan", "kho.hang-01", "User_2", "9lives"] {
            assert!(validate_username(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            ".hidden",
            "-dash",
            "có dấu",
            "a b",
            "a/b",
            "a\\b",
            "a@b",
            &"u".repeat(33),
        ] {
            assert!(validate_username(bad).is_err(), "{bad}");
        }
        assert_eq!(username_key("KeToan"), "ketoan");
    }

    #[test]
    fn limiter_blocks_after_threshold_and_expires() {
        let limiter = LoginLimiter::new();
        let ip: IpAddr = "192.168.1.50".parse().unwrap();
        let other: IpAddr = "192.168.1.51".parse().unwrap();
        let start = Instant::now();
        let lockout = Duration::from_secs(300);

        assert!(limiter.blocked_for(ip, start).is_none());
        assert!(!limiter.record_failure(ip, start, 3, lockout));
        assert!(!limiter.record_failure(ip, start + Duration::from_secs(1), 3, lockout));
        assert!(limiter.record_failure(ip, start + Duration::from_secs(2), 3, lockout));

        let remaining = limiter
            .blocked_for(ip, start + Duration::from_secs(3))
            .unwrap();
        assert!(remaining > Duration::from_secs(290) && remaining <= lockout);
        assert!(limiter.blocked_for(other, start).is_none());
        assert!(limiter
            .blocked_for(ip, start + Duration::from_secs(303))
            .is_none());
    }

    #[test]
    fn limiter_forgets_old_failures_and_resets_on_success() {
        let limiter = LoginLimiter::new();
        let ip: IpAddr = "10.0.0.9".parse().unwrap();
        let start = Instant::now();
        let lockout = Duration::from_secs(120);

        assert!(!limiter.record_failure(ip, start, 3, lockout));
        assert!(!limiter.record_failure(ip, start + Duration::from_secs(10), 3, lockout));
        // Lần sai thứ ba nằm ngoài cửa sổ nên không khóa.
        assert!(!limiter.record_failure(ip, start + Duration::from_secs(200), 3, lockout));

        limiter.record_success(ip);
        assert!(!limiter.record_failure(ip, start + Duration::from_secs(201), 3, lockout));
        assert!(!limiter.record_failure(ip, start + Duration::from_secs(202), 3, lockout));
        assert!(limiter.record_failure(ip, start + Duration::from_secs(203), 3, lockout));

        // Giới hạn tắt khi ngưỡng bằng 0.
        let off: IpAddr = "10.0.0.10".parse().unwrap();
        for i in 0..50 {
            assert!(!limiter.record_failure(off, start + Duration::from_secs(i), 0, lockout));
        }
        assert!(limiter
            .blocked_for(off, start + Duration::from_secs(60))
            .is_none());
    }

    #[test]
    fn sweep_drops_expired_entries_only() {
        let limiter = LoginLimiter::new();
        let start = Instant::now();
        let lockout = Duration::from_secs(60);
        let stale: IpAddr = "10.1.1.1".parse().unwrap();
        let blocked: IpAddr = "10.1.1.2".parse().unwrap();
        limiter.record_failure(stale, start, 5, lockout);
        limiter.record_failure(blocked, start + Duration::from_secs(100), 1, lockout);
        assert_eq!(limiter.tracked(), 2);
        limiter.sweep(start + Duration::from_secs(120), lockout);
        assert_eq!(limiter.tracked(), 1);
        assert!(limiter
            .blocked_for(blocked, start + Duration::from_secs(120))
            .is_some());
    }
}
