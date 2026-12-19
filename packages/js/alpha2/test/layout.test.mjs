import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import test from "node:test";

import {
  box,
  image,
  layout,
  measureLayout,
  shape,
  text,
} from "../dist/layout.js";
import { parseLength, parseSize } from "../dist/layout-values.js";
import { validateProject } from "../dist/project.js";

const constant = (value) => ({ mode: "constant", value });
const red = { red: 1, green: 0, blue: 0, alpha: 1 };

function projectOf(generator) {
  return {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 1920,
      height: 1080,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "g", kind: "generated", generator }],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "T",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "g",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
            },
          ],
        },
      ],
    },
  };
}

test("props become the document, CSS value strings as written", () => {
  const ellipse = [
    {
      type: "ellipse",
      center: constant({ x: 0.5, y: 0.5 }),
      size: constant({ x: 1, y: 1 }),
    },
    { type: "fill", paint: constant({ type: "solid", color: red }) },
  ];
  const root = box(
    {
      flex_direction: "column",
      gap: "10px",
      padding: [0.1, "20px", 0.3, 0.4],
      margin: undefined,
      width: "50%",
      max_height: 0.5,
      background: "#ff0000",
      border: { width: "2px", paint: red },
      inset: { left: "10%" },
      translate: [0, "30px"],
      scale: 1.5,
      font_family: "Inter",
      fill: "#f5f5f0",
      opacity: {
        mode: "keyframes",
        keyframes: [
          { time: 0, value: 0, interpolation: { type: "linear" } },
          { time: 6000, value: 1, interpolation: { type: "hold" } },
        ],
      },
    },
    text("Title", { font_size: "54px", fill: red, padding: "8px 16px" }),
    shape(ellipse, { width: 0.1, aspect_ratio: 1 }),
    box(),
  );
  const pulsing = {
    mode: "split",
    channels: [constant(1), { mode: "constant", value: 1.25 }],
  };
  assert.equal(box({ scale: pulsing }).scale, pulsing, "a split scale passes");
  assert.deepEqual(root, {
    flex_direction: "column",
    gap: constant("10px"),
    padding: constant({ top: 0.1, right: "20px", bottom: 0.3, left: 0.4 }),
    width: constant("50%"),
    max_height: constant(0.5),
    background: constant("#ff0000"),
    border: { width: constant("2px"), paint: constant(red) },
    inset: { left: constant("10%") },
    translate: constant({ x: 0, y: "30px" }),
    scale: constant({ x: 1.5, y: 1.5 }),
    font_family: "Inter",
    fill: "#f5f5f0",
    opacity: root.opacity,
    children: [
      {
        font_size: constant("54px"),
        fill: red,
        padding: constant("8px 16px"),
        text: constant("Title"),
      },
      { width: constant(0.1), aspect_ratio: 1, shape: { items: ellipse } },
      {},
    ],
  });
  assert.equal(root.opacity.mode, "keyframes");
  assert.deepEqual(validateProject(projectOf(layout(box({}, root)))), []);
});

function projectShowing(generator, inputs) {
  const project = projectOf({ type: "fill", paint: red });
  project.sources.push({ id: "i", kind: "image", locator: "photo.png" });
  project.compositions = [
    {
      id: "k",
      nodes: [
        { id: "m", op: { type: "media", source_id: "i" } },
        {
          id: "n",
          op: {
            type: "generator",
            generator,
            inputs: Object.fromEntries(inputs.map((name) => [name, "m"])),
          },
        },
      ],
      output: "n",
    },
  ];
  project.timeline.tracks[0].clips[0].composition = { id: "k" };
  return project;
}

