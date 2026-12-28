# Regenerates app.ico (a white bolt on blue) at the usual icon sizes.
Add-Type -AssemblyName System.Drawing
$pngs = foreach ($n in 16, 24, 32, 48, 256) {
    $bmp = New-Object System.Drawing.Bitmap $n, $n
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $blue = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(0x23, 0x70, 0xCD))
    $g.FillEllipse($blue, 0, 0, $n - 1, $n - 1)
    $pts = @(@(0.56, 0.12), @(0.26, 0.56), @(0.47, 0.56), @(0.42, 0.88), @(0.74, 0.42), @(0.52, 0.42)) |
        ForEach-Object { New-Object System.Drawing.PointF ($_[0] * $n), ($_[1] * $n) }
    $g.FillPolygon([System.Drawing.Brushes]::White, [System.Drawing.PointF[]]$pts)
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    [pscustomobject]@{ Size = $n; Bytes = $ms.ToArray() }
}
$w = New-Object System.IO.BinaryWriter ([System.IO.File]::Create("$PSScriptRoot\app.ico"))
$w.Write([uint16]0); $w.Write([uint16]1); $w.Write([uint16]$pngs.Count)
$offset = 6 + 16 * $pngs.Count
foreach ($p in $pngs) {
    $w.Write([byte]($p.Size % 256)); $w.Write([byte]($p.Size % 256)); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([uint16]1); $w.Write([uint16]32); $w.Write([uint32]$p.Bytes.Length); $w.Write([uint32]$offset)
    $offset += $p.Bytes.Length
}
foreach ($p in $pngs) { $w.Write([byte[]]$p.Bytes) }
$w.Close()
