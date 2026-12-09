# FyleServer

**Tiếng Việt** | [English](README.en.md)

**SFTP, FTPS & FTP Server for Windows.** FyleServer biến một máy Windows thành máy chủ truyền tệp:
chọn thư mục, tạo tài khoản, cấp quyền, bật máy chủ rồi kết nối từ máy khác bằng FileZilla,
WinSCP, PuTTY hoặc OpenSSH `sftp`.

![Video giới thiệu FyleServer, 28 giây](docs/media/fyleserver-intro.webp)

Hình trên là video giới thiệu 28 giây, phát không tiếng.
[Tải bản có tiếng (MP4, 3,6 MB)](docs/media/fyleserver-intro.mp4?raw=true).

![Tổng quan: máy chủ đang chạy và các tệp đang truyền](docs/screenshots/overview.png)

FyleServer phục vụ **SFTP** (luôn bật), và tùy chọn thêm **FTPS** và **FTP**. Ba giao thức dùng
chung tài khoản, quyền thư mục, giới hạn và lịch sử truyền.

**Hệ điều hành**: Windows 10 và Windows 11, 64-bit (x64). Các kết quả trong
[docs/TEST-RESULTS.md](docs/TEST-RESULTS.md) được chạy trên Windows 11; Windows 10 chưa được kiểm thử.

## Tính năng

**Máy chủ**

- Máy chủ SFTP (SSH-2, SFTP v3) chạy trong một **Windows Service**; đóng cửa sổ quản trị không
  làm dừng máy chủ hay ngắt phiên truyền.
- Máy chủ **FTP và FTPS** chạy cạnh SFTP: TLS tường minh (`AUTH TLS`) trên cổng FTP, tùy chọn
  thêm một cổng **FTPS ngầm định** (990) cho thiết bị cũ; chế độ thụ động và chủ động, UTF-8,
  MLSD, tiếp tục truyền bằng REST/APPE. Có thể bắt buộc TLS để chỉ nhận FTPS.
- Chứng chỉ FTPS tự ký được tạo sẵn; **nhập chứng chỉ do CA cấp** (PEM) ngay trong ứng dụng.
- **Thiết lập nhanh** ba bước ở lần chạy đầu: chọn thư mục, tạo tài khoản, chọn địa chỉ, cổng và
  giao thức rồi bật máy chủ.
- Dừng máy chủ có hai lựa chọn thật ở backend: **Đợi hoàn tất** hoặc **Dừng ngay**.
- Giới hạn số kết nối, ngắt phiên rảnh, khóa địa chỉ IP sau nhiều lần đăng nhập sai; xem và mở
  khóa các địa chỉ đang bị khóa.

**Tài khoản và thư mục**

- Tài khoản độc lập với tài khoản Windows, mật khẩu băm **Argon2id**. Mỗi tài khoản thấy thư
  mục được cấp dưới dạng `/` với quyền **Chỉ đọc** hoặc **Đọc/Ghi**.
- **Khóa SSH công khai** (Ed25519, ECDSA, RSA từ 2048 bit) để đăng nhập SFTP không cần mật khẩu.
- **Nhiều thư mục cho một tài khoản**: ngoài thư mục chính, mỗi thư mục bổ sung hiện ra như một
  thư mục con của `/` với quyền riêng.
- **Giới hạn theo tài khoản**: hạn dùng, địa chỉ IP hoặc dải CIDR được phép, tốc độ tải lên và
  tải xuống tối đa, hạn mức dung lượng.
- **Tài khoản khách**: tên và mật khẩu ngẫu nhiên, tự hết hạn rồi tự bị xóa, kèm mã QR chứa địa
  chỉ và thông tin đăng nhập.
- Chặn truy cập ra ngoài thư mục được cấp: `..`, đường dẫn tuyệt đối, UNC, alternate data
  stream, tên thiết bị, junction và symlink. Tệp được mở tương đối theo handle nên không bị
  qua mặt khi đường dẫn bị đổi giữa lúc kiểm tra và lúc mở.

**Truyền tệp và theo dõi**

- Tải lên an toàn: ghi vào tệp tạm, chỉ công bố tên đích khi máy khách đóng tệp thành công;
  tiếp tục (resume) sau khi mất kết nối hoặc sau khi service khởi động lại.
- Theo dõi thời gian thực: tệp, tài khoản, chiều truyền, tiến độ, tốc độ; lịch sử phân biệt
  **Thành công**, **Bị ngắt**, **Thất bại** kèm lý do đọc được.
- Danh sách **phiên đang kết nối** với nút ngắt từng phiên.
- **Thống kê lưu lượng** theo ngày và theo tài khoản; **xuất lịch sử ra CSV**.
- **Sau khi tải lên**: chạy một chương trình hoặc gọi webhook cho mỗi tệp tải lên xong.

**Ứng dụng**

- Giao diện **tiếng Việt hoặc tiếng Anh**, **sáng hoặc tối**, dùng được ở cửa sổ 1024 × 640 và
  tỉ lệ hiển thị 125–150%.
