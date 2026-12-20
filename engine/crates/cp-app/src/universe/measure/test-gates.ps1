# Runs the existing assertion suites for UNIVERSUM section 9. Execute from engine/.
param([Parameter(Mandatory=$true)][string]$Gate,[Parameter(Mandatory=$true)][string]$OutputFile)
$ErrorActionPreference = 'Stop'
$env:CARGO_NET_OFFLINE='true'
$env:CP_U5_REQUIRE_GPU='1'
$results = New-Object System.Collections.ArrayList
$part = ''
function Test-Suite([string]$Package,[string[]]$Selectors,[string]$Filter='',[string]$Profile='release',[switch]$Ignored) {
    $cargoArgs = @('test','--offline','-p',$Package)
    if ($Profile -eq 'release') { $cargoArgs += '--release' }
    $cargoArgs += $Selectors
    if ($Filter) { $cargoArgs += $Filter }
    $cargoArgs += @('--','--test-threads=1','--nocapture')
    if ($Ignored) { $cargoArgs += '--include-ignored' }
    $ErrorActionPreference = 'Continue'
    $lines = @(& cargo @cargoArgs 2>&1 | ForEach-Object { "$_" })
    $code = $LASTEXITCODE
    $matched = 0
    foreach ($line in $lines) {
        if ($line -match 'test result: (ok|FAILED)\. (\d+) passed; (\d+) failed') { $matched += [int]$Matches[2]+[int]$Matches[3] }
    }
    $skipped = @($lines | Where-Object { $_ -match '(GPU test skipped|skipping.*adapter|skipped:.*adapter)' })
    $status = if ($code -ne 0) { 'fail' } elseif ($matched -eq 0 -or $skipped.Count) { 'not_measurable' } else { 'pass' }
    $summary = @($lines | Where-Object { $_ -match 'test result:|ns/state|naked.eye|panicked|^error|^assertion|^\s*(left|right):|byte.identical|channel difference|skipped:|U24 over budget' })
    $result = [ordered]@{command=('cargo '+($cargoArgs -join ' '));exit_code=$code;tests=$matched;status=$status;output=$summary}
    if ($part) { $result.gate = $part }
    if ($part -eq 'A18') {
        $times = @(
            foreach ($line in $lines) {
                if ($line -match '1\.0 M triangles, ([\d,]+) draws \[a\]: G-buffer ([\d.]+) ms, cull ([\d.]+) ms') {
                    [ordered]@{draws=[int]($Matches[1] -replace ',','');gbuffer_ms=[double]$Matches[2];cull_ms=[double]$Matches[3]}
                }
            }
        )
        $result.calibration = $times
        if ($status -eq 'pass') {
            if ($times.Count -ne 2) { $result.status = 'not_measurable' }
            elseif (@($times | Where-Object { $_.gbuffer_ms -gt 2.0 -or $_.cull_ms -gt 0.1 }).Count) { $result.status = 'fail' }
        }
    }
    [void]$results.Add($result)
}
switch ($Gate) {
    'e3' {
        $part = 'A9'
        Test-Suite cp-render @('--test','voxel_streaming') 'a_parent_and_a_child_cover_every_pixel_once'
        Test-Suite cp-stream @('--test','stream') 'ramps_partition_every_threshold'
        $part = 'A12'
        Test-Suite cp-worldgen @('--test','worldgen') 'cube_' -Ignored
        $part = 'A14'
        Test-Suite cp-save @('--test','pack')
        Test-Suite cp-stream @('--test','stream') 'disk_cache::'
        $part = 'A15'
        Test-Suite cp-stream @('--test','stream') 'sim::'
        $part = 'A17'
        Test-Suite cp-stream @('--test','stream') 'heimat_forecast_fits_the_caps'
        $part = 'A18'
        Test-Suite cp-render @('--test','voxel_bench') 'calibration_bench' -Ignored
    }
    1 {Test-Suite cp-universe @('--test','conic_reference') -Ignored; Test-Suite cp-universe @('--lib') 'conic::'; Test-Suite cp-universe @('--test','universe_golden') 'pinned_sixteen'}
    2 {Test-Suite cp-universe @('--test','soi_home') -Ignored; Test-Suite cp-universe @('--test','home_system') 'periods_spheres'}
    3 {Test-Suite cp-universe @('--test','e4_home') 'u3_'; Test-Suite cp-universe @('--lib') 'atmosphere::'}
    4 {Test-Suite cp-universe @('--test','e4_home') 'u4_'; Test-Suite cp-universe @('--lib') 'gravity::'}
    5 {Test-Suite cp-universe @('--test','e4_home') 'u5_'; Test-Suite cp-universe @('--lib') 'refframe::'}
    6 {Test-Suite cp-universe @('--test','e4_home') 'u6_'; Test-Suite cp-universe @('--lib') 'u6_'; Test-Suite cp-universe @('--lib') 'catalogue::'}
    7 {Test-Suite cp-universe @('--test','load');Test-Suite cp-universe @('--lib') 'schema::'; Test-Suite cp-universe @('--lib') 'identity::'; Test-Suite cp-app @('--lib') 'factories_and_transfer_periapsis'; Test-Suite cp-app @('--test','universe') 'additional_moon_streams'}
    8 {Test-Suite cp-render @('--test','universe_sky')}
    9 {Test-Suite cp-render @('--test','universe_light') 'u9_'}
    10 {Test-Suite cp-render @('--test','universe_light') 'u10_'}
    11 {
        $env:CP_DXC = $null # Match the L15 DX12 reference compiled with FXC.
        if (-not $env:CP_CACHE_DIR) { $env:CP_CACHE_DIR = Join-Path (Get-Location).Path 'target/u11-cache' }
        # Existing callers may supply reference directories for their selected backend.
        $selected = if ($env:CP_BACKEND -eq 'dx12') { 'dx12' } else { 'vulkan' }
        $inputE2, $inputE3 = $env:E2_REFERENCE, $env:E3_REFERENCE
        foreach ($backend in 'vulkan','dx12') {
            $env:CP_BACKEND = $backend
            $base = Join-Path (Get-Location).Path 'target/u11-baseline'
            if ($backend -eq 'dx12') { $base += '-dx12' }
            $env:E2_REFERENCE = if ($backend -eq $selected -and $inputE2) { $inputE2 } else { Join-Path $base 'e2' }
            $env:E3_REFERENCE = if ($backend -eq $selected -and $inputE3) { $inputE3 } else { Join-Path $base 'e3' }
            $missing = @(
                foreach ($scene in 'hills','structures','cube') {
                    $count = @{ hills = 8; structures = 3; cube = 20 }[$scene]
                    for ($i = 0; $i -lt $count; $i++) {
                        if ($scene -eq 'cube') {
                            $file = Join-Path $env:E3_REFERENCE ('{0:00}-cube.png' -f $i)
                            if ([IO.File]::Exists($file)) { continue }
                            # Older E3 exports use the camera title after the number.
                            if ([IO.Directory]::Exists($env:E3_REFERENCE) -and
                                [IO.Directory]::GetFiles($env:E3_REFERENCE, ('{0:00}-*.png' -f $i)).Count -eq 1) { continue }
                        } else {
                            $file = Join-Path $env:E2_REFERENCE "$scene-$i-cur.png"
                            if ([IO.File]::Exists($file)) { continue }
                        }
                        $file
                    }
                }
            )
            if ($missing.Count) {
                [void]$results.Add([ordered]@{backend=$backend;status='not_measurable';reason="Missing or ambiguous L15 references from d4f65059 for ${backend}: $($missing -join ', ')"})
            } else {
                Test-Suite cp-app @('--test','universe_legacy_images') 'u11_inactive_showcases' -Ignored
                $results[$results.Count - 1].backend = $backend
            }
        }
    }
    12 {Test-Suite cp-render @('--test','universe_sky') 'u12_'}
    14 {Test-Suite cp-render @('--test','universe_light') 'u14_'; Test-Suite cp-render @('--test','universe_sky') 'u14_'}
    23 {Test-Suite cp-universe @('--test','universe_golden');Test-Suite cp-universe @('--test','universe_golden') -Profile 'dev';Test-Suite cp-app @('--test','universe') 'transfer_repeat'}
    24 {Test-Suite cp-app @('--lib') 'u24_multi_body_forecast'}
    26 {
        $ErrorActionPreference='Continue'
        $lines=@(& powershell -NoProfile -ExecutionPolicy Bypass -File check.ps1 2>&1 | ForEach-Object { "$_" })
        $code=$LASTEXITCODE
        [void]$results.Add([ordered]@{status=$(if($code){'fail'}else{'pass'});exit_code=$code;command='check.ps1';output=@($lines|Select-Object -Last 22)})
    }
    default {throw "Unknown test gate U$Gate"}
}
$parent=Split-Path -Parent $OutputFile
[void][IO.Directory]::CreateDirectory($parent)
$json = (ConvertTo-Json -InputObject @($results.ToArray()) -Depth 6).Replace([Environment]::NewLine, [string][char]10)
[IO.File]::WriteAllText($OutputFile,$json,[Text.UTF8Encoding]::new($false))
