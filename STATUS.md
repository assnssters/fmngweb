# REVIEWER status — 2026-12-13

Review in progress for only the first UTODO task (Remote View only).
Clean starting tree at bce8206; reading worker diff and independently
rerunning build/tests/runtime checks. UTODO unchanged pending validation.
Reviewer fixed failed HTTP mouseup/cleanup and rejected press tracking;
added seven regressions plus shipped Chromium failure/pen coverage.
142 Rust tests passed; Node final rerun and final release rebuild pending.
Earlier release Chromium/standalone (GNU+musl), HTTPS, native direct/relay
passed. Extra native fault injection confirmed release before save and
retry after failure. Final preview restart pending; UTODO unchanged.
Full HTTP browser smoke still stalls at CDP Page.navigate (host issue).
Worker handoff below records earlier results.

DONE: Completed exactly the first `- ` line in UTODO.md: Remote Settings
now has View only / Chỉ xem; enabled mode shows a small slashed cursor.
UTODO.md is unchanged; reviewer must remove the task. No next task started.

Changes / checkpoints:
- fdd7c37: inverse View only toggle preserves config/API/prefs allow_input.
  Default remains view-only. Cursor is 12x16 with small diagonal slash,
  compared with control cursor 17x23, for desktop mouse and touch.
- 5ed805b: input gate applies immediately and at each queued send; old
  HTTP/WS events cannot replay after re-enable. Reset IME/modifiers/repeat
  and gestures; close control socket so server releases held buttons.
  HTTP fallback explicitly releases accepted mouse presses before save.
  Preserve touch cursor after finger lift, suppress client clipboard writes.
- 2e36d55: every settings save waits for HTTP drag cleanup, including
  simultaneous quality/scale/FPS changes. Failed saves restore confirmed
  mode and report error; stale loads cannot undo a newer choice.
- README updated; 14 new VM regressions and full embedded-client Chromium
  smoke added. Existing queue/IME fixtures initialize control explicitly.

Verification completed locally on final source and release binaries:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked -- --test-threads=1        # 142 passed
    node --test tests/*.test.cjs                  # 205 passed, no skips
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    node tests/remote_view_only_browser_smoke.cjs BINARY
    node tests/standalone_smoke.cjs BINARY
    node tests/https_smoke.cjs ./target/release/winmng
    node tests/native_remote_smoke.cjs ./target/release/winmng
    NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
    git diff --check
BINARY means both target/release/winmng and
target/x86_64-unknown-linux-musl/release/winmng.
Chromium tests complete embedded HTML/CSS/scripts from each binary in a
secure file page with settings GET/PUT forwarded to actual authenticated
API on isolated temp data. Checks actual toggles, persistence, failures,
mouse/touch cursor geometry/slash, clipboard gate, local zoom and input 403.
Native X11 directly and via relay passes keyboard/Unicode/clipboard, two
independent controllers, disconnect release, input with video blocked 6s.

Final musl preview: http://127.0.0.1:8767 ; PID 125719
Root: /tmp/fmngweb-build-preview-g6Py8I/data
Same temporary root/config preserved; login/CSS/settings JS HTTP 200.
Running process SHA matches final musl release and ignored ./winmng.
ELF is stripped static PIE, no interpreter/NEEDED. No real data changed.

Incomplete / limits:
- No known remaining work within this task. Physical Android IME/cursor,
  Windows/ARM64 runtime and hosted CI were not tested this turn.
- Chromium file-page smoke avoids this host's earlier HTTP navigation
  stall; no claim that full browser HTTP navigation issue is resolved.
- Clipboard suppression is client behavior; existing clipboard API protocol
  is unchanged. Backend keyboard/mouse permission is still allow_input.

Prior work retained for handoff:
- Encoder task reviewed/completed before this worker; details in UPDATE.md.
- Installer blocker remains outside this task: MSI LocalSystem service can
  use unsafe user-selected INSTALLFOLDER ACLs; existing DATADIR owner/child
  ACL checks also needed. Do not rewrite arbitrary folder ACLs/delete data.
  Native Windows/MSI permission tests and hosted workflow remain unverified.
