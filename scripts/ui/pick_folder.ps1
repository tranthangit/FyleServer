# Chon mot thu muc trong hop thoai "chon thu muc" cua Windows do ung dung mo ra.
# Tim hop thoai bang UI Automation roi dat duong dan va bam nut xac nhan bang thong
# diep gui thang toi cac o dieu khien cua hop thoai. Khong gui phim hay chuot toan
# cuc nen khong anh huong cua so khac cua nguoi dung.
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [Parameter(Mandatory = $true)][string]$Path,
    [int]$TimeoutSeconds = 20
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -Namespace FyleTest -Name Win32 -MemberDefinition @'
[DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr dialog, int id);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr window, uint message, IntPtr wParam, string lParam);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
[DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
'@
$WM_SETTEXT = 0x000C
$BM_CLICK = 0x00F5
$ae = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]
$byPid = New-Object System.Windows.Automation.PropertyCondition($ae::ProcessIdProperty, $ProcessId)
$byDialogClass = New-Object System.Windows.Automation.PropertyCondition($ae::ClassNameProperty, '#32770')

$dialog = $null
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
while (-not $dialog -and (Get-Date) -lt $deadline) {
    foreach ($window in $ae::RootElement.FindAll($scope::Children, $byPid)) {
        if ($window.Current.ClassName -eq '#32770') { $dialog = $window; break }
        $found = $window.FindFirst($scope::Descendants, $byDialogClass)
        if ($found) { $dialog = $found; break }
    }
    if (-not $dialog) { Start-Sleep -Milliseconds 250 }
}
if (-not $dialog) { Write-Output 'ERROR=dialog-not-found'; exit 2 }
Write-Output ('TITLE=' + $dialog.Current.Name)
$handle = [IntPtr]$dialog.Current.NativeWindowHandle

# 1152 la o "Folder:" cua hop thoai chon thu muc; nut 1 la nut xac nhan.
$edit = [IntPtr]::Zero
$button = [IntPtr]::Zero
while (($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) -and (Get-Date) -lt $deadline) {
    $edit = [FyleTest.Win32]::GetDlgItem($handle, 1152)
    $button = [FyleTest.Win32]::GetDlgItem($handle, 1)
    if ($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
}
if ($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) { Write-Output 'ERROR=controls-not-found'; exit 3 }
Start-Sleep -Milliseconds 400
$null = [FyleTest.Win32]::SendMessageW($edit, $WM_SETTEXT, [IntPtr]::Zero, $Path)
Start-Sleep -Milliseconds 200
$null = [FyleTest.Win32]::PostMessageW($button, $BM_CLICK, [IntPtr]::Zero, [IntPtr]::Zero)
while ([FyleTest.Win32]::IsWindow($handle) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
if ([FyleTest.Win32]::IsWindow($handle)) { Write-Output 'ERROR=dialog-still-open'; exit 4 }
Write-Output 'OK'
