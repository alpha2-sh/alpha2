#!/bin/sh
# Builds and packs the bundled native release archive. Must run on the target's own platform.
#   build-native-release.sh [bundled] [target]
set -eu

workspace=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
manifest="$workspace/release/ffmpeg-lgpl/manifest.toml"
mode=${1:-bundled}

detect_target() {
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) echo linux-x64 ;;
    Linux-aarch64|Linux-arm64) echo linux-arm64 ;;
    Darwin-arm64) echo macos-arm64 ;;
    Darwin-x86_64) echo macos-x64 ;;
    MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) echo win-x64 ;;
    *) echo "unsupported native release host: $(uname -s)-$(uname -m)" >&2; exit 1 ;;
  esac
}

target=${2:-$(detect_target)}
case "$mode" in
  bundled) ;;
  thin)
    echo "thin archives were removed: they loaded a system FFmpeg 8 that no supported system ships; build alpha2-host from source (cargo install alpha2-host) to use a system FFmpeg 8.1 or later 8.x" >&2
    exit 1
    ;;
  *) echo "usage: build-native-release.sh [bundled] [target]" >&2; exit 1 ;;
esac

case "$target" in
  linux-*) platform=linux; executable=alpha2; host_executable=alpha2-host; archive_extension=tar.gz ;;
  macos-*) platform=macos; executable=alpha2; host_executable=alpha2-host; archive_extension=tar.gz ;;
  win-*) platform=windows; executable=alpha2.exe; host_executable=alpha2-host.exe; archive_extension=zip ;;
  *) echo "unsupported native release target: $target" >&2; exit 1 ;;
esac

version=$(awk -F ' *= *' '$1 == "version" { gsub(/"/, "", $2); print $2; exit }' \
  "$workspace/Cargo.toml")

asset_base="alpha2-$version-$target-bundled"

if [ "${ALPHA2_RELEASE_PLAN:-}" = 1 ]; then
  echo "$asset_base.$archive_extension"
  exit 0
fi

host_target=$(detect_target)
if [ "$host_target" != "$target" ]; then
  echo "native release target $target must be built on matching host $host_target" >&2
  exit 1
fi

# Find every packaging tool before the long build. The LLVM and 7-Zip installers do not add
# themselves to PATH, so their default folders are searched too.
. "$workspace/scripts/lib/windows-tools.sh"
missing=
need() {
  command -v "$1" >/dev/null 2>&1 || missing="$missing $1"
}
need node
cargo about --version >/dev/null 2>&1 || missing="$missing cargo-about"
case "$platform" in
  linux) need readelf; need tar ;;
  macos) need otool; need codesign; need install_name_tool; need tar ;;
  windows)
    need cygpath
    llvm_readobj=$(windows_tool llvm-readobj LLVM/bin) || missing="$missing llvm-readobj(LLVM)"
    # Git Bash has neither zip nor unzip.
    seven_zip=
    if ! command -v zip >/dev/null 2>&1 || ! command -v unzip >/dev/null 2>&1; then
      seven_zip=$(windows_tool 7z 7-Zip) || missing="$missing 7z(7-Zip)"
    fi
    ;;
esac
if [ -n "$missing" ]; then
  echo "packaging $target needs these tools on PATH (on Windows, or in the Program Files folder their installer uses):$missing" >&2
  exit 1
fi
if [ "${ALPHA2_RELEASE_CHECK_TOOLS:-}" = 1 ]; then
  if [ "$platform" = windows ]; then
    echo "llvm-readobj: $llvm_readobj"
    echo "7z: ${seven_zip:-not needed}"
  fi
  echo "packaging tools for $target found"
  exit 0
fi

rust_toolchain=$("$workspace/scripts/lib/check-rust-toolchain.sh")

