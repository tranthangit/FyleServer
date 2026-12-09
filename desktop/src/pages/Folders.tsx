import { FolderPlus, RefreshCw, Trash2 } from "lucide-react";
import { useState } from "react";
import { Badge, Button, CopyButton, Dialog, Empty, Field, IconButton, PathText } from "../components/ui";
import { getBridge } from "../lib/bridge";
import { ACCESS_LABEL, errorText, folderStatusText } from "../lib/messages";
import { call, toast } from "../lib/store";
import type { FolderView, IpcError, Snapshot } from "../lib/types";
import { t } from "../lib/i18n";

function AddFolderDialog({ onClose }: { onClose: () => void }) {
  const [path, setPath] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await call({ type: "add_folder", path });
      toast("success", t("Đã thêm thư mục"));
      onClose();
    } catch (failure) {
      setError(failure as IpcError);
    }
    setBusy(false);
  };
  return (
    <Dialog
      title={t("Thêm thư mục chia sẻ")}
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose}>{t("Hủy")}</Button>
          <Button variant="primary" busy={busy} disabled={!path.trim()} onClick={submit}>{t("Thêm thư mục")}</Button>
        </>
      }
    >
      <Field label={t("Đường dẫn Windows")} error={error ? errorText(error) : null} hint={t("Sau khi thêm, cấp thư mục cho tài khoản ở màn hình Tài khoản.")}>
        {(id) => (
          <div className="input-row">
            <input id={id} className="input mono" value={path} autoFocus spellCheck={false} placeholder={t("D:\\Chia sẻ")} onChange={(event) => setPath(event.target.value)} />
            <Button
              onClick={async () => {
                const picked = await (await getBridge()).pickFolder().catch(() => null);
                if (picked) setPath(picked);
              }}
            >
              {t("Chọn…")}
            </Button>
          </div>
        )}
      </Field>
    </Dialog>
  );
}

/** Hướng dẫn cấp quyền NTFS cho tài khoản chạy dịch vụ trên một thư mục. */
function GrantDialog({ folder, snapshot, onClose }: { folder: FolderView; snapshot: Snapshot; onClose: () => void }) {
  // Ở chế độ Windows Service, cấp cho SID riêng của dịch vụ thay vì cả tài khoản LocalService.
  const grantee = snapshot.status.run_mode === "service" ? String.raw`NT SERVICE\FyleServer` : snapshot.status.service_account;
  const command = `icacls "${folder.path}" /grant "${grantee}:(OI)(CI)M"`;
  return (
    <Dialog title={t("Cấp quyền NTFS cho dịch vụ")} width={560} onClose={onClose} footer={<Button variant="primary" onClick={onClose}>{t("Đóng")}</Button>}>
      <p>
        {t("Dịch vụ FyleServer truy cập tệp bằng tài khoản Windows")} <span className="mono">{snapshot.status.service_account}</span> {t("và hiện")}{" "}
        {folder.status.state === "read_only" ? t("chỉ đọc được, chưa ghi được") : t("không mở được")} {t("thư mục này.")}
      </p>
      <p className="step">{t("Mở PowerShell hoặc Command Prompt bằng quyền quản trị rồi chạy:")}</p>
      <div className="command">
        <code className="mono">{command}</code>
        <CopyButton text={command} what={t("lệnh cấp quyền")} />
      </div>
      <p className="field-hint">
        {t("Lệnh này cấp quyền Sửa đổi (đọc, ghi, xóa) trên thư mục và mọi mục bên trong. Nếu chỉ chia sẻ ở mức Chỉ đọc, thay")} <span className="mono">M</span> {t("bằng")} <span className="mono">RX</span>{t(". Sau khi chạy, bấm “Kiểm tra lại”.")}
      </p>
    </Dialog>
  );
}

export function Folders({ snapshot }: { snapshot: Snapshot }) {
  const [adding, setAdding] = useState(false);
  const [granting, setGranting] = useState<FolderView | null>(null);
  const [checking, setChecking] = useState(false);
  const canEdit = snapshot.caller.can_administer;

  const recheck = async () => {
    setChecking(true);
    try {
      await call({ type: "recheck_folders" });
    } catch (error) {
      toast("error", errorText(error));
    }
    setChecking(false);
  };
  const remove = async (id: number) => {
    try {
      await call({ type: "remove_folder", id });
      toast("success", t("Đã gỡ thư mục khỏi danh sách. Tệp trên đĩa không bị xóa."));
    } catch (error) {
      toast("error", errorText(error));
    }
  };

  return (
    <section className="page">
      <header className="page-head">
        <h1>{t("Thư mục")}</h1>
        <div className="page-actions">
          <Button icon={<RefreshCw size={15} />} busy={checking} onClick={recheck}>{t("Kiểm tra lại")}</Button>
          <Button variant="primary" icon={<FolderPlus size={15} />} disabled={!canEdit} onClick={() => setAdding(true)}>{t("Thêm thư mục")}</Button>
        </div>
      </header>
      <p className="page-note">
        {t("Dịch vụ truy cập thư mục bằng tài khoản Windows")} <span className="mono">{snapshot.status.service_account}</span>{t(". Tình trạng bên dưới là quyền NTFS thực tế của tài khoản đó.")}
      </p>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>{t("Đường dẫn Windows")}</th>
              <th className="w-grants">{t("Tài khoản được cấp quyền")}</th>
              <th className="w-probe">{t("Tình trạng truy cập của dịch vụ")}</th>
              <th className="w-icon" />
            </tr>
          </thead>
          <tbody>
            {snapshot.folders.map((folder) => {
              const status = folderStatusText(folder.status);
              return (
                <tr key={folder.id}>
                  <td><PathText path={folder.path} /></td>
                  <td>
                    {folder.accounts.length === 0 ? (
                      <span className="muted">{t("Chưa cấp cho tài khoản nào")}</span>
                    ) : (
                      <span className="chips">
                        {folder.accounts.map((account) => (
                          <span key={account.id} className={`chip${account.enabled ? "" : " chip-off"}`}>
                            {account.username} · {ACCESS_LABEL[account.access]}
                          </span>
                        ))}
                      </span>
                    )}
                  </td>
                  <td>
                    <Badge tone={status.tone}>{status.label}</Badge>
                    {status.detail && <p className="cell-detail">{status.detail}</p>}
                    {(folder.status.state === "access_denied" || folder.status.state === "read_only") && (
                      <button type="button" className="link link-inline" onClick={() => setGranting(folder)}>{t("Cách cấp quyền cho dịch vụ")}</button>
                    )}
                  </td>
                  <td className="right">
                    <IconButton label={t("Gỡ thư mục khỏi danh sách")} disabled={!canEdit || folder.accounts.length > 0} onClick={() => remove(folder.id)}>
                      <Trash2 size={16} />
                    </IconButton>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        {snapshot.folders.length === 0 && <Empty title={t("Chưa có thư mục chia sẻ")}>{t("Thêm một thư mục Windows rồi cấp cho tài khoản với quyền Chỉ đọc hoặc Đọc/Ghi.")}</Empty>}
      </div>
      {adding && <AddFolderDialog onClose={() => setAdding(false)} />}
      {granting && <GrantDialog folder={granting} snapshot={snapshot} onClose={() => setGranting(null)} />}
    </section>
  );
}