- Biểu tượng ở **khay hệ thống** và **thông báo của Windows** khi có tệp tải lên xong.
- **Sao lưu và khôi phục** cài đặt, thư mục và tài khoản bằng một tệp JSON.
- Dòng lệnh quản trị `fyleserver-service ctl` dùng cùng kênh điều khiển với giao diện.

## Kiến trúc

```
crates/shared          fyle-shared    Kiểu dữ liệu và hợp đồng IPC dùng chung
crates/server-core     fyle-core      Sandbox tệp, xác thực, tài khoản, SFTP, phiên truyền
crates/server-service  fyle-service   fyleserver-service.exe: SQLite, listener, IPC, Windows Service
desktop/src-tauri      fyle-desktop   FyleServer.exe: vỏ Tauri 2
desktop/src                           Giao diện React + TypeScript
```

- **Service là nguồn dữ liệu duy nhất.** Ứng dụng desktop lấy ảnh chụp trạng thái rồi nhận sự
  kiện qua **Named Pipe** `\\.\pipe\FyleServer.Control`; nó không lưu trạng thái nghiệp vụ nào.
- Trạng thái tiến trình Windows Service tách khỏi trạng thái listener SFTP: khi listener tắt
  hoặc bật thất bại, service vẫn chạy và vẫn cấu hình được.
- SQLite (`fyleserver.db`) lưu cấu hình, thư mục, tài khoản, quyền, lịch sử và trạng thái tải dở,
  với migration đánh số bằng `PRAGMA user_version`. Tiến độ tức thời đọc từ bộ nhớ của phiên
  và được đẩy cho giao diện tối đa khoảng 2,5 lần mỗi giây.
- Thư viện: `russh` + `russh-sftp` (giao thức), `argon2`, `rusqlite`, `windows-service`,
  `windows`, `tokio`, `tracing`, Tauri 2, React 19. Phiên bản được khóa trong `Cargo.lock` và
  `desktop/pnpm-lock.yaml`.

## Yêu cầu để build

- Windows 10 hoặc 11 (x64), Visual Studio Build Tools (MSVC) và Windows SDK
- Rust 1.93.0 (`x86_64-pc-windows-msvc`), bản được ghim trong `rust-toolchain.toml`
- Node.js ≥ 22 và pnpm 11
- WebView2 Runtime (có sẵn trên Windows 11; trình cài đặt tự tải về nếu máy chưa có)

## Chạy khi phát triển

```powershell
# 1. Service ở chế độ console (không cần quyền quản trị, dữ liệu trong .dev-data)
cargo run -p fyle-service -- console --data-dir .dev-data

# 2. Ứng dụng desktop
cd desktop
pnpm install
pnpm tauri dev
```

Ở chế độ console, chính người dùng đã chạy tiến trình được phép quản trị. `pnpm dev` mở giao
diện trong trình duyệt với **dữ liệu mẫu** để xem trước bố cục; dữ liệu mẫu không bao giờ
được nạp trong ứng dụng desktop.

## Đóng gói trình cài đặt

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
```

Kết quả: `target\release\bundle\nsis\FyleServer_0.1.0_x64-setup.exe` (khoảng 7 MB), gồm
`FyleServer.exe` và `fyleserver-service.exe`. Lần đầu chạy, Tauri tự tải bộ công cụ NSIS.

## Cài đặt và gỡ

Chạy trình cài đặt (cần quyền quản trị). Trình cài đặt:

1. chép ứng dụng vào `C:\Program Files\FyleServer`;
2. đăng ký Windows Service `FyleServer`, khởi động cùng Windows, chạy bằng tài khoản quyền
   thấp `NT AUTHORITY\LocalService` với danh sách đặc quyền rút gọn;
3. tạo `C:\ProgramData\FyleServer` chỉ cấp quyền cho SYSTEM, Administrators và SID riêng của
   service, rồi khởi động service.

Trình cài đặt **không mở cổng tường lửa** và listener SFTP ở trạng thái tắt cho tới khi bạn
bật. Khi gỡ, service bị dừng và xóa; cấu hình, tài khoản, lịch sử và host key được giữ lại
trừ khi bạn chọn “Xóa dữ liệu ứng dụng”.

Cài đặt im lặng: `FyleServer_0.1.0_x64-setup.exe /S`. Gỡ im lặng:
`"C:\Program Files\FyleServer\uninstall.exe" /S`.

## Bắt đầu sử dụng

Lần chạy đầu, bấm **Thiết lập nhanh** trên Tổng quan để làm cả ba việc dưới đây trong một hộp
thoại. Hoặc làm từng bước:

1. **Thư mục → Thêm thư mục**: chọn thư mục Windows bằng hộp thoại. Cột tình trạng cho biết
   service có đọc/ghi được thư mục hay không.
2. **Tài khoản → Thêm tài khoản**: tên đăng nhập, mật khẩu (ít nhất 8 ký tự), thư mục và
   quyền Chỉ đọc hoặc Đọc/Ghi.
3. **Cài đặt**: chọn địa chỉ lắng nghe (mọi giao diện mạng hoặc một địa chỉ LAN cụ thể) và
   cổng (mặc định 2222). Nếu máy khác cần kết nối, bấm **Cho phép trong mạng LAN** để tạo quy
   tắc Tường lửa Windows chỉ nhận kết nối từ cùng mạng con, trên mạng Riêng tư và Miền. Khi
   Windows xếp mạng đang dùng là Công cộng (ứng dụng sẽ cảnh báo), hoặc khi máy khách ở ngoài
   mạng LAN, đổi hồ sơ mạng sang Riêng tư hoặc bấm **Cho phép mọi mạng**.
4. **Tổng quan → Bật máy chủ**. Sao chép địa chỉ `sftp://…` và mở “Chi tiết kết nối và
   fingerprint” để xem SSH host key fingerprint SHA-256.
