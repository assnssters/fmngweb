# REVIEWER status — 2026-12-13

IN REVIEW: only the first dash task in UTODO.md: obsolete-file cleanup and
mobile layout/top navigation gap. Working tree was clean at fd71d5c.
Read AGENTS/STATUS/UPDATE and latest diff; independent CSS audit delegated.
Reviewer build/test/runtime validation pending. UTODO.md remains unchanged.

Done:
- Shared navbar starts at viewport top (previously 6px phone / 10px
  wider screens); square top/mobile corners avoid corner gaps.
  Existing client pages, shell viewport/IME and user modules kept.
- Removed unused .close/.terminal-wrapper CSS and tracked root z, an old
  9.1 MiB ZIP containing only winmng.exe; /z ignored against reintroduction.
  Removed an ignored generated core dump. No user data/client files deleted.
- Added tests/mobile_layout_browser_smoke.cjs and README command. Actual
  release templates, CSS, fonts and scripts run in Chromium file fixtures;
  API/WS disabled in fixture to avoid PTY/capture side effects.
- Reproduced old binary navbar top=6/10px. GNU and musl releases pass 144
  cases: six pages, widths 320/390/480/768/844/1280, portrait/landscape,
  English/Vietnamese, light/dark; no horizontal overflow/nav overlap,
  fitting controls; drawer and appearance dialog open/close and fit.
- Checkpoints: 62b254a (fix/cleanup), 530f51d (Chromium regression/docs).

Actually passed locally:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1 (155 passed)
- node --test tests/*.test.cjs (247 passed, zero skips)
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- node tests/standalone_smoke.cjs ./target/release/winmng
- node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
- node tests/mobile_layout_browser_smoke.cjs ./target/release/winmng
- node tests/mobile_layout_browser_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
- node tests/https_smoke.cjs ./target/release/winmng
- node tests/relay_smoke.cjs ./target/release/winmng
- Musl ELF stripped static PIE, no interpreter/NEEDED shared libraries.

Running final musl preview: http://127.0.0.1:8767 PID 2098090.
Same temporary root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/CSS/settings/navigation HTTP200; process/release/ignored ./winmng SHA
match; temporary config/auth/identity bytes unchanged. Real data untouched.

Incomplete: no remaining implementation work for this task. Verification
limits: no physical Android/IME test, Windows/ARM runtime or hosted CI.
Browser fixture tests layout with actual scripts/assets, not live API/WS
features or full HTTP navigation (host Chromium issue; see previous review).

Previous review retained: Module Store/drawer/versioned HTTP repos/QEMU
completed before this task. Detailed validation remains in UPDATE.md/git
history; external QEMU module is not embedded or auto-installed.
