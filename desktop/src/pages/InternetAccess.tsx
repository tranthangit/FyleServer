// Kết nối từ Internet: hỏi router của mạng này địa chỉ WAN và mở cổng chuyển tiếp cho SFTP.

import { useState } from "react";
import { Badge, Button, CopyButton, Dialog, Notice } from "../components/ui";
import { type FirewallInfo, getBridge, type InternetStatus } from "../lib/bridge";
import { t } from "../lib/i18n";
import { toast } from "../lib/store";

export function InternetAccess({ port, firewall }: { port: number; firewall: FirewallInfo | null }) {
  const [status, setStatus] = useState<InternetStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [confirmOpen, setConfirmOpen] = useState(false);

  const check = async () => {
    setBusy(true);
    try {
      setStatus(await (await getBridge()).internetStatus(port));
    } catch (failure) {
      toast("error", String(failure));
    }
    setBusy(false);
  };
  const act = async (action: "open" | "close") => {
    setConfirmOpen(false);
    setBusy(true);
    try {
      await (await getBridge()).internetAction(action, port);
      toast("success", action === "open" ? t("Router đã mở cổng {0}", port) : t("Router đã đóng cổng {0}", port));
    } catch (failure) {
      toast("error", String(failure));
    }
    await check();
  };

  const reachable = status?.reach === "public";
  const address = reachable && status.external_address ? `sftp://${status.external_address}${port === 22 ? "" : `:${port}`}` : null;

  return (
    <div className="card group">
      <h2 className="group-title">{t("Kết nối từ Internet")}</h2>
      <div className="row-between">
        {status === null ? (
          <Badge tone="muted">{t("Chưa kiểm tra")}</Badge>
        ) : !reachable ? (
          <Badge tone="warn">{t("Chưa kết nối được từ xa")}</Badge>
        ) : status.port_open ? (
          <Badge tone="ok">{t("Router đang mở cổng {0}", port)}</Badge>
        ) : (
          <Badge tone="muted">{t("Router chưa mở cổng {0}", port)}</Badge>
        )}
        <div className="button-row">
          <Button busy={busy} onClick={check}>{t("Kiểm tra")}</Button>
          {reachable && !status.port_open && <Button disabled={busy} onClick={() => setConfirmOpen(true)}>{t("Mở cổng trên router")}</Button>}
          {reachable && status.port_open && <Button disabled={busy} onClick={() => act("close")}>{t("Đóng cổng trên router")}</Button>}
        </div>
      </div>
      {reachable && status.port_open && address && (
        <div className="connection-address">
          <span className="label">{t("Người ở xa kết nối bằng địa chỉ này:")}</span>
          <span className="address-row">
            <code className="mono address">{address}</code>
            <CopyButton text={address} what={t("địa chỉ kết nối")} />
          </span>
        </div>
      )}
      {reachable && status.port_open && firewall && firewall.scope !== "any" && (
        <Notice tone="warn">{t("Tường lửa Windows chưa cho phép kết nối từ ngoài mạng LAN nên người ở xa vẫn bị chặn. Chọn “Cho phép mọi mạng” ở mục Tường lửa Windows.")}</Notice>
      )}
      {reachable && !status.port_open && (
        <p>{t("Địa chỉ công cộng của mạng này là {0}. Mở cổng {1} trên router để người ở xa kết nối được.", status.external_address ?? "", port)}</p>
      )}
      {reachable && status.port_taken_by && (
        <Notice tone="warn">{t("Cổng {0} trên router đang được chuyển tiếp về máy {1}. Hãy đổi cổng SFTP hoặc gỡ cổng chuyển tiếp đó trên router.", port, status.port_taken_by)}</Notice>
      )}
      {status?.reach === "carrier_nat" && (
        <Notice tone="warn">{t("Router báo địa chỉ WAN là {0}: nhà mạng đang dùng chung địa chỉ cho nhiều khách hàng (CGNAT), nên người ở xa không kết nối thẳng vào máy này được, kể cả khi mở cổng. Hãy xin nhà mạng một địa chỉ IPv4 công cộng, hoặc dùng mạng riêng ảo như Tailscale.", status.external_address ?? "")}</Notice>
      )}
      {status?.reach === "double_nat" && (
        <Notice tone="warn">{t("Router báo địa chỉ WAN là {0}, một địa chỉ nội bộ: phía trước còn một router khác. Hãy mở cổng trên cả router đó, hoặc chuyển một trong hai sang chế độ cầu nối (bridge).", status.external_address ?? "")}</Notice>
      )}
      {status?.reach === "no_upnp" && (
        <Notice tone="info">{t("Không hỏi được router (router không hỗ trợ UPnP hoặc UPnP đang tắt). Hãy tự mở cổng {0} (TCP) trên router về máy này và xem địa chỉ WAN trong trang quản trị router.", port)}</Notice>
      )}
      <p className="field-hint">{t("FyleServer hỏi router của mạng này qua UPnP, không gọi dịch vụ nào trên Internet. Chỉ cổng SFTP được mở; FTP và FTPS không được mở ra Internet ở đây.")}</p>
      {confirmOpen && (
        <Dialog
          title={t("Mở cổng {0} trên router?", port)}
          width={480}
          onClose={() => setConfirmOpen(false)}
          footer={
            <>
              <Button onClick={() => setConfirmOpen(false)}>{t("Hủy")}</Button>
              <Button variant="primary" onClick={() => act("open")}>{t("Mở cổng trên router")}</Button>
            </>
          }
        >
          <p>{t("Router sẽ chuyển mọi kết nối từ Internet tới cổng {0} về máy này. Máy chủ sẽ bị dò mật khẩu liên tục: chỉ nên mở khi mọi tài khoản dùng mật khẩu mạnh hoặc khóa SSH.", port)}</p>
        </Dialog>
      )}
    </div>
  );
}
