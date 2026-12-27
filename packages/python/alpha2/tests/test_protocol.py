"""The protocol, failure classes and engine policy, with no host."""

from __future__ import annotations

import ast
import io
import json
import struct
from pathlib import Path

import pytest
from conftest import corpus

import alpha2
from alpha2 import _native, _wire
from alpha2.errors import Alpha2HostError, failure_class_of_code
from alpha2.protocol import (
    create_cancel,
    create_request,
    create_status,
    loader_refused,
    parse_host_message,
)


def test_the_shared_protocol_corpus_parses_as_the_host_and_node_read_it() -> None:
    for fixture in corpus("host-protocol-corpus.json"):
        request = fixture["request"]
        if fixture["requestValid"]:
            payload = {
                key: value
                for key, value in request.items()
                if key not in ("protocolVersion", "operation", "requestId")
            }
            assert create_request(request["operation"], request["requestId"], payload) == request, (
                fixture["name"]
            )
        for message in fixture["messages"]:
            assert parse_host_message(json.dumps(message)) == message, fixture["name"]
            # As the host frames it: UTF-8 JSON, nothing escaped.
            header = json.dumps(message, ensure_ascii=False, separators=(",", ":")).encode()
            stream = io.BytesIO(_wire.MAGIC + _wire.frame(header))
            assert list(_wire.read(stream)) == [("message", message)], fixture["name"]


def test_a_header_at_the_hosts_response_limit_is_awaited_and_one_byte_more_is_refused() -> None:
    assert _wire.MAX_HEADER_BYTES == 256 * 1024 * 1024
    for size in (_wire.MAX_HEADER_BYTES, _wire.MAX_HEADER_BYTES + 1):
        stream = io.BytesIO(_wire.MAGIC + struct.pack("<II", size, 0))
        read = list(_wire.read(stream))
        assert read == (
            [("invalid", f"alpha2-host wrote a {size}-byte header")]
            if size > _wire.MAX_HEADER_BYTES
            else []
        )


@pytest.mark.parametrize(
    "message",
    [
        "[]",
        '{"protocolVersion": 1, "requestId": "r", "ok": true, "result": {}, "hostState": "ready"}',
        '{"protocolVersion": true, "requestId": "r", "ok": true, "result": {}}',
        '{"protocolVersion": 2, "type": "progress", "requestId": "r", "phase": "done", '
        '"completed": 1, "total": 1}',
        '{"protocolVersion": 2, "type": "progress", "requestId": "r", "completed": 2, "total": 1}',
        '{"protocolVersion": 2, "type": "progress", "requestId": "r", "completed": -1, "total": 1}',
        '{"protocolVersion": 2, "type": "fatal", "error": {"code": "", "message": "m"}}',
        '{"protocolVersion": 2, "requestId": "r", "ok": false, "error": {"code": "X"}, '
        '"hostState": "ready"}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "hostState": "ready"}',
        '{"protocolVersion": 2, "requestId": 3, "ok": true, "result": {}, "hostState": "ready"}',
    ],
)
def test_a_malformed_host_message_is_refused(message: str) -> None:
    with pytest.raises(ValueError):
        parse_host_message(message)


def test_the_loaders_refusal_is_told_apart_from_a_host_that_started_and_died() -> None:
    refused = [
        # glibc: a missing library, one of another version, and a missing symbol.
        (
            127,
            "alpha2-host: error while loading shared libraries: libswscale.so.9: cannot open "
            "shared object file: No such file or directory\n",
        ),
        (
            127,
            "./alpha2-host: /usr/lib/x86_64-linux-gnu/libavcodec.so.62: version `LIBAVCODEC_62' "
            "not found (required by ./alpha2-host)\n",
        ),
        (
            127,
            "./alpha2-host: symbol lookup error: ./alpha2-host: undefined symbol: "
            "av_frame_side_data_get_c\n",
        ),
        # musl.
        (
            127,
            "Error loading shared library libavcodec.so.62: No such file or directory "
            "(needed by /usr/bin/alpha2-host)\n",
        ),
        # macOS dyld aborts the process.
        (None, "dyld[4242]: Library not loaded: @rpath/libavcodec.62.dylib\n  Referenced from\n"),
        (None, "dyld[4242]: Symbol not found: _av_frame_side_data_get_c\n"),
        # Windows writes nothing; Python may report the status signed or unsigned.
        (0xC0000135, ""),
        (0xC0000139, ""),
        (0xC0000135 - 2**32, ""),
    ]
    for code, stderr in refused:
        assert loader_refused(code, stderr), stderr or code
    started = [
        (None, "last words\n"),
        (1, "alpha2-host: stream did not contain valid UTF-8\n"),
        (127, ""),
        (134, "thread 'main' panicked at 'error while loading the project'\n"),
        (0xC0000005, ""),
    ]
    for code, stderr in started:
        assert not loader_refused(code, stderr), stderr or code


