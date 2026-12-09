import { ShieldAlert } from "lucide-react";
import { NavIcon } from "./components/nav-icons";
import { TitleBar } from "./components/titlebar";
import { type ReactNode, useEffect, useRef, useState } from "react";
import logo from "./assets/logo.png";
import { Button, Notice, Toasts } from "./components/ui";
import { getBridge } from "./lib/bridge";
import { formatBytes } from "./lib/format";
import { errorText } from "./lib/messages";
import { usePrefs } from "./lib/prefs";
import { call, startStore, toast, useAppState } from "./lib/store";
import type { ConnectionInfo } from "./lib/types";
import { Accounts } from "./pages/Accounts";
import { Folders } from "./pages/Folders";
import { Overview } from "./pages/Overview";
import { Settings } from "./pages/Settings";
import { Transfers } from "./pages/Transfers";
import { t } from "./lib/i18n";

type Page = "overview" | "accounts" | "folders" | "transfers" | "settings";

const NAV: { id: Page; label: string; icon: ReactNode }[] = [
  { id: "overview", label: t("Tổng quan"), icon: <NavIcon name="overview" /> },
  { id: "accounts", label: t("Tài khoản"), icon: <NavIcon name="accounts" /> },
  { id: "folders", label: t("Thư mục"), icon: <NavIcon name="folders" /> },
  { id: "transfers", label: t("Truyền tệp"), icon: <NavIcon name="transfers" /> },
  { id: "settings", label: t("Cài đặt"), icon: <NavIcon name="settings" /> },
];

/** Màn hình khi chưa nối được service: nói rõ đang ở tình trạng nào và làm gì tiếp. */
function ServiceGate({ connection }: { connection: ConnectionInfo }) {
  const [busy, setBusy] = useState(false);
  const act = async (action: "install" | "start") => {
    setBusy(true);
    try {
      await (await getBridge()).serviceAction(action);
    } catch (error) {
      toast("error", String(error));
    }
    setBusy(false);
  };
  const cases: Record<string, { title: string; text: string; action?: ReactNode }> = {
    not_installed: {
      title: t("Dịch vụ FyleServer chưa được cài đặt"),
      text: t("Máy chủ SFTP chạy trong một Windows Service để tiếp tục hoạt động khi bạn đóng cửa sổ này. Cài đặt dịch vụ cần quyền quản trị."),
      action: <Button variant="primary" busy={busy} onClick={() => act("install")}>{t("Cài đặt dịch vụ")}</Button>,
    },
    stopped: {
      title: t("Dịch vụ FyleServer chưa chạy"),
      text: t("Dịch vụ đã được cài nhưng đang dừng. Khởi động dịch vụ cần quyền quản trị."),
      action: <Button variant="primary" busy={busy} onClick={() => act("start")}>{t("Khởi động dịch vụ")}</Button>,
    },
    starting: { title: t("Dịch vụ FyleServer đang khởi động"), text: t("Ứng dụng sẽ tự kết nối khi dịch vụ sẵn sàng.") },
    access_denied: { title: t("Không có quyền kết nối tới dịch vụ"), text: t("Tài khoản Windows này không được phép mở kênh điều khiển của FyleServer. Hãy đăng nhập trực tiếp trên máy bằng tài khoản quản trị.") },
    incompatible: { title: t("Phiên bản không tương thích"), text: t("Ứng dụng và dịch vụ FyleServer thuộc hai phiên bản khác nhau. Hãy cài lại FyleServer để đồng bộ.") },
    untrusted: { title: t("Kênh điều khiển không đáng tin"), text: t("Kênh điều khiển đang do một tiến trình không phải dịch vụ FyleServer nắm giữ nên ứng dụng từ chối kết nối.") },
    unreachable: { title: t("Không kết nối được tới dịch vụ FyleServer"), text: connection.message ?? t("Ứng dụng đang thử kết nối lại.") },
  };
  const info = cases[connection.state] ?? cases.unreachable!;
  return (
    <div className="gate">
      <ShieldAlert size={28} aria-hidden="true" />
      <h1>{info.title}</h1>
      <p>{info.text}</p>
      {info.action}
    </div>
  );
}

