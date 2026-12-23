# Windows MSI

Download the x64 or ARM64 MSI from
[GitHub Releases](https://github.com/assnssters/fmngweb/releases/latest).
Installation requires administrator elevation. For a background update, also
download the standalone `.exe` from the same release for the same architecture.

## Setup page

The MSI embeds only the standalone `winmng.exe`; no source, examples,
configuration or private data is packaged. One page collects everything:

| Field | Default | Meaning |
| --- | --- | --- |
| Install folder | `%ProgramFiles%\WinMNG` | Where `winmng.exe` is installed. |
| Add WinMNG to the system PATH | on | Adds the install folder to the machine `PATH`. Open a new terminal to use `winmng`. |
| Run automatically as a Windows service | on | Installs and starts the automatic `WinMNG` service under LocalSystem. |
| Admin password | empty | Optional. Sets the web login password. Empty keeps the current password. |
| Confirm password | empty | Repeat a supplied new password. |
| Relay server | empty | Optional relay IP, `IP:PORT` or URL to add/update, for example `1.2.3.4:8766`. There is no Remove field. |

The setup page has no minimum password length; choose a strong password.

The service runs `winmng.exe --windows-service --root "%ProgramData%\WinMNG"`
with its data in `%ProgramData%\WinMNG`. A normal console `winmng` still uses
`%USERPROFILE%\.winmng`; it shares service settings only with the same `--root`.
If you clear the service option, the MSI installs a console executable and
does not stop a `winmng` you started yourself; stop that console instance
before installing in that case.

## Install, repair, upgrade, uninstall

- **Install**: copies the executable, optionally adds PATH, installs and starts
  the service, then applies the password and relay.
- **Repair** (`msiexec /fa` or Add/Remove Programs → Change → Repair): restores
  the installed files, paths and choices. It rejects a changed PATH or service
  choice; change those by upgrading or uninstalling and reinstalling. Providing
  a password or relay during repair applies it.
- **Upgrade**: installing a newer MSI replaces the old product (major upgrade).
  A fresh install page can choose new folders and options. Your data is kept.
- **Uninstall** (Add/Remove Programs, `msiexec /x`, or the maintenance page):
  stops and removes the service, deletes the executable and the managed PATH
  entry. It never deletes your data.

## Data and the relay entry on uninstall

Configuration, modules, password hash, client ID and relay state stay in the
data folder. Uninstall also **undoes the relay the MSI added**: the relay URL
and mode are saved in `HKLM\Software\WinMNG\<arch>` (`RelayUrl`, `RelayMode`)
and, when the saved mode is `add`, uninstall runs
`winmng.exe --root <datadir> --remove-relay <RelayUrl>` while the executable
still exists. A relay you added yourself (or one added outside the MSI) is not
removed. The password is never stored by the MSI.

Manage the service password from an elevated terminal with the same root,
then restart it:

```bat
winmng.exe --root "%ProgramData%\WinMNG" --setpass "YOUR_NEW_PASSWORD"
sc.exe stop WinMNG
sc.exe start WinMNG
```

No firewall rule is added automatically.

## Unattended installation

Supported MSI properties: `INSTALLFOLDER`, `DATADIR`, `ADDTOPATH=0|1`,
`INSTALLSERVICE=0|1`, `WINMNG_PASSWORD`, `WINMNG_RELAY`,
`WINMNG_RELAY_MODE=add|none`.

```bat
msiexec /i winmng-windows-x64.msi /qn ADDTOPATH=1 INSTALLSERVICE=1 WINMNG_PASSWORD="Secret123" WINMNG_RELAY=1.2.3.4:8766 WINMNG_RELAY_MODE=add /l*v install.log
msiexec /i winmng-windows-x64.msi /qn ADDTOPATH=0 INSTALLSERVICE=0 /l*v console.log
msiexec /x winmng-windows-x64.msi /qn /l*v uninstall.log
```

A bare relay IP is probed on port 8766, then 80, then 443, so a bare IP needs a
reachable relay at install time; `IP:PORT` or a URL is used as given.
`WINMNG_RELAY_MODE=none` (the default) leaves the saved relay alone, `add`
adds or updates it. The raw MSI property also accepts the legacy `remove`
value, but there is currently **no install-time removal action** for it. To
remove a relay, run `winmng.exe --root <datadir> --remove-relay <URL>` explicitly.
This is separate from the saved add-mode relay cleanup during uninstall.

## Silent background MSI update

Run the **new standalone executable**, not the older installed executable,
from an already elevated Command Prompt or an elevated/LocalSystem WinMNG
Shell:

```bat
C:\Downloads\winmng.exe --install-msi "C:\Downloads\winmng-new.msi"
C:\Downloads\winmng.exe --install-msi "C:\Downloads\winmng-new.msi" --root "C:\WinMNG data" --msi-log "C:\Logs\winmng-msi-copy.log"
```

This command never requests UAC elevation or opens installer UI. An ordinary
unelevated shell must be elevated beforehand. MSI always runs with
`/qn /norestart`; there is no automatic reboot.

The command copies the MSI and the executable running the command into a
private `%ProgramData%\WinMNG-update-<random>` directory, then starts a
temporary LocalSystem Windows service named `WinMNGUpdate-<random>`. It returns
after that worker is ready, normally after a few seconds of staging/startup,
**not** after installation finishes. The worker is an SCM service rather than
a detached child of CMD/ConPTY, so closing the originating Shell or cleaning
up its Windows Job does not own the worker's lifetime. Updating the `WinMNG`
service can disconnect the current web Shell; the queued update continues.

### Saved choices and data roots

For MSI installations from **v2.0.1 onward**, the command reads stable machine
choices from `HKLM\Software\WinMNG\<arch>` (`x64` or `arm64`). It preserves
the install folder, MSI data folder, PATH opt-in/opt-out and service choice.
It does not reset passwords, hashes, client IDs, configuration, installed
modules or relay data. It supplies an empty MSI password and
`WINMNG_RELAY_MODE=none`; it does not invoke password or relay setter commands.

| Existing installation | Root selection |
| --- | --- |
| Windows service | Its registered `--root` is authoritative. A different explicit `--root` is refused before launching a worker; this is not a data-migration command. |
| MSI console-only | Preserve the stored MSI `DATADIR`. Separately choose the console restart root from explicit `--root`, inherited WinMNG Shell context, or the invoking user's normal `%USERPROFILE%\.winmng` default. |
| Fresh install | Use explicit `--root`, otherwise inherited WinMNG Shell root, otherwise the MSI `%ProgramData%\WinMNG` data default. Normal MSI PATH/service defaults are enabled. |

Saved registry choices alone do not authorize replacing a service. Before
staging, and again in the worker, the updater checks that the live SCM
configuration uses the MSI executable, LocalSystem account and
`--windows-service --root <saved DATADIR>`. A manual or modified service is
refused, rather than stopped or silently redirected.

The **console runtime root and MSI `DATADIR` are not interchangeable**. For
example, a console-only MSI may store `%ProgramData%\WinMNG` while the actual
console uses `%USERPROFILE%\.winmng`; an update must not silently redirect it
to the service data folder. New WinMNG Shells carry the source PID, root and
startup arguments plus a graceful update-stop event. Without a service, the
worker can hand off that console and restart the updated executable with the
same token, runtime root, arguments, working directory and Windows desktop.
It verifies the source/launcher identities and agent ownership, then waits for
their graceful exit; it does not kill processes by name or guess a parent PID.

An explicit `--root` must also match an inherited Shell handoff root; use the
correct Shell/root rather than attempting to migrate a running console.

An older standalone console without this handoff event must be stopped
manually before updating; run the command using the **new standalone binary**.
In particular, the v2.0.1 executable cannot parse the new `--install-msi` flag.
A v2.0.1 **MSI service** can still be upgraded by invoking the new standalone
binary from the old service's elevated Shell: the separate worker survives
the service/Shell restart. Restarting a console without inherited handoff
context uses the selected root, not guessed arguments from unrelated processes.

### Progress and diagnostics

The command prints two absolute paths:

```text
Status: C:\ProgramData\WinMNG-update-<random>\status.json
MSI log: C:\ProgramData\WinMNG-update-<random>\msi.log
```

MSI always writes its actual `/L*v` log inside the protected staging directory;
`MSI log:` always names that private log. Optional `--msi-log PATH` requests a
**copy after installation/restart**, not a live log override. It must name a
**new file** in an existing directory outside the data/install roots; existing
files are never overwritten. The receipt additionally prints
`MSI log copy after completion: <absolute destination>`. The copy uses
create-new semantics so a destination replaced during the update cannot be
overwritten by privileged MSI logging. An MSI failure also attempts a copy
without replacing the original MSI error. A copy failure is reported in status;
the private log remains available even if installation/restart already succeeded.

Read the status from another elevated terminal, for example
`type "<absolute status.json path>"` in CMD or
`Get-Content -LiteralPath '<absolute status.json path>' -Raw` in PowerShell.
The status includes:

```json
{"state":"installing","msi_exit_code":null,"reboot_required":false,"error":null}
```

| `state` | Meaning |
| --- | --- |
| `queued` | Worker accepted the staged update. |
| `installing` | Installation phase, including source shutdown before MSI execution. |
| `restarting` | MSI succeeded; service/console restart is still in progress. |
| `completed` | Installation **and** restart succeeded. |
| `failed` | An update step, status publication or the requested log copy failed; inspect `error` and the private MSI log. |

A successful immediate command exit only confirms the worker handoff.
**Only `state=completed` means the update succeeded.** `msi_exit_code` is
nullable until MSI exits; MSI codes `0`, `3010` and `1641` are success codes,
with the latter two setting `reboot_required=true`. Schedule any required
reboot yourself. Do not interpret `restarting`, an MSI success code alone or
the disappearance of the old Shell as completion.

Status publication retries transient file-sharing conflicts for up to two
seconds without truncating the published JSON. An `installing` publication
failure leaves the source untouched; a `restarting` publication failure still
attempts restart and reports the error. Recovery does not turn an MSI failure
into success, nor start a duplicate of a console that has not exited.

The worker removes its temporary service when done and removes the staged
MSI and private plan. It retains `status.json`, the staged worker executable
and its private MSI log, independently of any requested log copy.
Keep these on failure; remove the owned staging directory when diagnostics
are no longer needed and its worker has exited.

### Native Windows regression smoke

On an isolated **elevated native Windows** runner with no WinMNG registration
or service, run:

```powershell
.\installer\windows_background_smoke.ps1 -Binary C:\Downloads\winmng.exe -Msi C:\Downloads\winmng-new.msi
# Exercise a clean background installation with Unicode/spaced --root and MSI defaults:
.\installer\windows_background_smoke.ps1 -Binary C:\Downloads\winmng.exe -Msi C:\Downloads\winmng-new.msi -FreshInstall
# Exercise a real older MSI baseline, for example v2.0.1, with the NEW command:
.\installer\windows_background_smoke.ps1 -Binary C:\Downloads\winmng.exe -Msi C:\Downloads\winmng-new.msi -PreviousMsi C:\Downloads\winmng-2.0.1.msi
# Instead of CMD, perform that same baseline -> new update through its web Shell:
.\installer\windows_background_smoke.ps1 -Binary C:\Downloads\winmng.exe -Msi C:\Downloads\winmng-new.msi -PreviousMsi C:\Downloads\winmng-2.0.1.msi -FromShell
```

The smoke uses unique temporary install/data folders and synthetic password,
ID, relay-state and module fixtures. Use an older `-PreviousMsi` for a real
major upgrade; omitting it tests reapplying the same package. The default CMD
path requires a live SYSTEM/SCM worker after CMD exits; this is **not** a
ConPTY-close test.

`-FreshInstall` skips the baseline install and cannot be combined with
`-PreviousMsi` or `-FromShell`. It tests the explicit Unicode/spaced data root,
the default service and PATH opt-in, fixture password/data preservation, and
owned uninstall without restoring unrelated PATH entries. It refuses existing
default install/data directories. CI runs this first, then both real v2.0.1
upgrade modes, before the other MSI smokes.

`-FromShell` requires Node.js and `tests/windows_msi_shell_smoke.cjs`. It
selects the Shell helper **instead of** CMD for the baseline-to-new update,
not a second reinstall after the upgrade. The script invokes the helper's
CLI as `node <absolute helper path> <base> <newbinary> <newmsi>`, with the
synthetic password only in the process environment as
`WINMNG_MSI_SMOKE_PASSWORD` (restored afterward). The helper must receive an
actual PTY DELETE **200 while status is nonterminal**, then wait for
`completed`; any helper/delete failure fails the smoke without a CMD fallback.
Legacy shells such as v2.0.1 omit the newer `windows_pty` metadata; the helper
validates it when present and always requires an actual, non-redirected Windows
console at the requested 360-column size before running the MSI command.
Its stdout JSON receipt is `{statusPath,status,beforeClose}`. Since the helper
returns after completion, this branch skips the CMD-only live-worker checks.

Both paths check staging ownership, terminal status, worker cleanup, the
restarted service and authenticated login, unchanged saved MSI choices and
byte-for-byte fixture preservation. The smoke uninstalls only its own MSI and
removes its own temporary/staging directories after success; failure retains
the installation and artifacts for diagnosis. See the Windows x64 and ARM64
jobs in [Build installers](https://github.com/assnssters/fmngweb/actions/workflows/installers.yml)
for the native test results. These upgrade tests cover the MSI-installed service;
console-only restart with an inherited handoff is a separate scenario.

## Version check

The setup and maintenance pages show the MSI version and the installed
product version. To check from a shell, use Add/Remove Programs or:

```powershell
Get-Package -Name WinMNG
winmng --version
```

## Build

Build with the .NET 8 SDK on Windows after producing a release binary:

```powershell
.\installer\windows\build.ps1 -Binary .\target\x86_64-pc-windows-msvc\release\winmng.exe -Architecture x64 -Version 2.0.0 -Output .\artifacts\winmng-windows-x64.msi
```

`build.ps1` validates the PE architecture, installs pinned WiX 5.0.2 tools in
a temporary directory and emits only the MSI. `package.ps1` is a convenience
entry point using a built Cargo target. The workflow builds and smoke-tests
both architectures, then uploads only the MSI artifact.

## Legacy manual service scripts

`install-service.ps1` and `uninstall-service.ps1` remain manual tools for
existing deployments; use one installation method at a time. They keep their
native service mode (elevating when needed), their per-user scheduled task
mode (`-UserMode`) and an opt-in firewall rule (`-OpenFirewall`). They also
replace an existing service instead of registering a second one, and accept
`-Password`/`-Relay` (install) and `-Relay` (uninstall) to change the data root
they manage. The native service name is fixed to `WinMNG`; custom names require
`-UserMode`.

```powershell
.\install-service.ps1 -Password "Secret123" -Relay 1.2.3.4:8766
.\uninstall-service.ps1 -Relay 1.2.3.4:8766
```
