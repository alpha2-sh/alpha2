#!/usr/bin/env bash
# usage: VERSION=<version> [WAIT_SECONDS=<seconds>] install-from-registries.sh
set -euo pipefail

: "${VERSION:?}"
WAIT_SECONDS=${WAIT_SECONDS:-900}
PAUSE_SECONDS=30
deadline=$(($(date +%s) + WAIT_SECONDS))

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export ALPHA2_RENDERER=cpu ALPHA2_HOST_CACHE_DIR="$work/host-cache"

until_listed() {
  until "$@"; do
    if (($(date +%s) + PAUSE_SECONDS > deadline)); then
      echo "::error::still failing after $WAIT_SECONDS s: $*"
      return 1
    fi
    echo "next try in $PAUSE_SECONDS s"
    sleep "$PAUSE_SECONDS"
  done
}

expect_version() {
  echo "$1 reports $2"
  [[ "$2" == "$VERSION" ]] || { echo "::error::$1 reports $2, not $VERSION"; return 1; }
}

from_npm() {
  local packages=(alpha2 @alpha2-sh/node @alpha2-sh/react @alpha2-sh/editor) name release
  npm init --yes > /dev/null
  until_listed npm install --prefer-online --no-audit --no-fund "${packages[@]/%/@$VERSION}"
  for name in "${packages[@]}"; do
    expect_version "$name" "$(jq -r .version "node_modules/$name/package.json")"
  done
  npx --no-install alpha2-node install
  release="$(node --input-type=module --eval '
    import { getCapabilities } from "@alpha2-sh/node";
    console.log((await getCapabilities()).capabilities.release);')"
  expect_version "the host of @alpha2-sh/node" "$release"
}

from_pypi() {
  local release
  python3 -m venv venv
  until_listed venv/bin/pip install --no-cache-dir --disable-pip-version-check "alpha2==$VERSION"
  release="$(venv/bin/python -m alpha2 capabilities | jq -r .capabilities.release)"
  expect_version "the host of the Python package" "$release"
}

from_crates_io() {
  local found
  export CARGO_HOME="$work/cargo-home"
  mkdir src
  touch src/lib.rs
  cat > Cargo.toml <<MANIFEST
[package]
name = "registry-check"
edition = "2024"

[workspace]

[dependencies]
alpha2 = "=$VERSION"
MANIFEST
  until_listed cargo fetch
  found="$(cargo metadata --locked --offline --format-version 1 |
    jq -r '.packages[] | select(.name == "alpha2") | .version')"
  expect_version "the alpha2 crate" "$found"
}

failed=0
for registry in npm pypi crates_io; do
  mkdir "$work/$registry"
  echo "::group::$registry"
  (cd "$work/$registry" && "from_$registry") &
  status=0
  wait $! || status=$?
  echo "::endgroup::"
  if ((status == 0)); then echo "PASS $registry"; else echo "FAIL $registry"; failed=1; fi
done
exit "$failed"
