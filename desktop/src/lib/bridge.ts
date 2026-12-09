// Cầu nối tới phần Rust của ứng dụng. Trong cửa sổ Tauri mọi dữ liệu đến từ service
// thật. Dữ liệu mẫu chỉ được dùng khi mở giao diện bằng trình duyệt ở chế độ phát
// triển (`pnpm dev`) để xem trước bố cục.

import type { ConnectionInfo, IpcError, Request, Response, ServiceEvent } from "./types";
import { language, t } from "./i18n";

export interface FileFilter {
  name: string;
  extensions: string[];
}

/** Quy tắc Tường lửa Windows của FyleServer và các mạng đang kết nối. */
export type FirewallInfo = {
  rule_present: boolean;
  /** `lan`: chỉ máy cùng mạng con trên mạng Riêng tư và Miền. `any`: mọi địa chỉ, mọi loại mạng. */
  scope: "none" | "lan" | "any";
  networks: { name: string; category: "public" | "private" | "domain" }[];
  /** Tên các mạng mà quy tắc hiện tại không áp dụng (mạng Công cộng khi phạm vi là LAN). */
  blocked_networks: string[];
};

/** Điều router của mạng này cho biết về đường vào từ Internet. */
export type InternetStatus = {
  /** `carrier_nat`: nhà mạng dùng chung địa chỉ (CGNAT). `double_nat`: còn một router khác ở phía trước. */
  reach: "public" | "carrier_nat" | "double_nat" | "no_upnp";
  external_address: string | null;
  local_address: string | null;
  port: number;
  port_open: boolean;
  port_taken_by: string | null;
  detail: string | null;
};

export interface Bridge {
  readonly preview: boolean;
  connection(): Promise<ConnectionInfo>;
  request(request: Request): Promise<Response>;
  onConnection(handler: (info: ConnectionInfo) => void): Promise<() => void>;
  onEvent(handler: (seq: number, event: ServiceEvent) => void): Promise<() => void>;
  pickFolder(): Promise<string | null>;
  serviceAction(action: "install" | "start" | "firewall_allow" | "firewall_allow_any" | "firewall_remove"): Promise<void>;
  firewallStatus(): Promise<FirewallInfo>;
  internetStatus(port: number): Promise<InternetStatus>;
  internetAction(action: "open" | "close", port: number): Promise<void>;
  relaunchAsAdmin(): Promise<void>;
  openFolder(path: string): Promise<void>;
  /** Báo trạng thái máy chủ và tùy chọn "thu về khay" cho biểu tượng ở khay hệ thống. */
  setTrayState(running: boolean, tooltip: string, closeToTray: boolean): Promise<void>;
  /** Hỏi nơi lưu rồi ghi một tệp văn bản. Trả đường dẫn đã ghi, hoặc `null` nếu người dùng hủy. */
  saveTextFile(suggestedName: string, contents: string, filter: FileFilter): Promise<string | null>;
  /** Cho người dùng chọn một tệp văn bản rồi đọc nội dung của nó. `null` nếu người dùng hủy. */
  openTextFile(filter: FileFilter): Promise<{ path: string; contents: string } | null>;
  /** Hiện một thông báo của Windows. */
  notify(title: string, body: string): Promise<void>;
  /** Người dùng chọn bật hoặc dừng máy chủ từ menu của khay hệ thống. */
  onTrayToggle(handler: () => void): Promise<() => void>;
}

const insideTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function tauriBridge(): Promise<Bridge> {
  const { invoke } = await import("@tauri-apps/api/core");
  const { listen } = await import("@tauri-apps/api/event");
  const dialog = await import("@tauri-apps/plugin-dialog");
  return {
    preview: false,
    connection: () => invoke<ConnectionInfo>("connection_state"),
    request: (request) => invoke<Response>("ipc", { request }),
    onConnection: (handler) => listen<ConnectionInfo>("fyle://connection", (e) => handler(e.payload)),
    onEvent: (handler) =>
      listen<{ seq: number; event: ServiceEvent }>("fyle://event", (e) => handler(e.payload.seq, e.payload.event)),
    pickFolder: async () => {
      const picked = await dialog.open({ directory: true, multiple: false, title: t("Chọn thư mục chia sẻ") });
      return typeof picked === "string" ? picked : null;
    },
    serviceAction: (action) => invoke<void>("service_action", { action }),
    firewallStatus: () => invoke<FirewallInfo>("firewall_status"),
    internetStatus: (port) => invoke<InternetStatus>("internet_status", { port }),
    internetAction: (action, port) => invoke<void>("internet_action", { action, port }),
    relaunchAsAdmin: () => invoke<void>("relaunch_as_admin"),
    openFolder: (path) => invoke<void>("open_folder", { path }),
    setTrayState: (running, tooltip, closeToTray) => invoke<void>("set_tray_state", { running, tooltip, closeToTray, english: language() === "en" }),
    saveTextFile: async (suggestedName, contents, filter) => {
      const path = await dialog.save({ defaultPath: suggestedName, filters: [filter] });
      if (!path) return null;
      await invoke<void>("save_text_file", { path, contents });
      return path;
    },
    openTextFile: async (filter) => {
      const path = await dialog.open({ multiple: false, directory: false, filters: [filter] });
      if (typeof path !== "string") return null;
      return { path, contents: await invoke<string>("read_text_file", { path }) };
    },
    notify: (title, body) => invoke<void>("notify", { title, body }),
    onTrayToggle: (handler) => listen<string>("fyle://tray", () => handler()),
  };
}

let cached: Promise<Bridge> | null = null;

export function getBridge(): Promise<Bridge> {
  if (!cached) {
    if (insideTauri) {
      cached = tauriBridge();
    } else if (import.meta.env.DEV) {
      cached = import("./mock").then((module) => module.createMockBridge());
    } else {
      cached = Promise.reject(new Error(t("FyleServer phải được mở từ ứng dụng desktop.")));
    }
  }
  return cached;
}

export function isIpcError(value: unknown): value is IpcError {
  return typeof value === "object" && value !== null && "code" in value && "message" in value;
}
