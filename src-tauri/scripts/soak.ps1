<#
Soak test: runs Harmony for a long time, samples it every minute, and says whether memory kept growing.
  .\soak.ps1 -Exe ..\target\release\harmony-desktop.exe -Hours 8
While it runs, start some music in the window and leave it playing (the page can't be driven from outside).
Every 10 minutes the window is hidden to the tray and brought back by a second launch, which is what a person does
all day. Writes soak-<time>.csv next to this script and prints a summary. It stops only the processes it started.
#>
param(
    [Parameter(Mandatory)] [string] $Exe,
    [double] $Hours = 8,
    [int] $SampleSeconds = 60,
    [int] $CycleMinutes = 10
)

Add-Type @"
using System; using System.Runtime.InteropServices;
public class SoakWin { [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l); }
"@

function Get-Tree($rootPid) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId
    $ids = [System.Collections.Generic.List[int]]::new(); $ids.Add($rootPid)
    for ($i = 0; $i -lt $ids.Count; $i++) {
        foreach ($c in ($all | Where-Object ParentProcessId -eq $ids[$i])) { if (-not $ids.Contains([int]$c.ProcessId)) { $ids.Add([int]$c.ProcessId) } }
    }
    $ids
}

$Exe = (Resolve-Path $Exe).Path
$csv = Join-Path $PSScriptRoot ("soak-{0:yyyyMMdd-HHmmss}.csv" -f (Get-Date))
$logDir = Join-Path $env:LOCALAPPDATA 'com.tnfangel.harmony\logs'
$logMark = (Get-ChildItem $logDir -Filter *.log -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
$app = Start-Process $Exe -PassThru
$start = Get-Date
$end = $start.AddHours($Hours)
$nextCycle = $start.AddMinutes($CycleMinutes)
$rows = @()
"Soak started (pid $($app.Id)), $Hours h, sampling every $SampleSeconds s. Results: $csv"

try {
    while ((Get-Date) -lt $end) {
        Start-Sleep -Seconds $SampleSeconds
        if ($app.HasExited) { "The app exited with code $($app.ExitCode) after $([int]((Get-Date)-$start).TotalMinutes) minutes"; break }

        if ((Get-Date) -ge $nextCycle) {
            $nextCycle = $nextCycle.AddMinutes($CycleMinutes)
            $app.Refresh()
            if ($app.MainWindowHandle -ne 0) { [void][SoakWin]::SendMessage($app.MainWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }  # WM_CLOSE: hides to the tray
            Start-Sleep -Seconds 5
            Start-Process $Exe | Out-Null   # a second launch shows the window again, then it exits
        }

        $ids = Get-Tree $app.Id
        $procs = $ids | ForEach-Object { Get-Process -Id $_ -ErrorAction SilentlyContinue }
        $rows += [pscustomobject]@{
            Minutes   = [math]::Round(((Get-Date) - $start).TotalMinutes, 1)
            Processes = $procs.Count
            PrivateMB = [int](($procs | Measure-Object PrivateMemorySize64 -Sum).Sum / 1MB)
            Handles   = ($procs | Measure-Object HandleCount -Sum).Sum
            CpuSec    = [int](($procs | Measure-Object CPU -Sum).Sum)
        }
        $rows | Export-Csv $csv -NoTypeInformation
    }
}
finally {
    if (-not $app.HasExited) { (Get-Tree $app.Id) | Sort-Object -Descending | ForEach-Object { Stop-Process -Id $_ -Force -ErrorAction SilentlyContinue } }
}

if ($rows.Count -ge 4) {
    $skip = [math]::Min(5, [int]($rows.Count / 4))   # the first minutes are start-up, not a trend
    $steady = $rows | Select-Object -Skip $skip
    $first = $steady[0]; $last = $steady[-1]; $peak = ($steady | Measure-Object PrivateMB -Maximum).Maximum
    $hours = [math]::Max(($last.Minutes - $first.Minutes) / 60, 0.01)
    "Memory: {0} MB -> {1} MB (peak {2}), {3:N1} MB/hour. Handles: {4} -> {5}." -f $first.PrivateMB, $last.PrivateMB, $peak, (($last.PrivateMB - $first.PrivateMB) / $hours), $first.Handles, $last.Handles
}
$problems = Get-ChildItem $logDir -Filter *.log -ErrorAction SilentlyContinue | Get-Content -ErrorAction SilentlyContinue | Select-String '\[(ERROR|WARN)\]' | Select-Object -Last 10
"Last error/warning lines in the log: $(@($problems).Count)"; $problems | ForEach-Object { "  $_" }
