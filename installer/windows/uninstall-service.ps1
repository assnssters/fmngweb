[CmdletBinding()]
param(
    [string]$ServiceName = "WinMNG",
    [switch]$NoElevation,
    [switch]$KeepData
)
$ErrorActionPreference = "Stop"
function Test-Administrator {
    $p = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
    return $p.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}
if (-not (Test-Administrator) -and -not $NoElevation) {
    $args = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`""
    if ($KeepData) { $args += " -KeepData" }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $args -Wait
    exit 0
}
$service = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
if ($service) {
    if ($service.Status -ne "Stopped") { Stop-Service -Name $ServiceName -Force -ErrorAction SilentlyContinue }
    & sc.exe delete $ServiceName | Out-Host
}
$taskName = "$ServiceName (current user)"
Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
if (Test-Administrator) { & netsh.exe advfirewall firewall delete rule name="WinMNG" | Out-Host }
if (-not $KeepData) {
    $data = Join-Path $env:USERPROFILE ".winmng"
    if (Test-Path -LiteralPath $data) {
        Write-Warning "Keeping $data by default; pass -KeepData only changes the prompt semantics. Remove it manually after backup."
    }
}
Write-Host "WinMNG service/task removed. Mutable data was preserved."
