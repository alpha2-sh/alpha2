/**
 * Asks the engine about a project again and again without a renderer: each question reads the
 * project already held, and an edit hands over only the parts it changed.
 *
 * ```ts
 * const handle = new ProjectHandle(wasm);
 * handle.sync(document.project);
 * const { layers } = handle.layersAt(playhead);
 * const [position] = handle.bakedValues([{ clip: "c", property: "visual.position" }]);
 * handle.dispose();
 * ```
 */

import type { BakeTarget } from "./apply-edit.js";
import { coded } from "./coded-error.js";
import type { EvaluatedLayers } from "./layers.js";
import {
  ProjectCutter,
  projectJson,
  type ProjectUpdate,
} from "./project-parts.js";
import type {
  Animated,
  AnimatedPath,
  AnimatedPoint,
  CaptionCue,
  EffectValue,
  LintIssue,
  Project,
  Ticks,
  Vec2,
} from "./project.js";
import { sealed } from "./project/primitives.js";
import { wasmTrapCode } from "./worker-error.js";

/** The generated wasm class {@link ProjectHandle} wraps. */
export interface WasmProjectHandle {
  loadProject(json: string): void;
  syncProject(update: ProjectUpdate): void;
  layersAt(tick: number): string;
  lint(): string;
  bakedValues(targets: string): string;
  free(): void;
}

/** The part of the `alpha2/wasm` module {@link ProjectHandle} uses. */
export interface ProjectHandleBinding {
  readonly WebProjectHandle: new () => WasmProjectHandle;
}

/**
 * What a baked property holds, in the document's form: a split value whole, a `shape.path` as its
 * path, and a track's `captions` as its cues.
 */
export type BakedValue =
  | Animated<number>
  | Animated<Vec2>
  | Animated<EffectValue>
  | AnimatedPoint
  | AnimatedPath
  | readonly CaptionCue[];

/**
 * A project held in the engine to ask about; {@link sync} hands it over. Errors are
 * `Alpha2Error`s, with code `INVALID_STATE` for a question before the first {@link sync} and for
 * any call after {@link dispose}.
 */
export class ProjectHandle {
  readonly #cutter = new ProjectCutter();
  #held: WasmProjectHandle | undefined;
  #synced: Project | undefined;

  constructor(binding: ProjectHandleBinding) {
    this.#held = new binding.WebProjectHandle();
  }

  /**
   * Makes `project` the one later questions are about. Free for the deep-frozen object it already
   * holds; one that is not deep-frozen is read again each time.
   *
   * @throws As `loadProject` when the project does not load; the one held before stays.
   */
  sync(project: Project): void {
    const handle = this.#handle();
    if (project === this.#synced) return;
    const cut = this.#cutter.cut(project);
    try {
      handle.syncProject(cut.update);
      this.#cutter.accepted(cut);
    } catch (error) {
      if (wasmTrapCode(error) !== undefined) throw error;
      handle.loadProject(projectJson(project));
      this.#cutter.forget();
    }
    this.#synced = sealed(project) ? project : undefined;
  }

  /**
   * `evaluateLayers` of `alpha2/layers`: the clips the frame at `time` places.
   *
   * @throws As `evaluateLayers`.
   */
  layersAt(time: Ticks): EvaluatedLayers {
    return JSON.parse(this.#handle().layersAt(time)) as EvaluatedLayers;
  }

  /** `lintProject` of `alpha2/project`: what is probably a mistake. */
  lint(): LintIssue[] {
    return JSON.parse(this.#handle().lint()) as LintIssue[];
  }

  /**
   * What `applyEdit`'s `bake` of `targets` writes, in their order; the project held stays as it
   * is.
   *
   * @throws As `applyEdit` refuses that `bake`; one refused target refuses them all.
   */
  bakedValues(targets: readonly BakeTarget[]): BakedValue[] {
    return JSON.parse(
      this.#handle().bakedValues(JSON.stringify(targets)),
    ) as BakedValue[];
  }

  /** Frees the engine's memory; the handle answers nothing afterwards. */
  dispose(): void {
    this.#held?.free();
    this.#held = undefined;
    this.#synced = undefined;
  }

  #handle(): WasmProjectHandle {
    if (this.#held) return this.#held;
    throw coded("INVALID_STATE", "the project handle was disposed");
  }
}
