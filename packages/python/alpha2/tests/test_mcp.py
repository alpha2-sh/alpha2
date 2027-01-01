from __future__ import annotations

import base64
import io
import json
import os
import sys
import threading
import time
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
from conftest import lines_in, project_document

from alpha2 import mcp
from alpha2.mcp import PROTOCOL_VERSIONS, Server, ToolError, load_templates, serve

FakeHost = Callable[[Path, str], str]

CARD = {
    "template": {"id": "acme/card", "version": 1, "kind": "video", "title": "Card"},
    "params": [{"name": "color", "type": "color", "default": "#336699"}],
    "duration": 1,
    "body": {"type": "color", "color": {"$param": "color"}},
}


def exchange(server: Server, *messages: Any, version: str = "2025-06-18") -> list[Any]:
    lines = [
        {
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {"protocolVersion": version, "capabilities": {}},
        },
        *messages,
    ]
    reader = io.BytesIO(b"".join(json.dumps(line).encode() + b"\n" for line in lines))
    writer = io.BytesIO()
    serve(server, reader, writer)
    return [json.loads(line) for line in writer.getvalue().splitlines()][1:]


def call(name: str, arguments: dict[str, Any], request_id: int = 1) -> dict[str, Any]:
    return {
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }


def answer(server: Server, name: str, arguments: dict[str, Any]) -> dict[str, Any]:
    [reply] = exchange(server, call(name, arguments))
    return dict(reply["result"])


def test_the_server_negotiates_a_version_and_answers_only_requests() -> None:
    writer = io.BytesIO()
    messages = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "1999"}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "ping"},
        {"jsonrpc": "2.0", "id": 3, "method": "resources/list"},
        {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "nope"}},
    ]
    reader = io.BytesIO(
        b"".join(json.dumps(line).encode() + b"\n" for line in messages) + b"{not json\n"
    )
    serve(Server(), reader, writer)
    replies = [json.loads(line) for line in writer.getvalue().splitlines()]
    assert [reply["id"] for reply in replies] == [1, 2, 3, 4, None]
    assert replies[0]["result"]["protocolVersion"] == PROTOCOL_VERSIONS[0]
    assert replies[0]["result"]["capabilities"] == {"tools": {"listChanged": False}}
    assert replies[1]["result"] == {}
    assert [reply["error"]["code"] for reply in replies[2:]] == [-32601, -32602, -32700]