5. Kết nối từ máy khách và đối chiếu fingerprint ở lần kết nối đầu.

### Kết nối từ máy khách

| Máy khách | Cách kết nối |
| --- | --- |
| OpenSSH | `sftp -P 2222 ketoan@192.168.1.17` |
| WinSCP | Giao thức SFTP, máy chủ `192.168.1.17`, cổng `2222`, tên và mật khẩu của tài khoản |
| FileZilla | Máy chủ `sftp://192.168.1.17`, cổng `2222`, hoặc Site Manager → Giao thức SFTP |
| PuTTY | `psftp -P 2222 ketoan@192.168.1.17` |
| FileZilla (FTPS) | Máy chủ `ftpes://192.168.1.17`, cổng `21`; hoặc Site Manager → FTP, “Require explicit FTP over TLS” |
| WinSCP (FTPS) | Giao thức FTP, mã hóa “TLS/SSL Explicit encryption”, cổng `21` |
| curl | `curl --ssl-reqd -k -u ketoan ftp://192.168.1.17/` (bỏ `--ssl-reqd -k` nếu dùng FTP không mã hóa) |
| FTPS ngầm định | FileZilla: `ftps://192.168.1.17`, cổng `990`. WinSCP: “TLS/SSL Implicit encryption”. curl: `curl -k -u ketoan ftps://192.168.1.17/` |
| OpenSSH bằng khóa | `sftp -i ~/.ssh/id_ed25519 -P 2222 ketoan@192.168.1.17` sau khi thêm khóa công khai cho tài khoản |
| ftp.exe của Windows | `ftp 192.168.1.17` (chỉ FTP không mã hóa, chế độ chủ động) |

Với SFTP, máy khách sẽ hiện fingerprint dạng `SHA256:…` (ssh-ed25519); nó phải trùng với giá trị
trên Tổng quan. Chỉ subsystem SFTP được phục vụ: shell, exec và chuyển tiếp cổng bị từ chối.

### Bật FTP và FTPS

Vào **Cài đặt → FTP và FTPS** và chọn một trong hai chế độ:

- **FTPS – bắt buộc mã hóa TLS**: máy khách phải gửi `AUTH TLS` trước khi đăng nhập và phải mã
  hóa cả kết nối dữ liệu (`PROT P`). Nên dùng chế độ này.
- **FTP và FTPS**: nhận thêm kết nối không mã hóa, cho thiết bị cũ. Mật khẩu và nội dung tệp khi
  đó đi trên mạng ở dạng đọc được.

FTP dùng chung địa chỉ lắng nghe với SFTP, cổng mặc định 21, và một dải cổng dữ liệu (mặc định
50000–50099) cho chế độ thụ động.

- **Cổng FTPS ngầm định**: bật “Mở thêm cổng FTPS ngầm định” (mặc định 990) nếu có thiết bị hay
  phần mềm cũ chỉ biết kết nối kiểu ngầm định (TLS ngay từ đầu, địa chỉ `ftps://`). Cổng này luôn
  mã hóa. Nếu nó không mở được, cổng FTP thường vẫn chạy và giao diện nêu riêng lỗi của nó.
- **Chứng chỉ**: FTPS dùng chứng chỉ tự ký tạo ở lần chạy đầu, nên máy khách sẽ hỏi có tin không;
  hãy đối chiếu **fingerprint chứng chỉ FTPS (SHA-256)** trong “Chi tiết kết nối và fingerprint”
  trên Tổng quan. Để máy khách tự tin cậy, bấm **Nhập chứng chỉ…** trong Cài đặt rồi dán hoặc
  chọn tệp PEM của chứng chỉ (kèm chuỗi trung gian) và khóa riêng không đặt mật khẩu do CA cấp
  cho tên miền của máy chủ. Chứng chỉ mới dùng ngay cho kết nối kế tiếp; **Dùng lại chứng chỉ tự
  ký** tạo một chứng chỉ tự ký mới.

### Khóa SSH, giới hạn, thư mục bổ sung và tài khoản khách

Tất cả nằm ở màn hình **Tài khoản**:

- **Khóa SSH** (nút hình chìa khóa): dán nội dung tệp `.pub` hoặc bấm **Chọn tệp khóa…**. Máy
  khách giữ khóa riêng tương ứng đăng nhập SFTP không cần mật khẩu; FTP và FTPS vẫn dùng mật
  khẩu. Mỗi tài khoản có tối đa 20 khóa.