test("the builder writes the shared cases' documents, as the Python builder does", async () => {
  // Shared with packages/python/alpha2/tests/test_layout.py.
  const { cases } = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/layout-builder-cases.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  const build = (call) => {
    switch (call.builder) {
      case "box":
        return box(call.props, ...(call.children ?? []).map(build));
      case "text":
        return text(call.content, call.props);
      case "shape":
        return shape(call.items, call.props);
      case "image":
        return image(call.input, call.props);
      default:
        throw new Error(`unknown builder ${call.builder}`);
    }
  };
  for (const { name, root, document, inputs } of cases) {
    const generator = layout(build(root));
    assert.deepEqual(generator, document, name);
    const project = inputs
      ? projectShowing(generator, inputs)
      : projectOf(generator);
    assert.deepEqual(validateProject(project), [], name);
  }
});

test("a CSS value string the engine cannot read throws its message", () => {
  assert.throws(
    () => box({ width: "5 px" }),
    /^TypeError: invalid length "5 px" \(write 5px\)/,
  );
  assert.throws(
    () => box({ padding: "1px 2px 3px 4px 5px" }),
    /expected 1 to 4 lengths, got 5/,
  );
  assert.throws(() => box({ gap: "5%" }), /percent is not allowed here/);
  assert.throws(
    () => box({ display: "grid", grid_template_columns: "1 fr" }),
    /unknown track "1 fr" \(write 1fr\)/,
  );
  assert.throws(
    () => box({ grid_column: "header" }),
    /named grid lines are not supported/,
  );
  assert.throws(() => box({ background: "#ggg" }), /invalid color "#ggg"/);
});

test("a built grid with inherited style is a valid project document", () => {
  const generator = layout(
    box(
      {
        display: "grid",
        grid_template_columns: "1fr 1fr",
        gap: "24px",
        padding: "48px 64px",
        font_family: "Inter",
        fill: "#f5f5f0",
      },
      text("Revenue", { font_size: "32px" }),
      text("Margin", { font_size: "32px", fill: "#ffb020" }),
      box({
        background: "#1e2230",
        border_radius: "12px",
        height: "50%",
        grid_column: "1 / -1",
      }),
    ),
  );
  const project = projectOf(generator);
  assert.deepEqual(validateProject(project), []);
  const flex = structuredClone(project);
  delete flex.sources[0].generator.root.display;
  assert.deepEqual(validateProject(flex), [
    "source g has an invalid layout: root sets grid_template_columns, a grid container field, without display grid",
  ]);
  const areas = structuredClone(project);
  areas.sources[0].generator.root.grid_template_areas = "a b";
  assert.deepEqual(validateProject(areas), [
    'project.sources[0].generator.root has unknown field "grid_template_areas"',
  ]);
  const huge = structuredClone(project);
  huge.sources[0].generator.root.font_size = constant("1200px");
  assert.deepEqual(validateProject(huge), [
    "source g has an invalid layout: root.font_size has a value out of range",
  ]);
  huge.settings.height = 1440;
  assert.deepEqual(validateProject(huge), []);
});

test("a keyframed fill is written as keyframes and a text takes every layout selector", () => {
  const keyed = {
    mode: "keyframes",
    keyframes: [
      { time: 0, value: "#ff0000", interpolation: { type: "linear" } },
      { time: 60000, value: "#0000ff", interpolation: { type: "linear" } },
    ],
  };
  const node = text("Wave", {
    fill: keyed,
    text_animators: [
      {
        selector: { type: "wave", wavelength: 3 },
        properties: { offset: constant({ x: 0, y: 0.2 }) },
      },
      {
        selector: { type: "wiggly", wiggles_per_second: 2 },
        properties: { rotation_degrees: constant(8) },
      },
    ],
  });
  assert.deepEqual(node.fill, keyed);
  assert.equal(text("Bare", { fill: "#ff0000" }).fill, "#ff0000");
  const project = projectOf(layout(box({}, node)));
  assert.deepEqual(validateProject(project), []);
  project.sources[0].generator.root.children[0].text_animators[0].selector = {
    type: "class",
    class: "key",
  };
  assert.deepEqual(validateProject(project), [
    "source g has an invalid layout: root.children[0].text_animators has a value out of range",
  ]);
});

