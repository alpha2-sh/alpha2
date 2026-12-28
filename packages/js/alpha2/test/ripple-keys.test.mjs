import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";

import { applyEdit } from "../dist/apply-edit.js";
import { keyedValueAt } from "../dist/curve-keys.js";
import {
  deleteClips,
  insert,
  retime,
  rippleDelete,
  rippleTrim,
} from "../dist/edit.js";
import { validateProject } from "../dist/project.js";
import {
  missingCapability,
  suiteOf,
} from "../../../../scripts/lib/capabilities.mjs";

const wasmDirectory = join(resolve(import.meta.dirname, ".."), "wasm");
const packaged = existsSync(join(wasmDirectory, "alpha2_wasm_bg.wasm"));
// Skipped before `npm run build`; ALPHA2_REQUIRE=wasm makes that a failure.
const skip =
  !packaged &&
  missingCapability(
    "wasm",
    suiteOf(import.meta.url),
    "the wasm package is not built",
  );

async function binding() {
  const wasm = await import(
    pathToFileURL(join(wasmDirectory, "alpha2_wasm.js")).href
  );
  wasm.initSync({
    module: readFileSync(join(wasmDirectory, "alpha2_wasm_bg.wasm")),
  });
  return wasm;
}

const T = 4000; // one frame at 30 fps
const at = (frames) => frames * T;
const plain = (value) => JSON.parse(JSON.stringify(value));
/** The engine's canonical form of `project`, which writes every default. */
const canonical = (wasm, project) =>
  applyEdit(wasm, plain(project), { op: "bake", targets: [] }).project;

const curves = {
  hold: { type: "hold" },
  linear: { type: "linear" },
  eased: { type: "cubic_bezier", x1: 0.42, y1: 0, x2: 0.58, y2: 1 },
  overshoot: { type: "cubic_bezier", x1: 0.3, y1: -0.4, x2: 0.6, y2: 1.3 },
  late: { type: "cubic_bezier", x1: 0.9, y1: 0, x2: 0, y2: 1 },
  hermite: { type: "value_bezier", leave: 0.2, arrive: 0.1 },
  weighted: {
    type: "value_bezier",
    x1: 0.1,
    leave: -0.1,
    x2: 0.4,
    arrive: 0.15,
  },
  stairs: { type: "steps", count: 7, position: "both" },
  table: {
    type: "points",
    points: [
      { x: 0.2, y: 0.9 },
      { x: 0.45, y: 0.1 },
      { x: 0.5, y: 0.6 },
      { x: 0.8, y: 1.2 },
    ],
  },
};
const extrapolations = {
  hold: {},
  repeating: { after: "repeat" },
  mirrored: { before: "ping_pong", after: "ping_pong" },
  climbing: { before: "repeat", after: "repeat_offset" },
  continued: { before: "linear", after: "linear" },
};
const keys = (curve, points, sides = {}) => ({
  mode: "keyframes",
  keyframes: points.map(([time, value]) => ({
    time: at(time),
    value,
    interpolation: curves[curve],
  })),
  ...sides,
});
const clip = (id, source, start, end) => ({
  id,
  source_id: source,
  timeline_range: { start: at(start), end: at(end) },
  source_range: { start: at(start), end: at(end) },
  time_map: { type: "forward" },
});

/** A video track and an audio track (both reached by a ripple), with keyed buses and master. */
function project(curve, sides = {}) {
  const pan =
    sides.after === "repeat_offset" ? { ...sides, after: "ping_pong" } : sides;
  return {
    schema_version: 1,
    id: "p",
    name: "Ripple keys",
    settings: {
      width: 64,
      height: 48,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      { id: "s", kind: "video", locator: "test://s" },
      { id: "au", kind: "audio", locator: "test://au" },
    ],
    timeline: {
      tracks: [
        {
          id: "v1",
          name: "V1",
          kind: "video",
          clips: [clip("A", "s", 0, 100), clip("B", "s", 100, 160)],
          audio: {
            gain: keys(
              curve,
              [
                [0, 0.2],
                [130, 1],
                [200, 0.4],
              ],
              sides,
            ),
          },
        },
        {
          id: "a1",
          name: "A1",
          kind: "audio",
          clips: [clip("Z", "au", 160, 200)],
          audio: {
            gain: keys(
              curve,
              [
                [10, 1],
                [70, 0.3],
                [150, 0.9],
              ],
              sides,
            ),
            pan: keys(
              curve,
              [
                [0, -0.5],
                [120, 0.5],
              ],
              pan,
            ),
          },
        },
      ],
    },
    audio: {
      gain: keys(
        curve,
        [
          [0, 0.5],
          [90, 1],
          [180, 0.25],
        ],
        sides,
      ),
    },
  };
}

