# REVIEWER in progress — 2026-12-13

Reviewing only the current first UTODO line: Remote CPU/GPU encoders and
presets. Latest implementation diff read; independent codec and browser
reviews underway. Reviewer reran fmt, Clippy -D warnings, Rust tests (141),
Node tests (191, no skips) and release build successfully. Standalone and
HTTPS runtime checks passed. Native/relay and real-browser decode checks
are in progress; keep the task pending until the remaining evidence is in.
Existing UTODO/BLOCKED modifications belong to the prior handoff.

Prior worker evidence (retained for context):

Implemented exactly the current first task in UTODO.md: Remote Desktop
CPU/GPU encoders, H.264/H.265/AV1 and selectable encoder presets.
UTODO.md was already modified when this worker started; this worker never
edited, reordered or removed any task. Existing BLOCKED.md edits retained.

Completed:
- remote_codec.rs: CPU libx264/libx265/libaom-av1, NVIDIA NVENC, Intel QSV,
  AMD AMF and Linux VAAPI; allowlisted encoder/preset arguments, bounded
  VAAPI device discovery and existing process/IO/queue limits preserved.
- Full canonical CPU presets, NVENC p1..p7, QSV seven speeds, AMF three
  common speeds; VAAPI exposes driver default because speed ranges vary.
- backend.rs carries bounded encoder/preset selection through WS/proxy,
  restarts on changes and reports actual encoder/preset with each frame.
- monitor.html offers CPU/GPU/preset choices, restores browser preferences,
  resolves Auto to a browser-compatible encoder, and reconnects as JPEG
  with a reason on encoder or decoder failure. Existing layout retained.
- Fixed idle delta-frame rejection, baseline H.264 quality100 failure and
  nested mutex acquisition when a blocked writer receives an encoder error.
- README and UPDATE describe behavior; regression tests cover preferences,
  safe arguments, framing, all 32 CPU preset/quality cases and cleanup.

Verification completed locally on final source:
    cargo fmt --all -- --check
    cargo clippy --all-targets --locked -- -D warnings
    cargo test --locked -- --test-threads=1       # 141 passed
    node --test tests/*.test.cjs                 # 191 passed, no skips
    cargo build --release --locked
    cargo build --release --locked --target x86_64-unknown-linux-musl
    cargo check --tests --locked --target x86_64-pc-windows-gnu
    node tests/standalone_smoke.cjs ./target/release/winmng
    node tests/standalone_smoke.cjs ./target/x86_64-unknown-linux-musl/release/winmng
    node tests/https_smoke.cjs ./target/release/winmng
    NATIVE_REMOTE_CODECS_ONLY=1 node tests/native_remote_smoke.cjs ./target/release/winmng
    NATIVE_REMOTE_CODECS_ONLY=1 NATIVE_REMOTE_RELAY=1 node tests/native_remote_smoke.cjs ./target/release/winmng
    git diff --check
The same codec commands also passed with the final x64 musl release.
They independently decode actual X11 H264/HEVC/AV1 key+delta frames with
FFmpeg, check nondefault presets/metadata, replace a preset on the same
socket, reject an invalid preset and recover JPEG, directly and via relay.
Full native X11 input/Unicode/clipboard/backpressure passed on first release;
input remained responsive during six seconds of blocked video.

Incomplete verification / limits:
- No physical GPU encoder or native Windows/ARM64 runtime test here.
  GPU list means FFmpeg compiled support; actual GPU/driver/permissions
  are checked when encoding starts, with JPEG fallback on failure.
- Browser and source-controls smoke both timed out at CDP Page.navigate
  before UI assertions. Real browser WebCodecs decoding remains unverified;
  VM renderer/ACK regressions and independent FFmpeg decoding did pass.
- Windows GNU was type-check only; two preexisting cfg import warnings.

Fresh static release preview: http://127.0.0.1:8767 ; PID 3671633
Root: /tmp/fmngweb-build-preview-g6Py8I/data
Login/CSS/settings JS HTTP200; process SHA matches final musl release and
./winmng. Existing temporary config preserved; no real data changed.
Binaries remain outside Git. Commits: 0e8aa3c, cd67283, 795d86b.

Prior installer review retained for handoff (outside this task):
- MSI LocalSystem service permits unsafe user-selected INSTALLFOLDER ACLs;
  DATADIR existing owner/children also need checks. Do not rewrite arbitrary
  user folder ACLs or delete data. Native Windows/MSI permission tests and
  hosted installer workflow remain unverified. Details remain in UPDATE.md.
