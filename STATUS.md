# Worker status — 2026-12-13

Task: first `- ` line of UTODO.md only: Linux self-extracting installers,
Windows MSI, and a separate installer Actions workflow. UTODO is unchanged.

In progress:
- Linux packaging, Windows MSI, SCM runtime, and workflow delegated by file.
- Linux packages target static musl x64/ARM64, verify compatibility first,
  and install only the embedded binary; user data stays separate.
- Windows uses native MSI UI with install path, PATH/service enabled by
  default; SCM runs with explicit persistent ProgramData root.
- Preparing isolated install/repair/service/uninstall verification.

Remaining: integrate/review, run checks/release/native Linux installers,
restart the temporary preview with new release, update UPDATE.md, commit.
Windows runtime results must come from native Windows CI; no such result yet.

Verification planned:
```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tests/*.test.cjs
cargo build --release --locked
cargo build --release --locked --target x86_64-unknown-linux-musl
node tests/standalone_smoke.cjs ./target/release/winmng
```
Installer-specific commands will be recorded after integration.

Existing temporary preview (previous reviewer):
- http://127.0.0.1:8767, root /tmp/fmngweb-build-preview-g6Py8I/data.
- Browser smoke previously timed out on localhost before HTTP requests;
  no Windows/ARM64/Termux runtime validation from that review.
- Previous task completed README review; see UPDATE.md for history.
