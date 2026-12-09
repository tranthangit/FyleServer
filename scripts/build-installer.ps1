# Build ban phat hanh va trinh cai dat NSIS x64 cua FyleServer.
#
#   powershell -ExecutionPolicy Bypass -File scripts/build-installer.ps1
#
# Ket qua: target\release\bundle\nsis\FyleServer_<phien ban>_x64-setup.exe
# Trinh cai dat chua ung dung desktop va fyleserver-service.exe (sidecar); khi cai no
# dang ky Windows Service. Lan dau chay, Tauri tu tai bo cong cu NSIS ve may.
param(
    # Bo qua `pnpm install` neu node_modules da day du.
    [switch]$SkipFrontendInstall
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$triple = 'x86_64-pc-windows-msvc'
# Ton trong CARGO_TARGET_DIR neu duoc dat, vi du khi target\release dang bi khoa boi mot
# service da cai tu chinh thu muc build.
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }

function Invoke-Step([string]$name, [scriptblock]$action) {
    Write-Host "==> $name"
    & $action
    if ($LASTEXITCODE -ne 0) { throw "$name that bai (ma thoat $LASTEXITCODE)" }
}

# NSIS chi doc dung tieng Viet khi tep hook co BOM UTF-8.
$hooks = Join-Path $root 'desktop\src-tauri\nsis\hooks.nsh'
$head = [System.IO.File]::ReadAllBytes($hooks) | Select-Object -First 3
if (-not ($head.Count -eq 3 -and $head[0] -eq 0xEF -and $head[1] -eq 0xBB -and $head[2] -eq 0xBF)) {
    throw "desktop\src-tauri\nsis\hooks.nsh phai duoc luu o dang UTF-8 co BOM"
}

Push-Location $root
try {
    Invoke-Step 'Build fyleserver-service (release)' { cargo build --release --locked -p fyle-service }

    # Tauri dong goi sidecar tu binaries\<ten>-<target triple>.exe.
    $binaries = Join-Path $root 'desktop\src-tauri\binaries'
    New-Item -ItemType Directory -Force $binaries | Out-Null
    Copy-Item (Join-Path $target 'release\fyleserver-service.exe') (Join-Path $binaries "fyleserver-service-$triple.exe") -Force

    Push-Location (Join-Path $root 'desktop')
    try {
        if (-not $SkipFrontendInstall) {
            Invoke-Step 'Cai dat goi frontend' { pnpm install --frozen-lockfile }
        }
        # tauri.bundle.conf.json bo sung sidecar vao cau hinh dong goi (xem AGENTS.md).
        # Goi thang node thay vi `pnpm tauri`: shim pnpm.ps1 cua PowerShell nuot mat dau `--`.
        Invoke-Step 'Build ung dung desktop va trinh cai dat' { node node_modules/@tauri-apps/cli/tauri.js build --config src-tauri/tauri.bundle.conf.json -- --locked }
    } finally {
        Pop-Location
    }

    $installers = Get-ChildItem (Join-Path $target 'release\bundle\nsis\*-setup.exe')
    if (-not $installers) { throw "Khong thay trinh cai dat trong $target\release\bundle\nsis" }
    foreach ($installer in $installers) {
        $hash = (Get-FileHash $installer.FullName -Algorithm SHA256).Hash
        Write-Host ("Trinh cai dat: {0} ({1:N1} MB)" -f $installer.FullName, ($installer.Length / 1MB))
        Write-Host "SHA-256      : $hash"
    }
} finally {
    Pop-Location
}
