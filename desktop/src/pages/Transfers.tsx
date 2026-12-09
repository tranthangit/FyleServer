import { ArrowDown, ArrowUp } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { Tile } from "../components/art";
import { SessionsTable } from "./Sessions";
import { TrafficPanel } from "./Traffic";
import { Badge, Button, CopyButton, Empty } from "../components/ui";
import { getBridge } from "../lib/bridge";
import { datedName, historyCsv } from "../lib/csv";
import { formatBytes, formatDateTime, formatDuration, formatSpeed, formatWhenShort } from "../lib/format";
import { DIRECTION_LABEL, errorText, PROTOCOL_LABEL, reasonText, STATUS_LABEL } from "../lib/messages";
import { call, toast, useAppState } from "../lib/store";
import type { HistoryEntry, Snapshot, TransferStatus } from "../lib/types";
import { TransferRows } from "./Overview";
import { locale, t, tc } from "../lib/i18n";

const PAGE_SIZE = 100;
/** Số dòng tối đa trong một tệp CSV xuất ra. */
const EXPORT_LIMIT = 200_000;
const TONE = { completed: "ok", interrupted: "warn", failed: "bad", active: "info" } as const;
const TILE_TONE = { completed: "green", interrupted: "amber", failed: "coral", active: "teal" } as const;

function HistoryDetail({ entry }: { entry: HistoryEntry }) {
  const reason = reasonText(entry);
  return (
    <tr className="detail-row">
      <td colSpan={7}>
        <dl className="details details-grid">
          <dt>{t("Đường dẫn trên máy chủ")}</dt>
          <dd><span className="mono">{entry.real_path}</span><CopyButton text={entry.real_path} what={t("đường dẫn")} /></dd>
          <dt>{t("Đường dẫn máy khách thấy")}</dt>
          <dd className="mono">{entry.path}</dd>
          {entry.renamed_to && (
            <>
              <dt>{t("Tên cuối")}</dt>
              <dd>{t("Máy khách tải lên bằng tên tạm rồi đổi thành")} <span className="mono">{entry.renamed_to}</span></dd>
            </>
          )}
          <dt>{t("Giao thức")}</dt>
          <dd>{PROTOCOL_LABEL[entry.protocol] ?? entry.protocol}</dd>
          <dt>{t("Máy khách")}</dt>
          <dd className="mono">{t("{0} · phiên {1}", entry.client_addr, entry.session_id)}</dd>
          <dt>{t("Thời gian")}</dt>
          <dd className="num">{formatDateTime(entry.started_at_ms)}{entry.finished_at_ms ? t(" · kéo dài {0}", formatDuration(entry.finished_at_ms - entry.started_at_ms)) : ""}</dd>
          <dt>{t("Đã truyền")}</dt>
          <dd className="num">{formatBytes(entry.bytes)}{entry.avg_speed_bps > 0 ? t(" · trung bình {0}", formatSpeed(entry.avg_speed_bps)) : ""}</dd>
          {entry.start_offset > 0 && (
            <>
              <dt>{t("Tiếp tục từ")}</dt>
              <dd className="num">{t("{0} (lượt này chỉ truyền phần còn thiếu)", formatBytes(entry.start_offset))}</dd>
            </>
          )}
          {reason && (
            <>
              <dt>{t("Lý do")}</dt>
              <dd>{reason}{entry.reason && entry.reason !== reason ? <span className="muted"> — {entry.reason}</span> : null}</dd>
            </>
          )}
        </dl>
      </td>
    </tr>
  );
}

