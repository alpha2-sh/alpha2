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

function assembled({ project, leftOut }, held) {
  const whole = JSON.parse(project);
  for (const { place, index, key } of JSON.parse(leftOut)) {
    const list = place
      .slice(1)
      .split("/")
      .reduce((value, name) => value[name], whole);
    assert.ok(index <= list.length, `${place}/${index} leaves no hole`);
    list.splice(index, 0, JSON.parse(held.get(key)));
  }
  return JSON.stringify(whole);
}

class Receiver {
  parts = new Map();
  cutter;
  constructor(smallestPart) {
    this.cutter = new ProjectCutter(smallestPart);
  }
  load(project) {
    const cut = this.cutter.cut(project);
    for (const { key, json } of cut.update.parts) this.parts.set(key, json);
    for (const key of this.parts.keys())
      if (!cut.keys.has(key)) this.parts.delete(key);
    const text = assembled(cut.update, this.parts);
    this.cutter.accepted(cut);
    return { ...cut, text };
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
