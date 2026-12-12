#!/usr/bin/env bash
# Usage: scripts/build-ios.sh [--plugins]
set -euo pipefail
cd "$(dirname "$0")/.."

plugins=0
case "${1:-}" in
  "") ;;
  --plugins) plugins=1 ;;
  *) echo "usage: scripts/build-ios.sh [--plugins]" >&2; exit 2 ;;
esac

profile=${PROFILE:-release}
package=packages/swift
build=$package/.build-native
module=Alpha2FFI
profile_flag=()
[ "$profile" = release ] && profile_flag=(--release)
IFS=' ' read -r -a slices <<< "${ALPHA2_IOS_SLICES:-aarch64-apple-ios aarch64-apple-ios-sim}"
[ ${#slices[@]} -gt 0 ] || { echo "ALPHA2_IOS_SLICES must name at least one target" >&2; exit 2; }
archive_for() {
  if [ "$plugins" = 1 ]; then
    printf 'plugins/mobile-bundle/target/%s/%s/libalpha2_mobile_bundle.a' "$1" "$profile"
  else
    printf 'target/%s/%s/libalpha2_mobile.a' "$1" "$profile"
  fi
}
for target in "${slices[@]}"; do
  if [ "$plugins" = 1 ]; then
    cargo rustc --locked ${profile_flag[@]+"${profile_flag[@]}"} \
      --manifest-path plugins/mobile-bundle/Cargo.toml --lib --crate-type staticlib --target "$target"
  else
    cargo rustc --locked ${profile_flag[@]+"${profile_flag[@]}"} -p alpha2-mobile --lib \
      --crate-type staticlib --target "$target"
  fi
done
first_archive=$(archive_for "${slices[0]}")

rm -rf "$build" "$package/$module.xcframework" "$package/Sources/Alpha2"
mkdir -p "$build" "$package/Sources/Alpha2"
cargo run --locked -q -p alpha2-uniffi-bindgen -- generate \
  --library "$first_archive" --language swift --no-format \
  --out-dir "$build/swift"
cp "$build/swift/Alpha2.swift" "$package/Extensions/"*.swift "$package/Sources/Alpha2/"

# Every required-reason API the library imports must have a reason in the manifest.
declared=$(sed -n 's/.*<string>\(NSPrivacyAccessedAPICategory[A-Za-z]*\)<\/string>.*/\1/p' \
  "$package/PrivacyInfo.xcprivacy")
category() {
  case $1 in
    _stat | _fstat | _lstat | _fstatat | _getattrlist | _getattrlistbulk | _fgetattrlist | \
      _futimens | _utimensat | _utimes) echo NSPrivacyAccessedAPICategoryFileTimestamp ;;
    _mach_absolute_time) echo NSPrivacyAccessedAPICategorySystemBootTime ;;
    _statfs | _statvfs | _fstatfs | _fstatvfs | _getfsstat) echo NSPrivacyAccessedAPICategoryDiskSpace ;;
  esac
}
# The toolchain's own llvm-nm reads every archive member; Xcode's older LLVM cannot read some.
# The listing is checked before the loop: a failure inside a `for` list's substitution would be
# ignored, and an empty list would pass the check.
nm_tool="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-nm"
[ -x "$nm_tool" ] || { echo "no llvm-nm: rustup component add llvm-tools" >&2; exit 1; }
imports=$("$nm_tool" -u "$first_archive") || {
  echo "nm could not list the library's imported symbols" >&2
  exit 1
}
[ -n "$imports" ] || { echo "nm listed no imported symbols for the library" >&2; exit 1; }
missing=0
for symbol in $(sort -u <<<"$imports"); do
  needed=$(category "$symbol")
  if [ -n "$needed" ] && ! grep -qx "$needed" <<<"$declared"; then
    echo "the library calls $symbol, a $needed API the privacy manifest does not declare" >&2
    missing=1
  fi
done
[ "$missing" = 0 ]

