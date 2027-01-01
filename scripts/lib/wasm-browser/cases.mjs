// The cases of test-wasm-browser.mjs in run order; each name is the page's path.

import {
  extractDigest,
  extractSourceLuma,
  extractDigestSoftwareFails,
  extractDigestSoftwareUnlisted,
  extractInvalidEmit,
  extractTimeline,
  extractTimelineQuality,
  extractUnsendableEmit,
  pluginConformance,
  pluginDigest,
  pluginProcess,
} from "./extract.mjs";
import {
  editorApplyEdit,
  editorAudioLaneFailure,
  editorConformStaleData,
  editorCutPrepareAhead,
  editorDragLongGop,
  editorDragStepCost,
  editorDefaultAudioTrack,
  editorImportFacts,
  editorSplitDecodesOn,
  editorStepBack,
  editorIdleDecoderFrames,
  editorOpenAfterFailedRead,
  editorOpenSecondProject,
  editorOfflineFont,
  editorPausedPreviewFrames,
  editorDragTitleLookups,
  editorElementSeekFrames,
  editorExportAudioOnly,
  editorExportCancelWhileServerHangs,
  editorPreviewEndsWhileServerHangs,
  editorExportLoudnessTarget,
  editorExportPerf,
  editorExportUndecodableAudio,
  editorEditWhilePlaying,
  editorExpiredUrlMainRenderer,
  editorFailedReads,
  editorImportJoinedVideo,
  editorHiddenTrackLength,
  editorGeneratorResource,
  editorImportReference,
  editorImportUndecodable,
  editorLiveAudioEdit,
  editorPauseKeepsEdit,
  editorPauseShowsPlayhead,
  editorLoopSound,
  editorPlayAfterHistory,
  editorRangeCacheAndCancel,
  editorStillsStandUpright,
  editorSvgWithItsImage,
  effectsPreparedWhileIdle,
  rendererOversizedProject,
  editorTitlePictureSize,
  exportWithoutAnyGpu,
  editorTitleThumbnailPerStep,
  editorRemovesShownProxy,
  editorProxyEdits,
  editorProxyEncoder,
  editorProxySoftwareDecoder,
  editorProxyInWorker,
  editorDeadWorkers,
  editorProxyKeepsSound,
  editorProxyPcmInPlace,
  editorProxyPicture,
  editorProxyTimes,
  editorProxyPausedSound,
  editorProxySounds,
  editorProxyTransparency,
  editorScrubForwardSteps,
  editorScrubNearestFirst,
  pluginEditorExtract,
  pluginEditorProcess,
  pluginEditorSupplied,
  pluginEditorTimeline,
  pluginEditorTimelineAudio,
} from "./editor.mjs";
import {
  aacLayoutRefusal,
  audioContinuity,
  audioLoadProjectFollow,
  audioMatroskaCodecDelay,
  audioSamplePositions,
  audioOnlyMp4AndWebmHoldOneAudioTrack,
  audioJoinedParts,
  audioOnlyWavIsTheMix,
  audioEditedPackets,
  audioPausedPackets,
  audioSeekState,
  audioSeekUnevenPcm,
  audioUnevenTimes,
  audioSpeakerLayout,
  audioStoreCapacity,
  audioStreamSelection,
  audioWindowPreroll,
  silentChannelSelection,
  fixedAudioMix,
  loudnessUnderLimiter,
  stemsAreWrittenFromTaps,
  editorAudioOpenFiles,
} from "./audio.mjs";
import {
  audioClockTracking,
  audioWorkletHighRate,
  audioWorkletOtherRate,
  audioWorkletQuanta,
} from "./audio-worklet.mjs";
import {
  bindingBrowserExceptions,
  bitmapUploads,
  generatorEffects,
  layers,
  layout,
  layoutGrid,
  motionBlur,
  namedInputs,
  shapes,
  smoke,
  transparentEdges,
  webgl2EffectBackendCompile,
  webgl2EffectTextureBudget,
  webgl2ElseIfChain,
  webgl2ProbeWithoutOffscreenWebgl,
  webgl2UploadFallback,
  webgl2WithoutFloatColorBuffers,
  webglContextLoss,
  webglWorkerLossAfterPause,
  webglWorkerLostCalls,
  webglWorkerRecovery,
  webgpuAdapterInfo,
  webgpuDegradedFramesStayRefused,
  webgpuDeviceFailureTriesWebgl2,
  webgpuCapabilityAdapterName,
  webgpuDroppedWork,
  webgpuRejectedFrame,
  webgpuUnconfiguredSurface,
  nativeRasterPlacement,
  firstEffectFrame,
} from "./backends.mjs";
import {
  bindingRefusalCodes,
  effectRegistrationOverlap,
  engineErrorCodes,
  sha256BlobYields,
  textRasterParity,
  wasmFeatureProbe,
} from "./binding.mjs";
import {
  crashGpuOnSignal,
  gpuResetLadder,
  lostCanvasSurface,
  transparentFramesAfterGpuLoss,
  gpuResetTwoHosts,
  pausedPicturesAfterGpuReset,
} from "./recovery.mjs";
import {
  cpuGrid,
  cpuHdrFrameRefused,
  cpuImageUploadsShareACanvas,
  cpuRefusedPresentDrawsAgain,
  cpuRuntimeEffectRefusedWhenDrawn,
  cpuWorkerHost,
  rendererFallbackAdapter,
  rendererWorker,
} from "./cpu.mjs";
import {
  exportAacPriming,
  exportCancelDuringFinish,
  exportEveryContainer,
  exportPixels,
  exportEveryProjectRate,
  exportOpusEnd,
  exportSchedule,
  exportSurvivesFrozenPage,
  exportTenBitLevels,
  exportWaitingFrames,
  exportWorkingSet,
  heldFrameOutlivesOtherFrames,
  holdFrameRefusal,
  previewWorkingSet,
  freezeMidExport,
} from "./export.mjs";
import { exportPerf } from "./export-perf.mjs";
import {
  extensionModuleRestart,
  extensionProviderContract,
  extensionSvgBudgets,
} from "./extensions.mjs";
import {
  frameCacheBound,
  gpuMemoryRelease,
  planBudget,
  readbackCanaryBuffers,
  resultCacheRevisit,
  stillResidency,
  wasmMemoryBound,
} from "./memory.mjs";
import {
  editorPreviewCapturesFinishedWork,
  playerCutToAnotherFile,
  previewEveryAnimationFrame,
  previewFullResolution,
  previewUnchangedFrame,
} from "./preview.mjs";
import {
  browserVideoConversion,
  decodedFrameColor,
  decoderCursorBudget,
  decoderDamagedPacket,
  editedPictureTimes,
  roundedPictureTimes,
  webcodecsDecodeOrder,
  webcodecsDecoderQueue,
  decoderSoftwareFallback,
  hdrHevcSource,
  presentationCacheColor,
  presentationCacheResize,
  reverseWindowPixels,
  sdrChromaSiting,
  transparentFramesKeepNoTrail,
  videoColorContract,
  videoDisplayAspect,
  containerCroppedVideo,
  videoStreamColor,
  yuvAnamorphic,
} from "./video.mjs";
import { cpuWorkingSet, cpuWorkingSetEditor } from "./cpu-working-set.mjs";
import { manyPictures } from "./many-pictures.mjs";
import { shiftedClipRead } from "./time-offset.mjs";
import { coverOfAnotherShape, slowedMix } from "./frame-mix.mjs";
import { heavyEffectSplit, splitFrameRejectedSubmission } from "./watchdog.mjs";
import { pluginSilenceLongTasks } from "./plugin-perf.mjs";
import {
  decoderReadsOpenGops,
  extractReadsAudio,
  extractReadsBackward,
  extractReadsGridded,
} from "./source-reads.mjs";

