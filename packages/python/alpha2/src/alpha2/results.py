"""Typed results of export and still requests, with the host protocol's camelCase keys.

Nested reports (``performance``, ``color``, ``media``, ...) stay plain dicts because they grow with
the host.
"""

from typing import Any, Literal, NotRequired, TypeAlias, TypedDict

from .types import AudioNodeRef, FrameRate, MadeByPlugin, MediaFingerprint, TimeRange

VideoPipeline = Literal["readback", "gpu-resident", "packet-copy"]
"""How an export's frames reached the encoder: read back from the GPU, rendered into the encoder's
own GPU images, or copied as the source's packets."""


class RuntimeReport(TypedDict):
    """The system and the FFmpeg runtime the host runs with."""

    osVersion: str
    """Product version and build on macOS, distribution and kernel on Linux,
    ``major.minor.build.revision`` on Windows."""
    ffmpegVersion: str
    """The version the loaded FFmpeg reports."""
    ffmpegConfiguration: str
    """The configure flags of the loaded libavcodec."""
    ffmpegPinnedSdkRelease: str
    """The FFmpeg SDK release alpha2's own builds use."""
    ffmpegPinnedSdkMismatch: str | None
    """Why the loaded FFmpeg is not that release's, or ``None`` when it is."""


class EffectiveRange(TypedDict):
    """The range an export covered, widened to its frame grid, in ticks."""

    startTicks: int
    endTicks: int


class PublishReport(TypedDict):
    """How a finished output was moved into place."""

    method: Literal["rename-no-replace", "placeholder-rename", "rename-replace"]
    """``rename-no-replace``: a rename that refuses an existing file. ``placeholder-rename``: the
    file system lacks that rename (exFAT on macOS, FUSE), so an empty placeholder was created and
    renamed over. ``rename-replace``: an overwriting rename."""
    stagedLocally: bool
    """The output folder cannot rewrite earlier offsets, so the output was staged in the temporary
    directory and copied."""
    retries: int
    """Tries repeated while another program held a file without sharing deletion (Windows)."""


class VideoEncoderFallback(TypedDict):
    """One video encoder an export tried before the one that wrote the video."""

    encoder: str
    hardwareAccelerated: bool
    """Whether it was tried on the GPU; a hybrid encoder can be tried on the GPU, then the CPU."""
    kind: Literal["absent", "busy", "unsuitable", "unknown"]
    """Unavailable on this machine, all sessions busy, unsupported for this export, or unknown."""
    reason: str
    """The typed rejection."""
    detail: str
    """The encoder's own words."""


class AdapterCandidate(TypedDict):
    """One GPU adapter a native host considered, with what it does or why not."""

    index: int
    """Its position in the backend's enumeration, which an ``ALPHA2_GPU_ADAPTER`` number names."""
    name: str
    backend: Literal["dx12", "vulkan", "metal", "gl"]
    """``gl`` only in the details of a failed start."""
    luid: str | None
    """The DXGI adapter LUID as hex (``0x...``); ``None`` off Windows."""
    software: bool
    renders: bool
    rendersReason: str | None
    decodes: bool
    """Whether hardware decode imports into its device."""
    decodesReason: str | None
    gpuEncodes: list[str]
    """The codecs it encodes on the GPU (``h264``, ``hevc``, ``av1``)."""
    gpuEncodeReason: str | None
    """Why it encodes none, when it encodes none."""


class AdapterChoice(TypedDict):
    """Which GPU adapter a native host renders on and why: ``capabilities["adapters"]``, and a
    failure's ``diagnostics["environment"]["adapterChoice"]``."""

    policy: str
    """The ``ALPHA2_GPU_ADAPTER`` policy: ``auto``, ``performance``, ``index:<n>`` or
    ``name:<text>``. Unset, it is ``auto``."""
    chosen: int | None
    """The ``index`` of the candidate the renderer is on; ``None`` for a device none of them
    gave."""
    reason: Literal[
        "most-gpu-encoders",
        "decodes",
        "high-performance-order",
        "performance-policy",
        "pinned",
        "only-adapter",
        "no-shared-device",
        "no-hardware-adapter",
    ]
    explanation: str
    """One sentence naming the chosen adapter, and the runner-up where the reason compares them."""
    candidates: list[AdapterCandidate]


