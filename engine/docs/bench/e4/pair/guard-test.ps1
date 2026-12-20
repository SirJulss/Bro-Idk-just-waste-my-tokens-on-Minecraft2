# From engine/: powershell -NoProfile -ExecutionPolicy Bypass -File docs/bench/e4/pair/guard-test.ps1
#
# Checks guard.ps1 without a GPU and without touching the machine's own lock, count, stop file or
# key: rule L36 (7) on synthetic samples built by the same code that builds a sampled record
# (New-GuardSample), the classes and the start order, the lock, the count and the stop file of
# L36 (8) on a temporary folder, the mapping of L36 (12) with a fixed test key, and the log format.
# Prints one line per check; the exit code is 0 when all pass and 1 otherwise. No Pester needed.
# Windows PowerShell 5.1; keep this file ASCII-only.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/guard.ps1"
$script:failed = 0
$script:checks = 0

function Check([string]$Name, [bool]$Condition, $Detail) {
    $script:checks++
    if ($Condition) { Write-Output "ok   $Name" }
    else { Write-Output "FAIL $Name $Detail"; $script:failed++ }
}

function Same($A, $B) {
    # Same strings in the same order.
    return (@($A) -join "`n") -ceq (@($B) -join "`n")
}

function Get-Refusal([scriptblock]$Block) {
    try { [void](& $Block); return $null } catch { return $_.Exception.Message }
}