const timelineData = () => [
  {
    id: "level",
    kind: "scalars",
    anchor: { type: "timeline" },
    channels: ["level"],
    interpolation: "linear",
    times: [at(0), at(55), at(65), at(130)],
    values: [0, 0.25, null, 1],
  },
  {
    id: "said",
    kind: "words",
    anchor: { type: "timeline" },
    words: [
      { start: at(5), end: at(12), text: "gone" },
      { start: at(40), end: at(60), text: "cut" },
      { start: at(100), end: at(125), text: "late" },
    ],
  },
  {
    id: "quiet",
    kind: "intervals",
    anchor: { type: "timeline" },
    intervals: [
      { start: at(10), end: at(130), label: "long" },
      { start: at(85), end: at(85), label: "beat" },
    ],
  },
];

const removeRange = (start, end, clipId) => ({
  op: "remove_ranges",
  ranges: { list: [{ start, end }], anchor: { type: "timeline" } },
  target: { clips: [clipId] },
  ripple: "timeline",
});

const buses = (project) => [
  project.timeline.tracks.map((track) => track.audio),
  project.audio,
];

for (const curve of Object.keys(curves))
  for (const [extrapolation, sides] of Object.entries(extrapolations))
    test(
      `a ripple that reaches every track moves ${curve} bus keys (${extrapolation} outside them) as remove_ranges does`,
      { skip },
      async () => {
        const wasm = await binding();
        const source = project(curve, sides);
        assert.deepEqual(validateProject(source), []);
        const sync = { syncTracks: ["a1"] };
        const cases = [
          [rippleDelete(source, "A", sync), [0, at(100)], "A"],
          [
            rippleTrim(source, "A", "end", at(60), sync),
            [at(60), at(100)],
            "A",
          ],
          [rippleTrim(source, "A", "start", at(25), sync), [0, at(25)], "A"],
          [
            retime(source, "B", at(30), { ripple: true, ...sync }),
            [at(130), at(160)],
            "B",
          ],
        ];
        for (const [result, [start, end], target] of cases) {
          assert.ok(result.ok, JSON.stringify(result.error));
          assert.deepEqual(result.timeline, {
            removed: [{ start, end }],
            everyTrack: true,
          });
          const engine = applyEdit(
            wasm,
            plain(source),
            removeRange(start, end, target),
          ).project;
          assert.deepEqual(
            buses(canonical(wasm, result.project)),
            buses(engine),
            `${curve} ${extrapolation} ${start}..${end}`,
          );
        }
      },
    );

for (const curve of Object.keys(curves))
  test(
    `a ripple of several ranges moves ${curve} bus keys and timeline data as remove_ranges does`,
    { skip },
    async () => {
      const wasm = await binding();
      for (const sides of Object.values(extrapolations)) {
        const source = project(curve, sides);
        source.timeline.tracks[0].clips = [
          clip("A", "s", 0, 20),
          clip("B", "s", 20, 50),
          clip("C", "s", 50, 90),
          clip("D", "s", 90, 120),
          clip("E", "s", 120, 160),
        ];
        source.data = timelineData();
        assert.deepEqual(validateProject(source), []);
        for (const [ids, ranges] of [
          [
            ["C", "A"],
            [
              [0, 20],
              [50, 90],
            ],
          ],
          [["B", "C"], [[20, 90]]],
          [
            ["A", "E", "C", "A"],
            [
              [0, 20],
              [50, 90],
              [120, 160],
            ],
          ],
        ]) {
          const result = deleteClips(source, ids, {
            ripple: true,
            syncTracks: ["a1"],
          });
          assert.ok(result.ok, JSON.stringify(result.error));
          const removed = ranges.map(([start, end]) => ({
            start: at(start),
            end: at(end),
          }));
          assert.deepEqual(result.timeline, { removed, everyTrack: true });
          const engine = applyEdit(wasm, plain(source), {
            op: "remove_ranges",
            ranges: { list: removed, anchor: { type: "timeline" } },
            target: { clips: [...new Set(ids)] },
            ripple: "timeline",
          }).project;
          const mine = canonical(wasm, result.project);
          assert.deepEqual(buses(mine), buses(engine), ids.join());
          assert.deepEqual(mine.data, engine.data, ids.join());
          assert.deepEqual(
            mine.timeline.tracks.map((t) => t.clips.map((c) => c.id)),
            engine.timeline.tracks.map((t) => t.clips.map((c) => c.id)),
          );
        }
      }
    },
  );

