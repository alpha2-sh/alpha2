import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";

import { ProjectCutter, projectJson } from "../dist/project-parts.js";

const cases = resolve(import.meta.dirname, "../../../../tests/cases");

function freeze(value) {
  if (typeof value === "object" && value !== null) {
    Object.values(value).forEach(freeze);
    Object.freeze(value);
  }
  return value;
}

function assembled(json, leftOut, held) {
  const whole = JSON.parse(json);
  for (const { place, index, key } of JSON.parse(leftOut)) {
    const list = place
      .slice(1)
      .split("/")
      .reduce((value, name) => value[name], whole);
    assert.ok(index <= list.length, `${place}/${index} leaves no hole`);
    const part = held.get(key);
    list.splice(index, 0, assembled(part.json, part.leftOut ?? "[]", held));
  }
  return whole;
}

class Receiver {
  parts = new Map();
  cutter;
  constructor(smallestPart) {
    this.cutter = new ProjectCutter(smallestPart);
  }
  load(project) {
    const cut = this.cutter.cut(project);
    for (const part of cut.update.parts) this.parts.set(part.key, part);
    for (const key of this.parts.keys())
      if (!cut.keys.has(key)) this.parts.delete(key);
    assert.deepEqual(new Set(this.parts.keys()), cut.keys);
    const whole = assembled(cut.update.project, cut.update.leftOut, this.parts);
    this.cutter.accepted(cut);
    return { ...cut, text: JSON.stringify(whole) };
  }
}

const clip = (id, start, padding = 0) => ({
  id,
  source_id: "video",
  timeline_range: { start, end: start + 10 },
  source_range: { start: 0, end: 10 },
  ...(padding ? { note: "x".repeat(padding) } : {}),
});

const project = () => ({
  schema_version: 1,
  id: "p",
  name: 'A "quoted" name \u2028 \ud83d',
  settings: { width: 64, height: 36, background: undefined },
  sources: [{ id: "video", locator: "v.mp4" }],
  effect_resources: undefined,
  timeline: {
    tracks: [
      { id: "a", clips: [clip("one", 0, 5_000), clip("two", 10)] },
      { id: "b", clips: [] },
      { id: "c", clips: [clip("three", 0), clip("four", 10, 5_000)] },
    ],
  },
  data: [{ id: "words", values: Array.from({ length: 3_000 }, () => 0.25) }],
});

test("the parts put back give the text the project serializes to", () => {
  const odd = {
    7: [undefined, null, () => 0, Number.NaN, -0],
    ...project(),
    data: [undefined, { id: "words", skipped: undefined }, null, 3, "text"],
    compositions: "not a list",
  };
  const fixtures = readdirSync(cases)
    .filter((name) => name.endsWith("-project.json"))
    .map((name) => JSON.parse(readFileSync(join(cases, name), "utf8")));
  assert.ok(fixtures.length > 10);
  for (const original of [odd, project(), ...fixtures])
    for (const make of [structure, (value) => freeze(structure(value))]) {
      const value = make(original);
      const text = JSON.stringify(value);
      assert.equal(projectJson(value), text);
      for (const smallestPart of [undefined, 0, 100, Infinity]) {
        const receiver = new Receiver(smallestPart);
        assert.equal(receiver.load(value).text, text);
        assert.equal(receiver.load(value).text, text);
      }
    }
});

function structure(value) {
  if (Array.isArray(value)) return value.map(structure);
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(
    Object.entries(value).map(([name, member]) => [name, structure(member)]),
  );
}

test("an edit of a light clip writes and sends that clip alone", () => {
  const costOfAnEdit = (values) => {
    const before = freeze({
      ...project(),
      data: [
        { id: "words", values: Array.from({ length: values }, () => 0.25) },
      ],
    });
    const receiver = new Receiver();
    const first = receiver.load(before);
    assert.equal(first.update.parts.length, 3);
    const [track, ...others] = before.timeline.tracks;
    const moved = clip("two", 12);
    const after = freeze({
      ...before,
      timeline: {
        tracks: [{ ...track, clips: [track.clips[0], moved] }, ...others],
      },
    });
    const cut = receiver.load(after);
    assert.equal(cut.text, JSON.stringify(after));
    assert.deepEqual(cut.update.parts, []);
    assert.equal(cut.keys.size, 3);
    const { project: skeleton, leftOut } = cut.update;
    assert.equal(cut.sent, skeleton.length + leftOut.length);
    const itself = JSON.stringify(moved).length;
    assert.ok(cut.serialized < itself + 200, `${cut.serialized} characters`);
    return [cut.serialized, cut.sent];
  };
  assert.deepEqual(costOfAnEdit(3_000), costOfAnEdit(24_000));
});

test("an element that is not frozen all through is written anew every time", () => {
  const value = project();
  Object.freeze(value.data[0]);
  const receiver = new Receiver();
  assert.deepEqual([...receiver.load(value).keys], []);
  value.data[0].values[0] = 0.75;
  assert.equal(receiver.load(value).text, JSON.stringify(value));
});

test("a receiver is sent what it lacks", () => {
  const value = freeze(project());
  const receiver = new Receiver();
  const refused = receiver.cutter.cut(value);
  assert.equal(refused.update.parts.length, 3);
  assert.equal(receiver.cutter.cut(value).update.parts.length, 3);
  receiver.load(value);
  assert.equal(receiver.cutter.cut(value).update.parts.length, 0);

  const without = freeze({ ...value, data: [] });
  receiver.load(without);
  assert.equal(receiver.cutter.cut(value).update.parts.length, 1);

  receiver.cutter.forget();
  assert.equal(receiver.cutter.cut(value).update.parts.length, 3);
  assert.equal(new ProjectCutter().cut(value).update.parts.length, 3);
});