test("measureLayout sends a layout generator and its canvas and reads the engine's bounds", () => {
  const calls = [];
  const answer = {
    nodes: [
      {
        at: "root",
        border: { left: 0, top: 0, right: 1, bottom: 1 },
        content: { left: 0, top: 0, right: 1, bottom: 1 },
        overflow: false,
        lineCount: null,
        baselines: null,
        fontSize: null,
        truncated: false,
      },
    ],
  };
  const binding = {
    measureLayout(json, ...rest) {
      calls.push([JSON.parse(json), ...rest]);
      return JSON.stringify(answer);
    },
  };
  const root = box({ padding: 0.1 });
  const picture = { width: 1280, height: 720 };
  assert.deepEqual(measureLayout(binding, root, picture), answer);
  assert.deepEqual(measureLayout(binding, layout(root), picture, 600), answer);
  assert.deepEqual(
    measureLayout(binding, root, { width: 960, height: 540 }, 0, {
      width: 3840,
      height: 2160,
    }),
    answer,
  );
  assert.deepEqual(calls, [
    [{ type: "layout", root }, 1280, 720, 0, 1280, 720],
    [{ type: "layout", root }, 1280, 720, 600, 1280, 720],
    [{ type: "layout", root }, 960, 540, 0, 3840, 2160],
  ]);
});

test("layout values trim ASCII spaces only, in linear time", () => {
  assert.deepEqual(parseSize("  12px  "), {
    ok: true,
    value: { unit: "px", value: 12 },
  });
  assert.deepEqual(parseLength(" 50% "), {
    ok: true,
    value: { unit: "percent", value: 50 },
  });
  assert.equal(
    parseSize("\t12px").error,
    'invalid length "\t12px": write a number or "<n>px"',
  );
  assert.equal(
    parseSize("   ").error,
    'invalid length "": write a number or "<n>px"',
  );
  const started = performance.now();
  const inner = parseSize(`1${" ".repeat(1_000_000)}px`);
  assert.ok(performance.now() - started < 1000);
  assert.equal(inner.ok, false);
  assert.match(inner.error, /^invalid length "1 +px" \(write 1px\)/);
});

test("a layout length with a long inner run of spaces gets the problem one space gets", () => {
  const withGap = (value) => {
    const generator = layout(box({}));
    generator.root.gap = constant(value);
    return projectOf(generator);
  };
  const spaces = " ".repeat(64_000);
  const started = performance.now();
  const problems = validateProject(withGap(`1${spaces}px`)).map((problem) =>
    problem.replace(spaces, " "),
  );
  assert.ok(performance.now() - started < 1000);
  assert.deepEqual(problems, validateProject(withGap("1 px")));
  assert.equal(problems.length, 1);
});

test("text fit, clamp and height bounds the engine refuses are reported", () => {
  const textOf = (style) => projectOf({ type: "text", text: "Fit", style });
  const captioned = (style) => {
    const project = textOf({});
    project.timeline.tracks.push({
      id: "subs",
      name: "Subs",
      kind: "caption",
      captions: {
        style,
        cues: [{ timeline_range: { start: 0, end: 60000 }, text: "cut" }],
      },
    });
    return project;
  };
  const boxed = (fields) => {
    const generator = layout(box({}));
    Object.assign(generator.root, fields);
    return projectOf(generator);
  };
  const cases = {
    "no lines": textOf({ line_clamp: { max_lines: 0 } }),
    "taller than the canvas": textOf({ max_height: 2 }),
    "fit above the largest font size": textOf({ font_size_fit: { min: 3 } }),
    "empty caption ellipsis": captioned({
      line_clamp: { block_ellipsis: { string: "" } },
    }),
    "box fit bounds out of order": boxed({
      font_size_fit: { min: 0.1, max: 0.05 },
    }),
    "box clamp of no lines": boxed({ line_clamp: { max_lines: 0 } }),
  };
  const passed = Object.entries(cases).filter(
    ([, project]) => validateProject(project).length === 0,
  );
  assert.deepEqual(
    passed.map(([name]) => name),
    [],
    "documents the engine refuses pass validation",
  );
});
