/**
 * The diagnostics report every surface answers for a document: the project, a compose spec or
 * template, a plugin manifest. Mirrors `schema/diagnostics.v1.schema.json`; each `code` is
 * listed in `schema/diagnostic-codes.v1.json`. Consumers switch on `code`, `severity`, `path`
 * and `subject`; messages, help and the text rendering may change between releases.
 */

/** How serious a diagnostic is: `error` when the engine refuses the document. */
export type DiagnosticSeverity = "error" | "warning" | "hint";

/**
 * A place in a document: a root name (`project`, `spec`, `template`, `data`,
 * `plugin_manifest`), then `.key`, `["quoted key"]` and `[index]` steps, such as
 * `project.timeline.tracks[0].clips[0].visual`.
 */
export type DiagnosticPath = string;

/** Where in the text a value was read from. */
export interface DiagnosticSpan {
  /** Byte offset of the first byte, in UTF-8. */
  readonly offset: number;
  /** Length in bytes. */
  readonly length: number;
  /** Line of the first byte, from 1. */
  readonly line: number;
  /** Column of the first byte, from 1, in Unicode scalar values. */
  readonly column: number;
}

/** A section of the schema reference, as `schema/reference/index.json` names it. */
export interface DiagnosticReference {
  /** `project`, `compose`, `effects`, ... */
  readonly topic: string;
  readonly definition: string;
}

/** One change to a document. Every edit but `text` is on paths. */
export type DiagnosticEdit =
  /** Replaces bytes of the text the document was read from; the reader's fixes only. */
  | {
      readonly op: "text";
      readonly offset: number;
      readonly length: number;
      readonly replacement: string;
    }
  | {
      readonly op: "replace";
      readonly path: DiagnosticPath;
      readonly value: unknown;
    }
  /** Renames the key that ends `path`, keeping its value and place. */
  | {
      readonly op: "rename_key";
      readonly path: DiagnosticPath;
      readonly to: string;
    }
  | { readonly op: "remove"; readonly path: DiagnosticPath }
  /** A new key of an object, or an index of an array, the items from it moving up. */
  | {
      readonly op: "insert";
      readonly path: DiagnosticPath;
      readonly value: unknown;
    }
  | {
      readonly op: "move";
      readonly from: DiagnosticPath;
      readonly to: DiagnosticPath;
    };

/** A way to fix a diagnostic: edits applied together. */
export interface DiagnosticFix {
  readonly title: string;
  /**
   * `certain` when the document's meaning cannot change (applied with `fix: true`); `likely`
   * fixes are never applied by the engine.
   */
  readonly applicability: "certain" | "likely";
  readonly edits: readonly DiagnosticEdit[];
}

/** One problem in a document. */
export interface Diagnostic {
  /** `layer.name`, such as `shape.unknown_field` or `model.unknown_clip_source`. */
  readonly code: string;
  readonly severity: DiagnosticSeverity;
  /** 1 for a fact, 2 for a heuristic, 3 for a reviewer's finding. */
  readonly level: number;
  /** Names a value that exists in the document read. */
  readonly path: DiagnosticPath;
  /** Absent for a document without text. */
  readonly span?: DiagnosticSpan | null;
  /** One sentence. */
  readonly message: string;
  /** What to do about it; a guess says so. */
  readonly help: readonly string[];
  readonly fixes: readonly DiagnosticFix[];
  readonly reference?: DiagnosticReference | null;
  /** The object it is about, by id, such as `{type: "clip", clip: "clip-1"}`. */
  readonly subject?: unknown;
  /** How many places have this problem; up to three others are in `also`. */
  readonly count: number;
  readonly also?: readonly DiagnosticPath[];
  /** Fields the code defines: what was found, a limit, the parts of a lint issue. */
  readonly data?: unknown;
  /** The text of the value it is about, when asked for; at most 400 bytes. */
  readonly excerpt?: string | null;
  /** Who found it, when not the engine: a host's or a reviewer's name. */
  readonly origin?: string | null;
}

/** The answer for one document. */
export interface DiagnosticReport {
  /** `project`, `spec`, `template` or `plugin_manifest`. */
  readonly document: string;
  /** The engine's verdict; false whenever the text needed recovery. */
  readonly valid: boolean;
  /** By place in the text, errors first at one place. */
  readonly diagnostics: readonly Diagnostic[];
  /** How many diagnostics were not answered (past the limit). */
  readonly omitted: number;
  /** The plain-text rendering, with `text: true`. */
  readonly text?: string | null;
  /** The document with every certain fix applied, with `fix: true`; the report is of it. */
  readonly fixed?: string | null;
  /** The fixes applied to make `fixed`. */
  readonly applied?: readonly DiagnosticFix[];
}

/** What every diagnosis takes. */
export interface DiagnoseOptions {
  /** Apply every certain fix and answer for the fixed document. Default false. */
  readonly fix?: boolean;
  /** Add the plain-text rendering as `text`, written for a model to read. Default false. */
  readonly text?: boolean;
  /** Add to each diagnostic the text of the value it is about. Default false. */
  readonly excerpt?: boolean;
  /** The most diagnostics answered; the rest are counted in `omitted`. Default 50. */
  readonly limit?: number;
}

/** The document kinds the diagnostics functions read. */
export type DocumentKind = "project" | "spec" | "template" | "plugin_manifest";

