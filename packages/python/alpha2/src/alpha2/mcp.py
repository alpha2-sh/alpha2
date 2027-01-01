"""An MCP server over standard input and output, run as ``python -m alpha2 mcp``.

Specs and templates compile in this process and ``alpha2-host`` renders. Relative paths are read
from the server's working directory. Every file a tool reads or writes (a spec, template or project
file, the media and caption files a spec names, an output) must lie under one of the server's roots
once links are resolved, which a URL never does; the template directories and fonts given at start
are read without one.
A file argument must be a regular file of at most ``MAX_PROJECT_JSON_BYTES``. Every request with an
``id`` gets one reply, except a tool call the client cancels: a failure inside a tool is a tool
error, any other a JSON-RPC error. Tools run one at a time in the order they were called, while
everything else is answered at once. The end of input ends the server after the calls it has
accepted; ``KeyboardInterrupt``, ``SystemExit`` and output that cannot be written cancel them.
"""

from __future__ import annotations

import base64
import collections
import json
import math
import os
import queue
import re
import stat
import sys
import threading
import time
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field
from pathlib import Path
from typing import IO, Any, NamedTuple, TypeGuard

from . import _native
from . import compose as _compose
from . import reference as _reference
from . import schemas as _schemas
from ._project import project_text
from ._text import UserTextError, decode_user_text, parse_user_json
from .builder import TICKS_PER_SECOND, seconds_to_ticks, ticks
from .client import _URL_SCHEME, ExportProgress, HostClient, _absolute
from .diagnostics import Report, diagnose_project
from .errors import Alpha2AbortError, Alpha2ComposeError, Alpha2HostError, Alpha2InternalError

PROTOCOL_VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
"""The MCP versions this server speaks, newest first."""

_STRUCTURED_SINCE = "2025-06-18"

_BATCH_VERSION = "2025-03-26"

INSTRUCTIONS = """\
alpha2 renders videos from JSON. To make one from a template: `templates` lists them,
`template_data_schema` says what a template's data takes, `bind_template` or `check` tries the
data, and `render_frame` shows a frame before `render_video` writes the file. To write a spec
yourself, read `compose_reference` (no arguments first, then one node type at a time). A spec,
template or data that does not compile is answered with diagnostics: each names a code, a path and,
where it can be known, help and a fix; fix those and try again. `describe_project` diagnoses a
project document (the engine's format); `project_reference` explains its definitions."""


class ToolError(Exception):
    """A tool call that fails with a message the model can act on."""

    def __init__(self, message: str, details: Mapping[str, Any] | None = None) -> None:
        super().__init__(message)
        self.details = dict(details or {})


@dataclass(frozen=True)
class CallState:
    """What a running tool call shares with the client that made it."""

    cancel: threading.Event = field(default_factory=threading.Event)
    on_progress: Callable[[ExportProgress], object] | None = None

    def go_on(self) -> None:
        if self.cancel.is_set():
            raise Alpha2AbortError()


@dataclass
class Tool:
    name: str
    title: str
    description: str
    input_schema: dict[str, Any]
    run: Callable[..., Any]
    read_only: bool = True
    takes_state: bool = False
    """``run`` also takes the call's :class:`CallState`."""

    def listing(self) -> dict[str, Any]:
        return {
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": {
                "title": self.title,
                "readOnlyHint": self.read_only,
                "destructiveHint": not self.read_only,
                "openWorldHint": False,
            },
        }


def _object(properties: Mapping[str, Any], required: Sequence[str] = ()) -> dict[str, Any]:
    schema: dict[str, Any] = {
        "type": "object",
        "properties": dict(properties),
        "additionalProperties": False,
    }
    if required:
        schema["required"] = list(required)
    return schema


_SPEC = {
    "description": "A compose spec (see compose_reference), or the path of a JSON file of one.",
    "type": ["object", "string"],
}
_TEMPLATE = {
    "description": "A template id from `templates`, a template document, or the path of a JSON "
    "file holding one.",
    "type": ["object", "string"],
}
_DATA = {"description": "The template's data, as its data schema says.", "type": "object"}
_SOURCE = {"spec": _SPEC, "template": _TEMPLATE, "data": _DATA}


def _section(topic: str, name: str, fallback: str | None = None) -> dict[str, Any]:
    """The reference section of ``name`` in ``topic`` (else in ``fallback``) and the names it
    refers to, which answer in turn."""
    try:
        found = _reference.entry(topic, name)
    except KeyError as missing:
        if fallback is None:
            raise ToolError(missing.args[0]) from None
        try:
            found = _reference.entry(fallback, name)
        except KeyError:
            raise ToolError(missing.args[0]) from None
        topic = fallback
    return {
        "text": _reference.definition(topic, found["name"]),
        "refers_to": found["refers_to"],
    }


def _topic(topic: str) -> list[dict[str, Any]]:
    return next(item["groups"] for item in _reference.index()["topics"] if item["topic"] == topic)


def _effect_names() -> dict[str, list[str]]:
    groups = _topic("effects")
    short = collections.Counter(
        name
        for group in groups
        for item in group["definitions"]
        for name in item.get("also", ())[:1]
    )
    return {
        group["title"]: [
            next(
                (name for name in item.get("also", ())[:1] if short[name] == 1),
                item["name"],
            )
            for item in group["definitions"]
        ]
        for group in groups
    }


def _node_types() -> list[str]:
    variants = _schemas.compose_core()["$defs"]["Node"]["oneOf"]
    return [
        variant["properties"]["type"]["const"]
        for variant in variants
        if "const" in variant["properties"]["type"]
    ]


def _get(value: Any, name: str, kind: type[Any]) -> Any:
    """``value[name]`` when ``value`` is an object and the field is a ``kind``, else ``None``."""
    item = value.get(name) if isinstance(value, dict) else None
    return item if isinstance(item, kind) else None


def _end_ticks(project: Mapping[str, Any]) -> int | None:
    return project_text(project).end_ticks


