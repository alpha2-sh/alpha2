#!/usr/bin/env python3
# usage: pin-wheel.py <alpha2-*.whl> <target> <alpha2-VERSION-TARGET-bundled.tar.gz|.zip> <out-dir>

from __future__ import annotations

import base64
import csv
import hashlib
import io
import json
import os
import re
import shutil
import sys
import tempfile
import zipfile
from pathlib import Path

ARCHIVE_NAME = re.compile(
    r"^alpha2-(?P<version>\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)-(?P<target>[a-z]+-[a-z0-9]+)"
    r"-bundled\.(?:tar\.gz|zip)$"
)
WHEEL_NAME = re.compile(r"^alpha2-(?P<version>[^-]+)-[^-]+-[^-]+-[^-]+\.whl$")
PINS_ENTRY = "alpha2/_host_archives.json"
TEMPLATE_ENTRY = "alpha2/__init__.py"


def python_version(version: str) -> str:
    match = re.fullmatch(r"(\d+\.\d+\.\d+)(?:-(alpha|beta|rc)\.(\d+))?", version)
    if match is None:
        raise SystemExit(f"version {version} has no Python spelling")
    release, kind, number = match.groups()
    return (
        release if kind is None else f"{release}{dict(alpha='a', beta='b', rc='rc')[kind]}{number}"
    )


def record_hash(data: bytes) -> str:
    digest = hashlib.sha256(data).digest()
    return "sha256=" + base64.urlsafe_b64encode(digest).rstrip(b"=").decode()


def read_record(data: bytes) -> list[list[str]]:
    return [row for row in csv.reader(io.StringIO(data.decode("utf-8"))) if row]


def write_record(rows: list[list[str]], newline: str) -> bytes:
    text = io.StringIO()
    writer = csv.writer(text, lineterminator=newline)
    writer.writerows(rows)
    return text.getvalue().encode("utf-8")


def pin(wheel: Path, target: str, archive: Path, out_dir: Path) -> Path:
    archive_match = ARCHIVE_NAME.match(archive.name)
    if archive_match is None or archive_match["target"] != target:
        raise SystemExit(f"{archive.name} is not a bundled {target} archive")
    version = archive_match["version"]
    wheel_match = WHEEL_NAME.match(wheel.name)
    if wheel_match is None:
        raise SystemExit(f"{wheel.name} is not an alpha2 wheel")
    if wheel_match["version"] != python_version(version):
        raise SystemExit(f"{wheel.name} is not version {version} of {archive.name}")
    dist_info = f"alpha2-{wheel_match['version']}.dist-info"
    record_name = f"{dist_info}/RECORD"

    sha256 = hashlib.sha256(archive.read_bytes()).hexdigest()
    pins = (
        json.dumps({"version": version, "archives": {target: sha256}}, separators=(", ", ": "))
        + "\n"
    ).encode()

    with zipfile.ZipFile(wheel) as source:
        infos = source.infolist()
        names = [info.filename for info in infos]
        if record_name not in names:
            raise SystemExit(f"{wheel.name} has no {record_name}")
        if TEMPLATE_ENTRY not in names:
            raise SystemExit(f"{wheel.name} has no {TEMPLATE_ENTRY}")
        contents = {info.filename: source.read(info) for info in infos}

    record_bytes = contents[record_name]
    newline = "\r\n" if b"\r\n" in record_bytes else "\n"
    rows = read_record(record_bytes)
    listed = {row[0] for row in rows}
    for name in contents:
        if name.endswith("/") or name == record_name:
            continue
        if name not in listed:
            raise SystemExit(f"{wheel.name}: {name} is not in {record_name}")
    for row in rows:
        path = row[0]
        if path == record_name:
            continue
        if path not in contents:
            raise SystemExit(f"{wheel.name}: {record_name} lists missing {path}")
        data = contents[path]
        if row[1:3] != [record_hash(data), str(len(data))]:
            raise SystemExit(f"{wheel.name}: {path} does not match its {record_name} row")

    template = next(info for info in infos if info.filename == TEMPLATE_ENTRY)
    pins_info = zipfile.ZipInfo(PINS_ENTRY, template.date_time)
    pins_info.compress_type = template.compress_type
    pins_info.create_system = template.create_system
    pins_info.external_attr = template.external_attr

    kept = [info for info in infos if info.filename not in (PINS_ENTRY, record_name)]
    position = next(
        (
            index
            for index, info in enumerate(kept)
            if info.filename.startswith(f"{dist_info}/") or info.filename > PINS_ENTRY
        ),
        len(kept),
    )
    entries = [(info, contents[info.filename]) for info in kept]
    entries.insert(position, (pins_info, pins))
    rows = [
        [info.filename, record_hash(data), str(len(data))]
        for info, data in entries
        if not info.filename.endswith("/")
    ]
    record = write_record([*rows, [record_name, "", ""]], newline)
    record_info = next(info for info in infos if info.filename == record_name)
    entries.append((record_info, record))

    out_dir.mkdir(parents=True, exist_ok=True)
    pinned = out_dir / wheel.name
    if pinned.resolve() == wheel.resolve():
        raise SystemExit(f"{pinned} would overwrite its input")
    descriptor, staging = tempfile.mkstemp(dir=out_dir, suffix=".whl.tmp")
    try:
        with os.fdopen(descriptor, "wb") as file, zipfile.ZipFile(file, "w") as bundle:
            for info, data in entries:
                bundle.writestr(info, data)
        shutil.copymode(wheel, staging)
        os.replace(staging, pinned)
    except BaseException:
        Path(staging).unlink(missing_ok=True)
        raise
    print(f"{archive.name} {sha256}")
    return pinned


def main(argv: list[str]) -> int:
    if len(argv) != 4:
        print(
            "usage: pin-wheel.py <alpha2-*.whl> <target>"
            " <alpha2-VERSION-TARGET-bundled.tar.gz|.zip> <out-dir>",
            file=sys.stderr,
        )
        return 2
    wheel, target, archive, out_dir = argv
    print(pin(Path(wheel), target, Path(archive), Path(out_dir)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
