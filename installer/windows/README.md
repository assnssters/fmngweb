# Windows MSI

Download the x64 or ARM64 MSI from the **Build installers** GitHub Actions
workflow (`.github/workflows/installers.yml`). Installation requires
administrator elevation.

## Setup page

The MSI embeds only the standalone `winmng.exe`; no source, examples,
configuration or private data is packaged. One page collects everything:

| Field | Default | Meaning |
| --- | --- | --- |
| Install folder | `%ProgramFiles%\WinMNG` | Where `winmng.exe` is installed. |
| Add WinMNG to the system PATH | on | Adds the install folder to the machine `PATH`. Open a new terminal to use `winmng`. |
| Run automatically as a Windows service | on | Installs and starts the automatic `WinMNG` service under LocalSystem. |
| Admin password | empty | Optional. Sets the web login password (at least 8 characters). Empty keeps the current password. |
| Relay server | empty | Optional relay IP, `IP:PORT` or URL, for example `1.2.3.4:8766`. |
| Relay mode: Add or update / Remove | add | Whether the relay above is added or removed. |

The service runs `winmng.exe --windows-service --root "%ProgramData%\WinMNG."`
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
`WINMNG_RELAY_MODE=add|remove|none`.

```bat
msiexec /i winmng-windows-x64.msi /qn ADDTOPATH=1 INSTALLSERVICE=1 WINMNG_PASSWORD="Secret123" WINMNG_RELAY=1.2.3.4:8766 WINMNG_RELAY_MODE=add /l*v install.log
msiexec /i winmng-windows-x64.msi /qn ADDTOPATH=0 INSTALLSERVICE=0 /l*v console.log
msiexec /x winmng-windows-x64.msi /qn /l*v uninstall.log
```

A password shorter than 8 characters is rejected before anything is installed.
A bare relay IP is probed on port 8766, then 80, then 443, so a bare IP needs a
reachable relay at install time; `IP:PORT` or a URL is used as given.
`WINMNG_RELAY_MODE=none` (the default) leaves the saved relay alone, `add`
adds or updates it and `remove` removes it.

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
