/**
 * The alpha2 project document (schema version 1).
 *
 * Field names are the wire names, so a {@link Project} serializes directly with `JSON.stringify`.
 * Types and limits are generated from `schema/project.v1.schema.json`; {@link validateProject}
 * mirrors the model's invariants beyond the schema.
 *
 * Timeline values are integer ticks at {@link TICKS_PER_SECOND}. Ranges are half-open.
 */

export * from "./generated/project-schema.js";
export { EASING_PRESETS } from "./generated/easing-presets.js";
export type {
  AudioNodeLiveness,
  AudioRoutingEdge,
  AudioRoutingEdgeKind,
  AudioRoutingNode,
  AudioRoutingSink,
} from "./audio-routing.js";
export {
  bindableProperties,
  dataReferences,
  describeDataReference,
  type BindableProperty,
  type DataOwner,
  type DataReference,
} from "./project-data.js";
/** The deepest nesting of arrays and objects the engine reads in a project (serde_json's limit). */
export { MAX_JSON_DEPTH } from "./json-text.js";
export {
  HOLD,
  constant,
  cubicBezier,
  easingPoints,
  frozenCopy,
  keyed,
  parseFrozenJson,
  samplesToTicks,
  secondsToTicks,
  split,
  steps,
  ticksToSamples,
  ticksToSeconds,
  validFrameRate,
  valueBezier,
  type CubicBezier,
  type Ticks,
} from "./project/primitives.js";
export {
  canonicalPaint,
  canonicalProject,
  canonicalRgba,
  shareUnchangedParts,
  textOf,
  type Canonical,
  type CanonicalInsets,
  type CanonicalOffset,
  type CanonicalPaint,
  type CanonicalProject,
  type RgbaObject,
} from "./project/canonical.js";
export type { BuiltinEffectRules } from "./project/effects.js";
export { audioRouting, type AudioRouting } from "./project/audio.js";
export { projectEnd } from "./project/extent.js";
export { providerKind, providerReadsFile } from "./project/generators.js";
export {
  validateProject,
  validateProjectJson,
  validSourceMadeBy,
} from "./project/validate.js";
export {
  diagnoseProject,
  lintProject,
  type DiagnoseBinding,
  type LintBinding,
  type LintIssue,
  type LintOwner,
  type ShapeLintOwner,
} from "./project/diagnostics.js";
