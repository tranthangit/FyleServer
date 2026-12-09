# Kết quả kiểm thử – FyleServer 0.1.0

Chạy ngày 09/12/2026 trên bản release cuối (cùng tệp thực thi với trình cài đặt). Toàn bộ các bộ kiểm
thử được chạy lại sau khi thêm: khóa SSH, giới hạn theo tài khoản, tài khoản khách, nhiều thư mục
cho một tài khoản, hành động sau tải lên, danh sách phiên và địa chỉ bị khóa, thống kê và xuất CSV,
sao lưu và khôi phục, khay hệ thống và thông báo, FTPS ngầm định và nhập chứng chỉ, giao diện tối
và tiếng Anh; và mới nhất: cảnh báo mạng Công cộng, tường lửa phạm vi “mọi mạng” và trợ lý kết nối
từ Internet.

| Môi trường | |
| --- | --- |
| Hệ điều hành | Windows 11 Home Single Language, build 10.0.26300, x64, tỉ lệ hiển thị thật 125%, ngôn ngữ hiển thị tiếng Anh |
| WebView2 | 158.0 |
| Công cụ | Rust 1.93.0 (MSVC), Node 25.8.1, pnpm 11.1.3 |
| Máy khách SFTP | OpenSSH_for_Windows 9.5p2 · PuTTY psftp 0.83 · WinSCP 6.5.7 · FileZilla 3.69.5 (`fzsftp`) |
| Máy khách FTP/FTPS | curl 8.22 của Windows (Schannel) · WinSCP 6.5.7 · `ftp.exe` của Windows · `ftplib` của Python 3.13 (OpenSSL) |
| Quyền của phiên kiểm thử | Người dùng thường, **không nâng quyền** |

## Tóm tắt

