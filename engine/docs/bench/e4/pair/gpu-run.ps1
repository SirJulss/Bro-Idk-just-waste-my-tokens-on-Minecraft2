# Run from engine/. Output is published only on successful, uninterrupted completion.
param([Parameter(Mandatory=$true)][string]$Executable,
      [Parameter(Mandatory=$true)][string[]]$DriverArgs,
      [Parameter(Mandatory=$true)][string]$OutputFile,
      [switch]$StdoutReport, [switch]$SkyPair, [string]$ClockOutput)
$ErrorActionPreference='Stop'
$exe=(Resolve-Path -LiteralPath $Executable).Path
$outputPath=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputFile)
$folder=[IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($outputPath)).FullName
if ([IO.File]::Exists($outputPath)) { throw "Output already exists: $outputPath" }
$clockPath=if ($ClockOutput) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ClockOutput) }
if ($clockPath -and [IO.File]::Exists($clockPath)) { throw "Clock trace already exists: $clockPath" }

function ForeignGpu([int]$own) {
    $rows=@(& nvidia-smi --query-compute-apps=pid,process_name --format=csv,noheader)
    if ($LASTEXITCODE) { throw 'nvidia-smi process query failed' }
    foreach ($row in $rows) {
        $fields=$row -split ',\s*',2
        if ($fields.Count -ne 2 -or [int]$fields[0] -eq $own) { continue }
        # WDDM may redact the executable path. The local process name still identifies tests.
        $path=$fields[1]
        $name=[IO.Path]::GetFileNameWithoutExtension($path)
        if ($name -eq '[Insufficient Permissions]') {
            $proc=Get-Process -Id ([int]$fields[0]) -ErrorAction SilentlyContinue
            if ($proc) { $name=$proc.ProcessName; $path=$proc.Path }
        }
        if ($path -match '[\\/]cubeplanet[^\\/]*[\\/].*[\\/]target[\\/]') { return $true }
        if ($name -match '^(cpe($|[-_])|compare($|[-_])|sky-pairs|universe($|[-_])|cp_(app|render)($|[-_])|voxel($|[-_])|calibration($|[-_]))') { return $true }
    }
    return $false
}

$permit=Join-Path $folder (([guid]::NewGuid().ToString('N'))+'.permit')
$oldPermit=$env:CP_SKY_PAIR_PERMIT
# Concurrent commands from this checkout queue before looking for a free GPU.
$target=(Resolve-Path "$PSScriptRoot/../../../../target").Path
$lockPath=Join-Path $target 'sky-measurement.lock'
$lock=$null
while (-not $lock) {
    try { $lock=[IO.File]::Open($lockPath,'OpenOrCreate','ReadWrite','None') }
    catch [IO.IOException] {
        if (($_.Exception.HResult -band 0xffff) -notin 32,33) { throw }
        Start-Sleep -Seconds 1
    }
}
try {
    while ($true) {
        while (ForeignGpu 0) { Start-Sleep -Seconds 2 }
        $tmp=Join-Path $folder (([guid]::NewGuid().ToString('N'))+'.part')
        $argsForRun=@($DriverArgs)
        if (-not $StdoutReport) { $argsForRun+=@($tmp) }
        if ($SkyPair) {
            $env:CP_SKY_PAIR_PERMIT=$permit
            [IO.File]::WriteAllText($permit,'')
        }
        # The driver accepts route names, flags and a generated file path.
        $quoted=foreach ($a in $argsForRun) {
            if ($a.Contains('"') -or $a.EndsWith('\')) { throw "Unsupported driver argument: $a" }
            '"'+$a+'"'
        }
        $info=New-Object Diagnostics.ProcessStartInfo
        $info.FileName=$exe
        $info.Arguments=$quoted -join ' '
        $info.WorkingDirectory=(Get-Location).Path
        $info.UseShellExecute=$false
        $info.CreateNoWindow=$true
        $info.RedirectStandardOutput=$true
        $info.RedirectStandardError=$true
        $p=$null
        $observer=$null
        $clockTmp="$tmp-clocks"
        try {
            if ($clockPath) {
                $info.EnvironmentVariables['CP_SKY_PAIR_WALL_CLOCK']='1'
                $smiArgs=@('-i','0','--query-gpu=timestamp,pstate,clocks.current.graphics,clocks.current.memory,utilization.gpu',
                    '--format=csv,nounits','-lms','100','-f',('"'+$clockTmp+'"'))
                $observer=Start-Process -FilePath 'nvidia-smi' -ArgumentList $smiArgs -WindowStyle Hidden -PassThru
            }
            $p=[Diagnostics.Process]::Start($info)
            $stdout=$p.StandardOutput.ReadToEndAsync()
            $stderr=$p.StandardError.ReadToEndAsync()
            $retry=$false
            while (-not $p.WaitForExit(1500)) {
                if (ForeignGpu $p.Id) {
                    if ($SkyPair -and -not [IO.File]::Exists($tmp)) {
                        [IO.File]::Delete($permit)
                        # The timed loop creates its file just after checking the permit.
                        if (-not [IO.File]::Exists($tmp)) { continue }
                    }
                    $retry=$true
                    break
                }
                if ($SkyPair -and -not [IO.File]::Exists($permit)) { [IO.File]::WriteAllText($permit,'') }
            }
            if ($retry) { [Console]::Error.WriteLine('Foreign GPU run detected; discarding this attempt.'); continue }
            if ($p.ExitCode -ne 0) { throw "GPU driver exit $($p.ExitCode): $($stderr.Result)" }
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
            break
        } finally {
            foreach ($child in $p,$observer) {
                if (-not $child) { continue }
                if (-not $child.HasExited) { $child.Kill(); $child.WaitForExit() }
                $child.Dispose()
            }
            [IO.File]::Delete($tmp)
            [IO.File]::Delete($clockTmp)
        }
    }
} finally {
    [IO.File]::Delete($permit)
    [Environment]::SetEnvironmentVariable('CP_SKY_PAIR_PERMIT',$oldPermit)
    $lock.Dispose()
}
