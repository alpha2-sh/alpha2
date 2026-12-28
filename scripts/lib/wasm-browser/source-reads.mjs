const prelude = `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { runExtractor } = await import("alpha2/extract");
const { ALL_FORMATS, BlobSource, EncodedPacketSink, Input } = await import("mediabunny");
const count = { decoders: 0, packets: 0 };
/** @template T @param {T} Original @returns {T} */
const counted = (Original) => new Proxy(Original, {
  construct(target, [init]) {
    count.decoders += 1;
    const decoder = new target(init);
    const decode = decoder.decode.bind(decoder);
    decoder.decode = (chunk) => { count.packets += 1; decode(chunk); };
    return decoder;
  },
});
globalThis.VideoDecoder = counted(globalThis.VideoDecoder);
globalThis.AudioDecoder = counted(globalThis.AudioDecoder);
const media = async (name) => (await fetch("/tests/corpus/" + name)).blob();
const packetsOf = async (blob, kind) => {
  const input = new Input({ source: new BlobSource(blob), formats: ALL_FORMATS });
  try {
    const track = kind === "video" ? await input.getPrimaryVideoTrack() : await input.getPrimaryAudioTrack();
    let packets = 0;
    for await (const _ of new EncodedPacketSink(track).packets(undefined, undefined, { metadataOnly: true })) packets += 1;
    return packets;
  } finally {
    input.dispose();
  }
};
/** @returns {import("/packages/js/alpha2/dist/project.js").Project} */
const project = (kind) => ({
  schema_version: 1, id: "p", name: "P",
  settings: { width: 320, height: 180, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", kind, locator: "s" }], timeline: { tracks: [] },
});
const measured = async (run) => {
  Object.assign(count, { decoders: 0, packets: 0 });
  const result = await run();
  return { ...count, result };
};
const fnv1a = (bytes) => {
  let hash = 0x811c9dc5;
  for (const byte of bytes) hash = Math.imul(hash ^ byte, 0x01000193) >>> 0;
  return hash;
};
const pictures = (blob, direction, frame_rate) => measured(async () => {
  const seen = [];
  const end = 240_000;
  await runExtractor({
    binding: wasm, project: project("video"), media: { s: blob },
    request: {
      extractor: "alpha2.test.pictures", version: 1,
      input: {
        from: "source", source_id: "s", range: { start: 0, end }, size: 64, frame_rate,
        passes: [{ start: direction === "forward" ? 0 : end - 1, direction }],
      },
      outputs: {},
    },
  }, {
    describe: () => ({
      id: "alpha2.test.pictures", version: 1,
      input: { media: "video", from: ["source"], format: "luma8", max_size: 64 },
      params_schema: { type: "object" },
      outputs: [{ name: "o", kind: "scalars", channels: ["a"], interpolation: "hold" }],
    }),
    video(frame) { seen.push([frame.time, fnv1a(frame.data)]); },
  });
  return seen;
});
`;

const samePictures = `
const files = ["h264-long-gop.mp4", "h264-open-gop.mp4", "frame-rounding-vfr-90000.mp4", "frame-rounding-late.mkv"];
const found = {};
const wrong = [];
for (const name of files) {
  const blob = await media(name);
  const packets = await packetsOf(blob, "video");
  const every = await pictures(blob, "forward");
  const known = new Map(every.result);
  const check = (label, run, decoders, most, times) => {
    const { result, ...cost } = run;
    found[name + " " + label] = { ...cost, of: packets, pictures: result.length };
    const right = result.every(([time, hash]) => known.get(time) === hash)
      && JSON.stringify(result.map(([time]) => time)) === JSON.stringify(times);
    if (!right || cost.decoders > decoders || cost.packets > most * packets) wrong.push(name + " " + label);
  };
  const times = [...known.keys()];
  if (times.length === 0) wrong.push(name + " has no picture");
  check("forward", every, 1, 1, times);
`;

export function extractReadsBackward() {
  return `${prelude}${samePictures}
  check("backward", await pictures(blob, "backward"), 3, 3, times.toReversed());
}
report({ ok: wrong.length === 0, wrong, found });
`;
}

export function extractReadsGridded() {
  return `${prelude}${samePictures}
  const rate = { num: 10, den: 1 };
  const forward = await pictures(blob, "forward", rate);
  const sampled = forward.result.map(([time]) => time);
  if (sampled.length < 5) wrong.push(name + " sampled too few pictures");
  check("forward grid", forward, 2, 2, sampled);
  check("backward grid", await pictures(blob, "backward", rate), 3, 3, sampled.toReversed());
}
report({ ok: wrong.length === 0, wrong, found });
`;
}

export function extractReadsAudio() {
  return `${prelude}
const rate = 48_000;
const heard = (blob, block_frames, start = 0) => measured(async () => {
  const samples = new Float32Array(76_800);
  await runExtractor({
    binding: wasm, audioBinding: wasm, project: project("audio"), media: { s: blob },
    request: {
      extractor: "alpha2.test.sound", version: 1,
      input: { from: "source", source_id: "s", range: { start: start * 120_000, end: 192_000 } },
      outputs: {},
    },
  }, {
    describe: () => ({
      id: "alpha2.test.sound", version: 1,
      input: { media: "audio", from: ["source"], format: "f32", sample_rate: rate, block_frames },
      params_schema: { type: "object" },
      outputs: [{ name: "o", kind: "scalars", channels: ["a"], interpolation: "hold" }],
    }),
    audio(block) { samples.set(block.samples, Math.ceil((block.start * rate) / 120_000)); },
  });
  return samples;
});
const found = {};
const wrong = [];
for (const name of ["audio-seek-aac.mp4", "audio-seek-opus.mp4"]) {
  const blob = await media(name);
  const packets = await packetsOf(blob, "audio");
  const whole = await heard(blob, 48_000);
  if (!whole.result.some((sample) => Math.abs(sample) > 0.1)) wrong.push(name + " is silent");
  for (const [label, run, from] of [
    ["in blocks of 48000", whole, 0],
    ["in blocks of 1024", await heard(blob, 1024), 0],
    ["in blocks of 441", await heard(blob, 441), 0],
    ["from 0.5 s", await heard(blob, 1024, 0.5), 0.5 * rate],
  ]) {
    const { result, ...cost } = run;
    const differs = result.findIndex((sample, index) => sample !== (index < from ? 0 : whole.result[index]));
    found[name + " " + label] = { ...cost, of: packets, differs };
    if (differs >= 0 || cost.decoders > 2 || cost.packets > 2 * packets) wrong.push(name + " " + label);
  }
}
report({ ok: wrong.length === 0, wrong, found });
`;
}