def test_every_code_is_classified_as_the_shared_table_says() -> None:
    table = corpus("failure-classes.json")
    for section in ("protocol", "node"):
        for code, expected in table[section].items():
            assert failure_class_of_code(code) == (expected["code"], expected["resource"]), code
    assert failure_class_of_code("NOT_A_CODE") == ("UNKNOWN", "unknown")
    assert failure_class_of_code(None) == ("UNKNOWN", "unknown")


def test_encoder_busy_class() -> None:
    table = corpus("failure-classes.json")
    assert table["protocol"]["ENCODER_BUSY"] == {"code": "RESOURCE_BUSY", "resource": "gpu"}
    assert failure_class_of_code("ENCODER_BUSY") == ("RESOURCE_BUSY", "gpu")
    failure = {"code": "RESOURCE_BUSY", "phase": "prepare", "retryAfterMs": 2000}
    error = Alpha2HostError(
        "ENCODER_BUSY", "every hardware h264 encoder here is busy", failure=failure
    )
    assert error.retry_after_ms == 2000
    assert Alpha2HostError("ENCODER_BUSY", "busy").retry_after_ms is None


def test_every_code_the_client_makes_is_in_the_shared_table() -> None:
    table = corpus("failure-classes.json")
    known = set(table["protocol"]) | set(table["node"])
    source = Path(alpha2.client.__file__).read_text(encoding="utf-8")
    made = set()
    for node in ast.walk(ast.parse(source)):
        if (
            isinstance(node, ast.Call)
            and isinstance(node.func, ast.Name)
            and node.func.id == "Alpha2HostError"
            and node.args
            and isinstance(node.args[0], ast.Constant)
        ):
            made.add(node.args[0].value)
    made |= {"INVALID_INPUT", "ABORTED", "CONFORM_FAILED", "GPU_INIT_FAILED"}
    assert len(made) >= 8, made
    assert made <= known, made - known


def test_export_formats_resolve_as_the_engine_resolves_them() -> None:
    cases = corpus("export-container-corpus.json")["resolve"]
    for case in cases:
        arguments = (
            case["container"],
            case["extension"],
            case["video"],
            case["audio"],
            case.get("includeVideo", True),
            case.get("includeAudio", True),
        )
        if "ok" in case:
            assert list(_native.resolve_export_format(*arguments)) == case["ok"], case
        else:
            with pytest.raises(ValueError):
                _native.resolve_export_format(*arguments)


def test_the_native_module_is_the_packages_version_and_the_engines_constants() -> None:
    assert alpha2.__version__ == _native.__version__
    assert _native.SCHEMA_VERSION == 1
    assert _native.TICKS_PER_SECOND == 120_000
    limits = json.loads(
        (Path(__file__).resolve().parents[4] / "schema" / "project-limits.v1.json").read_text()
    )
    assert limits["MAX_PROJECT_JSON_BYTES"] == _native.MAX_PROJECT_JSON_BYTES


def test_state_messages_responses_and_status_have_the_protocols_shapes() -> None:
    draining = {
        "protocolVersion": 2,
        "type": "state",
        "state": "draining",
        "reason": "memory",
        "details": {"activity": "idle", "requestsServed": 3},
    }
    assert parse_host_message(json.dumps(draining)) == draining
    status = {
        "protocolVersion": 2,
        "requestId": "s",
        "ok": True,
        "result": {"state": "ready", "reason": "started", "details": {}},
        "hostState": "ready",
    }
    assert parse_host_message(json.dumps(status)) == status
    assert create_status("s") == {"protocolVersion": 2, "operation": "status", "requestId": "s"}
    assert create_cancel("r") == {
        "protocolVersion": 2,
        "operation": "cancel",
        "requestId": "r:cancel",
        "target": "r",
    }


@pytest.mark.parametrize(
    "message",
    [
        '{"protocolVersion": 2, "type": "ready"}',
        '{"protocolVersion": 2, "type": "state", "state": "stopped", "reason": "x", "details": {}}',
        '{"protocolVersion": 2, "type": "state", "state": "ready", "details": {}}',
        '{"protocolVersion": 2, "type": "state", "state": "ready", "reason": "started"}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "result": {}}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "result": {}, "hostState": "idle"}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "result": {}, "hostState": "ready", '
        '"attachments": {"type": "image/png", "bytes": 3}}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "result": {}, "hostState": "ready", '
        '"attachments": [{"type": "image/png", "bytes": -3}]}',
        '{"protocolVersion": 2, "requestId": "r", "ok": true, "result": {}, "hostState": "ready", '
        '"attachments": [{"bytes": 3}]}',
    ],
)
def test_a_message_of_another_shape_than_the_host_state_protocol_is_refused(message: str) -> None:
    with pytest.raises(ValueError):
        parse_host_message(message)


def test_a_projects_text_goes_into_a_message_without_a_project_of_its_own() -> None:
    message = create_request("still", "r-1", {"stills": []})
    project = {"name": "\u00e9\u4e2d\U0001f600", "sources": []}
    header = _wire.encode(message, json.dumps(project, ensure_ascii=False))
    assert json.loads(header) == json.loads(_wire.encode({**message, "project": project}))
    for refused in ({**message, "project": project}, {}):
        with pytest.raises(ValueError, match="project"):
            _wire.encode(refused, "{}")
