// Kho trạng thái của giao diện. Nguồn dữ liệu duy nhất là service: ảnh chụp ban đầu
// lấy bằng `get_snapshot`, sau đó cập nhật theo sự kiện service đẩy xuống.

import { useSyncExternalStore } from "react";
import { getBridge, isIpcError } from "./bridge";
import type { ConnectionInfo, HistoryEntry, IpcError, Request, Response, ServiceEvent, Snapshot } from "./types";

export interface AppState {
  ready: boolean;
  preview: boolean;
  connection: ConnectionInfo | null;
  snapshot: Snapshot | null;
  /** Các dòng lịch sử vừa thay đổi, để màn hình Lịch sử cập nhật mà không tải lại. */
  historyTick: { entry: HistoryEntry | null; cleared: boolean; version: number };
  toasts: { id: number; kind: "info" | "success" | "error"; text: string; duration: number; leaving?: boolean }[];
}

let state: AppState = {
  ready: false,
  preview: false,
  connection: null,
  snapshot: null,
  historyTick: { entry: null, cleared: false, version: 0 },
  toasts: [],
};
const listeners = new Set<() => void>();

function setState(patch: Partial<AppState>) {
  state = { ...state, ...patch };
  listeners.forEach((listener) => listener());
}

export function useAppState<T>(selector: (state: AppState) => T): T {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => selector(state),
  );
}

let toastId = 0;
export function toast(kind: "info" | "success" | "error", text: string) {
  const id = ++toastId;
  const duration = kind === "error" ? 7000 : 3500;
  // Chỉ giữ ba thông báo mới nhất để không che nội dung.
  setState({ toasts: [...state.toasts, { id, kind, text, duration }].slice(-3) });
  // Hết giờ: chạy hiệu ứng rời đi rồi mới gỡ khỏi danh sách.
  window.setTimeout(() => {
    setState({ toasts: state.toasts.map((item) => (item.id === id ? { ...item, leaving: true } : item)) });
    window.setTimeout(() => setState({ toasts: state.toasts.filter((item) => item.id !== id) }), 240);
  }, duration);
}

// Sự kiện trạng thái đến khi chưa có ảnh chụp được giữ lại. Khi ảnh chụp về, chỉ áp dụng
// những sự kiện mới hơn nó, so theo số thứ tự do service cấp; nhờ vậy một ảnh chụp về
// muộn không ghi đè lên trạng thái mới hơn và sự kiện cũ không ghi đè lên ảnh chụp.
let snapshotSeq = 0;
let early: { seq: number; event: ServiceEvent }[] = [];

async function loadSnapshot() {
  const bridge = await getBridge();
  try {
    const response = await bridge.request({ type: "get_snapshot" });
    if (response.type === "snapshot") {
      snapshotSeq = response.snapshot.seq;
      setState({ snapshot: response.snapshot });
      const queued = early;
      early = [];
      for (const item of queued) if (item.seq > snapshotSeq) applyStateEvent(item.event);
    }
  } catch {
    // Nếu vẫn đang kết nối thì thử lại; nếu đã mất kết nối, lần kết nối sau sẽ gọi lại.
    window.setTimeout(() => {
      if (state.connection?.state === "connected" && !state.snapshot) void loadSnapshot();
    }, 1000);
  }
}

function applyEvent(seq: number, event: ServiceEvent) {
  if (event.type === "history") {
    setState({ historyTick: { entry: event.entry, cleared: false, version: state.historyTick.version + 1 } });
    return;
  }
  if (event.type === "history_cleared") {
    setState({ historyTick: { entry: null, cleared: true, version: state.historyTick.version + 1 } });
    return;
  }
  if (!state.snapshot) {
    early.push({ seq, event });
    if (early.length > 200) early.shift();
    return;
  }
  if (seq > snapshotSeq) applyStateEvent(event);
}

function applyStateEvent(event: ServiceEvent) {
  const snapshot = state.snapshot;
  if (!snapshot) return;
  switch (event.type) {
    case "status":
      setState({ snapshot: { ...snapshot, status: event.status } });
      break;
    case "accounts":
      setState({ snapshot: { ...snapshot, accounts: event.accounts } });
      break;
    case "folders":
      setState({ snapshot: { ...snapshot, folders: event.folders } });
      break;
    case "live":
      setState({ snapshot: { ...snapshot, live: event.live } });
      break;
  }
}

function applyConnection(info: ConnectionInfo) {
  const wasConnected = state.connection?.state === "connected";
  if (info.state !== "connected") {
    early = [];
    snapshotSeq = 0;
  }
  setState({ connection: info, snapshot: info.state === "connected" ? state.snapshot : null });
  if (info.state === "connected" && !wasConnected) void loadSnapshot();
}

let started = false;
export async function startStore() {
  if (started) return;
  started = true;
  try {
    const bridge = await getBridge();
    await bridge.onConnection(applyConnection);
    await bridge.onEvent(applyEvent);
    setState({ preview: bridge.preview });
    applyConnection(await bridge.connection());
  } catch (error) {
    toast("error", String(error));
  }
  setState({ ready: true });
}

/** Gửi yêu cầu tới service. Ném `IpcError` khi service từ chối. */
export async function call(request: Request): Promise<Response> {
  const bridge = await getBridge();
  try {
    return await bridge.request(request);
  } catch (error) {
    if (isIpcError(error)) throw error;
    throw { code: "not_connected", message: String(error) } satisfies IpcError;
  }
}
