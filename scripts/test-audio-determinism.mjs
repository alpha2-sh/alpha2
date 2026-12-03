// The mix must be bit-identical natively and as wasm (hashes pinned in tests/audio_determinism).

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { cargoTargetDirectory } from "./lib/cargo-target.mjs";

const root = resolve(import.meta.dirname, "..");
const cargo = (args) =>
  execFileSync("cargo", args, {
    cwd: root,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  });

const [
  native,
  nativeWaveform,
  nativeLoudness,
  nativeTimeMaps,
  nativeResample,
  nativeMono,
  nativeRateAndBlocks,
  nativeStretch,
  nativeBusMix,
  nativeTappedBus,
  nativeMappedAndPitchedMix,
  nativeCurvedMix,
  nativeIntegerPcm,
  nativeTimeCurves,
] = cargo(["run", "--quiet", "--release", "-p", "alpha2-audio-determinism"])
  .trim()
  .split("\n");
cargo([
  "build",
  "--quiet",
  "--release",
  "-p",
  "alpha2-audio-determinism",
  "--target",
  "wasm32-unknown-unknown",
]);
const bytes = await readFile(
  join(
    cargoTargetDirectory(),
    "wasm32-unknown-unknown",
    "release",
    "alpha2_audio_determinism.wasm",
  ),
);
// wgpu's wasm-bindgen imports, which the audio path never calls, are stubbed to fail loudly.
const module = await WebAssembly.compile(
  /** @type {Uint8Array<ArrayBuffer>} */ (bytes),
);
/** @type {Record<string, Record<string, () => never>>} */
const imports = {};
for (const { module: name, name: field, kind } of WebAssembly.Module.imports(
  module,
)) {
  if (kind !== "function")
    throw new Error(`unexpected ${kind} import ${name}.${field}`);
  imports[name] ??= {};
  imports[name][field] = () => {
    throw new Error(`the audio path called ${name}.${field}`);
  };
}
const instance = await WebAssembly.instantiate(module, imports);
const hashes = /** @type {Record<string, () => bigint>} */ (instance.exports);
const wasm = BigInt.asUintN(64, hashes.alpha2_audio_determinism_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(wasm, native, `wasm ${wasm} != native ${native}`);
console.log(`verified the engine mix hashes to ${native} natively and as wasm`);
const wasmWaveform = BigInt.asUintN(64, hashes.alpha2_waveform_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmWaveform,
  nativeWaveform,
  `wasm waveform ${wasmWaveform} != native ${nativeWaveform}`,
);
console.log(
  `verified the waveform summary hashes to ${nativeWaveform} natively and as wasm`,
);
const wasmLoudness = BigInt.asUintN(64, hashes.alpha2_loudness_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmLoudness,
  nativeLoudness,
  `wasm loudness ${wasmLoudness} != native ${nativeLoudness}`,
);
console.log(
  `verified the loudness report hashes to ${nativeLoudness} natively and as wasm`,
);
const wasmTimeMaps = BigInt.asUintN(64, hashes.alpha2_time_map_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmTimeMaps,
  nativeTimeMaps,
  `wasm time-mapped mix ${wasmTimeMaps} != native ${nativeTimeMaps}`,
);
console.log(
  `verified the time-mapped mix hashes to ${nativeTimeMaps} natively and as wasm`,
);
const wasmResample = BigInt.asUintN(64, hashes.alpha2_resample_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmResample,
  nativeResample,
  `wasm resampled source ${wasmResample} != native ${nativeResample}`,
);
console.log(
  `verified the resampled source hashes to ${nativeResample} natively and as wasm`,
);
const wasmMono = BigInt.asUintN(64, hashes.alpha2_mono_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmMono,
  nativeMono,
  `wasm mono mix ${wasmMono} != native ${nativeMono}`,
);
console.log(
  `verified the mono mix hashes to ${nativeMono} natively and as wasm`,
);
const wasmRateAndBlocks = BigInt.asUintN(
  64,
  hashes.alpha2_rate_and_blocks_hash(),
)
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmRateAndBlocks,
  nativeRateAndBlocks,
  `wasm 44.1 kHz mix in uneven blocks ${wasmRateAndBlocks} != native ${nativeRateAndBlocks}`,
);
console.log(
  `verified the 44.1 kHz mix in uneven blocks hashes to ${nativeRateAndBlocks} natively and as wasm`,
);
const wasmStretch = BigInt.asUintN(64, hashes.alpha2_stretch_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmStretch,
  nativeStretch,
  `wasm stretched mix ${wasmStretch} != native ${nativeStretch}`,
);
console.log(
  `verified the stretched mix hashes to ${nativeStretch} natively and as wasm`,
);
const wasmBusMix = BigInt.asUintN(64, hashes.alpha2_bus_mix_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmBusMix,
  nativeBusMix,
  `wasm bus mix ${wasmBusMix} != native ${nativeBusMix}`,
);
console.log(
  `verified the bus mix hashes to ${nativeBusMix} natively and as wasm`,
);
const wasmTappedBus = BigInt.asUintN(64, hashes.alpha2_tapped_bus_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmTappedBus,
  nativeTappedBus,
  `wasm tapped bus ${wasmTappedBus} != native ${nativeTappedBus}`,
);
console.log(
  `verified the tapped bus and its levels hash to ${nativeTappedBus} natively and as wasm`,
);
const wasmMappedAndPitchedMix = BigInt.asUintN(
  64,
  hashes.alpha2_mapped_and_pitched_mix_hash(),
)
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmMappedAndPitchedMix,
  nativeMappedAndPitchedMix,
  `wasm mapped and pitched mix ${wasmMappedAndPitchedMix} != native ${nativeMappedAndPitchedMix}`,
);
console.log(
  `verified the mapped and pitched mix hashes to ${nativeMappedAndPitchedMix} natively and as wasm`,
);
const wasmCurvedMix = BigInt.asUintN(64, hashes.alpha2_curved_mix_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmCurvedMix,
  nativeCurvedMix,
  `wasm curved mix ${wasmCurvedMix} != native ${nativeCurvedMix}`,
);
console.log(
  `verified the mix with curves on its faders hashes to ${nativeCurvedMix} natively and as wasm`,
);
const wasmIntegerPcm = BigInt.asUintN(64, hashes.alpha2_integer_pcm_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmIntegerPcm,
  nativeIntegerPcm,
  `wasm integer PCM ${wasmIntegerPcm} != native ${nativeIntegerPcm}`,
);
console.log(
  `verified the integer PCM bytes hash to ${nativeIntegerPcm} natively and as wasm`,
);
const wasmTimeCurves = BigInt.asUintN(64, hashes.alpha2_time_curve_hash())
  .toString(16)
  .padStart(16, "0");
assert.equal(
  wasmTimeCurves,
  nativeTimeCurves,
  `wasm time curve mix ${wasmTimeCurves} != native ${nativeTimeCurves}`,
);
console.log(
  `verified the time curve mix hashes to ${nativeTimeCurves} natively and as wasm`,
);