def _summary(project: Mapping[str, Any], end: int | None) -> dict[str, Any]:
    """Total over any JSON object, since it also describes invalid documents."""
    settings = _get(project, "settings", dict)
    rate = _get(settings, "frame_rate", dict)
    num, den = _get(rate, "num", int), _get(rate, "den", int)
    sources: dict[str, int] = {}
    for source in _get(project, "sources", list) or []:
        kind = _get(source, "kind", str) or "?"
        sources[kind] = sources.get(kind, 0) + 1
    return {
        "name": _get(project, "name", str),
        "width": _get(settings, "width", int),
        "height": _get(settings, "height", int),
        "frameRate": None if num is None or den is None else f"{num}/{den}",
        "seconds": None if end is None else end / TICKS_PER_SECOND,
        "sources": sources,
        "tracks": [
            {
                "id": _get(track, "id", str),
                "kind": _get(track, "kind", str),
                "clips": len(_get(track, "clips", list) or []),
            }
            for track in _get(_get(project, "timeline", dict), "tracks", list) or []
        ],
        "compositions": len(_get(project, "compositions", list) or []),
    }


def _sources_without_a_file(compiled: _compose.Compiled) -> list[dict[str, Any]]:
    return [
        source
        for source in compiled.project.get("sources", [])
        if source.get("kind") not in ("generated", "composition", "adjustment")
        and source.get("id") not in compiled.assets
    ]


def _no_file(source: Mapping[str, Any]) -> str:
    return (
        f'the source "{source["id"]}" of a raw node has no file; '
        "give its path in the node's `assets`, by source id"
    )


_MAX_SECONDS = (2**53 - 1) // TICKS_PER_SECOND

DEFAULT_MAX_SECONDS = 3600.0
"""The longest ``render_video`` range, in seconds, unless ``--max-seconds`` says otherwise."""

DEFAULT_MAX_PIXELS = 7680 * 4320
"""The largest canvas a render tool draws, in pixels, unless ``--max-pixels`` says otherwise."""


def _ticks(arguments: Mapping[str, Any], name: str) -> int | None:
    """The argument ``name``, in seconds, as ticks; ``None`` when it is absent."""
    if name not in arguments:
        return None
    value = arguments[name]
    if (
        isinstance(value, bool)
        or not isinstance(value, (int, float))
        or not math.isfinite(value)
        or not 0 <= value <= _MAX_SECONDS
    ):
        raise ToolError(f"{name} must be a number of seconds from 0 to {_MAX_SECONDS}")
    return seconds_to_ticks(value)


def _read_text(path: str, what: str, shown: str | None = None) -> str:
    shown = path if shown is None else shown
    limit = _native.MAX_PROJECT_JSON_BYTES
    try:
        # A FIFO opened without O_NONBLOCK waits for a writer.
        flags = os.O_RDONLY | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
        with os.fdopen(os.open(path, flags), "rb") as file:
            info = os.fstat(file.fileno())
            if not stat.S_ISREG(info.st_mode):
                raise ToolError(f"the {what} {shown} is not a regular file")
            data = file.read(limit + 1)
    except OSError as error:
        raise ToolError(f"cannot read the {what} {shown}: {error.strerror}") from None
    if len(data) > limit:
        raise ToolError(f"the {what} {shown} is larger than {limit} bytes")
    try:
        return decode_user_text(data)
    except UnicodeDecodeError as error:
        raise ToolError(
            f"the {what} {shown} is not UTF-8 text (invalid byte at offset {error.start}); "
            "save it as UTF-8"
        ) from None


def _read_json(path: str, what: str, shown: str | None = None) -> Any:
    """The JSON document in the regular file at ``path``, which messages call ``shown``."""
    shown = path if shown is None else shown
    text = _read_text(path, what, shown)
    try:
        return parse_user_json(text, f"the {what} {shown}")
    except UserTextError as error:
        raise ToolError(str(error)) from None


@dataclass
class _Diagnosed:
    """A result whose ``text`` is a diagnostics rendering: answered first, as a model reads it."""

    result: dict[str, Any]


def _diagnosed(report: Report, **fields: Any) -> dict[str, Any]:
    answer = {**fields, "valid": report["valid"], "diagnostics": report["diagnostics"]}
    if report["omitted"]:
        answer["omitted"] = report["omitted"]
    answer["text"] = report.get("text", "")
    return answer


def _under(path: str, root: str) -> bool:
    path, root = os.path.normcase(path), os.path.normcase(root)
    try:
        return os.path.commonpath([path, root]) == root
    except ValueError:
        # Another drive on Windows.
        return False


