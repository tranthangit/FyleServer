// Dữ liệu mẫu CHỈ dùng khi xem trước giao diện bằng trình duyệt ở chế độ phát triển.
// Bản phát hành không bao giờ nạp tệp này (xem bridge.ts).

import type { Bridge } from "./bridge";
import type { ConnectionInfo, HistoryEntry, Request, Response, ServiceEvent, Snapshot } from "./types";

const now = Date.now();
const MB = 1024 * 1024;

const snapshot: Snapshot = {
  seq: 0,
  caller: { user: "MAY-TINH\\quantri", is_admin: true, can_administer: true },
  status: {
    version: "0.1.0",
    run_mode: "console",
    pid: 4242,
    started_at_ms: now - 3_600_000,
    data_dir: "C:\\ProgramData\\FyleServer",
    log_dir: "C:\\ProgramData\\FyleServer\\logs",
    service_account: "NT AUTHORITY\\LOCAL SERVICE",
    host_key: {
      algorithm: "ssh-ed25519",
      fingerprint_sha256: "SHA256:Ya9AJpSZIyGEyDZyAB1UQ4cc/pW0Bpu3oJFNASqyLMw",
      public_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEPT2fQ8HedP8Oe0dSXcihTM1kbmc5+4+Ll5J1utgigU",
    },
    listener: {
      state: "running",
      bound_address: "0.0.0.0:2222",
      port: 2222,
      connect_hosts: [
        { address: "192.168.1.17", interface: "Wi-Fi", primary: true },
        { address: "172.24.96.1", interface: "vEthernet (WSL)", primary: false },
      ],
      since_ms: now - 1_800_000,
      error: null,
      draining_sessions: 0,
      draining_transfers: 0,
    },
    ftp: {
      state: "running",
      mode: "tls_optional",
      bound_address: "0.0.0.0:21",
      port: 21,
      error: null,
      certificate: { fingerprint_sha256: "3f:9a:5c:1e:77:b2:04:d8:6b:aa:13:e9:50:c4:2d:8f:71:0e:96:3b:a5:6c:d2:48:1f:e0:7a:93:bc:25:64:de", subject: "FyleServer", issuer: "FyleServer", not_after_ms: Date.now() + 9 * 365 * 86_400_000, self_signed: true },
      implicit_port: null,
      implicit_error: null,
    },
    settings: {
      listen_address: "0.0.0.0",
      port: 2222,
      start_with_windows: true,
      max_connections: 50,
      idle_timeout_secs: 900,
      login_max_failures: 5,
      login_lockout_secs: 300,
      ftp_mode: "tls_optional",
      ftp_port: 21,
      ftp_passive_min: 50000,
      ftp_passive_max: 50099,
      ftps_implicit: false,
      ftps_implicit_port: 990,
      hook_command: "",
      hook_url: "",
    },
  },
  accounts: [
    { id: 1, username: "ketoan", enabled: true, folder_id: 1, folder_path: "D:\\Chia sẻ\\Kế toán", access: "read_write", created_at_ms: now - 86_400_000, password_changed_at_ms: now - 86_400_000, last_login_at_ms: now - 120_000, keys: [{ id: 1, algorithm: "ssh-ed25519", fingerprint: "SHA256:yZgvAC294f0vpSDh1oYnljyEGvdqu4bjvCVRzWOcZ+c", comment: "an@may-van-phong", added_at_ms: now - 3_600_000 }], limits: { expires_at_ms: null, allowed_ips: "", max_upload_bps: null, max_download_bps: null, quota_bytes: null }, quota_used_bytes: null, guest: false, mounts: [] },
    { id: 2, username: "kho", enabled: true, folder_id: 2, folder_path: "D:\\Chia sẻ\\Kho hàng\\Báo cáo tồn kho hằng tháng\\Năm 2026\\Quý 4", access: "read_only", created_at_ms: now - 86_400_000, password_changed_at_ms: now - 86_400_000, last_login_at_ms: null, keys: [], limits: { expires_at_ms: now + 5 * 86_400_000, allowed_ips: "192.168.1.0/24", max_upload_bps: null, max_download_bps: 512 * 1024, quota_bytes: 5 * 1024 ** 3 }, quota_used_bytes: 1.2 * 1024 ** 3, guest: false, mounts: [] },
    { id: 3, username: "thuctap", enabled: false, folder_id: 3, folder_path: "E:\\Tạm", access: "read_only", created_at_ms: now - 86_400_000, password_changed_at_ms: now - 86_400_000, last_login_at_ms: null, keys: [], limits: { expires_at_ms: null, allowed_ips: "", max_upload_bps: null, max_download_bps: null, quota_bytes: null }, quota_used_bytes: null, guest: false, mounts: [] },
  ],
  folders: [
    { id: 1, path: "D:\\Chia sẻ\\Kế toán", accounts: [{ id: 1, username: "ketoan", access: "read_write", enabled: true }], status: { state: "ok", can_read: true, can_write: true, message: null, os_code: null, checked_at_ms: now, disk: { total_bytes: 512 * 1024 * MB, free_bytes: 118 * 1024 * MB } } },
    { id: 2, path: "D:\\Chia sẻ\\Kho hàng\\Báo cáo tồn kho hằng tháng\\Năm 2026\\Quý 4", accounts: [{ id: 2, username: "kho", access: "read_only", enabled: true }], status: { state: "read_only", can_read: true, can_write: false, message: "Access is denied. (os error 5)", os_code: 5, checked_at_ms: now, disk: { total_bytes: 512 * 1024 * MB, free_bytes: 118 * 1024 * MB } } },
    { id: 3, path: "E:\\Tạm", accounts: [{ id: 3, username: "thuctap", access: "read_only", enabled: false }], status: { state: "not_found", can_read: false, can_write: false, message: "The system cannot find the path specified. (os error 3)", os_code: 3, checked_at_ms: now, disk: null } },
  ],
  live: {
    pending_uploads: 1,
    blocked: [{ address: "192.168.1.77", remaining_secs: 240 }],
    sessions: [
      { id: 7, protocol: "sftp", client_addr: "192.168.1.42:51822", client_software: "SSH-2.0-WinSCP_release_6.5", connected_at_ms: now - 300_000, account_id: 1, username: "ketoan", open_transfers: 2 },
      { id: 8, protocol: "ftps", client_addr: "192.168.1.60:60114", client_software: "FileZilla", connected_at_ms: now - 60_000, account_id: 2, username: "kho", open_transfers: 1 },
    ],
    transfers: [
      { id: 31, protocol: "sftp", session_id: 7, account_id: 1, username: "ketoan", client_addr: "192.168.1.42:51822", direction: "upload", path: "/Sổ sách/Bảng lương tháng 11.xlsx", file_name: "Bảng lương tháng 11.xlsx", total_bytes: null, start_offset: 0, position: 18 * MB, bytes: 18 * MB, speed_bps: 4.2 * MB, started_at_ms: now - 5000 },
      { id: 32, protocol: "sftp", session_id: 7, account_id: 1, username: "ketoan", client_addr: "192.168.1.42:51822", direction: "download", path: "/Lưu trữ/sao-luu-2026-11.zip", file_name: "sao-luu-2026-11.zip", total_bytes: 840 * MB, start_offset: 0, position: 310 * MB, bytes: 310 * MB, speed_bps: 11.6 * MB, started_at_ms: now - 30_000 },
      { id: 33, protocol: "ftps", session_id: 8, account_id: 2, username: "kho", client_addr: "192.168.1.60:60114", direction: "download", path: "/Tồn kho tháng 11.pdf", file_name: "Tồn kho tháng 11.pdf", total_bytes: 6 * MB, start_offset: 0, position: 5.4 * MB, bytes: 5.4 * MB, speed_bps: 900 * 1024, started_at_ms: now - 6000 },
    ],
  },
};

