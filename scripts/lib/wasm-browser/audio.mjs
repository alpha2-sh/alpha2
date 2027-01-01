// A window decoded by a new decoder must start 0.1 s early (Opus 400 ms), as a native seek does, or
// pre-roll leaves its first samples off.
export function audioWindowPreroll() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
if (typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioDecoder", capability: "webcodecs-audio" });
} else {
  const ticks = (seconds) => BigInt(Math.round(seconds * 120000));
  const results = {};
  // AAC's state is one frame of overlap, so it matches straight-through decoding to rounding; Opus
  // converges over its 400 ms pre-roll without matching bits. Matroska and WebM timestamps are
  // rounded to the millisecond, so a window must snap to the frame grid, not land up to 48 samples
  // off.
  for (const [name, whole, later, tolerance] of /** @type {[string, [number, number], number, number][]} */ ([
    ["audio-only-aac-priming.m4a", [0.05, 0.38], 0.2003, 1e-4],
    ["audio-opus.mp4", [0.05, 0.55], 0.3011, 1e-3],
    ["audio-seek-aac.mkv", [0.05, 1.5], 0.7771, 1e-4],
    ["audio-seek-aac-remux.mp4", [0.05, 1.5], 0.7771, 1e-4],
    ["audio-seek-opus.webm", [0.05, 1.5], 0.7771, 1e-3],
    ["audio-seek-libopus.webm", [0.05, 1.5], 0.7771, 1e-3],
    ["audio-mp3-lame.mp3", [0.05, 0.42], 0.2003, 1e-4],
    ["audio-mp3-mpeg25-info.mp3", [0.05, 0.42], 0.2003, 1e-4],
    ["audio-he-aac-v2.m4a", [0.05, 1.5], 0.7771, 1e-2],
  ])) {
    const bytes = new Uint8Array(await (await fetch("/tests/corpus/" + name)).arrayBuffer());
    const refill = (decoder, start, end) => decoder.refill({ sourceId: "a", startMediaTimeTicks: ticks(start), endMediaTimeTicks: ticks(end), generation: 1 }, 48000);
    const first = await MediabunnyAudioDecoder.open("a", bytes, wasm);
    const straight = await refill(first, whole[0], whole[1]);
    first.close();
    const second = await MediabunnyAudioDecoder.open("a", bytes, wasm);
    const windowed = await refill(second, later, whole[1]);
    let seam = 0;
    for (let at = whole[0]; at < whole[1] - 0.05; at += 0.05) {
      const next = await refill(second, at, at + 0.07);
      const offset = Number(next.startSample - straight.startSample);
      for (let sample = 4; sample < 0.05 * 48000 && offset + sample < straight.channels[0].length - 4; sample += 1)
        seam = Math.max(seam, Math.abs(next.channels[0][sample] - straight.channels[0][offset + sample]));
    }
    second.close();
    const from = Math.ceil(later * 48000);
    const to = Math.floor(whole[1] * 48000);
    let error = 0;
    let peak = 0;
    for (let sample = from; sample < to; sample += 1) {
      const expected = straight.channels[0][sample - Number(straight.startSample)];
      const got = windowed.channels[0][sample - Number(windowed.startSample)];
      error = Math.max(error, Math.abs(got - expected));
      peak = Math.max(peak, Math.abs(expected));
    }
    results[name] = { error, peak, tolerance, seam };
  }
  const ok = Object.values(results).every(({ error, peak, tolerance, seam }) => peak > 0.1 && error <= tolerance && seam < 1e-6);
  report({ ok, ...results });
}
`;
}

export function audioSamplePositions() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
if (typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioDecoder", capability: "webcodecs-audio" });
} else {
  const { threshold, files } = await (await fetch("/tests/cases/audio-sample-positions.json")).json();
  const wrong = {};
  /** @type {any} */
  let refused = null;
  const audible = async (bytes, rate, startTicks, endTicks) => {
    const decoder = await MediabunnyAudioDecoder.open("a", bytes, wasm);
    try {
      const block = await decoder.refill({ sourceId: "a", startMediaTimeTicks: startTicks, endMediaTimeTicks: endTicks, generation: 1 }, rate);
      const heard = (sample) => Math.abs(sample) > threshold;
      const [plane] = block.channels;
      return [plane.findIndex(heard), plane.findLastIndex(heard)].map((at) => at + Number(block.startSample));
    } finally {
      decoder.close();
    }
  };
  for (const { file, rate, first, last } of files) {
    const bytes = new Uint8Array(await (await fetch("/tests/corpus/" + file)).arrayBuffer());
    const end = BigInt(Math.round((last / rate) * 120000));
    try {
      const [start, played] = await audible(bytes, rate, 0n, end + 6000n);
      const [, sought] = await audible(bytes, rate, end - 6000n, end + 6000n);
      if ([start - first, played - last, sought - last].some((off) => Math.abs(off) > 8))
        wrong[file] = { start, played, sought, native: [first, last] };
    } catch (error) {
      const refusal = await decodeRefusalSkip(error);
      if (refusal === null) wrong[file] = String(error);
      else refused ??= refusal;
    }
  }
  const ok = Object.keys(wrong).length === 0;
  report(ok && refused !== null ? { ...refused, files: files.length } : { ok, files: files.length, wrong });
}
`;
}