- **Thư mục bổ sung** (trong hộp thoại chỉnh tài khoản): mỗi dòng gồm tên mà máy khách thấy, thư
  mục Windows và quyền riêng. Thư mục thật trùng tên trong thư mục chính bị che đi. Không đổi tên
  hay di chuyển tệp từ thư mục này sang thư mục khác được; hãy tải xuống rồi tải lên.
- **Giới hạn** (trong hộp thoại chỉnh tài khoản): thời điểm hết hạn, danh sách địa chỉ IP hoặc
  dải CIDR được phép, tốc độ tối đa mỗi chiều (tính gộp mọi phiên của tài khoản) và hạn mức dung
  lượng (tính gộp mọi thư mục của tài khoản, kể cả tệp đang tải lên).
- **Tài khoản khách**: chọn thư mục và thời hạn; ứng dụng tạo tên `khach-xxxx` và mật khẩu ngẫu
  nhiên, hiện một lần kèm mã QR. Tài khoản tự hết hạn và tự bị xóa sau đó một ngày.

![Tài khoản khách vừa tạo, kèm mã QR](docs/screenshots/guest-account.png)

### Sau khi tải lên: chạy chương trình hoặc gọi webhook

Trong **Cài đặt → Sau khi tải lên**:

- **Chạy chương trình**: dòng lệnh được chạy trực tiếp bằng tài khoản của dịch vụ, không qua
  `cmd.exe`, tối đa 60 giây. Thông tin về tệp nằm trong các biến môi trường `FYLE_FILE` (đường dẫn
  Windows), `FYLE_PATH` (đường dẫn máy khách thấy), `FYLE_USERNAME`, `FYLE_CLIENT`,
  `FYLE_PROTOCOL`, `FYLE_BYTES` và `FYLE_FINISHED_AT_MS`.
- **Gọi webhook**: một yêu cầu `POST` mang JSON với cùng các thông tin đó, gửi bằng WinHTTP (dùng
  kho chứng chỉ và cấu hình proxy của Windows).
- **Chạy thử** gửi một sự kiện mẫu bằng các giá trị đang nhập, kể cả khi chưa lưu.

Nếu máy khách tải lên bằng tên tạm rồi đổi tên (WinSCP `.filepart`), sự kiện mang tên cuối.

### Thống kê, xuất CSV, sao lưu và khôi phục

- **Truyền tệp → Thống kê**: biểu đồ tải lên và tải xuống theo ngày (7, 14 hoặc 30 ngày) và bảng
  các tài khoản truyền nhiều nhất. Số liệu lấy từ lịch sử truyền nên xóa lịch sử cũng xóa chúng.
- **Truyền tệp → Lịch sử → Xuất CSV**: mọi dòng khớp bộ lọc hiện tại, UTF-8 có BOM để mở bằng
  Excel.
- **Cài đặt → Sao lưu và khôi phục**: tệp JSON gồm cài đặt, thư mục và tài khoản (mật khẩu ở dạng
  băm, khóa SSH công khai, giới hạn, thư mục bổ sung). Khóa máy chủ, chứng chỉ FTPS và lịch sử
  không nằm trong đó. Khôi phục thay toàn bộ tài khoản và thư mục hiện có, ngắt các phiên đang
  mở; cài đặt không hợp với máy (địa chỉ không có, cổng đang bị chiếm) thì được giữ nguyên.

![Thống kê lưu lượng theo ngày và theo tài khoản](docs/screenshots/statistics.png)

### Ngôn ngữ, giao diện tối, khay hệ thống và thông báo

Trong **Cài đặt → Ứng dụng**: chọn **Tiếng Việt** hoặc **English**, giao diện **Sáng**, **Tối**
hoặc **Theo Windows**, bật **Thu về khay hệ thống khi đóng cửa sổ** và **Thông báo của Windows
khi có tệp tải lên xong**. Biểu tượng ở khay cho xem trạng thái, mở cửa sổ, bật hoặc dừng máy
chủ. Máy chủ chạy trong dịch vụ nên vẫn hoạt động khi thoát hẳn ứng dụng; thông báo chỉ hiện khi
ứng dụng đang chạy.

| Giao diện tối | Tiếng Anh |
| --- | --- |
| ![Tổng quan ở giao diện tối](docs/screenshots/dark.png) | ![Tổng quan bằng tiếng Anh](docs/screenshots/english.png) |

### Kết nối từ Internet

Mặc định FyleServer chỉ dành cho mạng LAN. Để người ở ngoài mạng kết nối được qua SFTP:

