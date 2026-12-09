import { Trash2 } from "lucide-react";
import { useState } from "react";
import { Button, CopyButton, Dialog, Field, IconButton } from "../components/ui";
import { getBridge } from "../lib/bridge";
import { formatWhen } from "../lib/format";
import { errorText } from "../lib/messages";
import { call, toast } from "../lib/store";
import type { AccountKeyView, AccountView, IpcError, Snapshot } from "../lib/types";
import { t } from "../lib/i18n";

const ALGORITHM_LABEL: Record<string, string> = {
  "ssh-ed25519": "Ed25519",
  "ssh-rsa": "RSA",
  "ecdsa-sha2-nistp256": "ECDSA P-256",
  "ecdsa-sha2-nistp384": "ECDSA P-384",
  "ecdsa-sha2-nistp521": "ECDSA P-521",
};

/** Các khóa SSH công khai được phép đăng nhập SFTP bằng một tài khoản. Thêm và gỡ có hiệu lực ngay. */
export function AccountKeysDialog({ account, snapshot, onClose }: { account: AccountView; snapshot: Snapshot; onClose: () => void }) {
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [disconnect, setDisconnect] = useState(false);
  const [error, setError] = useState<IpcError | null>(null);
  const sessions = snapshot.live.sessions.filter((session) => session.account_id === account.id).length;

  const add = async () => {
    setBusy(true);
    setError(null);
    try {
      await call({ type: "add_account_key", id: account.id, public_key: text });
      setText("");
      toast("success", t("Đã thêm khóa SSH cho {0}", account.username));
    } catch (failure) {
      setError(failure as IpcError);
    }
    setBusy(false);
  };
  const remove = async (key: AccountKeyView) => {
    try {
      const response = await call({ type: "remove_account_key", id: account.id, key_id: key.id, disconnect_sessions: disconnect && sessions > 0 });
      const cut = response.type === "account" ? response.disconnected_sessions : 0;
      toast("success", cut > 0 ? t("Đã gỡ khóa và ngắt {0} phiên", cut) : t("Đã gỡ khóa"));
    } catch (failure) {
      toast("error", errorText(failure));
    }
  };

  return (
    <Dialog title={t("Khóa SSH của {0}", account.username)} width={540} onClose={onClose} footer={<Button onClick={onClose}>{t("Đóng")}</Button>}>
      <p className="field-hint">{t("Máy khách giữ khóa riêng tương ứng sẽ đăng nhập SFTP được mà không cần mật khẩu. FTP và FTPS vẫn dùng mật khẩu.")}</p>
      {account.keys.length === 0 ? (
        <p className="key-empty">{t("Chưa có khóa nào. Tài khoản này chỉ đăng nhập được bằng mật khẩu.")}</p>
      ) : (
        <ul className="key-list">
          {account.keys.map((key) => (
            <li key={key.id} className="key-item">
              <div className="key-text">
                <span className="key-name">{ALGORITHM_LABEL[key.algorithm] ?? key.algorithm}{key.comment ? ` · ${key.comment}` : ""}</span>
                <span className="key-fingerprint">
                  <code className="mono" title={key.fingerprint}>{key.fingerprint}</code>
                  <CopyButton text={key.fingerprint} what={t("fingerprint của khóa")} />
                </span>
                <span className="muted num">{t("Thêm lúc {0}", formatWhen(key.added_at_ms))}</span>
              </div>
              <IconButton label={t("Gỡ khóa {0}", key.comment || key.fingerprint)} onClick={() => void remove(key)}><Trash2 size={16} /></IconButton>
            </li>
          ))}
        </ul>
      )}
      {account.keys.length > 0 && sessions > 0 && (
        <label className="check">
          <input type="checkbox" checked={disconnect} onChange={(event) => setDisconnect(event.target.checked)} />
          {t("Ngắt {0} phiên đang mở của tài khoản khi gỡ khóa", sessions)}
        </label>
      )}
      <Field
        label={t("Thêm khóa công khai")}
        error={error ? errorText(error) : null}
        hint={t("Dán nội dung tệp .pub của OpenSSH (ví dụ id_ed25519.pub) hoặc tệp khóa công khai PuTTYgen lưu ra. Không dán khóa riêng.")}
      >
        {(id) => (
          <textarea
            id={id}
            className="input mono key-input"
            rows={3}
            value={text}
            spellCheck={false}
            placeholder={t("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5… ten@may")}
            onChange={(event) => { setText(event.target.value); setError(null); }}
          />
        )}
      </Field>
      <div className="button-row">
        <Button variant="primary" busy={busy} disabled={!text.trim()} onClick={add}>{t("Thêm khóa")}</Button>
        <Button
          onClick={async () => {
            try {
              const file = await (await getBridge()).openTextFile({ name: t("Khóa công khai"), extensions: ["pub", "txt"] });
              if (file) {
                setText(file.contents.trim());
                setError(null);
              }
            } catch (failure) {
              toast("error", errorText(failure));
            }
          }}
        >
          {t("Chọn tệp khóa…")}
        </Button>
      </div>
    </Dialog>
  );
}
