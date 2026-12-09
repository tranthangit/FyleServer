import { FolderOpen, ShieldCheck } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Badge, Button, Dialog, Field, Notice, PathText } from "../components/ui";
import { type FirewallInfo, getBridge } from "../lib/bridge";
import { datedName } from "../lib/csv";
import { formatDateTime } from "../lib/format";
import { errorText, listenerErrorText } from "../lib/messages";
import { setPrefs, type Theme, usePrefs } from "../lib/prefs";
import { call, toast } from "../lib/store";
import type { Backup, FtpMode, HookOutcome, IpcError, NetInterface, Settings as SettingsModel, Snapshot } from "../lib/types";
import { type Lang, language, setLanguage, t, tc } from "../lib/i18n";
import { InternetAccess } from "./InternetAccess";

const BACKUP_FILTER = { name: t("Bản sao lưu FyleServer"), extensions: ["json"] };

// So sánh từng trường: thứ tự khóa JSON của ảnh chụp ban đầu và của sự kiện có thể khác nhau.
const sameSettings = (a: SettingsModel, b: SettingsModel) =>
  (Object.keys(a) as (keyof SettingsModel)[]).every((key) => a[key] === b[key]);

const PEM_FILTER = { name: t("Chứng chỉ hoặc khóa PEM"), extensions: ["pem", "crt", "cer", "key", "txt"] };

/** Nhập chứng chỉ (kèm chuỗi trung gian) và khóa riêng dạng PEM cho FTPS. */
function CertificateDialog({ onClose }: { onClose: () => void }) {
  const [certificate, setCertificate] = useState("");
  const [privateKey, setPrivateKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const pick = async (apply: (text: string) => void) => {
    try {
      const file = await (await getBridge()).openTextFile(PEM_FILTER);
      if (file) {
        apply(file.contents.trim());
        setError(null);
      }
    } catch (failure) {
      toast("error", errorText(failure));
    }
  };
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await call({ type: "import_tls_certificate", certificate_pem: certificate, private_key_pem: privateKey });
      toast("success", t("Đã nhập chứng chỉ mới cho FTPS"));
      onClose();
    } catch (failure) {
      setError(failure as IpcError);
    }
    setBusy(false);
  };
  const fieldError = (field: string) => (error?.field === field ? `${errorText(error)} (${error.message})` : null);
  return (
    <Dialog
      title={t("Nhập chứng chỉ FTPS")}
      width={560}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t("Hủy")}</Button>
          <Button variant="primary" busy={busy} disabled={!certificate.trim() || !privateKey.trim()} onClick={submit}>{t("Nhập chứng chỉ")}</Button>
        </>
      }
    >
      <p className="field-hint">{t("Dán hoặc chọn tệp PEM. Chứng chỉ mới được dùng ngay cho kết nối kế tiếp; kết nối đang mở không bị ngắt.")}</p>
      <Field label={t("Chứng chỉ")} error={fieldError("certificate_pem")} hint={t("Chứng chỉ của máy chủ, tiếp theo là các chứng chỉ trung gian nếu có (fullchain).")}>
        {(id) => <textarea id={id} className="input mono key-input" rows={4} value={certificate} spellCheck={false} placeholder="-----BEGIN CERTIFICATE-----" onChange={(event) => { setCertificate(event.target.value); setError(null); }} />}
      </Field>
      <Button onClick={() => pick(setCertificate)}>{t("Chọn tệp chứng chỉ…")}</Button>
      <Field label={t("Khóa riêng")} error={fieldError("private_key_pem")} hint={t("Khóa riêng của chứng chỉ, không đặt mật khẩu. Khóa chỉ được lưu trong thư mục dữ liệu của dịch vụ.")}>
        {(id) => <textarea id={id} className="input mono key-input" rows={4} value={privateKey} spellCheck={false} placeholder="-----BEGIN PRIVATE KEY-----" onChange={(event) => { setPrivateKey(event.target.value); setError(null); }} />}
      </Field>
      <Button onClick={() => pick(setPrivateKey)}>{t("Chọn tệp khóa…")}</Button>
      {error && !error.field && <p className="field-error" role="alert">{errorText(error)}</p>}
    </Dialog>
  );
}