export function audioPausedPackets() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { pausedSound } = await import("/packages/js/alpha2/test/support/paused-sound.mjs");
if (typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioDecoder", capability: "webcodecs-audio" });
} else {
  const RATE = 48000;
  const PAUSE = 1.5;
  const SHIFT = PAUSE * RATE;
  const MILLISECOND = 48;
  const ticks = (sample) => BigInt(Math.round(sample * 120000 / RATE));
  const read = async (decoder, from, to) => {
    const { startSample, channels } = await decoder.refill({ sourceId: "a", startMediaTimeTicks: ticks(from), endMediaTimeTicks: ticks(to), generation: 1 }, RATE);
    const plane = new Float32Array(to - from);
    plane.set(channels[0].subarray(Math.max(0, from - Number(startSample)), to - Number(startSample)), Math.max(0, Number(startSample) - from));
    return plane;
  };
  const opened = async (file, reads) => {
    const decoder = await MediabunnyAudioDecoder.open("a", new Blob([file]), wasm);
    try { return await reads(decoder); } finally { decoder.close(); }
  };
  const decodes = async (file) => {
    try {
      await opened(file, async () => {});
      return true;
    } catch (error) {
      if ((await decodeRefusalSkip(error)) === null) throw error;
      return false;
    }
  };
  const peak = (plane) => plane.reduce((most, value) => Math.max(most, Math.abs(value)), 0);
  const results = {};
  const refused = [];
  for (const [name, container, slack, tolerance] of /** @type {[string, string, number, number][]} */ ([
    ["audio-seek-opus.webm", "webm", MILLISECOND, 1e-2],
    ["audio-seek-aac.mp4", "mp4", 0, 1e-4],
    ["audio-seek-aac.mp4", "mkv", MILLISECOND, 1e-4],
    ["audio-flac-4.0.mkv", "mkv", MILLISECOND, 1e-6],
    ["audio-vorbis-5.1.ogg", "webm", MILLISECOND, 1e-4],
    ["audio-stereo-pcm.wav", "mkv", MILLISECOND, 1e-6],
  ])) {
    const bytes = await (await fetch("/tests/corpus/" + name)).arrayBuffer();
    const plain = await pausedSound(bytes, container, 0);
    if (!(await decodes(plain.file))) {
      refused.push(name + " " + container);
      continue;
    }
    const paused = await pausedSound(bytes, container, PAUSE);
    const cut = Math.round(plain.cutSeconds * RATE);
    const end = Math.floor(plain.endSeconds * RATE);
    const whole = await opened(plain.file, (decoder) => read(decoder, 0, end));
    const lags = Array.from({ length: 2 * slack + 1 }, (_, index) => index - slack);
    // Matroska rounds packet times to the millisecond.
    const placed = (plane, from, shift) => {
      let best = { error: Infinity, lag: 0 };
      for (const lag of lags) {
        let error = 0;
        for (let at = slack; at < plane.length - slack && error < best.error; at += 1)
          error = Math.max(error, Math.abs(plane[at] - (whole[from + at - shift - lag] ?? 0)));
        if (error < best.error) best = { error, lag };
      }
      return best;
    };
    const resumed = cut + SHIFT;
    const last = end + SHIFT - MILLISECOND;
    const parts = (plane, from) => ({
      before: placed(plane.subarray(0, Math.max(0, cut - MILLISECOND - from)), from, 0),
      pause: peak(plane.subarray(Math.max(0, cut + MILLISECOND - from), Math.max(0, resumed - MILLISECOND - from))),
      after: placed(plane.subarray(Math.max(0, resumed + MILLISECOND - from)), Math.max(from, resumed + MILLISECOND), SHIFT),
    });
    const from = (start) => opened(paused.file, async (decoder) => parts(await read(decoder, start, last), start));
    const reads = {
      across: await from(0),
      within: await from(cut + SHIFT / 2),
      behind: await from(resumed + MILLISECOND),
    };
    const WINDOW = 9600;
    await opened(paused.file, async (decoder) => {
      for (let to = last; to > 0; to -= WINDOW) {
        const start = Math.max(0, to - WINDOW);
        reads["backward from " + to] = parts(await read(decoder, start, to), start);
      }
    });
    const wrong = Object.entries(reads).filter(([, { before, pause, after }]) =>
      before.error > tolerance || pause > 0 || after.error > tolerance);
    const ok = peak(whole.subarray(cut)) > 0.05 && reads.across.before.error === 0 && wrong.length === 0;
    results[name + " " + container] = { ok, cut, end, across: reads.across, wrong: Object.fromEntries(wrong) };
  }
  if (Object.keys(results).every((name) => name.startsWith("audio-stereo-pcm.wav")))
    report({ skipped: "this browser decodes none of the compressed sounds", capability: "webcodecs-audio" });
  else report({ ok: Object.values(results).every(({ ok }) => ok), refused, ...results });
}
`;
}

export function audioEditedPackets() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { withEdits } = await import("/packages/js/alpha2/test/support/edit-list.mjs");
if (typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioDecoder", capability: "webcodecs-audio" });
} else {
  const RATE = 48000;
  const WINDOW = 4800;
  const ticks = (sample) => BigInt(Math.round(sample * 120000 / RATE));
  const read = async (decoder, from, to) => {
    const { startSample, channels } = await decoder.refill({ sourceId: "a", startMediaTimeTicks: ticks(from), endMediaTimeTicks: ticks(to), generation: 1 }, RATE);
    const plane = new Float32Array(to - from);
    plane.set(channels[0].subarray(Math.max(0, from - Number(startSample)), to - Number(startSample)), Math.max(0, Number(startSample) - from));
    return plane;
  };
  const opened = async (file, reads) => {
    const decoder = await MediabunnyAudioDecoder.open("a", new Blob([file]), wasm);
    try { return await reads(decoder); } finally { decoder.close(); }
  };
  const results = {};
  for (const [name, media, edits, tolerance] of /** @type {[string, number, [number, number][], number][]} */ ([
    ["audio-seek-aac.mp4", 77824, [[20000, 400], [-1, 300], [60001, 250], [5000, 500]], 1e-4],
    ["audio-seek-aac.mp4", 77824, [[4096, 300], [-1, 7], [40000, 300]], 1e-4],
    ["audio-opus.mp4", 28800, [[15000, 200], [6000, 150], [-1, 100], [20000, 100]], 1e-2],
  ])) {
    const bytes = await (await fetch("/tests/corpus/" + name)).arrayBuffer();
    const one = withEdits(bytes, 0, [{ mediaTime: 0, duration: Math.ceil(media / 48) }]);
    const whole = await opened(one, (decoder) => read(decoder, 0, media));
    const expected = Float32Array.from(edits.flatMap(([mediaTime, duration]) =>
      Array.from({ length: duration * 48 }, (_, index) => mediaTime < 0 ? 0 : whole[mediaTime + index])));
    const end = expected.length;
    const edited = withEdits(bytes, 0, edits.map(([mediaTime, duration]) => ({ mediaTime, duration })));
    const errorOf = (plane, from) =>
      plane.reduce((most, value, index) => Math.max(most, Math.abs(value - (expected[from + index] ?? 0))), 0);
    const errors = {};
    errors.run = errorOf(await opened(edited, (decoder) => read(decoder, 0, end + WINDOW)), 0);
    let start = 0;
    for (const [, duration] of edits) {
      const middle = start + duration * 24;
      errors["from " + middle] = errorOf(await opened(edited, (decoder) => read(decoder, middle, end)), middle);
      start += duration * 48;
    }
    await opened(edited, async (decoder) => {
      errors.backward = 0;
      for (let from = end - WINDOW; from > -WINDOW; from -= WINDOW) {
        const first = Math.max(0, from);
        errors.backward = Math.max(errors.backward, errorOf(await read(decoder, first, from + WINDOW), first));
      }
    });
    const peak = expected.reduce((most, value) => Math.max(most, Math.abs(value)), 0);
    const ok = peak > 0.05 && Object.values(errors).every((error) => error <= tolerance);
    results[name + " " + edits.length] = { ok, peak, tolerance, errors };
  }
  report({ ok: Object.values(results).every(({ ok }) => ok), ...results });
}
`;
}

export function audioMatroskaCodecDelay() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
if (typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioDecoder", capability: "webcodecs-audio" });
} else {
  const ticks = (seconds) => BigInt(Math.round(seconds * 120000));
  const decode = async (name) => {
    const bytes = new Uint8Array(await (await fetch("/tests/corpus/" + name)).arrayBuffer());
    const decoder = await MediabunnyAudioDecoder.open("a", bytes, wasm);
    const block = await decoder.refill({ sourceId: "a", startMediaTimeTicks: ticks(0), endMediaTimeTicks: ticks(1.5), generation: 1 }, 48000);
    decoder.close();
    return block;
  };
  const results = {};
  for (const [matroska, mp4, tolerance] of [
    ["audio-seek-aac.mkv", "audio-seek-aac.mp4", 1e-4],
    ["audio-seek-opus.webm", "audio-seek-opus.mp4", 1e-3],
  ]) {
    const a = await decode(matroska);
    const b = await decode(mp4);
    const compare = (lag) => {
      let error = 0;
      let peak = 0;
      for (let sample = 2400; sample < 70000; sample += 1) {
        const expected = b.channels[0][sample - Number(b.startSample)];
        const got = a.channels[0][sample + lag - Number(a.startSample)];
        error = Math.max(error, Math.abs(got - expected));
        peak = Math.max(peak, Math.abs(expected));
      }
      return { error, peak };
    };
    let lag = 0;
    let best = compare(0);
    for (let candidate = -1200; candidate <= 1200; candidate += 1) {
      if (candidate === 0) continue;
      const result = compare(candidate);
      if (result.error < best.error) {
        best = result;
        lag = candidate;
      }
    }
    results[matroska] = { lag, ...best, tolerance };
  }
  const ok = Object.values(results).every(({ lag, error, peak, tolerance }) => lag === 0 && peak > 0.1 && error <= tolerance);
  report({ ok, ...results });
}
`;
}

// Planes must match speakers whatever order the decoder delivers (Safari's AAC uses C L R).
export function audioSeekUnevenPcm() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { BufferTarget, EncodedAudioPacketSource, EncodedPacket, MkvOutputFormat, Output } = await import("mediabunny");
const rate = 48000;
const frames = 20 * rate;
const lengths = [1114, 1115, 1114, 1115, 1114, 1115, 1115];
let state = 1;
const noise = Int16Array.from({ length: frames + 2000 }, () => {
  state = (state * 48271) % 2147483647;
  return (state % 65536) - 32768;
});
const output = new Output({ format: new MkvOutputFormat(), target: new BufferTarget() });
const sound = new EncodedAudioPacketSource("pcm-s16");
output.addAudioTrack(sound);
await output.start();
for (let at = 0, index = 0; at < frames; index += 1) {
  const length = lengths[index % lengths.length];
  await sound.add(new EncodedPacket(new Uint8Array(noise.slice(at, at + length).buffer), "key", at / rate, length / rate), {
    decoderConfig: { codec: "pcm-s16", numberOfChannels: 1, sampleRate: rate },
  });
  at += length;
}
await output.finalize();
const wrongFrom = async (decoder, start) => {
  const block = await decoder.refill({
    sourceId: "a", startMediaTimeTicks: BigInt(start * 2.5), endMediaTimeTicks: BigInt((start + 4800) * 2.5), generation: 1,
  }, rate);
  let wrong = 0;
  for (let at = start; at < start + 4800; at += 1)
    if (Math.abs(block.channels[0][at - Number(block.startSample)] - noise[at] / 32768) > 1e-3) wrong += 1;
  return wrong;
};
const wrong = {};
for (let seek = 0; seek < 20; seek += 1) {
  const start = 1238 + (19 - seek) * 46022;
  const decoder = await MediabunnyAudioDecoder.open("a", output.target.buffer, wasm);
  const samples = await wrongFrom(decoder, start);
  decoder.close();
  if (samples > 0) wrong[start] = samples;
}
const backward = await MediabunnyAudioDecoder.open("a", output.target.buffer, wasm);
for (let start = 800000; start > 0; start -= 90000) {
  const samples = await wrongFrom(backward, start);
  if (samples > 0) wrong["backward " + start] = samples;
}
backward.close();
report({ ok: Object.keys(wrong).length === 0, wrong });
`;
}

