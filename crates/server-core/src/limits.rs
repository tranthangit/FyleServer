//! Giới hạn riêng của từng tài khoản: hạn dùng, địa chỉ được phép, tốc độ truyền và
//! hạn mức dung lượng của thư mục.

use crate::accounts::path_within;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::IpAddr;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fyle_shared::Direction;
use parking_lot::Mutex;

/// Một địa chỉ, hoặc một dải địa chỉ dạng CIDR (`192.168.1.0/24`, `fd00::/8`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpRange {
    network: IpAddr,
    prefix: u8,
}

fn masked(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V4((u32::from(v4) & mask).into())
        }
        IpAddr::V6(v6) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V6((u128::from(v6) & mask).into())
        }
    }
}

impl IpRange {
    /// Đọc `địa chỉ` hoặc `địa chỉ/số bit`. Phần địa chỉ nằm ngoài tiền tố được bỏ đi, nên
    /// `192.168.1.5/24` thành `192.168.1.0/24`.
    pub fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = match text.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (text, None),
        };
        let address = address.trim().parse::<IpAddr>().ok()?.to_canonical();
        let width = if address.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|bits| *bits <= width)?,
            None => width,
        };
        Some(Self {
            network: masked(address, prefix),
            prefix,
        })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        ip.is_ipv4() == self.network.is_ipv4() && masked(ip, self.prefix) == self.network
    }
}

impl fmt::Display for IpRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = if self.network.is_ipv4() { 32 } else { 128 };
        if self.prefix == width {
            write!(f, "{}", self.network)
        } else {
            write!(f, "{}/{}", self.network, self.prefix)
        }
    }
}

/// Đọc danh sách địa chỉ được phép, ngăn cách bằng dấu phẩy, chấm phẩy hoặc khoảng
/// trắng. Lỗi trả về là mục không đọc được.
pub fn parse_ip_list(text: &str) -> Result<Vec<IpRange>, String> {
    let mut ranges = Vec::new();
    let items = text
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|item| !item.is_empty());
    for item in items {
        let range = IpRange::parse(item).ok_or_else(|| item.to_string())?;
        if !ranges.contains(&range) {
            ranges.push(range);
        }
    }
    Ok(ranges)
}

pub fn format_ip_list(ranges: &[IpRange]) -> String {
    let items: Vec<String> = ranges.iter().map(IpRange::to_string).collect();
    items.join(", ")
}

/// Giới hạn của một tài khoản. Mặc định là không giới hạn gì.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// Thời điểm (ms Unix) tài khoản hết hạn: từ lúc đó không đăng nhập được và các
    /// phiên đang mở bị ngắt.
    pub expires_at_ms: Option<i64>,
    /// Chỉ các địa chỉ này được đăng nhập; rỗng nghĩa là mọi địa chỉ.
    pub allowed_ips: Vec<IpRange>,
    /// Tốc độ tối đa (byte/giây), tính gộp trên mọi phiên của tài khoản.
    pub max_upload_bps: Option<u64>,
    pub max_download_bps: Option<u64>,
    /// Dung lượng tối đa (byte) của thư mục tài khoản.
    pub quota_bytes: Option<u64>,
}

impl Limits {
    pub fn expired(&self, now_ms: i64) -> bool {
        self.expires_at_ms.is_some_and(|at| now_ms >= at)
    }

    pub fn allows_ip(&self, ip: IpAddr) -> bool {
        self.allowed_ips.is_empty() || self.allowed_ips.iter().any(|range| range.contains(ip))
    }

    pub fn rate(&self, direction: Direction) -> Option<u64> {
        match direction {
            Direction::Upload => self.max_upload_bps,
            Direction::Download => self.max_download_bps,
        }
    }
}

/// Bộ hãm tốc độ kiểu ghi nợ, dùng chung cho mọi phiên của một tài khoản theo một
/// chiều truyền. Mỗi phần dữ liệu được ghi nợ trước khi gửi; người gọi đợi cho tới khi
/// các phần trước đó đã được "trả" theo tốc độ cho phép.
#[derive(Default)]
pub struct Throttle {
    /// Thời điểm tính gần nhất và số byte còn nợ tại thời điểm đó.
    state: Mutex<Option<(Instant, f64)>>,
}

