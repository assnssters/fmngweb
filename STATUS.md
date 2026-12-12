# REVIEWER status — 2026-12-13

DONE: Reviewed and completed only the first UTODO task: Remote Settings
View only / Chỉ xem toggle with a smaller slashed cursor. Removed exactly
that task line after final build, tests and actual runtime validation.
No next task started. Real user data/configuration was not changed.

Review scope and fixes:
- Reviewed worker diff 61fe26b..bce8206 with independent second reviewer.
- Found/reproduced failed HTTP mouseup being forgotten and failed cleanup
  still saving allow_input:false, potentially leaving host mouse held.
- Keep unconfirmed presses until release HTTP success; bounded retries
  before saving disabled input. Exhaustion restores confirmed mode and
  reports an error; subsequent retry works. Concurrent saves wait; old
  rejection cannot poison future saves. Explicitly rejected new presses
  need no cleanup; an older unreleased press remains tracked.
- Pen hover also updates the small slashed cursor. Added eight Node
  regressions and full embedded Chromium failure/retry/pen assertions.
- Review commits: a6ec228, 5a91553, 4b50632, f741dbb, 9ed970f, 28a45f5.

Final verification completed locally:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1: 142 passed
- node --test tests/*.test.cjs: 213 passed, no skips
- cargo build --release --locked: GNU and x86_64-unknown-linux-musl
- remote_view_only_browser_smoke and standalone_smoke: both final binaries
- https_smoke: final GNU (HTTPS, WSS and relay)
- native_remote_smoke: direct GNU before last tracking fix; final musl via
  outbound relay, independent controllers/input/Unicode/clipboard,
  disconnect release and responsive input with video TCP blocked 6s.
- Extra temporary native fault-injection harness: both final binaries;
  current client VM + real API + isolated Xvfb/Xlib actual button events.
  Failed ordinary release, transient/exhausted cleanup and retry, release
  before settings:false, HTTP403, WS disconnect after permission:false.
- git diff --check passed. No CI or foreign runtime result claimed.

Running final musl preview: http://127.0.0.1:8767 ; PID 458202
Temporary data root: /tmp/fmngweb-build-preview-g6Py8I/data
Login/CSS/settings JS HTTP200; process SHA matches final musl release and
ignored ./winmng (10,770,952 bytes). Config unchanged across restart.
Static PIE stripped; no ELF interpreter or NEEDED shared libraries.

Limits / handoff:
- Full HTTP browser smoke still times out at CDP Page.navigate on this
  host, before UI assertions; full embedded client file-page smoke passes.
- Physical Android IME, Windows/ARM64 runtime and hosted CI unverified.
- Clipboard blocking is client behavior; backend API protocol unchanged.
- Prior installer blocker outside task: MSI LocalSystem INSTALLFOLDER
  ACL safety and existing DATADIR owner/child ACL checks still needed.
  Do not rewrite arbitrary folder ACLs or delete user module/data folders.
- See UPDATE.md for detailed implementation/review and older history.
