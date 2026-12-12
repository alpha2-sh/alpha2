#!/usr/bin/env bash
# Builds the alpha2-host and alpha2 wheels from a bundled archive and checks the client finds the
# host in a fresh virtual environment.
#   build-wheels.sh <alpha2-VERSION-TARGET-bundled.tar.gz|.zip> <out-dir> <check-venv>
set -euo pipefail

archive=${1:?usage: build-wheels.sh <archive> <out-dir> <check-venv>}
out=${2:?usage: build-wheels.sh <archive> <out-dir> <check-venv>}
venv=${3:?usage: build-wheels.sh <archive> <out-dir> <check-venv>}
workspace=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)

uv run --no-project --python 3.12 "$workspace/packages/python/host/build_wheel.py" "$archive" "$out"

# The alpha2 wheel's license files (pyproject.toml lists them); maturin skips a missing one.
package="$workspace/packages/python/alpha2"
trap 'rm -f "$package/rust-crate-licenses.md" "$package/THIRD_PARTY_NOTICES.md"' EXIT
rust_target=${CARGO_BUILD_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}
node "$workspace/scripts/crate-licenses.mjs" --target "$rust_target" \
  --out "$package/rust-crate-licenses.md" alpha2-python
cp "$workspace/THIRD_PARTY_NOTICES.md" "$package/THIRD_PARTY_NOTICES.md"

# Run from the package directory; a bare --manifest-path would skip pyproject.toml.
maturin_args=(build --release --out "$out")
(cd "$package" && uvx maturin@1.15.0 "${maturin_args[@]}")
ls -l "$out"

"$workspace/scripts/release/check-wheels.sh" "$out" "$venv"
