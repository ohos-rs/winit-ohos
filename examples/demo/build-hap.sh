#!/usr/bin/env bash
# Stage and build the OpenHarmony HAP inside target/winit-demo-hap without
# writing generated files or signing material into the source tree.
set -euo pipefail

signing_profile=""
bundle_name=""
cargo_args=()

while (($# > 0)); do
  case "$1" in
    --signing-profile)
      signing_profile="${2:?--signing-profile requires a file path}"
      shift 2
      ;;
    --bundle-name)
      bundle_name="${2:?--bundle-name requires a bundle name}"
      shift 2
      ;;
    --)
      shift
      cargo_args+=("$@")
      break
      ;;
    *)
      cargo_args+=("$1")
      shift
      ;;
  esac
done

example_dir="$(cd "$(dirname "$0")" && pwd)"
repo_dir="$(cd "$example_dir/../.." && pwd)"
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
    hvigor = os.path.join(contents, "tools", "hvigor", "bin", "hvigorw")
    if (
        os.path.isfile(clang)
        and os.access(clang, os.X_OK)
        and os.path.isfile(hvigor)
        and os.access(hvigor, os.X_OK)
    ):
        app_name = os.path.basename(os.path.dirname(contents))
        version = tuple(int(part) for part in re.findall(r"\d+", app_name))
        candidates.append((version, app_name, contents))
if candidates:
    candidates.sort()
    print(candidates[-1][2])
PY
}

deveco="$(detect_deveco_home || true)"
: "${deveco:?Set DEVECO_HOME to the DevEco Studio Contents directory}"

export PATH="$deveco/tools/node/bin:$deveco/tools/ohpm/bin:$PATH"
export JAVA_HOME="$deveco/jbr/Contents/Home"
export DEVECO_SDK_HOME="$deveco/sdk"
export OHOS_NDK_HOME="${OHOS_NDK_HOME:-$deveco/sdk/default/openharmony}"

"$example_dir/build-ohos.sh" "${cargo_args[@]+"${cargo_args[@]}"}"

cargo_target_dir="$(
  cargo metadata --format-version 1 --no-deps --manifest-path "$example_dir/Cargo.toml" \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])'
)"
so_path="$cargo_target_dir/aarch64-unknown-linux-ohos/release/libwinit_ohos_demo.so"
if [[ ! -f "$so_path" ]]; then
  echo "Expected compiled native library at $so_path" >&2
  exit 1
fi

compatible_sdk_version="$(
  python3 - "$OHOS_NDK_HOME/native/llvm/bin/llvm-nm" "$so_path" "${cargo_args[@]+"${cargo_args[@]}"}" <<'PY'
import re, subprocess, sys

nm_bin = sys.argv[1]
so_path = sys.argv[2]
args = sys.argv[3:]
api26 = False
api23 = False

def note_feature(token: str) -> None:
    global api23, api26
    name = token.split("/", 1)[-1]
    if name == "api-26":
        api26 = True
    elif name in ("api-22", "api-23"):
        api23 = True

i = 0
while i < len(args):
    arg = args[i]
    if arg == "--":
        break
    if arg == "--all-features":
        api26 = True
        i += 1
        continue
    feat_val = None
    if arg in ("--features", "-F") and i + 1 < len(args):
        feat_val = args[i + 1]
        i += 2
    elif arg.startswith("--features="):
        feat_val = arg.split("=", 1)[1]
        i += 1
    elif arg.startswith("-") and not arg.startswith("--"):
        m = re.match(r"^-[^-F]*F(.*)$", arg)
        if m is not None:
            tail = m.group(1)
            if tail.startswith("="):
                feat_val = tail[1:]
                i += 1
            elif tail:
                feat_val = tail
                i += 1
            elif i + 1 < len(args):
                feat_val = args[i + 1]
                i += 2
            else:
                i += 1
        else:
            i += 1
    else:
        i += 1
    if feat_val is not None:
        for token in re.split(r"[,\s]+", feat_val.strip()):
            if token:
                note_feature(token)

