"""Synchronous client for ``alpha2-host`` sidecar processes.

Exposes capabilities, conform, export, stills, extract, and process_plugin. Option dicts use
snake_case; host reports preserve protocol camelCase. Failures raise
:class:`~alpha2.Alpha2HostError`.
"""

from __future__ import annotations

import collections
import contextlib
import itertools
import math
import os
import queue
import re
import signal as signals
import subprocess
import sys
import threading
import time
import unicodedata
import warnings
import weakref
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, replace
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, NamedTuple, NotRequired, TypedDict

from . import _host_start, _native, _wire
from ._project import project_text
from ._quarantine import quarantine_refusal
from .builder import Time, to_ticks
from .errors import (
    Alpha2AbortError,
    Alpha2ConformError,
    Alpha2GpuInitializationError,
    Alpha2HostError,
    Alpha2ProjectValidationError,
    ExportPhase,
)
from .extract import ExtractProgress, ProcessProgress, schema_problem, take_step
from .install import (
    cached_host_binary,
    host_cache_directory,
    host_executable_name,
    openh264_install_generation,
    package_version,
)
from .protocol import (
    PROTOCOL_VERSION,
    UNREAD_REQUEST_ID,
    create_cancel,
    create_request,
    describe_exit,
    loader_refused,
    ntstatus_name,
    windows_policy_blocked,
)
from .results import AudioExportResult, ExportResult, ProcessPluginResult, StillResult

if TYPE_CHECKING:
    from .compose import Compiled

__all__ = [
    "QUALITY_LEVELS",
    "STDERR_TAIL_BYTES",
    "ExportProgress",
    "HostClient",
    "LoudnessTarget",
    "MemoryBudget",
    "ProcessProgress",
    "ProxyFile",
    "RemoteContentHash",
    "RenderCacheOptions",
    "RendererMode",
    "VideoDecodeMode",
    "capabilities",
    "conform",
    "export",
    "resolve_host_binary",
]

VideoDecodeMode = Literal["software", "auto", "hardware-required"]
"""The video decode path asked of the host. Unset, the host uses its default, "auto"."""
AudioCodec = Literal["aac", "opus", "pcm-f32", "pcm-s24", "pcm-s16"]
"""The audio codec of an export or a stem. The ``pcm-*`` codecs go into WAVE files only, which
take no other."""

_VIDEO_DECODE_MODES = ("software", "auto", "hardware-required")

RendererMode = Literal["auto", "gpu", "cpu"]
"""The renderer asked of the host. Unset, the host uses ``ALPHA2_RENDERER``, else "auto": a
hardware GPU if present, otherwise the CPU renderer (never a software GPU adapter). "gpu" takes a
hardware adapter, or a software one only when ``ALPHA2_GPU_ADAPTER`` pins it, and fails with
``GPU_INIT_FAILED`` without one; "cpu" opens no graphics driver."""

RemoteContentHash = Literal["skip", "verify"]
"""Whether a remote original whose project records ``content_sha256`` is read whole and hashed."""

_RENDERER_MODES = ("auto", "gpu", "cpu")

_MEDIA_PURPOSES = (
    "preview",
    "preview_proxy",
    "thumbnail",
    "remote_edit",
    "export_original",
    "export_proxy",
)

QUALITY_LEVELS = ("very-low", "low", "medium", "high", "very-high")
"""The engine's five quality levels, lowest first."""

STDERR_TAIL_BYTES = 16_384
"""Bytes of the host's standard error an error keeps."""

_HOST_SHUTDOWN_TIMEOUT = 5.0

_CANCEL_TIMEOUT = 5.0

# A host draining or dying at each try would otherwise take the request from host to host forever.
_MAX_RESENDS = 3


class _Unsent(Exception):
    def __init__(self, error: Alpha2HostError) -> None:
        super().__init__(error.message)
        self.error = error


_POLL_SECONDS = 0.05

_STDERR_QUIET_SECONDS = 0.05

_STDERR_SETTLE_SECONDS = 1.0

_HOST_RELEASES_URL = "https://github.com/alpha2-sh/alpha2/releases"

_request_sequence = itertools.count()


class ProxyFile(TypedDict, total=False):
    """A proxy made from a source's original."""

    path: str | os.PathLike[str]
    made_from: dict[str, Any]
    """Evidence of the original it was made from (a ``MediaFingerprint``), when known."""
    color_pipeline: str
    """The color pipeline baked into it, when it was tone-mapped."""


class ExtractPlugin(TypedDict, total=False):
    """A plugin for :meth:`HostClient.extract`, by manifest."""

    manifest: str
    """An ``https:`` URL, a ``file:`` URL or a path on the host's file system."""
    sha256: str
    """SHA-256 of the manifest's bytes."""
    allow_native: bool
    """Lets a native artifact run, with the host process's rights."""
    force_wasm: bool
    """The wasm artifact even where a native one is allowed."""
    supplied: Mapping[str, str | os.PathLike[str]]
    """The file or directory that fills each resource slot the manifest declares, by slot name;
    relative paths resolve against the working directory. The host takes them only within its
    ``resource_root``."""


class PluginHostPolicy(TypedDict, total=False):
    """What a :class:`HostClient`'s hosts allow plugins, passed to each as ``serve`` flags."""

    mode: Literal["off", "wasm", "native"]
    """``off`` runs no plugin, ``wasm`` (the default) only wasm artifacts, ``native`` also a native
    artifact for a request that sets ``allow_native``."""
    origins: Literal["none", "manifest"] | Sequence[str]
    """``"none"`` (the host's default) fetches nothing over the network; ``"manifest"`` allows a
    manifest from any ``https:`` origin, with its files and redirects on that origin; a list of
    ``https://host[:port]`` origins allows manifests, files and redirects only there."""
    root: str | os.PathLike[str]
    """``"none"`` (the host's default) reads no local manifest, ``"any"`` reads one anywhere, and a
    directory, resolved against the working directory when relative, only those under it."""
    isolation: Literal["process", "in-process"]
    """Where a native artifact runs: ``process`` (the host's default), a worker process per run, so
    a crash or a hang fails the request and not the host; ``in-process``, inside the host."""
    resource_root: str | os.PathLike[str]
    """Where files a request supplies for resource slots may lie: ``"none"`` (the host's default),
    ``"any"``, or a directory, resolved against the working directory when relative."""
    gpu: Literal["auto", "off", "force"]
    """Host-level GPU policy for native plugins: ``"auto"`` (the host's default), ``"off"`` to
    deny GPU access, or ``"force"`` to prefer GPU execution when hardware is available."""
    warm_workers: bool
    """Whether isolated native plugin workers are reused across runs. Defaults to ``True`` on
    multi-request hosts; ``False`` disposes each worker after its run."""
    call_timeout: float
    """Seconds one call into a wasm plugin or an isolated native plugin may run before it fails
    with ``PLUGIN_LIMIT``; above zero, rounded up to whole milliseconds. Unset uses the host's
    default."""
    memory_limit_bytes: int
    """Most bytes a wasm plugin's memory may grow to before it fails with ``PLUGIN_LIMIT``, from 1
    to 2 GiB. Unset uses the host's default."""
    private_addresses: Literal["refuse", "allow"]
    """``refuse`` (the host's default) fetches plugin files from no address that is not global
    unicast (loopback, private, link-local and the like); ``allow`` from any."""


class RemoteMediaPolicy(TypedDict, total=False):
    """Where a :class:`HostClient`'s hosts may read ``https:`` media URLs from, passed to each as
    ``serve`` flags."""

    origins: Literal["none"] | Sequence[str]
    """``"none"`` (the host's default) reads no media URL; a list of ``https://host[:port]`` origins
    allows media URLs, and redirects, only there."""
    private_addresses: Literal["refuse", "allow"]
    """``refuse`` (the host's default) connects to no address that is not global unicast (loopback,
    private, link-local and the like); ``allow`` connects to any."""


class ReaderHostPolicy(TypedDict, total=False):
    """Where a :class:`HostClient`'s hosts read documents (SVG, PDF, Lottie, LaTeX) and font files,
    passed to each as ``serve`` flags."""

    isolation: Literal["process", "in-process"]
    """``process`` (the host's default) reads them in processes of their own, so a crash or a hang
    fails the request and not the host; ``in-process``, inside the host."""
    memory_limit_bytes: int
    """Most bytes one reader may use before its request fails with ``RESOURCE_LIMIT``, from 64 MiB.
    Unset uses the host's default, 2 GiB or half of the machine's memory when that is less."""
    call_timeout: float
    """Seconds one call into a reader may take before its request fails with ``RESOURCE_LIMIT``;
    above zero, rounded up to whole milliseconds. Unset uses the host's default, 30."""


class LoudnessTarget(TypedDict):
    """Normalizes an export's audio to an integrated loudness under a true-peak ceiling."""

    target_lufs: float
    """Integrated loudness, -60..=0 LUFS; streaming platforms use -14 to -16."""
    true_peak_ceiling_dbtp: NotRequired[float]
    """True-peak ceiling, -20..=0 dBTP. Defaults to -1, EBU R128's."""


class RenderCacheOptions(TypedDict, total=False):
    """Where an export bakes frames, for a later export of the same snapshot to take."""

    directory: str | os.PathLike[str]
    quota_bytes: int
    """The most bytes the directory holds. Default 4 GiB."""
    backlog: Literal["skip", "wait"]
    """A frame rendered while the cache writer is full: skipped (default) or waited for."""


class MemoryBudget(TypedDict, total=False):
    """Byte budgets for one export, replacing the host's environment settings field by field."""

    in_flight_bytes: int
    decode_queue_bytes: int
    reverse_cache_bytes: int
    audio_window_bytes: int
    provider_source_bytes: int
    """Open extension sources. The animated images and image sequences shown at the same time each
    keep an equal share of it in decoded frames, at most 256 MiB."""
    decoder_session_bytes: int
    """Bounds how many video decoder sessions an export keeps open, by the host's estimate."""
    remote_cache_bytes: int
    """Blocks of remote media kept for the request. Default 64 MiB; the host refuses less than
    4 MiB."""
    scale: float
    """A fraction in (0, 1] every budget is scaled by once resolved."""


_MEMORY_FIELDS = {
    "in_flight_bytes": "inFlightBytes",
    "decode_queue_bytes": "decodeQueueBytes",
    "reverse_cache_bytes": "reverseCacheBytes",
    "audio_window_bytes": "audioWindowBytes",
    "provider_source_bytes": "providerSourceBytes",
    "decoder_session_bytes": "decoderSessionBytes",
    "remote_cache_bytes": "remoteCacheBytes",
}


@dataclass(frozen=True)
class ExportProgress:
    """One progress report of an export."""

    phase: Literal["frames", "samples", "loudness", "finalizing"]
    """``frames`` while encoding, ``finalizing`` while the output is flushed and closed. An export
    without video reports ``samples`` instead of ``frames``; one with video and ``stems`` reports
    ``samples`` while the stems are mixed, then ``frames`` from 0. An export with a loudness target
    reports ``loudness`` while it measures the mix. The export is complete only when the call
    returns."""
    completed: int
    """Frames encoded so far (samples per channel written in a ``samples`` report, or measured in a
    ``loudness`` report), at most ``total``; back to 0 only in a report marked ``restarted`` or
    where the phase changes."""
    total: int
    """Frames in the export, or samples per channel in a ``samples`` or ``loudness`` report."""
    restarted: bool = False
    """The export started over: the host moved it to the readback path after the GPU-resident
    encoder refused a frame, or the client reran it with software decode after a hardware decoder
    stalled. Set on the first report of the new run."""


ProgressCallback = Callable[[ExportProgress], object]


def _marking_restart(on_progress: ProgressCallback | None) -> ProgressCallback | None:
    if on_progress is None:
        return None
    pending = [True]

    def forward(progress: ExportProgress) -> object:
        if pending:
            pending.clear()
            progress = replace(progress, restarted=True)
        return on_progress(progress)

    return forward


PathLike = str | os.PathLike[str]


def _invalid(message: str) -> Alpha2HostError:
    return Alpha2HostError("INVALID_INPUT", message)


def _check_video_decode(field: str, value: object) -> None:
    if value is not None and value not in _VIDEO_DECODE_MODES:
        raise _invalid(f"{field} must be software, auto, or hardware-required")


def _check_renderer(field: str, value: object) -> None:
    if value is not None and value not in _RENDERER_MODES:
        raise _invalid(f"{field} must be auto, gpu, or cpu")


def _origin_list(origins: object) -> str | None:
    if origins == "none":
        return "none"
    if (
        isinstance(origins, Sequence)
        and not isinstance(origins, (str, bytes))
        and len(origins) > 0
        and all(
            isinstance(origin, str) and origin.startswith("https://") and "," not in origin
            for origin in origins
        )
    ):
        return ",".join(origins)
    return None


def _remote_media_flags(policy: object) -> list[str]:
    if policy is None:
        return []
    if not isinstance(policy, Mapping):
        raise _invalid("remote_media must be a mapping")
    unknown = set(policy) - {"origins", "private_addresses"}
    if unknown:
        raise _invalid(f"remote_media has unknown keys: {', '.join(sorted(map(str, unknown)))}")
    flags: list[str] = []
    origins = policy.get("origins")
    if origins is not None:
        listed = _origin_list(origins)
        if listed is None:
            raise _invalid(
                'remote_media.origins must be "none" or a non-empty list of https:// origins'
            )
        flags += ["--media-origins", listed]
    private = policy.get("private_addresses")
    if private is not None:
        if private not in ("refuse", "allow"):
            raise _invalid("remote_media.private_addresses must be refuse or allow")
        flags += ["--media-private-addresses", private]
    return flags


