// Định dạng số liệu theo ngôn ngữ đang chọn của giao diện.

import { locale, t } from "./i18n";

const UNITS = ["B", "KB", "MB", "GB", "TB"];

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "–";
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 ? 0 : value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toLocaleString(locale(), { minimumFractionDigits: digits, maximumFractionDigits: digits })} ${UNITS[unit]}`;
}

export function formatSpeed(bytesPerSecond: number): string {
  return bytesPerSecond > 0 ? `${formatBytes(bytesPerSecond)}/s` : "–";
}

const timeFormat = new Intl.DateTimeFormat(locale(), { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const dateFormat = new Intl.DateTimeFormat(locale(), { day: "2-digit", month: "2-digit", year: "numeric" });

function sameDay(a: Date, b: Date): boolean {
  return a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
}

/** Giờ nếu trong hôm nay, kèm ngày nếu cũ hơn. */
export function formatWhen(ms: number | null | undefined): string {
  if (!ms) return "–";
  const date = new Date(ms);
  return sameDay(date, new Date()) ? timeFormat.format(date) : `${dateFormat.format(date)} ${timeFormat.format(date)}`;
}

const shortFormat = new Intl.DateTimeFormat(locale(), { day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit" });

/** Dạng gọn cho cột bảng: giờ:phút:giây nếu trong hôm nay, ngày/tháng giờ:phút nếu cũ hơn. */
export function formatWhenShort(ms: number | null | undefined): string {
  if (!ms) return "–";
  const date = new Date(ms);
  return sameDay(date, new Date()) ? timeFormat.format(date) : shortFormat.format(date);
}

const longFormat = new Intl.DateTimeFormat(locale(), { dateStyle: "long", timeStyle: "short" });

/** Ngày viết bằng chữ ("8 tháng 12, 2026") để không thể nhầm ngày với tháng. */
export function formatDateLong(ms: number): string {
  return longFormat.format(new Date(ms));
}

export function formatDateTime(ms: number | null | undefined): string {
  if (!ms) return "–";
  const date = new Date(ms);
  return `${dateFormat.format(date)} ${timeFormat.format(date)}`;
}

export function formatDuration(ms: number): string {
  const seconds = Math.max(0, Math.round(ms / 1000));
  if (seconds < 60) return t("{0} giây", seconds);
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return t("{0} phút {1} giây", minutes, seconds % 60);
  return t("{0} giờ {1} phút", Math.floor(minutes / 60), minutes % 60);
}

/** Phần trăm tiến độ, hoặc null khi không biết tổng kích thước đáng tin cậy. */
export function progressPercent(position: number, total: number | null): number | null {
  if (total === null || total <= 0) return null;
  return Math.min(100, Math.max(0, (position / total) * 100));
}

/** Rút gọn phần giữa của đường dẫn dài, giữ ổ đĩa và thư mục cuối. */
export function middleEllipsis(text: string, max: number): string {
  if (text.length <= max) return text;
  const keep = max - 1;
  const head = Math.ceil(keep * 0.4);
  const tail = keep - head;
  return `${text.slice(0, head)}…${text.slice(text.length - tail)}`;
}

/** Địa chỉ FTP để đưa cho máy khách; cổng 21 mặc định được lược bỏ. */
export function ftpAddress(host: string, port: number): string {
  const bracketed = host.includes(":") ? `[${host}]` : host;
  return port === 21 ? `ftp://${bracketed}` : `ftp://${bracketed}:${port}`;
}

export function sftpAddress(host: string, port: number): string {
  const bracketed = host.includes(":") ? `[${host}]` : host;
  return `sftp://${bracketed}:${port}`;
}
