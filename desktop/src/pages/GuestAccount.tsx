import qrcode from "qrcode-generator";
import { useMemo, useState } from "react";
import { Button, CopyButton, Dialog, Field, Notice } from "../components/ui";
import { formatDateTime } from "../lib/format";
import { ACCESS_LABEL, errorText } from "../lib/messages";
import { call } from "../lib/store";
import type { Access, AccountView, IpcError, Snapshot } from "../lib/types";
import { AccessChoice, FolderInput } from "./Accounts";
import { t, tc } from "../lib/i18n";

const HOUR = 3600;
const DURATIONS: [number, string][] = [
  [HOUR, t("1 giờ")],
  [4 * HOUR, t("4 giờ")],
  [24 * HOUR, t("1 ngày")],
  [7 * 24 * HOUR, t("7 ngày")],
  [30 * 24 * HOUR, t("30 ngày")],
];

/** Mã QR dạng SVG. Văn bản được mã hóa nằm trong `data-text` để kiểm thử đối chiếu. */
function QrCode({ text }: { text: string }) {
  const { path, size } = useMemo(() => {
    const qr = qrcode(0, "M");
    qr.addData(text);
    qr.make();
    const count = qr.getModuleCount();
    let d = "";
    for (let row = 0; row < count; row++) {
      for (let col = 0; col < count; col++) if (qr.isDark(row, col)) d += `M${col} ${row}h1v1h-1z`;
    }
    return { path: d, size: count };
  }, [text]);
  // Viền trắng 4 ô quanh mã để máy quét nhận được.
  return (
    <svg className="qr" viewBox={`-4 -4 ${size + 8} ${size + 8}`} role="img" aria-label={t("Mã QR chứa địa chỉ kết nối, tên đăng nhập và mật khẩu")} data-text={text}>
      <rect x={-4} y={-4} width={size + 8} height={size + 8} fill="#fff" />
      <path d={path} fill="#101828" />
    </svg>
  );
}

const bracket = (host: string) => (host.includes(":") ? `[${host}]` : host);

/** Tạo tài khoản khách rồi hiện thông tin đăng nhập kèm mã QR. Mật khẩu chỉ hiện ở đây một lần. */
export function GuestDialog({ snapshot, onClose }: { snapshot: Snapshot; onClose: () => void }) {
  const [folder, setFolder] = useState(snapshot.folders[0]?.path ?? "");
  const [access, setAccess] = useState<Access>("read_only");
  const [duration, setDuration] = useState(24 * HOUR);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const [created, setCreated] = useState<{ account: AccountView; password: string } | null>(null);
  const [useFtp, setUseFtp] = useState(false);

  const { listener, ftp, settings } = snapshot.status;
  const host = (listener.connect_hosts.find((item) => item.primary) ?? listener.connect_hosts[0])?.address ?? (settings.listen_address !== "0.0.0.0" ? settings.listen_address : null);
  const ftpAvailable = ftp.state === "running" || (ftp.state === "stopped" && settings.ftp_mode !== "off");
  const ftpScheme = settings.ftp_mode === "tls_required" ? "ftpes" : "ftp";

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const response = await call({ type: "create_guest_account", folder_path: folder, access, expires_in_secs: duration });
      if (response.type === "guest_account") setCreated({ account: response.account, password: response.password });
    } catch (failure) {
      setError(failure as IpcError);
    }
    setBusy(false);
  };

  if (!created) {
    return (
      <Dialog
        title={t("Tài khoản khách")}
        onClose={onClose}
        footer={
          <>
            <Button onClick={onClose}>{t("Hủy")}</Button>
            <Button variant="primary" busy={busy} onClick={create}>{t("Tạo tài khoản khách")}</Button>
          </>
        }
      >
        <p className="field-hint">{t("Tạo nhanh một tài khoản tạm với tên đăng nhập và mật khẩu ngẫu nhiên. Tài khoản tự hết hạn, rồi tự bị xóa sau đó một ngày.")}</p>
        <Field label={tc("một", "Thư mục")} error={error?.field === "folder_path" ? errorText(error) : null} hint={t("Khách nhìn thấy thư mục này dưới dạng / và không ra ngoài được.")}>
          {(id) => <FolderInput id={id} value={folder} onChange={setFolder} />}
        </Field>
        <Field label={t("Quyền")}>{() => <AccessChoice value={access} onChange={setAccess} />}</Field>
        <Field label={t("Thời hạn")} error={error?.field === "expires_in_secs" ? errorText(error) : null}>
          {(id) => (
            <select id={id} className="input select" value={duration} onChange={(event) => setDuration(Number(event.target.value))}>
              {DURATIONS.map(([seconds, label]) => (
                <option key={seconds} value={seconds}>{label}</option>
              ))}
            </select>
          )}
        </Field>
        {error && !error.field && <p className="field-error" role="alert">{errorText(error)}</p>}
      </Dialog>
    );
  }

  const { account, password } = created;
  const port = useFtp ? (ftp.port ?? settings.ftp_port) : (listener.port ?? settings.port);
  const scheme = useFtp ? ftpScheme : "sftp";
  const address = host ? `${scheme}://${bracket(host)}:${port}` : null;
  const link = host ? `${scheme}://${account.username}:${password}@${bracket(host)}:${port}/` : null;
  return (
    <Dialog title={t("Tài khoản khách đã sẵn sàng")} width={580} onClose={onClose} footer={<Button variant="primary" onClick={onClose}>{t("Xong")}</Button>}>
      {listener.state !== "running" && <Notice tone="warn">{t("Máy chủ đang tắt. Hãy bật máy chủ để khách kết nối được.")}</Notice>}
      <div className="guest">
        {link && (
          <div className="guest-qr">
            <QrCode text={link} />
            {ftpAvailable && (
              <div className="segmented" role="radiogroup" aria-label={t("Giao thức trong mã QR")}>
                <button type="button" role="radio" aria-checked={!useFtp} className={!useFtp ? "segment segment-on" : "segment"} onClick={() => setUseFtp(false)}>SFTP</button>
                <button type="button" role="radio" aria-checked={useFtp} className={useFtp ? "segment segment-on" : "segment"} onClick={() => setUseFtp(true)}>{ftpScheme === "ftpes" ? "FTPS" : "FTP"}</button>
              </div>
            )}
          </div>
        )}
        <dl className="details guest-details">
          {address && (
            <>
              <dt>{t("Địa chỉ")}</dt>
              <dd><code className="mono">{address}</code><CopyButton text={address} what={t("địa chỉ")} /></dd>
            </>
          )}
          <dt>{t("Tên đăng nhập")}</dt>
          <dd><code className="mono guest-username">{account.username}</code><CopyButton text={account.username} what={t("tên đăng nhập")} /></dd>
          <dt>{t("Mật khẩu")}</dt>
          <dd><code className="mono guest-password">{password}</code><CopyButton text={password} what={t("mật khẩu")} /></dd>
          <dt>{t("Quyền")}</dt>
          <dd>{ACCESS_LABEL[account.access]}</dd>
          <dt>{t("Hết hạn lúc")}</dt>
          <dd className="num">{formatDateTime(account.limits.expires_at_ms)}</dd>
        </dl>
      </div>
      <p className="field-hint">{t("{0}Mật khẩu chỉ hiện ở đây một lần; nếu để mất, hãy đặt lại mật khẩu hoặc tạo tài khoản khách khác.", link ? t("Quét mã QR để lấy địa chỉ kèm tên đăng nhập và mật khẩu. ") : "")}</p>
    </Dialog>
  );
}
