#!/bin/sh
# Package one verified static Linux executable into a standalone shell installer.
set -eu

usage() { printf '%s\n' 'Usage: sh installer/linux/package.sh BINARY TARGET OUTPUT.sh' 'Targets: x86_64-unknown-linux-musl, aarch64-unknown-linux-musl'; }
if [ "${1:-}" = --help ] || [ "${1:-}" = -h ]; then usage; exit 0; fi
[ "$#" -eq 3 ] || { usage >&2; exit 2; }
binary=$1
target=$2
output=$3
case $target in
    x86_64-unknown-linux-musl) arch=x86_64; machine='Advanced Micro Devices X86-64' ;;
    aarch64-unknown-linux-musl) arch=aarch64; machine=AArch64 ;;
    *) printf 'Unsupported installer target: %s\n' "$target" >&2; exit 2 ;;
esac
for tool in readelf gzip sha256sum sed cat mktemp dirname mv chmod; do
    command -v "$tool" >/dev/null 2>&1 || { printf 'Required packaging tool is missing: %s\n' "$tool" >&2; exit 1; }
done
[ -f "$binary" ] || { printf 'Executable not found: %s\n' "$binary" >&2; exit 1; }
header=$(LC_ALL=C readelf -h "$binary")
case $header in *'Class:                             ELF64'*) ;; *) printf '%s\n' 'Expected a 64-bit ELF executable.' >&2; exit 1 ;; esac
case $header in *'Type:                              EXEC '*|*'Type:                              DYN '*) ;; *) printf '%s\n' 'Expected an ELF executable, not an object file.' >&2; exit 1 ;; esac
case $header in *"Machine:                           $machine"*) ;; *) printf 'Executable architecture does not match %s.\n' "$target" >&2; exit 1 ;; esac
program_headers=$(LC_ALL=C readelf -l "$binary")
dynamic=$(LC_ALL=C readelf -d "$binary")
case $program_headers in *INTERP*) printf '%s\n' 'Refusing a dynamic ELF interpreter; build the static musl target.' >&2; exit 1 ;; esac
case $dynamic in *'(NEEDED)'*) printf '%s\n' 'Refusing shared-library dependencies; build the static musl target.' >&2; exit 1 ;; esac
checksum=$(sha256sum < "$binary")
checksum=${checksum%% *}
script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
output_dir=$(dirname -- "$output")
[ -d "$output_dir" ] || { printf 'Output directory does not exist: %s\n' "$output_dir" >&2; exit 1; }
[ ! -d "$output" ] || { printf 'Output must be a file, not a directory: %s\n' "$output" >&2; exit 1; }
temporary=$(mktemp "$output_dir/.winmng-package.XXXXXX")
trap 'rm -f -- "$temporary"' 0
trap 'exit 1' HUP INT TERM
sed -e "s/@WINMNG_ARCH@/$arch/g" -e "s/@WINMNG_SHA256@/$checksum/g" "$script_dir/install.sh.in" > "$temporary"
gzip -9 -n -c -- "$binary" >> "$temporary"
chmod 0755 "$temporary"
mv -f -- "$temporary" "$output"
trap - 0 HUP INT TERM
printf 'Created %s (%s, static musl).\n' "$output" "$arch"