$scratch = Join-Path ([IO.Path]::GetTempPath()) ('guard-test-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($scratch)
$savedLock = $env:CP_GPU_LOCK
$checkouts = $null
try {

# --- Sky round 3's logs, mapped (L36 (9), (12)): never re-judged under L36 (7). Every listed process
# keeps the class L33 (6) gave it on the unmapped path; L33 (6)'s findings and verdicts, recomputed from
# these classes and the logged percentages, equal the logged ones. ---
$utf8 = New-Object Text.UTF8Encoding($false)
function Read-Committed([string]$Relative) {
    return , @([IO.File]::ReadAllLines((Join-Path $PSScriptRoot $Relative), $utf8) | Where-Object { $_ } | ForEach-Object { $_ | ConvertFrom-Json })
}
$attemptLogs = @('vulkan-night', 'vulkan-zoom', 'dx12-night' | ForEach-Object { $r = $_; 1..3 | ForEach-Object { "l33/$r.guard/attempt-0$_.jsonl" } })
$committed = @('guard-samples.jsonl', 'l33/recordings/recording-1.jsonl', 'l33/recordings/recording-2.jsonl',
    'l33/nacharbeit/probe-window.jsonl') + $attemptLogs
$allowed = @{}
foreach ($n in @($GuardKeptNames) + @($GuardTools)) { $allowed[$n] = $true }
foreach ($rel in $committed) {
    $records = Read-Committed $rel
    $samples = @($records | Where-Object { $_.kind -eq 'sample' } | ForEach-Object { $_ })
    if ($rel -like '*probe-window*') { $samples = @($samples) + @(($records | Where-Object { $_.kind -eq 'window' }).last_dirty) }
    $differ = @($samples | Where-Object { -not (Same (Get-GuardFindingsL33 $_) $_.findings) }).Count
    Check "$rel`: L33 (6) findings from the mapped classes equal the logged ones" ($differ -eq 0) "$differ samples differ"
    $names = @{}
    $wrong = New-Object Collections.Generic.List[string]
    foreach ($s in $samples) {
        foreach ($p in @($s.processes)) {
            $names[[string]$p[1]] = $true
            if (@('tool', 'project', 'bench') -notcontains [string]$p[3]) { $wrong.Add("class $($p[3])") }
            $path = $p[2]
            if ([string]$p[3] -eq 'tool') { if ($null -ne $path) { $wrong.Add("tool path $path") } }
            elseif ([string]$path -notmatch '^(?:[^/\\:%<>]+/engine/|%TEMP%/|<elsewhere>/)[^\\:]*$') { $wrong.Add("path $path") }
        }
        foreach ($g in @($s.gpu)) {
            $name = $g[1]
            if ([int]$g[0] -eq 4) {
                # System carries its class per engine type, one for every engine of its split.
                $engines = @((Get-GuardPairs $g[3]) | ForEach-Object { $_.Name })
                $classes = @((Get-GuardPairs $g[4]) | ForEach-Object { "$($_.Name)=$($_.Value)" })
                if ($g[4] -is [string] -or -not (Same $classes ($engines | ForEach-Object { "$_=foreign" }))) {
                    $wrong.Add("System class $(ConvertTo-GuardJson $g[4])")
                }
            } elseif (@('bench', 'compositor', 'foreign') -notcontains [string]$g[4]) { $wrong.Add("gpu class $($g[4])") }
            if ($null -ne $name -and -not $allowed.ContainsKey([string]$name) -and -not $names.ContainsKey([string]$name) -and
                [string]$name -notmatch '^other:[0-9a-f]{8}$') { $wrong.Add("name $name") }
        }
    }
    Check "$rel`: only System, dwm, csrss, tools, project processes and tags; paths from the checkout or %TEMP%" ($wrong.Count -eq 0) (($wrong | Select-Object -First 5) -join '; ')
}
foreach ($rel in $attemptLogs) {
    $records = Read-Committed $rel
    $v = Get-GuardVerdictL33 @($records | Where-Object { $_.kind -eq 'sample' } | ForEach-Object { $_ })
    $logged = @($records | Where-Object { $_.kind -eq 'verdict' })[0]
    $diff = @($v.Keys | Where-Object {
            if ($_ -eq 'gpu_other_max_percent') { [decimal]$v[$_] -ne [decimal]$logged.$_ }
            else { (ConvertTo-GuardJson $v[$_]) -cne (ConvertTo-GuardJson $logged.$_) } })
    Check "$rel`: the L33 (6) verdict from the mapped log equals the logged one ($($logged.verdict))" ($diff.Count -eq 0 -and $v.verdict -eq 'void') ($diff -join ', ')
}
$recorded = Read-Committed 'guard-samples.jsonl'
Check 'the test samples are 25 lines of the two recordings' ($recorded.Count -eq 25) $recorded.Count
$dirty = @(0..24 | Where-Object { (Get-GuardFindingsL33 $recorded[$_]).Count })
Check 'test sample lines 0-14 and 23 are clean under L33 (6), the others are not' (Same $dirty (@(15..22) + 24)) ($dirty -join ',')
# Golden findings, read off L33 (6) by hand (pids as recorded; no bench while recording).
$golden = [ordered]@{
    0 = @()                                                     # csrss 2.8470 %; dwm is excluded
    15 = @('tool cargo (pid 11540)', 'tool cargo (pid 25136)')
    16 = @('tool rustc (pid 8816)', 'tool cargo (pid 11540)', 'tool cargo (pid 25136)', 'gpu 4.1200 %')  # csrss alone
    19 = @('tool rustc (pid 8168)', 'project cp_app-e87b0205cc4173b7 (pid 10264)', 'tool cargo (pid 11540)',
           'tool cargo (pid 12100)', 'tool cargo (pid 20452)', 'tool cargo (pid 25136)', 'gpu 21.0465 %')  # System 19.0168 % on Copy
    20 = @('project cpe-exp (pid 27044)')                        # another worktree's cpe
    21 = @('project cpe-exp (pid 27044)', 'gpu 48.6100 %')        # its 40.0101 % and System 6.4347 %
    22 = @('project cpe-exp (pid 10676)', 'gpu 6.4197 %')         # System 4.0342 % and csrss 2.3855 %
    23 = @()                                                     # csrss 2.8436 %
    24 = @('gpu 17.3322 %')                                      # csrss 16.4476 %, nothing else running
}
foreach ($entry in $golden.GetEnumerator()) {
    Check "test sample $($entry.Key) under L33 (6)" (Same (Get-GuardFindingsL33 $recorded[$entry.Key]) $entry.Value)
}
$window = Read-Committed 'l33/nacharbeit/check-window.jsonl'
Check "check.ps1's window log is marked abridged" ($window[0].kind -eq 'abridged' -and $window[1].kind -eq 'window' -and $window.Count -eq 932)
# Its samples carry no class (the lead, 7 Dec): round 3 left the step's own processes out of the foreign
# sum, which the samples cannot show.
$wrong = @($window | Where-Object { $_.kind -eq 'sample' } | ForEach-Object { $_.gpu } | Where-Object {
        $_.Count -ne 2 -or -not (($GuardKeptNames -contains [string]$_[0]) -or ([string]$_[0] -match '^other:[0-9a-f]{8}$') -or
            (Test-GuardTool ([string]$_[0])) -or ([string]$_[0] -match $GuardProjectName) -or ([string]$_[0] -match $GuardArtifactName)) })
$paths = @($window | ForEach-Object { ConvertTo-GuardJson $_ } | Where-Object { $_ -match '(?i)%USERPROFILE%|[a-z]:\\\\' })
Check "check.ps1's window log: [name, percent] without class, only allowed names, no unmapped path" ($wrong.Count -eq 0 -and $paths.Count -eq 0) "$($wrong.Count) $($paths.Count)"
$probe = Read-Committed 'l33/nacharbeit/probe-window.jsonl'
$flagged = @($probe | Where-Object { $_.kind -eq 'sample' -and @($_.foreign | Where-Object { $_ }).Count })
Check "the probe's window log keeps its foreign lists as logged" ($flagged.Count -eq 1 -and (Same $flagged[0].foreign @('gpu 3.7537 %'))) $flagged.Count

# --- Samples built as the sampler builds them, with the fixed test key of L36 (12). ---
$TestKey = [byte[]](0..31)
$sampler = [pscustomobject]@{ Key = $TestKey; Tags = @{}; Checkouts = @{}; LastMemory = $null }
$bench = 4242
$t0 = 1796541434000L
$target = 'C:\w\cubeplanet-wt\e4-sky\engine\target'
$base = @(
    @(4, 'System', $null),
    @(8204, 'csrss', 'C:\Windows\System32\csrss.exe'),
    @(11156, 'explorer', 'C:\Windows\explorer.exe'),
    @(16372, 'waterfox', 'C:\Programs\waterfox\waterfox.exe'),
    @(23328, 'dwm', 'C:\Windows\System32\dwm.exe')
)
$withBench = $base + , @($bench, 'cpe', "$target\release\cpe.exe")
$quiet = @{ 8204 = @{ '3D' = 0.8 }; 23328 = @{ '3D' = 0.6; Copy = 0.02 } }

function Join-Usage($A, $B) {
    # Usage $A with the processes of $B added or replaced.
    $u = @{}
    foreach ($k in $A.Keys) { $u[$k] = $A[$k] }
    foreach ($k in $B.Keys) { $u[$k] = $B[$k] }
    return $u
}

function New-Test([string]$Phase, $Bench, $Usage, $Running = $base, [bool]$CopyIsBench = $false, [long]$Ms = 0,
                  $Memory = $null) {
    # A sample in its logged form, exactly as gpu-run.ps1 writes it and reads it back.
    $time = [DateTimeOffset]::FromUnixTimeMilliseconds($t0 + $Ms).ToOffset([TimeSpan]::FromHours(1))
    $record = New-GuardSample $sampler $time $Phase $Bench $Running $Usage $CopyIsBench '' 'cpe' $Memory
    return (ConvertTo-GuardJson $record) | ConvertFrom-Json
}

function New-Attempt($Run, $Close = $quiet, $Pre = @{}, [int]$PreCount = 30, $Wait = @(), [long]$CreatedShift = 5,
                     $RunProcesses = $withBench) {
    # A log of one attempt: header, waiting samples, window samples, start, run samples (the first
    # covers the second before the start), the closing sample after the exit.
    $records = New-Object Collections.Generic.List[object]
    $records.Add([pscustomobject]@{ kind = 'attempt' })
    $ms = 0L
    foreach ($u in $Wait) { $records.Add((New-Test 'wait' $null $u $base $false $ms)); $ms += 1000 }
    for ($k = 0; $k -lt $PreCount; $k++) {
        $u = if ($Pre.ContainsKey($k)) { $Pre[$k] } else { $quiet }
        $records.Add((New-Test 'pre' $null $u $base $false $ms))
        $ms += 1000
    }
    $records.Add([pscustomobject]@{ kind = 'start'; bench_pid = $bench; created_unix_ms = $t0 + $ms + $CreatedShift })
    $ms += 10
    $later = $false
    foreach ($u in $Run) {
        $records.Add((New-Test 'run' $bench $u $RunProcesses $later $ms))
        $later = $true
        $ms += 1000
    }
    $records.Add((New-Test 'close' $bench $Close $base $true ($ms - 700)))
    return , $records.ToArray()
}

$busy = Join-Usage $quiet @{ $bench = @{ '3D' = 37.7; Copy = 0.05 } }
$v = Get-GuardVerdict (New-Attempt @($busy, $busy))
Check 'a clean attempt is valid' ($v.verdict -eq 'valid' -and $v.void_samples -eq 0 -and $null -eq $v.first_void_sample) (ConvertTo-GuardJson $v)
Check 'the verdict counts window, run and closing samples' ($v.samples -eq 33 -and $v.pre_samples -eq 30 -and
    $v.run_samples -eq 2 -and $v.close_samples -eq 1 -and $v.wait_samples -eq 0) (ConvertTo-GuardJson $v)
Check 'the verdict reports the largest foreign sum' ($v.foreign_max_percent -eq [decimal]'0.8') $v.foreign_max_percent
Check 'the verdict reports the bench and dwm' ($v.bench_max_percent -eq [decimal]'37.75' -and $v.dwm_max_percent -eq [decimal]'0.62') (ConvertTo-GuardJson $v)
Check 'the verdict reports the largest sample interval' ($v.max_sample_interval_ms -eq 1010) $v.max_sample_interval_ms
Check 'the verdict names rule L36 (7)' ($v.rule -eq 'L36 (7)')

# System (pid 4): Copy engine foreign in the window and the first run sample, the bench's own from the
# second run sample through the closing sample; every other engine type foreign.
$copy = Join-Usage $quiet @{ 4 = @{ Copy = 2.2001 } }
$v = Get-GuardVerdict (New-Attempt @($busy) -Pre @{ 12 = $copy })
Check "System's copy time in a window sample is foreign" ($v.verdict -eq 'void' -and $v.first_void_sample -eq 12 -and
    (Same $v.first_void_findings @('foreign gpu 3.0001 %'))) (ConvertTo-GuardJson $v)
$start = Join-Usage $busy @{ 4 = @{ Copy = 3.06 } }
$v = Get-GuardVerdict (New-Attempt @($start, $busy))
Check "System's copy time in the first run sample is foreign" ($v.verdict -eq 'void' -and $v.first_void_sample -eq 30 -and
    (Same $v.first_void_findings @('foreign gpu 3.8600 %'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (New-Attempt @($busy, $start, $start, $busy))
Check "System's copy time in later run samples is the bench's" ($v.verdict -eq 'valid' -and
    $v.system_copy_max_percent -eq [decimal]'3.06' -and $v.system_over_2_longest_run -eq 2) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (New-Attempt @($busy) -Close (Join-Usage $quiet @{ 4 = @{ Copy = 5.0 } }))
Check "System's copy time in the closing sample is the bench's" ($v.verdict -eq 'valid' -and $v.system_max_percent -eq 5) (ConvertTo-GuardJson $v)
$other = Join-Usage $busy @{ 4 = @{ Copy = 2.5; '3D' = 2.2001 } }
$v = Get-GuardVerdict (New-Attempt @($busy, $other))
Check "System's time on another engine type stays foreign" ($v.verdict -eq 'void' -and $v.first_void_sample -eq 31 -and
    (Same $v.first_void_findings @('foreign gpu 3.0001 %'))) (ConvertTo-GuardJson $v)
$s = New-Test 'run' $bench $other $withBench $true
$system = @($s.gpu | Where-Object { $_[0] -eq 4 })[0]
Check "System's class is logged per engine type" ($system[4].Copy -eq 'bench' -and $system[4].'3D' -eq 'foreign' -and $system[1] -eq 'System')
$s = New-Test 'run' $bench $other $withBench $false
$system = @($s.gpu | Where-Object { $_[0] -eq 4 })[0]
Check "System's Copy engine is foreign before the second run sample" ($system[4].Copy -eq 'foreign')

# csrss, dwm, the bench and the 3 % boundary of the foreign sum.
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 3.0001 } })))
Check 'csrss is foreign: 3.0001 % voids' ($v.verdict -eq 'void' -and (Same $v.first_void_findings @('foreign gpu 3.0001 %')))
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 3.0 } })))
Check 'exactly 3 % foreign is not more than 3 %' ($v.verdict -eq 'valid' -and $v.foreign_max_percent -eq 3 -and $v.csrss_max_percent -eq 3)
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 1.5 }; 11156 = @{ '3D' = 1.5 } })))
Check 'the sum of 1.5 and 1.5 stays at 3 %' ($v.verdict -eq 'valid')
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 1.5001 }; 11156 = @{ '3D' = 1.5 } })))
Check 'foreign shares of all processes are summed' ($v.verdict -eq 'void' -and (Same $v.first_void_findings @('foreign gpu 3.0001 %')))
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 1.0001 }; 16372 = @{ '3D' = 1.0001; Copy = 0.9999 } })))
Check 'the foreign sum adds engine types in decimal arithmetic' ($v.verdict -eq 'void' -and (Same $v.first_void_findings @('foreign gpu 3.0001 %')))
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 8204 = @{ '3D' = 2.00004 }; 16372 = @{ '3D' = 1.00004 } })))
Check 'each engine type is rounded to 1e-4 % before the sum' ($v.verdict -eq 'valid' -and $v.foreign_max_percent -eq 3) $v.foreign_max_percent
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ 23328 = @{ '3D' = 80.0 }; 8204 = @{ '3D' = 2.9 } })))
Check 'dwm.exe is the compositor, not foreign' ($v.verdict -eq 'valid' -and $v.dwm_max_percent -eq 80)
$v = Get-GuardVerdict (New-Attempt @($busy, (Join-Usage $busy @{ $bench = @{ '3D' = 95.0 }; 8204 = @{ '3D' = 2.9 } })))
Check 'the bench is the bench' ($v.verdict -eq 'valid' -and $v.bench_max_percent -eq 95)
$s = New-Test 'run' $bench (Join-Usage $busy @{ 77 = @{ '3D' = 3.5 } }) $withBench $true
Check 'an exited process without a name is foreign' ((Same $s.findings @('foreign gpu 4.3000 %')) -and
    $null -eq @($s.gpu | Where-Object { $_[0] -eq 77 })[0][1])
