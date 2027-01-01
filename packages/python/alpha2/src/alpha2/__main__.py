"""``python -m alpha2``: install the host, and render, inspect or diagnose from the command line."""

from __future__ import annotations

import argparse
import json
import os
import re
import signal
import sys
import warnings
from collections.abc import Sequence
from typing import Any

from ._output import OutputExistsError, output_file, write_output
from ._text import UserTextError, parse_user_json, read_user_text
from .builder import TICKS_PER_SECOND
from .client import ExportProgress, HostClient
from .errors import Alpha2HostError, Alpha2HostInstallError
from .install import (
    OPENH264_LICENSE_URL,
    OpenH264InstallResult,
    install_host,
    install_openh264,
)
from .results import AudioExportResult, ExportResult

_TERMINAL_COMMANDS = re.compile(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]")


def _report(message: str) -> None:
    clean = _TERMINAL_COMMANDS.sub(lambda found: f"\\u{ord(found[0]):04x}", message)
    print(clean.replace("\n", "\n  "), file=sys.stderr)


def _install(arguments: argparse.Namespace) -> int:
    what = "OpenH264" if arguments.openh264 else "alpha2-host"
    shown = -1

    def progress(received: int, total: int | None) -> None:
        nonlocal shown
        if not sys.stderr.isatty() or total is None:
            return
        percent = received * 100 // total
        if percent != shown:
            shown = percent
            sys.stderr.write(f"\rdownloading {what} {percent}%")

    try:
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always", RuntimeWarning)
            result = (
                install_openh264(force=arguments.force, on_progress=progress)
                if arguments.openh264
                else install_host(force=arguments.force, on_progress=progress)
            )
    except Alpha2HostInstallError as error:
        if shown >= 0:
            sys.stderr.write("\n")
        _report(f"python -m alpha2 install: {error}")
        return 1
    if shown >= 0:
        sys.stderr.write("\n")
    for warning in caught:
        _report(f"python -m alpha2 install: {warning.message}")
    if isinstance(result, OpenH264InstallResult):
        print(
            f"installed OpenH264 {result.version}: {result.library_path}"
            if result.downloaded
            else f"already installed: {result.library_path}"
        )
        # Cisco's licence asks for its notice wherever the user controls the codec.
        print(result.notice)
        print(f"It is Cisco's binary, under Cisco's terms: {OPENH264_LICENSE_URL}")
        print(
            "alpha2-host uses it for H.264 when no hardware encoder is available; "
            "set ALPHA2_OPENH264=0 to turn it off."
        )
        return 0
    checked = (
        "the SHA-256 this package pins"
        if result.verified_by == "release-pin"
        else "the release's checksums.sha256"
    )
    print(
        f"installed {result.host_path} (checked against {checked})"
        if result.downloaded
        else f"already installed: {result.host_path}"
    )
    return 0


def _pairs(values: Sequence[str], flag: str) -> dict[str, str]:
    pairs: dict[str, str] = {}
    for value in values:
        key, separator, path = value.partition("=")
        if not separator or not key or not path:
            raise SystemExit(f"python -m alpha2: {flag} takes <id>=<path>, not {value}")
        pairs[key] = path
    return pairs


class _Ended(Exception):
    def __init__(self, exit_code: int, message: str) -> None:
        super().__init__(message)
        self.exit_code = exit_code


def _read_project(path: str, command: str) -> Any:
    try:
        text = read_user_text(path, "project file")
        return parse_user_json(text, f"project file {path}")
    except OSError as error:
        raise _Ended(
            1, f"python -m alpha2 {command}: IO_ERROR: cannot read the project file {path}: {error}"
        ) from None
    except UserTextError as error:
        raise _Ended(1, f"python -m alpha2 {command}: INVALID_INPUT: {error}") from None


