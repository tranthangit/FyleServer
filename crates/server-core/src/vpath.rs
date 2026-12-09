//! Đường dẫn ảo mà máy khách nhìn thấy.
//!
//! Mỗi tài khoản thấy thư mục gốc của mình là `/`. Mọi đường dẫn từ máy khách
//! được chuẩn hóa thuần cú pháp ở đây thành danh sách tên thành phần đã kiểm tra
//! theo quy tắc đặt tên của Windows. Kết quả không thể chứa `..`, dấu phân cách,
//! ký tự ổ đĩa, UNC hay alternate data stream, nên khi ghép sau handle của thư
//! mục gốc nó không thể trỏ ra ngoài. Reparse point được chặn ở tầng `winfs`.

use std::fmt;
use std::path::Path;

/// Giới hạn độ dài một tên thành phần theo NTFS, tính bằng đơn vị UTF-16.
pub const MAX_COMPONENT_UTF16: usize = 255;
/// Giới hạn tổng độ dài đường dẫn ảo, tính bằng đơn vị UTF-16.
pub const MAX_PATH_UTF16: usize = 16_000;
/// Giới hạn số cấp thư mục.
pub const MAX_DEPTH: usize = 255;

const STAGING_PREFIX: &str = ".~fyle-";
const STAGING_SUFFIX: &str = ".part";
const STAGING_ID_LEN: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VPathError {
    #[error("path is too long")]
    TooLong,
    #[error("path is nested too deeply")]
    TooDeep,
    #[error("file name is not allowed on Windows ({reason}): {name:?}")]
    InvalidName { name: String, reason: &'static str },
}

/// Đường dẫn ảo đã chuẩn hóa, luôn tuyệt đối tính từ thư mục gốc của tài khoản.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct VPath {
    parts: Vec<String>,
}

impl VPath {
    pub fn root() -> Self {
        Self::default()
    }

    /// Phân tích đường dẫn SFTP. Đường dẫn tương đối được hiểu là tính từ `/`.
    /// `..` vượt quá gốc bị giữ lại ở gốc như trong môi trường chroot.
    pub fn parse(raw: &str) -> Result<Self, VPathError> {
        if raw.len() > MAX_PATH_UTF16 * 3 {
            return Err(VPathError::TooLong);
        }
        let mut parts: Vec<String> = Vec::new();
        for component in raw.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                name => {
                    validate_component(name)?;
                    parts.push(name.to_string());
                }
            }
        }
        let path = Self { parts };
        path.check_limits()?;
        Ok(path)
    }

    fn check_limits(&self) -> Result<(), VPathError> {
        if self.parts.len() > MAX_DEPTH {
            return Err(VPathError::TooDeep);
        }
        let units: usize = self
            .parts
            .iter()
            .map(|part| part.encode_utf16().count() + 1)
            .sum();
        if units > MAX_PATH_UTF16 {
            return Err(VPathError::TooLong);
        }
        Ok(())
    }

    pub fn is_root(&self) -> bool {
        self.parts.is_empty()
    }

    pub fn components(&self) -> &[String] {
        &self.parts
    }

    pub fn file_name(&self) -> Option<&str> {
        self.parts.last().map(String::as_str)
    }

    pub fn parent(&self) -> Option<VPath> {
        if self.parts.is_empty() {
            None
        } else {
            Some(Self {
                parts: self.parts[..self.parts.len() - 1].to_vec(),
            })
        }
    }

    /// Bỏ `count` thành phần đầu: `/a/b/c` bỏ một thành phần còn `/b/c`. Dùng để đổi đường
    /// dẫn máy khách thấy thành đường dẫn bên trong một thư mục bổ sung của tài khoản.
    pub fn skip(&self, count: usize) -> VPath {
        Self {
            parts: self.parts.iter().skip(count).cloned().collect(),
        }
    }

    /// Ghép thêm một tên thành phần đã kiểm tra.
    pub fn join(&self, name: &str) -> Result<VPath, VPathError> {
        validate_component(name)?;
        let mut parts = self.parts.clone();
        parts.push(name.to_string());
        let path = Self { parts };
        path.check_limits()?;
        Ok(path)
    }

    /// Thay tên thành phần cuối. Dùng để trỏ tới tệp tạm nằm cùng thư mục với tệp đích.
    pub fn with_file_name(&self, name: &str) -> Result<VPath, VPathError> {
        match self.parent() {
            Some(parent) => parent.join(name),
            None => Err(VPathError::InvalidName {
                name: name.to_string(),
                reason: "the root has no file name",
            }),
        }
    }

    /// Tên tương đối dạng NT (phân cách bằng `\`) để mở sau handle thư mục gốc.
    pub fn to_nt_relative(&self) -> Vec<u16> {
        let mut wide = Vec::new();
        for (index, part) in self.parts.iter().enumerate() {
            if index > 0 {
                wide.push(b'\\' as u16);
            }
            wide.extend(part.encode_utf16());
        }
        wide
    }

    /// Đường dẫn Windows để hiển thị trong log và lịch sử.
    pub fn display_under(&self, root: &Path) -> String {
        let mut text = root.display().to_string();
        for part in &self.parts {
            if !text.ends_with('\\') {
                text.push('\\');
            }
            text.push_str(part);
        }
        text
    }

    /// Khóa so khớp không phân biệt hoa thường, dùng cho các bảng tra trong bộ nhớ.
    pub fn key(&self) -> String {
        fold_case(&self.to_string())
    }
}

