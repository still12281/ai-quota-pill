[CmdletBinding()]
param(
    [switch]$SkipTests,
    [switch]$DebugBuild
)

$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$ProjectRoot = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $ProjectRoot

# Ensure Rust toolchain is discoverable even when PATH is minimal
$CargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if ((Test-Path -LiteralPath $CargoBin) -and ($env:PATH -notlike "*$CargoBin*")) {
    $env:PATH = "$CargoBin;$env:PATH"
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "未找到 cargo，请先安装 Rust (https://rustup.rs/) 并确保 %USERPROFILE%\.cargo\bin 在 PATH 中。"
}

Write-Host "==> Rust 工具链信息" -ForegroundColor Cyan
rustc --version
cargo --version

if (-not $SkipTests) {
    Write-Host "`n==> 运行单元测试 (cargo test)" -ForegroundColor Cyan
    cargo test
    if ($LASTEXITCODE -ne 0) { throw "cargo test 失败" }
}

$ProfileDir = if ($DebugBuild) { 'debug' } else { 'release' }
Write-Host "`n==> 编译 $ProfileDir 产物" -ForegroundColor Cyan
if ($DebugBuild) {
    cargo build
} else {
    cargo build --release
}
if ($LASTEXITCODE -ne 0) { throw "cargo build 失败" }

$ExeSrc = Join-Path $ProjectRoot "target\$ProfileDir\ai-quota-pill.exe"
if (-not (Test-Path -LiteralPath $ExeSrc)) {
    throw "未找到构建产物: $ExeSrc"
}

$DistDir = Join-Path $ProjectRoot 'dist'
New-Item -ItemType Directory -Path $DistDir -Force | Out-Null

$ExeDst = Join-Path $DistDir 'ai-quota-pill.exe'
Copy-Item -LiteralPath $ExeSrc -Destination $ExeDst -Force

$ZipPath = Join-Path $DistDir 'ai-quota-pill-win64-portable.zip'
if (Test-Path -LiteralPath $ZipPath) {
    Remove-Item -LiteralPath $ZipPath -Force
}

$StageDir = Join-Path $DistDir '_portable_stage'
if (Test-Path -LiteralPath $StageDir) {
    Remove-Item -LiteralPath $StageDir -Recurse -Force
}
New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
Copy-Item -LiteralPath $ExeDst -Destination (Join-Path $StageDir 'ai-quota-pill.exe') -Force
Copy-Item -LiteralPath (Join-Path $ProjectRoot 'README.md') -Destination (Join-Path $StageDir 'README.md') -Force
Copy-Item -LiteralPath (Join-Path $ProjectRoot 'LICENSE') -Destination (Join-Path $StageDir 'LICENSE') -Force

Compress-Archive -Path (Join-Path $StageDir '*') -DestinationPath $ZipPath -CompressionLevel Optimal
Remove-Item -LiteralPath $StageDir -Recurse -Force

$ExeInfo = Get-Item -LiteralPath $ExeDst
$ZipInfo = Get-Item -LiteralPath $ZipPath
$Hash = (Get-FileHash -LiteralPath $ExeDst -Algorithm SHA256).Hash

Write-Host "`n==> 构建完成!" -ForegroundColor Green
Write-Host ("  单文件便携版 : {0} ({1:N2} MB)" -f $ExeDst, ($ExeInfo.Length / 1MB))
Write-Host ("  便携压缩包   : {0} ({1:N2} MB)" -f $ZipPath, ($ZipInfo.Length / 1MB))
Write-Host ("  EXE SHA256   : {0}" -f $Hash)
