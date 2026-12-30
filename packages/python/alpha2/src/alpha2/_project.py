"""A project document's text and what the engine says of it, from one write and one read."""

from __future__ import annotations

import json
from collections.abc import Mapping
from typing import Any, NamedTuple

from . import _native


class ProjectText(NamedTuple):
    text: str
    problems: list[str]
    """Why the engine refuses the project, one line per error; empty for a valid one."""
    end_ticks: int | None
    """Where a whole-project export ends; ``None`` when the timeline shows nothing."""


def project_text(project: Mapping[str, Any]) -> ProjectText:
    try:
        text = json.dumps(project, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        problems, end_ticks = _native.check_project_json(text)
    except UnicodeError as error:
        return ProjectText("", [f"project text is not valid Unicode: {error}"], None)
    except (TypeError, ValueError, RecursionError) as error:
        return ProjectText("", [f"project cannot be written as JSON: {error}"], None)
    return ProjectText(text, problems, end_ticks)