// \`check\` (function source) can require that the result shows the simulated branch ran.
const underSimulation = (names, body, check) =>
  `const inSafari = /Version\\/[\\d.]+ .*Safari/.test(navigator.userAgent);
if (!inSafari) await simulate(${JSON.stringify(names)}${check ? `, ${check}` : ""});\n${body}`;

// Firefox decodes H.264 to BGRX, which has no planes to convert.
const FULL_RANGE_CHECK = `(result) => globalThis.fullRangeFrames > 0
  ? { ...result, fullRangeFrames: globalThis.fullRangeFrames }
  : globalThis.framesWithoutPlanes > 0
    ? { skipped: "the decoder gives H.264 without planes, so nothing can be converted to full range", capability: "stream-planes" }
    : { ...result, ok: false, simulation: "no frame was converted to full range" }`;

export const cases = {
  "extract-digest": extractDigest,
  "extract-source-luma": extractSourceLuma,
  "extract-digest-software-fails": extractDigestSoftwareFails,
  "extract-digest-software-unlisted": extractDigestSoftwareUnlisted,
  "extract-invalid-emit": extractInvalidEmit,
  "extract-unsendable-emit": extractUnsendableEmit,
  "extract-timeline": extractTimeline,
  "extract-timeline-quality": extractTimelineQuality,
  "extract-reads-backward": extractReadsBackward,
  "extract-reads-gridded": extractReadsGridded,
  "extract-reads-audio": extractReadsAudio,
  "decoder-reads-open-gops": decoderReadsOpenGops,
  "plugin-digest": pluginDigest,
  "plugin-conformance": pluginConformance,
  "plugin-process": pluginProcess,
  "plugin-editor-extract": pluginEditorExtract,
  "plugin-editor-process": pluginEditorProcess,
  "plugin-editor-timeline": pluginEditorTimeline,
  "plugin-editor-timeline-audio": pluginEditorTimelineAudio,
  "plugin-editor-supplied": pluginEditorSupplied,
  "editor-default-audio-track": editorDefaultAudioTrack,
  "editor-import-facts": editorImportFacts,
  "editor-hidden-track-length": editorHiddenTrackLength,
  "editor-apply-edit": editorApplyEdit,
  "editor-generator-resource": editorGeneratorResource,
  "editor-conform-stale-data": editorConformStaleData,
  "editor-audio-lane-failure": editorAudioLaneFailure,
  "editor-live-audio-edit": editorLiveAudioEdit,
  "editor-loop-sound": editorLoopSound,
  "editor-play-after-history": editorPlayAfterHistory,
  "editor-export-undecodable-audio": editorExportUndecodableAudio,
  "editor-export-audio-only": editorExportAudioOnly,
  "editor-export-loudness-target": editorExportLoudnessTarget,
  "editor-import-undecodable": editorImportUndecodable,
  "editor-import-joined-video": editorImportJoinedVideo,
  "editor-import-reference": editorImportReference,
  "editor-cut-prepare-ahead": editorCutPrepareAhead,
  "editor-split-decodes-on": editorSplitDecodesOn,
  "editor-step-back": editorStepBack,
  "editor-idle-decoder-frames": editorIdleDecoderFrames,
  "editor-open-after-failed-read": editorOpenAfterFailedRead,
  "editor-open-second-project": editorOpenSecondProject,
  "editor-offline-font": editorOfflineFont,
  "editor-paused-preview-frames": editorPausedPreviewFrames,
  "editor-drag-title-lookups": editorDragTitleLookups,
  "editor-export-cancel-while-server-hangs": editorExportCancelWhileServerHangs,
  "editor-preview-ends-while-server-hangs": editorPreviewEndsWhileServerHangs,
  "editor-edit-while-playing": () => editorEditWhilePlaying(false),
  "editor-edit-while-playing-worker": () => editorEditWhilePlaying(true),
  "editor-expired-url-main-renderer": editorExpiredUrlMainRenderer,
  "editor-failed-reads": editorFailedReads,
  "editor-title-picture-size": editorTitlePictureSize,
  "editor-title-thumbnail-per-step": editorTitleThumbnailPerStep,
  "native-raster-placement": nativeRasterPlacement,
  "editor-stills-stand-upright": editorStillsStandUpright,
  "editor-svg-with-its-image": editorSvgWithItsImage,
  "effects-prepared-while-idle": effectsPreparedWhileIdle,
  "renderer-oversized-project": () =>
    rendererOversizedProject({ webgpu: true, webgl2Opens: true }),
  "renderer-oversized-project-webgl2": () =>
    rendererOversizedProject({ webgpu: false, webgl2Opens: true }),
  "renderer-refused-webgl2": () =>
    rendererOversizedProject({ webgpu: false, webgl2Opens: false }),
  "export-without-any-gpu": exportWithoutAnyGpu,
  "editor-range-cache-and-cancel": editorRangeCacheAndCancel,
  "editor-removes-shown-proxy": editorRemovesShownProxy,
  "editor-proxy-in-worker": editorProxyInWorker,
  "editor-dead-workers": editorDeadWorkers,
  "editor-proxy-picture": editorProxyPicture,
  "editor-proxy-times": editorProxyTimes,
  "editor-proxy-edits": editorProxyEdits,
  "editor-proxy-transparency": editorProxyTransparency,
  "editor-proxy-sounds": editorProxySounds,
  "editor-proxy-paused-sound": editorProxyPausedSound,
  "editor-proxy-encoder": editorProxyEncoder,
  "editor-proxy-software-decoder": editorProxySoftwareDecoder,
  "editor-proxy-keeps-sound": editorProxyKeepsSound,
  "editor-proxy-pcm-in-place": editorProxyPcmInPlace,
  "editor-scrub-nearest-first": editorScrubNearestFirst,
  "editor-drag-long-gop": editorDragLongGop,
  "editor-drag-step-cost": editorDragStepCost,
  "editor-element-seek-frames": editorElementSeekFrames,
  "editor-preview-captures-finished-work": () =>
    editorPreviewCapturesFinishedWork(),
  "editor-pause-shows-playhead": () => editorPauseShowsPlayhead(true),
  "editor-pause-shows-playhead-main-thread": () =>
    editorPauseShowsPlayhead(false),
  "editor-pause-keeps-edit": () => editorPauseKeepsEdit(true),
  "editor-pause-keeps-edit-main-thread": () => editorPauseKeepsEdit(false),
  "webgpu-smoke": () => smoke(false),
  "webgl2-smoke": () => smoke(true),
  "webgl-context-loss": webglContextLoss,
  "webgl-worker-recovery": webglWorkerRecovery,
  "webgl-worker-loss-while-drawing": () => webglWorkerLossAfterPause(0),
  "webgl-worker-loss-after-a-pause": () => webglWorkerLossAfterPause(2000),
  "webgl-worker-lost-calls": webglWorkerLostCalls,
  "binding-browser-exceptions": bindingBrowserExceptions,
  "webgpu-dropped-work": webgpuDroppedWork,
  "webgpu-rejected-frame": () => webgpuRejectedFrame(),
  "webgpu-rejected-frame-late-event": () => webgpuRejectedFrame(200),
  "heavy-effect-split": heavyEffectSplit,
  "split-frame-rejected-submission": splitFrameRejectedSubmission,
  "video-color-contract": videoColorContract,
  "browser-video-conversion": browserVideoConversion,
  "decoded-frame-color": decodedFrameColor,
  "video-stream-color": () => videoStreamColor(),
  "video-display-aspect": () => videoDisplayAspect(),
  "container-cropped-video": () => containerCroppedVideo(),
  "transparent-frames-keep-no-trail": transparentFramesKeepNoTrail,
  "decoder-software-fallback": decoderSoftwareFallback,
  "reverse-window-pixels": reverseWindowPixels,
  "decoder-cursor-budget": decoderCursorBudget,
  "editor-audio-open-files": editorAudioOpenFiles,
  "decoder-damaged-packet": decoderDamagedPacket,
  "edited-picture-times": editedPictureTimes,
  "rounded-picture-times": roundedPictureTimes,
  "webcodecs-decoder-queue": webcodecsDecoderQueue,
  "hdr-hevc-source": hdrHevcSource,
  "hdr-hevc-source-degraded": () => hdrHevcSource({ degraded: true }),
  "export-survives-frozen-page": exportSurvivesFrozenPage,
  "sdr-chroma-siting": sdrChromaSiting,
  "time-offset-shifted-read": shiftedClipRead,
  "cover-of-another-shape": coverOfAnotherShape,
  "frame-mix-slowed": () => slowedMix("webgpu"),
  "webgl2-frame-mix-slowed": () => slowedMix("webgl2"),
  "cpu-frame-mix-slowed": () => slowedMix("cpu"),
  "audio-clock-tracking": () => audioClockTracking(48_000),
  "audio-clock-tracking-other-rate": () => audioClockTracking(44_100),
  "audio-worklet-other-rate": audioWorkletOtherRate,
  "audio-worklet-quanta": audioWorkletQuanta,
  "audio-worklet-high-rate": audioWorkletHighRate,
  "wasm-memory-bound": wasmMemoryBound,
  "wasm-rolling-audio-memory": () => wasmMemoryBound(true),
  "audio-store-capacity": audioStoreCapacity,
  "export-schedule": exportSchedule,
  "frame-cache-bound": frameCacheBound,
  "still-residency": stillResidency,
  "presentation-cache-resize": presentationCacheResize,
  "presentation-cache-color": presentationCacheColor,
  "export-waiting-frames": exportWaitingFrames,
  "export-working-set": exportWorkingSet,
  "preview-working-set": previewWorkingSet,
  "hold-frame-refusal": holdFrameRefusal,
  "held-frame-outlives-other-frames": heldFrameOutlivesOtherFrames,
  "many-pictures": () => manyPictures(),
  "many-pictures-cpu": () =>
    manyPictures({ renderer: "cpu", w: "1920", h: "1080" }),
  "many-pictures-extract": () =>
    manyPictures({ n: "6", extract: "1", export: "0" }),
  "cpu-working-set": cpuWorkingSet,
  "cpu-working-set-editor": () => cpuWorkingSetEditor(),
  "audio-seek-state": audioSeekState,
  "audio-continuity": audioContinuity,
  "audio-load-project-follow": audioLoadProjectFollow,
  "audio-window-preroll": audioWindowPreroll,
  "audio-matroska-codec-delay": audioMatroskaCodecDelay,
  "audio-joined-parts": audioJoinedParts,
  "audio-seek-uneven-pcm": audioSeekUnevenPcm,
  "audio-uneven-times": audioUnevenTimes,
  "audio-edited-packets": audioEditedPackets,
  "audio-paused-packets": audioPausedPackets,
  "audio-sample-positions": audioSamplePositions,
  "audio-speaker-layout": audioSpeakerLayout,
  "audio-stream-selection": audioStreamSelection,
  "audio-silent-channel-selection": silentChannelSelection,
  "aac-layout-refusal": aacLayoutRefusal,
  "fixed-audio-mix": () => fixedAudioMix(),
  "fixed-audio-bus-mix": () => fixedAudioMix(false, "audio_bus_mix"),
  "audio-only-wav-is-the-mix": audioOnlyWavIsTheMix,
  "audio-only-mp4-and-webm-hold-one-audio-track":
    audioOnlyMp4AndWebmHoldOneAudioTrack,
  "stems-are-written-from-taps": stemsAreWrittenFromTaps,
  "export-every-project-rate": exportEveryProjectRate,
  "export-opus-end": exportOpusEnd,
  "export-every-container": exportEveryContainer,
  "export-pixels": exportPixels,
  "export-ten-bit-levels": exportTenBitLevels,
  "export-aac-priming": exportAacPriming,
  "export-cancel-during-finish": exportCancelDuringFinish,
  "loudness-under-limiter": loudnessUnderLimiter,
  "text-raster-parity": textRasterParity,
  "webgl2-transparent-edges": () => transparentEdges(true),
  "webgpu-transparent-edges": () => transparentEdges(false),
  "webgl2-layers": () => layers(true),
  "webgpu-layers": () => layers(false),
  "webgl2-effect-backend-compile": webgl2EffectBackendCompile,
  "webgl2-else-if-chain": webgl2ElseIfChain,
  "webgpu-named-inputs": () => namedInputs(false),
  "webgl2-named-inputs": () => namedInputs(true),
  "webgpu-generator-effects": () => generatorEffects(false),
  "webgl2-generator-effects": () => generatorEffects(true),
  "webgpu-shapes": () => shapes(false),
  "webgl2-shapes": () => shapes(true),
  "webgpu-motion-blur": () => motionBlur(false),
  "webgl2-motion-blur": () => motionBlur(true),
  "webgpu-layout": () => layout(false),
  "webgl2-layout": () => layout(true),
  "webgpu-layout-grid": () => layoutGrid(false),
  "webgl2-layout-grid": () => layoutGrid(true),
  "webgl2-effect-texture-budget": webgl2EffectTextureBudget,
  "webgl2-without-float-color-buffers": webgl2WithoutFloatColorBuffers,
  "webgpu-video-frame-rejected": () => transparentEdges(false, true),
  "webgl2-bitmap-uploads": () => bitmapUploads(true),
  "webgpu-bitmap-uploads": () => bitmapUploads(false),
  "webgpu-bitmap-uploads-rejected": () => bitmapUploads(false, true),
  "extension-module-restart": extensionModuleRestart,
  "extension-svg-budgets": extensionSvgBudgets,
  "extension-provider-contract": extensionProviderContract,
  "gpu-memory-release": gpuMemoryRelease,
  "readback-canary-buffers": readbackCanaryBuffers,
  "plan-budget": planBudget,
  "engine-error-codes": engineErrorCodes,
  "binding-refusal-codes": bindingRefusalCodes,
  "result-cache-revisit": resultCacheRevisit,
  "effect-registration-overlap": effectRegistrationOverlap,
  "yuv-anamorphic": yuvAnamorphic,
  "webgl2-probe-without-offscreen-webgl": webgl2ProbeWithoutOffscreenWebgl,
  "webgl2-upload-fallback": webgl2UploadFallback,
  "wasm-feature-probe": wasmFeatureProbe,
  "sha256-blob-yields": sha256BlobYields,
  "webgpu-unconfigured-surface": webgpuUnconfiguredSurface,
  "webgpu-adapter-info": webgpuAdapterInfo,
  "webgpu-degraded-frames-stay-refused": webgpuDegradedFramesStayRefused,
  "webgpu-device-failure-tries-webgl2": webgpuDeviceFailureTriesWebgl2,
  "webgpu-capability-adapter-name": webgpuCapabilityAdapterName,
  "preview-unchanged-frame": previewUnchangedFrame,
  "preview-full-resolution": previewFullResolution,
  "preview-every-animation-frame": previewEveryAnimationFrame,
  "player-cut-to-another-file": playerCutToAnotherFile,
  "cpu-worker-host": () => cpuWorkerHost("cpu", 640, 360),
  "cpu-worker-host-1080p": () => cpuWorkerHost("cpu", 1920, 1080),
  "renderer-auto": () => cpuWorkerHost("auto", 640, 360),
  "renderer-auto-worker": () => rendererWorker("auto"),
  "renderer-auto-fallback-adapter": rendererFallbackAdapter,
  "gpu-reset-ladder": gpuResetLadder,
  "webgpu-lost-canvas-surface": lostCanvasSurface,
  "transparent-frames-after-gpu-loss": transparentFramesAfterGpuLoss,
  "gpu-reset-two-hosts": gpuResetTwoHosts,
  "paused-pictures-after-gpu-reset": pausedPicturesAfterGpuReset,
  "cpu-worker": () => rendererWorker("cpu"),
  "cpu-grid-1080p": cpuGrid,
  "cpu-runtime-effect-refused-when-drawn": cpuRuntimeEffectRefusedWhenDrawn,
  "cpu-hdr-frame-refused": cpuHdrFrameRefused,
  "cpu-image-uploads-share-a-canvas": cpuImageUploadsShareACanvas,
  "cpu-refused-present-draws-again": cpuRefusedPresentDrawsAgain,
  "cpu-fixed-audio-mix": () => fixedAudioMix(true),
  "cpu-fixed-audio-bus-mix": () => fixedAudioMix(true, "audio_bus_mix"),
  "webcodecs-decode-order": webcodecsDecodeOrder,
  "safari-sim-quality-silent": () =>
    underSimulation(
      ["quality-silent"],
      exportEveryContainer(),
      `(result) => { const modes = Object.values(result.results).filter((entry) => entry?.videoCodec === "avc").map((entry) => entry.latencyProbe?.mode); if (modes.length === 0) return { skipped: "this browser has no H.264 encoder, which the simulation is about", capability: "webcodecs-video" }; return modes.every((mode) => mode === "realtime") ? result : { ...result, ok: false, simulation: "the H.264 encoders did not open in realtime mode", modes }; }`,
    ),
  "safari-sim-aac-priming": () =>
    underSimulation(
      ["aac-priming-2112"],
      exportAacPriming(),
      `(result) => Object.values(result.results).every(({ first }) => first <= -2112 / 48000 + 0.001) ? result : { ...result, ok: false, simulation: "a file does not hold the simulated 2112 frames before zero" }`,
    ),
  "safari-sim-aac-rate": () =>
    underSimulation(["aac-rate"], exportEveryProjectRate()),
  "safari-sim-frame-layout": () =>
    underSimulation(["frame-layout-ignored"], cpuWorkerHost("cpu", 640, 360)),
  "safari-sim-decode-order": () =>
    underSimulation(
      ["decode-order"],
      webcodecsDecodeOrder(),
      `(result) => globalThis.decodeOrderOutputs > 0 ? { ...result, decodeOrderOutputs: globalThis.decodeOrderOutputs } : { ...result, ok: false, simulation: "no frame came out in decode order" }`,
    ),
  "safari-sim-stream-color": () =>
    underSimulation(
      ["full-range-decoder"],
      videoStreamColor(["full-range-decoder"]),
      FULL_RANGE_CHECK,
    ),
  "safari-sim-source-luma": () =>
    underSimulation(
      ["full-range-decoder"],
      extractSourceLuma(),
      FULL_RANGE_CHECK,
    ),
  "safari-sim-element-seeks": () =>
    underSimulation(
      ["element-seeks-lost"],
      editorElementSeekFrames(),
      `(result) => globalThis.seeksAfterHiding > 0
        ? { ...result, ok: result.ok && !globalThis.seeksBeforeFirstFrame, seeksBeforeFirstFrame: globalThis.seeksBeforeFirstFrame ?? 0 }
        : { ...result, ok: false, simulation: "no seek was made in the hidden page" }`,
    ),
  "safari-sim-display-aspect": () =>
    underSimulation(
      ["display-aspect-ignored"],
      videoDisplayAspect(["display-aspect-ignored"]),
      `(result) => globalThis.squaredFrames > 0 ? { ...result, squaredFrames: globalThis.squaredFrames } : { ...result, ok: false, simulation: "no frame lost its display size" }`,
    ),
  "safari-sim-preview-capture": () =>
    underSimulation(
      ["capture-before-gpu"],
      editorPreviewCapturesFinishedWork(["capture-before-gpu"]),
      `(result) => globalThis.finishedCaptures > 0 ? { ...result, finishedCaptures: globalThis.finishedCaptures } : { ...result, ok: false, simulation: "no capture went through the simulation" }`,
    ),
  "safari-sim-transparent-frames": () =>
    underSimulation(
      ["alpha-draws-over"],
      transparentFramesKeepNoTrail(),
      `(result) => globalThis.framesDrawnOver > 0 ? { ...result, framesDrawnOver: globalThis.framesDrawnOver } : { ...result, ok: false, simulation: "no frame was drawn source-over" }`,
    ),
};

