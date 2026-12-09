import { Unplug } from "lucide-react";
import { useState } from "react";
import { Button, Dialog, Empty, IconButton } from "../components/ui";
import { formatWhen } from "../lib/format";
import { PROTOCOL_LABEL, errorText } from "../lib/messages";
import { call, toast } from "../lib/store";
import type { SessionView, Snapshot } from "../lib/types";
import { t, tc } from "../lib/i18n";

/** Các phiên đang kết nối, kèm nút ngắt từng phiên. */
export function SessionsTable({ snapshot }: { snapshot: Snapshot }) {
  const [confirm, setConfirm] = useState<SessionView | null>(null);
  const canEdit = snapshot.caller.can_administer;
  const disconnect = async (session: SessionView) => {
    setConfirm(null);
    try {
      await call({ type: "disconnect_session", id: session.id });
      toast("success", t("Đã ngắt phiên"));
    } catch (error) {
      toast("error", errorText(error));
    }
  };
  const sessions = snapshot.live.sessions;
  return (
    <div className="table-wrap">
      <table className="table">
        <thead>
          <tr>
            <th>{t("Máy khách")}</th>
            <th className="w-account">{tc("một", "Tài khoản")}</th>
            <th className="w-access">{t("Giao thức")}</th>
            <th className="w-time">{t("Kết nối lúc")}</th>
            <th className="w-size right">{t("Đang truyền")}</th>
            <th className="w-icon"><span className="sr-only">{t("Thao tác")}</span></th>
          </tr>
        </thead>
        <tbody>
          {sessions.map((session) => (
            <tr key={session.id}>
              <td className="cell-main" title={session.client_software}>
                <span className="mono">{session.client_addr}</span>
                {session.client_software && <span className="muted session-software"> {session.client_software}</span>}
              </td>
              <td>{session.username ?? <span className="muted">{t("Chưa đăng nhập")}</span>}</td>
              <td>{PROTOCOL_LABEL[session.protocol] ?? session.protocol}</td>
              <td className="num">{formatWhen(session.connected_at_ms)}</td>
              <td className="num right">{t("{0} tệp", session.open_transfers)}</td>
              <td className="actions">
                <IconButton
                  label={t("Ngắt phiên {0} của {1}", session.id, session.username ?? session.client_addr)}
                  disabled={!canEdit}
                  onClick={() => (session.open_transfers > 0 ? setConfirm(session) : void disconnect(session))}
                >
                  <Unplug size={16} />
                </IconButton>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {sessions.length === 0 && <Empty title={t("Không có phiên nào đang kết nối")}>{t("Máy khách đang kết nối qua SFTP, FTP hoặc FTPS sẽ hiện ở đây.")}</Empty>}
      {confirm && (
        <Dialog
          title={t("Ngắt phiên")}
          onClose={() => setConfirm(null)}
          footer={
            <>
              <Button onClick={() => setConfirm(null)}>{t("Hủy")}</Button>
              <Button variant="danger" onClick={() => void disconnect(confirm)}>{t("Ngắt phiên")}</Button>
            </>
          }
        >
          <p>
            {t("Phiên của")} <strong>{confirm.username ?? confirm.client_addr}</strong> {t("đang truyền")} <strong>{t("{0} tệp", confirm.open_transfers)}</strong>{t(". Ngắt phiên sẽ dừng các tệp đó ngay: tệp đang tải lên được giữ ở dạng dở để máy khách tiếp tục sau, tệp đang tải xuống bị ghi là Bị ngắt.")}
          </p>
        </Dialog>
      )}
    </div>
  );
}
