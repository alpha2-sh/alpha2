"""Diagnostics: every problem the engine finds in a document, each with a code, a path, a place in
the text, a sentence and, where it can be known, what to do about it.

The report is ``schema/diagnostics.v1.schema.json``; the codes are listed in
``schema/diagnostic-codes.v1.json``. Switch on ``code``, ``severity`` and ``path``; messages, help
and the text rendering may change between releases.
"""

from __future__ import annotations

import json
import re
from collections.abc import Mapping
from typing import Any, Literal, NotRequired, TypedDict, cast

from . import _native

__all__ = [
    "Diagnostic",
    "DocumentKind",
    "Fix",
    "Reference",
    "Report",
    "Span",
    "diagnose",
    "diagnose_plugin_manifest",
    "diagnose_project",
    "document_kind",
]

DocumentKind = Literal["project", "spec", "template", "plugin_manifest"]


class Span(TypedDict):
    offset: int
    """Byte offset of the first byte, in UTF-8."""
    length: int
    """Length in bytes."""
    line: int
    """Line of the first byte, from 1."""
    column: int
    """Column of the first byte, from 1, in characters."""


class Reference(TypedDict):
    topic: str
    """``project``, ``compose``, ``effects``, ..., as ``schema/reference/index.json`` names it."""
    definition: str


class Fix(TypedDict):
    title: str
    applicability: Literal["certain", "likely"]
    """``certain`` fixes cannot change what the document means; ``fix=True`` applies them."""
    edits: list[dict[str, Any]]
    """Edits applied together: ``{"op": "replace" | "rename_key" | "remove" | "insert" | "move" |
    "text", ...}``."""


class Diagnostic(TypedDict):
    code: str
    """``layer.name``, such as ``shape.unknown_field``."""
    severity: Literal["error", "warning", "hint"]
    level: int
    """1 for a fact, 2 for a heuristic, 3 for a reviewer's finding."""
    path: str
    """Where in the document, such as ``project.timeline.tracks[0].clips[0].visual``."""
    message: str
    help: list[str]
    fixes: list[Fix]
    count: int
    """How many places have this problem; up to three others are in ``also``."""
    span: NotRequired[Span]
    reference: NotRequired[Reference]
    subject: NotRequired[dict[str, Any]]
    also: NotRequired[list[str]]
    data: NotRequired[Any]
    excerpt: NotRequired[str]
    origin: NotRequired[str]


class Report(TypedDict):
    document: str
    valid: bool
    """The engine's verdict; false whenever the text needed a syntax recovery."""
    diagnostics: list[Diagnostic]
    omitted: int
    """How many diagnostics are not answered (past ``limit``)."""
    text: NotRequired[str]
    """The plain-text rendering, with ``text=True``."""
    fixed: NotRequired[str]
    """The document with every certain fix applied, with ``fix=True``; the report is of it."""
    applied: NotRequired[list[Fix]]


def options_json(*, fix: bool, text: bool, excerpt: bool, limit: int | None, **extra: Any) -> str:
    options: dict[str, Any] = {"fix": fix, "text": text, "excerpt": excerpt}
    if limit is not None:
        options["limit"] = limit
    options.update({key: value for key, value in extra.items() if value is not None})
    return json.dumps(options, ensure_ascii=False, allow_nan=False)


def document_text(document: Mapping[str, Any] | str) -> str:
    """``document`` itself when it is text, else its compact JSON. Raises ``ValueError`` for a
    value JSON cannot write."""
    if isinstance(document, str):
        return document
    try:
        return json.dumps(document, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    except (TypeError, ValueError) as error:
        raise ValueError(f"the document cannot be written as JSON: {error}") from None


def diagnose_project(
    project: Mapping[str, Any] | str,
    *,
    fix: bool = False,
    text: bool = False,
    excerpt: bool = False,
    limit: int | None = None,
) -> Report:
    """Every problem in a project document: syntax, shape, the engine's own checks and, for a
    valid one, likely mistakes (``lint.*`` warnings).

    ``project`` is a mapping or the document's JSON text; text that is not quite JSON (a trailing
    comma, a code fence, a cut end) is read as far as it can be and reported. Spans are of that
    text, or of the compact JSON of a mapping. ``text`` adds the plain-text rendering, ``fix``
    applies every certain fix and reports on the result (in ``fixed``), ``excerpt`` adds the text
    of each value a diagnostic is about, and ``limit`` caps the diagnostics answered (default 50).

    Raises ``ValueError`` for a mapping JSON cannot write.
    """
    options = options_json(fix=fix, text=text, excerpt=excerpt, limit=limit)
    report = _native.diagnose_project_json(document_text(project), options)
    return cast("Report", json.loads(report))


def diagnose_plugin_manifest(
    manifest: Mapping[str, Any] | str,
    *,
    fix: bool = False,
    text: bool = False,
    excerpt: bool = False,
    limit: int | None = None,
) -> Report:
    """Every problem in a plugin manifest: syntax, shape and the manifest parser's checks.

    ``manifest`` is a mapping or the document's JSON text. Options are as for
    :func:`diagnose_project`.

    Raises ``ValueError`` for a mapping JSON cannot write.
    """
    options = options_json(fix=fix, text=text, excerpt=excerpt, limit=limit)
    report = _native.diagnose_plugin_manifest_json(document_text(manifest), options)
    return cast("Report", json.loads(report))


def diagnose(
    document: Mapping[str, Any] | str,
    *,
    kind: DocumentKind | None = None,
    fix: bool = False,
    text: bool = False,
    excerpt: bool = False,
    limit: int | None = None,
) -> Report:
    """Every problem in a project, compose spec, template or plugin manifest.

    ``kind`` is inferred with :func:`document_kind` when omitted. Options are as for
    :func:`diagnose_project`.
    """
    source = document_text(document)
    resolved = kind or document_kind(source)
    if resolved == "project":
        return diagnose_project(source, fix=fix, text=text, excerpt=excerpt, limit=limit)
    if resolved == "plugin_manifest":
        return diagnose_plugin_manifest(source, fix=fix, text=text, excerpt=excerpt, limit=limit)
    if resolved in ("spec", "template"):
        from . import compose

        return compose.diagnose(
            source, kind=resolved, fix=fix, text=text, excerpt=excerpt, limit=limit
        )
    raise ValueError(f"unknown document kind: {resolved!r}")


_TEMPLATE_HEADER = re.compile(r'"template"\s*:\s*\{')
_PLUGIN_MANIFEST_KEY = re.compile(r'"(?:abi|artifacts)"\s*:')
_PROJECT_KEY = re.compile(r'"(?:schema_version|timeline)"\s*:')


def document_kind(text: str) -> DocumentKind:
    """Which document ``text`` holds: ``project`` when it has ``schema_version`` or ``timeline``,
    ``template`` when it has a ``template`` header, ``plugin_manifest`` when it has ``abi`` or
    ``artifacts``, else ``spec``. Text that is not JSON is judged by the keys it spells."""
    try:
        document = json.loads(text)
    except ValueError:
        document = None
    if isinstance(document, dict):
        if "schema_version" in document or "timeline" in document:
            return "project"
        if isinstance(document.get("template"), dict):
            return "template"
        if "abi" in document or "artifacts" in document:
            return "plugin_manifest"
        return "spec"
    if _PROJECT_KEY.search(text):
        return "project"
    if _TEMPLATE_HEADER.search(text):
        return "template"
    if _PLUGIN_MANIFEST_KEY.search(text):
        return "plugin_manifest"
    return "spec"
