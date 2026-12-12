# Windows MSI

Download the x64 or ARM64 MSI from the separate Build installers GitHub Actions
workflow. Windows Installer presents one compact page with an install folder
chooser and two options, both enabled initially:

- Add the executable folder to the system PATH. Open a new terminal to use it.
- Install and start the automatic WinMNG Windows service under LocalSystem.

Installation requires administrator elevation. The MSI embeds only the
standalone winmng.exe; no source, examples, configuration or private data
is packaged. Windows Installer handles stop/start, repair, uninstall and major
version upgrades. Installing the other architecture requires uninstalling the
current package first.

The service uses %ProgramData%\WinMNG, explicitly passed with --root. Its
directory is restricted to SYSTEM and Administrators. Manage the service
password from an elevated terminal using the same root, then restart it:

    winmng --root "$env:ProgramData\WinMNG" --setpass "YOUR_NEW_PASSWORD"
    Restart-Service WinMNG

A normal console invocation continues to use %USERPROFILE%\.winmng; it
shares service settings only when passed the same --root. Uninstall removes
the executable, service and managed PATH entry while retaining configuration,
modules, passwords, IDs and other data. No firewall rule is added automatically.

Unattended installation supports INSTALLFOLDER, DATADIR, ADDTOPATH=0|1
and INSTALLSERVICE=0|1. Repair restores the installed paths and choices even
when different paths are supplied on the command line;
changing PATH/service choices during repair is rejected before installation.
Change these options or move installation/data directories during a major
version upgrade or after uninstalling and reinstalling. Explicit command-line
values take precedence for those installations. For example:

    msiexec /i .\winmng-windows-x64.msi /qn ADDTOPATH=1 INSTALLSERVICE=0 /l*v install.log
    msiexec /x .\winmng-windows-x64.msi /qn /l*v uninstall.log

Build with the .NET 8 SDK on Windows, after producing a release binary:

    .\installer\windows\build.ps1 -Binary .\target\x86_64-pc-windows-msvc\release\winmng.exe -Architecture x64 -Version 2.0.0 -Output .\artifacts\winmng-windows-x64.msi

build.ps1 validates the PE architecture, installs pinned WiX 5.0.2 tools in a
temporary directory, and emits only the MSI. package.ps1 is a convenience
entry point using a built Cargo target. install-service.ps1 and
uninstall-service.ps1 remain legacy manual tools for existing deployments;
use one installation method at a time. Their scheduled task mode keeps the
interactive user's data root and their optional firewall flag remains opt-in.
The native service name is fixed to WinMNG; custom legacy names require
scheduled task mode via -UserMode.
