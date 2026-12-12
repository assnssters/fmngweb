# Native, elevated Windows only. Opens the authored MSI UI, then aborts before
# the first execute action. The temporary copy redirects searches to an isolated
# registry key; no installed product, service, PATH entry or user data is changed.
param([Parameter(Mandatory = $true)][string]$Msi)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if ($env:OS -ne 'Windows_NT') { throw 'MSI UI smoke requires native Windows.' }
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'MSI UI smoke needs an elevated Windows runner.' }
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class WinMNGInstallerUI {
    delegate bool EnumWindow(IntPtr window, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumWindow callback, IntPtr parameter);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent, EnumWindow callback, IntPtr parameter);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, UIntPtr word, IntPtr value);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr word, StringBuilder text, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr word, IntPtr value, uint flags, uint timeout, out UIntPtr result);
    public static IntPtr[] Windows(uint process) {
        var windows = new List<IntPtr>();
        EnumWindows((window, parameter) => {
            uint owner; GetWindowThreadProcessId(window, out owner);
            if (owner == process && IsWindowVisible(window)) windows.Add(window);
            return true;
        }, IntPtr.Zero);
        return windows.ToArray();
    }
    public static IntPtr[] Children(IntPtr parent) {
        var windows = new List<IntPtr>();
        EnumChildWindows(parent, (window, parameter) => { windows.Add(window); return true; }, IntPtr.Zero);
        return windows.ToArray();
    }
    public static string Text(IntPtr window) {
        var text = new StringBuilder(4096); UIntPtr result;
        SendMessageTimeout(window, 13, (UIntPtr)4096, text, 2, 2000, out result);
        return text.ToString().Replace("&", "");
    }
    public static uint Checked(IntPtr window) {
        UIntPtr result;
        if (SendMessageTimeout(window, 0xF0, UIntPtr.Zero, IntPtr.Zero, 2, 5000, out result) == IntPtr.Zero) throw new Exception("Checkbox did not respond.");
        return result.ToUInt32();
    }
    public static void Click(IntPtr window) {
        // Install enters a modal error/exit dialog. Posting allows the caller
        // to continue pumping those windows instead of blocking in BM_CLICK.
        if (!PostMessage(window, 0xF5, UIntPtr.Zero, IntPtr.Zero)) throw new Exception("Cannot click installer button.");
    }
}
'@
$temporary = Join-Path ([IO.Path]::GetTempPath()) ('winmng-msi-ui-' + [guid]::NewGuid().ToString('N'))
$registryPath = 'Software\WinMNG\UI-Smoke-' + [guid]::NewGuid().ToString('N')
$baseKey = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)
$registry = $null
$process = $null
$successful = $false
New-Item -ItemType Directory -Path $temporary | Out-Null
$copy = Join-Path $temporary 'WinMNG UI verification.msi'
Copy-Item -LiteralPath (Resolve-Path -LiteralPath $Msi).Path -Destination $copy
$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($copy, 1)
function Invoke-Sql([string]$Sql) {
    $view = $database.OpenView($Sql)
    try { $view.Execute() } finally { $view.Close(); [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view) }
}
try {
    $view = $database.OpenView('SELECT `Value` FROM `Property` WHERE `Property` = ''ProductCode''')
    $view.Execute()
    $record = $view.Fetch()
    $product = $record.StringData(1)
    $view.Close()
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($record)
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($view)
    if ($installer.ProductState($product) -ne -1) { throw 'Refusing to test the install UI while this product is already installed.' }
    # All authored UI and properties are retained. This extra action prevents
    # even InstallInitialize from running after the Install button is tested.
    Invoke-Sql 'INSERT INTO `CustomAction` (`Action`, `Type`, `Target`) VALUES (''WinMNGUITestAbort'', 19, ''UI smoke stopped before installation.'')'
    Invoke-Sql 'INSERT INTO `InstallExecuteSequence` (`Action`, `Condition`, `Sequence`) VALUES (''WinMNGUITestAbort'', ''1'', 1)'
    foreach ($signature in @('FindInstallFolder', 'FindDataFolder', 'FindServiceChoice', 'FindPathChoice')) {
        Invoke-Sql ('UPDATE `RegLocator` SET `Key` = ''' + $registryPath + ''' WHERE `Signature_` = ''' + $signature + '''')
    }
    $database.Commit()
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database)
    $database = $null
    $registry = $baseKey.CreateSubKey($registryPath)
    $installFolder = Join-Path $temporary 'Ứng dụng kiểm tra'
    $dataFolder = Join-Path $temporary 'Dữ liệu kiểm tra'
    $registry.SetValue('InstallFolder', $installFolder)
    $registry.SetValue('DataFolder', $dataFolder)
    function Invoke-UiCase([string]$Label, [string]$PathChoice, [string]$ServiceChoice, [bool]$TogglePath, [bool]$ToggleService, [bool]$Restored) {
        if ($Restored) {
            $registry.SetValue('Path', $PathChoice)
            $registry.SetValue('Service', $ServiceChoice)
        } else {
            $registry.DeleteValue('Path', $false)
            $registry.DeleteValue('Service', $false)
        }
        $log = Join-Path $temporary ($Label + '.log')
        $arguments = @('/i', ('"' + $copy + '"'), '/norestart', '/L*v', ('"' + $log + '"'))
        if (-not $Restored -and $Label -ne 'defaults') { $arguments += @(('ADDTOPATH=' + $PathChoice), ('INSTALLSERVICE=' + $ServiceChoice)) }
        $script:process = Start-Process -FilePath msiexec.exe -ArgumentList $arguments -PassThru
        $deadline = [DateTime]::UtcNow.AddSeconds(40)
        $controls = @{}
        do {
            if ($process.HasExited) { throw "$Label exited before showing the installer: $($process.ExitCode)" }
            foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
                foreach ($control in [WinMNGInstallerUI]::Children($window)) {
                    $text = [WinMNGInstallerUI]::Text($control)
                    if ($text) { $controls[$text] = $control }
                }
            }
            if ($controls.ContainsKey('Add WinMNG to the system PATH') -and $controls.ContainsKey('Run automatically as a Windows service') -and $controls.ContainsKey('Install')) { break }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $controls.ContainsKey('Install')) { throw "$Label did not show the authored install dialog. Visible text: $($controls.Keys -join '; ')" }
        $pathControl = $controls['Add WinMNG to the system PATH']
        $serviceControl = $controls['Run automatically as a Windows service']
        if ([WinMNGInstallerUI]::Checked($pathControl) -ne [uint32]$PathChoice) { throw "$Label showed the wrong PATH checkbox state." }
        if ([WinMNGInstallerUI]::Checked($serviceControl) -ne [uint32]$ServiceChoice) { throw "$Label showed the wrong service checkbox state." }
        if ($TogglePath) { [WinMNGInstallerUI]::Click($pathControl) }
        if ($ToggleService) { [WinMNGInstallerUI]::Click($serviceControl) }
        $expectedPath = if ($TogglePath) { 1 - [int]$PathChoice } else { [int]$PathChoice }
        $expectedService = if ($ToggleService) { 1 - [int]$ServiceChoice } else { [int]$ServiceChoice }
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        while (([WinMNGInstallerUI]::Checked($pathControl) -ne $expectedPath -or [WinMNGInstallerUI]::Checked($serviceControl) -ne $expectedService) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 50 }
        if ([WinMNGInstallerUI]::Checked($pathControl) -ne $expectedPath -or [WinMNGInstallerUI]::Checked($serviceControl) -ne $expectedService) { throw "$Label did not apply independent checkbox clicks." }
        [WinMNGInstallerUI]::Click($controls['Install'])
        $deadline = [DateTime]::UtcNow.AddSeconds(40)
        do {
            if ($process.HasExited) { break }
            foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
                foreach ($control in [WinMNGInstallerUI]::Children($window)) {
                    if ([WinMNGInstallerUI]::Text($control) -in @('OK', 'Finish')) { [WinMNGInstallerUI]::Click($control) }
                }
            }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $process.HasExited) { throw "$Label did not exit after the deliberate execute abort." }
        if ($process.ExitCode -ne 1603) { throw "$Label did not reach the execute abort: $($process.ExitCode)" }
        $content = Get-Content -LiteralPath $log -Raw
        if ($content -notmatch 'UI smoke stopped before installation') { throw "$Label did not run the early abort." }
        foreach ($entry in @(@('ADDTOPATH', $expectedPath), @('INSTALLSERVICE', $expectedService))) {
            if ($content -notmatch ('(?m)^Property\(S\): ' + $entry[0] + ' = ' + $entry[1] + '\s*$')) { throw "$Label submitted the wrong $($entry[0]) value." }
        }
        if (Test-Path -LiteralPath $installFolder) { throw "$Label wrote the installation directory before the abort." }
        if (Test-Path -LiteralPath $dataFolder) { throw "$Label wrote the data directory before the abort." }
        if ($installer.ProductState($product) -ne -1) { throw "$Label registered a product before the abort." }
        $process.Dispose()
        $script:process = $null
        Write-Output "MSI UI $Label passed."
    }
    Invoke-UiCase 'defaults' '1' '1' $false $false $false
    foreach ($pathChoice in @('0', '1')) {
        foreach ($serviceChoice in @('0', '1')) {
            foreach ($togglePath in @($false, $true)) {
                foreach ($toggleService in @($false, $true)) {
                    Invoke-UiCase "cli-$pathChoice-$serviceChoice-$togglePath-$toggleService" $pathChoice $serviceChoice $togglePath $toggleService $false
                }
            }
            Invoke-UiCase "restored-$pathChoice-$serviceChoice" $pathChoice $serviceChoice $false $false $true
        }
    }
    $successful = $true
    Write-Output 'Native MSI UI defaults, 16 independent checkbox combinations and four restored choices passed.'
} finally {
    if ($process) {
        if (-not $process.HasExited) {
            [void]$process.CloseMainWindow()
            if (-not $process.WaitForExit(5000)) { $process.Kill(); $process.WaitForExit() }
        }
        $process.Dispose()
    }
    if ($database) { [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($database) }
    [void][Runtime.InteropServices.Marshal]::FinalReleaseComObject($installer)
    if ($registry) { $registry.Dispose(); $baseKey.DeleteSubKeyTree($registryPath) }
    $baseKey.Dispose()
    if ($successful) { Remove-Item -LiteralPath $temporary -Recurse -Force }
    else { Write-Output "MSI UI failure logs retained in $temporary" }
}
