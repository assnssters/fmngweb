# REVIEWER status — 2026-12-13

DONE: Reviewed Remote Desktop CPU/GPU H.264/HEVC/AV1 encoders and presets;
fixed three bugs, verified final releases and removed only that exact task
line from UTODO.md. No subsequent task started. Existing installer removal
in UTODO.md and BLOCKED.md edits remain separate, uncommitted handoff edits.

Review fixes and checkpoints:
- 071ad60: QSV/VAAPI quality98–100 uses positive global_quality, avoiding
  FFmpeg's zero sentinel that silently selected default quality. Regression
  spans all three codecs; explicit NVENC/AMF QP0 stays supported.
- 23d9213 + 5249f47: discard video encoder during odd-size JPEG fallback;
  return to even dimensions begins a new keyframe. Same-socket 64→65→64
  regression reproduced old failure and passes with real FFmpeg encoding.
- 0c37b47 + 6c31692: optimizeForLatency makes WebCodecs output the first
  frame before the server waits for its ACK. Real Chromium reproduced the
  old five-second watchdog failure; final GNU/musl assets pass H264/AV1
  key/delta decoding, visible pixels, canvas dimensions and per-frame ACKs.
- Browser smoke also exercises compatible CPU/GPU encoder/preset DOM
  choices and saved preferences, extracting client HTML from the supplied
  binary. README documents slow CPU presets may hit bounded runtime limits.

Verification completed locally on final source/releases:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked -- --test-threads=1       # 142 passed
    node --test tests/*.test.cjs                 # 191 passed, no skips
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cargo check --tests --locked --target x86_64-pc-windows-gnu
    node tests/standalone_smoke.cjs BINARY        # GNU + musl
    node tests/https_smoke.cjs ./target/release/winmng
    node tests/native_remote_smoke.cjs MUSL_BINARY
    NATIVE_REMOTE_RESIZE=1 node tests/native_remote_smoke.cjs BINARY
    NATIVE_REMOTE_CODECS_ONLY=1 NATIVE_REMOTE_WEBCODECS=1 node tests/native_remote_smoke.cjs GNU_BINARY
    NATIVE_REMOTE_CODECS_ONLY=1 NATIVE_REMOTE_WEBCODECS=1 NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs MUSL_BINARY
    git diff --check
Here BINARY means both target/release/winmng and
 target/x86_64-unknown-linux-musl/release/winmng.
Full musl X11 checks passed input/Unicode/clipboard, independent concurrent
controllers, disconnect release and responsive input with blocked video 6s.
Native codec checks decode all three CPU formats independently with FFmpeg,
change preset on one socket, reject invalid preset and recover JPEG.
Temporary GPU probe tested all 9 compiled NVENC/QSV/VAAPI combinations on
final musl: bounded device/driver errors (~0.8–0.93s), no capture/encoder
children after each attempt, then successful JPEG recovery/permit release.

Limits, not claimed as runtime verification:
- Host VMware SVGA has no usable hardware encoder; physical GPU encoding,
  AMF (absent from host FFmpeg), Windows and ARM64 runtime remain untested.
- HEVC unsupported in this Chromium; UI filters it, FFmpeg decode passes.
- Full browser HTTP navigation still stalls before UI assertions here;
  secure file Chromium test uses real embedded renderer/DOM and genuine
  native WS payloads. It passes directly and for relay-captured payloads.
- Windows GNU was type-check only, with two existing cfg import warnings.

Fresh static release preview: http://127.0.0.1:8767 ; PID 3980714
Root: /tmp/fmngweb-build-preview-g6Py8I/data
Login/CSS/settings JS HTTP200; running process SHA matches final musl and
./winmng. Same temporary config preserved; no real data changed. Static PIE
is stripped, has no interpreter/NEEDED; binaries remain outside Git.

Prior installer blocker retained (outside this task):
MSI LocalSystem service permits unsafe user-selected INSTALLFOLDER ACLs;
DATADIR existing owner/children also need checks. Do not rewrite arbitrary
user folder ACLs or delete data. Native Windows/MSI permission tests and
hosted installer workflow remain unverified; details in UPDATE.md.
