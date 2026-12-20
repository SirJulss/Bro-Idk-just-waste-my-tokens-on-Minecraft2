# Guard of UNIVERSUM.md L36 (7) and the machine-wide GPU lock of L36 (8). Dot-source this file.
# Used by gpu-run.ps1 (U22 attempts), gpu-window.ps1 (other GPU steps), idle.ps1 (the idle
# recording), and for the lock alone by gpu-lock.ps1 (and through it check.ps1) and run.ps1.
# Written for Windows PowerShell 5.1; keep this file ASCII-only.
#
# Rule L36 (7). One sample per second: 30 window samples in the 30 s before the start; the bench
# process is created on a sample slot and the first run sample is taken at once after it; then one
# sample per second until the bench exits and one closing sample right after the exit, which enters
# the verdict. Each sample logs, per process and per engine type, the GPU-engine utilisation over
# the interval since the previous sample, to 1e-4 %, with its class: bench (the bench process, and
# the Copy engine of System (pid 4) in every run sample after the first and in the closing sample),
# compositor (dwm.exe) or foreign (everything else, csrss.exe included). A run is void if and only
# if a judged sample (window, run or closing) shows a cargo, rustc, clippy-driver, link or cl
# process; another cpe, test or bench process of this project; or more than 3 % summed foreign GPU
# time, summed per engine type in decimal arithmetic. Waiting samples (phase wait) are logged and
# not judged. The verdict is a function of the logged samples only (Get-GuardVerdict), so the log
# can be checked again; guard-test.ps1 does that.
#
# Logs (L36 (12)) name only System, dwm, csrss, the five tools and this project's processes; every
# other process is logged as other:<tag>, the first 8 hex digits of HMAC-SHA-256 over the
# lower-case image name without ".exe", keyed with the 32 bytes in %LOCALAPPDATA%\cubeplanet\guard-key
# (created if missing, never committed). Project paths start at the checkout folder or at %TEMP%.
# Classes are decided on the unmapped name and path when the sample is taken.

$GuardRuleId = 'L36 (7)'
$GuardSampleSeconds = 1
$GuardWindowSeconds = 30
$GuardForeignLimitPercent = [decimal]3
# System's copy time above which a sample also logs the GPU Process Memory counters; System's
# longest run of samples above it is reported (L36 (7)).
$GuardSystemReportPercent = [decimal]2
$GuardIdleSeconds = 300
# L36 (7) fixes one sample per second; the lead set this tolerance on 7 Dec to enforce it: every
# interval between consecutive window and run samples, and from the last window sample to the
# bench's creation, at most 1.5 s. A log that breaks it is void.
$GuardMaxIntervalMs = 1500
$GuardTools = @('cargo', 'rustc', 'clippy-driver', 'link', 'cl')
# This project's executables (cpe, test binaries, the pair drivers, build scripts) run from a cargo
# target directory inside a Cubeplanet checkout (the main checkout and every worktree).
$GuardProjectPath = '(?i)[\\/]cubeplanet[^\\/]*[\\/](?:[^\\/]+[\\/])*target[\\/]'
# These names mark this project's executables wherever they run.
$GuardProjectName = '(?i)^(?:cpe|sky-pairs|sky-pairs-clock)$'
# A cargo artifact name (<target>-<16 hex digits>) counts when the image path cannot be read.
$GuardArtifactName = '(?i)^[a-z0-9_]+-[0-9a-f]{16}$'
# Names the logs keep besides the tools and this project's processes.
$GuardKeptNames = @('System', 'dwm', 'csrss')
$GuardTagRule = 'other:<first 8 hex digits of HMAC-SHA-256 over the lower-case image name without .exe, ' +
    'keyed with the 32 bytes of %LOCALAPPDATA%\cubeplanet\guard-key>'
$GuardPathRule = 'project paths from the checkout folder (<checkout>/engine/...) or %TEMP%, else ' +
    '<elsewhere>/<file name>; tool paths null'
$GuardRule = 'L36 (7): 30 window samples in the 30 s before the start, the bench created on a sample slot, ' +
    'the first run sample at once after it, one sample per second until the exit and one closing sample; ' +
    'void if and only if a window, run or closing sample shows a cargo, rustc, clippy-driver, link or cl ' +
    'process, another cpe, test or bench process of this project, or more than 3 % summed foreign GPU time; ' +
    'classes bench (the bench, and the Copy engine of System from the second run sample through the closing ' +
    'sample), compositor (dwm.exe), foreign (everything else, csrss included)'
$GuardProfilePath = [Environment]::GetFolderPath('UserProfile')
$GuardTempPath = [IO.Path]::GetTempPath()

function Test-GuardTool([string]$Name) {
    # -contains compares case-insensitively, as Windows does for image names.
    return $GuardTools -contains $Name
}

function Test-GuardProject([string]$Name, [string]$Path) {
    if ($Name -match $GuardProjectName) { return $true }
    if ($Path) { return $Path -match $GuardProjectPath }
    return $Name -match $GuardArtifactName
}

# --- Mapping of names and paths (L36 (12)). ---

function Get-GuardStateFolder([string]$Folder = '') {
    # %LOCALAPPDATA%\cubeplanet: the lock, its owner note, the void count, the stop file and the key.
    # guard-test.ps1 passes a temporary folder; nothing else should.
    if (-not $Folder) { $Folder = Join-Path $env:LOCALAPPDATA 'cubeplanet' }
    return [IO.Directory]::CreateDirectory($Folder).FullName
}

