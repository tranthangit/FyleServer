// Tùy chọn riêng của ứng dụng desktop trên máy này (không phải cấu hình của service).

import { useSyncExternalStore } from "react";

export interface Prefs {
  /** Đóng cửa sổ thì thu về khay hệ thống thay vì thoát ứng dụng. */
  closeToTray: boolean;
  /** Hiện thông báo của Windows mỗi khi có tệp tải lên xong (khi ứng dụng đang chạy). */
  notifyUploads: boolean;
  /** Giao diện sáng, tối, hoặc theo cài đặt của Windows. */
  theme: Theme;
}

export type Theme = "system" | "light" | "dark";

const KEY = "fyleserver.prefs";
// Giao diện sáng là mặc định; người dùng tự chọn Tối hoặc Theo Windows trong Cài đặt.
const DEFAULTS: Prefs = { closeToTray: false, notifyUploads: false, theme: "light" };
const listeners = new Set<() => void>();

function load(): Prefs {
  try {
    return { ...DEFAULTS, ...(JSON.parse(localStorage.getItem(KEY) ?? "{}") as Partial<Prefs>) };
  } catch {
    return DEFAULTS;
  }
}

let current = load();

const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");

/** Đặt giao diện sáng hoặc tối lên trang theo tùy chọn hiện tại. */
function applyTheme() {
  const dark = current.theme === "dark" || (current.theme === "system" && darkQuery.matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

applyTheme();
darkQuery.addEventListener("change", applyTheme);

export function setPrefs(change: Partial<Prefs>) {
  current = { ...current, ...change };
  try {
    localStorage.setItem(KEY, JSON.stringify(current));
  } catch {
    // Không lưu được thì tùy chọn chỉ có hiệu lực tới khi đóng ứng dụng.
  }
  applyTheme();
  listeners.forEach((listener) => listener());
}

export function usePrefs(): Prefs {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current,
  );
}
