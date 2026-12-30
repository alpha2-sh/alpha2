// Plugin manifests, read by `alpha2_engine::extract::PluginManifest::from_json` in the binding.

import type { KnownErrorCode } from "./export-failure.js";
import type { PluginDescriptor } from "./extractor.js";

/** The ABI this build implements. */
export const PLUGIN_ABI = "alpha2-plugin/1";

/** Mirrors `alpha2_engine::extract::MAX_MANIFEST_BYTES`: the longest manifest, in UTF-8 bytes. */
export const MAX_MANIFEST_BYTES = 1024 * 1024;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_ARTIFACTS`. */
export const MAX_PLUGIN_ARTIFACTS = 64;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_RESOURCES`. */
export const MAX_PLUGIN_RESOURCES = 64;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_SLOTS`, counted within the resources. */
export const MAX_PLUGIN_SLOTS = 16;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_ARTIFACT_BYTES`. */
export const MAX_PLUGIN_ARTIFACT_BYTES = 256 * 1024 * 1024;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_RESOURCE_BYTES`, one pinned resource. */
export const MAX_PLUGIN_RESOURCE_BYTES = 2 * 1024 * 1024 * 1024;
/** Mirrors `alpha2_engine::extract::MAX_PLUGIN_RESOURCES_TOTAL_BYTES`, pinned resources only. */
export const MAX_PLUGIN_RESOURCES_TOTAL_BYTES = 4 * 1024 * 1024 * 1024;
/** Mirrors `alpha2_engine::extract::MAX_SLOT_NAME_BYTES`. */
export const MAX_SLOT_NAME_BYTES = 64;
/** Mirrors `alpha2_engine::extract::MAX_SLOT_ACCEPT`. */
export const MAX_SLOT_ACCEPT = 16;
/** Mirrors `alpha2_engine::extract::MAX_SLOT_ACCEPT_BYTES`. */
export const MAX_SLOT_ACCEPT_BYTES = 64;
/** Mirrors `alpha2_engine::extract::MAX_ABOUT_NAME_CHARS`, in Unicode code points. */
export const MAX_ABOUT_NAME_CHARS = 80;
/** Mirrors `alpha2_engine::extract::MAX_ABOUT_SUMMARY_CHARS`. */
export const MAX_ABOUT_SUMMARY_CHARS = 400;
/** Mirrors `alpha2_engine::extract::MAX_ABOUT_AUTHOR_CHARS`. */
export const MAX_ABOUT_AUTHOR_CHARS = 80;
/** Mirrors `alpha2_engine::extract::MAX_ABOUT_HOMEPAGE_CHARS`. */
export const MAX_ABOUT_HOMEPAGE_CHARS = 2048;
/** Mirrors `alpha2_engine::extract::MAX_ABOUT_LICENSE_CHARS`. */
export const MAX_ABOUT_LICENSE_CHARS = 256;
/** Mirrors `alpha2_engine::extract::MAX_OUTPUT_LABEL_CHARS`. */
export const MAX_OUTPUT_LABEL_CHARS = 80;
/** Mirrors `alpha2_engine::extract::MAX_OUTPUT_DESCRIPTION_CHARS`. */
export const MAX_OUTPUT_DESCRIPTION_CHARS = 400;
/** Mirrors `alpha2_engine::extract::MAX_EXTRACTOR_OUTPUTS`. */
export const MAX_EXTRACTOR_OUTPUTS = 32;
/** Mirrors `alpha2_engine::extract::MAX_RESOURCE_WHEN_KEYS`. */
export const MAX_RESOURCE_WHEN_KEYS = 16;
/** Mirrors `alpha2_engine::extract::MAX_RESOURCE_WHEN_VALUES`. */
export const MAX_RESOURCE_WHEN_VALUES = 16;

/**
 * A plugin that was refused, did not load or failed, with the code every surface uses.
 * `details` is what a caller reads besides the code: `{ slot, reason }` for
 * `PLUGIN_RESOURCE_INVALID`.
 */
export class PluginError extends Error {
  readonly code: KnownErrorCode;
  readonly details?: Readonly<Record<string, unknown>>;

  constructor(
    code: KnownErrorCode,
    message: string,
    options?: ErrorOptions & {
      readonly details?: Readonly<Record<string, unknown>>;
    },
  ) {
    super(message, options);
    this.name = "PluginError";
    this.code = code;
    if (options?.details !== undefined) this.details = options.details;
  }
}

/** One build of a plugin. */
export interface PluginArtifact {
  /** `wasm32`, or the Rust target triple a native artifact is built for. */
  readonly target: string;
  readonly type: "wasm" | "cdylib" | "staticlib";
  /** A path under the manifest's own directory, or an absolute `https:` URL. */
  readonly url: string;
  /** 64 lowercase hexadecimal digits. */
  readonly sha256: string;
  readonly bytes: number;
}

/** A scalar parameter value in a lazy resource's `when` predicate. */
export type ParamScalar = string | number | boolean;

/** The contract a plugin implements. */
export type PluginKind = "extractor" | "processor";

/** A file the manifest pins. */
export interface PinnedPluginResource {
  readonly name: string;
  readonly url: string;
  readonly sha256: string;
  readonly bytes: number;
  readonly lazy?: boolean;
  readonly when?: Readonly<Record<string, readonly ParamScalar[]>>;
  readonly supplied?: undefined;
}

/** A slot the caller fills with a file or a directory when it loads the plugin. */
export interface SuppliedPluginResource {
  readonly name: string;
  readonly supplied: {
    readonly shape: "file" | "directory";
    /** `true` when left out. */
    readonly required?: boolean;
    /** The largest single file the plugin takes from the slot, in bytes. */
    readonly max_bytes?: number;
    /** File name suffixes a picker offers, such as `.onnx`. */
    readonly accept?: readonly string[];
  };
}

export type PluginResource = PinnedPluginResource | SuppliedPluginResource;

/** What an interface shows about a plugin: plain text, never markup. */
export interface PluginAbout {
  readonly name: string;
  readonly summary?: string;
  readonly author?: string;
  /** An `https:` URL. */
  readonly homepage?: string;
  /** An SPDX license expression. */
  readonly license?: string;
}

/** A plugin's manifest, as `schema/plugin-manifest.v1.json` describes it. */
export interface PluginManifest {
  readonly id: string;
  /** The package's semantic version. */
  readonly version: string;
  readonly abi: typeof PLUGIN_ABI;
  readonly kind: PluginKind;
  readonly artifacts: readonly PluginArtifact[];
  readonly resources?: readonly PluginResource[];
  readonly about?: PluginAbout;
  /** As the engine reads it: `max_size`, `block_frames` and `params_schema` filled in. */
  readonly descriptor: PluginDescriptor;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Mirrors `resolve_lazy_resources`: returns the `lazy` pinned resources of `manifest` whose `when`
 * predicate matches `requestParams` after filling omitted keys from
 * `manifest.descriptor.params_schema.properties[*].default`.
 */
export function resolveLazyResources(
  manifest: PluginManifest,
  requestParams: Readonly<Record<string, unknown>> = {},
): PinnedPluginResource[] {
  const paramsSchema = manifest.descriptor.params_schema;
  const properties =
    isRecord(paramsSchema) && isRecord(paramsSchema.properties)
      ? paramsSchema.properties
      : undefined;
  const effective = (key: string): unknown => {
    if (
      Object.prototype.hasOwnProperty.call(requestParams, key) &&
      requestParams[key] !== undefined
    )
      return requestParams[key];
    if (
      properties !== undefined &&
      Object.prototype.hasOwnProperty.call(properties, key)
    ) {
      const schema = properties[key];
      if (
        isRecord(schema) &&
        Object.prototype.hasOwnProperty.call(schema, "default")
      )
        return schema.default;
    }
    return undefined;
  };
  const selected: PinnedPluginResource[] = [];
  for (const resource of manifest.resources ?? []) {
    if (resource.supplied !== undefined || resource.lazy !== true) continue;
    const when = resource.when;
    if (
      when === undefined ||
      Object.entries(when).every(([key, allowed]) => {
        const value = effective(key);
        return allowed.some((scalar) => scalar === value);
      })
    )
      selected.push(resource);
  }
  return selected;
}

/** The engine wasm binding's plugin readers and module check; `alpha2/wasm` is one. */
export interface PluginBinding {
  parsePluginManifest(text: string): string;
  pluginDescriptor(text: string): string;
  pluginOutputCaps(descriptor: string): string;
  preparePluginModule(bytes: Uint8Array, memoryBytes: number): Uint8Array;
}

function bindingMessage(error: unknown): string | undefined {
  return error instanceof Error && error.name === "Alpha2Error"
    ? error.message
    : undefined;
}

/**
 * Reads and checks a manifest with the engine's reader, as every native loader does, fetching
 * nothing. The descriptor comes back as the engine reads it, with `max_size`, `block_frames` and
 * `params_schema` filled in and `null` options left out.
 *
 * Throws a {@link PluginError}: `PLUGIN_ABI_UNSUPPORTED` for another `abi`, checked first, and
 * `PLUGIN_LOAD_FAILED` for text past {@link MAX_MANIFEST_BYTES}, text that is not JSON, or a
 * manifest that breaks a rule of `docs/plugin-abi.md`.
 */
export function parsePluginManifest(
  binding: Pick<PluginBinding, "parsePluginManifest">,
  text: string,
): PluginManifest {
  if (text.length > MAX_MANIFEST_BYTES)
    throw new PluginError(
      "PLUGIN_LOAD_FAILED",
      `invalid plugin manifest: longer than ${MAX_MANIFEST_BYTES} bytes`,
    );
  let read: string;
  try {
    read = binding.parsePluginManifest(text);
  } catch (cause) {
    const message = bindingMessage(cause);
    if (message === undefined) throw cause;
    throw new PluginError(
      (cause as { code?: unknown }).code === "PLUGIN_ABI_UNSUPPORTED"
        ? "PLUGIN_ABI_UNSUPPORTED"
        : "PLUGIN_LOAD_FAILED",
      message,
      { cause },
    );
  }
  return JSON.parse(read) as PluginManifest;
}

/**
 * Reads the descriptor an artifact's `describe()` returned, as the native loaders read it, with
 * its defaults filled in.
 *
 * Throws a {@link PluginError} `PLUGIN_DESCRIPTOR_MISMATCH` for text that is not a descriptor.
 */
export function readPluginDescriptor(
  binding: Pick<PluginBinding, "pluginDescriptor">,
  text: string,
): PluginDescriptor {
  let read: string;
  try {
    read = binding.pluginDescriptor(text);
  } catch (cause) {
    const message = bindingMessage(cause);
    if (message === undefined) throw cause;
    throw new PluginError("PLUGIN_DESCRIPTOR_MISMATCH", message, { cause });
  }
  return JSON.parse(read) as PluginDescriptor;
}

const MODULE_CODES = [
  "PLUGIN_UNSUPPORTED_FEATURE",
  "PLUGIN_LOAD_FAILED",
  "PLUGIN_LIMIT",
] as const satisfies readonly KnownErrorCode[];

/**
 * Checks a wasm module with the engine's check, as every native loader does, and returns it with
 * its memory maximum at most `memoryBytes` and its table maxima within the element bound.
 *
 * Throws a {@link PluginError}: `PLUGIN_UNSUPPORTED_FEATURE`, `PLUGIN_LOAD_FAILED` or
 * `PLUGIN_LIMIT`.
 */
export function preparePluginModule(
  binding: Pick<PluginBinding, "preparePluginModule">,
  bytes: Uint8Array,
  memoryBytes: number,
): Uint8Array<ArrayBuffer> {
  let prepared: Uint8Array;
  try {
    prepared = binding.preparePluginModule(bytes, memoryBytes);
  } catch (cause) {
    const message = bindingMessage(cause);
    if (message === undefined) throw cause;
    const { code } = cause as { code?: unknown };
    throw new PluginError(
      MODULE_CODES.find((known) => known === code) ?? "PLUGIN_LOAD_FAILED",
      message,
      { cause },
    );
  }
  return new Uint8Array(prepared);
}
