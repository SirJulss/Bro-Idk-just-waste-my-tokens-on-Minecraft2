# Machine-wide GPU lock of UNIVERSUM.md L36 (8), for GPU steps that do not go through gpu-run.ps1,
# gpu-window.ps1 or idle.ps1 (test runs with GPU tests, check.ps1, probes, recordings). Run from
# anywhere:
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File gpu-lock.ps1 -Step <label> -Exe <program> `
#       [-ArgList "<arguments as one string>"] [-WorkDir <folder>]
#
# Opens %LOCALAPPDATA%\cubeplanet\gpu.lock without sharing and holds it from the first try until the
# program exits; the system frees it when this process dies. Beside it, gpu-owner.json names the
# holder (checkout folder, step, start); a waiting script logs that note once a minute. The program
# runs with CP_GPU_LOCK set to the note's path, so a GPU step it starts does not take the lock again,
# and a step started while CP_GPU_LOCK is already set runs without taking it. Builds take no lock:
# build first (cargo test --no-run, cargo build), then run the GPU step under the lock. The lock
# itself lives in guard.ps1 (Enter-GpuLock), shared with gpu-run.ps1, gpu-window.ps1, idle.ps1 and
# check.ps1. Exits with the program's exit code. Written for Windows PowerShell 5.1; keep it
# ASCII-only.
param([Parameter(Mandatory=$true)][string]$Step,
      [Parameter(Mandatory=$true)][string]$Exe,
      [string]$ArgList = '',
      [string]$WorkDir = (Get-Location).Path)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/guard.ps1"

$checkout = (Resolve-Path -LiteralPath $WorkDir).Path

function Start-Step([string]$Note) {
    $info = New-Object Diagnostics.ProcessStartInfo
    $resolved = Get-Command $Exe -ErrorAction Stop
    $info.FileName = if ($resolved.Path) { $resolved.Path } else { $Exe }
    $info.Arguments = $ArgList
    $info.WorkingDirectory = $checkout
    $info.UseShellExecute = $false
    $info.EnvironmentVariables['CP_GPU_LOCK'] = $Note
    $process = [Diagnostics.Process]::Start($info)
    $process.WaitForExit()
    return $process.ExitCode
}

$lock = Enter-GpuLock -Step $Step -Checkout $checkout -Say { param($Text) Write-Host $Text }
try {
    if ($lock.Held) { Write-Host "gpu-lock: held for '$Step' in $checkout after $([int]$lock.WaitedSeconds) s" }
    $code = Start-Step $lock.Note
    if ($lock.Held) { Write-Host "gpu-lock: '$Step' exited with $code" }
    exit $code
} finally {
    Exit-GpuLock $lock
}
