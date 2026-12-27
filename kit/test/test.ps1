# Tests OpenFFBridge on this PC and writes what it saw into the folder "results" next to this file.
$ErrorActionPreference = 'Continue'
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$Host.UI.RawUI.WindowTitle = 'OpenFFBridge test'
$app = Join-Path (Split-Path $PSScriptRoot) 'OpenFFBridge.exe'
$check = Join-Path $PSScriptRoot 'pc_check.exe'
$out = Join-Path $PSScriptRoot 'results'
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory $out | Out-Null

function Save([string]$Name, [string[]]$Arguments) {
    & $check @Arguments 2>&1 | ForEach-Object { "$_" } | Tee-Object -Variable lines | Out-Host
    (@($lines) + "Ended with $LASTEXITCODE") | Set-Content (Join-Path $out $Name) -Encoding UTF8
}

if (Get-Process OpenFFBridge -ErrorAction SilentlyContinue) {
    Write-Host ''
    Write-Host ' OpenFFBridge is still open. Please close it. The test then goes on by itself.' -ForegroundColor Yellow
    while (Get-Process OpenFFBridge -ErrorAction SilentlyContinue) { Start-Sleep 1 }
}

Write-Host ''
Write-Host ' Part 1 of 2: a pretend game drives with a pretend wheel. This takes about two minutes.' -ForegroundColor Cyan
Write-Host ' Your real wheel is not touched. Windows plays its "device connected" sound a few times.'
Write-Host ''
Save 'check.txt' @()
pnputil /enum-devices /connected /class HIDClass | Set-Content (Join-Path $out 'hid-devices.txt') -Encoding UTF8
& {
    Get-CimInstance Win32_OperatingSystem | Format-List Caption, Version, BuildNumber
    Get-CimInstance Win32_Processor | Format-List Name, NumberOfCores, NumberOfLogicalProcessors
    Get-CimInstance Win32_VideoController |
        Format-List Name, DriverVersion, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate
} | Out-String | Set-Content (Join-Path $out 'pc.txt') -Encoding UTF8

Write-Host ''
Write-Host ' Part 2 of 2: the program itself. It opens now.' -ForegroundColor Cyan
Write-Host '   1. Press Start bridge. Then move your pedals, press some buttons and turn your wheel.'
Write-Host '   2. Look around in it as long as you like.'
Write-Host '   3. Close it. Then the test is done.'
Write-Host ' This test sends no force to your wheel.'
Write-Host ''
Add-Type -ReferencedAssemblies System.Drawing @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class Win {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr w, out RECT r);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr w, IntPtr dc, uint how);
    [DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr how);
    public static void SeeRealPixels() { SetProcessDpiAwarenessContext((IntPtr)(-4)); }
    // Only this one window, never anything else on the screen.
    public static void Picture(IntPtr w, string file) {
        RECT r;
        if (!GetWindowRect(w, out r) || r.R - r.L < 10 || r.B - r.T < 10) return;
        using (var bitmap = new Bitmap(r.R - r.L, r.B - r.T)) {
            using (var g = Graphics.FromImage(bitmap)) {
                IntPtr dc = g.GetHdc();
                PrintWindow(w, dc, 2);
                g.ReleaseHdc(dc);
            }
            bitmap.Save(file, System.Drawing.Imaging.ImageFormat.Png);
        }
    }
}
'@
[Win]::SeeRealPixels()
$log = Join-Path $out 'use.txt'
'second  processor %  private MB  working set MB  handles  threads' | Set-Content $log
$data = Join-Path $env:LOCALAPPDATA 'OpenFFBridge'
$begin = Get-Date
$p = Start-Process $app -PassThru
$null = $p.Handle
$before = 0.0
$at = Get-Date
$second = 0
$looked = $false
while (-not $p.HasExited -and $second -lt 3600) {
    Start-Sleep -Milliseconds 1000
    $second++
    $p.Refresh()
    if ($p.HasExited) { break }
    $now = Get-Date
    $used = $p.TotalProcessorTime.TotalMilliseconds
    $percent = 100 * ($used - $before) / ($now - $at).TotalMilliseconds
    $before = $used
    $at = $now
    $line = '{0,6}  {1,11:n1}  {2,10:n1}  {3,14:n1}  {4,7}  {5,7}' -f $second, $percent, ($p.PrivateMemorySize64 / 1MB), ($p.WorkingSet64 / 1MB), $p.HandleCount, $p.Threads.Count
    Add-Content $log $line
    if ($second -in 1, 2, 4, 8, 12, 16 -or ($second % 10 -eq 0 -and $second -le 300)) {
        [Win]::Picture($p.MainWindowHandle, (Join-Path $out ('window-{0:000}.png' -f $second)))
    }
    if (-not $looked -and (Select-String -Quiet -SimpleMatch 'The bridge is running.' (Join-Path $data 'log.txt') -ErrorAction SilentlyContinue)) {
        # What another program, such as a game, gets to see now.
        $looked = $true
        Save 'seen-by-games.txt' @('--look')
    }
}
Add-Content $log ("Ran for {0:n0} seconds, ended with {1}" -f ((Get-Date) - $begin).TotalSeconds, $p.ExitCode)
Save 'afterwards.txt' @('--look')
foreach ($name in 'log.txt', 'log-before.txt', 'config.json', 'hidden.json') {
    $file = Join-Path $data $name
    if (Test-Path $file) { Copy-Item $file $out }
}
if (-not (Select-String -Quiet -SimpleMatch 'Everything works.' (Join-Path $out 'check.txt'))) {
    Get-Content "$env:windir\INF\setupapi.dev.log" -Tail 400 | Set-Content (Join-Path $out 'driver.txt') -Encoding UTF8
}
Write-Host ''
Write-Host ' Done, thank you. You can close this window.' -ForegroundColor Green
Start-Sleep 20
