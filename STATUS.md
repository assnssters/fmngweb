# REVIEWER status — 2026-12-13

DONE: obsolete-file cleanup and mobile layout/top navigation gap (only the
first dash task in UTODO.md). Reviewed worker diff 3c0be18..fd71d5c with an
independent CSS/viewport audit; no remaining blocker. Removed exactly that
task line after validation; every other UTODO byte preserved. No next task.

Review findings and changes:
- Shared navbar is flush at the viewport top, controls fit, no horizontal
  page overflow or content overlap in 144 Chromium layout combinations.
- Deleted .close/.terminal-wrapper CSS has no source/module consumers.
  Deleted root z ZIP contained only the obsolete winmng.exe. Client and
  user module/data files remain; no obsolete Python/build archive tracked.
- bd81745 strengthens mobile smoke: real CDP touch and hit testing for
  drawer/appearance buttons, dismisses expected file fixture error first,
  actual xterm layout during synthetic overlay keyboard, pinch/pan/reset
  and rotation; output stays above shortcuts and IME focus is preserved.
- Negative control with pre-fix CSS fails 120 navbar gap assertions
  (6px phone / 10px larger screens); current GNU and musl both pass.
- Early reviewer checkpoint: 0014af2. Production CSS needed no extra fix.

Actually passed locally in this review:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1 (155 passed)
- node --test tests/*.test.cjs (247 passed, zero skips)
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- Standalone smoke on both GNU and musl releases.
- Final mobile layout Chromium smoke on both GNU and musl releases.
- HTTPS/WSS and relay smoke on GNU release.
- Musl stripped static PIE, no interpreter/NEEDED shared libraries.

Running reviewed musl: http://127.0.0.1:8767 PID 2213467.
Same temporary root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/CSS/settings/navigation HTTP200; process/release/ignored ./winmng SHA
match. Temporary config bytes and absent password/ID files stay unchanged.
Real user data untouched. No binary/generated file committed.

Verification limits: general HTTP browser smoke retried but CDP Page.navigate
timed out before login assertions. Mobile smoke uses release templates,
CSS/fonts/scripts in secure file fixtures with API/WS disabled; it tests
layout/touch and synthetic viewport only. No physical Android keyboard,
Windows/ARM runtime or hosted CI claimed. Details remain in UPDATE.md.

Previous completed review: Module Store/drawer/versioned HTTP repos/QEMU;
validation retained in UPDATE.md/git. External QEMU is not auto-installed.