@dataclass
class Server:
    """The tools and their state, served by :func:`serve`."""

    templates: list[dict[str, Any]] = field(default_factory=list)
    """Templates beside the built-in ones."""
    skipped_templates: list[SkippedTemplate] = field(default_factory=list)
    """Template files left out at start, which ``templates`` names."""
    fonts: list[str] = field(default_factory=list)
    """Font files text is measured and drawn with."""
    host_path: str | None = None
    roots: list[str] = field(default_factory=lambda: [os.getcwd()])
    """Directories the tools may read and write under."""
    read_only: bool = False
    """Leave out the tools that write files."""
    max_seconds: float = DEFAULT_MAX_SECONDS
    """The longest range ``render_video`` renders."""
    max_pixels: int = DEFAULT_MAX_PIXELS
    """The largest canvas a render tool draws."""
    _client: HostClient | None = None
    _lock: threading.Lock = field(default_factory=threading.Lock)
    _real_roots: list[str] = field(default_factory=list)

    def __post_init__(self) -> None:
        self._real_roots = [os.path.realpath(_absolute(os.fspath(root))) for root in self.roots]

    def close(self) -> None:
        if self._client is not None:
            self._client.close()

    def client(self) -> HostClient:
        """The one client every tool call runs on, so calls reuse its hosts."""
        with self._lock:
            if self._client is None:
                self._client = HostClient(host_path=self.host_path)
            return self._client

    def confined(self, path: str, real: str) -> str:
        if _URL_SCHEME.match(path) or not any(_under(real, root) for root in self._real_roots):
            raise ToolError(
                f"{path} is outside the directories this server may use "
                f"({', '.join(self._real_roots)}); start it with --root to add one",
                {"path": path},
            )
        return real

    def readable(self, path: str) -> str:
        """``path`` with its links resolved, refused unless it lies under a root and is a regular
        file or nothing."""
        real = self.confined(path, os.path.realpath(_absolute(path)))
        if os.path.exists(real) and not os.path.isfile(real):
            raise ToolError(f"{path} is not a regular file", {"path": path})
        return real

    def writable(self, path: str) -> str:
        """``path`` in its parent's real directory, refused unless it lies under a root and names
        a regular file or nothing (never a link)."""
        parent, name = os.path.split(_absolute(path))
        if name in ("", ".", ".."):
            raise ToolError(f"{path} names no file", {"path": path})
        real = self.confined(path, os.path.join(os.path.realpath(parent), name))
        if os.path.islink(real) or (os.path.lexists(real) and not os.path.isfile(real)):
            raise ToolError(f"{path} is a link or not a regular file", {"path": path})
        return real

    def read_json(self, path: str, what: str) -> Any:
        return _read_json(self.readable(path), what, path)

    def read_text(self, path: str, what: str) -> str:
        return _read_text(self.readable(path), what, path)

    def all_templates(self) -> list[dict[str, Any]]:
        return [*self.templates, *_compose.TEMPLATES]

    def template(self, value: Any) -> dict[str, Any]:
        if isinstance(value, dict):
            return value
        if not isinstance(value, str):
            raise ToolError("template is a template id, a template document or a file path")
        for template in self.all_templates():
            if template["template"]["id"] == value:
                return template
        if value.endswith(".json"):
            document = self.read_json(value, "template")
            if isinstance(document, dict):
                return document
        raise ToolError(f'no template "{value}"; `templates` lists them')

    def spec(self, arguments: Mapping[str, Any]) -> dict[str, Any]:
        """The spec ``arguments`` names, as ``spec`` or as ``template`` bound to ``data``."""
        if "spec" in arguments:
            value = arguments["spec"]
            if isinstance(value, str):
                text = self.read_text(value, "spec")
                try:
                    spec = parse_user_json(text, f"the spec {value}")
                except UserTextError:
                    raise self.diagnosed(
                        _compose.diagnose(text, kind="spec", text=True, templates=self.templates)
                    ) from None
            else:
                spec = value
            if not isinstance(spec, dict):
                raise ToolError("spec is an object or the path of a JSON file holding one")
            return spec
        if "template" not in arguments:
            raise ToolError("give either `spec`, or `template` and its `data`")
        template = self.template(arguments["template"])
        data = arguments.get("data", {})
        header = template.get("template", {})
        if not isinstance(header, dict):
            raise ToolError("a template's `template` header is an object")
        if header.get("kind", "video") == "node":
            body = {"type": header.get("id"), "with": data}
            return _compose.bind({"body": body}, templates=[template, *self.templates])
        return _compose.bind(template, data, templates=self.templates)

    def compiled(self, arguments: Mapping[str, Any], state: CallState) -> _compose.Compiled:
        try:
            spec = self.spec(arguments)
            if self.templates:
                spec = _compose.bind(spec, templates=self.templates)
        except Alpha2ComposeError as error:
            raise self.unbound(error, arguments) from None
        try:
            needed = _compose.requirements(spec)
        except Alpha2ComposeError as error:
            raise self.refused(error, spec, None) from None
        for path in [entry["path"] for entry in needed["media"]] + list(needed["texts"]):
            self.readable(path)
        facts = _compose.gather_facts(spec, client=self.client(), cancel=state.cancel)
        state.go_on()
        try:
            return _compose.compile(
                spec, facts=facts, fonts=self.fonts, client=self.client(), cancel=state.cancel
            )
        except Alpha2ComposeError as error:
            raise self.refused(error, spec, facts) from None

    def diagnosed(self, report: Report, error: Alpha2ComposeError | None = None) -> ToolError:
        """A refusal answered with ``report``'s diagnostics, text first; ``error`` alone when the
        report finds no error."""
        if error is not None and report["valid"]:
            return ToolError(str(error), {"path": error.path, "problem": error.problem})
        fields = {} if error is None else {"path": error.path, "problem": error.problem}
        details = _diagnosed(report, **fields)
        return ToolError(details["text"].rstrip("\n"), details)

    def refused(
        self, error: Alpha2ComposeError, spec: Mapping[str, Any], facts: Mapping[str, Any] | None
    ) -> ToolError:
        """The compiler's refusal of ``spec`` as the diagnostics of the spec."""
        report = _compose.diagnose(
            spec, kind="spec", text=True, facts=facts, fonts=self.fonts, templates=self.templates
        )
        return self.diagnosed(report, error)

    def unbound(self, error: Alpha2ComposeError, arguments: Mapping[str, Any]) -> ToolError:
        """A template or spec that does not bind, as the diagnostics of what was given."""
        if "template" in arguments and "spec" not in arguments:
            document: Mapping[str, Any] = self.template(arguments["template"])
            report = _compose.diagnose(
                document,
                kind="template",
                text=True,
                data=arguments.get("data", {}),
                templates=self.templates,
            )
        else:
            report = _compose.diagnose(
                self.spec(arguments), kind="spec", text=True, templates=self.templates
            )
        return self.diagnosed(report, error)

    def renderable(self, arguments: Mapping[str, Any], state: CallState) -> _compose.Compiled:
        """The compiled spec, refused when a file it reads lies outside the roots or its canvas
        is larger than ``max_pixels``."""
        compiled = self.compiled(arguments, state)
        state.go_on()
        project = compiled.project
        sources = _sources_without_a_file(compiled)
        named = [*sources, *project.get("effect_resources", [])]
        for path in [*compiled.assets.values(), *(item.get("locator") for item in named)]:
            if isinstance(path, str):
                self.readable(path)
        if sources:
            raise ToolError(_no_file(sources[0]))
        settings = project.get("settings", {})
        pixels = int(settings.get("width", 0)) * int(settings.get("height", 0))
        if pixels > self.max_pixels:
            raise ToolError(
                f"the canvas has {pixels} pixels, more than --max-pixels {self.max_pixels}",
                {"limit": "max-pixels"},
            )
        return compiled

    def rendered(self, render: Callable[[], Any]) -> Any:
        try:
            return render()
        except Alpha2HostError as error:
            if error.code == "MISSING_INPUT" and not self.fonts and "font" in str(error):
                raise ToolError(
                    f"{error}; start the server with --font PATH for each font text uses",
                    {"code": error.code},
                ) from None
            raise

    def list_templates(self, _arguments: dict[str, Any]) -> Any:
        listed = []
        for template in self.all_templates():
            header = template["template"]
            listed.append(
                {
                    "id": header["id"],
                    "version": header.get("version"),
                    "kind": header.get("kind", "video"),
                    "title": header.get("title"),
                    "description": header.get("description"),
                    "params": [
                        {
                            "name": param["name"],
                            "type": param["type"],
                            "required": param.get("required", "default" not in param),
                        }
                        for param in template.get("params", [])
                    ],
                }
            )
        if not self.skipped_templates:
            return {"templates": listed}
        return {
            "templates": listed,
            "skipped": [
                {"file": skipped.file, "problem": skipped.problem}
                for skipped in self.skipped_templates
            ],
        }

    def template_data_schema(self, arguments: dict[str, Any]) -> Any:
        return _compose.data_schema(self.template(arguments["template"]))

    def bind_template(self, arguments: dict[str, Any]) -> Any:
        options: dict[str, Any] = {"templates": self.templates}
        if "theme" in arguments:
            options["theme"] = arguments["theme"]
        template = self.template(arguments["template"])
        return {"spec": _compose.bind(template, arguments.get("data", {}), **options)}

    def lint_template(self, arguments: dict[str, Any]) -> Any:
        template = self.template(arguments["template"])
        report = _compose.diagnose(
            template,
            kind="template",
            text=True,
            data=arguments.get("data"),
            templates=self.templates,
        )
        return _Diagnosed(_diagnosed(report))

    def compose_reference(self, arguments: dict[str, Any]) -> Any:
        if "node" in arguments:
            nodes = _node_types()
            if arguments["node"] not in nodes:
                raise ToolError(
                    f'no node type "{arguments["node"]}"; the types are {", ".join(nodes)}'
                )
            return _section("compose", arguments["node"])
        if "effect" in arguments:
            return _section("effects", arguments["effect"])
        if "definition" in arguments:
            return _section("compose", arguments["definition"], fallback="project")
        return {
            "groups": [
                {
                    "id": group["id"],
                    "title": group["title"],
                    "summary": group["summary"],
                    "definitions": [item["name"] for item in group["definitions"]],
                }
                for group in _topic("compose")
            ],
            "nodes": [
                {"type": name, "summary": _reference.entry("compose", name)["summary"]}
                for name in _node_types()
            ],
            "effects": _effect_names(),
            "templates": [template["template"]["id"] for template in self.all_templates()],
            "themes": list(_native.COMPOSE_THEMES),
            "note": "Pass `node` for one node type's section, `effect` for one built-in effect, "
            "transition or generator (its compose name, or its full id where a name is shared), "
            "and `definition` for a name a section refers to; each answers the section's "
            "Markdown and the names it refers to. A node may also be a template, "
            '`{"type": "<template id>", "with": {...data}}`.',
        }

    def project_reference(self, arguments: dict[str, Any]) -> Any:
        groups = _topic("project")
        if "definition" in arguments:
            return _section("project", arguments["definition"])
        if "group" in arguments:
            files = {group["id"]: group["file"] for group in groups}
            if arguments["group"] not in files:
                raise ToolError(
                    f'no group "{arguments["group"]}"; the groups are {", ".join(files)}'
                )
            return {"text": _reference.page(files[arguments["group"]])}
        return {
            "groups": [
                {
                    "id": group["id"],
                    "title": group["title"],
                    "summary": group["summary"],
                    "definitions": [
                        {"name": item["name"], "summary": item["summary"]}
                        for item in group["definitions"]
                    ],
                }
                for group in groups
            ],
            "note": "Pass `definition` for one definition's section of Markdown and the names it "
            "refers to, or `group` for a group's whole file.",
        }

    def check(self, arguments: dict[str, Any], state: CallState) -> Any:
        compiled = self.compiled(arguments, state)
        return {
            "summary": _summary(compiled.project, _end_ticks(compiled.project)),
            "warnings": [
                *compiled.warnings,
                *(_no_file(source) for source in _sources_without_a_file(compiled)),
            ],
            "assets": compiled.assets,
        }

    def describe_project(self, arguments: dict[str, Any]) -> Any:
        value = arguments["project"]
        fix = arguments.get("fix", False)
        if not isinstance(fix, bool):
            raise ToolError("fix is true or false")
        if isinstance(value, str):
            text = self.read_text(value, "project")
        elif isinstance(value, dict):
            text = json.dumps(value, ensure_ascii=False)
        else:
            raise ToolError("project is an object or the path of a JSON file holding one")
        report = diagnose_project(text, fix=fix, text=True)
        try:
            project = json.loads(report.get("fixed", text))
        except (ValueError, RecursionError):
            project = None
        described = project if isinstance(project, dict) else {}
        answer = _diagnosed(report, summary=_summary(described, _end_ticks(described)))
        if "fixed" in report:
            answer["fixed"] = project if project is not None else report["fixed"]
        return _Diagnosed(answer)

    def render_frame(self, arguments: dict[str, Any], state: CallState) -> Any:
        output = arguments.get("output")
        if output is not None:
            if not isinstance(output, str) or not output.lower().endswith(".png"):
                raise ToolError("output is the path of a .png file")
            output = self.writable(output)
        compiled = self.renderable(arguments, state)
        at = ticks(_ticks(arguments, "seconds") or 0)
        result = self.rendered(
            lambda: self.client().still(
                compiled,
                at,
                output,
                overwrite=arguments.get("overwrite", False),
                cancel=state.cancel,
            )
        )
        still = result["stills"][0]
        return _Image(
            Path(output).read_bytes() if output is not None else still["png"],
            {
                "output": still["output"],
                "seconds": still["frameTime"] / TICKS_PER_SECOND,
                "width": still["width"],
                "height": still["height"],
                "warnings": compiled.warnings,
            },
        )

    def render_video(self, arguments: dict[str, Any], state: CallState) -> Any:
        if not isinstance(arguments["output"], str):
            raise ToolError("output is the path of a video file")
        output = self.writable(arguments["output"])
        compiled = self.renderable(arguments, state)
        options: dict[str, Any] = {
            "overwrite": arguments.get("overwrite", False),
            "cancel": state.cancel,
            "on_progress": state.on_progress,
        }
        whole_end = _end_ticks(compiled.project)
        start = _ticks(arguments, "start") or 0
        end = _ticks(arguments, "end")
        if end is None:
            end = whole_end
        options["start_ticks"], options["end_ticks"] = start, end
        seconds = ((end or 0) - start) / TICKS_PER_SECOND
        if seconds > self.max_seconds:
            raise ToolError(
                f"the range is {seconds:g} s, more than --max-seconds {self.max_seconds:g}",
                {"limit": "max-seconds"},
            )
        result = self.rendered(lambda: self.client().export(compiled, output, **options))
        return {
            "output": result.get("output"),
            "summary": _summary(compiled.project, whole_end),
            "warnings": compiled.warnings,
            "renderer": result.get("renderer"),
        }

    def tools(self) -> list[Tool]:
        return [tool for tool in self._tools() if tool.read_only or not self.read_only]

    def _tools(self) -> list[Tool]:
        return [
            Tool(
                "templates",
                "List templates",
                "The templates a spec can use, with what each takes. A `video` template binds "
                "to a whole spec; a `node` template is one node of a spec. `skipped` names the "
                "template files that are broken and left out.",
                _object({}),
                self.list_templates,
            ),
            Tool(
                "template_data_schema",
                "Template data schema",
                "The JSON Schema of a template's data: its fields, their types and limits.",
                _object({"template": _TEMPLATE}, ["template"]),
                self.template_data_schema,
            ),
            Tool(
                "bind_template",
                "Bind a template",
                "A template filled in with its data, as a plain compose spec (or node). Fails "
                "naming the data field that does not fit.",
                _object(
                    {
                        "template": _TEMPLATE,
                        "data": _DATA,
                        "theme": {
                            "description": "A theme name or a theme object, replacing a video "
                            "template's.",
                            "type": ["string", "object"],
                        },
                    },
                    ["template"],
                ),
                self.bind_template,
            ),
            Tool(
                "lint_template",
                "Lint a template",
                "A template's problems as diagnostics, text first: unknown or unused "
                "parameters, literal media, colors or words that belong in its data, and "
                "whether it binds (to `data`, or to sample data).",
                _object({"template": _TEMPLATE, "data": _DATA}, ["template"]),
                self.lint_template,
            ),
            Tool(
                "compose_reference",
                "Compose reference",
                "The compose spec's reference, a section at a time. No arguments: its groups "
                "and the node types, effects, templates and themes. `node`: one node type's "
                "section. `effect`: one built-in effect's, transition's or generator's "
                "parameters. `definition`: a name a section refers to.",
                _object(
                    {
                        "node": {"type": "string", "description": "A node type, such as `box`."},
                        "effect": {
                            "type": "string",
                            "description": "An effect's compose name, such as `gaussian-blur`, "
                            "or its full id.",
                        },
                        "definition": {
                            "type": "string",
                            "description": "A name a section refers to, such as `Motion`.",
                        },
                    }
                ),
                self.compose_reference,
            ),
            Tool(
                "project_reference",
                "Project reference",
                "The project document's reference (the engine's format, not a compose spec), a "
                "section at a time. No arguments: its groups and their definitions. "
                "`definition`: one definition's section. `group`: a group's whole file.",
                _object(
                    {
                        "definition": {
                            "type": "string",
                            "description": "A definition name, such as `Clip`.",
                        },
                        "group": {"type": "string", "description": "A group id, such as `text`."},
                    }
                ),
                self.project_reference,
            ),
            Tool(
                "check",
                "Check a spec",
                "Compiles a spec (or a template with its data) without rendering: its size, "
                "length, tracks and media, and what the compiler could not do as asked. Reads "
                "the media the spec names. A spec that does not compile is answered with its "
                "diagnostics, text first.",
                _object(_SOURCE),
                self.check,
                takes_state=True,
            ),
            Tool(
                "describe_project",
                "Describe a project",
                "Summarizes an alpha2 project document (the engine's format, not a compose "
                "spec) and diagnoses it: every problem, each with a code, a path and, where it "
                "can be known, help and a fix, as text first; likely mistakes in a valid one "
                "are warnings. A file that is not quite JSON is read as far as it can be.",
                _object(
                    {
                        "project": {
                            "description": "A project document, or the path of a JSON file "
                            "holding one.",
                            "type": ["object", "string"],
                        },
                        "fix": {
                            "type": "boolean",
                            "description": "Apply every certain fix and diagnose the result, "
                            "answered as `fixed`. Default false.",
                        },
                    },
                    ["project"],
                ),
                self.describe_project,
            ),
            Tool(
                "render_frame",
                "Render a frame",
                "Renders one frame of a spec (or a template with its data) and returns it as a "
                "PNG image, to see the result before rendering the video. With `output` it also "
                "writes the PNG there, replacing an existing file only with `overwrite`.",
                _object(
                    {
                        **_SOURCE,
                        "seconds": {"type": "number", "minimum": 0, "description": "Default 0."},
                        "output": {
                            "type": "string",
                            "description": "Where to keep the PNG. Default: only returned.",
                        },
                        "overwrite": {
                            "type": "boolean",
                            "description": "Replace a file at `output`. Default false.",
                        },
                    }
                ),
                self.render_frame,
                read_only=False,
                takes_state=True,
            ),
            Tool(
                "render_video",
                "Render a video",
                "Renders a spec (or a template with its data) to a video file: MP4, MOV, "
                "Matroska or WebM by the output's extension. Writes `output`, replacing an "
                "existing file only with `overwrite`.",
                _object(
                    {
                        **_SOURCE,
                        "output": {"type": "string", "description": "The video file to write."},
                        "start": {"type": "number", "minimum": 0, "description": "Seconds."},
                        "end": {"type": "number", "minimum": 0, "description": "Seconds."},
                        "overwrite": {
                            "type": "boolean",
                            "description": "Replace a file at `output`. Default false.",
                        },
                    },
                    ["output"],
                ),
                self.render_video,
                read_only=False,
                takes_state=True,
            ),
        ]


