/**
 * Where each clip a frame places lies on the canvas, computed in wasm by the engine from the
 * transform the compositor draws with, without rendering. An editor tests a point against the
 * corners from the last layer to the first to find what is under it.
 *
 * Corners are in canvas pixels, `[x, y]` from the top left of the project canvas, listed top
 * left, top right, bottom left, bottom right of the rectangle they place. They do not look inside
 * a composition or apply masks, corrections or a shutter.
 */

import type { Project, Ticks, Vec2 } from "./project.js";

/** The `alpha2/wasm` function these wrappers use. */
export interface LayersBinding {
  evaluateLayers(projectJson: string, tick: number): string;
}

/** A point on the canvas in pixels. */
export type CanvasPoint = readonly [x: number, y: number];

/** Where the top left, top right, bottom left and bottom right of a rectangle land. */
export type Corners = readonly [
  topLeft: CanvasPoint,
  topRight: CanvasPoint,
  bottomLeft: CanvasPoint,
  bottomRight: CanvasPoint,
];

/** A clip's transform at the frame's time, normalized as in the project's `visual`. */
export interface LayerTransform {
  readonly position: Vec2;
  readonly anchor: Vec2;
  readonly scale: Vec2;
  readonly rotationDegrees: number;
}

/** One clip the frame places. */
export interface EvaluatedLayer {
  readonly clip: string;
  readonly track: string;
  readonly source: string;
  /** Whether the frame draws the clip: a matte only while a clip names it, and only above zero opacity. */
  readonly draws: boolean;
  readonly opacity: number;
  readonly transform: LayerTransform;
  /** Where the clip's canvas-shaped layer lands. */
  readonly corners: Corners;
  /**
   * Where the source's picture, contain-fitted into the layer, lands before a composition on the
   * clip changes it; `null` unless the clip shows a media source whose fingerprint records its
   * displayed size.
   */
  readonly picture: Corners | null;
  /** An adjustment clip, which has no picture of its own. */
  readonly adjustment: boolean;
  /** Another clip's matte, drawn only into that matte. */
  readonly matte: boolean;
}

/** The layers of the frame at `time`. */
export interface EvaluatedLayers {
  readonly time: Ticks;
  readonly canvas: { readonly width: number; readonly height: number };
  /** In composition order: the first is drawn first. */
  readonly layers: readonly EvaluatedLayer[];
}

/**
 * The clips the frame at `time` places, in composition order.
 *
 * @throws The binding's error when the project does not load, as for `loadProject`, or an
 * `INVALID_INPUT` error for a time that is not a whole number of ticks.
 */
export function evaluateLayers(
  binding: LayersBinding,
  project: Project,
  time: Ticks,
): EvaluatedLayers {
  return JSON.parse(
    binding.evaluateLayers(JSON.stringify(project), time),
  ) as EvaluatedLayers;
}
