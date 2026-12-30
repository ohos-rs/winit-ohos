#!/usr/bin/env bash
set -euo pipefail

example_dir="$(cd "$(dirname "$0")" && pwd)"
detect_deveco_home() {
  if [[ -n "${DEVECO_HOME:-}" ]]; then
    printf '%s\n' "$DEVECO_HOME"
    return 0
  fi
  if [[ -d "/Applications/DevEco-Studio.app/Contents" ]]; then
    printf '%s\n' "/Applications/DevEco-Studio.app/Contents"
    return 0
  fi
  python3 - "$HOME/.meat/ide" <<'PY'
import glob, os, re, sys

base = sys.argv[1]
candidates = []
for contents in glob.glob(os.path.join(base, "DevEco-Studio-*.app", "Contents")):
    clang = os.path.join(contents, "sdk", "default", "openharmony", "native", "llvm", "bin", "clang")
    if os.path.isfile(clang) and os.access(clang, os.X_OK):
        app_name = os.path.basename(os.path.dirname(contents))
        version = tuple(int(part) for part in re.findall(r"\d+", app_name))
        candidates.append((version, app_name, contents))
if candidates:
    candidates.sort()
    print(candidates[-1][2])
PY
}

if [[ -z "${OHOS_NDK_HOME:-}" ]]; then
  deveco_home="$(detect_deveco_home || true)"
  if [[ -n "$deveco_home" && -d "$deveco_home/sdk/default/openharmony" ]]; then
    export OHOS_NDK_HOME="$deveco_home/sdk/default/openharmony"
  fi
fi
: "${OHOS_NDK_HOME:?Set OHOS_NDK_HOME to the OpenHarmony SDK directory containing native/}"

native_dir="$OHOS_NDK_HOME/native"
if [[ ! -x "$native_dir/llvm/bin/clang" ]]; then
  echo "Cannot find SDK clang at $native_dir/llvm/bin/clang" >&2
  exit 1
fi

export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER="$native_dir/llvm/bin/clang"
export CC_aarch64_unknown_linux_ohos="$native_dir/llvm/bin/clang"
export AR_aarch64_unknown_linux_ohos="$native_dir/llvm/bin/llvm-ar"
export CFLAGS_aarch64_unknown_linux_ohos="--target=aarch64-linux-ohos --sysroot=\"$native_dir/sysroot\""
# Encoded flags preserve SDK paths containing spaces.
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:+${CARGO_ENCODED_RUSTFLAGS}$'\x1f'}-C"$'\x1f'"link-arg=--target=aarch64-linux-ohos"$'\x1f'"-C"$'\x1f'"link-arg=--sysroot=$native_dir/sysroot"

exec cargo build \
  --manifest-path "$example_dir/Cargo.toml" \
  --target aarch64-unknown-linux-ohos \
  --release \
  "$@"
