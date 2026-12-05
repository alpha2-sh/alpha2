/**
 * Compose and its templates in the browser. The engine's own code runs through the wasm binding,
 * so a spec compiles to the same bytes here as in Python or on a server.
 */

import type {
  Diagnostic,
  DiagnoseOptions,
  DiagnosticReport,
} from "./diagnostics.js";
import { WasmModule, type WasmBindgenGlue } from "./wasm-module.js";

/** The binding functions {@link loadCompose} returns. */
export interface ComposeBinding {
  composeRequirements(spec: string): string;
  composeCompile(spec: string, facts: string, fonts: Uint8Array[]): string;
  composeBind(document: string, data: string, options: string): string;
  composeDataSchema(template: string): string;
  composeLint(template: string, data: string, options: string): string;
  composeDiagnose(
    document: string,
    text: string,
    options: string,
    fonts: Uint8Array[],
  ): string;
  composeTemplates(): string;
}

const composeModule = new WasmModule<ComposeBinding & WasmBindgenGlue>(
  () => import("alpha2/compose-wasm"),
);

/**
 * The compose module, a wasm module of its own (`alpha2/compose-wasm`) so pages that only play
 * and export projects never fetch it. `wasmUrl` locates its `.wasm` when a bundler moved it.
 *
 * @throws When the module cannot be fetched, compiled or instantiated.
 */
export function loadCompose(wasmUrl?: string | URL): Promise<ComposeBinding> {
  return composeModule.load(wasmUrl);
}

/** A compose spec or template, as plain JSON data. */
export type ComposeDocument = Readonly<Record<string, unknown>>;

/** The media files a spec names, to gather facts about, and the caption texts it reads. */
export interface ComposeRequirements {
  readonly media: readonly {
    readonly path: string;
    readonly kind: "video" | "image" | "audio";
  }[];
  readonly texts: readonly string[];
}

/** Facts about a spec's files, keyed by path, as `compose` reads them. */
export interface ComposeFacts {
  readonly media?: Readonly<
    Record<
      string,
      {
        readonly width?: number;
        readonly height?: number;
        readonly frame_rate?: { readonly num: number; readonly den: number };
        readonly duration_ticks?: number;
        /** Required for a video that plays unmuted. */
        readonly has_audio?: boolean;
      }
    >
  >;
  readonly texts?: Readonly<Record<string, string>>;
}

/** A compiled spec with its project, the file each media source reads, and notes. */
export interface CompiledCompose {
  readonly project: Readonly<Record<string, unknown>>;
  readonly assets: Readonly<Record<string, string>>;
  readonly loudness: unknown;
  readonly warnings: readonly string[];
}

/** What binding takes besides the template and its data. */
export interface BindOptions {
  /** A theme for a video template, replacing the one it names. */
  readonly theme?: string | Readonly<Record<string, unknown>>;
  /** Node templates the document names, besides the built-in `alpha2/` ones. */
  readonly templates?: readonly ComposeDocument[];
}

/**
 * The files `spec` names, to gather facts about before compiling.
 *
 * @throws The binding's `INVALID_INPUT` error, its message `path: problem`, for a spec that
 * does not parse.
 */
export function composeRequirements(
  binding: ComposeBinding,
  spec: ComposeDocument,
): ComposeRequirements {
  return JSON.parse(
    binding.composeRequirements(JSON.stringify(spec)),
  ) as ComposeRequirements;
}

/**
 * Compiles `spec` with facts about its files and the fonts its text is measured with. Built-in
 * `alpha2/` template nodes expand; bind other templates with {@link bindTemplate} first.
 *
 * @throws The binding's `INVALID_INPUT` error, its message `path: problem`.
 */
export function compileCompose(
  binding: ComposeBinding,
  spec: ComposeDocument,
  options: {
    readonly facts?: ComposeFacts;
    readonly fonts?: Uint8Array[];
  } = {},
): CompiledCompose {
  return JSON.parse(
    binding.composeCompile(
      JSON.stringify(spec),
      JSON.stringify(options.facts ?? {}),
      options.fonts ?? [],
    ),
  ) as CompiledCompose;
}

/**
 * Binds `template` to `data`, replacing its parameters and expanding its template nodes into a
 * plain spec (or, for a node template, a node). A spec without a `template` header only has
 * its template nodes expanded.
 *
 * @throws The binding's `INVALID_INPUT` error, naming where the template or data does not bind.
 */
