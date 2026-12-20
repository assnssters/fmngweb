[CmdletBinding()]
param(
    [string]$ServiceName = "WinMNG",
    [string]$DataRoot = (Join-Path $env:USERPROFILE ".winmng"),
    [string]$Relay = "",
    [switch]$NoElevation,
    [switch]$KeepData
)
$ErrorActionPreference = "Stop"
function Test-Administrator {
    $p = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    return $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
function Quote-CommandLine([string]$Value) {
    return '"' + ($Value -replace '(?<!\\)"', '\\"' -replace '(\\+)$', '$1$1') + '"'
}
if (-not (Test-Administrator) -and -not $NoElevation) {
    $argumentList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", (Quote-CommandLine $PSCommandPath))
    $values = [ordered]@{ ServiceName = $ServiceName; DataRoot = $DataRoot }
    if ($Relay) { $values.Relay = $Relay }
    foreach ($key in $values.Keys) { $argumentList += @("-$key", (Quote-CommandLine ([string]$values[$key]))) }
    if ($KeepData) { $argumentList += "-KeepData" }
    $process = Start-Process powershell.exe -Verb RunAs -ArgumentList ($argumentList -join " ") -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Elevated uninstaller exited with code $($process.ExitCode)." }
    return
}

$service = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne "Stopped") {
        Write-Host "Stopping $ServiceName ..."
        Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue
        try {
            $service.WaitForStatus("Stopped", [TimeSpan]::FromSeconds(30))
        } catch {
            throw "$ServiceName did not stop within 30 seconds. Stop it manually, then re-run."
        }
    }
    # Process the service executable before the binary can be removed so a
    # --remove-relay below runs against the installed winmng.exe.
    $serviceBinary = ""
    $query = & sc.exe qc $ServiceName 2>$null
    foreach ($line in $query) {
        if ($line -match 'BINARY_PATH_NAME\s*:\s*(.+)$') {
            $serviceBinary = $Matches[1].Trim()
            break
        }
    }
    if ($Relay -and $serviceBinary) {
        # The service binary path starts with a quoted executable. Read the
        # configured --root from it so relay removal edits the service's data.
        $root = $null
        if ($serviceBinary -match '^\s*"([^"]+)"(.+)$') {
            $exe = $Matches[1]
            $rest = $Matches[2]
            if ($rest -match '--root\s+"([^"]+)"') { $root = $Matches[1] }
            elseif ($rest -match '--root\s+(\S+)') { $root = $Matches[1] }
        }
        if ($root) { $DataRoot = $root }
        if (Test-Path -LiteralPath $exe) {
            & $exe --root $DataRoot --remove-relay $Relay
            if ($LASTEXITCODE -ne 0) { Write-Warning "winmng --remove-relay $Relay exited with $LASTEXITCODE." }
            else { Write-Host "Relay $Relay removed from $DataRoot." }
        } else {
            Write-Warning "Service executable was not found; remove the relay from $DataRoot manually."
        }
    }
    Write-Host "Removing service $ServiceName ..."
    & sc.exe delete $ServiceName | Out-Host
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while (Get-Service -Name $ServiceName -ErrorAction SilentlyContinue) {
        if ([DateTime]::UtcNow -gt $deadline) { Write-Warning "Service $ServiceName is still registered; it may be marked for deletion until reboot."; break }
        Start-Sleep -Milliseconds 250
    }
}
$taskName = "$ServiceName (current user)"
Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
if (Test-Administrator) { & netsh.exe advfirewall firewall delete rule name="WinMNG" | Out-Host }
# Never delete user data here: configuration, modules, password hashes and IDs
# are the user's. -KeepData only states the intent explicitly.
if (Test-Path -LiteralPath $DataRoot) {
    Write-Host "Kept data: $DataRoot"
}
Write-Host "WinMNG service/task removed. Mutable data was preserved."
