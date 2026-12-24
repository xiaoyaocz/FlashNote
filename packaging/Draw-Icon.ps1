#Requires -Version 7.0
# Application icon and format-specific file icons for resources.rc.
# File artwork uses a 256-unit grid, with a simpler design below 32 px.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-FileStyle($Label, $Light, $Dark, $Ink, $Paper, $Small) {
    [pscustomobject]@{
        Label = $Label; Light = $Light; Dark = $Dark
        Ink = $Ink; Paper = $Paper; Small = $Small
    }
}

$styles = [ordered]@{
    txt  = New-FileStyle 'TXT' '#2088F7' '#114AC4' '#124DA5' '#EAF4FF' 'T'
    md   = New-FileStyle 'MD' '#9260FA' '#5630BA' '#5728AB' '#F1ECFF' 'M'
    json = New-FileStyle 'JSON' '#F08620' '#C04108' '#A83908' '#FFF3DF' '{}'
    log  = New-FileStyle 'LOG' '#00A496' '#006B65' '#00685F' '#DCF7F4' 'L'
    ini  = New-FileStyle 'INI' '#657893' '#374A68' '#314465' '#E7EFFB' 'I'
    xml  = New-FileStyle 'XML' '#EB5964' '#BA2547' '#A71A3F' '#FFEAEE' '<>'
    yaml = New-FileStyle 'YAML' '#0FA4BF' '#00648A' '#005978' '#DCF3FD' 'Y'
    toml = New-FileStyle 'TOML' '#B252AC' '#852780' '#7A1D78' '#F9E5F7' 'T'
    cfg  = New-FileStyle 'CFG' '#627A96' '#384A6D' '#314465' '#E7EFFB' 'C'
    conf = New-FileStyle 'CONF' '#5575A2' '#334570' '#314465' '#E7EFFB' 'CF'
    yml  = New-FileStyle 'YML' '#0FA4BF' '#00648A' '#005978' '#DCF3FD' 'Y'
    text = New-FileStyle 'TEXT' '#2088F7' '#114AC4' '#124DA5' '#EAF4FF' 'T'
    csv  = New-FileStyle 'CSV' '#1B9E5A' '#0E6E3C' '#0D6437' '#E3F7EC' 'C'
    tsv  = New-FileStyle 'TSV' '#179976' '#0C6650' '#0B5E49' '#DFF6F0' 'T'
    code = New-FileStyle 'CODE' '#4B6BF5' '#2840A8' '#233A99' '#EAF0FF' '<>'
}
$styles['markdown'] = $styles['md']

function New-FlashCanvas($img,[double]$zoom = 1) {
    $g = [Drawing.Graphics]::FromImage($img)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.SmoothingMode = 'AntiAlias'
    $g.PixelOffsetMode = 'Half'
    $g.TextRenderingHint = 'AntiAliasGridFit'
    $g.ScaleTransform($zoom,$zoom)
    return $g
}

function Get-Ink([string]$c,[int]$a = 255) {
    return [Drawing.Color]::FromArgb($a,[Drawing.ColorTranslator]::FromHtml($c))
}

function New-Corners([double]$x,[double]$y,[double]$w,[double]$h,[double]$r) {
    $p = [Drawing.Drawing2D.GraphicsPath]::new()
    $d = $r*2
    $p.AddArc($x,$y,$d,$d,180,90)
    $p.AddArc(($x+$w-$d),$y,$d,$d,270,90)
    $p.AddArc(($x+$w-$d),($y+$h-$d),$d,$d,0,90)
    $p.AddArc($x,($y+$h-$d),$d,$d,90,90)
    $p.CloseFigure()
    return $p
}

function Draw-Shape($g,$p,$c,$d = $null,[int]$a = 255,[single]$angle = 65) {
    if ($d) {
        $b = [Drawing.Drawing2D.LinearGradientBrush]::new($p.GetBounds(),(Get-Ink $c $a),(Get-Ink $d $a),$angle)
        $b.WrapMode = 'TileFlipXY'
    } else {$b = [Drawing.SolidBrush]::new((Get-Ink $c $a))}
    $g.FillPath($b,$p)
    $b.Dispose()
}

