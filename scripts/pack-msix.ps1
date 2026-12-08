#!/usr/bin/env pwsh
<#
.SYNOPSIS
Packs the Qt shell into an MSIX.

.DESCRIPTION
The package needs a deployed Qt tree, not just `dae.exe`: the shell draws with
Qt Quick and plays previews through QtMultimedia, and neither is statically
linked. This stages what `windeployqt` produces into `dist/` — the same layout
the release workflow ships as a portable zip — and hands that folder to
`winapp pack`. The package manifest and Assets/ stay at the repository root,
where `winapp` finds them.

`dist/` is emptied first. A package is a snapshot of everything in the folder,
so a file left over from a previous run would ship inside it.

.PARAMETER SkipBuild
Reuse `target\release\dae.exe` instead of rebuilding it.

.PARAMETER QtRoot
Qt installation to deploy from. Defaults to `$env:QT_ROOT_DIR`, then to the
prefix `qmake` on PATH reports.

.EXAMPLE
pwsh scripts/pack-msix.ps1
#>
[CmdletBinding()]
param(
  [switch]$SkipBuild,
  [string]$QtRoot = $env:QT_ROOT_DIR
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

if (-not $IsWindows -and $PSVersionTable.PSVersion.Major -ge 6) {
  throw 'MSIX packing is Windows-only.'
}

if (-not (Get-Command winapp -ErrorAction SilentlyContinue)) {
  throw 'winapp is not on PATH. Install it with: winget install Microsoft.WinAppCli (or `dotnet tool install -g Microsoft.WinAppCli`).'
}

# `windeployqt` is the only tool here that knows which Qt modules the QML tree
# imports, so the script refuses to guess a path for it.
if (-not $QtRoot) {
  $qmake = Get-Command qmake6, qmake -ErrorAction SilentlyContinue |
    Select-Object -First 1
  if ($qmake) {
    $QtRoot = (& $qmake.Source -query QT_INSTALL_PREFIX).Trim()
  }
}
$windeployqt = if ($QtRoot) { Join-Path $QtRoot 'bin\windeployqt.exe' } else { $null }
if (-not $windeployqt -or -not (Test-Path $windeployqt)) {
  throw 'windeployqt was not found. Set QT_ROOT_DIR to the Qt installation (for example K:\Qt\6.12.1\msvc2022_64).'
}
Write-Host "Qt: $QtRoot"

# Keeps the manifest's four-part version in step with package.json; packing the
# same version twice bumps the revision, or Windows refuses the install.
node scripts/sync-msix-version.mjs
if ($LASTEXITCODE -ne 0) { throw 'sync-msix-version failed' }

if (-not $SkipBuild) {
  cargo build --release --package dae-app
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}
$exe = Join-Path $root 'target\release\dae.exe'
if (-not (Test-Path $exe)) {
  throw "$exe is missing. Run without -SkipBuild, or build it with: cargo build --release --package dae-app"
}

if (Test-Path dist) { Remove-Item dist -Recurse -Force }
New-Item -ItemType Directory dist | Out-Null
Copy-Item $exe (Join-Path $root 'dist\dae.exe')
# libghostty-vt ships as a DLL beside the executable; windeployqt only knows
# about Qt's own libraries.
Copy-Item (Join-Path $root 'crates\dae-core\ghostty-vt\lib\x86_64-pc-windows-msvc\ghostty-vt.dll') `
  (Join-Path $root 'dist\ghostty-vt.dll')

& $windeployqt --release --no-translations --compiler-runtime --qmldir qml `
  (Join-Path $root 'dist\dae.exe')
if ($LASTEXITCODE -ne 0) { throw "windeployqt failed with exit code $LASTEXITCODE" }

# windeployqt deploys every image format plugin it knows. The QML art is
# PNG/SVG and previews go through dae's own decoders, so these three have no
# consumer in this payload; dropping them shrinks the package without touching
# a format the shell ever decodes.
foreach ($plugin in @('imageformats\qpdf.dll', 'imageformats\qwbmp.dll',
    'imageformats\qicns.dll')) {
  $path = Join-Path $root "dist\$plugin"
  if (Test-Path $path) { Remove-Item $path -Force }
}

# The same set the release workflow asserts before it packs: a payload without
# these starts and then fails to open a window, which is far harder to read
# from a bug report than a failed build.
foreach ($required in @('dae.exe', 'ghostty-vt.dll', 'platforms\qwindows.dll', 'qml\QtQuick',
    'qml\QtMultimedia', 'multimedia')) {
  if (-not (Test-Path (Join-Path $root "dist\$required"))) {
    throw "the payload is missing $required"
  }
}
$bytes = (Get-ChildItem dist -Recurse -File | Measure-Object Length -Sum).Sum
Write-Host ("Payload: {0:N1} MB" -f ($bytes / 1MB))

# Symbols are not payload — Windows never loads a PDB — but without them a
# minidump is a pile of addresses. Keep the release PDB in its own archive next
# to the package and upload that as the release's symbol artifact.
$version = (Get-Content (Join-Path $root 'package.json') | ConvertFrom-Json).version
$symbols = Join-Path $root 'dist-symbols'
if (Test-Path $symbols) { Remove-Item $symbols -Recurse -Force }
$pdb = Join-Path $root 'target\release\dae.pdb'
if (Test-Path $pdb) {
  New-Item -ItemType Directory $symbols | Out-Null
  Copy-Item $pdb $symbols
  $symbolArchive = Join-Path $root "dae-$version-symbols.zip"
  Compress-Archive -Path (Join-Path $symbols '*') -DestinationPath $symbolArchive -Force
  Write-Host ("Symbols: {0}" -f (Split-Path -Leaf $symbolArchive))
} else {
  Write-Warning 'target\release\dae.pdb is missing; the package has no symbol archive'
}

# Same certificate handling as the release workflow: a real .pfx from the
# environment when one is configured, otherwise the throwaway development
# certificate. Either way its subject has to match the manifest's Publisher.
if ($env:MSIX_CERTIFICATE) {
  [IO.File]::WriteAllBytes(
    (Join-Path $root 'release.pfx'),
    [Convert]::FromBase64String($env:MSIX_CERTIFICATE))
  winapp pack .\dist --cert .\release.pfx `
    --cert-password "$env:MSIX_CERTIFICATE_PASSWORD"
  if ($LASTEXITCODE -ne 0) { throw "winapp pack failed with exit code $LASTEXITCODE" }
  Remove-Item (Join-Path $root 'release.pfx') -Force -ErrorAction SilentlyContinue
} else {
  winapp cert generate --if-exists skip
  winapp pack .\dist --cert .\devcert.pfx
  if ($LASTEXITCODE -ne 0) { throw "winapp pack failed with exit code $LASTEXITCODE" }
}

$msix = Get-ChildItem $root -Filter '*.msix' | Sort-Object LastWriteTime |
  Select-Object -Last 1
if (-not $msix) { throw 'winapp produced no .msix' }
Write-Host ("Package: {0} ({1:N1} MB)" -f $msix.Name, ($msix.Length / 1MB))