1. **Cài đặt → Kết nối từ Internet → Kiểm tra**. FyleServer hỏi router của mạng này (UPnP) địa
   chỉ WAN; ứng dụng không gọi dịch vụ nào trên Internet.
   - Địa chỉ công cộng: bấm **Mở cổng trên router**, rồi gửi địa chỉ `sftp://…` hiện ra cho
     người ở xa.
   - Địa chỉ dùng chung của nhà mạng (CGNAT, dải 100.64.0.0/10) hoặc địa chỉ nội bộ (còn một
     router khác ở phía trước): mở cổng không có tác dụng. Hãy xin nhà mạng một địa chỉ IPv4
     công cộng, hoặc dùng mạng riêng ảo như Tailscale.
   - Router không hỗ trợ UPnP: tự mở cổng SFTP (TCP) trên router về máy này.
2. **Cài đặt → Tường lửa Windows → Cho phép mọi mạng**: quy tắc phạm vi LAN chặn mọi địa chỉ
   ngoài mạng con.

Chỉ cổng SFTP được mở; FTP và FTPS không được mở ra Internet bằng cách này. Khi đã mở ra
Internet, máy chủ sẽ bị dò mật khẩu liên tục: dùng mật khẩu mạnh hoặc khóa SSH.

## Hành vi truyền tệp

| Tình huống | Hành vi |
| --- | --- |
| Tải lên tệp mới, hoặc ghi đè (mở kèm TRUNCATE) | Ghi vào tệp tạm `.~fyle-….part` cùng thư mục (ẩn với máy khách). Tên đích chỉ xuất hiện hoặc bị thay khi máy khách đóng tệp thành công. |
| Tệp đích đã tồn tại | Bản cũ còn nguyên và vẫn tải xuống được cho tới khi bản mới được đóng; lúc đó nó được thay nguyên tử. |
| Máy khách tự dùng tên tạm rồi đổi tên (WinSCP `.filepart`) | Tệp được ghi tại chỗ theo tên máy khách chọn; lịch sử ghi nhận lượt tải lên đã được đổi sang tên cuối. |
| Hai phiên cùng ghi một đích | Phiên đến sau bị từ chối khi mở tệp. |
| Mất kết nối khi đang tải lên | Lịch sử ghi **Bị ngắt**. Phần đã nhận được giữ lại (tối đa 7 ngày), gắn với tài khoản và đường dẫn đích; chỉ tài khoản đó thấy bản dở dưới tên đích. |
| Tiếp tục (resume) | Tải lên: `reput` của OpenSSH và psftp. Tải xuống: `reget` của OpenSSH. Lượt tiếp tục chỉ truyền phần còn thiếu. |
| Ổ đĩa đầy, thiếu quyền NTFS, đường dẫn bị đổi | Lượt truyền ghi **Thất bại** kèm lý do; tên đích không bị thay bằng dữ liệu dở. |
| Tải lên qua FTP/FTPS | FTP không có lệnh “đóng tệp”: tệp được công bố khi máy khách đóng kết nối dữ liệu trong lúc kết nối điều khiển còn sống. Với FTPS, quy tắc vẫn vậy kể cả khi máy khách không gửi TLS close_notify (nhiều máy khách phổ biến không gửi). Máy khách thoát giữa chừng thì lượt tải được ghi **Bị ngắt** và phần đã nhận được giữ lại. |
| Tiếp tục qua FTP/FTPS | Tải lên: `SIZE` rồi `REST` + `STOR`, hoặc `APPE` (ví dụ `curl -C - -T`). Tải xuống: `REST` + `RETR`. `STOR` không kèm `REST` tải lại từ đầu. Vị trí tiếp tục vượt quá phần máy chủ đang có bị từ chối. |
| Đổi tên qua FTP (`RNFR`/`RNTO`) | Tệp đích đã có bị thay thế, như các máy chủ FTP trên Unix. |
| Kiểu dữ liệu FTP | Dữ liệu luôn được truyền nguyên dạng nhị phân, kể cả khi máy khách chọn `TYPE A`. |
| Tổng kích thước tải lên | SFTP không cho biết tổng kích thước đáng tin cậy nên chỉ hiện số byte đã truyền và tốc độ; tải xuống hiện phần trăm. |
| Dừng máy chủ khi đang truyền | **Đợi hoàn tất**: ngừng nhận kết nối mới, không mở thêm tệp, ngắt từng phiên khi nó truyền xong. **Dừng ngay**: ngắt mọi phiên; tệp đang tải lên được giữ ở dạng dở để tiếp tục. |
| Vô hiệu hóa hoặc xóa tài khoản, đổi thư mục | Phiên đang mở của tài khoản bị ngắt ngay. |
| Hạ quyền xuống Chỉ đọc | Có hiệu lực ngay với phiên đang mở: tệp đang tải lên dừng và không được công bố. |
| Đặt lại mật khẩu | Phiên đang mở chạy tiếp, trừ khi chọn ngắt phiên. |
| Tài khoản hết hạn | Phiên đang mở bị ngắt ngay lúc hết hạn; lượt truyền dở ghi lý do “Tài khoản hết hạn”. |
| Chạm hạn mức dung lượng | Tải lên bị từ chối, phần đã nhận được giữ ở dạng dở; đọc và xóa vẫn được. |
| Giới hạn tốc độ | Tính gộp trên mọi phiên của tài khoản và áp dụng ngay cho phiên đang mở. |
| Đổi tên giữa hai thư mục của một tài khoản | Bị từ chối: mỗi thư mục bổ sung là một thư mục Windows riêng. |
| Thêm, gỡ hoặc đổi nơi đặt một thư mục bổ sung | Phiên đang mở của tài khoản bị ngắt; tệp tải dở trong thư mục bị gỡ bị bỏ. Tệp đã có trên đĩa không bị xóa. Chỉ đổi quyền của thư mục thì phiên không bị ngắt và quyền mới áp dụng ngay. |

