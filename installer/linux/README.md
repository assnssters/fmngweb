# Linux installer

The Linux artifact is a single `.sh` file that contains the complete static
musl `winmng` executable. There is one file per architecture
(`x64` = x86_64, `arm64` = aarch64); download the matching one, then run it
with `sh`. Piping the installer into `sh` is unsupported.

## Options

`sh winmng-linux-ARCH.sh --help` prints the list. Current options:

| Option | Effect |
| --- | --- |
| `--prefix DIR` | Install `DIR/bin/winmng`. Must be absolute. |
| `--path` | Add `PREFIX/bin` to `PATH` in your shell profile (asks first). |
| `--setpass PASS` | Set the WinMNG admin password after installing. |
| `--relay VALUE` | Add a relay (`IP`, `IP:PORT` or URL) after installing; alias `--server`. |
| `--data-dir DIR` | WinMNG data directory (default `~/.winmng`). |
| `--no-setup` | Skip the interactive password and relay questions. |
| `--check` | Verify the archive, architecture and runtime, then print install status and versions; install nothing. |
| `--version` | Print the installer version and the installed WinMNG version. |
| `--uninstall` | Stop WinMNG, remove the installed binary and the PATH block. |
| `--purge` | With `--uninstall`, also delete the data directory. |
| `--yes`, `-y` | Do not ask for confirmation. |
| `--quiet` | Only print warnings and errors. |
| `--no-color` | Disable colored output (also `NO_COLOR`). |
| `--help`, `-h` | Show the help. |

Without `--yes`, installation, `--path`, uninstall and `--purge` ask for
confirmation, and a noninteractive stdin is refused.

## Default prefix

The install prefix is chosen in this order:

1. `--prefix DIR`.
2. `$PREFIX` when it is set in the environment.
3. `/usr/local` when running as root.
4. `~/.local` for other users.

The binary is `PREFIX/bin/winmng`.

## Architecture and compatibility checks

Each archive is built for exactly one architecture. Before installing, the
installer checks the host is Linux and that `uname -m` matches the archive: an
x64 archive refuses to install on arm64 and an arm64 archive refuses on x64,
with an error naming both. It then verifies the embedded executable's SHA-256,
extracts it and runs it once with `--help` under temporary `HOME`/data
directories. That catches an incompatible CPU, kernel, libc or a `noexec`
`TMPDIR` before anything is written. The payload is static musl, so no host
glibc or musl is needed. `gzip`, `sha256sum`, `mktemp` and standard
shell/coreutils tools are required.

The checksum detects corruption only; get installers from a trusted source.

## Install, update and uninstall

Install:

```sh
sh winmng-linux-x64.sh --check
sh winmng-linux-x64.sh --yes --prefix "$HOME/.local" --path
```

If a WinMNG from the same install path is running, the installer stops it
(SIGTERM, then SIGKILL after 10 s), replaces the executable atomically and,
when confirmed, restarts it with the same arguments. Other WinMNG builds, such
as `target/debug/winmng`, are never stopped.

**Update**: re-run a newer installer. It reports the installed and payload
versions, stops the running `winmng`, replaces the binary and restarts it.
Your data is kept.

**Uninstall**:

```sh
sh winmng-linux-x64.sh --uninstall          # keeps data
sh winmng-linux-x64.sh --uninstall --purge  # also deletes data
```

Uninstall stops the running WinMNG, removes `PREFIX/bin/winmng` and the PATH
block the installer added to your profile. `--purge` additionally deletes the
data directory after a separate confirmation; it refuses `/` and `$HOME`.

## Data

Data stays in `~/.winmng` (or `--data-dir`). Install, update and `--uninstall`
keep it; only `--purge` deletes it.

## Build the installer

Build a static musl release, then package the executable:

```sh
cargo build --release --locked --target x86_64-unknown-linux-musl
sh installer/linux/package.sh target/x86_64-unknown-linux-musl/release/winmng x86_64-unknown-linux-musl winmng-linux-x64.sh
```

Use `aarch64-unknown-linux-musl` for ARM64. `package.sh` rejects ELF files with
an interpreter, shared-library dependencies or an architecture mismatch. The
build machine needs `readelf` (binutils), `gzip` and coreutils.

Verify packaging and installation locally:

```sh
node --test tests/linux_installer.test.cjs
```
