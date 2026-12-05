"""The schema reference: the engine's schemas written to be read by a person or a model.

The set is generated documentation (``schema/reference/`` in the engine's repository): its wording
and file split may change in any release, while the JSON Schemas in :mod:`alpha2.schemas` are the
contract. ``index()`` lists every topic (``project``, ``compose``, ``effects``), its groups and
their definitions; ``definition(topic, name)`` is one definition's section of Markdown.
"""

from __future__ import annotations

import functools
import json
from typing import Any, cast

from . import _native


@functools.cache
def index() -> dict[str, Any]:
    """The set's ``index.json``: ``engine`` (the version), then ``topics``, each with its
    ``groups`` (``id``, ``title``, ``summary``, ``file``) and their ``definitions`` (``name``,
    ``summary``, ``refers_to``, and ``also`` for one known by more than one name). The same
    object on every call: do not mutate it."""
    return cast("dict[str, Any]", json.loads(_native.schema_file("reference/index.json")))


def page(path: str) -> str:
    """A file of the set by its path there, as a group's ``file`` gives it
    (``"project/timeline.md"``), or ``"README.md"`` and ``"index.md"``.

    Raises KeyError for a path the set does not have.
    """
    return _native.schema_file(f"reference/{path}")


def entry(topic: str, name: str) -> dict[str, Any]:
    """The index entry of ``name`` in ``topic``, by its ``name`` or else one of its ``also`` names,
    with the ``file`` of its group added.

    Raises KeyError naming the topic's names when it has no such name, or the entries when more
    than one has it as an ``also`` name.
    """
    topics = {item["topic"]: item for item in index()["topics"]}
    if topic not in topics:
        raise KeyError(f'no topic "{topic}"; the topics are {", ".join(topics)}')
    found = [
        {**definition, "file": group["file"]}
        for group in topics[topic]["groups"]
        for definition in group["definitions"]
    ]
    named = [item for item in found if item["name"] == name]
    if named:
        return named[0]
    also = [item for item in found if name in item.get("also", ())]
    if len(also) == 1:
        return also[0]
    if also:
        names = ", ".join(item["name"] for item in also)
        raise KeyError(f'"{name}" names more than one entry of {topic}: {names}')
    names = ", ".join(item["name"] for item in found)
    raise KeyError(f'no definition "{name}" in {topic}; its names are {names}')


def definition(topic: str, name: str) -> str:
    """The section of ``name`` in ``topic``: its file's text from the line ``## <name>`` to the
    next line that starts with ``## ``.

    Raises KeyError as :func:`entry` does.
    """
    found = entry(topic, name)
    lines = page(found["file"]).split("\n")
    start = lines.index(f"## {found['name']}")
    end = next(
        (at for at in range(start + 1, len(lines)) if lines[at].startswith("## ")), len(lines)
    )
    return "\n".join(lines[start:end]).rstrip() + "\n"
