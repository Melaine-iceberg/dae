param(
  [string]$Out = "out/cost.json",
  [string]$Mode = "image",
  [string]$View = "list",
  [string]$Mark = "file",
  [string]$Renderer = "geometry",
  [double]$Seconds = 6,
  [int]$Settle = 1200,
  [int]$Cache = 2600,
  [int]$SampleMs = 3500
)
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$env:QT_ENABLE_HIGHDPI_SCALING = "0"
$env:QT_SCALE_FACTOR = "1.5"
$qtBin = if ($env:QT_BIN) { $env:QT_BIN } else { "K:\Qt\6.12.1\msvc2022_64\bin" }
$env:PATH = "$qtBin;" + $env:PATH
$exe = Join-Path $root "out\cost_probe.exe"
$qml = Join-Path $root "qml\cost-probe.qml"
$report = Join-Path $root $Out
$args = @(
  "--qml", $qml,
  "--mode", $Mode,
  "--view", $View,
  "--mark", $Mark,
  "--renderer", $Renderer,
  "--seconds", $Seconds,
  "--settle", $Settle,
  "--cache", $Cache,
  "--out", $report
)
$p = Start-Process -FilePath $exe -ArgumentList $args -PassThru -WorkingDirectory $root
Start-Sleep -Milliseconds $SampleMs
if ($p.HasExited) {
  Write-Output "cost_probe exited before the GPU sample"
  exit 1
}
$procId = $p.Id
$ws = 0
try { $ws = (Get-Process -Id $procId).WorkingSet64 } catch {}
$gpuDedicated = 0.0
$gpuShared = 0.0
$dedicated = Get-Counter '\GPU Process Memory(*)\Dedicated Usage' -ErrorAction SilentlyContinue
foreach ($sample in $dedicated.CounterSamples) {
  if ($sample.InstanceName -match "pid_${procId}_") { $gpuDedicated += $sample.CookedValue }
}
$shared = Get-Counter '\GPU Process Memory(*)\Shared Usage' -ErrorAction SilentlyContinue
foreach ($sample in $shared.CounterSamples) {
  if ($sample.InstanceName -match "pid_${procId}_") { $gpuShared += $sample.CookedValue }
}
$p.WaitForExit()
if (Test-Path $report) {
  $json = Get-Content $report -Raw | ConvertFrom-Json
  $json | Add-Member -NotePropertyName gpuDedicatedMB -NotePropertyValue ([math]::Round($gpuDedicated / 1MB, 2)) -Force
  $json | Add-Member -NotePropertyName gpuSharedMB -NotePropertyValue ([math]::Round($gpuShared / 1MB, 2)) -Force
  $json | Add-Member -NotePropertyName sampleWorkingSetMB -NotePropertyValue ([math]::Round($ws / 1MB, 2)) -Force
  [System.IO.File]::WriteAllText($report, ($json | ConvertTo-Json -Depth 5))
}
