# Independent reviewer status — 2026-12-13

NOT READY: first `- ` task in UTODO.md (Linux self-extracting installers,
Windows MSI, separate Actions workflow). Exact task text remains unchanged.
Only this task was reviewed; no subsequent task was taken.

Implementation and prior review retained:
- Linux archives embed a single gzip static ELF per architecture; validate
  OS/CPU/SHA/runtime, colored output and atomic executable replacement.
- MSI offers elevated path/PATH/service installation, protected service data,
  native SCM host, explicit absolute --root and graceful service shutdown.
- Manual Build installers workflow builds four musl/MSVC targets with target
  caches/static-link checks; uploads only installers, no private data/source.
- 105f4b9 refreshes ACL component for changed roots; 58199b6/4345a91 add
  native UI, upgrade, option/repair and changed-root smoke scripts to CI.
- f286a60 fixed checked UI state for restored/CLI opt-outs (0).

This review's committed fixes:
- 7ee5bd1: native UI smoke edits Unicode PathEdit and Browse/OK paths;
  verifies submitted INSTALLFOLDER/DATADIR and aborts before installation.
- a0e05bc: repair rejects changed PATH/service choices before costing,
  preventing saved choices from disagreeing with installed components.
- d759b4d: repair restores installed binary/data roots even when CLI paths
  differ. Fresh installs/major upgrades keep explicit path overrides.
- 5818d70: preserve isolated fixture/logs if cleanup uninstall fails.
- Native smoke now checks rejected option changes and attempted root moves
  for all four installed option combinations, including saved registry state.

Reviewer verification completed locally on final source:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked                         # 137 passed
    node --test tests/*.test.cjs                 # 178 passed, none skipped
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cargo check --tests --locked --target x86_64-pc-windows-gnu
    node tests/standalone_smoke.cjs ./target/release/winmng
    node tests/https_smoke.cjs ./target/release/winmng
    node tests/relay_smoke.cjs ./target/release/winmng
    node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
    /tmp/fmngweb-actionlint/actionlint .github/workflows/installers.yml
    git diff --check
Windows GNU is type-check only; two existing cfg-specific import warnings.
Linux x64 runs natively; ARM64 real payload runs via QEMU/binfmt plus ARM64
BusyBox shell. Both static payloads passed fresh packaging, --check, install
into Unicode/quotes/semicolon/dollar paths, bytes/mode/data preservation and
installed standalone HTTP/API smoke. No Linux blocker found.
Artifacts: /tmp/winmng-independent-linux-review-VHNsc4 (outside Git).

Final x64/ARM64 WiX definitions compile/link/default ICE validate under Wine
WiX 5.0.2 using harmless PE fixtures, NOT WinMNG Windows runtime. Compiled
MSI COM query: restore/default actions 51–57, guard 58, CostInitialize 800
in both UI/execute sequences. UI embedded C# also compiles locally.
Fixtures: /tmp/winmng-review-roots-{x64,arm64}.msi (outside Git).

Still missing before DONE:
- Native Windows x64/ARM64 execution of real MSVC MSI: UI/defaults/restored
  opt-outs/Unicode chooser, install, repair, SCM stop/start, uninstall, PATH,
  maintenance guards, major upgrades, changed-root ACL and data preservation.
- Native Linux ARM64 install/runtime (QEMU evidence is recorded above).
- Actual hosted Build installers workflow result; no push/dispatch performed.
Build using installer/windows/build.ps1 on native Windows, run
installer/windows_ui_smoke.ps1 -Msi REAL_MSI, then windows_smoke.ps1
-Msi REAL_MSI -UpgradeMsi HIGHER_VERSION_MSI. CI already invokes both.

Browser smoke retried with installed Google Chrome: CDP Page.navigate
timed out before UI tests; cannot claim browser smoke passed. HTTP/API did.

Latest release preview is running: http://127.0.0.1:8767 ; PID 2925904.
Root: /tmp/fmngweb-build-preview-g6Py8I/data (same temporary root).
Login/CSS/settings JS HTTP 200; process SHA matches final x64 musl release
and ./winmng. Existing config hash preserved; binaries remain outside Git.
No real user data changed, client files removed or other UTODO tasks edited.
