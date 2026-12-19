param(
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [Parameter(Mandatory = $true)][string]$ResultPath,
    [Parameter(Mandatory = $true)][uint32]$TargetSession,
    [string]$PsExecPath
)

$ErrorActionPreference = 'Stop'
$diag = 'C:\ProgramData\fmngweb-diag'
$principalSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$callerSession = (Get-Process -Id $PID).SessionId
$managerReport = "$ResultPath.manager"
$managerStdout = "$ResultPath.stdout"
$managerStderr = "$ResultPath.stderr"
$psexecReport = Join-Path $diag 'psexec.txt'
$objectProbeReport = Join-Path $diag 'session-objects.txt'
$objectProbeLaunch = Join-Path $diag 'session-objects-launch.txt'
$objectProbeExitCode = -1
$taskProbeReport = Join-Path $diag 'task-session-launch.txt'
$taskProbeExitCode = -1
$diagCreated = $false

try {
    if (Test-Path -LiteralPath $diag) {
        throw "Refusing to overwrite existing diagnostics directory: $diag"
    }
    New-Item -ItemType Directory -Path $diag | Out-Null
    $diagCreated = $true
    & icacls.exe $diag /grant '*S-1-1-0:(OI)(CI)M' /T /C | Out-File -LiteralPath (Join-Path $diag 'acl.txt') -Encoding utf8
    if ($LASTEXITCODE -ne 0) { throw "Could not grant diagnostic directory access (icacls exit $LASTEXITCODE)" }

    if ($PsExecPath -and -not (Test-Path -LiteralPath $PsExecPath)) {
        throw "PsExec executable not found: $PsExecPath"
    }
    $identity = @(
        "Task identity SID: $principalSid"
        "Task caller session: $callerSession"
        "Target interactive session: $TargetSession"
    ) -join [Environment]::NewLine
    $identity | Set-Content -LiteralPath (Join-Path $diag 'task.txt') -Encoding utf8
    if ($principalSid -ne 'S-1-5-18') { throw "Scheduled task is not running as LocalSystem (SID $principalSid)" }
    if ($callerSession -eq $TargetSession) {
        throw "Smoke task must run in another session; caller and target are both session $TargetSession"
    }
    if ($TargetSession -eq 0) {
        throw 'Session 0 cannot be used as the interactive target'
    }

    # Collect the state from within the actual SYSTEM task before asking the
    # manager to create a child in the interactive user's session.
    & $env:ComSpec /d /s /c "qwinsta > `"$(Join-Path $diag 'qwinsta.txt')`" 2>&1"
    & $env:ComSpec /d /s /c "whoami /priv > `"$(Join-Path $diag 'priv.txt')`" 2>&1"

    $psexec = $PsExecPath
    if (-not $psexec) { $psexec = $env:WINMNG_PSEXEC }
    if (-not $psexec) {
        $command = Get-Command psexec.exe -ErrorAction SilentlyContinue
        if ($command) { $psexec = $command.Source }
    }
    if ($psexec -and (Test-Path -LiteralPath $psexec)) {
        Remove-Item -LiteralPath $psexecReport -Force -ErrorAction SilentlyContinue
        & $psexec -accepteula -s -i $TargetSession $env:ComSpec /d /c whoami /all 2>&1 |
            Tee-Object -FilePath $psexecReport |
            Out-File -LiteralPath (Join-Path $diag 'psexec-launch.txt') -Encoding utf8
        $psexecCode = $LASTEXITCODE
        "PsExec exit code: $psexecCode" | Add-Content -LiteralPath (Join-Path $diag 'psexec-launch.txt')
        if (-not (Test-Path -LiteralPath $psexecReport)) {
            'PsExec produced no whoami output.' | Add-Content -LiteralPath (Join-Path $diag 'psexec-launch.txt')
        }
        $objectProbe = Join-Path $PSScriptRoot 'windows_session_objects_probe.ps1'
        if (Test-Path -LiteralPath $objectProbe) {
            & $psexec -accepteula -s -i $TargetSession (Join-Path $PSHOME 'pwsh.exe') `
                -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $objectProbe `
                -TargetSession $TargetSession -ResultPath $objectProbeReport 2>&1 |
                Tee-Object -FilePath $objectProbeLaunch
            $objectProbeExitCode = $LASTEXITCODE
            "Window-object probe PsExec exit code: $objectProbeExitCode" |
                Add-Content -LiteralPath $objectProbeLaunch
        } else {
            'Session window-object probe script is missing.' |
                Set-Content -LiteralPath $objectProbeLaunch -Encoding utf8
        }
    } else {
        'PsExec executable unavailable; no psexec comparison was run.' |
            Set-Content -LiteralPath (Join-Path $diag 'psexec-launch.txt') -Encoding utf8
    }

    Get-ChildItem -LiteralPath $diag -Filter 'whoami-session-*.txt' -File -ErrorAction SilentlyContinue |
        Remove-Item -Force -ErrorAction SilentlyContinue
    $managerArguments = '--smoke-session-agent {0} --smoke-report "{1}"' -f $TargetSession, $managerReport
    $process = Start-Process -FilePath $BinaryPath `
        -ArgumentList $managerArguments `
        -PassThru -Wait -NoNewWindow `
        -RedirectStandardOutput $managerStdout -RedirectStandardError $managerStderr
    $taskProbe = Join-Path $PSScriptRoot 'windows_session_task_launch_probe.ps1'
    if (Test-Path -LiteralPath $taskProbe) {
        try {
            $taskProbeResult = & $taskProbe -BinaryPath $BinaryPath `
                -TargetSession $TargetSession -WindowObjectReport $objectProbeReport `
                -ResultPath $taskProbeReport
            if ($null -ne $taskProbeResult) {
                $taskProbeExitCode = [int]($taskProbeResult | Select-Object -Last 1)
            }
        } catch {
            $taskProbeExitCode = 1
            ($_ | Out-String) | Set-Content -LiteralPath $taskProbeReport -Encoding utf8
        }
    } else {
        'Task Scheduler RunEx probe script is missing.' |
            Set-Content -LiteralPath $taskProbeReport -Encoding utf8
    }
    $output = @(
        $identity
        "Manager exit code: $($process.ExitCode)"
        "Window-object probe PsExec exit code: $objectProbeExitCode"
        (Get-Content -LiteralPath $objectProbeReport -Raw -ErrorAction SilentlyContinue)
        (Get-Content -LiteralPath $objectProbeLaunch -Raw -ErrorAction SilentlyContinue)
        "Task Scheduler RunEx probe exit code: $taskProbeExitCode"
        (Get-Content -LiteralPath $taskProbeReport -Raw -ErrorAction SilentlyContinue)
        (Get-Content -LiteralPath $managerReport -Raw -ErrorAction SilentlyContinue)
        (Get-Content -LiteralPath $managerStdout -Raw -ErrorAction SilentlyContinue)
        (Get-Content -LiteralPath $managerStderr -Raw -ErrorAction SilentlyContinue)
    ) -join [Environment]::NewLine
    $output | Set-Content -LiteralPath $ResultPath -Encoding utf8
    Write-Output $output
    if ($process.ExitCode -ne 0) {
        throw "Session-agent smoke manager exited with code $($process.ExitCode)"
    }
} catch {
    $failure = $_ | Out-String
    $failure | Add-Content -LiteralPath $ResultPath -Encoding utf8
    $failure | Write-Output
    foreach ($name in @('qwinsta.txt', 'priv.txt', 'task.txt', 'acl.txt', 'psexec-launch.txt', 'psexec.txt', 'session-objects*.txt', 'task-session-launch.txt', 'whoami-session-*.txt', 'whoami-caller.txt')) {
        foreach ($path in (Get-ChildItem -LiteralPath $diag -Filter $name -File -ErrorAction SilentlyContinue | Select-Object -ExpandProperty FullName)) {
            $section = @(
                "===== $([IO.Path]::GetFileName($path)) ====="
                (Get-Content -LiteralPath $path -Raw)
            ) -join [Environment]::NewLine
            $section | Write-Output
            $section | Add-Content -LiteralPath $ResultPath -Encoding utf8
        }
    }
    foreach ($path in @($managerReport, $managerStdout, $managerStderr)) {
        if (Test-Path -LiteralPath $path) {
            "===== $([IO.Path]::GetFileName($path)) =====" | Write-Output
            Get-Content -LiteralPath $path -Raw | Write-Output
        }
    }
    throw
} finally {
    Remove-Item -LiteralPath $managerStdout, $managerStderr, $managerReport -Force -ErrorAction SilentlyContinue
    if ($diagCreated -and $diag -eq 'C:\ProgramData\fmngweb-diag' -and (Test-Path -LiteralPath $diag)) {
        & icacls.exe $diag /remove:g '*S-1-1-0' /T /C | Out-Null
        Remove-Item -LiteralPath $diag -Recurse -Force -ErrorAction SilentlyContinue
    }
}
