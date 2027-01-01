/**
 * Edit operations that apply data to a project once, run by the engine's wasm.
 *
 * The operations are named for primitives: `remove_ranges` (drop silences, keep highlights),
 * `split_at` (cut on beats) and `bake` (data bindings to keyframes, words to cues). `split_at`
 * changes nothing the project shows or sounds, but for a 5 ms fade and a restart of effects and time
 * offsets where a cut makes a loop's wrap or turn the edge of two parts. `remove_ranges` changes
 * only what reached into the removed time, such as an effect's tail, a time offset or the grouping
 * of words into cues. A matte or a `via` binding follows the part beside it or the edit is refused
 * (`matte_source`, `read_through`). `split_at` leaves out cuts it cannot make exactly
 * (`report.skipped`); `remove_ranges` drops a transition it crosses (`report.transitions`) and
 * refuses the rest. The result is canonical on every runtime.
 *
 * ```ts
 * const { project: tight } = applyEdit(wasm, project, {
 *   op: "remove_ranges",
 *   ranges: { data: "silence" },
 *   target: { track: "v1" },
 *   padding: 12_000,
 * });
 * ```
 */
import type { DataAnchor, Project } from "./generated/project-schema.js";

/** Ticks on an anchor's clock, `start <= end`. */
export interface TickRange {
  readonly start: number;
  readonly end: number;
}

/** The clips an operation works on: every clip of a track, or these clips. */
export type EditTarget =
  { readonly track: string } | { readonly clips: readonly string[] };

/** One edit operation. Times are ticks. */
export type EditRequest =
  | {
      readonly op: "remove_ranges";
      /** An `intervals` data set, or a list on an anchor's clock. */
      readonly ranges:
        | { readonly data: string }
        | { readonly list: readonly TickRange[]; readonly anchor: DataAnchor };
      readonly target: EditTarget;
      /** What closes the gaps; `timeline` by default. */
      readonly ripple?: "none" | "track" | "timeline";
      /** Keeps only the ranges, removing their complement within the target clips' extent. */
      readonly invert?: boolean;
      /**
       * Ticks kept at each edge of every removed range; a negative value widens each range, which
       * never starts before time 0.
       */
      readonly padding?: number;
      /** Removed ranges shorter than this, after padding, are kept. */
      readonly min_duration?: number;
    }
  | {
      readonly op: "split_at";
      /** An `intervals` data set's starts, or a list of ticks on an anchor's clock. */
      readonly times:
        | { readonly data: string }
        | { readonly list: readonly number[]; readonly anchor: DataAnchor };
      readonly target: EditTarget;
    }
  | {
      readonly op: "bake";
      readonly targets: readonly BakeTarget[];
    };

/**
 * A value or caption track to bake: any property `bindableProperties` of `alpha2/project` lists
 * except `visual.correction`, on its owner. Property paths use the lint path syntax
 * (`visual.position`, `effect.params.radius`, `audio.effects[0].mix`).
 */
export type BakeTarget =
  | { readonly clip: string; readonly property: string }
  | {
      readonly composition: string;
      readonly node: string;
      readonly property: string;
    }
  | { readonly track: string; readonly property: string }
  | {
      readonly transition: {
        readonly track: string;
        readonly from: string;
        readonly to: string;
      };
      readonly property: string;
    }
  | { readonly master: true; readonly property: string }
  | { readonly bus: string; readonly property: string };

/** What an operation changed, so a caller can show and select it. */
export interface EditReport {
  /** Timeline ranges removed, in the old timeline's time. */
  readonly removed: readonly TickRange[];
  /** Kept stretches that moved. */
  readonly moved: readonly {
    readonly from: TickRange;
    readonly to: TickRange;
  }[];
  /** Clips the operation created, each with the clip it was cut from (which keeps its id). */
  readonly created: readonly { readonly id: string; readonly from: string }[];
  /**
   * Cuts `split_at` left out because they would change what a clip shows, in clip and time
   * order; absent when it left none out.
   */
  readonly skipped?: readonly {
    readonly clip: string;
    /** The cut, in timeline ticks. */
    readonly time: number;
    readonly reason:
      "in_transition" | "in_fade" | "matte_source" | "read_through";
  }[];
  /**
   * Caption cues the operation removed, per caption track, as ascending indexes into the
   * track's old cue list; absent when it removed none.
   */
  readonly cues?: readonly {
    readonly track: string;
    readonly removed: readonly number[];
  }[];
  /**
   * Transitions the operation dropped because a removed range crosses them, by their clips' old
   * ids; absent when it dropped none.
   */
  readonly transitions?: readonly {
    readonly track: string;
    readonly from: string;
    readonly to: string;
  }[];
}

/** An operation's result. */
export interface AppliedEdit {
  readonly project: Project;
  /** The engine's canonical text of `project`, byte for byte what every surface answers. */
  readonly projectJson: string;
  readonly report: EditReport;
}

/** Why an operation refused, as `Alpha2Error.details.refusal` names it. */
export type EditRefusal =
  | "invalid_project"
  | "invalid_request"
  | "unknown_data"
  | "wrong_kind"
  | "unknown_target"
  | "empty_target"
  | "missing_anchor"
  | "invalid_range"
  | "nothing_to_bake"
  | "correction_not_bakeable"
  | "unbounded_parameter"
  | "no_single_reader"
  | "matte_source"
  | "read_through"
  | "in_transition"
  | "in_fade"
  | "too_many_clips"
  | "too_many_cues"
  | "result_too_large"
  | "invalid_result";

/** The generated wasm function this wrapper calls. */
export interface ApplyEditBinding {
  applyEdit(project: string, request: string): [string, string];
}

/**
 * Applies `request` to `project`; neither is changed.
 *
 * @throws An `Alpha2Error` with code `INVALID_INPUT` for an invalid project or request and for
 * every refusal, a result past a limit of the document included (`ALPHA2_ERROR` for an edited
 * project that breaks any other rule, a defect); `details.refusal` names why.
 */
export function applyEdit(
  binding: ApplyEditBinding,
  project: Project,
  request: EditRequest,
): AppliedEdit {
  const [projectJson, report] = binding.applyEdit(
    JSON.stringify(project),
    JSON.stringify(request),
  );
  return {
    project: JSON.parse(projectJson) as Project,
    projectJson,
    report: JSON.parse(report) as EditReport,
  };
}
