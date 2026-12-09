# Dien ten tep vao hop thoai "mo tep" hoac "luu tep" cua Windows do ung dung mo ra roi bam
# nut xac nhan. Tim hop thoai bang UI Automation, tim o ten tep trong cac cua so con cua no,
# roi gui thong diep thang toi cac o dieu khien. Khong gui phim hay chuot toan cuc nen khong
# anh huong cua so khac cua nguoi dung.
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [Parameter(Mandatory = $true)][string]$Path,
    [int]$TimeoutSeconds = 20
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class FyleFileDialog {
    delegate bool EnumProc(IntPtr window, IntPtr lParam);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumProc callback, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassNameW(IntPtr window, StringBuilder text, int max);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr dialog, int id);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageW(IntPtr window, uint message, IntPtr wParam, string lParam);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);

    // O ten tep la mot cua so lop Edit: ma 1001 trong hop thoai luu, 1148 trong hop thoai mo.
    public static IntPtr FileNameEdit(IntPtr dialog) {
        IntPtr found = IntPtr.Zero;
        EnumChildWindows(dialog, (window, unused) => {
            var name = new StringBuilder(64);
            GetClassNameW(window, name, name.Capacity);
            int id = GetDlgCtrlID(window);
            if (name.ToString() == "Edit" && (id == 1001 || id == 1148)) {
                found = window;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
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

# Nut 1 la nut xac nhan (Save hoac Open).
$edit = [IntPtr]::Zero
$button = [IntPtr]::Zero
while (($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) -and (Get-Date) -lt $deadline) {
    $edit = [FyleFileDialog]::FileNameEdit($handle)
    $button = [FyleFileDialog]::GetDlgItem($handle, 1)
    if ($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) { Start-Sleep -Milliseconds 250 }
}
if ($edit -eq [IntPtr]::Zero -or $button -eq [IntPtr]::Zero) { Write-Output 'ERROR=controls-not-found'; exit 3 }
Start-Sleep -Milliseconds 400
$null = [FyleFileDialog]::SendMessageW($edit, $WM_SETTEXT, [IntPtr]::Zero, $Path)
Start-Sleep -Milliseconds 200
$null = [FyleFileDialog]::PostMessageW($button, $BM_CLICK, [IntPtr]::Zero, [IntPtr]::Zero)
while ([FyleFileDialog]::IsWindow($handle) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 100 }
if ([FyleFileDialog]::IsWindow($handle)) { Write-Output 'ERROR=dialog-still-open'; exit 4 }
Write-Output 'OK'
