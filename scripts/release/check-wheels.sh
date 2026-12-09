#!/usr/bin/env bash
# usage: check-wheels.sh <wheel-dir> <check-venv>
set -euo pipefail

wheels=${1:?usage: check-wheels.sh <wheel-dir> <check-venv>}
venv=${2:?usage: check-wheels.sh <wheel-dir> <check-venv>}

uv venv --python 3.11 "$venv"
uv pip install --python "$venv" \
  "truststore>=0.10; sys_platform == 'darwin' or sys_platform == 'win32'" \
  "certifi>=2024.2.2; sys_platform == 'linux'"
uv pip install --python "$venv" --no-index --find-links "$wheels" alpha2
python="$venv/bin/python"
[ -d "$venv/Scripts" ] && python="$venv/Scripts/python"
host=$("$python" -c '
import pathlib, alpha2, alpha2_host
found = alpha2.resolve_host_binary()
assert found == pathlib.Path(alpha2_host.host_path()), found
print(found)')
{ "$host" 2>&1 || true; } | grep "usage: alpha2-host"
"$python" - "$wheels"/alpha2-*.whl <<'PY'
import sys, zipfile
for wheel in sys.argv[1:]:
    names = zipfile.ZipFile(wheel).namelist()
    for notice in ("LICENSE.md", "THIRD_PARTY_NOTICES.md", "rust-crate-licenses.md"):
        assert any(n.endswith(f".dist-info/licenses/{notice}") for n in names), (wheel, notice)
PY
