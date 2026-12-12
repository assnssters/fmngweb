# Linux installers

Build a static musl release, then package its complete executable:

```sh
cargo build --release --locked --target x86_64-unknown-linux-musl
sh installer/linux/package.sh target/x86_64-unknown-linux-musl/release/winmng x86_64-unknown-linux-musl winmng-linux-x64.sh
sh winmng-linux-x64.sh --check
sh winmng-linux-x64.sh --yes --prefix "$HOME/.local"
```

Use `aarch64-unknown-linux-musl` for ARM64. Each `.sh` contains exactly one
gzip-compressed executable; no templates, modules, source, configuration or
user data are packaged separately. Packaging rejects ELF files with an
interpreter, shared-library dependencies, or an architecture mismatch.
The build machine needs `readelf` (binutils), `gzip` and coreutils.

Download the whole installer before running it with `sh`; do not pipe it to
`sh`. `--help` lists options. The installer requires Linux, the matching
64-bit architecture, `gzip`, standard shell/coreutils commands and an
executable writable temporary directory (`TMPDIR`, default `/tmp`).
Static musl removes a host-libc requirement. Before installing, SHA-256 is
checked and the payload runs `--help` with temporary HOME and data paths;
an incompatible kernel/CPU or a blocked execution aborts installation.
The checksum detects corruption; obtain installers from a trusted source.

Installation asks for confirmation unless `--yes` is supplied. Root uses
`/usr/local/bin/winmng`; other users use `~/.local/bin/winmng`. `--prefix`
overrides the prefix and must be absolute. Replacement uses a temporary
file and rename so upgrading a running executable is supported. The
installer does not change shell profiles, start the server, or touch
`~/.winmng`. Remove the installed executable to uninstall; user data stays.
Color is automatic on terminals; `NO_COLOR` or `--no-color` disables it.

Verify packaging/install failures and preservation of user data locally:

```sh
node --test tests/linux_installer.test.cjs
```
