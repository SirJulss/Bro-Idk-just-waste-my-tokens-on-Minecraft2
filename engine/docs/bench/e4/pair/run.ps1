# From engine/: powershell -NoProfile -ExecutionPolicy Bypass -File docs/bench/e4/pair/run.ps1 -Route flight
# Builds take no lock. The pair runs are GPU steps: -SkyPasses runs through gpu-run.ps1 (guard and
# lock), the other drivers run under the machine-wide GPU lock of UNIVERSUM.md L36 (8) (guard.ps1).
param([Parameter(Mandatory=$true)][string]$Route,
      [string]$Reference='target/u11-baseline', [switch]$Universe,
      [ValidateSet('vulkan','dx12')][string]$Backend='vulkan', [switch]$BuildOnly,
      [switch]$SkyPasses, [string]$BuildDirectory, [switch]$ClockTrace)
$ErrorActionPreference='Continue'
. "$PSScriptRoot/guard.ps1"
$engine=(Resolve-Path "$PSScriptRoot/../../../..").Path
$saved=@{}
foreach ($key in 'CP_CACHE_DIR','CP_BACKEND','CARGO_NET_OFFLINE','RUSTC_WRAPPER','TEMP','TMP','CP_GPU_LOCK') {
    $saved[$key]=[Environment]::GetEnvironmentVariable($key)
}
Push-Location $engine
try {
    $base=(Resolve-Path $Reference -ErrorAction Stop).Path
    # The evaluator reads exactly one paired.json per route. Never replace that
    # evidence silently: move the old set aside before measuring a new one.
    $published=Join-Path $base "a-gates/paired/$Route/paired.json"
    if (-not $Universe -and -not $SkyPasses -and -not $BuildOnly -and [IO.File]::Exists($published)) {
        [Console]::Error.WriteLine("run.ps1: $published exists; move it aside first. It is not overwritten.")
        exit 1
    }
    $buildDir=if ($BuildDirectory) { $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BuildDirectory) } else { Join-Path $base 'pair-build' }
    $pair=[IO.Directory]::CreateDirectory($buildDir).FullName
    if (-not $SkyPasses -or -not $env:CP_CACHE_DIR) { $env:CP_CACHE_DIR=Join-Path $engine 'target/paired-cache' }
    $env:TEMP=[IO.Directory]::CreateDirectory((Join-Path $pair 'temp')).FullName
    $env:TMP=$env:TEMP
    $env:CP_BACKEND=$Backend
    $env:CARGO_NET_OFFLINE='true'
    # Cargo can reuse workspace-relative fingerprints across source archives.
    # Keep reference objects, wrappers and drivers private to their archive,
    # even when -BuildDirectory shares the unchanged current-side dependencies.
    $referencePair=if ($SkyPasses) {
        [IO.Directory]::CreateDirectory((Join-Path $base 'sky-pair-build')).FullName
    } else { $pair }
    $oldTarget=Join-Path $referencePair 'reference'
    $newTarget=Join-Path $pair 'current'
    $wrapper=Join-Path $referencePair 'reference-rustc.exe'
    & rustc --edition=2024 "$PSScriptRoot/reference_rustc.rs" -o $wrapper
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $env:RUSTC_WRAPPER=$wrapper
    & cargo build --offline --release -p cp-app --lib --manifest-path "$base/engine/Cargo.toml" --target-dir $oldTarget
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    [Environment]::SetEnvironmentVariable('RUSTC_WRAPPER',$saved['RUSTC_WRAPPER'])
    $build=@(& cargo build --offline --release -p cp-app --lib --target-dir $newTarget --message-format=json-render-diagnostics)
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    $flags=@('--edition=2024','-C','opt-level=3','-C','lto=thin',
             '-L',"dependency=$newTarget/release/deps",'-L',"dependency=$oldTarget/release/deps")
    # Pass along the native linker paths emitted for this target (windows-targets).
    $paths=@($build | ForEach-Object { ConvertFrom-Json -InputObject $_ } |
        Where-Object reason -eq 'build-script-executed' | ForEach-Object linked_paths | Sort-Object -Unique)
    foreach ($path in $paths) { if ($path) { $flags+=@('-L',$path) } }
    if ($SkyPasses) {
        foreach ($variant in 'reference','current') {
            $release=if ($variant -eq 'reference') { Join-Path $oldTarget 'release' } else { Join-Path $newTarget 'release' }
            $flags+=@('--extern',"$variant=$release/libcp_app.rlib")
            foreach ($crate in 'core','render','stream','universe') {
                $libs=@(Get-ChildItem "$release/deps/libcp_${crate}-*.rlib")
                if ($libs.Count -ne 1) { throw "Ambiguous or missing cp_$crate in $release" }
                $flags+=@('--extern',"${variant}_${crate}=$($libs[0].FullName)")
            }
        }
        $driverName=if ($ClockTrace) { 'sky-pairs-clock.exe' } else { 'sky-pairs.exe' }
        $driver=Join-Path $referencePair $driverName
        & rustc @flags "$PSScriptRoot/sky.rs" -o $driver
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
        if ($BuildOnly) { Write-Output $driver; exit 0 }
        $out=[IO.Directory]::CreateDirectory((Join-Path $base 'paired-sky')).FullName
        # The L36 (7) guard of gpu-run.ps1 voids and repeats a disturbed pair as a whole, under the lock.
        if ($ClockTrace) {
            $prefix=Join-Path $out "$Backend-$Route-clock"
            & "$PSScriptRoot/gpu-run.ps1" -Executable $driver -DriverArgs @($Route) -OutputFile "$prefix.csv" -ClockOutput "$prefix-gpu.csv"
        } else {
            & "$PSScriptRoot/gpu-run.ps1" -Executable $driver -DriverArgs @($Route) -OutputFile (Join-Path $out "$Backend-$Route.csv")
        }
        exit 0
    }
    $driver=Join-Path $pair 'compare.exe'
    & rustc @flags --extern "reference=$oldTarget/release/libcp_app.rlib" --extern "current=$newTarget/release/libcp_app.rlib" "$PSScriptRoot/main.rs" -o $driver
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    if ($BuildOnly) { Write-Output $driver; exit 0 }
    # The pair driver is a GPU step: it runs under the machine-wide lock, and a step it starts
    # finds CP_GPU_LOCK set (L36 (8)).
    $lock=Enter-GpuLock -Step "run.ps1 -Route $Route" -Checkout $engine
    $env:CP_GPU_LOCK=$lock.Note
    try {
        if ($Universe) {
            & $driver (Join-Path $base "paired/$Route") universe bench --route $Route
            exit $LASTEXITCODE
        }
        $ErrorActionPreference='Stop'
        $out=[IO.Directory]::CreateDirectory((Join-Path $base "a-gates/paired/$Route")).FullName
        $session=Join-Path $out ([Guid]::NewGuid().ToString('N'))
        $before=[IO.File]::ReadAllText((Join-Path $base 'a-gates/acceptance.json'))
        $after=[IO.File]::ReadAllText((Join-Path $engine 'docs/bench/e4/e3-acceptance.json'))
        $ErrorActionPreference='Continue'
        if ($Route -eq 'flight-hiz') {
            & $driver $session bench --scene cube --route flight --hiz on
        } else {
            & $driver $session bench --scene cube --route $Route
        }
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    } finally {
        Exit-GpuLock $lock
    }
    $ErrorActionPreference='Stop'
    # Publish one complete set tied to its source runs. A partial repeat
    # must never mix timing observations from two sessions.
    $sections=@(('"baseline_acceptance":'+$before), ('"head_acceptance":'+$after))
    foreach ($name in 'old-1','new-1','new-2','old-2') {
        $sections+=('"'+$name+'":'+[IO.File]::ReadAllText((Join-Path $session "$name.json")))
    }
    $tmp=Join-Path $session 'paired.tmp'
    $dst=Join-Path $out 'paired.json'
    [IO.File]::WriteAllText($tmp,'{'+($sections -join ',')+'}',[Text.UTF8Encoding]::new($false))
    # Move fails if another run published a set meanwhile; nothing is replaced.
    [IO.File]::Move($tmp,$dst)
    exit 0
} finally {
    Pop-Location
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key,$saved[$key]) }
}