| Bộ kiểm thử | Lệnh | Kết quả |
| --- | --- | --- |
| Định dạng | `cargo fmt --all --check` | Đạt |
| Lint | `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Đạt, không cảnh báo |
| Unit + integration | `cargo test --workspace --locked` | **170 đạt**, 0 lỗi (fyle-core 78 + 14 FTP + 16 SFTP, fyle-service 38 + 13 IPC, fyle-shared 9, fyle-desktop 2) |
| Frontend | `pnpm typecheck`, `pnpm build` | Đạt |
| Từ điển tiếng Anh | `node scripts/i18n_check.mjs` | 597 chuỗi, đủ bản dịch, đúng chỗ trống, không mục thừa |
| Máy khách SFTP, FTP, FTPS thật | `python scripts/real_client_tests.py --exe <release>` | **156 đạt**, 0 lỗi, 0 bỏ qua |
| Giao diện thật | `node scripts/ui_e2e.mjs --profile release` | **116 đạt**, 0 lỗi |
| Trình cài đặt | `scripts/build-installer.ps1` | Build được `FyleServer_0.1.0_x64-setup.exe` (6,7 MB). |
| Cài / gỡ | `scripts/installer_smoke_test.ps1` | **23 đạt**, 0 lỗi trên runner Windows Server 2025 của CI. Chưa chạy trên máy phát triển (cần quyền quản trị) |
| Tuổi phiên bản trong lockfile | Đối chiếu ngày phát hành của các gói mới thêm | Crate mới: `igd-next 0.18.0` (66 ngày), kéo theo `xml-rs 0.8.29` (125 ngày), `xmltree 0.10.3` và `base64 0.22.1` (đều trên một năm). Trước đó: `rsa 0.10.0` (29 ngày), `pkcs1 0.8.0` (35 ngày), `crypto-primes 0.7.2` (180 ngày). `x509-parser 0.18.1` (306 ngày) đã có sẵn trong lockfile, nay được dùng trực tiếp. Gói npm mới: `qrcode-generator 2.0.4`. Không gói nào dưới 7 ngày. `pin-project-lite 0.2.19` vẫn như lần trước (các bản cũ hơn đã bị thu hồi). |

Trình cài đặt: `target\release\bundle\nsis\FyleServer_0.1.0_x64-setup.exe`, SHA-256
`33214DFDCF5ED49F35DF2B275F2F075322EB2E8B646F1F1690DFB7490D9CF2C9`.

## Đối chiếu danh sách kiểm thử tối thiểu

| Yêu cầu | Kiểm bằng | Kết quả |
| --- | --- | --- |
| Đăng nhập đúng / sai | OpenSSH, fzsftp, `cargo test`, giao diện | Đạt |
| Tài khoản bị vô hiệu hóa | OpenSSH; vô hiệu hóa từ giao diện khi đang có phiên → phiên bị ngắt, không đăng nhập lại được | Đạt |
| Quyền Chỉ đọc | OpenSSH, fzsftp, `cargo test`: chặn tải lên, tạo thư mục, xóa, đổi tên, setstat | Đạt |
| Hai tài khoản có thư mục riêng; truy cập ngoài thư mục | `..`, đường dẫn tuyệt đối, UNC, ADS, tên thiết bị, junction | Đạt |
| Tải lên / tải xuống tên tiếng Việt, đối chiếu SHA-256 | OpenSSH, WinSCP, psftp¹ | Đạt |
| Hai phiên truyền đồng thời | OpenSSH × 2; cả hai hiện trên giao diện kèm tốc độ | Đạt |
| Tệp đích đã tồn tại | Bản cũ giữ nguyên tới khi đóng tệp, sau đó được thay nguyên tử; phiên thứ hai ghi cùng đích bị từ chối | Đạt |
| Phiên mất kết nối | Ngắt tiến trình máy khách giữa chừng: lịch sử ghi Bị ngắt, tên đích chưa công bố, phần đã nhận được giữ | Đạt |
| Resume | OpenSSH `reput` và `reget`, psftp `reput`; lượt tiếp tục chỉ gửi phần còn thiếu | Đạt |
| Đóng / mở desktop khi đang truyền | Đóng cửa sổ (WM_CLOSE) lúc đang tải lên: service truyền tiếp; mở lại thấy ngay tệp đang truyền; SHA-256 khớp | Đạt |
| Khởi động lại service: cấu hình, tài khoản, fingerprint | Tắt cưỡng bức tiến trình service ở chế độ console rồi chạy lại: fingerprint, tài khoản, quyền, thư mục, cấu hình, lịch sử giữ nguyên; listener tự bật lại; bản tải dở vẫn tiếp tục được | Đạt (chế độ console) |
| Cổng bị chiếm | Khi đang chạy: báo tên tiến trình và PID, giữ cấu hình và listener cũ. Khi bật: trạng thái “Không bật được” kèm lý do | Đạt |
| Thư mục thiếu quyền NTFS | `icacls /deny`: giao diện báo “Thiếu quyền NTFS – Access is denied (os error 5)” và hướng dẫn cấp quyền | Đạt |
| Windows Service không chạy | Tắt tiến trình service: giao diện chuyển sang màn hình báo tình trạng, tự kết nối lại khi service chạy | Đạt một phần² |
| Cài và gỡ bản Windows x64 | — | **Chưa kiểm chứng** |

¹ psftp đọc tên tệp cục bộ theo bảng mã ANSI nên không mở được tên tiếng Việt ở phía máy khách;
tên phía máy chủ vẫn đúng UTF-8.
² Kiểm ở chế độ console. Các trạng thái “chưa cài” / “đã cài nhưng đang dừng” của Windows Service
dựa trên truy vấn Service Control Manager và chưa được chạy qua từng trạng thái.

## Tính năng mới trong đợt này

| Tính năng | Kiểm bằng | Kết quả |
| --- | --- | --- |
| Khóa SSH: thêm, gỡ, đăng nhập bằng khóa Ed25519, RSA, ECDSA; từ chối khóa riêng dán nhầm, khóa RSA 1024 bit, khóa trùng | OpenSSH `sftp -i`, `ssh-keygen` (đối chiếu fingerprint), `cargo test`, giao diện (dán khóa và chọn tệp `.pub` bằng hộp thoại mở tệp của Windows) | Đạt |
| Giới hạn theo tài khoản: hạn dùng, địa chỉ được phép, tốc độ mỗi chiều, hạn mức dung lượng | OpenSSH và curl (đo tốc độ thật, hạn mức tính cả tệp đang tải lên, hết hạn khi đang truyền), `cargo test`, giao diện | Đạt |
| Tài khoản khách: tên và mật khẩu ngẫu nhiên, hết hạn, tự xóa; mã QR | OpenSSH đăng nhập bằng thông tin trong mã QR do giao diện hiện; `cargo test` cho việc tự xóa | Đạt |
| Nhiều thư mục cho một tài khoản, mỗi thư mục một quyền | OpenSSH, WinSCP (8 MB qua tên tạm `.filepart`), psftp, curl FTP và FTPS; `cargo test` cho SFTP và FTP (thư mục thật trùng tên bị che, quyền riêng từng thư mục, chính thư mục bổ sung không xóa hay đổi tên được, đổi tên giữa hai thư mục bị từ chối, tải dở tiếp tục được) và cho IPC (hạn mức đo gộp mọi thư mục); giao diện thêm, đổi quyền, gỡ | Đạt |
| Hành động sau tải lên: chương trình và webhook | Chương trình PowerShell thật và máy chủ HTTP thật: chạy một lần cho mỗi tệp tải lên xong, nhận tên cuối sau khi máy khách đổi tên, tên tệp có ký tự đặc biệt không chèn được lệnh | Đạt³ |
| Danh sách phiên và ngắt từng phiên; danh sách địa chỉ bị khóa và mở khóa | Giao diện với OpenSSH thật | Đạt |
| Thống kê lưu lượng | `ctl traffic` khớp với lịch sử; biểu đồ trong giao diện có cột của hôm nay; `cargo test` cho ranh giới ngày theo múi giờ | Đạt |
| Xuất lịch sử ra CSV | Giao diện, qua hộp thoại lưu tệp của Windows: UTF-8 có BOM, mỗi lượt truyền một dòng, giữ tên tiếng Việt | Đạt⁴ |
| Sao lưu và khôi phục | `ctl backup`/`ctl restore` và giao diện: tài khoản, quyền, giới hạn, khóa SSH, thư mục bổ sung trở lại như lúc sao lưu; mật khẩu và khóa cũ đăng nhập được; tệp hỏng bị từ chối toàn bộ; phiên đang mở bị ngắt | Đạt |
| FTPS ngầm định | curl `ftps://`, WinSCP `ftps://` (ghim fingerprint), `cargo test`; máy khách FTP không mã hóa nối vào cổng này không nhận được gì | Đạt |
| Nhập chứng chỉ do CA cấp | CA thử nghiệm tạo bằng OpenSSL cấp chứng chỉ ECDSA P-256 và RSA 2048 bit: curl tin chuỗi chứng chỉ trên cả hai cổng mà không cần `-k`⁵; khóa riêng không khớp bị từ chối; tạo lại chứng chỉ tự ký | Đạt |
| Khay hệ thống | Bật tùy chọn rồi đóng cửa sổ: cửa sổ ẩn, tiến trình còn chạy; tùy chọn được nhớ | Đạt một phần⁶ |
| Thông báo của Windows | Lệnh gửi thông báo chạy không lỗi | Đạt một phần⁶ |
| Giao diện tối | Chọn Tối: nền, thẻ, ô nhập chuyển màu tối, chữ chuyển màu sáng; chọn Theo Windows thì theo cài đặt của máy | Đạt⁷ |
| Tiếng Anh | Chọn English: điều hướng, tiêu đề, nhãn, hộp thoại chỉnh tài khoản bằng tiếng Anh, số ít/số nhiều và cách viết số đúng; không còn chữ tiếng Việt của giao diện trên năm màn hình chính; chọn lại Tiếng Việt thì trở về | Đạt⁸ |

