"""Unit tests for ``HostClient.process_plugin`` and ``phase == 'process'`` protocol parsing."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

import pytest
from conftest import FakeHost, lines_in, project_document

from alpha2 import Alpha2HostError, HostClient, ProcessProgress
from alpha2.protocol import parse_host_message


def _process_host(log: Path, result: dict[str, Any], progress_frames: list[dict[str, Any]]) -> str:
    return (
        f"import json, pathlib\n"
        f"log = pathlib.Path({str(log)!r})\n"
        f"result = {result!r}\n"
        f"frames = {progress_frames!r}\n"
        f"def handle(request):\n"
        f"    with log.open('a', encoding='utf-8') as out:\n"
        f"        out.write(json.dumps({{'request': request}}) + '\\n')\n"
        f"    for frame in frames:\n"
        f"        send(request, type='progress', **frame)\n"
        f"    send(request, ok=True, result=result)\n"
        f"serve(handle)\n"
    )


def test_parse_host_message_accepts_and_validates_process_progress() -> None:
    staged = {
        "protocolVersion": 2,
        "type": "progress",
        "requestId": "r-1",
        "phase": "process",
        "stage": "pass",
        "pass": 0,
        "completed": 4,
        "total": None,
        "covered": 4000,
        "span": 120_000,
    }
    assert parse_host_message(json.dumps(staged)) == staged

    simple = {
        "protocolVersion": 2,
        "type": "progress",
        "requestId": "r-1",
        "phase": "process",
        "completed": 2,
        "total": 10,
    }
    assert parse_host_message(json.dumps(simple)) == simple

    with pytest.raises(ValueError):
        parse_host_message(
            json.dumps(
                {
                    "protocolVersion": 2,
                    "type": "progress",
                    "requestId": "r-1",
                    "phase": "process",
                    "stage": "bogus",
                    "completed": 0,
                    "total": 1,
                }
            )
        )

    with pytest.raises(ValueError):
        parse_host_message(
            json.dumps(
                {
                    "protocolVersion": 2,
                    "type": "progress",
                    "requestId": "r-1",
                    "phase": "process",
                    "completed": 5,
                    "total": 4,
                }
            )
        )


def test_process_plugin_sends_wire_payload_routes_progress_and_parses_result(
    tmp_path: Path, fake_host: FakeHost, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.chdir(tmp_path)
    log = tmp_path / "log.jsonl"
    result_fixture: dict[str, Any] = {
        "outputs": {
            "audio": {
                "kind": "audio",
                "path": str(tmp_path / "out" / "denoised.wav"),
                "sha256": "a" * 64,
                "bytes": 192_044,
                "frames": 48_000,
                "sampleRate": 48_000,
                "channels": 2,
            },
            "matte": {
                "kind": "video_matte",
                "path": str(tmp_path / "out" / "matte.mp4"),
                "sha256": "b" * 64,
                "bytes": 8192,
                "frames": 30,
                "width": 256,
                "height": 256,
                "codec": "vp9",
            },
        },
        "madeBy": {
            "processor": "alpha2.denoise",
            "version": 1,
            "params": {"quality": "fast"},
            "input": {
                "from": "source",
                "source_id": "clip-a",
                "range": {"start": 0, "end": 120_000},
            },
            "input_fingerprint": {"byte_length": 4, "duration_ticks": 120_000},
            "plugin": {
                "version": "1.0.0",
                "manifest_sha256": "c" * 64,
                "artifact_sha256": "d" * 64,
            },
        },
    }
    progress_frames = [
        {
            "phase": "process",
            "stage": "begin",
            "pass": 0,
            "completed": 0,
            "total": 2,
            "covered": 0,
            "span": 120_000,
        },
        {
            "phase": "process",
            "stage": "pass",
            "pass": 0,
            "completed": 1,
            "total": 2,
            "covered": 60_000,
            "span": 120_000,
        },
        {
            "phase": "process",
            "completed": 2,
            "total": 2,
        },
    ]
    client = HostClient(
        host_path=fake_host(
            tmp_path / "host",
            _process_host(log, result_fixture, progress_frames),
        )
    )
    events: list[ProcessProgress] = []
    try:
        result = client.process_plugin(
            project_document(),
            {
                "manifest": "plugins/denoise/manifest.json",
                "sha256": "c" * 64,
                "allow_native": True,
                "force_wasm": False,
                "supplied": {"weights": Path("models/w.bin")},
            },
            {
                "from": "source",
                "source_id": "clip-a",
                "range": {"start": 0, "end": 120_000},
            },
            {
                "audio": Path("out/denoised.wav"),
                "matte": "out/matte.mp4",
            },
            params={"quality": "fast"},
            assets={"clip-a": "media/clip.mp4"},
            overwrite=True,
            on_progress=events.append,
        )
        assert result == result_fixture
        assert events == [
            ProcessProgress(
                completed=0,
                total=2,
                stage="begin",
                pass_index=0,
                covered=0,
                span=120_000,
            ),
            ProcessProgress(
                completed=1,
                total=2,
                stage="pass",
                pass_index=0,
                covered=60_000,
                span=120_000,
            ),
            ProcessProgress(completed=2, total=2),
        ]
        sent = json.loads(lines_in(log)[0])["request"]
        assert sent["operation"] == "processPlugin"
        assert sent["plugin"] == {
            "manifest": os.path.abspath("plugins/denoise/manifest.json"),
            "sha256": "c" * 64,
            "allow_native": True,
            "force_wasm": False,
            "supplied": {"weights": os.path.abspath("models/w.bin")},
        }
        assert sent["outputs"] == {
            "audio": os.path.abspath("out/denoised.wav"),
            "matte": os.path.abspath("out/matte.mp4"),
        }
        assert sent["overwrite"] is True
        assert sent["params"] == {"quality": "fast"}
        assert sent["input"] == {
            "from": "source",
            "source_id": "clip-a",
            "range": {"start": 0, "end": 120_000},
        }
    finally:
        client.close()


def test_process_plugin_validates_inputs_before_starting_host(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log.jsonl"
    client = HostClient(
        host_path=fake_host(
            tmp_path / "host",
            _process_host(log, {"outputs": {}, "madeBy": {}}, []),
        )
    )
    try:
        with pytest.raises(Alpha2HostError) as empty_out:
            client.process_plugin(
                project_document(),
                {"manifest": "https://plugins.test/m.json", "sha256": "e" * 64},
                {"from": "source", "source_id": "clip-a", "range": {"start": 0, "end": 1}},
                {},
            )
        assert empty_out.value.code == "INVALID_INPUT"

        with pytest.raises(Alpha2HostError) as bad_plugin:
            client.process_plugin(
                project_document(),
                {"manifest": "", "sha256": "e" * 64},
                {"from": "source", "source_id": "clip-a", "range": {"start": 0, "end": 1}},
                {"audio": tmp_path / "out.wav"},
            )
        assert bad_plugin.value.code == "INVALID_INPUT"

        with pytest.raises(Alpha2HostError) as bad_overwrite:
            client.process_plugin(
                project_document(),
                {"manifest": "https://plugins.test/m.json", "sha256": "e" * 64},
                {"from": "source", "source_id": "clip-a", "range": {"start": 0, "end": 1}},
                {"audio": tmp_path / "out.wav"},
                overwrite="yes",  # type: ignore[arg-type]
            )
        assert bad_overwrite.value.code == "INVALID_INPUT"
        assert not log.exists()
    finally:
        client.close()


@pytest.mark.parametrize(
    "fields",
    [
        *({name: value} for name in ("allow_native", "force_wasm") for value in ("false", 1, None)),
        {"allowNative": True},
    ],
    ids=str,
)
def test_a_plugin_flag_that_is_not_a_boolean_or_not_known_is_refused_before_a_host_starts(
    fields: dict[str, Any], tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log.jsonl"
    source = _process_host(log, {"outputs": {}, "madeBy": {}}, [])
    plugin: Any = {"manifest": "https://plugins.test/m.json", "sha256": "e" * 64, **fields}
    with HostClient(host_path=fake_host(tmp_path / "host", source)) as client:
        with pytest.raises(Alpha2HostError) as caught:
            client.process_plugin(
                project_document(),
                plugin,
                {"from": "source", "source_id": "clip-a", "range": {"start": 0, "end": 1}},
                {"audio": tmp_path / "out.wav"},
            )
    assert caught.value.code == "INVALID_INPUT"
    assert next(iter(fields)) in caught.value.message
    assert not log.exists()


def test_native_code_is_allowed_only_by_true(tmp_path: Path, fake_host: FakeHost) -> None:
    log = tmp_path / "log.jsonl"
    source = _process_host(log, {"outputs": {}, "madeBy": {}}, [])
    plugin: Any = {"manifest": "https://plugins.test/m.json", "sha256": "e" * 64}
    with HostClient(host_path=fake_host(tmp_path / "host", source)) as client:
        for allowed in ({}, {"allow_native": True}):
            client.process_plugin(
                project_document(),
                {**plugin, **allowed},
                {"from": "source", "source_id": "clip-a", "range": {"start": 0, "end": 1}},
                {"audio": tmp_path / "out.wav"},
            )
    sent = [json.loads(line)["request"]["plugin"]["allow_native"] for line in lines_in(log)]
    assert sent == [False, True]
