import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, FolderPlus, HardDrive, Play, Square } from "lucide-react";
import { useEffect, useState } from "react";
import { FolderArt, Gauge, ServerArt, Tile, type Tone } from "../components/art";
import { Badge, Button, CopyButton, Dialog, Empty, Notice, Progress, copyText } from "../components/ui";
import { SetupWizard } from "../components/wizard";
import { type FirewallInfo, getBridge } from "../lib/bridge";
import { formatBytes, formatSpeed, formatWhen, formatWhenShort, ftpAddress, progressPercent, sftpAddress } from "../lib/format";
import { DIRECTION_LABEL, PROTOCOL_LABEL, errorText, listenerErrorText } from "../lib/messages";
import { call, toast, useAppState } from "../lib/store";
import type { FolderView, HistoryEntry, Snapshot, StopMode, TransferView } from "../lib/types";
import { t, tc } from "../lib/i18n";

type Target = "accounts" | "folders" | "transfers" | "settings";

/**
 * Các dòng tệp đang truyền. Bảng thường hiện đủ năm cột; bảng gọn trên Tổng quan
 * (`table-compact`) gộp tài khoản và chiều truyền vào dưới tên tệp.
 */
export function TransferRows({ transfers }: { transfers: TransferView[] }) {
  return (
    <>
      {transfers.map((transfer) => {
        const percent = progressPercent(transfer.position, transfer.total_bytes);
        const upload = transfer.direction === "upload";
        return (
          <tr key={transfer.id}>
            <td className="cell-main t-main" title={transfer.path}>
              <span className="with-tile">
                <Tile tone={upload ? "teal" : "green"}>{upload ? <ArrowUp size={18} /> : <ArrowDown size={18} />}</Tile>
                <span className="t-text">
                  <span className="t-name">{transfer.file_name}</span>
                  <span className="t-meta">{transfer.username} · {DIRECTION_LABEL[transfer.direction]} · {PROTOCOL_LABEL[transfer.protocol] ?? transfer.protocol}</span>
                </span>
              </span>
            </td>
            <td className="t-hide">{transfer.username}</td>
            <td className="t-hide">{DIRECTION_LABEL[transfer.direction]}</td>
            <td className="cell-progress">
              <Progress percent={percent} label={t("Tiến độ {0}", transfer.file_name)} />
              <span className="num progress-text">
                {percent === null
                  ? t("{0} đã truyền", formatBytes(transfer.position))
                  : `${Math.floor(percent)}% · ${formatBytes(transfer.position)} / ${formatBytes(transfer.total_bytes ?? 0)}`}
              </span>
            </td>
            <td className="num right t-speed">{formatSpeed(transfer.speed_bps)}</td>
          </tr>
        );
      })}
    </>
  );
}

const FOLDER_TONES: Tone[] = ["blue", "teal", "amber", "coral"];
const VOLUME_TONES: Tone[] = ["green", "orange", "sky", "pink"];
const FOLDER_STATE = {
  ok: { label: t("Ghi được"), cls: "" },
  read_only: { label: t("Chỉ đọc"), cls: "state-warn" },
  not_found: { label: t("Không tồn tại"), cls: "state-bad" },
  access_denied: { label: t("Thiếu quyền"), cls: "state-bad" },
  not_a_directory: { label: t("Lỗi"), cls: "state-bad" },
  unavailable: { label: t("Lỗi"), cls: "state-bad" },
} as const;

const folderName = (path: string) => path.split("\\").filter(Boolean).pop() ?? path;
const volumeOf = (path: string) => (path.startsWith("\\\\") ? path.split("\\").slice(0, 4).join("\\") : path.slice(0, 2).toUpperCase());

function FolderCards({ folders, onNavigate }: { folders: FolderView[]; onNavigate: (page: Target) => void }) {
  const shown = folders.length > 4 ? folders.slice(0, 3) : folders;
  return (
    <div className="folder-grid">
      {shown.map((folder, index) => {
        const state = FOLDER_STATE[folder.status.state];
        return (
          <button key={folder.id} type="button" className={`folder-card tone-${FOLDER_TONES[index % FOLDER_TONES.length]}`} title={folder.path} onClick={() => onNavigate("folders")}>
            <FolderArt />
            <span className="folder-name">{folderName(folder.path)}</span>
            <span className="folder-meta">
              <span>{t("{0} tài khoản", folder.accounts.length)}</span>
              <b className={state.cls}>{state.label}</b>
            </span>
          </button>
        );
      })}
      {folders.length > 4 && (
        <button type="button" className="folder-card folder-add" onClick={() => onNavigate("folders")}>{t("+{0} thư mục khác", folders.length - 3)}</button>
      )}
      {folders.length < 4 && (
        <button type="button" className="folder-card folder-add" onClick={() => onNavigate("folders")}>
          <FolderPlus size={20} aria-hidden="true" />
          {t("Thêm thư mục")}
        </button>
      )}
    </div>
  );
}