impl Throttle {
    /// Ghi nợ `bytes` và trả thời gian phải đợi trước khi gửi chúng, để tốc độ trung
    /// bình không vượt `rate` byte/giây. Phần đầu tiên sau một quãng nghỉ được đi ngay.
    pub fn charge(&self, bytes: u64, rate: u64, now: Instant) -> Duration {
        let rate = rate.max(1) as f64;
        let mut state = self.state.lock();
        let (at, debt) = state.unwrap_or((now, 0.0));
        let repaid = now.saturating_duration_since(at).as_secs_f64() * rate;
        let owed = (debt - repaid).max(0.0);
        *state = Some((now, owed + bytes as f64));
        Duration::from_secs_f64(owed / rate)
    }
}

/// Khoảng nghỉ tối thiểu giữa hai lần quét cùng một thư mục.
const MIN_RESCAN_GAP: Duration = Duration::from_millis(200);

#[derive(Default)]
struct ScanState {
    scanned_at: Option<Instant>,
    took: Duration,
    /// Có thao tác xóa hoặc thay thế kể từ lần quét gần nhất.
    dirty: bool,
}

/// Dung lượng đang dùng của một thư mục gốc, để áp hạn mức.
///
/// Con số lấy từ lần quét thư mục gần nhất, cộng dồn các byte được ghi qua máy chủ kể
/// từ đó. Thay đổi từ bên ngoài (chương trình khác chép hay xóa tệp) được tính ở lần
/// quét kế tiếp.
#[derive(Default)]
pub struct RootUsage {
    bytes: AtomicU64,
    scan: Mutex<ScanState>,
}

impl RootUsage {
    pub fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::SeqCst)
    }

    pub fn scanned(&self) -> bool {
        self.scan.lock().scanned_at.is_some()
    }

    /// Ghi nhận `bytes` sắp được ghi. Trả `false`, không ghi nhận gì, nếu vượt `quota`.
    pub fn reserve(&self, bytes: u64, quota: u64) -> bool {
        // Vòng so sánh rồi đổi viết tay: `fetch_update` bị đánh dấu lỗi thời ở các bản Rust
        // mới, còn tên thay thế của nó chưa có ở bản đang ghim trong `rust-toolchain.toml`.
        let mut used = self.bytes.load(Ordering::SeqCst);
        loop {
            let Some(total) = used.checked_add(bytes).filter(|total| *total <= quota) else {
                return false;
            };
            match self
                .bytes
                .compare_exchange_weak(used, total, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return true,
                Err(current) => used = current,
            }
        }
    }

    /// Có tệp vừa bị xóa hoặc thay thế: lần kiểm tra kế tiếp cần quét lại.
    pub fn mark_dirty(&self) {
        self.scan.lock().dirty = true;
    }

    /// Quét lại thư mục nếu chưa từng quét, nếu vừa có thay đổi, hoặc nếu số liệu cũ
    /// hơn `max_age`. Thư mục lớn được quét thưa hơn. Hàm này chặn; các lượt gọi đồng
    /// thời đợi chung một kết quả thay vì quét trùng nhau.
    pub fn refresh(&self, root: &Path, max_age: Duration) {
        let mut scan = self.scan.lock();
        let due = match scan.scanned_at {
            None => true,
            Some(at) => {
                let age = at.elapsed();
                age >= (scan.took * 10).max(MIN_RESCAN_GAP) && (scan.dirty || age >= max_age)
            }
        };
        if !due {
            return;
        }
        let started = Instant::now();
        self.bytes.store(folder_size(root), Ordering::SeqCst);
        scan.took = started.elapsed();
        scan.scanned_at = Some(Instant::now());
        scan.dirty = false;
    }
}

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Tổng kích thước các tệp trong một cây thư mục. Chỉ đọc siêu dữ liệu, không mở tệp.
/// Junction và symlink không được đi theo và không được tính, như cách máy chủ không
/// phục vụ chúng. Thư mục không đọc được thì bỏ qua.
pub fn folder_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // Trên Windows, siêu dữ liệu này đến từ chính lượt liệt kê thư mục và không
            // đi theo reparse point.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if meta.is_dir() {
                pending.push(entry.path());
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Số liệu dung lượng của các thư mục gốc đang có hạn mức.
#[derive(Default)]
pub struct UsageCache {
    roots: Mutex<HashMap<PathBuf, Arc<RootUsage>>>,
}