def _reader_flags(policy: object) -> list[str]:
    if policy is None:
        return []
    if not isinstance(policy, Mapping):
        raise _invalid("readers must be a mapping")
    unknown = set(policy) - {"isolation", "memory_limit_bytes", "call_timeout"}
    if unknown:
        raise _invalid(f"readers has unknown keys: {', '.join(sorted(map(str, unknown)))}")
    flags: list[str] = []
    isolation = policy.get("isolation")
    if isolation is not None:
        if isolation not in ("process", "in-process"):
            raise _invalid("readers.isolation must be process or in-process")
        flags += ["--reader-isolation", isolation]
    memory_limit = policy.get("memory_limit_bytes")
    if memory_limit is not None:
        if not _safe_integer(memory_limit) or memory_limit < _LEAST_READER_MEMORY_BYTES:
            raise _invalid(
                f"readers.memory_limit_bytes must be a whole number of bytes from "
                f"{_LEAST_READER_MEMORY_BYTES}"
            )
        flags += ["--reader-memory-limit", str(memory_limit)]
    call_timeout = policy.get("call_timeout")
    if call_timeout is not None:
        millis = _milliseconds(call_timeout)
        if millis is None:
            raise _invalid("readers.call_timeout must be a finite number of seconds above zero")
        flags += ["--reader-call-timeout", str(millis)]
    return flags


def _plugin_flags(policy: object) -> list[str]:
    if policy is None:
        return []
    if not isinstance(policy, Mapping):
        raise _invalid("plugins must be a mapping")
    unknown = set(policy) - {
        "mode",
        "origins",
        "root",
        "isolation",
        "resource_root",
        "gpu",
        "warm_workers",
        "call_timeout",
        "memory_limit_bytes",
        "private_addresses",
    }
    if unknown:
        raise _invalid(f"plugins has unknown keys: {', '.join(sorted(map(str, unknown)))}")
    flags: list[str] = []
    mode = policy.get("mode")
    if mode is not None:
        if mode not in ("off", "wasm", "native"):
            raise _invalid("plugins.mode must be off, wasm or native")
        flags += ["--plugins", mode]
    origins = policy.get("origins")
    if origins is not None:
        listed = "manifest" if origins == "manifest" else _origin_list(origins)
        if listed is None:
            raise _invalid(
                'plugins.origins must be "none", "manifest" or a non-empty list of https:// origins'
            )
        flags += ["--plugin-origins", listed]
    root = policy.get("root")
    if root is not None:
        if not isinstance(root, (str, os.PathLike)) or os.fspath(root) == "":
            raise _invalid('plugins.root must be "any", "none" or a directory')
        text = os.fspath(root)
        flags += ["--plugin-root", text if text in ("any", "none") else os.path.abspath(text)]
    isolation = policy.get("isolation")
    if isolation is not None:
        if isolation not in ("process", "in-process"):
            raise _invalid("plugins.isolation must be process or in-process")
        flags += ["--plugin-isolation", isolation]
    resource_root = policy.get("resource_root")
    if resource_root is not None:
        if not isinstance(resource_root, (str, os.PathLike)) or os.fspath(resource_root) == "":
            raise _invalid('plugins.resource_root must be "none", "any" or a directory')
        text = os.fspath(resource_root)
        flags += [
            "--plugin-resource-root",
            text if text in ("any", "none") else os.path.abspath(text),
        ]
    gpu = policy.get("gpu")
    if gpu is not None:
        if gpu not in ("auto", "off", "force"):
            raise _invalid("plugins.gpu must be auto, off or force")
        flags += ["--plugin-gpu", gpu]
    warm_workers = policy.get("warm_workers")
    if warm_workers is not None:
        if not isinstance(warm_workers, bool):
            raise _invalid("plugins.warm_workers must be true or false")
        flags += ["--plugin-warm-workers", "on" if warm_workers else "off"]
    call_timeout = policy.get("call_timeout")
    if call_timeout is not None:
        millis = _milliseconds(call_timeout)
        if millis is None:
            raise _invalid("plugins.call_timeout must be a finite number of seconds above zero")
        flags += ["--plugin-call-timeout", str(millis)]
    memory_limit = policy.get("memory_limit_bytes")
    if memory_limit is not None:
        if not _safe_integer(memory_limit) or not 1 <= memory_limit <= _MAX_PLUGIN_MEMORY_BYTES:
            raise _invalid(
                f"plugins.memory_limit_bytes must be a whole number of bytes from 1 to "
                f"{_MAX_PLUGIN_MEMORY_BYTES}"
            )
        flags += ["--plugin-memory-limit", str(memory_limit)]
    private = policy.get("private_addresses")
    if private is not None:
        if private not in ("refuse", "allow"):
            raise _invalid("plugins.private_addresses must be refuse or allow")
        flags += ["--plugin-private-addresses", private]
    return flags


_MAX_PLUGIN_MEMORY_BYTES = 2**31
_LEAST_READER_MEMORY_BYTES = 2**26
_MAX_HOST_MILLISECONDS = 2**64 - 1


def _milliseconds(seconds: object) -> int | None:
    if (
        isinstance(seconds, bool)
        or not isinstance(seconds, (int, float))
        or not math.isfinite(seconds)
        or not seconds > 0
    ):
        return None
    millis = math.ceil(seconds * 1000)
    return millis if millis <= _MAX_HOST_MILLISECONDS else None


def _extract_step_timeout_flags(seconds: object) -> list[str]:
    if seconds is None:
        return []
    if isinstance(seconds, float) and seconds == math.inf:
        return ["--extract-step-timeout", "0"]
    millis = _milliseconds(seconds)
    if millis is None:
        raise ValueError("extract_step_timeout must be a number of seconds above zero, or math.inf")
    return ["--extract-step-timeout", str(millis)]


def _is_file(path: Path) -> bool:
    try:
        return path.is_file()
    except OSError:
        return False


def resolve_host_binary(
    host_path: PathLike | None = None,
    *,
    cache_directory: PathLike | None = None,
    cwd: PathLike | None = None,
) -> Path:
    """Locates ``alpha2-host``.

    The order is ``host_path``, ``ALPHA2_HOST_PATH``, the ``alpha2-host`` wheel of this package's
    version, the archive :func:`alpha2.install_host` put in the shared cache, then ``PATH``. An
    empty ``ALPHA2_HOST_PATH`` counts as unset.

    Raises :class:`~alpha2.Alpha2HostError`: ``INVALID_INPUT`` for an empty ``host_path``,
    ``HOST_NOT_FOUND`` when an explicit path is not a file or no candidate exists.
    """
    base = Path(cwd) if cwd is not None else Path.cwd()
    if host_path is not None and str(os.fspath(host_path)).strip() == "":
        raise _invalid("host_path must not be empty")
    from_environment = os.environ.get("ALPHA2_HOST_PATH", "")
    explicit = (
        host_path
        if host_path is not None
        else (from_environment if from_environment.strip() else None)
    )
    if explicit is not None:
        candidate = (base / os.fspath(explicit)).absolute()
        if _is_file(candidate):
            return candidate
        raise Alpha2HostError("HOST_NOT_FOUND", f"alpha2-host does not exist: {candidate}")

    wheel = _wheel_host_binary()
    if wheel is not None:
        return wheel
    cache = (
        base / os.fspath(cache_directory)
        if cache_directory is not None
        else host_cache_directory(base)
    )
    cached = cached_host_binary(cache)
    if cached is not None:
        return cached
    executable = host_executable_name()
    for directory in os.environ.get("PATH", "").split(os.pathsep):
        if not directory:
            continue
        candidate = Path(directory) / executable
        if _is_file(candidate):
            return candidate
    version = package_version()
    raise Alpha2HostError(
        "HOST_NOT_FOUND",
        f"could not locate {executable}; install the alpha2-host package of this version, or run "
        f"`python -m alpha2 install` to download alpha2-host{f' {version}' if version else ''} "
        "for this platform into the cache, or "
        f"download the native archive from {_HOST_RELEASES_URL} and pass host_path or set "
        f"ALPHA2_HOST_PATH to its bin/{executable}, or put that bin/ on PATH",
    )


def _wheel_host_binary() -> Path | None:
    try:
        import alpha2_host  # type: ignore[import-not-found,unused-ignore]
    except ImportError:
        return None
    if getattr(alpha2_host, "__version__", None) != package_version():
        return None
    candidate = Path(alpha2_host.host_path())
    return candidate if _is_file(candidate) else None


class _Probe:
    def __init__(self) -> None:
        self.cancel = threading.Event()
        self.done = threading.Event()
        self.waiting = 0
        self.result: dict[str, Any] | None = None
        self.error: BaseException | None = None


def _checked_project(project: Mapping[str, Any]) -> tuple[str, int | None]:
    """The project's JSON, and where a whole-project export of it ends."""
    text, problems, end_ticks = project_text(project)
    if problems:
        raise Alpha2ProjectValidationError(problems)
    return text, end_ticks


_WINDOWS_ABSOLUTE = re.compile(r"[A-Za-z]:[\\/]|[\\/]{2}")

# A scheme of two or more letters, as the host tells a plugin manifest URL from a path.
_URL_SCHEME = re.compile(r"[A-Za-z][A-Za-z0-9+.-]+:")


def _absolute(text: str) -> str:
    if sys.platform == "win32":
        return text if _WINDOWS_ABSOLUTE.match(text) else os.path.abspath(text)
    return text if os.path.isabs(text) else os.path.join(os.getcwd(), text)


def _path_text(path: object, name: str, problem: str) -> str:
    if isinstance(path, bytes):
        raise _invalid(f"{name}: a path is a str or an os.PathLike, not bytes")
    text = os.fspath(path) if isinstance(path, (str, os.PathLike)) else None
    if isinstance(text, bytes):
        raise _invalid(f"{name}: a path is a str or an os.PathLike, not bytes")
    if not text:
        raise _invalid(problem)
    return text


_MEDIA_URL = re.compile(r"https?://", re.IGNORECASE)


def _media_record(field: str, value: object, what: str) -> dict[str, str]:
    return _path_record(field, value, what, urls=True)


def _with_compiled_assets(
    compiled: Compiled, assets: Mapping[str, PathLike] | None
) -> Mapping[str, PathLike]:
    if assets is None:
        return compiled.assets
    return {**compiled.assets, **assets} if isinstance(assets, Mapping) else assets


def _path_record(field: str, value: object, what: str, *, urls: bool = False) -> dict[str, str]:
    if value is None:
        return {}
    if not isinstance(value, Mapping):
        raise _invalid(f"{field} must map ids to paths")
    record: dict[str, str] = {}
    for key, path in value.items():
        problem = f"{what} for {key} must be a non-empty string"
        if not isinstance(key, str):
            raise _invalid(problem)
        text = _path_text(path, f"{field}[{key!r}]", problem)
        record[key] = text if urls and _MEDIA_URL.match(text) else _absolute(text)
    return record


def _proxies_payload(proxies: object) -> dict[str, list[dict[str, Any]]]:
    if proxies is None:
        return {}
    if not isinstance(proxies, Mapping):
        raise _invalid("proxies must map source ids to lists of proxy files")
    payload: dict[str, list[dict[str, Any]]] = {}
    for source, files in proxies.items():
        message = f"proxies for source {source} must be a list of {{path}} proxy files"
        if isinstance(files, (str, bytes)) or not isinstance(files, Sequence):
            raise _invalid(message)
        entries: list[dict[str, Any]] = []
        for file in files:
            path = file.get("path") if isinstance(file, Mapping) else None
            text = _path_text(path, f"proxies[{source!r}]", message)
            entry: dict[str, Any] = {"path": _absolute(text)}
            if file.get("made_from") is not None:
                entry["madeFrom"] = file["made_from"]
            if file.get("color_pipeline") is not None:
                entry["colorPipeline"] = file["color_pipeline"]
            entries.append(entry)
        payload[source] = entries
    return payload


def _frames_payload(frames: object) -> dict[str, list[str | None]]:
    if frames is None:
        return {}
    if not isinstance(frames, Mapping):
        raise _invalid("frames must map source ids to lists of frame files")
    payload: dict[str, list[str | None]] = {}
    for source, files in frames.items():
        message = f"frames for source {source} must be a list of frame file paths, None for a gap"
        if isinstance(files, (str, bytes)) or not isinstance(files, Sequence):
            raise _invalid(message)
        entries: list[str | None] = []
        for file in files:
            if file is None:
                entries.append(None)
                continue
            entries.append(_absolute(_path_text(file, f"frames[{source!r}]", message)))
        payload[source] = entries
    return payload


def _remote_content_hash(value: object) -> str | None:
    if value is None:
        return None
    if not isinstance(value, str) or value not in ("skip", "verify"):
        raise _invalid('remote_content_hash must be "skip" or "verify"')
    return value


def _request_inputs(
    project: Mapping[str, Any],
    assets: object,
    proxies: object,
    frames: object,
    resources: object,
    media: object,
    effect_assets: object,
    fonts: object,
    effects: object,
    *,
    remote_content_hash: object = None,
    effect_resources: bool = True,
) -> dict[str, Any]:
    effect_payload = _path_record("effect_assets", effect_assets, "effect asset path")
    resources_payload: dict[str, dict[str, str]] = {}
    if resources is not None:
        if not isinstance(resources, Mapping):
            raise _invalid("resources must map source ids to their files")
        for source, files in resources.items():
            resources_payload[source] = _media_record(f"resources.{source}", files, "resource path")
    if effects is not None and (
        isinstance(effects, (str, bytes, Mapping)) or not isinstance(effects, Sequence)
    ):
        raise _invalid("effects must be a list of effect definitions")
    if media not in ("original", "proxies"):
        raise _invalid('media must be "original" or "proxies"')
    hash_policy = _remote_content_hash(remote_content_hash)
    font_paths: list[str] = []
    if fonts is not None:
        if isinstance(fonts, (str, bytes, os.PathLike)) or not isinstance(fonts, Sequence):
            raise _invalid("fonts must be a list of font file paths")
        for font in fonts:
            font_paths.append(
                _absolute(_path_text(font, "fonts", "fonts must be a list of font file paths"))
            )
    for resource in (project.get("effect_resources") or []) if effect_resources else []:
        if not effect_payload.get(resource["id"]):
            raise Alpha2HostError(
                "MISSING_INPUT", f"missing effect asset path for resource {resource['id']}"
            )
    payload: dict[str, Any] = {
        "assets": _media_record("assets", assets, "asset path"),
        "proxies": _proxies_payload(proxies),
        "frames": _frames_payload(frames),
        "resources": resources_payload,
        "media": media,
        "effectAssets": effect_payload,
        "fonts": font_paths,
        "effects": list(effects or []),
    }
    if hash_policy is not None:
        payload["remoteContentHash"] = hash_policy
    return payload


