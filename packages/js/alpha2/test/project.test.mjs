import test from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

import {
  CURRENT_SCHEMA_VERSION,
  EASING_PRESETS,
  TICKS_PER_SECOND,
  audioRouting,
  constant,
  cubicBezier,
  samplesToTicks,
  secondsToTicks,
  ticksToSamples,
  ticksToSeconds,
  AUDIO_EFFECT_STATE_MARGIN_MS,
  MAX_AUDIO_DELAY_MS,
  MAX_AUDIO_EFFECTS,
  REVERB_DELAY_MS,
  MAX_CLIPS,
  MAX_CLIPS_PER_TRACK,
  MAX_COMPOSITION_CONTROLS,
  MAX_COMPOSITIONS,
  MAX_CUES_AT_ONCE,
  MAX_JSON_DEPTH,
  MAX_PROJECT_JSON_BYTES,
  MAX_TRANSITIONS_PER_TRACK,
  canonicalPaint,
  canonicalProject,
  canonicalRgba,
  projectEnd,
  validateProject,
  validateProjectJson,
} from "../dist/project.js";
import { trim } from "../dist/edit.js";
import {
  EFFECT_PARAMS,
  EQ_BAND_PARAMS,
  MATRIX_GAIN_RANGE,
} from "../dist/project/audio.js";
import { layout } from "../dist/layout.js";
import { readValidationCorpus } from "../../../../scripts/lib/validation-corpus.mjs";
import { assertScalesBelow } from "../../../../scripts/lib/timing.mjs";

function withEffect(document, effect) {
  document.compositions = [
    {
      id: "look",
      nodes: [
        { id: "clip", op: { type: "clip" } },
        { id: "fx", op: { type: "effect", input: "clip", effect } },
      ],
      output: "fx",
    },
  ];
  document.timeline.tracks[0].clips[0].composition = { id: "look" };
  return document;
}

function project(overrides = {}) {
  return {
    schema_version: CURRENT_SCHEMA_VERSION,
    id: "p",
    name: "Project",
    settings: {
      width: 1920,
      height: 1080,
      frame_rate: { num: 30000, den: 1001 },
      sample_rate: 48000,
    },
    sources: [
      { id: "video", locator: "asset://video", kind: "video" },
      { id: "music", locator: "asset://music", kind: "audio" },
    ],
    timeline: {
      tracks: [
        {
          id: "v1",
          name: "Video",
          kind: "video",
          clips: [
            {
              id: "c-video",
              source_id: "video",
              timeline_range: { start: 0, end: TICKS_PER_SECOND },
              source_range: { start: 0, end: TICKS_PER_SECOND },
            },
          ],
        },
        {
          id: "a1",
          name: "Music",
          kind: "audio",
          clips: [
            {
              id: "c-music",
              source_id: "music",
              timeline_range: { start: 0, end: TICKS_PER_SECOND },
              source_range: { start: 0, end: TICKS_PER_SECOND },
            },
          ],
        },
      ],
    },
    ...overrides,
  };
}

function withAudioTrack(audio) {
  const base = project();
  const tracks = base.timeline.tracks.map((track) =>
    track.id === "a1" ? { ...track, audio } : track,
  );
  return { ...base, timeline: { tracks } };
}

test("shared Rust and TypeScript validation corpus agrees", async () => {
  const cases = await readValidationCorpus();
  for (const fixture of cases) {
    // Exact problem lists so another defect cannot hide the loss of a rule.
    assert.equal(
      fixture.valid,
      fixture.problems === undefined,
      `${fixture.name}: only an invalid case lists problems`,
    );
    const expected = fixture.problems ?? [];
    // Only `validateProjectJson` reads a `json` case's spelling.
    if (fixture.json === undefined) {
      assert.deepEqual(
        validateProject(fixture.project),
        expected,
        fixture.name,
      );
    }
    const text = fixture.json ?? JSON.stringify(fixture.project);
    assert.deepEqual(
      validateProjectJson(text),
      expected,
      `${fixture.name} as text`,
    );
  }
});

test("a chain of compositions as long as a project holds is validated without exhausting the stack", () => {
  const document = project();
  document.compositions = Array.from({ length: 10_000 }, (_, level) => ({
    id: `c${level}`,
    nodes: [
      level === 9_999
        ? { id: "clip", op: { type: "clip" } }
        : { id: "g", op: { type: "group", composition: `c${level + 1}` } },
    ],
    output: level === 9_999 ? "clip" : "g",
  }));
  document.timeline.tracks[0].clips[0].composition = { id: "c0" };
  assert.deepEqual(validateProject(document), [
    "composition c0 nests compositions and time offsets more than 64 deep",
  ]);
  document.compositions[9_999] = {
    id: "c9999",
    nodes: [{ id: "g", op: { type: "group", composition: "c0" } }],
    output: "g",
  };
  assert.deepEqual(validateProject(document), ["composition c0 uses itself"]);
});

/** Validation caches per object, so each run gets a fresh document. */
const assertValidationScales = (what, small, make) =>
  assertScalesBelow(
    what,
    small,
    make,
    (document) => validateProject(document),
    {
      fresh: true,
    },
  );

test("clips that all overlap are refused for their first uncovered overlap, in time linear in the clips", async () => {
  const clips = (count) =>
    Array.from({ length: count }, (_, index) => ({
      id: `c${index}`,
      source_id: "video",
      timeline_range: { start: 0, end: 1 },
      source_range: { start: 0, end: 1 },
    }));
  const full = project();
  full.timeline.tracks[0].clips = clips(4_096);
  assert.deepEqual(validateProject(full), [
    "clips c0 and c1 overlap without a transition",
  ]);
  const withClips = (count) => {
    const document = project();
    document.timeline.tracks[0].clips = clips(count);
    return document;
  };
  await assertValidationScales("overlapping clips", 512, withClips);
  assert.deepEqual(validateProject(withClips(8_000)), [
    "project.timeline.tracks[0].clips must have at most 4096 items",
  ]);
  await assertValidationScales(
    "more clips than a track holds",
    4_097,
    withClips,
  );
});

