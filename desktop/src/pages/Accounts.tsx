import { FileKey2, FolderSearch, KeyRound, Pencil, Plus, QrCode, Trash2, User } from "lucide-react";
import { Tile } from "../components/art";
import { useEffect, useState } from "react";
import { Badge, Button, Dialog, Empty, Field, IconButton, PathText } from "../components/ui";
import { getBridge } from "../lib/bridge";
import { formatBytes, formatDateLong, formatSpeed, formatWhen } from "../lib/format";
import { ACCESS_LABEL, errorText } from "../lib/messages";
import { call, toast } from "../lib/store";
import type { Access, AccountLimits, AccountView, IpcError, MountSpec, Snapshot } from "../lib/types";
import { AccountKeysDialog } from "./AccountKeys";
import { GuestDialog } from "./GuestAccount";
import { t, tc } from "../lib/i18n";

type Editor =
  | { kind: "create" }
  | { kind: "edit"; account: AccountView }
  | { kind: "password"; account: AccountView }
  | { kind: "toggle"; account: AccountView }
  | { kind: "delete"; account: AccountView };

export function FolderInput({ id, label, value, onChange }: { id?: string; label?: string; value: string; onChange: (value: string) => void }) {
  return (
    <div className="input-row">
      <input id={id} aria-label={label} className="input mono" value={value} placeholder={t("D:\\Chia sẻ")} spellCheck={false} onChange={(event) => onChange(event.target.value)} />
      <Button
        icon={<FolderSearch size={15} />}
        onClick={async () => {
          const picked = await (await getBridge()).pickFolder().catch(() => null);
          if (picked) onChange(picked);
        }}
      >
        {t("Chọn…")}
      </Button>
    </div>
  );
}

export function AccessChoice({ value, onChange }: { value: Access; onChange: (value: Access) => void }) {
  return (
    <div className="segmented" role="radiogroup" aria-label={t("Quyền")}>
      {(["read_only", "read_write"] as const).map((option) => (
        <button key={option} type="button" role="radio" aria-checked={value === option} className={value === option ? "segment segment-on" : "segment"} onClick={() => onChange(option)}>
          {ACCESS_LABEL[option]}
        </button>
      ))}
    </div>
  );
}

const KB = 1024;
const MB = 1024 * 1024;
const GB = 1024 * MB;
const LIMIT_FIELDS = ["expires_at_ms", "allowed_ips", "max_upload_bps", "max_download_bps", "quota_bytes"] as const;

