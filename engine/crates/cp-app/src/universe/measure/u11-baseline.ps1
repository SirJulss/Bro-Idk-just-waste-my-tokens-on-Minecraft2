# L15: same-machine reference images on each backend and the Vulkan E3 A-gate run.
# Run from engine/. -ImagesOnly prepares gate 11 without starting the long A-gate run.
# Existing outputs can be resumed individually after an interruption.
param([switch]$Force, [switch]$ImagesOnly)
$ErrorActionPreference = 'Stop'
$commit = 'd4f650594d7424cfb7e7499a9327225fc3c56566'
$root = (Resolve-Path "$PSScriptRoot/../../../../..").Path
$base = Join-Path $root 'target/u11-baseline'
$dx = Join-Path $root 'target/u11-baseline-dx12'
$aGates = Join-Path $base 'a-gates'
$acceptance = Join-Path $aGates 'acceptance.json'
$external = Join-Path $aGates 'external.json'
$images = @(
    foreach ($backend in 'vulkan','dx12') {
        $dir = if ($backend -eq 'vulkan') { $base } else { $dx }
        foreach ($scene in 'hills','structures','cube') {
            $count = @{ hills = 8; structures = 3; cube = 20 }[$scene]
            for ($i = 0; $i -lt $count; $i++) {
                $w, $h = 1920, 1080
                $path = Join-Path $dir "e2/$scene-$i-cur.png"
                if ($scene -eq 'cube') {
                    $w, $h = 1280, 720
                    $path = Join-Path $dir ('e3/{0:00}-cube.png' -f $i)
                }
                if ($Force -or -not [IO.File]::Exists($path)) {
                    [pscustomobject]@{backend=$backend; dir=$dir; scene=$scene; camera=$i; w=$w; h=$h; path=$path}
                }
            }
        }
    }
)
if (!$images.Count -and ($ImagesOnly -or ([IO.File]::Exists($acceptance) -and [IO.File]::Exists($external)))) {
    Write-Host 'L15: requested references already exist.'
    return
}

$saved = @{}
foreach ($key in 'CARGO_NET_OFFLINE','CARGO_TARGET_DIR','CP_BACKEND','CP_DXC','CP_CACHE_DIR','E2_REFERENCE','E3_REFERENCE','TEMP','TMP') {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key)
}
Push-Location $root
try {
    [void][IO.Directory]::CreateDirectory($base)
    $env:CARGO_NET_OFFLINE = 'true'
    $env:CP_DXC = $null # L23 uses FXC.
    $env:CARGO_TARGET_DIR = Join-Path $base 'target'
    # E3's fresh route caches use std::env::temp_dir() independently of CP_CACHE_DIR.
    $env:TEMP = [IO.Directory]::CreateDirectory((Join-Path $base 'temp')).FullName
    $env:TMP = $env:TEMP
    $archive = Join-Path $base 'source.tar'
    $extracted = Join-Path $base 'engine/.extracted-d4f65059'
    $manifest = Join-Path $base 'engine/Cargo.toml'
    $ready = [IO.File]::Exists($manifest) -and [IO.File]::Exists($extracted) -and
        [IO.File]::ReadAllText($extracted) -eq $commit
    if ($Force -or -not $ready) {
        git -C .. archive --format=tar --output="$archive.pending" $commit engine
        if ($LASTEXITCODE) { throw "git archive d4f65059 exited $LASTEXITCODE" }
        Move-Item -Force -LiteralPath "$archive.pending" -Destination $archive
        tar -xf $archive -C $base
        if ($LASTEXITCODE) { throw "tar exited $LASTEXITCODE" }
        [IO.File]::WriteAllText($extracted, $commit)
    }
    Set-Location (Join-Path $base 'engine')
    cargo build --offline --locked --release -p cp-app --manifest-path $manifest
    if ($LASTEXITCODE) { throw "L15 release build exited $LASTEXITCODE" }
    $cpe = Join-Path $env:CARGO_TARGET_DIR 'release/cpe.exe'

    foreach ($shot in $images) {
        $env:CP_BACKEND = $shot.backend
        $env:CP_CACHE_DIR = Join-Path $shot.dir 'cache'
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($shot.path))
        $pending = Join-Path ([IO.Path]::GetDirectoryName($shot.path)) ('.pending-' + [IO.Path]::GetFileName($shot.path))
        & $cpe shot --scene $shot.scene --camera $shot.camera --width $shot.w --height $shot.h --out $pending
        if ($LASTEXITCODE) { throw "$($shot.backend) $($shot.path) exited $LASTEXITCODE" }
        Move-Item -Force -LiteralPath $pending -Destination $shot.path
    }
    if ($ImagesOnly) { return }

    $env:CP_BACKEND = 'vulkan'
    $env:CP_CACHE_DIR = Join-Path $base 'cache'
    $env:E2_REFERENCE = Join-Path $base 'e2'
    $env:E3_REFERENCE = Join-Path $base 'e3'
    [void][IO.Directory]::CreateDirectory($aGates)
    if ($Force -or -not [IO.File]::Exists($acceptance)) {
        & $cpe bench --scene cube --acceptance --out "$acceptance.pending"
        if ($LASTEXITCODE) { throw "L15 E3 acceptance exited $LASTEXITCODE" }
        Move-Item -Force -LiteralPath "$acceptance.pending" -Destination $acceptance
    }
    if ($Force -or -not [IO.File]::Exists($external)) {
        & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot/test-gates.ps1" -Gate e3 -OutputFile "$external.pending"
        if ($LASTEXITCODE) { throw "L15 external E3 suites exited $LASTEXITCODE" }
        Move-Item -Force -LiteralPath "$external.pending" -Destination $external
    }
} finally {
    Pop-Location
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
