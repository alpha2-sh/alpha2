import { coded } from "../src/coded-error.js";
import type { KnownErrorCode } from "../src/export-failure.js";
import { PluginError } from "../src/plugin-manifest.js";

const missing: KnownErrorCode = coded("AUDIO_STREAM_MISSING", "x").code;

export const accepted: readonly unknown[] = [
  missing,
  new PluginError("PLUGIN_LOAD_FAILED", "x"),
];

export const refused: readonly unknown[] = [
  // @ts-expect-error a code outside the table
  coded("NOT_A_CODE", "x"),
  // @ts-expect-error a code outside the table
  new PluginError("NOT_A_CODE", "x"),
];