def _flag(field: str, value: object) -> bool:
    if not isinstance(value, bool):
        raise _invalid(f"{field} must be true or false")
    return value


_LARGEST_SAFE_INTEGER = 9_007_199_254_740_991


def _safe_integer(value: object) -> bool:
    return (
        isinstance(value, int)
        and not isinstance(value, bool)
        and abs(value) <= _LARGEST_SAFE_INTEGER
    )


def _quality(field: str, quality: object, keys: tuple[str, ...]) -> object:
    if quality is None:
        return None
    if isinstance(quality, str):
        if quality not in QUALITY_LEVELS:
            raise _invalid(
                f'{field} must be one of {", ".join(QUALITY_LEVELS)}, received "{quality}"'
            )
        return quality
    if not isinstance(quality, Mapping):
        raise _invalid(f"{field} must be a quality level name or an explicit rate dict")
    unknown = next((key for key in quality if key not in keys), None)
    if unknown is not None:
        raise _invalid(
            f'{field} has an unknown key "{unknown}"; an explicit rate takes {" and ".join(keys)}'
        )
    bitrate = quality.get("bitrate")
    if not _safe_integer(bitrate) or bitrate <= 0:  # type: ignore[operator]
        raise _invalid(f"{field}.bitrate must be a positive integer number of bits per second")
    mode = quality.get("mode")
    if mode is not None and mode not in ("constant", "variable"):
        raise _invalid(f'{field}.mode must be "constant" or "variable"')
    quantizer = quality.get("quantizer")
    if quantizer is not None and (not _safe_integer(quantizer) or not 0 <= quantizer <= 255):
        raise _invalid(f"{field}.quantizer must be an integer from 0 to 255")
    return dict(quality)


class Stem(TypedDict):
    """One stem of an export: the signal of a track or bus over the export's range, written as
    its own audio file. It is read before the master, so it carries no master effects, master
    gain, loudness normalization or limiter."""

    node: Mapping[str, str]
    """``{"track": id}`` or ``{"bus": id}``."""
    tap: NotRequired[Literal["post_fader", "pre_fader"]]
    """After the node's fader and pan (``post_fader``, the default) or before them."""
    output: PathLike
    """The file written; its extension names the container, as for an export without video."""
    audio_codec: NotRequired[AudioCodec]
    """The container's default when absent."""
    audio_quality: NotRequired[str | Mapping[str, Any]]
    """The export's ``audio_quality`` when absent. Does not apply to PCM."""


MAX_EXPORT_STEMS = 32


def _stems(stems: object, include_audio: bool) -> list[dict[str, Any]] | None:
    if stems is None:
        return None
    if isinstance(stems, (str, bytes, Mapping)) or not isinstance(stems, Sequence):
        raise _invalid("stems must be a sequence")
    if stems and not include_audio:
        raise _invalid("stems are written from the export's audio and need include_audio=True")
    if len(stems) > MAX_EXPORT_STEMS:
        raise _invalid(
            f"stems has {len(stems)} entries; an export writes at most {MAX_EXPORT_STEMS}"
        )
    payload: list[dict[str, Any]] = []
    for index, stem in enumerate(stems):
        if not isinstance(stem, Mapping):
            raise _invalid(f"stems[{index}] must be a mapping")
        unknown = sorted(set(stem) - {"node", "tap", "output", "audio_codec", "audio_quality"})
        if unknown:
            raise _invalid(f'stems[{index}] has an unknown key "{unknown[0]}"')
        node = stem.get("node")
        if (
            not isinstance(node, Mapping)
            or len(node) != 1
            or next(iter(node)) not in ("track", "bus")
            or not isinstance(next(iter(node.values())), str)
            or not next(iter(node.values()))
        ):
            raise _invalid(
                f"stems[{index}].node must be {{'track': id}} or {{'bus': id}}, one of them"
            )
        tap = stem.get("tap")
        if tap not in (None, "post_fader", "pre_fader"):
            raise _invalid(f"stems[{index}].tap must be post_fader or pre_fader")
        output_text = _path_text(
            stem.get("output"), f"stems[{index}].output", f"stems[{index}].output must not be empty"
        )
        codec = stem.get("audio_codec")
        _optional_name(f"stems[{index}].audio_codec", codec)
        try:
            _native.resolve_export_format(
                None, os.path.splitext(output_text)[1][1:], None, codec, False, True
            )
        except ValueError as error:
            field = "audio_codec" if "audio codec" in str(error) else "output"
            raise _invalid(f"stems[{index}].{field}: {error}") from None
        entry: dict[str, Any] = {"node": dict(node), "output": _absolute(output_text)}
        if tap is not None:
            entry["tap"] = tap
        if codec is not None:
            entry["audioCodec"] = codec
        rate = _quality("audio_quality", stem.get("audio_quality"), ("bitrate",))
        if rate is not None:
            entry["audioQuality"] = rate
        payload.append(entry)
    return payload or None


def _loudness(loudness: object, include_audio: bool) -> dict[str, float] | None:
    if loudness is None:
        return None
    if not isinstance(loudness, Mapping):
        raise _invalid("loudness must be a dict {target_lufs, true_peak_ceiling_dbtp?}")
    unknown = next(
        (key for key in loudness if key not in ("target_lufs", "true_peak_ceiling_dbtp")), None
    )
    if unknown is not None:
        raise _invalid(
            f'loudness has an unknown key "{unknown}"; it takes target_lufs and '
            "true_peak_ceiling_dbtp"
        )
    payload: dict[str, float] = {}
    for key, low, wire in (
        ("target_lufs", -60, "targetLufs"),
        ("true_peak_ceiling_dbtp", -20, "truePeakCeilingDbtp"),
    ):
        if key == "true_peak_ceiling_dbtp" and key not in loudness:
            continue
        value = loudness.get(key)
        if not isinstance(value, (int, float)) or isinstance(value, bool) or not low <= value <= 0:
            raise _invalid(f"loudness.{key} must be within {low}..=0, received {value}")
        payload[wire] = value
    if not include_audio:
        raise _invalid("loudness normalizes the export's audio and needs include_audio=True")
    return payload


def _memory(memory: object) -> dict[str, Any] | None:
    if memory is None:
        return None
    if not isinstance(memory, Mapping):
        raise _invalid("memory must be a dict of byte budgets")
    payload: dict[str, Any] = {}
    for field, value in memory.items():
        if field == "scale":
            if value is not None and (
                not isinstance(value, (int, float)) or isinstance(value, bool) or not 0 < value <= 1
            ):
                raise _invalid("memory.scale must be above 0 and at most 1")
            if value is not None:
                payload["scale"] = value
            continue
        if field not in _MEMORY_FIELDS:
            raise _invalid(f'memory has an unknown field "{field}"')
        if value is not None and (not _safe_integer(value) or value <= 0):
            raise _invalid(f"memory.{field} must be a positive byte count")
        if value is not None:
            payload[_MEMORY_FIELDS[field]] = value
    return payload


def _render_cache(cache: object) -> dict[str, Any] | None:
    if cache is None:
        return None
    message = (
        "render_cache takes a non-empty directory, an optional positive integer quota_bytes, "
        'and an optional backlog "skip" or "wait"'
    )
    if not isinstance(cache, Mapping):
        raise _invalid(message)
    text = _path_text(cache.get("directory"), "render_cache.directory", message)
    quota = cache.get("quota_bytes")
    backlog = cache.get("backlog")
    if (
        (quota is not None and (not _safe_integer(quota) or quota <= 0))
        or (backlog is not None and backlog not in ("skip", "wait"))
        or any(key not in ("directory", "quota_bytes", "backlog") for key in cache)
    ):
        raise _invalid(message)
    payload: dict[str, Any] = {"directory": _absolute(text)}
    if quota is not None:
        payload["quotaBytes"] = quota
    if backlog is not None:
        payload["backlog"] = backlog
    return payload


def _frame_rate(value: object) -> dict[str, int]:
    if _safe_integer(value):
        value = {"num": value, "den": 1}
    elif isinstance(value, tuple) and len(value) == 2:
        value = {"num": value[0], "den": value[1]}
    if (
        not isinstance(value, Mapping)
        or not _safe_integer(value.get("num"))
        or value["num"] <= 0
        or not _safe_integer(value.get("den"))
        or value["den"] <= 0
    ):
        raise _invalid("frame_rate must be a positive rational")
    return {"num": value["num"], "den": value["den"]}


def _optional_name(field: str, value: object) -> str | None:
    if value is not None and (not isinstance(value, str) or not value):
        raise _invalid(f"{field} must be a non-empty string")
    return value