function DiskCard({ folders }: { folders: FolderView[] }) {
  const volumes = new Map<string, { total: number; free: number; folders: number }>();
  for (const folder of folders) {
    const disk = folder.status.disk;
    if (!disk) continue;
    const key = volumeOf(folder.path);
    const known = volumes.get(key);
    volumes.set(key, { total: disk.total_bytes, free: disk.free_bytes, folders: (known?.folders ?? 0) + 1 });
  }
  const list = [...volumes.entries()];
  const total = list.reduce((sum, [, v]) => sum + v.total, 0);
  const free = list.reduce((sum, [, v]) => sum + v.free, 0);
  const [value, unit] = formatBytes(free).split(" ");
  return (
    <div className="card">
      <div className="card-head"><h2>{t("Dung lượng ổ đĩa")}</h2></div>
      {list.length === 0 ? (
        <Empty title={t("Chưa có số liệu")}>{t("Dung lượng ổ đĩa của các thư mục chia sẻ mà dịch vụ mở được sẽ hiện ở đây.")}</Empty>
      ) : (
        <>
          <Gauge fraction={total > 0 ? 1 - free / total : 0} label={t("Còn trống {0} trên {1}", formatBytes(free), formatBytes(total))}>
            <span>{t("Còn trống")}</span>
            <strong className="num">{value}<small>{unit}</small></strong>
          </Gauge>
          <div className="volumes">
            {list.map(([name, volume], index) => {
              const used = volume.total > 0 ? Math.round((1 - volume.free / volume.total) * 100) : 0;
              return (
                <div key={name} className={`volume tone-${VOLUME_TONES[index % VOLUME_TONES.length]}${used >= 90 ? " volume-full" : ""}`}>
                  <Tile tone={VOLUME_TONES[index % VOLUME_TONES.length]!} solid><HardDrive size={16} /></Tile>
                  <Progress percent={used} label={t("Ổ {0} đã dùng {1}%", name, used)} />
                  <span className="volume-name">{t("Ổ {0} · {1} thư mục", name, volume.folders)}</span>
                  <span className="volume-pct num">{t("{0}% đã dùng", used)}</span>
                </div>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}

/** Ba lượt truyền vừa kết thúc, cập nhật theo sự kiện của service. */
function RecentTransfers() {
  const [entries, setEntries] = useState<HistoryEntry[]>([]);
  const tick = useAppState((state) => state.historyTick);
  useEffect(() => {
    call({ type: "list_history", limit: 3 })
      .then((response) => response.type === "history" && setEntries(response.entries))
      .catch(() => undefined);
  }, []);
  useEffect(() => {
    if (tick.cleared) setEntries([]);
    else if (tick.entry) setEntries((current) => [tick.entry!, ...current.filter((item) => item.id !== tick.entry!.id)].slice(0, 3));
  }, [tick]);
  if (entries.length === 0) return null;
  const tones = { completed: "green", interrupted: "amber", failed: "coral", active: "teal" } as const;
  return (
    <div className="recent">
      <h2>{t("Vừa truyền xong")}</h2>
      {entries.map((entry) => (
        <div key={entry.id} className="recent-item" title={entry.renamed_to ?? entry.path}>
          <Tile tone={tones[entry.status]} solid>{entry.direction === "upload" ? <ArrowUp size={18} /> : <ArrowDown size={18} />}</Tile>
          <span className="t-text">
            <span className="t-name">{entry.file_name}</span>
            <span className="t-meta num">{entry.username} · {formatWhenShort(entry.finished_at_ms ?? entry.started_at_ms)}</span>
          </span>
          <span className="recent-size num">{formatBytes(entry.bytes)}</span>
        </div>
      ))}
    </div>
  );
}

export function Overview({ snapshot, onNavigate }: { snapshot: Snapshot; onNavigate: (page: Target) => void }) {
  const { status, live, caller } = snapshot;
  const listener = status.listener;
  const [busy, setBusy] = useState(false);
  const [confirmStop, setConfirmStop] = useState(false);
  const [showDetails, setShowDetails] = useState(false);
  const [wizard, setWizard] = useState(false);
  const running = listener.state === "running";
  const draining = listener.state === "draining";
  const port = listener.port ?? status.settings.port;
  const hosts = listener.connect_hosts;
  const primary = hosts.find((host) => host.primary) ?? hosts[0];
  const address = primary ? sftpAddress(primary.address, port) : null;
  const ftp = status.ftp;
  const ftpUrl = running && ftp.state === "running" && primary && ftp.port ? ftpAddress(primary.address, ftp.port) : null;
  const allInterfaces = listener.bound_address?.startsWith("0.0.0.0") ?? false;
  // Máy khác chỉ kết nối được khi Tường lửa Windows cho phép; FyleServer không tự mở cổng.
  const reachableFromLan = running && !/^(127\.|\[::1\])/.test(listener.bound_address ?? "");
  const [firewall, setFirewall] = useState<FirewallInfo | null>(null);
  useEffect(() => {
    if (!reachableFromLan) return;
    let cancelled = false;
    getBridge()
      .then((bridge) => bridge.firewallStatus())
      .then((result) => !cancelled && setFirewall(result))
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [reachableFromLan]);
  const planned = `${status.settings.listen_address}:${status.settings.port}`;
  const command = primary ? t("sftp -P {0} <tài-khoản>@{1}", port, primary.address) : "";

  const run = async (action: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await action();
    } catch (error) {
      toast("error", errorText(error));
    }
    setBusy(false);
  };
  const stop = (mode: StopMode) => {
    setConfirmStop(false);
    void run(() => call({ type: "stop_listener", mode }));
  };
  const requestStop = () => {
    if (live.transfers.length > 0) setConfirmStop(true);
    else stop("immediate");
  };

  const stateBadge = {
    running: <Badge tone="ok">{t("Đang chạy")}</Badge>,
    stopped: <Badge tone="muted">{t("Đang tắt")}</Badge>,
    starting: <Badge tone="info">{tc("máy chủ", "Đang bật")}</Badge>,
    draining: <Badge tone="warn">{t("Đang đợi các phiên hoàn tất")}</Badge>,
    failed: <Badge tone="bad">{t("Không bật được")}</Badge>,
  }[listener.state];
  const nextStep = snapshot.folders.length === 0 ? "folders" : snapshot.accounts.length === 0 ? "accounts" : null;

  return (
    <section className="dash">
      <div className="dash-main">
        <header className="page-head"><h1>{t("Máy chủ")}</h1></header>
        <div className="section-head">
          <h2>{tc("nhiều", "Thư mục chia sẻ")}</h2>
          <Button onClick={() => onNavigate("folders")}>{t("Quản lý")}</Button>
        </div>
        <FolderCards folders={snapshot.folders} onNavigate={onNavigate} />
        <div className="dash-row">
          <div className="card">
            <div className="card-head section-head">
              <h2>{t("Đang truyền")}</h2>
              <span className="muted num">{t("{0} tệp{1}", live.transfers.length, live.pending_uploads > 0 ? t(" · {0} tệp tải dở chờ tiếp tục", live.pending_uploads) : "")}</span>
            </div>
            <div className="table-wrap">
              <table className="table table-compact">
                <thead>
                  <tr><th>{t("Tên tệp")}</th><th>{tc("một", "Tài khoản")}</th><th>{t("Chiều")}</th><th>{t("Tiến độ")}</th><th>{t("Tốc độ")}</th></tr>
                </thead>
                <tbody><TransferRows transfers={live.transfers} /></tbody>
              </table>
              {live.transfers.length === 0 && (
                <Empty title={t("Chưa có tệp nào đang truyền")}>
                  {running ? t("Các tệp máy khách tải lên hoặc tải xuống sẽ hiện ở đây theo thời gian thực.") : t("Bật máy chủ để máy khác kết nối.")}
                </Empty>
              )}
            </div>
          </div>
          <DiskCard folders={snapshot.folders} />
        </div>
      </div>

      <aside className="aside" aria-label={t("Kết nối")}>
        <div className="connection">
          <div className="page-actions">
            <span className="connection-state">{stateBadge}</span>
            {running && <Button icon={<Square size={15} />} busy={busy} disabled={!caller.can_administer} onClick={requestStop}>{t("Dừng máy chủ")}</Button>}
            {draining && <Button variant="danger" busy={busy} disabled={!caller.can_administer} onClick={() => stop("immediate")}>{t("Dừng ngay")}</Button>}
            {!running && !draining && (
              <Button variant="primary" icon={<Play size={15} />} busy={busy || listener.state === "starting"} disabled={!caller.can_administer} onClick={() => run(() => call({ type: "start_listener" }))}>
                {t("Bật máy chủ")}
              </Button>
            )}
          </div>
          <div className={running ? "hero" : "hero hero-off"}><ServerArt /></div>
          {running && address ? (
            <div className="connection-address">
              <span className="label">{t("Địa chỉ SFTP")}</span>
              <span className="address-row">
                <code className="mono address" title={address}>{address}</code>
                <CopyButton text={address} what={t("địa chỉ kết nối")} />
              </span>
            </div>
          ) : (
            <div className="connection-address muted">
              {listener.state === "stopped" && (
                <>
                  {t("Máy chủ đang tắt. Khi bật sẽ lắng nghe tại")} <code className="mono">{planned}</code>
                  {status.settings.listen_address === "0.0.0.0" ? t(" (mọi giao diện mạng).") : "."}
                  <button type="button" className="link" onClick={() => onNavigate("settings")}>{t("Đổi địa chỉ hoặc cổng")}</button>
                </>
              )}
              {draining && t("Không nhận kết nối mới. Còn {0} tệp đang truyền trên {1} phiên.", listener.draining_transfers, listener.draining_sessions)}
              {listener.state === "starting" && t("Đang mở cổng lắng nghe…")}
            </div>
          )}
          {ftpUrl && (
            <div className="connection-address">
              <span className="label">{ftp.mode === "tls_required" ? t("Địa chỉ FTPS (bắt buộc TLS)") : t("Địa chỉ FTP và FTPS")}</span>
              <span className="address-row">
                <code className="mono address" title={ftpUrl}>{ftpUrl}</code>
                <CopyButton text={ftpUrl} what={t("địa chỉ FTP")} />
              </span>
            </div>
          )}
          {running && ftp.state === "failed" && ftp.error && (
            <Notice tone="bad" action={<Button onClick={() => onNavigate("settings")}>{t("Cài đặt")}</Button>}>{t("FTP chưa chạy. {0}", listenerErrorText(ftp.error))}</Notice>
          )}
          {listener.state === "failed" && listener.error && (
            <Notice tone="bad" action={<Button onClick={() => onNavigate("settings")}>{t("Cài đặt")}</Button>}>{listenerErrorText(listener.error)}</Notice>
          )}
          {running && snapshot.accounts.every((account) => !account.enabled) && (
            <Notice tone="info" action={<Button onClick={() => onNavigate("accounts")}>{t("Tài khoản")}</Button>}>{t("Chưa có tài khoản nào đang bật nên chưa ai đăng nhập được.")}</Notice>
          )}
          {snapshot.live.blocked.length > 0 && (
            <Notice tone="warn" action={<Button onClick={() => onNavigate("settings")}>{t("Cài đặt")}</Button>}>{t("{0} địa chỉ đang bị khóa tạm do đăng nhập sai nhiều lần.", snapshot.live.blocked.length)}</Notice>
          )}
          {reachableFromLan && firewall && firewall.blocked_networks.length > 0 && (
            <Notice tone="warn" action={<Button onClick={() => onNavigate("settings")}>{t("Cài đặt")}</Button>}>{t("Windows đang xếp mạng “{0}” là mạng Công cộng nên Tường lửa Windows chặn máy khác kết nối tới FyleServer.", firewall.blocked_networks.join(", "))}</Notice>
          )}
          {reachableFromLan && firewall && !firewall.rule_present && (
            <Notice tone="warn" action={<Button onClick={() => onNavigate("settings")}>{t("Cài đặt")}</Button>}>{t("Tường lửa Windows chưa có quy tắc cho FyleServer nên máy khác trong mạng LAN có thể không kết nối được.")}</Notice>
          )}
          {running && (
            <p className="connection-note">
              {allInterfaces ? t("Đang lắng nghe trên mọi giao diện mạng, cổng {0}.", port) : t("Đang lắng nghe tại {0}.", listener.bound_address)}
            </p>
          )}
          <button type="button" className="disclosure" aria-expanded={showDetails} onClick={() => setShowDetails((value) => !value)}>
            {showDetails ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
            {t("Chi tiết kết nối và fingerprint")}
          </button>
          {showDetails && (
            <dl className="details">
              <dt>SSH host key fingerprint ({status.host_key.algorithm})</dt>
              <dd>
                <code className="mono">{status.host_key.fingerprint_sha256}</code>
                <CopyButton text={status.host_key.fingerprint_sha256} what="fingerprint" />
              </dd>
              {ftp.state !== "disabled" && (
                <>
                  {ftp.implicit_port && (
                    <>
                      <dt>{t("Cổng FTPS ngầm định")}</dt>
                      <dd className="mono">{ftp.implicit_port}</dd>
                    </>
                  )}
                  <dt>{t("Fingerprint chứng chỉ FTPS (SHA-256)")}</dt>
                  <dd>
                    <code className="mono">{ftp.certificate.fingerprint_sha256}</code>
                    <CopyButton text={ftp.certificate.fingerprint_sha256} what={t("fingerprint chứng chỉ")} />
                  </dd>
                </>
              )}
              {running && hosts.length > 1 && (
                <>
                  <dt>{t("Địa chỉ khác của máy này")}</dt>
                  <dd className="host-list">
                    {hosts.filter((host) => host !== primary).map((host) => (
                      <span key={host.address}>
                        <code className="mono">{sftpAddress(host.address, port)}</code>
                        <span className="muted"> {host.interface}</span>
                      </span>
                    ))}
                  </dd>
                </>
              )}
              <dt>{t("Phiên đang kết nối")}</dt>
              <dd className="num">{live.sessions.length}{running && listener.since_ms ? t(" · chạy từ {0}", formatWhen(listener.since_ms)) : ""}</dd>
            </dl>
          )}
        </div>

        <RecentTransfers />

        <div className="promo">
          {running && primary ? (
            <>
              <h2>{t("Kết nối từ máy khác")}</h2>
              <p>{t("Dùng FileZilla, WinSCP hoặc OpenSSH với tài khoản FyleServer{0}.", ftpUrl ? t(", qua SFTP hoặc FTP") : "")}</p>
              <code>{command}</code>
              <button type="button" className="btn btn-pill" onClick={() => void copyText(command, t("lệnh kết nối"))}>{t("Sao chép lệnh")}</button>
            </>
          ) : (
            <>
              <h2>{t("Bắt đầu chia sẻ")}</h2>
              <ol className="steps">
                <li className={snapshot.folders.length > 0 ? "step-done" : undefined}><span className="step-dot">{snapshot.folders.length > 0 ? "✓" : "1"}</span>{t("Thêm thư mục chia sẻ")}</li>
                <li className={snapshot.accounts.length > 0 ? "step-done" : undefined}><span className="step-dot">{snapshot.accounts.length > 0 ? "✓" : "2"}</span>{t("Tạo tài khoản")}</li>
                <li><span className="step-dot">3</span>{t("Bật máy chủ")}</li>
              </ol>
              {snapshot.accounts.length === 0 && caller.can_administer ? (
                <button type="button" className="btn btn-pill" onClick={() => setWizard(true)}>{t("Thiết lập nhanh")}</button>
              ) : nextStep && (
                <button type="button" className="btn btn-pill" onClick={() => onNavigate(nextStep)}>{nextStep === "folders" ? t("Chọn thư mục") : t("Tạo tài khoản")}</button>
              )}
            </>
          )}
        </div>
      </aside>

      {wizard && <SetupWizard snapshot={snapshot} onClose={() => setWizard(false)} />}
      {confirmStop && (
        <Dialog
          title={t("Dừng máy chủ")}
          onClose={() => setConfirmStop(false)}
          footer={
            <>
              <Button onClick={() => setConfirmStop(false)}>{t("Hủy")}</Button>
              <Button variant="danger" onClick={() => stop("immediate")}>{t("Dừng ngay")}</Button>
              <Button variant="primary" onClick={() => stop("graceful")}>{t("Đợi hoàn tất")}</Button>
            </>
          }
        >
          <p>
            {t("Đang có")} <strong>{t("{0} tệp", live.transfers.length)}</strong> {t("được truyền trên")} <strong>{t("{0} phiên", new Set(live.transfers.map((t) => t.session_id)).size)}</strong>{t(". Máy chủ sẽ ngừng nhận kết nối mới ngay.")}
          </p>
          <ul className="plain-list">
            <li><strong>{t("Đợi hoàn tất:")}</strong> {t("các tệp đang truyền chạy tiếp tới khi xong, sau đó phiên bị ngắt. Không mở thêm tệp mới.")}</li>
            <li><strong>{t("Dừng ngay:")}</strong> {t("ngắt mọi phiên. Tệp đang tải lên được giữ ở dạng dở để máy khách tiếp tục sau; tệp đang tải xuống bị ghi là Bị ngắt.")}</li>
          </ul>
        </Dialog>
      )}
    </section>
  );
}