function Draw-Keyline($g,$p,$c,[double]$width = 2,[int]$a = 255) {
    $b = [Drawing.Pen]::new((Get-Ink $c $a),$width)
    $b.LineJoin = 'Round'
    $g.DrawPath($b,$p)
    $b.Dispose()
}

function Draw-Surface($g,$p,[int]$intensity = 36) {
    foreach($i in 1..6) {
        $state = $g.Save()
        $g.TranslateTransform(0,($i*1.2))
        Draw-Shape $g $p '#102245' $null ($intensity/6)
        $g.Restore($state)
    }
}

function Draw-Bar($g,$x,$y,$w,$h,$r,$tone,$end = $null,[int]$a = 255) {
    $path = New-Corners $x $y $w $h $r
    Draw-Shape $g $path $tone $end $a
    $path.Dispose()
}

function Draw-Label($g,[string]$label,[double]$x,[double]$y,[double]$maxW,[double]$height,$c) {
    $type = [Drawing.FontFamily]::new('Segoe UI')
    $outline = [Drawing.Drawing2D.GraphicsPath]::new()
    $outline.AddString($label,$type,[int][Drawing.FontStyle]::Bold,100,[Drawing.PointF]::Empty,[Drawing.StringFormat]::GenericTypographic)
    $b = $outline.GetBounds()
    $sx = [Math]::Min(($height/$b.Height),($maxW/$b.Width))
    $sy = [Math]::Min(($height/$b.Height),$sx*1.18)
    $m = [Drawing.Drawing2D.Matrix]::new($sx,0,0,$sy,($x-($b.X+$b.Width/2)*$sx),($y-($b.Y+$b.Height/2)*$sy))
    $outline.Transform($m)
    Draw-Shape $g $outline $c
    $m.Dispose()
    $outline.Dispose()
    $type.Dispose()
}

function New-FilePage {
    $p = [Drawing.Drawing2D.GraphicsPath]::new()
    $p.AddArc(33,11,40,40,180,90)
    $p.AddLine(53,11,155,11)
    $p.AddBezier(155,11,162,11,166,13,172,19)
    $p.AddLine(172,19,215,62)
    $p.AddBezier(215,62,221,68,223,72,223,79)
    $p.AddArc(183,205,40,40,0,90)
    $p.AddArc(33,205,40,40,90,90)
    $p.CloseFigure()
    return $p
}

function Draw-Page($g,$palette,$size) {
    $p = New-FilePage
    $line = if($size -le 24){8}elseif($size -le 40){5}else{2.5}
    Draw-Surface $g $p 25
    Draw-Shape $g $p '#FFFFFF' $palette.Paper
    Draw-Keyline $g $p '#597091' $line 130
    $s = $g.Save()
    $g.SetClip($p)
    Draw-Bar $g 28 228 205 26 6 $palette.Light $palette.Dark
    $g.Restore($s)

    $corner = [Drawing.Drawing2D.GraphicsPath]::new()
    $corner.AddBezier(157,11,164,11,166,14,172,19)
    $corner.AddLine(172,19,215,62)
    $corner.AddBezier(215,62,221,68,223,72,223,77)
    $corner.AddBezier(223,77,220,70,212,70,204,70)
    $corner.AddLine(204,70,181,70)
    $corner.AddBezier(181,70,170,70,164,64,164,53)
    $corner.AddLine(164,53,164,28)
    $corner.AddBezier(164,28,164,19,162,13,157,11)
    $corner.CloseFigure()
    Draw-Surface $g $corner 42
    if ($size -gt 24) {
        Draw-Shape $g $corner '#CCD9EF' '#F8FBFF' 255 135
    } else {
        Draw-Shape $g $corner $palette.Light $palette.Dark 232 135
    }
    $corner.Dispose()
    $p.Dispose()
}

