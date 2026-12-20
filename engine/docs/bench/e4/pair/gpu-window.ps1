# Run from engine/. Starts one GPU step that is not a U22 time line (a probe, the GPU tests of
# check.ps1, a recording) under the machine-wide GPU lock of UNIVERSUM.md L36 (8) and only after a
# free GPU window, and logs what else ran while it ran (sky round 3, review finding F3).
#
# The script takes %LOCALAPPDATA%\cubeplanet\gpu.lock (unless CP_GPU_LOCK says a holder started it)
# and holds it until the summary line; the step runs with CP_GPU_LOCK set, so check.ps1 inside it
# does not take the lock again. The window is the rule of L36 (7) as guard.ps1 implements it: 30
# clean one-second samples in a row, without a cargo, rustc, clippy-driver, link or cl process,
# without another process of this project, and with at most 3 % summed foreign GPU time. The step
# starts the way gpu-run.ps1 starts a bench (L36 (7)): created on a sample slot, the first run sample
# at once after it, one sample per second, one closing sample after the exit. The step is never
# voided: its own processes (this checkout, -Own) are its class bench, and every finding during the
# run is logged, so the owners of measurements that overlapped can treat them as disturbed. Names and
# paths in the log are mapped as L36 (12) says. U22 time lines run through gpu-run.ps1 instead.
# Written for Windows PowerShell 5.1; keep it ASCII-only.
param(
    [Parameter(Mandatory = $true)][string]$Executable,
    [string]$Arguments = '',
    [Parameter(Mandatory = $true)][string]$Stdout,
    [Parameter(Mandatory = $true)][string]$Stderr,
    [Parameter(Mandatory = $true)][string]$Log,
    [string]$WorkingDirectory = (Get-Location).Path,
    # Processes whose image path matches count as the step's own (test binaries, cpe); by default
    # every path inside this checkout's engine/ folder.
    [string]$Own = '',
    [int]$MaxWaitMinutes = 180,
    # For a step that runs cargo itself (check.ps1): tools seen during the run are not counted.
    [switch]$IgnoreTools,
    # Tests only: a folder for the lock and the key instead of the machine's.
    [string]$StateFolder = ''
)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/guard.ps1"
$engine = (Resolve-Path "$PSScriptRoot/../../../..").Path
if (-not $Own) {
    $checkout = Split-Path -Leaf (Split-Path -Parent $engine)
    $Own = '(?i)[\\/]' + [regex]::Escape($checkout) + '[\\/]engine[\\/]'
}
$state = Get-GuardStateFolder $StateFolder
$key = Get-GuardKey $state

function Write-Record($Writer, $Record) { $Writer.WriteLine((ConvertTo-GuardJson $Record)) }

$lock = Enter-GpuLock -Step ('gpu-window.ps1 ' + [IO.Path]::GetFileName($Executable) + ' ' + $Arguments) -Checkout $engine -Folder $state
$writer = $null
$saved = $env:CP_GPU_LOCK
try {
    $writer = New-GuardWriter $Log
    $sampler = New-GuardSampler $key
    $schedule = New-GuardSchedule
    $window = Wait-GuardWindow $sampler $schedule $null $Own -IgnoreTools:$IgnoreTools -MaxWaitSeconds (60.0 * $MaxWaitMinutes)
    $header = [ordered]@{ kind = 'window' }
    $rule = Get-GuardHeader
    foreach ($k in $rule.Keys) { $header[$k] = $rule[$k] }
    $header['own'] = $Own
    $header['ignore_tools'] = [bool]$IgnoreTools
    $header['waited_seconds'] = $window.WaitedSeconds
    $header['dirty_samples'] = $window.DirtySamples
    $header['last_dirty'] = $window.LastDirty
    $header['executable'] = ConvertTo-GuardPath ([IO.Path]::GetFullPath($Executable))
    $header['arguments'] = Hide-GuardText $Arguments
    $header['backend'] = $env:CP_BACKEND
    $git = Get-GuardGitState $engine
    $header['git_head'] = $git.head
    $header['git_dirty'] = $git.dirty
    $header['lock'] = [ordered]@{ held_here = [bool]$lock.Held; waited_s = $lock.WaitedSeconds; taken_unix_ms = $lock.TakenUnixMs }
    if ($window.GaveUp) {
        $header['kind'] = 'gave_up'
        Write-Record $writer $header
        [Console]::Error.WriteLine('gpu-window: no clean window within ' + $MaxWaitMinutes + ' min')
        exit 2
    }
    Write-Record $writer $header
    foreach ($sample in $window.Samples) { Write-Record $writer $sample }
    # The step is created on the next sample slot and runs under this lock.
    [void](Wait-GuardSlot $schedule $null)
    $env:CP_GPU_LOCK = $lock.Note
    $start = Get-Date
    $proc = Start-Process -FilePath $Executable -ArgumentList $Arguments -WorkingDirectory $WorkingDirectory `
        -RedirectStandardOutput $Stdout -RedirectStandardError $Stderr -NoNewWindow -PassThru
    $env:CP_GPU_LOCK = $saved
    # Reading the handle keeps the exit code available after the process ends.
    $handle = $proc.Handle
    $created = Get-GuardCreation $proc
    $name = [IO.Path]::GetFileNameWithoutExtension($Executable)
    Write-Record $writer ([ordered]@{ kind = 'start'; bench_pid = $proc.Id; created_unix_ms = $created })
    Wait-GuardCreation $created
    $samples = 0
    $flagged = 0
    $first = $null
    $copyIsStep = $false
    $exited = $false
    while ($true) {
        $phase = if ($exited) { 'close' } else { 'run' }
        $sample = Read-GuardSample $sampler $proc.Id $phase $copyIsStep $Own $name -IgnoreTools:$IgnoreTools
        $samples++
        if ($sample.findings.Count) {
            $flagged++
            if ($null -eq $first) { $first = $sample }
        }
        Write-Record $writer $sample
        if ($exited) { break }
        $copyIsStep = $true
        $exited = Wait-GuardSlot $schedule $proc
        if ($exited) { $proc.WaitForExit() }
    }
    $end = Get-Date
    Write-Record $writer ([ordered]@{
            kind = 'summary'
            start = $start.ToString('yyyy-MM-ddTHH:mm:ss.fffzzz', [Globalization.CultureInfo]::InvariantCulture)
            end = $end.ToString('yyyy-MM-ddTHH:mm:ss.fffzzz', [Globalization.CultureInfo]::InvariantCulture)
            seconds = [Math]::Round(($end - $start).TotalSeconds, 1)
            exit_code = $proc.ExitCode
            samples = $samples
            samples_with_findings = $flagged
            first_finding = $(if ($first) { [ordered]@{ time = $first.time; findings = $first.findings } } else { $null })
        })
    [Console]::Error.WriteLine(('gpu-window: waited {0} s, ran {1:0.0} s, exit {2}, {3} of {4} samples with findings' -f $window.WaitedSeconds, ($end - $start).TotalSeconds, $proc.ExitCode, $flagged, $samples))
    exit $proc.ExitCode
} finally {
    $env:CP_GPU_LOCK = $saved
    if ($writer) { $writer.Dispose() }
    Exit-GpuLock $lock
}