test("a value of a union is walked by its forms only until one fits", async () => {
  const cases = await readValidationCorpus();
  const document = structuredClone(
    cases.find((fixture) => fixture.name === "keyframes-ok").project,
  );
  let walks = 0;
  const counted = (value) =>
    new Proxy(value, {
      ownKeys(target) {
        walks += 1;
        return Reflect.ownKeys(target);
      },
    });
  const visual = document.timeline.tracks[0].clips[0].visual;
  visual.opacity = counted({ mode: "constant", value: 0.5 });
  assert.deepEqual(validateProject(document), []);
  assert.equal(
    walks,
    1,
    "the keyframes form was walked after the constant fit",
  );
  visual.opacity = { mode: "constant", value: "half" };
  assert.deepEqual(validateProject(document), [
    "project.timeline.tracks[0].clips[0].visual.opacity.value must be number",
  ]);
});

test("a document with more shape problems than a call takes arguments is reported, not thrown", () => {
  const document = project();
  document.timeline.tracks[0].clips[0].visual = {
    opacity: {
      mode: "keyframes",
      keyframes: Array.from({ length: 200_000 }, (_, time) => ({
        time,
        value: "x",
        interpolation: { type: "linear" },
      })),
    },
  };
  const problems = validateProject(document);
  const keyframes = problems.filter((problem) =>
    /visual\.opacity\.keyframes\[\d+\]\.value must be number$/.test(problem),
  );
  assert.equal(keyframes.length, 200_000);
});

test("group nodes are checked against their target's controls in time linear in the document", async () => {
  const withGroups = (groups, controlCount = MAX_COMPOSITION_CONTROLS) => {
    const document = project();
    const controls = Array.from({ length: controlCount }, (_, index) => ({
      name: `c${index}`,
      node: "fx",
      param: `p${index}`,
    }));
    document.compositions = [
      {
        id: "target",
        nodes: [
          { id: "clip", op: { type: "clip" } },
          {
            id: "fx",
            op: {
              type: "effect",
              input: "clip",
              effect: { id: "alpha2.effect.brightness", version: 1 },
            },
          },
        ],
        output: "fx",
        controls,
      },
      ...Array.from({ length: groups }, (_, index) => ({
        id: `groups${index}`,
        nodes: Array.from({ length: 256 }, (_, node) => ({
          id: `g${node}`,
          op: {
            type: "group",
            composition: "target",
            controls: {
              c1: { mode: "constant", value: { type: "float", value: 0.5 } },
            },
          },
        })),
        output: "g0",
      })),
    ];
    return document;
  };
  const problems = validateProject(withGroups(40));
  assert.ok(
    !problems.includes(
      "composition target has invalid group inputs or controls",
    ),
    problems.join("\n"),
  );
  assert.deepEqual(
    validateProject(withGroups(1, MAX_COMPOSITION_CONTROLS + 1)),
    [
      `project.compositions[0].controls must have at most ${MAX_COMPOSITION_CONTROLS} items`,
    ],
  );
  await assertValidationScales("group nodes and controls", 5, withGroups);
});

const ducker = (track) => ({
  type: "ducker",
  sidechain: { track },
  threshold: { mode: "constant", value: 0.1 },
  depth_db: { mode: "constant", value: -12 },
  attack_ms: 5,
  release_ms: 100,
});

test("more tracks than a project holds are refused before their keys are followed", async () => {
  const ducking = (track) => ({ effects: [ducker(track)] });
  const tracks = (count) => [
    ...Array.from({ length: count }, (_, index) => ({
      id: `t${index}`,
      name: "Track",
      kind: "audio",
      clips: [],
      audio: ducking("a"),
    })),
    { id: "a", name: "A", kind: "audio", clips: [], audio: ducking("b") },
    { id: "b", name: "B", kind: "audio", clips: [], audio: ducking("a") },
  ];
  const withTracks = (count) => {
    const document = project();
    document.timeline.tracks = tracks(count);
    return document;
  };
  assert.deepEqual(validateProject(withTracks(2_000)), [
    "project.timeline.tracks must have at most 256 items",
  ]);
  await assertValidationScales(
    "more tracks than a project holds",
    300,
    withTracks,
  );
  const within = project();
  within.timeline.tracks = tracks(254);
  assert.deepEqual(validateProject(within), [
    "track a is on an audio routing cycle",
    "track b is on an audio routing cycle",
  ]);
});

test("a minimal project validates and serializes as the wire document", () => {
  const document = project();
  assert.deepEqual(validateProject(document), []);
  const decoded = JSON.parse(JSON.stringify(document));
  assert.equal(decoded.schema_version, CURRENT_SCHEMA_VERSION);
  assert.equal(decoded.timeline.tracks[1].clips[0].source_id, "music");
});

test("effect resource references resolve through the typed project table", () => {
  const document = project({
    effect_resources: [
      { id: "look", kind: "lut3d", locator: "asset://look.cube" },
    ],
  });
  withEffect(document, {
    id: "alpha2.effect.lut-3d",
    version: 1,
    resources: { lut: "look" },
  });
  assert.deepEqual(validateProject(document), []);

  document.compositions[0].nodes[1].op.effect.resources.lut = "missing";
  assert.ok(
    validateProject(document).some((problem) =>
      problem.includes("unknown effect resource missing"),
    ),
  );
});

test("tick conversion round trips seconds and samples exactly", () => {
  assert.equal(secondsToTicks(1), TICKS_PER_SECOND);
  assert.equal(ticksToSeconds(TICKS_PER_SECOND), 1);
  assert.equal(samplesToTicks(48000, 48000), TICKS_PER_SECOND);
  assert.equal(ticksToSamples(TICKS_PER_SECOND, 48000), 48000);
  assert.equal(samplesToTicks(1, 44100), Math.trunc(TICKS_PER_SECOND / 44100));
  assert.equal(samplesToTicks(0, 0), 0);
  assert.equal(ticksToSamples(1000, 0), 0);
});

