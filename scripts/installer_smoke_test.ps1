# Kiem thu cai dat that cua FyleServer tren Windows x64:
#   cai im lang -> service chay bang LocalService -> tao tai khoan -> truyen tep qua SFTP
#   -> khoi dong lai service (kiem tra du lieu con nguyen) -> go cai dat.
#
# Phai chay trong PowerShell "Run as administrator":
#   powershell -ExecutionPolicy Bypass -File scripts\installer_smoke_test.ps1
#
# Kich ban tu choi chay neu may da co FyleServer (service hoac thu muc du lieu), de
# khong dung vao ban cai dat that. No chi xoa nhung gi chinh no tao ra.
param(
    # Mac dinh: trinh cai dat moi nhat trong target\release\bundle\nsis.
    [string]$Installer,
    [int]$Port = 2229,
    # Giu lai ban cai dat sau khi kiem thu (bo qua buoc go).
    [switch]$KeepInstalled
)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$root = Split-Path -Parent $PSScriptRoot
$failures = 0

function Check([string]$name, $ok, [string]$detail = '') {
    if ($ok) {
        Write-Host "[PASS] $name"
    } else {
        $script:failures++
        Write-Host "[FAIL] $name - $detail"
    }
}

function Invoke-Ctl {
    # Chay `fyleserver-service.exe ctl ...` va tra ve doi tuong JSON.
    $output = & $script:serviceExe ctl @args 2>&1
    if ($LASTEXITCODE -ne 0) { throw "ctl $($args -join ' ') that bai: $output" }
    return ($output -join "`n") | ConvertFrom-Json
}

function Wait-Until([scriptblock]$condition, [int]$seconds = 30) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        try { if (& $condition) { return $true } } catch { }
        Start-Sleep -Milliseconds 300
    }
    return $false
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = New-Object Security.Principal.WindowsPrincipal($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host 'Kich ban nay can quyen quan tri (Run as administrator).'
    exit 2
}