class ExportedStem(TypedDict):
    """One stem an export wrote."""

    node: dict[str, str]
    """``{"track": id}`` or ``{"bus": id}``."""
    tap: Literal["post_fader", "pre_fader"]
    output: str
    """The absolute path of the file written."""
    container: Literal["mp4", "mov", "mkv", "webm", "wav"]
    audioCodec: str
    audioEncoder: str | None
    """The FFmpeg encoder that wrote it; ``None`` for PCM."""
    audioRateControl: dict[str, Any] | None
    """``None`` for PCM, whose rate its sample format fixes."""
    publish: PublishReport


class AudioExportResult(RuntimeReport):
    """The result of :func:`alpha2.export_audio`: an export without video, for which the host
    opened no renderer, GPU device or video encoder."""

    output: str
    """The absolute path of the file written."""
    container: Literal["mp4", "mov", "mkv", "webm", "wav"]
    frames: Literal[0]
    audio: Literal[True]
    audioFrames: int
    """Samples per channel written."""
    renderMs: float
    renderer: None
    adapter: None
    videoPipeline: None
    videoCodec: None
    videoEncoder: None
    videoRateControl: None
    audioCodec: str
    audioEncoder: str | None
    """The FFmpeg encoder that wrote the audio; ``None`` for PCM."""
    audioRateControl: dict[str, Any] | None
    """``None`` for PCM, whose rate its sample format fixes."""
    effectiveRange: EffectiveRange
    """The range written: the requested one widened to the frame grid, as an export of the same
    request with video covers it."""
    publish: PublishReport
    loudness: dict[str, Any] | None
    stems: list[ExportedStem]
    """The stems written, in the order asked."""
    media: dict[str, Any]
    memoryPolicy: dict[str, Any]
    performance: dict[str, Any]
    """``setupMs``, ``loudnessMs``, ``audioDecodeMs``, ``audioMixMs``, ``audioWriteMs``,
    ``finishMs``, ``peakAudioWindowBytes`` and ``realTimeFactor`` (seconds of sound written per
    second the export took); with ``https:`` media also ``remoteBytes``, ``remoteRequests``,
    ``remoteRetries`` and ``remoteReadWaitMs``."""
    decodeDiagnostics: list[Any]


class RendererPool(TypedDict):
    """What one of the renderer's pools holds and has done since the host started."""

    created: int
    reused: int
    discarded: NotRequired[int]
    """Absent for ``textures``, which counts ``evicted``."""
    evicted: NotRequired[int]
    """Only for ``textures``."""
    active: int
    """In use now; ``available`` are idle."""
    activeBytes: int
    highWaterBytes: int
    available: int
    availableBytes: int
    budgetBytes: NotRequired[int]
    """Absent for a pool without a budget."""


class RendererReport(RuntimeReport):
    """The renderer that answered, in every result that drew."""

    renderer: Literal["gpu", "cpu"]
    rendererReason: str | None
    """Why the host renders on the CPU; ``None`` on a GPU."""
    rendererThreads: NotRequired[int]
    """The CPU renderer's threads; absent on a GPU host."""
    renderMs: float
    adapter: str
    """The GPU adapter that rendered, or the CPU renderer's name."""
    softwareAdapter: bool
    """Whether ``adapter`` rasterizes in software, which happens only when ``ALPHA2_GPU_ADAPTER``
    pins it; ``False`` on the CPU renderer."""
    backend: str
    """The graphics API ``adapter`` is used through."""
    driver: str
    driverInfo: str
    shaderCompiler: str
    timestampQueries: bool
    """Whether the adapter measures the time of its own work."""
    tier: Literal["A", "B", "unknown"]
    """The adapter's capability tier."""
    memory: NotRequired[dict[str, Any]]
    """The CPU renderer's and the process's memory; absent on a GPU host."""
    textures: NotRequired[RendererPool]
    """The GPU renderer's pools and counters; absent on a CPU host, as the fields below."""
    uploadTextures: NotRequired[RendererPool]
    readbackBuffers: NotRequired[RendererPool]
    uniformBuffers: NotRequired[RendererPool]
    bindGroups: NotRequired[dict[str, int]]
    framesPresented: NotRequired[int]
    framesDropped: NotRequired[int]


