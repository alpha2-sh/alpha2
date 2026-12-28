import type { Project } from "../generated/project-schema.js";
import type { DiagnoseOptions, DiagnosticReport } from "../diagnostics.js";

/** What a {@link LintIssue} is about. */
export type LintOwner =
  | { readonly type: "clip"; readonly clip: string }
  | {
      readonly type: "transition";
      readonly track: string;
      readonly from_clip: string;
      readonly to_clip: string;
    }
  | { readonly type: "cue"; readonly track: string; readonly index: number }
  /** Keyed in composition time. */
  | {
      readonly type: "composition_node";
      readonly composition: string;
      readonly node: string;
    }
  /** Keyed in the generated picture's time. */
  | { readonly type: "source"; readonly source: string }
  /** Animators are keyed in each cue's own time. */
  | { readonly type: "caption_track"; readonly track: string }
  /** Times are from the cue's start. */
  | {
      readonly type: "cue_run";
      readonly track: string;
      readonly cue: number;
      readonly run: number;
    };

/** The shapes generator a shape {@link LintIssue} is about. */
export type ShapeLintOwner =
  | { readonly type: "source"; readonly source: string }
  | {
      readonly type: "node";
      readonly composition: string;
      readonly node: string;
    };

/** Something in a valid project that is probably a mistake. Checks are conservative. */
export type LintIssue =
  /** A keyframe no time its owner is shown at depends on. */
  | {
      readonly kind: "unreached_keyframe";
      readonly owner: LintOwner;
      /** Such as `visual.opacity`, `effect.params.radius` or `items[0].transform.opacity`. */
      readonly property: string;
      readonly time: number;
    }
  /** A clip covered for its whole time by an opaque full-frame clip above. */
  | { readonly kind: "hidden_clip"; readonly clip: string; readonly by: string }
  /** A transition no frame shows: shorter than a frame, or one frame long and off the grid. */
  | {
      readonly kind: "short_transition";
      readonly track: string;
      readonly from_clip: string;
      readonly to_clip: string;
    }
  /** A boundary between frames, audio clips' left out: its change shows at the next frame. */
  | {
      readonly kind: "off_frame_boundary";
      readonly owner: LintOwner;
      readonly edge: "start" | "end";
      readonly time: number;
    }
  /** A source no clip or reachable `media` node reads. */
  | { readonly kind: "unused_source"; readonly source: string }
  /** A high-dynamic-range source in a project whose color pipeline refuses HDR. */
  | { readonly kind: "hdr_source"; readonly source: string }
  /** A path's subpath without vertices, which draws nothing. */
  | {
      readonly kind: "empty_subpath";
      readonly owner: ShapeLintOwner;
      /** Such as `items[0].path.subpaths[1]`. */
      readonly at: string;
    }
  /** A fill or stroke with no geometry before it in its group, which paints nothing. */
  | {
      readonly kind: "paint_without_geometry";
      readonly owner: ShapeLintOwner;
      /** Such as `items[1].items[0]`. */
      readonly at: string;
    }
  /** A caption style no cue names and no cue's speaker matches. */
  | {
      readonly kind: "unused_caption_style";
      readonly track: string;
      readonly style: string;
    }
  /**
   * A clip whose composition reads one host-supplied video at more than four other times through
   * `time_offset` nodes. Each such read keeps a decoder of its own.
   */
  | {
      readonly kind: "many_shifted_reads";
      readonly clip: string;
      readonly source: string;
      /** The reads at other times. */
      readonly count: number;
    }
  /** A text animator that sets no property, which changes nothing. */
  | {
      readonly kind: "empty_text_animator";
      readonly owner: LintOwner;
      /** Such as `style.animators[0]`, or `root.children[1].text_animators[0]` in a layout. */
      readonly at: string;
    }
  /** A clip or `transform` node marked `motion_blur` whose transform never changes. */
  | {
      readonly kind: "motion_blur_without_motion";
      readonly owner: LintOwner;
    }
  /** A clip of a video track on the timeline for less than one project frame. */
  | { readonly kind: "sub_frame_clip"; readonly clip: string }
  /** A highlight over a text with no timed run (a caption track: none in any cue), which draws nothing. */
  | {
      readonly kind: "highlight_without_timed_runs";
      readonly owner: LintOwner;
      /** Such as `style.highlight` or `styles.loud.highlight`. */
      readonly at: string;
    };

export interface LintBinding {
  lintProject(projectJson: string): string;
}

/**
 * A valid project's non-fatal diagnostics from the engine's `Project::lint`, in a fixed order:
 * unused sources, shapes generators, HDR sources, each track's clips, transitions and cues,
 * transform nodes marked for motion blur, composition nodes, then generated sources' trees.
 * Diagnostics never block a load or export.
 *
 * @throws The binding's error when the project does not load, as for `loadProject`.
 */
export function lintProject(
  binding: LintBinding,
  project: Project,
): LintIssue[] {
  return JSON.parse(
    binding.lintProject(JSON.stringify(project)),
  ) as LintIssue[];
}

export interface DiagnoseBinding {
  diagnoseProject(text: string, options: string): string;
}

/**
 * Every problem the engine finds in a project document, which need not be JSON, as a report;
 * lint findings are warnings. `report.valid` is the verdict `loadProject` gives, and an
 * object's spans index its `JSON.stringify` text.
 *
 * @throws The binding's `INVALID_INPUT` error for options it does not take.
 */
export function diagnoseProject(
  binding: DiagnoseBinding,
  project: Project | string,
  options: DiagnoseOptions = {},
): DiagnosticReport {
  return JSON.parse(
    binding.diagnoseProject(
      typeof project === "string" ? project : JSON.stringify(project),
      JSON.stringify(options),
    ),
  ) as DiagnosticReport;
}