test("validation reports structural problems without opening media", () => {
  assert.ok(
    validateProject({
      ...project(),
      schema_version: CURRENT_SCHEMA_VERSION + 1,
    }).some((problem) => problem.includes("schema_version")),
  );

  const emptyRange = project();
  emptyRange.timeline.tracks[0].clips[0].timeline_range = {
    start: 10,
    end: 10,
  };
  assert.ok(
    validateProject(emptyRange).some((problem) =>
      problem.includes("empty timeline_range"),
    ),
  );

  const unknownSource = project();
  unknownSource.timeline.tracks[0].clips[0].source_id = "absent";
  assert.ok(
    validateProject(unknownSource).some((problem) =>
      problem.includes("unknown source"),
    ),
  );

  const wrongDomain = project();
  wrongDomain.timeline.tracks[1].clips[0].source_id = "video";
  assert.ok(
    validateProject(wrongDomain).some((problem) =>
      problem.includes("cannot sit on a audio track"),
    ),
  );
});

test("a word speaker and a recorded duration are bounded as the engine bounds them", () => {
  const withWord = (speaker) => {
    const document = project();
    document.data = [
      {
        id: "words",
        anchor: { type: "timeline" },
        kind: "words",
        words: [{ start: 0, end: 1000, text: "hi", speaker }],
      },
    ];
    return validateProject(document);
  };
  assert.deepEqual(withWord("a"), []);
  assert.deepEqual(withWord("s".repeat(64)), []);
  assert.notDeepEqual(withWord(""), []);
  assert.notDeepEqual(withWord("s".repeat(65)), []);
  assert.notDeepEqual(withWord("\u00e9".repeat(33)), []);

  const withDuration = (duration_ticks) => {
    const document = project();
    document.sources[0].fingerprint = { duration_ticks };
    return validateProject(document);
  };
  assert.deepEqual(withDuration(Number.MAX_SAFE_INTEGER), []);
  assert.notDeepEqual(withDuration(Number.MAX_SAFE_INTEGER + 2), []);
  assert.notDeepEqual(withDuration(-1), []);

  const startingAt = (start_ticks, duration_ticks) => {
    const document = project();
    document.sources[0].fingerprint = { start_ticks, duration_ticks };
    return validateProject(document);
  };
  assert.deepEqual(startingAt(5, 6), []);
  assert.deepEqual(startingAt(5), []);
  for (const [start, end] of [[-1], [6, 6], [7, 6], [0.5, 6]])
    assert.notDeepEqual(startingAt(start, end), [], `${start} ${end}`);
});

test("audio gain and pan are range checked like the engine checks them", () => {
  const tooLoud = withAudioTrack(undefined);
  tooLoud.timeline.tracks[1].clips[0].audio = { gain: constant(100) };
  assert.ok(
    validateProject(tooLoud).some((problem) =>
      problem.includes("gain outside"),
    ),
  );

  const offCentre = project();
  offCentre.timeline.tracks[1].clips[0].audio = { pan: constant(2) };
  assert.ok(
    validateProject(offCentre).some((problem) =>
      problem.includes("pan outside"),
    ),
  );

  const negativeFade = project();
  negativeFade.timeline.tracks[1].clips[0].audio = { fade_in: -1 };
  assert.ok(
    validateProject(negativeFade).some((problem) =>
      problem.includes("negative fade"),
    ),
  );

  const unordered = project();
  unordered.timeline.tracks[1].clips[0].audio = {
    gain: {
      mode: "keyframes",
      keyframes: [
        { time: 100, value: 1, interpolation: { type: "linear" } },
        { time: 0, value: 0, interpolation: { type: "linear" } },
      ],
    },
  };
  assert.ok(
    validateProject(unordered).some((problem) =>
      problem.includes("invalid gain keyframes"),
    ),
  );

  const valid = project();
  valid.timeline.tracks[1].clips[0].audio = {
    gain: {
      mode: "keyframes",
      keyframes: [
        { time: 0, value: 0, interpolation: { type: "linear" } },
        { time: 100, value: 1, interpolation: { type: "linear" } },
      ],
    },
    pan: constant(-0.5),
    fade_in: 12000,
    effects: [
      {
        type: "reverb",
        room_size: 0.5,
        damping: 0.5,
        mix: { mode: "constant", value: 0.2 },
      },
    ],
  };
  assert.deepEqual(validateProject(valid), []);
});

test("the audio effects a project holds at once are bounded, as the engine bounds them", () => {
  const eq = {
    type: "eq",
    bands: [
      {
        kind: "peaking",
        frequency_hz: { mode: "constant", value: 1000 },
        q: { mode: "constant", value: 1 },
        gain_db: { mode: "constant", value: 3 },
      },
    ],
  };
  const start = 10 * TICKS_PER_SECOND;
  const withClips = (count, period, effects) => {
    const document = project();
    const [template] = document.timeline.tracks[1].clips;
    const length = template.timeline_range.end - template.timeline_range.start;
    document.timeline.tracks[1].clips = Array.from(
      { length: count },
      (_, index) => ({
        ...template,
        id: `c-music-${index}`,
        timeline_range: {
          start: start + period * index,
          end: start + period * index + length,
        },
        audio: { effects },
      }),
    );
    return document;
  };
  const margin = (AUDIO_EFFECT_STATE_MARGIN_MS * TICKS_PER_SECOND) / 1000;
  const eqs = Array(16).fill(eq);
  assert.deepEqual(
    validateProject(withClips(MAX_AUDIO_EFFECTS / 16, 0, eqs)),
    [],
  );
  assert.deepEqual(
    validateProject(withClips(MAX_AUDIO_EFFECTS / 16 + 1, 0, eqs)),
    [
      `project has ${MAX_AUDIO_EFFECTS + 16} audio effects holding state at tick ${start - margin}; the maximum at once is ${MAX_AUDIO_EFFECTS}`,
    ],
  );
  const apart = 10 * TICKS_PER_SECOND;
  assert.deepEqual(
    validateProject(withClips(MAX_AUDIO_EFFECTS / 16 + 1, apart, eqs)),
    [],
  );
  const reverb = [
    {
      type: "reverb",
      room_size: 0.5,
      damping: 0.5,
      mix: { mode: "constant", value: 0.25 },
    },
  ];
  assert.deepEqual(validateProject(withClips(751, apart, reverb)), []);
  assert.deepEqual(validateProject(withClips(2000, apart, reverb)), []);
  assert.deepEqual(validateProject(withClips(751, 0, reverb)), [
    `project audio effects hold ${751 * REVERB_DELAY_MS} ms of delay at tick ${start - margin}; the maximum at once is ${MAX_AUDIO_DELAY_MS} ms`,
  ]);
});