def _export(arguments: argparse.Namespace) -> int:
    project = _read_project(arguments.project, "export")
    if arguments.no_video:
        video_only = [
            flag
            for flag, given in (
                ("--no-audio", arguments.no_audio),
                ("--video-codec", arguments.video_codec is not None),
                ("--video-quality", arguments.video_quality is not None),
                ("--font", bool(arguments.font)),
            )
            if given
        ]
        if video_only:
            _report(
                f"python -m alpha2 export: INVALID_INPUT: {video_only[0]} does not go with"
                " --no-video, which writes the export's audio alone"
            )
            return 1
    shown = -1

    def progress(report: ExportProgress) -> None:
        nonlocal shown
        if not sys.stderr.isatty() or report.total == 0:
            return
        percent = report.completed * 100 // report.total
        if percent != shown:
            shown = percent
            sys.stderr.write(f"\rexporting {percent}%")

    result: ExportResult | AudioExportResult
    try:
        client = HostClient(host_path=arguments.host)
        if arguments.no_video:
            result = client.export_audio(
                project,
                arguments.output,
                assets=_pairs(arguments.asset, "--asset"),
                end_ticks=arguments.end_ticks,
                start_ticks=arguments.start_ticks,
                overwrite=arguments.overwrite,
                on_progress=progress,
            )
        else:
            result = client.export(
                project,
                arguments.output,
                assets=_pairs(arguments.asset, "--asset"),
                fonts=arguments.font,
                end_ticks=arguments.end_ticks,
                start_ticks=arguments.start_ticks,
                include_audio=not arguments.no_audio,
                video_codec=arguments.video_codec,
                video_quality=arguments.video_quality,
                overwrite=arguments.overwrite,
                on_progress=progress,
            )
    except Alpha2HostError as error:
        if shown >= 0:
            sys.stderr.write("\n")
        _report(f"python -m alpha2 export: {error.code}: {error}")
        return 1
    if shown >= 0:
        sys.stderr.write("\n")
    if arguments.json:
        print(json.dumps(result, indent=2))
    else:
        print(f"wrote {arguments.output} ({result['frames']} frames, {result['renderMs']} ms)")
    return 0


def _still(arguments: argparse.Namespace) -> int:
    project = _read_project(arguments.project, "still")
    try:
        result = HostClient(host_path=arguments.host).still(
            project,
            arguments.at,
            arguments.output,
            assets=_pairs(arguments.asset, "--asset"),
            fonts=arguments.font,
            size=tuple(arguments.size) if arguments.size else None,
            overwrite=arguments.overwrite,
        )
    except Alpha2HostError as error:
        _report(f"python -m alpha2 still: {error.code}: {error}")
        return 1
    if arguments.json:
        print(json.dumps(result, indent=2))
    else:
        frame = result["stills"][0]
        print(
            f"wrote {frame['output']} ({frame['width']}x{frame['height']}, "
            f"frame at {frame['frameTime'] / TICKS_PER_SECOND:g} s)"
        )
    return 0


def _capabilities(arguments: argparse.Namespace) -> int:
    try:
        report = HostClient(host_path=arguments.host).capabilities()
    except Alpha2HostError as error:
        _report(f"python -m alpha2 capabilities: {error.code}: {error}")
        return 1
    print(json.dumps(report, indent=2))
    return 0


_DIAGNOSE_FAILED = 2


def _diagnose(arguments: argparse.Namespace) -> int:
    from . import compose
    from .diagnostics import Report, diagnose_plugin_manifest, diagnose_project, document_kind

    command = "python -m alpha2 diagnose"
    if arguments.output is not None and not arguments.fix:
        _report(f"{command}: --output writes the fixed document; add --fix")
        return _DIAGNOSE_FAILED
    if arguments.overwrite and arguments.output is None:
        _report(f"{command}: --overwrite lets --output replace a file; add --output")
        return _DIAGNOSE_FAILED
    try:
        text = read_user_text(arguments.file, "document")
        facts = (
            None
            if arguments.facts is None
            else parse_user_json(
                read_user_text(arguments.facts, "facts file"), f"facts file {arguments.facts}"
            )
        )
        output = (
            None
            if arguments.output is None
            else output_file(arguments.output, arguments.file, overwrite=arguments.overwrite)
        )
    except OutputExistsError as error:
        _report(f"{command}: {error}")
        return _DIAGNOSE_FAILED
    except OSError as error:
        _report(f"{command}: IO_ERROR: {error}")
        return _DIAGNOSE_FAILED
    except UserTextError as error:
        _report(f"{command}: INVALID_INPUT: {error}")
        return _DIAGNOSE_FAILED
    kind = arguments.kind or document_kind(text)
    if kind != "spec" and (facts is not None or arguments.font):
        _report(f"{command}: --facts and --font are a spec's")
        return _DIAGNOSE_FAILED
    options: dict[str, Any] = {
        "fix": arguments.fix,
        "text": not arguments.json,
        "limit": arguments.limit,
    }
    report: Report
    try:
        if kind == "project":
            report = diagnose_project(text, **options)
        elif kind == "plugin_manifest":
            report = diagnose_plugin_manifest(text, **options)
        elif kind == "spec":
            report = compose.diagnose(
                text, kind="spec", facts=facts, fonts=arguments.font, **options
            )
        else:
            report = compose.diagnose(text, kind="template", **options)
    except (ValueError, OSError) as error:
        _report(f"{command}: INVALID_INPUT: {error}")
        return _DIAGNOSE_FAILED
    if arguments.json:
        print(json.dumps(report, indent=2))
    else:
        print(report.get("text", ""), end="")
    if output is not None:
        try:
            write_output(output, report.get("fixed", text))
        except OSError as error:
            _report(f"{command}: IO_ERROR: cannot write {arguments.output}: {error}")
            return _DIAGNOSE_FAILED
    errors = any(diagnostic["severity"] == "error" for diagnostic in report["diagnostics"])
    return 1 if errors or not report["valid"] else 0


