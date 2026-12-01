# Regenerates the gzip bundles embedded into qmdv-app from the pinned KaTeX files.
#
#   * katex.min.js.gz          - gzip of katex.min.js
#   * katex-inline.css.gz      - gzip of katex.min.css with every woff2 font
#                                inlined as a `data:font/woff2;base64,...` URI
#                                (the woff/ttf fallbacks are removed).
#
# Inlining the fonts is what makes the WebView's SVG <foreignObject> -> <img>
# -> <canvas>.toDataURL('image/png') pipeline work: an SVG loaded as an image
# may not open external resources, so any remaining relative/font URL would
# taint the canvas (and leave the formula without glyphs).
#
# Run from the repository root:
#   powershell -ExecutionPolicy Bypass -File assets/katex/build_bundle.ps1
$ErrorActionPreference = "Stop"

$root = $PSScriptRoot
$js = Join-Path $root "katex.min.js"
$css = Join-Path $root "katex.min.css"
$fonts = Join-Path $root "fonts"

foreach ($required in @($js, $css, $fonts)) {
    if (-not (Test-Path $required)) {
        throw "missing KaTeX asset: $required"
    }
}

function Compress-Gzip([byte[]]$bytes, [string]$target) {
    $file = [System.IO.File]::Create($target)
    try {
        $gzip = New-Object System.IO.Compression.GZipStream(
            $file, [System.IO.Compression.CompressionLevel]::Optimal)
        try {
            $gzip.Write($bytes, 0, $bytes.Length)
        }
        finally {
            $gzip.Dispose()
        }
    }
    finally {
        $file.Dispose()
    }
}

# 1) katex.min.js.gz
$jsBytes = [System.IO.File]::ReadAllBytes($js)
Compress-Gzip $jsBytes (Join-Path $root "katex.min.js.gz")

# 2) katex-inline.css.gz
$cssText = [System.IO.File]::ReadAllText($css)

# Drop the woff / ttf fallbacks: only the (smallest) woff2 build is bundled.
$cssText = [regex]::Replace($cssText, ',url\(fonts/[^)]+\.woff\)\s*format\("woff"\)', '')
$cssText = [regex]::Replace($cssText, ',url\(fonts/[^)]+\.ttf\)\s*format\("truetype"\)', '')

$script:missing = @()
$cssText = [regex]::Replace($cssText, 'url\(fonts/([^)]+\.woff2)\)', {
        param($match)
        $name = $match.Groups[1].Value
        $path = Join-Path $fonts $name
        if (-not (Test-Path $path -PathType Leaf)) {
            $script:missing += $name
            return $match.Value
        }
        $data = [System.IO.File]::ReadAllBytes($path)
        'url(data:font/woff2;base64,' + [System.Convert]::ToBase64String($data) + ')'
    })

if ($script:missing.Count -gt 0) {
    throw "missing woff2 fonts: $($script:missing -join ', ')"
}
if ($cssText -match 'url\(fonts/') {
    throw "relative font URLs remain in the generated CSS"
}
if ($cssText -match '</style') {
    throw "the generated CSS cannot be embedded in a <style> element"
}

$cssBytes = (New-Object System.Text.UTF8Encoding($false)).GetBytes($cssText)
Compress-Gzip $cssBytes (Join-Path $root "katex-inline.css.gz")

foreach ($name in @("katex.min.js.gz", "katex-inline.css.gz")) {
    $item = Get-Item (Join-Path $root $name)
    Write-Host ("{0}: {1:N0} bytes" -f $name, $item.Length)
}
