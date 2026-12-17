#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat <<'USAGE'
Usage: bash scripts/build-native-client.sh [desktop [RUST_TARGET] | android]

desktop  Build the winmng-native release executable for the host or RUST_TARGET.
android  Build and verify an aarch64 debug APK using cargo-apk 0.10.0.

Android requires JDK 17, SDK platform/build-tools 35, an Android NDK,
ANDROID_HOME (or ANDROID_SDK_ROOT), and ANDROID_NDK_HOME (or ANDROID_NDK_ROOT).
Set CARGO_APK_DEV_KEYSTORE and CARGO_APK_DEV_KEYSTORE_PASSWORD to override
cargo-apk's normal local Android debug keystore.
USAGE
}

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

require_command() {
    command -v "$1" >/dev/null 2>&1 || fail "Required tool not found: $1"
}

platform=${1:-desktop}
case "$platform" in
    -h|--help|help) usage; exit 0 ;;
    desktop) [[ $# -le 2 ]] || { usage >&2; exit 2; } ;;
    android) [[ $# -le 1 ]] || { usage >&2; exit 2; } ;;
    *) usage >&2; exit 2 ;;
esac

project_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
manifest="$project_root/client/Cargo.toml"
lockfile="$project_root/client/Cargo.lock"
[[ -f "$manifest" && -f "$lockfile" ]] || fail 'client/Cargo.toml and client/Cargo.lock are required.'
require_command cargo
cd -- "$project_root"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$project_root/client/target}"

if [[ $platform == desktop ]]; then
    require_command rustc
    build_target=${2:-$(rustc -vV | sed -n 's/^host: //p')}
    [[ -n $build_target ]] || fail 'Cannot detect the Rust host target.'
    cargo build --manifest-path "$manifest" --locked --release \
        --package winmng-native --bin winmng-native --target "$build_target"
    executable=winmng-native
    [[ $build_target != *-windows-* ]] || executable+=.exe
    binary="$CARGO_TARGET_DIR/$build_target/release/$executable"
    [[ -f "$binary" ]] || fail "Expected executable not found: $binary"
    printf 'Native client: %s\n' "$binary"
    exit 0
fi

require_command cargo-apk
require_command java
require_command keytool
sdk_root=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-}}
ndk_root=${ANDROID_NDK_ROOT:-${ANDROID_NDK_PATH:-${ANDROID_NDK_HOME:-${NDK_HOME:-}}}}
[[ -n $sdk_root && -d $sdk_root ]] || fail 'Set ANDROID_HOME to the Android SDK directory.'
[[ -n $ndk_root && -d $ndk_root ]] || fail 'Set ANDROID_NDK_HOME to the Android NDK directory.'
[[ -f "$sdk_root/platforms/android-35/android.jar" ]] || fail 'Install Android SDK platform 35: sdkmanager "platforms;android-35"'
export ANDROID_HOME="$sdk_root"
export ANDROID_NDK_ROOT="$ndk_root"

# ndk-build 0.10.0 chooses the lexicographically last build-tools directory.
build_tools=
for candidate in "$sdk_root"/build-tools/[0-9]*; do
    [[ ! -d $candidate ]] || build_tools=$candidate
done
for tool in aapt apksigner zipalign; do
    [[ -n $build_tools && -x "$build_tools/$tool" ]] || fail "Android build tool not found: $tool"
done

# cargo-apk 0.10.0 does not accept --locked. Resolve with Cargo's lock check,
# then package offline and reject any change to the independent client lockfile.
cargo fetch --manifest-path "$manifest" --locked --target aarch64-linux-android
lock_before=$(cksum < "$lockfile")
# Keep the native library compatible with Android devices using 16 KiB pages.
page_flags='-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384'
if [[ -n ${CARGO_ENCODED_RUSTFLAGS:-} ]]; then
    [[ -z ${RUSTFLAGS:-} ]] || fail 'Set only one of RUSTFLAGS and CARGO_ENCODED_RUSTFLAGS.'
    export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS}"$'\x1f''-C'$'\x1f''link-arg=-Wl,-z,max-page-size=16384'$'\x1f''-C'$'\x1f''link-arg=-Wl,-z,common-page-size=16384'
else
    export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$page_flags"
fi
CARGO_NET_OFFLINE=true cargo apk build --manifest-path "$manifest" \
    --package winmng-native --lib --target aarch64-linux-android
[[ $(cksum < "$lockfile") == "$lock_before" ]] || fail 'cargo-apk changed client/Cargo.lock; review the lockfile before distributing the APK.'

apk="$CARGO_TARGET_DIR/debug/apk/winmng-native.apk"
[[ -f "$apk" ]] || fail "Expected APK not found: $apk"
"$build_tools/apksigner" verify --verbose "$apk"
"$build_tools/aapt" dump badging "$apk"
printf 'Signed debug APK: %s\n' "$apk"