class ExportResult(RendererReport):
    """The result of :func:`alpha2.export`."""

    output: str
    """The absolute path of the file written."""
    frames: int
    """Video frames written."""
    audioFrames: int | None
    """Samples per channel written to the audio track: 0 without audio, ``None`` for a copy that
    copied the source's audio packets."""
    stems: list[ExportedStem]
    """The stems written, in the order asked."""
    videoPipeline: VideoPipeline
    """How the frames reached the encoder; not a file path (that is ``output``)."""
    container: Literal["mp4", "mov", "mkv", "webm"]
    videoCodec: str | None
    """``None`` for a packet copy, which encodes nothing."""
    videoEncoder: str | None
    """The FFmpeg encoder that wrote the video; ``None`` for a packet copy."""
    videoEncoderClass: str | None
    """``hardware`` or ``software``: how ``videoEncoder`` runs."""
    videoEncoderHardware: bool | None
    """Whether ``videoEncoder`` encoded on the GPU or a media engine."""
    videoEncoderPreferred: str | None
    """The encoder the request pinned, else the first the host would have taken."""
    videoEncoderFallbacks: list[VideoEncoderFallback]
    """The encoders tried before ``videoEncoder``, in the order tried."""
    hardwareDecodeReady: NotRequired[bool]
    """Whether the host could decode video on the GPU when the export ran."""
    hardwareDecodeUnavailable: NotRequired[str | None]
    """Why ``auto`` decode set up no hardware decoder at the host's start, when it could not."""
    audioCodec: str | None
    audioEncoder: str | None
    """The FFmpeg encoder that wrote the audio (``aac``, ``libopus``); ``None`` without audio."""
    videoDecodeMode: NotRequired[Literal["software", "auto", "hardware-required"]]
    """How video was decoded; absent for a packet copy, which decodes nothing."""
    videoDecodeBackend: NotRequired[Literal["vulkan", "videotoolbox", "d3d12va", "none"]]
    """The API this host decodes video on the GPU with; ``none`` where it has none."""
    decoderThreadPolicy: NotRequired[Literal["hardware-fixed", "source-area", "even-share"]]
    """How the decoders' threads were chosen."""
    videoThreadPolicy: NotRequired[str]
    """How the video encoder's threads were chosen."""
    videoThreadCount: NotRequired[int | None]
    """The software video encoder's threads; ``None`` on hardware."""
    vulkanImportTickets: NotRequired[dict[str, int]]
    """Only on Linux, where decoded frames can be imported into the renderer."""
    idleBytesReleasedAtStart: int
    """Idle pool memory the host gave back before the request."""
    audio: bool
    """Whether the file has an audio track."""
    fps: float
    effectiveRange: EffectiveRange
    inputPolicy: Literal["auto", "gpu-required", "cpu-readback"]
    strategy: Literal["render", "copy"]
    requestedStrategy: Literal["render", "prefer-copy", "require-copy"]
    copyIneligible: str | None
    audioStrategy: NotRequired[Literal["copy", "encode"] | None]
    audioCopyIneligible: NotRequired[str | None]
    copiedSegments: NotRequired[int]
    gpuOutputPathUnavailable: str | None
    gpuOutputPathFallback: dict[str, Any] | None
    publish: PublishReport
    """How the finished file was moved to ``output``."""
    encoderTeardownFailure: str | None
    """What failed after the file was in place (an encoder teardown), which does not fail the
    export; ``None`` when nothing did."""
    videoTranscode: Literal["yuv-repack"] | None
    yuvTranscodeIneligible: str | None
    videoEncoderLibrary: NotRequired[dict[str, Any] | None]
    videoRateControl: dict[str, Any] | None
    """The rate asked for and what the encoder ran. ``modeRefused`` says why it runs another mode
    than ``mode``, else ``None``."""
    audioRateControl: dict[str, Any] | None
    loudness: dict[str, Any] | None
    color: dict[str, Any]
    renderCache: dict[str, Any] | None
    resultCache: dict[str, Any]
    media: dict[str, Any]
    """What each source read, by source id."""
    memoryPolicy: dict[str, Any]
    performance: dict[str, Any]
    """Timings and counters, documented in the protocol. Among them ``renderMs`` is split into
    ``setupMs`` (with ``encoderProbeMs``, ``encoderOpenMs`` and ``loudnessMs`` inside it),
    ``firstFrameMs`` and ``finishMs``, beside the encode rate ``steadyFps``."""
    providerDiagnostics: list[dict[str, Any]]
    providerDiagnosticsOmitted: int
    decodeDiagnostics: list[Any]
    unmatchedFontFamilies: list[str]
    """Sorted families no supplied font matches (any name-table name, NFC and lowercased); those
    texts used fallback fonts."""


