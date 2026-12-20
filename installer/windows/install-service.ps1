[CmdletBinding()]
param(
    [string]$Binary = (Join-Path $PSScriptRoot "winmng.exe"),
    [string]$InstallRoot = $PSScriptRoot,
    [string]$DataRoot = (Join-Path $env:USERPROFILE ".winmng"),
    [string]$ServiceName = "WinMNG",
    [string]$Relay = "",
    [string]$Password = "",
    [switch]$OpenFirewall,
    [switch]$NoElevation,
    [switch]$UserMode
)

$ErrorActionPreference = "Stop"

function Test-Administrator {
    $principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Quote-CommandLine([string]$Value) {
    # Windows command-line quoting: double embedded quotes and protect a final
    # backslash before the closing quote.
    return '"' + ($Value -replace '(?<!\\)"', '\\"' -replace '(\\+)$', '$1$1') + '"'
}

function Invoke-Elevated {
    $argumentList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Quote-CommandLine $PSCommandPath))
    $values = [ordered]@{ Binary = $Binary; InstallRoot = $InstallRoot; DataRoot = $DataRoot; ServiceName = $ServiceName }
    if ($Relay) { $values.Relay = $Relay }
    if ($Password) { $values.Password = $Password }
    foreach ($key in $values.Keys) {
        $argumentList += @("-$key", (Quote-CommandLine ([string]$values[$key])))
    }
    if ($OpenFirewall) { $argumentList += "-OpenFirewall" }
    if ($NoElevation) { $argumentList += "-NoElevation" }
    # The password is handed to the elevated child on its command line; it is
    # never written to disk by this script.
    $process = Start-Process -FilePath "powershell.exe" -Verb RunAs -ArgumentList ($argumentList -join " ") -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Elevated installer exited with code $($process.ExitCode)" }
}

# Stop and delete an existing WinMNG service so a second copy is never
# registered and the installed executable can be replaced. sc.exe delete only
# marks the service for deletion, so wait until it disappears.
function Remove-WinMNGService([string]$Name) {
    $service = Get-Service -Name $Name -ErrorAction SilentlyContinue
    if (-not $service) { return }
    if ($service.Status -ne "Stopped") {
        Write-Host "Stopping existing service $Name ..."
        Stop-Service -Name $Name -Force -ErrorAction SilentlyContinue
        try {
            $service.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(30))
        } catch {
            throw "Existing service $Name did not stop within 30 seconds. Stop it manually, then re-run."
        }
    }
    Write-Host "Removing existing service $Name ..."
    & sc.exe delete $Name | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "Could not delete the existing service $Name (sc.exe exit $LASTEXITCODE)."
    }
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while (Get-Service -Name $Name -ErrorAction SilentlyContinue) {
        if ([DateTime]::UtcNow -gt $deadline) {
            throw "Service $Name is still registered after 30 seconds (it may be marked for deletion). Reboot or wait, then re-run."
        }
        Start-Sleep -Milliseconds 250
    }
}

# Apply the optional password and relay to the same data directory the service
# uses. Commands run before the service starts so it reads the new settings.
function Invoke-WinMNGSetup {
    if ($Password) {
        & $Binary --root $DataRoot --setpass $Password
        if ($LASTEXITCODE -ne 0) { throw "winmng --setpass failed with exit code $LASTEXITCODE." }
        Write-Host "Administrator password updated in $DataRoot."
    }
    if ($Relay) {
        & $Binary --root $DataRoot --add-relay $Relay
        if ($LASTEXITCODE -ne 0) { throw "winmng --add-relay $Relay failed with exit code $LASTEXITCODE." }
        Write-Host "Relay $Relay added in $DataRoot."
    }
}

if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
    throw "winmng.exe was not found at $Binary. Build or pass -Binary first."
}
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$InstallRoot = [IO.Path]::GetFullPath($InstallRoot)
$DataRoot = [IO.Path]::GetFullPath($DataRoot)

