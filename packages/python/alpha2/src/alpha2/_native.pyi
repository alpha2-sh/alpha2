"""The compiled part of the package (crates/python): the engine's own answers."""

__version__: str
SCHEMA_VERSION: int
MAX_PROJECT_JSON_BYTES: int
TICKS_PER_SECOND: int
COMPOSE_VERSION: int
COMPOSE_THEMES: list[str]

class InternalError(RuntimeError):
    """An engine defect (a Rust panic) inside a native call, with the panic message.

    Every function and method here raises it for a panic; a :class:`TextMeasurer` whose call
    panicked raises it again on every later call.
    """

    code: str
    """Always ``INTERNAL``."""

def validate_project_json(json: str) -> list[str]:
    """Why the engine refuses a project document (JSON text), one ``path: message`` line per
    error: empty when it is valid."""

def diagnose_project_json(json: str, options: str) -> str:
    """Every problem in a project document given as text, as the diagnostics report's JSON.
    ``options`` is JSON ``{fix?, text?, excerpt?, limit?}``.

    Raises ValueError for options that do not parse.
    """

def diagnose_plugin_manifest_json(json: str, options: str = "{}") -> str:
    """Every problem in a plugin manifest given as text, as the diagnostics report's JSON.
    ``options`` is JSON ``{fix?, text?, excerpt?, limit?}``.

    Raises ValueError for options that do not parse.
    """

def project_end_ticks(json: str) -> int | None:
    """Where a whole-project export ends, in ticks, or None for a timeline that shows nothing.

    Raises ValueError for a document that is not a valid project.
    """

def lint_project_json(json: str) -> str:
    """A valid project's non-fatal diagnostics, as a JSON array of issues.

    Raises ValueError for a document that is not a valid project.
    """

def resolve_export_format(
    container: str | None = None,
    extension: str | None = None,
    video_codec: str | None = None,
    audio_codec: str | None = None,
    include_video: bool = True,
    include_audio: bool = True,
) -> tuple[str, str | None, str]:
    """An export's container, video codec and audio codec, as the host resolves them. The video
    codec is None for an export without video.

    Raises ValueError with the engine's message for a request it refuses.
    """

def resolve_pixels(
    video_codec: str,
    container: str,
    bit_depth: int | None = None,
    alpha: bool = False,
) -> str:
    """The FFmpeg pixel format ``video_codec`` writes in ``container``, as the host resolves it.

    Raises ValueError with the engine's message for pictures the codec cannot write.
    """

def apply_edit(project: str, request: str) -> tuple[str, str]:
    """An edit operation applied to a project, both JSON text, as ``(project, report)`` in the
    engine's canonical JSON text.

    Raises ValueError(message, code, refusal) for an invalid project or request, or a refusal.
    """

def compose_requirements(spec: str) -> str:
    """The files a compose spec (JSON text) names, as JSON text: ``{"media", "texts"}``.

    Raises ValueError(message, path, problem) for a spec that does not parse.
    """

def compose_media_facts(fingerprint: str) -> str:
    """A file's compose facts (JSON text) from a host's fingerprint of it (JSON text)."""

def compose(spec: str, facts: str, fonts: list[bytes]) -> str:
    """A compose spec compiled with facts about its files and the export's font files, as JSON
    text: ``{"project", "assets", "loudness", "warnings"}``.

    Raises ValueError(message, path, problem) for a spec that does not compile.
    """

COMPOSE_TEMPLATES: str
"""The 1st-party ``alpha2/`` templates, as a JSON list."""

def compose_core_schema() -> str:
    """The compose schema without engine nodes, as JSON."""

def schema_file(path: str) -> str:
    """A file of the engine's ``schema/`` directory by its path there, such as
    ``reference/index.json``.

    Raises KeyError for a path the directory does not have.
    """

def schema_files() -> list[str]:
    """The paths of every file of the engine's ``schema/`` directory, in order."""

def compose_bind(document: str, data: str, options: str) -> str:
    """A template (JSON text) bound to its data, or a spec with its template nodes expanded, as
    JSON text. ``options`` is ``{"theme"?, "templates"?}``.

    Raises ValueError(message, path, problem) for a template or data that does not bind.
    """

def compose_data_schema(template: str) -> str:
    """A template's data as a JSON Schema, as JSON text.

    Raises ValueError(message, path, problem) for a template that does not parse.
    """

def compose_lint(template: str, data: str, options: str) -> str:
    """A template's problems, with ``data`` when not empty, as a JSON list of diagnostics (codes
    ``template.*``).

    Raises ValueError for text that is not JSON.
    """

def compose_diagnose(document: str, text: str, options: str, fonts: list[bytes]) -> str:
    """Every problem in a compose spec or template (``document``) given as text, as the
    diagnostics report's JSON. ``options`` is the JSON of its options; ``fonts`` measure a spec's
    text that must fit.

    Raises ValueError(message, path, problem) for an unknown kind or options that do not parse.
    """

class TextMeasurer:
    """A text and layout measurer over the export's font files, registered as the host registers
    them (every face of a collection, in order)."""

    def __init__(self, fonts: list[str]) -> None:
        """Raises FileNotFoundError naming a missing file, OSError for another read failure and
        ValueError naming a file with no face drawn."""

    def text(self, generator: str, width: int, height: int) -> str:
        """Where a text generator (JSON text) lies on a canvas, as JSON text
        ``{layout, content, ink, lineCount, baselines}``. Raises ValueError for one it refuses."""

    def text_layout(self, generator: str, width: int, height: int) -> str:
        """Where each line, word and cluster of a text generator (JSON text) lies on a canvas,
        ranges in code points, as JSON text ``{fontSize, layout, lines, words, clusters}``. Raises
        ValueError for one it refuses."""

    def layout(
        self,
        generator: str,
        width: int,
        height: int,
        time: int,
        canvas: tuple[int, int] | None = None,
    ) -> str:
        """Where each node of a layout generator (JSON text) lies on a picture at picture time
        ``time`` (ticks), as JSON text ``{nodes}``. Raises ValueError for one it refuses."""