frameworks=()
for target in "${slices[@]}"; do
  framework=$build/$target/$module.framework
  mkdir -p "$framework/Headers" "$framework/Modules"
  cp "$(archive_for "$target")" "$framework/$module"
  cp "$build/swift/$module.h" "$framework/Headers/"
  if [ "$plugins" = 1 ]; then
    printf 'framework module %s {\n    umbrella header "%s.h"\n    export *\n    explicit module Plugins {}\n}\n' \
      "$module" "$module" > "$framework/Modules/module.modulemap"
  else
    printf 'framework module %s {\n    umbrella header "%s.h"\n    export *\n}\n' "$module" "$module" \
      > "$framework/Modules/module.modulemap"
  fi
  cat > "$framework/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$module</string>
<key>CFBundleIdentifier</key><string>sh.alpha2.ffi</string>
<key>CFBundleName</key><string>$module</string>
<key>CFBundlePackageType</key><string>FMWK</string>
<key>CFBundleShortVersionString</key><string>$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)</string>
<key>CFBundleVersion</key><string>1</string>
<key>MinimumOSVersion</key><string>17.0</string>
</dict></plist>
PLIST
  cp "$package/PrivacyInfo.xcprivacy" LICENSE.md THIRD_PARTY_NOTICES.md "$framework/"
  if [ -n "${ALPHA2_NOTICES:-}" ]; then
    cp "$ALPHA2_NOTICES" "$framework/rust-crate-licenses.md"
  fi
  frameworks+=(-framework "$framework")
done
xcodebuild -create-xcframework "${frameworks[@]}" -output "$package/$module.xcframework" > /dev/null

# The package tests' fixtures.
fixtures=$package/Tests/Alpha2Tests/Fixtures
rm -rf "$fixtures"
mkdir -p "$fixtures"
cp tests/cases/host-parity-project.json tests/cases/host-audio-export-project.json \
  tests/cases/diagnose-surface-cases.json tests/corpus/cross_topology_parity.png "$fixtures/"
if [ "$plugins" = 1 ]; then
  python3 - "$fixtures/plugins" <<'PY'
import hashlib, json, pathlib, re, sys

EMPTY_SHA256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
IOS_TARGETS = ("aarch64-apple-ios", "aarch64-apple-ios-sim")
BUNDLED = (
    ("beats", "alpha2.beats", "alpha2_plugin_beats", "extractor"),
    ("matte", "alpha2.matte", "alpha2_plugin_matte", "processor"),
)

out_root = pathlib.Path(sys.argv[1])
for name, plugin_id, lib_name, kind in BUNDLED:
    src = pathlib.Path("plugins/first-party") / name
    dst = out_root / name
    dst.mkdir(parents=True, exist_ok=True)
    cargo_toml = (src / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', cargo_toml, re.MULTILINE)
    assert match, f"missing version in {src / 'Cargo.toml'}"
    descriptor = json.loads((src / "descriptor.json").read_text(encoding="utf-8"))
    resources = []
    res_src = src / "resources"
    if res_src.is_dir():
        res_dst = dst / "resources"
        res_dst.mkdir(parents=True, exist_ok=True)
        for path in sorted(p for p in res_src.iterdir() if p.is_file()):
            data = path.read_bytes()
            (res_dst / path.name).write_bytes(data)
            resources.append({
                "name": path.name,
                "url": f"resources/{path.name}",
                "sha256": hashlib.sha256(data).hexdigest(),
                "bytes": len(data),
            })
    meta = src / "resources.json"
    if meta.is_file():
        for entry in json.loads(meta.read_text(encoding="utf-8")):
            for item in resources:
                if item["name"] == entry["name"]:
                    for key in ("lazy", "when"):
                        if key in entry:
                            item[key] = entry[key]
    manifest = {
        "id": plugin_id,
        "version": match.group(1),
        "abi": "alpha2-plugin/1",
        "kind": kind,
        "artifacts": [
            {
                "target": target,
                "type": "staticlib",
                "url": f"{target}/lib{lib_name}.a",
                "sha256": EMPTY_SHA256,
                "bytes": 0,
            }
            for target in IOS_TARGETS
        ],
        "descriptor": descriptor,
    }
    if resources:
        manifest["resources"] = resources
    (dst / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
PY
fi
echo "$package/$module.xcframework"
