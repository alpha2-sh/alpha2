import json

import pytest

from alpha2 import _native, reference, schemas


def test_every_schema_file_parses_and_names_its_id() -> None:
    files = [
        schemas.project(),
        schemas.compose(),
        schemas.compose_core(),
        schemas.effects(),
        schemas.limits(),
        schemas.easing_presets(),
        schemas.plugin_manifest(),
        schemas.diagnostics(),
        schemas.diagnostic_codes(),
    ]
    assert all(isinstance(file, dict) and file for file in files)
    ids = [schema["$id"] for schema in files[:3]]
    assert ids == [
        "https://alpha2.sh/schema/project.v1.json",
        "https://alpha2.sh/schema/compose.v1.json",
        "https://alpha2.sh/schema/compose-core.v1.json",
    ]
    assert schemas.project() is files[0]
    assert schemas.diagnostics()["$id"] == "https://alpha2.sh/schema/diagnostics.v1.json"
    assert schemas.diagnostic_codes()["shape.unknown_field"]["severity"] == "error"


def test_the_embedded_core_schema_is_the_computed_one() -> None:
    embedded = json.loads(_native.schema_file("compose-core.v1.schema.json"))
    assert embedded == json.loads(_native.compose_core_schema())


def test_a_definition_is_its_section() -> None:
    section = reference.definition("project", "Clip")
    lines = section.splitlines()
    assert lines[0] == "## Clip"
    assert not any(line.startswith("## ") for line in lines[1:])
    assert any(line.startswith("| `id` |") for line in lines)
    assert reference.definition("compose", "alpha2/title").startswith("## title\n")


def test_every_indexed_definition_is_found() -> None:
    for topic in reference.index()["topics"]:
        for group in topic["groups"]:
            assert reference.page(group["file"]).startswith("# ")
            for item in group["definitions"]:
                assert reference.definition(topic["topic"], item["name"]).startswith(
                    f"## {item['name']}\n"
                )


def test_an_unknown_name_names_the_topic() -> None:
    with pytest.raises(KeyError, match=r'no definition "Nope" in project; its names are .*Clip'):
        reference.definition("project", "Nope")
    with pytest.raises(KeyError, match="the topics are project, compose, effects"):
        reference.definition("nope", "Clip")
    with pytest.raises(KeyError):
        reference.page("nope.md")