class StillFrame(TypedDict):
    """One PNG a still request rendered."""

    output: str | None
    """The absolute path of the file written, or ``None`` for a still asked without one."""
    frameTime: int
    """The time of the grid frame holding the requested time, in ticks."""
    width: int
    height: int
    publish: NotRequired[PublishReport]
    """How the PNG was moved to ``output``; absent without one."""
    attachment: NotRequired[int]
    """The index of the PNG among the response's attachments, without an ``output``."""
    png: NotRequired[bytes]
    """The PNG, without an ``output``."""


class StillTimings(TypedDict):
    decodeMs: float
    renderMs: float
    writeMs: float


class StillResult(RendererReport):
    """The result of :func:`alpha2.stills` and :func:`alpha2.still`."""

    stills: list[StillFrame]
    """In the order they were asked for."""
    timings: StillTimings
    media: dict[str, Any]
    """What each source read, by source id."""
    providerDiagnostics: list[dict[str, Any]]
    providerDiagnosticsOmitted: int
    decodeDiagnostics: list[Any]
    unmatchedFontFamilies: list[str]
    """As :attr:`ExportResult.unmatchedFontFamilies`."""
    idleBytesReleasedAtStart: int
    """As :attr:`ExportResult.idleBytesReleasedAtStart`."""


class ProcessOutputResult(TypedDict):
    """One derived media file produced by :meth:`alpha2.HostClient.process_plugin`."""

    kind: Literal["audio", "video_matte"]
    path: str
    sha256: str
    bytes: int
    frames: int
    sampleRate: NotRequired[int]
    channels: NotRequired[int]
    width: NotRequired[int]
    height: NotRequired[int]
    codec: NotRequired[Literal["vp9", "h264", "av1"]]


ProcessMadeByPlugin: TypeAlias = MadeByPlugin
"""Plugin build provenance for a ``processPlugin`` run, in the project model's shape."""


class ProcessPass(TypedDict):
    """One pass of a run over its input."""

    start: int
    direction: Literal["forward", "backward"]


ProcessInput = TypedDict(
    "ProcessInput",
    {
        "from": Literal["source", "timeline"],
        "source_id": NotRequired[str],
        "range": TimeRange,
        "passes": NotRequired[list[ProcessPass]],
        "size": NotRequired[int],
        "frame_rate": NotRequired[FrameRate],
        "stream": NotRequired[int],
        "sample_rate": NotRequired[int],
        "channels": NotRequired[Literal["mono", "source"]],
        "node": NotRequired[AudioNodeRef],
        "tap": NotRequired[Literal["post_fader", "pre_fader"]],
    },
)
"""What a ``processPlugin`` run read, as its request gave it."""


class ProcessMadeBy(TypedDict):
    """Provenance returned by :meth:`alpha2.HostClient.process_plugin`."""

    processor: str
    version: int
    params: dict[str, Any]
    input: ProcessInput
    input_fingerprint: MediaFingerprint | None
    """The fingerprint of the source that was read; ``None`` for timeline input."""
    plugin: ProcessMadeByPlugin


class ProcessPluginResult(TypedDict):
    """The result of :meth:`alpha2.HostClient.process_plugin`."""

    outputs: dict[str, ProcessOutputResult]
    madeBy: ProcessMadeBy
    timings: NotRequired[dict[str, float]]
