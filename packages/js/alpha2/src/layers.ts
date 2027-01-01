/**
 * Where each clip a frame places lies on the canvas, without rendering. Corners come from the
 * clip's own transform, without compositions, masks, corrections or a shutter.
 */

import type { Project, Ticks, Vec2 } from "./project.js";

/** The `alpha2/wasm` function these wrappers use. */
export interface LayersBinding {
  evaluateLayers(projectJson: string, tick: number): string;
}

/** A point in pixels from the top left of the project canvas. */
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
  /**
   * Whether the clip has a part in the frame: false for a clip at zero opacity or scale outside
   * a transition, and for a matte of no clip that draws. A clip under another still draws.
   */
  readonly draws: boolean;
  /**
   * Whether an opaque generated fill that covers the canvas hides the clip or, for a matte, every
   * clip it is the matte of. An opaque image or video hides too, but is not counted, since only
   * its file tells that it is opaque.
   */
  readonly covered: boolean;
  readonly opacity: number;
  readonly transform: LayerTransform;
  /** Where the clip's canvas-shaped layer lands. */
  readonly corners: Corners;
  /**
   * Where the source's picture, contain-fitted into the layer, lands; `null` unless the clip
   * shows a media source whose fingerprint records its displayed size.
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
  /** Listed in drawing order, the first drawn first. */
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
