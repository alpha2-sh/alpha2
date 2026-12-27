import type { ClipEffect, CompositionNode, MediaSource } from "alpha2/project";

/** The effect a generated source or a generator node paints with, if any. */
export function generatorEffect(
  generator: MediaSource["generator"],
): ClipEffect | undefined {
  return generator?.type === "effect" ? generator.effect : undefined;
}

/** The effect a node's operation runs, if any. */
export function nodeEffect(op: CompositionNode["op"]): ClipEffect | undefined {
  switch (op.type) {
    case "effect":
    case "transition":
      return op.effect;
    case "generator":
      return generatorEffect(op.generator);
    default:
      return undefined;
  }
}
