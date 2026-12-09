// Chuỗi tiếng Việt cho mã lỗi, trạng thái và lý do do service trả về.

import type { FolderStatus, HistoryEntry, IpcError, ListenerError } from "./types";
import { t } from "./i18n";

const ERRORS: Record<string, string> = {
  not_admin: t("Thao tác này cần quyền quản trị. Hãy mở FyleServer bằng quyền quản trị."),
  not_connected: t("Không kết nối được tới dịch vụ FyleServer."),
  username_invalid: t("Tên đăng nhập gồm 1–32 ký tự: chữ không dấu, số, dấu chấm, gạch dưới hoặc gạch ngang; bắt đầu bằng chữ hoặc số."),
  username_taken: t("Tên đăng nhập này đã được dùng."),
  password_too_short: t("Mật khẩu cần ít nhất 8 ký tự."),
  password_too_long: t("Mật khẩu quá dài."),
  account_not_found: t("Tài khoản không còn tồn tại."),
  guest_duration_invalid: t("Thời hạn của tài khoản khách phải từ 1 phút tới 90 ngày."),
  mount_name_invalid: t("Tên thư mục không hợp lệ. Dùng tên như một tên thư mục của Windows, tối đa 64 ký tự, không chứa \\ / : * ? \" < > |."),
  mount_name_taken: t("Tên này đã được dùng cho một thư mục bổ sung khác của tài khoản."),
  too_many_mounts: t("Mỗi tài khoản có tối đa 20 thư mục bổ sung."),
  certificate_invalid: t("Chứng chỉ hoặc khóa riêng không dùng được."),
  backup_invalid: t("Tệp này không phải bản sao lưu FyleServer hợp lệ, hoặc có nội dung không dùng được."),
  key_invalid: t("Đây không phải khóa công khai SSH hợp lệ. Hãy dán nội dung tệp .pub: một dòng bắt đầu bằng ssh-ed25519, ssh-rsa hoặc ecdsa-sha2-…"),
  key_is_private: t("Đây là khóa riêng. Chỉ dán khóa công khai (tệp .pub); khóa riêng phải được giữ kín trên máy khách."),
  key_unsupported: t("Loại khóa này không được hỗ trợ. Hãy dùng khóa Ed25519, ECDSA hoặc RSA."),
  key_too_weak: t("Khóa RSA phải dài ít nhất 2048 bit."),
  key_exists: t("Tài khoản đã có khóa này."),
  key_limit: t("Tài khoản đã đạt số khóa tối đa (20)."),
  key_not_found: t("Khóa này đã được gỡ."),
  folder_path_invalid: t("Đường dẫn thư mục không hợp lệ. Hãy nhập đường dẫn đầy đủ, ví dụ D:\\Chia sẻ."),
  folder_not_found: t("Thư mục không tồn tại."),
  folder_in_use: t("Thư mục đang được cấp cho tài khoản nên chưa gỡ được."),
  folder_exists: t("Thư mục này đã có trong danh sách."),
  port_in_use: t("Cổng đang được chương trình khác sử dụng."),
  address_unavailable: t("Địa chỉ lắng nghe không còn trên máy này."),
  bind_denied: t("Windows không cho phép dùng cổng này (cổng nằm trong dải được hệ thống dành riêng)."),
  listener_failed: t("Không bật được máy chủ."),
  listener_busy: t("Máy chủ đang dừng, vui lòng đợi hoặc chọn dừng ngay."),
  session_not_found: t("Phiên này đã ngắt kết nối."),
  settings_invalid: t("Giá trị cài đặt không hợp lệ."),
};