function Draw-Writing($g,$palette) {
    # Use just the writing instrument and two lines on the file sheet.
    Draw-Bar $g 55 60 92 14 7 $palette.Dark $null 165
    Draw-Bar $g 55 95 56 14 7 $palette.Light $null 150
    $s = $g.Save()
    $g.TranslateTransform(132,139)
    $g.RotateTransform(43)
    $tip = [Drawing.Drawing2D.GraphicsPath]::new()
    $tip.AddLine(-17,-36,17,-36)
    $tip.AddLine(17,-36,3,-2)
    $tip.AddBezier(3,-2,2,1,-2,1,-3,-2)
    $tip.CloseFigure()
    Draw-Surface $g $tip 46
    Draw-Shape $g $tip '#FFB66B' '#FFEDC5'
    $state = $g.Save()
    $g.SetClip($tip)
    Draw-Bar $g -14 -13 28 21 3 '#172952'
    $g.Restore($state)
    $tip.Dispose()
    $body = [Drawing.Drawing2D.GraphicsPath]::new()
    $body.AddArc(-17,-154,34,34,180,180)
    $body.AddLine(17,-137,17,-36)
    $body.AddBezier(17,-36,11,-32,-11,-32,-17,-36)
    $body.CloseFigure()
    Draw-Surface $g $body 57
    Draw-Shape $g $body '#4856AB' '#0A1C4E' 255 0
    Draw-Bar $g -11 -141 4 95 2 '#93ADF9' $null 140
    $body.Dispose()
    $g.Restore($s)
    Draw-Label $g $palette.Label 128 182 169 54 $palette.Ink
}

function New-FileTile($palette, [int]$size) {
    $pixels = if ($size -gt 64) { $size*2 } else { $size*6 }
    $img = [Drawing.Bitmap]::new($pixels,$pixels)
    $g = New-FlashCanvas $img ($pixels/256.0)
    try {
        Draw-Page $g $palette $size
        if ($size -le 24) {
            Draw-Label $g $palette.Small 128 147 161 112 $palette.Ink
        } else {
            Draw-Writing $g $palette
        }
        return $img
    } finally { $g.Dispose() }
}

function Write-Icon($file, $artwork, $palette) {
    $icons = foreach ($n in @(16,20,24,32,40,48,64,128,256)) {
        $tile = [Drawing.Bitmap]::new($n,$n)
        $graphics = New-FlashCanvas $tile
        if ($palette) {
            $source = New-FileTile $palette $n
            $graphics.DrawImage($source,0,0,$n,$n)
            $source.Dispose()
        } else {
            $graphics.DrawImage($artwork,[Drawing.RectangleF]::new(0,0,$n,$n))
        }
        $graphics.Dispose()
        $data = [IO.MemoryStream]::new()
        if ($n -ge 64) {
            $tile.Save($data,[Drawing.Imaging.ImageFormat]::Png)
        } else {
            # BITMAPINFOHEADER + bottom-up BGRA + padded, one-bit transparency mask.
            $w = [IO.BinaryWriter]::new($data)
            $w.Write(40); $w.Write($n); $w.Write([int]($n*2))
            $w.Write([uint16]1); $w.Write([uint16]32)
            $w.Write([byte[]]::new(24))
            $stride = [int]([Math]::Ceiling($n/32.0)*4)
            $mask = [byte[]]::new($stride*$n)
            for ($row = 0; $row -lt $n; $row++) {
                for ($x = 0; $x -lt $n; $x++) {
                    $c = $tile.GetPixel($x,($n-1-$row))
                    $w.Write($c.ToArgb())
                    if (!$c.A) { $mask[$row*$stride+($x -shr 3)] = $mask[$row*$stride+($x -shr 3)] -bor (128 -shr ($x%8)) }
                }
            }
            $w.Write($mask)
            $w.Dispose()
        }
        if (!$palette -and $n -eq 256) {
            [IO.File]::WriteAllBytes((Join-Path $PSScriptRoot 'FlashNote.png'),$data.ToArray())
        }
        [pscustomobject]@{ Size = $n; Bytes = $data.ToArray() }
        $tile.Dispose()
        $data.Dispose()
    }
    $output = [IO.BinaryWriter]::new([IO.File]::Create($file))
    try {
        $output.Write([uint16]0); $output.Write([uint16]1); $output.Write([uint16]$icons.Count)
        $offset = 6 + $icons.Count * 16
        foreach ($icon in $icons) {
            $output.Write([byte]($icon.Size%256)); $output.Write([byte]($icon.Size%256))
            $output.Write([uint16]0); $output.Write([uint16]1); $output.Write([uint16]32)
            $output.Write([int]$icon.Bytes.Length); $output.Write([int]$offset)
            $offset += $icon.Bytes.Length
        }
        foreach ($icon in $icons) { $output.Write([byte[]]$icon.Bytes) }
    } finally { $output.Dispose() }
}