@dataclass
class _Image:
    png: bytes
    details: dict[str, Any]


def _content(result: Any, structured: bool) -> dict[str, Any]:
    if isinstance(result, _Diagnosed):
        rest = {key: value for key, value in result.result.items() if key != "text"}
        diagnosed: dict[str, Any] = {
            "content": [
                {"type": "text", "text": result.result["text"]},
                {
                    "type": "text",
                    "text": json.dumps(rest, ensure_ascii=False, separators=(",", ":")),
                },
            ],
            "isError": False,
        }
        if structured:
            diagnosed["structuredContent"] = result.result
        return diagnosed
    if isinstance(result, _Image):
        answer: dict[str, Any] = {
            "content": [
                {
                    "type": "image",
                    "data": base64.b64encode(result.png).decode(),
                    "mimeType": "image/png",
                },
                {
                    "type": "text",
                    "text": json.dumps(result.details, ensure_ascii=False, separators=(",", ":")),
                },
            ],
            "isError": False,
        }
        if structured:
            answer["structuredContent"] = result.details
        return answer
    answer = {
        "content": [
            {"type": "text", "text": json.dumps(result, ensure_ascii=False, separators=(",", ":"))}
        ],
        "isError": False,
    }
    if structured and isinstance(result, dict):
        answer["structuredContent"] = result
    return answer