/** Giá trị cho ô `datetime-local`, theo giờ của máy. */
function toLocalInput(ms: number | null): string {
  if (!ms) return "";
  const date = new Date(ms);
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}T${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

const positive = (text: string, unit: number): number | null => (Number(text) > 0 ? Math.round(Number(text) * unit) : null);
const expired = (account: AccountView) => account.limits.expires_at_ms !== null && account.limits.expires_at_ms <= Date.now();

/** Tóm tắt các giới hạn đang áp dụng cho một tài khoản, để hiện trong bảng. */
function limitsSummary(account: AccountView): string[] {
  const { limits } = account;
  const parts: string[] = account.guest ? [t("Tài khoản khách")] : [];
  if (limits.quota_bytes !== null) {
    parts.push(account.quota_used_bytes !== null ? t("Đã dùng {0} / {1}", formatBytes(account.quota_used_bytes), formatBytes(limits.quota_bytes)) : t("Hạn mức {0}", formatBytes(limits.quota_bytes)));
  }
  if (limits.max_upload_bps !== null) parts.push(t("Tải lên ≤ {0}", formatSpeed(limits.max_upload_bps)));
  if (limits.max_download_bps !== null) parts.push(t("Tải xuống ≤ {0}", formatSpeed(limits.max_download_bps)));
  if (limits.allowed_ips) parts.push(t("{0} địa chỉ được phép", limits.allowed_ips.split(",").length));
  if (limits.expires_at_ms !== null && !expired(account)) parts.push(t("Hết hạn {0}", formatWhen(limits.expires_at_ms)));
  return parts;
}

/** Bố cục thư mục mà máy khách thấy: tên và nơi đặt của từng thư mục bổ sung, không kể quyền. */
const mountLayout = (mounts: MountSpec[]) =>
  mounts
    .map((mount) => `${mount.name.trim().toLowerCase()}\n${mount.folder_path.trim().toLowerCase()}`)
    .sort()
    .join("\n");

function sessionsOf(snapshot: Snapshot, account: AccountView) {
  const sessions = snapshot.live.sessions.filter((session) => session.account_id === account.id);
  const transfers = snapshot.live.transfers.filter((transfer) => transfer.account_id === account.id);
  return { sessions: sessions.length, transfers: transfers.length, uploads: transfers.filter((t) => t.direction === "upload").length };
}

function AccountDialog({ editor, snapshot, onClose }: { editor: Editor; snapshot: Snapshot; onClose: () => void }) {
  const account = editor.kind === "create" ? null : editor.account;
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [folder, setFolder] = useState(account?.folder_path ?? "");
  const [access, setAccess] = useState<Access>(account?.access ?? "read_only");
  const [disconnect, setDisconnect] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const live = account ? sessionsOf(snapshot, account) : { sessions: 0, transfers: 0, uploads: 0 };
  const fieldError = (field: string) => (error?.field === field ? errorText(error) : null);

  // Giới hạn của tài khoản, ở dạng người dùng nhập: KB/giây, MB hoặc GB, giờ của máy.
  const saved = account?.limits;
  const [expires, setExpires] = useState(toLocalInput(saved?.expires_at_ms ?? null));
  const [allowedIps, setAllowedIps] = useState(saved?.allowed_ips ?? "");
  const [maxUpload, setMaxUpload] = useState(saved?.max_upload_bps ? String(saved.max_upload_bps / KB) : "");
  const [maxDownload, setMaxDownload] = useState(saved?.max_download_bps ? String(saved.max_download_bps / KB) : "");
  const quotaInGb = !!saved?.quota_bytes && saved.quota_bytes % GB === 0;
  const [quotaUnit, setQuotaUnit] = useState(quotaInGb ? GB : MB);
  const [quota, setQuota] = useState(saved?.quota_bytes ? String(saved.quota_bytes / (quotaInGb ? GB : MB)) : "");
  const [limitsOpen, setLimitsOpen] = useState(!!account && limitsSummary(account).length + (expired(account) ? 1 : 0) > 0);
  const limits: AccountLimits = {
    // Ô ngày giờ chỉ chính xác tới phút: nếu người dùng không đổi thì giữ nguyên giá trị đã lưu.
    expires_at_ms: expires === toLocalInput(saved?.expires_at_ms ?? null) ? (saved?.expires_at_ms ?? null) : expires ? new Date(expires).getTime() : null,
    allowed_ips: allowedIps.trim(),
    max_upload_bps: positive(maxUpload, KB),
    max_download_bps: positive(maxDownload, KB),
    quota_bytes: positive(quota, quotaUnit),
  };
  const limitsChanged = !!saved && LIMIT_FIELDS.some((field) => limits[field] !== saved[field]);

  // Thư mục bổ sung: mỗi thư mục hiện ra cho máy khách tại /Tên, với quyền riêng.
  const savedMounts = account?.mounts ?? [];
  const [mounts, setMounts] = useState<MountSpec[]>(savedMounts.map(({ name, folder_path, access }) => ({ name, folder_path, access })));
  const [mountsOpen, setMountsOpen] = useState(savedMounts.length > 0);
  const setMount = (index: number, change: Partial<MountSpec>) => setMounts((list) => list.map((mount, at) => (at === index ? { ...mount, ...change } : mount)));
  const mountsLayoutChanged = mountLayout(mounts) !== mountLayout(savedMounts);
  const mountsChanged = mountsLayoutChanged || mounts.length !== savedMounts.length || mounts.some((mount) => savedMounts.find((item) => item.name === mount.name.trim())?.access !== mount.access);
  const mountError = (index: number) => (error?.field?.startsWith(`mounts.${index}.`) ? errorText(error) : null);

  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      if (editor.kind === "create") {
        await call({ type: "create_account", username, password, folder_path: folder, access });
        toast("success", t("Đã tạo tài khoản {0}", username));
      } else if (editor.kind === "edit") {
        const folderChanged = folder.trim() !== editor.account.folder_path;
        const response = await call({ type: "update_account", id: editor.account.id, access, ...(folderChanged ? { folder_path: folder } : {}), ...(limitsChanged ? { limits } : {}), ...(mountsChanged ? { mounts } : {}) });
        const cut = response.type === "account" ? response.disconnected_sessions : 0;
        toast("success", cut > 0 ? t("Đã lưu. {0} phiên bị ngắt để áp dụng thay đổi.", cut) : t("Đã lưu thay đổi"));
      } else if (editor.kind === "password") {
        const response = await call({ type: "reset_password", id: editor.account.id, password, disconnect_sessions: disconnect });
        const cut = response.type === "account" ? response.disconnected_sessions : 0;
        toast("success", cut > 0 ? t("Đã đặt lại mật khẩu và ngắt {0} phiên", cut) : t("Đã đặt lại mật khẩu"));
      } else if (editor.kind === "toggle") {
        const response = await call({ type: "update_account", id: editor.account.id, enabled: !editor.account.enabled });
        const cut = response.type === "account" ? response.disconnected_sessions : 0;
        toast("success", editor.account.enabled ? t("Đã vô hiệu hóa {0}{1}", editor.account.username, cut > 0 ? t(", ngắt {0} phiên", cut) : "") : t("Đã bật {0}", editor.account.username));
      } else {
        await call({ type: "delete_account", id: editor.account.id });
        toast("success", t("Đã xóa tài khoản {0}", editor.account.username));
      }
      onClose();
    } catch (failure) {
      const ipc = failure as IpcError;
      setError(ipc);
      // Lỗi nằm ở một ô trong phần đang thu gọn: mở ra để người dùng thấy.
      if (ipc.code === "limits_invalid") setLimitsOpen(true);
      if (ipc.field?.startsWith("mounts")) setMountsOpen(true);
    }
    setBusy(false);
  };

  const titles = { create: t("Thêm tài khoản"), edit: t("Chỉnh tài khoản {0}", account?.username), password: t("Đặt lại mật khẩu {0}", account?.username), toggle: account?.enabled ? t("Vô hiệu hóa {0}", account?.username) : t("Bật {0}", account?.username), delete: t("Xóa tài khoản {0}", account?.username) };
  const confirmLabel = { create: t("Tạo tài khoản"), edit: t("Lưu thay đổi"), password: t("Đặt lại mật khẩu"), toggle: account?.enabled ? t("Vô hiệu hóa") : t("Bật tài khoản"), delete: t("Xóa tài khoản") }[editor.kind];
  const danger = editor.kind === "delete" || (editor.kind === "toggle" && account?.enabled);
  const folderChanged = editor.kind === "edit" && (folder.trim() !== editor.account.folder_path || mountsLayoutChanged);
  const downgrade = editor.kind === "edit" && editor.account.access === "read_write" && access === "read_only";

  return (
    <Dialog
      title={titles[editor.kind]}
      width={editor.kind === "edit" ? 520 : undefined}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t("Hủy")}</Button>
          <Button variant={danger ? "danger" : "primary"} busy={busy} onClick={submit}>{confirmLabel}</Button>
        </>
      }
    >
      {editor.kind === "create" && (
        <Field label={t("Tên đăng nhập")} error={fieldError("username")} hint={t("Chữ không dấu, số, dấu chấm, gạch dưới hoặc gạch ngang.")}>
          {(id) => <input id={id} className="input" value={username} autoFocus spellCheck={false} autoComplete="off" onChange={(event) => setUsername(event.target.value)} />}
        </Field>
      )}
      {(editor.kind === "create" || editor.kind === "password") && (
        <Field label={editor.kind === "create" ? t("Mật khẩu") : t("Mật khẩu mới")} error={fieldError("password")} hint={t("Ít nhất 8 ký tự. Mật khẩu được lưu dưới dạng băm Argon2id.")}>
          {(id) => <input id={id} className="input" type="password" value={password} autoFocus={editor.kind === "password"} autoComplete="new-password" onChange={(event) => setPassword(event.target.value)} />}
        </Field>
      )}
      {(editor.kind === "create" || editor.kind === "edit") && (
        <>
          <Field label={tc("một", "Thư mục")} error={fieldError("folder_path")} hint={t("Tài khoản nhìn thấy thư mục này dưới dạng / và không ra ngoài được.")}>
            {(id) => <FolderInput id={id} value={folder} onChange={setFolder} />}
          </Field>
          <Field label={t("Quyền")}>{() => <AccessChoice value={access} onChange={setAccess} />}</Field>
        </>
      )}
      {editor.kind === "edit" && (
        <details className="limits mounts" open={mountsOpen} onToggle={(event) => setMountsOpen(event.currentTarget.open)}>
          <summary>{t("Thư mục bổ sung{0}", mounts.length > 0 ? ` (${mounts.length})` : "")}</summary>
          <p className="field-hint">{t("Ngoài thư mục chính, tài khoản thấy mỗi thư mục dưới đây như một thư mục con của /, với quyền riêng. Thư mục thật trùng tên trong thư mục chính bị che đi.")}</p>
          <div className="mount-list">
            {mounts.map((mount, index) => (
              <div className="mount-item" key={index}>
                <div className="mount-row">
                  <input className="input" aria-label={t("Tên thư mục bổ sung {0}", index + 1)} placeholder={t("Tên máy khách thấy, ví dụ Dùng chung")} value={mount.name} spellCheck={false} onChange={(event) => setMount(index, { name: event.target.value })} />
                  <select className="input select" aria-label={t("Quyền của thư mục bổ sung {0}", index + 1)} value={mount.access} onChange={(event) => setMount(index, { access: event.target.value as Access })}>
                    <option value="read_only">{ACCESS_LABEL.read_only}</option>
                    <option value="read_write">{ACCESS_LABEL.read_write}</option>
                  </select>
                  <IconButton label={t("Gỡ thư mục bổ sung {0}", index + 1)} onClick={() => setMounts((list) => list.filter((_, at) => at !== index))}><Trash2 size={16} /></IconButton>
                </div>
                <FolderInput label={t("Đường dẫn của thư mục bổ sung {0}", index + 1)} value={mount.folder_path} onChange={(value) => setMount(index, { folder_path: value })} />
                {mountError(index) && <p className="field-error" role="alert">{mountError(index)}</p>}
              </div>
            ))}
          </div>
          {error?.field === "mounts" && <p className="field-error" role="alert">{errorText(error)}</p>}
          <Button icon={<Plus size={15} />} disabled={mounts.length >= 20} onClick={() => setMounts((list) => [...list, { name: "", folder_path: "", access: "read_only" }])}>{t("Thêm thư mục")}</Button>
        </details>
      )}
      {editor.kind === "edit" && (
        <details className="limits" open={limitsOpen} onToggle={(event) => setLimitsOpen(event.currentTarget.open)}>
          <summary>{t("Giới hạn")}</summary>
          <Field label={t("Hết hạn lúc")} error={fieldError("expires_at_ms")} hint={t("Tới thời điểm này tài khoản không đăng nhập được nữa và các phiên đang mở bị ngắt. Để trống nếu không hết hạn.")}>
            {(id) => (
              <>
                <div className="input-row">
                  <input id={id} className="input" type="datetime-local" value={expires} onChange={(event) => setExpires(event.target.value)} />
                  {expires && <Button onClick={() => setExpires("")}>{t("Bỏ hạn")}</Button>}
                </div>
                {/* Ô ngày giờ viết theo ngôn ngữ của Windows (có thể là tháng trước ngày): nhắc lại bằng chữ. */}
                {!Number.isNaN(Date.parse(expires)) && <span className="field-hint expiry-echo">{t("Hết hạn: {0}", formatDateLong(Date.parse(expires)))}</span>}
              </>
            )}
          </Field>
          <Field label={t("Địa chỉ được phép")} error={fieldError("allowed_ips")} hint={t("Chỉ các địa chỉ này đăng nhập được, ví dụ 192.168.1.0/24, 10.0.0.5. Để trống để cho phép mọi địa chỉ.")}>
            {(id) => <input id={id} className="input mono" value={allowedIps} placeholder={t("Mọi địa chỉ")} spellCheck={false} onChange={(event) => setAllowedIps(event.target.value)} />}
          </Field>
          <div className="field-pair">
            <Field label={t("Tải lên tối đa (KB/giây)")} error={fieldError("max_upload_bps")}>
              {(id) => <input id={id} className="input mono" type="number" min={1} value={maxUpload} placeholder={t("Không giới hạn")} onChange={(event) => setMaxUpload(event.target.value)} />}
            </Field>
            <Field label={t("Tải xuống tối đa (KB/giây)")} error={fieldError("max_download_bps")}>
              {(id) => <input id={id} className="input mono" type="number" min={1} value={maxDownload} placeholder={t("Không giới hạn")} onChange={(event) => setMaxDownload(event.target.value)} />}
            </Field>
          </div>
          <p className="field-hint">{t("Tốc độ tính gộp trên mọi phiên của tài khoản, áp dụng ngay cho phiên đang mở.")}</p>
          <Field
            label={t("Hạn mức dung lượng")}
            error={fieldError("quota_bytes")}
            hint={t("Dung lượng tối đa của mọi thư mục của tài khoản cộng lại, tính cả tệp đang tải lên. Khi chạm hạn mức, tải lên bị từ chối; đọc và xóa vẫn được.{0}", account?.quota_used_bytes != null ? t(" Đang dùng {0}.", formatBytes(account.quota_used_bytes)) : "")}
          >
            {(id) => (
              <div className="input-row">
                <input id={id} className="input mono" type="number" min={1} value={quota} placeholder={t("Không giới hạn")} onChange={(event) => setQuota(event.target.value)} />
                <select className="input select unit" aria-label={t("Đơn vị hạn mức")} value={quotaUnit} onChange={(event) => setQuotaUnit(Number(event.target.value))}>
                  <option value={MB}>MB</option>
                  <option value={GB}>GB</option>
                </select>
              </div>
            )}
          </Field>
        </details>
      )}
      {editor.kind === "password" && (
        <label className="check">
          <input type="checkbox" checked={disconnect} onChange={(event) => setDisconnect(event.target.checked)} />
          {t("Ngắt {0} phiên đang mở của tài khoản này", live.sessions)}
        </label>
      )}
      {editor.kind === "password" && !disconnect && live.sessions > 0 && <p className="impact">{t("Các phiên đang mở tiếp tục chạy; mật khẩu mới áp dụng từ lần đăng nhập sau.")}</p>}
      {editor.kind === "edit" && folderChanged && live.sessions > 0 && <p className="impact">{t("{0} phiên đang mở sẽ bị ngắt ngay để áp dụng thư mục mới{1}.", live.sessions, live.transfers > 0 ? t(", {0} tệp đang truyền bị dừng", live.transfers) : "")}</p>}
      {editor.kind === "edit" && downgrade && !folderChanged && live.sessions > 0 && <p className="impact">{t("Quyền Chỉ đọc áp dụng ngay cho {0} phiên đang mở{1}.", live.sessions, live.uploads > 0 ? t(": {0} tệp đang tải lên sẽ dừng và không được công bố", live.uploads) : "")}</p>}
      {editor.kind === "toggle" && account?.enabled && <p>{t("{0} Thư mục và tệp không bị thay đổi.", live.sessions > 0 ? t("{0} phiên đang mở sẽ bị ngắt ngay{1}.", live.sessions, live.transfers > 0 ? t(", {0} tệp đang truyền bị dừng", live.transfers) : "") : t("Tài khoản sẽ không đăng nhập được cho tới khi bật lại."))}</p>}
      {editor.kind === "toggle" && !account?.enabled && <p>{t("Tài khoản sẽ đăng nhập lại được bằng mật khẩu hiện tại.")}</p>}
      {editor.kind === "delete" && <p>{t("{0}Tài khoản và các tệp tải lên còn dở của nó bị xóa. Thư mục và tệp đã có không bị thay đổi.", live.sessions > 0 ? t("{0} phiên đang mở sẽ bị ngắt ngay. ", live.sessions) : "")}</p>}
      {error && !error.field && <p className="field-error" role="alert">{errorText(error)}</p>}
    </Dialog>
  );
}