impl UsageCache {
    pub fn of(&self, root: &Path) -> Arc<RootUsage> {
        let mut roots = self.roots.lock();
        match roots.get(root) {
            Some(usage) => usage.clone(),
            None => {
                let usage = Arc::new(RootUsage::default());
                roots.insert(root.to_path_buf(), usage.clone());
                usage
            }
        }
    }

    /// Số liệu của một thư mục, nếu thư mục đó đang được theo dõi.
    pub fn tracked(&self, root: &Path) -> Option<Arc<RootUsage>> {
        self.roots.lock().get(root).cloned()
    }

    /// Có thay đổi trong `root`: mọi thư mục đang theo dõi trùng, chứa hoặc nằm trong nó
    /// được quét lại ở lần kiểm tra kế tiếp.
    pub fn mark_dirty_near(&self, root: &Path) {
        for (tracked, usage) in self.roots.lock().iter() {
            if path_within(tracked, root) || path_within(root, tracked) {
                usage.mark_dirty();
            }
        }
    }

    /// Bỏ số liệu của các thư mục không còn tài khoản nào có hạn mức.
    pub fn retain(&self, roots: &HashSet<PathBuf>) {
        self.roots.lock().retain(|root, _| roots.contains(root));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn ip_ranges_match_addresses_and_networks() {
        let single = IpRange::parse("192.168.1.20").unwrap();
        assert!(single.contains(ip("192.168.1.20")));
        assert!(!single.contains(ip("192.168.1.21")));
        assert_eq!(single.to_string(), "192.168.1.20");

        let lan = IpRange::parse(" 192.168.1.77/24 ").unwrap();
        assert_eq!(lan.to_string(), "192.168.1.0/24", "host bits are dropped");
        assert!(lan.contains(ip("192.168.1.1")) && lan.contains(ip("192.168.1.255")));
        assert!(!lan.contains(ip("192.168.2.1")));
        // Máy khách IPv4 đi qua socket IPv6 vẫn khớp dải IPv4.
        assert!(lan.contains(ip("::ffff:192.168.1.9")));
        assert!(!lan.contains(ip("::1")));

        let everything = IpRange::parse("0.0.0.0/0").unwrap();
        assert!(everything.contains(ip("8.8.8.8")) && !everything.contains(ip("fd00::1")));
        let v6 = IpRange::parse("fd00:1234::/32").unwrap();
        assert!(v6.contains(ip("fd00:1234:5::9")) && !v6.contains(ip("fd00:1235::1")));
        assert!(!v6.contains(ip("10.0.0.1")));
        assert_eq!(IpRange::parse("::1").unwrap().to_string(), "::1");

        let bad = [
            "",
            "abc",
            "192.168.1",
            "192.168.1.1/33",
            "192.168.1.1/-1",
            "::1/129",
            "1.2.3.4/x",
            "1.2.3.4/",
        ];
        for text in bad {
            assert_eq!(IpRange::parse(text), None, "{text}");
        }
    }

    #[test]
    fn ip_lists_accept_common_separators_and_report_the_bad_entry() {
        let list = parse_ip_list("192.168.1.0/24, 10.0.0.5;fd00::/8\n192.168.1.0/24").unwrap();
        assert_eq!(format_ip_list(&list), "192.168.1.0/24, 10.0.0.5, fd00::/8");
        assert_eq!(parse_ip_list("  ").unwrap(), []);
        assert_eq!(
            parse_ip_list("10.0.0.1, van-phong"),
            Err("van-phong".to_string())
        );
    }

    #[test]
    fn limits_default_to_unlimited() {
        let limits = Limits::default();
        assert!(!limits.expired(i64::MAX) && limits.allows_ip(ip("203.0.113.9")));
        assert_eq!(limits.rate(Direction::Upload), None);

        let limits = Limits {
            expires_at_ms: Some(1_000),
            allowed_ips: parse_ip_list("10.0.0.0/8").unwrap(),
            max_upload_bps: Some(100),
            max_download_bps: Some(200),
            quota_bytes: None,
        };
        assert!(!limits.expired(999) && limits.expired(1_000) && limits.expired(1_001));
        assert!(limits.allows_ip(ip("10.9.9.9")) && !limits.allows_ip(ip("192.168.1.1")));
        assert_eq!(limits.rate(Direction::Upload), Some(100));
        assert_eq!(limits.rate(Direction::Download), Some(200));
    }

    #[test]
    fn throttle_spaces_chunks_to_the_allowed_rate() {
        let throttle = Throttle::default();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // 1000 byte/giây: phần đầu đi ngay, mỗi phần sau đợi cho phần trước được trả.
        assert_eq!(throttle.charge(500, 1000, at(0)), Duration::ZERO);
        assert_eq!(
            throttle.charge(500, 1000, at(0)),
            Duration::from_millis(500)
        );
        // Hai phiên cùng tài khoản dùng chung một bộ hãm: nợ cộng dồn.
        assert_eq!(
            throttle.charge(500, 1000, at(0)),
            Duration::from_millis(1000)
        );
        // 1,5 giây sau mọi khoản nợ đã được trả.
        assert_eq!(throttle.charge(100, 1000, at(1500)), Duration::ZERO);
        // Sau quãng nghỉ dài không tích lũy "tín dụng": vẫn chỉ được đi trước một phần.
        assert_eq!(throttle.charge(4000, 1000, at(60_000)), Duration::ZERO);
        assert_eq!(
            throttle.charge(1, 1000, at(61_000)),
            Duration::from_millis(3000)
        );
    }

    #[test]
    fn usage_follows_scans_and_reservations() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("một.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(root.join("a/b/hai.bin"), vec![0u8; 234]).unwrap();
        // Junction ra ngoài thư mục gốc không được tính và không được đi theo.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("ngoài.bin"), vec![0u8; 50_000]).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("lối-tắt"))
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success());
        assert_eq!(folder_size(root), 1234);
        assert_eq!(folder_size(&root.join("không-có")), 0);

        let cache = UsageCache::default();
        assert!(cache.tracked(root).is_none());
        let usage = cache.of(root);
        assert!(!usage.scanned());
        usage.refresh(root, Duration::from_secs(60));
        assert!(usage.scanned());
        assert_eq!(usage.bytes(), 1234);
        assert!(Arc::ptr_eq(&usage, &cache.tracked(root).unwrap()));

        // Ghi qua máy chủ được cộng dồn; vượt hạn mức thì không ghi nhận gì.
        assert!(usage.reserve(700, 2000));
        assert!(!usage.reserve(100, 2000));
        assert!(usage.reserve(66, 2000));
        assert_eq!(usage.bytes(), 2000);

        // Số liệu còn mới và không có gì bị xóa: không quét lại.
        std::fs::remove_file(root.join("một.bin")).unwrap();
        usage.refresh(root, Duration::from_secs(60));
        assert_eq!(usage.bytes(), 2000);
        // Sau một lượt xóa, lần kiểm tra kế tiếp quét lại (khi đã qua khoảng nghỉ tối thiểu).
        usage.mark_dirty();
        std::thread::sleep(MIN_RESCAN_GAP + Duration::from_millis(50));
        usage.refresh(root, Duration::from_secs(60));
        assert_eq!(usage.bytes(), 234);
        // Số liệu cũ hơn `max_age` cũng được quét lại để bắt thay đổi từ bên ngoài.
        std::fs::write(root.join("mới.bin"), vec![0u8; 10]).unwrap();
        std::thread::sleep(MIN_RESCAN_GAP + Duration::from_millis(50));
        usage.refresh(root, Duration::ZERO);
        assert_eq!(usage.bytes(), 244);

        cache.retain(&HashSet::new());
        assert!(cache.tracked(root).is_none());
    }
}