test("audio tracks may overlay while visual tracks need transitions", () => {
  const overlayed = project();
  overlayed.timeline.tracks[1].clips.push({
    ...overlayed.timeline.tracks[1].clips[0],
    id: "c-music-2",
    timeline_range: { start: TICKS_PER_SECOND / 2, end: TICKS_PER_SECOND * 2 },
  });
  assert.deepEqual(validateProject(overlayed), []);

  const stacked = project();
  stacked.timeline.tracks[0].clips.push({
    ...stacked.timeline.tracks[0].clips[0],
    id: "c-video-2",
    timeline_range: { start: TICKS_PER_SECOND / 2, end: TICKS_PER_SECOND * 2 },
  });
  assert.ok(
    validateProject(stacked).some((problem) =>
      problem.includes("overlap without a transition"),
    ),
  );

  stacked.timeline.tracks[0].transitions = [
    {
      from_clip: "c-video",
      to_clip: "c-video-2",
      timeline_range: { start: TICKS_PER_SECOND / 2, end: TICKS_PER_SECOND },
      easing: EASING_PRESETS.easeInOut,
      effect: { id: "alpha2.transition.fade", version: 1 },
    },
  ];
  assert.deepEqual(validateProject(stacked), []);

  for (const easing of [
    ...Object.values(EASING_PRESETS),
    cubicBezier(0.34, 1.56, 0.64, 1),
  ]) {
    stacked.timeline.tracks[0].transitions[0].easing = easing;
    assert.deepEqual(validateProject(stacked), []);
  }
  stacked.timeline.tracks[0].transitions[0].easing = cubicBezier(1.2, 0, 1, 1);
  assert.ok(
    validateProject(stacked).some((problem) =>
      problem.includes("invalid clip transition"),
    ),
  );
  delete stacked.timeline.tracks[0].transitions[0].easing;
  assert.deepEqual(validateProject(stacked), [
    "project.timeline.tracks[0].transitions[0].easing is required",
  ]);
  stacked.timeline.tracks[0].transitions[0].easing = { type: "bounce" };
  assert.match(
    validateProject(stacked)[0],
    /^project\.timeline\.tracks\[0\]\.transitions\[0\]\.easing\.type must be one of "linear", "cubic_bezier", "steps", "points"$/,
  );
});

test("a video source declares whether it carries audio", () => {
  const document = project();
  assert.equal(document.sources[0].has_audio, undefined);
  const withAudio = {
    ...document,
    sources: [{ ...document.sources[0], has_audio: true }, document.sources[1]],
  };
  assert.deepEqual(validateProject(withAudio), []);
});

test("a ducker may be keyed by any other track", () => {
  assert.deepEqual(
    validateProject(withAudioTrack({ effects: [ducker("a1")] })),
    ["track a1 is on an audio routing cycle"],
  );
  assert.deepEqual(
    validateProject(withAudioTrack({ effects: [ducker("v1")] })),
    [],
  );
  assert.deepEqual(
    validateProject(withAudioTrack({ effects: [ducker("absent")] })),
    ["track a1 keys an effect from unknown track absent"],
  );
});

test("validation mirrors effect, visual, bus, transition, and cycle invariants", () => {
  const emptyLocator = project();
  emptyLocator.sources[0].locator = "";
  assert.ok(
    validateProject(emptyLocator).some((problem) =>
      problem.includes("empty locator"),
    ),
  );

  const invalidVisual = project();
  invalidVisual.timeline.tracks[0].clips[0].visual = {
    position: constant({ x: 0.5, y: 0.5 }),
    anchor: { x: 0.5, y: 0.5 },
    scale: constant({ x: 1, y: 1 }),
    rotation_degrees: constant(0),
    opacity: constant(2),
  };
  assert.ok(
    validateProject(invalidVisual).some((problem) =>
      problem.includes("invalid visual properties"),
    ),
  );

  const invalidEffect = withEffect(project(), {
    id: "",
    version: 0,
    params: { "not-valid!": constant({ type: "float", value: 1 }) },
  });
  assert.ok(
    validateProject(invalidEffect).some((problem) =>
      problem.includes("node fx of composition look has an invalid setting"),
    ),
  );
  // JSON has no NaN (`JSON.stringify` writes `null`).
  withEffect(invalidEffect, {
    id: "a",
    version: 1,
    params: { amount: constant({ type: "float", value: NaN }) },
  });
  assert.deepEqual(validateProject(invalidEffect), [
    "project.compositions[0].nodes[1].op.effect.params.amount.value.value must be number",
  ]);

  const invalidMaster = {
    ...project(),
    audio: { limiter: { threshold: 0, release_ms: 0 } },
  };
  assert.ok(
    validateProject(invalidMaster).some((problem) =>
      problem.includes("master bus"),
    ),
  );

  const invalidTransition = project();
  invalidTransition.timeline.tracks[0].transitions = [
    {
      from_clip: "c-video",
      to_clip: "absent",
      timeline_range: { start: 0, end: 1 },
      easing: EASING_PRESETS.linear,
      effect: { id: "alpha2.transition.fade", version: 1 },
    },
  ];
  assert.ok(
    validateProject(invalidTransition).some((problem) =>
      problem.includes("invalid clip transition"),
    ),
  );

  const cycle = project();
  cycle.timeline.tracks[0].audio = { effects: [ducker("a1")] };
  cycle.timeline.tracks[1].audio = { effects: [ducker("v1")] };
  assert.deepEqual(validateProject(cycle), [
    "track v1 is on an audio routing cycle",
    "track a1 is on an audio routing cycle",
  ]);
});

