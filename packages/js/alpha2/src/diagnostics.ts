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

/** One change to a document. Every edit but `text` is on paths, so it holds for any reader. */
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
