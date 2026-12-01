# Regenerates the small binary fixtures used by fixtures/sample4.md.
# Run from the repository root: powershell -ExecutionPolicy Bypass -File fixtures/generate_assets.ps1
$ErrorActionPreference = "Stop"
$assets = Join-Path $PSScriptRoot "assets"
New-Item -ItemType Directory -Force -Path $assets | Out-Null

Add-Type -AssemblyName System.Drawing
$png = Join-Path $assets "sample.png"
$bitmap = New-Object System.Drawing.Bitmap 16, 16
try {
    for ($y = 0; $y -lt 16; $y++) {
        for ($x = 0; $x -lt 16; $x++) {
            $r = [int](40 + 12 * $x)
            $g = [int](90 + 8 * $y)
            $b = [int](200 - 6 * $x)
            $bitmap.SetPixel($x, $y, [System.Drawing.Color]::FromArgb(255, $r, $g, $b))
        }
    }
    $bitmap.Save($png, [System.Drawing.Imaging.ImageFormat]::Png)
}
finally {
    $bitmap.Dispose()
}

$svg = @'
<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="0 0 120 80">
  <rect x="0" y="0" width="120" height="80" fill="#0d1117"/>
  <circle cx="34" cy="40" r="24" fill="#2f81f7"/>
  <rect x="62" y="22" width="46" height="36" rx="6" fill="#3fb950"/>
</svg>
'@
# UTF-8 without BOM (ASCII content).
[System.IO.File]::WriteAllText((Join-Path $assets "sample.svg"), $svg, (New-Object System.Text.UTF8Encoding($false)))

Write-Host "wrote $png and sample.svg"
