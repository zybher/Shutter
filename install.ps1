# Build Shutter in release mode, install to %LOCALAPPDATA%\Shutter\shutter.exe, and relaunch.
$ErrorActionPreference = "Stop"

$destDir = Join-Path $env:LOCALAPPDATA "Shutter"
$destExe = Join-Path $destDir "shutter.exe"

Write-Host "Building Shutter (release)..." -ForegroundColor Cyan
cargo build --release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "Stopping running Shutter..." -ForegroundColor Yellow
Stop-Process -Name shutter -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 250

New-Item -ItemType Directory -Force -Path $destDir | Out-Null
Copy-Item "target\release\shutter.exe" $destExe -Force
Copy-Item "target\release\shutter.exe" ".\shutter.exe" -Force

# Ensure startup registry points to the LocalAppData install
Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "Shutter" -Value "`"$destExe`""

Write-Host "Launching $destExe..." -ForegroundColor Green
Start-Process $destExe
Start-Sleep -Seconds 2
$p = Get-Process shutter -ErrorAction SilentlyContinue
if ($p) {
    $mb = [Math]::Round($p.WorkingSet64 / 1MB, 2)
    Write-Host "Shutter is running in the tray (PID $($p.Id), $mb MB RAM)." -ForegroundColor Green
}
