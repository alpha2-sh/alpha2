"""alpha2 for Python: build, validate and render alpha2 project documents.

A project is a plain ``dict`` in the shape of :class:`alpha2.types.Project` (the engine's
``project.v1`` document), built by hand or with :class:`ProjectBuilder`. Validation runs the
engine's own validator in-process; rendering runs the native ``alpha2-host`` process, which
``python -m alpha2 install`` downloads::

    import alpha2

    project = alpha2.ProjectBuilder("Intro", width=1280, height=720, frame_rate=30)
    image = project.source("image", "title.png")
    project.video_track().clip(image, at=0, duration=3)
    alpha2.export(project.build(), "intro.mp4", assets=project.assets())
"""

import sys as _sys

try:
    from . import _native  # noqa: F401 - the first load of the extension module
except ImportError as _refused:
    # A Smart App Control or App Control refusal of the unsigned module needs an actionable message.
    if _sys.platform == "win32" and (
        "Application Control" in str(_refused) or "policy" in str(_refused)
    ):
        raise ImportError(
            f"{_refused} (Windows refused alpha2's native module: Smart App Control or an App "
            "Control policy blocks unsigned DLLs; allow the module in that policy, or turn Smart "
            "App Control off in Windows Security > App & browser control)"
        ) from _refused
    raise

from . import compose, diagnostics, edit, layout, reference, schemas, shapes
from . import effect_values as fx
from ._native import __version__
from .builder import (
    TICKS_PER_SECOND,
    CaptionTrackBuilder,
    ProjectBuilder,
    Ticks,
    TrackBuilder,
    effect,
    frames,
    lint_project,
    seconds_to_ticks,
    sequential_ids,
    ticks,
    ticks_to_seconds,
    to_ticks,
    validate_project,
    visual,
)
from .client import (
    QUALITY_LEVELS,
    ExportProgress,
    HostClient,
    ProcessProgress,
    Stem,
    capabilities,
    conform,
    export,
    export_audio,
    resolve_host_binary,
    still,
    stills,
)
from .diagnostics import diagnose_plugin_manifest, diagnose_project
from .errors import (
    Alpha2AbortError,
    Alpha2ComposeError,
    Alpha2ConformError,
    Alpha2EditError,
    Alpha2GpuInitializationError,
    Alpha2HostError,
    Alpha2HostInstallError,
    Alpha2InternalError,
    Alpha2ProjectValidationError,
)
from .install import (
    HOST_DOWNLOAD_URL,
    OPENH264_DOWNLOAD_URL,
    InstallResult,
    OpenH264InstallResult,
    host_cache_directory,
    host_target,
    install_host,
    install_openh264,
)
from .measure import LayoutBounds, NodeBounds, TextBounds, TextMeasurer
from .protocol import PROTOCOL_VERSION, ProgressPhase
from .results import (
    AdapterCandidate,
    AdapterChoice,
    AudioExportResult,
    ExportedStem,
    ExportResult,
    ProcessInput,
    ProcessMadeBy,
    ProcessMadeByPlugin,
    ProcessOutputResult,
    ProcessPass,
    ProcessPluginResult,
    PublishReport,
    StillResult,
    VideoEncoderFallback,
)
from .values import (
    EASING_PRESETS,
    constant,
    cubic_bezier,
    easing_points,
    key,
    keyframes,
    lift,
    linear_gradient,
    point_key,
    point_keyframes,
    radial_gradient,
    split,
    steps,
    value_bezier,
)

__all__ = [
    "EASING_PRESETS",
    "HOST_DOWNLOAD_URL",
    "OPENH264_DOWNLOAD_URL",
    "PROTOCOL_VERSION",
    "QUALITY_LEVELS",
    "TICKS_PER_SECOND",
    "AdapterCandidate",
    "AdapterChoice",
    "Alpha2AbortError",
    "Alpha2ComposeError",
    "Alpha2ConformError",
    "Alpha2EditError",
    "Alpha2GpuInitializationError",
    "Alpha2HostError",
    "Alpha2HostInstallError",
    "Alpha2InternalError",
    "Alpha2ProjectValidationError",
    "AudioExportResult",
    "CaptionTrackBuilder",
    "ExportProgress",
    "ExportResult",
    "ExportedStem",
    "HostClient",
    "InstallResult",
    "LayoutBounds",
    "NodeBounds",
    "OpenH264InstallResult",
    "ProcessInput",
    "ProcessMadeBy",
    "ProcessMadeByPlugin",
    "ProcessOutputResult",
    "ProcessPass",
    "ProcessPluginResult",
    "ProcessProgress",
    "ProgressPhase",
    "ProjectBuilder",
    "PublishReport",
    "Stem",
    "StillResult",
    "TextBounds",
    "TextMeasurer",
    "Ticks",
    "TrackBuilder",
    "VideoEncoderFallback",
    "__version__",
    "capabilities",
    "compose",
    "conform",
    "constant",
    "cubic_bezier",
    "diagnose_plugin_manifest",
    "diagnose_project",
    "diagnostics",
    "easing_points",
    "edit",
    "effect",
    "export",
    "export_audio",
    "frames",
    "fx",
    "host_cache_directory",
    "host_target",
    "install_host",
    "install_openh264",
    "key",
    "keyframes",
    "layout",
    "lift",
    "linear_gradient",
    "lint_project",
    "point_key",
    "point_keyframes",
    "radial_gradient",
    "reference",
    "resolve_host_binary",
    "schemas",
    "seconds_to_ticks",
    "sequential_ids",
    "shapes",
    "split",
    "steps",
    "still",
    "stills",
    "ticks",
    "ticks_to_seconds",
    "to_ticks",
    "validate_project",
    "value_bezier",
    "visual",
]
