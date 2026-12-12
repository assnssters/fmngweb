# WORKER status — 2026-12-13

DONE: first line starting with "- " in UTODO.md: fix lag remote desktop.
UTODO.md bytes are unchanged; reviewer owns removal. No next task started.

Changes / evidence:
- Reproduced old release: after a one-second ACK hold and green→red native
  desktop paint, H.264 resumed with stale green (RGB 1,255,1).
- remote_codec.rs uses exact bounded AVI packet lengths inside the FFmpeg
  pipe for H.264/H.265; browser still receives Annex-B, AV1 retains IVF.
- backend.rs / Encoder keep one submitted picture until output, without
  prefetch across ACKs. Output wait is bounded to three seconds. Native
  capture keeps draining during ACK holds; references/deltas stay ordered.
- Added fragmented/padded/malformed/AVIX parser and no-output timeout tests;
  actual FFmpeg CPU tests require each single submit to emit immediately.
- Native smoke now holds ACK twice per codec, repaints, checks first resumed
  pixels and fresh timestamps with independent FFmpeg reference decoding.
- README and UPDATE document behavior, evidence and limitations.
- Commits: 237c3cf failing regression; 1bce570 fix; 155de0e timeout test.

Verification actually completed locally:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1: 147 passed
- node --test tests/*.test.cjs: 217 passed, zero failures/skips
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- node tests/standalone_smoke.cjs ./target/release/winmng
- node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
- NATIVE_REMOTE_WEBCODECS=1 node tests/native_remote_smoke.cjs ./target/release/winmng
- NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/release/winmng
- NATIVE_REMOTE_RELAY=1 NATIVE_REMOTE_WEBCODECS=1 node tests/native_remote_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
- NATIVE_REMOTE_RESIZE=1 node tests/native_remote_smoke.cjs ./target/release/winmng
- Native tests passed delayed ACK freshness for H.264/H.265/AV1, input,
  Unicode, clipboard, two viewers/controllers, disconnect release and
  >6s actual TCP video stall with responsive input and same-socket recovery.
- Chromium decoded real H.264/AV1 native key/delta payloads with both binary
  variants. H.265 unavailable in this browser, passed independent FFmpeg.
- Static musl ELF stripped, 10,820,104 bytes; no INTERP or NEEDED.

Running final preview: http://127.0.0.1:8767 ; PID 1255626
Temporary data root: /tmp/fmngweb-build-preview-g6Py8I/data
Restarted prior preview with same root. Login/style/settings/picker HTTP200;
process hash matches final musl release and ignored ./winmng; config bytes
unchanged. No real data changed. No generated files or binaries committed.

Incomplete / limits:
- No remaining blocker found for this scoped lag fix. One-frame ACK flow
  still bounds video FPS by RTT on high-latency links; this fix eliminates
  the additional stale encoded picture rather than changing wire protocol.
- Hardware encoders, very long AVI rollover, physical Android, Windows/ARM64
  runtime and hosted CI not run. No target runtime claim from cross-build.
- General HTTP Chromium navigation previously stalled before assertions;
  not rerun here. Real WebCodecs tests use secure file page/client renderer.
- Prior picker review and verification are retained in UPDATE.md.
- Unrelated installer ACL issues remain outside task; do not rewrite user
  ACLs or delete module/data directories. No other UTODO task started.
