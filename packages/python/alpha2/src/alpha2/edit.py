"""Edit operations that apply data to a project once, run by the engine in this process.

The operations are named for primitives: ``remove_ranges`` (drop silences, keep highlights),
``split_at`` (cut on beats) and ``bake`` (data bindings to keyframes, words to cues).
``split_at`` changes nothing the project shows or sounds, but for a 5 ms fade and a restart of
effects and time offsets where a cut makes a loop's wrap or turn the edge of two parts.
``remove_ranges`` changes only what reached into the removed time, such as an effect's tail, a time
offset or the grouping of words into cues. The result is the same canonical document on every
surface::

    import alpha2

    edited = alpha2.edit.apply(project, {
        "op": "remove_ranges",
        "ranges": {"data": "silence"},
        "target": {"track": "v1"},
        "padding": 12_000,
    })
    alpha2.export(edited.project, "tight.mp4")

A ``bake`` target is an owner and a ``property`` path: ``{"clip": id}``, ``{"track": id}``,
``{"bus": id}``, ``{"master": True}``, ``{"composition": id, "node": id}`` or
``{"transition": {"track": id, "from": id, "to": id}}``.
"""

from __future__ import annotations

import json
from collections.abc import Mapping
from dataclasses import dataclass
from typing import Any

from . import _native
from .errors import Alpha2EditError

__all__ = ["Edited", "apply"]


@dataclass(frozen=True)
class Edited:
    """An operation's result.

    ``project_json`` is the engine's canonical text of ``project``, byte for byte what every
    surface answers. ``report`` has ``removed`` (old timeline ranges), ``moved`` (``from`` and
    ``to`` ranges), ``created`` (``id`` and ``from``: each new clip and the clip it was cut
    from), when ``split_at`` left cuts out, ``skipped`` (``clip``, ``time`` and ``reason``:
    ``in_transition``, ``in_fade``, ``matte_source`` or ``read_through``), when it removed
    caption cues, ``cues`` (``track`` and ``removed``: ascending indexes into the old cue list)
    and, when it dropped transitions, ``transitions`` (``track``, ``from`` and ``to``).
    """

    project: dict[str, Any]
    project_json: str
    report: dict[str, Any]


def _text(what: str, value: Mapping[str, Any] | str) -> str:
    try:
        text = value if isinstance(value, str) else json.dumps(value)
        text.encode()
    except (TypeError, ValueError, RecursionError) as error:
        raise Alpha2EditError(
            f"the {what} cannot be written as JSON: {error}", "INVALID_INPUT", f"invalid_{what}"
        ) from None
    return text


def apply(project: Mapping[str, Any] | str, request: Mapping[str, Any] | str) -> Edited:
    """``request`` applied to ``project``; each is a dict or JSON text, and neither is changed.

    Raises :class:`alpha2.Alpha2EditError` for an invalid project or request and for every refusal.
    """
    project_text, request_text = _text("project", project), _text("request", request)
    try:
        project_json, report = _native.apply_edit(project_text, request_text)
    except ValueError as error:
        message, code, refusal = error.args
        raise Alpha2EditError(message, code, refusal) from None
    return Edited(json.loads(project_json), project_json, json.loads(report))
