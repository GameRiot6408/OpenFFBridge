# Starts the program, looks at it for a while, and closes it again. Fails if anything of that does.
param([string]$Program)
$ErrorActionPreference = 'Stop'

$app = Start-Process $Program -PassThru
Start-Sleep 8
$app.Refresh()
$log = Get-Content "$env:LOCALAPPDATA\OpenFFBridge\log.txt" -ErrorAction SilentlyContinue
$log
if ($app.HasExited) { throw "It ended by itself, with code $($app.ExitCode)." }
if ($app.MainWindowTitle -ne 'OpenFFBridge') { throw 'It has no window.' }
if (-not $log) { throw 'It wrote no log.' }

$before = $app.TotalProcessorTime.TotalSeconds
Start-Sleep 10
$app.Refresh()
$cpu = ($app.TotalProcessorTime.TotalSeconds - $before) / 10 * 100
'Size {0:n1} MB, memory {1:n1} MB, {2:n1}% of one processor core' -f `
    ((Get-Item $Program).Length / 1MB), ($app.PrivateMemorySize64 / 1MB), $cpu

$app.CloseMainWindow() | Out-Null
if (-not $app.WaitForExit(5000)) { throw 'It does not close.' }
if ($app.ExitCode -ne 0) { throw "It closed with code $($app.ExitCode)." }