$r = $s.reported
Check "L33 (6)'s sum is reported, not gated" ($r.l33_other -eq [decimal]'4.3' -and $r.foreign -eq [decimal]'4.3' -and $r.bench -eq [decimal]'37.75')

# The process clause: tools and other project processes in any judged sample.
$tool = $withBench + , @(7, 'cargo', 'C:\Users\x\.cargo\bin\cargo.exe')
$v = Get-GuardVerdict (New-Attempt @($busy, $busy) -RunProcesses $tool)
Check 'a cargo process voids the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 30 -and $v.tool_samples -eq 2 -and
    (Same $v.first_void_findings @('tool cargo (pid 7)'))) (ConvertTo-GuardJson $v)
$foreignProject = $withBench + , @(27044, 'cpe-exp', 'C:\w\cubeplanet-wt\e4-body\engine\target\cost\cpe-exp.exe')
$v = Get-GuardVerdict (New-Attempt @($busy) -RunProcesses $foreignProject)
Check "another checkout's cpe voids the run" ($v.verdict -eq 'void' -and $v.project_samples -eq 1 -and
    (Same $v.first_void_findings @('project cpe-exp (pid 27044)')))

# Waiting samples are logged and never judged.
$dirty = Join-Usage $quiet @{ 8204 = @{ '3D' = 16.4476 } }
$v = Get-GuardVerdict (New-Attempt @($busy) -Wait @($dirty, $dirty, $quiet))
Check 'waiting samples are not judged' ($v.verdict -eq 'valid' -and $v.wait_samples -eq 3 -and $v.samples -eq 32) (ConvertTo-GuardJson $v)

