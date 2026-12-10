import { existsSync, statSync } from "node:fs";
import { delimiter, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { Alpha2HostError } from "./errors.js";
import {
  cachedHostBinary,
  hostCacheDirectory,
  hostExecutableName,
  packageVersion,
} from "./install.js";
import type { ResolveHostBinaryOptions } from "./types.js";

const HOST_RELEASES_URL = "https://github.com/alpha2-sh/alpha2/releases";

/**
 * Locates `alpha2-host` without loading Electron. The binary ships in the platform's native
 * archive (`bin/alpha2-host` beside its `lib/`), which `installHost` downloads into the cache.
 * Electron apps must keep `bin/` and `lib/` together and unpacked from ASAR.
 *
 * Order: `hostPath`, `ALPHA2_HOST_PATH` (empty means unset), Electron resources (`bin/`, then the
 * directory itself), this package's `bin/`, the cache for this package's version, then `PATH`.
 *
 * Throws {@link Alpha2HostError}: `INVALID_INPUT` for an empty `hostPath`, `HOST_NOT_FOUND` when
 * an explicit path is not a file or nothing is found.
 */
export function resolveHostBinary(
  options: ResolveHostBinaryOptions = {},
): string {
  const cwd = options.cwd ?? process.cwd();
  const executable = hostExecutableName();
  if (options.hostPath !== undefined && options.hostPath.trim() === "")
    throw new Alpha2HostError("INVALID_INPUT", "hostPath must not be empty");
  const fromEnvironment = process.env.ALPHA2_HOST_PATH;
  const explicit =
    options.hostPath ?? (fromEnvironment?.trim() ? fromEnvironment : undefined);
  if (explicit !== undefined) {
    const candidate = asarUnpacked(resolve(cwd, explicit));
    if (isFile(candidate)) return candidate;
    throw new Alpha2HostError(
      "HOST_NOT_FOUND",
      `alpha2-host does not exist: ${candidate}`,
    );
  }

  const processResources = (
    process as NodeJS.Process & { resourcesPath?: string }
  ).resourcesPath;
  const resourcesPath = options.resourcesPath ?? processResources;
  const moduleDirectory = dirname(fileURLToPath(import.meta.url));
  const candidates = [
    resourcesPath && join(resourcesPath, "bin", executable),
    resourcesPath && join(resourcesPath, executable),
    join(moduleDirectory, "..", "bin", executable),
  ];
  for (const raw of candidates) {
    if (!raw) continue;
    const candidate = asarUnpacked(raw);
    if (isFile(candidate)) return candidate;
  }
  const cached = cachedHostBinary(
    options.cacheDirectory === undefined
      ? hostCacheDirectory(cwd)
      : resolve(cwd, options.cacheDirectory),
  );
  if (cached !== undefined) return cached;
  for (const directory of (process.env.PATH ?? "").split(delimiter)) {
    if (!directory) continue;
    const candidate = join(directory, executable);
    if (isFile(candidate)) return candidate;
  }
  const version = packageVersion();
  throw new Alpha2HostError(
    "HOST_NOT_FOUND",
    `could not locate ${executable}; run \`npx @alpha2-sh/node install\` to download ` +
      `alpha2-host${version ? ` ${version}` : ""} for this platform into the cache, or download the ` +
      `native archive from ${HOST_RELEASES_URL} and set hostPath or ALPHA2_HOST_PATH to its ` +
      `bin/${executable}, or put that bin/ on PATH`,
  );
}

function asarUnpacked(path: string): string {
  return path.replace(/([\\/])app\.asar([\\/])/, "$1app.asar.unpacked$2");
}

function isFile(path: string): boolean {
  try {
    return existsSync(path) && statSync(path).isFile();
  } catch {
    return false;
  }
}