export function Settings({ snapshot }: { snapshot: Snapshot }) {
  const saved = snapshot.status.settings;
  const [draft, setDraft] = useState<SettingsModel>(saved);
  const [interfaces, setInterfaces] = useState<NetInterface[]>([]);
  const [firewall, setFirewall] = useState<FirewallInfo | null>(null);
  const [confirmAny, setConfirmAny] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const [certOpen, setCertOpen] = useState(false);
  const resetCert = async () => {
    try {
      await call({ type: "reset_tls_certificate" });
      toast("success", t("Đã tạo chứng chỉ tự ký mới cho FTPS"));
    } catch (failure) {
      toast("error", errorText(failure));
    }
  };
  const [backupBusy, setBackupBusy] = useState(false);
  const [restore, setRestore] = useState<{ path: string; backup: Backup } | null>(null);
  const saveBackup = async () => {
    setBackupBusy(true);
    try {
      const response = await call({ type: "export_config" });
      if (response.type === "backup") {
        const path = await (await getBridge()).saveTextFile(datedName(t("fyleserver-sao-luu"), "json"), JSON.stringify(response.backup, null, 2), BACKUP_FILTER);
        if (path) toast("success", t("Đã sao lưu {0} tài khoản và cài đặt", response.backup.accounts.length));
      }
    } catch (failure) {
      toast("error", errorText(failure));
    }
    setBackupBusy(false);
  };
  const pickBackup = async () => {
    try {
      const file = await (await getBridge()).openTextFile(BACKUP_FILTER);
      if (!file) return;
      const backup = JSON.parse(file.contents) as Backup;
      if (backup?.format !== "fyleserver-backup" || !Array.isArray(backup.accounts)) throw { code: "backup_invalid", message: "not a backup" };
      setRestore({ path: file.path, backup });
    } catch (failure) {
      toast("error", failure instanceof SyntaxError ? errorText({ code: "backup_invalid", message: failure.message }) : errorText(failure));
    }
  };
  const applyBackup = async () => {
    if (!restore) return;
    setBackupBusy(true);
    try {
      const response = await call({ type: "import_config", backup: restore.backup });
      if (response.type === "restored") {
        const cut = response.disconnected_sessions > 0 ? t(", ngắt {0} phiên", response.disconnected_sessions) : "";
        toast("success", t("Đã khôi phục {0} tài khoản{1}.{2}", response.accounts, cut, response.settings_applied ? "" : t(" Cài đặt trong bản sao lưu không hợp với máy này nên được giữ nguyên.")));
      }
      setRestore(null);
    } catch (failure) {
      toast("error", errorText(failure));
    }
    setBackupBusy(false);
  };
  const [hookBusy, setHookBusy] = useState(false);
  const [hookResult, setHookResult] = useState<{ command: HookOutcome | null; webhook: HookOutcome | null } | null>(null);
  const tryHooks = async () => {
    setHookBusy(true);
    setHookResult(null);
    try {
      const response = await call({ type: "test_hook", command: draft.hook_command, url: draft.hook_url });
      if (response.type === "hook_result") setHookResult(response);
    } catch (failure) {
      toast("error", errorText(failure));
    }
    setHookBusy(false);
  };
  const canEdit = snapshot.caller.can_administer;
  const listener = snapshot.status.listener;
  const prefs = usePrefs();

  const dirty = useMemo(() => !sameSettings(draft, saved), [draft, saved]);
  const rebind = draft.listen_address !== saved.listen_address || draft.port !== saved.port;
  const ftp = snapshot.status.ftp;
  const ftpChange = (["ftp_mode", "ftp_port", "ftp_passive_min", "ftp_passive_max"] as const).some((key) => draft[key] !== saved[key]);
  // Cấu hình đổi từ nơi khác (ví dụ dòng lệnh): nạp lại nếu người dùng chưa sửa gì,
  // còn đang sửa dở thì giữ nguyên bản nháp.
  const lastSaved = useRef(saved);
  useEffect(() => {
    const previous = lastSaved.current;
    lastSaved.current = saved;
    setDraft((current) => (sameSettings(current, previous) ? saved : current));
  }, [saved]);

  useEffect(() => {
    call({ type: "list_interfaces" })
      .then((response) => response.type === "interfaces" && setInterfaces(response.interfaces))
      .catch(() => undefined);
    void refreshFirewall();
  }, []);

  const refreshFirewall = async () => {
    try {
      setFirewall(await (await getBridge()).firewallStatus());
    } catch {
      setFirewall(null);
    }
  };
  const set = <K extends keyof SettingsModel>(key: K, value: SettingsModel[K]) => setDraft((current) => ({ ...current, [key]: value }));
  // Lỗi mở cổng hiện thành thông báo phía trên; lỗi giá trị không hợp lệ hiện ngay tại ô nhập.
  const bindFailed = !!error && ["port_in_use", "address_unavailable", "bind_denied", "listener_failed"].includes(error.code);
  const fieldError = (field: string) => (error?.field === field && !bindFailed ? errorText(error) : null);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const response = await call({ type: "update_settings", settings: draft });
      toast("success", response.type === "settings_saved" && response.listener_rebound ? t("Đã lưu. Máy chủ đang lắng nghe trên địa chỉ mới.") : t("Đã lưu thay đổi"));
    } catch (failure) {
      setError(failure as IpcError);
    }
    setBusy(false);
  };
  const firewallAction = async (action: "firewall_allow" | "firewall_allow_any" | "firewall_remove") => {
    setConfirmAny(false);
    try {
      await (await getBridge()).serviceAction(action);
      toast("success", action === "firewall_allow" ? t("Đã cho phép kết nối từ mạng LAN") : action === "firewall_allow_any" ? t("Đã cho phép kết nối từ mọi mạng") : t("Đã gỡ quy tắc tường lửa"));
    } catch (failure) {
      toast("error", String(failure));
    }
    void refreshFirewall();
  };

  const addresses = interfaces.filter((item) => !item.is_ipv6);
  const known = draft.listen_address === "0.0.0.0" || addresses.some((item) => item.address === draft.listen_address);

  return (
    <section className="page">
      <header className="page-head">
        <h1>{t("Cài đặt")}</h1>
        <div className="page-actions">
          {dirty && (
            <>
              <Button onClick={() => { setDraft(saved); setError(null); }}>{t("Hoàn tác")}</Button>
              <Button variant="primary" busy={busy} disabled={!canEdit} onClick={save}>{t("Lưu thay đổi")}</Button>
            </>
          )}
        </div>
      </header>

      {dirty && rebind && listener.state === "running" && (
        <Notice tone="info">
          {t("Thay đổi địa chỉ hoặc cổng sẽ khởi động lại listener trên")} <span className="mono">{draft.listen_address}:{draft.port}</span> {t("khi lưu. Các phiên đang kết nối không bị ngắt; máy khách mới phải dùng địa chỉ mới. Nếu không mở được địa chỉ mới, cấu hình cũ được giữ nguyên.")}
        </Notice>
      )}
      {dirty && ftpChange && listener.state === "running" && (
        <Notice tone="info">
          {draft.ftp_mode === "off"
            ? t("Cổng FTP sẽ đóng khi lưu. Các phiên FTP đang kết nối không bị ngắt.")
            : t("Thay đổi FTP có hiệu lực ngay khi lưu. Các phiên FTP đang kết nối không bị ngắt; kết nối mới dùng cấu hình mới. Nếu không mở được cổng mới, cấu hình cũ được giữ nguyên.")}
        </Notice>
      )}
      {error && (!error.field || bindFailed) && <Notice tone="bad">{error.field === "ftp_port" ? t("Cổng FTP: ") : ""}{errorText(error)}</Notice>}

      <div className="settings-grid">
        <fieldset className="card group" disabled={!canEdit}>
          <legend>{t("Kết nối")}</legend>
          <Field label={t("Địa chỉ lắng nghe")} error={fieldError("listen_address")} hint={t("Chọn một địa chỉ LAN để chỉ nhận kết nối qua giao diện mạng đó.")}>
            {(id) => (
              <select id={id} className="input select mono" value={draft.listen_address} onChange={(event) => set("listen_address", event.target.value)}>
                <option value="0.0.0.0">{t("Mọi giao diện mạng (0.0.0.0)")}</option>
                {addresses.map((item) => (
                  <option key={item.address} value={item.address}>{item.address} — {item.is_loopback ? t("chỉ máy này") : item.name}</option>
                ))}
                {!known && <option value={draft.listen_address}>{t("{0} — không còn trên máy này", draft.listen_address)}</option>}
              </select>
            )}
          </Field>
          <Field label={t("Cổng")} error={fieldError("port")} hint={t("Mặc định 2222. Cổng 22 thường đã được OpenSSH Server của Windows dùng.")}>
            {(id) => <input id={id} className="input mono short" type="number" min={1} max={65535} value={draft.port} onChange={(event) => set("port", Number(event.target.value))} />}
          </Field>
          <label className="check">
            <input type="checkbox" checked={draft.start_with_windows} onChange={(event) => set("start_with_windows", event.target.checked)} />
            {t("Khởi động cùng Windows")}
          </label>
          <p className="field-hint">{t("Sau khi Windows khởi động lại, máy chủ tự bật nếu trước đó đang bật, không cần đăng nhập.")}</p>
        </fieldset>

        <fieldset className="card group" disabled={!canEdit}>
          <legend>{t("FTP và FTPS")}</legend>
          <div className="row-between">
            {ftp.state === "running" && <Badge tone="ok">{t("Đang chạy tại {0}", ftp.bound_address)}</Badge>}
            {ftp.state === "stopped" && <Badge tone="muted">{t("Sẽ mở khi bật máy chủ")}</Badge>}
            {ftp.state === "disabled" && <Badge tone="muted">{tc("ftp", "Đang tắt")}</Badge>}
            {ftp.state === "failed" && <Badge tone="bad">{t("Không mở được cổng")}</Badge>}
          </div>
          {ftp.state === "failed" && ftp.error && <p className="field-error">{listenerErrorText(ftp.error)}</p>}
          {ftp.implicit_error && <p className="field-error">{t("Cổng FTPS ngầm định không mở được: {0}", listenerErrorText(ftp.implicit_error))}</p>}
          <Field label={t("Máy chủ FTP")} hint={t("FTP dùng chung địa chỉ lắng nghe, tài khoản, quyền và lịch sử với SFTP.")}>
            {(id) => (
              <select id={id} className="input select" value={draft.ftp_mode} onChange={(event) => set("ftp_mode", event.target.value as FtpMode)}>
                <option value="off">{t("Tắt")}</option>
                <option value="tls_required">{t("FTPS – bắt buộc mã hóa TLS")}</option>
                <option value="tls_optional">{t("FTP và FTPS – nhận cả kết nối không mã hóa")}</option>
              </select>
            )}
          </Field>
          {draft.ftp_mode === "tls_optional" && (
            <p className="impact">{t("FTP không mã hóa gửi mật khẩu và nội dung tệp ở dạng đọc được trên mạng. Chỉ dùng trong mạng nội bộ tin cậy.")}</p>
          )}
          {draft.ftp_mode !== "off" && (
            <>
              <Field label={t("Cổng FTP")} error={fieldError("ftp_port")} hint={t("Mặc định 21. FTPS dùng TLS tường minh (AUTH TLS) trên chính cổng này.")}>
                {(id) => <input id={id} className="input mono short" type="number" min={1} max={65535} value={draft.ftp_port} onChange={(event) => set("ftp_port", Number(event.target.value))} />}
              </Field>
              <Field label={t("Dải cổng dữ liệu")} error={fieldError("ftp_passive_min") ?? fieldError("ftp_passive_max")} hint={t("Mỗi lượt truyền hoặc liệt kê mở một cổng trong dải này (chế độ thụ động).")}>
                {(id) => (
                  <div className="input-row range">
                    <input id={id} className="input mono short" type="number" min={1024} max={65535} value={draft.ftp_passive_min} onChange={(event) => set("ftp_passive_min", Number(event.target.value))} />
                    <span aria-hidden="true">–</span>
                    <input className="input mono short" type="number" min={1024} max={65535} aria-label={t("Cổng cuối của dải cổng dữ liệu")} value={draft.ftp_passive_max} onChange={(event) => set("ftp_passive_max", Number(event.target.value))} />
                  </div>
                )}
              </Field>
              <label className="check">
                <input type="checkbox" checked={draft.ftps_implicit} onChange={(event) => set("ftps_implicit", event.target.checked)} />
                {t("Mở thêm cổng FTPS ngầm định")}
              </label>
              <p className="field-hint">{t("Dành cho thiết bị và phần mềm cũ chỉ biết kết nối kiểu ngầm định (TLS ngay từ đầu, địa chỉ ftps://). Máy khách hiện nay nên dùng cổng FTP ở trên với TLS tường minh.")}</p>
              {draft.ftps_implicit && (
                <Field label={t("Cổng FTPS ngầm định")} error={fieldError("ftps_implicit_port")} hint={ftp.implicit_port ? t("Đang lắng nghe tại cổng {0}.", ftp.implicit_port) : t("Mặc định 990.")}>
                  {(id) => <input id={id} className="input mono short" type="number" min={1} max={65535} value={draft.ftps_implicit_port} onChange={(event) => set("ftps_implicit_port", Number(event.target.value))} />}
                </Field>
              )}
            </>
          )}
          <div className="cert">
            <h3 className="group-subtitle">{t("Chứng chỉ FTPS")}</h3>
            <dl className="details">
              <dt>{t("Cấp cho")}</dt>
              <dd>{ftp.certificate.subject || "–"} {ftp.certificate.self_signed ? <Badge tone="muted">{t("Tự ký")}</Badge> : <Badge tone="ok">{t("Do {0} cấp", ftp.certificate.issuer)}</Badge>}</dd>
              <dt>{t("Hết hạn")}</dt>
              <dd className="num">{formatDateTime(ftp.certificate.not_after_ms)} {ftp.certificate.not_after_ms - Date.now() < 30 * 86_400_000 && <Badge tone="warn">{t("Sắp hết hạn")}</Badge>}</dd>
              <dt>Fingerprint SHA-256</dt>
              <dd><code className="mono">{ftp.certificate.fingerprint_sha256}</code></dd>
            </dl>
            <p className="field-hint">{ftp.certificate.self_signed ? t("Chứng chỉ tự ký: máy khách sẽ hỏi có tin không, hãy đối chiếu fingerprint ở trên. Nhập chứng chỉ do CA cấp cho tên miền của máy chủ để máy khách tự tin cậy.") : t("Máy khách kiểm tra chứng chỉ theo tên miền ghi trong chứng chỉ.")}</p>
            <div className="button-row">
              <Button onClick={() => setCertOpen(true)}>{t("Nhập chứng chỉ…")}</Button>
              {!ftp.certificate.self_signed && <Button onClick={resetCert}>{t("Dùng lại chứng chỉ tự ký")}</Button>}
            </div>
          </div>
        </fieldset>

        <fieldset className="card group" disabled={!canEdit}>
          <legend>{t("Giới hạn")}</legend>
          <Field label={t("Số kết nối tối đa")} error={fieldError("max_connections")}>
            {(id) => <input id={id} className="input mono short" type="number" min={1} max={1000} value={draft.max_connections} onChange={(event) => set("max_connections", Number(event.target.value))} />}
          </Field>
          <Field label={t("Ngắt phiên rảnh sau (giây)")} error={fieldError("idle_timeout_secs")}>
            {(id) => <input id={id} className="input mono short" type="number" min={30} max={86400} value={draft.idle_timeout_secs} onChange={(event) => set("idle_timeout_secs", Number(event.target.value))} />}
          </Field>
          <Field label={t("Khóa địa chỉ sau số lần đăng nhập sai")} error={fieldError("login_max_failures")} hint={t("Đặt 0 để tắt.")}>
            {(id) => <input id={id} className="input mono short" type="number" min={0} max={100} value={draft.login_max_failures} onChange={(event) => set("login_max_failures", Number(event.target.value))} />}
          </Field>
          <Field label={t("Thời gian khóa (giây)")} error={fieldError("login_lockout_secs")}>
            {(id) => <input id={id} className="input mono short" type="number" min={10} max={86400} value={draft.login_lockout_secs} onChange={(event) => set("login_lockout_secs", Number(event.target.value))} />}
          </Field>
          <p className="field-hint">{t("Giới hạn mới áp dụng cho kết nối mới.")}</p>
          {snapshot.live.blocked.length > 0 && (
            <div className="blocked">
              <h3 className="group-subtitle">{t("Địa chỉ đang bị khóa")}</h3>
              {snapshot.live.blocked.map((item) => (
                <div key={item.address} className="row-between">
                  <span><span className="mono">{item.address}</span> <span className="muted num">{t("còn {0} phút", Math.ceil(item.remaining_secs / 60))}</span></span>
                  <Button onClick={() => call({ type: "unblock_address", address: item.address }).then(() => toast("success", t("Đã mở khóa {0}", item.address))).catch((failure) => toast("error", errorText(failure)))}>{t("Mở khóa")}</Button>
                </div>
              ))}
            </div>
          )}
        </fieldset>

        <fieldset className="card group" disabled={!canEdit}>
          <legend>{t("Sau khi tải lên")}</legend>
          <Field
            label={t("Chạy chương trình")}
            error={fieldError("hook_command")}
            hint={t("Chạy sau mỗi tệp tải lên xong, bằng tài khoản của dịch vụ. Thông tin về tệp nằm trong các biến môi trường FYLE_FILE, FYLE_PATH, FYLE_USERNAME, FYLE_CLIENT, FYLE_PROTOCOL và FYLE_BYTES.")}
          >
            {(id) => <input id={id} className="input mono" value={draft.hook_command} spellCheck={false} placeholder={'powershell.exe -NoProfile -File "C:\\Scripts\\sau-khi-tai.ps1"'} onChange={(event) => set("hook_command", event.target.value)} />}
          </Field>
          <Field label={t("Gọi webhook")} error={fieldError("hook_url")} hint={t("Gửi một yêu cầu POST mang JSON (tệp, tài khoản, máy khách, dung lượng) tới địa chỉ này.")}>
            {(id) => <input id={id} className="input mono" value={draft.hook_url} spellCheck={false} placeholder="http://192.168.1.5:8080/hook" onChange={(event) => set("hook_url", event.target.value)} />}
          </Field>
          <div className="row-between">
            <Button busy={hookBusy} disabled={!draft.hook_command.trim() && !draft.hook_url.trim()} onClick={tryHooks}>{t("Chạy thử")}</Button>
            <span className="field-hint">{t("Chạy thử dùng một tệp mẫu và các giá trị đang nhập, kể cả khi chưa lưu.")}</span>
          </div>
          {hookResult && (
            <ul className="hook-result">
              {hookResult.command && <li className={hookResult.command.ok ? "hook-ok" : "hook-bad"}>{t("Chương trình: {0} ({1})", hookResult.command.ok ? t("chạy xong") : t("thất bại"), hookResult.command.detail)}</li>}
              {hookResult.webhook && <li className={hookResult.webhook.ok ? "hook-ok" : "hook-bad"}>Webhook: {hookResult.webhook.ok ? t("đã nhận") : t("thất bại")} ({hookResult.webhook.detail})</li>}
            </ul>
          )}
        </fieldset>

        <div className="card group">
          <h2 className="group-title">{t("Tường lửa Windows")}</h2>
          <div className="row-between">
            {firewall === null ? (
              <Badge tone="muted">{t("Chưa kiểm tra được")}</Badge>
            ) : firewall.scope === "any" ? (
              <Badge tone="warn">{t("Đã cho phép mọi mạng")}</Badge>
            ) : firewall.scope === "lan" ? (
              <Badge tone="ok">{t("Đã cho phép mạng LAN")}</Badge>
            ) : (
              <Badge tone="warn">{t("Chưa cho phép")}</Badge>
            )}
            <div className="button-row">
              {firewall?.scope !== "lan" && <Button icon={<ShieldCheck size={15} />} onClick={() => firewallAction("firewall_allow")}>{t("Cho phép trong mạng LAN")}</Button>}
              {firewall?.scope !== "any" && <Button onClick={() => setConfirmAny(true)}>{t("Cho phép mọi mạng")}</Button>}
              {firewall?.rule_present && <Button onClick={() => firewallAction("firewall_remove")}>{t("Gỡ quy tắc")}</Button>}
            </div>
          </div>
          {firewall && firewall.blocked_networks.length > 0 && (
            <Notice tone="warn">{t("Windows đang xếp mạng “{0}” là mạng Công cộng, nên quy tắc phạm vi LAN không áp dụng và máy khác bị chặn. Hãy đổi mạng này sang “Riêng tư” trong Cài đặt Windows → Mạng & Internet, hoặc chọn “Cho phép mọi mạng”.", firewall.blocked_networks.join(", "))}</Notice>
          )}
          <p className="field-hint">{t("FyleServer không tự mở cổng. Quy tắc áp dụng cho cả SFTP lẫn FTP. “Trong mạng LAN” chỉ nhận kết nối từ cùng mạng con, trên mạng Riêng tư và Miền; “mọi mạng” nhận cả kết nối trên mạng Công cộng và từ Internet. Thao tác này cần quyền quản trị.")}</p>
          {confirmAny && (
            <Dialog
              title={t("Cho phép kết nối từ mọi mạng?")}
              width={480}
              onClose={() => setConfirmAny(false)}
              footer={
                <>
                  <Button onClick={() => setConfirmAny(false)}>{t("Hủy")}</Button>
                  <Button variant="primary" onClick={() => firewallAction("firewall_allow_any")}>{t("Cho phép mọi mạng")}</Button>
                </>
              }
            >
              <p>{t("Tường lửa Windows sẽ cho mọi máy tới được máy này kết nối vào FyleServer: trên cả mạng Công cộng, và từ Internet nếu router chuyển tiếp cổng.")}</p>
              <p className="field-hint">{t("Chỉ nên bật khi mọi tài khoản dùng mật khẩu mạnh hoặc khóa SSH, và không bật FTP không mã hóa.")}</p>
            </Dialog>
          )}
        </div>

        <InternetAccess port={saved.port} firewall={firewall} />

        <div className="card group">
          <h2 className="group-title">{t("Ứng dụng")}</h2>
          <Field label={t("Ngôn ngữ")}>
            {(id) => (
              <select id={id} className="input select" value={language()} onChange={(event) => setLanguage(event.target.value as Lang)}>
                <option value="vi">Tiếng Việt</option>
                <option value="en">English</option>
              </select>
            )}
          </Field>
          <Field label={t("Giao diện")}>
            {(id) => (
              <select id={id} className="input select" value={prefs.theme} onChange={(event) => setPrefs({ theme: event.target.value as Theme })}>
                <option value="light">{t("Sáng")}</option>
                <option value="dark">{t("Tối")}</option>
                <option value="system">{t("Theo Windows")}</option>
              </select>
            )}
          </Field>
          <label className="check">
            <input type="checkbox" checked={prefs.closeToTray} onChange={(event) => setPrefs({ closeToTray: event.target.checked })} />
            {t("Thu về khay hệ thống khi đóng cửa sổ")}
          </label>
          <label className="check">
            <input type="checkbox" checked={prefs.notifyUploads} onChange={(event) => setPrefs({ notifyUploads: event.target.checked })} />
            {t("Thông báo của Windows khi có tệp tải lên xong")}
          </label>
          <p className="field-hint">{t("Biểu tượng FyleServer cạnh đồng hồ cho xem nhanh trạng thái, bật hoặc dừng máy chủ. Máy chủ chạy trong dịch vụ nên vẫn hoạt động kể cả khi thoát hẳn ứng dụng; thông báo chỉ hiện khi ứng dụng đang chạy (kể cả lúc đã thu về khay).")}</p>
        </div>

        <div className="card group">
          <h2 className="group-title">{t("Sao lưu và khôi phục")}</h2>
          <p className="field-hint">{t("Bản sao lưu là một tệp JSON gồm cài đặt, thư mục và tài khoản (mật khẩu ở dạng băm, khóa SSH công khai, giới hạn, thư mục bổ sung). Khóa máy chủ, chứng chỉ FTPS và lịch sử truyền không nằm trong đó. Hãy giữ tệp ở nơi an toàn.")}</p>
          <div className="button-row">
            <Button busy={backupBusy && !restore} disabled={!canEdit} onClick={saveBackup}>{t("Sao lưu cấu hình…")}</Button>
            <Button disabled={!canEdit || backupBusy} onClick={pickBackup}>{t("Khôi phục từ tệp…")}</Button>
          </div>
        </div>

        <div className="card group">
          <h2 className="group-title">{t("Dịch vụ")}</h2>
          <dl className="details">
            <dt>{t("Trạng thái")}</dt>
            <dd>
              <Badge tone="ok">{snapshot.status.run_mode === "service" ? t("Windows Service đang chạy") : t("Đang chạy ở chế độ console")}</Badge>
              <span className="muted num"> PID {snapshot.status.pid}</span>
            </dd>
            <dt>{t("Tài khoản chạy dịch vụ")}</dt>
            <dd className="mono">{snapshot.status.service_account}</dd>
            <dt>{t("Quyền của bạn")}</dt>
            <dd>{snapshot.caller.can_administer ? t("Quản trị") : t("Chỉ xem")} <span className="muted mono">({snapshot.caller.user})</span></dd>
            <dt>{t("Thư mục dữ liệu")}</dt>
            <dd><PathText path={snapshot.status.data_dir} /></dd>
            <dt>{t("Nhật ký")}</dt>
            <dd>
              <Button icon={<FolderOpen size={15} />} onClick={async () => (await getBridge()).openFolder(snapshot.status.log_dir).catch((failure) => toast("error", String(failure)))}>{t("Mở thư mục log")}</Button>
            </dd>
          </dl>
        </div>
      </div>
      {certOpen && <CertificateDialog onClose={() => setCertOpen(false)} />}
      {restore && (
        <Dialog
          title={t("Khôi phục cấu hình")}
          onClose={() => setRestore(null)}
          footer={
            <>
              <Button onClick={() => setRestore(null)}>{t("Hủy")}</Button>
              <Button variant="danger" busy={backupBusy} onClick={applyBackup}>{t("Khôi phục")}</Button>
            </>
          }
        >
          <p>{t("Bản sao lưu lúc {0} gồm {1} tài khoản: {2}.", formatDateTime(restore.backup.created_at_ms), restore.backup.accounts.length, `${restore.backup.accounts.slice(0, 8).map((account) => account.username).join(", ")}${restore.backup.accounts.length > 8 ? "…" : ""}`)}</p>
          <p className="impact">{t("Toàn bộ {0} tài khoản và {1} thư mục hiện có sẽ bị thay bằng nội dung bản sao lưu; cài đặt cũng được thay nếu hợp với máy này. {2}Tệp trong các thư mục chia sẻ và lịch sử truyền không bị thay đổi.", snapshot.accounts.length, snapshot.folders.length, snapshot.live.sessions.length > 0 ? t("{0} phiên đang mở sẽ bị ngắt. ", snapshot.live.sessions.length) : "")}</p>
          <p className="field-hint mono">{restore.path}</p>
        </Dialog>
      )}
    </section>
  );
}
