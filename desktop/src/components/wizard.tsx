// Trình thiết lập nhanh ba bước: thư mục chia sẻ → tài khoản → địa chỉ, cổng và bật máy chủ.
// Mọi bước đều gọi service thật; lỗi của service được đưa về đúng bước và đúng ô nhập.

import { FolderSearch } from "lucide-react";
import { useEffect, useState } from "react";
import { getBridge } from "../lib/bridge";
import { ACCESS_LABEL, errorText, folderStatusText } from "../lib/messages";
import { call, toast } from "../lib/store";
import type { Access, FolderStatus, FtpMode, IpcError, NetInterface, Snapshot } from "../lib/types";
import { Badge, Button, Dialog, Field } from "./ui";
import { t, tc } from "../lib/i18n";

const STEPS = [tc("một", "Thư mục"), tc("một", "Tài khoản"), t("Máy chủ")] as const;
const STEP_OF_FIELD: Record<string, number> = { folder_path: 0, username: 1, password: 1, listen_address: 2, port: 2, ftp_port: 2 };

export function SetupWizard({ snapshot, onClose }: { snapshot: Snapshot; onClose: () => void }) {
  const [step, setStep] = useState(0);
  const [folder, setFolder] = useState("");
  const [folderStatus, setFolderStatus] = useState<FolderStatus | null>(null);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [access, setAccess] = useState<Access>("read_write");
  const [address, setAddress] = useState(snapshot.status.settings.listen_address);
  const [port, setPort] = useState(snapshot.status.settings.port);
  const [ftpMode, setFtpMode] = useState<FtpMode>(snapshot.status.settings.ftp_mode);
  const [interfaces, setInterfaces] = useState<NetInterface[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const fieldError = (field: string) => (error?.field === field ? errorText(error) : null);

  useEffect(() => {
    call({ type: "list_interfaces" })
      .then((response) => response.type === "interfaces" && setInterfaces(response.interfaces.filter((item) => !item.is_ipv6)))
      .catch(() => undefined);
  }, []);

  const fail = (failure: unknown) => {
    const ipc = failure as IpcError;
    setError(ipc);
    if (ipc.field && ipc.field in STEP_OF_FIELD) setStep(STEP_OF_FIELD[ipc.field]!);
  };

  const next = async () => {
    setError(null);
    if (step === 0) {
      // Hỏi service xem nó có mở được thư mục này không trước khi đi tiếp.
      setBusy(true);
      try {
        const response = await call({ type: "check_folder", path: folder });
        if (response.type === "folder_status") {
          setFolderStatus(response.status);
          if (response.status.state === "not_found" || response.status.state === "not_a_directory") {
            setError({ code: "folder_not_found", message: "", field: "folder_path" });
          } else {
            setStep(1);
          }
        }
      } catch (failure) {
        fail(failure);
      }
      setBusy(false);
    } else if (step === 1) {
      if (!username.trim()) setError({ code: "username_invalid", message: "", field: "username" });
      else if (password.length < 8) setError({ code: "password_too_short", message: "", field: "password" });
      else setStep(2);
    }
  };

  const finish = async () => {
    setBusy(true);
    setError(null);
    try {
      await call({ type: "create_account", username: username.trim(), password, folder_path: folder, access });
      const saved = snapshot.status.settings;
      if (saved.listen_address !== address || saved.port !== port || saved.ftp_mode !== ftpMode) {
        await call({ type: "update_settings", settings: { ...saved, listen_address: address, port, ftp_mode: ftpMode } });
      }
      await call({ type: "start_listener" });
      toast("success", t("Máy chủ đã sẵn sàng nhận kết nối"));
      onClose();
    } catch (failure) {
      fail(failure);
    }
    setBusy(false);
  };

  const status = folderStatus && folderStatusText(folderStatus);
  return (
    <Dialog
      title={t("Thiết lập nhanh")}
      width={520}
      onClose={onClose}
      footer={
        <>
          {step > 0 && <Button onClick={() => { setError(null); setStep(step - 1); }}>{t("Quay lại")}</Button>}
          {step < 2 ? (
            <Button variant="primary" busy={busy} disabled={step === 0 && !folder.trim()} onClick={next}>{t("Tiếp tục")}</Button>
          ) : (
            <Button variant="primary" busy={busy} onClick={finish}>{t("Hoàn tất và bật máy chủ")}</Button>
          )}
        </>
      }
    >
      <ol className="wizard-steps" aria-label={t("Các bước")}>
        {STEPS.map((label, index) => (
          <li key={label} className={index === step ? "wizard-on" : index < step ? "wizard-done" : undefined} aria-current={index === step ? "step" : undefined}>
            <span className="wizard-dot">{index < step ? "✓" : index + 1}</span>
            {label}
          </li>
        ))}
      </ol>

      {step === 0 && (
        <Field label={t("Thư mục chia sẻ")} error={fieldError("folder_path")} hint={t("Tài khoản sẽ thấy thư mục này dưới dạng / và không ra ngoài được.")}>
          {(id) => (
            <div className="input-row">
              <input id={id} className="input mono" value={folder} autoFocus spellCheck={false} placeholder={t("D:\\Chia sẻ")} onChange={(event) => setFolder(event.target.value)} />
              <Button icon={<FolderSearch size={15} />} onClick={async () => {
                const picked = await (await getBridge()).pickFolder().catch(() => null);
                if (picked) setFolder(picked);
              }}>{t("Chọn…")}</Button>
            </div>
          )}
        </Field>
      )}

      {step === 1 && (
        <>
          {status && status.tone !== "ok" && <p className="impact"><Badge tone={status.tone}>{status.label}</Badge> {status.detail}</p>}
          <Field label={t("Tên đăng nhập")} error={fieldError("username")} hint={t("Chữ không dấu, số, dấu chấm, gạch dưới hoặc gạch ngang.")}>
            {(id) => <input id={id} className="input" value={username} autoFocus spellCheck={false} autoComplete="off" onChange={(event) => setUsername(event.target.value)} />}
          </Field>
          <Field label={t("Mật khẩu")} error={fieldError("password")} hint={t("Ít nhất 8 ký tự.")}>
            {(id) => <input id={id} className="input" type="password" value={password} autoComplete="new-password" onChange={(event) => setPassword(event.target.value)} />}
          </Field>
          <Field label={t("Quyền")}>
            {() => (
              <div className="segmented" role="radiogroup" aria-label={t("Quyền")}>
                {(["read_only", "read_write"] as const).map((option) => (
                  <button key={option} type="button" role="radio" aria-checked={access === option} className={access === option ? "segment segment-on" : "segment"} onClick={() => setAccess(option)}>{ACCESS_LABEL[option]}</button>
                ))}
              </div>
            )}
          </Field>
        </>
      )}

      {step === 2 && (
        <>
          <Field label={t("Địa chỉ lắng nghe")} error={fieldError("listen_address")} hint={t("Chọn một địa chỉ LAN để chỉ nhận kết nối qua giao diện mạng đó.")}>
            {(id) => (
              <select id={id} className="input select mono" value={address} onChange={(event) => setAddress(event.target.value)}>
                <option value="0.0.0.0">{t("Mọi giao diện mạng (0.0.0.0)")}</option>
                {interfaces.map((item) => <option key={item.address} value={item.address}>{item.address} — {item.is_loopback ? t("chỉ máy này") : item.name}</option>)}
              </select>
            )}
          </Field>
          <Field label={t("Cổng")} error={fieldError("port")} hint={t("Cổng SFTP, mặc định 2222.")}>
            {(id) => <input id={id} className="input mono short" type="number" min={1} max={65535} value={port} onChange={(event) => setPort(Number(event.target.value))} />}
          </Field>
          <Field label={t("Giao thức")} error={fieldError("ftp_port")} hint={ftpMode === "off" ? t("SFTP luôn được bật.") : t("FTP dùng cổng {0}; đổi cổng trong Cài đặt.", snapshot.status.settings.ftp_port)}>
            {(id) => (
              <select id={id} className="input select" value={ftpMode} onChange={(event) => setFtpMode(event.target.value as FtpMode)}>
                <option value="off">{t("Chỉ SFTP")}</option>
                <option value="tls_required">{t("SFTP và FTPS (bắt buộc mã hóa TLS)")}</option>
                <option value="tls_optional">{t("SFTP, FTPS và FTP không mã hóa")}</option>
              </select>
            )}
          </Field>
          <p className="field-hint">{tc("một", "Thư mục")} <span className="mono">{folder}</span> {t("sẽ được chia sẻ cho tài khoản")} <strong>{username}</strong> ({ACCESS_LABEL[access]}).</p>
        </>
      )}
      {error && !error.field && <p className="field-error" role="alert">{errorText(error)}</p>}
    </Dialog>
  );
}
