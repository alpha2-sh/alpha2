#!/bin/sh
# usage: pack-plugins.sh [--fast] [--fixtures] [--ios-staticlib] <directory> [<pack option>...]
set -eu

workspace=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
groups=first-party
fast=false
ios_staticlib=false
[ "${ALPHA2_PLUGINS_FAST:-}" = 1 ] && fast=true
while :; do
  case ${1:-} in
    --fast) fast=true ;;
    --fixtures) groups="first-party fixtures" ;;
    --ios-staticlib) ios_staticlib=true ;;
    *) break ;;
  esac
  shift
done
out=$1
shift
wasm_only=false
for option in "$@"; do
  case $option in --no-native) wasm_only=true ;; esac
done
if [ "$fast" = true ]; then
  CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$workspace/plugins/target}/fast
  CARGO_PROFILE_RELEASE_LTO=false
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
  export CARGO_TARGET_DIR CARGO_PROFILE_RELEASE_LTO CARGO_PROFILE_RELEASE_CODEGEN_UNITS
fi
packer=$(cargo build --release --locked --message-format=json-render-diagnostics \
  --manifest-path "$workspace/plugins/Cargo.toml" -p alpha2-plugin-pack |
  sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | sed 's#\\\\#/#g' | tail -n 1)
if [ -z "$packer" ]; then
  echo "alpha2-plugin-pack did not build" >&2
  exit 1
fi
for group in $groups; do
  for descriptor in "$workspace/plugins/$group"/*/descriptor.json; do
    [ -f "$descriptor" ] || continue
    plugin=$(dirname -- "$descriptor")
    name=$(basename -- "$plugin")
    if [ "$wasm_only" = true ] && [ "$("$packer" builds-wasm "$plugin")" = false ]; then
      echo "$plugin builds no wasm; left out"
      continue
    fi
    if [ "$ios_staticlib" = true ] && [ "$group" = first-party ]; then
      case $name in
        beats | scenes | silence | track | denoise | object | matte | faces)
          "$packer" "$plugin" --out "$out/$group/$name" "$@" \
            --staticlib-entry aarch64-apple-ios --staticlib-entry aarch64-apple-ios-sim
          continue
          ;;
      esac
    fi
    "$packer" "$plugin" --out "$out/$group/$name" "$@"
  done
done