def _failure(message: str, details: Mapping[str, Any], structured: bool) -> dict[str, Any]:
    answer: dict[str, Any] = {"content": [{"type": "text", "text": message}], "isError": True}
    if structured and details:
        answer["structuredContent"] = dict(details)
    return answer


_JSON_TYPES: dict[str, tuple[str, Callable[[Any], bool]]] = {
    "object": ("an object", lambda value: isinstance(value, dict)),
    "array": ("a list", lambda value: isinstance(value, list)),
    "string": ("a string", lambda value: isinstance(value, str)),
    "number": (
        "a number",
        lambda value: isinstance(value, (int, float)) and not isinstance(value, bool),
    ),
    "integer": (
        "a whole number",
        lambda value: isinstance(value, int) and not isinstance(value, bool),
    ),
    "boolean": ("true or false", lambda value: isinstance(value, bool)),
    "null": ("null", lambda value: value is None),
}


def _check_arguments(tool: Tool, arguments: dict[str, Any]) -> None:
    properties = tool.input_schema.get("properties", {})
    for name, value in arguments.items():
        if name not in properties:
            raise ToolError(f"{name} is not an argument of {tool.name}")
        declared = properties[name].get("type")
        if declared is None:
            continue
        kinds = [declared] if isinstance(declared, str) else list(declared)
        if not any(_JSON_TYPES[kind][1](value) for kind in kinds):
            raise ToolError(f"{name} is {' or '.join(_JSON_TYPES[kind][0] for kind in kinds)}")
    for name in tool.input_schema.get("required", ()):
        if name not in arguments:
            raise ToolError(f"missing argument '{name}'")


