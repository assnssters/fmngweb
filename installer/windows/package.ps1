[CmdletBinding()]
param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$Output = (Join-Path $PSScriptRoot "winmng-windows.zip")
)
$ErrorActionPreference = "Stop"
$project = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$binary = Join-Path $project "target\$Target\release\winmng.exe"
if (-not (Test-Path -LiteralPath $binary)) { throw "Build first: $binary" }
$stage = Join-Path ([IO.Path]::GetTempPath()) ("winmng-package-" + [guid]::NewGuid())
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -LiteralPath $binary -Destination (Join-Path $stage "winmng.exe")
Copy-Item -LiteralPath (Join-Path $PSScriptRoot "install-service.ps1") -Destination $stage
Copy-Item -LiteralPath (Join-Path $PSScriptRoot "uninstall-service.ps1") -Destination $stage
if (Test-Path -LiteralPath $Output) { Remove-Item -Force $Output }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $Output -CompressionLevel Optimal
Remove-Item -Recurse -Force $stage
Write-Host "Created $Output"