def test_the_tools_are_listed_with_their_input_schemas() -> None:
    [listed] = exchange(Server(), {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    tools = {tool["name"]: tool for tool in listed["result"]["tools"]}
    assert set(tools) == {
        "templates",
        "template_data_schema",
        "bind_template",
        "lint_template",
        "compose_reference",
        "project_reference",
        "check",
        "describe_project",
        "render_frame",
        "render_video",
    }
    assert tools["render_video"]["inputSchema"]["required"] == ["output"]
    hints = {
        name: (tool["annotations"]["readOnlyHint"], tool["annotations"]["destructiveHint"])
        for name, tool in tools.items()
    }
    writing = {"render_frame", "render_video"}
    assert {name for name, hint in hints.items() if hint == (False, True)} == writing
    assert all(hint == (True, False) for name, hint in hints.items() if name not in writing)


def test_templates_are_listed_described_bound_and_linted() -> None:
    server = Server(templates=[CARD])
    listed = answer(server, "templates", {})["structuredContent"]["templates"]
    ids = [template["id"] for template in listed]
    assert ids[0] == "acme/card" and "alpha2/circle-reveal" in ids
    assert listed[0]["params"] == [{"name": "color", "type": "color", "required": False}]
    schema = answer(server, "template_data_schema", {"template": "acme/card"})
    assert schema["structuredContent"]["properties"]["color"]["default"] == "#336699"
    bound = answer(server, "bind_template", {"template": "acme/card", "data": {"color": "#ff0000"}})
    assert bound["structuredContent"]["spec"]["body"]["color"] == "#ff0000"
    assert json.loads(bound["content"][0]["text"]) == bound["structuredContent"]
    linted = answer(server, "lint_template", {"template": CARD})
    assert linted["structuredContent"]["diagnostics"] == []
    assert linted["content"][0]["text"].startswith("template: valid")
    literal = {**CARD, "body": {"type": "color", "color": "#ff0000"}}
    linted = answer(server, "lint_template", {"template": literal})["structuredContent"]
    codes = {diagnostic["code"] for diagnostic in linted["diagnostics"]}
    assert codes == {"template.unused_param", "template.literal_color"}, linted


def test_a_refusal_is_a_tool_error_naming_where() -> None:
    refused = answer(
        Server(templates=[CARD]), "bind_template", {"template": "acme/card", "data": {"x": 1}}
    )
    assert refused["isError"] is True
    assert refused["structuredContent"]["path"] == "data.x"
    missing = answer(Server(), "template_data_schema", {"template": "acme/none"})
    assert missing["isError"] is True and "`templates` lists them" in missing["content"][0]["text"]
    neither = answer(Server(), "check", {})
    assert neither["isError"] is True and "either `spec`" in neither["content"][0]["text"]


def test_templates_load_from_directories(tmp_path: Path) -> None:
    (tmp_path / "card.json").write_text(json.dumps(CARD), encoding="utf-8")
    (tmp_path / "notes.json").write_text("{}", encoding="utf-8")
    assert load_templates([str(tmp_path)]) == ([CARD], [])


NODE = {
    "template": {"id": "acme/a-badge", "version": 1, "kind": "node"},
    "params": [],
    "node": {"type": "box", "background": "#ff0000", "width": 20, "height": 20},
}


def test_a_broken_template_file_is_named_and_left_out(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    from alpha2 import __main__ as command

    uses_badge = {
        **CARD,
        "template": {**CARD["template"], "id": "acme/b"},
        "params": [],
        "body": {"type": "acme/a-badge", "with": {}},
    }
    documents = {
        "card": json.dumps(CARD),
        "first-uses-z": json.dumps(uses_badge),
        "half": json.dumps({"template": {"title": "half written"}, "params": []}),
        "not-json": "not json",
        "twin": json.dumps(CARD),
        "z-badge": json.dumps(NODE),
    }
    for name, text in documents.items():
        (tmp_path / f"{name}.json").write_text(text, encoding="utf-8")
    served: list[Server] = []
    monkeypatch.setattr(mcp, "serve", served.append)
    command.main(["mcp", "--templates", str(tmp_path)])
    printed = capsys.readouterr().err
    [server] = served
    assert server.templates == [CARD, uses_badge, NODE]
    listed = answer(server, "templates", {})["structuredContent"]
    assert [template["id"] for template in listed["templates"]][:3] == [
        "acme/card",
        "acme/b",
        "acme/a-badge",
    ]
    skipped = {Path(entry["file"]).stem: entry["problem"] for entry in listed["skipped"]}
    assert list(skipped) == ["half", "not-json", "twin"]
    assert "template" in skipped["half"] and "id" in skipped["half"]
    assert "is not JSON" in skipped["not-json"]
    assert skipped["twin"].endswith(f"is already that of {tmp_path / 'card.json'}")
    for name in skipped:
        assert str(tmp_path / f"{name}.json") in printed
    for tool, arguments in (
        ("compose_reference", {}),
        ("template_data_schema", {"template": "alpha2/circle-reveal"}),
        ("bind_template", {"template": "acme/b"}),
    ):
        assert answer(server, tool, arguments)["isError"] is False, tool


def test_a_missing_required_argument_is_named_and_a_fault_of_the_server_is_not_one(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    for tool, name in (
        ("template_data_schema", "template"),
        ("describe_project", "project"),
        ("render_video", "output"),
    ):
        assert refusal(answer(Server(), tool, {})) == f"missing argument '{name}'"
    monkeypatch.setattr(Server, "all_templates", lambda _server: [{}])
    faulty = answer(Server(), "templates", {})
    assert refusal(faulty) == "KeyError: 'template'"
    assert faulty["structuredContent"]["code"] == "INTERNAL"


def test_a_raw_source_without_a_file_is_a_warning_of_check_and_a_refusal_to_render(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, _ = rooted(tmp_path)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    picture = str(root / "a.png")
    source = {"id": "pic", "locator": picture, "kind": "image"}
    told = 'the source "pic" of a raw node has no file; give its path in the node\'s `assets`'
    for assets in ({}, {"pic": picture}):
        raw = {"type": "raw", "sources": [source], "assets": assets, "tracks": []}
        spec = {"spec": {**SPEC, "overlays": [raw]}}
        warnings = answer(server, "check", spec)["structuredContent"]["warnings"]
        rendered = answer(server, "render_frame", spec)
        if assets:
            assert warnings == [] and rendered["isError"] is False
        else:
            assert [warning.startswith(told) for warning in warnings] == [True]
            assert refusal(rendered) == warnings[0]


def test_the_compose_reference_lists_nodes_templates_and_themes() -> None:
    overview = answer(Server(templates=[CARD]), "compose_reference", {})["structuredContent"]
    types = [node["type"] for node in overview["nodes"]]
    assert "box" in types and "alpha2/title" in types and "raw" not in types
    assert all(node["summary"] for node in overview["nodes"])
    assert "acme/card" in overview["templates"] and overview["themes"]
    assert "gaussian-blur" in overview["effects"]["Effects"]
    assert "Canvas" in next(g for g in overview["groups"] if g["id"] == "spec")["definitions"]


def test_the_compose_reference_answers_a_node_as_text_with_its_references() -> None:
    server = Server()
    box = answer(server, "compose_reference", {"node": "box"})["structuredContent"]
    assert box["text"].startswith("## box\n") and box["refers_to"]
    for name in box["refers_to"]:
        section = answer(server, "compose_reference", {"definition": name})["structuredContent"]
        assert section["text"].startswith(f"## {name}")
    blur = answer(server, "compose_reference", {"effect": "gaussian-blur"})["structuredContent"]
    assert blur["text"].startswith("## alpha2.effect.gaussian-blur\n")
    animated = answer(server, "compose_reference", {"definition": "Animated"})
    assert animated["structuredContent"]["text"].startswith("## Animated")


def test_every_effect_name_the_compose_reference_lists_answers_a_section() -> None:
    server = Server()
    overview = answer(server, "compose_reference", {})["structuredContent"]
    refused = [
        (group, name)
        for group, names in overview["effects"].items()
        for name in names
        if answer(server, "compose_reference", {"effect": name}).get("isError")
    ]
    assert refused == []


def test_the_project_reference_answers_a_definition_and_a_group() -> None:
    server = Server()
    overview = answer(server, "project_reference", {})["structuredContent"]
    assert overview["groups"][0]["id"] == "document"
    clip = answer(server, "project_reference", {"definition": "Clip"})["structuredContent"]
    assert clip["text"].startswith("## Clip\n") and "TimeRange" in clip["refers_to"]
    text = answer(server, "project_reference", {"group": "text"})["structuredContent"]
    assert text["text"].startswith("# Text\n") and "\n## TextStyle\n" in text["text"]


def test_an_unknown_reference_name_is_a_tool_error_listing_the_names() -> None:
    server = Server()
    node = answer(server, "compose_reference", {"node": "nope"})
    assert node["isError"] is True and "box" in node["content"][0]["text"]
    definition = answer(server, "compose_reference", {"definition": "Nope"})
    assert definition["isError"] is True and "VideoSpec" in definition["content"][0]["text"]
    shared = answer(server, "compose_reference", {"effect": "kaleidoscope"})
    assert shared["isError"] is True
    assert "alpha2.transition.kaleidoscope" in shared["content"][0]["text"]
    project = answer(server, "project_reference", {"definition": "Nope"})
    assert project["isError"] is True and "Clip" in project["content"][0]["text"]
    group = answer(server, "project_reference", {"group": "nope"})
    assert group["isError"] is True and "timeline" in group["content"][0]["text"]


def test_a_project_is_described_with_its_problems() -> None:
    project = project_document()
    described = answer(Server(), "describe_project", {"project": project})
    summary = described["structuredContent"]["summary"]
    assert summary["width"] == project["settings"]["width"]
    assert described["structuredContent"]["valid"] is True
    assert described["content"][0]["text"].startswith("project: valid")
    assert json.loads(described["content"][1]["text"])["summary"] == summary
    broken = answer(Server(), "describe_project", {"project": {"schema_version": 1}})
    assert broken["structuredContent"]["valid"] is False
    missing = [d["code"] for d in broken["structuredContent"]["diagnostics"]]
    assert "shape.missing_field" in missing
    assert broken["content"][0]["text"] == broken["structuredContent"]["text"]
    assert "error[shape.missing_field]" in broken["content"][0]["text"]
    odd = answer(Server(), "describe_project", {"project": {"settings": {"frame_rate": 30}}})
    assert odd["isError"] is False and odd["structuredContent"]["diagnostics"]
    assert odd["structuredContent"]["summary"] == {
        "name": None,
        "width": None,
        "height": None,
        "frameRate": None,
        "seconds": None,
        "sources": {},
        "tracks": [],
        "compositions": 0,
    }


def test_a_project_file_that_is_not_quite_json_is_diagnosed_and_fixed(tmp_path: Path) -> None:
    text = json.dumps(project_document(), indent=2)
    path = tmp_path / "project.json"
    path.write_text(f"```json\n{text[:-2]},\n}}\n```\n", encoding="utf-8")
    server = Server(roots=[str(tmp_path)])
    described = answer(server, "describe_project", {"project": str(path)})["structuredContent"]
    codes = [diagnostic["code"] for diagnostic in described["diagnostics"]]
    assert described["valid"] is False and codes == ["syntax.code_fence", "syntax.trailing_comma"]
    assert described["diagnostics"][1]["span"]["line"] == text.count("\n") + 1
    fixed = answer(server, "describe_project", {"project": str(path), "fix": True})
    assert fixed["structuredContent"]["valid"] is True
    assert fixed["structuredContent"]["fixed"] == project_document()
    assert fixed["structuredContent"]["summary"]["width"] == project_document()["settings"]["width"]
    refused = answer(server, "describe_project", {"project": str(path), "fix": "yes"})
    assert "fix is true or false" in refusal(refused)


def test_a_spec_that_does_not_compile_is_answered_with_its_diagnostics(tmp_path: Path) -> None:
    server = Server(roots=[str(tmp_path)])
    body = {"type": "stak", "children": []}
    refused = answer(server, "check", {"spec": {"duration": 1, "body": body}})
    text = refusal(refused)
    assert text.startswith("spec: invalid") and 'did you mean "stack"' in text
    [diagnostic] = refused["structuredContent"]["diagnostics"]
    assert diagnostic["code"] == "shape.unknown_tag" and diagnostic["path"] == "spec.body.type"
    assert refused["structuredContent"]["path"] == "spec.body.type"
    path = tmp_path / "spec.json"
    path.write_text('{"duration": 1, "body": {"type": "color", "color": "#336699",}}', "utf-8")
    cut = answer(server, "check", {"spec": str(path)})
    assert "syntax.trailing_comma" in refusal(cut)
    unbound = answer(
        Server(templates=[CARD]), "check", {"template": "acme/card", "data": {"colour": "#fff"}}
    )
    assert "template: invalid" in refusal(unbound)
    assert unbound["structuredContent"]["path"] == "data.colour"


def test_a_file_that_gives_a_field_twice_is_refused_naming_it(tmp_path: Path) -> None:
    server = Server(host_path=sys.executable, roots=[str(tmp_path)])
    once = '"width": 64, '
    spec = (
        '{"duration": 1, "canvas": {"width": 64, "height": 36},'
        ' "body": {"type": "color", "color": "#336699"}}'
    )
    path = tmp_path / "spec.json"
    path.write_text(spec, encoding="utf-8")
    assert answer(server, "check", {"spec": str(path)})["isError"] is False
    path.write_text(spec.replace(once, once * 2), encoding="utf-8")
    refused = answer(server, "check", {"spec": str(path)})
    assert refused["isError"] is True
    assert "width" in refused["content"][0]["text"]
    template = tmp_path / "card.json"
    template.write_text(
        json.dumps(CARD).replace('"duration": 1', '"duration": 1, "duration": 2'), encoding="utf-8"
    )
    refused = answer(server, "template_data_schema", {"template": str(template)})
    assert 'gives the field "duration" twice' in refused["content"][0]["text"]


def raw_call(name: Any, arguments: Any) -> str:
    message = {"jsonrpc": "2.0", "id": 1, "method": "tools/call"}
    return json.dumps({**message, "params": {"name": name, "arguments": arguments}})


SPEC = {"duration": 1, "body": {"type": "color", "color": "#336699"}}

# Each line is followed by a ping (id 99); the server answers both and ends at end of input.
MALFORMED: dict[str, tuple[str, Any, str]] = {
    "a project whose frame rate is a number": (
        raw_call("describe_project", {"project": {"settings": {"frame_rate": 30}}}),
        1,
        "result",
    ),
    "a project whose source is a number": (
        raw_call("describe_project", {"project": {**project_document(), "sources": [1]}}),
        1,
        "result",
    ),
    "a template whose header is a string": (
        raw_call("check", {"template": {"template": "acme/card"}}),
        1,
        "tool error",
    ),
    "an end past any float": (
        raw_call("render_video", {"spec": SPEC, "output": "never.mp4", "end": 1}).replace(
            '"end": 1', '"end": 1e400'
        ),
        1,
        "tool error",
    ),
    "a frame time past any float": (
        raw_call("render_frame", {"spec": SPEC, "seconds": 1}).replace(
            '"seconds": 1', '"seconds": 1e400'
        ),
        1,
        "tool error",
    ),
    "a tool name that is a list": (raw_call(["describe_project"], {}), 1, "-32602"),
    "a line nested too deep to parse": ("[" * 100_000 + "]" * 100_000, None, "-32700"),
    "a request nested past the engine's limit": (
        raw_call("describe_project", {"project": json.loads("[" * 128 + "]" * 128)}),
        None,
        "-32700",
    ),
    "a request whose strings hold many brackets": (
        raw_call("describe_project", {"project": "[" * 1000}),
        1,
        "tool error",
    ),
    "a ping whose id is a lone surrogate": (
        '{"jsonrpc":"2.0","id":"\\ud800","method":"ping"}',
        "\ud800",
        "result",
    ),
    "a panic in the native module": (
        raw_call("describe_project", {"project": project_document()}),
        1,
        "INTERNAL",
    ),
    "a failure of no known class": (
        raw_call("describe_project", {"project": project_document()}),
        1,
        "UNKNOWN",
    ),
}


class _Unknown(BaseException):
    pass


def _native_panic(*_arguments: str) -> str:
    panic = getattr(mcp._native, "_panic", None)
    if panic is None:
        raise mcp._native.InternalError("alpha2 internal error: attempt to negate with overflow")
    panic("attempt to negate with overflow")
    return ""


def _unknown(*_arguments: str) -> str:
    raise _Unknown("attempt to negate with overflow")


@pytest.mark.parametrize("case", list(MALFORMED))
def test_every_malformed_request_is_answered_and_the_server_keeps_serving(
    case: str, monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    line, request_id, outcome = MALFORMED[case]
    if outcome in ("INTERNAL", "UNKNOWN"):
        failing = _native_panic if outcome == "INTERNAL" else _unknown
        monkeypatch.setattr(mcp._native, "diagnose_project_json", failing)
    monkeypatch.chdir(tmp_path)
    reader = io.BytesIO(f"{line}\n".encode() + b'{"jsonrpc":"2.0","id":99,"method":"ping"}\n')
    writer = io.BytesIO()
    # A host that resolves, as in an installation; no call reaches it.
    serve(Server(host_path=sys.executable), reader, writer)
    replies = [json.loads(line) for line in writer.getvalue().splitlines()]
    by_id = {reply["id"]: reply for reply in replies}
    assert len(replies) == 2 and by_id.keys() == {request_id, 99}
    first = by_id[request_id]
    if outcome == "result":
        assert "result" in first and not first["result"].get("isError")
    elif outcome.startswith("-"):
        assert first["error"]["code"] in {int(code) for code in outcome.split("|")}
    else:
        assert first["result"]["isError"] is True
        if outcome in ("INTERNAL", "UNKNOWN"):
            text = first["result"]["content"][0]["text"]
            assert first["result"]["structuredContent"] == {"code": "INTERNAL"}
            assert text.startswith("INTERNAL: " if outcome == "INTERNAL" else "_Unknown: ")
            assert "attempt to negate with overflow" in text
    assert not (tmp_path / "never.mp4").exists()


def still_host(tmp_path: Path, fake_host: FakeHost, error: dict[str, Any] | None = None) -> str:
    return fake_host(
        tmp_path / "host",
        f"""
        record("starts", str(os.getpid()))
        def answer(request):
            error = {error!r}
            if error:
                send(request, ok=False, error=error)
            else:
                still = request["stills"][0]
                frame = {{"frameTime": still["time"], "width": 16, "height": 9}}
                if "output" in still:
                    open(still["output"], "wb").write(b"PNG")
                    frame["output"] = still["output"]
                    attachments = []
                else:
                    frame.update(output=None, attachment=0)
                    attachments = [("image/png", b"PNG")]
                write_message({{"requestId": request["requestId"], "ok": True, "hostState": "ready",
                    "result": {{"stills": [frame], "renderer": "cpu", "timings": {{}}}}}}, attachments)
        serve(answer)
        """,
    )


def test_a_frame_comes_back_as_an_image(tmp_path: Path, fake_host: FakeHost) -> None:
    server = Server(templates=[CARD], host_path=still_host(tmp_path, fake_host))
    frame = answer(server, "render_frame", {"template": "acme/card", "seconds": 0.5})
    image, details = frame["content"]
    assert image == {
        "type": "image",
        "data": base64.b64encode(b"PNG").decode(),
        "mimeType": "image/png",
    }
    assert json.loads(details["text"])["seconds"] == 0.5


def test_tool_calls_reuse_one_host(tmp_path: Path, fake_host: FakeHost) -> None:
    server = Server(templates=[CARD], host_path=still_host(tmp_path, fake_host))
    replies = exchange(
        server,
        call("render_frame", {"template": "acme/card", "seconds": 0.25}, 1),
        call("render_frame", {"template": "acme/card", "seconds": 0.5}, 2),
    )
    assert [reply["result"]["isError"] for reply in replies] == [False, False]
    assert len(lines_in(tmp_path / "host" / "starts")) == 1


def test_an_older_client_gets_no_structured_content(tmp_path: Path, fake_host: FakeHost) -> None:
    server = Server(templates=[CARD], host_path=still_host(tmp_path, fake_host))
    [reply] = exchange(
        server, call("render_frame", {"template": "acme/card"}), version="2024-11-05"
    )
    assert reply["result"]["isError"] is False
    assert "structuredContent" not in reply["result"]


def test_text_without_fonts_says_how_to_give_them(tmp_path: Path, fake_host: FakeHost) -> None:
    error = {
        "code": "MISSING_INPUT",
        "message": "the project shows text, but no fonts were registered",
    }
    server = Server(host_path=still_host(tmp_path, fake_host, error))
    refused = answer(
        server, "render_frame", {"spec": {"duration": 1, "body": {"type": "text", "text": "Hi"}}}
    )
    assert refused["isError"] is True
    assert "--font PATH" in refused["content"][0]["text"]


def rooted(tmp_path: Path) -> tuple[Path, Path]:
    root, outside = tmp_path / "root", tmp_path / "outside"
    root.mkdir()
    outside.mkdir()
    return root, outside


def refusal(reply: dict[str, Any]) -> str:
    assert reply["isError"] is True
    return str(reply["content"][0]["text"])


def test_a_write_outside_the_roots_is_refused_and_nothing_is_written(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, outside = rooted(tmp_path)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    for name, output in (("render_frame", "a.png"), ("render_video", "a.mp4")):
        refused = answer(server, name, {"spec": SPEC, "output": str(outside / output)})
        assert "is outside the directories this server may use" in refusal(refused)
        assert refused["structuredContent"] == {"path": str(outside / output)}
    assert list(outside.iterdir()) == []
    assert not (tmp_path / "host" / "starts").exists()
    written = answer(server, "render_frame", {"spec": SPEC, "output": str(root / "a.png")})
    assert written["isError"] is False
    assert (root / "a.png").read_bytes() == b"PNG"


def test_files_a_spec_names_outside_the_roots_are_refused_before_any_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root, outside = rooted(tmp_path)
    (outside / "notes.srt").write_text("1\n00:00:00,000 --> 00:00:01,000\nHi\n", encoding="utf-8")

    def no_read(*_arguments: Any, **_options: Any) -> Any:
        raise AssertionError("a file was read")

    monkeypatch.setattr(mcp._compose, "gather_facts", no_read)
    server = Server(roots=[str(root)], host_path=sys.executable)
    for body in (
        {"type": "captions", "file": "/etc/hostname"},
        {"type": "captions", "file": str(outside / "notes.srt")},
        {"type": "media", "path": str(outside / "clip.mp4")},
    ):
        refused = answer(server, "check", {"spec": {"duration": 1, "body": body}})
        assert "is outside the directories" in refusal(refused), body
    project = answer(server, "describe_project", {"project": "/etc/hostname"})
    assert "is outside the directories" in refusal(project)


def test_a_media_url_a_spec_names_is_refused_as_outside_the_roots(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    root, _ = rooted(tmp_path)

    def no_read(*_arguments: Any, **_options: Any) -> Any:
        raise AssertionError("a file was read")

    monkeypatch.setattr(mcp._compose, "gather_facts", no_read)
    monkeypatch.chdir(root)
    server = Server(roots=[str(root)], host_path=sys.executable)
    for url in ("https://media.example/clip.mp4?signature=1", "http://media.example/clip.mp4"):
        body = {"type": "media", "path": url}
        refused = answer(server, "check", {"spec": {"duration": 1, "body": body}})
        assert "is outside the directories" in refusal(refused), url
        assert refused["structuredContent"] == {"path": url}
    project = answer(server, "describe_project", {"project": "https://media.example/p.json"})
    assert "is outside the directories" in refusal(project)
    assert server._client is None


@pytest.mark.skipif(sys.platform == "win32", reason="making a link needs a privilege on Windows")
def test_a_link_inside_a_root_that_points_outside_is_refused_for_reads_and_writes(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, outside = rooted(tmp_path)
    (outside / "spec.json").write_text(json.dumps(SPEC), encoding="utf-8")
    (outside / "old.png").write_bytes(b"old")
    (root / "spec.json").symlink_to(outside / "spec.json")
    (root / "frame.png").symlink_to(outside / "old.png")
    (root / "inner.png").symlink_to(root / "real.png")
    (root / "elsewhere").symlink_to(outside, target_is_directory=True)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    read = answer(server, "check", {"spec": str(root / "spec.json")})
    assert "is outside the directories" in refusal(read)
    for output in ("frame.png", "inner.png"):
        replaced = answer(
            server, "render_frame", {"spec": SPEC, "output": str(root / output), "overwrite": True}
        )
        assert "is a link" in refusal(replaced)
    through = answer(
        server, "render_frame", {"spec": SPEC, "output": str(root / "elsewhere/new.png")}
    )
    assert "is outside the directories" in refusal(through)
    assert (outside / "old.png").read_bytes() == b"old"
    assert not (outside / "new.png").exists() and not (root / "real.png").exists()


@pytest.mark.skipif(sys.platform == "win32", reason="POSIX devices and FIFOs")
@pytest.mark.timeout(20)
def test_a_device_or_a_fifo_as_a_file_argument_is_refused_at_once(tmp_path: Path) -> None:
    fifo = tmp_path / "spec.json"
    os.mkfifo(fifo)
    server = Server(roots=["/"], host_path=sys.executable)
    for name, arguments in (
        ("describe_project", {"project": "/dev/zero"}),
        ("check", {"spec": str(fifo)}),
        ("template_data_schema", {"template": str(fifo)}),
        ("check", {"spec": {"duration": 1, "body": {"type": "captions", "file": "/dev/zero"}}}),
    ):
        assert "not a regular file" in refusal(answer(server, name, arguments)), arguments


def test_a_file_argument_larger_than_a_project_may_be_is_refused(tmp_path: Path) -> None:
    large = tmp_path / "project.json"
    with large.open("wb") as file:
        file.truncate(mcp._native.MAX_PROJECT_JSON_BYTES + 1)
    server = Server(roots=[str(tmp_path)], host_path=sys.executable)
    refused = answer(server, "describe_project", {"project": str(large)})
    assert f"larger than {mcp._native.MAX_PROJECT_JSON_BYTES} bytes" in refusal(refused)


def cancellable_host(
    directory: Path, fake_host: FakeHost, log: Path, *, seconds: float = 3, progress: str = "()"
) -> str:
    return fake_host(
        directory,
        f"""
        import threading
        exports = {{}}
        while (received := read_message()) is not None:
            request = received[0]
            record({str(log)!r}, request["operation"])
            if request["operation"] == "export":
                for completed, restarted in {progress}:
                    fields = {{"restarted": True}} if restarted else {{}}
                    send(request, type="progress", phase="frames", completed=completed, total=8, **fields)
                    time.sleep(0.15)
                result = {{"output": request["output"], "renderer": "cpu"}}
                timer = threading.Timer({seconds}, send, (request,), {{"ok": True, "result": result}})
                exports[request["requestId"]] = (request, timer)
                timer.start()
            elif request["operation"] == "cancel":
                export, timer = exports.pop(request["target"])
                timer.cancel()
                send(request, ok=True, result={{"target": request["target"], "state": "running"}})
                send(export, ok=False, error={{"code": "CANCELLED", "message": "cancelled"}})
        """,
    )


def wait_for(condition: Callable[[], bool], seconds: float = 10) -> None:
    deadline = time.monotonic() + seconds
    while not condition():
        assert time.monotonic() < deadline, "timed out"
        time.sleep(0.01)


def render(output: Path, request_id: int, token: object = None) -> dict[str, Any]:
    message = call("render_video", {"spec": SPEC, "output": str(output)}, request_id)
    if token is not None:
        message["params"]["_meta"] = {"progressToken": token}
    return message


class Session:
    def __init__(self, server: Server) -> None:
        self._read, server_writes = os.pipe()
        server_reads, self._write = os.pipe()
        self.received: list[Any] = []

        def run() -> None:
            with os.fdopen(server_reads, "rb") as reader, os.fdopen(server_writes, "wb") as writer:
                serve(server, reader, writer)

        def read() -> None:
            with os.fdopen(self._read, "rb") as reader:
                for line in reader:
                    self.received.append(json.loads(line))

        self._threads = [threading.Thread(target=target, daemon=True) for target in (run, read)]
        for thread in self._threads:
            thread.start()

    def send(self, message: dict[str, Any]) -> None:
        self.write({"jsonrpc": "2.0", **message})

    def write(self, message: Any) -> None:
        os.write(self._write, json.dumps(message).encode() + b"\n")

    def ids(self) -> list[Any]:
        return [message.get("id") for message in self.received]

    def end(self) -> None:
        os.close(self._write)
        for thread in self._threads:
            thread.join(20)
            assert not thread.is_alive()


def test_a_ping_is_answered_and_a_cancel_stops_the_render_while_it_runs(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=20)
    session = Session(Server(roots=[str(tmp_path)], host_path=host_path))
    session.send(render(tmp_path / "a.mp4", 1))
    wait_for(lambda: lines_in(log) == ["export"])
    session.send({"id": 2, "method": "ping"})
    session.send({"method": "notifications/cancelled", "params": {"requestId": 1}})
    wait_for(lambda: 2 in session.ids())
    wait_for(lambda: lines_in(log) == ["export", "cancel"])
    session.end()
    assert session.ids() == [2]


def test_a_call_cancelled_while_it_waits_never_reaches_the_host(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=0.5)
    session = Session(Server(roots=[str(tmp_path)], host_path=host_path))
    session.send(render(tmp_path / "a.mp4", 1))
    session.send(render(tmp_path / "b.mp4", 2))
    session.send({"method": "notifications/cancelled", "params": {"requestId": 2}})
    session.send({"method": "notifications/cancelled", "params": {"requestId": "unknown"}})
    session.end()
    assert session.ids() == [1]
    assert session.received[0]["result"]["isError"] is False
    assert lines_in(log) == ["export"]


BATCHES = "2025-03-26"


def ping(request_id: int) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "method": "ping"}


def test_a_batch_is_answered_with_one_array_where_the_version_has_batches() -> None:
    notice = {"jsonrpc": "2.0", "method": "notifications/initialized"}
    first = {"jsonrpc": "2.0", "id": 9, "method": "initialize", "params": {}}
    pings, empty, number, started, mixed = exchange(
        Server(templates=[CARD]),
        [ping(1), ping(2)],
        [notice],
        [],
        [1],
        [first, ping(5)],
        [ping(3), notice, call("template_data_schema", {"template": "acme/card"}, 4)],
        version=BATCHES,
    )
    assert pings == [{"jsonrpc": "2.0", "id": n, "result": {}} for n in (1, 2)]
    assert {reply["id"]: "result" in reply for reply in mixed} == {3: True, 4: True}
    assert (empty["id"], empty["error"]["code"]) == (None, -32600)
    assert [(reply["id"], reply["error"]["code"]) for reply in number] == [(None, -32600)]
    assert started[0]["error"]["code"] == -32600
    assert started[1] == {"jsonrpc": "2.0", "id": 5, "result": {}}


def test_a_batch_is_refused_where_the_version_has_none() -> None:
    [refused] = exchange(Server(), [ping(1), ping(2)], version="2025-06-18")
    writer = io.BytesIO()
    serve(Server(), io.BytesIO(json.dumps([ping(1)]).encode() + b"\n"), writer)
    for reply in (refused, json.loads(writer.getvalue())):
        assert (reply["id"], reply["error"]["code"]) == (None, -32600)
        assert "has no batches" in reply["error"]["message"]


def test_a_call_cancelled_in_a_batch_is_left_out_of_its_array(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=20)
    session = Session(Server(roots=[str(tmp_path)], host_path=host_path))
    session.send({"id": 0, "method": "initialize", "params": {"protocolVersion": BATCHES}})
    session.write([ping(1), render(tmp_path / "a.mp4", 2)])
    wait_for(lambda: lines_in(log) == ["export"])
    assert len(session.received) == 1
    session.send({"method": "notifications/cancelled", "params": {"requestId": 2}})
    wait_for(lambda: len(session.received) == 2)
    session.write([render(tmp_path / "b.mp4", 3)])
    wait_for(lambda: lines_in(log).count("export") == 2)
    session.send({"method": "notifications/cancelled", "params": {"requestId": 3}})
    session.end()
    assert session.received[1:] == [[{"jsonrpc": "2.0", "id": 1, "result": {}}]]


def test_a_call_whose_id_is_in_use_is_refused(tmp_path: Path, fake_host: FakeHost) -> None:
    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=0.5)
    replies = exchange(
        Server(roots=[str(tmp_path)], host_path=host_path),
        render(tmp_path / "a.mp4", 1),
        render(tmp_path / "b.mp4", 1),
        {**render(tmp_path / "c.mp4", 1), "id": None},
    )
    assert [reply["error"]["code"] for reply in replies[:2]] == [-32600, -32600]
    assert [reply["id"] for reply in replies] == [1, None, 1]
    assert replies[2]["result"]["isError"] is False
    assert lines_in(log) == ["export"]


def test_a_render_reports_rising_progress_to_a_caller_that_asked(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    progress = "((1, False), (5, False), (3, True), (8, False))"
    host_path = cancellable_host(
        tmp_path, fake_host, tmp_path / "log", seconds=0, progress=progress
    )
    server = Server(roots=[str(tmp_path)], host_path=host_path)
    *reports, reply = exchange(server, render(tmp_path / "a.mp4", 1, token="t"))
    assert reply["result"]["isError"] is False
    assert {report["method"] for report in reports} == {"notifications/progress"}
    assert [report["params"] for report in reports] == [
        {"progressToken": "t", "progress": done, "total": 8} for done in (1, 5, 8)
    ]
    assert [message["id"] for message in exchange(server, render(tmp_path / "b.mp4", 1))] == [1]


def test_the_end_of_input_finishes_accepted_calls(tmp_path: Path, fake_host: FakeHost) -> None:
    host_path = cancellable_host(tmp_path, fake_host, tmp_path / "log", seconds=0.2)
    replies = exchange(
        Server(roots=[str(tmp_path)], host_path=host_path),
        render(tmp_path / "a.mp4", 1),
        render(tmp_path / "b.mp4", 2),
    )
    assert [(reply["id"], reply["result"]["isError"]) for reply in replies] == [
        (1, False),
        (2, False),
    ]


def test_an_interrupt_cancels_the_running_call_and_ends_the_server(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=20)
    server = Server(roots=[str(tmp_path)], host_path=host_path)
    writer = io.BytesIO()

    def lines() -> Iterator[bytes]:
        for index in (1, 2):
            yield json.dumps(render(tmp_path / f"{index}.mp4", index)).encode() + b"\n"
        wait_for(lambda: lines_in(log) == ["export"])
        raise KeyboardInterrupt

    with pytest.raises(KeyboardInterrupt):
        serve(server, lines(), writer)  # type: ignore[arg-type]
    assert lines_in(log) == ["export", "cancel"]
    assert writer.getvalue() == b""
    assert server.client()._pool._hosts == []


def test_an_output_that_cannot_be_written_cancels_the_calls_and_ends_the_server(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    class Closed(io.BytesIO):
        def write(self, _data: object) -> int:
            raise BrokenPipeError("the client is gone")

    log = tmp_path / "log"
    host_path = cancellable_host(tmp_path, fake_host, log, seconds=20, progress="((1, False),)")
    server = Server(roots=[str(tmp_path)], host_path=host_path)

    def lines() -> Iterator[bytes]:
        yield json.dumps(render(tmp_path / "a.mp4", 1, token=1)).encode() + b"\n"
        wait_for(lambda: lines_in(log) == ["export", "cancel"])

    with pytest.raises(BrokenPipeError):
        serve(server, lines(), Closed())  # type: ignore[arg-type]
    assert lines_in(log) == ["export", "cancel"]


def test_a_read_only_server_neither_lists_nor_runs_a_write_tool(tmp_path: Path) -> None:
    server = Server(roots=[str(tmp_path)], read_only=True, host_path=sys.executable)
    [listed, refused] = exchange(
        server,
        {"jsonrpc": "2.0", "id": 1, "method": "tools/list"},
        call("render_video", {"spec": SPEC, "output": str(tmp_path / "a.mp4")}, 2),
    )
    names = {tool["name"] for tool in listed["result"]["tools"]}
    assert "check" in names and not names & {"render_frame", "render_video"}
    assert refused["error"]["code"] == -32602
    assert not (tmp_path / "a.mp4").exists()


def test_a_still_is_written_only_to_a_png_file(tmp_path: Path, fake_host: FakeHost) -> None:
    server = Server(roots=[str(tmp_path)], host_path=still_host(tmp_path, fake_host))
    refused = answer(server, "render_frame", {"spec": SPEC, "output": str(tmp_path / "a.txt")})
    assert ".png" in refusal(refused)
    assert not (tmp_path / "a.txt").exists()
    upper = answer(server, "render_frame", {"spec": SPEC, "output": str(tmp_path / "A.PNG")})
    assert upper["isError"] is False


def test_a_render_over_the_limits_is_refused_naming_the_flag(tmp_path: Path) -> None:
    server = Server(
        roots=[str(tmp_path)], max_seconds=2, max_pixels=64 * 36, host_path=sys.executable
    )
    small = {"canvas": {"width": 64, "height": 36}, "duration": 3, "body": SPEC["body"]}
    long = answer(server, "render_video", {"spec": small, "output": str(tmp_path / "a.mp4")})
    assert "more than --max-seconds 2" in refusal(long)
    assert long["structuredContent"] == {"limit": "max-seconds"}
    ranged = answer(
        server, "render_video", {"spec": small, "output": str(tmp_path / "a.mp4"), "end": 3}
    )
    assert "--max-seconds" in refusal(ranged)
    large = {**small, "canvas": {"width": 65, "height": 36}}
    for name in ("render_frame", "render_video"):
        refused = answer(server, name, {"spec": large, "output": str(tmp_path / "a.png")})
        assert "more than --max-pixels 2304" in refusal(refused)
    assert list(tmp_path.iterdir()) == []


def test_the_command_line_gives_the_server_its_roots_and_limits(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    from alpha2 import __main__ as command

    served: list[Server] = []
    monkeypatch.setattr(mcp, "serve", served.append)
    monkeypatch.chdir(tmp_path)
    command.main(["mcp"])
    command.main(["mcp", "--root", "a", "--root", "/b", "--read-only", "--max-seconds", "5"])
    default, given = served
    assert default.roots == [os.getcwd()] and not default.read_only
    assert default.max_seconds == mcp.DEFAULT_MAX_SECONDS
    assert default.max_pixels == mcp.DEFAULT_MAX_PIXELS
    assert given.roots == ["a", "/b"] and given.read_only and given.max_seconds == 5


def test_a_file_a_raw_fragment_reads_outside_the_roots_is_refused_before_rendering(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, outside = rooted(tmp_path)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    source = {"id": "src-a", "locator": str(outside / "a.png"), "kind": "image"}
    for assets in ({}, {"src-a": str(outside / "b.png")}):
        raw = {"type": "raw", "sources": [source], "assets": assets, "tracks": []}
        spec = {**SPEC, "overlays": [raw]}
        assert "is outside the directories" in refusal(
            answer(server, "render_frame", {"spec": spec})
        )
    assert not (tmp_path / "host" / "starts").exists()


def test_an_overwrite_that_is_not_a_boolean_is_refused_and_nothing_is_replaced(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, _ = rooted(tmp_path)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    (root / "a.png").write_bytes(b"kept")
    refused = answer(
        server, "render_frame", {"spec": SPEC, "output": str(root / "a.png"), "overwrite": "false"}
    )
    assert refused["isError"] is True
    assert (root / "a.png").read_bytes() == b"kept"
    video = answer(
        server, "render_video", {"spec": SPEC, "output": str(root / "a.mp4"), "overwrite": "false"}
    )
    assert refusal(video) == "overwrite is true or false"
    assert not (tmp_path / "host" / "starts").exists()
    replaced = answer(
        server, "render_frame", {"spec": SPEC, "output": str(root / "a.png"), "overwrite": True}
    )
    assert replaced["isError"] is False
    assert (root / "a.png").read_bytes() == b"PNG"


def test_an_argument_the_tool_does_not_declare_is_refused(
    tmp_path: Path, fake_host: FakeHost
) -> None:
    root, _ = rooted(tmp_path)
    server = Server(roots=[str(root)], host_path=still_host(tmp_path, fake_host))
    refused = answer(
        server, "render_frame", {"spec": SPEC, "output": str(root / "a.png"), "secnds": 0.5}
    )
    assert refusal(refused) == "secnds is not an argument of render_frame"
    assert not (root / "a.png").exists()


def test_an_argument_of_several_types_takes_each_and_refuses_others(tmp_path: Path) -> None:
    server = Server(roots=[str(tmp_path)])
    path = tmp_path / "project.json"
    path.write_text(json.dumps(project_document()), encoding="utf-8")
    described = answer(server, "describe_project", {"project": project_document()})
    assert described["isError"] is False
    assert answer(server, "describe_project", {"project": str(path)})["isError"] is False
    refused = answer(server, "describe_project", {"project": 3})
    assert refusal(refused) == "project is an object or a string"
    seconds = answer(server, "render_frame", {"spec": SPEC, "seconds": True})
    assert refusal(seconds) == "seconds is a number"


@pytest.mark.parametrize("encoding", ["utf-8", "utf-8-sig", "utf-16-le", "utf-16-be"])
def test_files_are_read_as_utf_8_or_as_marked_utf_16(encoding: str, tmp_path: Path) -> None:
    def write(path: Path, value: object) -> None:
        mark = "\ufeff" if encoding.startswith("utf-16") else ""
        path.write_bytes((mark + json.dumps(value, ensure_ascii=False)).encode(encoding))

    write(tmp_path / "project.json", {**project_document(), "name": "\u00e9\ud55c"})
    server = Server(roots=[str(tmp_path)])
    arguments = {"project": str(tmp_path / "project.json")}
    described = answer(server, "describe_project", arguments)["structuredContent"]
    assert described["valid"] is True
    assert described["summary"]["name"] == "\u00e9\ud55c"
    templates = tmp_path / "templates"
    templates.mkdir()
    write(templates / "t.json", CARD)
    [template], _ = load_templates([str(templates)])
    assert template == CARD


def test_a_latin_1_file_is_refused_naming_its_first_bad_byte(tmp_path: Path) -> None:
    path = tmp_path / "project.json"
    path.write_bytes('{"name": "\u00e9"}'.encode("latin-1"))
    with pytest.raises(ToolError, match=r"is not UTF-8 text \(invalid byte at offset 10\)"):
        Server(roots=[str(tmp_path)]).describe_project({"project": str(path)})
