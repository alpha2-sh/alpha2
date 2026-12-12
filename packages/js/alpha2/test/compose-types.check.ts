import type {
  ComposeBinding,
  ComposeDocument,
  ComposeSpec,
  ComposeTemplate,
  CompiledCompose,
  MaskShape,
  Node,
} from "../src/compose.js";
import {
  bindTemplate,
  builtinTemplates,
  compileCompose,
  composeRequirements,
} from "../src/compose.js";

const spec: ComposeSpec = {
  compose_version: 1,
  canvas: "square",
  duration: 2,
  body: {
    type: "box",
    flex_direction: "column",
    padding: "40px",
    background: { $theme: "surface" },
    children: [
      { type: "shape", shapes: [{ shape: "rect", corner_radius: 0.1 }] },
      { type: "text", text: "Hello", style: "title" },
    ],
  },
};

const template: ComposeTemplate = {
  template: { id: "acme/card", version: 1, kind: "video", title: "Card" },
  params: [
    { name: "title", type: "text", max_chars: 12 },
    { name: "photo", type: "media", accept: ["image"] },
  ],
  canvas: "square",
  body: spec.body,
};

const mask: MaskShape = {
  shape: "rect",
  feather: 0.05,
  corner_radius: 0.1,
};

const untyped: Record<string, unknown> = { body: { type: "nope" } };

export function checkComposeSignatures(
  binding: ComposeBinding,
  doc: ComposeDocument,
): readonly [
  CompiledCompose,
  ComposeSpec,
  ComposeSpec | Node,
  ComposeTemplate[],
] {
  composeRequirements(binding, spec);
  composeRequirements(binding, untyped);
  const compiled = compileCompose(binding, spec);
  const expanded = bindTemplate(binding, spec);
  const bound = bindTemplate(binding, template, { title: "Hi" });
  bindTemplate(binding, doc);
  const builtins = builtinTemplates(binding);
  void mask;
  return [compiled, expanded, bound, builtins];
}