export function audioUnevenTimes() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const {
  ALL_FORMATS, BufferSource, BufferTarget, EncodedAudioPacketSource, EncodedPacket, EncodedPacketSink, Input, MkvOutputFormat, Output,
} = await import("mediabunny");
const rate = 48000;
const frames = 960;
const count = 16 * rate / frames;
const pcm = async () => {
  const decoderConfig = { codec: "pcm-s16", numberOfChannels: 1, sampleRate: rate };
  let state = 1;
  const packets = Array.from({ length: count }, () => new Uint8Array(Int16Array.from({ length: frames }, () => {
    state = (state * 48271) % 2147483647;
    return (state % 65536) - 32768;
  }).buffer));
  return { codec: "pcm-s16", decoderConfig, packets };
};
const opus = async () => {
  const bytes = await (await fetch("/tests/corpus/audio-seek-libopus.webm")).arrayBuffer();
  const input = new Input({ source: new BufferSource(bytes), formats: ALL_FORMATS });
  const track = await input.getPrimaryAudioTrack();
  const packets = [];
  for await (const packet of new EncodedPacketSink(track).packets()) packets.push(packet.data);
  const decoderConfig = await track.getDecoderConfig();
  input.dispose();
  return { codec: "opus", decoderConfig, packets };
};
const fileOf = async ({ codec, decoderConfig, packets }, stated) => {
  const output = new Output({ format: new MkvOutputFormat(), target: new BufferTarget() });
  const sound = new EncodedAudioPacketSource(codec);
  output.addAudioTrack(sound);
  await output.start();
  for (let index = 0; index < count; index += 1)
    await sound.add(new EncodedPacket(packets[index % packets.length], "key", Math.max(0, stated(index)) / rate, frames / rate), { decoderConfig });
  await output.finalize();
  return output.target.buffer;
};
const read = async (decoder, start, length) => {
  const block = await decoder.refill({
    sourceId: "a", startMediaTimeTicks: BigInt(start * 2.5), endMediaTimeTicks: BigInt((start + length) * 2.5), generation: 1,
  }, rate);
  const from = start - Number(block.startSample);
  return block.channels[0].slice(from, from + length);
};
const times = {
  jittering: (index) => index * frames + ((index * 7919) % 385) - 192,
  slow: (index) => Math.floor((index * frames * 1004) / 1000),
};
const wrong = {};
for (const sound of [await pcm(), await opus()])
  for (const [name, stated] of Object.entries(times)) {
    const file = await fileOf(sound, stated);
    const whole = await MediabunnyAudioDecoder.open("a", file, wasm);
    const played = [];
    for (let at = 0; at < 15 * rate; at += rate) played.push(await read(whole, at, rate));
    whole.close();
    for (const start of [2, 48000, 95998, 96000, 144000, 200002, 432000, 500002, 672000]) {
      const decoder = await MediabunnyAudioDecoder.open("a", file, wasm);
      const cut = await read(decoder, start, 9600);
      decoder.close();
      const differing = cut.filter((sample, index) => {
        const at = start + index;
        return Math.abs(sample - played[Math.floor(at / rate)][at % rate]) > 2e-3;
      }).length;
      if (cut.length !== 9600 || differing > 0) wrong[sound.codec + " " + name + " " + start] = differing;
    }
  }
report({ ok: Object.keys(wrong).length === 0, wrong });
`;
}

export function audioJoinedParts() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const load = async (name) => new Uint8Array(await (await fetch("/tests/corpus/" + name)).arrayBuffer());
const wrong = {};
for (const name of ["aac-joined.m4a", "joined-aac-alac.m4a", "joined-aac-mono-stereo.m4a", "joined-alac-depths.m4a",
  "joined-alac-rates.m4a", "joined-alac-stereo-mono.m4a", "joined-flac-depths.mp4", "audio-chained.oga"]) {
  const refused = await MediabunnyAudioDecoder.open(name, await load(name), wasm).then((decoder) => {
    decoder.close();
    return null;
  }, (error) => ({ code: error.code, changes: error.facts?.changesSettings, message: error.message }));
  if (refused?.code !== "DECODE_UNAVAILABLE" || refused.changes !== true || !refused.message.includes("settings change partway"))
    wrong[name] = refused;
}
const ok = () => Object.keys(wrong).length === 0;
try {
  const decoder = await MediabunnyAudioDecoder.open("equal", await load("joined-aac-equal.m4a"), wasm);
  const block = await decoder.refill({ sourceId: "equal", startMediaTimeTicks: 72000n, endMediaTimeTicks: 96000n, generation: 1 }, 48000);
  decoder.close();
  const at = 28800 - Number(block.startSample);
  const plane = block.channels[0].slice(at, at + 9600);
  const crossings = plane.filter((sample, index) => index > 0 && sample >= 0 && plane[index - 1] < 0).length;
  if (Math.abs(crossings / 0.2 - 880) > 10) wrong.equal = crossings;
  report({ ok: ok(), wrong });
} catch (error) {
  const skipped = await decodeRefusalSkip(error);
  if (skipped === null) throw error;
  report(ok() ? skipped : { ok: false, wrong });
}
`;
}

