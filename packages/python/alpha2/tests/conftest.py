"""Fixtures shared by the tests: the repository's corpora and fake hosts."""

from __future__ import annotations

import hashlib
import json
import os
import signal
import sys
import textwrap
import threading
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path
from typing import Any, NoReturn, Protocol

import pytest

from alpha2 import _native

ROOT = Path(__file__).resolve().parents[4]

CAPABILITIES: dict[str, Any] = json.loads(
    (ROOT / "tests" / "capabilities.json").read_text(encoding="utf-8")
)
"""Shared with the Rust and JS tests."""

_SKIP_LOG_LOCK = threading.Lock()


@pytest.fixture(scope="session", autouse=True)
def child_programs_can_be_interrupted() -> None:
    """POSIX shells start background jobs, and what those start, with SIGINT ignored."""
    if signal.getsignal(signal.SIGINT) is signal.SIG_IGN:
        signal.signal(signal.SIGINT, signal.default_int_handler)


def required_capabilities(environ: dict[str, str] | None = None) -> set[str]:
    value = (os.environ if environ is None else environ).get("ALPHA2_REQUIRE", "")
    names = {name.strip() for name in value.split(",") if name.strip()}
    unknown = sorted(names - CAPABILITIES.keys())
    if unknown:
        pytest.fail(
            f"ALPHA2_REQUIRE names unknown capabilities {unknown}; known: {', '.join(CAPABILITIES)}"
        )
    return names


def required(capability: str) -> bool:
    if capability not in CAPABILITIES:
        pytest.fail(f"unknown capability {capability!r}")
    return capability in required_capabilities()


def require_or_skip(capability: str, reason: str, *, module: bool = False) -> NoReturn:
    """Fails when ``ALPHA2_REQUIRE`` names ``capability``, else skips and logs to
    ``ALPHA2_SKIP_LOG``."""
    if required(capability):
        pytest.fail(f"{capability} is required (ALPHA2_REQUIRE): {reason}")
    path = os.environ.get("ALPHA2_SKIP_LOG")
    if path:
        if not os.path.isabs(path):
            pytest.fail(f"ALPHA2_SKIP_LOG must be absolute ({path})")
        current = os.environ.get("PYTEST_CURRENT_TEST", "")
        test = "*" if module or not current else current.rsplit(" ", 1)[0]
        frame = sys._getframe(1)
        suite = Path(frame.f_code.co_filename).resolve().relative_to(ROOT).as_posix()
        record = {
            "lang": "python",
            "suite": suite,
            "test": test,
            "capability": capability,
            "reason": reason,
            "pid": os.getpid(),
        }
        line = (json.dumps(record) + "\n").encode("utf-8")
        # One append-mode write per line so concurrent processes never interleave.
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with _SKIP_LOG_LOCK, open(path, "ab", buffering=0) as log:
            log.write(line)
    sys.stderr.write(f"skipped [{capability}]: {reason}\n")
    pytest.skip(reason, allow_module_level=module)


def corpus(name: str) -> Any:
    return json.loads((ROOT / "tests" / "cases" / name).read_text(encoding="utf-8"))


@dataclass(frozen=True)
class Prepacked:
    """A plugin pack ``scripts/pack-plugins.sh`` made in the directory ``ALPHA2_PLUGINS_DIR``
    names, as ``<group>/<name>/manifest.json``."""

    dir: Path
    manifest: Path
    sha256: str
    artifacts: list[dict[str, Any]]

    def artifact(self, kind: str, target: str | None = None) -> Path | None:
        """The existing file of the artifact of ``kind`` (``wasm`` or ``cdylib``), for ``target``
        when given."""
        for entry in self.artifacts:
            if entry.get("type") == kind and target in (None, entry.get("target")):
                file = self.dir / entry["url"]
                return file if file.is_file() else None
        return None


