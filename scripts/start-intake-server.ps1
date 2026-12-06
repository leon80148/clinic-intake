# Clinic AI Pre-Visit Intake Windows 伺服器啟動腳本
$ErrorActionPreference = 'Stop'
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot
$exe = Join-Path $repoRoot 'target\release\clinic-intake.exe'
if (-not (Test-Path $exe)) {
  throw "找不到執行檔：$exe，請先執行 cargo build --release"
}
& $exe
