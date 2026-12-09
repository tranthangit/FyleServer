//! Định dạng danh sách tệp và thời gian cho LIST, NLST, MLSD, MLST, MDTM và MFMT.

use crate::timefmt::{unix_from_utc, utc_from_unix, UtcTime};

/// Một tệp hoặc thư mục sắp được liệt kê.
pub struct Item<'a> {
    pub name: &'a str,
    pub is_dir: bool,
    pub size: u64,
    /// Giây Unix.
    pub modified: i64,
    /// Tài khoản được ghi vào mục này.
    pub writable: bool,
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// `ls` hiện giờ cho tệp sửa trong vòng sáu tháng, hiện năm cho tệp cũ hơn.
const RECENT_SECONDS: i64 = 182 * 86_400;

/// Một dòng kiểu `ls -l` của Unix, giờ UTC, mà mọi máy khách FTP đều đọc được.
pub fn unix_line(item: &Item<'_>, owner: &str, now: i64) -> String {
    let mode = match (item.is_dir, item.writable) {
        (true, true) => "drwxr-xr-x",
        (true, false) => "dr-xr-xr-x",
        (false, true) => "-rw-r--r--",
        (false, false) => "-r--r--r--",
    };
    let time = utc_from_unix(item.modified);
    let recent = item.modified <= now + 3_600 && now - item.modified < RECENT_SECONDS;
    let stamp = if recent {
        format!("{:02}:{:02}", time.hour, time.minute)
    } else {
        format!("{:>5}", time.year)
    };
    format!(
        "{mode} 1 {owner} fyle {size:>12} {month} {day:>2} {stamp} {name}",
        size = if item.is_dir { 0 } else { item.size },
        month = MONTHS[usize::from(time.month.clamp(1, 12)) - 1],
        day = time.day,
        name = item.name,
    )
}

/// Thời gian `YYYYMMDDHHMMSS` (UTC) dùng trong MDTM, MFMT và fact `modify`.
pub fn timestamp(seconds: i64) -> String {
    let time = utc_from_unix(seconds.max(0));
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        time.year, time.month, time.day, time.hour, time.minute, time.second
    )
}

/// Đọc `YYYYMMDDHHMMSS`, có thể kèm phần lẻ giây `.sss` (bị bỏ qua).
pub fn parse_timestamp(text: &str) -> Option<i64> {
    let digits = text.split('.').next()?;
    if digits.len() != 14 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| digits[range].parse::<u32>().ok();
    unix_from_utc(UtcTime {
        year: number(0..4)? as i32,
        month: number(4..6)? as u8,
        day: number(6..8)? as u8,
        hour: number(8..10)? as u8,
        minute: number(10..12)? as u8,
        second: number(12..14)? as u8,
    })
}

/// Một dòng facts của MLSD hoặc MLST (RFC 3659): `type=file;size=1;modify=…;perm=…; tên`.
pub fn facts_line(item: &Item<'_>) -> String {
    let modify = timestamp(item.modified);
    if item.is_dir {
        // e: vào được, l: liệt kê được, c/m: tạo tệp và thư mục, p: xóa mục con, d/f: xóa và đổi tên.
        let perm = if item.writable { "cdeflmp" } else { "el" };
        format!("type=dir;modify={modify};perm={perm}; {}", item.name)
    } else {
        // r: tải xuống, w/a: ghi đè và ghi nối, d/f: xóa và đổi tên.
        let perm = if item.writable { "adfrw" } else { "r" };
        format!(
            "type=file;size={};modify={modify};perm={perm}; {}",
            item.size, item.name
        )
    }
}

/// Viết đường dẫn trong dấu nháy kép của trả lời 257: dấu nháy bên trong được gấp đôi.
pub fn quoted(path: &str) -> String {
    format!("\"{}\"", path.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_706_812; // 2026-12-08 05:13:32 UTC

    fn file(name: &str, modified: i64) -> Item<'_> {
        Item {
            name,
            is_dir: false,
            size: 1_234_567,
            modified,
            writable: true,
        }
    }

    #[test]
    fn unix_lines_follow_ls_conventions() {
        let recent = unix_line(&file("Báo cáo quý 3.txt", NOW - 3_600), "ketoan", NOW);
        assert_eq!(
            recent,
            "-rw-r--r-- 1 ketoan fyle      1234567 Dec  8 04:13 Báo cáo quý 3.txt"
        );
        let old = unix_line(&file("cũ.bin", 1_700_000_000), "ketoan", NOW);
        assert_eq!(
            old,
            "-rw-r--r-- 1 ketoan fyle      1234567 Nov 14  2023 cũ.bin"
        );
        let dir = Item {
            name: "Thư mục",
            is_dir: true,
            size: 4096,
            modified: NOW,
            writable: false,
        };
        assert_eq!(
            unix_line(&dir, "kho", NOW),
            "dr-xr-xr-x 1 kho fyle            0 Dec  8 05:13 Thư mục"
        );
        // Tệp có thời gian ở tương lai xa cũng hiện năm.
        assert!(unix_line(&file("x", NOW + 400 * 86_400), "a", NOW).contains(" 2028 x"));
    }

    #[test]
    fn timestamps_round_trip_and_reject_garbage() {
        assert_eq!(timestamp(1_700_000_000), "20231114221320");
        assert_eq!(parse_timestamp("20231114221320"), Some(1_700_000_000));
        assert_eq!(parse_timestamp("20231114221320.123"), Some(1_700_000_000));
        for bad in [
            "",
            "2023",
            "20231314221320",
            "20230230000000",
            "2023111422132x",
            "202311142213200",
        ] {
            assert_eq!(parse_timestamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn facts_describe_what_the_account_may_do() {
        assert_eq!(
            facts_line(&file("a b.txt", 1_700_000_000)),
            "type=file;size=1234567;modify=20231114221320;perm=adfrw; a b.txt"
        );
        let read_only = Item {
            writable: false,
            ..file("a.txt", 1_700_000_000)
        };
        assert!(facts_line(&read_only).contains(";perm=r; a.txt"));
        let dir = Item {
            name: "d",
            is_dir: true,
            size: 0,
            modified: 1_700_000_000,
            writable: true,
        };
        assert_eq!(
            facts_line(&dir),
            "type=dir;modify=20231114221320;perm=cdeflmp; d"
        );
    }

    #[test]
    fn quotes_inside_paths_are_doubled() {
        assert_eq!(quoted("/a"), "\"/a\"");
        assert_eq!(quoted("/a \"b\""), "\"/a \"\"b\"\"\"");
    }
}
