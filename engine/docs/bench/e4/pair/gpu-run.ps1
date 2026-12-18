# Run from engine/. Starts one GPU run under the guard of UNIVERSUM.md L36 (7) (guard.ps1) and the
# machine-wide GPU lock of L36 (8).
#
# The script takes %LOCALAPPDATA%\cubeplanet\gpu.lock (unless CP_GPU_LOCK says a holder started it)
# and holds it from the first waiting sample to the last result line. The guard samples once per
# second. Samples that cannot yet be part of a clean 30 s window are logged as waiting samples
# (phase wait, not judged). After 30 clean window samples the bench process is created on the next
# sample slot; its creation time (unix ms) goes into the log, and the first run sample is taken at
# once after it. Then one sample per second until the bench exits and one closing sample right after
# the exit. A run is void if and only if a window, run or closing sample shows a cargo, rustc,
# clippy-driver, link or cl process; another cpe, test or bench process of this project; or more than
# 3 % summed foreign GPU time (classes as guard.ps1 describes them; System's Copy engine counts as
# the bench from the second run sample on). The first such sample stops the attempt.
#
# The machine keeps one count of void attempts in %LOCALAPPDATA%\cubeplanet\ (L36 (8)): a published
# valid attempt resets it; an attempt void with only GPU findings in its first void sample counts; an
# attempt void by the process clause is repeated after a new clean window and skipped in the count;
# a failed or aborted attempt leaves it alone. At three the script writes gpu-stop.json naming the
# three logs and stops. While that file exists no attempt starts on the machine; the lead fixes a
# new threshold (an amendment of L36 (7)) and removes it.
#
# Every attempt keeps its log next to the output, <output name>.guard/attempt-NN.jsonl: a header,
# the waiting samples, the 30 window samples, the start record, the run samples, the closing sample,
# the verdict computed from the log as written, and the result. Only a valid attempt publishes its
# report (and its clock trace), after its verdict is in the log. Names and paths in the log are
# mapped as L36 (12) says (guard.ps1). Before the first attempt of a code state, idle.ps1 records the
# idle machine (L36 (8)). Written for Windows PowerShell 5.1; keep it ASCII-only.
param([Parameter(Mandatory=$true)][string]$Executable,
      [Parameter(Mandatory=$true)][string[]]$DriverArgs,
      [Parameter(Mandatory=$true)][string]$OutputFile,
      [switch]$StdoutReport, [string]$ClockOutput,
      # Attempts void by the process clause are repeated; this bounds one invocation.
      [int]$MaxAttempts = 10,
      # Minimise every window before the lock is taken (L36 (8)).
      [switch]$MinimizeWindows,
      # Tests only: a folder for the lock, the count, the stop file and the key instead of the machine's.
      [string]$StateFolder = '')
