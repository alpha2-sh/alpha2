#!/usr/bin/env bash
# Usage: scripts/build-android.sh [--plugins] [gradle tasks...]
set -euo pipefail
cd "$(dirname "$0")/.."

plugins=false
features=()
if [ "${1:-}" = --plugins ]; then
  plugins=true
  features=(--features plugins)
  shift
fi

if [ $# -eq 0 ]; then
  set -- :lib:assembleRelease
fi

needs_plugin_test_fixtures=false
gradle_flags=()
if [ "$plugins" = true ]; then
  for task in "$@"; do
    case $task in
      *AndroidTest*|*connected*) needs_plugin_test_fixtures=true ;;
    esac
  done
  if [ "$needs_plugin_test_fixtures" = true ]; then
    gradle_flags=(-Palpha2Plugins=true)
  fi
fi

profile=${PROFILE:-release}
library=packages/android/lib
native=$library/build/native
jni=$library/build/jniLibs
test_plugins=$library/build/test-plugins
rm -rf "$native" "$jni" "$test_plugins"
mkdir -p "$native" "$jni"
profile_flag=()
[ "$profile" = release ] && profile_flag=(--release)
abis=(${ALPHA2_ANDROID_ABIS:-arm64-v8a x86_64})
targets=()
for abi in "${abis[@]}"; do targets+=(-t "$abi"); done
RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384" \
  cargo ndk "${targets[@]}" -P 29 -o "$native" rustc --locked "${profile_flag[@]}" -p alpha2-mobile \
    ${features[@]+"${features[@]}"} --lib --crate-type cdylib

# The bindings come from the built library's metadata, so they match it exactly.
rm -rf "$library/build/generated/uniffi"
cargo run --locked -q -p alpha2-uniffi-bindgen -- generate \
  --library "$native/${abis[0]}/libalpha2_mobile.so" --language kotlin --no-format \
  --out-dir "$library/build/generated/uniffi"

# The AAR ships the libraries without symbols; apps symbolicate crashes from the ones in
# build/native.
strip=$(ls "${ANDROID_NDK_HOME:?}"/toolchains/llvm/prebuilt/*/bin/llvm-strip | head -n 1)
for abi in "${abis[@]}"; do
  mkdir -p "$jni/$abi"
  if [ "$profile" = release ]; then
    "$strip" --strip-all -o "$jni/$abi/libalpha2_mobile.so" "$native/$abi/libalpha2_mobile.so"
  else
    cp "$native/$abi/libalpha2_mobile.so" "$jni/$abi/"
  fi
done

notices=$library/build/notices
rm -rf "$notices"
mkdir -p "$notices/META-INF/alpha2"
cp LICENSE.md THIRD_PARTY_NOTICES.md "$notices/META-INF/alpha2/"
if [ -n "${ALPHA2_NOTICES:-}" ]; then
  cp "$ALPHA2_NOTICES" "$notices/META-INF/alpha2/rust-crate-licenses.md"
fi

# The instrumentation tests' media fixtures.
corpus=$library/build/test-corpus
mkdir -p "$corpus"
cp tests/corpus/cross_topology_parity.png tests/corpus/audio-only-aac-priming.m4a "$corpus/"

if [ "$needs_plugin_test_fixtures" = true ]; then
  test_jni=$test_plugins/jniLibs
  test_assets=$test_plugins/assets/plugins
  mkdir -p "$test_jni" "$test_assets"
  CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
    RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384" \
    cargo ndk "${targets[@]}" -P 29 -o "$test_jni" build --locked --release \
      --manifest-path plugins/Cargo.toml \
      -p alpha2-plugin-denoise -p alpha2-plugin-matte
  python3 - "$test_jni" "$test_assets" "${abis[@]}" <<'PY'
import hashlib
import json
import pathlib
import re
import shutil
import sys

test_jni = pathlib.Path(sys.argv[1])
test_assets = pathlib.Path(sys.argv[2])
abis = sys.argv[3:]

abi_to_target = {
    "arm64-v8a": "aarch64-linux-android",
    "x86_64": "x86_64-linux-android",
    "armeabi-v7a": "armv7-linux-androideabi",
    "x86": "i686-linux-android",
}

def sha256_and_size(path: pathlib.Path):
    data = path.read_bytes()
    return hashlib.sha256(data).hexdigest(), len(data)

specs = [
    ("denoise", "alpha2_plugin_denoise", False),
    ("matte", "alpha2_plugin_matte", True),
]

for name, lib_name, copy_resources in specs:
    plugin_dir = pathlib.Path("plugins/first-party") / name
    cargo_toml = (plugin_dir / "Cargo.toml").read_text(encoding="utf-8")
    version_match = re.search(r'^version\s*=\s*"([^"]+)"', cargo_toml, re.M)
    if not version_match:
        raise SystemExit(f"missing version in {plugin_dir / 'Cargo.toml'}")
    version = version_match.group(1)
    descriptor_text = (plugin_dir / "descriptor.json").read_text(encoding="utf-8")
    descriptor = json.loads(descriptor_text)

    artifacts = []
    for abi in abis:
        target = abi_to_target[abi]
        so_name = f"lib{lib_name}.so"
        so_path = test_jni / abi / so_name
        digest, size = sha256_and_size(so_path)
        artifacts.append({
            "target": target,
            "type": "cdylib",
            "url": f"{target}/{so_name}",
            "sha256": digest,
            "bytes": size,
        })

    out_dir = test_assets / name
    out_dir.mkdir(parents=True, exist_ok=True)
    resources = []
    res_dir = plugin_dir / "resources"
    if res_dir.is_dir():
        overlays = {}
        res_json = plugin_dir / "resources.json"
        if res_json.is_file():
            for entry in json.loads(res_json.read_text(encoding="utf-8")):
                overlays[entry["name"]] = entry
        for path in sorted(p for p in res_dir.iterdir() if p.is_file()):
            digest, size = sha256_and_size(path)
            entry = {
                "name": path.name,
                "url": f"resources/{path.name}",
                "sha256": digest,
                "bytes": size,
            }
            overlay = overlays.get(path.name, {})
            for key in ("lazy", "when"):
                if key in overlay:
                    entry[key] = overlay[key]
            resources.append(entry)
            if copy_resources:
                dest = out_dir / "resources" / path.name
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(path, dest)

    placeholder = "alpha2-android-test:descriptor"
    manifest = {
        "id": descriptor["id"],
        "version": version,
        "abi": "alpha2-plugin/1",
        "kind": "processor",
        "artifacts": artifacts,
        "descriptor": placeholder,
    }
    if resources:
        manifest["resources"] = resources
    rendered = json.dumps(manifest, indent=2).replace(
        f'"{placeholder}"', descriptor_text.strip(), 1
    ) + "\n"
    (out_dir / "manifest.json").write_text(rendered, encoding="utf-8")
PY
fi

gradle -q -p packages/android "${gradle_flags[@]}" "$@"