test(
  "a cut where a timing curve's part ends where it began writes the engine's value curve",
  { skip },
  async () => {
    const wasm = await binding();
    const source = project("linear");
    // cubic-bezier(0.25, 2, 0.75, 1) is at its end output at parameter 1/4, progress 29/128.
    const bulge = { type: "cubic_bezier", x1: 0.25, y1: 2, x2: 0.75, y2: 1 };
    source.timeline.tracks[0].clips = [
      clip("A", "s", 0, 10),
      clip("B", "s", 10, 29),
      clip("C", "s", 29, 160),
    ];
    source.audio.gain = {
      mode: "keyframes",
      keyframes: [
        { time: 0, value: 0.2, interpolation: bulge },
        { time: at(128), value: 0.6, interpolation: curves.linear },
      ],
    };
    const result = rippleDelete(source, "B", { syncTracks: ["a1"] });
    assert.ok(result.ok, JSON.stringify(result.error));
    const engine = applyEdit(
      wasm,
      plain(source),
      removeRange(at(10), at(29), "B"),
    ).project;
    const mine = canonical(wasm, result.project);
    assert.deepEqual(buses(mine), buses(engine));
    const closed = mine.audio.gain.keyframes.find((key) => key.time === at(10));
    assert.equal(closed.interpolation.type, "value_bezier");
    assert.equal(closed.value, 0.6);
  },
);

test("a ripple through a bus value that repeats too often for keyframes is refused", () => {
  const source = project("linear");
  source.audio.gain = {
    mode: "keyframes",
    after: "ping_pong",
    keyframes: [
      { time: 0, value: 0.2, interpolation: curves.linear },
      { time: 4, value: 0.4, interpolation: curves.linear },
    ],
  };
  const result = rippleDelete(source, "A", { syncTracks: ["a1"] });
  assert.equal(result.ok, false);
  assert.equal(result.error.code, "result_too_large");
  assert.match(result.error.message, /gain of the master bus/);
});

test("a ripple that reaches only some tracks moves their bus keys and not the master's", () => {
  const source = project("eased");
  const result = rippleDelete(source, "A");
  assert.ok(result.ok, JSON.stringify(result.error));
  assert.deepEqual(result.timeline, {
    removed: [{ start: 0, end: at(100) }],
    everyTrack: false,
  });
  assert.notDeepEqual(
    result.project.timeline.tracks[0].audio,
    source.timeline.tracks[0].audio,
  );
  assert.deepEqual(
    result.project.timeline.tracks[1].audio,
    source.timeline.tracks[1].audio,
  );
  assert.deepEqual(result.project.audio, source.audio);
});

/** A bus curve's value at `tick`, as the engine samples keyframes. */
const value = (animation, tick) =>
  keyedValueAt(
    animation.keyframes,
    animation.before ?? "hold",
    animation.after ?? "hold",
    tick,
  );

