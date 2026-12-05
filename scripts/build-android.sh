#!/usr/bin/env bash
# Builds the alpha2 Android library (AAR): the Rust library for arm64-v8a and x86_64 with 16 KB
# pages, its uniffi Kotlin bindings, then the Gradle library in packages/android. Needs the
# NDK (ANDROID_NDK_HOME), cargo-ndk, Gradle 8.11 or later on PATH, and the Android SDK
# (ANDROID_HOME). PROFILE=debug builds unoptimized libraries. ALPHA2_NOTICES names the Rust crate
# license notices (scripts/crate-licenses.mjs) the library ships in META-INF/alpha2/ beside
# LICENSE.md and THIRD_PARTY_NOTICES.md.
# ALPHA2_ANDROID_ABIS limits the ABIs built (default "arm64-v8a x86_64"), as an emulator test needs
# only its own. --plugins builds the library with extractor plugins (the crate's plugins feature).
#
#   scripts/build-android.sh [--plugins] [gradle tasks...]   (default: :lib:assembleRelease)
set -euo pipefail
cd "$(dirname "$0")/.."

features=()
if [ "${1:-}" = --plugins ]; then
  features=(--features plugins)
  shift
fi

profile=${PROFILE:-release}
library=packages/android/lib
native=$library/build/native
jni=$library/build/jniLibs
rm -rf "$native" "$jni"
mkdir -p "$native" "$jni"
profile_flag=()
[ "$profile" = release ] && profile_flag=(--release)
abis=(${ALPHA2_ANDROID_ABIS:-arm64-v8a x86_64})
targets=()
for abi in "${abis[@]}"; do targets+=(-t "$abi"); done
RUSTFLAGS="${RUSTFLAGS:-} -C link-arg=-Wl,-z,max-page-size=16384" \
  cargo ndk "${targets[@]}" -P 29 -o "$native" build --locked "${profile_flag[@]}" -p alpha2-mobile \
    ${features[@]+"${features[@]}"}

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

gradle -q -p packages/android "${@:-:lib:assembleRelease}"
