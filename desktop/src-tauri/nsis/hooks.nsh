; Móc cài đặt của FyleServer cho trình cài NSIS do Tauri sinh ra.
;
; LƯU Ý: tệp này phải được lưu ở dạng UTF-8 CÓ BOM, nếu không NSIS sẽ đọc sai các
; chuỗi tiếng Việt. scripts/build-installer.ps1 kiểm tra điều này trước khi đóng gói.
; Trình cài chạy ở chế độ perMachine nên các lệnh dưới đây đã có quyền quản trị.

!macro NSIS_HOOK_PREINSTALL
  ; Khi cập nhật: dừng service để thay được tệp thực thi. Các phiên đang mở bị ngắt;
  ; phần tải lên dở được giữ lại để máy khách tiếp tục sau.
  ${If} ${FileExists} "$INSTDIR\fyleserver-service.exe"
    Push $R9
    DetailPrint "Đang dừng dịch vụ FyleServer..."
    nsExec::ExecToLog '"$INSTDIR\fyleserver-service.exe" stop'
    Pop $R9
    Pop $R9
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Đăng ký Windows Service chạy bằng LocalService, tạo thư mục dữ liệu với ACL chặt
  ; và khởi động service. Không mở cổng tường lửa nào.
  Push $R9
  DetailPrint "Đang đăng ký dịch vụ FyleServer..."
  nsExec::ExecToLog '"$INSTDIR\fyleserver-service.exe" install'
  Pop $R9
  ${If} $R9 != 0
    SetErrorLevel 3
    MessageBox MB_ICONEXCLAMATION|MB_OK "Không đăng ký được dịch vụ FyleServer (mã $R9).$\nBạn có thể cài lại dịch vụ từ ứng dụng FyleServer." /SD IDOK
  ${EndIf}
  Pop $R9
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Push $R9
  DetailPrint "Đang gỡ dịch vụ FyleServer..."
  ; Khi gỡ để cập nhật thì giữ quy tắc tường lửa mà quản trị viên đã tạo.
  ${If} $UpdateMode <> 1
    nsExec::ExecToLog '"$INSTDIR\fyleserver-service.exe" firewall remove'
    Pop $R9
  ${EndIf}
  ; Chỉ xóa cấu hình, tài khoản, lịch sử và host key khi người dùng chọn xóa dữ liệu
  ; ứng dụng và đây không phải lần gỡ để cập nhật.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    nsExec::ExecToLog '"$INSTDIR\fyleserver-service.exe" uninstall --purge-data'
  ${Else}
    nsExec::ExecToLog '"$INSTDIR\fyleserver-service.exe" uninstall'
  ${EndIf}
  Pop $R9
  Pop $R9
!macroend
