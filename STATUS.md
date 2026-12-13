# REVIEWER status — 2026-12-13

Only first dash task in UTODO.md: Module Store, dynamic drawer tabs,
repository/version support and external QEMU module. UTODO unchanged.
No next task started. Implementation committed in checkpoints from 43651d2
through 1d649f9, 27291b5, 8e35f3c, 9152f1f and f224cbb.

Done:
- Module Store /module_store; legacy /app_modules and APIs compatible.
- HTTP(S) catalogs (static/worker/raw/GitHub URL/direct manifest), bounded
  downloads, SHA/ID/version/source checks, optimistic current-version checks,
  atomic stage/swap with config/data preservation and explicit downgrade API.
- Store browser source bookmarks/search/version/install/update/uninstall.
  Safe DOM labels, stale response cancellation, refreshed installed state.
- Drawer separates immutable builtins/dynamic tabs. Reorder/remove modules;
  pointer/touch/keyboard width resize and order persist, relay paths work.
- External QEMU package source (not embedded/generated). Native adapter detects
  CPUs/machines/accelerators, configures VM, auto loopback VNC port, bounded
  authenticated WS viewer, two viewer cap and process/resource cleanup.

Actually passed locally so far:
- cargo fmt --all -- --check; explicit rustfmt --check new module files
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1:155 passed
- node --test tests/*.test.cjs:232 passed, zero skips
- cargo build --release --locked (two GNU releases)
- node tests/modules_store_smoke.cjs ./target/release/winmng
- node tests/modules_store_browser_smoke.cjs ./target/release/winmng [--relay]
- node tests/modules_package_smoke.cjs ./target/release/winmng
- node tests/standalone_smoke.cjs ./target/release/winmng
- node tests/https_smoke.cjs ./target/release/winmng
- node tests/relay_smoke.cjs ./target/release/winmng
- node tests/qemu_smoke.cjs ./target/release/winmng
- node tests/qemu_browser_smoke.cjs ./target/release/winmng
- Real Python stdlib HTTP repository, concurrent/stale/source/hash/archive
  conflicts, rollback, downgrade/data retention and uninstall all passed.
- Real QEMU x86 TCG BIOS blue->red ONLY on ASCII Z, raw RFB input/display,
  special disk paths, two viewers/reclaimed permit, stop/restart/uninstall.
  ARM64/PPC/PPC64 guest emulation startup/stop; network/USB/virtio startup.
- Chromium actual shipped store/drawer direct+relay; external QEMU GUI Run,
  deterministic guest key/frame response, pointer/mobile ASCII, Power off.

Independent review checkpoint:
- Reviewed latest diff with three independent agents; committed direct manifest
  versions, history-restored drawer, fullscreen permission, CPU model parsing.
- Published external QEMU package/docs and GUI streaming/reconnect/IME/picker
  fixes. 155 Rust and 247 Node tests passed; final release rebuilding.
- UTODO first task remains pending final fresh-binary integration/runtime checks.

Prior worker handoff (superseded as final checks complete):
- QEMU GUI cleanup fixes/tests and publishing documentation/script; iframe
  fullscreen permission. Final rebuild/retest/restart after these changes.
- x86_64-unknown-linux-musl release build running; no result claimed yet.
- UPDATE.md has checkpoint; replace pending wording with final actual results.

Running release2 preview: http://127.0.0.1:8767 PID1647019,
temp root /tmp/fmngweb-build-preview-g6Py8I/data. Login/CSS/settings/navigation
HTTP200; SHA process matches release and ignored ./winmng. Config unchanged.
No real data/binaries/config/passwords committed.

Limits: browser fixtures use shipped HTML/assets on secure file pages with
real authenticated API/WS forwarding (host Chromium HTTP navigation issue).
QEMU guest architecture emulation is not native ARM/Windows runtime testing.
No hardware accel/VirGL or guest host audio success claim; no Windows/ARM64
manager or CI runtime. VNC viewer has host audio only and ASCII guest input.
