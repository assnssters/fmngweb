# REVIEWER status — 2026-12-13

DONE: fix lag remote desktop. Reviewed only the first "- " line in UTODO.md;
removed that exact line after verification. No next task started.

Review / changes:
- Reviewed worker commits 237c3cf, 1bce570, 155de0e, 1eddec7 and their diff.
  Independent agents audited codec framing/resources and capture/ACK/client
  sequencing; no blocking defect found.
- Exact bounded AVI packets remove the extra stale H.264/H.265 picture;
  AV1 keeps IVF. Capture keeps draining while ACK waits, preserving the
  ordered reference chain and one-picture input/output bound.
- Reviewer commit 932024f adds a <3s resumed-frame latency assertion to
  the two delayed-ACK checks per codec; fresh pixels/timestamps still checked.
- Independent FFmpeg H.264/H.265 pipe exercise at 1920x1080: 40 sequential
  single-submit/output frames each, including a 1s idle gap; passed.

Verification actually completed locally on reviewed source:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1: 147 passed, zero failures/skips
- node --test tests/*.test.cjs: 217 passed, zero failures/skips
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- standalone_smoke.cjs: GNU and musl release binaries passed
- https_smoke.cjs: GNU passed (HTTPS pages/auth/config, WSS, HTTPS relay)
- NATIVE_REMOTE_WEBCODECS=1 native_remote_smoke.cjs: GNU direct passed
- NATIVE_REMOTE_RELAY=1 NATIVE_REMOTE_WEBCODECS=1 native_remote_smoke.cjs:
  musl through outbound relay passed
- NATIVE_REMOTE_RESIZE=1 native_remote_smoke.cjs: musl passed
- H.264/H.265/AV1 first resumed frames had fresh pixels/timestamps after
  two 1s ACK holds each; direct recovery 76–203ms, relay 50–204ms.
- Native input/Unicode/clipboard, two controllers, disconnect release,
  >6s real TCP video stall and fresh same-socket recovery passed. Input
  stayed responsive during stall (25–28ms); live resize keyframe reset passed.
- Real Chromium decoded shipped renderer/native H.264/AV1 key/delta frames
  and ACKed each. H.265 unavailable in browser; FFmpeg decode passed.
- Static musl ELF stripped, 10,820,104 bytes; no INTERP or NEEDED.
- node --check tests/native_remote_smoke.cjs and git diff --check passed.

Running reviewed preview: http://127.0.0.1:8767 ; PID 1371230
Temporary data root: /tmp/fmngweb-build-preview-g6Py8I/data
Restarted with reviewed musl release and same temporary root; login, CSS,
settings JS and picker JS HTTP200. Running process/release/ignored ./winmng
hashes match; temporary config bytes unchanged. No real data changed; no
binary, generated files, credentials or runtime config committed.

Limits / retained context:
- General HTTP browser smoke actually rerun: first CDP Page.navigate timed
  out before UI assertions. Independent trivial Node HTTP server reproduced
  Chrome failure even with no proxy; focused secure-file WebCodecs passed.
- One-frame ACK flow still bounds WAN FPS by RTT; this task removes the
  additional stale picture without changing the wire protocol.
- Hardware encoders, long AVI rollover, physical Android, Windows/ARM64
  runtime and hosted CI not run. No cross-build runtime claims.
- Previous picker/installer review history remains in UPDATE.md. Installer
  ACL issues remain outside this task; preserve user ACLs and module/data.
