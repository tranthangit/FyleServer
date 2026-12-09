// Không mở cửa sổ console khi chạy bản phát hành trên Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    fyle_desktop::run();
}
