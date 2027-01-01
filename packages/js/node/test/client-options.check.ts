import type { Alpha2NodeOptions } from "../src/types.js";

export const optionValues: {
  readonly [Key in keyof Required<Alpha2NodeOptions>]: NonNullable<
    Alpha2NodeOptions[Key]
  >;
} = {
  hostPath: "host",
  resourcesPath: "resources",
  cwd: "elsewhere",
  cacheDirectory: "cache",
  concurrency: 2,
  videoDecode: "software",
  renderer: "cpu",
  hostStartTimeoutMs: 20_000,
  extractStepTimeoutMs: 120_000,
  plugins: { mode: "wasm", root: "plugins" },
  remoteMedia: { origins: ["https://media.example"] },
  readers: {
    isolation: "in-process",
    memoryLimitBytes: 2 ** 27,
    callTimeoutMs: 1_234,
  },
};