const SETTINGS_FIELDS: Record<string, string> = {
  listen_address: t("Địa chỉ lắng nghe không thuộc giao diện mạng nào đang hoạt động trên máy này."),
  port: t("Cổng phải nằm trong khoảng 1–65535."),
  max_connections: t("Số kết nối tối đa phải từ 1 đến 1000."),
  idle_timeout_secs: t("Thời gian chờ khi rảnh phải từ 30 giây đến 24 giờ."),
  login_max_failures: t("Số lần đăng nhập sai tối đa là 100."),
  login_lockout_secs: t("Thời gian khóa phải từ 10 giây đến 24 giờ."),
  ftp_port: t("Cổng FTP phải nằm trong khoảng 1–65535 và khác cổng SFTP."),
  ftps_implicit_port: t("Cổng FTPS ngầm định phải nằm trong khoảng 1–65535, khác cổng SFTP, cổng FTP và nằm ngoài dải cổng dữ liệu."),
  ftp_passive_min: t("Dải cổng dữ liệu phải bắt đầu từ 1024 trở lên, kết thúc sau cổng đầu và không chứa cổng SFTP hay cổng FTP."),
  ftp_passive_max: t("Dải cổng dữ liệu cần ít nhất 10 cổng."),
  hook_command: t("Dòng lệnh không hợp lệ: kiểm tra dấu nháy kép và độ dài (tối đa 1000 ký tự)."),
  hook_url: t("Địa chỉ webhook phải bắt đầu bằng http:// hoặc https://, không kèm tên đăng nhập."),
};

const LIMITS_FIELDS: Record<string, string> = {
  allowed_ips: t("Nhập địa chỉ IP hoặc dải CIDR, ngăn cách bằng dấu phẩy, ví dụ 192.168.1.0/24, 10.0.0.5 (tối đa 50 mục)."),
  max_upload_bps: t("Giới hạn tốc độ phải từ 1 KB/giây trở lên."),
  max_download_bps: t("Giới hạn tốc độ phải từ 1 KB/giây trở lên."),
  quota_bytes: t("Hạn mức dung lượng phải từ 1 MB trở lên."),
  expires_at_ms: t("Thời điểm hết hạn phải ở tương lai."),
};

function holderText(message: string): string {
  const match = message.match(/in use by (.+?), PID (\d+)\)/) ?? message.match(/in use by PID (\d+)\)/);
  if (!match) return "";
  return match.length === 3 ? t(" Đang giữ cổng: {0} (PID {1}).", match[1], match[2]) : t(" Đang giữ cổng: PID {0}.", match[1]);
}

export function errorText(error: unknown): string {
  const ipc = error as Partial<IpcError> | null;
  if (!ipc || typeof ipc.code !== "string") return String(error);
  if (ipc.code === "settings_invalid" && ipc.field && SETTINGS_FIELDS[ipc.field]) return SETTINGS_FIELDS[ipc.field]!;
  if (ipc.code === "limits_invalid" && ipc.field && LIMITS_FIELDS[ipc.field]) {
    // Service nêu mục không đọc được trong dấu `…`.
    const entry = ipc.field === "allowed_ips" ? ipc.message?.match(/`(.+?)`/)?.[1] : undefined;
    return entry ? t("“{0}” không phải địa chỉ IP hay dải CIDR. {1}", entry, LIMITS_FIELDS[ipc.field]) : LIMITS_FIELDS[ipc.field]!;
  }
  const known = ERRORS[ipc.code];
  if (ipc.code === "port_in_use") return `${known}${holderText(ipc.message ?? "")}`;
  return known ?? ipc.message ?? t("Đã xảy ra lỗi.");
}

export function listenerErrorText(error: ListenerError): string {
  const where = `${error.address}:${error.port}`;
  switch (error.code) {
    case "port_in_use": {
      const holder = error.holder
        ? t(" bởi {0} (PID {1})", error.holder.process_name ?? t("tiến trình"), error.holder.pid)
        : t(" bởi chương trình khác");
      return t("Cổng {0} đang được dùng{1}. Hãy đổi cổng trong Cài đặt hoặc tắt chương trình đó.", error.port, holder);
    }
    case "address_unavailable":
      return t("Địa chỉ {0} không còn trên máy này. Hãy chọn địa chỉ khác trong Cài đặt.", error.address);
    case "access_denied":
      return t("Windows không cho phép lắng nghe tại {0}. Cổng có thể nằm trong dải hệ thống dành riêng.", where);
    case "invalid_address":
      return t("Địa chỉ lắng nghe \"{0}\" không hợp lệ.", error.address);
    default:
      return t("Không bật được máy chủ tại {0}: {1}", where, error.message);
  }
}