test("serialized validation mirrors the engine's parse budget", () => {
  const document = project();
  assert.deepEqual(validateProjectJson(JSON.stringify(document)), []);

  // The engine measures UTF-8 bytes, not UTF-16 length.
  const padding = "한".repeat(MAX_PROJECT_JSON_BYTES / 3);
  const oversized = JSON.stringify(project({ name: padding }));
  assert.ok(
    oversized.length < MAX_PROJECT_JSON_BYTES,
    "the naive measure must not catch this",
  );
  const problems = validateProjectJson(oversized);
  assert.equal(problems.length, 1);
  assert.match(problems[0], /over the \d+ byte limit/);
});

test("serialized validation reports malformed JSON instead of throwing", () => {
  const problems = validateProjectJson('{"schema_version":');
  assert.equal(problems.length, 1);
  assert.match(problems[0], /malformed/);
});

test("serialized validation still reports structural problems", () => {
  const document = project({ schema_version: CURRENT_SCHEMA_VERSION + 1 });
  assert.ok(
    validateProjectJson(JSON.stringify(document)).some((problem) =>
      problem.includes("schema_version"),
    ),
  );
});

/** Matches `document_with` in the model's tests. */
function documentWith(limit, count) {
  const clip = (index, source) => ({
    id: `c${index}`,
    source_id: source,
    timeline_range: { start: index * 10, end: index * 10 + 10 },
    source_range: { start: 0, end: 10 },
  });
  const track = (id, clips, transitions) => ({
    id,
    name: id,
    kind: "video",
    clips,
    transitions,
  });
  const range = (from, to) =>
    Array.from({ length: to - from }, (_, offset) => from + offset);
  const sources = [{ id: "v", kind: "video", locator: "v.mp4" }];
  const tracks = [];
  const compositions = [];
  if (limit === "sources") {
    for (const index of range(1, count))
      sources.push({ id: `s${index}`, kind: "audio", locator: `${index}.m4a` });
  } else if (limit === "clips_on_a_track") {
    tracks.push(
      track(
        "t",
        range(0, count).map((index) => clip(index, "v")),
        [],
      ),
    );
  } else if (limit === "clips") {
    for (let index = 0; index < count; index += MAX_CLIPS_PER_TRACK) {
      const end = Math.min(index + MAX_CLIPS_PER_TRACK, count);
      tracks.push(
        track(
          `t${index}`,
          range(index, end).map((at) => clip(at, "v")),
          [],
        ),
      );
    }
  } else if (limit === "transitions_on_a_track") {
    const transition = {
      from_clip: "c0",
      to_clip: "c1",
      timeline_range: { start: 5, end: 10 },
      easing: { type: "linear" },
      effect: { id: "cross_dissolve", version: 1, params: {} },
    };
    tracks.push(
      track("t", [clip(0, "v"), clip(1, "v")], Array(count).fill(transition)),
    );
  } else if (limit === "compositions") {
    for (const index of range(0, count))
      compositions.push({
        id: `k${index}`,
        nodes: [{ id: "clip", op: { type: "clip" } }],
        output: "clip",
      });
  }
  return JSON.stringify({
    schema_version: CURRENT_SCHEMA_VERSION,
    id: "limits",
    name: "Limits",
    settings: {
      width: 64,
      height: 36,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources,
    compositions,
    timeline: { tracks },
  });
}

test("count limits admit their maximum and refuse one more", () => {
  for (const [limit, maximum, problem] of [
    ["sources", MAX_CLIPS, /^project\.sources must have at most \d+ items$/],
    [
      "clips_on_a_track",
      MAX_CLIPS_PER_TRACK,
      /^project\.timeline\.tracks\[0\]\.clips must have at most \d+ items$/,
    ],
    ["clips", MAX_CLIPS, /more than \d+ clips/],
    [
      "transitions_on_a_track",
      MAX_TRANSITIONS_PER_TRACK,
      /^project\.timeline\.tracks\[0\]\.transitions must have at most \d+ items$/,
    ],
    [
      "compositions",
      MAX_COMPOSITIONS,
      /^project\.compositions must have at most \d+ items$/,
    ],
  ]) {
    const at = validateProjectJson(documentWith(limit, maximum));
    const over = validateProjectJson(documentWith(limit, maximum + 1));
    assert.ok(
      over.some((found) => problem.test(found)),
      `${limit} at ${maximum + 1}: ${over.slice(0, 3)}`,
    );
    if (limit === "transitions_on_a_track") {
      assert.ok(
        !at.some((found) => problem.test(found)),
        `${limit} at ${maximum}`,
      );
    } else {
      assert.deepEqual(at, [], `${limit} at ${maximum}`);
    }
  }
});

function nonCanonical(value, path, found) {
  if (Array.isArray(value)) {
    value.forEach((item, index) =>
      nonCanonical(item, `${path}[${index}]`, found),
    );
    return found;
  }
  if (typeof value !== "object" || value === null) return found;
  for (const [key, field] of Object.entries(value)) {
    const at = `${path}.${key}`;
    if (key === "color" && typeof field === "string") found.push(at);
    const layoutPadding = key === "padding" && !path.endsWith(".background");
    if (layoutPadding || key === "margin" || key === "translate") {
      const sides =
        field?.mode === "constant"
          ? [field.value]
          : (field?.keyframes ?? []).map((k) => k.value);
      if (sides.some((side) => typeof side !== "object")) found.push(at);
    }
    if (key === "paint" || key === "background") {
      const paints =
        field?.mode === "constant"
          ? [field.value]
          : field?.mode === "keyframes"
            ? field.keyframes.map((k) => k.value)
            : key === "paint"
              ? [field]
              : [];
      if (
        paints.some((paint) => typeof paint !== "object" || !("type" in paint))
      )
        found.push(at);
    }
    nonCanonical(field, at, found);
  }
  return found;
}

test("embolden is held to its range in single precision", () => {
  const titled = (embolden) => {
    const document = project();
    document.sources[0] = {
      id: "video",
      kind: "generated",
      generator: { type: "text", text: "Heavy", style: { embolden } },
    };
    return document;
  };
  const boxed = (embolden) => {
    const document = project();
    document.sources[0] = {
      id: "video",
      kind: "generated",
      generator: { type: "layout", root: { embolden } },
    };
    return document;
  };
  for (const embolden of [0, -0, 0.05, 0.1, 0.1000000001]) {
    assert.deepEqual(validateProject(titled(embolden)), [], String(embolden));
    assert.deepEqual(validateProject(boxed(embolden)), [], String(embolden));
  }
  for (const embolden of [-0.01, 0.11, NaN, Infinity, "0.05"]) {
    assert.notDeepEqual(validateProject(titled(embolden)), []);
    assert.notDeepEqual(validateProject(boxed(embolden)), []);
  }
});

test("canonicalProject writes every valid corpus document in the forms the engine writes", async () => {
  for (const fixture of await readValidationCorpus()) {
    if (!fixture.valid || fixture.json !== undefined) continue;
    const before = JSON.stringify(fixture.project);
    const canonical = canonicalProject(fixture.project);
    assert.equal(
      JSON.stringify(fixture.project),
      before,
      `${fixture.name}: input unchanged`,
    );
    assert.deepEqual(nonCanonical(canonical, "project", []), [], fixture.name);
    assert.deepEqual(validateProject(canonical), [], fixture.name);
    assert.equal(
      canonicalProject(canonical),
      canonical,
      `${fixture.name}: a canonical document is returned itself`,
    );
  }
});

test("a hex color becomes the components the engine reads, spelled as it writes them", () => {
  // 32-bit floats spelled shortest, as the engine writes them.
  assert.deepEqual(canonicalRgba("#1e2230"), {
    red: 0.11764706,
    green: 0.13333334,
    blue: 0.1882353,
    alpha: 1,
  });
  assert.deepEqual(canonicalRgba("#f008"), {
    red: 1,
    green: 0,
    blue: 0,
    alpha: 0.53333336,
  });
  const object = { red: 0.5, green: 0.5, blue: 0.5, alpha: 1 };
  assert.equal(canonicalRgba(object), object);
  assert.throws(() => canonicalRgba("#ggg"), /invalid color "#ggg"/);
  assert.deepEqual(canonicalPaint("#000"), {
    type: "solid",
    color: { red: 0, green: 0, blue: 0, alpha: 1 },
  });
  assert.deepEqual(canonicalPaint(object), { type: "solid", color: object });
  assert.deepEqual(
    canonicalPaint({
      type: "conic_gradient",
      center: { x: 0.5, y: 0.5 },
      stops: [
        { offset: 0, color: "#fff" },
        { offset: 1, color: object },
      ],
    }).stops.map((stop) => stop.color),
    [{ red: 1, green: 1, blue: 1, alpha: 1 }, object],
  );
});

test("canonicalProject writes a layout's sides and offsets as objects", () => {
  const layout = {
    type: "layout",
    root: {
      padding: constant("8px 0.02"),
      background: constant("#000"),
      children: [{ margin: constant(0.01), translate: constant("10px") }],
    },
  };
  const project = {
    schema_version: CURRENT_SCHEMA_VERSION,
    id: "p",
    name: "P",
    settings: {
      width: 1920,
      height: 1080,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "g", kind: "generated", generator: layout }],
    timeline: { tracks: [] },
  };
  const root = canonicalProject(project).sources[0].generator.root;
  assert.deepEqual(root.padding.value, {
    top: "8px",
    right: 0.02,
    bottom: "8px",
    left: 0.02,
  });
  assert.deepEqual(root.background.value, {
    type: "solid",
    color: { red: 0, green: 0, blue: 0, alpha: 1 },
  });
  assert.deepEqual(root.children[0].margin.value, {
    top: 0.01,
    right: 0.01,
    bottom: 0.01,
    left: 0.01,
  });
  assert.deepEqual(root.children[0].translate.value, { x: "10px", y: 0 });
});

