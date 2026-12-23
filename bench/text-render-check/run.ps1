# Build and run the text-render A/B probe at 100 / 125 / 150 / 175 %.
#
# Each run is a fresh process: QQuickWindow::setTextRenderType is process-wide.
# `QT_ENABLE_HIGHDPI_SCALING=0` turns off the desktop's own factor, then
# `QT_SCALE_FACTOR` pins the target DPR so the same capture works on any
# desktop scaling.
param(
  [string]$Qt = "K:/Qt/6.12.1/msvc2022_64",
  [string]$VCVars = "C:\Program Files\Microsoft Visual Studio\18\Insiders\VC\Auxiliary\Build\vcvars64.bat",
  [string[]]$Dprs = @("1", "1.25", "1.5", "1.75"),
  [string[]]$Modes = @("qt", "curve", "native", "native-raw"),
  [string]$Alpha = "on",
  [string]$Theme = "light",
  [string]$OutDir = "out"
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$repo = (Resolve-Path (Join-Path $root "..\..")).Path
Set-Location $root

$mockVars = if ($env:VCVARS) { $env:VCVARS } else { $VCVars }
$build = Join-Path $root "out\build"
New-Item -ItemType Directory -Force $build | Out-Null
$bat = Join-Path $build "build.cmd"
@"
@echo off
call "$mockVars" >nul
cl /nologo /std:c++17 /Zc:__cplusplus /permissive- /EHsc /MD /O2 /utf-8 ^
  /I"$Qt\include" /I"$Qt\include\QtCore" /I"$Qt\include\QtGui" ^
  /I"$Qt\include\QtQml" /I"$Qt\include\QtQuick" ^
  "$root\probe.cpp" /Fo"$build\probe.obj" /Fe"$root\out\text_probe.exe" ^
  /link /LIBPATH:"$Qt\lib" Qt6Core.lib Qt6Gui.lib Qt6Qml.lib Qt6Quick.lib user32.lib
"@ | Set-Content -Encoding ASCII $bat
& cmd.exe /c $bat
if ($LASTEXITCODE -ne 0) { throw "text_probe build failed" }

$env:PATH = (Join-Path $Qt "bin") + ";" + $env:PATH
$env:QT_ENABLE_HIGHDPI_SCALING = "0"
$env:QSG_RHI_BACKEND = "d3d11"
$env:DAE_FONT_WARM = "0"

$outRoot = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $root $OutDir }
New-Item -ItemType Directory -Force $outRoot | Out-Null

foreach ($dpr in $Dprs) {
  $env:QT_SCALE_FACTOR = $dpr
  foreach ($mode in $Modes) {
    $out = Join-Path $outRoot ("{0}-{1}.png" -f $mode, ($dpr -replace '\.', '_'))
    & (Join-Path $root "out\text_probe.exe") --mode $mode --alpha $Alpha --theme $Theme --out $out --qml (Join-Path $root "qml\main.qml")
    if ($LASTEXITCODE -ne 0) { throw "text_probe failed for $mode @ $dpr" }
    Write-Host ("wrote {0}" -f (Split-Path -Leaf $out))
  }
}