export function audioSpeakerLayout() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { decoderPlaneOrder } = await import("/packages/js/alpha2/dist/decoder-order.js");
const contract = await (await fetch("/tests/cases/audio-provider-contract.json")).json();
const power = (samples, frequency) => {
  const coefficient = 2 * Math.cos((2 * Math.PI * frequency) / 48000);
  let previous = 0, before = 0;
  for (const sample of samples) {
    const current = sample + coefficient * previous - before;
    before = previous;
    previous = current;
  }
  return previous * previous + before * before - coefficient * previous * before;
};
const toneOf = (samples, tones) => tones.reduce((best, tone) => (power(samples, tone) > power(samples, best) ? tone : best));
// The browser decoder alone on 16 packets, measured from frame 4800 past AAC's priming.
const trialDecode = async (bytes, tones) => {
  const mediabunny = await import("mediabunny");
  const input = new mediabunny.Input({ source: new mediabunny.BufferSource(bytes), formats: mediabunny.ALL_FORMATS });
  const track = await input.getPrimaryAudioTrack();
  const planes = [];
  let channels = 0, sampleRate = 0, failure = null;
  const decoder = new AudioDecoder({
    output: (data) => {
      if (channels === 0) [channels, sampleRate] = [data.numberOfChannels, data.sampleRate];
      for (let plane = 0; plane < data.numberOfChannels; plane++) {
        const samples = new Float32Array(data.numberOfFrames);
        data.copyTo(samples, { planeIndex: plane, format: "f32-planar" });
        (planes[plane] ??= []).push(samples);
      }
      data.close();
    },
    error: (error) => (failure = String(error?.message ?? error)),
  });
  try {
    decoder.configure(await track.getDecoderConfig());
    let count = 0;
    for await (const packet of new mediabunny.EncodedPacketSink(track).packets()) {
      decoder.decode(packet.toEncodedAudioChunk());
      if (++count === 16) break;
    }
    await decoder.flush();
  } catch (error) {
    failure ??= String(error?.message ?? error);
  } finally {
    if (decoder.state !== "closed") decoder.close();
    input.dispose();
  }
  const joined = planes.map((parts) => {
    const out = new Float32Array(parts.reduce((sum, part) => sum + part.length, 0));
    let at = 0;
    for (const part of parts) { out.set(part, at); at += part.length; }
    return out;
  });
  const rms = joined.map((plane) => {
    const head = plane.length >= 5824 ? plane.subarray(4800, 5824) : plane.subarray(0, 1024);
    return +Math.sqrt(head.reduce((sum, value) => sum + value * value, 0) / Math.max(1, head.length)).toFixed(5);
  });
  return {
    declared: track.numberOfChannels, channels, sampleRate, rms,
    tones: joined.map((plane) => (plane.length > 4800 && tones.length > 0 ? toneOf(plane.subarray(4800), tones) : null)),
    ...(failure === null ? {} : { failure }),
  };
};
const decoded = {};
if (typeof AudioDecoder === "undefined") {
  decoded.skipped = "this browser has no WebCodecs AudioDecoder";
} else {
  const mediabunny = await import("mediabunny");
  for (const layout of contract.codecLayouts) {
    const bytes = new Uint8Array(await (await fetch("/tests/" + layout.source)).arrayBuffer());
    // AC-3, E-AC-3 and DTS are optional (Chrome and Firefox on Linux lack them).
    const input = new mediabunny.Input({ source: new mediabunny.BufferSource(bytes), formats: mediabunny.ALL_FORMATS });
    const track = await input.getPrimaryAudioTrack();
    const decodable = await track.canDecode();
    input.dispose();
    if (!decodable) {
      decoded[layout.source] = ["ac3", "eac3", "dts"].includes(track.codec)
        ? "skipped: this browser does not decode " + track.codec
        : track.codec === "opus" && track.numberOfChannels > 2
          ? "skipped: this browser does not decode opus with " + track.numberOfChannels + " channels"
          : { ok: false, undecodable: track.codec };
      continue;
    }
    const trial = await trialDecode(bytes, layout.tones);
    let block;
    try {
      const decoder = await MediabunnyAudioDecoder.open("codec", bytes, wasm);
      block = await decoder.refill({ sourceId: "codec", startMediaTimeTicks: 0n, endMediaTimeTicks: 60000n, generation: 1 }, 48000);
      decoder.close();
    } catch (error) {
      decoded[layout.source] = error?.code === "DECODE_UNAVAILABLE" && trial.failure !== undefined
        ? "refused at open, as the browser's decoder refuses it: " + trial.failure
        : { ok: false, error: String(error?.message ?? error), code: error?.code, trial };
      continue;
    }
    // A decoder may add a silent LFE (Edge's E-AC-3 5.0); that layout is adopted.
    const lfe = block.speakers.length === layout.speakers.length + 1 && !layout.speakers.includes("LFE")
      ? block.speakers.indexOf("LFE") : -1;
    const planes = block.channels.filter((_, index) => index !== lfe);
    const tones = planes.map((plane) => toneOf(plane.subarray(4800), layout.tones));
    const silentLfe = lfe === -1 || block.channels[lfe].every((sample) => Math.abs(sample) < 1e-4);
    decoded[layout.source] = {
      speakers: block.speakers, tones,
      ...(lfe === -1 ? {} : { addedLfe: lfe, silentLfe }),
      ok: JSON.stringify(block.speakers.filter((_, index) => index !== lfe)) === JSON.stringify(layout.speakers) &&
        JSON.stringify(tones) === JSON.stringify(layout.tones) && silentLfe,
      ...(trial.channels === track.numberOfChannels ? {} : { trial }),
    };
  }
  const orders = {};
  for (const codec of ["aac", "opus", "vorbis", "ac3", "eac3"]) {
    const { ORDER_FIXTURES } = await import("/packages/js/alpha2/dist/generated/" + codec + "-order-fixtures.js");
    for (const [key, fixture] of Object.entries(ORDER_FIXTURES)) {
      const order = await decoderPlaneOrder(key);
      if (order !== null) {
        orders[key] = order;
        continue;
      }
      const bytes = Uint8Array.from(atob(fixture.file), (character) => character.charCodeAt(0));
      const input = new mediabunny.Input({ source: new mediabunny.BufferSource(bytes), formats: mediabunny.ALL_FORMATS });
      const decodable = await (await input.getPrimaryAudioTrack()).canDecode();
      input.dispose();
      if (!decodable) {
        orders[key] = ["ac3", "eac3"].includes(codec) ? "skipped: this browser does not decode " + codec
          : codec === "opus" ? "skipped: this browser does not decode opus with this layout" : null;
        continue;
      }
      // Another channel count (Edge's AC-3 gives 5.1 for every layout) opens with an added silent
      // LFE or is refused at open.
      const trial = await trialDecode(bytes, []);
      if (trial.channels === trial.declared || trial.channels === 0) {
        orders[key] = trial.channels === 0 && trial.failure !== undefined
          ? "the browser's decoder refuses it: " + trial.failure : null;
        continue;
      }
      try {
        const decoder = await MediabunnyAudioDecoder.open("order", bytes, wasm);
        orders[key] = decoder.speakers?.includes("LFE") && trial.channels === trial.declared + 1
          ? "added a silent LFE" : null;
        decoder.close();
      } catch (error) {
        orders[key] = error?.code === "DECODE_UNAVAILABLE"
          ? "refused at open: decodes to " + trial.channels + " channels" : null;
      }
    }
  }
  const measured = Object.values(orders).filter((order) => Array.isArray(order));
  decoded.measuredPlaneOrders = {
    orders,
    identity: measured.every((order) => order.every((plane, index) => plane === index)),
    ok: measured.length > 0 && Object.values(orders).every((order) => order !== null),
  };
}
const engine = await gpuEngine(wasm.WebEffectRegistry);
const mix = (layout, planes) => {
  const clip = { id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 } };
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "layout", name: "Layout",
    settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "s", locator: "fixture://s", kind: "audio" }],
    timeline: { tracks: [{ id: "t", name: "t", kind: "audio", clips: [clip] }] }, audio: { limiter: null },
  }));
  const frames = 48000;
  const samples = new Float32Array(planes.length * frames);
  planes.forEach((level, plane) => samples.fill(level, plane * frames, (plane + 1) * frames));
  engine.uploadAudioBlock("s", 0n, 48000, layout, samples, true);
  return Array.from(engine.renderAudio(4800n, 4, true));
};
const half = Math.fround(Math.SQRT1_2);
const lcr = mix(["FC", "FL", "FR"], [0.3, 0.1, 0.2]);
const folded = mix(["FL", "FR"], [0.1 + half * 0.3, 0.2 + half * 0.3]);
// Three planes default to 2.1, whose LFE is left out.
const counted = mix(3, [0.3, 0.1, 0.2]);
const fronts = mix(2, [0.3, 0.1]);
let refused = null;
try { engine.uploadAudioBlock("s", 0n, 48000, ["FL", "XX"], new Float32Array(2), false); } catch (error) { refused = error.code; }
const close = (a, b) => a.length === b.length && a.every((value, index) => Math.abs(value - b[index]) < 1e-6);
const mixed = close(lcr, folded) && close(counted, fronts) && Math.abs(lcr[0] - counted[0]) > 0.01 && refused === "INVALID_INPUT";
const ok = mixed && Object.values(decoded).every((entry) => typeof entry === "string" || entry.ok);
// DTS is not a capability; no browser's WebCodecs decodes it.
const notes = [
  ...Object.values(decoded),
  ...Object.values(decoded.measuredPlaneOrders?.orders ?? {}),
].filter((entry) => typeof entry === "string" && /does not decode (ac3|eac3)$/.test(entry));
if (ok && decoded.skipped !== undefined)
  report({ skipped: decoded.skipped, capability: "webcodecs-audio", lcr, folded, counted, fronts, refused });
else if (ok && notes.length > 0)
  report({ skipped: "this browser does not decode AC-3 or E-AC-3", capability: "ac3-decode", decoded, lcr, folded, counted, fronts, refused });
else report({ ok, decoded, lcr, folded, counted, fronts, refused });
`;
}

// A layout canDecode() accepts but the decoder rejects (Firefox: channel configuration 4 and two
// PCE layouts) must be refused at open with DECODE_UNAVAILABLE, never at a refill.
export function aacLayoutRefusal() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { ORDER_FIXTURES } = await import("/packages/js/alpha2/dist/generated/aac-order-fixtures.js");
if (typeof AudioDecoder === "undefined") skip("webcodecs-audio", "this browser has no WebCodecs AudioDecoder");
const results = {};
for (const key of ["aac:4", "aac:pce:CF LL", "aac:pce:SF CF SB", "aac:adts:4", "aac:7"]) {
  const bytes = Uint8Array.from(atob(ORDER_FIXTURES[key].file), (character) => character.charCodeAt(0));
  let decoder;
  try {
    decoder = await MediabunnyAudioDecoder.open("s", bytes, wasm);
  } catch (error) {
    results[key] = error?.code === "DECODE_UNAVAILABLE"
      ? { refused: true, channels: error.facts?.channels, ok: true }
      : { ok: false, open: String(error?.message ?? error) };
    continue;
  }
  try {
    const block = await decoder.refill({ sourceId: "s", startMediaTimeTicks: 0n, endMediaTimeTicks: 40000n, generation: 1 }, 48000);
    results[key] = { planes: block.channels.length, speakers: block.speakers, ok: block.channels.length > 0 };
  } catch (error) {
    results[key] = { ok: false, refill: String(error?.message ?? error), name: error?.name, code: error?.code };
  } finally {
    decoder.close();
  }
}
const refused = Object.keys(results).filter((key) => results[key].refused);
report({ ok: Object.values(results).every((result) => result.ok), refused, results });
`;
}

