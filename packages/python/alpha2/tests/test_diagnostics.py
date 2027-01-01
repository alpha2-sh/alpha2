from __future__ import annotations

import json
import os
import stat
import subprocess
import sys
from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest
from conftest import corpus

import alpha2
from alpha2 import ProjectBuilder, _native, compose, validate_project
from alpha2._output import output_file, write_output
from alpha2.diagnostics import document_kind


def surface_answer(case: dict[str, Any]) -> Any:
    options = json.dumps(case["options"])
    if case["document"] == "project":
        return json.loads(_native.diagnose_project_json(case["text"], options))
    if case["document"] == "plugin_manifest":
        return json.loads(_native.diagnose_plugin_manifest_json(case["text"], options))
    return json.loads(_native.compose_diagnose(case["document"], case["text"], options, []))


@pytest.mark.parametrize(
    "case", corpus("diagnose-surface-cases.json"), ids=lambda case: str(case["name"])
)
def test_the_native_module_answers_the_engines_report(case: dict[str, Any]) -> None:
    assert surface_answer(case) == case["report"]


def test_a_project_is_diagnosed_from_a_mapping_or_its_text() -> None:
    project = corpus("builder-tutorial-project.json")
    report = alpha2.diagnose_project(project)
    assert report["valid"] is True and report["diagnostics"] == [] and "text" not in report
    clip = project["timeline"]["tracks"][0]["clips"][0]
    broken = {**project, "schema_version": 1}
    broken["timeline"] = {
        "tracks": [
            {**project["timeline"]["tracks"][0], "clips": [{**clip, "sourceId": clip["source_id"]}]}
        ]
    }
    del broken["timeline"]["tracks"][0]["clips"][0]["source_id"]
    report = alpha2.diagnose_project(broken, text=True)
    [diagnostic] = report["diagnostics"]
    assert diagnostic["code"] == "shape.unknown_field"
    assert diagnostic["path"] == "project.timeline.tracks[0].clips[0].sourceId"
    assert report["text"].startswith("project: invalid, 1 error")
    fixed = alpha2.diagnose_project(broken, fix=True)
    assert fixed["valid"] is True and json.loads(fixed["fixed"]) == project
    text = json.dumps(project, indent=2)[:-2]
    cut = alpha2.diagnose_project(text, limit=1)
    assert cut["valid"] is False and cut["diagnostics"][0]["code"] == "syntax.cut"
    with pytest.raises(ValueError, match="cannot be written as JSON"):
        alpha2.diagnose_project({"name": float("nan")})


def test_validation_answers_one_path_and_message_per_error() -> None:
    project = corpus("builder-tutorial-project.json")
    settings = {**project["settings"], "width": "wide", "height": 0.5}
    problems = validate_project({**project, "settings": settings})
    assert [problem.split(":")[0] for problem in problems] == [
        "project.settings.width",
        "project.settings.height",
    ], problems


def test_a_project_that_does_not_build_raises_the_diagnostics_text() -> None:
    project = ProjectBuilder("Intro", width=1280, height=720, frame_rate=30)
    image = project.source("image", "title.png")
    project.video_track().clip(image, at=0, duration=3, visual={"opactiy": 0.5})
    with pytest.raises(ValueError) as refused:
        project.build()
    message = str(refused.value)
    assert message.startswith("project: invalid, 1 error")
    assert 'did you mean "opacity"?' in message


def test_specs_and_templates_are_diagnosed() -> None:
    spec = {"duration": 1, "body": {"type": "stak", "children": []}}
    report = compose.diagnose(spec)
    assert report["document"] == "spec"
    assert [d["code"] for d in report["diagnostics"]] == ["shape.unknown_tag"]
    video = compose.Video(duration=1, body=compose.Color("#336699"))
    assert compose.diagnose(video)["valid"] is True
    template = {
        "template": {"id": "acme/t", "version": 1},
        "params": [{"name": "t", "type": "text"}],
        "duration": 1,
        "body": {"type": "text", "text": {"$param": "t"}},
    }
    linted = compose.diagnose(json.dumps(template), text=True)
    assert linted["document"] == "template" and linted["valid"] is True, linted
    bound = compose.diagnose(template, data={"t": 3})
    assert any(d["severity"] == "error" for d in bound["diagnostics"]), bound
    with pytest.raises(ValueError, match="data binds a template"):
        compose.diagnose(spec, data={})
    with pytest.raises(ValueError, match="a template takes data"):
        compose.diagnose(template, theme="dark")


def test_the_kind_is_read_from_the_document() -> None:
    assert document_kind(json.dumps(corpus("builder-tutorial-project.json"))) == "project"
    assert document_kind('{"schema_version": 1, "timeline": {') == "project"
    assert document_kind('```json\n{"template": {"id": "a/b"}, ') == "template"
    assert document_kind('{"abi": "alpha2-plugin/1", "artifacts": []}') == "plugin_manifest"
    assert document_kind('{"abi": "alpha2-plugn/1", ') == "plugin_manifest"
    assert document_kind('{"duration": 1, "body": {}}') == "spec"
    assert document_kind('{"schema_version": 1, "timline": {}}') == "project"
    assert document_kind('{"id": "p", "timeline": {"tracks": []}}') == "project"
    assert (
        document_kind('{"abi": "alpha2-plugin/2", "reads": {"from": ["source", "timeline"]')
        == "plugin_manifest"
    )