export const pageDrivers = {
  "export-survives-frozen-page": freezeMidExport,
  "gpu-reset-ladder": crashGpuOnSignal,
  "transparent-frames-after-gpu-loss": crashGpuOnSignal,
  "gpu-reset-two-hosts": crashGpuOnSignal,
  "paused-pictures-after-gpu-reset": crashGpuOnSignal,
};

// `domainBlocking3d` keeps Chrome's GPU-reset policy; `gpuProcessExits` is how many GPU process
// exits the case causes itself.
export const caseLaunch = {
  "gpu-reset-ladder": {
    domainBlocking3d: true,
    gpuProcessExits: 2,
    timeoutMs: 120_000,
  },
  "transparent-frames-after-gpu-loss": {
    timeoutMs: 90_000,
    gpuProcessExits: 1,
  },
  "gpu-reset-two-hosts": {
    domainBlocking3d: true,
    gpuProcessExits: 1,
    timeoutMs: 120_000,
  },
  "paused-pictures-after-gpu-reset": {
    timeoutMs: 90_000,
    gpuProcessExits: 2,
  },
  // A 1080p export on the CPU renderer takes about a minute on a two-core machine.
  "cpu-worker-host-1080p": { timeoutMs: 180_000 },
  "cpu-grid-1080p": { timeoutMs: 180_000 },
  "many-pictures": { timeoutMs: 180_000 },
  "editor-split-decodes-on": { timeoutMs: 180_000 },
  "cpu-working-set": { timeoutMs: 180_000 },
  "cpu-working-set-editor": { timeoutMs: 180_000 },
  "editor-export-perf": { timeoutMs: 600_000 },
  "editor-scrub-forward-steps": { timeoutMs: 300_000 },
};

