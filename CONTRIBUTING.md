# Đóng góp cho FyleServer

Ghi chú cho người làm việc trong repo FyleServer (SFTP, FTPS & FTP Server for Windows): cấu trúc
mã, lệnh kiểm tra, các bẫy đã gặp và quy ước.

## Cấu trúc

| Thư mục | Crate | Vai trò |
| --- | --- | --- |
| `crates/shared` | `fyle-shared` | Kiểu dữ liệu và hợp đồng IPC (Named Pipe, khung JSON có độ dài) |
| `crates/server-core` | `fyle-core` | Sandbox tệp trên Windows, xác thực, tài khoản, SFTP, FTP/FTPS, registry phiên/truyền tệp |
| `crates/server-service` | `fyle-service` | `fyleserver-service.exe`: SQLite, listener, IPC, Windows Service, `ctl` |
| `desktop/src-tauri` | `fyle-desktop` | `FyleServer.exe`: vỏ Tauri 2, chỉ chuyển tiếp IPC |
| `desktop/src` | — | Giao diện React + TypeScript (tiếng Việt, có bản dịch tiếng Anh) |

Service là nguồn dữ liệu duy nhất. Desktop không được giữ bản sao trạng thái nghiệp vụ.

## Lệnh kiểm tra (chạy trước khi gửi thay đổi)

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cd desktop && pnpm install --frozen-lockfile && pnpm typecheck && pnpm build
node scripts/i18n_check.mjs                    # từ điển tiếng Anh đủ mục, đúng chỗ trống
python scripts/real_client_tests.py            # OpenSSH, psftp, WinSCP, fzsftp, curl, ftp.exe thật
node scripts/ui_e2e.mjs --profile debug        # cần `pnpm dev` đang chạy trong desktop/
node scripts/ui_e2e.mjs --profile release      # sau khi build bản release
```

Package manager của frontend là **pnpm** (`desktop/pnpm-lock.yaml`).

## Chạy khi phát triển

```
cargo run -p fyle-service -- console --data-dir .dev-data     # service ở chế độ console
cd desktop && pnpm tauri dev                                  # ứng dụng desktop
target\debug\fyleserver-service.exe ctl status                # dòng lệnh quản trị
```

- Chế độ console cho phép chính người dùng đã chạy tiến trình quản trị qua IPC. Chế độ
  Windows Service chỉ cho quản trị viên cục bộ đã nâng quyền.
- `FYLESERVER_PIPE` trỏ desktop và `ctl` sang pipe khác; `FYLESERVER_LOG` chỉnh mức log.
- Cổng 22 trên máy phát triển thường đã bị chiếm; mặc định của FyleServer là 2222.

## Bẫy đã gặp

- **Không khai báo `externalBin` trong `tauri.conf.json`.** `tauri-build` sẽ chép tệp trong
  `desktop/src-tauri/binaries/` đè lên `target/<profile>/fyleserver-service.exe` mỗi lần build
  desktop. Sidecar chỉ được thêm khi đóng gói qua `tauri.bundle.conf.json`
  (`scripts/build-installer.ps1`).
- `desktop/src-tauri/nsis/hooks.nsh` phải là UTF-8 **có BOM** (NSIS đọc tiếng Việt).
- Nếu một Windows Service đã được cài từ `target\release`, linker không ghi đè được tệp đang
  chạy. Đặt `CARGO_TARGET_DIR` sang thư mục khác (mọi kịch bản trong `scripts/` tôn trọng biến
  này) hoặc gỡ service trước khi build bản release.
- Khi thêm hoặc cập nhật phụ thuộc, ưu tiên bản đã phát hành ít nhất 7 ngày
  (`cargo update -p <tên> --precise <phiên bản>`), rồi chạy lại toàn bộ kiểm thử với `--locked`.
- Git Bash đổi `\.\pipe\...` thành `\.\pipe\...` khi truyền tham số; dùng PowerShell, Node
  hoặc Python để truyền tên pipe.
- Trong PowerShell, `pnpm ... -- --locked` bị shim `pnpm.ps1` nuốt mất `--`; gọi
  `node node_modules/@tauri-apps/cli/tauri.js` trực tiếp.
- Thứ tự khóa JSON của phản hồi IPC và của sự kiện có thể khác nhau: phía giao diện không
  so sánh bằng `JSON.stringify`.
- Vòng xử lý của `russh-sftp` chạy tuần tự. Kênh SSH phải được đọc liên tục
  (`channel_io::GuardedStream`), nếu không tải xuống có pipelining sẽ kẹt.
- Windows chỉ nhả một cổng lắng nghe sau khi vòng I/O xử lý xong việc đóng socket. Bind lại ngay
  cùng cổng có thể thất bại; `listener::bind` thử lại khi chính service còn giữ cổng.
- `russh` chỉ nhận khóa RSA của máy khách khi bật feature `rsa` (đã bật trong `Cargo.toml`).
- Kịch bản kiểm thử phải tắt cả cây tiến trình của máy khách (`taskkill /T`): `sftp.exe` chạy
  `ssh.exe`, và `ssh.exe` mới là bên giữ kết nối.
- curl của Windows (Schannel) đóng kết nối dữ liệu FTPS mà không gửi TLS close_notify. Máy chủ
  coi đó là hết dữ liệu nếu máy khách đã thật sự đóng kết nối (`peer_finished_uncleanly`).
- `tokio::sync::watch`: không giữ kết quả của `borrow()` trong lúc gọi `send_if_modified` trên
  cùng kênh, nếu không lời gọi tự khóa chết. Đọc ra biến trước rồi mới ghi.
- `target/debug` phình rất nhanh (hơn 30 GB sau nhiều lượt build). Lệnh
  `cargo clean -p fyle-service -p fyle-core -p fyle-shared -p fyle-desktop` giải phóng phần lớn
  mà không phải build lại các phụ thuộc. Kịch bản kiểm thử bị ngắt giữa chừng để lại thư mục
  `fyle-*` trong `%TEMP%`.
- Biến `OPENSSL_CONF` của máy có thể trỏ tới tệp không tồn tại: kịch bản kiểm thử tự tạo
  `openssl.cnf` tối thiểu. Với CA thử nghiệm, curl dùng Schannel cần `--ssl-no-revoke`.
- Hộp thoại mở/lưu tệp của Windows không lộ ô tên tệp qua UI Automation;
  `scripts/ui/pick_file.ps1` tìm ô đó bằng `EnumChildWindows` (mã 1001 khi lưu, 1148 khi mở).
- Ô `datetime-local` viết ngày theo ngôn ngữ hiển thị của Windows (có thể là tháng trước ngày),
  không theo ngôn ngữ của ứng dụng. Giao diện luôn nhắc lại giá trị bằng `formatDateLong`.
- `sftp -b` bật BatchMode nên không hỏi mật khẩu; kịch bản kiểm thử đưa lệnh qua stdin
  và dùng `SSH_ASKPASS`.

## Quy ước

- Giao diện theo phong cách thẻ trắng bo tròn trên nền xanh xám nhạt, nhấn xanh dương (biến màu ở
  đầu `desktop/src/styles/app.css`); thanh icon bên trái, Tổng quan có cột phải cho kết nối. Mọi ô
  trên Tổng quan phải hiển thị dữ liệu thật của service (thư mục, tệp đang truyền, dung lượng ổ
  đĩa, lịch sử gần nhất); không thêm phần tử trang trí không có chức năng.

- Chú thích và chuỗi giao diện bằng tiếng Việt; thông báo lỗi IPC (`IpcError.message`) bằng
  tiếng Anh và được giao diện dịch theo `code` (`desktop/src/lib/messages.ts`).
- Mọi chuỗi giao diện đi qua `t("…")` trong `desktop/src/lib/i18n.ts`: chuỗi tiếng Việt vừa là
  bản gốc vừa là khóa, bản dịch nằm trong `desktop/src/lib/en.ts`. Chỗ trống viết `{0}`, `{1}`;
  bản dịch dùng `{0|một|nhiều}` cho số ít và số nhiều. Khi tiếng Anh cần bản dịch khác nhau theo
  ngữ cảnh (“Thư mục” là “Folders” ở thanh điều hướng, “Folder” ở nhãn ô nhập) thì dùng
  `tc("ngữ cảnh", "…")` và khóa `chuỗi|ngữ cảnh`. Viết cả câu trong một lời gọi, không ghép từng
  mảnh. Sau khi thêm chuỗi, chạy `node scripts/i18n_check.mjs`.
- Ngôn ngữ được đọc một lần lúc tải trang (đổi ngôn ngữ thì giao diện tải lại), nên hằng số cấp
  mô-đun dùng `t()` được. Chuỗi do phần Rust của desktop tạo ra (menu khay, lỗi của lệnh) chọn
  ngôn ngữ bằng `lang::tr(vi, en)`.
- Ngày và số được định dạng trong `desktop/src/lib/format.ts` theo `locale()`; không viết cứng
  `"vi-VN"`.
- Màu chỉ lấy từ biến CSS ở đầu `app.css`. Giao diện tối đổi giá trị các biến đó trong
  `:root[data-theme="dark"]`; không viết màu cố định trong quy tắc mới.
- Không ghi mật khẩu hay khóa riêng vào log. Tên đăng nhập do máy khách gửi phải qua
  `printable_username` trước khi ghi log.
- Mọi truy cập tệp của máy khách đi qua `winfs::Sandbox` (mở tương đối theo handle, từ chối
  reparse point). Không dùng `std::fs` với đường dẫn ghép chuỗi cho dữ liệu của máy khách.
- Thay đổi lược đồ SQLite: thêm một phần tử mới vào `MIGRATIONS` trong
  `crates/server-service/src/db.rs`, không sửa phần tử đã phát hành.
- Thay đổi hợp đồng IPC: sửa `crates/shared` **và** `desktop/src/lib/types.ts`; tăng
  `PROTOCOL_VERSION` nếu không tương thích ngược.
- Mọi giao thức dùng chung `crates/server-core/src/fileops.rs` cho thao tác tệp (tải lên qua tệp
  tạm, tải dở, quyền ghi độc quyền, tên bị ẩn). Không viết lại các quy tắc đó trong `sftp.rs` hay
  `ftp/`; thêm quy tắc mới vào `fileops.rs` để cả hai cùng có.
- Đăng nhập của mọi giao thức đi qua `Core::verify_login`.
- Đường dẫn của máy khách được đổi thành nơi đặt tệp bằng `Account::place` (thư mục chính hoặc
  một thư mục bổ sung); `fileops` nhận `&Place` và kiểm quyền theo đúng thư mục đó. Không tạo
  `Sandbox` thẳng từ `account.root` trong mã giao thức. Hạn mức dung lượng tính gộp mọi thư mục
  của tài khoản, kể cả tệp đang tải lên.
- FTP: một tệp tải lên chỉ được công bố khi máy khách đã đóng kết nối dữ liệu và kết nối điều
  khiển còn sống. Máy chủ TLS phải cho phép nối lại phiên nhiều lần (vé không trạng thái trong
  `tlscert.rs`): FileZilla từ chối truyền nếu kết nối dữ liệu không nối lại phiên của kết nối
  điều khiển.
- `FtpEndpoint` giữ hai cổng: cổng FTP thường và cổng FTPS ngầm định. `sync` xử lý cả hai và cho
  biết cổng nào lỗi; lỗi của cổng này không được làm cổng kia ngừng phục vụ.
- Quy tắc tường lửa có hai phạm vi, mỗi phạm vi một tên quy tắc (`firewall.rs`); trạng thái
  được suy ra từ việc quy tắc nào có mặt, không đọc đầu ra bị dịch của `netsh`. Địa chỉ công
  cộng chỉ được hỏi từ router qua UPnP (`internet.rs`); không gọi dịch vụ “IP của tôi” nào
  trên Internet. Chỉ cổng SFTP được mở trên router.
- Hành động sau tải lên chạy chương trình trực tiếp, không qua shell; thông tin về tệp chỉ đi qua
  biến môi trường `FYLE_*`, không bao giờ được ghép vào dòng lệnh.
- Bản sao lưu cấu hình chứa bản băm mật khẩu nên `ExportConfig` chỉ dành cho quản trị viên. Nó
  không chứa khóa máy chủ, chứng chỉ FTPS hay lịch sử truyền.

## Cần quyền quản trị (không chạy được trong phiên thường)

Cài/gỡ Windows Service, quy tắc tường lửa và `scripts/installer_smoke_test.ps1`. Job
`installer` trong `.github/workflows/ci.yml` chạy các bước này trên runner Windows.
