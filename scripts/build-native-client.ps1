[CmdletBinding()]
param(
    [ValidateSet('desktop', 'android')]
    [string]$Platform = 'desktop',
    [string]$Target = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Checked {
    param([string]$Command, [string[]]$Arguments)
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Command failed with exit code $LASTEXITCODE"
    }
}

function Get-FirstEnvironmentValue {
    param([string[]]$Names)
    foreach ($name in $Names) {
        $value = [Environment]::GetEnvironmentVariable($name)
        if (-not [string]::IsNullOrWhiteSpace($value)) { return $value }
    }
    return ''
}

$projectRoot = Split-Path -Parent $PSScriptRoot
$manifest = Join-Path $projectRoot 'client/Cargo.toml'
$lockfile = Join-Path $projectRoot 'client/Cargo.lock'
if (-not (Test-Path -LiteralPath $manifest) -or -not (Test-Path -LiteralPath $lockfile)) {
    throw 'client/Cargo.toml and client/Cargo.lock are required.'
}
Get-Command cargo -ErrorAction Stop | Out-Null
if ([string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    $env:CARGO_TARGET_DIR = Join-Path $projectRoot 'client/target'
}

Push-Location $projectRoot
try {
    if ($Platform -eq 'desktop') {
        if ([string]::IsNullOrWhiteSpace($Target)) {
            $rustInfo = & rustc -vV
            if ($LASTEXITCODE -ne 0) { throw 'Cannot run rustc.' }
            $hostLine = $rustInfo | Where-Object { $_ -match '^host: ' } | Select-Object -First 1
            if (-not $hostLine) { throw 'Cannot detect the Rust host target.' }
            $Target = $hostLine.Substring(6)
        }
        Invoke-Checked cargo @('build', '--manifest-path', $manifest, '--locked', '--release',
            '--package', 'winmng-native', '--bin', 'winmng-native', '--target', $Target)
        $executable = if ($Target -like '*-windows-*') { 'winmng-native.exe' } else { 'winmng-native' }
        $binary = Join-Path $env:CARGO_TARGET_DIR "$Target/release/$executable"
        if (-not (Test-Path -LiteralPath $binary)) { throw "Expected executable not found: $binary" }
        Write-Output "Native client: $binary"
        return
    }

    if ($Target -and $Target -ne 'aarch64-linux-android') {
        throw 'The Android package supports aarch64-linux-android.'
    }
    foreach ($tool in @('cargo-apk', 'java', 'keytool')) {
        Get-Command $tool -ErrorAction Stop | Out-Null
    }
    $sdkRoot = Get-FirstEnvironmentValue @('ANDROID_SDK_ROOT', 'ANDROID_HOME')
    $ndkRoot = Get-FirstEnvironmentValue @('ANDROID_NDK_ROOT', 'ANDROID_NDK_PATH', 'ANDROID_NDK_HOME', 'NDK_HOME')
    if (-not $sdkRoot -or -not (Test-Path -LiteralPath $sdkRoot)) {
        throw 'Set ANDROID_HOME to the Android SDK directory.'
    }
    if (-not $ndkRoot -or -not (Test-Path -LiteralPath $ndkRoot)) {
        throw 'Set ANDROID_NDK_HOME to the Android NDK directory.'
    }
    if (-not (Test-Path -LiteralPath (Join-Path $sdkRoot 'platforms/android-35/android.jar'))) {
        throw 'Install Android SDK platform 35: sdkmanager "platforms;android-35"'
    }
    $env:ANDROID_HOME = $sdkRoot
    $env:ANDROID_NDK_ROOT = $ndkRoot
    $buildTools = Get-ChildItem -LiteralPath (Join-Path $sdkRoot 'build-tools') -Directory |
        Where-Object { $_.Name -match '^\d' } | Sort-Object Name -CaseSensitive | Select-Object -Last 1
    if (-not $buildTools) { throw 'Install Android SDK build-tools 35.' }
    $toolSuffix = if ($env:OS -eq 'Windows_NT') { '.exe' } else { '' }
    $signerSuffix = if ($env:OS -eq 'Windows_NT') { '.bat' } else { '' }
    $aapt = Join-Path $buildTools.FullName "aapt$toolSuffix"
    $apksigner = Join-Path $buildTools.FullName "apksigner$signerSuffix"
    $zipalign = Join-Path $buildTools.FullName "zipalign$toolSuffix"
    foreach ($tool in @($aapt, $apksigner, $zipalign)) {
        if (-not (Test-Path -LiteralPath $tool)) { throw "Android build tool not found: $tool" }
    }

    # cargo-apk 0.10.0 has no --locked option. Fetch with Cargo's lock check,
    # package offline, and verify that the independent client lockfile stays intact.
    Invoke-Checked cargo @('fetch', '--manifest-path', $manifest, '--locked', '--target', 'aarch64-linux-android')
    $lockBefore = (Get-FileHash -LiteralPath $lockfile -Algorithm SHA256).Hash
    $oldRustflags = $env:RUSTFLAGS
    $oldEncodedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
    $oldOffline = $env:CARGO_NET_OFFLINE
    try {
        $pageArguments = @('-C', 'link-arg=-Wl,-z,max-page-size=16384', '-C', 'link-arg=-Wl,-z,common-page-size=16384')
        if ($oldEncodedRustflags) {
            if ($oldRustflags) { throw 'Set only one of RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS.' }
            $env:CARGO_ENCODED_RUSTFLAGS = $oldEncodedRustflags + [char]31 + ($pageArguments -join [char]31)
        } else {
            $env:RUSTFLAGS = (@($oldRustflags, ($pageArguments -join ' ')) | Where-Object { $_ }) -join ' '
        }
        $env:CARGO_NET_OFFLINE = 'true'
        Invoke-Checked cargo @('apk', 'build', '--manifest-path', $manifest,
            '--package', 'winmng-native', '--lib', '--target', 'aarch64-linux-android')
    } finally {
        $env:RUSTFLAGS = $oldRustflags
        $env:CARGO_ENCODED_RUSTFLAGS = $oldEncodedRustflags
        $env:CARGO_NET_OFFLINE = $oldOffline
    }
    if ((Get-FileHash -LiteralPath $lockfile -Algorithm SHA256).Hash -ne $lockBefore) {
        throw 'cargo-apk changed client/Cargo.lock; review the lockfile before distributing the APK.'
    }
    $apk = Join-Path $env:CARGO_TARGET_DIR 'debug/apk/winmng-native.apk'
    if (-not (Test-Path -LiteralPath $apk)) { throw "Expected APK not found: $apk" }
    Invoke-Checked $apksigner @('verify', '--verbose', $apk)
    Invoke-Checked $aapt @('dump', 'badging', $apk)
    Write-Output "Signed debug APK: $apk"
} finally {
    Pop-Location
}