export function bindTemplate(
  binding: ComposeBinding,
  template: ComposeDocument,
  data: Readonly<Record<string, unknown>> = {},
  options: BindOptions = {},
): Record<string, unknown> {
  return JSON.parse(
    binding.composeBind(
      JSON.stringify(template),
      JSON.stringify(data),
      JSON.stringify(options),
    ),
  ) as Record<string, unknown>;
}

/**
 * The JSON Schema of the data a form, an API or a model fills in for `template`.
 *
 * @throws The binding's `INVALID_INPUT` error for a template that does not parse.
 */
export function templateDataSchema(
  binding: ComposeBinding,
  template: ComposeDocument,
): Record<string, unknown> {
  return JSON.parse(
    binding.composeDataSchema(JSON.stringify(template)),
  ) as Record<string, unknown>;
}

/**
 * Lists `template`'s problems as diagnostics whose `code` is `template.*`, at a path into the
 * template (`template.params[0]`) or the data (`data.title`). It flags unknown or unused
 * parameters, and literal files, colors and words a template takes from its data and theme. It
 * also checks that it binds (to `data`, or to sample data) into a spec that parses.
 */
export function lintTemplate(
  binding: ComposeBinding,
  template: ComposeDocument,
  data?: Readonly<Record<string, unknown>>,
  options: Pick<BindOptions, "templates"> = {},
): Diagnostic[] {
  return JSON.parse(
    binding.composeLint(
      JSON.stringify(template),
      data === undefined ? "" : JSON.stringify(data),
      JSON.stringify(options),
    ),
  ) as Diagnostic[];
}

/** What a spec's diagnosis takes besides {@link DiagnoseOptions}. */
export interface SpecDiagnoseOptions extends DiagnoseOptions {
  /** Facts about the spec's files; with them the spec is also compiled. */
  readonly facts?: ComposeFacts;
  /** Font files its text is measured with when it compiles, in fallback order. */
  readonly fonts?: Uint8Array[];
  /** Node templates the spec names, besides the built-in `alpha2/` ones. */
  readonly templates?: readonly ComposeDocument[];
  /** A theme replacing the one the spec names. */
  readonly theme?: string | Readonly<Record<string, unknown>>;
}

/** What a template's diagnosis takes besides {@link DiagnoseOptions}. */
export interface TemplateDiagnoseOptions extends DiagnoseOptions {
  /** Data to bind the template to; sample data when absent. */
  readonly data?: Readonly<Record<string, unknown>>;
  /** Node templates the template names, besides the built-in `alpha2/` ones. */
  readonly templates?: readonly ComposeDocument[];
}

/**
 * Every problem in a compose spec: syntax (the text need not be JSON), shape, and the
 * compiler's refusal at its path. Without `facts` a spec that names files is not compiled, and a
 * `compose.not_compiled` hint says so. An object is written with `JSON.stringify`, so its spans
 * are in that text. A spec with problems is answered, never thrown.
 *
 * @throws The binding's `INVALID_INPUT` error for options it does not take.
 */
export function diagnoseSpec(
  binding: ComposeBinding,
  spec: ComposeDocument | string,
  options: SpecDiagnoseOptions = {},
): DiagnosticReport {
  const { fonts = [], ...rest } = options;
  return JSON.parse(
    binding.composeDiagnose(
      "spec",
      typeof spec === "string" ? spec : JSON.stringify(spec),
      JSON.stringify(rest),
      fonts,
    ),
  ) as DiagnosticReport;
}

/**
 * Every problem in a compose template, as {@link lintTemplate} finds them, plus syntax and
 * shape, as a report. A template with problems is answered, never thrown.
 *
 * @throws The binding's `INVALID_INPUT` error for options it does not take.
 */
export function diagnoseTemplate(
  binding: ComposeBinding,
  template: ComposeDocument | string,
  options: TemplateDiagnoseOptions = {},
): DiagnosticReport {
  return JSON.parse(
    binding.composeDiagnose(
      "template",
      typeof template === "string" ? template : JSON.stringify(template),
      JSON.stringify(options),
      [],
    ),
  ) as DiagnosticReport;
}

/** The built-in `alpha2/` templates. */
export function builtinTemplates(
  binding: ComposeBinding,
): Record<string, unknown>[] {
  return JSON.parse(binding.composeTemplates()) as Record<string, unknown>[];
}