def _call(
    tool: Tool, arguments: dict[str, Any], structured: bool, state: CallState
) -> dict[str, Any]:
    try:
        _check_arguments(tool, arguments)
        result = tool.run(arguments, state) if tool.takes_state else tool.run(arguments)
        return _content(result, structured)
    except ToolError as error:
        return _failure(str(error), error.details, structured)
    except Alpha2ComposeError as error:
        return _failure(str(error), {"path": error.path, "problem": error.problem}, structured)
    except Alpha2HostError as error:
        return _failure(f"{error.code}: {error}", {"code": error.code}, structured)
    except Alpha2InternalError as error:
        return _failure(f"INTERNAL: {error}", {"code": "INTERNAL"}, structured)
    except (ValueError, TypeError, OSError) as error:
        return _failure(str(error), {}, structured)
    except BaseException as error:  # noqa: BLE001 - every tool call gets an answer
        return _failure(f"{type(error).__name__}: {error}", {"code": "INTERNAL"}, structured)


class _Outbox:
    def __init__(self, writer: IO[bytes]) -> None:
        self._writer = writer
        self._lock = threading.Lock()
        self.error: OSError | ValueError | None = None
        self.on_failure: Callable[[], None] = lambda: None

    def send(self, message: dict[str, Any]) -> None:
        self._write(_encoded(message) + b"\n")

    def send_batch(self, messages: list[dict[str, Any]]) -> None:
        self._write(b"[" + b",".join(map(_encoded, messages)) + b"]\n")

    def _write(self, line: bytes) -> None:
        with self._lock:
            if self.error is not None:
                return
            try:
                self._writer.write(line)
                self._writer.flush()
                return
            except (OSError, ValueError) as error:
                self.error = error
        self.on_failure()


class _Batch:
    def __init__(self, outbox: _Outbox) -> None:
        self._outbox = outbox
        self._lock = threading.Lock()
        self._holders = 1
        self._replies: list[dict[str, Any]] = []

    def add(self, reply: dict[str, Any]) -> None:
        with self._lock:
            self._replies.append(reply)

    def hold(self) -> None:
        with self._lock:
            self._holders += 1

    def release(self) -> None:
        with self._lock:
            self._holders -= 1
            complete = self._holders == 0
        if complete and self._replies:
            self._outbox.send_batch(self._replies)