³ Thẻ “Sau khi tải lên” trong Cài đặt chưa có bước trong `ui_e2e.mjs`; phần này được kiểm qua IPC và `ctl`.
⁴ Chưa mở tệp bằng Excel.
⁵ Với CA thử nghiệm (không có danh sách thu hồi), curl dùng Schannel cần `--ssl-no-revoke`; chuỗi chứng chỉ và tên máy chủ vẫn được kiểm. Chưa thử với chứng chỉ của một CA công cộng.
⁶ Kịch bản không bấm được menu ở khay và không nhìn thấy được thông báo trên màn hình.
⁷ Đã xem ảnh chụp Tổng quan và hộp thoại chỉnh tài khoản ở giao diện tối; các hộp thoại khác chưa được xem.
⁸ Các hộp thoại khác, thông báo nổi, màn hình báo tình trạng dịch vụ và menu ở khay bằng tiếng Anh chưa được mở trong kịch bản; chúng chỉ được bảo đảm là có bản dịch (`i18n_check.mjs`). Ô ngày giờ hết hạn vẫn viết theo ngôn ngữ hiển thị của Windows; dòng bên dưới nhắc lại ngày bằng chữ.

## FTP và FTPS

| Nội dung | Kiểm bằng | Kết quả |
| --- | --- | --- |
| Đăng nhập đúng / sai, tài khoản tắt, quá số lần thử | ftplib, curl, `cargo test` | Đạt |
| Quyền Chỉ đọc; không ra ngoài thư mục được cấp (`..`, đường dẫn Windows, ADS, junction, tệp tạm) | ftplib, `cargo test` | Đạt |
| Tải lên / tải xuống tên tiếng Việt, 8 MB, SHA-256 khớp | ftplib, curl, WinSCP, `ftp.exe` | Đạt |
| FTPS tường minh: fingerprint chứng chỉ máy khách nhận trùng với giá trị service công bố | ftplib; WinSCP ghim đúng fingerprint thì kết nối, sai thì từ chối | Đạt |
| Mọi kết nối dữ liệu nối lại được phiên TLS của kết nối điều khiển (FileZilla yêu cầu), TLS 1.3 và 1.2 | ftplib có dùng lại phiên | Đạt¹ |
| Chế độ bắt buộc TLS: FTP không mã hóa bị từ chối, `PROT C` bị từ chối | ftplib, curl, `cargo test` | Đạt |
| Chế độ chủ động (PORT/EPRT) chỉ kết nối về chính máy khách | curl `--ftp-port -`, `ftp.exe`, `cargo test` | Đạt |
| Cổng dữ liệu thụ động nằm trong dải đã cấu hình | ftplib | Đạt |
| Máy khách bị tắt giữa chừng: Bị ngắt, tên đích chưa công bố, phần đã nhận được giữ | curl bị tắt 10 lần FTP + 10 lần FTPS, đều ghi Bị ngắt | Đạt |
| Máy khách FTPS đóng kết nối dữ liệu mà không gửi TLS close_notify sau khi gửi hết tệp | curl (Schannel), `cargo test` | Đạt |
| Tiếp tục tải lên (`curl -C - -T`, APPE) và tải xuống (`curl -C -`, REST) | curl; `cargo test` cho REST + STOR | Đạt |
| Tệp đích đã tồn tại; hai phiên cùng ghi một đích | `cargo test` | Đạt |
| Hạ quyền, vô hiệu hóa tài khoản, phiên rảnh, ABOR | `cargo test` | Đạt |
| Hai kiểu dừng máy chủ khi đang truyền qua FTP | curl | Đạt |
| Bật/tắt FTP khi đang chạy, cổng FTP bị chiếm, khởi động lại giữ cấu hình và chứng chỉ | `ctl`, giao diện, `cargo test` | Đạt |

