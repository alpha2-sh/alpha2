declare module "alpha2/wasm" {
  export class FrameRateMeter {
    constructor();
    free(): void;
    push(seconds: number): boolean;
    rate(): string | undefined;
  }
  export function rgbToI420(
    pixels: Uint8Array,
    planes: Uint8Array,
    blue_first: boolean,
    width: number,
    height: number,
    blue_gain: number,
    red_gain: number,
  ): void;
  export function checkFont(bytes: Uint8Array, face_index: number): void;
  export function exifOrientation(exif: Uint8Array): number;
  export function checkLut3d(cube: string): void;
  export function fontFamily(
    bytes: Uint8Array,
    face_index: number,
  ): string | undefined;
  export function fontFamilyNames(
    bytes: Uint8Array,
    face_index: number,
  ): string[];
  export function parseCaptions(text: string, format: string): string;
  export function parsePluginManifest(text: string): string;
  export function pluginDescriptor(text: string): string;
  export function pluginOutputCaps(text: string): string;
  export function preparePluginModule(
    bytes: Uint8Array,
    memory_bytes: number,
  ): Uint8Array;
  export function qualityLevels(): string;
  export function resolveAudioBitrate(codec: string, level: string): number;
  export function resolveRateControl(
    codec: string,
    width: number,
    height: number,
    frameRateNum: number,
    frameRateDen: number,
    level: string,
  ): string;
  export function videoStreamFacts(
    codec: string,
    description: Uint8Array,
    first_packet: Uint8Array,
  ): string;
  export function containerCrop(
    kind: "mp4" | "matroska",
    header: Uint8Array,
  ): string | undefined;
  export function pictureGrid(
    timestamps: BigInt64Array,
    num: bigint,
    den: bigint,
  ): BigInt64Array | undefined;
  export function audioSpeakersOfMask(mask: bigint): string[];
  export function audioSpeakersWithLfe(speakers: string[]): string | undefined;
  export function wavAudioSpeakers(
    fmt: Uint8Array,
    channels: number,
  ): string[] | undefined;
  export function movChanAudioSpeakers(
    chan: Uint8Array,
    channels: number,
  ): string[] | undefined;
  export function chnlAudioSpeakers(
    chnl: Uint8Array,
    channels: number,
  ): string[] | undefined;
  export function mp4MoovAudioSpeakers(
    moov: Uint8Array,
    trackId: number,
    channels: number,
  ): string[] | undefined;
  export function oggIsChained(head: Uint8Array, tail: Uint8Array): boolean;
  export function audioSettingsChange(
    ftyp: Uint8Array,
    stsd: Uint8Array,
  ): boolean;
  export function flacCommentAudioSpeakers(
    block: Uint8Array,
    channels: number,
  ): string[] | undefined;
  export function flacDescriptionAudioSpeakers(
    description: Uint8Array,
    channels: number,
  ): string[] | undefined;
  export function aacChannelConfiguration(
    config: Uint8Array,
  ): number | undefined;
  export function aacProgramConfigElements(
    config: Uint8Array,
  ): string | undefined;
  export function aacAudioSpeakers(config: Uint8Array): string | undefined;
  export function aacParametricStereo(config?: Uint8Array): string;
  export function audioPacketSeconds(
    codec: string,
    config: Uint8Array,
    sampleRate: number,
    channels: number,
    packet: Uint8Array,
  ): number | undefined;
  export function audioSeekPreroll(
    codec: string | undefined,
    config: Uint8Array | undefined,
    rate: number,
  ): number;
  export function ac3AudioSpeakers(packet: Uint8Array): string[] | undefined;
  export function packetSound(
    codec: string,
    packet: Uint8Array,
  ): string | undefined;
  export function dtsAudioSpeakers(packet: Uint8Array): string[] | undefined;
  export function opusMappingFamily(description?: Uint8Array): number;
  export function codecAudioSpeakers(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string[] | undefined;
  export function decoderAudioLayout(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string | undefined;
  export function decoderOrderKey(
    codec: string | undefined,
    description: Uint8Array | undefined,
    channels: number,
    packet: Uint8Array | undefined,
  ): string | undefined;
  export const LoudnessMeter: import("alpha2/loudness").LoudnessBinding["LoudnessMeter"];
  export function planLoudnessNormalization(
    reportJson: string,
    targetLufs: number,
    ceilingDbtp: number,
  ): string;
  export const AudioResampler: import("alpha2/mediabunny").AudioResamplerBinding["AudioResampler"];
  export const AudioPlaces: import("alpha2/mediabunny").AudioPlacesBinding["AudioPlaces"];
  export const SoundStretches: import("alpha2/mediabunny").AudioPlacesBinding["SoundStretches"];
  export const SoundDrift: import("alpha2/mediabunny").AudioPlacesBinding["SoundDrift"];
  export const shiftSound: import("alpha2/mediabunny").AudioPlacesBinding["shiftSound"];
  export const ExtractSession: import("alpha2/extract").ExtractBinding["ExtractSession"];
  export const ProcessSession: import("alpha2/process").ProcessBinding["ProcessSession"];
  export class WasmTextMeasurer {
    constructor();
  }
  export class WebEffectRegistry {
    static createCpu(arg?: unknown): WebEffectRegistry;
  }
}
