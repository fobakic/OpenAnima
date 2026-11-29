# ==============================================================================
# OpenAnima — Automated Pure-Rust Build and Packaging Script
# Produces:
#   1. Portable ZIP (OpenAnima-v0.3.0-portable.zip)
#   2. Standalone Single-File EXE (OpenAnima-v0.3.0-standalone.exe)
#   3. SHA256SUMS.txt
# ==============================================================================

param(
    [string]$Version = "0.3.0",
    [switch]$SkipSelfContained = $false
)

$ErrorActionPreference = "Stop"
$ScriptRoot = $PSScriptRoot
if (-not $ScriptRoot) { $ScriptRoot = Get-Location }

$Root = (Resolve-Path $ScriptRoot).Path
$CoreDir = Join-Path $Root "OpenAnima\OpenAnima.Core"
$OutputDir = Join-Path $Root "releases"
$TempDir = Join-Path $Root "dist"

Write-Host ""
Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "       OpenAnima v$Version - Automated Release Builder      " -ForegroundColor Cyan
Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host ""

# 1. Check tools
Write-Host "[1/4] Checking Rust build toolchain..." -ForegroundColor Yellow
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Error "Rust compiler (cargo) not found in PATH. Install Rust from https://rustup.rs"
}
$cargoVer = (cargo --version).Trim()
Write-Host "  -> cargo: $cargoVer" -ForegroundColor Gray

# Ensure output & temp directories without deleting runtime folders (Packages/Animations/Pets) inside releases/
if (-not (Test-Path $OutputDir)) { New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null }
if (Test-Path $TempDir) { Remove-Item $TempDir -Recurse -Force }
New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

# 2. Build Rust Monolith (Release)
Write-Host "`n[2/4] Building OpenAnima (openanima-core.exe)..." -ForegroundColor Yellow
Push-Location $CoreDir
try {
    $env:CARGO_INCREMENTAL = "0"
    cargo build --release --all-features
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }
}
finally {
    Pop-Location
}

$CoreExe = Join-Path $CoreDir "target\release\openanima-core.exe"
if (-not (Test-Path $CoreExe)) {
    Write-Error "openanima-core.exe was not produced by cargo!"
}
$CoreSizeKb = [math]::Round((Get-Item $CoreExe).Length / 1KB, 1)
Write-Host "  -> openanima-core.exe built successfully ($CoreSizeKb KB)" -ForegroundColor Green

# 3. Package Portable ZIP & Standalone Single-File EXE
Write-Host "`n[3/4] Packaging release artifacts..." -ForegroundColor Yellow
$PortableFolder = Join-Path $TempDir "OpenAnima-v$Version-portable"
New-Item -ItemType Directory -Path $PortableFolder -Force | Out-Null

Copy-Item $CoreExe -Destination (Join-Path $PortableFolder "OpenAnima.exe") -Force
foreach ($readme in @("README.md", "README.ru.md")) {
    $src = Join-Path $Root $readme
    if (-not (Test-Path $src)) { $src = Join-Path $Root "OpenAnima\$readme" }
    if (Test-Path $src) { Copy-Item $src -Destination (Join-Path $PortableFolder $readme) -Force }
}

$PortableZip = Join-Path $OutputDir "OpenAnima-v$Version-portable.zip"
Compress-Archive -Path "$PortableFolder\*" -DestinationPath $PortableZip -CompressionLevel Optimal -Force
$ZipSizeMb = [math]::Round((Get-Item $PortableZip).Length / 1MB, 2)
Write-Host "  -> Portable ZIP created: $PortableZip ($ZipSizeMb MB)" -ForegroundColor Green

$StandaloneExe = Join-Path $OutputDir "OpenAnima-v$Version-standalone.exe"
Copy-Item $CoreExe -Destination $StandaloneExe -Force
$StandaloneSizeMb = [math]::Round((Get-Item $StandaloneExe).Length / 1MB, 2)
Write-Host "  -> Standalone EXE created: $StandaloneExe ($StandaloneSizeMb MB)" -ForegroundColor Green

# 4. Generate Checksums (SHA256)
Write-Host "`n[4/4] Generating SHA-256 checksums..." -ForegroundColor Yellow
$ChecksumFile = Join-Path $OutputDir "SHA256SUMS.txt"
$Checksums = @()
Get-ChildItem $OutputDir -File | Where-Object { $_.Name -like "OpenAnima-v$Version-*" } | ForEach-Object {
    $h = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower()
    $Checksums += "$h  $($_.Name)"
}
$Checksums | Out-File -FilePath $ChecksumFile -Encoding ascii
Write-Host "  -> Checksums saved to $ChecksumFile" -ForegroundColor Green

Remove-Item $TempDir -Recurse -Force -ErrorAction SilentlyContinue

Write-Host ""
Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "               BUILD COMPLETED SUCCESSFULLY!              " -ForegroundColor Green
Write-Host "==========================================================" -ForegroundColor Cyan
Write-Host "Artifacts location: $OutputDir" -ForegroundColor White
Write-Host ""

Get-ChildItem $OutputDir | Select-Object Name, @{Name="Size (MB)"; Expression={[math]::Round($_.Length / 1MB, 2)}} | Format-Table -AutoSize