def prepacked_plugin(path: str) -> Prepacked | None:
    """The pack of the plugin crate ``path`` (``plugins/<group>/<name>`` or ``<group>/<name>``)
    in ``ALPHA2_PLUGINS_DIR``, when it holds one with a native artifact, as a pack made without
    ``--no-native`` does."""
    root = os.environ.get("ALPHA2_PLUGINS_DIR")
    if not root:
        return None
    directory = Path(root) / path.removeprefix("plugins/")
    try:
        data = (directory / "manifest.json").read_bytes()
        artifacts = json.loads(data).get("artifacts", [])
    except (OSError, ValueError):
        return None
    pack = Prepacked(
        directory, directory / "manifest.json", hashlib.sha256(data).hexdigest(), artifacts
    )
    return pack if pack.artifact("cdylib") is not None else None


HOST_PRELUDE = (
    f"HOST_VERSION = {_native.__version__!r}\n"
    + """\
import contextlib, json, os, signal, struct, sys, time
# As the real host reads and writes: UTF-8 and bare newlines, whatever the platform's defaults are.
sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8", newline="\\n")
sys.stderr.reconfigure(encoding="utf-8", newline="\\n")
@contextlib.contextmanager
def alone_in(file):
    # Windows appends in two steps, so two hosts writing at once lose a line.
    if os.name != "nt":
        yield
        return
    import msvcrt
    def lock(mode):
        file.seek(1 << 30)
        msvcrt.locking(file.fileno(), mode, 1)
    while True:
        try:
            lock(msvcrt.LK_NBLCK)
            break
        except OSError:
            time.sleep(0.001)
    yield
    file.flush()
    lock(msvcrt.LK_UNLCK)
def record(path, text):
    with open(path, "a", encoding="utf-8") as file, alone_in(file):
        file.write(text + "\\n")
# The protocol's framing: every fake host starts, reads and writes through these three.
def begin():
    sys.stdout.flush()
    sys.stdout.buffer.write(b"\\x89A2HOST\\n")
    sys.stdout.buffer.flush()
def write_message(message, attachments=()):
    if attachments:
        message = {**message, "attachments": [{"type": kind, "bytes": len(data)} for kind, data in attachments]}
    header = json.dumps({"protocolVersion": 2, **message}).encode()
    data = b"".join(data for _, data in attachments)
    sys.stdout.buffer.write(struct.pack("<II", len(header), len(data)) + header + data)
    sys.stdout.buffer.flush()
def read_message():
    lengths = sys.stdin.buffer.read(8)
    if len(lengths) < 8:
        return None
    header_bytes, attachment_bytes = struct.unpack("<II", lengths)
    header = sys.stdin.buffer.read(header_bytes).decode()
    sys.stdin.buffer.read(attachment_bytes)
    return json.loads(header), header
def state(state="ready", reason="started", **details):
    details = {"hostVersion": HOST_VERSION, **details}
    write_message({"type": "state", "state": state, "reason": reason, "details": details})
def send(request, **message):
    if "ok" in message:
        message = {"hostState": "ready", **message}
    write_message({"requestId": request["requestId"], **message})
def read_request():
    received = read_message()
    if received is None:
        sys.exit(0)
    return received
def serve(answer):
    while (received := read_message()) is not None:
        if received[0]["operation"] != "cancel":
            answer(received[0])
"""
)


class FakeHost(Protocol):
    def __call__(self, directory: Path, source: str, *, ready: bool = True) -> str: ...


@pytest.fixture
def fake_host(monkeypatch: pytest.MonkeyPatch) -> FakeHost:
    """Writes a fake ``alpha2-host``. ``<python> serve`` runs the file ``serve`` in the working
    directory, which starts the same way on every platform, unlike a shebang script. The host writes
    the protocol magic and says it is ready before ``source`` runs unless ``ready`` is false."""

    def make(directory: Path, source: str, *, ready: bool = True) -> str:
        directory.mkdir(parents=True, exist_ok=True)
        prelude = HOST_PRELUDE + ("begin()\nstate()\n" if ready else "")
        (directory / "serve").write_text(prelude + textwrap.dedent(source), encoding="utf-8")
        monkeypatch.chdir(directory)
        return sys.executable

    return make


