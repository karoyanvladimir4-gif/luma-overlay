# Generates the Luma Overlay product icons (PNG + multi-resolution ICO).
# Usage: powershell -ExecutionPolicy Bypass -File scripts/make-icon.ps1
Add-Type -AssemblyName System.Drawing

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$iconDir = Join-Path $root 'src-tauri\icons'
New-Item -ItemType Directory -Force -Path $iconDir | Out-Null

function New-RoundedRectPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $path.AddArc($x, $y, $d, $d, 180, 90)
    $path.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $path.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $path.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function New-LumaBitmap([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $s = [float]$size / 1024.0
    $g.ScaleTransform($s, $s)

    # Rounded tile background
    $tile = New-RoundedRectPath 48 48 928 928 232
    $bg = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 20, 22, 26))
    $g.FillPath($bg, $tile)

    # Subtle inner rim
    $rimPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(26, 255, 255, 255), 10)
    $inset = New-RoundedRectPath 63 63 898 898 218
    $g.DrawPath($rimPen, $inset)

    # Ink swash: one confident curved stroke
    $swash = New-Object System.Drawing.Drawing2D.GraphicsPath
    $swash.AddBezier(258, 706, 360, 372, 560, 760, 742, 372)
    $whitePen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 250, 250, 252), 136)
    $whitePen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $whitePen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $g.DrawPath($whitePen, $swash)

    # Accent dot (the "live" cursor / light point)
    $accent = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 10, 132, 255))
    $g.FillEllipse($accent, 668, 298, 164, 164)
    $accentRing = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 20, 22, 26), 26)
    $g.DrawEllipse($accentRing, 668, 298, 164, 164)

    $g.Dispose()
    return $bmp
}

function Save-Png([System.Drawing.Bitmap]$bmp, [string]$path) {
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
}

# PNG exports
$master = New-LumaBitmap 1024
Save-Png $master (Join-Path $iconDir 'icon.png')
Save-Png (New-LumaBitmap 256) (Join-Path $iconDir '128x128@2x.png')
Save-Png (New-LumaBitmap 128) (Join-Path $iconDir '128x128.png')
Save-Png (New-LumaBitmap 32)  (Join-Path $iconDir '32x32.png')
Save-Png (New-LumaBitmap 64)  (Join-Path $iconDir '64x64.png')
Save-Png (New-LumaBitmap 512) (Join-Path $iconDir 'icon-512.png')

# Multi-frame ICO (PNG-compressed frames, supported since Windows Vista)
$sizes = @(16, 24, 32, 48, 64, 128, 256)
$frames = @()
foreach ($sz in $sizes) {
    $b = New-LumaBitmap $sz
    $ms = New-Object System.IO.MemoryStream
    $b.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $frames += ,@($sz, $ms.ToArray())
    $ms.Dispose(); $b.Dispose()
}
$icoPath = Join-Path $iconDir 'icon.ico'
$fs = [System.IO.File]::Create($icoPath)
$bw = New-Object System.IO.BinaryWriter($fs)
$bw.Write([uint16]0)               # reserved
$bw.Write([uint16]1)               # type = icon
$bw.Write([uint16]$frames.Count)   # count
$offset = 6 + 16 * $frames.Count
foreach ($f in $frames) {
    $sz = [int]$f[0]; $bytes = [byte[]]$f[1]
    $bw.Write([byte]($(if ($sz -ge 256) { 0 } else { $sz })))
    $bw.Write([byte]($(if ($sz -ge 256) { 0 } else { $sz })))
    $bw.Write([byte]0); $bw.Write([byte]0)
    $bw.Write([uint16]1); $bw.Write([uint16]32)
    $bw.Write([uint32]$bytes.Length)
    $bw.Write([uint32]$offset)
    $offset += $bytes.Length
}
foreach ($f in $frames) { $bw.Write([byte[]]$f[1]) }
$bw.Flush(); $bw.Dispose(); $fs.Dispose()
$master.Dispose()

Write-Output "Icons written to $iconDir"
Get-ChildItem $iconDir | Select-Object Name, Length | Format-Table -AutoSize
