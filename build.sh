#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage: $0 [rust-target]"
    echo "Build a locked release and copy winmng to the project directory."
}

if [[ ${1:-} == -h || ${1:-} == --help ]]; then
    usage
    exit 0
fi
if (( $# > 1 )); then
    usage >&2
    exit 2
fi

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
for build_tool in cargo rustc; do
    if ! command -v "$build_tool" >/dev/null 2>&1; then
        echo "Missing $build_tool. Install Rust stable and a C compiler first." >&2
        exit 1
    fi
done

build_target=${1:-$(rustc -vV | sed -n 's/^host: //p')}
if [[ -z $build_target || $build_target == -* ]]; then
    echo "Invalid Rust target: $build_target" >&2
    exit 2
fi
build_dir=${CARGO_TARGET_DIR:-target}
build_executable=winmng
case "$build_target" in
    *-windows-*) build_executable=winmng.exe ;;
esac
if [[ $build_target == *-windows-msvc ]]; then
    if [[ -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
        echo "Use RUSTFLAGS instead of CARGO_ENCODED_RUSTFLAGS for this static CRT build." >&2
        exit 1
    fi
    export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
fi

echo "Building release for $build_target..."
cargo build --release --locked --bin winmng --target "$build_target" --target-dir "$build_dir"

# Replace atomically so an existing Unix server can keep running during a build.
build_staging=$(mktemp "./.${build_executable}.XXXXXX")
trap 'rm -f -- "$build_staging"' EXIT
cp -- "$build_dir/$build_target/release/$build_executable" "$build_staging"
chmod 755 "$build_staging"
mv -f -- "$build_staging" "./$build_executable"
echo "Built: $(pwd)/$build_executable"