// With a master limiter below the target's peaks, renderAudio must match the plan.
export function loudnessUnderLimiter() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { planLoudnessNormalization } = await import("/packages/js/alpha2/dist/loudness.js");
const engine = await gpuEngine(wasm.WebEffectRegistry);
const rate = 48000, frames = rate * 4;
const clip = { id: "c", source_id: "s", timeline_range: { start: 0, end: 480000 }, source_range: { start: 0, end: 480000 } };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "loudness", name: "Loudness",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: rate },
  sources: [{ id: "s", locator: "fixture://s", kind: "audio" }],
  timeline: { tracks: [{ id: "t", name: "t", kind: "audio", clips: [clip] }] },
  audio: { limiter: { threshold: 0.1, release_ms: 50 } },
}));
const tone = Float32Array.from({ length: frames }, (_, index) => Math.fround(10 ** (-30 / 20) * Math.sin(2 * Math.PI * 1000 * index / rate)));
engine.uploadAudioBlock("s", 0n, rate, 1, tone, true);
const play = (meter) => {
  for (let start = 0; start < frames; start += 4096) {
    const count = Math.min(4096, frames - start);
    const block = engine.renderAudio(BigInt(start), count, true);
    if (meter) meter.push(block);
  }
};
engine.setLoudnessMetering(true);
play(null);
const measured = JSON.parse(engine.loudnessReport());
engine.setLoudnessMetering(false);
const plan = planLoudnessNormalization(wasm, measured, -16, -1);
engine.setNormalizationGainDb(plan.gainDb);
const meter = new wasm.LoudnessMeter(rate, 2);
play(meter);
const output = JSON.parse(meter.report());
report({
  ok: Math.abs(measured.limiterThreshold - Math.fround(0.1)) < 1e-12 && plan.limiterLimited && plan.peakLimited &&
    Math.abs(output.integratedLufs - plan.integratedLufs) < 0.05 && output.samplePeakDbfs < -20,
  limiterThreshold: measured.limiterThreshold, plan, output: output.integratedLufs, peak: output.samplePeakDbfs,
});
`;
}

export function fixedAudioMix(cpu = false, fixture = "audio_mix") {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const fixture = await (await fetch("/tests/golden/${fixture}.json")).json();
const frames = fixture.sourceFrames;
const generate = {
  noise(channels) {
    let state = 0x12345678;
    return Array.from({ length: channels }, () => Float32Array.from({ length: frames }, () => {
      state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
      return Math.fround(Math.fround((state >>> 16) / 65535) - 0.5);
    }));
  },
  triangle(channels) {
    return Array.from({ length: channels }, () => Float32Array.from({ length: frames }, (_, index) => {
      const phase = index % 200;
      return Math.fround(Math.fround((phase < 100 ? phase : 200 - phase) / 100) - 0.5);
    }));
  },
  saw(channels) {
    return Array.from({ length: channels }, (_, plane) => Float32Array.from({ length: frames }, (_, index) =>
      Math.fround(Math.fround(((index * (2 * plane + 3)) % 400) / 400) - 0.5)));
  },
};
const engine = ${cpu ? "WebEffectRegistry.createCpu()" : "await gpuEngine(WebEffectRegistry)"};
engine.loadProject(JSON.stringify(fixture.project));
for (const source of fixture.sources) {
  const planes = generate[source.generator](source.channels);
  const samples = new Float32Array(planes.length * frames);
  planes.forEach((plane, index) => samples.set(plane, index * frames));
  engine.uploadAudioBlock(source.id, 0n, fixture.sampleRate, source.channels, samples, true);
}
engine.setNormalizationGainDb(fixture.normalizationGainDb);
// FNV-1a 64 as the native hash, in two 32-bit halves.
let hi = 0xcbf29ce4, lo = 0x84222325, blocks = 0;
const missing = [];
for (const [from, to] of fixture.playback) {
  for (let start = from; start < to; start += fixture.block) {
    const count = Math.min(fixture.block, to - start);
    const block = engine.renderAudio(BigInt(start), count, true);
    const absent = JSON.parse(engine.audioMissingSources());
    if (absent.length) missing.push(start + ": " + absent.join(","));
    for (const byte of new Uint8Array(block.buffer, block.byteOffset, block.byteLength)) {
      lo ^= byte;
      const low = (lo >>> 0) * 0x1b3;
      hi = (Math.imul(hi, 0x1b3) + Math.floor(low / 4294967296) + (lo << 8)) >>> 0;
      lo = low >>> 0;
    }
    blocks += 1;
  }
}
const hash = hi.toString(16).padStart(8, "0") + (lo >>> 0).toString(16).padStart(8, "0");
report({ ok: hash === fixture.expected && missing.length === 0, hash, expected: fixture.expected, blocks, missing: missing.slice(0, 5) });
`;
}

const FIXTURE_ENGINE = `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const { MediabunnyAudioSink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { renderOfflineAudio } = await import("/packages/js/alpha2/dist/audio.js");
const { interleavePcm } = await import("/packages/js/alpha2/dist/pcm.js");
const fixture = await (await fetch("/tests/golden/audio_bus_mix.json")).json();
const sourceFrames = fixture.sourceFrames;
const generate = {
  noise(channels) {
    let state = 0x12345678;
    return Array.from({ length: channels }, () => Float32Array.from({ length: sourceFrames }, () => {
      state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
      return Math.fround(Math.fround((state >>> 16) / 65535) - 0.5);
    }));
  },
  triangle(channels) {
    return Array.from({ length: channels }, () => Float32Array.from({ length: sourceFrames }, (_, index) => {
      const phase = index % 200;
      return Math.fround(Math.fround((phase < 100 ? phase : 200 - phase) / 100) - 0.5);
    }));
  },
  saw(channels) {
    return Array.from({ length: channels }, (_, plane) => Float32Array.from({ length: sourceFrames }, (_, index) =>
      Math.fround(Math.fround(((index * (2 * plane + 3)) % 400) / 400) - 0.5)));
  },
};
const fixtureEngine = () => {
  const engine = WebEffectRegistry.createCpu();
  engine.loadProject(JSON.stringify(fixture.project));
  for (const source of fixture.sources) {
    const planes = generate[source.generator](source.channels);
    const samples = new Float32Array(planes.length * sourceFrames);
    planes.forEach((plane, index) => samples.set(plane, index * sourceFrames));
    engine.uploadAudioBlock(source.id, 0n, fixture.sampleRate, source.channels, samples, true);
  }
  return engine;
};
const RANGE = { start: 4410, frames: 30000 };
const mixBlock = (engine, startSample, frames) => {
  const flat = engine.renderAudio(BigInt(RANGE.start) + startSample, frames, true);
  return {
    sourceId: "mix",
    startSample,
    generation: 0,
    sampleRate: fixture.sampleRate,
    channels: [flat.slice(0, frames), flat.slice(frames, 2 * frames)],
  };
};
const tapBlock = (engine, index, startSample) => ({
  sourceId: "stem-" + index,
  startSample,
  generation: 0,
  sampleRate: fixture.sampleRate,
  channels: [engine.audioTapChannel(index, 0), engine.audioTapChannel(index, 1)],
});
const wholeRange = (engine, taps = 0) => {
  const planes = () => [new Float32Array(RANGE.frames), new Float32Array(RANGE.frames)];
  const whole = { mix: planes(), taps: Array.from({ length: taps }, planes) };
  for (let start = 0; start < RANGE.frames; start += fixture.block) {
    const frames = Math.min(fixture.block, RANGE.frames - start);
    mixBlock(engine, BigInt(start), frames).channels.forEach((plane, channel) => whole.mix[channel].set(plane, start));
    whole.taps.forEach((tap, index) =>
      tapBlock(engine, index, BigInt(start)).channels.forEach((plane, channel) => tap[channel].set(plane, start)));
  }
  return whole;
};
const outputBuffer = (sink) => /** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer;
const { wavChunks } = await import("/scripts/lib/wav.mjs");
const sameBytes = (left, right) => left.length === right.length && left.every((byte, index) => byte === right[index]);
`;

