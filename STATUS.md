# Independent reviewer status — 2026-12-13

NOT READY: first `- ` task in UTODO.md (Linux self-extracting installers,
Windows MSI, separate Actions workflow). That exact task remains unchanged.
Only this task was reviewed; no subsequent task was taken.

Review fix committed:
- f286a60: restored/CLI MSI opt-outs (`0`) previously appeared checked.
  UI.wxs now uses separate nullable UI properties and submits explicit 0/1
  execution choices. XML-driven regression exercises all 16 combinations
  of starting values and independent toggles.
- 058dfb2: early independent-review checkpoint.

Implementation retained from prior worker:
- Linux .sh embeds one gzip static ELF per architecture, validates OS/CPU,
  SHA/runtime before writing, colored UI and atomic executable replacement.
- Native per-machine MSI offers admin/path/PATH/service, defaults ON;
  protected persistent service data; no source or private data bundled.
- Native SCM host, explicit absolute --root, RUNNING after bind, graceful stop.
- Manual Build installers workflow: four musl/MSVC targets, per-target cache,
  static-link checks, installer-only upload and isolated smoke tests.
- Implementation commits: 92ec01c, ef0cc70, 52d2cf6, c19a4a1; handoff 94a0655.

Reviewer verification completed locally:
```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked                         # 137 passed
node --test tests/*.test.cjs                 # 177 passed after fix
cargo build --release --locked
cargo build --release --locked --target x86_64-unknown-linux-musl
cargo check --tests --locked --target x86_64-pc-windows-gnu
node tests/standalone_smoke.cjs ./target/release/winmng
node tests/https_smoke.cjs ./target/release/winmng
node tests/relay_smoke.cjs ./target/release/winmng
/tmp/fmngweb-actionlint/actionlint .github/workflows/installers.yml
git diff --check
```
Windows GNU was type-check only; two existing cfg-specific unused-import
warnings in files/shell. No Windows runtime claim. Musl ELF has no interpreter
or NEEDED entries. Independent Linux reviewer packaged the real musl binary,
ran --check, installed to a temporary path with spaces, compared bytes and
passed standalone HTTP/API smoke. No Linux blocker found.

Both current x64/ARM64 WiX definitions compile/link/bind/default ICE validate
under Wine WiX 5.0.2 with harmless PE fixtures; not WinMNG Windows runtime.
Fixture outputs: /tmp/winmng-msi-review-fixtures/.

Still missing before this task can be marked DONE:
- Native Windows x64/ARM64 real MSI install, repair, service stop/start,
  uninstall, PATH opt-out and data-preservation smoke.
- Actual interactive UI/defaults/restored opt-out checks and major-upgrade
  tests (current windows_smoke.ps1 does not test UI/major upgrades).
- Verify reinstall/upgrade with changed DATADIR applies the private ACL to
  the new location; permanent component keypath reuse warrants checking.
- Real Linux ARM64 install/runtime. Hosted workflow has not run; origin
  workflow lookup returned HTTP 404. No push or external workflow triggered.
Native command: ./installer/windows_smoke.ps1 -Msi PATH_TO_REAL_MSI
Build MSI first with installer/windows/build.ps1 on native Windows.

Browser smoke attempted: default Chromium command missing; using installed
google-chrome reached CDP but timed out at Page.navigate before UI tests.
This run cannot claim browser smoke passed. HTTP/API smoke above did pass.

Release preview restarted using the same temporary data directory:
URL: http://127.0.0.1:8767 ; PID 2509915.
Root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/CSS/settings JS HTTP 200; process SHA matches latest x64 musl release
and ./winmng. Existing config hash preserved. Binary/artifacts outside Git.
No real user data changed or client files removed.

Independent review continuation 2026-12-13 (HEAD 4345a91):
- Reviewing new UI smoke, major upgrades and changed-root ACL fix with three
  read-only agents; rerunning local build/test and actual Linux installation.
- Commits 105f4b9/58199b6/4345a91 add ACL refresh and native UI/upgrade
  coverage. These scripts still need real Windows execution evidence.
- Only first UTODO task is in scope; its exact line remains unchanged.