Phần mở rộng OpenSSH được hỗ trợ: `posix-rename`, `statvfs`, `fstatvfs`, `fsync`, `limits`.
Symlink và hardlink không được hỗ trợ.

## Bảo mật

- Mật khẩu chỉ được lưu dưới dạng băm Argon2id có salt; mật khẩu và khóa riêng không bao giờ
  được ghi vào log. Đăng nhập thất bại mất cùng một khoảng thời gian dù tài khoản có tồn tại
  hay không.
- SSH host key Ed25519 được tạo ở lần chạy đầu và lưu trong `keys\ssh_host_ed25519_key`. Nếu
  tệp hỏng, service từ chối khởi động thay vì âm thầm tạo khóa mới.
- Kênh điều khiển: pipe được tạo với `PIPE_REJECT_REMOTE_CLIENTS` và ACL từ chối token đăng
  nhập qua mạng. Service xác minh danh tính người gọi bằng token Windows của kết nối. Chỉ
  **quản trị viên cục bộ đã nâng quyền** được thay đổi cấu hình, tài khoản và quyền; người
  dùng khác chỉ xem được trạng thái.
- FTPS: chứng chỉ ECDSA P-256 tự ký lưu trong `keys\ftps_cert.pem` và `keys\ftps_key.pem`; chứng
  chỉ nhập vào thay hai tệp này. Khi nhập, chứng chỉ đã hết hạn, khóa riêng không khớp hoặc có
  mật khẩu đều bị từ chối và chứng chỉ đang dùng không đổi. Nếu tệp hỏng, service từ chối khởi
  động thay vì âm thầm đổi fingerprint. TLS 1.2 và 1.3 qua `rustls`.
- Khóa SSH của tài khoản: chỉ khóa công khai được lưu; dán nhầm khóa riêng bị từ chối.
- Tài khoản khách: mật khẩu chỉ hiện một lần lúc tạo, sau đó chỉ còn bản băm.
- Tệp sao lưu chứa bản băm mật khẩu của mọi tài khoản: chỉ quản trị viên xuất được và cần được
  giữ ở nơi an toàn.
- Hành động sau tải lên: chương trình chạy trực tiếp, không qua shell; tên tệp do máy khách đặt
  chỉ đi qua biến môi trường nên không chèn thêm lệnh được.
- FTP: kết nối dữ liệu chỉ được nhận từ, hoặc mở tới, đúng địa chỉ của máy khách trên kết nối
  điều khiển (chống chiếm kết nối dữ liệu và FTP bounce); lệnh gửi kèm trước khi bắt tay TLS
  không được thực thi.
- Listener dùng `SO_EXCLUSIVEADDRUSE`; FyleServer không tự mở cổng ra Internet và không tự
  tạo quy tắc tường lửa.

## Dòng lệnh quản trị

`fyleserver-service.exe` nằm cạnh ứng dụng. Các lệnh thay đổi cần cửa sổ lệnh “Run as
administrator” khi service chạy dưới dạng Windows Service.

```powershell
fyleserver-service ctl status
fyleserver-service ctl add-account ketoan --folder "D:\Chia sẻ\Kế toán" --access rw
fyleserver-service ctl set-account ketoan --disable
fyleserver-service ctl passwd ketoan --disconnect
fyleserver-service ctl settings --listen 192.168.1.17 --port 2222
fyleserver-service ctl settings --ftp ftps --ftp-port 21 --ftp-passive 50000-50099   # off | ftps | ftp
fyleserver-service ctl settings --ftps-implicit-port 990        # 0 để tắt cổng FTPS ngầm định
fyleserver-service ctl settings --hook-command "C:\Tools\quet.exe" --hook-url "http://192.168.1.5:8080/hook"
fyleserver-service ctl import-cert --cert fullchain.pem --key privkey.pem
fyleserver-service ctl reset-cert                               # tạo lại chứng chỉ tự ký
fyleserver-service ctl add-key ketoan --file id_ed25519.pub
fyleserver-service ctl del-key ketoan SHA256:…
fyleserver-service ctl add-mount ketoan --name "Dùng chung" --folder "E:\Dùng chung" --access rw
fyleserver-service ctl del-mount ketoan "Dùng chung"
fyleserver-service ctl set-account ketoan --expires-in 7d --allow-ip 192.168.1.0/24 --max-upload 2048 --max-download 4096 --quota 500
fyleserver-service ctl add-guest --folder "D:\Chia sẻ\Khách" --expires-in 1d
fyleserver-service ctl kick 12                                  # ngắt phiên số 12
fyleserver-service ctl unblock 192.168.1.30
fyleserver-service ctl traffic --days 14
fyleserver-service ctl backup --out fyleserver-sao-luu.json
fyleserver-service ctl restore --file fyleserver-sao-luu.json
fyleserver-service ctl start
fyleserver-service ctl stop          # đợi các tệp đang truyền; thêm --now để dừng ngay
fyleserver-service ctl history --limit 20
fyleserver-service ctl watch         # theo dõi sự kiện

fyleserver-service install | uninstall [--purge-data] | start | stop | service-status
fyleserver-service firewall status | allow [--scope lan|any] | remove
fyleserver-service internet status | open | close --port <cổng SFTP>
```

