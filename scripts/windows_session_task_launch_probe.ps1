param(
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [Parameter(Mandatory = $true)][uint32]$TargetSession,
    [Parameter(Mandatory = $true)][string]$WindowObjectReport,
    [Parameter(Mandatory = $true)][string]$ResultPath
)

$ErrorActionPreference = 'Stop'
$taskName = 'WinMNG-Session-RunEx-' + [guid]::NewGuid().ToString('N')
$taskRegistered = $false
$runningTask = $null
$processId = 0
$port = 0
$httpClient = $null
$report = [System.Collections.Generic.List[string]]::new()
$exitCode = 1

try {
    $sidLine = Get-Content -LiteralPath $WindowObjectReport |
        Select-String -Pattern '^User SID=([^;]+)' |
        Select-Object -First 1
    if (-not $sidLine) { throw 'Target WTS user SID was not available from the session object probe.' }
    $targetSid = $sidLine.Matches[0].Groups[1].Value
    $targetAccount = ([Security.Principal.SecurityIdentifier]::new($targetSid)).Translate(
        [Security.Principal.NTAccount]
    ).Value
    $report.Add("Task principal: $targetAccount ($targetSid)")

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = [uint16]$listener.LocalEndpoint.Port
    $listener.Stop()
    $token = [guid]::NewGuid().ToString('N') + [guid]::NewGuid().ToString('N')
    $arguments = "--agent-session $TargetSession --agent-token $token --agent-port $port --agent-parent-pid $PID"

    $action = New-ScheduledTaskAction -Execute $BinaryPath `
        -Argument $arguments `
        -WorkingDirectory (Split-Path -Parent $BinaryPath)
    $principal = New-ScheduledTaskPrincipal -UserId $targetAccount `
        -LogonType Interactive -RunLevel Limited
    $settings = New-ScheduledTaskSettingsSet `
        -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew
    Register-ScheduledTask -TaskName $taskName -Action $action `
        -Principal $principal -Settings $settings -Force | Out-Null
    $taskRegistered = $true

    $service = New-Object -ComObject Schedule.Service
    $service.Connect()
    $folder = $service.GetFolder('\')
    $registeredTask = $folder.GetTask("\$taskName")
    $runningTask = $registeredTask.RunEx($null, 4, [int]$TargetSession, $null)
    if (-not $runningTask) { throw 'IRegisteredTask::RunEx returned no running task.' }
    $enginePid = [int]$runningTask.EnginePID
    $report.Add("RunEx submitted for target session $TargetSession, port $port, engine_pid=$enginePid")

    $httpClient = [Net.Http.HttpClient]::new()
    $deadline = (Get-Date).AddSeconds(15)
    $health = $false
    while ((Get-Date) -lt $deadline) {
        $process = Get-CimInstance -ClassName Win32_Process -Filter "Name='winmng.exe'" |
            Where-Object { $_.CommandLine -like "*--agent-port $port*" } |
            Select-Object -First 1
        if ($process) {
            $processId = [int]$process.ProcessId
            $report.Add("RunEx engine PID matches child: $($enginePid -eq $processId)")
            $ownerResult = Invoke-CimMethod -InputObject $process -MethodName GetOwnerSid
            $ownerSid = [string]$ownerResult.Sid
            $childSession = [int]$process.SessionId
            $report.Add("RunEx child pid=$processId session=$childSession owner_sid=$ownerSid")
            if ($childSession -ne $TargetSession) {
                throw "RunEx child was in session $childSession, expected $TargetSession."
            }
            if ($ownerSid -ne $targetSid) {
                throw "RunEx child owner SID $ownerSid did not match target SID $targetSid."
            }

            $request = [Net.Http.HttpRequestMessage]::new(
                [Net.Http.HttpMethod]::Get,
                "http://127.0.0.1:$port/health"
            )
            [void]$request.Headers.TryAddWithoutValidation('X-Winmng-Agent-Token', $token)
            $response = $httpClient.Send($request)
            try {
                if ([int]$response.StatusCode -eq 204) {
                    $health = $true
                    break
                }
                $report.Add("RunEx health status=$([int]$response.StatusCode)")
            } finally {
                $response.Dispose()
                $request.Dispose()
            }
        }
        Start-Sleep -Milliseconds 250
    }

    if (-not $health) { throw 'RunEx child did not return authenticated HTTP 204 within 15 seconds.' }
    $report.Add("TASK_SCHEDULER_HEALTH=204 session=$TargetSession owner_sid=$targetSid")
    $exitCode = 0
} catch {
    $report.Add("Task Scheduler RunEx probe failed: $($_.Exception.Message)")
    if ($runningTask) {
        try { $report.Add("RunEx state at failure: $($runningTask.State)") } catch { }
    }
} finally {
    if ($httpClient) { $httpClient.Dispose() }
    if ($runningTask) {
        try { $runningTask.Stop() } catch { }
    }
    if ($taskRegistered) {
        Stop-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue
    }
    if ($processId -eq 0 -and $port -gt 0) {
        $orphan = Get-CimInstance -ClassName Win32_Process -Filter "Name='winmng.exe'" |
            Where-Object { $_.CommandLine -like "*--agent-port $port*" } |
            Select-Object -First 1
        if ($orphan) { $processId = [int]$orphan.ProcessId }
    }
    if ($processId -gt 0) {
        $stopDeadline = (Get-Date).AddSeconds(3)
        do {
            $stillRunning = Get-Process -Id $processId -ErrorAction SilentlyContinue
            if (-not $stillRunning) { break }
            Stop-Process -Id $processId -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 100
        } while ((Get-Date) -lt $stopDeadline)
        if (Get-Process -Id $processId -ErrorAction SilentlyContinue) {
            $report.Add("RunEx cleanup failed: child pid=$processId is still running")
            $exitCode = 1
        } else {
            $report.Add("RunEx child pid=$processId stopped")
        }
    }
    if ($taskRegistered) {
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
        if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) {
            $report.Add("RunEx cleanup failed: task $taskName remains registered")
            $exitCode = 1
        } else {
            $report.Add("RunEx task $taskName unregistered")
        }
    }
    $report | Set-Content -LiteralPath $ResultPath -Encoding utf8
}

Write-Output $exitCode
