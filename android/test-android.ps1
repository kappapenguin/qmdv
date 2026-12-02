#requires -Version 5.1
<#
.SYNOPSIS
    Runs qmdv's Android JVM tests and/or emulator (instrumented) tests.

.DESCRIPTION
    -Unit (default): `gradlew testDebugUnitTest` — JUnit4 + Robolectric, no device.
    -Instrumented: installs the emulator + system image if needed, creates a
        test AVD, boots it headless, builds the x86_64 native library + debug APK,
        runs `gradlew connectedDebugAndroidTest`, then shuts the emulator down.
    -All: both.

.EXAMPLE
    .\android\test-android.ps1
    .\android\test-android.ps1 -Instrumented
    .\android\test-android.ps1 -All -KeepEmulator
#>
[CmdletBinding()]
param(
    [switch]$Unit,
    [switch]$Instrumented,
    [switch]$All,
    [string]$Avd = "qmdv_test_api35",
    [ValidateSet(26, 27, 28, 29, 30, 31, 32, 33, 34, 35)]
    [int]$Api = 35,
    [ValidateSet("x86_64", "arm64-v8a")]
    [string]$Abi = "x86_64",
    [switch]$KeepEmulator,
    [int]$BootTimeoutSec = 420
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

$sdkManager = Join-Path $env:ANDROID_HOME "cmdline-tools\latest\bin\sdkmanager.bat"
$avdManager = Join-Path $env:ANDROID_HOME "cmdline-tools\latest\bin\avdmanager.bat"
$adb = Join-Path $env:ANDROID_HOME "platform-tools\adb.exe"
$emulator = Join-Path $env:ANDROID_HOME "emulator\emulator.exe"
$gradlew = Join-Path $androidDir "gradlew.bat"

if (-not ($Unit -or $Instrumented -or $All)) { $Unit = $true }
if ($All) { $Unit = $true; $Instrumented = $true }

function Invoke-Checked {
    param(
        [Parameter(Mandatory = $true)][scriptblock]$Action,
        [Parameter(Mandatory = $true)][string]$What
    )
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & $Action 2>&1 | ForEach-Object { Write-Host $_ }
        $code = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previous
    }
    if ($code -ne 0) { throw "$What failed with exit code $code" }
}

function Run-Gradle {
    param([Parameter(Mandatory = $true)][string]$Task)
    Push-Location $androidDir
    try {
        Invoke-Checked -What "gradlew $Task" -Action { & $gradlew $Task }
    }
    finally {
        Pop-Location
    }
}

function Test-AvdExists {
    if (-not (Test-Path $avdManager)) { return $false }
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $list = & $avdManager list avd 2>&1 | Out-String
    }
    finally {
        $ErrorActionPreference = $previous
    }
    return $list -match [regex]::Escape("Name: $Avd")
}

function Install-IfMissing {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Package
    )
    if (Test-Path $Path) { return }
    if (-not (Test-Path $sdkManager)) {
        throw "sdkmanager not found at $sdkManager (run this from an Android SDK installation)."
    }
    Write-Host "Installing Android SDK package: $Package"
    $answer = ((1..200 | ForEach-Object { "y" }) -join "`r`n")
    Invoke-Checked -What "sdkmanager $Package" -Action { $answer | & $sdkManager $Package }
}

function Ensure-EmulatorEnvironment {
    Install-IfMissing -Path $emulator -Package "emulator"
    Install-IfMissing -Path $adb -Package "platform-tools"
    $image = "system-images;android-$Api;default;$Abi"
    $imagePath = Join-Path $env:ANDROID_HOME ("system-images\android-$Api\default\$Abi")
    Install-IfMissing -Path $imagePath -Package $image
    if (-not (Test-AvdExists)) {
        Write-Host "Creating AVD '$Avd' ($image)"
        Push-Location $androidDir
        try {
            Invoke-Checked -What "avdmanager create avd" -Action {
                "no`r`n" | & $avdManager create avd -n $Avd -k $image -d pixel_6 --force
            }
        }
        finally {
            Pop-Location
        }
    }
}

function Find-EmulatorSerial {
    $previous = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $lines = & $adb devices 2>&1
    }
    finally {
        $ErrorActionPreference = $previous
    }
    foreach ($line in $lines) {
        if ($line -match "^(emulator-\d+)\s+device") { return $matches[1] }
    }
    return $null
}

function Wait-ForBoot {
    param([Parameter(Mandatory = $true)][string]$Serial)
    $deadline = (Get-Date).AddSeconds($BootTimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $previous = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $booted = (& $adb -s $Serial shell getprop sys.boot_completed 2>&1 | Out-String).Trim()
        }
        finally {
            $ErrorActionPreference = $previous
        }
        if ($booted -eq "1") {
            & $adb -s $Serial shell input keyevent 82 2>&1 | Out-Null
            return $Serial
        }
        Start-Sleep -Seconds 3
    }
    throw "Emulator '$Avd' did not finish booting within $BootTimeoutSec seconds."
}

$startedEmulator = $null
$startedEmulatorSerial = $null
try {
    if ($Unit) {
        Write-Host "=== Android JVM unit tests (Robolectric) ==="
        Run-Gradle -Task "testDebugUnitTest"
        Write-Host "JVM unit tests passed."
    }

    if ($Instrumented) {
        Write-Host "=== Android instrumented tests (emulator) ==="
        Ensure-EmulatorEnvironment
        $serial = Find-EmulatorSerial
        if (-not $serial) {
            Write-Host "Starting emulator '$Avd' (headless)..."
            $startedEmulator = Start-Process -FilePath $emulator -ArgumentList @(
                "-avd", $Avd,
                "-no-window", "-no-audio", "-no-boot-anim",
                "-gpu", "swiftshader_indirect",
                "-no-snapshot", "-accel", "auto"
            ) -PassThru
            $deadline = (Get-Date).AddSeconds($BootTimeoutSec)
            while (-not $serial -and (Get-Date) -lt $deadline) {
                Start-Sleep -Seconds 3
                $serial = Find-EmulatorSerial
            }
            if (-not $serial) { throw "Emulator process started but adb never saw a device." }
            $startedEmulatorSerial = $serial
        }
        Wait-ForBoot -Serial $serial | Out-Null
        Write-Host "Emulator ready: $serial"

        # Build the emulator-ABI native library + debug APK, then run the tests.
        & (Join-Path $androidDir "build-android.ps1") -Target $Abi
        Push-Location $androidDir
        try {
            Invoke-Checked -What "gradlew connectedDebugAndroidTest" -Action {
                & $gradlew "connectedDebugAndroidTest"
            }
        }
        finally {
            Pop-Location
        }
        Write-Host "Instrumented tests passed."
    }
}
finally {
    # Only shut down an emulator this script actually started. A device the
    # user had already running must be left untouched.
    if ($startedEmulator -and -not $KeepEmulator) {
        if ($startedEmulatorSerial) {
            Write-Host "Shutting down emulator $startedEmulatorSerial (started by this script)"
            & $adb -s $startedEmulatorSerial emu kill 2>&1 | Out-Null
        }
        if (-not $startedEmulator.HasExited) {
            Start-Sleep -Seconds 2
            if (-not $startedEmulator.HasExited) { Stop-Process -Id $startedEmulator.Id -Force }
        }
    }
}
