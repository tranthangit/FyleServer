// Hình minh họa và thành phần trang trí có chức năng: ô icon, thư mục, máy chủ, vòng dung lượng.

import type { ReactNode } from "react";

export type Tone = "blue" | "teal" | "amber" | "coral" | "green" | "orange" | "sky" | "pink" | "muted";

/** Ô vuông bo tròn chứa icon, như trong các danh sách tệp. */
export function Tile({ tone, solid, children }: { tone: Tone; solid?: boolean; children: ReactNode }) {
  return (
    <span className={`tile tone-${tone}${solid ? " tile-solid" : ""}`} aria-hidden="true">
      {children}
    </span>
  );
}

/** Thư mục màu; màu lấy từ biến --tone của phần tử cha. */
export function FolderArt() {
  return (
    <svg className="folder-art" viewBox="0 0 50 42" aria-hidden="true">
      <path d="M4 7a5 5 0 0 1 5-5h10.6a5 5 0 0 1 3.7 1.6L26 6.5h15a5 5 0 0 1 5 5V18H4z" fill="currentColor" opacity="0.62" />
      <rect x="2" y="11" width="46" height="29" rx="7" fill="currentColor" />
      <rect x="2" y="11" width="46" height="13" rx="7" fill="#fff" opacity="0.18" />
    </svg>
  );
}

/** Máy chủ trên bệ tròn. Phần tử cha làm mờ hình khi máy chủ đang tắt. */
export function ServerArt() {
  return (
    <svg viewBox="0 0 150 112" aria-hidden="true">
      <defs>
        <linearGradient id="art-teal" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#7db6ff" />
          <stop offset="1" stopColor="#2f6bff" />
        </linearGradient>
        <linearGradient id="art-box" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0" stopColor="#ffffff" />
          <stop offset="1" stopColor="#e9f1ff" />
        </linearGradient>
      </defs>
      <ellipse cx="75" cy="92" rx="64" ry="17" fill="#eef4ff" />
      <ellipse cx="75" cy="89" rx="48" ry="12.5" fill="#d8e6ff" />
      <ellipse cx="75" cy="86" rx="33" ry="8.5" fill="url(#art-teal)" opacity="0.5" />
      {[20, 41, 62].map((y) => (
        <g key={y}>
          <rect x="44" y={y} width="62" height="19" rx="6.5" fill="url(#art-box)" stroke="#cddcf7" />
          <circle cx="54" cy={y + 9.5} r="2.6" fill={y === 62 ? "#f0ad2c" : "#35b76b"} />
          <rect x="62" y={y + 7.5} width="22" height="4" rx="2" fill="#c2d4f5" />
          <rect x="88" y={y + 7.5} width="9" height="4" rx="2" fill="#dbe6fb" />
        </g>
      ))}
      <circle cx="109" cy="22" r="16" fill="url(#art-teal)" />
      <path d="M103.5 20.5l4-4 4 4M107.5 16.5v9.5M114.5 23.5l-4 4-4-4" fill="none" stroke="#fff" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** Cung tròn 240° thể hiện phần đã dùng (0–1). */
export function Gauge({ fraction, label, children }: { fraction: number; label: string; children: ReactNode }) {
  const radius = 66;
  const circumference = 2 * Math.PI * radius;
  const arc = (circumference * 240) / 360;
  const value = Math.min(1, Math.max(0, fraction)) * arc;
  return (
    <div className="gauge" role="img" aria-label={label}>
      <svg viewBox="0 0 168 168" aria-hidden="true">
        <defs>
          <linearGradient id="gauge-fill" x1="0" y1="1" x2="1" y2="0">
            <stop offset="0" stopColor="#2f6bff" />
            <stop offset="1" stopColor="#7db6ff" />
          </linearGradient>
        </defs>
        <g fill="none" strokeWidth="12" strokeLinecap="round" transform="rotate(150 84 84)">
          <circle cx="84" cy="84" r={radius} stroke="var(--track)" strokeDasharray={`${arc} ${circumference}`} />
          <circle cx="84" cy="84" r={radius} stroke="url(#gauge-fill)" strokeDasharray={`${value} ${circumference}`} />
        </g>
      </svg>
      <div className="gauge-center">{children}</div>
    </div>
  );
}