class HostClient:
    """Thread-safe pool of up to ``concurrency`` reusable ``alpha2-host`` sidecar processes.

    - Resolves the host binary at construction (:func:`resolve_host_binary`); ``close()`` or
      leaving a ``with`` block terminates pooled hosts. A client dropped without either ends them
      with a ``ResourceWarning``.
    - Copies ``os.environ`` at construction and starts every host with that copy, so a later change
      reaches only new clients.
    - ``video_decode`` and ``renderer`` (:data:`RendererMode`) set per-client defaults.
    - ``plugins`` (:class:`PluginHostPolicy`): by default the host reads no manifest, so running a
      plugin takes ``root`` or ``origins``.
    - ``remote_media`` (:class:`RemoteMediaPolicy`): defaults to no remote ``https:`` media.
    - ``readers`` (:class:`ReaderHostPolicy`): by default the host reads documents and font files
      in processes of their own.
    - ``host_start_timeout``: startup deadline in seconds (``None`` waits forever; timeout raises
      ``HOST_START_TIMEOUT``).
    - ``extract_step_timeout``: seconds an ``extract`` waits for a client step before it fails with
      ``EXTRACTOR_TIMEOUT`` (``math.inf`` waits forever; ``None`` uses the host's default).
    - Raises ``ValueError`` for invalid ``concurrency``/``host_start_timeout``/
      ``extract_step_timeout`` and
      :class:`~alpha2.Alpha2HostError` for invalid modes/policies or a missing host binary.
    """

    def __init__(
        self,
        *,
        host_path: PathLike | None = None,
        cache_directory: PathLike | None = None,
        concurrency: int = 1,
        video_decode: VideoDecodeMode | None = None,
        renderer: RendererMode | None = None,
        host_start_timeout: float | None = _host_start.DEFAULT_HOST_START_TIMEOUT,
        plugins: PluginHostPolicy | None = None,
        remote_media: RemoteMediaPolicy | None = None,
        readers: ReaderHostPolicy | None = None,
        extract_step_timeout: float | None = None,
    ) -> None:
        if not _safe_integer(concurrency) or concurrency < 1:
            raise ValueError("concurrency must be a positive integer")
        if host_start_timeout is not None and (
            isinstance(host_start_timeout, bool)
            or not isinstance(host_start_timeout, (int, float))
            or not host_start_timeout > 0
        ):
            raise ValueError("host_start_timeout must be a number of seconds above zero, or None")
        _check_video_decode("video_decode", video_decode)
        _check_renderer("renderer", renderer)
        serve_flags = (
            _extract_step_timeout_flags(extract_step_timeout)
            + _plugin_flags(plugins)
            + _remote_media_flags(remote_media)
            + _reader_flags(readers)
        )
        self.host_path: Path = resolve_host_binary(host_path, cache_directory=cache_directory)
        # Hosts get it as ALPHA2_HOST_CACHE_DIR, so they find an OpenH264 installed there.
        self.cache_directory: str | None = (
            None if cache_directory is None else os.path.abspath(os.fspath(cache_directory))
        )
        self.concurrency = concurrency
        self.video_decode: VideoDecodeMode | None = video_decode
        self.renderer: RendererMode | None = renderer
        self.host_start_timeout: float | None = host_start_timeout
        self._pool = _Pool(
            self.host_path, concurrency, _client_environment(self.cache_directory), serve_flags
        )
        self._probes: dict[_HostKey, _Probe] = {}
        self._probes_lock = threading.Lock()
        _clients.add(self)
        weakref.finalize(self, self._pool.drop_without_locking).atexit = False

    def capabilities(
        self,
        *,
        video_decode: VideoDecodeMode | None = None,
        renderer: RendererMode | None = None,
        cancel: threading.Event | None = None,
    ) -> dict[str, Any]:
        """What the host can decode, render and encode, for the client's modes or these.

        Concurrent calls for a pair of modes share one probe, and a successful report is cached on
        this client for those modes. ``cancel`` withdraws this call
        (:class:`~alpha2.Alpha2AbortError`); the probe continues while another call waits for it.
        """
        _check_video_decode("video_decode", video_decode)
        _check_renderer("renderer", renderer)
        if cancel is not None and cancel.is_set():
            raise Alpha2AbortError()
        mode = video_decode if video_decode is not None else self.video_decode
        drawn_by = renderer if renderer is not None else self.renderer
        key = _HostModes(mode, drawn_by).key(self._pool.environment)
        with self._probes_lock:
            probe = self._probes.get(key)
            if probe is None:
                # Reports from before an OpenH264 install go once a newer one is asked for.
                for stale in [
                    known
                    for known in self._probes
                    if known.openh264_generation != key.openh264_generation
                ]:
                    del self._probes[stale]
                probe = _Probe()
                self._probes[key] = probe
                threading.Thread(
                    target=self._run_probe, args=(key, probe, mode, drawn_by), daemon=True
                ).start()
            if probe.done.is_set() and probe.error is None:
                assert probe.result is not None
                return probe.result
            probe.waiting += 1
        try:
            with self._pool.blocking(probe):
                while not probe.done.wait(_POLL_SECONDS):
                    if cancel is not None and cancel.is_set():
                        raise Alpha2AbortError()
        except BaseException:
            # The last withdrawn call (or Ctrl-C) cancels the probe.
            with self._probes_lock:
                probe.waiting -= 1
                if probe.waiting == 0 and not probe.done.is_set():
                    if self._probes.get(key) is probe:
                        del self._probes[key]
                    probe.cancel.set()
            raise
        with self._probes_lock:
            probe.waiting -= 1
        if probe.error is not None:
            raise probe.error
        assert probe.result is not None
        return probe.result

    def _run_probe(
        self,
        key: _HostKey,
        probe: _Probe,
        mode: VideoDecodeMode | None,
        renderer: RendererMode | None,
    ) -> None:
        try:
            probe.result = self._pool.request(
                "capabilities",
                {},
                None,
                _HostModes(mode, renderer, self.host_start_timeout),
                probe.cancel,
                None,
            )
        except BaseException as error:  # noqa: BLE001 - handed to every waiting call
            probe.error = error
            with self._probes_lock:
                if self._probes.get(key) is probe:
                    del self._probes[key]
        finally:
            probe.done.set()

    def conform(
        self,
        project: Mapping[str, Any],
        *,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        remote_content_hash: RemoteContentHash | None = None,
        purpose: str = "export_original",
        cancel: threading.Event | None = None,
    ) -> dict[str, Any]:
        """Which media a purpose would read for each source, and what blocks it, without rendering.

        Returns ``{"catalog", "report"}``. The host hashes an original only when the project
        recorded a hash to compare. Raises :class:`~alpha2.Alpha2ProjectValidationError` for an
        invalid project. ``purpose`` is ``preview``, ``preview_proxy``, ``thumbnail``,
        ``remote_edit``, ``export_original`` (the default) or ``export_proxy``.
        """
        project_json, _ = _checked_project(project)
        hash_policy = _remote_content_hash(remote_content_hash)
        if purpose not in _MEDIA_PURPOSES:
            raise _invalid(f"purpose must be one of {', '.join(_MEDIA_PURPOSES)}")
        payload: dict[str, Any] = {
            "assets": _media_record("assets", assets, "asset path"),
            "proxies": _proxies_payload(proxies),
            "frames": _frames_payload(frames),
            "purpose": purpose,
        }
        if hash_policy is not None:
            payload["remoteContentHash"] = hash_policy
        return self._pool.request(  # type: ignore[no-any-return]
            "conform",
            payload,
            project_json,
            _HostModes(self.video_decode, self.renderer, self.host_start_timeout),
            cancel,
            None,
        )

    def export(
        self,
        project: Mapping[str, Any] | Compiled,
        output: PathLike,
        *,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        resources: Mapping[str, Mapping[str, PathLike]] | None = None,
        media: Literal["original", "proxies"] = "original",
        remote_content_hash: RemoteContentHash | None = None,
        effect_assets: Mapping[str, PathLike] | None = None,
        fonts: Sequence[PathLike] | None = None,
        effects: Sequence[Mapping[str, Any]] | None = None,
        start_ticks: int = 0,
        end_ticks: int | None = None,
        frame_rate: Mapping[str, int] | tuple[int, int] | int | None = None,
        include_audio: bool = True,
        stems: Sequence[Stem] | None = None,
        container: Literal["mp4", "mov", "mkv", "webm"] | None = None,
        video_codec: str | None = None,
        alpha: bool = False,
        bit_depth: Literal[8, 10] | None = None,
        video_encoder: str | None = None,
        input_policy: Literal["auto", "gpu-required", "cpu-readback"] = "auto",
        strategy: Literal["render", "prefer-copy", "require-copy"] = "render",
        video_quality: str | Mapping[str, Any] | None = None,
        audio_codec: Literal["aac", "opus"] | None = None,
        audio_quality: str | Mapping[str, Any] | None = None,
        loudness: LoudnessTarget | None = None,
        render_cache: RenderCacheOptions | None = None,
        memory: MemoryBudget | None = None,
        video_decode: VideoDecodeMode | None = None,
        renderer: RendererMode | None = None,
        overwrite: bool = False,
        on_progress: ProgressCallback | None = None,
        cancel: threading.Event | None = None,
    ) -> ExportResult:
        """Render and encode ``project`` to ``output`` as :class:`~alpha2.results.ExportResult`.

        - ``project``: project dict or :class:`~alpha2.compose.Compiled` (supplies its ``assets``,
          and default ``fonts`` and ``loudness``).
        - ``assets``: source ID to path mapping, added to a compiled spec's own, whose paths it
          replaces for the same ID (missing/mismatched media raises
          :class:`~alpha2.Alpha2ConformError`).
        - ``start_ticks`` / ``end_ticks`` / ``frame_rate``: export range from 0, widened to the
          frame grid.
        - ``output`` / ``container`` / ``alpha`` / ``bit_depth``: extension (``.mp4``, ``.m4v``,
          ``.mov``, ``.mkv``, ``.webm``) selects container; ``alpha`` uses VP9 or ProRes 4444;
          ``bit_depth=10`` supports HEVC, AV1, VP9, and ProRes.
        - ``stems``: up to 32 per-track/bus audio files (requires ``include_audio``), moved into
          place in the order listed once ``output`` is. When a later move fails, the files already
          moved stay and the error lists them in ``details["outputsInPlace"]``.
        - ``strategy``: ``prefer-copy`` copies the source's packets where they are the rendered
          frames and else renders, ``require-copy`` fails with ``COPY_INELIGIBLE``; a source that
          cannot be read fails with its own code (``MEDIA_*``) under both.
        - ``overwrite``: required to replace an existing ``output``; overwriting an input is
          always refused.
        - ``on_progress`` / ``cancel``: progress runs on the calling thread (callback exceptions
          fail with ``PROGRESS_CALLBACK_FAILED``); a call it makes on the same client is refused
          with ``INVALID_INPUT`` when no host could ever take it, so use another client or a higher
          ``concurrency``; ``cancel`` or Ctrl-C cleans up partial files
          and raises :class:`~alpha2.Alpha2AbortError` or ``KeyboardInterrupt``; an export whose
          file was already finished when ``cancel`` arrived returns.
        - ``video_decode`` / ``renderer``: override client defaults; ``auto`` decode retries once
          in software on ``DECODE_STALLED``.
        - Raises :class:`~alpha2.Alpha2ProjectValidationError` or :class:`~alpha2.Alpha2HostError`.
        """
        from .compose import Compiled  # here: compose imports this module

        if isinstance(project, Compiled):
            compiled = project
            project = compiled.project
            assets = _with_compiled_assets(compiled, assets)
            fonts = compiled.fonts if fonts is None else fonts
            if loudness is None and include_audio:
                loudness = compiled.loudness
        project_json, whole_end = _checked_project(project)
        output_text = _path_text(output, "output", "output must not be empty")
        if end_ticks is None:
            end_ticks = whole_end
            if end_ticks is None:
                raise _invalid("end_ticks is required for a project that shows nothing")
        if (
            not _safe_integer(start_ticks)
            or not _safe_integer(end_ticks)
            or end_ticks <= start_ticks
        ):
            raise _invalid("export range must be a non-empty integer tick range")
        if start_ticks < 0:
            raise _invalid("start_ticks must be 0 or more")
        rate = _frame_rate(
            frame_rate if frame_rate is not None else project["settings"]["frame_rate"]
        )
        memory_payload = _memory(memory)
        inputs = _request_inputs(
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            fonts,
            effects,
            remote_content_hash=remote_content_hash,
        )
        _check_video_decode("video_decode", video_decode)
        _check_renderer("renderer", renderer)
        # Apply the engine's container policy before starting a host.
        for field, value in (
            ("container", container),
            ("video_codec", video_codec),
            ("audio_codec", audio_codec),
        ):
            _optional_name(field, value)
        if not isinstance(alpha, bool):
            raise _invalid("alpha must be true or false")
        if bit_depth is not None and bit_depth not in (8, 10):
            raise _invalid(f"bit_depth: {bit_depth!r} is not 8 or 10")
        try:
            resolved_container, resolved_codec, _ = _native.resolve_export_format(
                container, os.path.splitext(output_text)[1][1:], video_codec, audio_codec
            )
            if resolved_codec is not None:
                _native.resolve_pixels(resolved_codec, resolved_container, bit_depth, alpha)
        except ValueError as error:
            raise _invalid(str(error)) from None
        if video_encoder is not None and (not isinstance(video_encoder, str) or not video_encoder):
            raise _invalid("video_encoder must be a non-empty FFmpeg encoder name")
        if strategy not in ("render", "prefer-copy", "require-copy"):
            raise _invalid("strategy must be render, prefer-copy, or require-copy")
        if input_policy not in ("auto", "gpu-required", "cpu-readback"):
            raise _invalid("input_policy must be auto, gpu-required, or cpu-readback")
        video_rate = _quality("video_quality", video_quality, ("bitrate", "mode", "quantizer"))
        audio_rate = _quality("audio_quality", audio_quality, ("bitrate",))
        loudness_payload = _loudness(loudness, include_audio)
        stems_payload = _stems(stems, include_audio)
        cache_payload = _render_cache(render_cache)

        payload: dict[str, Any] = {
            **inputs,
            "startTicks": start_ticks,
            "endTicks": end_ticks,
            "frameRate": rate,
            "includeAudio": _flag("include_audio", include_audio),
            "inputPolicy": input_policy,
            "strategy": strategy,
            "output": _absolute(output_text),
            "overwrite": _flag("overwrite", overwrite),
        }
        named: tuple[tuple[str, object], ...] = (
            ("container", container),
            ("videoCodec", video_codec),
            ("alpha", alpha or None),
            ("bitDepth", bit_depth),
            ("videoEncoder", video_encoder),
            ("videoQuality", video_rate),
            ("audioCodec", audio_codec),
            ("audioQuality", audio_rate),
            ("loudness", loudness_payload),
            ("stems", stems_payload),
            ("renderCache", cache_payload),
            ("memory", memory_payload),
        )
        for wire, named_value in named:
            if named_value is not None:
                payload[wire] = named_value

        mode = video_decode if video_decode is not None else self.video_decode
        drawn_by = renderer if renderer is not None else self.renderer
        try:
            return self._pool.request(  # type: ignore[no-any-return]
                "export",
                payload,
                project_json,
                _HostModes(mode, drawn_by, self.host_start_timeout),
                cancel,
                on_progress,
            )
        except Alpha2HostError as stall:
            # A hardware decoder stuck in the driver cannot be recovered in-process, so rerun with
            # software decode, on a host of that mode. Software stalls would recur and are not
            # retried.
            if (
                stall.code != "DECODE_STALLED"
                or stall.failure.get("resource") != "gpu"
                or (mode or self._pool.environment.get("ALPHA2_VIDEO_DECODE"))
                == "hardware-required"
            ):
                raise
            try:
                return self._pool.request(  # type: ignore[no-any-return]
                    "export",
                    payload,
                    project_json,
                    _HostModes("software", drawn_by, self.host_start_timeout),
                    cancel,
                    _marking_restart(on_progress),
                )
            except Alpha2HostError as retry_error:
                raise _record_decode_stall(retry_error, stall) from stall

    def export_audio(
        self,
        project: Mapping[str, Any] | Compiled,
        output: PathLike,
        *,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        resources: Mapping[str, Mapping[str, PathLike]] | None = None,
        media: Literal["original", "proxies"] = "original",
        remote_content_hash: RemoteContentHash | None = None,
        start_ticks: int = 0,
        end_ticks: int | None = None,
        frame_rate: Mapping[str, int] | tuple[int, int] | int | None = None,
        stems: Sequence[Stem] | None = None,
        container: Literal["mp4", "mov", "mkv", "webm", "wav"] | None = None,
        audio_codec: AudioCodec | None = None,
        audio_quality: str | Mapping[str, Any] | None = None,
        loudness: LoudnessTarget | None = None,
        memory: MemoryBudget | None = None,
        video_decode: VideoDecodeMode | None = None,
        overwrite: bool = False,
        on_progress: ProgressCallback | None = None,
        cancel: threading.Event | None = None,
    ) -> AudioExportResult:
        """Export only the audio mix of ``project`` to ``output`` without opening a GPU or renderer.

        - ``output`` extension selects container: ``.wav`` (``pcm-f32`` default, ``pcm-s24``,
          ``pcm-s16``) or ``.mp4``/``.m4a``/``.mov``/``.mkv``/``.webm`` (AAC or Opus).
        - ``start_ticks``, ``end_ticks``, ``frame_rate``, ``stems``, ``overwrite``, ``cancel``,
          and ``on_progress`` (phase ``samples``) match :meth:`export`, without video decode retry;
          here the stems are moved into place first and ``output`` last.
        """
        from .compose import Compiled

        if isinstance(project, Compiled):
            compiled = project
            project = compiled.project
            assets = _with_compiled_assets(compiled, assets)
            if loudness is None:
                loudness = compiled.loudness
        project_json, whole_end = _checked_project(project)
        output_text = _path_text(output, "output", "output must not be empty")
        if end_ticks is None:
            end_ticks = whole_end
            if end_ticks is None:
                raise _invalid("end_ticks is required for a project that shows nothing")
        if (
            not _safe_integer(start_ticks)
            or not _safe_integer(end_ticks)
            or end_ticks <= start_ticks
        ):
            raise _invalid("export range must be a non-empty integer tick range")
        if start_ticks < 0:
            raise _invalid("start_ticks must be 0 or more")
        rate = _frame_rate(
            frame_rate if frame_rate is not None else project["settings"]["frame_rate"]
        )
        memory_payload = _memory(memory)
        inputs = _request_inputs(
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            None,
            None,
            None,
            remote_content_hash=remote_content_hash,
            effect_resources=False,
        )
        _check_video_decode("video_decode", video_decode)
        for field, value in (("container", container), ("audio_codec", audio_codec)):
            _optional_name(field, value)
        try:
            _native.resolve_export_format(
                container, os.path.splitext(output_text)[1][1:], None, audio_codec, False, True
            )
        except ValueError as error:
            raise _invalid(str(error)) from None
        payload: dict[str, Any] = {
            **inputs,
            "startTicks": start_ticks,
            "endTicks": end_ticks,
            "frameRate": rate,
            "includeAudio": True,
            "includeVideo": False,
            "output": _absolute(output_text),
            "overwrite": _flag("overwrite", overwrite),
        }
        named: tuple[tuple[str, object], ...] = (
            ("container", container),
            ("audioCodec", audio_codec),
            ("audioQuality", _quality("audio_quality", audio_quality, ("bitrate",))),
            ("loudness", _loudness(loudness, True)),
            ("stems", _stems(stems, True)),
            ("memory", memory_payload),
        )
        for wire, named_value in named:
            if named_value is not None:
                payload[wire] = named_value
        mode = video_decode if video_decode is not None else self.video_decode
        return self._pool.request(  # type: ignore[no-any-return]
            "export",
            payload,
            project_json,
            _HostModes(mode, self.renderer, self.host_start_timeout),
            cancel,
            on_progress,
        )

    def stills(
        self,
        project: Mapping[str, Any] | Compiled,
        stills: Sequence[tuple[Time, PathLike | None]],
        *,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        resources: Mapping[str, Mapping[str, PathLike]] | None = None,
        media: Literal["original", "proxies"] = "original",
        remote_content_hash: RemoteContentHash | None = None,
        effect_assets: Mapping[str, PathLike] | None = None,
        fonts: Sequence[PathLike] | None = None,
        effects: Sequence[Mapping[str, Any]] | None = None,
        size: tuple[int, int] | None = None,
        alpha: bool = False,
        overwrite: bool = False,
        video_decode: VideoDecodeMode | None = None,
        renderer: RendererMode | None = None,
        cancel: threading.Event | None = None,
    ) -> StillResult:
        """Render 1 to 256 frames of ``project`` to 8-bit sRGB RGBA PNGs.

        - ``stills``: sequence of ``(time, path_or_None)`` pairs (seconds or
          :class:`~alpha2.Ticks`); ``None`` returns PNG bytes in the result's ``png`` field.
        - ``size``: optional ``(width, height)`` override (1..16384 each); ``alpha`` omits project
          background; other options match :meth:`export`.
        - Returns ``{"stills", "renderer", "timings"}``.
        """
        from .compose import Compiled  # here: compose imports this module

        if isinstance(project, Compiled):
            compiled = project
            project = compiled.project
            assets = _with_compiled_assets(compiled, assets)
            fonts = compiled.fonts if fonts is None else fonts
        project_json, _ = _checked_project(project)
        if isinstance(stills, (str, bytes, Mapping)) or not isinstance(stills, Sequence):
            raise _invalid("stills must be a list of (time, output) pairs")
        if not 1 <= len(stills) <= _MAX_STILLS:
            raise _invalid(f"a still request renders 1 to {_MAX_STILLS} stills, not {len(stills)}")
        entries: list[dict[str, Any]] = []
        outputs: dict[str, str] = {}
        for entry in stills:
            if not isinstance(entry, (tuple, list)) or len(entry) != 2:
                raise _invalid("stills must be a list of (time, output) pairs")
            time_value, output = entry
            try:
                at = to_ticks(time_value)
            except ValueError as error:
                raise _invalid(f"a still's time: {error}") from None
            if at < 0 or not _safe_integer(at):
                raise _invalid(
                    f"a still's time is from 0 to {_LARGEST_SAFE_INTEGER} ticks, not {time_value!r}"
                )
            if output is None:
                entries.append({"time": at})
                continue
            output_text = _path_text(
                output, "a still's output", "a still's output must not be empty"
            )
            absolute = _absolute(output_text)
            # Windows and macOS file systems are case- and normalization-insensitive.
            key = unicodedata.normalize("NFC", os.path.normpath(absolute)).lower()
            if key in outputs:
                raise _invalid(f"two stills write one file: {outputs[key]} and {output_text}")
            outputs[key] = output_text
            entries.append({"time": at, "output": absolute})
        payload: dict[str, Any] = {
            **_request_inputs(
                project,
                assets,
                proxies,
                frames,
                resources,
                media,
                effect_assets,
                fonts,
                effects,
                remote_content_hash=remote_content_hash,
            ),
            "stills": entries,
            "alpha": _flag("alpha", alpha),
            "overwrite": _flag("overwrite", overwrite),
        }
        if size is not None:
            if (
                not isinstance(size, (tuple, list))
                or len(size) != 2
                or not all(
                    _safe_integer(side) and 1 <= side <= _MAX_STILL_DIMENSION for side in size
                )
            ):
                raise _invalid(
                    f"size must be (width, height), each 1 to {_MAX_STILL_DIMENSION} pixels"
                )
            payload["size"] = {"width": size[0], "height": size[1]}
        _check_video_decode("video_decode", video_decode)
        _check_renderer("renderer", renderer)
        mode = video_decode if video_decode is not None else self.video_decode
        drawn_by = renderer if renderer is not None else self.renderer
        result, attachments = self._pool.request_with_attachments(
            "still",
            payload,
            project_json,
            _HostModes(mode, drawn_by, self.host_start_timeout),
            cancel,
            None,
        )
        for frame in result["stills"]:
            index = frame.get("attachment")
            if index is None:
                continue
            if (
                not _safe_integer(index)
                or not 0 <= index < len(attachments)
                or attachments[index]["type"] != "image/png"
            ):
                raise Alpha2HostError(
                    "INVALID_RESPONSE",
                    f"a still names attachment {index!r}, which the response has no PNG for",
                )
            frame["png"] = attachments[index]["data"]
        return result  # type: ignore[no-any-return]

    def still(
        self,
        project: Mapping[str, Any] | Compiled,
        time: Time,
        output: PathLike | None = None,
        **options: Any,
    ) -> StillResult:
        """One frame of ``project`` at ``time`` to the PNG ``output``, or to ``png`` bytes in the
        result without one: :meth:`stills` of one."""
        return self.stills(project, [(time, output)], **options)

    def extract(
        self,
        project: Mapping[str, Any],
        request: Mapping[str, Any],
        extractor: Any = None,
        *,
        plugin: ExtractPlugin | None = None,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        resources: Mapping[str, Mapping[str, PathLike]] | None = None,
        media: Literal["original", "proxies"] = "original",
        remote_content_hash: RemoteContentHash | None = None,
        effect_assets: Mapping[str, PathLike] | None = None,
        fonts: Sequence[PathLike] | None = None,
        effects: Sequence[Mapping[str, Any]] | None = None,
        on_progress: Callable[[ExtractProgress], object] | None = None,
        cancel: threading.Event | None = None,
    ) -> dict[str, Any]:
        """Run a client-side ``extractor`` (:class:`alpha2.extract.Extractor`) or host ``plugin``.

        - Returns ``{"dataSets", "timings"}`` with validated data sets and provenance, sorted by
          output name; pick a set by its ``id``.
        - Render inputs (``frames``, ``resources``, ``effect_assets``, ``fonts``, ``effects``)
          match :meth:`stills` and apply to timeline inputs only.
        - Raises :class:`~alpha2.Alpha2HostError` (``INVALID_EMIT``, ``EXTRACTOR_FAILED``,
          ``EXTRACTOR_TIMEOUT``, ``PLUGIN_*``) or :class:`~alpha2.Alpha2AbortError` on ``cancel``.
        """
        if (extractor is None) == (plugin is None):
            raise _invalid("extract runs either a client-side extractor or a plugin")
        project_json, _ = _checked_project(project)
        runs: dict[str, Any]
        if extractor is not None:
            descriptor = extractor.describe()
            problem = schema_problem(descriptor.get("params_schema"), request.get("params", {}))
            if problem is not None:
                raise _invalid(f"invalid params: {problem}")
            runs = {"descriptor": descriptor}
        else:
            runs = {"plugin": _plugin_payload(plugin)}
        read = request.get("input")
        from_timeline = isinstance(read, Mapping) and read.get("from") == "timeline"
        inputs = _request_inputs(
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            fonts,
            effects,
            remote_content_hash=remote_content_hash,
            effect_resources=from_timeline,
        )
        payload = {**inputs, "request": dict(request), **runs}
        return self._pool.request(  # type: ignore[no-any-return]
            "extract",
            payload,
            project_json,
            _HostModes(self.video_decode, self.renderer, self.host_start_timeout),
            cancel,
            None,
            _Extraction(extractor, on_progress),
        )

    def process_plugin(
        self,
        project: Mapping[str, Any],
        plugin: ExtractPlugin,
        input: Mapping[str, Any],
        outputs: Mapping[str, PathLike],
        *,
        params: Mapping[str, Any] | None = None,
        assets: Mapping[str, PathLike] | None = None,
        proxies: Mapping[str, Sequence[ProxyFile]] | None = None,
        frames: Mapping[str, Sequence[PathLike | None]] | None = None,
        resources: Mapping[str, Mapping[str, PathLike]] | None = None,
        media: Literal["original", "proxies"] = "original",
        remote_content_hash: RemoteContentHash | None = None,
        effect_assets: Mapping[str, PathLike] | None = None,
        fonts: Sequence[PathLike] | None = None,
        effects: Sequence[Mapping[str, Any]] | None = None,
        overwrite: bool = False,
        on_progress: Callable[[ProcessProgress], object] | None = None,
        cancel: threading.Event | None = None,
    ) -> ProcessPluginResult:
        """Run a processor ``plugin`` inside the host, writing derived media files to ``outputs``.

        - Returns ``{"outputs", "madeBy"}`` with per-output file metadata and plugin provenance.
        - ``overwrite``: required to replace existing files in ``outputs``; overwriting an input is
          always refused.
        - Render inputs (``frames``, ``resources``, ``effect_assets``, ``fonts``, ``effects``)
          match :meth:`extract` and apply to timeline inputs only.
        - Raises :class:`~alpha2.Alpha2HostError` or :class:`~alpha2.Alpha2AbortError` on
          ``cancel``.
        """
        project_json, _ = _checked_project(project)
        if not isinstance(input, Mapping):
            raise _invalid("input must be a mapping")
        if params is not None and not isinstance(params, Mapping):
            raise _invalid("params must be a mapping")
        if not isinstance(outputs, Mapping) or len(outputs) == 0:
            raise _invalid("outputs must map at least one output name to a file path")
        resolved_outputs: dict[str, str] = {}
        for name, path in outputs.items():
            problem = "outputs must map non-empty names to file paths"
            if not isinstance(name, str) or not name:
                raise _invalid(problem)
            resolved_outputs[name] = _absolute(_path_text(path, f"outputs[{name!r}]", problem))
        plugin_data = _plugin_payload(plugin)
        from_timeline = input.get("from") == "timeline"
        inputs = _request_inputs(
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            fonts,
            effects,
            remote_content_hash=remote_content_hash,
            effect_resources=from_timeline,
        )
        payload = {
            **inputs,
            "plugin": plugin_data,
            "input": dict(input),
            "params": dict(params) if params is not None else {},
            "outputs": resolved_outputs,
            "overwrite": _flag("overwrite", overwrite),
        }
        return self._pool.request(  # type: ignore[no-any-return]
            "processPlugin",
            payload,
            project_json,
            _HostModes(self.video_decode, self.renderer, self.host_start_timeout),
            cancel,
            None,
            None,
            on_progress,
        )

    def close(self) -> None:
        """Ends the client's idle hosts and returns once they have exited.

        A host running a request ends when that request does. A later request starts new hosts.
        """
        self._pool.close()

    def __enter__(self) -> HostClient:
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


