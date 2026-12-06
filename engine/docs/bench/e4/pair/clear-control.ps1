# From engine/. Create an isolated reference archive for a diagnostic pair.
# Identical renderer, render target, load/store, timestamps and frame submission.
# With -Panorama keep the ordinary first draw, omitting only the splats.
# -TransmissionOnly measures its foreground fetch and target store at full resolution.
param([string]$Revision='HEAD', [string]$Directory='target/l30-clear',
      [switch]$Panorama, [switch]$TransmissionOnly)
$ErrorActionPreference='Stop'
$root=(Resolve-Path "$PSScriptRoot/../../../../..").Path
$dir=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Directory)
if ([IO.Directory]::Exists($dir)) { throw "Reference directory exists: $dir" }
[void][IO.Directory]::CreateDirectory($dir)
$archive=Join-Path $dir 'source.zip'
& git -C $root archive --format=zip "--output=$archive" $Revision engine
if ($LASTEXITCODE) { throw 'git archive failed' }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::ExtractToDirectory($archive,$dir)
$path=Join-Path $dir 'engine/crates/cp-render/src/sky/mod.rs'
$source=[IO.File]::ReadAllText($path)
$begin=$source.IndexOf('    fn record_sky(&mut self, pass:')
$end=$source.IndexOf('    fn pipeline_count(', $begin)
if ($begin -lt 0 -or $end -lt 0 -or $source.Substring($begin,$end-$begin) -notmatch 'self.visible_stars') {
    throw 'SkyRenderer implementation changed; inspect control before use'
}
$empty="    fn record_sky(&mut self, _pass: &mut wgpu::RenderPass<'_>, _ctx: &ExtrasContext<'_>) {}`n"
if ($Panorama -or $TransmissionOnly) {
    $draw='pass.draw(0..3, 0..1);'
    $at=$source.IndexOf($draw,$begin)
    if ($at -lt $begin -or $at -ge $end) { throw 'Panorama draw not found' }
    $empty=$source.Substring($begin,$at+$draw.Length-$begin)+"`n    }`n"
}
[IO.File]::WriteAllText($path, $source.Substring(0,$begin)+$empty+$source.Substring($end), (New-Object Text.UTF8Encoding($false)))
if ($TransmissionOnly) {
    $shader=Join-Path $dir 'engine/crates/cp-render/src/sky/wgsl/background.wgsl'
    $source=[IO.File]::ReadAllText($shader)
    $entry='fn panorama_fragment(in: PanoramaVertex) -> @location(0) vec4f {'
    $a=$source.IndexOf($entry)
    if ($a -lt 0) { throw 'Night panorama entry not found' }
    $a+=$entry.Length
    $b=$source.IndexOf("`n}",$a)
    if ($b -lt 0 -or -not $source.Substring($a,$b-$a).Contains('octahedral_encode')) { throw 'Night panorama implementation changed' }
    $body="`n    let t = transmittance(vec2i(in.position.xy));`n    return vec4f(t, t, t, 0.);"
    [IO.File]::WriteAllText($shader,$source.Substring(0,$a)+$body+$source.Substring($b),(New-Object Text.UTF8Encoding($false)))
}
