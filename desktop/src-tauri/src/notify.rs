//! Thông báo của Windows (toast) khi có tệp tải lên xong. Dùng thẳng WinRT qua crate
//! `windows` đã có sẵn, không kéo thêm thư viện.

use tauri::AppHandle;
use windows::core::HSTRING;
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

/// Windows chỉ hiện thông báo của ứng dụng có lối tắt trong Start Menu. Bản chạy từ thư mục
/// build chưa có lối tắt nên mượn danh tính của PowerShell để thông báo vẫn hiện khi phát triển.
const DEV_APP_ID: &str =
    r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn show(app_id: &str, title: &str, body: &str) -> windows::core::Result<()> {
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape(title),
        escape(body)
    );
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_id))?.Show(&toast)
}

/// Hiện một thông báo của Windows với tiêu đề và nội dung cho trước.
#[tauri::command]
pub fn notify(app: AppHandle, title: String, body: String) -> Result<(), String> {
    let app_id = if tauri::is_dev() {
        DEV_APP_ID.to_string()
    } else {
        app.config().identifier.clone()
    };
    show(&app_id, &title, &body).map_err(|err| err.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_for_the_toast_xml() {
        assert_eq!(
            escape(r#"a & b <c> "d""#),
            "a &amp; b &lt;c&gt; &quot;d&quot;"
        );
        assert_eq!(escape("Báo cáo quý 3.txt"), "Báo cáo quý 3.txt");
    }
}