test("an insert opens bus keys: the value at the edit point holds across the opening", () => {
  for (const curve of Object.keys(curves))
    for (const [extrapolation, sides] of Object.entries(extrapolations)) {
      const source = project(curve, sides);
      const length = at(20);
      const result = insert(source, "v1", clip("N", "s", 0, 20), at(100), {
        syncTracks: ["a1"],
      });
      assert.ok(result.ok, JSON.stringify(result.error));
      assert.deepEqual(result.timeline, {
        opened: { at: at(100), length },
        everyTrack: true,
      });
      const before = [
        source.timeline.tracks[0].audio.gain,
        source.timeline.tracks[1].audio.gain,
        source.timeline.tracks[1].audio.pan,
        source.audio.gain,
      ];
      const after = [
        result.project.timeline.tracks[0].audio.gain,
        result.project.timeline.tracks[1].audio.gain,
        result.project.timeline.tracks[1].audio.pan,
        result.project.audio.gain,
      ];
      for (let tick = 0; tick < at(220); tick += 997) {
        before.forEach((animation, index) => {
          const moved =
            tick < at(100)
              ? value(animation, tick)
              : tick < at(100) + length
                ? value(animation, at(100))
                : value(animation, tick - length);
          assert.ok(
            Math.abs(value(after[index], tick) - moved) < 1e-6,
            `${curve} ${extrapolation} curve ${index} at ${tick}: ${value(after[index], tick)} ${moved}`,
          );
        });
      }
    }
});

test(
  "a ripple moves keyed sends, bus values and effect parameters as remove_ranges does",
  { skip },
  async () => {
    const wasm = await binding();
    const source = project("linear");
    const moving = (points) => keys("linear", points);
    source.timeline.tracks[0].audio = {
      ...source.timeline.tracks[0].audio,
      sends: [
        {
          to: "b",
          gain: moving([
            [20, 0.5],
            [140, 1.5],
          ]),
        },
      ],
      effects: [
        {
          type: "compressor",
          attack_ms: 10,
          release_ms: 100,
          threshold_db: { mode: "constant", value: -20 },
          ratio: moving([
            [30, 2],
            [150, 8],
          ]),
        },
      ],
    };
    source.audio.buses = [
      {
        id: "b",
        gain: moving([
          [10, 0.25],
          [170, 2],
        ]),
      },
    ];
    assert.deepEqual(validateProject(source), []);
    const result = rippleDelete(source, "A", { syncTracks: ["a1"] });
    assert.ok(result.ok, JSON.stringify(result.error));
    assert.deepEqual(result.timeline, {
      removed: [{ start: 0, end: at(100) }],
      everyTrack: true,
    });
    const engine = applyEdit(
      wasm,
      plain(source),
      removeRange(0, at(100), "A"),
    ).project;
    const mine = canonical(wasm, result.project);
    assert.deepEqual(
      mine.timeline.tracks[0].audio.sends,
      engine.timeline.tracks[0].audio.sends,
      "track sends",
    );
    assert.deepEqual(
      mine.timeline.tracks[0].audio.effects,
      engine.timeline.tracks[0].audio.effects,
      "track effects",
    );
    assert.deepEqual(mine.audio.buses, engine.audio.buses, "buses");
  },
);

test(
  "a ripple clamps keyed bus pans and equalizer frequencies by their ranges as remove_ranges does",
  { skip },
  async () => {
    const wasm = await binding();
    const source = project("overshoot");
    source.timeline.tracks[0].audio = {
      ...source.timeline.tracks[0].audio,
      effects: [
        {
          type: "eq",
          bands: [
            {
              kind: "peaking",
              frequency_hz: keys("overshoot", [
                [30, 10],
                [150, 47040],
              ]),
              q: { mode: "constant", value: 1 },
            },
          ],
        },
      ],
    };
    source.audio.buses = [
      {
        id: "b",
        pan: keys("overshoot", [
          [10, -1],
          [170, 1],
        ]),
      },
    ];
    assert.deepEqual(validateProject(source), []);
    const result = rippleDelete(source, "A", { syncTracks: ["a1"] });
    assert.ok(result.ok, JSON.stringify(result.error));
    const engine = applyEdit(
      wasm,
      plain(source),
      removeRange(0, at(100), "A"),
    ).project;
    const mine = canonical(wasm, result.project);
    assert.deepEqual(
      mine.timeline.tracks[0].audio.effects,
      engine.timeline.tracks[0].audio.effects,
      "track effects",
    );
    assert.deepEqual(mine.audio.buses, engine.audio.buses, "buses");
  },
);
