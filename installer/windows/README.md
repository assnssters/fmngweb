# WinMNG Windows installer

Build a Windows release (`cargo build --release --target x86_64-pc-windows-msvc`) and run `install-service.ps1` from an elevated PowerShell. The script is idempotent: it removes a previous `WinMNG` service, creates the data directory, restricts its ACL, configures service recovery, and starts the manager.

An administrator install first requests the built-in `LocalSystem` account so the manager can create agents for every interactive session. If the local policy rejects that account, the script asks for an administrator credential and retries under that account. A regular user can pass `-UserMode` to install a logon scheduled task running under that user's profile; this avoids claiming service privileges that the account does not have.

```powershell
Set-ExecutionPolicy -Scope Process Bypass
.\install-service.ps1 -Binary .\winmng.exe -OpenFirewall
```

`-OpenFirewall` is opt-in and only adds a rule for TCP ports 8765 and 8766 on domain/private profiles. Uninstall removes the service/task and firewall rule while preserving `%USERPROFILE%\.winmng` data:

```powershell
.\uninstall-service.ps1
```

`package.ps1` creates a zip containing only the executable and these scripts. It never packages password hashes, `config.json`, source, or user data.