const history: HistoryEntry[] = [
  { id: 30, protocol: "sftp", session_id: "7", account_id: 1, username: "ketoan", client_addr: "192.168.1.42:51822", direction: "upload", path: "/Hóa đơn/HĐ-0098.pdf.filepart", file_name: "HĐ-0098.pdf", renamed_to: "/Hóa đơn/HĐ-0098.pdf", real_path: "D:\\Chia sẻ\\Kế toán\\Hóa đơn\\HĐ-0098.pdf", total_bytes: null, start_offset: 0, bytes: 2.4 * MB, started_at_ms: now - 600_000, finished_at_ms: now - 598_000, status: "completed", reason_code: null, reason: null, avg_speed_bps: 1.2 * MB },
  { id: 29, protocol: "sftp", session_id: "6", account_id: 1, username: "ketoan", client_addr: "192.168.1.42:51790", direction: "upload", path: "/Video/đào tạo.mp4", file_name: "đào tạo.mp4", renamed_to: null, real_path: "D:\\Chia sẻ\\Kế toán\\Video\\đào tạo.mp4", total_bytes: null, start_offset: 0, bytes: 412 * MB, started_at_ms: now - 4_000_000, finished_at_ms: now - 3_900_000, status: "interrupted", reason_code: "connection_lost", reason: "Connection closed before the client closed the file", avg_speed_bps: 4.1 * MB },
  { id: 28, protocol: "sftp", session_id: "5", account_id: 2, username: "kho", client_addr: "192.168.1.60:60001", direction: "upload", path: "/nhập.xlsx", file_name: "nhập.xlsx", renamed_to: null, real_path: "D:\\Chia sẻ\\Kho hàng\\nhập.xlsx", total_bytes: null, start_offset: 0, bytes: 0.3 * MB, started_at_ms: now - 90_000_000, finished_at_ms: now - 89_999_000, status: "failed", reason_code: "disk_full", reason: "There is not enough space on the disk. (os error 112)", avg_speed_bps: 300_000 },
];

