[CmdletBinding()]
param(
    [string]$Binary = (Join-Path $PSScriptRoot "winmng.exe"),
    [string]$InstallRoot = $PSScriptRoot,
    [string]$DataRoot = (Join-Path $env:USERPROFILE ".winmng"),
    [string]$ServiceName = "WinMNG",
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
    foreach ($key in @("Binary", "InstallRoot", "DataRoot", "ServiceName")) {
        $value = Get-Variable -Name $key -ValueOnly
        if ($value) { $argumentList += @("-$key", (Quote-CommandLine ([string]$value))) }
    }
    if ($OpenFirewall) { $argumentList += "-OpenFirewall" }
    if ($NoElevation) { $argumentList += "-NoElevation" }
    Start-Process -FilePath "powershell.exe" -Verb RunAs -ArgumentList ($argumentList -join " ") -Wait
    if ($LASTEXITCODE -ne 0) { throw "Elevated installer exited with code $LASTEXITCODE" }
}

if (-not (Test-Path -LiteralPath $Binary -PathType Leaf)) {
    throw "winmng.exe was not found at $Binary. Build or pass -Binary first."
}
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$InstallRoot = [IO.Path]::GetFullPath($InstallRoot)
$DataRoot = [IO.Path]::GetFullPath($DataRoot)
New-Item -ItemType Directory -Force -Path $InstallRoot, $DataRoot | Out-Null

# Keep a non-administrator under that user's profile. A LocalSystem service is
# attempted only when this process is already elevated; callers can use
# -UserMode explicitly in automation.
if (-not (Test-Administrator) -and -not $UserMode) { $UserMode = $true }
if (-not $UserMode -and $ServiceName -ne "WinMNG") {
    throw "The native service runtime uses the fixed service name WinMNG. Custom names require -UserMode."
}

$arguments = "--root " + (Quote-CommandLine $DataRoot)
$serviceBinaryPath = (Quote-CommandLine $Binary) + " --windows-service " + $arguments
$existing = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($existing) {
    if ($existing.Status -ne "Stopped") { Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue }
    & sc.exe delete $ServiceName | Out-Host
    Start-Sleep -Milliseconds 500
}

$installedAs = ""
if ($UserMode -or -not (Test-Administrator)) {
    # Scheduled task fallback has no service-control privilege requirement and
    # runs with the exact interactive user's profile/data directory.
    $taskName = "$ServiceName (current user)"
    Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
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
    Start-Service -Name $ServiceName
}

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