@dataclass(frozen=True, eq=False)
class _ToolCall:
    id: int | str
    tool: Tool
    arguments: dict[str, Any]
    structured: bool
    state: CallState
    batch: _Batch | None


class _Calls:
    def __init__(self, outbox: _Outbox) -> None:
        self._outbox = outbox
        outbox.on_failure = self.cancel_all
        self._queue: queue.SimpleQueue[_ToolCall | None] = queue.SimpleQueue()
        self._lock = threading.Lock()
        self._unanswered: dict[int | str, _ToolCall] = {}
        self._worker = threading.Thread(target=self._work, daemon=True)
        self._worker.start()

    def accept(self, call: _ToolCall) -> bool:
        with self._lock:
            if call.id in self._unanswered:
                return False
            self._unanswered[call.id] = call
        if call.batch is not None:
            call.batch.hold()
        self._queue.put(call)
        return True

    def cancel(self, request_id: object) -> None:
        if not _is_request_id(request_id):
            return
        with self._lock:
            call = self._unanswered.pop(request_id, None)
        if call is not None:
            self._drop(call)

    def cancel_all(self) -> None:
        with self._lock:
            calls = list(self._unanswered.values())
            self._unanswered.clear()
        for call in calls:
            self._drop(call)

    @staticmethod
    def _drop(call: _ToolCall) -> None:
        call.state.cancel.set()
        if call.batch is not None:
            call.batch.release()

    def finish(self) -> None:
        self._queue.put(None)
        while self._worker.is_alive():
            self._worker.join(_INTERRUPTIBLE_WAIT_SECONDS)

    def _work(self) -> None:
        while (call := self._queue.get()) is not None:
            if call.state.cancel.is_set():
                continue
            answer = _call(call.tool, call.arguments, call.structured, call.state)
            with self._lock:
                answered = self._unanswered.get(call.id) is call
                if answered:
                    del self._unanswered[call.id]
            if not answered:
                continue
            reply = _result(call.id, answer)
            if call.batch is None:
                self._outbox.send(reply)
            else:
                call.batch.add(reply)
                call.batch.release()


# CPython on Windows: Ctrl-C interrupts only a wait with a timeout.
_INTERRUPTIBLE_WAIT_SECONDS = 0.1

_PROGRESS_INTERVAL_SECONDS = 0.1


def _is_request_id(value: object) -> TypeGuard[int | str]:
    return isinstance(value, (int, str)) and not isinstance(value, bool)


def _progress_sender(
    outbox: _Outbox, token: object, cancel: threading.Event
) -> Callable[[ExportProgress], None] | None:
    """MCP requires the progress value to rise."""
    if not isinstance(token, (str, int, float)) or isinstance(token, bool):
        return None
    sent, sent_at = -1, -math.inf

    def send(progress: ExportProgress) -> None:
        nonlocal sent, sent_at
        now = time.monotonic()
        done, total = progress.completed, progress.total
        if progress.phase != "frames" or done <= sent or cancel.is_set():
            return
        if done < total and now - sent_at < _PROGRESS_INTERVAL_SECONDS:
            return
        sent, sent_at = done, now
        params = {"progressToken": token, "progress": done, "total": total}
        outbox.send({"jsonrpc": "2.0", "method": "notifications/progress", "params": params})

    return send


class _Protocol:
    def __init__(self, server: Server, outbox: _Outbox, calls: _Calls) -> None:
        self.server = server
        self.outbox = outbox
        self.calls = calls
        self.tools = {tool.name: tool for tool in server.tools()}
        self.version = PROTOCOL_VERSIONS[0]

    def answer(self, message: Any, batch: _Batch | None = None) -> dict[str, Any] | None:
        if not isinstance(message, dict) or message.get("jsonrpc") != "2.0":
            return _error(None, -32600, "a message is a JSON-RPC 2.0 object")
        method = message.get("method")
        params = message.get("params") or {}
        if "id" not in message:
            if method == "notifications/cancelled" and isinstance(params, dict):
                self.calls.cancel(params.get("requestId"))
            return None
        request_id = message["id"]
        if not isinstance(method, str) or not isinstance(params, dict):
            return _error(request_id, -32600, "a request has a method and object params")
        if method == "initialize":
            if batch is not None:
                return _error(request_id, -32600, "initialize is sent alone, not in a batch")
            asked = params.get("protocolVersion")
            self.version = asked if asked in PROTOCOL_VERSIONS else PROTOCOL_VERSIONS[0]
            return _result(
                request_id,
                {
                    "protocolVersion": self.version,
                    "capabilities": {"tools": {"listChanged": False}},
                    "serverInfo": {"name": "alpha2", "version": _version()},
                    "instructions": INSTRUCTIONS,
                },
            )
        if method == "ping":
            return _result(request_id, {})
        if method == "tools/list":
            return _result(request_id, {"tools": [tool.listing() for tool in self.tools.values()]})
        if method == "tools/call":
            name = params.get("name")
            if not isinstance(name, str):
                return _error(request_id, -32602, "name is the name of a tool")
            tool = self.tools.get(name)
            if tool is None:
                return _error(request_id, -32602, f"unknown tool {name!r}")
            arguments = params.get("arguments") or {}
            if not isinstance(arguments, dict):
                return _error(request_id, -32602, "arguments is an object")
            if not _is_request_id(request_id):
                return _error(request_id, -32600, "the id of a tool call is a string or an integer")
            cancel = threading.Event()
            token = _get(params.get("_meta"), "progressToken", object)
            state = CallState(cancel, _progress_sender(self.outbox, token, cancel))
            structured = self.version >= _STRUCTURED_SINCE
            if self.calls.accept(_ToolCall(request_id, tool, arguments, structured, state, batch)):
                return None
            return _error(request_id, -32600, "a call with this id has not been answered yet")
        return _error(request_id, -32601, f"unknown method {method!r}")