def _mcp(arguments: argparse.Namespace) -> int:
    from .mcp import Server, load_templates, serve

    loaded = load_templates(arguments.templates)
    for skipped in loaded.skipped:
        _report(f"python -m alpha2 mcp: left out {skipped.file}: {skipped.problem}")
    serve(
        Server(
            templates=loaded.templates,
            skipped_templates=loaded.skipped,
            fonts=list(arguments.font),
            host_path=arguments.host,
            roots=arguments.root or [os.getcwd()],
            read_only=arguments.read_only,
            max_seconds=arguments.max_seconds,
            max_pixels=arguments.max_pixels,
        )
    )
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    # Escape paths the output encoding cannot spell instead of failing after the work is done.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(errors="backslashreplace")
    parser = argparse.ArgumentParser(prog="python -m alpha2", description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    install = commands.add_parser(
        "install",
        help="download alpha2-host for this version and platform into the shared cache",
        description="Downloads alpha2-host for this package's version and platform into the "
        "cache (ALPHA2_HOST_CACHE_DIR, else the platform's cache directory), shared with "
        "@alpha2-sh/node.",
    )
    install.add_argument(
        "--openh264",
        action="store_true",
        help="download Cisco's OpenH264 library instead, the software H.264 encoder "
        "alpha2-host loads when no hardware encoder is available",
    )
    install.add_argument(
        "--force", action="store_true", help="download and unpack again when already installed"
    )
    install.set_defaults(run=_install)

    export = commands.add_parser("export", help="render a project JSON file")
    export.add_argument("project", help="the project.v1 JSON file")
    export.add_argument("output", help="the file to write (.mp4, .m4v, .mov, .mkv or .webm)")
    export.add_argument("--asset", action="append", default=[], metavar="ID=PATH")
    export.add_argument("--font", action="append", default=[], metavar="PATH")
    export.add_argument("--start-ticks", type=int, default=0)
    export.add_argument("--end-ticks", type=int, help="default: where the project ends")
    export.add_argument("--no-audio", action="store_true")
    export.add_argument(
        "--no-video",
        action="store_true",
        help="write the mix alone, to .wav, .m4a, .mp4, .mov, .mkv or .webm",
    )
    export.add_argument("--video-codec")
    export.add_argument(
        "--video-quality", choices=["very-low", "low", "medium", "high", "very-high"]
    )
    export.add_argument(
        "--overwrite", action="store_true", help="replace a file already at the output"
    )
    export.add_argument("--json", action="store_true", help="print the host's export result")
    export.add_argument("--host", help="the alpha2-host binary to run")
    export.set_defaults(run=_export)

    still = commands.add_parser(
        "still",
        help="render one frame of a project JSON file to a PNG",
        description="Renders the frame of the project's frame grid that holds --at, as an export "
        "renders it, to an 8-bit RGBA PNG.",
    )
    still.add_argument("project", help="the project.v1 JSON file")
    still.add_argument("output", help="the PNG to write")
    still.add_argument(
        "--at", type=float, required=True, metavar="SECONDS", help="the timeline time"
    )
    still.add_argument("--asset", action="append", default=[], metavar="ID=PATH")
    still.add_argument("--font", action="append", default=[], metavar="PATH")
    still.add_argument(
        "--size", type=int, nargs=2, metavar=("WIDTH", "HEIGHT"), help="default: the canvas"
    )
    still.add_argument(
        "--overwrite", action="store_true", help="replace a file already at the output"
    )
    still.add_argument("--json", action="store_true", help="print the host's result")
    still.add_argument("--host", help="the alpha2-host binary to run")
    still.set_defaults(run=_still)

    diagnose = commands.add_parser(
        "diagnose",
        help="report every problem in a project, spec, template or plugin manifest JSON file",
        description="Prints every problem the engine finds in the document, each with its code, "
        "path, line, help and fixes, and exits 1 when it has an error (2 when it cannot be "
        "diagnosed). Text that is not quite JSON is read as far as it can be.",
    )
    diagnose.add_argument("file", help="the document's JSON file")
    diagnose.add_argument(
        "--kind",
        choices=["project", "spec", "template", "plugin_manifest"],
        help="default: a project when it has schema_version or timeline, a template when it "
        "has a template header, a plugin_manifest when it has abi or artifacts, else a spec",
    )
    diagnose.add_argument(
        "--fix",
        action="store_true",
        help="apply every certain fix and report on the result",
    )
    diagnose.add_argument(
        "--output",
        metavar="PATH",
        help="with --fix, write the fixed document to PATH, which may be the file itself",
    )
    diagnose.add_argument(
        "--overwrite",
        action="store_true",
        help="let --output replace a file other than the document's own",
    )
    diagnose.add_argument("--json", action="store_true", help="print the report as JSON")
    diagnose.add_argument(
        "--limit", type=int, metavar="N", help="the most diagnostics printed (default 50)"
    )
    diagnose.add_argument(
        "--facts", metavar="PATH", help="a spec's file facts (JSON), to compile it"
    )
    diagnose.add_argument("--font", action="append", default=[], metavar="PATH")
    diagnose.set_defaults(run=_diagnose)

    from .mcp import DEFAULT_MAX_PIXELS, DEFAULT_MAX_SECONDS

    mcp = commands.add_parser(
        "mcp", help="serve compose, templates and rendering as MCP tools on standard I/O"
    )
    mcp.add_argument(
        "--templates",
        action="append",
        default=[],
        metavar="DIR",
        help="a directory of template JSON files beside the built-in ones",
    )
    mcp.add_argument("--font", action="append", default=[], metavar="PATH")
    mcp.add_argument("--host", help="the alpha2-host binary to run")
    mcp.add_argument(
        "--root",
        action="append",
        metavar="DIR",
        help="a directory the tools may read and write under (repeatable; default: the working "
        "directory)",
    )
    mcp.add_argument(
        "--read-only", action="store_true", help="leave out the tools that write files"
    )
    mcp.add_argument(
        "--max-seconds",
        type=float,
        default=DEFAULT_MAX_SECONDS,
        metavar="S",
        help=f"the longest range render_video renders (default {DEFAULT_MAX_SECONDS:g})",
    )
    mcp.add_argument(
        "--max-pixels",
        type=int,
        default=DEFAULT_MAX_PIXELS,
        metavar="N",
        help=f"the largest canvas a render tool draws (default {DEFAULT_MAX_PIXELS})",
    )
    mcp.set_defaults(run=_mcp)

    report = commands.add_parser("capabilities", help="print what the host can decode and encode")
    report.add_argument("--host", help="the alpha2-host binary to run")
    report.set_defaults(run=_capabilities)

    arguments = parser.parse_args(argv)
    try:
        return int(arguments.run(arguments))
    except _Ended as ended:
        _report(str(ended))
        return ended.exit_code
    except KeyboardInterrupt:
        if sys.stderr.isatty():
            sys.stderr.write("\n")
        return _INTERRUPTED


_INTERRUPTED = 128 + signal.SIGINT
_TERMINATED = 128 + signal.SIGTERM


def _terminate(_signal: int, _frame: object) -> None:
    raise SystemExit(_TERMINATED)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, _terminate)
    sys.exit(main())
