# Run from engine/. Records the idle machine before the first locked U22 attempt of a code state
# (UNIVERSUM.md L36 (8)): 300 s (A) on the locked, untouched machine without a bench, one sample per
# second under rule L36 (7) (guard.ps1), into docs/bench/e4/u22/idle-NN.jsonl (committed; no file is
# ever replaced).
#
# Before the lock is taken every window is minimised (-MinimizeWindows does it); while the recording
# holds the lock nobody uses the desktop. The script waits until 30 s in a row show no tool or
# project process, then records. A recording with a tool or project process is ended and repeated
# (outcome repeat), at most -MaxRecordings times. A complete recording is clean, or over_limit when a
# sample shows more than 3 % foreign GPU time (everything but dwm.exe counts as foreign here, System
# included, because no bench runs). Then no attempt starts and the lead decides from that recording:
# the script writes %LOCALAPPDATA%\cubeplanet\gpu-stop.json naming it, which gpu-run.ps1 honours, and
# exits with 2. Exit 0 after a clean recording, 1 when none was possible. The guarded reader counts an
# attempt only after a clean idle recording of the same commit (L36 (11)). Written for Windows
# PowerShell 5.1; keep it ASCII-only.
param([string]$Folder = 'docs/bench/e4/u22',
      [int]$Seconds = 300,
      [int]$MaxRecordings = 3,
      [int]$MaxWaitMinutes = 60,
      [switch]$MinimizeWindows,
      # Tests only: a folder for the lock, the stop file and the key instead of the machine's.
      [string]$StateFolder = '')
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/guard.ps1"
$engine = (Resolve-Path "$PSScriptRoot/../../../..").Path
$out = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Folder)).FullName
$state = Get-GuardStateFolder $StateFolder
$key = Get-GuardKey $state
$git = Get-GuardGitState $engine

function New-IdleLog {
    # Recording numbers continue; no recording is ever replaced.
    $taken = @(Get-ChildItem -LiteralPath $out -Filter 'idle-*.jsonl' |
        Where-Object { $_.Name -match '^idle-(\d+)\.jsonl$' } | ForEach-Object { [int]$Matches[1] })
    $n = if ($taken.Count) { ($taken | Measure-Object -Maximum).Maximum + 1 } else { 1 }
    $path = Join-Path $out ('idle-{0:D2}.jsonl' -f [int]$n)
    return [pscustomobject]@{ Path = $path; Writer = (New-GuardWriter $path) }
}

if ($MinimizeWindows) { Hide-GuardWindows }
$lock = Enter-GpuLock -Step 'idle.ps1: idle recording (L36 (8))' -Checkout $engine -Folder $state
try {
    $sampler = New-GuardSampler $key
    $schedule = New-GuardSchedule
    for ($n = 1; $n -le $MaxRecordings; $n++) {
        # 30 s in a row without a tool or project process; GPU time is what the recording measures.
        $clean = 0
        $began = $schedule.Clock.Elapsed.TotalSeconds
        while ($clean -lt $GuardWindowSeconds) {
            if ($schedule.Clock.Elapsed.TotalSeconds - $began -gt 60.0 * $MaxWaitMinutes) {
                [Console]::Error.WriteLine("idle: no 30 s without a tool or project process within $MaxWaitMinutes min")
                exit 1
            }
            [void](Wait-GuardSlot $schedule $null)
            $s = Read-GuardSample $sampler $null 'idle'
            if (Test-GuardProcessFinding $s.findings) { $clean = 0 } else { $clean++ }
        }
        $file = New-IdleLog
        $writer = $file.Writer
        $outcome = $null
        try {
            $header = [ordered]@{ kind = 'idle' }
            $rule = Get-GuardHeader
            foreach ($k in $rule.Keys) { $header[$k] = $rule[$k] }
            $header['seconds'] = $Seconds
            $header['git_head'] = $git.head
            $header['git_dirty'] = $git.dirty
            $header['lock'] = [ordered]@{ held_here = [bool]$lock.Held; waited_s = $lock.WaitedSeconds; taken_unix_ms = $lock.TakenUnixMs }
            $writer.WriteLine((ConvertTo-GuardJson $header))
            for ($k = 0; $k -lt $Seconds; $k++) {
                [void](Wait-GuardSlot $schedule $null)
                $s = Read-GuardSample $sampler $null 'idle'
                $writer.WriteLine((ConvertTo-GuardJson $s))
                if (Test-GuardProcessFinding $s.findings) { break }
            }
            $samples = @((Read-GuardLog $file.Path) | Where-Object { $_.kind -eq 'sample' })
            $summary = Get-GuardIdleSummary $samples
            if ($summary.outcome -ne 'repeat' -and $samples.Count -lt $Seconds) { $summary['outcome'] = 'aborted' }
            $outcome = $summary.outcome
            $writer.WriteLine((ConvertTo-GuardJson $summary))
        } finally {
            if (-not $outcome) { $writer.WriteLine((ConvertTo-GuardJson ([ordered]@{ kind = 'summary'; outcome = 'aborted' }))) }
            $writer.Dispose()
        }
        $shown = if ($file.Path.StartsWith($engine + '\')) { $file.Path.Substring($engine.Length + 1).Replace('\', '/') } else { $file.Path }
        [Console]::Error.WriteLine("idle: $shown $outcome, foreign GPU at most $(Format-GuardPercent $summary.foreign_max_percent) %")
        if ($outcome -eq 'clean') { exit 0 }
        if ($outcome -eq 'over_limit') {
            $stop = Write-GuardStop $state ('the idle recording shows more than 3 % foreign GPU time; no attempt starts ' +
                'and the lead decides from it (L36 (8))') @($file.Path)
            [Console]::Error.WriteLine("idle: $stop written; no attempt starts until the lead removes it")
            exit 2
        }
        if ($outcome -ne 'repeat') { exit 1 }
    }
    [Console]::Error.WriteLine("idle: $MaxRecordings recordings showed a tool or project process")
    exit 1
} finally {
    Exit-GpuLock $lock
}