¹ Đây là hành vi FileZilla đòi hỏi, được kiểm bằng `ftplib`; bản thân FileZilla chưa được chạy với FTP/FTPS.

## Luồng bắt buộc qua giao diện (`ui_e2e.mjs`)

Kịch bản điều khiển `FyleServer.exe` thật qua Chrome DevTools Protocol (chuột, bàn phím), trong
khi OpenSSH `sftp` và curl truyền tệp thật:

0. **Thiết lập nhanh** ba bước: thư mục không tồn tại và mật khẩu ngắn bị chặn tại đúng bước; hoàn
   tất thì tài khoản được tạo, địa chỉ và cổng được lưu, máy chủ bật, và OpenSSH đăng nhập được.
1. Chọn thư mục bằng **hộp thoại chọn thư mục của Windows** → thư mục hiện với tình trạng truy cập thật.
2. Tạo tài khoản Đọc/Ghi và Chỉ đọc; mật khẩu ngắn và tên trùng bị từ chối tại ô nhập.
3. Chọn địa chỉ LAN và cổng; nút “Lưu thay đổi” chỉ hiện khi có chỉnh sửa.
4. Bật máy chủ; nút sao chép đưa đúng `sftp://…` vào clipboard của Windows; fingerprint trên
   dashboard trùng với host key mà `ssh-keyscan` nhận được.