export function Accounts({ snapshot }: { snapshot: Snapshot }) {
  const [editor, setEditor] = useState<Editor | null>(null);
  // Hộp thoại khóa SSH đọc tài khoản từ ảnh chụp mới nhất để danh sách khóa cập nhật ngay.
  const [keysOf, setKeysOf] = useState<number | null>(null);
  const [guestOpen, setGuestOpen] = useState(false);
  const keysAccount = snapshot.accounts.find((account) => account.id === keysOf);
  // Vẽ lại đúng lúc tài khoản kế tiếp tới hạn dùng, để nhãn "Đã hết hạn" hiện ra mà không
  // cần sự kiện nào từ service.
  const [, setTick] = useState(0);
  useEffect(() => {
    const now = Date.now();
    const upcoming = snapshot.accounts.map((account) => account.limits.expires_at_ms ?? 0).filter((at) => at > now);
    if (upcoming.length === 0) return;
    const timer = window.setTimeout(() => setTick((value) => value + 1), Math.min(Math.min(...upcoming) - now + 50, 2_000_000_000));
    return () => window.clearTimeout(timer);
  });
  const canEdit = snapshot.caller.can_administer;
  const toggle = async (account: AccountView) => {
    if (account.enabled && sessionsOf(snapshot, account).sessions > 0) {
      setEditor({ kind: "toggle", account });
      return;
    }
    try {
      await call({ type: "update_account", id: account.id, enabled: !account.enabled });
      toast("success", account.enabled ? t("Đã vô hiệu hóa {0}", account.username) : t("Đã bật {0}", account.username));
    } catch (error) {
      toast("error", errorText(error));
    }
  };
  return (
    <section className="page">
      <header className="page-head">
        <h1>{t("Tài khoản")}</h1>
        <div className="page-actions">
          <Button icon={<QrCode size={15} />} disabled={!canEdit} onClick={() => setGuestOpen(true)}>{t("Tài khoản khách")}</Button>
          <Button variant="primary" icon={<Plus size={15} />} disabled={!canEdit} onClick={() => setEditor({ kind: "create" })}>{t("Thêm tài khoản")}</Button>
        </div>
      </header>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th className="w-user">{t("Tên đăng nhập")}</th>
              <th>{tc("một", "Thư mục")}</th>
              <th className="w-access">{t("Quyền")}</th>
              <th className="w-state">{t("Trạng thái")}</th>
              <th className="w-time col-wide">{t("Đăng nhập gần nhất")}</th>
              <th className="w-actions right">{t("Thao tác")}</th>
            </tr>
          </thead>
          <tbody>
            {snapshot.accounts.map((account) => {
              const live = sessionsOf(snapshot, account);
              return (
                <tr key={account.id}>
                  <td className="cell-main"><span className="with-tile"><Tile tone={account.enabled ? (account.access === "read_write" ? "teal" : "blue") : "muted"}><User size={18} /></Tile><span>{account.username}</span></span></td>
                  <td>
                    <PathText path={account.folder_path} />
                    {account.mounts.length > 0 && <span className="account-mounts">{t("+{0} thư mục: {1}", account.mounts.length, account.mounts.map((mount) => mount.name).join(", "))}</span>}
                    {limitsSummary(account).length > 0 && <span className="account-limits">{limitsSummary(account).join(" · ")}</span>}
                  </td>
                  <td>{ACCESS_LABEL[account.access]}</td>
                  <td>
                    {!account.enabled ? <Badge tone="bad">{t("Vô hiệu hóa")}</Badge> : expired(account) ? <Badge tone="warn">{t("Đã hết hạn")}</Badge> : <Badge tone={live.sessions > 0 ? "ok" : "muted"}>{live.sessions > 0 ? t("{0} phiên đang mở", live.sessions) : t("Đang bật")}</Badge>}
                  </td>
                  <td className="num col-wide">{formatWhen(account.last_login_at_ms)}</td>
                  <td className="right actions">
                    <label className="switch" title={account.enabled ? t("Vô hiệu hóa tài khoản") : t("Bật tài khoản")}>
                      <input type="checkbox" role="switch" aria-label={t("Bật hoặc tắt tài khoản {0}", account.username)} checked={account.enabled} disabled={!canEdit} onChange={() => void toggle(account)} />
                      <span aria-hidden="true" />
                    </label>
                    <IconButton label={t("Chỉnh quyền và thư mục của {0}", account.username)} disabled={!canEdit} onClick={() => setEditor({ kind: "edit", account })}><Pencil size={16} /></IconButton>
                    <IconButton label={t("Khóa SSH của {0}", account.username)} disabled={!canEdit} onClick={() => setKeysOf(account.id)}><FileKey2 size={16} /></IconButton>
                    <IconButton label={t("Đặt lại mật khẩu {0}", account.username)} disabled={!canEdit} onClick={() => setEditor({ kind: "password", account })}><KeyRound size={16} /></IconButton>
                    <IconButton label={t("Xóa tài khoản {0}", account.username)} disabled={!canEdit} onClick={() => setEditor({ kind: "delete", account })}><Trash2 size={16} /></IconButton>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {snapshot.accounts.length === 0 && <Empty title={t("Chưa có tài khoản nào")}>{t("Thêm tài khoản để máy khách đăng nhập SFTP. Tài khoản FyleServer độc lập với tài khoản Windows.")}</Empty>}
      </div>
      {editor && <AccountDialog editor={editor} snapshot={snapshot} onClose={() => setEditor(null)} />}
      {guestOpen && <GuestDialog snapshot={snapshot} onClose={() => setGuestOpen(false)} />}
      {keysAccount && <AccountKeysDialog account={keysAccount} snapshot={snapshot} onClose={() => setKeysOf(null)} />}
    </section>
  );
}
