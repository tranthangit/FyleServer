# Lộ trình

Trạng thái các việc lớn. Chi tiết kiểm thử và những gì chưa được kiểm chứng nằm trong
[TEST-RESULTS.md](TEST-RESULTS.md).

## Đã có

- SFTP, FTPS (tường minh và ngầm định) và FTP dùng chung tài khoản, quyền, giới hạn và lịch sử.
- Service chạy nền độc lập với giao diện; trình cài đặt NSIS.
- Chẩn đoán kết nối: cảnh báo khi Windows xếp mạng là Công cộng, quy tắc tường lửa phạm vi LAN
  hoặc mọi mạng, và thẻ “Kết nối từ Internet” (UPnP, phát hiện CGNAT).

## Cần người thử

- Kết nối từ một máy khác trong mạng LAN và từ Internet qua router có địa chỉ công cộng.
- Chạy trên Windows 10 (CI đã cài, truyền tệp và gỡ trên Windows Server 2025).
- Nâng cấp đè lên bản đang cài bằng trình cài đặt.

## Dự kiến

- Ký số trình cài đặt và các tệp thực thi (cần chứng chỉ ký mã).
- Tự cập nhật trong ứng dụng.
- Nút cấp quyền NTFS cho service ngay trong ứng dụng.
- README, trình cài đặt và dòng lệnh `ctl` bằng tiếng Anh.
- Danh sách giấy phép của các thư viện bên thứ ba kèm theo bản phát hành.
