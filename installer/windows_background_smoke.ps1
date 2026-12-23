# Native, elevated Windows only. Never run this against a real installation.
# Default: CMD exit only. -FromShell: helper checks ConPTY DELETE during update.
# -FreshInstall: no baseline; exercise explicit Unicode DATADIR and MSI defaults.
param(
    [Parameter(Mandatory = $true)][string]$Binary,
    [Parameter(Mandatory = $true)][string]$Msi,
    [string]$PreviousMsi,
    [switch]$FromShell,
    [switch]$FreshInstall
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($FreshInstall -and ($PSBoundParameters.ContainsKey('PreviousMsi') -or $PSBoundParameters.ContainsKey('FromShell'))) { throw '-FreshInstall cannot be combined with -PreviousMsi or -FromShell.' }
if ($env:OS -ne 'Windows_NT') { throw 'Background MSI smoke requires native Windows; do not run installs on Linux.' }
if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell to check the native WinMNG registration.' }
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Background MSI smoke requires an already elevated shell.' }
if (Get-Service -Name WinMNG, 'WinMNGUpdate-*' -ErrorAction SilentlyContinue) { throw 'Refusing to replace an existing WinMNG or update-worker service.' }
foreach ($view in @([Microsoft.Win32.RegistryView]::Registry64, [Microsoft.Win32.RegistryView]::Registry32)) {
    $hive = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, $view)
    try {
        $key = $hive.OpenSubKey('Software\WinMNG')
        if ($key) { $key.Dispose(); throw "Refusing an existing WinMNG registry key ($view)." }
    } finally { $hive.Dispose() }
}
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$Msi = (Resolve-Path -LiteralPath $Msi).Path
if ($PreviousMsi) { $PreviousMsi = (Resolve-Path -LiteralPath $PreviousMsi).Path }
if ($FromShell) {
    # Resolve dependencies before installing the baseline. Never fall back to
    # CMD if the native Shell helper is missing or cannot run.
    $shellHelper = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..\tests\windows_msi_shell_smoke.cjs'))
    if (-not (Test-Path -LiteralPath $shellHelper -PathType Leaf)) { throw '-FromShell requires tests/windows_msi_shell_smoke.cjs.' }
    # Hosted runners can have both setup-node and the system Node on PATH.
    # Match normal command resolution; Start-Process requires a single path.
    $node = (Get-Command node -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
}

function Get-PackageIdentity([string]$File) {
    $installer = New-Object -ComObject WindowsInstaller.Installer
    $database = $null
    try {
        $database = $installer.OpenDatabase($File, 0)
        $identity = [ordered]@{}
        foreach ($name in @('ProductName', 'ProductCode', 'ProductVersion', 'UpgradeCode')) {
            $query = $database.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''' + $name + '''')
            $record = $null
            try {
                # Some COM interop versions emit method return values. Only
                # the final identity object may reach the success pipeline.
                [void]$query.Execute()
                $record = $query.Fetch()
                if (-not $record) { throw "Missing MSI property $name in $File" }
                $identity[$name] = [string]$record.StringData(1)
            } finally {
                if ($record) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($record) }
                [void]$query.Close()
                [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($query)
            }
        }
        $summary = $database.SummaryInformation(0)
        try { $identity.Architecture = ([string]$summary.Property(7)).Split(';')[0] }
        finally { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($summary) }
        if ($identity.ProductName -cne 'WinMNG' -or $identity.UpgradeCode -ine '{57E9B911-2C44-49B3-A1E5-9CC639865016}') { throw "Not a supported WinMNG MSI: $File" }
        if ($identity.ProductCode -notmatch '^\{[0-9a-fA-F-]{36}\}$') { throw "Invalid MSI product code: $File" }
        return [pscustomobject]$identity
    } finally {
        if ($database) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database) }
        [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer)
    }
}
function Assert-PackageIdentity($Identity) {
    $items = @($Identity)
    if ($items.Count -ne 1 -or $items[0] -isnot [pscustomobject]) { throw 'MSI identity reader must return exactly one identity object, without COM method output.' }
    foreach ($name in @('ProductName', 'ProductCode', 'ProductVersion', 'UpgradeCode', 'Architecture')) {
        $property = $items[0].PSObject.Properties[$name]
        if (-not $property -or $property.Value -isnot [string] -or [string]::IsNullOrWhiteSpace($property.Value)) { throw "MSI identity reader returned a missing or invalid property: $name" }
    }
}
$newPackage = Get-PackageIdentity $Msi
Assert-PackageIdentity $newPackage
$baselinePackage = $null
if (-not $FreshInstall) {
    $baselineMsi = if ($PreviousMsi) { $PreviousMsi } else { $Msi }
    $baselinePackage = Get-PackageIdentity $baselineMsi
    Assert-PackageIdentity $baselinePackage
    if ($PreviousMsi -and [version]$baselinePackage.ProductVersion -ge [version]$newPackage.ProductVersion) { throw '-PreviousMsi must be older than -Msi to test a real major upgrade.' }
    if ([version]$baselinePackage.ProductVersion -lt [version]'2.0.1') { throw 'Saved-choice compatibility requires an MSI baseline of v2.0.1 or later.' }
    if ($baselinePackage.Architecture -ine $newPackage.Architecture) { throw 'Baseline and update MSI architectures must match.' }
}
$versionOutput = (& $Binary --version 2>&1 | Out-String).Trim()
if ($LASTEXITCODE -ne 0 -or $versionOutput -notmatch '(?:^|\s)(\d+\.\d+\.\d+)(?:\s|$)') { throw "The new standalone binary did not report a version: $versionOutput" }
if ([version]$Matches[1] -ne [version]$newPackage.ProductVersion) { throw '-Binary must be the new version packaged in -Msi, not the old installed executable.' }