_MAX_STILLS = 256
_MAX_STILL_DIMENSION = 16384


def _record_decode_stall(retry_error: Alpha2HostError, stall: Alpha2HostError) -> Alpha2HostError:
    note: dict[str, Any] = {
        "hostCode": stall.code,
        "code": stall.failure.get("code"),
        "phase": stall.failure.get("phase"),
        "message": stall.message,
    }
    if stall.stderr is not None:
        note["stderr"] = stall.stderr
    retry_error.failure = {
        **retry_error.failure,
        "diagnostics": {**(retry_error.failure.get("diagnostics") or {}), "decodeStall": note},
    }
    return retry_error


def _utf8_tail(data: bytes, limit: int) -> str:
    start = max(0, len(data) - limit)
    while start < len(data) and data[start] & 0xC0 == 0x80:
        start += 1
    text = data[start:].decode("utf-8", errors="replace")
    # Invalid bytes decode to U+FFFD (three bytes), so trim from the front again to fit.
    excess = len(text.encode("utf-8")) - limit
    index = 0
    while excess > 0 and index < len(text):
        excess -= len(text[index].encode("utf-8"))
        index += 1
    return text[index:]


def _ended(returncode: int | None) -> tuple[int | None, str | None]:
    if returncode is not None and returncode < 0 and sys.platform != "win32":
        try:
            return None, signals.Signals(-returncode).name
        except ValueError:
            return None, str(-returncode)
    return returncode, None