# Elevate for a native service unless the caller opted out or asked for a
# per-user scheduled task. A non-administrator who cannot elevate falls back
# to the scheduled task, which needs no service-control privilege.
if (-not (Test-Administrator) -and -not $UserMode -and -not $NoElevation) {
    Invoke-Elevated
    return
}
if (-not (Test-Administrator) -and -not $UserMode) { $UserMode = $true }
$isUserMode = [bool]$UserMode
if (-not $isUserMode -and $ServiceName -ne "WinMNG") {
    throw "The native service runtime uses the fixed service name WinMNG. Custom names require -UserMode."
}

New-Item -ItemType Directory -Force -Path $InstallRoot, $DataRoot | Out-Null

# Replace an existing registration instead of adding a second one. The task is
# removed first so no logon trigger restarts the old executable.
$taskName = "$ServiceName (current user)"
Remove-WinMNGService $ServiceName
Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue

# Keep the managed copy inside InstallRoot so updates replace one executable.
$installedBinary = Join-Path $InstallRoot "winmng.exe"
if ([IO.Path]::GetFullPath($Binary) -ne [IO.Path]::GetFullPath($installedBinary)) {
    Copy-Item -LiteralPath $Binary -Destination $installedBinary -Force
}
$Binary = (Resolve-Path -LiteralPath $installedBinary).Path

$arguments = "--root " + (Quote-CommandLine $DataRoot)
$serviceBinaryPath = (Quote-CommandLine $Binary) + " --windows-service " + $arguments

$installedAs = ""
if ($isUserMode) {
    # Scheduled task fallback has no service-control privilege requirement and
    # runs with the exact interactive user's profile/data directory.
    $action = New-ScheduledTaskAction -Execute $Binary -Argument $arguments -WorkingDirectory $InstallRoot
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User "$env:USERDOMAIN\$env:USERNAME"
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited
    Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal -Description "WinMNG remote manager (current user)" | Out-Null
    $installedAs = "$env:USERDOMAIN\$env:USERNAME (scheduled task)"
} else {
    # LocalSystem is the least surprising account for a manager that must
    # service all logon sessions. If a hardened policy rejects it, prompt for
    # an administrator credential and install the service under that account.
    & sc.exe create $ServiceName binPath= $serviceBinaryPath start= auto obj= LocalSystem DisplayName= "WinMNG Remote Manager" | Out-Host
    if ($LASTEXITCODE -eq 0) {
        $installedAs = "LocalSystem"
    } else {
        Write-Warning "LocalSystem service creation failed; falling back to an administrator account."
        $credential = Get-Credential -Message "Credentials for the WinMNG service account"
        New-Service -Name $ServiceName -BinaryPathName $serviceBinaryPath -DisplayName "WinMNG Remote Manager" -Description "WinMNG remote desktop and server manager" -StartupType Automatic -Credential $credential | Out-Null
        if (-not (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue)) { throw "Could not create WinMNG service under LocalSystem or the supplied administrator account." }
        $installedAs = $credential.UserName
    }
    & sc.exe description $ServiceName "WinMNG remote desktop and server manager" | Out-Host
    & sc.exe failure $ServiceName reset= 86400 actions= restart/60000/restart/60000/""/0 | Out-Host
}

Invoke-WinMNGSetup

if (-not $isUserMode) { Start-Service -Name $ServiceName }

# Restrict mutable data to the service identity, administrators, and the
# interactive user. Do not apply this to the binary directory, which may be
# shared with an updater.
$interactiveIdentity = "$env:USERDOMAIN\$env:USERNAME"
& icacls.exe $DataRoot /inheritance:r /grant:r "SYSTEM:(OI)(CI)(F)" "Administrators:(OI)(CI)(F)" "${interactiveIdentity}:(OI)(CI)(F)" | Out-Host
if ($OpenFirewall -and (Test-Administrator)) {
    & netsh.exe advfirewall firewall delete rule name="WinMNG" | Out-Null
    & netsh.exe advfirewall firewall add rule name="WinMNG" dir=in action=allow protocol=TCP localport=8765,8766 profile=domain,private | Out-Host
}
Write-Host "WinMNG installed as $installedAs. Data: $DataRoot"