export function audioOnlyWavIsTheMix() {
  return `${FIXTURE_ENGINE}
const whole = wholeRange(fixtureEngine()).mix;
const results = {};
for (const codec of /** @type {const} */ (["pcm-f32", "pcm-s24", "pcm-s16"])) {
  const engine = fixtureEngine();
  const sink = new MediabunnyAudioSink({ container: "wav", codec, destination: { kind: "memory", maxBytes: 1 << 24 } });
  await renderOfflineAudio(BigInt(RANGE.frames), [1024, 333, 4096], async (start, frames) => mixBlock(engine, start, frames), sink);
  const { data } = wavChunks(new Uint8Array(outputBuffer(sink)));
  results[codec] = sameBytes(data, interleavePcm(codec, whole, RANGE.frames));
}
const loud = whole[0].some((sample) => Math.abs(sample) > 0.01);
report({ ok: loud && Object.values(results).every(Boolean), loud, results });
`;
}

export function audioOnlyMp4AndWebmHoldOneAudioTrack() {
  return `${FIXTURE_ENGINE}
const { audioEncoderSampleRate } = await import("/packages/js/alpha2/dist/mediabunny.js");
const mb = await import("mediabunny");
if (typeof AudioEncoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioEncoder", capability: "webcodecs-audio" });
} else {
  const written = {};
  for (const [container, codec] of /** @type {const} */ ([["mp4", "aac"], ["webm", "opus"], ["mkv", "opus"], ["mov", "aac"]])) {
    const sampleRate = await audioEncoderSampleRate(codec, { sampleRate: fixture.sampleRate, numberOfChannels: 2, bitrate: 128000 });
    if (sampleRate === null) {
      written[container] = "no " + codec + " encoder";
      continue;
    }
    const engine = fixtureEngine();
    const sink = new MediabunnyAudioSink({
      container, codec, bitrate: 128000, sampleRate, durationSeconds: RANGE.frames / fixture.sampleRate,
      audioResampler: await import("/packages/js/alpha2/wasm/alpha2_wasm.js"),
      destination: { kind: "memory", maxBytes: 1 << 24 },
    });
    await renderOfflineAudio(BigInt(RANGE.frames), [4096], async (start, frames) => mixBlock(engine, start, frames), sink);
    const input = new mb.Input({ source: new mb.BufferSource(outputBuffer(sink)), formats: mb.ALL_FORMATS });
    try {
      const tracks = await input.getTracks();
      const audio = await input.getPrimaryAudioTrack();
      const duration = await audio.computeDuration();
      // An encoder pads its last frame and may add one more to flush its delay: frames of 1 024
      // samples of AAC, 960 of Opus.
      const expected = RANGE.frames / fixture.sampleRate;
      written[container] = tracks.length === 1 && tracks[0].type === "audio" && audio.codec === codec
        && Math.abs(duration - expected) <= 2048 / sampleRate + 1e-3
        ? "ok" : { tracks: tracks.map((track) => track.type), codec: audio.codec, duration, expected };
    } finally {
      input.dispose();
    }
  }
  const failed = Object.entries(written).filter(([, outcome]) => typeof outcome !== "string");
  const encoded = Object.values(written).filter((outcome) => outcome === "ok").length;
  report({ ok: failed.length === 0 && encoded > 0, written });
}
`;
}

export function stemsAreWrittenFromTaps() {
  return `${FIXTURE_ENGINE}
const buses = fixture.project.audio.buses.map((bus) => ({ node: { bus: bus.id }, tap: "post_fader" }));
const tracks = fixture.project.timeline.tracks.slice(0, 1).map((track) => ({ node: { track: track.id }, tap: "pre_fader" }));
const taps = [...buses, ...tracks];
const untapped = wholeRange(fixtureEngine()).mix;
const reference = fixtureEngine();
reference.setAudioTaps(JSON.stringify(taps));
const whole = wholeRange(reference, taps.length);

const engine = fixtureEngine();
engine.setAudioTaps(JSON.stringify(taps));
const sinks = taps.map(() => new MediabunnyAudioSink({ container: "wav", destination: { kind: "memory", maxBytes: 1 << 24 } }));
const main = new MediabunnyAudioSink({ container: "wav", destination: { kind: "memory", maxBytes: 1 << 24 } });
await renderOfflineAudio(BigInt(RANGE.frames), [1024, 777], async (start, frames) => {
  const block = mixBlock(engine, start, frames);
  for (const [index, sink] of sinks.entries()) await sink.writeAudio(tapBlock(engine, index, start));
  return block;
}, main);
for (const sink of sinks) await sink.finish();
const data = (sink) => wavChunks(new Uint8Array(outputBuffer(sink))).data;
const stems = taps.map((tap, index) => ({
  node: tap.node,
  same: sameBytes(data(sinks[index]), interleavePcm("pcm-f32", whole.taps[index], RANGE.frames)),
  loud: whole.taps[index][0].some((sample) => Math.abs(sample) > 0.001),
}));
const mixUnchanged = sameBytes(data(main), interleavePcm("pcm-f32", untapped, RANGE.frames))
  && sameBytes(data(main), interleavePcm("pcm-f32", whole.mix, RANGE.frames));
report({ ok: taps.length > 1 && mixUnchanged && stems.every((stem) => stem.same) && stems.some((stem) => stem.loud), mixUnchanged, stems });
`;
}

export function audioSeekState() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
const results = [];
for (const place of ["clip", "track", "master"]) {
  const effect = { type: "compressor", threshold_db: { mode: "constant", value: -18 }, ratio: { mode: "constant", value: 4 }, attack_ms: 50, release_ms: 100, lookahead_ms: 10 };
  const clip = { id: "c", source_id: "tone", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 }, audio: { effects: place === "clip" ? [effect] : [] } };
  const track = { id: "t", name: "t", kind: "audio", clips: [clip], audio: { effects: place === "track" ? [effect] : [] } };
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "seek", name: "Seek",
    settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "tone", locator: "fixture://tone", kind: "audio" }],
    timeline: { tracks: [track] }, audio: { limiter: null, effects: place === "master" ? [effect] : [] },
  }));
  engine.uploadAudioBlock("tone", 0n, 48000, 2, new Float32Array(96000).fill(0.5));
  let linear;
  for (let sample = 0; sample <= 8192; sample += 512) linear = engine.renderAudio(BigInt(sample), 512, true);
  engine.resetAudio();
  const needs = JSON.parse(engine.audioNeeds(8192n, 512));
  const seek = engine.renderAudio(8192n, 512, true);
  const error = Math.max(...seek.map((value, index) => Math.abs(value - linear[index])));
  results.push({ place, error, linearFirst: linear[0], seekFirst: seek[0], historyStart: needs[0]?.startTicks });
}
report({ ok: results.every(r => r.error < 1e-6 && r.linearFirst < 0.25 && r.historyStart === "0"), results });
`;
}

// "continue-small-gaps" skips settling after a step of a block or less; exports and "exact" always
// replay.
export function audioContinuity() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
const load = () => {
  const effect = { type: "compressor", threshold_db: { mode: "constant", value: -18 }, ratio: { mode: "constant", value: 4 }, attack_ms: 50, release_ms: 100, lookahead_ms: 10 };
  const clip = { id: "c", source_id: "tone", timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 }, audio: { effects: [] } };
  const track = { id: "t", name: "t", kind: "audio", clips: [clip], audio: { effects: [effect] } };
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "continuity", name: "Continuity",
    settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "tone", locator: "fixture://tone", kind: "audio" }],
    timeline: { tracks: [track] }, audio: { limiter: null, effects: [] },
  }));
  engine.uploadAudioBlock("tone", 0n, 48000, 2, new Float32Array(96000).fill(0.5));
};
const readsFrom = (next, step) => {
  engine.renderAudio(BigInt(next - 512), 512, true);
  return JSON.parse(engine.audioNeeds(BigInt(next + step), 512))[0]?.startTicks;
};
load();
const max = engine.audioMaxBlock;
const exact = [readsFrom(8192, 1), readsFrom(8192, -1)];
engine.setAudioContinuity("continue-small-gaps");
const preview = [readsFrom(8192, 1), readsFrom(8192, -1), readsFrom(8192, max), readsFrom(16384, -max)];
const jump = [readsFrom(16384, max + 1), readsFrom(16384, -max - 1)];
load();
const reloaded = readsFrom(8192, 1);
engine.beginExport(0n, 120000n, 30, 1, "h264");
const exporting = readsFrom(8192, 1);
engine.endExport();
const afterExport = readsFrom(8192, 1);
let refused = null;
try { engine.setAudioContinuity("loose"); } catch (error) { refused = { code: error.code, fatal: error.fatal }; }
const kept = readsFrom(8192, 1);
const history = (ticks) => ticks === "0";
const noHistory = (ticks) => ticks !== undefined && BigInt(ticks) > 0n;
report({
  ok: exact.every(history) && preview.every(noHistory) && jump.every(history) && noHistory(reloaded) &&
    history(exporting) && noHistory(afterExport) && refused?.code === "INVALID_INPUT" && refused.fatal === false &&
    noHistory(kept),
  exact, preview, jump, reloaded, exporting, afterExport, refused, kept,
});
`;
}

