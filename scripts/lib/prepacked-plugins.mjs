import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";

/**
 * @typedef {object} PrepackedPlugin
 * @property {string} dir The directory the manifest lies in; its URLs are relative to it.
 * @property {string} manifest
 * @property {string} sha256 Of the manifest file.
 * @property {(type: string, target?: string) => string | undefined} artifact The existing file
 *   of the artifact of `type` (`wasm` or `cdylib`), for `target` when given.
 */

/**
 * The pack of the plugin crate `path` (`plugins/<group>/<name>` or `<group>/<name>`) in the
 * directory `ALPHA2_PLUGINS_DIR` names, laid out as `scripts/pack-plugins.sh` writes it. With
 * `native` (the default) only a pack holding a native artifact counts, as one made without
 * `--no-native` does; without it, one holding a wasm artifact.
 * @param {string} path
 * @param {{ native?: boolean, env?: NodeJS.ProcessEnv }} [options]
 * @returns {PrepackedPlugin | undefined}
 */
export function prepackedPlugin(
  path,
  { native = true, env = process.env } = {},
) {
  if (!env.ALPHA2_PLUGINS_DIR) return undefined;
  const dir = resolve(env.ALPHA2_PLUGINS_DIR, path.replace(/^plugins\//, ""));
  const manifest = join(dir, "manifest.json");
  let bytes, parsed;
  try {
    bytes = readFileSync(manifest);
    parsed = JSON.parse(bytes.toString("utf8"));
  } catch {
    return undefined;
  }
  /** @type {PrepackedPlugin["artifact"]} */
  const artifact = (type, target) => {
    const found = (parsed.artifacts ?? []).find(
      (/** @type {{ type: string, target: string }} */ entry) =>
        entry.type === type &&
        (target === undefined || entry.target === target),
    );
    const file = found === undefined ? undefined : join(dir, found.url);
    return file !== undefined && existsSync(file) ? file : undefined;
  };
  if (artifact(native ? "cdylib" : "wasm") === undefined) return undefined;
  return {
    dir,
    manifest,
    sha256: createHash("sha256").update(bytes).digest("hex"),
    artifact,
  };
}