# Re-extract so a locally modified SDK tree is never bundled.
sdk_root=$(ALPHA2_FFMPEG_FRESH=1 "$workspace/scripts/fetch-ffmpeg-sdk.sh" "$target")
cache_root=${ALPHA2_FFMPEG_CACHE:-$workspace/target/ffmpeg-sdk-cache}
manifest_scalar() {
  awk -F ' *= *' -v key="$1" '$1 == key { gsub(/"/, "", $2); print $2; exit }' "$manifest"
}
release_tag=$(manifest_scalar release_tag)
sdk_release_url="https://github.com/$(manifest_scalar repository)/releases"
ffmpeg_version=$(manifest_scalar ffmpeg_version)
source_url=$(manifest_scalar source_url)
source_sha256=$(manifest_scalar source_sha256)
require_manifest_value() {
  test -n "$2" || { echo "$manifest has no $1" >&2; exit 1; }
}
require_manifest_value ffmpeg_version "$ffmpeg_version"
require_manifest_value source_url "$source_url"
require_manifest_value source_sha256 "$source_sha256"
report_name=$(awk -F ' *= *' -v section="[assets.$target]" '
  $0 == section { active = 1; next }
  active && /^\[/ { exit }
  active && $1 == "report" { gsub(/"/, "", $2); print $2; exit }
' "$manifest")
report="$cache_root/$release_tag/downloads/$report_name"

export FFMPEG_LINK_MODE=dynamic
case "$platform" in
  windows)
    # No pkg-config in Git Bash. Line tables go into the shipped PDBs for crash reports.
    windows_sdk_root=$(cygpath -m "$sdk_root")
    unset FFMPEG_PKG_CONFIG_PATH
    export FFMPEG_INCLUDE_DIR="$windows_sdk_root/include"
    export FFMPEG_LIBS_DIR="$windows_sdk_root/lib"
    export CARGO_PROFILE_RELEASE_DEBUG=line-tables-only
    ;;
  *)
    pkg_config_path="$sdk_root/lib/pkgconfig"
    export FFMPEG_PKG_CONFIG_PATH="$pkg_config_path"
    export PKG_CONFIG_PATH="$pkg_config_path${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    ;;
esac

# Unguarded calls to newer macOS APIs then fail the build instead of the user's machine.
if [ "$platform" = macos ]; then
  export MACOSX_DEPLOYMENT_TARGET=11.0
fi

case "$platform" in
  linux) release_rpath='-C link-arg=-Wl,-rpath,$ORIGIN/../lib' ;;
  macos) release_rpath='-C link-arg=-Wl,-rpath,@executable_path/../lib' ;;
  # VCRUNTIME140.dll is not part of Windows; the C shims are built /MT too.
  windows) release_rpath='-C target-feature=+crt-static' ;;
esac
export RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }$release_rpath"

if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
  (cd "$workspace" && cargo build --manifest-path "$workspace/Cargo.toml" -p alpha2-native -p alpha2-host \
    --release --locked --target "$CARGO_BUILD_TARGET")
  built_binary="$workspace/target/$CARGO_BUILD_TARGET/release/$executable"
  built_host_binary="$workspace/target/$CARGO_BUILD_TARGET/release/$host_executable"
else
  (cd "$workspace" && cargo build --manifest-path "$workspace/Cargo.toml" -p alpha2-native -p alpha2-host --release --locked)
  built_binary="$workspace/target/release/$executable"
  built_host_binary="$workspace/target/release/$host_executable"
fi
test -f "$built_binary"
test -f "$built_host_binary"

# Homebrew, /usr/local and MacPorts must not be on a bundled archive's rpath.
macos_system_ffmpeg='/opt/homebrew/lib /usr/local/lib /opt/local/lib'

release_root="$workspace/target/alpha2-native-release"
archives="$release_root/archives"
mkdir -p "$archives"

rust_target=${CARGO_BUILD_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}
crate_licenses="$release_root/rust-crate-licenses.md"
node "$workspace/scripts/crate-licenses.mjs" --target "$rust_target" --out "$crate_licenses" \
  alpha2-native alpha2-host

