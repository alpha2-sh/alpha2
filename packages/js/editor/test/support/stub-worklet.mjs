// A stand-in for `alpha2/audio-worklet` that accepts what the mixer sends and plays nothing.
globalThis.stubWorklet = { ring: null };
export async function loadAlpha2AudioWorkletWasm() {
  return {};
}
export class Alpha2AudioWorkletHost {
  static latency() {
    return { latencySamples: 0 };
  }
  static async create() {
    return {
      port: { addEventListener() {}, postMessage() {} },
      connect(target) {
        globalThis.stubWorklet.target = target;
      },
      disconnect() {},
    };
  }
}
export async function useAudioRing(node, ring) {
  globalThis.stubWorklet.ring = ring;
}
export async function configureEngineMixedAudio() {}
export async function resetAudioWorklet() {}
export function disposeAudioWorklet() {}