# The start order and complete logs; anything else is refused rather than judged.
$ok = New-Attempt @($busy, $busy)
Check 'the first run sample at the creation time is in order' ($null -eq (Get-Refusal { Get-GuardVerdict (New-Attempt @($busy) -CreatedShift 10) }))
Check 'a first run sample before the creation is refused' ((Get-Refusal { Get-GuardVerdict (New-Attempt @($busy) -CreatedShift 11) }) -match 'precedes the creation')
Check 'a log without a start record is refused' ((Get-Refusal { Get-GuardVerdict @($ok | Where-Object { $_.kind -ne 'start' }) }) -match 'run sample outside the run')
Check '29 window samples are refused' ((Get-Refusal { Get-GuardVerdict (New-Attempt @($busy) -PreCount 29) }) -match '29 window samples')
Check '31 window samples are refused' ((Get-Refusal { Get-GuardVerdict (New-Attempt @($busy) -PreCount 31) }) -match '31 window samples')
Check 'a log without a closing sample is refused' ((Get-Refusal { Get-GuardVerdict @($ok | Where-Object { $_.phase -ne 'close' }) }) -match '0 closing samples')
$twice = @($ok) + , $ok[-1]
Check 'two closing samples are refused' ((Get-Refusal { Get-GuardVerdict $twice }) -match 'closing sample outside the run')
$late = @($ok[0..40]) + , (New-Test 'wait' $null $quiet)
Check 'a waiting sample after the window is refused' ((Get-Refusal { Get-GuardVerdict $late }) -match 'waiting sample after the window')
$swap = @($ok[0..30]) + , $ok[32] + , $ok[31] + @($ok[33..($ok.Count - 1)])
Check 'a run sample before the start is refused' ((Get-Refusal { Get-GuardVerdict $swap }) -match 'run sample outside the run')
$otherBench = @($ok)
$otherBench[32] = New-Test 'run' 999 $busy $withBench $true
Check 'a run sample of another bench is refused' ((Get-Refusal { Get-GuardVerdict $otherBench }) -match 'another bench')
$tampered = @($ok)
$tampered[33] = New-Test 'run' $bench $busy $withBench $true ($ok[33].unix_ms - $t0)
$tampered[33].findings = @('tool cargo (pid 7)')
Check 'findings that differ from the rule are refused' ((Get-Refusal { Get-GuardVerdict $tampered }) -match 'differ from the rule')
Check 'gpu-window.ps1 may ignore tools' (Same (Get-GuardFindings (New-Test 'run' $bench $busy $tool $true) -IgnoreTools) @())