export function audioLoadProjectFollow() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const constant = (value) => ({ mode: "constant", value });
const reverb = { type: "reverb", room_size: 0.9, damping: 0.2, mix: constant(0.5) };
const compressor = { type: "compressor", threshold_db: constant(-18), ratio: constant(4), attack_ms: 50, release_ms: 100, lookahead_ms: 10 };
const project = ({ seconds = 6, gain = 1, effects = [reverb, compressor] } = {}) => {
  const span = { start: 0, end: seconds * 120000 };
  return JSON.stringify({
    schema_version: 1, id: "follow", name: "Follow",
    settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
    sources: [{ id: "tone", locator: "fixture://tone", kind: "audio" }],
    timeline: { tracks: [{ id: "t", name: "t", kind: "audio", audio: { gain: constant(gain), effects },
      clips: [{ id: "c", source_id: "tone", timeline_range: span, source_range: span }] }] },
  });
};
const tone = Float32Array.from({ length: 2 * 6 * 48000 }, (_, index) => 0.4 * Math.sin((2 * Math.PI * 440 * (index % (6 * 48000))) / 48000));
const FRAMES = 1024;
const NEXT = 128 * FRAMES;
const peak = (samples) => samples.reduce((most, sample) => Math.max(most, Math.abs(sample)), 0);
const afterEdit = (engine, continuity, edit) => {
  engine.setAudioContinuity(continuity);
  engine.loadProject(project());
  engine.uploadAudioBlock("tone", 0n, 48000, 2, tone, true);
  let played;
  for (let start = 0; start < NEXT; start += FRAMES) played = engine.renderAudio(BigInt(start), FRAMES, true);
  engine.loadProject(project(edit));
  const readsFrom = (Number(JSON.parse(engine.audioNeeds(BigInt(NEXT), FRAMES))[0]?.startTicks) * 48000) / 120000;
  const before = peak(played);
  return { readsFrom, before, after: peak(engine.renderAudio(BigInt(NEXT), FRAMES, true)) };
};
const results = {};
for (const [name, engine] of [["gpu", await gpuEngine(WebEffectRegistry)], ["cpu", WebEffectRegistry.createCpu()]]) {
  const edit = { seconds: 5, gain: 0.25 };
  const live = afterEdit(engine, "continue-small-gaps", edit);
  const graph = afterEdit(engine, "continue-small-gaps", { effects: [reverb] });
  const exact = afterEdit(engine, "exact", edit);
  const replays = ({ readsFrom }) => readsFrom < NEXT - 24000;
  results[name] = { live, graph, exact,
    ok: live.readsFrom >= NEXT - 16 && live.before > 0.01 && Math.abs(live.after / live.before - 0.25) < 0.05
      && replays(graph) && replays(exact) };
}
report({ ok: Object.values(results).every((result) => result.ok), results });
`;
}

export function audioStoreCapacity() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
const SECOND = 120000;
const load = (sources, clips, audio) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "store", name: "Store",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: sources.map((id) => ({ id, locator: "fixture://" + id, kind: "audio" })),
  timeline: { tracks: [{ id: "t", name: "t", kind: "audio", clips: clips.map((clip, index) => ({ id: "c" + index, ...clip })) }] },
  audio,
}));
const ramp = (from, to) => Float32Array.from({ length: to - from }, (_, index) => ((from + index) % 997) / 997 - 0.5);
const missing = () => JSON.parse(engine.audioMissingSources());

// Twelve cuts inside the default limiter's history: a seek past them reads all twelve.
load(["rec"], Array.from({ length: 12 }, (_, index) => ({
  source_id: "rec",
  timeline_range: { start: index * SECOND / 10, end: (index + 1) * SECOND / 10 },
  source_range: { start: index * 3 * SECOND, end: index * 3 * SECOND + SECOND / 10 },
})));
const needs = JSON.parse(engine.audioNeeds(57600n, 4096));
for (const need of needs) {
  const from = Math.max(0, Math.floor((Number(need.startTicks) * 2) / 5) - 2);
  const to = Math.ceil((Number(need.endTicks) * 2) / 5) + 2;
  engine.uploadAudioBlock("rec", BigInt(from), 48000, 1, ramp(from, to));
}
engine.renderAudio(57600n, 4096, true);
const replayMissing = missing();

load(["seam"], [{ source_id: "seam", timeline_range: { start: 0, end: SECOND }, source_range: { start: 0, end: SECOND } }], { limiter: null });
engine.uploadAudioBlock("seam", 24000n, 48000, 1, ramp(24000, 48002));
engine.uploadAudioBlock("seam", 0n, 48000, 1, ramp(0, 24000));
engine.renderAudio(22000n, 4096, true);
const seamMissing = missing();
const seamWindows = JSON.parse(engine.audioRetainedWindows("seam"));

const sources = Array.from({ length: 200 }, (_, index) => "s" + index);
load(sources, []);
const twoSeconds = new Float32Array(2 * 96000).fill(0.1);
let refusedSources = 0;
for (const source of sources) {
  try { engine.uploadAudioBlock(source, 0n, 48000, 2, twoSeconds); } catch { refusedSources++; }
}
const heldSources = sources.filter((source) => JSON.parse(engine.audioRetainedWindows(source)).length === 1).length;

const refusal = (upload) => { try { upload(); return null; } catch (error) { return { code: error.code, fatal: error.fatal }; } };
const tooLong = refusal(() => engine.uploadAudioBlock("s0", 0n, 48000, 1, new Float32Array(600 * 48000 + 1)));
const wrongRate = refusal(() => engine.uploadAudioBlock("s0", 0n, 44100, 1, new Float32Array(4)));
const keptAfterRefusal = JSON.parse(engine.audioRetainedWindows("s0")).length === 1;
// NaN and infinite samples mix as silence, as on a native host.
const nonFinite = refusal(() => engine.uploadAudioBlock("s1", 0n, 48000, 1, Float32Array.of(0.5, NaN, Infinity, -Infinity, 0.25)));
const maxBlock = engine.audioMaxBlock;
const atBlock = engine.renderAudio(0n, maxBlock, true).length === maxBlock * 2;
let overBlock = null;
try { engine.renderAudio(0n, maxBlock + 1, true); } catch (error) { overBlock = { code: error.code, fatal: error.fatal, namesLimit: String(error.message).includes(String(maxBlock)) }; }

report({
  ok: needs.length > 8 && replayMissing.length === 0 && seamMissing.length === 0 && seamWindows.length === 1
    && refusedSources === 0 && heldSources === 200
    && tooLong?.code === "RESOURCE_LIMIT" && tooLong.fatal === false
    && wrongRate?.code === "INVALID_INPUT" && keptAfterRefusal
    && nonFinite === null && maxBlock === 4096 && atBlock
    && overBlock?.code === "INVALID_INPUT" && overBlock.fatal === false && overBlock.namesLimit,
  needs: needs.length, replayMissing, seamMissing, seamWindows, refusedSources, heldSources, tooLong, wrongRate, keptAfterRefusal,
  nonFinite, maxBlock, atBlock, overBlock,
});
`;
}

