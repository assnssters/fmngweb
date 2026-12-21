[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Binary,
    [Parameter(Mandatory = $true)][ValidateSet('x64', 'arm64')][string]$Architecture,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Output,
    # Optional: set these MSI properties at install time (msiexec PROPERTY=value)
    # or bake defaults into the package here. WINMNG_PASSWORD is never stored in
    # the package; prefer passing it on the msiexec command line.
    [string]$Password,
    [string]$Relay,
    # Kept for existing build callers; the setup dialog only adds a relay.
    [ValidateSet('add', 'remove', 'none')][string]$RelayMode
)

$ErrorActionPreference = 'Stop'
$wixVersion = '5.0.2'
if ($env:OS -ne 'Windows_NT') { throw 'Building an MSI requires Windows and the .NET 8 SDK.' }
if (-not (Get-Command dotnet -ErrorAction SilentlyContinue)) { throw 'Install the .NET 8 SDK to build this MSI.' }
if ($Version -notmatch '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') { throw 'Version must be a three-part MSI version, for example 2.0.0.' }
$parts = $Version.Split('.')
if ([uint64]$parts[0] -gt 255 -or [uint64]$parts[1] -gt 255 -or [uint64]$parts[2] -gt 65535) { throw 'MSI version components exceed 255.255.65535.' }
$binaryPath = (Resolve-Path -LiteralPath $Binary).Path
if (-not (Test-Path -LiteralPath $binaryPath -PathType Leaf)) { throw 'Binary must name a regular winmng.exe file.' }

# Fail before packaging if the supplied executable does not match this artifact.
$stream = [IO.File]::OpenRead($binaryPath)
try {
    $reader = New-Object IO.BinaryReader($stream)
    if ($reader.ReadUInt16() -ne 0x5A4D) { throw 'Binary is not a Windows PE executable.' }
    $stream.Position = 0x3c
    $offset = $reader.ReadUInt32()
    if ($offset -gt $stream.Length - 6) { throw 'Binary has an invalid PE header.' }
    $stream.Position = $offset
    if ($reader.ReadUInt32() -ne 0x00004550) { throw 'Binary has an invalid PE signature.' }
    $expected = if ($Architecture -eq 'arm64') { 0xAA64 } else { 0x8664 }
    if ($reader.ReadUInt16() -ne $expected) { throw "Binary architecture does not match $Architecture." }
} finally { $stream.Dispose() }

$outputPath = [IO.Path]::GetFullPath($Output)
if ([IO.Path]::GetExtension($outputPath) -ne '.msi') { throw 'Output must end in .msi.' }
if (Test-Path -LiteralPath $outputPath) { throw "Output already exists: $outputPath" }
$outputDirectory = [IO.Path]::GetDirectoryName($outputPath)
New-Item -ItemType Directory -Force -Path $outputDirectory | Out-Null
$stage = Join-Path ([IO.Path]::GetTempPath()) ('winmng-msi-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $stage | Out-Null

# Component GUIDs stay stable for upgrades, and differ between architectures.
# The data ACL component has a new GUID because its keypath changed from the
# old permanent directory to a removable registry marker.
$ids = if ($Architecture -eq 'arm64') {
    @('C4DD44CD-D277-4233-B334-09A7398EF322', 'C1889073-80CE-42A6-9B46-354996937AB0', '7E063FAE-D002-42D1-B83C-B9BF47B054B9', 'AA532202-A030-4F84-8C23-0C79AE447EC4', 'C8536E23-A503-43BA-94F6-928893BA6D6C')
} else {
    @('EC5FB0B5-8A9E-4926-9C74-C4544EEEB1F5', 'D68FAC86-F678-46EB-B2DB-2DDD118F5F7F', '1AA6F813-0621-4702-BCA5-96D56FF24215', '85F795B6-004F-4766-9D7B-11EAECBC1CC7', '80805DB7-B480-42BE-BA3E-7641DDE94995')
}
try {
    # Pin CLI and extension together. The local stage is removed on completion;
    # no installer source, debug database, tools or data are published.
    & dotnet tool install wix --version $wixVersion --tool-path (Join-Path $stage 'tools') --no-cache
    if ($LASTEXITCODE -ne 0) { throw 'Could not install the pinned WiX toolset.' }
    $wix = Join-Path $stage 'tools\wix.exe'
    Push-Location $stage
    try {
        & $wix extension add "WixToolset.UI.wixext/$wixVersion"
        if ($LASTEXITCODE -ne 0) { throw 'Could not install the pinned WiX UI extension.' }
        $other = if ($Architecture -eq 'arm64') { 'x64' } else { 'arm64' }
        $arguments = @(
            'build', (Join-Path $PSScriptRoot 'Product.wxs'), (Join-Path $PSScriptRoot 'UI.wxs'),
            '-arch', $Architecture, '-ext', "WixToolset.UI.wixext/$wixVersion",
            '-culture', 'en-us', '-d', "Binary=$binaryPath", '-d', "Version=$Version",
            '-d', "Architecture=$Architecture", '-d', "OtherArchitecture=$other",
            '-d', "ServiceGuid=$($ids[0])", '-d', "ConsoleGuid=$($ids[1])",
            '-d', "PathGuid=$($ids[2])", '-d', "ChoicesGuid=$($ids[3])", '-d', "DataGuid=$($ids[4])",
            '-intermediatefolder', (Join-Path $stage 'obj'), '-pdbtype', 'none',
            '-o', (Join-Path $stage 'winmng.msi')
        )
        # Optional defaults for the password/relay actions in Product.wxs. They
        # are MSI properties, not new required parameters, and the user can
        # still override them at install time.
        if ($Password) {
            Write-Warning 'A password baked into the MSI is readable by anyone with the package; prefer msiexec WINMNG_PASSWORD=... at install time.'
            $arguments += @('-d', "Password=$Password")
        }
        if ($Relay) { $arguments += @('-d', "Relay=$Relay") }
        # -d RelayMode is no longer used: the dialog only adds a relay and
        # WINMNG_RELAY_MODE is a runtime property.
        & $wix @arguments
        if ($LASTEXITCODE -ne 0) { throw 'WiX MSI compilation or validation failed.' }
    } finally { Pop-Location }
    Move-Item -LiteralPath (Join-Path $stage 'winmng.msi') -Destination $outputPath
    Write-Host "Created $outputPath"
} finally { Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue }
