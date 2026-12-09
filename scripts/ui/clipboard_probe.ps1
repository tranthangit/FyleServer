# Kiem tra nut "Sao chep" cua ung dung co dua dung van ban vao clipboard cua Windows.
# Noi dung clipboard hien co cua nguoi dung duoc luu lai va khoi phuc sau khi kiem
# tra, va khong bao gio duoc in ra.
param([Parameter(Mandatory = $true)][string]$Expect)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$clipboard = [System.Windows.Forms.Clipboard]
$backup = New-Object System.Windows.Forms.DataObject
$kept = 0
$original = $clipboard::GetDataObject()
if ($original) {
    foreach ($format in $original.GetFormats($false)) {
        try {
            $value = $original.GetData($format, $false)
            if ($null -ne $value) { $backup.SetData($format, $false, $value); $kept++ }
        } catch { }
    }
}
[Console]::Out.WriteLine('READY')
[Console]::Out.Flush()
$null = [Console]::In.ReadLine()
$now = ''
if ($clipboard::ContainsText()) { $now = $clipboard::GetText() }
if ($now -eq $Expect) { [Console]::Out.WriteLine('MATCH') } else { [Console]::Out.WriteLine('MISMATCH') }
if ($kept -gt 0) { $clipboard::SetDataObject($backup, $true) } else { $clipboard::Clear() }