export const ACCESS_LABEL = { read_only: t("Chỉ đọc"), read_write: t("Đọc/Ghi") } as const;
export const PROTOCOL_LABEL: Record<string, string> = { sftp: "SFTP", ftp: "FTP", ftps: "FTPS" };
export const DIRECTION_LABEL = { upload: t("Tải lên"), download: t("Tải xuống") } as const;
export const STATUS_LABEL = { active: t("Đang truyền"), completed: t("Thành công"), interrupted: t("Bị ngắt"), failed: t("Thất bại") } as const;

const REASONS: Record<string, string> = {
  connection_lost: t("Mất kết nối trước khi máy khách đóng tệp."),
  closed_early: t("Máy khách dừng trước khi tải hết tệp."),
  aborted: t("Máy khách hủy lượt truyền."),
  server_stopped: t("Máy chủ được quản trị viên dừng."),
  service_stopped: t("Dịch vụ dừng trong lúc đang truyền."),
  admin_disconnected: t("Phiên bị quản trị viên ngắt."),
  account_disabled: t("Tài khoản bị vô hiệu hóa."),
  account_deleted: t("Tài khoản bị xóa."),
  account_changed: t("Cài đặt tài khoản thay đổi nên phiên bị ngắt."),
  account_expired: t("Tài khoản hết hạn."),
  quota_exceeded: t("Thư mục của tài khoản đã chạm hạn mức dung lượng."),
  idle_timeout: t("Phiên rảnh quá thời gian cho phép."),
  disk_full: t("Ổ đĩa của máy chủ đã đầy."),
  access_denied: t("Dịch vụ không có quyền NTFS trên tệp hoặc thư mục."),
  path_unavailable: t("Thư mục đích không còn truy cập được."),
  target_busy: t("Tệp đích đang được chương trình khác mở."),
  file_too_large: t("Tệp vượt quá giới hạn của hệ thống tệp."),
  permission_revoked: t("Quyền ghi bị thu hồi trong lúc tải lên."),
  publish_failed: t("Không đặt được tên cuối cho tệp sau khi tải lên."),
  io_error: t("Lỗi đọc/ghi trên máy chủ."),
};

export function reasonText(entry: HistoryEntry): string | null {
  if (!entry.reason_code) return null;
  return REASONS[entry.reason_code] ?? entry.reason ?? entry.reason_code;
}

export function folderStatusText(status: FolderStatus): { label: string; tone: "ok" | "warn" | "bad"; detail: string | null } {
  const os = status.message ? t("Windows báo: {0}", status.message) : null;
  switch (status.state) {
    case "ok":
      return { label: t("Đọc và ghi được"), tone: "ok", detail: null };
    case "read_only":
      return { label: t("Chỉ đọc được"), tone: "warn", detail: t("Dịch vụ không có quyền ghi NTFS. Tài khoản Đọc/Ghi sẽ không tải lên được.") };
    case "not_found":
      return { label: t("Không tồn tại"), tone: "bad", detail: t("Đường dẫn không còn trên máy này.") };
    case "access_denied":
      return { label: t("Thiếu quyền NTFS"), tone: "bad", detail: os ?? t("Tài khoản chạy dịch vụ bị từ chối truy cập.") };
    case "not_a_directory":
      return { label: t("Không phải thư mục"), tone: "bad", detail: null };
    default:
      return { label: t("Không truy cập được"), tone: "bad", detail: os };
  }
}
