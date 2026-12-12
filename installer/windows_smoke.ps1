# Native, elevated Windows CI only. Uses isolated installation and data folders.
param([Parameter(Mandatory = $true)][string]$Msi)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Installer smoke needs an elevated Windows runner.' }
if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing WinMNG service.' }
$Msi = (Resolve-Path -LiteralPath $Msi).Path
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('winmng-msi-' + [guid]::NewGuid().ToString('N'))
$install = Join-Path $temporary 'Ứng dụng cài thử'
$data = Join-Path $temporary 'Dữ liệu riêng'
$console = Join-Path $temporary 'Console only'
$originalPath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
$installed = $false
New-Item -ItemType Directory -Path $data -Force | Out-Null
# Use a free loopback port, never the owner's configuration/default listener.
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$config = '{"host":"127.0.0.1","port":' + $port + ',"terminal_home":"' + $temporary.Replace('\', '\\') + '"}'
[IO.File]::WriteAllText((Join-Path $data 'config.json'), $config, [Text.UTF8Encoding]::new($false))
[IO.File]::WriteAllText((Join-Path $data 'keep.txt'), 'Preserve on repair/uninstall: tiếng Việt', [Text.UTF8Encoding]::new($false))
function Invoke-Msi([string[]]$Arguments, [string]$Label) {
    $log = Join-Path $temporary ($Label + '.log')
    $process = Start-Process -FilePath msiexec.exe -ArgumentList ($Arguments + @('/qn', '/norestart', '/L*v', ('"' + $log + '"'))) -PassThru -Wait
    if ($process.ExitCode -notin @(0, 3010)) {
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 100 | Write-Output }
        throw "MSI $Label failed: $($process.ExitCode)"
    }
}
function Wait-Http {
    $deadline = [DateTime]::UtcNow.AddSeconds(40)
    do {
        try {
            $response = Invoke-WebRequest -Uri "http://127.0.0.1:$port/login" -TimeoutSec 2
            if ($response.StatusCode -eq 200 -and $response.Content.Contains('name="password"')) { return }
        } catch { }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw 'Service did not serve the embedded login page.'
}
function Assert-Preserved {
    if ([IO.File]::ReadAllText((Join-Path $data 'config.json')) -cne $config) { throw 'MSI changed existing config.' }
    if (-not (Test-Path -LiteralPath (Join-Path $data 'keep.txt'))) { throw 'MSI removed existing user data.' }
}
try {
    Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $data + '"')) 'install-defaults'
    $installed = $true
    $service = Get-CimInstance Win32_Service -Filter "Name='WinMNG'"
    if (-not $service -or $service.StartMode -ne 'Auto' -or $service.StartName -ne 'LocalSystem') { throw 'Default automatic LocalSystem service missing.' }
    if (-not $service.PathName.Contains('--windows-service') -or -not $service.PathName.Contains($data)) { throw 'Service command/root mismatch.' }
    if (-not (Test-Path -LiteralPath (Join-Path $install 'winmng.exe'))) { throw 'Installed executable missing.' }
    if (-not ([Environment]::GetEnvironmentVariable('Path', 'Machine').Split(';').TrimEnd('\') -contains $install.TrimEnd('\'))) { throw 'Default machine PATH entry missing.' }
    Wait-Http
    $css = Invoke-WebRequest -Uri "http://127.0.0.1:$port/static/style.css" -TimeoutSec 5
    if ($css.StatusCode -ne 200 -or -not $css.Content.Contains(':root')) { throw 'Installed service embedded CSS missing.' }
    Assert-Preserved
    Invoke-Msi @('/fa', ('"' + $Msi + '"')) 'repair'
    Wait-Http
    Assert-Preserved
    Stop-Service WinMNG
    (Get-Service WinMNG).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
    Start-Service WinMNG
    Wait-Http
    Invoke-Msi @('/x', ('"' + $Msi + '"')) 'uninstall-service'
    $installed = $false
    if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Uninstall left service registered.' }
    if (Test-Path -LiteralPath (Join-Path $install 'winmng.exe')) { throw 'Uninstall left installed binary.' }
    if ([Environment]::GetEnvironmentVariable('Path', 'Machine') -cne $originalPath) { throw 'Uninstall changed unrelated PATH entries.' }
    Assert-Preserved
    Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $console + '"'), ('DATADIR="' + $data + '"'), 'INSTALLSERVICE=0', 'ADDTOPATH=0') 'install-console'
    $installed = $true
    if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Opt-out still created a service.' }
    if ([Environment]::GetEnvironmentVariable('Path', 'Machine') -cne $originalPath) { throw 'PATH opt-out was ignored.' }
    & (Join-Path $console 'winmng.exe') --help
    if ($LASTEXITCODE -ne 0) { throw 'Installed console binary does not run.' }
    Invoke-Msi @('/x', ('"' + $Msi + '"')) 'uninstall-console'
    $installed = $false
    Assert-Preserved
    Write-Output 'MSI install/repair/service stop-start/uninstall/options smoke passed.'
} finally {
    if ($installed) { Invoke-Msi @('/x', ('"' + $Msi + '"')) 'cleanup' }
    Remove-Item -LiteralPath $temporary -Recurse -Force
}