def _client_environment(cache_directory: str | None) -> dict[str, str]:
    environment = dict(os.environ)
    cache = cache_directory or environment.get("ALPHA2_HOST_CACHE_DIR", "")
    if cache.strip():
        environment["ALPHA2_HOST_CACHE_DIR"] = os.path.abspath(cache)
    return environment


class _HostKey(NamedTuple):
    video_decode: str | None
    renderer: str | None
    openh264_generation: int


@dataclass(frozen=True)
class _HostModes:
    video_decode: str | None
    renderer: str | None
    start_timeout: float | None = _host_start.DEFAULT_HOST_START_TIMEOUT

    def environment(self, base: Mapping[str, str]) -> dict[str, str]:
        named = {
            variable: value
            for variable, value in (
                ("ALPHA2_VIDEO_DECODE", self.video_decode),
                ("ALPHA2_RENDERER", self.renderer),
            )
            if value is not None
        }
        return {**base, **named}

    def key(self, base: Mapping[str, str]) -> _HostKey:
        environment = self.environment(base)
        return _HostKey(
            environment.get("ALPHA2_VIDEO_DECODE"),
            environment.get("ALPHA2_RENDERER"),
            openh264_install_generation(),
        )


class _Host:
    def __init__(
        self,
        pool: _Pool,
        binary: Path,
        modes: _HostModes,
        key: _HostKey,
        holder: list[_Host],
    ) -> None:
        self.pool = pool
        self.key = key
        self.start_timeout = modes.start_timeout
        self.start_timed_out = False
        self.start_number = 0
        self.oom_kills_at_spawn = _host_start.oom_kill_count()
        self.owner: queue.Queue[tuple[str, Any]] | None = None
        self.holder: int | None = None
        self.ready = False
        self.available = True
        self.alive = True
        self.input_closed = False
        self.running = False
        self.exited = threading.Event()
        self.exit_status: tuple[int | None, str | None] = (None, None)
        self._stderr = bytearray()
        self._stderr_total = 0
        self._stderr_changed = threading.Condition()
        self._writes: queue.Queue[bytes | None] = queue.Queue()
        self._queued = 0
        self._written = 0
        self._named_request: str | None = None
        self._readers = [
            threading.Thread(target=self._read_stdout, daemon=True),
            threading.Thread(target=self._read_stderr, daemon=True),
        ]
        self._writer = threading.Thread(target=self._write, daemon=True)
        self._threads = [
            *self._readers,
            self._writer,
            threading.Thread(target=self._wait, daemon=True),
        ]
        self._start_timer: threading.Timer | None = None
        if modes.start_timeout is not None and modes.start_timeout <= threading.TIMEOUT_MAX:
            self._start_timer = threading.Timer(
                modes.start_timeout, pool.start_expired, args=(self,)
            )
            self._start_timer.daemon = True
            self._threads.append(self._start_timer)
        self.process = subprocess.Popen(
            [str(binary), "serve", *pool.serve_flags],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=modes.environment(pool.environment),
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            process_group=None if sys.platform == "win32" else 0,
        )
        holder.append(self)

    def start(self) -> None:
        for thread in self._threads:
            thread.start()

    def threads_started(self) -> bool:
        return all(thread.ident is not None for thread in self._threads)

    @property
    def leaving(self) -> bool:
        return self.alive and (self.input_closed or (not self.available and self.owner is None))

    def cancel_start_timer(self) -> None:
        if self._start_timer is not None:
            self._start_timer.cancel()

    def abandon(self) -> None:
        self.cancel_start_timer()
        self.kill()
        self.process.wait()
        self.close_input()
        for thread in self._readers:
            if thread.ident is not None:
                thread.join(_HOST_SHUTDOWN_TIMEOUT)
        streams = (self.process.stdout, self.process.stderr, self.process.stdin)
        for thread, stream in zip((*self._readers, self._writer), streams, strict=True):
            if stream is not None and (thread.ident is None or not thread.is_alive()):
                try:
                    stream.close()
                except (OSError, ValueError):
                    pass

    def keep_stderr(self, data: bytes) -> None:
        with self._stderr_changed:
            self._stderr += data
            self._stderr_total += len(data)
            if len(self._stderr) > STDERR_TAIL_BYTES:
                del self._stderr[: len(self._stderr) - STDERR_TAIL_BYTES]
            self._stderr_changed.notify_all()

    def stderr_mark(self) -> int:
        with self._stderr_changed:
            return self._stderr_total

    def stderr_since(self, mark: int) -> str:
        with self._stderr_changed:
            count = min(self._stderr_total - mark, len(self._stderr))
            data = bytes(self._stderr[len(self._stderr) - count :]) if count > 0 else b""
        return _utf8_tail(data, STDERR_TAIL_BYTES)

    def settle_stderr(self) -> None:
        deadline = time.monotonic() + _STDERR_SETTLE_SECONDS
        with self._stderr_changed:
            while time.monotonic() < deadline and self._readers[1].is_alive():
                seen = self._stderr_total
                self._stderr_changed.wait(_STDERR_QUIET_SECONDS)
                if self._stderr_total == seen and not self._stderr_pending():
                    break
        if self.process.poll() is not None:
            self._readers[0].join(max(0.0, deadline - time.monotonic()))

    def _stderr_pending(self) -> bool:
        if sys.platform == "win32" or self.process.stderr is None:
            return False
        import select

        try:
            readable, _, _ = select.select([self.process.stderr], [], [], 0)
        except (OSError, ValueError):
            return False
        return bool(readable)

    def _read_stdout(self) -> None:
        assert self.process.stdout is not None
        try:
            for kind, value in _wire.read(self.process.stdout):
                if isinstance(value, bytes):
                    self.keep_stderr(value)
                else:
                    self.pool.received(self, kind, value)
        except (OSError, ValueError):
            pass

    def _read_stderr(self) -> None:
        assert self.process.stderr is not None
        try:
            while chunk := self.process.stderr.read1(65_536):  # type: ignore[attr-defined]
                self.keep_stderr(chunk)
        except (OSError, ValueError):
            pass

    def _write(self) -> None:
        stdin = self.process.stdin
        assert stdin is not None
        try:
            while (framed := self._writes.get()) is not None:
                if self._ended_unseen():
                    raise BrokenPipeError("alpha2-host has ended")
                _wire.write(stdin, framed)
                self._written += 1
        except (OSError, ValueError) as error:
            self.pool.received(self, "write-failed", error)
        try:
            stdin.close()
        except (OSError, ValueError):
            pass

    def _ended_unseen(self) -> bool:
        if sys.platform != "win32":
            return False
        import _winapi

        handle = self.process._handle  # type: ignore[attr-defined,unused-ignore]
        return _winapi.GetExitCodeProcess(handle) != _winapi.STILL_ACTIVE

    def _wait(self) -> None:
        self.process.wait()
        # A grandchild may hold the pipes open, so wait only until the timeout, and leave open any
        # stream whose reader is still blocked (closing it would wait for that reader).
        deadline = time.monotonic() + _HOST_SHUTDOWN_TIMEOUT
        for thread in self._readers:
            thread.join(max(0.0, deadline - time.monotonic()))
        for thread, stream in zip(
            self._readers, (self.process.stdout, self.process.stderr), strict=True
        ):
            if stream is not None and not thread.is_alive():
                stream.close()
        self.exit_status = _ended(self.process.returncode)
        self.pool.exited(self)
        self.exited.set()

    def send(self, framed: bytes) -> int:
        self._queued += 1
        self._writes.put(framed)
        return self._queued

    def name_request(self, request_id: str) -> None:
        self._named_request = request_id

    def took(self, sent: int, request_id: str) -> bool:
        return self._written >= sent or self._named_request == request_id

    def close_input(self) -> None:
        self._writes.put(None)

    def end_after_input(self) -> None:
        try:
            self.process.wait(_HOST_SHUTDOWN_TIMEOUT)
            return
        except subprocess.TimeoutExpired:
            self.terminate()
        try:
            self.process.wait(_HOST_SHUTDOWN_TIMEOUT)
        except subprocess.TimeoutExpired:
            self.kill()

    def terminate(self) -> None:
        if self.process.poll() is None:
            try:
                self.process.terminate()
            except OSError:
                pass

    def kill(self) -> None:
        try:
            self.process.kill()
        except OSError:
            pass

    def release_inherited(self, null: int) -> None:
        for stream in (self.process.stdin, self.process.stdout, self.process.stderr):
            if stream is not None:
                try:
                    os.dup2(null, stream.fileno())
                except (OSError, ValueError):
                    pass
        self.alive = False
        self.available = False
        self.input_closed = True


def _error_from_host(error: dict[str, Any], stderr: str, phase: ExportPhase) -> Alpha2HostError:
    failure = None
    if isinstance(error.get("failure"), dict):
        failure = {**error["failure"], "message": error["message"], "stderr": stderr}
    options: dict[str, Any] = {"failure": failure, "stderr": stderr, "phase": phase}
    if error["code"] == "GPU_INIT_FAILED":
        return Alpha2GpuInitializationError(error["message"], **options)
    if error["code"] == "CONFORM_FAILED" and error.get("details") is not None:
        return Alpha2ConformError(error["message"], error["details"], **options)
    details = error.get("details")
    if (
        error["code"] == "OUTPUT_PUBLISH_FAILED"
        and isinstance(details, dict)
        and isinstance(details.get("keptPath"), str)
    ):
        options["kept_path"] = details["keptPath"]
    if isinstance(details, dict):
        options["details"] = details
    return Alpha2HostError(error["code"], error["message"], **options)