def test_plugin_manifests_are_diagnosed_directly_and_through_dispatch() -> None:
    cases = corpus("plugin-manifest-corpus.json")
    valid_manifest = next(case["manifest"] for case in cases if case["valid"] is True)
    report = alpha2.diagnose_plugin_manifest(valid_manifest)
    assert report["document"] == "plugin_manifest"
    assert report["valid"] is True and report["diagnostics"] == []
    dispatched = alpha2.diagnostics.diagnose(valid_manifest)
    assert dispatched == report

    unsupported = alpha2.diagnose_plugin_manifest({"abi": "alpha2-plugin/2"}, text=True)
    assert unsupported["document"] == "plugin_manifest" and unsupported["valid"] is False
    assert unsupported["diagnostics"][0]["code"] == "manifest.unsupported_abi"
    assert unsupported["text"].startswith("plugin_manifest: invalid")

    raw = json.dumps(valid_manifest)
    fixed = alpha2.diagnose_plugin_manifest(f"{raw[:-1]},}}", fix=True)
    assert fixed["valid"] is True and json.loads(fixed["fixed"]) == valid_manifest

    with pytest.raises(ValueError, match="options"):
        _native.diagnose_plugin_manifest_json("{}", '{"fixx": true}')
    with pytest.raises(ValueError, match="cannot be written as JSON"):
        alpha2.diagnose_plugin_manifest({"abi": float("nan")})


def run_cli(*arguments: str, before: Sequence[str] = ()) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [*before, sys.executable, "-m", "alpha2", "diagnose", *arguments],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )


def test_the_command_line_prints_the_text_and_exits_one_on_an_error(tmp_path: Path) -> None:
    text = json.dumps(corpus("builder-tutorial-project.json"), indent=2)
    valid = tmp_path / "valid.json"
    valid.write_text(text, encoding="utf-8")
    passed = run_cli(str(valid))
    assert passed.returncode == 0 and passed.stdout.startswith("project: valid"), passed
    broken = tmp_path / "broken.json"
    broken.write_text(f"{text[:-2]},\n}}\n", encoding="utf-8")
    failed = run_cli(str(broken))
    assert failed.returncode == 1 and "error[syntax.trailing_comma]" in failed.stdout, failed
    reported = run_cli(str(broken), "--json")
    assert json.loads(reported.stdout)["diagnostics"][0]["code"] == "syntax.trailing_comma"
    output = tmp_path / "fixed.json"
    fixed = run_cli(str(broken), "--fix", "--output", str(output))
    assert fixed.returncode == 0, fixed
    assert json.loads(output.read_text(encoding="utf-8")) == json.loads(text)
    spec = tmp_path / "spec.json"
    spec.write_text('{"duration": 1, "body": {"type": "stak", "children": []}}', "utf-8")
    assert "shape.unknown_tag" in run_cli(str(spec)).stdout
    as_template = run_cli(str(spec), "--kind", "template")
    assert as_template.stdout.startswith("template: invalid"), as_template
    manifest = tmp_path / "manifest.json"
    manifest.write_text('{"abi": "alpha2-plugin/2"}', "utf-8")
    diagnosed_manifest = run_cli(str(manifest))
    assert diagnosed_manifest.returncode == 1
    assert diagnosed_manifest.stdout.startswith("plugin_manifest: invalid"), diagnosed_manifest
    assert "manifest.unsupported_abi" in diagnosed_manifest.stdout
    explicit_manifest = run_cli(str(manifest), "--kind", "plugin_manifest", "--json")
    assert explicit_manifest.returncode == 1
    assert json.loads(explicit_manifest.stdout)["document"] == "plugin_manifest"
    assert run_cli(str(valid), "--output", str(output)).returncode == 2
    missing = run_cli(str(tmp_path / "none.json"))
    assert missing.returncode == 2 and "IO_ERROR" in missing.stderr


@pytest.mark.parametrize(
    "case", corpus("diagnose-surface-cases.json"), ids=lambda case: str(case["name"])
)
def test_the_exit_code_follows_the_report(case: dict[str, Any], tmp_path: Path) -> None:
    document = tmp_path / "document.json"
    document.write_text(case["text"], encoding="utf-8")
    answer = run_cli(str(document), "--kind", case["document"])
    assert answer.returncode == (0 if case["report"]["valid"] else 1), answer
    assert answer.stdout.startswith(case["report"]["text"].splitlines()[0]), answer


def broken_project(path: Path, name: str = "Project") -> tuple[str, dict[str, Any]]:
    project = corpus("builder-tutorial-project.json")
    project["name"] = name
    text = json.dumps(project)[:-1] + ",}"
    path.write_text(text, encoding="utf-8")
    return text, project


def read_json(path: Path) -> Any:
    return json.loads(path.read_text(encoding="utf-8"))