function Write-Png([string]$path, $artwork, [int]$width, [int]$height, [double]$scale = 1.0) {
    $bmp = [Drawing.Bitmap]::new($width, $height)
    $g = New-FlashCanvas $bmp
    try {
        $g.Clear([Drawing.Color]::Transparent)
        $side = [Math]::Min($width, $height) * $scale
        $x = ($width - $side) / 2.0
        $y = ($height - $side) / 2.0
        $g.DrawImage($artwork, [Drawing.RectangleF]::new($x, $y, $side, $side))
        $bmp.Save($path, [Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $g.Dispose()
        $bmp.Dispose()
    }
}

function Write-StoreAssets($artwork, $styles) {
    $out = Join-Path $PSScriptRoot 'store-assets'
    $null = [IO.Directory]::CreateDirectory($out)

    foreach ($pair in @(@('100', 50), @('125', 63), @('150', 75), @('200', 100), @('400', 200))) {
        Write-Png (Join-Path $out "StoreLogo.scale-$($pair[0]).png") $artwork $pair[1] $pair[1] 0.92
    }
    foreach ($pair in @(@('100', 44), @('125', 55), @('150', 66), @('200', 88), @('400', 176))) {
        Write-Png (Join-Path $out "Square44x44Logo.scale-$($pair[0]).png") $artwork $pair[1] $pair[1] 0.96
    }
    foreach ($sz in @(16, 24, 32, 48, 256)) {
        Write-Png (Join-Path $out "Square44x44Logo.targetsize-$sz.png") $artwork $sz $sz 0.98
        Write-Png (Join-Path $out "Square44x44Logo.altform-unplated_targetsize-$sz.png") $artwork $sz $sz 0.98
        Write-Png (Join-Path $out "Square44x44Logo.altform-lightunplated_targetsize-$sz.png") $artwork $sz $sz 0.98
    }
    foreach ($pair in @(@('100', 150), @('125', 188), @('150', 225), @('200', 300), @('400', 600))) {
        Write-Png (Join-Path $out "Square150x150Logo.scale-$($pair[0]).png") $artwork $pair[1] $pair[1] 0.62
    }
    foreach ($pair in @(@('100', 310, 150), @('200', 620, 300))) {
        Write-Png (Join-Path $out "Wide310x150Logo.scale-$($pair[0]).png") $artwork $pair[1] $pair[2] 0.62
    }

    foreach ($ext in @('txt', 'md', 'json', 'log', 'ini', 'xml', 'yaml', 'toml', 'csv', 'code')) {
        $tile = New-FileTile $styles[$ext] 256
        try {
            Write-Png (Join-Path $out "File-$ext.png") $tile 256 256 1.0
        } finally {
            $tile.Dispose()
        }
    }
}

$master = [Drawing.Bitmap]::new((Join-Path $PSScriptRoot 'FlashNote-master.png'))
try {
    Write-Icon (Join-Path $PSScriptRoot 'FlashNote.ico') $master $null
    Write-StoreAssets $master $styles
} finally { $master.Dispose() }

$folder = Join-Path $PSScriptRoot 'icons'
$null = [IO.Directory]::CreateDirectory($folder)
foreach ($ext in $styles.Keys) {
    Write-Icon (Join-Path $folder "$ext.ico") $null $styles[$ext]
}