function Get-GuardKey([string]$Folder) {
    # The 32 random bytes of <folder>\guard-key, created if missing. Never commit this file.
    $path = Join-Path $Folder 'guard-key'
    if (-not [IO.File]::Exists($path)) {
        $bytes = New-Object byte[] 32
        $random = [Security.Cryptography.RandomNumberGenerator]::Create()
        try { $random.GetBytes($bytes) } finally { $random.Dispose() }
        try {
            $stream = [IO.File]::Open($path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
        } catch [IO.IOException] {
            if (-not [IO.File]::Exists($path)) { throw }
        }
    }
    for ($try = 0; $try -lt 10; $try++) {
        $key = [IO.File]::ReadAllBytes($path)
        if ($key.Length -eq 32) { return , $key }
        Start-Sleep -Milliseconds 100
    }
    throw "guard: $path does not hold 32 bytes"
}

function Get-GuardTag([string]$Name, [byte[]]$Key) {
    # other:<first 8 hex digits of HMAC-SHA-256(key, lower-case image name without .exe)>.
    $image = $Name.ToLowerInvariant()
    if ($image.EndsWith('.exe')) { $image = $image.Substring(0, $image.Length - 4) }
    $hmac = [Security.Cryptography.HMACSHA256]::new($Key)
    try { $hash = $hmac.ComputeHash([Text.Encoding]::UTF8.GetBytes($image)) } finally { $hmac.Dispose() }
    return 'other:' + (($hash[0..3] | ForEach-Object { $_.ToString('x2') }) -join '')
}

function Find-GuardCheckout([string]$Directory, $Cache = $null) {
    # The folder of the git checkout that holds $Directory (a .git folder or file), searched upwards
    # below the profile folder and the drive root; $null outside every checkout.
    $dir = $Directory
    $seen = New-Object Collections.Generic.List[string]
    $found = $null
    while ($dir) {
        if ($null -ne $Cache -and $Cache.ContainsKey($dir)) { $found = $Cache[$dir]; break }
        $parent = [IO.Path]::GetDirectoryName($dir)
        if (-not $parent -or $dir.Equals($GuardProfilePath, [StringComparison]::OrdinalIgnoreCase)) { break }
        $seen.Add($dir)
        $git = [IO.Path]::Combine($dir, '.git')
        if ([IO.Directory]::Exists($git) -or [IO.File]::Exists($git)) { $found = $dir; break }
        $dir = $parent
    }
    if ($null -ne $Cache) { foreach ($d in $seen) { $Cache[$d] = $found } }
    return $found
}

function ConvertTo-GuardPath([string]$Path, $Cache = $null) {
    # A project image path as the logs keep it: from the checkout folder (<checkout>/engine/...),
    # from %TEMP%, or <elsewhere>/<file name>. No folder above the checkout appears.
    if (-not $Path) { return $null }
    $full = [Environment]::ExpandEnvironmentVariables($Path).Replace('/', '\')
    if ($GuardTempPath -and $full.StartsWith($GuardTempPath, [StringComparison]::OrdinalIgnoreCase)) {
        return '%TEMP%/' + $full.Substring($GuardTempPath.Length).Replace('\', '/')
    }
    $directory = [IO.Path]::GetDirectoryName($full)
    $root = if ($directory -and [IO.Path]::IsPathRooted($full)) { Find-GuardCheckout $directory $Cache } else { $null }
    if ($root) {
        return [IO.Path]::GetFileName($root) + '/' + $full.Substring($root.Length).TrimStart('\').Replace('\', '/')
    }
    # A checkout that no longer exists: the folder that holds engine\.
    $m = [regex]::Match($full, '(?i)(?:^|\\)([^\\]+)\\engine\\')
    if ($m.Success) { return $full.Substring($m.Groups[1].Index).Replace('\', '/') }
    return '<elsewhere>/' + [IO.Path]::GetFileName($full)
}

function Hide-GuardText([string]$Text) {
    # Free text (an error message) with every absolute path mapped as ConvertTo-GuardPath does.
    if (-not $Text) { return $null }
    $pattern = '(?i)(?:%[a-z_]+%|[a-z]:)\\[^"''<>|*?\r\n\t ]*'
    return [regex]::Replace($Text, $pattern, { param($m) ConvertTo-GuardPath $m.Value })
}

function Get-GuardLogName($Sampler, [int]$Id, [string]$Name, [string]$Listed) {
    # The name a log keeps: System, dwm and csrss, every listed process (tool, project, bench)
    # under its own name, every other process as other:<tag>, an exited one as null.
    if (-not $Name) { return $null }
    if ($Listed) { return $Name }
    foreach ($kept in $GuardKeptNames) { if ($Name -eq $kept) { return $kept } }
    $tag = $Sampler.Tags[$Name]
    if (-not $tag) {
        $tag = Get-GuardTag $Name $Sampler.Key
        $Sampler.Tags[$Name] = $tag
    }
    return $tag
}

# --- Classes, findings and the verdict, all from the logged form. ---

function Get-GuardGpuClass([int]$Id, [string]$Listed, $BenchPid, [string]$Name, [bool]$SystemCopyIsBench, $Types) {
    # bench for the bench (and, in gpu-window.ps1, the step's own processes); per engine type for
    # System: Copy is bench when $SystemCopyIsBench, every other type foreign; compositor for
    # dwm.exe; foreign for everything else.
    if (($null -ne $BenchPid -and $Id -eq [int]$BenchPid) -or $Listed -eq 'bench') { return 'bench' }
    if ($Id -eq 4) {
        $classes = [ordered]@{}
        foreach ($type in @($Types)) {
            $classes[$type] = $(if ($SystemCopyIsBench -and $type -eq 'Copy') { 'bench' } else { 'foreign' })
        }
        return $classes
    }
    if ($Name -eq 'dwm') { return 'compositor' }
    return 'foreign'
}

function Get-GuardPairs($Map) {
    # The (name, value) pairs of a logged object: an ordered dictionary or a record read back.
    if ($null -eq $Map) { return , @() }
    if ($Map -is [Collections.IDictionary]) {
        return , @($Map.GetEnumerator() | ForEach-Object { [pscustomobject]@{ Name = [string]$_.Key; Value = $_.Value } })
    }
    return , @($Map.PSObject.Properties | ForEach-Object { [pscustomobject]@{ Name = $_.Name; Value = $_.Value } })
}

function Get-GuardEngineClass($Class, [string]$Type) {
    if ($Class -is [string]) { return $Class }
    $value = $null
    if ($Class -is [Collections.IDictionary]) { $value = $Class[$Type] }
    elseif ($null -ne $Class) { $value = $Class.$Type }
    if (-not $value) { throw "guard log: no class for engine type '$Type'" }
    return [string]$value
}

function Get-GuardReported($Sample) {
    # The values L36 (7) reports in every sample, not gated: the foreign sum the rule gates, L33 (6)'s
    # sum (every process other than the bench and dwm.exe, System included), System, its Copy
    # engine, csrss, dwm and the bench.
    $r = [ordered]@{
        foreign = [decimal]0; l33_other = [decimal]0; system = [decimal]0; system_copy = [decimal]0
        csrss = [decimal]0; dwm = [decimal]0; bench = [decimal]0
    }
    foreach ($entry in @($Sample.gpu)) {
        $id = [int]$entry[0]
        $name = [string]$entry[1]
        $total = [decimal]$entry[2]
        $class = $entry[4]
        foreach ($part in (Get-GuardPairs $entry[3])) {
            $value = [decimal]$part.Value
            if ((Get-GuardEngineClass $class $part.Name) -eq 'foreign') { $r['foreign'] += $value }
            if ($id -eq 4 -and $part.Name -eq 'Copy') { $r['system_copy'] += $value }
        }
        $bench = ($class -is [string]) -and $class -eq 'bench'
        if (-not $bench -and $name -ne 'dwm') { $r['l33_other'] += $total }
        if ($id -eq 4) { $r['system'] += $total }
        if ($name -eq 'csrss') { $r['csrss'] += $total }
        if ($name -eq 'dwm') { $r['dwm'] += $total }
        if ($bench) { $r['bench'] += $total }
    }
    return $r
}

function Format-GuardPercent([decimal]$Value) {
    return $Value.ToString('0.0000', [Globalization.CultureInfo]::InvariantCulture)
}

function Get-GuardFindings($Sample, [switch]$IgnoreTools) {
    # Every condition of rule L36 (7) that this logged sample shows; an empty list for a clean one.
    $found = New-Object Collections.Generic.List[string]
    foreach ($entry in @($Sample.processes)) {
        $id = [int]$entry[0]
        $name = [string]$entry[1]
        switch ([string]$entry[3]) {
            'tool' { if (-not $IgnoreTools) { $found.Add("tool $name (pid $id)") } }
            'project' { $found.Add("project $name (pid $id)") }
            'bench' { }
            default { throw "guard log: unknown process class '$($entry[3])'" }
        }
    }
    $foreign = (Get-GuardReported $Sample)['foreign']
    if ($foreign -gt $GuardForeignLimitPercent) { $found.Add('foreign gpu ' + (Format-GuardPercent $foreign) + ' %') }
    return , $found.ToArray()
}

function Test-GuardProcessFinding([string[]]$Findings) {
    # True when a finding is one of the process clause (a tool or a project process).
    return @($Findings | Where-Object { $_ -like 'tool *' -or $_ -like 'project *' }).Count -gt 0
}

function Same-GuardList($A, $B) {
    return (@($A) -join "`n") -ceq (@($B) -join "`n")
}

function Get-GuardMaxima($Samples) {
    # The reported maxima of L36 (7) over $Samples, and System's longest run above 2 %.
    $m = [ordered]@{
        l33_other_max_percent = [decimal]0; system_max_percent = [decimal]0
        system_copy_max_percent = [decimal]0; csrss_max_percent = [decimal]0; dwm_max_percent = [decimal]0
        bench_max_percent = [decimal]0; system_over_2_longest_run = 0
    }
    $runLength = 0
    foreach ($s in @($Samples)) {
        $r = Get-GuardReported $s
        foreach ($k in 'l33_other', 'system', 'system_copy', 'csrss', 'dwm', 'bench') {
            if ($r[$k] -gt $m["${k}_max_percent"]) { $m["${k}_max_percent"] = $r[$k] }
        }
        if ($r['system'] -gt $GuardSystemReportPercent) { $runLength++ } else { $runLength = 0 }
        if ($runLength -gt $m['system_over_2_longest_run']) { $m['system_over_2_longest_run'] = $runLength }
    }
    return $m
}

function Get-GuardSampling($Judged, [long]$Created) {
    # The 1 s sampling of L36 (7) on the judged samples (window, run, closing): their times strictly
    # increase, consecutive window and run samples lie at most 1.5 s apart, and the bench is created
    # after the last window sample and at most 1.5 s later. Returns, per judged index, the sampling
    # findings that make the log void.
    $found = @{}
    $add = { param($i, $text) if (-not $found.ContainsKey($i)) { $found[$i] = New-Object Collections.Generic.List[string] }; $found[$i].Add($text) }
    for ($i = 1; $i -lt $Judged.Count; $i++) {
        $dt = [long]$Judged[$i].unix_ms - [long]$Judged[$i - 1].unix_ms
        if ($dt -le 0) { & $add $i "sampling: $dt ms after the previous sample" }
        elseif ($Judged[$i].phase -ne 'close' -and $dt -gt $GuardMaxIntervalMs) {
            & $add $i "sampling: $dt ms after the previous sample"
        }
    }
    $last = [long]$Judged[$GuardWindowSeconds - 1].unix_ms
    if ($Created -lt $last -or $Created - $last -gt $GuardMaxIntervalMs) {
        & $add $GuardWindowSeconds ('sampling: the bench created ' + ($Created - $last) + ' ms after the last window sample')
    }
    return $found
}

function Get-GuardVerdict($Records, [switch]$IgnoreTools) {
    # The verdict of one attempt from its logged records (L36 (7)). Refuses a log that is not
    # complete or not in order: waiting samples, exactly 30 window samples, the start record with
    # the creation time, the run samples (the first at or after the creation), one closing sample.
    # A log that breaks the 1 s sampling (Get-GuardSampling) is void.
    $stage = 0
    $waits = 0
    $start = $null
    $judged = New-Object Collections.Generic.List[object]
    $counts = @{ pre = 0; run = 0; close = 0 }
    foreach ($r in @($Records)) {
        if ($r.kind -eq 'start') {
            if ($stage -ne 1) { throw 'guard log: the start does not follow the window samples' }
            $start = $r
            $stage = 2
            continue
        }
        if ($r.kind -ne 'sample') { continue }
        switch ([string]$r.phase) {
            'wait' { if ($stage -ne 0) { throw 'guard log: a waiting sample after the window' }; $waits++ }
            'pre' {
                if ($stage -gt 1) { throw 'guard log: a window sample after the start' }
                if ($null -ne $r.bench_pid) { throw 'guard log: a window sample names a bench' }
                $stage = 1
            }
            'run' {
                if ($stage -lt 2 -or $stage -gt 3) { throw 'guard log: a run sample outside the run' }
                $stage = 3
            }
            'close' { if ($stage -ne 3) { throw 'guard log: a closing sample outside the run' }; $stage = 4 }
            default { throw "guard log: unknown sample phase '$($r.phase)'" }
        }
        if ($r.phase -ne 'wait') {
            if ($r.phase -ne 'pre' -and [string]$r.bench_pid -ne [string]$start.bench_pid) {
                throw 'guard log: a run sample names another bench'
            }
            $counts[[string]$r.phase]++
            $judged.Add($r)
        }
    }
    if ($counts.pre -ne $GuardWindowSeconds) { throw "guard log: $($counts.pre) window samples, $GuardWindowSeconds required" }
    if ($null -eq $start) { throw 'guard log: no start record' }
    if ($counts.run -lt 1) { throw 'guard log: no sample of the run' }
    if ($counts.close -ne 1) { throw "guard log: $($counts.close) closing samples, 1 required" }
    $created = [long]$start.created_unix_ms
    $firstRun = [long]$judged[$GuardWindowSeconds].unix_ms
    if ($firstRun -lt $created) { throw 'guard log: the first run sample precedes the creation of the bench' }
    $sampling = Get-GuardSampling $judged $created
    $void = 0
    $first = $null
    $firstFindings = @()
    $kinds = @{ tool = 0; project = 0; foreign = 0; sampling = 0 }
    $foreignMax = [decimal]0
    $gap = 0L
    for ($i = 0; $i -lt $judged.Count; $i++) {
        $s = $judged[$i]
        $findings = Get-GuardFindings $s -IgnoreTools:$IgnoreTools
        if (-not (Same-GuardList $findings $s.findings)) {
            throw "guard log: the findings of judged sample $i differ from the rule"
        }
        if ($sampling.ContainsKey($i)) { $findings = @($findings) + $sampling[$i].ToArray() }
        $foreign = (Get-GuardReported $s)['foreign']
        if ($foreign -gt $foreignMax) { $foreignMax = $foreign }
        if ($i -gt 0) { $gap = [Math]::Max($gap, [long]$s.unix_ms - [long]$judged[$i - 1].unix_ms) }
        if (@($findings).Count) {
            $void++
            if ($null -eq $first) { $first = $i; $firstFindings = @($findings) }
        }
        foreach ($kind in 'tool', 'project', 'foreign', 'sampling') {
            if (@($findings | Where-Object { $_.StartsWith("$kind") }).Count) { $kinds[$kind]++ }
        }
    }
    $verdict = [ordered]@{
        kind = 'verdict'
        rule = $GuardRuleId
        verdict = $(if ($void) { 'void' } else { 'valid' })
        samples = $judged.Count
        wait_samples = $waits
        pre_samples = $counts.pre
        run_samples = $counts.run
        close_samples = $counts.close
        void_samples = $void
        tool_samples = $kinds.tool
        project_samples = $kinds.project
        foreign_samples = $kinds.foreign
        sampling_samples = $kinds.sampling
        first_void_sample = $first
        first_void_time = $(if ($null -ne $first) { $judged[$first].time } else { $null })
        first_void_findings = [string[]]@($firstFindings)
        foreign_max_percent = $foreignMax
        created_unix_ms = $created
        first_run_unix_ms = $firstRun
    }
    $maxima = Get-GuardMaxima $judged.ToArray()
    foreach ($k in $maxima.Keys) { $verdict[$k] = $maxima[$k] }
    $verdict['max_sample_interval_ms'] = $gap
    return $verdict
}

function Get-GuardIdleSummary($Samples) {
    # The summary of an idle recording (L36 (8)): clean, over_limit (a sample above 3 % foreign) or
    # repeat (a sample with a tool or project process; such a recording is repeated).
    $all = @($Samples)
    $process = 0
    $over = 0
    $first = $null
    $foreignMax = [decimal]0
    $gap = 0L
    for ($i = 0; $i -lt $all.Count; $i++) {
        $s = $all[$i]
        $findings = Get-GuardFindings $s
        if (Test-GuardProcessFinding $findings) { $process++ }
        $foreign = (Get-GuardReported $s)['foreign']
        if ($foreign -gt $foreignMax) { $foreignMax = $foreign }
        if ($foreign -gt $GuardForeignLimitPercent) {
            $over++
            if ($null -eq $first) { $first = $i }
        }
        if ($i -gt 0) { $gap = [Math]::Max($gap, [long]$s.unix_ms - [long]$all[$i - 1].unix_ms) }
    }
    $outcome = if ($process) { 'repeat' } elseif ($over) { 'over_limit' } else { 'clean' }
    $summary = [ordered]@{
        kind = 'summary'
        rule = $GuardRuleId
        outcome = $outcome
        samples = $all.Count
        process_samples = $process
        samples_over_limit = $over
        first_over_limit_sample = $first
        first_over_limit_time = $(if ($null -ne $first) { $all[$first].time } else { $null })
        foreign_max_percent = $foreignMax
    }
    $maxima = Get-GuardMaxima $all
    foreach ($k in $maxima.Keys) { if ($k -ne 'bench_max_percent') { $summary[$k] = $maxima[$k] } }
    $summary['max_sample_interval_ms'] = $gap
    return $summary
}

# --- L33 (6), for the mapped logs of sky round 3 (L36 (9), (12)): never re-judged under L36 (7). ---

function Test-GuardL33Other($Entry) {
    # L33 (6) summed every process other than the bench and dwm.exe: class foreign, for System on
    # every engine type.
    $class = $Entry[4]
    if ($class -is [string]) { return $class -eq 'foreign' }
    $pairs = Get-GuardPairs $class
    return $pairs.Count -gt 0 -and @($pairs | Where-Object { [string]$_.Value -ne 'foreign' }).Count -eq 0
}

function Get-GuardFindingsL33($Sample) {
    # L33 (6)'s findings from the classes L33 (6) gave on the unmapped paths and the logged per-process
    # totals: tool and project processes; more than 3 % summed over every process other than the bench
    # and dwm.exe (class foreign).
    $found = New-Object Collections.Generic.List[string]
    foreach ($entry in @($Sample.processes)) {
        switch ([string]$entry[3]) {
            'tool' { $found.Add("tool $($entry[1]) (pid $([int]$entry[0]))") }
            'project' { $found.Add("project $($entry[1]) (pid $([int]$entry[0]))") }
        }
    }
    $sum = [decimal]0
    foreach ($entry in @($Sample.gpu)) { if (Test-GuardL33Other $entry) { $sum += [decimal]$entry[2] } }
    if ($sum -gt $GuardForeignLimitPercent) { $found.Add('gpu ' + (Format-GuardPercent $sum) + ' %') }
    return , $found.ToArray()
}

function Get-GuardVerdictL33($Samples) {
    # The verdict L33 (6)'s guard computed: the 30 samples before the start, then the run.
    $all = @($Samples)
    $pre = 0
    $run = 0
    foreach ($s in $all) {
        if ($s.phase -eq 'pre') {
            if ($run) { throw 'guard log: a sample before the start follows a sample of the run' }
            $pre++
        } elseif ($s.phase -eq 'run') {
            $run++
        } else {
            throw "guard log: unknown sample phase '$($s.phase)'"
        }
    }
    if ($pre -lt $GuardWindowSeconds) { throw "guard log: $pre samples before the start, $GuardWindowSeconds required" }
    if ($run -lt 1) { throw 'guard log: no sample of the run' }
    $void = 0
    $first = $null
    $counts = @{ tool = 0; project = 0; gpu = 0 }
    $gpuMax = [decimal]0
    $gap = 0L
    for ($i = 0; $i -lt $all.Count; $i++) {
        $findings = Get-GuardFindingsL33 $all[$i]
        $other = [decimal]0
        foreach ($entry in @($all[$i].gpu)) { if (Test-GuardL33Other $entry) { $other += [decimal]$entry[2] } }
        if ($other -gt $gpuMax) { $gpuMax = $other }
        if ($i -gt 0) { $gap = [Math]::Max($gap, [long]$all[$i].unix_ms - [long]$all[$i - 1].unix_ms) }
        if ($findings.Count) {
            $void++
            if ($null -eq $first) { $first = $i }
        }
        foreach ($kind in 'tool', 'project', 'gpu') {
            if (@($findings | Where-Object { $_.StartsWith("$kind ") }).Count) { $counts[$kind]++ }
        }
    }
    return [ordered]@{
        kind = 'verdict'
        verdict = $(if ($void) { 'void' } else { 'valid' })
        samples = $all.Count
        pre_samples = $pre
        run_samples = $run
        void_samples = $void
        tool_samples = $counts.tool
        project_samples = $counts.project
        gpu_samples = $counts.gpu
        first_void_sample = $first
        first_void_time = $(if ($null -ne $first) { $all[$first].time } else { $null })
        first_void_findings = $(if ($null -ne $first) { Get-GuardFindingsL33 $all[$first] } else { , @() })
        gpu_other_max_percent = $gpuMax
        max_sample_interval_ms = $gap
    }
}

# --- The log format: one JSON line per record. ---

function Format-GuardNumber($Value) {
    return $Value.ToString([Globalization.CultureInfo]::InvariantCulture)
}

function Format-GuardString([string]$Text) {
    $b = New-Object Text.StringBuilder ($Text.Length + 2)
    [void]$b.Append([char]34)
    foreach ($c in $Text.ToCharArray()) {
        $code = [int]$c
        if ($code -eq 34) { [void]$b.Append('\"') }
        elseif ($code -eq 92) { [void]$b.Append('\\') }
        elseif ($code -lt 32) { [void]$b.Append('\u' + $code.ToString('x4')) }
        else { [void]$b.Append($c) }
    }
    [void]$b.Append([char]34)
    return $b.ToString()
}

function ConvertTo-GuardJson($Value) {
    # One line of JSON, culture-invariant (ConvertTo-Json of 5.1 truncates depth and unrolls arrays).
    if ($null -eq $Value) { return 'null' }
    if ($Value -is [bool]) { if ($Value) { return 'true' } else { return 'false' } }
    if ($Value -is [string]) { return Format-GuardString $Value }
    if ($Value -is [int] -or $Value -is [long] -or $Value -is [decimal]) { return Format-GuardNumber $Value }
    if ($Value -is [double]) { return $Value.ToString('R', [Globalization.CultureInfo]::InvariantCulture) }
    if ($Value -is [Collections.IDictionary]) {
        $parts = foreach ($key in $Value.Keys) { (Format-GuardString ([string]$key)) + ':' + (ConvertTo-GuardJson $Value[$key]) }
        return '{' + ($parts -join ',') + '}'
    }
    if ($Value -is [Management.Automation.PSCustomObject]) {
        # A record read back with ConvertFrom-Json.
        $parts = foreach ($p in $Value.PSObject.Properties) { (Format-GuardString $p.Name) + ':' + (ConvertTo-GuardJson $p.Value) }
        return '{' + ($parts -join ',') + '}'
    }
    if ($Value -is [Collections.IEnumerable]) {
        $parts = foreach ($item in $Value) { ConvertTo-GuardJson $item }
        return '[' + ($parts -join ',') + ']'
    }
    throw "guard log: unsupported value of type $($Value.GetType().FullName)"
}

function New-GuardWriter([string]$Path) {
    # Never replaces a file; every line reaches the disk when it is written.
    $stream = [IO.File]::Open($Path, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::Read)
    $writer = New-Object IO.StreamWriter($stream, (New-Object Text.UTF8Encoding($false)))
    $writer.NewLine = "`n"
    $writer.AutoFlush = $true
    return $writer
}

function Read-GuardLog([string]$Path) {
    $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
    $reader = New-Object IO.StreamReader($stream, (New-Object Text.UTF8Encoding($false)))
    try {
        $records = New-Object Collections.Generic.List[object]
        while ($null -ne ($line = $reader.ReadLine())) {
            if ($line) { $records.Add(($line | ConvertFrom-Json)) }
        }
        return , $records.ToArray()
    } finally { $reader.Dispose() }
}

function Get-GuardHeader {
    # The patterns and parameters every log header records (L36 (12)).
    return [ordered]@{
        rule = $GuardRuleId
        rule_text = $GuardRule
        sample_s = $GuardSampleSeconds
        window_s = $GuardWindowSeconds
        foreign_limit_percent = $GuardForeignLimitPercent
        tools = $GuardTools
        project_path = $GuardProjectPath
        project_names = $GuardProjectName
        artifact_names = $GuardArtifactName
        kept_names = $GuardKeptNames
        other_names = $GuardTagRule
        paths = $GuardPathRule
    }
}

function Get-GuardGitState([string]$Engine) {
    # The commit hash (never the branch name) and whether tracked files differ from it.
    $ErrorActionPreference = 'Continue'
    $head = & git -C $Engine rev-parse HEAD 2>$null
    if ($LASTEXITCODE) { return @{ head = $null; dirty = $null } }
    $changes = @(& git -C $Engine status --porcelain --untracked-files=no 2>$null)
    return @{ head = [string]$head; dirty = ($changes.Count -gt 0) }
}

# --- Sampling. ---

function New-GuardSampler([byte[]]$Key) {
    if (-not ('CpGuardNative' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class CpGuardNative {
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
    [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool QueryFullProcessImageNameW(IntPtr process, uint flags, StringBuilder name, ref uint size);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);
    // The image path of a process, or null where PROCESS_QUERY_LIMITED_INFORMATION is denied.
    public static string ImagePath(int pid) {
        IntPtr handle = OpenProcess(0x1000, false, pid);
        if (handle == IntPtr.Zero) return null;
        try {
            var name = new StringBuilder(32768);
            uint size = (uint)name.Capacity;
            return QueryFullProcessImageNameW(handle, 0, name, ref size) ? name.ToString(0, (int)size) : null;
        } finally { CloseHandle(handle); }
    }
}
'@
    }
    $memory = $null
    if ([Diagnostics.PerformanceCounterCategory]::Exists('GPU Process Memory')) {
        $memory = New-Object Diagnostics.PerformanceCounterCategory('GPU Process Memory')
    }
    $sampler = [pscustomobject]@{
        Category = New-Object Diagnostics.PerformanceCounterCategory('GPU Engine')
        Memory = $memory
        Raw = $null
        Stamp = 0L
        LastMemory = $null
        Key = $Key
        Tags = @{}
        Checkouts = @{}
    }
    # The counters are rates: the first sample is taken against this baseline.
    [void](Read-GuardGpu $sampler)
    $sampler.LastMemory = Read-GuardMemory $sampler
    return $sampler
}

function Read-GuardGpu($Sampler) {
    # Per-PID and per-engine-type utilisation in percent since the previous read. The counter is a
    # 100 ns timer: running time over elapsed time. An instance that appeared since the previous
    # read accumulated all of its running time inside this interval.
    $data = $Sampler.Category.ReadCategory()['utilization percentage']
    if ($null -eq $data -or $data.Count -eq 0) { throw 'guard: the GPU Engine counters returned no instance' }
    $raw = @{}
    $stamp = 0L
    foreach ($item in $data.Values) {
        $raw[$item.InstanceName] = $item.Sample.RawValue
        $stamp = $item.Sample.TimeStamp100nSec
    }
    $byPid = @{}
    $span = $stamp - $Sampler.Stamp
    if ($null -ne $Sampler.Raw -and $span -gt 0) {
        foreach ($name in $raw.Keys) {
            $delta = $raw[$name]
            if ($Sampler.Raw.ContainsKey($name) -and $delta -ge $Sampler.Raw[$name]) { $delta -= $Sampler.Raw[$name] }
            if ($delta -le 0) { continue }
            if ($name -notmatch '^pid_(\d+)_.*_engtype_(.*)$') { continue }
            $types = $byPid[[int]$Matches[1]]
            if ($null -eq $types) { $types = @{}; $byPid[[int]$Matches[1]] = $types }
            $types[$Matches[2]] = $types[$Matches[2]] + 100.0 * $delta / $span
        }
    }
    $Sampler.Raw = $raw
    $Sampler.Stamp = $stamp
    return $byPid
}

function Read-GuardMemory($Sampler) {
    # Dedicated and shared GPU memory in bytes per PID (the GPU Process Memory counters), or null.
    if (-not $Sampler.Memory) { return $null }
    $data = $Sampler.Memory.ReadCategory()
    $byPid = @{}
    $column = 0
    foreach ($counter in 'dedicated usage', 'shared usage') {
        $values = $data[$counter]
        if ($null -ne $values) {
            foreach ($item in $values.Values) {
                if ($item.InstanceName -notmatch '^pid_(\d+)_') { continue }
                $id = [int]$Matches[1]
                $row = $byPid[$id]
                if ($null -eq $row) { $row = New-Object long[] 2; $byPid[$id] = $row }
                $row[$column] += [long]$item.RawValue
            }
        }
        $column++
    }
    return $byPid
}

function Get-GuardProcessClass([int]$Id, [string]$Name, [string]$Path, $BenchPid, [string]$Own = '') {
    # The class of a running process, decided on its unmapped name and path: bench (the bench, and
    # in gpu-window.ps1 the step's own processes), tool (the five tools), project (another process
    # of this project), or $null for a process the rule does not name.
    if ($null -ne $BenchPid -and $Id -eq [int]$BenchPid) { return 'bench' }
    if ($GuardTools -contains $Name) { return 'tool' }
    if ($Own -and $Path -and $Path -match $Own) { return 'bench' }
    if (($Name -match $GuardProjectName) -or
        $(if ($Path) { $Path -match $GuardProjectPath } else { $Name -match $GuardArtifactName })) { return 'project' }
    return $null
}

function New-GuardSample($Sampler, [DateTimeOffset]$Time, [string]$Phase, $BenchPid, $Running, $Usage,
                         [bool]$SystemCopyIsBench = $false, [string]$Own = '', [string]$BenchName = '',
                         $Memory = $null, [switch]$IgnoreTools) {
    # One sample record from what was read: $Running holds [pid, name, unmapped path] of every running
    # process, $Usage the utilisation per PID and engine type in percent. The processes the rule
    # names (the bench, the tools, this project's processes) are listed as [pid, name, path, class];
    # every process with GPU-engine time as [pid, name, total, {engine type: percent}, class], each
    # engine type rounded to 1e-4 % and the total their decimal sum, System's class per engine type.
    # Names and paths are mapped (L36 (12)); the classes are decided on the unmapped ones. The
    # findings are decided on the logged form, exactly as Get-GuardVerdict reads it later.
    $names = @{}
    $listed = @{}
    $rows = New-Object Collections.Generic.List[object]
    # Never @() on a generic list: Windows PowerShell 5.1 throws on it.
    foreach ($process in $Running) {
        $id = [int]$process[0]
        $name = [string]$process[1]
        $path = [string]$process[2]
        $names[$id] = $name
        $class = Get-GuardProcessClass $id $name $path $BenchPid $Own
        if ($class) {
            $listed[$id] = $class
            $logged = if ($class -eq 'tool') { $null } else { ConvertTo-GuardPath $path $Sampler.Checkouts }
            $rows.Add(@($id, $name, $logged, $class))
        }
    }
    $rows.Sort([Comparison[object]] { param($a, $b) ([int]$a[0]).CompareTo([int]$b[0]) })
    if ($null -ne $BenchPid -and -not $names.ContainsKey([int]$BenchPid) -and $BenchName) {
        # The bench has exited (closing sample): its GPU time keeps its name and class.
        $names[[int]$BenchPid] = $BenchName
        $listed[[int]$BenchPid] = 'bench'
    }
    $gpu = New-Object Collections.Generic.List[object]
    $systemCopy = [decimal]0
    foreach ($id in @($Usage.Keys | Sort-Object)) {
        $split = [ordered]@{}
        $total = [decimal]0
        foreach ($type in @($Usage[$id].Keys | Sort-Object)) {
            $part = [Math]::Round([decimal]$Usage[$id][$type], 4)
            if ($part -gt 0) { $split[$type] = $part; $total += $part }
        }
        if ($total -le 0) { continue }
        if ($id -eq 4 -and $split.Contains('Copy')) { $systemCopy = $split['Copy'] }
        $class = Get-GuardGpuClass $id $listed[$id] $BenchPid $names[$id] $SystemCopyIsBench @($split.Keys)
        $gpu.Add(@([int]$id, (Get-GuardLogName $Sampler $id $names[$id] $listed[$id]), $total, $split, $class))
    }
    $record = [ordered]@{
        kind = 'sample'
        phase = $Phase
        time = $Time.ToString('yyyy-MM-ddTHH:mm:ss.fffzzz', [Globalization.CultureInfo]::InvariantCulture)
        unix_ms = $Time.ToUnixTimeMilliseconds()
        bench_pid = $BenchPid
        processes = $rows.ToArray()
        gpu = $gpu.ToArray()
    }
    if ($systemCopy -gt $GuardSystemReportPercent -and $null -ne $Memory) {
        # L36 (7): each process's dedicated and shared GPU memory in bytes and their change over the
        # interval (null for a process without memory in the previous sample).
        $rowsMemory = New-Object Collections.Generic.List[object]
        foreach ($id in @($Memory.Keys | Sort-Object)) {
            $bytes = $Memory[$id]
            if ($bytes[0] -eq 0 -and $bytes[1] -eq 0) { continue }
            $before = if ($null -ne $Sampler.LastMemory) { $Sampler.LastMemory[$id] } else { $null }
            $rowsMemory.Add(@([int]$id, (Get-GuardLogName $Sampler $id $names[$id] $listed[$id]), $bytes[0], $bytes[1],
                $(if ($null -ne $before) { $bytes[0] - $before[0] } else { $null }),
                $(if ($null -ne $before) { $bytes[1] - $before[1] } else { $null })))
        }
        $record['memory'] = $rowsMemory.ToArray()
    }
    $logged = (ConvertTo-GuardJson $record) | ConvertFrom-Json
    $record['reported'] = Get-GuardReported $logged
    $record['findings'] = Get-GuardFindings $logged -IgnoreTools:$IgnoreTools
    return $record
}

function Read-GuardSample($Sampler, $BenchPid, [string]$Phase, [bool]$SystemCopyIsBench = $false,
                          [string]$Own = '', [string]$BenchName = '', [switch]$IgnoreTools) {
    # One sample of the machine now (New-GuardSample).
    $now = [DateTimeOffset]::Now
    $usage = Read-GuardGpu $Sampler
    $memory = Read-GuardMemory $Sampler
    $running = New-Object Collections.Generic.List[object]
    foreach ($process in [Diagnostics.Process]::GetProcesses()) {
        $id = $process.Id
        $running.Add(@($id, $process.ProcessName, [CpGuardNative]::ImagePath($id)))
        $process.Dispose()
    }
    $record = New-GuardSample $Sampler $now $Phase $BenchPid $running $usage $SystemCopyIsBench $Own $BenchName $memory -IgnoreTools:$IgnoreTools
    $Sampler.LastMemory = $memory
    return $record
}

function New-GuardSchedule {
    return [pscustomobject]@{ Clock = [Diagnostics.Stopwatch]::StartNew(); Next = [double]$GuardSampleSeconds }
}

function Wait-GuardSlot($Schedule, $Process) {
    # Waits for the next one-second slot. True when $Process exits first. A late slot is taken at
    # once; slots missed entirely are not made up (the log shows the interval).
    $delay = [int][Math]::Ceiling(($Schedule.Next - $Schedule.Clock.Elapsed.TotalSeconds) * 1000)
    if ($Process) {
        if ($Process.WaitForExit([Math]::Max($delay, 0))) { return $true }
    } elseif ($delay -gt 0) {
        Start-Sleep -Milliseconds $delay
    }
    $elapsed = $Schedule.Clock.Elapsed.TotalSeconds
    $Schedule.Next += $GuardSampleSeconds
    if ($Schedule.Next -le $elapsed) {
        $Schedule.Next = ([Math]::Floor($elapsed / $GuardSampleSeconds) + 1) * $GuardSampleSeconds
    }
    return $false
}

function Wait-GuardWindow($Sampler, $Schedule, $Writer = $null, [string]$Own = '', [switch]$IgnoreTools,
                          [double]$MaxWaitSeconds = 0) {
    # Samples until the last 30 are clean; they become the window samples (phase pre). With a
    # writer, every other sample is logged in order as a waiting sample (phase wait, not judged).
    $window = New-Object Collections.Generic.List[object]
    $dirty = 0
    $waits = 0
    $last = $null
    $began = $Schedule.Clock.Elapsed.TotalSeconds
    $told = $null
    while ($window.Count -lt $GuardWindowSeconds) {
        $now = $Schedule.Clock.Elapsed.TotalSeconds
        if ($MaxWaitSeconds -gt 0 -and $now - $began -gt $MaxWaitSeconds) {
            return [pscustomobject]@{ GaveUp = $true; Samples = @(); WaitedSeconds = [Math]::Round($now - $began, 1)
                DirtySamples = $dirty; WaitSamples = $waits; LastDirty = $last }
        }
        [void](Wait-GuardSlot $Schedule $null)
        $sample = Read-GuardSample $Sampler $null 'pre' $false $Own -IgnoreTools:$IgnoreTools
        if ($sample.findings.Count) {
            if ($Writer) {
                foreach ($s in $window) { $s['phase'] = 'wait'; $Writer.WriteLine((ConvertTo-GuardJson $s)); $waits++ }
                $sample['phase'] = 'wait'
                $Writer.WriteLine((ConvertTo-GuardJson $sample))
                $waits++
            }
            $window.Clear()
            $dirty++
            $last = $sample
            $now = $Schedule.Clock.Elapsed.TotalSeconds
            if ($null -eq $told -or $now - $told -ge 60) {
                [Console]::Error.WriteLine('guard: waiting for ' + $GuardWindowSeconds + ' clean seconds: ' + ($sample.findings -join '; '))
                $told = $now
            }
        } else {
            $window.Add($sample)
        }
    }
    return [pscustomobject]@{
        GaveUp = $false
        Samples = $window.ToArray()
        WaitedSeconds = [Math]::Round($Schedule.Clock.Elapsed.TotalSeconds - $began, 1)
        DirtySamples = $dirty
        WaitSamples = $waits
        LastDirty = $last
    }
}

function Wait-GuardCreation([long]$CreatedUnixMs) {
    # The first run sample is taken at once after the creation; this keeps its logged time at or
    # after the logged creation time on clocks of different resolution.
    while ([DateTimeOffset]::Now.ToUnixTimeMilliseconds() -lt $CreatedUnixMs) { Start-Sleep -Milliseconds 1 }
}

function Get-GuardCreation($Process) {
    # The creation time of a process in unix ms (the kernel's start time).
    return [DateTimeOffset]::new($Process.StartTime).ToUnixTimeMilliseconds()
}

function Hide-GuardWindows {
    # L36 (8): every window is minimised before the lock is taken.
    (New-Object -ComObject Shell.Application).MinimizeAll()
}

# --- The machine-wide GPU lock (L36 (8)). ---

function Read-GpuLockNote([string]$Path) {
    try {
        $stream = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read,
            [IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete)
        $reader = New-Object IO.StreamReader($stream)
        try { return $reader.ReadToEnd() } finally { $reader.Dispose() }
    } catch { return '(no owner note)' }
}

function Enter-GpuLock([string]$Step, [string]$Checkout, [string]$Folder = '', [scriptblock]$Say = $null) {
    # Opens %LOCALAPPDATA%\cubeplanet\gpu.lock without sharing and returns the held lock; the system
    # frees it when this process dies. Beside it, gpu-owner.json names the holder (checkout folder,
    # step, start); while waiting, the note is logged once a minute. A step started by a holder
    # (CP_GPU_LOCK set to the holder's note) runs without taking the lock again. The holder sets
    # CP_GPU_LOCK to its note for every GPU step it starts.
    if (-not $Say) { $Say = { param($Text) [Console]::Error.WriteLine($Text) } }
    if ($env:CP_GPU_LOCK) {
        return [pscustomobject]@{ Held = $false; Note = $env:CP_GPU_LOCK; Stream = $null; WaitedSeconds = 0.0
            TakenUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds() }
    }
    $state = Get-GuardStateFolder $Folder
    $lockPath = Join-Path $state 'gpu.lock'
    $notePath = Join-Path $state 'gpu-owner.json'
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $told = -60
    $stream = $null
    while (-not $stream) {
        try {
            $stream = [IO.File]::Open($lockPath, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
        } catch [IO.IOException] {
            if (($_.Exception.HResult -band 0xffff) -notin 32, 33) { throw }
            $seconds = [int]$clock.Elapsed.TotalSeconds
            if ($seconds - $told -ge 60) {
                & $Say "gpu-lock: waiting $seconds s for $lockPath, held by $(Read-GpuLockNote $notePath)"
                $told = $seconds
            }
            Start-Sleep -Milliseconds 500
        }
    }
    $note = ConvertTo-GuardJson ([ordered]@{
            checkout = $Checkout; step = $Step; start = (Get-Date).ToString('o'); pid = $PID })
    for ($try = 0; ; $try++) {
        try { [IO.File]::WriteAllText($notePath, $note, (New-Object Text.UTF8Encoding($false))); break }
        catch [IO.IOException] { if ($try -ge 20) { throw }; Start-Sleep -Milliseconds 50 }
    }
    return [pscustomobject]@{ Held = $true; Note = $notePath; Stream = $stream
        WaitedSeconds = [Math]::Round($clock.Elapsed.TotalSeconds, 1)
        TakenUnixMs = [DateTimeOffset]::Now.ToUnixTimeMilliseconds() }
}

function Exit-GpuLock($Lock) {
    # Removes the owner note, then frees the lock (in this order, so a new holder's note stays).
    if ($null -eq $Lock -or -not $Lock.Held) { return }
    try { [IO.File]::Delete($Lock.Note) } catch { }
    $Lock.Stream.Dispose()
}

# --- The count of void attempts and the stop file (L36 (8)). ---

function Get-GuardStop([string]$Folder) {
    $path = Join-Path $Folder 'gpu-stop.json'
    if ([IO.File]::Exists($path)) { return $path }
    return $null
}

function Assert-GuardNoStop([string]$Folder) {
    $path = Get-GuardStop $Folder
    if ($path) { throw "guard: $path exists; no attempt starts on this machine until the lead removes it (L36 (8))" }
}

function Read-GuardCount([string]$Folder) {
    # The machine's count of void attempts in a row under the current rule version.
    $path = Join-Path $Folder 'gpu-void-count.json'
    if ([IO.File]::Exists($path)) {
        $c = [IO.File]::ReadAllText($path) | ConvertFrom-Json
        if ($c.rule -eq $GuardRuleId) {
            return [pscustomobject]@{ rule = $GuardRuleId; count = [int]$c.count; logs = @($c.logs | Where-Object { $_ }) }
        }
    }
    return [pscustomobject]@{ rule = $GuardRuleId; count = 0; logs = @() }
}

function Write-GuardStop([string]$Folder, [string]$Reason, [string[]]$Logs) {
    $path = Join-Path $Folder 'gpu-stop.json'
    $text = ConvertTo-GuardJson ([ordered]@{
            rule = $GuardRuleId; reason = $Reason; logs = @($Logs); written = (Get-Date).ToString('o') })
    [IO.File]::WriteAllText($path, $text + "`n", (New-Object Text.UTF8Encoding($false)))
    return $path
}

function Update-GuardCount([string]$Folder, $Verdict, [string]$Outcome, [string]$Log) {
    # After an attempt's verdict (L36 (8)): a published valid attempt resets the count; a void one
    # with only GPU findings in its first void sample counts; one void by the process clause (or by
    # broken sampling) is skipped and repeated after a new clean window; failed or aborted attempts
    # never come here.
    # At three the stop file names the three logs and the count starts again from zero.
    $c = Read-GuardCount $Folder
    $count = $c.count
    $logs = @($c.logs)
    $change = 'unchanged'
    if ($Outcome -eq 'published') {
        $count = 0
        $logs = @()
        $change = 'reset'
    } elseif ($Outcome -eq 'void') {
        $first = @($Verdict.first_void_findings)
        if ($first.Count -and @($first | Where-Object { -not ([string]$_).StartsWith('foreign gpu ') }).Count -eq 0) {
            $count++
            $logs += $Log
            $change = 'counted'
        } else {
            # The process clause, or a log that breaks the 1 s sampling: repeated, not counted.
            $change = 'skipped'
        }
    }
    $reached = $count
    $stop = $null
    if ($count -ge 3) {
        $stop = Write-GuardStop $Folder ('three locked attempts in a row void with only GPU findings in their first ' +
            'void sample; the lead fixes a new threshold from these logs (L33 (6), L36 (8))') $logs
        $count = 0
        $logs = @()
    }
    $text = ConvertTo-GuardJson ([ordered]@{
            rule = $GuardRuleId; count = $count; logs = @($logs); updated = (Get-Date).ToString('o') })
    [IO.File]::WriteAllText((Join-Path $Folder 'gpu-void-count.json'), $text + "`n", (New-Object Text.UTF8Encoding($false)))
    return [pscustomobject]@{ count = $reached; change = $change; stop = $stop }
}