// Need inputs the default run does not make.
const LONG_GOP_4K = {
  url: "/tests/corpus/h264-4k-long-gop.mp4",
  frames: 300,
};

export const perfCases = {
  "editor-scrub-forward-steps": editorScrubForwardSteps,
  "editor-export-perf": editorExportPerf,
  "editor-pause-shows-playhead-4k": () =>
    editorPauseShowsPlayhead(true, LONG_GOP_4K),
  "editor-pause-keeps-edit-4k": () => editorPauseKeepsEdit(true, LONG_GOP_4K),
  "export-perf": exportPerf,
  "first-effect-frame": firstEffectFrame,
  "plugin-silence-long-tasks": pluginSilenceLongTasks,
};

export const videoImportCases = new Set([
  "webgpu-transparent-edges",
  "webgpu-video-frame-rejected",
  "webgpu-bitmap-uploads",
  "webgpu-bitmap-uploads-rejected",
  "webgpu-degraded-frames-stay-refused",
  "video-color-contract",
  "browser-video-conversion",
  "decoded-frame-color",
  "sdr-chroma-siting",
  "time-offset-shifted-read",
  "frame-mix-slowed",
  "presentation-cache-resize",
]);

export const isolatedCases = new Set([
  "gpu-reset-ladder",
  "transparent-frames-after-gpu-loss",
  "gpu-reset-two-hosts",
  "paused-pictures-after-gpu-reset",
  "export-survives-frozen-page",
  "webgl-context-loss",
  "webgl-worker-recovery",
  "webgl-worker-loss-while-drawing",
  "webgl-worker-loss-after-a-pause",
  "webgl-worker-lost-calls",
]);