package="$release_root/$asset_base"
release_executables="$executable $host_executable"
package_archive() {
  rm -rf "$package"
  mkdir -p "$package/bin" "$package/compliance" "$package/licenses"
  cp "$built_binary" "$package/bin/$executable"
  cp "$built_host_binary" "$package/bin/$host_executable"
  if [ "$platform" = windows ]; then
    for pdb in alpha2.pdb alpha2_host.pdb; do
      cp "$(dirname "$built_binary")/$pdb" "$package/bin/$pdb"
    done
  fi
  for release_executable in $release_executables; do
    chmod 0755 "$package/bin/$release_executable"
  done
  cp "$manifest" "$package/compliance/FFMPEG-RUNTIME.toml"
  cp "$report" "$package/compliance/$report_name"
  cp "$workspace/LICENSE.md" "$package/LICENSE.md"
  cp "$workspace/THIRD_PARTY_NOTICES.md" "$package/compliance/THIRD_PARTY_NOTICES.md"
  printf '%s\n' "$rust_toolchain" > "$package/compliance/TOOLCHAIN.txt"
  cp -R "$sdk_root/licenses/FFmpeg" "$package/licenses/FFmpeg"
  if [ -d "$sdk_root/licenses/Vulkan-Headers" ]; then
    cp -R "$sdk_root/licenses/Vulkan-Headers" "$package/licenses/Vulkan-Headers"
  fi
  if [ -d "$sdk_root/licenses/nv-codec-headers" ]; then
    cp -R "$sdk_root/licenses/nv-codec-headers" "$package/licenses/nv-codec-headers"
  fi
  cp -R "$sdk_root/licenses/zlib" "$package/licenses/zlib"
  for library in dav1d opus libvpx SVT-AV1; do
    cp -R "$sdk_root/licenses/$library" "$package/licenses/$library"
  done
  cp "$crate_licenses" "$package/licenses/rust-crate-licenses.md"
  mkdir -p "$package/share/alpha2"
  cp -R "$workspace/schema" "$package/share/alpha2/schema"

  patch_list=$(sed -n \
    -e 's/.*file = "\([^"]*\)", upstream = "pending".*/  - \1 (not yet in upstream FFmpeg)/p' \
    -e 's/.*file = "\([^"]*\)", upstream = "\([0-9a-f]\{40\}\)".*/  - \1 (FFmpeg \2)/p' "$manifest" |
    sed "s|^  - |  - $sdk_release_url/download/$release_tag/|")
  test -n "$patch_list" || { echo "the FFmpeg lock file lists no patches" >&2; exit 1; }
  cat > "$package/compliance/SOURCE.md" <<EOF
# FFmpeg source and provenance

This alpha2 archive was linked dynamically against FFmpeg $ffmpeg_version from the pinned
shared SDK release:

- SDK release: $sdk_release_url/tag/$release_tag
- Corresponding source: $sdk_release_url/download/$release_tag/ffmpeg-$ffmpeg_version.tar.xz
  with these FFmpeg patches applied in order, each a release asset:
$patch_list
- Upstream source: $source_url
- Source SHA-256: $source_sha256
- License: LGPL-2.1-or-later

The complete build scripts are published in the SDK repository. The exact
configuration/runtime audit is included beside this file. The shared libraries
may be replaced by builds of the same FFmpeg 8.1.x series and configuration.
EOF

  case "$platform" in
    linux)
      mkdir -p "$package/lib"
      cp -a "$sdk_root/lib"/libav*.so* "$sdk_root/lib"/libsw*.so* "$package/lib/"
      ;;
    macos)
      mkdir -p "$package/lib"
      cp -a "$sdk_root/lib"/libav*.dylib "$sdk_root/lib"/libsw*.dylib "$package/lib/"
      identity=${MACOS_CODESIGN_IDENTITY:--}
      find "$package/lib" -type f -name '*.dylib' -exec codesign --force --sign "$identity" {} \;
      for release_executable in $release_executables; do
        codesign --force --sign "$identity" "$package/bin/$release_executable"
      done
      ;;
    windows)
      cp "$sdk_root/bin"/*.dll "$package/bin/"
      # The host refuses to start without DXC beside it.
      dxc=$("$workspace/scripts/fetch-dxc.sh")
      dxc_dir=$(dirname "$(cygpath -u "$dxc")")
      cp "$dxc_dir/dxcompiler.dll" "$package/bin/"
      mkdir -p "$package/licenses/DirectXShaderCompiler"
      cp "$dxc_dir"/LICEN*.txt "$package/licenses/DirectXShaderCompiler/"
      cp "$workspace/release/dxc/manifest.toml" "$package/compliance/DXC.toml"
      ;;
  esac
  "$workspace/release/ffmpeg-lgpl/verify-runtime.sh" "$package" "$target" "$report" executables

  case "$platform" in
    linux)
      : > "$package/compliance/DYNAMIC-LIBRARIES.txt"
      for release_executable in $release_executables; do
        readelf -d "$package/bin/$release_executable" >> "$package/compliance/DYNAMIC-LIBRARIES.txt"
        readelf -d "$package/bin/$release_executable" | grep -qF '$ORIGIN/../lib'
        # The Vulkan loader is opened at run time so a machine without one can still start the host.
        if readelf -d "$package/bin/$release_executable" | grep -q 'NEEDED.*libvulkan'; then
          echo "$release_executable links the Vulkan loader" >&2
          exit 1
        fi
      done
      # A newer build system can bind newer glibc symbol versions (hypot moved to GLIBC_2.35).
      minimum_os=$(awk -F ' *= *' -v section="[assets.$target]" '
        $0 == section { active = 1; next }
        active && /^\[/ { exit }
        active && $1 == "minimum_os" { gsub(/"/, "", $2); print $2; exit }
      ' "$manifest")
      floor_minor=$(printf '%s\n' "$minimum_os" | sed -n 's/^glibc 2\.\([0-9][0-9]*\)$/\1/p')
      test -n "$floor_minor" || {
        echo "the FFmpeg lock file names no glibc minimum_os for $target: '$minimum_os'" >&2
        exit 1
      }
      for elf in "$package"/bin/* "$package"/lib/*.so.*[0-9]; do
        test -L "$elf" && continue
        newest=$(readelf -V "$elf" | sed -n 's/.*GLIBC_2\.\([0-9][0-9]*\).*/\1/p' | sort -n | tail -1)
        if [ -n "$newest" ] && [ "$newest" -gt "$floor_minor" ]; then
          echo "${elf#"$package"/} needs GLIBC_2.$newest, newer than the $minimum_os the FFmpeg lock file promises for $target" >&2
          exit 1
        fi
      done
      ;;
    macos)
      : > "$package/compliance/DYNAMIC-LIBRARIES.txt"
      for release_executable in $release_executables; do
        otool -L "$package/bin/$release_executable" >> "$package/compliance/DYNAMIC-LIBRARIES.txt"
        otool -l "$package/bin/$release_executable" >> "$package/compliance/DYNAMIC-LIBRARIES.txt"
        rpaths=$(otool -l "$package/bin/$release_executable" | awk '$1 == "path" { print $2 }')
        printf '%s\n' "$rpaths" | grep -qxF '@executable_path/../lib'
        for system_dir in $macos_system_ffmpeg; do
          if printf '%s\n' "$rpaths" | grep -qxF "$system_dir"; then
            echo "bundled $release_executable searches $system_dir for FFmpeg" >&2
            exit 1
          fi
        done
      done
      ;;
    windows)
      : > "$package/compliance/DYNAMIC-LIBRARIES.txt"
      for release_executable in $release_executables; do
        "$llvm_readobj" --coff-imports "$(cygpath -w "$package/bin/$release_executable")" \
          >> "$package/compliance/DYNAMIC-LIBRARIES.txt"
      done
      # The smoke run only starts the executables, which cannot prove the whole import closure.
      "$workspace/release/ffmpeg-lgpl/check-pe-imports.sh" "$package/bin"
      ;;
  esac

  if [ "$archive_extension" = zip ]; then
    archive="$archives/$asset_base.zip"
    rm -f "$archive"
    if command -v zip >/dev/null 2>&1; then
      (cd "$release_root" && zip -9 -r "$archive" "$asset_base")
    else
      # Git Bash on a Windows runner has no zip.
      (cd "$release_root" && "$seven_zip" a -tzip -mx=9 "$(cygpath -w "$archive")" "$asset_base" >/dev/null)
    fi
  else
    archive="$archives/$asset_base.tar.gz"
    rm -f "$archive"
    # Root-owned members, since tar run as root restores the recorded owner. COPYFILE_DISABLE stops
    # macOS adding AppleDouble members.
    if tar --version 2>/dev/null | grep -q 'GNU tar'; then
      tar --owner=0 --group=0 --numeric-owner -czf "$archive" -C "$release_root" "$asset_base"
    else
      COPYFILE_DISABLE=1 tar --uid 0 --gid 0 --numeric-owner -czf "$archive" -C "$release_root" "$asset_base"
    fi
  fi
  if ! "$workspace/release/ffmpeg-lgpl/smoke-archive.sh" "$archive" "$target"; then
    rm -f "$archive"
    exit 1
  fi
  echo "packaged $archive"
}

package_archive