$ErrorActionPreference='Stop'
. "$PSScriptRoot/guard.ps1"
$exe=(Resolve-Path -LiteralPath $Executable).Path
$outputPath=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
$folder=[IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($outputPath)).FullName
if ([IO.File]::Exists($outputPath)) { throw "Output already exists: $outputPath" }
$clockPath=if ($ClockOutput) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ClockOutput) }
if ($clockPath -and [IO.File]::Exists($clockPath)) { throw "Clock trace already exists: $clockPath" }
# The driver accepts route names, flags and a generated file path.
foreach ($a in $DriverArgs) {
    if ($a.Contains('"') -or $a.EndsWith('\')) { throw "Unsupported driver argument: $a" }
}
$engine=(Resolve-Path "$PSScriptRoot/../../../..").Path
$guardDir=[IO.Directory]::CreateDirectory((Join-Path $folder ([IO.Path]::GetFileNameWithoutExtension($outputPath)+'.guard'))).FullName
$state=Get-GuardStateFolder $StateFolder
Assert-GuardNoStop $state

function Get-LogPath([string]$Path) {
    # Relative to engine/ with forward slashes, as the guarded reader reads it; elsewhere mapped.
    if (-not $Path) { return $null }
    $full=[IO.Path]::GetFullPath($Path)
    if ($full.StartsWith($engine+'\',[StringComparison]::OrdinalIgnoreCase)) { return $full.Substring($engine.Length+1).Replace('\','/') }
    return ConvertTo-GuardPath $full
}

function New-AttemptLog {
    # Attempt numbers continue across invocations; no log is ever replaced.
    $taken=@(Get-ChildItem -LiteralPath $guardDir -Filter 'attempt-*.jsonl' |
        Where-Object { $_.Name -match '^attempt-(\d+)\.jsonl$' } | ForEach-Object { [int]$Matches[1] })
    $n=if ($taken.Count) { ($taken | Measure-Object -Maximum).Maximum+1 } else { 1 }
    $path=Join-Path $guardDir ('attempt-{0:D2}.jsonl' -f [int]$n)
    return [pscustomobject]@{ Number=[int]$n; Path=$path; Writer=(New-GuardWriter $path) }
}

$identity=[ordered]@{
    executable=Get-LogPath $exe
    executable_sha256=(Get-FileHash -Algorithm SHA256 -LiteralPath $exe).Hash.ToLowerInvariant()
    executable_bytes=(Get-Item -LiteralPath $exe).Length
}
$git=Get-GuardGitState $engine
$key=Get-GuardKey $state
if ($MinimizeWindows) { Hide-GuardWindows }
$lock=Enter-GpuLock -Step ('gpu-run.ps1 '+(Get-LogPath $outputPath)) -Checkout $engine -Folder $state
try {
    Assert-GuardNoStop $state
    $sampler=New-GuardSampler $key
    $schedule=New-GuardSchedule
    $attempts=0
    while ($true) {
        Assert-GuardNoStop $state
        if ($attempts -ge $MaxAttempts) { throw "guard: $MaxAttempts attempts without a published run in this invocation" }
        $attempts++
        $attempt=New-AttemptLog
        $log=$attempt.Writer
        $tmp=Join-Path $folder (([guid]::NewGuid().ToString('N'))+'.part')
        $clockTmp="$tmp-clocks"
        $p=$null
        $observer=$null
        $outcome=$null
        $failure=$null
        try {
            # The attempt's start: the guarded reader orders attempts by it, also one aborted before
            # its first sample.
            $header=[ordered]@{ kind='attempt'; attempt=$attempt.Number; started_unix_ms=[DateTimeOffset]::Now.ToUnixTimeMilliseconds() }
            $rule=Get-GuardHeader
            foreach ($k in $rule.Keys) { $header[$k]=$rule[$k] }
            foreach ($k in $identity.Keys) { $header[$k]=$identity[$k] }
            # Absolute paths in arguments are mapped (L36 (12)); route names and flags stay as given.
            $header['arguments']=@($DriverArgs | ForEach-Object { if ($_) { Hide-GuardText $_ } else { $_ } })
            $header['report_on_stdout']=[bool]$StdoutReport
            $header['report']=Get-LogPath $outputPath
            $header['clock_trace']=Get-LogPath $clockPath
            $header['backend']=$env:CP_BACKEND
            $header['git_head']=$git.head
            $header['git_dirty']=$git.dirty
            $header['lock']=[ordered]@{ held_here=[bool]$lock.Held; waited_s=$lock.WaitedSeconds; taken_unix_ms=$lock.TakenUnixMs }
            $header['void_count']=(Read-GuardCount $state).count
            $log.WriteLine((ConvertTo-GuardJson $header))
            [Console]::Error.WriteLine("guard: waiting for $GuardWindowSeconds clean seconds before the start")
            $window=Wait-GuardWindow $sampler $schedule $log
            foreach ($sample in $window.Samples) { $sample['phase']='pre'; $log.WriteLine((ConvertTo-GuardJson $sample)) }
            $argsForRun=@($DriverArgs)
            if (-not $StdoutReport) { $argsForRun+=@($tmp) }
            $info=New-Object Diagnostics.ProcessStartInfo
            $info.FileName=$exe
            $info.Arguments=(@($argsForRun | ForEach-Object { '"'+$_+'"' })) -join ' '
            $info.WorkingDirectory=(Get-Location).Path
            $info.UseShellExecute=$false
            $info.CreateNoWindow=$true
            $info.RedirectStandardOutput=$true
            $info.RedirectStandardError=$true
            # This script grants no permit; a stale one would hold the pair driver forever.
            $info.EnvironmentVariables.Remove('CP_SKY_PAIR_PERMIT')
            $info.EnvironmentVariables['CP_GPU_LOCK']=$lock.Note
            if ($clockPath) {
                $info.EnvironmentVariables['CP_SKY_PAIR_WALL_CLOCK']='1'
                $smiArgs=@('-i','0','--query-gpu=timestamp,pstate,clocks.current.graphics,clocks.current.memory,utilization.gpu',
                    '--format=csv,nounits','-lms','100','-f',('"'+$clockTmp+'"'))
                $observer=Start-Process -FilePath 'nvidia-smi' -ArgumentList $smiArgs -WindowStyle Hidden -PassThru
            }
            # The last window sample was one slot ago: the bench is created on the next slot.
            [void](Wait-GuardSlot $schedule $null)
            $p=[Diagnostics.Process]::Start($info)
            $created=Get-GuardCreation $p
            $benchName=[IO.Path]::GetFileNameWithoutExtension($exe)
            $stdout=$p.StandardOutput.ReadToEndAsync()
            $stderr=$p.StandardError.ReadToEndAsync()
            $log.WriteLine((ConvertTo-GuardJson ([ordered]@{
                kind='start'; bench_pid=$p.Id; created_unix_ms=$created
                waited_s=$window.WaitedSeconds; wait_samples=$window.WaitSamples; wait_void_samples=$window.DirtySamples
            })))
            Wait-GuardCreation $created
            # The first run sample covers the second before the start: System's Copy time is foreign.
            $sample=Read-GuardSample $sampler $p.Id 'run' $false '' $benchName
            $log.WriteLine((ConvertTo-GuardJson $sample))
            $stopped=[bool]$sample.findings.Count
            while (-not $stopped) {
                if (Wait-GuardSlot $schedule $p) { break }
                $sample=Read-GuardSample $sampler $p.Id 'run' $true '' $benchName
                $log.WriteLine((ConvertTo-GuardJson $sample))
                $stopped=[bool]$sample.findings.Count
            }
            if ($stopped) {
                [Console]::Error.WriteLine('guard: '+($sample.findings -join '; ')+'; stopping this attempt')
                if (-not $p.HasExited) { try { $p.Kill() } catch { if (-not $p.HasExited) { throw } } }
            }
            $p.WaitForExit()
            # The closing sample right after the exit enters the verdict.
            $log.WriteLine((ConvertTo-GuardJson (Read-GuardSample $sampler $p.Id 'close' $true '' $benchName)))
            # The verdict is computed from the log as written, before anything is published.
            $verdict=Get-GuardVerdict (Read-GuardLog $attempt.Path)
            $verdict['attempt']=$attempt.Number
            $verdict['stopped_by_guard']=$stopped
            $verdict['bench_exit_code']=$(if ($stopped) { $null } else { $p.ExitCode })
            $log.WriteLine((ConvertTo-GuardJson $verdict))
            $note='guard: attempt '+$attempt.Number+' '+$verdict.verdict
            if ($verdict.verdict -eq 'void') { $note+=': '+($verdict.first_void_findings -join '; ') }
            [Console]::Error.WriteLine($note+'; log '+(Get-LogPath $attempt.Path))
            if ($verdict.verdict -eq 'void') {
                $outcome='void'
                $count=Update-GuardCount $state $verdict 'void' $attempt.Path
                $log.WriteLine((ConvertTo-GuardJson ([ordered]@{
                    kind='result'; outcome='void'; void_count=$count.count; count_change=$count.change; stop_written=[bool]$count.stop
                })))
                if ($count.stop) {
                    throw "guard: three void attempts in a row on this machine; $($count.stop) names their logs, and no attempt starts until the lead removes it (L36 (8))"
                }
            } elseif ($p.ExitCode -ne 0) {
                $outcome='driver_failed'
                $log.WriteLine((ConvertTo-GuardJson ([ordered]@{ kind='result'; outcome='driver_failed'; exit_code=$p.ExitCode })))
                throw "GPU driver exit $($p.ExitCode): $(Hide-GuardText $stderr.Result)"
            } else {
                if ($StdoutReport) { [IO.File]::WriteAllText($tmp,$stdout.Result,(New-Object Text.UTF8Encoding($false))) }
                if ($observer) {
                    if ($observer.HasExited) { throw 'Clock monitor exited early' }
                    # nvidia-smi buffers its CSV in blocks. Keep it alive until a full
                    # sample past the last frame is on disk, including under WDDM.
                    $endStamp=$p.ExitTime.ToString('yyyy/MM/dd HH:mm:ss.fff',[Globalization.CultureInfo]::InvariantCulture)
                    $timer=[Diagnostics.Stopwatch]::StartNew()
                    do {
                        $stream=[IO.File]::Open($clockTmp,'Open','Read','ReadWrite')
                        $reader=[IO.StreamReader]::new($stream)
                        try { $lines=$reader.ReadToEnd() -split '\r?\n' } finally { $reader.Dispose() }
                        $last=$lines | Select-Object -Last 3 | Where-Object { $_ -match '^\d{4}/[^,]+, P\d+, \d+, \d+, \d+\s*$' } | Select-Object -Last 1
                        if ($last -and [string]::CompareOrdinal($last.Substring(0,23),$endStamp) -ge 0) { break }
                        if ($timer.Elapsed.TotalSeconds -ge 30) { throw 'Clock trace ends before the last frame' }
                        Start-Sleep -Milliseconds 500
                    } while ($true)
                    $observer.Kill()
                    $observer.WaitForExit()
                    $lines=[IO.File]::ReadAllLines($clockTmp)
                    if ($lines[-1] -notmatch '^\d{4}/[^,]+, P\d+, \d+, \d+, \d+\s*$') {
                        [IO.File]::WriteAllLines($clockTmp,$lines[0..($lines.Length-2)],(New-Object Text.UTF8Encoding($false)))
                    }
                    [IO.File]::Move($clockTmp,$clockPath)
                }
                try { [IO.File]::Move($tmp,$outputPath) }
                catch {
                    if ($observer) { [IO.File]::Delete($clockPath) }
                    throw
                }
                $outcome='published'
                $count=Update-GuardCount $state $verdict 'published' $attempt.Path
                # The published files are bound to this attempt: the reader compares them.
                $result=[ordered]@{
                    kind='result'; outcome='published'; report=Get-LogPath $outputPath
                    report_sha256=(Get-FileHash -Algorithm SHA256 -LiteralPath $outputPath).Hash.ToLowerInvariant()
                    report_bytes=(Get-Item -LiteralPath $outputPath).Length
                    clock_trace=Get-LogPath $clockPath; clock_trace_sha256=$null; clock_trace_bytes=$null
                    void_count=$count.count; count_change=$count.change
                }
                if ($clockPath) {
                    $result['clock_trace_sha256']=(Get-FileHash -Algorithm SHA256 -LiteralPath $clockPath).Hash.ToLowerInvariant()
                    $result['clock_trace_bytes']=(Get-Item -LiteralPath $clockPath).Length
                }
                $log.WriteLine((ConvertTo-GuardJson $result))
            }
        } catch {
            $failure=$_.Exception.Message
            throw
        } finally {
            foreach ($child in $p,$observer) {
                if (-not $child) { continue }
                if (-not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
                $child.Dispose()
            }
            [IO.File]::Delete($tmp)
            [IO.File]::Delete($clockTmp)
            if (-not $outcome) {
                # Interrupted or failed before a result: the log still says so. The count stays.
                $log.WriteLine((ConvertTo-GuardJson ([ordered]@{ kind='result'; outcome='aborted'; error=(Hide-GuardText $failure) })))
            }
            $log.Dispose()
        }
        if ($outcome -eq 'published') { break }
        if ($count.change -eq 'skipped') {
            [Console]::Error.WriteLine('guard: void by the process clause; repeating after a new clean window (L36 (8))')
        }
    }
} finally {
    Exit-GpuLock $lock
}
# git and nvidia-smi leave their exit codes behind; a published run ends with 0.
exit 0
