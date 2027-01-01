/**
 * Compose and its templates in the browser. The engine's own code runs through the wasm binding,
 * so a spec compiles to the same bytes here as in Python or on a server.
 */

import type {
  Diagnostic,
  DiagnoseOptions,
  DiagnosticReport,
} from "./diagnostics.js";
import type {
  ComposeSpec,
  LoudnessTarget,
  Node,
  ThemeChoice,
} from "./generated/compose-schema.js";
import type { Project } from "./generated/project-schema.js";
import { WasmModule, type WasmBindgenGlue } from "./wasm-module.js";

export * from "./generated/compose-schema.js";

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

/** A compose template's `template` header. */
export interface ComposeTemplateHeader {
  readonly id: string;
  readonly version: number;
  readonly kind: "video" | "node";
  readonly title?: string;
  readonly description?: string;
}

/** One parameter declared in a {@link ComposeTemplate}'s `params`. */
export interface ComposeTemplateParam {
  readonly name: string;
  readonly type:
    | "text"
    | "media"
    | "audio"
    | "number"
    | "bool"
    | "enum"
    | "color"
    | "font"
    | "list"
    | "node";
  readonly title?: string;
  readonly description?: string;
  readonly default?: unknown;
  readonly required?: boolean;
  readonly min_chars?: number;
  readonly max_chars?: number;
  readonly multiline?: boolean;
  readonly accept?: readonly string[];
  readonly min?: number;
  readonly max?: number;
  readonly values?: readonly (
    string | { readonly value: string; readonly title?: string }
  )[];
  readonly min_items?: number;
  readonly max_items?: number;
  readonly item?: readonly ComposeTemplateParam[];
  readonly aspect?: number | string;
  readonly min_width?: number;
  readonly min_height?: number;
  readonly min_duration?: number;
  readonly max_duration?: number;
}

/** A compose video or node template document with a `template` header and `params`. */
export interface ComposeTemplate {
  readonly compose_version?: 1;
  readonly template: ComposeTemplateHeader;
  readonly params?: readonly ComposeTemplateParam[];
  readonly body?: unknown;
  readonly node?: unknown;
  readonly [key: string]: unknown;
}

/** A compose spec, template, or plain JSON object representing one. */
export type ComposeDocument =
  ComposeSpec | ComposeTemplate | Readonly<Record<string, unknown>>;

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
        readonly start_ticks?: number;
        /** Required for a video that plays unmuted. */
        readonly has_audio?: boolean;
      }
    >
  >;
  readonly texts?: Readonly<Record<string, string>>;
}

/** A compiled spec with its project, the file each media source reads, and notes. */
export interface CompiledCompose {
  readonly project: Project;
  readonly assets: Readonly<Record<string, string>>;
  readonly loudness: LoudnessTarget | null;
  readonly warnings: readonly string[];
}

/** What binding takes besides the template and its data. */
export interface BindOptions {
  /** A theme for a video template, replacing the one it names. */
  readonly theme?: ThemeChoice | Readonly<Record<string, unknown>>;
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
 * Binds `template` to `data`, replacing its parameters and expanding its template nodes, those
 * in the data's `node` values too, into a plain spec (or, for a node template, a node). A spec
 * without a `template` header only has its template nodes expanded.
 *
 * @throws The binding's `INVALID_INPUT` error, naming where the template or data does not bind.
 */
export function bindTemplate(
  binding: ComposeBinding,
  template: ComposeSpec,
  data?: Readonly<Record<string, unknown>>,
  options?: BindOptions,
): ComposeSpec;
export function bindTemplate(
  binding: ComposeBinding,
  template: ComposeDocument,
  data?: Readonly<Record<string, unknown>>,
  options?: BindOptions,
): ComposeSpec | Node;
export function bindTemplate(
  binding: ComposeBinding,
  template: ComposeDocument,
  data: Readonly<Record<string, unknown>> = {},
  options: BindOptions = {},
): ComposeSpec | Node {
  return JSON.parse(
    binding.composeBind(
      JSON.stringify(template),
      JSON.stringify(data),
      JSON.stringify(options),
    ),
  ) as ComposeSpec | Node;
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
 * `template`'s problems as `template.*` diagnostics, at paths into the template
 * (`template.params[0]`) or the data (`data.title`). Without `data` it binds sample data.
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
  readonly theme?: ThemeChoice | Readonly<Record<string, unknown>>;
}

/** What a template's diagnosis takes besides {@link DiagnoseOptions}. */
export interface TemplateDiagnoseOptions extends DiagnoseOptions {
  /** Data to bind the template to; sample data when absent. */
  readonly data?: Readonly<Record<string, unknown>>;
  /** Node templates the template names, besides the built-in `alpha2/` ones. */
  readonly templates?: readonly ComposeDocument[];
}

/**
 * Every problem in a compose spec, which need not be JSON, as a report. Without `facts` a spec
 * that names files is not compiled. An object's spans index its `JSON.stringify` text.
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
 * Every problem in a compose template, which need not be JSON, as a report. An object's spans
 * index its `JSON.stringify` text.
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
export function builtinTemplates(binding: ComposeBinding): ComposeTemplate[] {
  return JSON.parse(binding.composeTemplates()) as ComposeTemplate[];
}