const constant = (value) => ({ mode: "constant", value });
const path = (x, vertices = 200) => ({
  type: "path",
  path: constant({
    subpaths: [
      {
        vertices: Array.from({ length: vertices }, (_, index) => ({
          point: { x: index ? 0.25 : x, y: 0.5 },
        })),
      },
    ],
  }),
});
const fifteen = (change) =>
  Array.from({ length: 15 }, (_, index) => change(index));
const equalPaths = fifteen(() => path(0.5));
const withMoved = (items) => items.with(7, path(0.75));
const group = (items) => ({ type: "group", items, transform: {} });
const grouped = (paths, others) => [
  others[0],
  { type: "trim" },
  group([others[1], group(paths), others[2]]),
];
const shapes = (items) => ({ type: "shapes", items });
const source = (items) => ({
  id: "drawing",
  kind: "generated",
  generator: { background: undefined, ...shapes(items), after: [1] },
  locator: "",
});
const node = (id, op) => ({ id, op });
const drawn = (items) =>
  node("drawing", { type: "generator", generator: shapes(items) });
const effect = (index, value) =>
  node(`effect-${String(index).padStart(2, "0")}`, {
    type: "effect",
    effect: { id: "look", params: { table: value.toFixed(2).repeat(2_000) } },
  });
const composition = (nodes) => ({ id: "look", nodes, output: "drawing" });
const outside = freeze([path(0.1), path(0.2), path(0.3)]);
const effects = freeze(fifteen((index) => effect(index, 0.5)));

const INNER_EDITS = {
  "a path of a source": [
    { sources: [source(equalPaths)] },
    (project) => ({
      sources: [source(withMoved(project.sources[0].generator.items))],
    }),
  ],
  "a path in nested groups": [
    { sources: [source(grouped(equalPaths, outside))] },
    (project) => ({
      sources: [
        source(
          grouped(
            withMoved(project.sources[0].generator.items[2].items[1].items),
            outside,
          ),
        ),
      ],
    }),
  ],
  "a path of a composition's generator": [
    { compositions: [composition([drawn(equalPaths)])] },
    (project) => ({
      compositions: [
        composition([
          drawn(withMoved(project.compositions[0].nodes[0].op.generator.items)),
        ]),
      ],
    }),
  ],
  "a node with a large effect parameter": [
    { compositions: [composition(effects)] },
    () => ({ compositions: [composition(effects.with(7, effect(7, 0.75)))] }),
  ],
};

for (const [what, [first, change]] of Object.entries(INNER_EDITS))
  test(`an edit of ${what} writes and sends that alone`, () => {
    const before = freeze({ ...project(), ...first });
    const receiver = new Receiver();
    const whole = receiver.load(before);
    assert.equal(whole.text, JSON.stringify(before));
    const after = freeze({ ...before, ...change(before) });
    const cut = receiver.load(after);
    assert.equal(cut.text, JSON.stringify(after));
    assert.equal(projectJson(after), cut.text);
    const enough = 1.1 * (whole.text.length / 15) + 1_000;
    assert.ok(
      cut.serialized < enough,
      `${cut.serialized} of ${enough} written`,
    );
    assert.ok(cut.sent < enough, `${cut.sent} of ${enough} sent`);
    assert.deepEqual(receiver.load(after).update.parts, []);
    assert.equal(receiver.load(before).text, whole.text);
  });

test("an item stays known when its place, its group or its neighbours change", () => {
  const item = freeze(path(0.5));
  const other = freeze(path(0.25));
  const load = (receiver, project) => {
    const cut = receiver.load(freeze(project));
    assert.equal(cut.text, JSON.stringify(project));
    return cut.update.parts.length;
  };
  const base = freeze({ ...project(), data: [] });
  const withItems = (items, compositions = []) => ({
    ...base,
    sources: [source(items)],
    compositions,
  });
  const receiver = new Receiver(100);
  load(receiver, withItems([group([item, item]), other]));
  const receivedOnce = [...receiver.parts.values()].filter(
    ({ json }) => json === JSON.stringify(item),
  );
  assert.equal(receivedOnce.length, 1);
  assert.equal(load(receiver, withItems([item, other])), 1, "the source");
  assert.equal(load(receiver, withItems([other, group([item])])), 2);
  assert.equal(
    load(receiver, withItems([other], [composition([drawn([item])])])),
    3,
    "the source, the composition and its node",
  );
  assert.equal(load(receiver, withItems([other])), 1, "the source");
  assert.equal(load(receiver, withItems([item])), 2, "the item was dropped");
});

test("an element of many small items is sent whole", () => {
  const drawing = freeze({
    ...project(),
    sources: [source(fifteen(() => path(0.5, 30)))],
  });
  const { text, update } = new Receiver().load(drawing);
  assert.equal(text, JSON.stringify(drawing));
  assert.ok(
    update.parts.some(
      ({ json }) => json === JSON.stringify(drawing.sources[0]),
    ),
  );
});

test("an item that is not frozen all through keeps its parents whole", () => {
  const items = [path(0.5), path(0.25)];
  const value = freeze({ ...project(), sources: [] });
  const open = { ...value, sources: [source(items)] };
  const receiver = new Receiver();
  assert.equal(receiver.load(open).text, JSON.stringify(open));
  items[1].path.value.subpaths[0].vertices[0].point.x = 0.75;
  const cut = receiver.load(open);
  assert.equal(cut.text, JSON.stringify(open));
  assert.deepEqual(cut.update.parts, []);
});
