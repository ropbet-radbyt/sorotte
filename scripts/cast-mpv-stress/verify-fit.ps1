# The paused square clip is blue, the generated test pattern is red at
# the left edge and cyan at the right. Stats use a dark local overlay.
param([string]$Directory)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
foreach ($name in 'P','V') {
    $before = Get-FileHash -LiteralPath (Join-Path $Directory "${name}before.png")
    $after = Get-FileHash -LiteralPath (Join-Path $Directory "${name}after.png")
    if ($before.Hash -ne $after.Hash) { throw "Paused frame changed on $name" }
    foreach ($step in 'before','live','stats','off') {
        $image = [Drawing.Bitmap]::new((Join-Path $Directory "$name$step.png"))
        try {
            $left = $image.GetPixel(0,150)
            $right = $image.GetPixel($image.Width - 1,150)
            if ($step -eq 'before') {
                if ($left.R -gt 20 -or $right.G -gt 20) { throw "Expected gutters on $name" }
                continue
            }
            if ($left.R -lt 150 -or $right.G -lt 150) { throw "Cast left a gutter on $name" }
            $overlay = $image.GetPixel(16,55).R -lt 100
            if ($overlay -ne ($step -eq 'stats')) { throw "Stats toggle failed for $name $step" }
        } finally { $image.Dispose() }
    }
}
