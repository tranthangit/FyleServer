import { useEffect, useRef, useState } from "react";
import { Empty } from "../components/ui";
import { formatBytes } from "../lib/format";
import { errorText } from "../lib/messages";
import { call, toast, useAppState } from "../lib/store";
import type { Traffic } from "../lib/types";
import { locale, t, tc } from "../lib/i18n";

const RANGES = [7, 14, 30] as const;
/** Ngày và tháng dạng `08/12`, cùng kiểu với các ngày khác trong ứng dụng. */
const dayLabel = (date: Date) => `${String(date.getDate()).padStart(2, "0")}/${String(date.getMonth() + 1).padStart(2, "0")}`;
const dayTitle = new Intl.DateTimeFormat(locale(), { weekday: "long", day: "2-digit", month: "2-digit", year: "numeric" });

// Kích thước của biểu đồ trong hệ tọa độ SVG; biểu đồ co giãn theo bề ngang của thẻ.
const WIDTH = 760;
const HEIGHT = 250;
const LEFT = 64;
const RIGHT = 8;
const TOP = 10;
const BOTTOM = 26;

/** Làm tròn lên một mốc dễ đọc theo bội của 1024, để vạch chia của trục dung lượng là số chẵn. */
function niceCeil(bytes: number): number {
  if (bytes <= 0) return 1024;
  const unit = 1024 ** Math.floor(Math.log(bytes) / Math.log(1024));
  const step = [1, 2, 5, 10, 20, 50, 100, 200, 500].find((value) => value * unit >= bytes);
  return (step ?? 1024) * unit;
}

/** Lưu lượng theo ngày và theo tài khoản, lấy từ lịch sử truyền của service. */
export function TrafficPanel() {
  const [days, setDays] = useState<number>(14);
  const [traffic, setTraffic] = useState<Traffic | null>(null);
  const tick = useAppState((state) => state.historyTick);
  const loaded = useRef(false);

  useEffect(() => {
    let cancelled = false;
    // Mỗi lượt truyền kết thúc làm số liệu đổi: các thay đổi dồn dập được gom thành một lần tải lại.
    const timer = window.setTimeout(
      () => {
        call({ type: "traffic_stats", days, utc_offset_minutes: -new Date().getTimezoneOffset() })
          .then((response) => {
            if (cancelled || response.type !== "traffic") return;
            loaded.current = true;
            setTraffic(response.traffic);
          })
          .catch((error) => toast("error", errorText(error)));
      },
      loaded.current ? 400 : 0,
    );
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [days, tick]);

  const list = traffic?.days ?? [];
  const upload = list.reduce((sum, day) => sum + day.upload_bytes, 0);
  const download = list.reduce((sum, day) => sum + day.download_bytes, 0);
  const transfers = list.reduce((sum, day) => sum + day.transfers, 0);
  const peak = niceCeil(Math.max(0, ...list.map((day) => Math.max(day.upload_bytes, day.download_bytes))));
  const slot = (WIDTH - LEFT - RIGHT) / Math.max(list.length, 1);
  const bar = Math.min(16, slot * 0.34);
  const plot = HEIGHT - TOP - BOTTOM;
  const y = (bytes: number) => TOP + plot - (bytes / peak) * plot;
  const every = Math.ceil(list.length / 10);

  return (
    <div className="traffic">
      <div className="traffic-head">
        <div className="traffic-totals">
          <div><span className="muted">{t("Tải lên")}</span><strong className="num">{formatBytes(upload)}</strong></div>
          <div><span className="muted">{t("Tải xuống")}</span><strong className="num">{formatBytes(download)}</strong></div>
          <div><span className="muted">{t("Số lượt truyền")}</span><strong className="num">{transfers.toLocaleString(locale())}</strong></div>
        </div>
        <div className="segmented" role="radiogroup" aria-label={t("Khoảng thời gian thống kê")}>
          {RANGES.map((range) => (
            <button key={range} type="button" role="radio" aria-checked={days === range} className={days === range ? "segment segment-on" : "segment"} onClick={() => setDays(range)}> {t("{0} ngày", range)} </button>
          ))}
        </div>
      </div>

      <div className="card chart-card">
        <svg className="chart" viewBox={`0 0 ${WIDTH} ${HEIGHT}`} role="img" aria-label={t("Lưu lượng {0} ngày gần nhất: tải lên {1}, tải xuống {2}, {3} lượt truyền", days, formatBytes(upload), formatBytes(download), transfers)}>
          {[0, 0.25, 0.5, 0.75, 1].map((part) => (
            <g key={part}>
              <line className="chart-grid" x1={LEFT} x2={WIDTH - RIGHT} y1={y(peak * part)} y2={y(peak * part)} />
              <text className="chart-axis" x={LEFT - 8} y={y(peak * part) + 4} textAnchor="end">{part === 0 ? "0" : formatBytes(peak * part)}</text>
            </g>
          ))}
          {list.map((day, index) => {
            const center = LEFT + slot * (index + 0.5);
            const date = new Date(day.day_start_ms);
            return (
              <g key={day.day_start_ms} className="chart-day">
                <title>{t("{0}: tải lên {1}, tải xuống {2}, {3} lượt", dayTitle.format(date), formatBytes(day.upload_bytes), formatBytes(day.download_bytes), day.transfers)}</title>
                <rect className="chart-hit" x={center - slot / 2} y={TOP} width={slot} height={plot} />
                <rect className="bar-up" x={center - bar - 1} y={y(day.upload_bytes)} width={bar} height={TOP + plot - y(day.upload_bytes)} rx={2} />
                <rect className="bar-down" x={center + 1} y={y(day.download_bytes)} width={bar} height={TOP + plot - y(day.download_bytes)} rx={2} />
                {(index % every === 0 || index === list.length - 1) && <text className="chart-axis" x={center} y={HEIGHT - 8} textAnchor="middle">{dayLabel(date)}</text>}
              </g>
            );
          })}
        </svg>
        <div className="chart-legend">
          <span><i className="swatch swatch-up" />{t("Tải lên")}</span>
          <span><i className="swatch swatch-down" />{t("Tải xuống")}</span>
        </div>
      </div>

      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>{tc("một", "Tài khoản")}</th>
              <th className="w-size right">{t("Tải lên")}</th>
              <th className="w-size right">{t("Tải xuống")}</th>
              <th className="w-size right">{t("Số lượt")}</th>
              <th className="w-progress">{t("Tỷ lệ lưu lượng")}</th>
            </tr>
          </thead>
          <tbody>
            {(traffic?.accounts ?? []).map((account) => {
              const share = upload + download > 0 ? (account.upload_bytes + account.download_bytes) / (upload + download) : 0;
              return (
                <tr key={account.username}>
                  <td className="cell-main">{account.username}</td>
                  <td className="num right">{formatBytes(account.upload_bytes)}</td>
                  <td className="num right">{formatBytes(account.download_bytes)}</td>
                  <td className="num right">{account.transfers.toLocaleString(locale())}</td>
                  <td>
                    <div className="share" role="img" aria-label={t("{0}% tổng lưu lượng", Math.round(share * 100))}>
                      <span style={{ width: `${Math.max(share * 100, 1)}%` }} />
                      <em className="num">{Math.round(share * 100)}%</em>
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {traffic && traffic.accounts.length === 0 && <Empty title={t("Chưa có lượt truyền nào trong {0} ngày qua", days)}>{t("Lưu lượng được tính từ lịch sử truyền; xóa lịch sử cũng xóa số liệu này.")}</Empty>}
      </div>
    </div>
  );
}
