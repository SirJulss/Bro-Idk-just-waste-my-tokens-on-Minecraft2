# Assemble the study's CPU renders into four species plates and a comparison.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$frames = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../../../target/tree-concepts'))
$sheets = Join-Path $PSScriptRoot 'sheets'
[void][IO.Directory]::CreateDirectory($sheets)

$names = 'Sculpted masses', 'Painted clusters', 'Soft crown & rim', 'Folded fans'
$descriptions = @(
    'Broad facets carry a smooth wash of light from the crown to the shaded boughs.'
    'Painted sprays overlap a dark core and share the light of the whole crown.'
    'Short foliage strokes break the outline of a single, gently undulating surface.'
    'Arched fans open from the wood and fold down at the tips, leaving gaps for light.'
)
$files = '01-masses', '02-clusters', '03-rim', '04-fans', 'comparison'
$species = 'Birch', 'Oak', 'Spruce'
$times = 'Noon', 'Evening'
$views = '5', '25', '60', '150', 'below', 'ink'
$captions = '5 m', '25 m', '60 m', '150 m', 'Under the crown', 'Silhouette'
$selection = @(
    @('Birch', 'Noon', '25'), @('Oak', 'Evening', '25'),
    @('Spruce', 'Noon', '60'), @('Birch', 'Noon', 'below')
)

function New-PlateFont([string]$family, [int]$pixels) {
    [Drawing.Font]::new($family, $pixels, [Drawing.FontStyle]::Regular, [Drawing.GraphicsUnit]::Pixel)
}

function Add-PlateFrame([Drawing.Graphics]$canvas, [int]$x, [int]$y, [string]$stem) {
    $path = Join-Path $frames ($stem.ToLowerInvariant() + '.png')
    $image = [Drawing.Image]::FromFile($path)
    try {
        if ($image.Width * 4 -ne $image.Height * 5) { throw "Unexpected aspect ratio in $path" }
        if ($image.Width -eq 640) {
            $canvas.DrawImageUnscaled($image, $x, $y)
        } else {
            $rect = [Drawing.Rectangle]::new($x, $y, 640, 512)
            $canvas.DrawImage($image, $rect, 0, 0, $image.Width, $image.Height, [Drawing.GraphicsUnit]::Pixel, $edges)
        }
    } finally { $image.Dispose() }
}

function Write-TreePlate([int]$index) {
    $compare = $index -eq 4
    $n = if ($compare) { 4 } else { 6 }
    $left = 348
    $top = 352
    $width = $left + $n * 656 - 16 + 64
    $height = $top + $n * 528 - 16 + 64
    if (!$compare) { $height += 48 }
    $bitmap = [Drawing.Bitmap]::new($width, $height, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try {
        $g = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $g.Clear([Drawing.Color]::FromArgb(16, 34, 32))
            $g.TextRenderingHint = [Drawing.Text.TextRenderingHint]::AntiAliasGridFit
            $g.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $g.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::Half
            if ($compare) {
                $heading = 'Four ways to shape a crown'
                $text = 'Each row keeps the same wood, viewpoint and light.'
                $plate = 'COMPARISON'
            } else {
                $heading = $names[$index]
                $text = $descriptions[$index]
                $plate = 'PLATE  0{0}  /  04' -f ($index + 1)
            }
            $g.DrawString('CUBEPLANET    /    E6 TREE STUDY', $small, $gold, 62, 42)
            $tag = "CPU RENDERS    /    $plate"
            $g.DrawString($tag, $small, $muted, ($width - 60 - $g.MeasureString($tag, $small).Width), 42)
            $g.DrawString($heading, $title, $cream, 55, 81)
            $g.DrawString($text, $body, $muted, 60, 190)
            $g.FillRectangle($rule, 64, 261, ($width - 128), 2)
            $g.DrawString('SPECIMEN', $small, $gold, 62, 288)
            for ($col = 0; $col -lt $n; $col++) {
                $x = $left + 656 * $col
                if ($compare) {
                    $g.DrawString(('0{0}' -f ($col + 1)), $small, $gold, $x, 288)
                    $g.DrawString($names[$col], $label, $cream, ($x + 62), 275)
                } else {
                    $g.DrawString($captions[$col], $label, $cream, ($x - 5), 275)
                    if ($col -eq 5) {
                        $g.DrawString('25 m  /  Front, then side', $small, $muted, ($x + 246), 288)
                    }
                }
            }
            for ($row = 0; $row -lt $n; $row++) {
                $y = $top + 528 * $row
                if ($compare) {
                    $tree, $time, $view = $selection[$row]
                    $distance = if ($view -eq 'below') { 'At the trunk' } else { "$view m" }
                    $g.DrawString($distance, $body, $muted, 62, ($y + 278))
                } else {
                    $pair = $row -shr 1
                    $y += 24 * $pair
                    $tree = $species[$pair]
                    $time = $times[$row % 2]
                }
                $g.FillRectangle($gold, 64, ($y + 146), 54, 4)
                $g.DrawString($tree, $label, $cream, 59, ($y + 166))
                $g.DrawString($time, $body, $gold, 62, ($y + 229))
                for ($col = 0; $col -lt $n; $col++) {
                    if ($compare) {
                        $method = $col + 1
                    } else {
                        $view = $views[$col]
                        $method = $index + 1
                    }
                    Add-PlateFrame $g ($left + 656 * $col) $y "$method-$tree-$time-$view"
                }
            }
        } finally { $g.Dispose() }
        $bitmap.Save((Join-Path $sheets ($files[$index] + '.png')), [Drawing.Imaging.ImageFormat]::Png)
    } finally { $bitmap.Dispose() }
}

$title = New-PlateFont 'Georgia' 84
$label = New-PlateFont 'Georgia' 46
$body = New-PlateFont 'Segoe UI' 35
$small = New-PlateFont 'Segoe UI Semibold' 28
$cream = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(249, 246, 230))
$muted = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(185, 206, 194))
$gold = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(244, 191, 103))
$rule = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(69, 92, 83))
$edges = [Drawing.Imaging.ImageAttributes]::new()
try {
    $edges.SetWrapMode([Drawing.Drawing2D.WrapMode]::TileFlipXY)
    foreach ($index in 0..4) { Write-TreePlate $index }
    Copy-Item -LiteralPath (Join-Path $frames 'costs.csv') -Destination (Join-Path $sheets 'costs.csv')
} finally {
    foreach ($item in $title, $label, $body, $small, $cream, $muted, $gold, $rule, $edges) {
        $item.Dispose()
    }
}
