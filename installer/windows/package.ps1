# Compatibility entry point: packaging now produces the native MSI.
[CmdletBinding()]
param(
    [ValidateSet('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')]
    [string]$Target = 'x86_64-pc-windows-msvc',
    [string]$Output = (Join-Path $PSScriptRoot 'winmng-windows.msi')
)
$ErrorActionPreference = 'Stop'
$project = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$binary = Join-Path $project "target\$Target\release\winmng.exe"
$manifest = Get-Content -Raw -LiteralPath (Join-Path $project 'Cargo.toml')
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$arch = if ($Target.StartsWith('aarch64')) { 'arm64' } else { 'x64' }
& (Join-Path $PSScriptRoot 'build.ps1') -Binary $binary -Architecture $arch -Version $version -Output $Output