api26_symbols = {
    "OH_TextConfig_SetConsumeKeyEvents",
    "OH_WindowManager_RegisterFrameMetricsMeasuredCallback",
    "OH_WindowManager_UnregisterFrameMetricsMeasuredCallback",
    "OH_NativeWindowManager_GetKeyEventFilter",
    "OH_NativeWindowManager_GetMouseEventFilter",
    "OH_NativeWindowManager_GetTouchEventFilter",
}
api23_symbols = {
    "OH_WindowManager_LockCursor",
    "OH_WindowManager_UnlockCursor",
    "OH_Input_SetPointerStyle",
    "OH_Input_SetPointerVisible",
    "OH_Input_GetPointerStyle",
    "OH_ArkUI_AxisEvent_HasAxis",
    "OH_TextEditorProxy_SetCallbackInMainThread",
    "OH_InputMethodController_AttachWithUIContext",
}

proc = subprocess.run([nm_bin, "-u", so_path], check=True, capture_output=True, text=True)
undef_symbols = {line.split()[-1].split("@", 1)[0] for line in proc.stdout.splitlines() if line.strip()}
if undef_symbols & api26_symbols:
    api26 = True
elif undef_symbols & api23_symbols:
    api23 = True

if api26:
    print("26.0.0")
elif api23:
    print("6.1.0(23)")
else:
    print("6.0.0(20)")
PY
)"

project_dir="$repo_dir/target/winit-demo-hap"
mkdir -p "$project_dir"
rm -rf \
  "$project_dir/AppScope" \
  "$project_dir/build" \
  "$project_dir/build-profile.json5" \
  "$project_dir/entry/build" \
  "$project_dir/entry/libs" \
  "$project_dir/entry/src"
cp -R "$example_dir/ohos/." "$project_dir/"

mkdir -p "$project_dir/entry/libs/arm64-v8a"
cp "$so_path" "$project_dir/entry/libs/arm64-v8a/"
printf 'sdk.dir=%s\n' "$deveco/sdk" > "$project_dir/local.properties"

python3 - "$compatible_sdk_version" "$signing_profile" "$project_dir/build-profile.json5" <<'PY'
import json, re, sys

def strip_json5(text: str) -> str:
    out = []
    i = 0
    in_str = False
    esc = False
    n = len(text)
    while i < n:
        ch = text[i]
        if in_str:
            out.append(ch)
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
            i += 1
        else:
            if ch == '"':
                in_str = True
                out.append(ch)
                i += 1
            elif text[i:i+2] == "//":
                while i < n and text[i] != "\n":
                    i += 1
            elif text[i:i+2] == "/*":
                end = text.find("*/", i + 2)
                i = n if end == -1 else end + 2
            else:
                out.append(ch)
                i += 1
    cleaned = "".join(out)
    return re.sub(r",(\s*[}\]])", r"\1", cleaned)

compatible_sdk, src_path, dst_path = sys.argv[1], sys.argv[2], sys.argv[3]
with open(dst_path, "r", encoding="utf-8") as f:
    dst = json.loads(strip_json5(f.read()))

for product in dst["app"].get("products", []):
    product["compatibleSdkVersion"] = compatible_sdk

if src_path:
    with open(src_path, "r", encoding="utf-8") as f:
        src = json.loads(strip_json5(f.read()))
    configs = src.get("app", {}).get("signingConfigs", [])
    if not configs:
        raise SystemExit(f"No app.signingConfigs found in {src_path}")
    dst["app"]["signingConfigs"] = configs
    config_name = configs[0]["name"]
    for product in dst["app"].get("products", []):
        product["signingConfig"] = config_name

with open(dst_path, "w", encoding="utf-8") as f:
    json.dump(dst, f, indent=2)
    f.write("\n")
PY

if [[ -n "$bundle_name" ]]; then
  python3 - "$bundle_name" "$project_dir/AppScope/app.json5" <<'PY'
import json, sys

bundle_name, app_json_path = sys.argv[1], sys.argv[2]
with open(app_json_path, "r", encoding="utf-8") as f:
    data = json.load(f)
data["app"]["bundleName"] = bundle_name
with open(app_json_path, "w", encoding="utf-8") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
fi

cd "$project_dir"
ohpm install --log_level warn
"$deveco/tools/hvigor/bin/hvigorw" \
  --mode module \
  -p product=default \
  -p module=entry@default \
  -p buildMode=debug \
  assembleHap \
  --no-daemon

if [[ -n "$signing_profile" ]]; then
  hap_path="$project_dir/entry/build/default/outputs/default/entry-default-signed.hap"
else
  hap_path="$project_dir/entry/build/default/outputs/default/entry-default-unsigned.hap"
fi
printf '\nHAP: %s\n' "$hap_path"