def test_the_output_replaces_only_the_input_without_overwrite(tmp_path: Path) -> None:
    file, notes = tmp_path / "project.json", tmp_path / "notes.txt"
    _, project = broken_project(file)
    notes.write_text("precious notes", encoding="utf-8")
    notes.chmod(0o640)
    refused = run_cli(str(file), "--fix", "--output", str(notes))
    assert refused.returncode == 2 and refused.stdout == "", refused
    assert f"{notes} exists; pass --overwrite to replace it" in refused.stderr
    assert notes.read_text(encoding="utf-8") == "precious notes"
    replaced = run_cli(str(file), "--fix", "--output", str(notes), "--overwrite")
    assert replaced.returncode == 0, replaced
    assert read_json(notes) == project
    if sys.platform != "win32":
        assert stat.S_IMODE(notes.stat().st_mode) == 0o640
    assert run_cli(str(file), "--fix", "--output", str(file)).returncode == 0
    assert read_json(file) == project
    assert run_cli(str(file), "--fix", "--overwrite").returncode == 2
    assert sorted(path.name for path in tmp_path.iterdir()) == ["notes.txt", "project.json"]


@pytest.mark.skipif(sys.platform == "win32", reason="links need a privilege")
def test_the_output_is_written_through_a_link_and_into_a_stream(tmp_path: Path) -> None:
    file, link, dangling = (tmp_path / name for name in ("project.json", "link", "dangling"))
    text, project = broken_project(file)
    link.symlink_to(file)
    dangling.symlink_to("made.json")
    assert run_cli(str(file), "--fix", "--output", str(dangling)).returncode == 0
    assert dangling.is_symlink() and read_json(tmp_path / "made.json") == project
    streamed = run_cli(str(file), "--fix", "--output", "/dev/stdout")
    assert streamed.returncode == 0 and json.dumps(project)[1:-1] in streamed.stdout, streamed
    assert file.read_text(encoding="utf-8") == text
    assert run_cli(str(file), "--fix", "--output", str(link)).returncode == 0
    assert link.is_symlink() and read_json(file) == project


@pytest.mark.skipif(sys.platform == "win32", reason="needs ulimit")
def test_a_full_disk_leaves_the_old_document(tmp_path: Path) -> None:
    file = tmp_path / "project.json"
    text, _ = broken_project(file, "N" * 8000)
    failed = run_cli(
        str(file),
        "--fix",
        "--output",
        str(file),
        before=["bash", "-c", 'ulimit -f 4; exec "$@"', "bash"],
    )
    assert failed.returncode == 2 and "IO_ERROR" in failed.stderr, failed
    assert file.read_text(encoding="utf-8") == text
    assert [path.name for path in tmp_path.iterdir()] == ["project.json"]


def test_a_failed_write_leaves_the_old_file_and_no_other(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    file = tmp_path / "project.json"
    text, _ = broken_project(file)
    target = output_file(str(file), str(file), overwrite=False)

    def full(_: int) -> None:
        raise OSError("the disk is full")

    with monkeypatch.context() as patched:
        patched.setattr("os.fsync", full)
        with pytest.raises(OSError, match="the disk is full"):
            write_output(target, "{}")
    assert file.read_text(encoding="utf-8") == text
    assert [path.name for path in tmp_path.iterdir()] == ["project.json"]
    write_output(target, "{}")
    assert file.read_text(encoding="utf-8") == "{}"


@pytest.mark.parametrize("encoding", [None, "utf-8", "cp1252", "cp949"])
def test_the_json_report_parses_whatever_the_output_encoding_is(
    encoding: str | None, tmp_path: Path
) -> None:
    """``None`` leaves the platform's own encoding: the ANSI code page on Windows before 3.15."""
    project = corpus("builder-tutorial-project.json")
    project["name"] = "Launch \U0001f680 r\u00e9sum\u00e9 \ud55c\uae00"
    file = tmp_path / "project.json"
    file.write_text(json.dumps(project, ensure_ascii=False), encoding="utf-8")
    environment = {key: value for key, value in os.environ.items() if key != "PYTHONIOENCODING"}
    if encoding is not None:
        environment["PYTHONIOENCODING"] = encoding
    answered = subprocess.run(
        [sys.executable, "-m", "alpha2", "diagnose", str(file), "--fix", "--json"],
        capture_output=True,
        env=environment,
        check=True,
    )
    report = json.loads(answered.stdout)
    assert json.loads(report["fixed"])["name"] == project["name"]


def test_the_command_refuses_facts_and_fonts_for_a_template(tmp_path: Path) -> None:
    file = tmp_path / "template.json"
    file.write_text("{}")
    refused = run_cli(str(file), "--kind", "template", "--font", "a.ttf")
    assert refused.returncode == 2
    assert "--facts and --font are a spec's" in refused.stderr


def test_the_command_refuses_latin_1_text_naming_its_first_bad_byte(tmp_path: Path) -> None:
    file = tmp_path / "project.json"
    file.write_bytes('{"name": "\u00e9"}'.encode("latin-1"))
    refused = run_cli(str(file))
    assert refused.returncode == 2
    assert "INVALID_INPUT" in refused.stderr and "invalid byte at offset 10" in refused.stderr
