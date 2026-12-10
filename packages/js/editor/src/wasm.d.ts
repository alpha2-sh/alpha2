declare module "alpha2/wasm" {
  export function checkFont(bytes: Uint8Array, face_index: number): void;
  export function checkLut3d(cube: string): void;
  export function fontFamily(
    bytes: Uint8Array,
    face_index: number,
  ): string | undefined;
  export function parseCaptions(text: string, format: string): string;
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
  export const AudioResampler: import("alpha2/mediabunny").AudioResamplerBinding["AudioResampler"];
  export const ExtractSession: import("alpha2/extract").ExtractBinding["ExtractSession"];
  export class WasmTextMeasurer {
    constructor();
  }
  export class WebEffectRegistry {
    static createCpu(arg?: unknown): WebEffectRegistry;
  }
}