# The 1 s sampling of L36 (7), enforced with the lead's 1.5 s tolerance (7 Dec): a log that breaks it
# is void. Records: 0 header, 1-30 window samples, 31 start, 32 and 33 run samples, 34 closing sample.
function Get-Shifted([hashtable]$Shift, [long]$Created = 0) {
    $a = New-Attempt @($busy, $busy)
    foreach ($k in $Shift.Keys) { $a[$k].unix_ms = [long]$a[$k].unix_ms + $Shift[$k] }
    if ($Created) { $a[31].created_unix_ms = [long]$a[31].created_unix_ms + $Created }
    return , $a
}
$v = Get-GuardVerdict (Get-Shifted @{ 13 = 500 })
Check 'window samples 1.5 s apart keep the 1 s sampling' ($v.verdict -eq 'valid') (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{ 13 = 501 })
Check 'window samples 1.501 s apart void the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 12 -and $v.sampling_samples -eq 1 -and
    (Same $v.first_void_findings @('sampling: 1501 ms after the previous sample'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{ 33 = 501; 34 = 501 })
Check 'run samples 1.501 s apart void the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 31 -and
    (Same $v.first_void_findings @('sampling: 1501 ms after the previous sample'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{ 13 = -1000 })
Check 'a sample time that does not increase voids the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 12 -and
    (Same $v.first_void_findings @('sampling: 0 ms after the previous sample'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{} -Created -1006)
Check 'a bench created before the last window sample voids the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 30 -and
    (Same $v.first_void_findings @('sampling: the bench created -1 ms after the last window sample'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{ 32 = 491; 33 = 491; 34 = 491 } -Created 496)
Check 'a bench created 1.501 s after the last window sample voids the run' ($v.verdict -eq 'void' -and $v.first_void_sample -eq 30 -and
    (Same $v.first_void_findings @('sampling: 1501 ms after the previous sample', 'sampling: the bench created 1501 ms after the last window sample'))) (ConvertTo-GuardJson $v)
$v = Get-GuardVerdict (Get-Shifted @{ 34 = 3000 })
Check 'the closing sample may follow a slow exit' ($v.verdict -eq 'valid') (ConvertTo-GuardJson $v)

# Memory is logged when System's copy time exceeds 2 %, with the change since the previous sample.
$sampler.LastMemory = @{ 4 = [long[]](0, 1000); 11156 = [long[]](4096, 8192) }
$memory = @{ 4 = [long[]](0, 3000); 11156 = [long[]](4096, 16384); $bench = [long[]](500000000, 0) }
$s = New-Test 'run' $bench (Join-Usage $busy @{ 4 = @{ Copy = 2.0001 } }) $withBench $true 0 $memory
$rows = @($s.memory)
Check 'memory is logged above 2 % System copy time' ($rows.Count -eq 3 -and
    (Same ($rows | ForEach-Object { $_ -join ',' }) @('4,System,0,3000,0,2000', '4242,cpe,500000000,0,,', '11156,other:c623817a,4096,16384,0,8192'))) (($rows | ForEach-Object { $_ -join ',' }) -join ' | ')
$s = New-Test 'run' $bench (Join-Usage $busy @{ 4 = @{ Copy = 2.0 } }) $withBench $true 0 $memory
Check 'no memory at exactly 2 %' ($null -eq $s.PSObject.Properties['memory'])
$sampler.LastMemory = $null

# The idle recording (L36 (8)): clean, over the limit, or repeated with a tool or project process.
$idle = @(0..4 | ForEach-Object { New-Test 'idle' $null $quiet $base $false ($_ * 1000) })
$summary = Get-GuardIdleSummary $idle
Check 'a quiet idle recording is clean' ($summary.outcome -eq 'clean' -and $summary.samples -eq 5 -and $summary.foreign_max_percent -eq [decimal]'0.8') (ConvertTo-GuardJson $summary)
$idle[3] = New-Test 'idle' $null (Join-Usage $quiet @{ 4 = @{ Copy = 2.5 } }) $base $false 3000
Check "System's copy time counts as foreign without a bench" ((Get-GuardIdleSummary $idle).outcome -eq 'over_limit')
$idle[3] = New-Test 'idle' $null $dirty $base $false 3000
$summary = Get-GuardIdleSummary $idle
Check 'csrss above 3 % makes the recording over the limit' ($summary.outcome -eq 'over_limit' -and $summary.first_over_limit_sample -eq 3 -and
    $summary.csrss_max_percent -eq [decimal]'16.4476') (ConvertTo-GuardJson $summary)
$idle[1] = New-Test 'idle' $null $quiet $tool $false 1000
Check 'a tool in the idle recording repeats it' ((Get-GuardIdleSummary $idle).outcome -eq 'repeat')

# --- Classes of running processes, decided on the unmapped name and path. ---
foreach ($name in 'cargo', 'rustc', 'clippy-driver', 'link', 'cl', 'Cargo', 'LINK') {
    Check "tool $name" ((Get-GuardProcessClass 7 $name 'C:\x\y.exe' $bench) -eq 'tool')
}
foreach ($name in 'cargo-clippy', 'rustc-wrapper', 'clang', 'linker', 'cl2', 'rust-analyzer', 'rustdoc') {
    Check "$name is not a named tool" ($null -eq (Get-GuardProcessClass 7 $name 'C:\Tools\x.exe' $bench))
}
Check 'the bench cpe is the bench' ((Get-GuardProcessClass $bench 'cpe' "$target\release\cpe.exe" $bench) -eq 'bench')
Check 'another cpe is a project process' ((Get-GuardProcessClass 8 'cpe' "$target\release\cpe.exe" $bench) -eq 'project')
Check 'a cpe outside any checkout is a project process' ((Get-GuardProcessClass 8 'cpe' 'D:\copies\cpe.exe' $bench) -eq 'project')
Check 'a test binary of the main checkout is a project process' ((Get-GuardProcessClass 9 'cp_render-0123456789abcdef' 'C:\w\cubeplanet\engine\target\debug\deps\cp_render-0123456789abcdef.exe' $bench) -eq 'project')
Check 'an executable under a checkout root target is a project process' ((Get-GuardProcessClass 9 'cubeplanet' 'C:\w\cubeplanet\target\release\cubeplanet.exe' $bench) -eq 'project')
Check 'a pair driver is a project process' ((Get-GuardProcessClass 10 'sky-pairs-clock' "$target\e4-sky-base\sky-pair-build\sky-pairs-clock.exe" $bench) -eq 'project')
Check 'a cargo artifact without a readable path is a project process' ((Get-GuardProcessClass 11 'universe-0123456789abcdef' $null $bench) -eq 'project')
Check 'a target folder of another project is not this project' ($null -eq (Get-GuardProcessClass 12 'app' 'C:\work\other\target\release\app.exe' $bench))
Check 'a cargo artifact name of another project with a path is not this project' ($null -eq (Get-GuardProcessClass 13 'x-0123456789abcdef' 'C:\work\other\target\debug\deps\x-0123456789abcdef.exe' $bench))
Check 'an unreadable path with an ordinary name is not this project' ($null -eq (Get-GuardProcessClass 14 'svchost' $null $bench))
Check 'a window sample has no bench' ((Get-GuardProcessClass $bench 'cpe' "$target\release\cpe.exe" $null) -eq 'project')
Check "gpu-window.ps1's own processes are its bench" ((Get-GuardProcessClass 15 'cp_app-0123456789abcdef' "$target\debug\deps\cp_app-0123456789abcdef.exe" $null '(?i)[\\/]e4-sky[\\/]engine[\\/]') -eq 'bench')

# --- The mapping of L36 (12), with the fixed test key (golden tags computed independently). ---
Check 'tag of explorer' ((Get-GuardTag 'explorer' $TestKey) -eq 'other:c623817a') (Get-GuardTag 'explorer' $TestKey)
Check 'the tag ignores case and .exe' ((Get-GuardTag 'Explorer.EXE' $TestKey) -eq 'other:c623817a')
Check 'tag of waterfox' ((Get-GuardTag 'waterfox' $TestKey) -eq 'other:dab05d1e')
Check 'tag of discord' ((Get-GuardTag 'discord' $TestKey) -eq 'other:510c561c')
$s = New-Test 'run' $bench (Join-Usage $busy @{ 4 = @{ Copy = 0.1 }; 11156 = @{ '3D' = 0.1 }; 16372 = @{ '3D' = 0.1 } }) $tool $true
$names = @($s.gpu | ForEach-Object { [string]$_[1] })
Check 'GPU names: System, csrss, dwm and the bench kept, every other process tagged' (Same $names @('System', 'cpe', 'csrss', 'other:c623817a', 'other:dab05d1e', 'dwm')) ($names -join ', ')
$listed = @($s.processes | ForEach-Object { '{0},{1},{2},{3}' -f $_[0], $_[1], $_[2], $_[3] })
Check 'listed processes keep name and class; tools have no path' (Same $listed @('7,cargo,,tool', '4242,cpe,e4-sky/engine/target/release/cpe.exe,bench')) ($listed -join ' | ')
$temp = [IO.Path]::GetTempPath()
Check 'a temporary copy starts at %TEMP%' ((ConvertTo-GuardPath ($temp + 'cpe-u11-1\cpe.exe')) -eq '%TEMP%/cpe-u11-1/cpe.exe')
Check 'a profile-relative temporary copy starts at %TEMP%' ((ConvertTo-GuardPath '%TEMP%\cpe-u11-2\cpe.exe') -eq '%TEMP%/cpe-u11-2/cpe.exe')
Check 'a path elsewhere keeps only its file name' ((ConvertTo-GuardPath 'D:\copies\cpe.exe') -eq '<elsewhere>/cpe.exe')
Check 'a checkout that is gone starts at the folder above engine' ((ConvertTo-GuardPath 'D:\gone\wt\e4-x\engine\target\release\cpe.exe') -eq 'e4-x/engine/target/release/cpe.exe')
# A checkout under %TEMP% would map to %TEMP%: the fake checkouts live in this checkout's target folder.
$checkouts = Join-Path (Resolve-Path "$PSScriptRoot/../../../..").Path ('target\guard-test-' + [guid]::NewGuid().ToString('N'))
foreach ($kind in 'folder', 'file') {
    $root = Join-Path $checkouts "checkout-$kind"
    [void][IO.Directory]::CreateDirectory("$root\engine\target\release")
    if ($kind -eq 'folder') { [void][IO.Directory]::CreateDirectory("$root\.git") } else { [IO.File]::WriteAllText("$root\.git", 'gitdir: x') }
    Check "a checkout with a .git $kind starts at the checkout folder" ((ConvertTo-GuardPath "$root\engine\target\release\cpe.exe" @{}) -eq "checkout-$kind/engine/target/release/cpe.exe")
}
Check 'paths in messages are mapped' ((Hide-GuardText 'cannot open D:\gone\wt\e4-x\engine\target\a.json: denied') -eq 'cannot open e4-x/engine/target/a.json: denied')
$keyFolder = Join-Path $scratch 'key'
[void][IO.Directory]::CreateDirectory($keyFolder)
$k1 = Get-GuardKey $keyFolder
$k2 = Get-GuardKey $keyFolder
Check 'the key is 32 random bytes, created once' ($k1.Length -eq 32 -and ([BitConverter]::ToString($k1) -eq [BitConverter]::ToString($k2)))
[IO.File]::WriteAllBytes((Join-Path $keyFolder 'guard-key'), (New-Object byte[] 31))
Check 'a key of another length is refused' ((Get-Refusal { Get-GuardKey $keyFolder }) -match 'does not hold 32 bytes')
$git = Get-GuardGitState (Resolve-Path "$PSScriptRoot/../../../..").Path
Check 'the header records the commit hash, not a branch' ([string]$git.head -match '^[0-9a-f]{40}$') $git.head
# Untracked results (idle recording, logs, reports, traces under u22/) keep the tree clean, so the
# idle recording and every guarded run of the night record the same commit (L36 (11)).
$repo = Join-Path $scratch 'repo'
[void][IO.Directory]::CreateDirectory("$repo\docs\bench\e4\u22")
[IO.File]::WriteAllText("$repo\tracked.txt", "a`n")
# git writes notes on stderr; Windows PowerShell 5.1 turns them into errors under 'Stop'.
$ErrorActionPreference = 'Continue'
& git -C $repo init -q 2>&1 | Out-Null
& git -C $repo -c core.autocrlf=false add tracked.txt 2>&1 | Out-Null
& git -C $repo -c core.autocrlf=false -c user.name=t -c user.email=t@t commit -q -m t 2>&1 | Out-Null
$ErrorActionPreference = 'Stop'
[IO.File]::WriteAllText("$repo\docs\bench\e4\u22\idle-01.jsonl", "{}`n")
[IO.File]::WriteAllText("$repo\docs\bench\e4\u22\night-1.json", "{}`n")
$clean = Get-GuardGitState $repo
[IO.File]::WriteAllText("$repo\tracked.txt", "b`n")
$changed = Get-GuardGitState $repo
Check 'untracked results keep the tree clean; a changed tracked file does not' ($clean.dirty -eq $false -and $changed.dirty -eq $true -and
    $clean.head -eq $changed.head) "$($clean.dirty) $($changed.dirty)"

# --- The lock of L36 (8), on a temporary folder. ---
$env:CP_GPU_LOCK = $null
$lockFolder = Join-Path $scratch 'lock'
$lock = Enter-GpuLock -Step 'guard-test' -Checkout 'C:\w\checkout\engine' -Folder $lockFolder
$note = [IO.File]::ReadAllText($lock.Note) | ConvertFrom-Json
Check 'the holder writes an owner note' ($lock.Held -and $note.step -eq 'guard-test' -and $note.checkout -eq 'C:\w\checkout\engine' -and $note.pid -eq $PID)
$code = $null
try { ([IO.File]::Open((Join-Path $lockFolder 'gpu.lock'), 'OpenOrCreate', 'ReadWrite', 'None')).Dispose() }
catch [IO.IOException] { $code = $_.Exception.HResult -band 0xffff }
Check 'the lock is opened without sharing' ($code -eq 32) $code
Exit-GpuLock $lock
Check 'releasing removes the note first' (-not [IO.File]::Exists((Join-Path $lockFolder 'gpu-owner.json')))
$code = $null
try { ([IO.File]::Open((Join-Path $lockFolder 'gpu.lock'), 'OpenOrCreate', 'ReadWrite', 'None')).Dispose() } catch { $code = 'held' }
Check 'a released lock can be taken again' ($null -eq $code)
$env:CP_GPU_LOCK = 'C:\holder\gpu-owner.json'
$inner = Join-Path $scratch 'inner'
$lock = Enter-GpuLock -Step 'child' -Checkout 'x' -Folder $inner
Check 'a step started by a holder runs under its lock' (-not $lock.Held -and $lock.Note -eq 'C:\holder\gpu-owner.json' -and -not [IO.Directory]::Exists($inner))
Exit-GpuLock $lock
$env:CP_GPU_LOCK = $null

# --- The count of void attempts and the stop file of L36 (8), on a temporary folder. ---
$state = Join-Path $scratch 'state'
[void][IO.Directory]::CreateDirectory($state)
function Void-Of([string[]]$First) { return [pscustomobject]@{ verdict = 'void'; first_void_findings = $First } }
Check 'a fresh folder counts zero' ((Read-GuardCount $state).count -eq 0)
$c = Update-GuardCount $state (Void-Of @('foreign gpu 3.0539 %')) 'void' 'a\attempt-01.jsonl'
Check 'a void attempt with only GPU findings counts' ($c.change -eq 'counted' -and $c.count -eq 1 -and $null -eq $c.stop)
$c = Update-GuardCount $state (Void-Of @('tool cargo (pid 7)')) 'void' 'a\attempt-02.jsonl'
Check 'a void attempt of the process clause is skipped' ($c.change -eq 'skipped' -and $c.count -eq 1)
$c = Update-GuardCount $state (Void-Of @('project cpe (pid 8)', 'foreign gpu 4.0000 %')) 'void' 'a\attempt-03.jsonl'
Check 'a process finding next to a GPU finding is the process clause' ($c.change -eq 'skipped' -and $c.count -eq 1)
$c = Update-GuardCount $state (Void-Of @('sampling: 1501 ms after the previous sample')) 'void' 'a\attempt-03b.jsonl'
Check 'a void attempt of broken sampling is skipped' ($c.change -eq 'skipped' -and $c.count -eq 1)
$c = Update-GuardCount $state ([pscustomobject]@{ verdict = 'valid' }) 'published' 'a\attempt-04.jsonl'
Check 'a valid attempt resets the count' ($c.change -eq 'reset' -and (Read-GuardCount $state).count -eq 0)
foreach ($n in 5, 6) { [void](Update-GuardCount $state (Void-Of @('foreign gpu 3.1 %')) 'void' "a\attempt-0$n.jsonl") }
Check 'two void attempts write no stop file' ($null -eq (Get-GuardStop $state) -and (Read-GuardCount $state).count -eq 2)
$c = Update-GuardCount $state (Void-Of @('foreign gpu 3.2 %')) 'void' 'b\attempt-01.jsonl'
$stop = [IO.File]::ReadAllText((Join-Path $state 'gpu-stop.json')) | ConvertFrom-Json
Check 'the third writes the stop file naming the three logs' ($c.count -eq 3 -and $c.stop -eq (Join-Path $state 'gpu-stop.json') -and
    (Same $stop.logs @('a\attempt-05.jsonl', 'a\attempt-06.jsonl', 'b\attempt-01.jsonl')) -and $stop.rule -eq 'L36 (7)')
Check 'the count starts again after a stop' ((Read-GuardCount $state).count -eq 0)
Check 'no attempt starts while the stop file exists' ((Get-Refusal { Assert-GuardNoStop $state }) -match 'gpu-stop.json exists')
[IO.File]::Delete((Join-Path $state 'gpu-stop.json'))
Check 'attempts start again once the lead removed it' ($null -eq (Get-Refusal { Assert-GuardNoStop $state }))
[IO.File]::WriteAllText((Join-Path $state 'gpu-void-count.json'), '{"rule":"L33 (6)","count":2,"logs":["x","y"]}')
Check 'a count of another rule version starts from zero' ((Read-GuardCount $state).count -eq 0)

# --- The log format: one JSON line per record, read back unchanged. ---
$text = "quote "" backslash \ tab `t newline `n end"
$back = (ConvertTo-GuardJson ([ordered]@{ s = $text; d = [decimal]'3.0001'; e = @(); one = @(, @(1, 'a', $null)) })) | ConvertFrom-Json
Check 'strings survive the log' ($back.s -ceq $text)
Check 'decimals survive the log exactly' ([decimal]$back.d -eq [decimal]'3.0001')
Check 'an empty list stays a list' ($back.e.Count -eq 0 -and $back.e -is [array])
Check 'a single row stays a row' ($back.one.Count -eq 1 -and $back.one[0].Count -eq 3)
$log = Join-Path $scratch 'attempt.jsonl'
$attempt = New-Attempt @($busy, $start)
$writer = New-GuardWriter $log
try { foreach ($r in $attempt) { $writer.WriteLine((ConvertTo-GuardJson $r)) } } finally { $writer.Dispose() }
$a = ConvertTo-GuardJson (Get-GuardVerdict $attempt)
$b = ConvertTo-GuardJson (Get-GuardVerdict (Read-GuardLog $log))
Check 'the verdict read from the log equals the verdict of the records' ($a -ceq $b) "$a / $b"
$refused = $false
try { (New-GuardWriter $log).Dispose() } catch { $refused = $true }
Check 'a log is never replaced' $refused
Check 'log lines end with LF only' (-not ([IO.File]::ReadAllText($log)).Contains("`r"))

} finally {
    $env:CP_GPU_LOCK = $savedLock
    Remove-Item -LiteralPath $scratch -Recurse -Force -ErrorAction SilentlyContinue
    if ($checkouts) { Remove-Item -LiteralPath $checkouts -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "$($script:checks - $script:failed) of $($script:checks) checks passed"
exit [int]($script:failed -ne 0)