export function createMockBridge(): Bridge {
  const connection: ConnectionInfo = { state: "connected", message: null, caller: snapshot.caller, server_version: "0.1.0", elevated: true, pipe: "preview" };
  const eventHandlers = new Set<(seq: number, event: ServiceEvent) => void>();
  let seq = 0;
  const emit = (event: ServiceEvent) => eventHandlers.forEach((handler) => handler(++seq, event));
  window.setInterval(() => {
    snapshot.live = {
      ...snapshot.live,
      transfers: snapshot.live.transfers.map((transfer) => {
        const step = transfer.speed_bps * 0.5;
        const limit = transfer.total_bytes ?? Number.MAX_SAFE_INTEGER;
        const position = transfer.position + step >= limit ? 0 : transfer.position + step;
        return { ...transfer, position, bytes: position };
      }),
    };
    emit({ type: "live", live: snapshot.live });
  }, 500);

  const emitStatus = () => emit({ type: "status", status: snapshot.status });
  const request = async (req: Request): Promise<Response> => {
    switch (req.type) {
      case "get_snapshot":
        return { type: "snapshot", snapshot };
      case "list_history":
        return { type: "history", entries: history.filter((entry) => !req.status || entry.status === req.status), has_more: false };
      case "list_interfaces":
        return { type: "interfaces", interfaces: [
          { name: "Wi-Fi", address: "192.168.1.17", is_loopback: false, has_gateway: true, is_ipv6: false },
          { name: "Loopback", address: "127.0.0.1", is_loopback: true, has_gateway: false, is_ipv6: false },
        ] };
      case "stop_listener":
        snapshot.status = { ...snapshot.status, listener: { ...snapshot.status.listener, state: "stopped", bound_address: null, port: null, connect_hosts: [] } };
        emitStatus();
        return { type: "status", status: snapshot.status };
      case "start_listener":
        snapshot.status = { ...snapshot.status, listener: { ...snapshot.status.listener, state: "running", bound_address: "0.0.0.0:2222", port: 2222, connect_hosts: [{ address: "192.168.1.17", interface: "Wi-Fi", primary: true }] } };
        emitStatus();
        return { type: "status", status: snapshot.status };
      case "update_settings":
        snapshot.status = { ...snapshot.status, settings: req.settings };
        emitStatus();
        return { type: "settings_saved", status: snapshot.status, listener_rebound: false };
      case "traffic_stats": {
        const today = new Date().setHours(0, 0, 0, 0);
        const days = Array.from({ length: req.days }, (_, index) => {
          const wave = Math.abs(Math.sin(index * 1.7)) * 900 * 1024 * 1024;
          return { day_start_ms: today - (req.days - 1 - index) * 86_400_000, upload_bytes: Math.round(wave), download_bytes: Math.round(wave * 0.45), transfers: 3 + (index % 5) };
        });
        return { type: "traffic", traffic: { days, accounts: [
          { username: "ketoan", upload_bytes: 6.2 * 1024 ** 3, download_bytes: 1.4 * 1024 ** 3, transfers: 48 },
          { username: "kho", upload_bytes: 2.1 * 1024 ** 3, download_bytes: 2.9 * 1024 ** 3, transfers: 31 },
        ] } };
      }
      case "check_folder":
        return { type: "folder_status", status: { state: "ok", can_read: true, can_write: true, message: null, os_code: null, checked_at_ms: Date.now(), disk: null } };
      default:
        return { type: "done" };
    }
  };

  return {
    preview: true,
    connection: async () => connection,
    request,
    onConnection: async () => () => undefined,
    onEvent: async (handler) => {
      eventHandlers.add(handler);
      return () => eventHandlers.delete(handler);
    },
    pickFolder: async () => "D:\\Chia sẻ\\Thư mục mới",
    serviceAction: async () => undefined,
    firewallStatus: async () => ({ rule_present: false, scope: "none" as const, networks: [], blocked_networks: [] }),
    internetStatus: async (port) => ({ reach: "public" as const, external_address: "113.161.20.5", local_address: "192.168.1.24", port, port_open: false, port_taken_by: null, detail: null }),
    internetAction: async () => undefined,
    relaunchAsAdmin: async () => undefined,
    openFolder: async () => undefined,
    setTrayState: async () => undefined,
    // Bản xem trước trong trình duyệt: tải tệp xuống thay cho hộp thoại lưu của Windows.
    saveTextFile: async (suggestedName, contents) => {
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob([contents]));
      link.download = suggestedName;
      link.click();
      URL.revokeObjectURL(link.href);
      return suggestedName;
    },
    openTextFile: async () => null,
    notify: async () => undefined,
    onTrayToggle: async () => () => undefined,
  };
}
