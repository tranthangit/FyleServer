// Thanh tiêu đề riêng của FyleServer: vùng kéo cửa sổ và ba nút điều khiển vẽ theo nét vát góc.
// Chỉ hiện trong ứng dụng desktop; khi xem trước bằng trình duyệt thì không có cửa sổ để điều khiển.

import { useEffect, useState } from "react";
import { t } from "../lib/i18n";

const insideTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export function TitleBar() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    if (!insideTauri) return;
    let stop: (() => void) | undefined;
    void import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
      const current = getCurrentWindow();
      const sync = async () => setMaximized(await current.isMaximized());
      await sync();
      stop = await current.onResized(() => void sync());
    });
    return () => stop?.();
  }, []);
  if (!insideTauri) return null;
  const act = (action: "minimize" | "toggleMaximize" | "close") => () =>
    void import("@tauri-apps/api/window").then(({ getCurrentWindow }) => getCurrentWindow()[action]());
  return (
    <div className="titlebar" data-tauri-drag-region>
      <div className="window-controls">
        <button type="button" className="window-btn" aria-label={t("Thu nhỏ")} title={t("Thu nhỏ")} onClick={act("minimize")}>
          <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2 8.5h8" /></svg>
        </button>
        <button type="button" className="window-btn" aria-label={maximized ? t("Khôi phục") : t("Phóng to")} title={maximized ? t("Khôi phục") : t("Phóng to")} onClick={act("toggleMaximize")}>
          {maximized ? (
            <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M4.5 3V1.5H9L10.5 3v4.5H9M1.5 4.5h6L9 6v4.5H1.5z" /></svg>
          ) : (
            <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2 2h6.2L10 3.8V10H2z" /></svg>
          )}
        </button>
        <button type="button" className="window-btn window-close" aria-label={t("Đóng")} title={t("Đóng")} onClick={act("close")}>
          <svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2.5 2.5l7 7M9.5 2.5l-7 7" /></svg>
        </button>
      </div>
    </div>
  );
}
