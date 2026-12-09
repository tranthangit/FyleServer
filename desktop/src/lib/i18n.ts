// Ngôn ngữ của giao diện. Chuỗi gốc trong mã nguồn là tiếng Việt và cũng là khóa tra từ
// điển: `t("Tài khoản")` trả chính chuỗi đó khi giao diện là tiếng Việt, và bản dịch trong
// `en.ts` khi là tiếng Anh. Chỗ trống viết là `{0}`, `{1}`… và được điền bằng các tham số.
//
// Ngôn ngữ được đọc một lần lúc khởi động; đổi ngôn ngữ thì ứng dụng tải lại trang, nhờ đó
// cả những chuỗi nằm trong hằng số cấp mô-đun cũng theo ngôn ngữ mới.

import { EN } from "./en";

export type Lang = "vi" | "en";

const KEY = "fyleserver.language";

function stored(): Lang {
  try {
    return localStorage.getItem(KEY) === "en" ? "en" : "vi";
  } catch {
    return "vi";
  }
}

const lang: Lang = stored();
document.documentElement.lang = lang;

export const language = (): Lang => lang;

/** Mã vùng dùng để định dạng ngày giờ và số. */
export const locale = (): string => (lang === "en" ? "en-GB" : "vi-VN");

/** Lưu ngôn ngữ mới rồi tải lại giao diện để mọi chuỗi được dựng lại. */
export function setLanguage(next: Lang) {
  if (next === lang) return;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    return;
  }
  window.location.reload();
}

type Arg = string | number | null | undefined;

/** Điền tham số vào chỗ trống `{n}`. Bản dịch tiếng Anh còn dùng được `{n|một|nhiều}` để chọn
 * dạng số ít hoặc số nhiều theo tham số thứ n. */
function fill(text: string, args: Arg[]): string {
  if (args.length === 0) return text;
  return text
    .replace(/\{(\d+)\|([^|{}]*)\|([^{}]*)\}/g, (_, index, one, many) => (Number(args[Number(index)]) === 1 ? one : many))
    .replace(/\{(\d+)\}/g, (hole, index) => (Number(index) < args.length ? String(args[Number(index)]) : hole));
}

function lookup(key: string, fallback: string): string {
  const found = EN[key];
  if (found === undefined && import.meta.env.DEV) console.warn(`[i18n] chưa có bản dịch: ${key}`);
  return found ?? fallback;
}

export function t(text: string, ...args: Arg[]): string {
  return fill(lang === "en" ? lookup(text, text) : text, args);
}

/** Như `t`, cho chuỗi mà tiếng Anh cần bản dịch khác nhau tùy ngữ cảnh, ví dụ "Thư mục" là
 * "Folders" trên thanh điều hướng nhưng là "Folder" ở nhãn một ô nhập. Từ điển tra theo
 * `chuỗi|ngữ cảnh`. */
export function tc(context: string, text: string, ...args: Arg[]): string {
  return fill(lang === "en" ? lookup(`${text}|${context}`, text) : text, args);
}
