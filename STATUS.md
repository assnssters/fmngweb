# REVIEWER status — 2026-12-13

IN PROGRESS: Reviewing only the first "- " task in UTODO.md: reusable
File Manager server-path selection dialog. UTODO.md remains unchanged
until final release verification. No next task started or real data changed.
Baseline reviewer checks: fmt, Clippy, 145 Rust tests, 217 Node tests, GNU
and musl release builds; GNU direct/relay picker Chromium and standalone
passed. General browser smoke reproduced host CDP Page.navigate timeout.
Confirmed and fixed rename label mismatch when backend trims a new name;
the release Chromium regression failed before the fix as expected. Final
rebuild, complete picker smoke and preview restart are pending.

Implementation / commits:
- 5c3b8c8: WinMNGFiles.pick({mode,path}) shared by built-in tabs and
  same-origin module frames; Promise returns {path,name,isDirectory}
  only after Select, null on cancel. File rows select; folders open and
  allow selecting current folder. Basic create file/folder, rename,
  upload, native path entry/up/drives and 100-row paging.
- Module file/directory/folder fields expose Browse and save via the
  existing serialized config flow; README documents the shared API.
- files/backend.rs adds authenticated create (create_new/create_dir,
  safe_child, no overwrite) and pick (metadata/type/path revalidation,
  no recursive folder-size scan). Three Rust regressions added.
- c9a83b9: independent review fixed mutation-refresh overlap and stale
  rename target; cancel aborts requests, late responses stay inert.
  Native dialog cancel preserves composition; viewport follows keyboard,
  rotation/zoom and keeps Select/Cancel visible on short screens.
- Assets are embedded in assets.rs; source client retained. No dependency
  or sample module added. e41b464 adds full release Chromium smoke.

Verification completed locally:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1: 145 passed
- node --test tests/*.test.cjs: 217 passed, no skips
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- node tests/standalone_smoke.cjs ./target/release/winmng
- node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
- node tests/files_picker_browser_smoke.cjs ./target/release/winmng
- node tests/files_picker_browser_smoke.cjs ./target/release/winmng --relay
- The same two picker browser commands passed with final musl binary.
  Tests use complete shipped settings client, embedded assets, real API
  and isolated temporary data; file page + authenticated API bridge
  works around host HTTP CDP navigation stall. Includes create/rename/
  upload, Unicode/HTML safety, explicit confirmation, modes, concurrent
  calls, failed validation, delayed cancel, refresh/rename regressions,
  native cancel/composition, iframe delegation and relay URL scoping.
  Geometry checked at 390/320/280x180 plus offset 300x240 IME viewport.
- git diff --check; UTODO diff empty; static musl PIE stripped has no
  ELF interpreter or NEEDED shared libraries.

Running final preview: http://127.0.0.1:8767 ; PID 753820
Temporary data root: /tmp/fmngweb-build-preview-g6Py8I/data
Restarted previous session preview with same root; config bytes unchanged.
Login, picker JS/CSS, style and settings JS HTTP200; picker APIs reject
unauthenticated calls HTTP401. Process SHA matches final musl release
and ignored ./winmng (10,820,104 bytes).

Incomplete / limits:
- No outstanding implementation work for this task; reviewer pending.
- files_dialogs_browser_smoke still fails CDP Page.navigate on this host
  before UI assertions, matching prior STATUS. New picker Chromium
  suite passes through the complete embedded-client bridge workaround.
- Physical Android keyboard, Windows/ARM64 runtime and hosted CI not run.
- Earlier reviewer completed View only; history remains in UPDATE.md.
- Unrelated prior installer blocker: MSI LocalSystem INSTALLFOLDER ACL
  safety and existing DATADIR owner/child ACL checks remain outside task.
  Do not rewrite arbitrary ACLs or delete user module/data directories.