Khi không truyền `--password`, mật khẩu được đọc từ stdin để không nằm trong lịch sử lệnh.

## Dữ liệu và nhật ký

| | Windows Service | Chế độ console |
| --- | --- | --- |
| Thư mục dữ liệu | `C:\ProgramData\FyleServer` | `%LOCALAPPDATA%\FyleServer\console` hoặc `--data-dir` |
| Cơ sở dữ liệu | `fyleserver.db` | như bên trái |
| Host key | `keys\ssh_host_ed25519_key` | như bên trái |
| Chứng chỉ FTPS | `keys\ftps_cert.pem`, `keys\ftps_key.pem` | như bên trái |
| Nhật ký | `logs\fyleserver.<ngày>.log` (JSON, giữ 14 ngày) | thêm bản rút gọn ra màn hình |

Biến môi trường `FYLESERVER_LOG` chỉnh mức log (ví dụ `debug`).

## Xử lý lỗi thường gặp

| Hiện tượng | Nguyên nhân và cách xử lý |
| --- | --- |
| “Không bật được – Cổng … đang được dùng bởi …” | Chương trình khác đang giữ cổng (cổng 22 thường do OpenSSH Server hoặc máy chủ SSH khác dùng). Đổi cổng trong **Cài đặt** hoặc tắt chương trình được nêu tên. |
| Thư mục báo “Thiếu quyền NTFS” hoặc “Chỉ đọc được” | Tài khoản chạy service chưa có quyền trên thư mục (thường gặp với thư mục trong hồ sơ người dùng như Desktop, Documents). Bấm “Cách cấp quyền cho dịch vụ” để lấy lệnh, ví dụ: `icacls "D:\Chia sẻ" /grant "NT SERVICE\FyleServer:(OI)(CI)M"`, chạy bằng quyền quản trị rồi bấm **Kiểm tra lại**. |
| Máy khác không kết nối được, máy này thì được | Tường lửa Windows đang chặn. Vào **Cài đặt → Cho phép trong mạng LAN**. Quy tắc này chỉ áp dụng cho mạng Riêng tư và Miền: nếu Windows xếp mạng đang dùng là Công cộng, ứng dụng sẽ cảnh báo; khi đó hãy đổi hồ sơ mạng sang Riêng tư hoặc bấm **Cho phép mọi mạng**. Kiểm tra địa chỉ lắng nghe không phải `127.0.0.1`. |
| Người ở ngoài mạng không kết nối được | Xem **Cài đặt → Kết nối từ Internet → Kiểm tra**: ứng dụng cho biết router có địa chỉ công cộng không, cổng đã mở chưa, và tường lửa đã cho phép chưa. Sau CGNAT thì không mở cổng được; xem mục “Kết nối từ Internet”. |
| “Dịch vụ FyleServer chưa được cài đặt / chưa chạy” | Bấm nút cài đặt hoặc khởi động trong ứng dụng (cần quyền quản trị), hoặc chạy `fyleserver-service install`. Xem lỗi trong `C:\ProgramData\FyleServer\logs`. |
| “Bạn đang xem ở chế độ chỉ đọc” | Ứng dụng chưa được nâng quyền. Bấm **Mở bằng quyền quản trị**. |
| “Phiên bản không tương thích” | Ứng dụng và service thuộc hai bản khác nhau. Chạy lại trình cài đặt. |
| Máy khách cảnh báo host key thay đổi | Host key chỉ đổi khi thư mục dữ liệu bị xóa hoặc thay. Đối chiếu fingerprint trên dashboard trước khi chấp nhận. |
| Đăng nhập đúng mật khẩu vẫn bị từ chối | Địa chỉ IP của máy khách đang bị khóa tạm do nhiều lần sai (mặc định 5 lần, khóa 5 phút; mở khóa trong **Cài đặt → Giới hạn**), tài khoản đã bị vô hiệu hóa hoặc hết hạn, hoặc địa chỉ của máy khách không nằm trong danh sách địa chỉ được phép của tài khoản. |
| FTP báo “Không mở được cổng” nhưng SFTP vẫn chạy | Cổng FTP (mặc định 21) đang bị chương trình khác giữ, thường là dịch vụ FTP của IIS. Đổi cổng trong **Cài đặt → FTP và FTPS**. |
| Máy khách FTP đăng nhập được nhưng không liệt kê hay truyền được | Tường lửa giữa hai máy chặn dải cổng dữ liệu. Quy tắc do FyleServer tạo đã bao gồm dải này; với tường lửa khác hãy mở cổng FTP và cả dải cổng dữ liệu. |
| Máy khách FTPS cảnh báo chứng chỉ không tin cậy | Chứng chỉ là tự ký. Đối chiếu fingerprint SHA-256 trên Tổng quan rồi chấp nhận, hoặc nhập chứng chỉ do CA cấp trong **Cài đặt → Chứng chỉ FTPS**. |
| Thiết bị cũ chỉ kết nối được kiểu “Implicit FTP over TLS” | Bật **Mở thêm cổng FTPS ngầm định** trong **Cài đặt → FTP và FTPS** và trỏ thiết bị tới cổng đó (mặc định 990). |
| Tải lên bị từ chối dù ổ đĩa còn trống | Tài khoản đã chạm hạn mức dung lượng (dòng tóm tắt dưới thư mục của tài khoản trong màn hình Tài khoản cho biết đã dùng bao nhiêu), hoặc thư mục đó chỉ được cấp quyền Chỉ đọc. |
| Tải lên hoặc tải xuống chậm bất thường | Tài khoản đang có giới hạn tốc độ; giới hạn tính gộp trên mọi phiên của tài khoản. |
| “530 This server requires TLS” | FTP đang ở chế độ bắt buộc TLS. Bật “explicit FTP over TLS” ở máy khách, hoặc đổi sang chế độ “FTP và FTPS”. |
| Tải lên dở không tiếp tục được | Dùng lệnh tiếp tục của máy khách (`reput`); tải lên lại từ đầu sẽ thay bản dở. Bản dở bị dọn sau 7 ngày. |

