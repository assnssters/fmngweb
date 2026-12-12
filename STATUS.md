# REVIEWER status — 2026-12-13

DONE: Reviewed and completed only the first "- " task in UTODO.md:
reusable File Manager server-path selection dialog. Removed exactly that
line; all other UTODO bytes are unchanged. No next task started.

Implementation and independent review:
- Reviewed worker commits 5c3b8c8..be7aab2 and their complete change from
  ccfc2ef; another agent reviewed frontend, IME and backend independently.
- Shared WinMNGFiles.pick supports file/directory/any, explicit Select,
  cancel/abort, module fields and same-origin iframe delegation. Basic
  create file/folder, rename/upload, native paths and 100-row paging work.
- Authenticated create refuses overwrite; pick revalidates actual type
  without opening special files or recursively walking directories.
- 671c9a4 fixed selection label after rename trims surrounding whitespace;
  reproduced failing Chromium assertion before fix, passed after rebuild.
- 361fdfc extends release browser checks for pagination/retained selection,
  authenticated endpoints, disabled files in directory mode and caller abort.
- Source client retained, assets embedded; no dependency or example added.

Verification completed locally on final client/release:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1: 145 passed
- node --test tests/*.test.cjs: 217 passed, no skips
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- tests/standalone_smoke.cjs passed with both release binaries.
- tests/files_picker_browser_smoke.cjs passed direct and --relay with
  both GNU and musl binaries, including new review regressions.
- Full embedded settings client in Chromium + real authenticated APIs:
  create/rename/upload, UTF-8/HTML safety, explicit selection, cancel,
  concurrent calls, mutation refresh, stale rename, revalidation, iframe,
  paging, theme/language and mobile geometry/IME viewport all passed.
- Independent Chromium native Vietnamese IME + Enter did not submit the
  create form while composing. git diff --check passed.
- musl ELF static PIE stripped, 10,820,104 bytes; no INTERP or NEEDED.

Running final preview: http://127.0.0.1:8767 ; PID 1024619
Temporary data root: /tmp/fmngweb-build-preview-g6Py8I/data
Restarted previous session preview with same root; config bytes unchanged.
Login, picker JS/CSS, style and settings JS HTTP200; picker APIs HTTP401
without authentication. Served picker contains the rename fix. Process
SHA matches final musl release and ignored ./winmng. No real data changed.

Limits / retained context:
- General browser_smoke reproduces host CDP Page.navigate timeout before
  UI assertions. Independent attempts with initial HTTP URL, localhost,
  direct proxy and stopLoading also left a blank renderer. Picker suite
  uses a file page with the entire embedded client and authenticated API
  bridge to real direct/relay servers. Native HTTP browser cookie/CSS
  loading is therefore not independently verified on this host.
- Physical Android keyboard, Windows/ARM64 runtime and hosted CI not run.
- No outstanding blocker found for reviewed task. Prior implementation
  and View only review history are retained in UPDATE.md.
- Unrelated prior installer blocker: MSI LocalSystem INSTALLFOLDER ACL
  safety and existing DATADIR owner/child ACL checks remain outside task.
  Do not rewrite arbitrary ACLs or delete user module/data directories.