$owner = [guid]::NewGuid().ToString('N')
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('winmng-background-msi-' + $owner)
$install = if ($FreshInstall) { Join-Path ([Environment]::GetFolderPath([Environment+SpecialFolder]::ProgramFiles)) 'WinMNG' } else { Join-Path $temporary 'Ứng dụng cài thử' }
$data = Join-Path $temporary 'Dữ liệu riêng'
$updateLog = $null
$stdout = Join-Path $temporary $(if ($FromShell) { 'shell.stdout.json' } else { 'cmd.stdout.txt' })
$stderr = Join-Path $temporary $(if ($FromShell) { 'shell.stderr.txt' } else { 'cmd.stderr.txt' })
$programData = [Environment]::GetFolderPath([Environment+SpecialFolder]::CommonApplicationData)
$defaultData = Join-Path $programData 'WinMNG'
$existingStages = @(Get-ChildItem -LiteralPath $programData -Directory -Filter 'WinMNG-update-*' | ForEach-Object { $_.FullName })
$originalPath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
if ($FreshInstall) {
    # The MSI owns its default executable location, but must use only our new
    # --root for data. Refuse existing default trees even without registration.
    foreach ($folder in @($install, $defaultData)) {
        if (Test-Path -LiteralPath $folder) { throw "Refusing a pre-existing fresh-install default directory: $folder" }
    }
    if ($null -eq $originalPath -or @($originalPath.Split(';') | Where-Object { $_.Trim().Trim('"').TrimEnd('\') -ieq $install.TrimEnd('\') }).Count) { throw 'Fresh smoke requires a defined machine PATH without a pre-existing WinMNG entry.' }
}
$utf8 = [Text.UTF8Encoding]::new($false)
$fixtureBytes = @{}
$stage = $null
$statusPath = $null
$command = $null
$before = $null
New-Item -ItemType Directory -Path $data -Force | Out-Null
[IO.File]::WriteAllText((Join-Path $temporary '.winmng-background-smoke-owner'), $owner, $utf8)

function Invoke-Msi([string[]]$Arguments, [string]$Label) {
    $log = Join-Path $temporary ($Label + '.log')
    $process = Start-Process -FilePath msiexec.exe -ArgumentList ($Arguments + @('/qn', '/norestart', '/L*v', ('"' + $log + '"'))) -PassThru -Wait
    if ($process.ExitCode -notin @(0, 3010, 1641)) { throw "MSI $Label failed with $($process.ExitCode); log: $log" }
}
function Write-Fixture([string]$Relative, [string]$Text) {
    $file = Join-Path $data $Relative
    New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($file)) -Force | Out-Null
    [IO.File]::WriteAllText($file, $Text, $utf8)
    $script:fixtureBytes[$Relative] = [IO.File]::ReadAllBytes($file)
}
function Assert-Fixtures {
    foreach ($relative in $fixtureBytes.Keys) {
        $file = Join-Path $data $relative
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) { throw "Fixture disappeared: $relative" }
        $actual = [IO.File]::ReadAllBytes($file)
        $expected = $fixtureBytes[$relative]
        if ($actual.Length -ne $expected.Length -or [Convert]::ToBase64String($actual) -cne [Convert]::ToBase64String($expected)) { throw "Fixture changed byte-for-byte: $relative" }
    }
}
function Get-Choices {
    $keys = @('HKLM:\Software\WinMNG\x64', 'HKLM:\Software\WinMNG\arm64') | Where-Object { Test-Path -LiteralPath $_ }
    if (@($keys).Count -ne 1) { throw 'Expected exactly one native WinMNG installation registration.' }
    $values = Get-ItemProperty -LiteralPath @($keys)[0]
    $result = [ordered]@{ RegistryPath = [string]@($keys)[0] }
    foreach ($name in @('InstallFolder', 'DataFolder', 'Service', 'Path', 'RelayUrl', 'RelayMode')) {
        if (-not $values.PSObject.Properties[$name]) { throw "Saved MSI choice missing: $name" }
        $result[$name] = [string]$values.$name
    }
    return [pscustomobject]$result
}
function Assert-OwnedChoices($Choices) {
    if ($Choices.InstallFolder.TrimEnd('\') -ine $install.TrimEnd('\') -or $Choices.DataFolder.TrimEnd('\') -ine $data.TrimEnd('\')) { throw 'Installation/data root is not owned by this smoke; refusing cleanup.' }
    $expectedPathChoice = if ($FreshInstall) { '1' } else { '0' }
    if ($Choices.Service -cne '1' -or $Choices.Path -cne $expectedPathChoice) { throw 'The saved service/PATH choices changed.' }
    $currentPath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    if ($FreshInstall) {
        $entries = @($currentPath.Split(';'))
        $ownedEntries = @($entries | Where-Object { $_.Trim().Trim('"').TrimEnd('\') -ieq $install.TrimEnd('\') })
        if ($ownedEntries.Count -ne 1) { throw 'Fresh MSI must add exactly one owned machine PATH entry.' }
        $unrelatedEntries = @($entries | Where-Object { $_.Trim().Trim('"').TrimEnd('\') -ine $install.TrimEnd('\') })
        if (($unrelatedEntries -join ';').TrimEnd(';') -cne $originalPath.TrimEnd(';')) { throw 'Fresh MSI changed unrelated machine PATH entries; cleanup will not restore them.' }
        if ($Choices.RelayUrl -cne '' -or $Choices.RelayMode -cne 'none') { throw 'Fresh MSI unexpectedly persisted relay choices.' }
        if (Test-Path -LiteralPath $defaultData) { throw 'Fresh MSI wrote to the default data root instead of only the requested DATADIR.' }
    } elseif ($currentPath -cne $originalPath) { throw 'PATH opt-out changed the machine PATH; it will not be overwritten by cleanup.' }
}
function Wait-Login {
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    do {
        try {
            $response = Invoke-WebRequest -UseBasicParsing -Uri "$base/login" -TimeoutSec 2
            if ($response.StatusCode -eq 200 -and $response.Content.Contains('name="password"')) { return }
        } catch { }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw 'The isolated service did not serve its embedded login page.'
}
function Assert-ServiceLogin {
    $service = Get-Service -Name WinMNG
    $service.WaitForStatus('Running', [TimeSpan]::FromSeconds(30))
    $details = Get-CimInstance Win32_Service -Filter "Name='WinMNG'"
    if ($details.StartName -ne 'LocalSystem' -or $details.StartMode -ne 'Auto' -or -not $details.PathName.Contains($install) -or -not $details.PathName.Contains($data)) { throw 'The running service has an unexpected account, binary or root.' }
    Wait-Login
    $session = New-Object Microsoft.PowerShell.Commands.WebRequestSession
    $null = Invoke-WebRequest -UseBasicParsing -Uri "$base/login" -Method Post -Body @{ password = $password } -WebSession $session -TimeoutSec 90
    $cookie = $session.Cookies.GetCookies([uri]$base)['winmng_session']
    if (-not $cookie -or -not $cookie.Value) { throw 'Fixture password did not authenticate after service startup.' }
    $authenticated = Invoke-WebRequest -UseBasicParsing -Uri "$base/api/modules/list" -WebSession $session -TimeoutSec 15
    if ($authenticated.StatusCode -ne 200 -or -not $authenticated.Content.Contains('background-smoke')) { throw 'Authenticated module listing did not preserve the fixture module.' }
}
function Read-Status {
    if (-not $statusPath -or -not (Test-Path -LiteralPath $statusPath)) { return $null }
    # A replacement can race a read. Only retry unreadable/partial snapshots;
    # a successfully parsed but invalid state/schema is always a hard failure.
    try { $document = [IO.File]::ReadAllText($statusPath) | ConvertFrom-Json }
    catch { return $null }
    foreach ($name in @('state', 'msi_exit_code', 'reboot_required', 'error')) {
        if (-not $document.PSObject.Properties[$name]) { throw "Status field missing: $name" }
    }
    if ($document.state -notin @('queued', 'installing', 'restarting', 'completed', 'failed')) { throw "Invalid update state: $($document.state)" }
    if ($document.reboot_required -isnot [bool]) { throw 'reboot_required must be a JSON boolean.' }
    if ($null -ne $document.msi_exit_code -and $document.msi_exit_code -isnot [int] -and $document.msi_exit_code -isnot [long]) { throw 'msi_exit_code must be an integer or null.' }
    if ($null -ne $document.error -and $document.error -isnot [string]) { throw 'error must be a string or null.' }
    if ($document.state -eq 'failed') { throw "Background update failed: $($document.error); MSI code: $($document.msi_exit_code); log: $updateLog" }
    return $document
}
function Invoke-ShellUpdate {
    $inheritedPassword = [Environment]::GetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', 'Process')
    try {
        # Only this process and its child receive the synthetic fixture secret;
        # never set a user/machine environment variable or pass it on the CLI.
        [Environment]::SetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', $password, 'Process')
        $arguments = @($shellHelper, $base, $Binary, $Msi) | ForEach-Object { '"' + $_ + '"' }
        $process = Start-Process -FilePath $node -ArgumentList $arguments -WorkingDirectory $temporary -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
        if (-not $process.WaitForExit(720000)) { throw "Shell helper did not finish within 12 minutes (PID $($process.Id)); installation may still be active." }
        if ($process.ExitCode -ne 0) { throw "Shell helper failed with exit code $($process.ExitCode); PTY DELETE or update verification did not pass." }
    } finally {
        if ($null -eq $inheritedPassword) {
            [Environment]::SetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', [NullString]::Value, 'Process')
        } else { [Environment]::SetEnvironmentVariable('WINMNG_MSI_SMOKE_PASSWORD', $inheritedPassword, 'Process') }
    }
    $receipt = [IO.File]::ReadAllText($stdout) | ConvertFrom-Json
    foreach ($name in @('statusPath', 'status', 'beforeClose')) {
        if (-not $receipt -or -not $receipt.PSObject.Properties[$name]) { throw "Shell helper receipt field missing: $name" }
    }
    if ($receipt.statusPath -isnot [string] -or -not $receipt.status -or -not $receipt.status.PSObject.Properties['state'] -or $receipt.status.state -cne 'completed') { throw 'Shell helper did not report a completed update.' }
    if (-not $receipt.beforeClose -or -not $receipt.beforeClose.PSObject.Properties['state'] -or $receipt.beforeClose.state -notin @('queued', 'installing', 'restarting')) { throw 'Shell helper did not report a nonterminal before-close observation.' }
    # The helper itself must require DELETE 200 while status is nonterminal;
    # a service restart/disconnection is not a substitute for that assertion.
    return $receipt
}
function Get-OwnedWorker {
    # The SCM service is deliberately marked for deletion while running;
    # OpenService/Win32_Service can already refuse to reopen it. Verify the
    # exact staged process, SYSTEM owner and SCM parent rather than relying on
    # the continued availability of its service configuration handle.
    return @(Get-CimInstance Win32_Process -Filter "Name='worker.exe'" | Where-Object {
        $_.ExecutablePath -and [IO.Path]::GetDirectoryName($_.ExecutablePath) -ieq $stage
    })
}
function Remove-OwnedEmptyRegistryContainer([string]$OwnedKey) {
    # Preflight required this container to be absent. Never remove new values
    # or subkeys another installation could have created during the test.
    if (Test-Path -LiteralPath $OwnedKey) {
        $key = Get-Item -LiteralPath $OwnedKey
        try { $empty = $key.SubKeyCount -eq 0 -and $key.ValueCount -eq 0 }
        finally { $key.Close() }
        if (-not $empty) { throw 'Uninstall left owned architecture registration contents; refusing removal.' }
        Remove-Item -LiteralPath $OwnedKey
    }
    if (Test-Path -LiteralPath 'HKLM:\Software\WinMNG') {
        $key = Get-Item -LiteralPath 'HKLM:\Software\WinMNG'
        try { $empty = $key.SubKeyCount -eq 0 -and $key.ValueCount -eq 0 }
        finally { $key.Close() }
        if (-not $empty) { throw 'Uninstall left WinMNG registry contents; refusing recursive removal.' }
        Remove-Item -LiteralPath 'HKLM:\Software\WinMNG'
    }
}

try {
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { $port = $listener.LocalEndpoint.Port } finally { $listener.Stop() }
    $base = "http://127.0.0.1:$port"
    $relay = 'http://127.0.0.1:1'
    $config = [ordered]@{
        host = '127.0.0.1'; port = $port; terminal_home = $temporary
        relay = @{ servers = @($relay); token = ('synthetic-relay-' + $owner) }
        remote_desktop = @{ fps = 17; quality = 67; allow_input = $false }
    } | ConvertTo-Json -Depth 5
    Write-Fixture 'config.json' ($config + "`r`n")
    Write-Fixture 'winmng_client_id.txt' ('smoke-' + $owner + "`r`n")
    Write-Fixture 'svtwinmng\svtwinmng_state.json' ('{"clients":{},"synthetic_fixture":"' + $owner + '"}' + "`r`n")
    Write-Fixture 'modules\background-smoke\manifest.json' '{"id":"background-smoke","name":"Background MSI fixture","version":"1.0.0","entry":"gui.html","ui":{"html":"<p>Preserve fixture</p>"}}'
    Write-Fixture 'modules\background-smoke\module_config.json' ('{"preserve":"' + $owner + '","enabled":false}' + "`r`n")
    Write-Fixture 'modules\background-smoke\gui.html' '<!doctype html><p>Preserve: tiếng Việt</p>'
    $moduleData = Join-Path $data 'modules\background-smoke\data\keep.bin'
    New-Item -ItemType Directory -Path ([IO.Path]::GetDirectoryName($moduleData)) -Force | Out-Null
    [IO.File]::WriteAllBytes($moduleData, [byte[]](0..255))
    $fixtureBytes['modules\background-smoke\data\keep.bin'] = [IO.File]::ReadAllBytes($moduleData)
    $password = 'synthetic-smoke-' + $owner
    $passwordOutput = (& $Binary --root $data --setpass $password 2>&1 | Out-String)
    if ($LASTEXITCODE -ne 0) { throw "Failed to initialize the isolated fixture password: $passwordOutput" }
    $fixtureBytes['pass.hash'] = [IO.File]::ReadAllBytes((Join-Path $data 'pass.hash'))

    if (-not $FreshInstall) {
        # Explicit URL + mode=none saves a nonempty relay choice without calling
        # a relay setter or rewriting the deliberately formatted config fixture.
        Invoke-Msi @('/i', ('"' + $baselineMsi + '"'), ('INSTALLFOLDER="' + $install + '"'), ('DATADIR="' + $data + '"'), 'ADDTOPATH=0', 'INSTALLSERVICE=1', 'WINMNG_PASSWORD=""', ('WINMNG_RELAY="' + $relay + '"'), 'WINMNG_RELAY_MODE=none') 'baseline-install'
        $before = Get-Choices
        Assert-OwnedChoices $before
        if ($before.RelayUrl -cne $relay -or $before.RelayMode -cne 'none') { throw 'Baseline did not persist the requested relay choices.' }
        $before | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temporary 'choices-before.json') -Encoding UTF8
        Assert-ServiceLogin
    }
    Assert-Fixtures

    $clock = [Diagnostics.Stopwatch]::StartNew()
    if ($FromShell) {
        # This is the baseline -> new update, not another /i after CMD updated it.
        $receipt = Invoke-ShellUpdate
        $statusPath = $receipt.statusPath
    } else {
        # CMD expands % even inside quotes. Reject it instead of accidentally
        # testing a different path; /v:off also disables delayed ! expansion.
        $cmdPaths = @($Binary, $Msi)
        if ($FreshInstall) { $cmdPaths += $data }
        foreach ($file in $cmdPaths) {
            if ($file -match '[%"\r\n]') { throw "CMD smoke does not accept percent, quote or newline in paths: $file" }
        }
        $rootArgument = if ($FreshInstall) { ' --root "' + $data + '"' } else { '' }
        $arguments = '/d /v:off /s /c ""' + $Binary + '" --install-msi "' + $Msi + '"' + $rootArgument + '"'
        $inheritedContext = [Environment]::GetEnvironmentVariable('WINMNG_INSTALL_CONTEXT', 'Process')
        try {
            # Test ordinary elevated CMD, not an unrelated outer WinMNG Shell's
            # inherited console handoff.
            [Environment]::SetEnvironmentVariable('WINMNG_INSTALL_CONTEXT', [NullString]::Value, 'Process')
            $command = Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\cmd.exe') -ArgumentList $arguments -WorkingDirectory $temporary -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
        } finally {
            if ($null -eq $inheritedContext) {
                [Environment]::SetEnvironmentVariable('WINMNG_INSTALL_CONTEXT', [NullString]::Value, 'Process')
            } else { [Environment]::SetEnvironmentVariable('WINMNG_INSTALL_CONTEXT', $inheritedContext, 'Process') }
        }
        if (-not $command.WaitForExit(90000)) { throw "CMD parent did not return within 90 seconds (PID $($command.Id)); installation may still be active." }
        if ($command.ExitCode -ne 0) { throw "New standalone --install-msi command failed: $($command.ExitCode)" }
        $output = [IO.File]::ReadAllText($stdout)
        $statusLines = @([regex]::Matches($output, '(?m)^Status: ([^\r\n]+)\r?$'))
        $logLines = @([regex]::Matches($output, '(?m)^MSI log: ([^\r\n]+)\r?$'))
        if ($statusLines.Count -ne 1 -or $logLines.Count -ne 1) { throw 'Expected exactly one Status and one MSI log line from the command.' }
        $statusPath = $statusLines[0].Groups[1].Value
        $reportedLog = $logLines[0].Groups[1].Value
    }
    $clock.Stop()
    if ($statusPath -notmatch '^[A-Za-z]:\\') { throw 'Status must be an absolute native Windows path.' }
    $stage = [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($statusPath))
    if ([IO.Path]::GetFileName($statusPath) -cne 'status.json' -or [IO.Path]::GetDirectoryName($stage).TrimEnd('\') -ine $programData.TrimEnd('\') -or [IO.Path]::GetFileName($stage) -notmatch '^WinMNG-update-[a-zA-Z0-9-]+$' -or $stage -in $existingStages) { throw "Status is not in a new owned ProgramData update directory: $statusPath" }
    if ($FromShell) { $reportedLog = Join-Path $stage 'msi.log' }
    if ($reportedLog -notmatch '^[A-Za-z]:\\') { throw 'MSI log must be an absolute native Windows path.' }
    $updateLog = [IO.Path]::GetFullPath($reportedLog)
    if ([IO.Path]::GetDirectoryName($updateLog) -ine $stage -or [IO.Path]::GetFileName($updateLog) -cne 'msi.log') { throw 'MSI log must remain inside the private worker staging directory.' }

    $state = Read-Status
    if (-not $FromShell) {
        if (-not $state -or $state.state -eq 'completed') { throw 'CMD exited, but no live asynchronous update was observed; this is not a background-handoff pass.' }
        $workers = @(Get-OwnedWorker)
        if ($workers.Count -ne 1 -or $workers[0].SessionId -ne 0) { throw 'The independent session-0 update worker was not running after CMD exited.' }
        $workerOwner = Invoke-CimMethod -InputObject $workers[0] -MethodName GetOwnerSid
        $workerParent = Get-CimInstance Win32_Process -Filter ("ProcessId=" + $workers[0].ParentProcessId)
        if ($workerOwner.ReturnValue -ne 0 -or $workerOwner.Sid -cne 'S-1-5-18' -or -not $workerParent -or $workerParent.Name -ine 'services.exe') { throw 'The staged worker is not owned by LocalSystem and parented by the Service Control Manager.' }
        Write-Output ("CMD returned in {0:N2}s while state={1}; SYSTEM/SCM worker PID={2}. This does not verify PTY closure." -f $clock.Elapsed.TotalSeconds, $state.state, $workers[0].ProcessId)
        $deadline = [DateTime]::UtcNow.AddMinutes(10)
        do {
            $state = Read-Status
            if ($state -and $state.state -eq 'completed') { break }
            Start-Sleep -Milliseconds 200
        } while ([DateTime]::UtcNow -lt $deadline)
    } elseif (-not $state -or $state.state -ne 'completed') {
        throw 'Shell helper returned without an on-disk completed status.'
    }
    if (-not $state -or $state.state -ne 'completed') { throw "Update did not reach completed; status: $statusPath" }
    if ($null -eq $state.msi_exit_code -or $state.msi_exit_code -notin @(0, 3010, 1641) -or $null -ne $state.error) { throw 'Completed status has an invalid MSI exit code or non-null error.' }
    if ($state.reboot_required -ne ($state.msi_exit_code -in @(3010, 1641))) { throw 'Completed status has an inconsistent reboot_required flag.' }
    if (-not (Test-Path -LiteralPath $updateLog -PathType Leaf)) { throw 'The MSI diagnostic log is missing.' }
    $state | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temporary 'completed-status.json') -Encoding UTF8
    $workerDeadline = [DateTime]::UtcNow.AddSeconds(30)
    # Preflight refused all update services. A leftover/concurrent worker is
    # unsafe for cleanup, even when the completed Shell receipt has no plan.
    while ((Get-Service -Name 'WinMNGUpdate-*' -ErrorAction SilentlyContinue) -or @(Get-OwnedWorker).Count) {
        if ([DateTime]::UtcNow -ge $workerDeadline) { throw 'Completed update did not remove its temporary worker service.' }
        Start-Sleep -Milliseconds 100
    }
    if (@(Get-ChildItem -LiteralPath $stage -Recurse -File -Filter '*.msi').Count) { throw 'Completed worker retained the staged MSI.' }
    if (Test-Path -LiteralPath (Join-Path $stage 'plan.json')) { throw 'Completed worker retained its private update plan.' }
    if (-not @(Get-ChildItem -LiteralPath $stage -File -Filter '*.exe').Count) { throw 'Completed worker did not retain its staged diagnostic executable.' }
    $after = Get-Choices
    $after | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $temporary 'choices-after.json') -Encoding UTF8
    Assert-OwnedChoices $after
    if (-not $FreshInstall) {
        foreach ($property in $before.PSObject.Properties) {
            if ([string]$after.($property.Name) -cne [string]$property.Value) { throw "Saved MSI choice changed: $($property.Name)" }
        }
    }
    Assert-ServiceLogin
    Assert-Fixtures
    $installedVersion = (& (Join-Path $install 'winmng.exe') --version 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $installedVersion -notmatch '(?:^|\s)(\d+\.\d+\.\d+)(?:\s|$)' -or [version]$Matches[1] -ne [version]$newPackage.ProductVersion) { throw "Installed executable is not the requested new version: $installedVersion" }

    # Success-only cleanup. Validate ownership again immediately before /x;
    # never remove an unrelated service, product, registry tree or directory.
    Assert-OwnedChoices (Get-Choices)
    Invoke-Msi @('/x', $newPackage.ProductCode) 'owned-uninstall'
    if (Get-Service -Name WinMNG, 'WinMNGUpdate-*' -ErrorAction SilentlyContinue) { throw 'Owned uninstall left a WinMNG or update-worker service.' }
    if (Test-Path -LiteralPath (Join-Path $install 'winmng.exe')) { throw 'Owned uninstall left its installed executable.' }
    if ([Environment]::GetEnvironmentVariable('Path', 'Machine') -cne $originalPath) { throw 'Uninstall changed unrelated PATH entries.' }
    Assert-Fixtures
    Remove-OwnedEmptyRegistryContainer $after.RegistryPath
    # completed is published just before the worker exits. Give its executable
    # handle time to close, without deleting any other ProgramData directory.
    $removeDeadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        try { Remove-Item -LiteralPath $stage -Recurse -Force; break }
        catch { if ([DateTime]::UtcNow -ge $removeDeadline) { throw }; Start-Sleep -Milliseconds 200 }
    } while ($true)
    if ([IO.File]::ReadAllText((Join-Path $temporary '.winmng-background-smoke-owner')) -cne $owner) { throw 'Temporary directory ownership marker changed; refusing removal.' }
    Remove-Item -LiteralPath $temporary -Recurse -Force
    $handoff = if ($FromShell) { 'ConPTY DELETE 200 while nonterminal (helper-verified)' } else { 'CMD handoff only; No PTY-close verification' }
    $baselineVersion = if ($FreshInstall) { 'fresh' } else { $baselinePackage.ProductVersion }
    Write-Output ("Background MSI smoke passed: {0} -> {1}; {2}; completed status, service/login, MSI choices and exact fixture bytes." -f $baselineVersion, $newPackage.ProductVersion, $handoff)
} catch {
    Write-Output "FAILED: remaining artifacts retained at $temporary; no failure-path cleanup is attempted."
    if ($statusPath) { Write-Output "Update status: $statusPath" }
    if ($stage) { Write-Output "Worker staging: $stage" }
    $baselineCode = if ($FreshInstall) { 'none (fresh install)' } else { $baselinePackage.ProductCode }
    Write-Output ("Owned MSI codes (inspect ownership before manual cleanup): baseline={0}; new={1}" -f $baselineCode, $newPackage.ProductCode)
    foreach ($file in @($stdout, $stderr)) {
        if (Test-Path -LiteralPath $file) { Write-Output ("Diagnostic: " + $file); Get-Content -LiteralPath $file -Tail 30 | Write-Output }
    }
    if ($updateLog -and (Test-Path -LiteralPath $updateLog)) { Get-Content -LiteralPath $updateLog -Tail 40 | Write-Output }
    throw
}
