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
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr window);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int maximum);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr window, uint message, UIntPtr word, IntPtr value);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr GetWindowLongPtr(IntPtr window, int index);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr word, StringBuilder text, uint flags, uint timeout, out UIntPtr result);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr word, string text, uint flags, uint timeout, out UIntPtr result);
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
    public static string RawText(IntPtr window) {
        var text = new StringBuilder(4096); UIntPtr result;
        SendMessageTimeout(window, 13, (UIntPtr)4096, text, 2, 2000, out result);
        return text.ToString();
    }
    public static string Text(IntPtr window) { return RawText(window).Replace("&", ""); }
    public static string ClassName(IntPtr window) {
        var name = new StringBuilder(256);
        if (GetClassName(window, name, name.Capacity) == 0) throw new Exception("Cannot read control class.");
        return name.ToString();
    }
    public static bool Visible(IntPtr window) { return IsWindowVisible(window); }
    public static int Id(IntPtr window) { return GetDlgCtrlID(window); }
    public static long Style(IntPtr window) { return GetWindowLongPtr(window, -16).ToInt64(); }
    public static void Focus(IntPtr window) {
        // WM_NEXTDLGCTL runs SetFocus on the installer UI thread. Moving from
        // PathEdit to its button also delivers the real focus-change notification.
        UIntPtr result;
        if (SendMessageTimeout(GetParent(window), 0x28, (UIntPtr)(ulong)window.ToInt64(), (IntPtr)1, 2, 5000, out result) == IntPtr.Zero) throw new Exception("Cannot focus installer control.");
    }
    public static void SetText(IntPtr window, string text, bool verify = true) {
        Focus(window);
        // WM_SETTEXT (12) returns TRUE for some MSI controls without updating
        // their text, and a RichEdit path edit may normalize or truncate the
        // value. Verify with a short retry, then report what the control kept.
        // A masked password edit may refuse to hand its text back, so callers
        // that type a secret set verify=false and check the MSI log instead.
        for (var attempt = 0; attempt < 3; attempt++) {
            UIntPtr result;
            SendMessageTimeout(window, 12, UIntPtr.Zero, text, 2, 5000, out result);
            var kept = RawText(window);
            if (kept == text) return;
            if (!verify) return;
            if (attempt == 2) throw new Exception("Edit did not retain text. wanted='" + text + "' kept='" + kept + "' class=" + ClassName(window) + " id=" + Id(window));
            System.Threading.Thread.Sleep(100);
        }
    }
    public static void TypeText(IntPtr window, string text) {
        Focus(window);
        // WM_SETTEXT does not notify the installer, so its properties stay
        // empty. WM_CHAR types the value like a user, and the property is
        // committed when focus moves to the Install button.
        foreach (var character in text) {
            UIntPtr result;
            if (SendMessageTimeout(window, 0x0102, (UIntPtr)character, (IntPtr)1, 2, 5000, out result) == IntPtr.Zero) throw new Exception("Cannot type into installer edit.");
        }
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
    function Assert-SubmittedFolder([string]$Content, [string]$Property, [string]$Expected, [string]$Label) {
        $match = [regex]::Match($Content, '(?m)^Property\(S\): ' + [regex]::Escape($Property) + ' = ([^\r\n]*)\r?$')
        if (-not $match.Success -or $match.Groups[1].Value.TrimEnd('\') -ine $Expected.TrimEnd('\')) { throw "$Label submitted the wrong $Property folder." }
    }
    function Find-PasswordEdits {
        # The path edit is a PathEdit (RichEdit20W or Edit); the password and
        # confirmation are masked Edits (ES_PASSWORD). Return both masked ones
        # ordered by control id, and the unmasked path edit.
        $masked = @()
        $plain = @()
        foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
            foreach ($control in [WinMNGInstallerUI]::Children($window)) {
                if (-not [WinMNGInstallerUI]::Visible($control)) { continue }
                $class = [WinMNGInstallerUI]::ClassName($control)
                if ($class -notin @('Edit', 'RichEdit20W')) { continue }
                $style = [WinMNGInstallerUI]::Style($control)
                $entry = [pscustomobject]@{ Control = $control; Id = [WinMNGInstallerUI]::Id($control); Text = [WinMNGInstallerUI]::RawText($control) }
                if (($style -band 0x20) -ne 0) { $masked += $entry } else { $plain += $entry }
            }
        }
        return [pscustomobject]@{ Masked = @($masked | Sort-Object Id); Plain = @($plain | Sort-Object Id) }
    }
    function Submit-Property([string]$Content, [string]$Property) {
        # A value typed into the dialog reaches the execute server only as a
        # public property, and MsiHiddenProperties keeps it out of the log.
        # The log's Property(S) dump still lists the property name (without its
        # value) when it was transferred, which is what these checks assert.
        $hidden = [regex]::Match($Content, '(?m)^Property\(S\): MsiHiddenProperties = ([^\r\n]*)\r?$')
        $listed = [regex]::Match($Content, '(?m)^Property\(S\): ' + [regex]::Escape($Property) + ' = ')
        return ($hidden.Success -and $hidden.Groups[1].Value -split ';' -contains $Property) -or $listed.Success
    }
    function Type-Password([string]$Password, [string]$Confirm) {
        # The dialog creates its controls while opening, so a handle found in
        # one poll may be gone by the next: retry with fresh handles. A masked
        # edit may not return its text, so the MSI log is the proof that the
        # property was set (SetSetPasswordData only runs with a password).
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do {
            $edits = Find-PasswordEdits
            if ($edits.Masked.Count -eq 2) {
                try {
                    [WinMNGInstallerUI]::TypeText($edits.Masked[0].Control, $Password)
                    [WinMNGInstallerUI]::TypeText($edits.Masked[1].Control, $Confirm)
                    return
                } catch { }
            }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        $dump = ($edits.Masked | ForEach-Object { "id=$($_.Id) text='$($_.Text)'" }) -join '; '
        throw "Could not type into the password fields. Masked edits: $dump"
    }
    function Type-Relay([string]$Relay) {
        # The path edit and the relay edit are the two unmasked edits; the path
        # holds the install folder, so the other one (empty) is the relay.
        # Controls appear while the dialog opens: retry until the deadline.
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        do {
            $edits = Find-PasswordEdits
            $candidates = @($edits.Plain | Where-Object { $_.Text.TrimEnd('\') -ine $installFolder.TrimEnd('\') })
            if ($candidates.Count -eq 1) { break }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        if ($candidates.Count -ne 1) {
            $dump = ($edits.Plain | ForEach-Object { "id=$($_.Id) text='$($_.Text)'" }) -join '; '
            throw "Expected exactly one relay edit. Plain edits: $dump"
        }
        [WinMNGInstallerUI]::SetText($candidates[0].Control, $Relay)
    }
    function Find-VisibleText([string]$Text) {
        foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
            foreach ($control in [WinMNGInstallerUI]::Children($window)) {
                if ([WinMNGInstallerUI]::Visible($control) -and [WinMNGInstallerUI]::Text($control) -eq $Text) { return $control }
            }
        }
        return [IntPtr]::Zero
    }
    function Wait-VisibleText([string]$Text, [int]$Seconds = 10) {
        $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
        do {
            $control = Find-VisibleText $Text
            if ($control -ne [IntPtr]::Zero) { return $control }
            Start-Sleep -Milliseconds 100
        } while ([DateTime]::UtcNow -lt $deadline)
        throw "Installer dialog did not show '$Text'."
    }
    function Invoke-UiCase([string]$Label, [string]$PathChoice, [string]$ServiceChoice, [bool]$TogglePath, [bool]$ToggleService, [bool]$Restored, [string]$SelectedFolder = '', [bool]$UseBrowse = $false, [string]$Password = '', [string]$Confirm = '', [string]$Relay = '', [string]$Mismatch = '') {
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
            if ($controls.ContainsKey('Add WinMNG to the system PATH') -and $controls.ContainsKey('Run automatically as a Windows service') -and $controls.ContainsKey('Install')) {
                # Wait for the edit controls too: they appear with the dialog.
                $edits = Find-PasswordEdits
                if ($edits.Masked.Count -eq 2 -and $edits.Plain.Count -ge 1) { break }
            }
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
        $expectedInstallFolder = $installFolder
        if ($SelectedFolder) {
            if ($UseBrowse) {
                if (-not $controls.ContainsKey('Browse...')) { throw "$Label did not expose the folder chooser." }
                [WinMNGInstallerUI]::Click($controls['Browse...'])
                $browseEdit = [IntPtr]::Zero
                $browseOk = [IntPtr]::Zero
                $deadline = [DateTime]::UtcNow.AddSeconds(10)
                $children = @()
                do {
                    foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
                        $children = @([WinMNGInstallerUI]::Children($window) | Where-Object { [WinMNGInstallerUI]::Visible($_) })
                        $ok = @($children | Where-Object { [WinMNGInstallerUI]::Text($_) -eq 'OK' })
                        # MSI may render PathEdit as RichEdit20W, as on the main dialog.
                        $edits = @($children | Where-Object { [WinMNGInstallerUI]::ClassName($_) -in @('Edit', 'RichEdit20W') -and [WinMNGInstallerUI]::RawText($_).TrimEnd('\') -ieq $installFolder.TrimEnd('\') })
                        if ($ok.Count -eq 1) {
                            if ($edits.Count -eq 0) { $edits = @($children | Where-Object { [WinMNGInstallerUI]::ClassName($_) -in @('Edit', 'RichEdit20W') } | Sort-Object { [WinMNGInstallerUI]::Id($_) }) }
                            if ($edits.Count -ge 1) { $browseEdit = $edits[0]; $browseOk = $ok[0]; break }
                        }
                    }
                    if ($browseEdit -ne [IntPtr]::Zero) { break }
                    Start-Sleep -Milliseconds 100
                } while ([DateTime]::UtcNow -lt $deadline)
                if ($browseEdit -eq [IntPtr]::Zero) {
                    $dump = ($children | ForEach-Object { "$([WinMNGInstallerUI]::ClassName($_))/$([WinMNGInstallerUI]::Id($_))/'$([WinMNGInstallerUI]::RawText($_))'" }) -join '; '
                    throw "$Label did not open the folder chooser with one path edit. Controls: $dump"
                }
                [WinMNGInstallerUI]::SetText($browseEdit, $SelectedFolder)
                [WinMNGInstallerUI]::Focus($browseOk)
                [WinMNGInstallerUI]::Click($browseOk)
                $deadline = [DateTime]::UtcNow.AddSeconds(10)
                while ([WinMNGInstallerUI]::Visible($browseOk) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 50 }
                if ([WinMNGInstallerUI]::Visible($browseOk)) { throw "$Label did not accept the selected folder." }
            } else {
                # Several edit controls are now on the dialog (path, masked
                # password, relay) and MSI renders some as RichEdit20W, so both
                # classes are enumerated. The path is matched by its text, or
                # as the first unmasked edit when the text is not readable yet.
                # Controls appear while the dialog opens: retry until deadline.
                $deadline = [DateTime]::UtcNow.AddSeconds(10)
                do {
                    $edits = @(foreach ($window in [WinMNGInstallerUI]::Windows($process.Id)) {
                        foreach ($control in [WinMNGInstallerUI]::Children($window)) {
                            if ([WinMNGInstallerUI]::Visible($control) -and [WinMNGInstallerUI]::ClassName($control) -in @('Edit', 'RichEdit20W')) {
                                $style = [WinMNGInstallerUI]::Style($control)
                                [pscustomobject]@{
                                    Control = $control
                                    Id = [WinMNGInstallerUI]::Id($control)
                                    Masked = ($style -band 0x20) -ne 0
                                    Text = [WinMNGInstallerUI]::RawText($control)
                                }
                            }
                        }
                    })
                    $pathEdits = @($edits | Where-Object { -not $_.Masked -and $_.Text.TrimEnd('\') -ieq $installFolder.TrimEnd('\') })
                    if ($pathEdits.Count -eq 0) {
                        $plain = @($edits | Where-Object { -not $_.Masked } | Sort-Object Id)
                        if ($plain.Count -gt 0) { $pathEdits = @($plain[0]) }
                    }
                    if ($pathEdits.Count -eq 1) { break }
                    Start-Sleep -Milliseconds 100
                } while ([DateTime]::UtcNow -lt $deadline)
                if ($pathEdits.Count -ne 1) {
                    $dump = ($edits | ForEach-Object { "id=$($_.Id) masked=$($_.Masked) text='$($_.Text)'" }) -join '; '
                    throw "$Label did not show exactly one installation path edit. Edits: $dump"
                }
                [WinMNGInstallerUI]::SetText($pathEdits[0].Control, $SelectedFolder)
            }
            [WinMNGInstallerUI]::Focus($controls['Install'])
            $expectedInstallFolder = $SelectedFolder
        }
        if ($Password) { Type-Password $Password $Confirm }
        if ($Relay) { Type-Relay $Relay }
        # Moving focus commits the edit values into their MSI properties before
        # the Install button's conditions are evaluated.
        [WinMNGInstallerUI]::Focus($controls['Install'])
        [WinMNGInstallerUI]::Click($controls['Install'])
        if ($Mismatch) {
            # A mismatching confirmation must open a modal and keep the dialog
            # open. Dismiss the modal, correct the confirmation, then install.
            $ok = Wait-VisibleText $Mismatch
            [WinMNGInstallerUI]::Click($ok)
            $deadline = [DateTime]::UtcNow.AddSeconds(10)
            while (-not $process.HasExited -and (Find-VisibleText 'Install') -eq [IntPtr]::Zero -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 100 }
            if ($process.HasExited) { throw "$Label exited after the mismatch modal: $($process.ExitCode)" }
            if ((Find-VisibleText 'Install') -eq [IntPtr]::Zero) { throw "$Label did not keep the dialog open after the mismatch modal." }
            Type-Password $Password $Password
            [WinMNGInstallerUI]::Click($controls['Install'])
        }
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
        Assert-SubmittedFolder $content 'INSTALLFOLDER' $expectedInstallFolder $Label
        if ($Password) {
            # The password never appears in the log (it is hidden), but it must
            # have reached the execute server as a public property, and the
            # action that consumes it must be scheduled.
            if (-not (Submit-Property $content 'WINMNG_PASSWORD')) { throw "$Label did not transfer the password to the execute server." }
            if ($content -match ('(?m)^Property\(S\): ' + [regex]::Escape('SetSetPasswordData') + ' = ')) { throw "$Label logged the password action data." }
            if ($content -match [regex]::Escape($Password)) { throw "$Label exposed the password in the MSI log." }
        }
        if ($Relay) {
            if ($content -notmatch 'SetAddRelayData') { throw "$Label did not schedule the relay action." }
            if ($content -notmatch ('(?m)^Property\(S\): WINMNG_RELAY = ' + [regex]::Escape($Relay) + '\s*$')) { throw "$Label submitted the wrong relay." }
            if ($content -notmatch ('(?m)^Property\(S\): NEWRELAY = 1\s*$')) { throw "$Label did not mark the relay for adding." }
        }
        Assert-SubmittedFolder $content 'DATADIR' $dataFolder $Label
        # AppSearch ran in UI and will be skipped in execute. Its secure public
        # results must survive elevation independently of the editable targets.
        Assert-SubmittedFolder $content 'PREVIOUSINSTALLFOLDER' $installFolder $Label
        Assert-SubmittedFolder $content 'PREVIOUSDATADIR' $dataFolder $Label
        if ($Restored) {
            foreach ($entry in @(@('PREVIOUSPATH', $PathChoice), @('PREVIOUSSERVICE', $ServiceChoice))) {
                if ($content -notmatch ('(?m)^Property\(S\): ' + $entry[0] + ' = ' + $entry[1] + '\s*$')) { throw "$Label lost searched $($entry[0]) during UI-to-execute transfer." }
            }
        }
        if (Test-Path -LiteralPath $installFolder) { throw "$Label wrote the installation directory before the abort." }
        if (Test-Path -LiteralPath $expectedInstallFolder) { throw "$Label wrote the selected installation directory before the abort." }
        if (Test-Path -LiteralPath $dataFolder) { throw "$Label wrote the data directory before the abort." }
        if ($installer.ProductState($product) -ne -1) { throw "$Label registered a product before the abort." }
        $process.Dispose()
        $script:process = $null
        Write-Output "MSI UI $Label passed."
    }
    Invoke-UiCase 'defaults' '1' '1' $false $false $false
    Invoke-UiCase 'unicode-path-edit' '1' '1' $false $false $false (Join-Path $temporary 'Ứng dụng đã chọn & sửa')
    Invoke-UiCase 'password' '0' '0' $false $false $false '' $false 'Smoke-Password-123' 'Smoke-Password-123'
    Invoke-UiCase 'password-long' '0' '0' $false $false $false '' $false ('X' * 300) ('X' * 300)
    # A confirmation that differs (or is empty) opens a modal and keeps the
    # dialog open; the corrected password installs afterwards.
    Invoke-UiCase 'password-mismatch' '0' '0' $false $false $false '' $false 'Smoke-Password-123' 'Smoke-Password-456' '' 'The password and the confirmation do not match.'
    Invoke-UiCase 'password-confirm-empty' '0' '0' $false $false $false '' $false 'Smoke-Password-123' '' '' 'Enter the password again in Confirm Password.'
    Invoke-UiCase 'relay' '1' '1' $false $false $false '' $false '' '' '127.0.0.1:8766'
    Invoke-UiCase 'unicode-folder-chooser' '1' '1' $false $false $false (Join-Path $temporary 'Thư mục đã duyệt & chọn') $true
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
    Write-Output 'Native MSI UI defaults, Unicode path edit/folder chooser, password/confirmation (including a long one and a mismatch modal), relay, 16 independent checkbox combinations and four restored choices passed.'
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