class _Pool:
    def __init__(
        self,
        binary: Path,
        limit: int,
        environment: Mapping[str, str],
        serve_flags: Sequence[str] = (),
    ) -> None:
        self.binary = binary
        self.limit = limit
        self.environment = environment
        self.serve_flags = tuple(serve_flags)
        self._condition = threading.Condition()
        self._hosts: list[_Host] = []
        self._starting = 0
        self._waiting: collections.deque[object] = collections.deque()
        self._started = 0
        self._started_when_lost: dict[tuple[str, str, str | None], int] = {}
        self._process_id = os.getpid()
        self._blocked: dict[int, _Probe | None] = {}
        _pools.add(self)

    def forget_after_fork(self, null: int) -> None:
        self._process_id = os.getpid()
        self._condition = threading.Condition()
        for host in self._hosts:
            host.release_inherited(null)
        self._hosts = []
        self._waiting = collections.deque()
        self._starting = 0
        self._blocked = {}

    def received(self, host: _Host, kind: str, value: Any) -> None:
        with self._condition:
            if kind == "message":
                if "requestId" in value:
                    host.name_request(value["requestId"])
                if value.get("type") == "state":
                    if host.start_timed_out:
                        return
                    if value["state"] != "ready":
                        host.available = False
                    elif (client := package_version()) is not None and (
                        reported := value["details"].get("hostVersion")
                    ) != client:
                        # A host of another release is never used, whatever it is asked.
                        host.available = False
                        kind, value = "other-release", reported
                    else:
                        host.ready = True
                        host.cancel_start_timer()
                    if (
                        kind == "message"
                        and host.ready
                        and self._may_regain(
                            value["details"].get("degradations", ()), host.start_number
                        )
                    ):
                        host.available = False
                elif value.get("type") == "fatal" or value.get("hostState") == "draining":
                    host.available = False
            elif kind in ("invalid", "write-failed", "foreign"):
                host.available = False
            if host.owner is not None:
                host.owner.put((kind, value))
            elif not host.available:
                self._retire(host)
            self._condition.notify_all()

    def _may_regain(self, degradations: Iterable[Mapping[str, Any]], start_number: int) -> bool:
        regain = False
        for lost in degradations:
            loss = (lost["kind"], lost["name"], lost["on"])
            started_then = self._started_when_lost.setdefault(loss, self._started)
            if start_number <= started_then:
                regain = True
        return regain

    def start_expired(self, host: _Host) -> None:
        with self._condition:
            if host.ready or not host.alive:
                return
            host.start_timed_out = True
            host.available = False
            host.kill()
            self._condition.notify_all()

    def exited(self, host: _Host) -> None:
        with self._condition:
            host.cancel_start_timer()
            host.alive = False
            host.available = False
            # The writer waits for this to end; nothing more will be written to a host that is gone.
            if not host.input_closed:
                host.input_closed = True
                host.close_input()
            if host in self._hosts:
                self._hosts.remove(host)
            if host.owner is not None:
                host.owner.put(("exit", host.exit_status))
            self._condition.notify_all()

    def _retire(self, host: _Host) -> None:
        host.available = False
        if host.alive and not host.input_closed:
            host.input_closed = True
            host.close_input()
            threading.Thread(target=host.end_after_input, daemon=True).start()

    def close(self) -> None:
        with self._condition:
            idle = [host for host in self._hosts if host.owner is None]
            for host in self._hosts:
                host.available = False
            for host in idle:
                self._retire(host)
            self._condition.notify_all()
        for host in idle:
            host.exited.wait()

    def drop_without_locking(self) -> None:
        if self._process_id != os.getpid():
            return
        kept = [host for host in self._hosts.copy() if host.alive and not host.input_closed]
        for host in kept:
            host.terminate()
        if kept:
            warnings.warn(
                "a HostClient was dropped without close(); its alpha2-host processes were ended",
                ResourceWarning,
                stacklevel=2,
            )

    @contextlib.contextmanager
    def blocking(self, probe: _Probe | None = None) -> Iterator[None]:
        caller = threading.get_ident()
        with self._condition:
            self._blocked[caller] = probe
            if self._waits_for_itself(caller):
                del self._blocked[caller]
                raise _invalid(
                    "no host can ever take this call: it was made from a progress callback or an "
                    "extractor step, and every host of the client waits for such a call; use "
                    "another client or a higher concurrency"
                )
        try:
            yield
        finally:
            with self._condition:
                self._blocked.pop(caller, None)

    def _waits_for_itself(self, caller: int) -> bool:
        blocked = {
            thread
            for thread, probe in self._blocked.items()
            if probe is None or not probe.done.is_set()
        }
        holders = [
            None if host.owner is None else host.holder for host in self._hosts if host.alive
        ]
        return (
            self._starting == 0
            and len(holders) >= self.limit
            and caller in holders
            and all(holder in blocked for holder in holders)
        )

    @contextlib.contextmanager
    def _lease(
        self,
        modes: _HostModes,
        events: queue.Queue[tuple[str, Any]],
        cancel: threading.Event | None,
    ) -> Iterator[tuple[_Host, bool]]:
        key = modes.key(self.environment)
        ticket = object()
        caller = threading.get_ident()
        host: _Host | None = None
        spawned: list[_Host] = []
        fresh = False
        starting = False
        start_number = 0
        try:
            with self._condition, self.blocking():
                self._waiting.append(ticket)
                try:
                    while True:
                        if cancel is not None and cancel.is_set():
                            raise Alpha2AbortError()
                        if self._waiting[0] is ticket:
                            idle = [
                                host
                                for host in self._hosts
                                if host.available and host.ready and host.owner is None
                            ]
                            match = next((host for host in idle if host.key == key), None)
                            if match is not None:
                                match.owner = events
                                match.holder = caller
                                host = match
                                break
                            alive = sum(1 for host in self._hosts if host.alive)
                            if alive + self._starting < self.limit:
                                self._starting += 1
                                self._started += 1
                                start_number = self._started
                                starting = True
                                break
                            if idle and not any(host.leaving for host in self._hosts):
                                self._retire(idle[0])
                        self._condition.wait(_POLL_SECONDS)
                finally:
                    self._waiting.remove(ticket)
                    self._condition.notify_all()
            if host is None:
                fresh = True
                host = self._spawn(modes, key, spawned)
                with self._condition:
                    self._starting -= 1
                    starting = False
                    host.owner = events
                    host.holder = caller
                    host.start_number = start_number
                    self._hosts.append(host)
                host.start()
            yield host, fresh
        finally:
            if starting:
                with self._condition:
                    self._starting -= 1
                    self._condition.notify_all()
            if host is None and spawned:
                host = spawned[0]
            if host is not None:
                if fresh and not host.threads_started():
                    host.abandon()
                    with self._condition:
                        host.alive = False
                        host.available = False
                        host.owner = None
                        if host in self._hosts:
                            self._hosts.remove(host)
                        self._condition.notify_all()
                else:
                    self._release(host)

    def _spawn(self, modes: _HostModes, key: _HostKey, holder: list[_Host]) -> _Host:
        binary = self.binary
        # Windows starts a batch file only through a shell, which this never asks for.
        if sys.platform == "win32" and binary.suffix.lower() in (".bat", ".cmd"):
            raise Alpha2HostError(
                "HOST_NOT_EXECUTABLE",
                f"alpha2-host must be the executable, not a batch file: {binary}",
            )
        if not os.access(binary, os.F_OK if sys.platform == "win32" else os.X_OK):
            raise Alpha2HostError("HOST_NOT_EXECUTABLE", f"cannot execute alpha2-host: {binary}")
        # macOS would hold a quarantined host on an approval prompt nobody may answer.
        if sys.platform == "darwin":
            refusal = _quarantine_check(binary, self.environment.get("ALPHA2_OPENH264_LIBRARY"))
            if refusal is not None:
                raise Alpha2HostError("HOST_QUARANTINED", refusal)
        try:
            return _Host(self, binary, modes, key, holder)
        except OSError as cause:
            refused = _host_start.spawn_refusal(binary, cause)
            if refused is not None:
                raise Alpha2HostError(*refused) from cause
            raise Alpha2HostError(
                "HOST_START_FAILED", f"could not start alpha2-host: {cause}"
            ) from cause

    def _release(self, host: _Host) -> None:
        if host.running:
            # A host that may still run the request never serves another.
            self._end(host, kill=True)
            host.running = False
        with self._condition:
            host.owner = None
            if not host.available:
                self._retire(host)
            self._condition.notify_all()

    def _end(self, host: _Host, *, kill: bool = False) -> None:
        with self._condition:
            host.available = False
            if not host.input_closed:
                host.input_closed = True
                host.close_input()
        if kill:
            host.kill()
        else:
            host.terminate()
            try:
                host.process.wait(_HOST_SHUTDOWN_TIMEOUT)
            except subprocess.TimeoutExpired:
                host.kill()
        host.process.wait()

    def request(
        self,
        operation: str,
        payload: dict[str, Any],
        project: str | None,
        modes: _HostModes,
        cancel: threading.Event | None,
        on_progress: ProgressCallback | None,
        extraction: _Extraction | None = None,
        on_process_progress: Callable[[ProcessProgress], object] | None = None,
    ) -> Any:
        return self.request_with_attachments(
            operation,
            payload,
            project,
            modes,
            cancel,
            on_progress,
            extraction,
            on_process_progress,
        )[0]

    def request_with_attachments(
        self,
        operation: str,
        payload: dict[str, Any],
        project: str | None,
        modes: _HostModes,
        cancel: threading.Event | None,
        on_progress: ProgressCallback | None,
        extraction: _Extraction | None = None,
        on_process_progress: Callable[[ProcessProgress], object] | None = None,
    ) -> tuple[Any, list[dict[str, Any]]]:
        if cancel is not None and cancel.is_set():
            raise Alpha2AbortError()
        request_id = f"python-{os.getpid()}-{int(time.time() * 1000)}-{next(_request_sequence)}"
        try:
            body = _wire.encode(create_request(operation, request_id, payload), project)
        except (TypeError, ValueError) as cause:
            raise Alpha2HostError(
                "INVALID_INPUT", f"the {operation} request cannot be written as JSON: {cause}"
            ) from cause
        # The host would create its GPU device before refusing an oversized request.
        if len(body) > _wire.MAX_REQUEST_BYTES:
            raise _invalid(
                f"the {operation} request is {len(body)} bytes of JSON; the host reads at most "
                f"{_wire.MAX_REQUEST_BYTES}"
            )
        framed = _wire.frame(body)
        resends = 0
        while True:
            events: queue.Queue[tuple[str, Any]] = queue.Queue()
            try:
                with self._lease(modes, events, cancel) as (host, fresh):
                    return self._run(
                        host,
                        fresh,
                        events,
                        framed,
                        request_id,
                        cancel,
                        on_progress,
                        extraction,
                        on_process_progress,
                    )
            except _Unsent as unsent:
                if resends >= _MAX_RESENDS:
                    raise unsent.error from None
                resends += 1
            except Alpha2HostError as error:
                if error.code != "HOST_RETIRING" or resends >= _MAX_RESENDS:
                    raise
                resends += 1

    def _run(
        self,
        host: _Host,
        fresh: bool,
        events: queue.Queue[tuple[str, Any]],
        framed: bytes,
        request_id: str,
        cancel: threading.Event | None,
        on_progress: ProgressCallback | None,
        extraction: _Extraction | None = None,
        on_process_progress: Callable[[ProcessProgress], object] | None = None,
    ) -> tuple[Any, list[dict[str, Any]]]:
        binary = self.binary
        last_phase: str | None = None

        def phase_now() -> ExportPhase:
            if last_phase == "finalizing":
                return "mux"
            if last_phase == "samples":
                return "encode"
            return "render" if last_phase == "frames" else "prepare"

        # A new host's start belongs to the request, so its stderr counts from the spawn.
        stderr_mark = 0
        oom_kills_before = host.oom_kills_at_spawn
        sent = 0

        def send() -> None:
            nonlocal sent, stderr_mark, oom_kills_before
            if not fresh:
                stderr_mark = host.stderr_mark()
            oom_kills_before = _host_start.oom_kill_count()
            host.running = True
            sent = host.send(framed)

        if not fresh:
            send()
        # A protocol error is built once stderr has settled, since it may be read after the answer.
        outcome: tuple[bool, Any] | None = None
        exit_status: tuple[int | None, str | None] | None = None
        write_failed_at: float | None = None
        write_error: BaseException | None = None
        cancelled = False
        try:
            while outcome is None and exit_status is None:
                if cancel is not None and cancel.is_set():
                    outcome = (False, Alpha2AbortError())
                    cancelled = True
                    break
                if host.start_timed_out:
                    assert host.start_timeout is not None
                    host.process.wait()
                    host.settle_stderr()
                    outcome = (
                        False,
                        Alpha2HostError(
                            "HOST_START_TIMEOUT",
                            _host_start.start_timeout_message(binary, host.start_timeout),
                            stderr=host.stderr_since(stderr_mark),
                        ),
                    )
                    break
                if write_failed_at is not None:
                    # A process the host started may keep its stdout open, so the exit event that
                    # waits for stdout can come late; the process itself says it has ended.
                    returncode = host.process.poll()
                    if returncode is not None and not host.took(sent, request_id):
                        exit_status = _ended(returncode)
                        host.running = False
                        break
                    if (
                        returncode is None
                        and time.monotonic() - write_failed_at > _HOST_SHUTDOWN_TIMEOUT
                    ):
                        outcome = (False, Alpha2HostError("HOST_WRITE_FAILED", str(write_error)))
                        break
                try:
                    kind, value = events.get(timeout=_POLL_SECONDS)
                except queue.Empty:
                    continue
                if kind == "exit":
                    if host.start_timed_out:
                        continue
                    exit_status = value
                    host.running = False
                    break
                if kind == "write-failed":
                    # The host's fatal message and exit, which arrive later, name the cause.
                    write_error = value
                    write_failed_at = time.monotonic()
                    continue
                if kind in ("foreign", "other-release"):
                    host.kill()
                    host.process.wait()
                    host.settle_stderr()
                    text = (
                        _host_start.protocol_mismatch_message(binary, value, PROTOCOL_VERSION)
                        if kind == "foreign"
                        else _host_start.version_mismatch_message(
                            binary, value, package_version() or "unknown"
                        )
                    )
                    outcome = (
                        False,
                        Alpha2HostError(
                            "HOST_VERSION_MISMATCH", text, stderr=host.stderr_since(stderr_mark)
                        ),
                    )
                    break
                if kind == "invalid":
                    outcome = (
                        False,
                        Alpha2HostError(
                            "INVALID_RESPONSE",
                            f"alpha2-host wrote an invalid message: {value}",
                            phase=phase_now(),
                        ),
                    )
                    break
                message: dict[str, Any] = value
                if message.get("type") == "state":
                    if not sent and message["state"] == "ready":
                        send()
                    elif not sent:
                        outcome = (
                            False,
                            (
                                {
                                    "code": "HOST_RETIRING",
                                    "message": "alpha2-host began draining before it took the "
                                    f"request ({message['reason']})",
                                },
                                phase_now(),
                            ),
                        )
                        break
                    continue
                if message.get("type") == "fatal":
                    outcome = (False, (message["error"], phase_now()))
                    host.running = False
                    break
                if message.get("type") == "extract.step":
                    if message["requestId"] != request_id or extraction is None:
                        continue
                    ack = take_step(extraction.extractor, message, message.get("attachments", []))
                    seq = {"seq": message["seq"]}
                    try:
                        body = _wire.encode(create_request("extract.ack", request_id, seq | ack))
                    except (TypeError, ValueError) as cause:
                        failed = {"error": {"message": f"the step's emits cannot be sent: {cause}"}}
                        body = _wire.encode(create_request("extract.ack", request_id, seq | failed))
                    host.send(_wire.frame(body))
                    continue
                if message.get("type") == "progress" and message.get("phase") == "extract":
                    if message["requestId"] != request_id or extraction is None:
                        continue
                    if extraction.on_progress is not None:
                        try:
                            extraction.on_progress(
                                ExtractProgress(
                                    stage=message["stage"],
                                    pass_index=message["pass"],
                                    completed=message["completed"],
                                    total=message["total"],
                                    covered=message["covered"],
                                    span=message["span"],
                                )
                            )
                        except Exception as cause:  # noqa: BLE001 - reported as the request's failure
                            error = Alpha2HostError(
                                "PROGRESS_CALLBACK_FAILED",
                                "on_progress callback raised",
                                phase=phase_now(),
                            )
                            error.__cause__ = cause
                            outcome = (False, error)
                            cancelled = True
                            break
                    continue
                if message.get("type") == "progress" and message.get("phase") == "process":
                    if message["requestId"] != request_id:
                        continue
                    if on_process_progress is not None:
                        try:
                            on_process_progress(
                                ProcessProgress(
                                    completed=message["completed"],
                                    total=message["total"],
                                    stage=message.get("stage"),
                                    pass_index=message.get("pass"),
                                    covered=message.get("covered"),
                                    span=message.get("span"),
                                )
                            )
                        except Exception as cause:  # noqa: BLE001 - reported as the request's failure
                            error = Alpha2HostError(
                                "PROGRESS_CALLBACK_FAILED",
                                "on_progress callback raised",
                                phase=phase_now(),
                            )
                            error.__cause__ = cause
                            outcome = (False, error)
                            cancelled = True
                            break
                    continue
                if message.get("type") == "progress":
                    if message["requestId"] != request_id:
                        continue
                    last_phase = message.get("phase", "frames")
                    if on_progress is not None:
                        try:
                            on_progress(
                                ExportProgress(
                                    message.get("phase", "frames"),
                                    message["completed"],
                                    message["total"],
                                    message.get("restarted") is True,
                                )
                            )
                        except Exception as cause:  # noqa: BLE001 - reported as the export's failure
                            error = Alpha2HostError(
                                "PROGRESS_CALLBACK_FAILED",
                                "on_progress callback raised",
                                phase=phase_now(),
                            )
                            error.__cause__ = cause
                            outcome = (False, error)
                            cancelled = True
                            break
                    continue
                # One request runs at a time, so an answer without a readable id is ours.
                if not sent or message["requestId"] not in (request_id, UNREAD_REQUEST_ID):
                    continue
                outcome = (
                    (True, (message["result"], message.get("attachments", [])))
                    if message["ok"]
                    else (False, (message["error"], phase_now()))
                )
                host.running = False
            if cancelled and sent:
                answer = self._cancel(host, events, request_id, sent)
                host.running = False
                if answer is not None and outcome is not None:
                    outcome = _stopped_outcome(outcome[1], answer)
        except KeyboardInterrupt:
            # Ctrl-C cancels like an abort, so the partial file is removed; a second one kills.
            if not cancelled:
                try:
                    if sent:
                        self._cancel(host, events, request_id, sent)
                    else:
                        self._discard(host)
                except KeyboardInterrupt:
                    self._end(host, kill=True)
                    host.running = False
                    raise
                host.running = False
                raise
            self._end(host, kill=True)
            host.running = False
            raise
        except BaseException:
            # Anything else leaving mid-request (a signal handler, a task queue's time limit)
            # cancels the same way, so nothing is published after the call failed.
            if host.running:
                try:
                    self._cancel(host, events, request_id, sent)
                except BaseException:  # noqa: BLE001 - the original is re-raised
                    self._end(host, kill=True)
                host.running = False
            elif not sent:
                self._discard(host)
            raise

        signal_name = exit_status[1] if exit_status is not None else None
        # A host held before it ran may have been quarantined meanwhile; check again.
        if (
            sys.platform == "darwin"
            and not sent
            and (host.start_timed_out or (outcome is None and signal_name == "SIGKILL"))
        ):
            refusal = _quarantine_check(
                binary, self.environment.get("ALPHA2_OPENH264_LIBRARY"), again=True
            )
            if refusal is not None:
                raise Alpha2HostError("HOST_QUARANTINED", refusal)
        if outcome is not None and outcome[0]:
            return outcome[1]  # type: ignore[no-any-return]
        if outcome is not None:
            failed = outcome[1]
            if isinstance(failed, tuple):
                protocol_error, phase = failed
                host.settle_stderr()
                raise _error_from_host(protocol_error, host.stderr_since(stderr_mark), phase)
            raise failed
        assert exit_status is not None
        code = exit_status[0]
        tail = host.stderr_since(stderr_mark)
        error = _exit_error(
            code, signal_name, tail, oom_kills_before, phase_now(), was_ready=host.ready
        )
        if sent and not host.took(sent, request_id):
            raise _Unsent(error)
        raise error

    def _discard(self, host: _Host) -> None:
        with self._condition:
            self._retire(host)

    def _cancel(
        self,
        host: _Host,
        events: queue.Queue[tuple[str, Any]],
        request_id: str,
        sent: int,
    ) -> dict[str, Any] | None:
        if not host.took(sent, request_id):
            # The host cannot have started a request it has not read in full.
            self._end(host)
            return None
        host.send(_wire.frame(_wire.encode(create_cancel(request_id))))
        deadline = time.monotonic() + _CANCEL_TIMEOUT
        while time.monotonic() < deadline:
            try:
                kind, value = events.get(timeout=_POLL_SECONDS)
            except queue.Empty:
                continue
            if kind == "exit":
                return None
            if kind == "invalid":
                break
            if kind != "message":
                continue
            if value.get("type") == "fatal":
                return None
            if "ok" in value and value["requestId"] in (request_id, UNREAD_REQUEST_ID):
                return value  # type: ignore[no-any-return]
        self._end(host)
        return None


