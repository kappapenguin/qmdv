#requires -Version 5.1
<#
.SYNOPSIS
    Builds the qmdv Android debug APK in one command.

.DESCRIPTION
    1. Cross-compiles crates/qmdv-android for the requested ABI with cargo-ndk
       and copies libqmdv_android.so into app/src/main/jniLibs.
    2. Runs the Gradle wrapper (`assembleDebug`), which copies the pinned
       Mermaid/KaTeX assets into the generated asset tree and packages the APK.

    Environment variables are filled in from the default SDK/JDK locations when
    the shell has not inherited them.

.EXAMPLE
    .\android\build-android.ps1
    .\android\build-android.ps1 -Target x86_64 -DebugNative
#>
[CmdletBinding()]
param(
    [ValidateSet("arm64-v8a", "x86_64", "armeabi-v7a", "x86")]
    [string]$Target = "arm64-v8a",
    [switch]$SkipNative,
    [switch]$DebugNative
)

$ErrorActionPreference = "Stop"

$androidDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $androidDir
$localAppData = [Environment]::GetFolderPath("LocalApplicationData")

if (-not $env:JAVA_HOME) {
    $candidate = Join-Path $localAppData "Android\jdk-17"
    if (Test-Path $candidate) { $env:JAVA_HOME = $candidate }
}
if (-not $env:ANDROID_HOME) {
    $candidate = Join-Path $localAppData "Android\Sdk"
    if (Test-Path $candidate) { $env:ANDROID_HOME = $candidate }
}
if (-not $env:ANDROID_NDK_HOME -and $env:ANDROID_HOME) {
    $ndkRoot = Join-Path $env:ANDROID_HOME "ndk"
    if (Test-Path $ndkRoot) {
        $ndk = Get-ChildItem $ndkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
        if ($ndk) { $env:ANDROID_NDK_HOME = $ndk.FullName }
    }
}

if (-not $env:JAVA_HOME) { throw "JAVA_HOME is not set (JDK 17 is required)." }
if (-not $env:ANDROID_HOME) { throw "ANDROID_HOME is not set (Android SDK is required)." }
if (-not $env:ANDROID_NDK_HOME) { throw "ANDROID_NDK_HOME is not set (Android NDK is required)." }

Write-Host "JAVA_HOME       = $env:JAVA_HOME"
Write-Host "ANDROID_HOME    = $env:ANDROID_HOME"
Write-Host "ANDROID_NDK_HOME= $env:ANDROID_NDK_HOME"

$jniLibs = Join-Path $androidDir "app\src\main\jniLibs"

if (-not $SkipNative) {
    $cargoArgs = @("ndk", "-t", $Target, "-o", $jniLibs, "build", "-p", "qmdv-android")
    if (-not $DebugNative) { $cargoArgs += "--release" }
    Write-Host "cargo $($cargoArgs -join ' ')"
    Push-Location $repoRoot
    try {
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo ndk failed with exit code $LASTEXITCODE" }
    }
    finally {
        Pop-Location
    }
}

$gradlew = Join-Path $androidDir "gradlew.bat"
Push-Location $androidDir
try {
    & $gradlew assembleDebug
    if ($LASTEXITCODE -ne 0) { throw "gradlew assembleDebug failed with exit code $LASTEXITCODE" }
}
finally {
    Pop-Location
}

$apk = Join-Path $androidDir "app\build\outputs\apk\debug\app-debug.apk"
if (Test-Path $apk) {
    $size = (Get-Item $apk).Length / 1MB
    Write-Host ("APK: {0} ({1:N2} MB)" -f $apk, $size)
} else {
    throw "APK was not produced at $apk"
}
