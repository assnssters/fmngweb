# Independent reviewer status — 2026-12-13

Review in progress for the first UTODO installer task only; UTODO unchanged.
Latest implementation diff inspected; two independent platform audits active.
Reviewer reran fmt, Clippy, 137 Rust tests, 176 Node tests, release build
and actionlint successfully. Standalone release HTTP smoke passed.
Native Windows install/repair/upgrade/service/UI remains unverified.
The installer workflow is not available on origin (GitHub API HTTP 404);
no hosted run can be claimed. Browser smoke needs a Chromium executable.

Prior implementation handoff follows.

DONE implementation: first `- ` task in UTODO.md, Linux self-extracting
installers + Windows MSI + separate Actions workflow. UTODO is unchanged.
No subsequent task was taken.

What changed:
- installer/linux/: embedded gzip binary per arch, static ELF validation,
  OS/CPU/SHA/runtime checks before installation, colored UI, atomic replace.
- installer/windows/: compact native MSI UI, admin/path chooser, PATH and
  automatic LocalSystem service ON by default, repair/upgrade persistence.
  Protected ProgramData service data survives uninstall; no user data bundled.
- src/windows_service.rs + main.rs: native SCM, --windows-service with
  explicit absolute --root; RUNNING after bind, graceful STOP/SHUTDOWN.
- .github/workflows/installers.yml: manual Build installers, four musl/MSVC
  targets, per-target cache, installer-only artifacts and isolated smoke tests.
- README + platform docs; legacy packaging entry point now MSI.

Commits: 3b7749d scope, 92ec01c Linux/SCM/workflow, ef0cc70 README,
52d2cf6 MSI, c19a4a1 input validation/legacy compatibility.
This handoff and UPDATE.md are committed together after verification.

Verified locally (all passed):
```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked                         # 137 Rust tests
node --test tests/*.test.cjs                 # 176 tests
cargo build --release --locked
cargo build --release --locked --target x86_64-unknown-linux-musl
node tests/standalone_smoke.cjs ./target/release/winmng
node tests/https_smoke.cjs ./target/release/winmng
node tests/relay_smoke.cjs ./target/release/winmng
/tmp/fmngweb-actionlint/actionlint .github/workflows/installers.yml
git diff --check
```
Linux actual package/check/install into temporary prefix, byte comparison
and standalone smoke also passed:
```sh
sh installer/linux/package.sh target/x86_64-unknown-linux-musl/release/winmng x86_64-unknown-linux-musl artifacts/winmng-2.0.0-linux-x64.sh
sh artifacts/winmng-2.0.0-linux-x64.sh --check --no-color
# Install with --yes --prefix TEMP_DIRECTORY; then run standalone smoke.
```
PowerShell/XML parse and PE/version/output rejection harness passed.
WiX 5.0.2 compiled/linked/bound/ICE-validated exact XML for x64 + ARM64
under Wine using harmless PE fixtures; this was not Windows server runtime.
Windows GNU --tests type-check passed.

Incomplete verification: hosted CI/native Windows install/repair/service/
uninstall and real ARM64 runtime have not run. Local ARM64 MSVC check
stopped in ring because Windows SDK headers are absent. Native follow-up:
```powershell
.\installer\windows\build.ps1 -Binary .\target\x86_64-pc-windows-msvc\release\winmng.exe -Architecture x64 -Version 2.0.0 -Output .\artifacts\winmng-2.0.0-windows-x64.msi
.\installer\windows_smoke.ps1 -Msi .\artifacts\winmng-2.0.0-windows-x64.msi
```
Build installers workflow performs these checks for both Windows targets.

New native release running: http://127.0.0.1:8767, PID 2228134.
Same temporary root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/CSS/JS HTTP 200; process SHA matches release; existing config preserved.
./winmng and artifacts/winmng-2.0.0-linux-x64.sh remain outside Git.
No real data changed; no client files removed.
