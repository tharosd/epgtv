# Construit le fichier d'installation de Guide TV pour Windows :
#   dist\GuideTV-<version>-windows-<arch>.zip  (dossier GuideTV\GuideTV.exe)
# Pour macOS et Linux, utiliser scripts/build.sh.
#
# Usage (PowerShell) : .\scripts\build.ps1
#   Si l'exécution des scripts est bloquée :
#   powershell -ExecutionPolicy Bypass -File .\scripts\build.ps1
# Version : celle de Cargo.toml, suivie du commit court si HEAD n'est pas un tag vX.Y.Z.
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Say($msg) { Write-Host "`n==> $msg" -ForegroundColor Cyan }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "« cargo » est introuvable. Installer Rust : https://rustup.rs"
}

# --- Version -----------------------------------------------------------------
$Version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
if (Get-Command git -ErrorAction SilentlyContinue) {
    $Tag = git describe --tags --exact-match --match 'v*' 2>$null
    if ($LASTEXITCODE -eq 0 -and $Tag) {
        $Version = $Tag.Trim().TrimStart('v')
    } else {
        $Sha = git rev-parse --short=7 HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $Sha) { $Version = "$Version-$($Sha.Trim())" }
    }
}
Write-Host "Version : $Version"

# --- Compilation -------------------------------------------------------------
Say "Compilation"
cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "compilation échouée" }

# --- Archive -----------------------------------------------------------------
Say "Archive .zip"
$Work = Join-Path $Root 'target\package-windows'
$AppDir = Join-Path $Work 'GuideTV'
if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
New-Item -ItemType Directory -Force -Path $AppDir | Out-Null
Copy-Item 'target\release\epgtv.exe' (Join-Path $AppDir 'GuideTV.exe')

$Dist = Join-Path $Root 'dist'
New-Item -ItemType Directory -Force -Path $Dist | Out-Null
$Arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
$Zip = Join-Path $Dist "GuideTV-$Version-windows-$Arch.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $AppDir -DestinationPath $Zip

Say "Terminé : $Zip"