def _stopped_outcome(error: Alpha2HostError, answer: dict[str, Any]) -> tuple[bool, Any]:
    if not answer["ok"]:
        error.details = answer["error"].get("details")
        return False, error
    if isinstance(error, Alpha2AbortError):
        return True, (answer["result"], answer.get("attachments", []))
    error.details = _finished_outputs(answer["result"])
    return False, error


def _finished_outputs(result: dict[str, Any]) -> dict[str, Any] | None:
    written = [
        result.get("output"),
        *(stem.get("output") for stem in result.get("stems", [])),
        *(output.get("path") for output in result.get("outputs", {}).values()),
    ]
    paths = [path for path in written if isinstance(path, str)]
    return {"outputsInPlace": paths} if paths else None


def _plugin_payload(plugin: ExtractPlugin | None) -> dict[str, Any]:
    if not isinstance(plugin, Mapping):
        raise _invalid("plugin needs its manifest and the manifest's sha256")
    manifest, sha256 = plugin.get("manifest"), plugin.get("sha256")
    if not isinstance(manifest, str) or not manifest or not isinstance(sha256, str) or not sha256:
        raise _invalid("plugin needs its manifest and the manifest's sha256")
    unknown = set(plugin) - set(ExtractPlugin.__annotations__)
    if unknown:
        raise _invalid(f"plugin has unknown keys: {', '.join(sorted(map(str, unknown)))}")
    supplied = plugin.get("supplied", {})
    problem = "plugin.supplied maps resource slots to file or directory paths"
    if not isinstance(supplied, Mapping) or not all(isinstance(slot, str) for slot in supplied):
        raise _invalid(problem)
    return {
        "manifest": manifest if _URL_SCHEME.match(manifest) else _absolute(manifest),
        "sha256": sha256,
        "allow_native": _flag("plugin.allow_native", plugin.get("allow_native", False)),
        "force_wasm": _flag("plugin.force_wasm", plugin.get("force_wasm", False)),
        "supplied": {
            slot: _absolute(_path_text(path, f"plugin.supplied[{slot!r}]", problem))
            for slot, path in supplied.items()
        },
    }


@dataclass(frozen=True)
class _Extraction:
    extractor: Any
    on_progress: Callable[[ExtractProgress], object] | None


_GPU_INIT_FAILED_EXIT_CODE = 70


def _exit_error(
    code: int | None,
    signal_name: str | None,
    tail: str,
    oom_kills_before: int | None,
    phase: ExportPhase,
    *,
    was_ready: bool,
) -> Alpha2HostError:
    ended = describe_exit(code, signal_name)
    detail = tail.strip() or ended
    exit_options: dict[str, Any] = {
        "stderr": tail,
        "exit_code": code,
        "signal": signal_name,
        "has_exit": True,
    }
    if code == _GPU_INIT_FAILED_EXIT_CODE:
        return Alpha2GpuInitializationError(detail, **exit_options)
    if windows_policy_blocked(code):
        # A policy refusal repeats on the same machine, so no retry is suggested.
        assert code is not None
        return Alpha2HostError(
            "HOST_BLOCKED",
            _host_start.blocked_message(_host_start.windows_status(code)),
            **exit_options,
        )
    if not was_ready and loader_refused(code, tail):
        # A loader failure (missing or mismatched FFmpeg) repeats, so no retry is suggested.
        return Alpha2HostError(
            "HOST_LOAD_FAILED",
            f"alpha2-host could not be loaded: {detail}{_host_start.glibc_hint(tail)}",
            **exit_options,
        )
    oom_kills_after = _host_start.oom_kill_count()
    if (
        signal_name == "SIGKILL"
        and oom_kills_before is not None
        and oom_kills_after is not None
        and oom_kills_after > oom_kills_before
    ):
        # SIGKILL plus a rise in the cgroup's OOM kills: a smaller ``memory.scale`` may help.
        return Alpha2HostError(
            "HOST_OOM_KILLED",
            f"the kernel's out-of-memory killer ended alpha2-host: {detail}",
            failure={
                "code": "OUT_OF_MEMORY",
                "message": f"the kernel's out-of-memory killer ended alpha2-host ({ended})",
                "origin": "python",
                "operation": "export",
                "backend": "native",
                "phase": phase,
                "resource": "cpu",
                "stderr": tail,
                "exitCode": code,
                "signal": signal_name,
                "ntstatus": ntstatus_name(code),
            },
            stderr=tail,
            exit_code=code,
            signal=signal_name,
        )
    # A SIGKILL without an OOM-kill rise may be external, so no cause is claimed.
    failure = {
        "code": "HOST_EXITED",
        "message": f"alpha2-host exited before responding ({ended})",
        "origin": "python",
        "operation": "export",
        "backend": "native",
        "phase": phase,
        "resource": "unknown",
        "stderr": tail,
        "exitCode": code,
        "signal": signal_name,
        "ntstatus": ntstatus_name(code),
    }
    return Alpha2HostError(
        "HOST_EXITED",
        f"alpha2-host exited before responding: {detail}",
        failure=failure,
        stderr=tail,
        exit_code=code,
        signal=signal_name,
    )


_quarantine_passes: set[tuple[str, str | None]] = set()
_quarantine_lock = threading.Lock()


def _quarantine_check(
    binary: Path, openh264_library: str | None, *, again: bool = False
) -> str | None:
    key = (str(binary), openh264_library)
    with _quarantine_lock:
        if not again and key in _quarantine_passes:
            return None
    try:
        refusal = quarantine_refusal(binary, openh264_library)
    except OSError:
        refusal = None
    with _quarantine_lock:
        if refusal is None:
            _quarantine_passes.add(key)
        else:
            _quarantine_passes.discard(key)
    return refusal


_shared_clients: dict[tuple[int, str, str | None], HostClient] = {}
_shared_lock = threading.Lock()

_clients: weakref.WeakSet[HostClient] = weakref.WeakSet()
_pools: weakref.WeakSet[_Pool] = weakref.WeakSet()


def _after_fork_in_child() -> None:
    global _shared_lock, _quarantine_lock
    _shared_lock = threading.Lock()
    _quarantine_lock = threading.Lock()
    _shared_clients.clear()
    for client in list(_clients):
        client._probes_lock = threading.Lock()
        # A probe still running has no thread in the child; a finished report stays cached.
        client._probes = {
            key: probe
            for key, probe in client._probes.items()
            if probe.done.is_set() and probe.error is None
        }
    null = os.open(os.devnull, os.O_RDWR)
    try:
        for pool in list(_pools):
            pool.forget_after_fork(null)
    finally:
        os.close(null)


if hasattr(os, "register_at_fork"):
    os.register_at_fork(after_in_child=_after_fork_in_child)


def _shared_client(
    host_path: PathLike | None, cache_directory: PathLike | None, concurrency: int
) -> HostClient:
    if not _safe_integer(concurrency) or concurrency < 1:
        raise ValueError("concurrency must be a positive integer")
    binary = resolve_host_binary(host_path, cache_directory=cache_directory)
    cache = None if cache_directory is None else os.path.abspath(os.fspath(cache_directory))
    key = (concurrency, str(binary), cache)
    with _shared_lock:
        client = _shared_clients.get(key)
        if client is None:
            client = HostClient(host_path=binary, concurrency=concurrency, cache_directory=cache)
            _shared_clients[key] = client
        return client


def capabilities(
    *,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    video_decode: VideoDecodeMode | None = None,
    renderer: RendererMode | None = None,
    cancel: threading.Event | None = None,
) -> dict[str, Any]:
    """:meth:`HostClient.capabilities` on a client shared by every module-level call with the same
    resolved binary and ``concurrency``."""
    return _shared_client(host_path, cache_directory, concurrency).capabilities(
        video_decode=video_decode, renderer=renderer, cancel=cancel
    )


def conform(
    project: Mapping[str, Any],
    *,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    **options: Any,
) -> dict[str, Any]:
    """:meth:`HostClient.conform` on a shared client (see :func:`capabilities`)."""
    return _shared_client(host_path, cache_directory, concurrency).conform(project, **options)


def export(
    project: Mapping[str, Any] | Compiled,
    output: PathLike,
    *,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    **options: Any,
) -> ExportResult:
    """:meth:`HostClient.export` on a shared client (see :func:`capabilities`)."""
    return _shared_client(host_path, cache_directory, concurrency).export(
        project, output, **options
    )


def export_audio(
    project: Mapping[str, Any] | Compiled,
    output: PathLike,
    *,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    **options: Any,
) -> AudioExportResult:
    """:meth:`HostClient.export_audio` on a shared client (see :func:`capabilities`)."""
    return _shared_client(host_path, cache_directory, concurrency).export_audio(
        project, output, **options
    )


def stills(
    project: Mapping[str, Any] | Compiled,
    stills: Sequence[tuple[Time, PathLike | None]],
    *,
    client: HostClient | None = None,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    **options: Any,
) -> StillResult:
    """:meth:`HostClient.stills` on ``client``, else on a shared one (see :func:`capabilities`)."""
    runner = client or _shared_client(host_path, cache_directory, concurrency)
    return runner.stills(project, stills, **options)


def still(
    project: Mapping[str, Any] | Compiled,
    time: Time,
    output: PathLike | None = None,
    *,
    client: HostClient | None = None,
    host_path: PathLike | None = None,
    cache_directory: PathLike | None = None,
    concurrency: int = 1,
    **options: Any,
) -> StillResult:
    """:meth:`HostClient.still` on ``client``, else on a shared one (see :func:`capabilities`)."""
    runner = client or _shared_client(host_path, cache_directory, concurrency)
    return runner.still(project, time, output, **options)