@pytest.fixture(autouse=True)
def close_host_clients(monkeypatch: pytest.MonkeyPatch) -> Iterator[None]:
    """Ends the hosts of every client a test made, so idle fake hosts do not outlive it."""
    from alpha2 import client as client_module

    made: list[client_module.HostClient] = []
    initialize = client_module.HostClient.__init__

    def recorded(self: client_module.HostClient, *args: Any, **kwargs: Any) -> None:
        initialize(self, *args, **kwargs)
        made.append(self)

    monkeypatch.setattr(client_module.HostClient, "__init__", recorded)
    yield
    with client_module._shared_lock:
        client_module._shared_clients.clear()
    for client in made:
        client.close()


def project_document() -> dict[str, Any]:
    return {
        "schema_version": 1,
        "id": "project",
        "name": "Project",
        "settings": {
            "width": 16,
            "height": 16,
            "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000,
        },
        "sources": [],
        "timeline": {"tracks": []},
    }


def export_args(output: str | os.PathLike[str], /, **overrides: Any) -> dict[str, Any]:
    return {
        "project": project_document(),
        "output": output,
        "assets": {},
        "start_ticks": 0,
        "end_ticks": 1,
        "frame_rate": {"num": 30, "den": 1},
        **overrides,
    }


def lines_in(path: Path) -> list[str]:
    try:
        return [line for line in path.read_text(encoding="utf-8").splitlines() if line]
    except FileNotFoundError:
        return []


def expand_repeats(value: Any) -> Any:
    """Expands the validation corpus's ``$repeat`` shorthand as alpha2-model's corpus test does."""

    def is_repeat(node: Any) -> bool:
        return isinstance(node, dict) and "$repeat" in node

    def instantiate(template: Any, index: int) -> Any:
        if isinstance(template, str):
            return template.replace("{i}", str(index))
        if isinstance(template, list):
            return [instantiate(element, index) for element in template]
        if isinstance(template, dict):
            if is_repeat(template):
                return template
            counter = template.get("$index")
            if counter is not None and len(template) == 1:
                return counter["start"] + counter["step"] * index
            return {key: instantiate(field, index) for key, field in template.items()}
        return template

    if isinstance(value, list):
        expanded: list[Any] = []
        for element in value:
            if is_repeat(element):
                expanded.extend(
                    expand_repeats(instantiate(element["item"], index))
                    for index in range(element["$repeat"])
                )
            else:
                expanded.append(expand_repeats(element))
        return expanded
    if isinstance(value, dict):
        return {key: expand_repeats(field) for key, field in value.items()}
    return value


def read_rgba_png(path: Path) -> tuple[int, int, bytes]:
    import struct
    import zlib

    data = path.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    position, width, height, compressed = 8, 0, 0, b""
    while position < len(data):
        (length,) = struct.unpack(">I", data[position : position + 4])
        kind = data[position + 4 : position + 8]
        body = data[position + 8 : position + 8 + length]
        if kind == b"IHDR":
            width, height, depth, color = struct.unpack(">IIBB", body[:10])
            assert (depth, color) == (8, 6), "8-bit RGBA"
        elif kind == b"IDAT":
            compressed += body
        position += 12 + length
    raw = zlib.decompress(compressed)
    stride = width * 4
    rows: list[bytearray] = []
    previous = bytearray(stride)
    for row in range(height):
        start = row * (stride + 1)
        kind, line = raw[start], bytearray(raw[start + 1 : start + 1 + stride])
        for i in range(stride):
            left = line[i - 4] if i >= 4 else 0
            up = previous[i]
            corner = previous[i - 4] if i >= 4 else 0
            if kind == 1:
                line[i] = (line[i] + left) & 0xFF
            elif kind == 2:
                line[i] = (line[i] + up) & 0xFF
            elif kind == 3:
                line[i] = (line[i] + (left + up) // 2) & 0xFF
            elif kind == 4:
                estimate = left + up - corner
                near = min(
                    (abs(estimate - left), 0, left),
                    (abs(estimate - up), 1, up),
                    (abs(estimate - corner), 2, corner),
                )[2]
                line[i] = (line[i] + near) & 0xFF
        rows.append(line)
        previous = line
    return width, height, b"".join(rows)