$installDir = Join-Path $env:ProgramFiles 'FyleServer'
$dataDir = Join-Path $env:ProgramData 'FyleServer'
$serviceExe = Join-Path $installDir 'fyleserver-service.exe'
if ((Get-Service FyleServer -ErrorAction SilentlyContinue) -or (Test-Path $dataDir) -or (Test-Path $installDir)) {
    Write-Host "May nay da co FyleServer (service, $installDir hoac $dataDir). Hay go truoc khi chay kiem thu."
    exit 2
}
if (-not $Installer) {
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
    $latest = Get-ChildItem (Join-Path $target 'release\bundle\nsis\*-setup.exe') -ErrorAction SilentlyContinue | Sort-Object LastWriteTime | Select-Object -Last 1
    if (-not $latest) { Write-Host 'Chua co trinh cai dat. Chay scripts\build-installer.ps1 truoc.'; exit 2 }
    $Installer = $latest.FullName
}
function Invoke-Sftp([string]$commands) {
    # Dua lenh cho sftp qua mot tep lam stdin va tra ve ma thoat. Khong dung pipeline cua
    # PowerShell: Windows PowerShell co the chen BOM vao dau luong stdin cua chuong trinh con,
    # lam hong lenh dau tien. Duong dan trong lenh la tuong doi so voi thu muc lam viec.
    $file = Join-Path $script:work 'sftp-commands.txt'
    [System.IO.File]::WriteAllText($file, $commands, (New-Object System.Text.UTF8Encoding($false)))
    $arguments = $script:sshOptions + 'smoketest@127.0.0.1'
    $process = Start-Process -FilePath $script:sftp -ArgumentList $arguments -WorkingDirectory $script:work `
        -RedirectStandardInput $file -NoNewWindow -Wait -PassThru
    return $process.ExitCode
}

$sftp = Join-Path $env:SystemRoot 'System32\OpenSSH\sftp.exe'
if (-not (Test-Path $sftp)) { Write-Host 'Khong tim thay OpenSSH sftp.exe'; exit 2 }

$id = [guid]::NewGuid().ToString('N').Substring(0, 8)
# Thu muc chia se nam ngoai ho so nguoi dung de tai khoan LocalService truy cap duoc.
$share = Join-Path $env:SystemDrive "\FyleServerInstallTest-$id"
# Get-Item: $env:TEMP co the mang ten rut gon 8.3 (RUNNER~1), con service bao ten day du.
$work = Join-Path (Get-Item $env:TEMP).FullName "fyle-install-test-$id"
$password = "Smoke-$id-Pw1"
New-Item -ItemType Directory -Force $share, $work | Out-Null

try {
    Write-Host "Trinh cai dat: $Installer"
    $install = Start-Process -FilePath $Installer -ArgumentList '/S' -Wait -PassThru
    Check 'trinh cai dat chay im lang (/S) va tra ma thoat 0' ($install.ExitCode -eq 0) "ma thoat $($install.ExitCode)"
    Check 'ung dung desktop va service duoc dat vao Program Files' ((Test-Path (Join-Path $installDir 'FyleServer.exe')) -and (Test-Path $serviceExe))

    $registered = Wait-Until { (Get-CimInstance Win32_Service -Filter "Name='FyleServer'").State -eq 'Running' } 45
    $service = Get-CimInstance Win32_Service -Filter "Name='FyleServer'"
    Check 'Windows Service duoc dang ky va dang chay sau khi cai' $registered "trang thai: $($service.State)"
    Check 'service tu khoi dong cung Windows' ($service.StartMode -eq 'Auto') $service.StartMode
    Check 'service chay bang tai khoan quyen thap LocalService' ($service.StartName -eq 'NT AUTHORITY\LocalService') $service.StartName

    $ready = Wait-Until { (Invoke-Ctl status).status.run_mode -eq 'service' } 30
    $status = Invoke-Ctl status
    Check 'kenh dieu khien Named Pipe hoat dong va xac nhan nguoi goi la quan tri vien' ($ready -and $status.caller.is_admin -and $status.caller.can_administer) ($status.caller | ConvertTo-Json -Compress)
    Check 'listener SFTP tat sau khi cai (khong tu mo cong)' ($status.status.listener.state -eq 'stopped') $status.status.listener.state

    $acl = (& icacls $dataDir) -join "`n"
    Check 'thu muc du lieu chi cap quyen cho SYSTEM, Administrators va SID cua service' (($acl -match 'NT SERVICE\\FyleServer') -and ($acl -notmatch 'BUILTIN\\Users') -and ($acl -notmatch 'Everyone') -and ($acl -notmatch 'Authenticated Users')) $acl
    Check 'SSH host key duoc tao trong thu muc du lieu' (Test-Path (Join-Path $dataDir 'keys\ssh_host_ed25519_key'))
    $firewall = (& $serviceExe firewall status) | ConvertFrom-Json
    Check 'trinh cai dat khong tao quy tac tuong lua nao' (-not $firewall.rule_present)

    # Cap quyen NTFS cho SID rieng cua service tren thu muc chia se.
    & icacls $share /grant 'NT SERVICE\FyleServer:(OI)(CI)M' | Out-Null
    Invoke-Ctl add-account smoketest --folder $share --access rw --password $password | Out-Null
    Invoke-Ctl settings --listen 127.0.0.1 --port $Port | Out-Null
    $started = Invoke-Ctl start
    Check 'tao tai khoan, dat cong va bat listener qua kenh dieu khien' ($started.status.listener.state -eq 'running') ($started.status.listener | ConvertTo-Json -Compress)

    $upload = Join-Path $work 'upload.bin'
    $download = Join-Path $work 'download.bin'
    $bytes = New-Object byte[] (5MB)
    (New-Object System.Random).NextBytes($bytes)
    [System.IO.File]::WriteAllBytes($upload, $bytes)
    $askpass = Join-Path $work 'askpass.cmd'
    Set-Content -Path $askpass -Value '@echo %FYLE_PW%' -Encoding Ascii
    $env:SSH_ASKPASS = $askpass
    $env:SSH_ASKPASS_REQUIRE = 'force'
    $env:DISPLAY = 'fyle'
    $env:FYLE_PW = $password
    $sshOptions = @('-P', "$Port", '-o', 'StrictHostKeyChecking=no', '-o', 'UserKnownHostsFile=NUL', '-o', 'PreferredAuthentications=password', '-o', 'LogLevel=ERROR')
    Invoke-Sftp "put upload.bin `"smoke test.bin`"`nget `"smoke test.bin`" download.bin`nbye`n" | Out-Null
    $published = Join-Path $share 'smoke test.bin'
    $sameHash = (Test-Path $published) -and (Test-Path $download) -and
        ((Get-FileHash $upload).Hash -eq (Get-FileHash $published).Hash) -and ((Get-FileHash $upload).Hash -eq (Get-FileHash $download).Hash)
    Check 'may khach OpenSSH tai len va tai xuong qua service da cai, SHA-256 khop' $sameHash

    $before = Invoke-Ctl snapshot
    $historyBefore = (Invoke-Ctl history --limit 100).entries.Count
    Restart-Service FyleServer -Force
    $back = Wait-Until { (Invoke-Ctl status).status.listener.state -eq 'running' } 45
    $after = Invoke-Ctl snapshot
    $historyAfter = (Invoke-Ctl history --limit 100).entries.Count
    Check 'khoi dong lai service: listener tu bat lai' $back
    Check 'khoi dong lai service: fingerprint host key khong doi' ($after.snapshot.status.host_key.fingerprint_sha256 -eq $before.snapshot.status.host_key.fingerprint_sha256)
    Check 'khoi dong lai service: tai khoan va cau hinh duoc giu' (($after.snapshot.accounts.Count -eq 1) -and ($after.snapshot.accounts[0].username -eq 'smoketest') -and ($after.snapshot.status.settings.port -eq $Port))
    Check 'khoi dong lai service: lich su truyen duoc giu' (($historyBefore -ge 2) -and ($historyAfter -eq $historyBefore)) "$historyBefore -> $historyAfter"
    $loginExit = Invoke-Sftp "ls`nbye`n"
    Check 'dang nhap lai duoc sau khi khoi dong lai service' ($loginExit -eq 0)

    & $serviceExe stop | Out-Null
    # Qua cmd: voi ErrorActionPreference = Stop, Windows PowerShell bien dong stderr dau tien cua
    # mot chuong trinh thanh loi dung kich ban, trong khi o day loi la dieu duoc mong doi.
    cmd /c "`"$serviceExe`" ctl status >NUL 2>&1"
    Check 'service dung: cong cu dieu khien bao khong ket noi duoc' ($LASTEXITCODE -ne 0)
    & $serviceExe start | Out-Null
    Check 'khoi dong lai service bang lenh start' ((Get-Service FyleServer).Status -eq 'Running')

    if (-not $KeepInstalled) {
        $uninstaller = Join-Path $installDir 'uninstall.exe'
        $uninstall = Start-Process -FilePath $uninstaller -ArgumentList '/S', "_?=$installDir" -Wait -PassThru
        Check 'trinh go cai dat chay im lang va tra ma thoat 0' ($uninstall.ExitCode -eq 0) "ma thoat $($uninstall.ExitCode)"
        $gone = Wait-Until { -not (Get-Service FyleServer -ErrorAction SilentlyContinue) } 30
        Check 'go cai dat: Windows Service bi xoa' $gone
        Check 'go cai dat: tep thuc thi bi xoa khoi Program Files' ((-not (Test-Path $serviceExe)) -and (-not (Test-Path (Join-Path $installDir 'FyleServer.exe'))))
        Check 'go cai dat (khong chon xoa du lieu): cau hinh, tai khoan va host key duoc giu lai' (Test-Path (Join-Path $dataDir 'fyleserver.db'))
    }
} catch {
    $failures++
    Write-Host "[FAIL] kich ban dung giua chung - $($_.Exception.Message)"
} finally {
    if (-not $KeepInstalled) {
        # Don dep: chi xoa nhung gi kich ban nay tao ra (da kiem tra chung chua ton tai luc bat dau).
        if (Get-Service FyleServer -ErrorAction SilentlyContinue) {
            if (Test-Path $serviceExe) { & $serviceExe uninstall | Out-Null }
        }
        foreach ($path in @($dataDir, $installDir)) {
            if (Test-Path $path) { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue }
        }
    }
    foreach ($path in @($share, $work)) {
        if (Test-Path $path) { Remove-Item -LiteralPath $path -Recurse -Force -ErrorAction SilentlyContinue }
    }
}

Write-Host ''
if ($failures -eq 0) { Write-Host 'Ket qua: tat ca cac buoc deu dat' } else { Write-Host "Ket qua: $failures buoc loi" }
exit ([Math]::Min($failures, 1))
