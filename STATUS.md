# WORKER status — 2026-12-13

DONE: first line starting with "- " in UTODO.md only:
"thêm sửa theme sáng tối ở trang login, sửa ngôn ngữ và theme sáng tối
nằm dưới cùng gốc phải thay vì trên". UTODO.md unchanged byte-for-byte;
reviewer must remove the task. No next task taken.

Implemented:
- src/ui/login.html/login.css: light/dark button beside language select
  at bottom right; centered original 350px form, safe-area spacing, 44px
  controls; small/short screens scroll without controls covering form.
- src/ui/public.js: shared saved theme/language, translated labels and
  aria-pressed synchronized on initial load/API/cross-tab changes.
- tests/login_preferences.test.cjs: 4 regressions, old JS fails all 4.
- tests/public_ui_browser_smoke.cjs: optional release argument captures
  actual embedded assets in secure file fixtures; 72 layout combinations,
  real mouse/touch + keyboard controls, persistence/input preservation,
  no form overlap/overflow. Old binary fails missing preferences.
- README.md usage/check command; full details in UPDATE.md. Two agents
  independently reviewed production/layout/tests; no blocker found.
- Early commits: 20b1669 production, adf5429 tests. Final commit follows.

Actually passed locally:
- cargo fmt --all -- --check
- cargo clippy --all-targets --locked -- -D warnings
- cargo test --locked -- --test-threads=1 (155 passed)
- node --test tests/*.test.cjs (251 passed, zero skips)
- cargo build --release --locked
- cargo build --release --locked --target x86_64-unknown-linux-musl
- node tests/public_ui_browser_smoke.cjs ./target/release/winmng
- node tests/standalone_smoke.cjs ./target/release/winmng
- Repeat preceding 2 smoke commands with
  ./target/x86_64-unknown-linux-musl/release/winmng (both passed).
- Musl stripped static PIE; readelf -l shows no INTERP.
- git diff --check; git diff --exit-code 2a3b224 -- UTODO.md

Running new musl: http://127.0.0.1:8767 PID 2460764.
Same temporary root: /tmp/fmngweb-build-preview-g6Py8I/data.
Login/login.css/public.js/settings.js HTTP200; process/release/ignored
./winmng SHA match. Temporary config/password/ID unchanged. Real user data
untouched. No binary or generated artifacts committed.

Incomplete task work: none. Verification limits: Chromium release mode
uses captured file fixtures, not browser HTTP auth/navigation; 240px layout
viewport is not physical Android IME. General HTTP browser smoke retried
but exited 143 before login assertions; no passing claim. Windows/ARM
runtime and hosted CI not tested.

Previous reviewed work: mobile navbar cleanup, Module Store/drawer/
versioned repositories/QEMU; validation retained in UPDATE.md and Git.
