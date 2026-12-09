//! Ngôn ngữ của những chuỗi do phần Rust của ứng dụng desktop tạo ra: menu ở khay hệ thống
//! và thông báo lỗi của các lệnh. Giao diện báo ngôn ngữ đang chọn mỗi lần gửi trạng thái khay.

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(english: bool) {
    ENGLISH.store(english, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Chọn chuỗi theo ngôn ngữ giao diện hiện tại; mặc định là tiếng Việt.
pub fn tr(vi: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        vi
    }
}