export function App() {
  const [page, setPage] = useState<Page>("overview");
  const ready = useAppState((state) => state.ready);
  const connection = useAppState((state) => state.connection);
  const snapshot = useAppState((state) => state.snapshot);
  const preview = useAppState((state) => state.preview);
  const activeCount = snapshot?.live.transfers.length ?? 0;

  useEffect(() => {
    void startStore();
  }, []);

  const connected = connection?.state === "connected" && snapshot;
  const prefs = usePrefs();
  const latest = useRef(snapshot);
  latest.current = snapshot;
  const listenerState = connected ? snapshot.status.listener.state : null;
  const activeTransfers = connected ? snapshot.live.transfers.length : 0;

  // Biểu tượng ở khay hệ thống hiện đúng trạng thái máy chủ và tùy chọn của người dùng.
  useEffect(() => {
    const running = listenerState === "running" || listenerState === "draining";
    const tooltip = !listenerState ? t("FyleServer – chưa kết nối được dịch vụ") : running ? t("FyleServer – máy chủ đang chạy{0}", activeTransfers > 0 ? t(", {0} tệp đang truyền", activeTransfers) : "") : t("FyleServer – máy chủ đang tắt");
    void getBridge().then((bridge) => bridge.setTrayState(running, tooltip, prefs.closeToTray)).catch(() => undefined);
  }, [listenerState, activeTransfers, prefs.closeToTray]);

  // Thông báo của Windows khi có tệp tải lên xong, nếu người dùng bật tùy chọn này.
  const notifyUploads = useRef(prefs.notifyUploads);
  notifyUploads.current = prefs.notifyUploads;
  useEffect(() => {
    const notified = new Set<number>();
    const stop = getBridge().then((bridge) =>
      bridge.onEvent((_seq, event) => {
        if (event.type !== "history" || !notifyUploads.current) return;
        const { entry } = event;
        // Sự kiện được phát lại khi máy khách đổi tên tệp vừa tải: mỗi lượt chỉ báo một lần.
        if (entry.direction !== "upload" || entry.status !== "completed" || notified.has(entry.id)) return;
        notified.add(entry.id);
        void bridge.notify(t("FyleServer đã nhận tệp"), t("{0} ({1}) từ {2}", entry.file_name, formatBytes(entry.start_offset + entry.bytes), entry.username)).catch(() => undefined);
      }),
    );
    return () => void stop.then((unlisten) => unlisten()).catch(() => undefined);
  }, []);

  // Bật hoặc dừng máy chủ từ menu của khay. Khi còn tệp đang truyền, việc dừng được để cho
  // nút trên Tổng quan, nơi người dùng chọn đợi hoàn tất hay dừng ngay.
  useEffect(() => {
    const stop = getBridge().then((bridge) =>
      bridge.onTrayToggle(() => {
        setPage("overview");
        const live = latest.current;
        if (!live) return;
        if (live.status.listener.state === "stopped" || live.status.listener.state === "failed") {
          call({ type: "start_listener" }).then(() => toast("success", t("Đã bật máy chủ"))).catch((error) => toast("error", errorText(error)));
        } else if (live.live.transfers.length === 0) {
          call({ type: "stop_listener", mode: "graceful" }).then(() => toast("success", t("Đã dừng máy chủ"))).catch((error) => toast("error", errorText(error)));
        } else {
          toast("error", t("Còn {0} tệp đang truyền. Hãy chọn cách dừng trên Tổng quan.", live.live.transfers.length));
        }
      }),
    );
    return () => void stop.then((unlisten) => unlisten()).catch(() => undefined);
  }, []);
  const readOnly = connected && !snapshot.caller.can_administer;

  return (
    <div className="shell">
      <nav className="sidebar" aria-label={t("Điều hướng chính")}>
        <div className="brand" data-tauri-drag-region>
          <img className="brand-mark" src={logo} alt="" data-tauri-drag-region />
          <div className="brand-name" title="FyleServer – SFTP, FTPS & FTP Server for Windows">Fyle<b>Server</b></div>
        </div>
        <ul>
          {NAV.map((item) => (
            <li key={item.id}>
              <button
                type="button"
                className={`nav-item${page === item.id ? " nav-active" : ""}`}
                aria-current={page === item.id ? "page" : undefined}
                onClick={() => setPage(item.id)}
              >
                {item.icon}
                <span>{item.label}</span>
                {item.id === "transfers" && activeCount > 0 && <span className="nav-count">{activeCount}</span>}
              </button>
            </li>
          ))}
        </ul>
        <div className="sidebar-foot">
          {snapshot && <span title={t("Phiên bản FyleServer")}>v{snapshot.status.version}</span>}
          {snapshot?.status.run_mode === "console" && <span title={t("Dịch vụ đang chạy ở chế độ console")}>console</span>}
          {preview && <span className="preview-tag">{t("Dữ liệu mẫu")}</span>}
        </div>
      </nav>

      <main className="content">
        <TitleBar />
        {readOnly && (
          <Notice
            tone="warn"
            action={<Button onClick={async () => (await getBridge()).relaunchAsAdmin().catch((error) => toast("error", String(error)))}>{t("Mở bằng quyền quản trị")}</Button>}
          >
            {t("Bạn đang xem ở chế độ chỉ đọc. Thay đổi cấu hình, tài khoản và quyền cần quyền quản trị trên máy này.")}
          </Notice>
        )}
        {/* Thông báo nổi hiện ngay dưới các thông báo cố định ở trên cùng, không đè lên chúng. */}
        <div className="toast-anchor"><Toasts /></div>
        {!ready ? null : !connection || !connected ? (
          <ServiceGate connection={connection ?? { state: "unreachable", message: null, caller: null, server_version: null, elevated: false, pipe: "" }} />
        ) : (
          <>
            {page === "overview" && <Overview snapshot={snapshot} onNavigate={setPage} />}
            {page === "accounts" && <Accounts snapshot={snapshot} />}
            {page === "folders" && <Folders snapshot={snapshot} />}
            {page === "transfers" && <Transfers snapshot={snapshot} />}
            {page === "settings" && <Settings snapshot={snapshot} />}
          </>
        )}
      </main>
    </div>
  );
}
