# WORKER status — 2026-12-13

Task: first line starting with "- " in UTODO.md: fix lag remote desktop.
Only this task is in scope. UTODO.md is untouched; reviewer owns removal.

Progress:
- Read AGENTS.md, previous STATUS and relevant UPDATE/source/tests.
- Reproduced compressed-video staleness in the existing release: after a
  one-second browser ACK hold and green→red desktop paint, libx264 sends
  stale green as its first resumed frame (RGB 1,255,1 instead of red).
- tests/native_remote_smoke.cjs now covers repeated one-second ACK stalls,
  first resumed pixels, capture timestamps and reference-frame continuity.
- Parallel backend/client audits confirm Annex-B framing waits for the next
  access-unit delimiter; old encoded pictures survive an entire round trip.

Incomplete:
- Implement exact bounded FFmpeg packet framing and prevent encoder prefetch.
- Run Rust/Node checks, release builds, actual direct/relay/browser smoke.
- Rebuild/restart preview with its existing temporary data root and confirm
  HTTP. Update UPDATE.md and this status, then commit final changes.

Reproduction (currently fails on the old release):
  NATIVE_REMOTE_CODECS_ONLY=1 node tests/native_remote_smoke.cjs ./target/release/winmng

Final verification commands planned:
  cargo fmt --all -- --check
  cargo clippy --all-targets --locked -- -D warnings
  cargo test --locked -- --test-threads=1
  node --test tests/*.test.cjs
  cargo build --release --locked
  node tests/standalone_smoke.cjs ./target/release/winmng
  NATIVE_REMOTE_WEBCODECS=1 node tests/native_remote_smoke.cjs ./target/release/winmng
  NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/release/winmng

Existing preview: http://127.0.0.1:8767 ; PID 1024619
Temporary root: /tmp/fmngweb-build-preview-g6Py8I/data
No real user data changed. Previous completed picker review is in UPDATE.md.
Known environment limit: general HTTP Chromium Page.navigate previously
stalled; secure file fixtures with the embedded client + real APIs worked.
Physical Android, Windows/ARM64 runtime and hosted CI remain unverified.
Unrelated installer ACL issues remain outside this task.
