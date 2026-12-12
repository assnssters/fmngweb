# Independent REVIEWER installer status — 2026-12-13

NOT READY. Only the first `- ` task in UTODO.md was reviewed: Linux shell
self-extracting installers, Windows MSI and a separate Actions workflow.
UTODO.md is unchanged; no later task was taken. No DONE claim is made.

Release blocker found in this review:
- Product.wxs installs the selected INSTALLFOLDER executable as LocalSystem
  when INSTALLSERVICE=1. UI.wxs accepts an arbitrary folder; the MSI neither
  validates nor protects executable-folder permissions. An existing folder
  writable by an ordinary user can allow service executable replacement.
  Default Program Files with normal ACLs avoids this specific issue.
  Evidence: authored source and compiled MsiLockPermissionsEx table, which
  contains only a DATADIR permission row. No native exploit test was run.
- Before sign-off, reject unsafe service roots using native permission,
  ownership and parent replacement checks; prove ordinary users cannot
  replace the executable. Verify preexisting DATADIR ownership and child
  permissions too. Its current D:P ACL alone does not establish those.
  Do not blindly rewrite ACLs/ownership of arbitrary user-selected folders
  or delete existing data as a fix.

Fix committed in this review:
- 123251b: Linux packager rejects directory archive output before staging;
  previously mv put a randomly named archive inside and reported success.
  Regression checks failure and that the output directory stays empty.
- 81f1c99: early review checkpoint. Three agents independently reviewed
  Linux, MSI and workflow/SCM. No other confirmed small SCM/workflow defect.

Current implementation retained:
- Linux per-architecture gzip/static ELF, OS/CPU/SHA/runtime checks, colors,
  confirmation and atomic replacement. No source/private data in payload.
- Elevated MSI folder/PATH/service UI, options enabled by default, native
  SCM and explicit service data root. Repair/upgrade guards and Secure
  AppSearch transfer keep previous roots/options through UI elevation.
- Manual Build installers workflow builds four native musl/MSVC targets,
  checks static linking, caches per target and publishes only installers.

Verification completed by this reviewer on final source:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked -- --test-threads=1       # 137 passed
    node --test tests/*.test.cjs                 # 180 passed, no skips
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cargo check --tests --locked --target x86_64-pc-windows-gnu
    node tests/standalone_smoke.cjs ./target/release/winmng
    node tests/https_smoke.cjs ./target/release/winmng
    node tests/relay_smoke.cjs ./target/release/winmng
    node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
    /tmp/fmngweb-actionlint/actionlint .github/workflows/installers.yml
    git diff --check
Windows GNU is type-check only, with two existing cfg import warnings.
Browser smoke with Google Chrome timed out at CDP Page.navigate before UI
tests; it did not pass. Standalone HTTP/API, HTTPS/WSS and relay did pass.

Real x64 musl payload freshly packaged, checked and installed into a path
with Unicode/quotes/semicolon/dollar; exact bytes/mode and installed
standalone HTTP/API passed. Independent Linux agent also checked existing
data preservation. Main fixture: /tmp/winmng-review-final-3yrsk9ob.
ELF has no interpreter/NEEDED libraries. Linux installer suite: 13 passed.

Remaining verification after permission hardening:
- Native MSVC MSI x64/ARM64 UI/elevation, chooser, install/repair, SCM/PATH,
  uninstall/upgrades, changed roots, low-privilege replacement rejection
  and existing-data preservation. No native Windows host here. Build with
  installer/windows/build.ps1, then windows_ui_smoke.ps1 and
  windows_smoke.ps1 -Msi REAL_MSI -UpgradeMsi HIGHER_VERSION_MSI.
- Native Linux ARM64 and actual hosted Build installers workflow. Earlier
  QEMU/binfmt and Wine WiX fixture validation remain in UPDATE.md; neither
  establishes native runtime. No push/dispatch was performed.

Fresh release preview: http://127.0.0.1:8767 ; PID 3355084
Root: /tmp/fmngweb-build-preview-g6Py8I/data
Login/CSS/settings JS HTTP 200; process SHA matches x64 musl release and
./winmng. Existing config hash preserved. No real data changed.
Binaries/installers/private data remain outside Git.