export function audioStreamSelection() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { MediabunnyAudioDecoder, probeAudioStreams } = await import("/packages/js/alpha2/dist/mediabunny.js");
const bytes = new Uint8Array(await (await fetch("/tests/corpus/audio-two-streams.mov")).arrayBuffer());
const streams = await probeAudioStreams(bytes, wasm);
const engine = wasm.WebEffectRegistry.createCpu();
const clip = { id: "c", source_id: "mics", timeline_range: { start: 0, end: 12000 },
  source_range: { start: 0, end: 12000 }, audio: { stream: 1, channel_map: { left: [{ channel: 3 }], right: [{ channel: 0 }] } } };
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "lanes", name: "Lanes",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "mics", locator: "asset://mics", kind: "audio" }],
  timeline: { tracks: [{ id: "a", name: "A", kind: "audio", clips: [clip] }] },
  audio: { limiter: null },
}));
const needs = JSON.parse(engine.audioNeeds(0n, 1024));
const decoder = await MediabunnyAudioDecoder.open("mics", bytes, wasm, { stream: needs[0]?.stream });
const block = await decoder.refill({ sourceId: "mics", startMediaTimeTicks: 0n, endMediaTimeTicks: 12000n, generation: 1 }, 48000);
decoder.close();
const frames = block.channels[0].length;
const samples = new Float32Array(block.channels.length * frames);
block.channels.forEach((plane, index) => samples.set(plane, index * frames));
engine.uploadAudioBlock("mics", block.startSample, 48000, block.speakers ?? block.channels.length, samples, true, needs[0]?.stream);
const mixed = engine.renderAudio(0n, 1024, true);
const missing = JSON.parse(engine.audioMissingSources());
const level = (value) => Math.round(value * 1000) / 1000;
const left = level(mixed[512]), right = level(mixed[1024 + 512]);
let missingStream = null;
try {
  await MediabunnyAudioDecoder.open("mics", bytes, wasm, { stream: 2 });
} catch (error) {
  missingStream = String(error?.message ?? error);
}
engine.free();
report({
  ok: streams.length === 2 && streams[0].channels === 2 && streams[1].channels === 4 &&
    streams.filter((stream) => stream.default).length === 1 &&
    needs.length === 1 && needs[0].stream === 1 && block.channels.length === 4 &&
    missing.length === 0 && Math.abs(left - 0.6) < 0.001 && Math.abs(right - 0.3) < 0.001 &&
    /no audio stream 2/.test(missingStream ?? ""),
  streams, needs, channels: block.channels.length, left, right, missing, missingStream,
});
`;
}

// A clip choosing channels of a source this browser cannot decode: the editor's supplier uploads
// silence with the stream's planes, so the mix still has the other clip's sound.
export function silentChannelSelection() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { AudioWindowSupplier } = await import("/packages/js/editor/dist/browser/runtime/audio.js");
const engine = wasm.WebEffectRegistry.createCpu();
const clip = (id, extra = {}) => ({ id, source_id: id, timeline_range: { start: 0, end: 12000 },
  source_range: { start: 0, end: 12000 }, ...extra });
const project = {
  schema_version: 1, id: "silent-lane", name: "Silent lane",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [
    { id: "surround", locator: "asset://surround", kind: "audio" },
    { id: "tone", locator: "asset://tone", kind: "audio" },
  ],
  timeline: { tracks: [
    { id: "a", name: "A", kind: "audio", clips: [clip("surround", { audio: { channel_map: { left: [{ channel: 0 }], right: [{ channel: 1 }] } } })] },
    { id: "b", name: "B", kind: "audio", clips: [clip("tone")] },
  ] },
  audio: { limiter: null },
};
engine.loadProject(JSON.stringify(project));
const tone = new AudioBuffer({ numberOfChannels: 2, length: 48000, sampleRate: 48000 });
tone.getChannelData(0).fill(0.25);
tone.getChannelData(1).fill(0.25);
const assets = {
  surround: { id: "surround", kind: "audio", file: new Blob([]), hasAudio: true, audioDecodable: false,
    audioStreams: [{ channels: 6, default: true }] },
  tone: { id: "tone", kind: "audio", audioBuffer: tone },
};
const supplier = new AudioWindowSupplier({ get: (id) => assets[id] });
supplier.configure(engine, project);
await supplier.supply(0, 1024);
const mixed = engine.renderAudio(0n, 1024, true);
const missing = JSON.parse(engine.audioMissingSources());
const level = Math.round(Math.abs(mixed[512]) * 1000) / 1000;
await supplier.close();
engine.free();
report({ ok: missing.length === 0 && level > 0.1, missing, level });
`;
}

export function editorAudioOpenFiles() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { BlobSource } = await import("mediabunny");
const { MediabunnyAudioDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { AudioWindowSupplier } = await import("/packages/js/editor/dist/browser/runtime/audio.js");
const FILES = 24;
const SECONDS = 40;
const RATE = 48000;
const BLOCK = 4096;
/** @type {Set<any>} */
const inputs = new Set();
const prototype = /** @type {any} */ (BlobSource.prototype);
const read = prototype._read;
prototype._read = function (/** @type {any[]} */ ...range) {
  inputs.add(this);
  return read.apply(this, range);
};
let open = 0;
let opened = 0;
const openDecoder = MediabunnyAudioDecoder.open;
MediabunnyAudioDecoder.open = async (...values) => {
  const decoder = await openDecoder.apply(MediabunnyAudioDecoder, values);
  opened += 1;
  open += 1;
  const close = decoder.close.bind(decoder);
  decoder.close = () => {
    open -= 1;
    close();
  };
  return decoder;
};
const frames = SECONDS * RATE;
const header = new DataView(new ArrayBuffer(44));
const text = (/** @type {number} */ at, /** @type {string} */ letters) =>
  [...letters].forEach((letter, index) => header.setUint8(at + index, letter.charCodeAt(0)));
text(0, "RIFF");
header.setUint32(4, 36 + frames * 4, true);
text(8, "WAVEfmt ");
header.setUint32(16, 16, true);
header.setUint16(20, 1, true);
header.setUint16(22, 2, true);
header.setUint32(24, RATE, true);
header.setUint32(28, RATE * 4, true);
header.setUint16(32, 4, true);
header.setUint16(34, 16, true);
text(36, "data");
header.setUint32(40, frames * 4, true);
const samples = new Int16Array(frames * 2).fill(8192);
const ids = Array.from({ length: FILES }, (_, index) => "clip" + index);
const assets = new Map(ids.map((id) => [id, { id, kind: "audio", hasAudio: true, audioDecodable: true,
  file: new File([header, samples], id + ".wav", { type: "audio/wav" }) }]));
const span = SECONDS * 120000;
const project = {
  schema_version: 1, id: "many", name: "Many",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: RATE },
  sources: ids.map((id) => ({ id, locator: "asset://" + id, kind: "audio" })),
  timeline: { tracks: [{ id: "a", name: "A", kind: "audio", clips: ids.map((id, index) => ({ id: "c" + index, source_id: id,
    timeline_range: { start: index * span, end: (index + 1) * span }, source_range: { start: 0, end: span } })) }] },
};
const engine = wasm.WebEffectRegistry.createCpu();
engine.loadProject(JSON.stringify(project));
/** @type {string[]} */
const errors = [];
const supplier = new AudioWindowSupplier({ get: (id) => assets.get(id) }, { onError: (error) => errors.push(String(error)) });
supplier.configure(engine, project);
const CACHE_LIMIT = 1024 * 1024;
const LONGEST_READ = 2 * 65536;
const cachedBytes = () => [...inputs].map((input) =>
  input._orchestrator.cache.reduce((/** @type {number} */ held, /** @type {any} */ entry) => held + entry.bytes.length, 0));
let quietest = 1, mostOfOneFile = 0, mostOfAll = 0;
const play = async (/** @type {number} */ from, /** @type {number} */ to) => {
  for (let start = from; start < to; start += BLOCK) {
    await supplier.supply(start, BLOCK);
    const mix = engine.renderAudio(BigInt(start), BLOCK, true);
    quietest = Math.min(quietest, Math.abs(mix[BLOCK / 2]));
    const cached = cachedBytes();
    mostOfOneFile = Math.max(mostOfOneFile, ...cached);
    mostOfAll = Math.max(mostOfAll, cached.reduce((sum, bytes) => sum + bytes, 0));
  }
};
const heldSeconds = () => ids.flatMap((id) => JSON.parse(engine.audioRetainedWindows(id, undefined)))
  .reduce((sum, { startSample, endSample }) => sum + (endSample - startSample) / RATE, 0);
await play(0, frames);
let mostOpen = 0, mostSeconds = 0;
for (let index = 1; index < FILES; index += 1) {
  await play(index * frames, index * frames + RATE);
  mostOpen = Math.max(mostOpen, open);
  mostSeconds = Math.max(mostSeconds, heldSeconds());
}
const openedFiles = opened;
await supplier.close();
await new Promise((resolve) => setTimeout(resolve));
engine.free();
report({
  ok: errors.length === 0 && quietest > 0.1 && openedFiles === FILES && mostOpen <= 5 && open === 0
    && mostOfOneFile > 0 && mostOfOneFile <= CACHE_LIMIT + LONGEST_READ && mostOfAll <= 5 * (CACHE_LIMIT + LONGEST_READ) && mostSeconds < 30,
  errors, quietest, openedFiles, mostOpen, leftOpen: open, fileBytes: header.byteLength + samples.byteLength, mostOfOneFile, mostOfAll, mostSeconds,
});
`;
}