## Kiểm thử

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cd desktop; pnpm typecheck; pnpm build; cd ..
node scripts\i18n_check.mjs                    # từ điển tiếng Anh đủ mục và đúng chỗ trống

python scripts\real_client_tests.py            # máy khách SFTP thật trên service ở chế độ console
node scripts\ui_e2e.mjs --profile release      # điều khiển ứng dụng desktop thật qua WebView2
powershell -File scripts\installer_smoke_test.ps1   # cài → truyền tệp → khởi động lại → gỡ (cần quyền quản trị)
```

- `cargo test`: sandbox tệp (traversal, junction, ADS, tên thiết bị, đua đổi đường dẫn), xác
  thực, SQLite và migration, listener, và kiểm thử giao thức SFTP, FTP/FTPS và IPC đầu-cuối
  trong tiến trình.
- `real_client_tests.py` chạy OpenSSH `sftp`, PuTTY `psftp`, WinSCP và bộ máy SFTP của
  FileZilla (`fzsftp`); với FTP/FTPS là curl, WinSCP, `ftp.exe` của Windows và `ftplib` của
  Python: đăng nhập, phân quyền, cô lập thư mục, tên tiếng Việt, SHA-256, truyền đồng thời, tệp
  đích đã tồn tại, mất kết nối, resume, hai kiểu dừng, khởi động lại, cổng bị chiếm, thiếu
  quyền NTFS.
- `ui_e2e.mjs` mở ứng dụng desktop thật, bấm và gõ qua Chrome DevTools Protocol, điều khiển các
  hộp thoại chọn thư mục, mở tệp và lưu tệp của Windows, đồng thời truyền tệp bằng OpenSSH và
  curl; chụp ảnh từng bước và các kích thước cửa sổ vào `.test-data\ui-e2e`.
- `.github/workflows/ci.yml` chạy các bước trên trên runner Windows, build trình cài đặt và
  chạy `installer_smoke_test.ps1`.

Kết quả chạy thật gần nhất và những mục chưa kiểm chứng được ghi trong
[docs/TEST-RESULTS.md](docs/TEST-RESULTS.md).

## Lộ trình

- Ký số trình cài đặt và các tệp thực thi (cần chứng chỉ ký mã); khi chưa ký, Windows SmartScreen
  cảnh báo lúc chạy trình cài đặt tải từ Internet.
- Tự cập nhật trong ứng dụng (cần một địa chỉ để đặt bản cập nhật).
- Nút cấp quyền NTFS cho service ngay trong ứng dụng.
- Trình cài đặt và dòng lệnh `ctl` bằng tiếng Anh.

## Đóng góp

Xem [CONTRIBUTING.md](CONTRIBUTING.md): cấu trúc mã, lệnh kiểm tra, các bẫy đã gặp và quy ước.

## Giấy phép

Mã nguồn FyleServer được công bố theo [PolyForm Noncommercial License 1.0.0](LICENSE.md): bạn được
dùng, sửa và chia sẻ lại cho mục đích **phi thương mại**. Dùng cho mục đích thương mại cần giấy phép
riêng từ tác giả.

Copyright (c) 2026 Tran Thang.

Video giới thiệu dùng bản nhạc “Talent in the Air” của Mixkit theo
[Mixkit Stock Music Free License](https://mixkit.co/license/#musicFree); giấy phép trên không áp dụng
cho bản nhạc này.