impl fmt::Display for VPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.parts.is_empty() {
            return f.write_str("/");
        }
        for part in &self.parts {
            f.write_str("/")?;
            f.write_str(part)?;
        }
        Ok(())
    }
}

/// Gập hoa thường xấp xỉ cách NTFS so tên tệp.
pub fn fold_case(text: &str) -> String {
    text.to_lowercase()
}

/// Kiểm tra một tên thành phần theo quy tắc đặt tên của Windows.
pub fn validate_component(name: &str) -> Result<(), VPathError> {
    let invalid = |reason: &'static str| VPathError::InvalidName {
        name: name.to_string(),
        reason,
    };

    if name.is_empty() || name == "." || name == ".." {
        return Err(invalid("empty or relative component"));
    }
    if name.encode_utf16().count() > MAX_COMPONENT_UTF16 {
        return Err(invalid("longer than 255 characters"));
    }
    for ch in name.chars() {
        match ch {
            '\\' | '/' => return Err(invalid("contains a path separator")),
            ':' => {
                return Err(invalid(
                    "contains ':' (drive letter or alternate data stream)",
                ))
            }
            '*' | '?' | '"' | '<' | '>' | '|' => {
                return Err(invalid("contains a wildcard or reserved character"))
            }
            c if (c as u32) < 0x20 => return Err(invalid("contains a control character")),
            _ => {}
        }
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(invalid("ends with a space or a dot"));
    }
    if is_reserved_device_name(name) {
        return Err(invalid("reserved device name"));
    }
    Ok(())
}

/// `CON`, `NUL`, `COM1`... kể cả khi có phần mở rộng như `NUL.txt`.
fn is_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" => true,
        other => {
            let mut chars = other.chars();
            let prefix: String = chars.by_ref().take(3).collect();
            let rest: Vec<char> = chars.collect();
            (prefix == "COM" || prefix == "LPT")
                && rest.len() == 1
                && matches!(rest[0], '0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}')
        }
    }
}

/// Tạo tên tệp tạm cho một lượt tải lên. `id` gồm 16 ký tự hex thường.
pub fn staging_name(id: &str) -> String {
    format!("{STAGING_PREFIX}{id}{STAGING_SUFFIX}")
}

/// Tên có đúng mẫu tệp tạm do FyleServer tạo không. Máy khách không được thấy
/// hay chạm vào các tệp này trực tiếp.
pub fn is_staging_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix(STAGING_PREFIX) else {
        return false;
    };
    let Some(id) = rest.strip_suffix(STAGING_SUFFIX) else {
        return false;
    };
    id.len() == STAGING_ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Tên có thể là bí danh 8.3 do Windows sinh ra (`PROGRA~1`). Dùng để quyết định
