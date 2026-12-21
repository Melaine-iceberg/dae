# Captures the real shell at 100 / 125 / 150 / 175 % with a fresh profile and
# Ctrl+A selecting every row, so `check.mjs` can measure structural rules,
# icons and the selection block seam from device pixels rather than guesses.
#
#   pwsh bench/pixel-audit/audit.ps1
#   bun  bench/pixel-audit/check.mjs bench/pixel-audit/out
param(
  [string]$Exe = "K:\code\dae\target\debug\dae.exe",
  [string]$Qt = "K:\Qt\6.12.1\msvc2022_64",
  [string]$OutDir = "",
  [string[]]$Dprs = @("1", "1.25", "1.5", "1.75"),
  [switch]$GpuRowLayer
)

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
if (-not $OutDir) { $OutDir = Join-Path $here "out" }
New-Item -ItemType Directory -Force $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path
$env:PATH = (Join-Path $Qt "bin") + ";" + $env:PATH
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class PixelAudit {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int cmd);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdc, uint flags);
  [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr hWnd, ref POINT pt);
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
  [DllImport("user32.dll")] public static extern bool SetWindowText(IntPtr hWnd, string text);
  [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, int data, UIntPtr extra);
}
"@
[PixelAudit]::SetProcessDpiAwarenessContext([IntPtr](-4)) | Out-Null

$fixture = Join-Path $OutDir "fixture"
New-Item -ItemType Directory -Force $fixture | Out-Null
$names = @("Archive", "设计稿", "项目资料", "archive.zip", "Cargo.toml", "config.yaml",
  "data.json", "IMG_0001.png", "IMG_0002.png", "main.rs", "notes.md", "README.md",
  "季度报告_2026Q4_最终版.docx", "设计稿_终版_v3.psd", "预算表_2026年度.xlsx")
foreach ($name in $names) {
  $path = Join-Path $fixture $name
  if ($name -in @("Archive", "设计稿", "项目资料")) {
    New-Item -ItemType Directory -Force $path | Out-Null
  } elseif (-not (Test-Path $path)) {
    [IO.File]::WriteAllText($path, "")
  }
}

$profileRoot = Join-Path $OutDir "profile"
$roaming = Join-Path $profileRoot "Roaming"
$local = Join-Path $profileRoot "Local"
$cfg = Join-Path $roaming "com.melaine.dae"
New-Item -ItemType Directory -Force $cfg | Out-Null
New-Item -ItemType Directory -Force $local | Out-Null
[IO.File]::WriteAllText((Join-Path $cfg "settings.toml"),
  "theme = `"dark`"`nblur = false`nfrostedGlass = false`nshellFirst = false`n")
$gpu = if ($GpuRowLayer) { "true" } else { "false" }
[IO.File]::WriteAllText((Join-Path $cfg "explorer-qt.ini"),
  "gpuRowLayer=$gpu`ncolumns=type,size,modified`nsidebarWidth=240`n")

foreach ($dpr in $Dprs) {
  Get-Process dae -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 250
  Remove-Item (Join-Path $cfg "session.json") -ErrorAction SilentlyContinue

  $env:APPDATA = $roaming
  $env:LOCALAPPDATA = $local
  $env:QT_ENABLE_HIGHDPI_SCALING = "0"
  $env:QT_SCALE_FACTOR = $dpr
  $env:QSG_RHI_BACKEND = "d3d11"
  $env:DAE_LOG = "warn"
  $env:DAE_SHELL_FIRST = "0"
  $env:DAE_FONT_WARM = "0"

  $p = Start-Process -FilePath $Exe -ArgumentList @($fixture) -PassThru
  $deadline = (Get-Date).AddSeconds(25)
  $hwnd = [IntPtr]::Zero
  while ((Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 250
    $p.Refresh()
    if ($p.HasExited) { throw "dae exited early with code $($p.ExitCode)" }
    if ($p.MainWindowHandle -ne [IntPtr]::Zero) { $hwnd = $p.MainWindowHandle; break }
  }
  if ($hwnd -eq [IntPtr]::Zero) { throw "no main window at dpr $dpr" }
  Start-Sleep -Milliseconds 3000
  $p.Refresh()
  $hwnd = $p.MainWindowHandle
  [PixelAudit]::ShowWindow($hwnd, 9) | Out-Null
  # Topmost and a synthetic Alt tap release Windows' foreground lock; without
  # them a covered window still captures via PrintWindow but the synthetic
  # clicks land on whatever window happens to be on top.
  [PixelAudit]::SetWindowPos($hwnd, [IntPtr](-1), 10, 10, 1540, 900, 0x0040) | Out-Null
  [PixelAudit]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
  [PixelAudit]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
  [PixelAudit]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 700
  if ([PixelAudit]::GetForegroundWindow() -ne $hwnd) {
    throw "could not bring the window to the foreground at dpr $dpr"
  }

  $pt = New-Object PixelAudit+POINT
  [PixelAudit]::ClientToScreen($hwnd, [ref]$pt) | Out-Null
  # Click row 0, then Shift-click row 5: a six-row contiguous selection block
  # without keyboard focus (so no 2 dp cursor ring paints over the seam).
  $clickX = $pt.X + [int]((240 + 300) * [double]$dpr)
  $row0Y = $pt.Y + [int]((118 + 16) * [double]$dpr)
  $row5Y = $pt.Y + [int]((118 + 5 * 32 + 16) * [double]$dpr)
  [PixelAudit]::SetCursorPos($clickX, $row0Y) | Out-Null
  Start-Sleep -Milliseconds 120
  [PixelAudit]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [PixelAudit]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 150
  [PixelAudit]::SetCursorPos($clickX, $row5Y) | Out-Null
  Start-Sleep -Milliseconds 120
  [PixelAudit]::keybd_event(0x10, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [PixelAudit]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [PixelAudit]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 60
  [PixelAudit]::keybd_event(0x10, 0, 2, [UIntPtr]::Zero)
  Start-Sleep -Milliseconds 700

  $rect = New-Object PixelAudit+RECT
  [PixelAudit]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
  $w = $rect.Right - $rect.Left
  $h = $rect.Bottom - $rect.Top
  $bmp = New-Object System.Drawing.Bitmap($w, $h)
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $hdc = $g.GetHdc()
  [PixelAudit]::PrintWindow($hwnd, $hdc, 2) | Out-Null
  $g.ReleaseHdc($hdc)
  $g.Dispose()
  $tag = ($dpr -replace '\.', '_')
  $suffix = if ($GpuRowLayer) { "-gpu" } else { "" }
  $out = Join-Path $OutDir ("audit-{0}{1}.png" -f $tag, $suffix)
  $bmp.Save($out, [System.Drawing.Imaging.ImageFormat]::Png)
  $bmp.Dispose()
  Write-Host ("wrote {0} ({1}x{2})" -f (Split-Path -Leaf $out), $w, $h)
  Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
}
