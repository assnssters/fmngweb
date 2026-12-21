# Native, elevated Windows CI only. Uses isolated installation and data folders.
param(
    [Parameter(Mandatory = $true)][string]$Msi,
    [string]$UpgradeMsi
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Installer smoke needs an elevated Windows runner.' }
if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing WinMNG service.' }
if (Test-Path 'HKLM:\Software\WinMNG\x64') { throw 'Refusing to replace an existing x64 installation.' }
if (Test-Path 'HKLM:\Software\WinMNG\arm64') { throw 'Refusing to replace an existing ARM64 installation.' }
$Msi = (Resolve-Path -LiteralPath $Msi).Path
if ($UpgradeMsi) { $UpgradeMsi = (Resolve-Path -LiteralPath $UpgradeMsi).Path }
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('winmng-msi-' + [guid]::NewGuid().ToString('N'))
$install = Join-Path $temporary 'Ứng dụng cài thử'
$data = Join-Path $temporary 'Dữ liệu riêng'
$console = Join-Path $temporary 'Console only'
$movedInstall = Join-Path $temporary 'Moved install'
$movedData = Join-Path $temporary 'Moved private data'
$originalPath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
$activeMsi = $Msi
$installed = $false
$utf8 = [Text.UTF8Encoding]::new($false)
New-Item -ItemType Directory -Path $data -Force | Out-Null
# Use a free loopback port, never the owner's configuration/default listener.
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$config = '{"host":"127.0.0.1","port":' + $port + ',"terminal_home":"' + $temporary.Replace('\', '\\') + '"}'
$sentinel = 'Preserve on repair/upgrade/uninstall: tiếng Việt'
function Initialize-Data([string]$Folder) {
    New-Item -ItemType Directory -Path $Folder -Force | Out-Null
    [IO.File]::WriteAllText((Join-Path $Folder 'config.json'), $config, $utf8)
    [IO.File]::WriteAllText((Join-Path $Folder 'keep.txt'), $sentinel, $utf8)
}
Initialize-Data $data
function Invoke-Msi([string[]]$Arguments, [string]$Label, [int]$ExpectedExitCode = 0) {
    $log = Join-Path $temporary ($Label + '.log')
    Write-Output ('msiexec ' + ($Arguments -join ' '))
    # /l*v logs the property values, but the password is Hidden so its value
    # never appears in the log; the confirmation is never passed to msiexec.
    $process = Start-Process -FilePath msiexec.exe -ArgumentList ($Arguments + @('/qn', '/norestart', '/L*v', ('"' + $log + '"'))) -PassThru -Wait
    $allowed = if ($ExpectedExitCode) { @($ExpectedExitCode) } else { @(0, 3010) }
    if ($process.ExitCode -notin $allowed) {
        # Show the relevant state, not only the tail: the failure may be a
        # guard that did not fire or a property restored to the wrong value.
        if (Test-Path -LiteralPath $log) {
            # The client session's command line is at the top, the result at the
            # end: print both ends, the relevant properties, and keep the log.
            Get-Content -LiteralPath $log -TotalCount 25 | Write-Output
            Get-Content -LiteralPath $log -Tail 20 | Write-Output
            Select-String -LiteralPath $log -Pattern 'Command Line|Ignoring|PREVIOUS|ADDTOPATH|INSTALLSERVICE|Reject|Return value 3|Doing action: (Default|Restore)' |
                ForEach-Object { Write-Output ($_.Line.Substring(0, [Math]::Min(240, $_.Line.Length))) }
            if (Test-Path -LiteralPath 'artifacts') { Copy-Item -LiteralPath $log -Destination (Join-Path 'artifacts' ('failed-' + $Label + '.log')) -Force }
        }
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
function Assert-Preserved([string]$Folder = $data) {
    # Adding or removing a relay makes the app rewrite config.json (it
    # normalizes the document), so compare the user's settings rather than the
    # exact bytes, and require that no relay was left behind.
    $document = Get-Content -LiteralPath (Join-Path $Folder 'config.json') -Raw | ConvertFrom-Json
    $expected = $config | ConvertFrom-Json
    foreach ($name in @('host', 'port', 'terminal_home')) {
        if ([string]$document.$name -cne [string]$expected.$name) { throw "Changed user setting '$name' in config: $Folder" }
    }
    # StrictMode errors on a missing property; a relay-free config has no
    # "relay" section at all.
    $relay = $document.PSObject.Properties['relay']
    if ($relay -and @($relay.Value.servers).Count -ne 0) { throw "Relay left in config after uninstall: $Folder" }
    if ([IO.File]::ReadAllText((Join-Path $Folder 'keep.txt')) -cne $sentinel) { throw "MSI changed existing user data: $Folder" }
}
function Assert-Private([string]$Folder) {
    $acl = Get-Acl -LiteralPath $Folder
    if (-not $acl.AreAccessRulesProtected) { throw "Service data inherits public permissions: $Folder" }
    $rules = @($acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))
    $allowed = @('S-1-5-18', 'S-1-5-32-544')
    foreach ($rule in $rules) {
        if ($rule.AccessControlType -ne 'Allow' -or $rule.IdentityReference.Value -notin $allowed) { throw "Unexpected service data ACL: $rule" }
    }
    foreach ($sid in $allowed) {
        $full = @($rules | Where-Object {
            $_.IdentityReference.Value -eq $sid -and
            ($_.FileSystemRights -band [Security.AccessControl.FileSystemRights]::FullControl) -eq [Security.AccessControl.FileSystemRights]::FullControl -and
            ($_.InheritanceFlags -band [Security.AccessControl.InheritanceFlags]::ContainerInherit) -ne 0 -and
            ($_.InheritanceFlags -band [Security.AccessControl.InheritanceFlags]::ObjectInherit) -ne 0
        })
        if (-not $full.Count) { throw "Service data lacks inheritable full access for $sid" }
    }
}
function Assert-Path([string]$Folder, [bool]$Enabled) {
    $current = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $entries = @($current.Split(';') | Where-Object { $_.TrimEnd('\') -ieq $Folder.TrimEnd('\') })
    if ($Enabled -and $entries.Count -ne 1) { throw "Expected exactly one managed PATH entry: $Folder" }
    if (-not $Enabled -and $current -cne $originalPath) { throw 'PATH opt-out/uninstall changed unrelated entries.' }
}
function Assert-Service([string]$Folder, [string]$DataFolder) {
    $service = Get-CimInstance Win32_Service -Filter "Name='WinMNG'"
    if (-not $service -or $service.StartMode -ne 'Auto' -or $service.StartName -ne 'LocalSystem') { throw 'Default automatic LocalSystem service missing.' }
    if (-not $service.PathName.Contains('--windows-service') -or -not $service.PathName.Contains($DataFolder) -or -not $service.PathName.Contains($Folder)) { throw 'Service executable/root mismatch.' }
    if (-not (Test-Path -LiteralPath (Join-Path $Folder 'winmng.exe'))) { throw 'Installed executable missing.' }
    Assert-Private $DataFolder
    Wait-Http
    $css = Invoke-WebRequest -Uri "http://127.0.0.1:$port/static/style.css" -TimeoutSec 5
    if ($css.StatusCode -ne 200 -or -not $css.Content.Contains(':root')) { throw 'Installed service embedded CSS missing.' }
    Assert-Preserved $DataFolder
}
function Assert-Console([string]$Folder) {
    if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Opt-out still created a service.' }
    & (Join-Path $Folder 'winmng.exe') --help
    if ($LASTEXITCODE -ne 0) { throw 'Installed console binary does not run.' }
    Assert-Preserved
}
function Assert-RejectedChoiceChanges([string]$Folder, [int]$PathChoice, [int]$ServiceChoice, [string]$Label) {
    foreach ($change in @(@('ADDTOPATH', (1 - $PathChoice)), @('INSTALLSERVICE', (1 - $ServiceChoice)))) {
        $case = $Label + '-reject-' + $change[0]
        # msiexec /f ignores command-line properties (documented by Microsoft),
        # so a repair with changed choices is requested with /i and REINSTALL,
        # which behaves as a repair but keeps the property values.
        Invoke-Msi @('/i', ('"' + $activeMsi + '"'), 'REINSTALL=ALL', 'REINSTALLMODE=amus', ($change[0] + '=' + $change[1])) $case 1603
        $log = Get-Content -LiteralPath (Join-Path $temporary ($case + '.log')) -Raw
        if (-not $log.Contains('Repair keeps the installed PATH and service choices.')) { throw 'Maintenance failed without the expected choice-change guard.' }
        if ($ServiceChoice) { Assert-Service $Folder $data } else { Assert-Console $Folder }
        Assert-Path $Folder ([bool]$PathChoice)
        $keys = @('HKLM:\Software\WinMNG\x64', 'HKLM:\Software\WinMNG\arm64') | Where-Object { Test-Path -LiteralPath $_ }
        if (@($keys).Count -ne 1) { throw 'Maintenance changed installation registration.' }
        $choices = Get-ItemProperty -LiteralPath @($keys)[0]
        if ($choices.Path -cne [string]$PathChoice -or $choices.Service -cne [string]$ServiceChoice) { throw 'Rejected maintenance changed saved choices.' }
        Assert-Preserved
    }
}
function Assert-RepairKeepsRoots([string]$Folder, [int]$PathChoice, [int]$ServiceChoice, [string]$Label) {
    $otherInstall = Join-Path $temporary ($Label + '-ignored-install')
    $otherData = Join-Path $temporary ($Label + '-ignored-data')
    Invoke-Msi @('/fa', ('"' + $activeMsi + '"'), ('INSTALLFOLDER="' + $otherInstall + '"'), ('DATADIR="' + $otherData + '"')) ($Label + '-repair-keeps-roots')
    if ($ServiceChoice) { Assert-Service $Folder $data } else { Assert-Console $Folder }
    Assert-Path $Folder ([bool]$PathChoice)
    Assert-Preserved
    if ((Test-Path -LiteralPath $otherInstall) -or (Test-Path -LiteralPath $otherData)) { throw 'Repair moved installed resources to the supplied directories.' }
    $keys = @('HKLM:\Software\WinMNG\x64', 'HKLM:\Software\WinMNG\arm64') | Where-Object { Test-Path -LiteralPath $_ }
    if (@($keys).Count -ne 1) { throw 'Repair changed installation registration.' }
    $choices = Get-ItemProperty -LiteralPath @($keys)[0]
    if ($choices.InstallFolder.TrimEnd('\') -ine $Folder.TrimEnd('\') -or $choices.DataFolder.TrimEnd('\') -ine $data.TrimEnd('\')) { throw 'Repair changed saved installation/data roots.' }
    if ($choices.Path -cne [string]$PathChoice -or $choices.Service -cne [string]$ServiceChoice) { throw 'Repair changed saved choices.' }
}
function Assert-ServiceStopped {
    if (Get-Service WinMNG -ErrorAction SilentlyContinue) { throw 'Uninstall left service registered.' }
}
function Assert-ServiceRunning {
    $service = Get-Service WinMNG -ErrorAction SilentlyContinue
    if (-not $service) { throw 'Expected the WinMNG service after the update.' }
    $service.WaitForStatus('Running', [TimeSpan]::FromSeconds(30))
    Wait-Http
}
function Get-RelayServers {
    # Compare the relay list itself: config.json also stores the manager host
    # (127.0.0.1 here), so a raw text match is always true and proves nothing.
    $document = Get-Content -LiteralPath (Join-Path $data 'config.json') -Raw | ConvertFrom-Json
    $relay = $document.PSObject.Properties['relay']
    if (-not $relay) { return @() }
    return @($relay.Value.servers)
}
function Assert-RelayAdded([string]$Folder, [string]$Relay) {
    if (-not (Test-Path -LiteralPath (Join-Path $data 'config.json'))) { throw 'Relay install did not keep the data configuration.' }
    $servers = Get-RelayServers
    if (-not ($servers | Where-Object { $_ -match [regex]::Escape($Relay) })) { throw "Relay was not persisted: $Relay (have: $($servers -join ', '))" }
    $keys = @('HKLM:\Software\WinMNG\x64', 'HKLM:\Software\WinMNG\arm64') | Where-Object { Test-Path -LiteralPath $_ }
    $choices = Get-ItemProperty -LiteralPath @($keys)[0]
    if ($choices.RelayMode -ne 'add' -or $choices.RelayUrl -notmatch [regex]::Escape($Relay)) { throw "Relay choice was not persisted for uninstall: mode=$($choices.RelayMode) url=$($choices.RelayUrl)" }
    # The service must still be running after an update/repair replaced files.
    Assert-ServiceRunning
}
function Assert-RelayRemoved([string]$Relay) {
    $servers = Get-RelayServers
    if ($servers | Where-Object { $_ -match [regex]::Escape($Relay) }) { throw "Uninstall left the installer-added relay: $Relay (have: $($servers -join ', '))" }
}
function Remove-Installed([string]$Folder, [string]$Label) {
    Invoke-Msi @('/x', ('"' + $activeMsi + '"')) $Label
    $script:installed = $false
    Assert-ServiceStopped
    if (Test-Path -LiteralPath (Join-Path $Folder 'winmng.exe')) { throw 'Uninstall left installed binary.' }
    Assert-Path $Folder $false
    Assert-Preserved
}
try {
    Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $data + '"')) 'install-defaults'
    $installed = $true
    Assert-Service $install $data
    Assert-Path $install $true
    Assert-RejectedChoiceChanges $install 1 1 'defaults'
    Invoke-Msi @('/fa', ('"' + $Msi + '"')) 'repair'
    Assert-Service $install $data
    Assert-Path $install $true
    Assert-RepairKeepsRoots $install 1 1 'defaults'
    # A password and a relay are applied by the deferred actions. The relay is
    # a loopback relay started for the test so a bare address needs no
    # probing; the password has no length limit.
    $relayPort = 0
    $relayProcess = $null
    try {
        $relayListener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
        $relayListener.Start()
        $relayPort = $relayListener.LocalEndpoint.Port
        $relayListener.Stop()
        $relayProcess = Start-Process -FilePath (Join-Path $install 'winmng.exe') -ArgumentList @('--relay', '--host', '127.0.0.1', '--port', $relayPort, '--root', ('"' + $data + '"')) -PassThru
        $relayDeadline = [DateTime]::UtcNow.AddSeconds(20)
        do {
            try { $probe = Invoke-WebRequest -Uri "http://127.0.0.1:$relayPort/" -TimeoutSec 1; if ($probe.StatusCode -eq 200) { break } } catch { }
            Start-Sleep -Milliseconds 250
        } while ([DateTime]::UtcNow -lt $relayDeadline)
    } catch { $relayProcess = $null }
    $relay = "127.0.0.1:$relayPort"
    $longPassword = 'Pässwörd-' + ('x' * 400)
    try {
        if ($relayProcess) {
            Invoke-Msi @('/i', ('"' + $Msi + '"'), 'REINSTALL=ALL', 'REINSTALLMODE=amus', ('WINMNG_PASSWORD="' + $longPassword + '"'), ('WINMNG_RELAY="' + $relay + '"'), 'WINMNG_RELAY_MODE=add') 'update-password-relay'
            Assert-ServiceRunning
            Assert-RelayAdded $install $relay
        } else {
            # Still exercise the password action (no relay needed for that).
            Invoke-Msi @('/i', ('"' + $Msi + '"'), 'REINSTALL=ALL', 'REINSTALLMODE=amus', ('WINMNG_PASSWORD="' + $longPassword + '"')) 'update-password'
            Assert-ServiceRunning
        }
        Invoke-Msi @('/fa', ('"' + $Msi + '"')) 'repair-after-password'
        Assert-ServiceRunning
        Invoke-Msi @('/x', ('"' + $Msi + '"')) 'uninstall-password'
        $installed = $false
        Assert-ServiceStopped
        if ($relayProcess) { Assert-RelayRemoved $relay }
        Assert-Preserved
    } finally {
        if ($relayProcess -and -not $relayProcess.HasExited) { Stop-Process -Id $relayProcess.Id -Force }
        $relayProcess = $null
    }
    Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $data + '"')) 'reinstall-after-password'
    $installed = $true
    Assert-Service $install $data
    Stop-Service WinMNG
    (Get-Service WinMNG).WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
    Start-Service WinMNG
    Wait-Http
    if ($UpgradeMsi) {
        Invoke-Msi @('/i', ('"' + $UpgradeMsi + '"')) 'upgrade-restores-defaults'
        $activeMsi = $UpgradeMsi
        Assert-Service $install $data
        Assert-Path $install $true
        Invoke-Msi @('/fa', ('"' + $activeMsi + '"')) 'repair-upgrade'
        Assert-Service $install $data
        # The upgrade product stays installed and is newer than $Msi, so the
        # older package below would be rejected ("A newer WinMNG is already
        # installed"). Remove it first; the data root is kept.
        Remove-Installed $install 'uninstall-after-upgrade'
    }
    if ($relayProcess) { Stop-Process -Id $relayProcess.Id -Force; $relayProcess = $null }
    # All independent combinations; repair and upgrade must restore explicit 0.
    foreach ($choice in @(@(0, 0), @(1, 0), @(0, 1))) {
        $pathChoice = $choice[0]
        $serviceChoice = $choice[1]
        $label = "options-path$pathChoice-service$serviceChoice"
        Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $console + '"'), ('DATADIR="' + $data + '"'), "INSTALLSERVICE=$serviceChoice", "ADDTOPATH=$pathChoice") $label
        $activeMsi = $Msi
        $installed = $true
        if ($serviceChoice) { Assert-Service $console $data } else { Assert-Console $console }
        Assert-Path $console ([bool]$pathChoice)
        Assert-RejectedChoiceChanges $console $pathChoice $serviceChoice $label
        Invoke-Msi @('/fa', ('"' + $activeMsi + '"')) ($label + '-repair')
        if ($serviceChoice) { Assert-Service $console $data } else { Assert-Console $console }
        Assert-Path $console ([bool]$pathChoice)
        Assert-RepairKeepsRoots $console $pathChoice $serviceChoice $label
        if ($UpgradeMsi) {
            Invoke-Msi @('/i', ('"' + $UpgradeMsi + '"')) ($label + '-upgrade')
            $activeMsi = $UpgradeMsi
            if ($serviceChoice) { Assert-Service $console $data } else { Assert-Console $console }
            Assert-Path $console ([bool]$pathChoice)
        }
        Remove-Installed $console ($label + '-uninstall')
    }
    if ($UpgradeMsi) {
        # Protect a NEW root on upgrade and reinstall, including a
        # caller-provided directory that already exists.
        Initialize-Data $movedData
        Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $data + '"'), 'ADDTOPATH=0') 'before-move'
        $activeMsi = $Msi
        $installed = $true
        Assert-Service $install $data
        Invoke-Msi @('/i', ('"' + $UpgradeMsi + '"'), ('INSTALLFOLDER="' + $movedInstall + '"'), ('DATADIR="' + $movedData + '"'), 'ADDTOPATH=1') 'upgrade-moves-roots'
        $activeMsi = $UpgradeMsi
        Assert-Service $movedInstall $movedData
        Assert-Path $movedInstall $true
        Assert-Preserved
        if (Test-Path -LiteralPath (Join-Path $install 'winmng.exe')) { throw 'Upgrade left the old executable.' }
        Remove-Installed $movedInstall 'uninstall-moved'
        Assert-Preserved $movedData
        Assert-Private $movedData
        $reinstalledData = Join-Path $temporary 'Reinstalled private data'
        Initialize-Data $reinstalledData
        Invoke-Msi @('/i', ('"' + $Msi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $reinstalledData + '"'), 'ADDTOPATH=0') 'reinstall-new-data-root'
        $activeMsi = $Msi
        $installed = $true
        Assert-Service $install $reinstalledData
        Assert-Path $install $false
        Remove-Installed $install 'uninstall-reinstalled'
        Assert-Preserved $reinstalledData
        Assert-Preserved $movedData
    }
    Write-Output 'MSI install/repair/service/uninstall/all options smoke passed.'
    if ($UpgradeMsi) { Write-Output 'MSI major upgrades, restored opt-outs and changed-root ACL smoke passed.' }
} catch {
    # Print isolated test logs when a native assertion fails; no private data.
    Get-ChildItem -LiteralPath $temporary -Filter '*.log' | ForEach-Object {
        Write-Output ("Installer log: " + $_.Name)
        Get-Content -LiteralPath $_.FullName -Tail 100 | Write-Output
    }
    throw
} finally {
    if ($relayProcess -and -not $relayProcess.HasExited) { Stop-Process -Id $relayProcess.Id -Force }
    if ($installed) {
        try { Invoke-Msi @('/x', ('"' + $activeMsi + '"')) 'cleanup' }
        catch {
            Write-Output "Cleanup failed; isolated installation and logs retained at $temporary"
            throw
        }
    }
    Remove-Item -LiteralPath $temporary -Recurse -Force
}