/// có cần đối chiếu tên thật của tệp vừa mở hay không.
pub fn may_be_short_name(name: &str) -> bool {
    name.len() <= 12 && name.contains('~')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> String {
        VPath::parse(raw).unwrap().to_string()
    }

    #[test]
    fn normalizes_relative_and_absolute_paths() {
        assert_eq!(parse(""), "/");
        assert_eq!(parse("."), "/");
        assert_eq!(parse("/"), "/");
        assert_eq!(parse("a/b"), "/a/b");
        assert_eq!(parse("/a//b/./c/"), "/a/b/c");
        assert_eq!(parse("/a/b/../c"), "/a/c");
    }

    #[test]
    fn dot_dot_never_escapes_the_root() {
        assert_eq!(parse(".."), "/");
        assert_eq!(parse("/../../.."), "/");
        assert_eq!(parse("/../../Windows/win.ini"), "/Windows/win.ini");
        assert_eq!(parse("a/../../b"), "/b");
    }

    #[test]
    fn keeps_vietnamese_names_intact() {
        let path = VPath::parse("/Báo cáo quý 3/Hợp đồng số 12 – bản ký.pdf").unwrap();
        assert_eq!(
            path.components(),
            ["Báo cáo quý 3", "Hợp đồng số 12 – bản ký.pdf"]
        );
        assert_eq!(path.file_name(), Some("Hợp đồng số 12 – bản ký.pdf"));
        // Dạng tổ hợp (NFD) được giữ nguyên từng byte, không tự chuẩn hóa.
        let nfd = "/Ba\u{301}o ca\u{301}o.txt";
        assert_eq!(parse(nfd), nfd);
    }

    #[test]
    fn rejects_windows_escape_vectors() {
        for raw in [
            "C:\\Windows\\win.ini",
            "/C:/Windows",
            "/a\\b",
            "\\\\server\\share\\x",
            "//server/share/a:b",
            "/file.txt:stream",
            "/file.txt::$DATA",
            "/a/b?.txt",
            "/a/*.txt",
            "/a/b|c",
            "/a/\"q\"",
            "/a/<x>",
            "/a/tab\tname",
            "/a/nul\0byte",
        ] {
            assert!(
                matches!(VPath::parse(raw), Err(VPathError::InvalidName { .. })),
                "{raw:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_names_windows_would_alias() {
        for raw in [
            "/trailing.",
            "/trailing ",
            "/...",
            "/NUL",
            "/nul.txt",
            "/Con",
            "/COM1",
            "/lpt9.log",
            "/a/AUX/b",
            "/COM\u{b9}",
        ] {
            assert!(VPath::parse(raw).is_err(), "{raw:?} must be rejected");
        }
        // Tên chỉ giống một phần thì hợp lệ.
        for raw in [
            "/NULL",
            "/console.log",
            "/COM10",
            "/.gitignore",
            "/a.b.c",
            "/ leading",
        ] {
            assert!(VPath::parse(raw).is_ok(), "{raw:?} must be accepted");
        }
    }

    #[test]
    fn enforces_length_limits() {
        let ok = "x".repeat(255);
        assert!(VPath::parse(&format!("/{ok}")).is_ok());
        let long = "x".repeat(256);
        assert!(VPath::parse(&format!("/{long}")).is_err());
        // 255 ký tự tiếng Việt vẫn hợp lệ dù dài hơn 255 byte UTF-8.
        let viet = "ế".repeat(255);
        assert!(VPath::parse(&format!("/{viet}")).is_ok());

        let deep = "/d".repeat(MAX_DEPTH + 1);
        assert_eq!(VPath::parse(&deep), Err(VPathError::TooDeep));
        let wide = format!("/{}", vec!["y".repeat(250); 70].join("/"));
        assert_eq!(VPath::parse(&wide), Err(VPathError::TooLong));
    }

    #[test]
    fn nt_relative_uses_backslashes() {
        let path = VPath::parse("/a/bé/c.txt").unwrap();
        assert_eq!(
            String::from_utf16(&path.to_nt_relative()).unwrap(),
            "a\\bé\\c.txt"
        );
        assert!(VPath::root().to_nt_relative().is_empty());
    }

    #[test]
    fn display_under_root() {
        let path = VPath::parse("/a/b.txt").unwrap();
        assert_eq!(
            path.display_under(Path::new("D:\\Share")),
            "D:\\Share\\a\\b.txt"
        );
        assert_eq!(path.display_under(Path::new("D:\\")), "D:\\a\\b.txt");
        assert_eq!(
            VPath::root().display_under(Path::new("D:\\Share")),
            "D:\\Share"
        );
    }

    #[test]
    fn parent_join_and_keys() {
        let path = VPath::parse("/Thư Mục/Tệp.TXT").unwrap();
        assert_eq!(path.parent().unwrap().to_string(), "/Thư Mục");
        assert_eq!(path.key(), "/thư mục/tệp.txt");
        assert_eq!(VPath::root().parent(), None);
        assert_eq!(
            path.with_file_name("khác.bin").unwrap().to_string(),
            "/Thư Mục/khác.bin"
        );
        assert!(path.join("a:b").is_err());
        assert!(VPath::root().with_file_name("x").is_err());
    }

    #[test]
    fn staging_names_are_recognised() {
        let name = staging_name("0123456789abcdef");
        assert_eq!(name, ".~fyle-0123456789abcdef.part");
        assert!(is_staging_name(&name));
        assert!(is_staging_name(".~FYLE-0123456789ABCDEF.PART"));
        assert!(!is_staging_name(".~fyle-0123456789abcde.part"));
        assert!(!is_staging_name(".~fyle-0123456789abcdeg.part"));
        assert!(!is_staging_name("report.part"));
        assert!(validate_component(&name).is_ok());
    }

    #[test]
    fn short_name_heuristic() {
        assert!(may_be_short_name("PROGRA~1"));
        assert!(may_be_short_name("~FYLE-~1.PAR"));
        assert!(!may_be_short_name("report.pdf"));
        assert!(!may_be_short_name("a-very-long-name~1.txt"));
    }
}
