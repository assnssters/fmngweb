param(
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [Parameter(Mandatory = $true)][string]$ResultPath,
    [Parameter(Mandatory = $true)][uint32]$TargetSession
)

$ErrorActionPreference = 'Stop'
try {
    $callerSession = (Get-Process -Id $PID).SessionId
    if ($callerSession -eq $TargetSession) {
        throw "Smoke task must run in another session; caller and target are both session $TargetSession"
    }
    if ($TargetSession -eq 0) {
        throw 'Session 0 cannot be used as the interactive target'
    }

    $stdout = "$ResultPath.stdout"
    $stderr = "$ResultPath.stderr"
    $managerReport = "$ResultPath.manager"
    try {
        $process = Start-Process -FilePath $BinaryPath `
            -ArgumentList @('--smoke-session-agent', $TargetSession.ToString(), '--smoke-report', $managerReport) `
            -PassThru -Wait -NoNewWindow `
            -RedirectStandardOutput $stdout -RedirectStandardError $stderr
        $output = @(
            "Scheduled task caller session: $callerSession"
            "Target interactive session: $TargetSession"
            "Manager exit code: $($process.ExitCode)"
            (Get-Content -LiteralPath $managerReport -Raw -ErrorAction SilentlyContinue)
            (Get-Content -LiteralPath $stdout -Raw -ErrorAction SilentlyContinue)
            (Get-Content -LiteralPath $stderr -Raw -ErrorAction SilentlyContinue)
        ) -join [Environment]::NewLine
        $output | Set-Content -LiteralPath $ResultPath -Encoding utf8
        Write-Output $output
        if ($process.ExitCode -ne 0) {
            throw "Session-agent smoke manager exited with code $($process.ExitCode)"
        }
    } finally {
        Remove-Item -LiteralPath $stdout, $stderr, $managerReport -Force -ErrorAction SilentlyContinue
    }
} catch {
    $_ | Out-String | Add-Content -LiteralPath $ResultPath -Encoding utf8
    throw
}
