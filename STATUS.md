# REVIEWER status — 2026-12-13

DONE: Module Store, dynamic drawer tabs, versioned HTTP repositories and external
QEMU module (the first dash task in UTODO.md). Independently reviewed current
implementation/diff with three agents; no next task started. Removed exactly
that first dash line only; all other UTODO text remains unchanged.

Review fixes committed:
- Direct manifests keep their application-owned versions field; no catalog
  redirect/hash interpretation. Runtime regression reproduced the old failure.
- Drawer resumes refresh after history restoration; module iframe permits
  fullscreen. Source and actual Chromium regressions reproduce old failures.
- QEMU CPU choices exclude CPUID flags and accept valid PPC model aliases.
- GUI uses existing file picker, streams partial pixels with a 2 MiB wire cap,
  ignores old sockets, frees frames/keys/modifiers/repeat timers on disconnect,
  and commits IME input to ASCII once without duplicate Enter/Backspace.
- External reproducible QEMU ZIP/SHA catalog publisher and usage docs added.
  No module/example embedded, generated or automatically installed by binary.

Actually passed locally on final source/release:
- cargo fmt --all -- --check; explicit rustfmt checks for QEMU/store files.
- cargo clippy --all-targets --locked -- -D warnings.
- cargo test --locked -- --test-threads=1: 155 passed.
- node --test tests/*.test.cjs: 247 passed, zero skips.
- Release builds: GNU x64 and x86_64-unknown-linux-musl; final musl is stripped
  static PIE with no interpreter/NEEDED shared libraries.
- GNU: store API/Python HTTP repository, module package, standalone, HTTPS,
  relay, Store/drawer Chromium direct+relay, QEMU runtime and QEMU Chromium.
- Musl: standalone, store API/Python HTTP, Store/drawer Chromium over relay,
  QEMU runtime and QEMU Chromium. Published QEMU ZIP/SHA catalog installed
  through actual Python HTTP -> Store; exact GUI bytes and uninstall checked.
- QEMU x86 TCG guest blue->red on ASCII Z, real display/pointer/key transport,
  ARM64/PPC/PPC64 guest startup/stop, network/USB/virtio, special file paths,
  auth/two viewers/reclaimed permits, restart/uninstall and TCP cleanup.
- Chromium actual GUI: discovery/host CPU, guest response, mobile ASCII/IME,
  pointer, reconnect, fullscreen gesture, narrow viewer and Power off.

Final musl preview: http://127.0.0.1:8767 PID 1914339.
Same temporary root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/CSS/settings/navigation HTTP200; process/release/ignored ./winmng SHA
match; temporary config/auth/identity bytes unchanged. Real data untouched.

Limits: browser fixtures load shipped client/assets on secure file pages with
real authenticated HTTP/WS forwarding due host Chromium HTTP navigation issue.
No Android device, Windows/macOS/native ARM manager, hosted CI, hardware
acceleration/VirGL or guest audio success claim. Guest architecture emulation
is not native manager runtime testing. VNC viewer carries no guest audio.
