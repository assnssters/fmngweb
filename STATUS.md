# Independent REVIEWER installer status — 2026-12-13

Current review: clean working tree at 98429bc; reviewing latest installer diff,
running build/test and actual temporary installs with three independent agents.
Native Windows and hosted workflow evidence are still required for sign-off.

Only the first `- ` task in UTODO.md was handled: Linux self-extracting
installers, Windows MSI and a separate Actions workflow. UTODO.md is unchanged.
Implementation is present; NOT READY for full sign-off until native Windows
and hosted workflow verification below. No later task was taken.

Implemented and retained:
- Linux per-architecture archives embed one gzip static ELF; check OS, CPU,
  SHA/runtime, show colors and replace the executable atomically.
- Elevated MSI offers folder/PATH/service choices (both enabled by default),
  native SCM hosting, explicit protected data root and graceful shutdown.
  Repair preserves installed roots/options; upgrades can choose new roots.
- Manual Build installers workflow builds four native musl/MSVC targets,
  checks static linking, caches per target and publishes only installers.
- Earlier review added Unicode PathEdit/Browse, repair/option guards,
  upgrades, changed-root ACL and data-preservation native smoke coverage.

This worker's committed changes:
- 0e6d8e7 + e482972: secure all five AppSearch result properties so previous
  roots/options and other-architecture detection survive UI-to-execute
  elevation. AppSearch is skipped in execute after it ran in UI.
- d46c367: regression parses real WiX XML and checks all search results
  are public and Secure=yes.
- 0e5bd7d: native UI smoke checks searched roots and restored 0/1 options
  in the execute server's Property(S) log after deliberate early abort.

Verification completed locally on final installer source:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked -- --test-threads=1       # 137 passed
    node --test tests/*.test.cjs                 # 179 passed, no skips
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cargo check --tests --locked --target x86_64-pc-windows-gnu
    node tests/standalone_smoke.cjs ./target/release/winmng
    node tests/https_smoke.cjs ./target/release/winmng
    node tests/relay_smoke.cjs ./target/release/winmng
    node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
    /tmp/fmngweb-actionlint/actionlint .github/workflows/installers.yml
    git diff --check
Windows GNU is type-check only, with two existing cfg-specific import warnings.
Initial parallel Rust suite: 136 passed, one PTY readiness timeout; isolated
rerun and complete serial suite passed. No unrelated shell code changed.
Browser smoke retried with Google Chrome: CDP Page.navigate timed out before
UI tests; browser smoke did not pass. Standalone HTTP/API did pass.

Real x64 musl payload freshly packaged, checked and installed into paths with
Unicode/quotes/semicolon/dollar; bytes/mode/data preservation and installed
standalone HTTP/API smoke passed. Fixture: /tmp/winmng-worker-linux-viydNl.
Prior ARM64 QEMU/binfmt + ARM64 BusyBox installer/runtime evidence is retained
in UPDATE.md; it does not establish native ARM64 execution.

Final x64/ARM64 WiX compile/link/default ICE validation passed under Wine
WiX 5.0.2 using harmless PE fixtures, NOT WinMNG Windows runtime. COM queries
confirmed all nine required SecureCustomProperties in each compiled MSI.
PowerShell/XML parsing and embedded native-UI C# compilation passed.
Fixtures: /tmp/winmng-review-secure-{x64,arm64}.msi (outside Git).

Incomplete / next reviewer verification:
- Run real MSVC MSI natively on Windows x64/ARM64: UI/elevation/state
  transfer, Unicode chooser, install/repair/SCM/PATH/uninstall, upgrades,
  changed-root ACL and preservation. No native Windows runtime is available
  here. Build via installer/windows/build.ps1, then run
  installer/windows_ui_smoke.ps1 -Msi REAL_MSI and
  installer/windows_smoke.ps1 -Msi REAL_MSI -UpgradeMsi HIGHER_VERSION_MSI.
- Native Linux ARM64 installer/runtime and actual hosted Build installers
  workflow result remain unverified. No push or dispatch was performed.

Release preview restarted with the same temporary root:
http://127.0.0.1:8767 ; PID 3208063
Root: /tmp/fmngweb-build-preview-g6Py8I/data
Login/CSS/settings JS HTTP 200; process SHA equals final x64 musl release
and ./winmng; existing config hash preserved. No real data changed.
Binary/installers/private data remain outside Git.