/** The wasm binding method {@link diagnosePluginManifest} calls. */
export interface DiagnosePluginManifestBinding {
  diagnosePluginManifest(text: string, options: string): string;
}

/** Bindings used by {@link diagnose} to dispatch across document kinds. */
export interface DiagnoseBindings {
  readonly diagnoseProject?: (text: string, options: string) => string;
  readonly diagnosePluginManifest?: (text: string, options: string) => string;
  readonly composeDiagnose?: (
    document: string,
    text: string,
    options: string,
    fonts: Uint8Array[],
  ) => string;
}

/**
 * Options accepted by {@link diagnose}. Each kind reads its own: a spec `facts`, `templates`,
 * `theme` and `fonts`; a template `templates` and `data`; a project and a plugin manifest none of
 * them. The others are dropped for that kind; any other key goes to the engine, which refuses keys
 * it does not take.
 */
export interface UnifiedDiagnoseOptions extends DiagnoseOptions {
  /** Explicit document kind; inferred with {@link documentKind} when omitted. */
  readonly kind?: DocumentKind;
  readonly facts?: unknown;
  readonly fonts?: Uint8Array[];
  readonly templates?: readonly unknown[];
  readonly theme?: unknown;
  readonly data?: unknown;
}

const TEMPLATE_HEADER = /"template"\s*:\s*\{/;
const PLUGIN_MANIFEST_KEY = /"(?:abi|artifacts)"\s*:/;
const PROJECT_KEY = /"(?:schema_version|timeline)"\s*:/;

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * Which document `input` holds: `"project"` when it has `schema_version` or `timeline`,
 * `"template"` when it has a `template` header object, `"plugin_manifest"` when it has `abi` or
 * `artifacts`, else `"spec"`. Text that is not JSON is judged by the keys it spells.
 */
export function documentKind(
  input: Readonly<Record<string, unknown>> | string,
): DocumentKind {
  let parsed: unknown = null;
  if (typeof input === "string") {
    try {
      parsed = JSON.parse(input);
    } catch {
      // Unparseable text falls back to key inspection below.
    }
  } else {
    parsed = input;
  }
  if (isRecord(parsed)) {
    if ("schema_version" in parsed || "timeline" in parsed) return "project";
    if (isRecord(parsed.template)) return "template";
    if ("abi" in parsed || "artifacts" in parsed) return "plugin_manifest";
    return "spec";
  }
  if (typeof input === "string") {
    if (PROJECT_KEY.test(input)) return "project";
    if (TEMPLATE_HEADER.test(input)) return "template";
    if (PLUGIN_MANIFEST_KEY.test(input)) return "plugin_manifest";
  }
  return "spec";
}

/**
 * Every problem the engine finds in a plugin manifest, which need not be JSON, as a report. An
 * object's spans index its `JSON.stringify` text.
 *
 * @throws The binding's `INVALID_INPUT` error for options it does not take.
 */
export function diagnosePluginManifest(
  binding: DiagnosePluginManifestBinding,
  manifest: Readonly<Record<string, unknown>> | string,
  options: DiagnoseOptions = {},
): DiagnosticReport {
  return JSON.parse(
    binding.diagnosePluginManifest(
      typeof manifest === "string" ? manifest : JSON.stringify(manifest),
      JSON.stringify(options),
    ),
  ) as DiagnosticReport;
}

/**
 * Every problem in a project, compose spec, template or plugin manifest, dispatching by
 * `options.kind` or {@link documentKind}.
 *
 * @throws When `binding` lacks the method for the resolved document kind, or the binding rejects
 * invalid options.
 */
export function diagnose(
  binding: DiagnoseBindings,
  document: Readonly<Record<string, unknown>> | string,
  options: UnifiedDiagnoseOptions = {},
): DiagnosticReport {
  const { kind, fonts = [], facts, templates, theme, data, ...rest } = options;
  const text =
    typeof document === "string" ? document : JSON.stringify(document);
  const resolved = kind ?? documentKind(document);
  const given = (value: unknown, name: string) =>
    value === undefined ? {} : { [name]: value };
  if (resolved === "project") {
    if (binding.diagnoseProject === undefined)
      throw new Error("diagnose requires a binding with diagnoseProject");
    return JSON.parse(
      binding.diagnoseProject(text, JSON.stringify(rest)),
    ) as DiagnosticReport;
  }
  if (resolved === "plugin_manifest") {
    if (binding.diagnosePluginManifest === undefined)
      throw new Error(
        "diagnose requires a binding with diagnosePluginManifest",
      );
    return JSON.parse(
      binding.diagnosePluginManifest(text, JSON.stringify(rest)),
    ) as DiagnosticReport;
  }
  if (binding.composeDiagnose === undefined)
    throw new Error("diagnose requires a binding with composeDiagnose");
  const read =
    resolved === "spec"
      ? {
          ...given(facts, "facts"),
          ...given(templates, "templates"),
          ...given(theme, "theme"),
        }
      : { ...given(templates, "templates"), ...given(data, "data") };
  return JSON.parse(
    binding.composeDiagnose(
      resolved,
      text,
      JSON.stringify({ ...rest, ...read }),
      resolved === "spec" ? fonts : [],
    ),
  ) as DiagnosticReport;
}
