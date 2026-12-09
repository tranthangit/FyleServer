// Xuất lịch sử truyền ra CSV mở được bằng Excel: UTF-8 có BOM, dòng kết thúc bằng CRLF.

import { DIRECTION_LABEL, PROTOCOL_LABEL, reasonText, STATUS_LABEL } from "./messages";
import type { HistoryEntry } from "./types";
import { t, tc } from "./i18n";

const pad = (value: number) => String(value).padStart(2, "0");

/** Thời điểm theo giờ của máy, dạng `2026-12-08 14:05:09` để sắp xếp và lọc được. */
function stamp(ms: number | null): string {
  if (!ms) return "";
  const date = new Date(ms);
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function cell(value: string | number | null | undefined): string {
  if (typeof value === "number") return String(value);
  let text = value ?? "";
  // Ô bắt đầu bằng = + - @ bị bảng tính coi là công thức. Tên tệp do máy khách đặt nên phải chặn.
  if (/^[=+\-@\t\r]/.test(text)) text = `'${text}`;
  return `"${text.replace(/"/g, '""')}"`;
}

const HEADER = [
  t("Bắt đầu"),
  t("Kết thúc"),
  tc("một", "Tài khoản"),
  t("Máy khách"),
  t("Giao thức"),
  t("Chiều"),
  t("Tên tệp"),
  t("Đường dẫn"),
  t("Tên cuối"),
  t("Đường dẫn trên máy chủ"),
  t("Đã truyền (byte)"),
  t("Tiếp tục từ (byte)"),
  t("Tốc độ trung bình (byte/giây)"),
  t("Trạng thái"),
  t("Lý do"),
];

export function historyCsv(entries: HistoryEntry[]): string {
  const rows = entries.map((entry) => [
    stamp(entry.started_at_ms),
    stamp(entry.finished_at_ms),
    entry.username,
    entry.client_addr,
    PROTOCOL_LABEL[entry.protocol] ?? entry.protocol,
    DIRECTION_LABEL[entry.direction],
    entry.file_name,
    entry.path,
    entry.renamed_to,
    entry.real_path,
    entry.bytes,
    entry.start_offset,
    entry.avg_speed_bps,
    STATUS_LABEL[entry.status],
    reasonText(entry) ?? "",
  ]);
  return `\uFEFF${[HEADER, ...rows].map((row) => row.map(cell).join(",")).join("\r\n")}\r\n`;
}

/** Tên tệp kèm ngày hôm nay, ví dụ `lich-su-truyen-tep-20261208.csv`. */
export function datedName(prefix: string, extension: string): string {
  const now = new Date();
  return `${prefix}-${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}.${extension}`;
}