5. Máy khách duyệt, tải lên, tải xuống theo quyền; SHA-256 khớp.
6. Bảng “Đang truyền” hiện phần trăm (tải xuống), số byte (tải lên), tốc độ; lịch sử ghi kết quả.
   Bật FTP trong Cài đặt, địa chỉ FTP và fingerprint chứng chỉ trên Tổng quan, truyền thật bằng
   curl qua FTPS và FTP, lịch sử ghi giao thức, cổng FTP bị chiếm, chế độ bắt buộc TLS.
7. Đóng cửa sổ khi đang truyền, mở lại vẫn thấy phiên đang chạy.
8. Tắt và chạy lại service: dữ liệu và fingerprint giữ nguyên.

Ngoài ra: hai kiểu dừng máy chủ, vô hiệu hóa tài khoản đang có phiên, đặt lại mật khẩu, đổi
quyền, đổi cổng khi đang chạy, các tính năng mới nêu ở bảng trên, bố cục ở 1280 × 800 và
1024 × 640 với tỉ lệ 125% và 150%, focus bàn phím, nhãn cho nút chỉ có icon. Ảnh chụp từng bước
nằm trong `.test-data/ui-e2e-release`.

## Quan sát ở chế độ Windows Service

Các kịch bản kiểm thử chạy không nâng quyền nên không tự cài được service. Trên máy đang có một
Windows Service `FyleServer` do người dùng cài bằng một bản dựng trước của trình cài đặt. Từ phiên
không nâng quyền, quan sát được:

- service nằm ở `C:\Program Files\FyleServer`, trạng thái Running, chạy bằng
  `NT AUTHORITY\LocalService`;
- `C:\ProgramData\FyleServer` và host key không đọc được bằng tài khoản thường;
- service đang cài thuộc bản cũ hơn (giao thức IPC cũ); ứng dụng và `ctl` của bản này (giao thức 4)
  bị từ chối ở bước bắt tay với lỗi `unsupported_version`, đúng như thiết kế, cho tới khi chạy
  trình cài đặt mới.

Bản trình cài đặt mới nhất chưa được chạy trên máy này.

## Chưa kiểm chứng

Những mục dưới đây đã có mã và kịch bản nhưng **chưa được chạy thật**:

1. Trình cài đặt NSIS: cài mới và gỡ (không xóa dữ liệu) đã chạy trên runner của CI, xem mục 10.
   Chưa chạy: cập nhật đè lên bản cũ và tùy chọn “Xóa dữ liệu ứng dụng”. Việc nâng cấp cơ sở dữ
   liệu của bản phát hành đầu lên lược đồ hiện tại mới được kiểm bằng `cargo test` trên một cơ sở
   dữ liệu dựng lại theo lược đồ cũ, chưa phải trên dữ liệu thật của service đang cài.
2. Vòng đời Windows Service: khởi động lại service và giữ dữ liệu đã chạy trên runner của CI.
   Chưa chạy: tự chạy sau khi khởi động lại Windows, tự khởi động lại sau lỗi.
3. Ứng dụng desktop đã nâng quyền quản trị một service chạy bằng LocalService; thanh “chế độ chỉ
   đọc” và nút “Mở bằng quyền quản trị”.