export function Transfers({ snapshot }: { snapshot: Snapshot }) {
  const [tab, setTab] = useState<"active" | "history" | "sessions" | "stats">("active");
  const [exporting, setExporting] = useState(false);
  const [entries, setEntries] = useState<HistoryEntry[]>([]);
  const [hasMore, setHasMore] = useState(false);
  const [filter, setFilter] = useState<TransferStatus | "all">("all");
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const tick = useAppState((state) => state.historyTick);
  const active = snapshot.live.transfers;

  const load = useCallback(
    async (beforeId?: number) => {
      setLoading(true);
      try {
        const response = await call({
          type: "list_history",
          limit: PAGE_SIZE,
          ...(beforeId ? { before_id: beforeId } : {}),
          ...(filter !== "all" ? { status: filter } : {}),
          ...(query.trim() ? { query: query.trim() } : {}),
        });
        if (response.type === "history") {
          setEntries((current) => (beforeId ? [...current, ...response.entries] : response.entries));
          setHasMore(response.has_more);
        }
      } catch (error) {
        toast("error", errorText(error));
      }
      setLoading(false);
    },
    [filter, query],
  );

  // Xuất mọi dòng lịch sử khớp bộ lọc hiện tại, không chỉ những dòng đang hiển thị.
  const exportCsv = async () => {
    setExporting(true);
    try {
      const all: HistoryEntry[] = [];
      for (let beforeId: number | undefined; all.length < EXPORT_LIMIT; ) {
        const response = await call({
          type: "list_history",
          limit: 500,
          ...(beforeId ? { before_id: beforeId } : {}),
          ...(filter !== "all" ? { status: filter } : {}),
          ...(query.trim() ? { query: query.trim() } : {}),
        });
        if (response.type !== "history") break;
        all.push(...response.entries);
        beforeId = response.entries[response.entries.length - 1]?.id;
        if (!response.has_more || beforeId === undefined) break;
      }
      const path = await (await getBridge()).saveTextFile(datedName(t("lich-su-truyen-tep"), "csv"), historyCsv(all), { name: "CSV", extensions: ["csv"] });
      if (path) toast("success", t("Đã xuất {0} dòng lịch sử", all.length.toLocaleString(locale())));
    } catch (error) {
      toast("error", errorText(error));
    }
    setExporting(false);
  };

  useEffect(() => {
    if (tab !== "history") return;
    const timer = window.setTimeout(() => void load(), query ? 250 : 0);
    return () => window.clearTimeout(timer);
  }, [tab, load, query]);

  // Dòng lịch sử mới hoặc vừa đổi do service đẩy xuống.
  useEffect(() => {
    if (tick.cleared) {
      setEntries([]);
      setHasMore(false);
      return;
    }
    const entry = tick.entry;
    if (!entry || (filter !== "all" && entry.status !== filter) || query.trim()) return;
    setEntries((current) => {
      const index = current.findIndex((item) => item.id === entry.id);
      if (index >= 0) return current.map((item) => (item.id === entry.id ? entry : item));
      return [entry, ...current];
    });
  }, [tick, filter, query]);

  return (
    <section className="page">
      <header className="page-head">
        <h1>{t("Truyền tệp")}</h1>
        <div className="page-actions">
          {tab === "history" && entries.length > 0 && <Button busy={exporting} onClick={exportCsv}>{t("Xuất CSV")}</Button>}
          {tab === "history" && snapshot.caller.can_administer && entries.length > 0 && (
            <Button onClick={() => call({ type: "clear_history" }).catch((error) => toast("error", errorText(error)))}>{t("Xóa lịch sử")}</Button>
          )}
        </div>
      </header>
      <div className="tabs" role="tablist">
        <button type="button" role="tab" aria-selected={tab === "active"} className={tab === "active" ? "tab tab-on" : "tab"} onClick={() => setTab("active")}>
          {t("Đang truyền")} <span className="tab-count num">{active.length}</span>
        </button>
        <button type="button" role="tab" aria-selected={tab === "history"} className={tab === "history" ? "tab tab-on" : "tab"} onClick={() => setTab("history")}>
          {t("Lịch sử")}
        </button>
        <button type="button" role="tab" aria-selected={tab === "sessions"} className={tab === "sessions" ? "tab tab-on" : "tab"} onClick={() => setTab("sessions")}>
          {t("Phiên")} <span className="tab-count num">{snapshot.live.sessions.length}</span>
        </button>
        <button type="button" role="tab" aria-selected={tab === "stats"} className={tab === "stats" ? "tab tab-on" : "tab"} onClick={() => setTab("stats")}>
          {t("Thống kê")}
        </button>
        {tab === "history" && (
          <div className="tab-tools">
            <select className="input select" aria-label={t("Lọc theo trạng thái")} value={filter} onChange={(event) => setFilter(event.target.value as TransferStatus | "all")}>
              <option value="all">{t("Mọi trạng thái")}</option>
              <option value="completed">{t("Thành công")}</option>
              <option value="interrupted">{t("Bị ngắt")}</option>
              <option value="failed">{t("Thất bại")}</option>
            </select>
            <input className="input search" type="search" placeholder={t("Tìm tên tệp, tài khoản, địa chỉ")} aria-label={t("Tìm trong lịch sử")} value={query} onChange={(event) => setQuery(event.target.value)} />
          </div>
        )}
      </div>

      {tab === "stats" ? (
        <TrafficPanel />
      ) : tab === "sessions" ? (
        <SessionsTable snapshot={snapshot} />
      ) : tab === "active" ? (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>{t("Tên tệp")}</th>
                <th className="w-account">{tc("một", "Tài khoản")}</th>
                <th className="w-direction">{t("Chiều")}</th>
                <th className="w-progress">{t("Tiến độ")}</th>
                <th className="w-speed right">{t("Tốc độ")}</th>
              </tr>
            </thead>
            <tbody><TransferRows transfers={active} /></tbody>
          </table>
          {active.length === 0 && <Empty title={t("Không có tệp nào đang truyền")}>{snapshot.live.pending_uploads > 0 ? t("{0} tệp tải lên còn dở đang được giữ để máy khách tiếp tục.", snapshot.live.pending_uploads) : undefined}</Empty>}
        </div>
      ) : (
        <div className="table-wrap">
          <table className="table table-click">
            <thead>
              <tr>
                <th>{t("Tên tệp")}</th>
                <th className="w-account">{tc("một", "Tài khoản")}</th>
                <th className="w-direction">{t("Chiều")}</th>
                <th className="w-size right">{t("Dung lượng")}</th>
                <th className="w-speed right col-wide">{t("Tốc độ")}</th>
                <th className="w-time">{t("Thời điểm")}</th>
                <th className="w-status">{t("Trạng thái")}</th>
              </tr>
            </thead>
            <tbody>
              {entries.flatMap((entry) => {
                const open = selected === entry.id;
                const row = (
                  <tr key={entry.id} className={open ? "row-open" : undefined} tabIndex={0} aria-expanded={open}
                    onClick={() => setSelected(open ? null : entry.id)}
                    onKeyDown={(event) => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); setSelected(open ? null : entry.id); } }}>
                    <td className="cell-main" title={entry.renamed_to ?? entry.path}><span className="with-tile"><Tile tone={TILE_TONE[entry.status]}>{entry.direction === "upload" ? <ArrowUp size={18} /> : <ArrowDown size={18} />}</Tile><span>{entry.file_name}</span></span></td>
                    <td>{entry.username}</td>
                    <td>
                      <span className="direction">
                        {entry.direction === "upload" ? <ArrowUp size={15} aria-hidden="true" /> : <ArrowDown size={15} aria-hidden="true" />}
                        {DIRECTION_LABEL[entry.direction]}
                      </span>
                    </td>
                    <td className="num right">{formatBytes(entry.bytes)}</td>
                    <td className="num right col-wide">{formatSpeed(entry.avg_speed_bps)}</td>
                    <td className="num">{formatWhenShort(entry.finished_at_ms ?? entry.started_at_ms)}</td>
                    <td><Badge tone={TONE[entry.status]}>{STATUS_LABEL[entry.status]}</Badge></td>
                  </tr>
                );
                return open ? [row, <HistoryDetail key={`${entry.id}-detail`} entry={entry} />] : [row];
              })}
            </tbody>
          </table>
          {entries.length === 0 && !loading && <Empty title={t("Chưa có lịch sử truyền")}>{t("Các lượt tải lên và tải xuống đã kết thúc sẽ được lưu ở đây.")}</Empty>}
          {hasMore && (
            <div className="table-more">
              <Button busy={loading} onClick={() => load(entries[entries.length - 1]?.id)}>{t("Tải thêm")}</Button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