test("canonicalProject writes a clip's visual whole, from the engine's defaults", () => {
  const project = {
    schema_version: CURRENT_SCHEMA_VERSION,
    id: "p",
    name: "P",
    settings: {
      width: 1920,
      height: 1080,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [{ id: "v", kind: "video", locator: "a.mp4" }],
    timeline: {
      tracks: [
        {
          id: "t",
          name: "T",
          kind: "video",
          clips: [
            {
              id: "c",
              source_id: "v",
              timeline_range: { start: 0, end: 120000 },
              source_range: { start: 0, end: 120000 },
              visual: { opacity: constant(0.5) },
            },
          ],
          transitions: [],
        },
      ],
    },
  };
  assert.deepEqual(validateProject(project), []);
  const canonical = canonicalProject(project);
  assert.deepEqual(canonical.timeline.tracks[0].clips[0].visual, {
    opacity: constant(0.5),
    position: constant({ x: 0.5, y: 0.5 }),
    anchor: { x: 0.5, y: 0.5 },
    scale: constant({ x: 1, y: 1 }),
    rotation_degrees: constant(0),
  });
  assert.deepEqual(project.timeline.tracks[0].clips[0].visual, {
    opacity: constant(0.5),
  });
  assert.equal(canonicalProject(canonical), canonical);
});

test("canonicalProject shares what it does not change and leaves what it cannot read", () => {
  const frozen = (value) => {
    if (typeof value === "object" && value !== null) {
      Object.values(value).forEach(frozen);
      Object.freeze(value);
    }
    return value;
  };
  const project = frozen({
    schema_version: CURRENT_SCHEMA_VERSION,
    id: "p",
    name: "P",
    settings: {
      width: 64,
      height: 36,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [
      {
        id: "a",
        kind: "generated",
        generator: { type: "fill", paint: "#f00" },
      },
      {
        id: "b",
        kind: "generated",
        generator: {
          type: "fill",
          paint: {
            type: "solid",
            color: { red: 0, green: 0, blue: 1, alpha: 1 },
          },
        },
      },
      {
        id: "c",
        kind: "generated",
        generator: {
          type: "layout",
          root: { fill: "#0f0", children: [{ text: constant("a") }] },
        },
      },
    ],
    timeline: { tracks: [] },
  });
  const canonical = canonicalProject(project);
  assert.notEqual(canonical, project);
  assert.equal(canonical.sources[1], project.sources[1]);
  assert.equal(canonical.settings, project.settings);
  assert.deepEqual(canonical.sources[0].generator.paint, {
    type: "solid",
    color: { red: 1, green: 0, blue: 0, alpha: 1 },
  });
  assert.deepEqual(canonical.sources[2].generator.root.fill, {
    type: "solid",
    color: { red: 0, green: 1, blue: 0, alpha: 1 },
  });
  assert.equal(
    canonical.sources[2].generator.root.children,
    project.sources[2].generator.root.children,
  );
  assert.equal(canonicalProject(project), canonical);
  const broken = {
    ...project,
    sources: [
      {
        id: "a",
        kind: "generated",
        generator: { type: "fill", paint: "#ggg" },
      },
    ],
  };
  const read = canonicalProject(broken);
  assert.equal(read.sources[0].generator.paint, "#ggg");
  assert.match(validateProject(read).join(" "), /invalid color "#ggg"/);
});

test("canonicalProject narrows styled text paints, highlight colors, and background colors", () => {
  const red = { red: 1, green: 0, blue: 0, alpha: 1 };
  const green = { red: 0, green: 1, blue: 0, alpha: 1 };
  const blue = { red: 0, green: 0, blue: 1, alpha: 1 };
  const project = generatedProject({
    type: "text",
    text: "Hello",
    style: {
      fill: "#f00",
      strokes: [{ color: "#0f0", width: 0.05 }],
      background: {
        color: "#00f",
        border: { color: "#f00", width: 0.02 },
      },
      highlight: { color: "#0f0" },
    },
  });
  const canonical = canonicalProject(project);
  const style = canonical.sources[0].generator.style;
  assert.deepEqual(style.fill, { type: "solid", color: red });
  assert.deepEqual(style.strokes[0].color, green);
  assert.deepEqual(style.background.color, blue);
  assert.deepEqual(style.background.border.color, red);
  assert.deepEqual(style.highlight.color, green);

  const taggedHighlight = canonicalProject(
    generatedProject({
      type: "text",
      text: "Hello",
      style: {
        highlight: { color: { type: "solid", color: "#f00" } },
      },
    }),
  );
  assert.deepEqual(taggedHighlight.sources[0].generator.style.highlight.color, {
    type: "solid",
    color: red,
  });
});

function generatedProject(generator) {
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

test("a project object nested deeper than its text may be is reported, not thrown", () => {
  const nested = (depth) => {
    let node = {};
    for (let level = 0; level < depth; level += 1) node = { children: [node] };
    return node;
  };
  const tooDeep = [`project JSON nests deeper than ${MAX_JSON_DEPTH} levels`];
  assert.deepEqual(validateProject(generatedProject(layout(nested(3)))), []);
  for (const depth of [600, 5000]) {
    const project = generatedProject(layout(nested(depth)));
    assert.deepEqual(validateProject(project), tooDeep);
    assert.doesNotThrow(() => canonicalProject(project));
    assert.doesNotThrow(() => trim(project, "c", "end", 60000));
  }
  let shape = { type: "group", items: [] };
  for (let level = 0; level < 600; level += 1)
    shape = { type: "group", items: [shape] };
  assert.deepEqual(
    validateProject(generatedProject({ type: "shapes", items: [shape] })),
    tooDeep,
  );
  // The same depth through the text and through the object.
  const text = JSON.stringify(generatedProject(layout(nested(200))));
  assert.deepEqual(validateProjectJson(text), tooDeep);
  assert.deepEqual(validateProject(JSON.parse(text)), tooDeep);
});

test("a hole in a project array is a problem, as the same document as text is", () => {
  const holed = [
    (project) => (project.sources = new Array(1)),
    (project) => (project.sources.length = 2),
    (project) => (project.data = new Array(1)),
    (project) => (project.timeline.tracks = new Array(1)),
    (project) => (project.timeline.tracks[0].clips = new Array(1)),
    (project) => (project.compositions = new Array(1)),
    (project) => (project.effect_resources = new Array(1)),
  ];
  for (const hole of holed) {
    const project = generatedProject({ type: "fill", paint: "#f00" });
    hole(project);
    const problems = validateProject(project);
    assert.notDeepEqual(problems, [], String(hole));
    assert.deepEqual(
      validateProjectJson(JSON.stringify(project)).length > 0,
      true,
      String(hole),
    );
  }
});

test("an integer field spelled as a float is refused, and fractions elsewhere are not recorded", () => {
  const text = JSON.stringify(project());
  for (const spelling of ["1920.0", "1.92e3", "-0"]) {
    const problems = validateProjectJson(
      text.replace('"width":1920', `"width":${spelling}`),
    );
    assert.ok(
      problems.some((p) => p.includes("integer") || p.includes("at least")),
      `${spelling}: ${problems}`,
    );
  }
  // A repeated integer key keeps the fraction of its first value.
  const repeated = validateProjectJson(
    text.replace('"width":1920', '"width":1.5,"width":1920'),
  );
  assert.ok(
    repeated.some((p) => p.includes("integer")),
    repeated.join("; "),
  );
  assert.deepEqual(
    validateProjectJson(text.replace('"width":1920', '"width":1920')),
    [],
  );
});

test("projectEnd matches the model's extent on the shared extent corpus", async () => {
  const { cases } = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/project-extent-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  for (const { name, project, end } of cases) {
    assert.deepEqual(validateProject(project), [], name);
    assert.equal(projectEnd(project), end, name);
  }
});

test("the routing matches the model's on the shared routing corpus", async () => {
  const cases = JSON.parse(
    await readFile(
      new URL(
        "../../../../tests/cases/audio-routing-corpus.json",
        import.meta.url,
      ),
      "utf8",
    ),
  );
  for (const { name, project, expected } of cases) {
    const routing = audioRouting(project);
    if (expected.ok) assert.deepEqual(routing, expected, name);
    else {
      assert.equal(routing.ok, false, name);
      assert.ok(routing.problems.length > 0, name);
      const problems = validateProject(project);
      for (const problem of routing.problems)
        assert.ok(problems.includes(problem), `${name}: ${problem}`);
    }
  }
});

test("a routing problem is named as validation names it", () => {
  const document = {
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 640,
      height: 360,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48000,
    },
    sources: [],
    timeline: {
      tracks: [
        {
          id: "a",
          name: "a",
          kind: "audio",
          clips: [],
          audio: { output: "nowhere" },
        },
      ],
    },
  };
  assert.deepEqual(audioRouting(document), {
    ok: false,
    problems: ["track a routes to unknown bus nowhere"],
  });
});

test("each animating effect parameter accepts its range and nothing past it", () => {
  const f32 = new Float32Array(1);
  const bits = new Int32Array(f32.buffer);
  const past = (bound, direction) => {
    if (bound === 0) return direction * 2 ** -149;
    f32[0] = bound;
    bits[0] += Math.sign(bound) === direction ? 1 : -1;
    return f32[0];
  };
  const effects = {
    eq: () => ({
      type: "eq",
      bands: [
        {
          kind: "peaking",
          frequency_hz: constant(1000),
          q: constant(1),
          gain_db: constant(0),
        },
      ],
    }),
    compressor: () => ({
      type: "compressor",
      threshold_db: constant(-20),
      ratio: constant(4),
      knee_db: constant(0),
      makeup_db: constant(0),
      attack_ms: 10,
      release_ms: 100,
    }),
    expander: () => ({
      type: "expander",
      threshold_db: constant(-20),
      ratio: constant(4),
      range_db: constant(0),
      attack_ms: 10,
      release_ms: 100,
    }),
    delay: () => ({
      type: "delay",
      time_ms: 100,
      feedback: constant(0),
      mix: constant(0.5),
    }),
    ducker: () => ducker("v1"),
    reverb: () => ({
      type: "reverb",
      room_size: 0.5,
      damping: 0.5,
      mix: constant(0.5),
    }),
  };
  const valid = (effect) =>
    validateProject(withAudioTrack({ effects: [effect] })).length === 0;
  const params = [
    ...EQ_BAND_PARAMS.map(([name, range]) => [
      "eq",
      range,
      (effect, value) => {
        effect.bands[0][name] = constant(value);
      },
    ]),
    ...Object.entries(EFFECT_PARAMS).flatMap(([type, list]) =>
      list.map(([name, range]) => [
        type,
        range,
        (effect, value) => {
          effect[name] = constant(value);
        },
      ]),
    ),
  ];
  for (const [type, [min, max], set] of params) {
    assert.equal(valid(effects[type]()), true, type);
    for (const [value, accepted] of [
      [min, true],
      [past(min, -1), false],
      ...(Number.isFinite(max)
        ? [
            [max, true],
            [past(max, 1), false],
          ]
        : []),
    ]) {
      const effect = effects[type]();
      set(effect, value);
      assert.equal(valid(effect), accepted, `${type} ${value}`);
    }
  }
  const [low, high] = MATRIX_GAIN_RANGE;
  for (const [value, accepted] of [
    [low, true],
    [past(low, -1), false],
    [high, true],
    [past(high, 1), false],
  ]) {
    const effect = {
      type: "matrix",
      left: [constant(value), constant(0)],
      right: [constant(0), constant(1)],
    };
    assert.equal(valid(effect), accepted, `matrix ${value}`);
  }
});

test("processor parameters nested deeper than the text may be are reported, not thrown", () => {
  let params = {};
  for (let level = 0; level < 200; level += 1) params = { deeper: params };
  const project = generatedProject(layout({}));
  project.data = [
    {
      id: "words",
      kind: "words",
      anchor: { type: "timeline" },
      words: [],
      made_by: { extractor: "example.words", version: 1, params },
    },
  ];
  assert.deepEqual(validateProject(project), [
    `project JSON nests deeper than ${MAX_JSON_DEPTH} levels`,
  ]);
});

test("a caption track shows a limited number of cues at once", () => {
  const withCues = (cues) => ({
    schema_version: 1,
    id: "p",
    name: "P",
    settings: {
      width: 64,
      height: 36,
      frame_rate: { num: 30, den: 1 },
      sample_rate: 48_000,
    },
    sources: [],
    timeline: {
      tracks: [{ id: "s", name: "S", kind: "caption", captions: { cues } }],
    },
  });
  const cue = (start, end) => ({
    timeline_range: { start, end },
    text: "Hi",
  });
  const most = Array.from({ length: MAX_CUES_AT_ONCE }, (_, at) =>
    cue(at, 1_000),
  );
  assert.deepEqual(validateProject(withCues([...most, cue(1_000, 2_000)])), []);
  assert.deepEqual(validateProject(withCues([...most, cue(999, 2_000)])), [
    "track s shows more than 256 caption cues at tick 999",
  ]);
});