4. Quyền NTFS của LocalService trên thư mục chia sẻ thật và lệnh `icacls` được hướng dẫn; chương
   trình “sau khi tải lên” chạy bằng tài khoản LocalService.
5. Tạo và gỡ quy tắc Tường lửa Windows; kết nối từ **máy khác** trong mạng LAN (mọi máy khách
   chạy trên cùng máy, kể cả khi kết nối qua địa chỉ LAN); danh sách địa chỉ được phép với địa
   chỉ của máy khác.
6. FileZilla: chưa truyền tệp bằng giao diện của nó qua giao thức nào. Với SFTP, bộ máy `fzsftp`
   đã bắt tay, đăng nhập, liệt kê, tạo thư mục, đổi tên, đặt thời gian sửa đổi và xóa thành công.
7. Tỉ lệ hiển thị 150% thật của Windows và việc kéo cửa sổ thật về 1024 × 640 (hai trường hợp
   này được giả lập bằng DevTools; 125% là cài đặt thật của máy).
8. Ổ đĩa đầy; tệp lớn hơn 50 MB; đường dẫn dài hơn 260 ký tự qua máy khách thật (đường dẫn dài
   chỉ được kiểm ở tầng sandbox trong `cargo test`).
9. Từ chối kết nối kênh điều khiển từ máy khác (`PIPE_REJECT_REMOTE_CLIENTS` và ACL đã được đặt).
10. Workflow GitHub Actions, ngày 09/12/2026, trên runner Windows Server 2025, cả hai job đều đạt:
    - Job kiểm tra: `cargo fmt`, `cargo clippy`, `cargo test`, build giao diện, và máy khách thật
      **139 đạt, 0 lỗi, 6 bỏ qua** (runner không có PuTTY, WinSCP, FileZilla).
    - Job trình cài đặt: build trình cài đặt rồi chạy `installer_smoke_test.ps1`, **23 bước đều
      đạt**: cài im lặng, tệp trong Program Files, service đăng ký, tự khởi động và chạy bằng
      LocalService, kênh điều khiển, listener tắt sau khi cài, quyền thư mục dữ liệu, host key,
      không tạo quy tắc tường lửa, tạo tài khoản và bật listener, tải lên và tải xuống bằng OpenSSH
      qua service đã cài (SHA-256 khớp), khởi động lại service giữ nguyên host key, tài khoản, cấu
      hình và lịch sử, dừng và khởi động bằng lệnh, gỡ im lặng (service và tệp thực thi bị xóa, dữ
      liệu được giữ).
    - Hai lần chạy đầu lỗi vì bản Rust của runner và vì chính các kịch bản kiểm thử (bảng mã
      console, tên thư mục tạm dạng 8.3, pipeline của Windows PowerShell); không lần nào do sản phẩm.
    - Job giao diện (`ui_e2e.mjs`) chỉ chạy tay và chưa từng chạy trên runner.
11. FTP/FTPS từ máy khác trong LAN, qua NAT hoặc qua tường lửa khác (dải cổng dữ liệu); mọi máy
    khách FTP đều chạy trên chính máy này.
12. Windows Explorer làm máy khách FTP; thiết bị thật dùng FTP hoặc FTPS ngầm định như máy quét,
    camera.
13. Chứng chỉ của một CA công cộng, chứng chỉ có nhiều chứng chỉ trung gian, và hành vi khi chứng
    chỉ hết hạn trong lúc đang dùng (giao diện chỉ cảnh báo “Sắp hết hạn” trước 30 ngày).
14. Quét mã QR của tài khoản khách bằng điện thoại; nội dung mã được đọc lại bằng chương trình.
15. Bấm menu của biểu tượng ở khay hệ thống; thông báo của Windows hiện trên màn hình; cả hai
    trên bản đã cài bằng trình cài đặt.
16. Khôi phục bản sao lưu trên một máy khác (thư mục không tồn tại, địa chỉ lắng nghe khác): mới
    kiểm trường hợp địa chỉ lắng nghe không có trên máy, trong `cargo test`.