export const serialCases = new Set([
  "cpu-worker-host-1080p",
  "cpu-grid-1080p",
  "audio-clock-tracking",
  "audio-clock-tracking-other-rate",
  "sha256-blob-yields",
  "preview-every-animation-frame",
  "editor-audio-lane-failure",
  "editor-live-audio-edit",
  "editor-loop-sound",
  "editor-play-after-history",
  "decoder-cursor-budget",
  "editor-idle-decoder-frames",
  "editor-paused-preview-frames",
  "plan-budget",
  "wasm-memory-bound",
  "wasm-rolling-audio-memory",
  "heavy-effect-split",
  "split-frame-rejected-submission",
  "extension-svg-budgets",
  "audio-worklet-high-rate",
  "audio-store-capacity",
  "export-cancel-during-finish",
  "many-pictures",
  "cpu-working-set",
  "cpu-working-set-editor",
]);

export const fastTierExcluded = new Set([
  "many-pictures",
  "cpu-working-set",
  "cpu-working-set-editor",
  "cpu-worker-host-1080p",
  "cpu-grid-1080p",
  "safari-sim-quality-silent",
  "safari-sim-aac-priming",
  "safari-sim-aac-rate",
  "safari-sim-frame-layout",
  "safari-sim-decode-order",
  "safari-sim-stream-color",
  "safari-sim-source-luma",
  "safari-sim-element-seeks",
  "safari-sim-display-aspect",
  "safari-sim-preview-capture",
  "safari-sim-transparent-frames",
]);

export const fastTierShortAudioCases = new Set([
  "audio-clock-tracking",
  "audio-clock-tracking-other-rate",
]);

/**
 * Splits `names` into the three scheduling buckets while preserving relative order inside each.
 *
 * @param {string[]} names
 * @returns {{ pooled: string[], serial: string[], isolated: string[] }}
 */
export function classifyCases(names) {
  /** @type {string[]} */
  const pooled = [];
  /** @type {string[]} */
  const serial = [];
  /** @type {string[]} */
  const isolated = [];
  for (const name of names) {
    if (
      isolatedCases.has(name) ||
      Object.hasOwn(pageDrivers, name) ||
      caseLaunch[name]?.domainBlocking3d === true
    ) {
      isolated.push(name);
    } else if (serialCases.has(name) || Object.hasOwn(perfCases, name)) {
      serial.push(name);
    } else {
      pooled.push(name);
    }
  }
  return { pooled, serial, isolated };
}