def _version() -> str:
    from importlib.metadata import PackageNotFoundError, version

    try:
        return version("alpha2")
    except PackageNotFoundError:
        return "0"


def _result(request_id: Any, result: Any) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "result": result}


def _error(request_id: Any, code: int, message: str) -> dict[str, Any]:
    return {"jsonrpc": "2.0", "id": request_id, "error": {"code": code, "message": message}}


def serve(server: Server, reader: IO[bytes] | None = None, writer: IO[bytes] | None = None) -> None:
    """Answers MCP messages, one JSON object per line, until the input ends."""
    reader = reader or sys.stdin.buffer
    writer = writer or sys.stdout.buffer
    outbox = _Outbox(writer)
    calls = _Calls(outbox)
    protocol = _Protocol(server, outbox, calls)
    try:
        try:
            for line in reader:
                if line.strip():
                    _receive(protocol, line)
                if outbox.error is not None:
                    raise outbox.error
            calls.finish()
            if outbox.error is not None:
                raise outbox.error
        except BaseException:
            calls.cancel_all()
            calls.finish()
            raise
    finally:
        server.close()


_DEEPEST = 128

_NESTING = re.compile(rb'"(?:[^"\\]++|\\.)*+"|[\[\]{}]')


def _nested_too_deep(line: bytes) -> bool:
    if line.count(b"[") + line.count(b"{") <= _DEEPEST:
        return False
    depth = 0
    for token in _NESTING.finditer(line):
        bracket = token[0]
        if bracket in (b"[", b"{"):
            depth += 1
            if depth > _DEEPEST:
                return True
        elif bracket in (b"]", b"}"):
            depth -= 1
    return False


def _receive(protocol: _Protocol, line: bytes) -> None:
    outbox = protocol.outbox
    if _nested_too_deep(line):
        outbox.send(_error(None, -32700, f"nested deeper than {_DEEPEST}"))
        return
    try:
        message = json.loads(line)
    except (KeyboardInterrupt, SystemExit, GeneratorExit):
        raise
    except BaseException:  # noqa: BLE001 - also not UTF-8
        outbox.send(_error(None, -32700, "not JSON"))
        return
    if not isinstance(message, list):
        reply = _reply(protocol, message)
        if reply is not None:
            outbox.send(reply)
    elif protocol.version != _BATCH_VERSION:
        problem = f"MCP {protocol.version} has no batches; send each message on a line of its own"
        outbox.send(_error(None, -32600, problem))
    elif not message:
        outbox.send(_error(None, -32600, "a batch has at least one message"))
    else:
        batch = _Batch(outbox)
        for member in message:
            reply = _reply(protocol, member, batch)
            if reply is not None:
                batch.add(reply)
        batch.release()


def _reply(protocol: _Protocol, message: Any, batch: _Batch | None = None) -> dict[str, Any] | None:
    try:
        return protocol.answer(message, batch)
    except (KeyboardInterrupt, SystemExit, GeneratorExit):
        raise
    except BaseException as error:  # noqa: BLE001 - every request gets a reply
        if not isinstance(message, dict) or "id" not in message:
            return None
        return _error(message["id"], -32603, f"{type(error).__name__}: {error}")


def _encoded(reply: dict[str, Any]) -> bytes:
    try:
        return json.dumps(reply, ensure_ascii=False).encode()
    except UnicodeEncodeError:
        # A lone surrogate has no UTF-8 form; an escape carries it.
        pass
    except (KeyboardInterrupt, SystemExit, GeneratorExit):
        raise
    except BaseException as error:  # noqa: BLE001 - every request gets a reply
        reply = _error(reply.get("id"), -32603, f"the reply cannot be written: {error}")
    try:
        return json.dumps(reply).encode()
    except (ValueError, TypeError, RecursionError):
        return json.dumps(_error(None, -32603, "the reply cannot be written")).encode()


@dataclass(frozen=True)
class SkippedTemplate:
    """A file of a template directory that the server leaves out."""

    file: str
    problem: str


class LoadedTemplates(NamedTuple):
    """What :func:`load_templates` found."""

    templates: list[dict[str, Any]]
    skipped: list[SkippedTemplate]


def load_templates(directories: Sequence[str]) -> LoadedTemplates:
    """The template documents (``*.json`` with a ``template`` header) in ``directories``. A file
    that is not JSON, a template that cannot be used and one whose id an earlier file has are
    skipped; literal colors, files and words are left to ``lint_template``."""
    found: dict[str, dict[str, Any]] = {}
    problems: dict[str, str] = {}
    for directory in directories:
        for path in sorted(map(str, Path(directory).glob("*.json"))):
            try:
                document = _read_json(path, "template")
            except ToolError as error:
                problems[path] = str(error)
                continue
            if isinstance(document, dict) and isinstance(document.get("template"), dict):
                found[path] = document
    sound: dict[str, dict[str, Any]] = {}
    undecided = list(found)
    while undecided:
        decided = [path for path in undecided if _decided(path, found[path], sound, problems)]
        if not decided:
            break
        undecided = [path for path in undecided if path not in decided]
    return LoadedTemplates(
        [document for path, document in found.items() if path in sound],
        [SkippedTemplate(path, problem) for path, problem in sorted(problems.items())],
    )


def _decided(
    path: str,
    template: dict[str, Any],
    sound: dict[str, dict[str, Any]],
    problems: dict[str, str],
) -> bool:
    report = _compose.diagnose(template, kind="template", templates=list(sound.values()))
    faults = (
        item for item in report["diagnostics"] if item["severity"] == "error" and item["level"] == 1
    )
    error = next(faults, None)
    if error is not None:
        problems[path] = f"{error['path']}: {error['message']}"
        return False
    problems.pop(path, None)
    template_id = template["template"]["id"]
    for other, known in sound.items():
        if known["template"]["id"] == template_id:
            problems[path] = f'the template id "{template_id}" is already that of {other}'
            return True
    sound[path] = template
    return True
