"""The engine's JSON Schemas and catalogs, from the ``schema/`` directory built into the package.

Each function parses its file once and returns the same object on every call: do not mutate it.
"""

from __future__ import annotations

import functools
import json
from typing import Any, cast

from . import _native


@functools.cache
def _parsed(path: str) -> dict[str, Any]:
    return cast("dict[str, Any]", json.loads(_native.schema_file(path)))


def project() -> dict[str, Any]:
    """The project document's JSON Schema, ``project.v1.schema.json``."""
    return _parsed("project.v1.schema.json")


def compose() -> dict[str, Any]:
    """The compose spec's JSON Schema, ``compose.v1.schema.json``: every node, with the model
    types as references into the project schema."""
    return _parsed("compose.v1.schema.json")


def compose_core() -> dict[str, Any]:
    """The compose spec's JSON Schema without its engine-level nodes, self-contained:
    ``compose-core.v1.schema.json``, the one to write specs against."""
    return _parsed("compose-core.v1.schema.json")


def effects() -> dict[str, Any]:
    """The catalog of built-in effects, transitions and generators, ``effects.v1.json``."""
    return _parsed("effects.v1.json")


def limits() -> dict[str, Any]:
    """The document limits by constant name, ``project-limits.v1.json``."""
    return _parsed("project-limits.v1.json")


def easing_presets() -> dict[str, Any]:
    """Every named easing as the easing object it stands for, ``easing-presets.v1.json``."""
    return _parsed("easing-presets.v1.json")


def plugin_manifest() -> dict[str, Any]:
    """The JSON Schema of a plugin manifest, ``plugin-manifest.v1.json``."""
    return _parsed("plugin-manifest.v1.json")


def diagnostics() -> dict[str, Any]:
    """The JSON Schema of a diagnostics report, ``diagnostics.v1.schema.json``."""
    return _parsed("diagnostics.v1.schema.json")


def diagnostic_codes() -> dict[str, Any]:
    """Every diagnostic code with its severity, level and summary, ``diagnostic-codes.v1.json``."""
    return _parsed("diagnostic-codes.v1.json")
