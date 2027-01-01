export { PROTOCOL_VERSION } from "./protocol.js";
export type { ProgressPhase } from "./protocol.js";

export {
  Alpha2HostInstallError,
  HOST_DOWNLOAD_URL,
  hostCacheDirectory,
  hostExecutableName,
  hostTarget,
  installHost,
  installOpenH264,
  OPENH264_DOWNLOAD_URL,
} from "./install.js";
export type {
  HostArchiveVerification,
  HostInstallErrorCode,
  InstallHostOptions,
  InstallHostResult,
  InstallOpenH264Options,
  InstallOpenH264Result,
} from "./install.js";

export type {
  ExtractAudio,
  ExtractContext,
  ExtractEmitter,
  ExtractFrame,
  ExtractProgress,
  ExtractResult,
  ExtractRun,
  Extractor,
  ExtractorDescriptor,
} from "./extract.js";

export type { ExportFailure } from "alpha2/export-failure";
export type {
  Diagnostic,
  DiagnoseOptions,
  DiagnosticReport,
} from "alpha2/diagnostics";
export type {
  AppliedEdit,
  EditRefusal,
  EditReport,
  EditRequest,
} from "alpha2/apply-edit";

export {
  Alpha2AbortError,
  Alpha2ConformError,
  Alpha2GpuInitializationError,
  Alpha2HostError,
  Alpha2ProjectValidationError,
  STDERR_TAIL_BYTES,
} from "./errors.js";
export type { Alpha2HostErrorOptions } from "./errors.js";

export { resolveHostBinary } from "./host-binary.js";

export {
  Alpha2NodeClient,
  exportProject,
  getCapabilities,
  still,
  stills,
} from "./client.js";

export { QUALITY_LEVELS } from "./types.js";
export type {
  Alpha2NodeOptions,
  AudioExportProjectRequest,
  AudioNodeRef,
  AudioQuality,
  CapabilitiesOptions,
  ComposeAction,
  ConformRequest,
  ConformResult,
  ContainerCapability,
  DecodeCodecCapability,
  DecodeDiagnostics,
  DecoderSessionsShortDiagnostic,
  DiagnoseDocument,
  DiagnoseRequest,
  EncodeCapability,
  ExportAudioCodec,
  ExportContainer,
  ExportedStem,
  ExportMemoryBudget,
  ExportPerformance,
  ExportProgress,
  ExportProgressCallback,
  ExportProjectRequest,
  ExportStem,
  ExportStrategy,
  ExtractPlugin,
  ExtractRequest,
  GenerateProxyRequest,
  GenerateProxyResult,
  GpuEncodeBudget,
  GpuOutputBackend,
  GpuOutputCodec,
  GpuOutputPathCapability,
  GpuSubmissions,
  H264EncodeStatus,
  HostCapabilities,
  HostDecodeCapabilities,
  HostEncodeCapabilities,
  HostRendererReport,
  HostRuntimeReport,
  InputPolicy,
  LayerDroppedDiagnostic,
  LoudnessTarget,
  MemoryBudgetReport,
  MemoryPolicyReport,
  NativeAudioExportResult,
  NativeExportResult,
  OpenH264Capability,
  PerformanceValue,
  PluginHostPolicy,
  ProcessMadeBy,
  ProcessOutputResult,
  ProcessPluginRequest,
  ProcessPluginResult,
  ProcessProgress,
  ProviderDiagnostic,
  ProxyFile,
  PublishReport,
  QualityLevel,
  RateControlMode,
  ReaderHostPolicy,
  RemoteContentHash,
  RemoteMediaPolicy,
  RenderCacheOptions,
  RenderCacheReport,
  RendererMode,
  ResolveHostBinaryOptions,
  ResolvedAudioRateControl,
  ResolvedVideoRateControl,
  ReturnedStillFrame,
  StillEntry,
  StillFrame,
  StillRequest,
  StillResult,
  StillsRequest,
  VideoDecodeMode,
  VideoEncoderFallback,
  VideoQuality,
  WrittenStillFrame,
} from "./types.js";