17. Giao diện tối và tiếng Anh ở mọi hộp thoại, và trên Windows có ngôn ngữ hiển thị tiếng Việt.
18. Ký số trình cài đặt và tự cập nhật: **chưa làm**, vì cần chứng chỉ ký mã và một địa chỉ đặt
    bản cập nhật.
19. Quy tắc tường lửa phạm vi “mọi mạng” (`firewall allow --scope any`) và nút “Cho phép mọi
    mạng”: chưa chạy vì cần quyền quản trị. `firewall status` đã chạy thật trên máy phát triển
    và báo đúng mạng Wi-Fi đang là Công cộng cùng cảnh báo tương ứng.
20. Mở và đóng cổng trên router qua UPnP (`internet open`, `internet close`): chưa chạy. Router
    của máy phát triển nằm sau CGNAT nên mở cổng vô ích; `internet status` đã chạy thật với
    router này và xếp đúng địa chỉ WAN 100.x vào loại CGNAT. Các trường hợp địa chỉ công cộng,
    hai lớp router và router không có UPnP mới được kiểm ở phần xếp loại địa chỉ trong
    `cargo test`. Kết nối thật từ Internet chưa được thử.

## Lỗi tìm thấy và đã sửa nhờ kiểm thử thật

- Tải xuống bằng OpenSSH treo ở giữa tệp: vòng xử lý SFTP tuần tự không đọc kênh SSH trong lúc chờ
  cửa sổ gửi. Sửa bằng lớp đệm luôn đọc kênh (`channel_io.rs`), kèm kiểm thử pipelining 48 MB.
- `tauri-build` chép sidecar đè lên `fyleserver-service.exe` vừa build. Sidecar nay chỉ khai báo
  khi đóng gói.
- Nút “Lưu thay đổi” không ẩn sau khi lưu do so sánh cấu hình bằng `JSON.stringify`.
- Bố cục: thẻ “Dịch vụ” tràn ngang, cột đường dẫn quá hẹp ở 1024 px, nút xóa tài khoản bị cắt,
  nút lưu trôi khỏi tầm nhìn khi cuộn biểu mẫu; thông báo chế độ chỉ đọc bị cột phải che.
- FTPS: với TLS 1.3, chỉ kết nối dữ liệu đầu tiên nối lại được phiên TLS của kết nối điều khiển (vé
  phiên của rustls chỉ dùng một lần), điều mà FileZilla coi là lỗi. Chuyển sang vé không trạng thái.
- FTPS: tải lên bằng curl của Windows báo lỗi 426 dù tệp đã gửi đủ, vì Schannel đóng kết nối dữ
  liệu mà không gửi TLS close_notify. Máy chủ nay coi việc máy khách đóng kết nối là hết dữ liệu,
  như với FTP không mã hóa.
- Tệp tải dở không được dọn khi tài khoản bị xóa hoặc đổi thư mục; hạn mức dung lượng không tính
  tệp đang tải lên. Cả hai đã được sửa kèm kiểm thử.
- Cổng FTPS ngầm định: lần gọi đồng bộ cổng tự khóa chết vì giữ khóa đọc của kênh trạng thái trong
  lúc ghi vào chính kênh đó (tìm ra khi kiểm thử treo). Đã sửa.
- Tiếng Anh: “Đang bật” được dùng cho cả tài khoản đang bật lẫn máy chủ đang khởi động; hai nghĩa
  nay có bản dịch riêng theo ngữ cảnh.

## Lần chạy không ổn định đã gặp

- `ui_e2e.mjs` bản release, ngày 09/12/2026: bước “Thu về khay hệ thống: đóng cửa sổ chỉ ẩn cửa
  sổ” báo lỗi một lần (cửa sổ không còn tồn tại trong khi ứng dụng vẫn chạy); hai lần chạy lại sau
  đó đều đạt. Chưa xác định được nguyên nhân.
- `ui_e2e.mjs` bản debug từng dừng một lần ở bước FTP (nút “Lưu thay đổi” không ẩn trong thời gian
  chờ); chạy lại thì đạt và các lần chạy sau, kể cả trên bản release, đều đạt. Chưa xác định được
  nguyên nhân.
