// Chrome on Linux has no AAC encoder and Opus converts to 48 kHz itself, so the sink's conversion
// also runs on an explicit Opus rate.
export function exportEveryProjectRate() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { audioEncoderSampleRate, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { renderOfflineAudio } = await import("/packages/js/alpha2/dist/audio.js");
const mb = await import("mediabunny");
if (typeof AudioEncoder === "undefined" || typeof AudioDecoder === "undefined") {
  report({ skipped: "this browser has no WebCodecs AudioEncoder and AudioDecoder", capability: "webcodecs-audio" });
} else {
  const AMPLITUDE = 0.25;
  const exportTone = async (codec, projectRate, encoderRate) => {
    const sink = new MediabunnySink({
      container: "mp4",
      durationSeconds: 1,
      audioCodec: codec,
      audioBitrate: 128000,
      audioSampleRate: encoderRate,
      audioResampler: wasm,
      destination: { kind: "memory", maxBytes: 1 << 24 },
    });
    const total = projectRate / 2;
    await renderOfflineAudio(BigInt(total), [1024, 333], async (start, frames) => {
      const left = new Float32Array(frames);
      for (let i = 0; i < frames; i += 1)
        left[i] = AMPLITUDE * Math.sin((2 * Math.PI * 997 * (Number(start) + i)) / projectRate);
      return { sourceId: "mix", startSample: start, generation: 0, sampleRate: projectRate, channels: [left, left.slice()] };
    }, sink);
    const input = new mb.Input({ source: new mb.BufferSource(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer), formats: mb.ALL_FORMATS });
    const track = await input.getPrimaryAudioTrack();
    const duration = await track.computeDuration();
    let sum = 0;
    let count = 0;
    for await (const sample of new mb.AudioSampleSink(track).samples(0.1, 0.4)) {
      const plane = new Float32Array(sample.numberOfFrames);
      sample.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
      for (const value of plane) { sum += value * value; count += 1; }
      sample.close();
    }
    input.dispose();
    const rms = Math.sqrt(sum / Math.max(1, count));
    // Level within 15 %; length within 50 ms for Opus and two 1024-frame AAC frames (a partial
    // last frame plus the flush).
    const lengthSlack = codec === "aac" ? 2048 / track.sampleRate : 0.05;
    const ok = Math.abs(rms - AMPLITUDE / Math.SQRT2) < 0.15 * (AMPLITUDE / Math.SQRT2)
      && Math.abs(duration - 0.5) < lengthSlack
      && (codec !== "aac" || track.sampleRate === encoderRate);
    return { ok, fileRate: track.sampleRate, rms: Number(rms.toFixed(4)), duration: Number(duration.toFixed(4)) };
  };
  const results = {};
  const exported = new Set();
  for (const projectRate of [8000, 22050, 44100, 50000, 96000]) {
    for (const codec of /** @type {const} */ (["aac", "opus"])) {
      const encoderRate = await audioEncoderSampleRate(codec, { sampleRate: projectRate, numberOfChannels: 2, bitrate: 128000 });
      const key = codec + "@" + projectRate;
      if (encoderRate === null) { results[key] = "no encoder"; continue; }
      results[key] = { encoderRate, ...(await exportTone(codec, projectRate, encoderRate)) };
      if (results[key].ok) exported.add(projectRate);
    }
  }
  for (const projectRate of [22050, 50000, 96000]) {
    const key = "opus@" + projectRate + "->48000";
    results[key] = await AudioEncoder.isConfigSupported({ codec: "opus", sampleRate: 48000, numberOfChannels: 2, bitrate: 128000 }).then((r) => r.supported)
      ? await exportTone("opus", projectRate, 48000)
      : "no encoder";
  }
  const converted = Object.entries(results).filter(([key]) => key.includes("->")).map(([, value]) => value);
  const ok = exported.size === 5 && converted.every((value) => value === "no encoder" || value.ok)
    && Object.values(results).every((value) => value === "no encoder" || value.ok);
  report({ ok, results });
}
`;
}

export function exportOpusEnd() {
  return `
const { MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const mb = await import("mediabunny");
const RATE = 48000;
const config = { codec: "opus", sampleRate: RATE, numberOfChannels: 2, bitrate: 128000 };
if (typeof AudioEncoder === "undefined" || !(await AudioEncoder.isConfigSupported(config)).supported) {
  report({ skipped: "this browser has no WebCodecs encoder for Opus", capability: "webcodecs-audio" });
} else {
  const PICTURES = 75;
  const FRAMES = (PICTURES * RATE * 1001) / 30000;
  const discards = (bytes) => {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    const found = [];
    for (let at = 0; at + 11 <= bytes.length; at += 1)
      if (view.getUint32(at) === 0x75a28800) found.push(Math.round(Number(view.getBigInt64(at + 3)) * RATE / 1e9));
    return found;
  };
  const results = {};
  for (const container of /** @type {const} */ (["mp4", "webm", "mkv"])) {
    const sink = new MediabunnySink({
      container, durationSeconds: FRAMES / RATE, audioCodec: "opus", audioBitrate: config.bitrate,
      destination: { kind: "memory", maxBytes: 1 << 24 },
    });
    for (let start = 0; start < FRAMES; start += 4800) {
      const channel = Float32Array.from({ length: Math.min(4800, FRAMES - start) }, (_, index) => 0.25 * Math.sin((2 * Math.PI * 997 * (start + index)) / RATE));
      await sink.audioTrack.writeAudio({ sourceId: "mix", startSample: BigInt(start), generation: 0, sampleRate: RATE, channels: [channel, channel.slice()] });
    }
    await sink.audioTrack.finish();
    const { buffer } = /** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output);
    const input = new mb.Input({ source: new mb.BufferSource(buffer), formats: mb.ALL_FORMATS });
    const packets = [];
    for await (const packet of new mb.EncodedPacketSink(await input.getPrimaryAudioTrack()).packets())
      packets.push({ start: Math.round(packet.timestamp * RATE), samples: Math.round(packet.duration * RATE) });
    input.dispose();
    const padding = discards(new Uint8Array(buffer));
    const sounding = packets.filter(({ start }) => start < FRAMES - RATE / 1000);
    const { start, samples } = sounding[sounding.length - 1];
    const isMatroska = container !== "mp4";
    const end = start + samples;
    results[container] = {
      ok: Math.abs(end - FRAMES) <= (isMatroska ? RATE / 1000 : 0) && (padding.length > 0) === isMatroska,
      first: packets[0], end, behind: packets.length - sounding.length, padding,
    };
  }
  report({ ok: Object.values(results).every(({ ok }) => ok), ...results });
}
`;
}

// MOV offers only AAC, so without an AAC encoder (Chrome on Linux) it is written without audio and
// the sink must refuse Opus.
export function exportEveryContainer() {
  return `
const wasm = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await wasm.default();
const { audioEncoderSampleRate, canEncodeVideoTrack, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { renderOfflineAudio } = await import("/packages/js/alpha2/dist/audio.js");
const mb = await import("mediabunny");
if (typeof VideoEncoder === "undefined" || typeof AudioEncoder === "undefined") {
  report(typeof VideoEncoder === "undefined"
    ? { skipped: "this browser has no WebCodecs VideoEncoder", capability: "webcodecs-video" }
    : { skipped: "this browser has no WebCodecs AudioEncoder", capability: "webcodecs-audio" });
} else {
  const WIDTH = 320;
  const HEIGHT = 240;
  const FRAMES = 30;
  const FRAME_RATE = { num: 30, den: 1 };
  /** @type {VideoColorSpaceInit} */
  const COLOR = { primaries: "bt709", transfer: "bt709", matrix: "bt709", fullRange: false };
  // Safari converts a BT.709 frame, a gamma of 1.961 to Apple, to the canvas's sRGB. Its H.264 frames say sRGB.
  const inSafari = /Version\\/[\\d.]+ .*Safari/.test(navigator.userAgent);
  const LUMAS = [16, 235, 71];
  const DARK = (/** @type {string | null} */ transfer) => (inSafari && transfer === "bt709" ? 73 : 64);
  const shownGrays = async (video) => {
    if (!(await video.canDecode())) return null;
    const context = new OffscreenCanvas(WIDTH, HEIGHT).getContext("2d", { willReadFrequently: true });
    const shown = [];
    for await (const sample of new mb.VideoSampleSink(video).samplesAtTimestamps([5, 15, 25].map((index) => (index + 0.5) / 30))) {
      sample.draw(context, 0, 0, WIDTH, HEIGHT);
      const wanted = [0, 255, DARK(sample.colorSpace.transfer)][shown.length];
      sample.close();
      shown.push({ wanted, rgb: [...context.getImageData(WIDTH / 2, HEIGHT / 2, 1, 1).data.subarray(0, 3)] });
    }
    return shown;
  };
  /** @type {import("/packages/js/alpha2/dist/rate-control.js").VideoRateControl} */
  const videoRateControl = { bitrate: 1000000, bitrateMode: "variable" };
  const topLevelBoxes = (buffer) => {
    const view = new DataView(buffer);
    const names = [];
    for (let at = 0; at < buffer.byteLength; ) {
      names.push(String.fromCharCode(...new Uint8Array(buffer, at + 4, 4)));
      const size = view.getUint32(at);
      at += size === 1 ? Number(view.getBigUint64(at + 8)) : size;
    }
    return names;
  };
  const formats = { mp4: "MP4", mov: "QuickTime File Format", mkv: "Matroska", webm: "WebM" };
  const exportOne = async (container, videoCodec, audioCodecs) => {
    const videoEncoding = await canEncodeVideoTrack(videoCodec, { width: WIDTH, height: HEIGHT, frameRate: FRAME_RATE, rate: videoRateControl });
    if (videoEncoding === null) return "no " + videoCodec + " encoder";
    let audioCodec;
    for (const codec of audioCodecs) {
      if ((await audioEncoderSampleRate(codec, { sampleRate: 48000, numberOfChannels: 2, bitrate: 128000 })) === 48000) {
        audioCodec = codec;
        break;
      }
    }
    const sink = new MediabunnySink({
      container,
      durationSeconds: 1,
      videoCodec,
      videoRateControl,
      ...(videoEncoding.codecString === undefined ? {} : { videoCodecString: videoEncoding.codecString }),
      frameRate: FRAME_RATE,
      ...(audioCodec === undefined ? {} : { audioCodec, audioBitrate: 128000 }),
      destination: { kind: "memory", maxBytes: 1 << 24 },
    });
    const writeVideo = async (track) => {
      for (let index = 0; index < FRAMES; index += 1) {
        const planes = new Uint8Array((WIDTH * HEIGHT * 3) / 2).fill(128);
        planes.fill(LUMAS[Math.floor(index / 10)], 0, WIDTH * HEIGHT);
        const frame = new VideoFrame(planes, { format: "I420", codedWidth: WIDTH, codedHeight: HEIGHT, colorSpace: COLOR,
          timestamp: Math.round((index * 1e6) / 30), duration: Math.round(1e6 / 30) });
        await track.writeVideo({ index: BigInt(index), timeTicks: BigInt(index * 4000), frame });
      }
      await track.finish();
    };
    const writeAudio = (track) => renderOfflineAudio(48000n, [1024], async (start, frames) => {
      const left = new Float32Array(frames);
      for (let i = 0; i < frames; i += 1) left[i] = 0.25 * Math.sin((2 * Math.PI * 997 * (Number(start) + i)) / 48000);
      return { sourceId: "mix", startSample: start, generation: 0, sampleRate: 48000, channels: [left, left.slice()] };
    }, track);
    await Promise.all([writeVideo(sink.videoTrack), ...(audioCodec === undefined ? [] : [writeAudio(sink.audioTrack)])]);
    const boxes = container === "mp4" || container === "mov" ? topLevelBoxes(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer) : [];
    const input = new mb.Input({ source: new mb.BufferSource(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer), formats: mb.ALL_FORMATS });
    try {
      const format = (await input.getFormat()).name;
      const video = await input.getPrimaryVideoTrack();
      const audio = await input.getPrimaryAudioTrack();
      // Matroska stores each block's time in whole milliseconds.
      const slack = container === "mkv" || container === "webm" ? 0.0005 + 1e-6 : 1e-6;
      const times = [];
      for await (const packet of new mb.EncodedPacketSink(video).packets()) times.push(packet.timestamp);
      times.sort((a, b) => a - b);
      const onGrid = times.every((time, index) => Math.abs(time - index / 30) <= slack);
      const videoDuration = await video.computeDuration();
      const audioDuration = audio === null ? null : await audio.computeDuration();
      const color = await video.getColorSpace();
      const shown = await shownGrays(video);
      const probe = sink.videoLatencyProbe;
      const latency = sink.videoEncodeLatencyMs;
      const reported = typeof probe?.mode === "string" && typeof probe.outcome === "string"
        && typeof probe.ms === "number"
        && sink.videoEncoderAcceleration === "no-preference"
        && latency.count === FRAMES && latency.max >= latency.mean;
      const ok = reported
        && (boxes.length === 0 || (boxes.includes("moov") && boxes.indexOf("moov") < boxes.indexOf("mdat")))
        && format === formats[container]
        && Object.entries(COLOR).every(([field, value]) => color[field] === value)
        && (shown === null || shown.every(({ wanted, rgb }) => rgb.every((level) => Math.abs(level - wanted) <= 4)))
        && video.codec === videoCodec
        && (audio?.codec ?? undefined) === audioCodec
        && times.length === FRAMES
        && onGrid
        && Math.abs(videoDuration - 1) <= 1 / 30 + slack
        && (audioDuration === null || Math.abs(audioDuration - 1) < 0.05);
      return {
        ok, format, boxes, color, shown, videoCodec: video.codec, audioCodec: audio?.codec ?? null, frames: times.length, onGrid,
        reported, latencyProbe: probe, encodeLatency: latency,
        videoDuration: Number(videoDuration.toFixed(4)),
        audioDuration: audioDuration === null ? null : Number(audioDuration.toFixed(4)),
      };
    } finally {
      input.dispose();
    }
  };
  const results = {
    webm: await exportOne("webm", "vp9", ["opus"]),
    "mkv-vp9": await exportOne("mkv", "vp9", ["opus"]),
    mkv: await exportOne("mkv", "avc", ["aac", "opus"]),
    mov: await exportOne("mov", "avc", ["aac"]),
    "mp4-avc": await exportOne("mp4", "avc", ["aac", "opus"]),
    "mp4-av1": await exportOne("mp4", "av1", ["opus"]),
  };
  let refused = null;
  try {
    new MediabunnySink({ container: "mov", durationSeconds: 1, audioCodec: "opus", audioBitrate: 128000, destination: { kind: "memory", maxBytes: 1 << 20 } });
  } catch (error) {
    refused = error instanceof RangeError ? error.message : String(error);
  }
  const ran = Object.values(results).filter((value) => typeof value !== "string");
  const ok = /** @type {{ ok?: boolean }} */ (results.webm).ok === true && ran.every((value) => value.ok) && refused !== null;
  report({ ok, results, refused });
}
`;
}

// WebCodecs does not report AAC priming (2112 frames on Chrome's macOS encoder), so mediabunny
// measures it and places it before zero, where edit lists or negative Matroska block times hide it.
export function exportAacPriming() {
  return `
const { audioEncoderSampleRate, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const { renderOfflineAudio } = await import("/packages/js/alpha2/dist/audio.js");
const mb = await import("mediabunny");
const shapes = [[48000, 2], [44100, 2], [48000, 1]];
const rateOf = (sampleRate, numberOfChannels) => typeof AudioEncoder === "undefined"
  ? null : audioEncoderSampleRate("aac", { sampleRate, numberOfChannels, bitrate: 128000 });
if ((await rateOf(48000, 2)) === null) {
  report({ skipped: "this browser has no AAC encoder", capability: "aac-encode" });
} else {
  const results = {};
  for (const [asked, channels] of shapes) {
    const rate = await rateOf(asked, channels);
    if (rate === null) continue;
    for (const container of /** @type {const} */ (["mp4", "mov", "mkv"])) {
      const sink = new MediabunnySink({
        container, durationSeconds: 1, audioCodec: "aac", audioBitrate: 128000,
        destination: { kind: "memory", maxBytes: 1 << 24 },
      });
      await renderOfflineAudio(BigInt(rate / 2), [1024], async (start, frames) => {
        const plane = new Float32Array(frames);
        for (let i = 0; i < frames; i += 1) plane[i] = 0.25 * Math.sin((2 * Math.PI * 997 * (Number(start) + i)) / rate);
        return { sourceId: "mix", startSample: start, generation: 0, sampleRate: rate, channels: Array.from({ length: channels }, () => plane.slice()) };
      }, sink);
      const input = new mb.Input({ source: new mb.BufferSource(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer), formats: mb.ALL_FORMATS });
      try {
        const track = await input.getPrimaryAudioTrack();
        const first = await track.getFirstTimestamp();
        let onset = null;
        for await (const sample of new mb.AudioSampleSink(track).samples()) {
          const plane = new Float32Array(sample.numberOfFrames);
          sample.copyTo(plane, { planeIndex: 0, format: "f32-planar" });
          const at = plane.findIndex((value) => Math.abs(value) > 0.05);
          sample.close();
          if (at >= 0) { onset = sample.timestamp + at / track.sampleRate; break; }
        }
        results[[container, rate, channels].join(" ")] = { ok: onset !== null && Math.abs(onset) < 0.001, onset, first };
      } finally {
        input.dispose();
      }
    }
  }
  report({ ok: Object.values(results).every((value) => value.ok), results });
}
`;
}

// The range, frame count and audio samples must match tests/golden/time-rules-corpus.json.
export function exportSchedule() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await gpuEngine(WebEffectRegistry);
const corpus = await (await fetch("/tests/golden/time-rules-corpus.json")).json();
const mismatches = [];
let checked = 0;
for (const sampleRate of [44100, 48000]) {
  engine.loadProject(JSON.stringify({
    schema_version: 1, id: "schedule", name: "Schedule",
    settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: sampleRate },
    sources: [], timeline: { tracks: [] },
  }));
  for (const c of corpus.exports.filter((c) => c.sampleRate === sampleRate)) {
    engine.beginExport(BigInt(c.start), BigInt(c.end), c.rate.num, c.rate.den, "h264");
    const progress = JSON.parse(engine.exportProgress());
    engine.endExport();
    checked++;
    const got = [progress.effectiveRange.startTicks, progress.effectiveRange.endTicks, progress.total, progress.audioWindow?.startSample, progress.audioWindow?.frames].join(" ");
    const want = [c.effectiveStart, c.effectiveEnd, c.total, c.audioStartSample, c.audioFrames].join(" ");
    if (got !== want) mismatches.push(c.rate.num + "/" + c.rate.den + " [" + c.start + ", " + c.end + ") at " + sampleRate + ": " + got + " != " + want);
  }
}
report({ ok: checked === corpus.exports.length && mismatches.length === 0, checked, mismatches: mismatches.slice(0, 5) });
`;
}

export function exportWaitingFrames() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(16, 16));
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "trim", name: "Trim",
  settings: { width: 16, height: 16, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "s", locator: "fixture://s", kind: "video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "c", source_id: "s", timeline_range: { start: 0, end: 120000 }, source_range: { start: 60000, end: 180000 },
  }] }] },
}));
const expected = [{ clipId: "c", readerId: null, sourceId: "s", mediaTimeTicks: "60000" }];
const named = (ticket) => ticket.kind === "waiting"
  && JSON.stringify(ticket.missingSources) === JSON.stringify(["s"])
  && JSON.stringify(ticket.missingFrames) === JSON.stringify(expected);
const at = engine.beginExportAt(0n, "h264");
engine.beginExport(0n, 4000n, 30, 1, "h264");
const frame = engine.beginExportFrame();
const promised = await engine.exportFrame();
engine.endExport();
const planes = new Uint8Array(16 * 16 + 2 * 8 * 8).fill(128);
engine.uploadYuvFrame("s", 60000n, "I420", 16, 16, planes, Uint32Array.from([0, 16, 256, 8, 320, 8]),
  Uint32Array.from([0, 0, 16, 16]), 16, 16,
  JSON.stringify({ primaries: "bt709", transfer: "bt709", matrix: "bt709", range: "limited", dynamic_range: "sdr" }),
  "left", 16, 16, 0, false);
const after = engine.beginExportAt(0n, "h264");
const rendered = after.kind === "rendered" ? (await after.readback).kind : after.kind;
report({
  ok: named(at) && named(frame) && named(promised) && rendered === "rendered",
  at, frame, promised, rendered,
});
`;
}

export function exportWorkingSet() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 48));
const pixels = new Uint8Array(64 * 48 * 4).fill(255);
const frameBytes = engine.uploadRgbaFrame("probe", 0n, 64, 48, pixels).retainedBytes;
engine.releaseSourceFrames("probe");
engine.setUploadedFrameBudget(frameBytes * 2.5);
const clip = (id, source) => ({ id, name: id, kind: "video", clips: [{
  id: "clip-" + id, source_id: source,
  timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
}] });
const load = (sources) => engine.loadProject(JSON.stringify({
  schema_version: 1, id: "set", name: "Set",
  settings: { width: 64, height: 48, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: sources.map(([id, kind]) => ({ id, locator: "fixture://" + id, kind })),
  timeline: { tracks: sources.map(([id]) => clip(id, id)) },
}));
const refusal = (upload) => {
  try { upload(); return null; } catch (error) {
    return { code: error.code, stage: error.failure?.stage, phase: error.failure?.phase, requestedBytes: error.failure?.requestedBytes, sources: error.failure?.sources };
  }
};
load([["a", "video"], ["b", "video"], ["c", "video"]]);
engine.beginExport(0n, 4000n, 30, 1, "h264");
const waiting = engine.beginExportFrame();
const fill = (frames) => frames.map((need) => refusal(() => engine.uploadRgbaFrame(need.sourceId, BigInt(need.mediaTimeTicks), 64, 48, pixels)));
const stateful = fill(waiting.missingFrames);
const heldStateful = engine.uploadedFrameBytes === BigInt(3 * frameBytes);
const drawnStateful = engine.beginExportFrame();
if (drawnStateful.kind === "rendered") await drawnStateful.readback;
engine.endExport();
engine.clearFrames();
const at = engine.beginExportAt(0n, "h264");
const stateless = fill(at.missingFrames);
const drawnStateless = engine.beginExportAt(0n, "h264");
if (drawnStateless.kind === "rendered") await drawnStateless.readback;
const drawn = (refused, ticket) => refused.length === 3 && refused.every((one) => one === null) && ticket.kind === "rendered";
engine.clearFrames();
load([["logo", "image"], ["v", "video"]]);
const logo = engine.uploadRgbaImage("logo", 64, 48, pixels).generation;
engine.beginExport(0n, 20000n, 30, 1, "h264");
const kept = [];
for (let frame = 0; frame < 5; frame++) {
  let ticket = engine.beginExportFrame();
  for (const need of ticket.kind === "waiting" ? ticket.missingFrames : [])
    engine.uploadRgbaFrame(need.sourceId, BigInt(need.mediaTimeTicks), 64, 48, pixels);
  if (ticket.kind === "waiting") ticket = engine.beginExportFrame();
  if (ticket.kind === "rendered") await ticket.readback;
  kept.push(ticket.kind === "rendered" && engine.holdsImage("logo", logo));
}
engine.endExport();
report({
  ok: waiting.kind === "waiting" && drawn(stateful, drawnStateful) && heldStateful && at.kind === "waiting" && drawn(stateless, drawnStateless) && kept.every(Boolean),
  frameBytes, stateful, stateless, heldStateful, kept,
});
`;
}

const layeredProject = `
const layered = (count, width, height) => JSON.stringify({
  schema_version: 1, id: "layered", name: "Layered",
  settings: { width, height, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: Array.from({ length: count }, (_, index) => ({ id: "s" + index, locator: "fixture://" + index, kind: index % 2 ? "image" : "video" })),
  timeline: { tracks: Array.from({ length: count }, (_, index) => ({ id: "t" + index, name: "T" + index, kind: "video", clips: [{
    id: "c" + index, source_id: "s" + index,
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
  }] })) },
});
`;

export function previewWorkingSet() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
${layeredProject}
const count = 17, width = 64, height = 48;
const pixels = new Uint8Array(width * height * 4).fill(255);
const run = async (engine) => {
  const one = engine.uploadRgbaFrame("probe", 0n, width, height, pixels).retainedBytes;
  engine.releaseSourceFrames("probe");
  engine.setUploadedFrameBudget(one * 2.5);
  engine.loadProject(layered(count, width, height));
  const missing = JSON.parse(engine.renderAt(0n)).missingFrames;
  for (const need of missing) {
    if (Number(need.sourceId.slice(1)) % 2) engine.uploadRgbaImage(need.sourceId, width, height, pixels);
    else engine.uploadRgbaFrame(need.sourceId, BigInt(need.mediaTimeTicks), width, height, pixels);
  }
  const held = Number(engine.uploadedFrameBytes) / one;
  const drawn = JSON.parse(engine.renderAt(0n));
  const again = JSON.parse(engine.renderAt(0n));
  engine.uploadRgbaFrame("after", 0n, width, height, pixels);
  const kept = Number(engine.uploadedFrameBytes) / one;
  engine.free();
  return { missing: missing.length, held, drawn: drawn.missingSources.length, again: again.missingSources.length, kept };
};
const rows = {
  gpu: await run(await WebEffectRegistry.createForCanvas(new OffscreenCanvas(width, height))),
  cpu: await run(WebEffectRegistry.createCpu(new OffscreenCanvas(width, height))),
};
report({
  ok: Object.values(rows).every((row) => row.missing === count && row.held === count && row.drawn === 0 && row.again === 0 && row.kept <= 2),
  rows,
});
`;
}

export function holdFrameRefusal() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
${layeredProject}
const run = (engine) => {
  engine.loadProject(layered(40, 8192, 8192));
  let refused = null;
  try { engine.holdFrame(0n); } catch (error) {
    refused = { code: error.code, message: error.message, ...error.failure };
  }
  engine.loadProject(layered(4, 640, 360));
  const needs = JSON.parse(engine.holdFrame(0n)).length;
  const uploaded = engine.uploadedFrameCount;
  engine.free();
  return { refused, needs, uploaded };
};
const rows = {
  gpu: run(await gpuEngine(WebEffectRegistry)),
  cpu: run(WebEffectRegistry.createCpu(new OffscreenCanvas(64, 48))),
};
report({
  ok: Object.values(rows).every(({ refused, needs, uploaded }) =>
    refused?.code === "RESOURCE_LIMIT" && refused.phase === "upload" && refused.stage === "working-set-over-budget"
    && refused.sources === 40 && refused.requestedBytes >= 40 * 8192 * 8192 * 4 && needs === 4 && uploaded === 0),
  rows,
});
`;
}

export function heldFrameOutlivesOtherFrames() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
${layeredProject}
const count = 6, width = 64, height = 48;
const AFTER_THE_CLIPS = 240000n;
const pixels = new Uint8Array(width * height * 4).fill(255);
const project = JSON.parse(layered(count, width, height));
for (const source of project.sources) source.kind = "video";
const run = (engine) => {
  const one = engine.uploadRgbaFrame("probe", 0n, width, height, pixels).retainedBytes;
  engine.releaseSourceFrames("probe");
  engine.setUploadedFrameBudget(one * 1.5);
  engine.loadProject(JSON.stringify(project));
  const upload = (need) => engine.uploadRgbaFrame(need.sourceId, BigInt(need.mediaTimeTicks), width, height, pixels);
  const heldPast = (others) => {
    engine.clearFrames();
    const needs = JSON.parse(engine.holdFrame(0n));
    needs.slice(0, 3).forEach(upload);
    const missing = others.map((time) => JSON.parse(engine.renderAt(time)).missingSources.length);
    needs.slice(3).forEach(upload);
    const kept = Number(engine.uploadedFrameBytes) / one;
    const drawn = count - JSON.parse(engine.renderAt(0n)).missingSources.length;
    engine.uploadRgbaFrame("after", 0n, width, height, pixels);
    return { missing, kept, drawn, afterDrawing: Number(engine.uploadedFrameBytes) / one };
  };
  const row = {
    alone: heldPast([]),
    pastAWholeFrame: heldPast([AFTER_THE_CLIPS]),
    pastAnIncompleteFrame: heldPast([60000n]),
    pastBoth: heldPast([60000n, AFTER_THE_CLIPS]),
  };
  engine.holdFrame(0n);
  const incomplete = JSON.parse(engine.renderAt(60000n)).missingFrames;
  incomplete.forEach(upload);
  const waited = JSON.parse(engine.renderAt(60000n)).missingSources.length;
  engine.free();
  return { ...row, waited };
};
const rows = {
  gpu: run(await WebEffectRegistry.createForCanvas(new OffscreenCanvas(width, height))),
  cpu: run(WebEffectRegistry.createCpu(new OffscreenCanvas(width, height))),
};
report({
  ok: Object.values(rows).every(({ waited, ...held }) => waited === 0
    && Object.values(held).every(({ kept, drawn, afterDrawing }) => kept === count && drawn === count && afterDrawing <= 1)
    && String(held.pastBoth.missing) === count + ",0"),
  rows,
});
`;
}

// Alpha is offered only where a real one-frame encode keeps it.
export function exportPixels() {
  return `
const { default: init, WebEffectRegistry } = await import("/packages/js/alpha2/wasm/alpha2_wasm.js");
await init();
const { canEncodePixels, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
const mb = await import("mediabunny");
const engine = await WebEffectRegistry.createForCanvas(new OffscreenCanvas(64, 32));
engine.loadProject(JSON.stringify({
  schema_version: 1, id: "pixels", name: "Pixels",
  settings: { width: 64, height: 32, frame_rate: { num: 30, den: 1 }, sample_rate: 48000,
    background: { red: 0.2, green: 0.4, blue: 0.8 } },
  sources: [{ id: "red", kind: "generated", generator: { type: "fill", paint: { type: "solid",
    color: { red: 1, green: 0.1, blue: 0.1, alpha: 1 } } } }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{ id: "c", source_id: "red",
    timeline_range: { start: 0, end: 120000 }, source_range: { start: 0, end: 120000 },
    visual: { scale: { mode: "constant", value: { x: 0.5, y: 1 } } } }] }] },
}));
const frameOf = async (pixels) => {
  const ticket = engine.beginExportAt(0n, "vp9", pixels);
  if (ticket.kind !== "rendered") throw new Error("the frame waits: " + JSON.stringify(ticket));
  return await ticket.readback;
};
const alpha = await frameOf("yuva420p");
const ten = await frameOf("yuv420p10le");
const at = (frame, plane, x, y, bytes) => {
  const { offset, stride } = frame.layout[plane];
  const index = offset + y * stride + x * bytes;
  return bytes === 1 ? frame.pixels[index] : frame.pixels[index] | (frame.pixels[index + 1] << 8);
};
const alphaOk = alpha.format === "I420A" && alpha.layout.length === 4
  && at(alpha, 3, 2, 16, 1) === 0 && at(alpha, 3, 32, 16, 1) === 255 && at(alpha, 0, 2, 16, 1) === 16;
const background = Math.round(64 + 876 * (0.2126 * 0.2 + 0.7152 * 0.4 + 0.0722 * 0.8));
const tenOk = ten.format === "I420P10" && Math.abs(at(ten, 0, 2, 16, 2) - background) <= 1;
const picture = { width: 64, height: 32, frameRate: { num: 30, den: 1 }, bitrate: 1000000 };
const probes = {
  vp9Alpha: await canEncodePixels("vp9", { bitDepth: 8, alpha: true }),
  vp9Ten: await canEncodePixels("vp9", { bitDepth: 10, alpha: false }, picture),
  av1Ten: await canEncodePixels("av1", { bitDepth: 10, alpha: false }, picture),
};
let encoded = null;
if (probes.vp9Ten) {
  const sink = new MediabunnySink({
    container: "webm", videoCodec: "vp9", videoBitDepth: 10, frameRate: { num: 30, den: 1 },
    videoSize: { width: 64, height: 32 },
    videoRateControl: { bitrate: 1000000, bitrateMode: "variable" },
    destination: { kind: "memory", maxBytes: 1 << 22 },
  });
  for (let index = 0; index < 3; index += 1) {
    const plane = await frameOf("yuv420p10le");
    const frame = new VideoFrame(plane.pixels, { format: plane.format, codedWidth: 64, codedHeight: 32,
      layout: plane.layout, timestamp: Math.round((index * 1e6) / 30), duration: Math.round(1e6 / 30),
      colorSpace: plane.colorSpace });
    await sink.videoTrack.writeVideo({ index: BigInt(index), timeTicks: BigInt(index * 4000), frame });
  }
  await sink.videoTrack.finish();
  const input = new mb.Input({ source: new mb.BufferSource(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer), formats: mb.ALL_FORMATS });
  try {
    const video = await input.getPrimaryVideoTrack();
    encoded = { codec: video.codec, codecString: await video.getCodecParameterString() };
  } finally {
    input.dispose();
  }
}
const encodedOk = encoded === null || (encoded.codec === "vp9"
  && encoded.codecString.split(".")[1] === "02" && encoded.codecString.split(".")[3] === "10");
report({ ok: alphaOk && tenOk && encodedOk, alphaOk, tenOk, probes, encoded,
  alphaFormat: alpha.format, tenFormat: ten.format });
`;
}

export function exportTenBitLevels() {
  return `
const { canEncodePixels, MediabunnySink, tenBitCodecString } = await import("/packages/js/alpha2/dist/mediabunny.js");
const mb = await import("mediabunny");
const levelOf = {
  vp9: (codec) => Number(codec.split(".")[2]) / 10,
  av1: (codec) => {
    const index = Number.parseInt(codec.split(".")[2], 10);
    return 2 + (index >> 2) + (index & 3) / 10;
  },
  hevc: (codec) => Number(codec.split(".")[3].slice(1)) / 30,
};
const results = [];
/** @type {ReadonlyArray<{ codec: "vp9" | "av1" | "hevc", width: number, height: number, minimum: number }>} */
const cases = [
  { codec: "vp9", width: 3840, height: 2160, minimum: 5 },
  { codec: "av1", width: 1920, height: 1080, minimum: 4 },
  { codec: "av1", width: 3840, height: 2160, minimum: 5 },
  { codec: "hevc", width: 3840, height: 2160, minimum: 5 },
];
for (const { codec, width, height, minimum } of cases) {
  const picture = { width, height, frameRate: { num: 30, den: 1 }, bitrate: 40000000 };
  const asked = tenBitCodecString(codec, picture);
  if (!(await canEncodePixels(codec, { bitDepth: 10, alpha: false }, picture))) {
    results.push({ codec, width, height, asked, skipped: "no 10-bit encoder at this size" });
    continue;
  }
  const sink = new MediabunnySink({
    container: "mp4", durationSeconds: 1, videoCodec: codec, videoBitDepth: 10, frameRate: { num: 30, den: 1 },
    videoSize: { width, height },
    videoRateControl: { bitrate: picture.bitrate, bitrateMode: "variable" },
    destination: { kind: "memory", maxBytes: 1 << 27 },
  });
  const pixels = new Uint16Array(width * height * 3 / 2).fill(512);
  for (let index = 0; index < 3; index += 1) {
    const frame = new VideoFrame(pixels, { format: /** @type {VideoPixelFormat} */ ("I420P10"), codedWidth: width, codedHeight: height,
      timestamp: Math.round((index * 1e6) / 30), duration: Math.round(1e6 / 30) });
    await sink.videoTrack.writeVideo({ index: BigInt(index), timeTicks: BigInt(index * 4000), frame });
  }
  await sink.videoTrack.finish();
  const input = new mb.Input({ source: new mb.BufferSource(/** @type {{ readonly buffer: ArrayBuffer }} */ (sink.output).buffer), formats: mb.ALL_FORMATS });
  try {
    const video = await input.getPrimaryVideoTrack();
    const written = await video.getCodecParameterString();
    const level = levelOf[codec](written);
    results.push({ codec, width, height, asked, written, level, holds: level >= minimum });
  } finally {
    input.dispose();
  }
}
if (results.every((result) => result.skipped !== undefined))
  skip("webcodecs-ten-bit-encode", "this browser encodes none of VP9, AV1 and HEVC at 10 bits", { results });
report({ ok: results.every((result) => result.skipped !== undefined || result.holds), results });
`;
}

// Past the SDK's stall timeouts (decoder 5 s, encoder 10 s), so wall-clock timers would fire.
export const FREEZE_MS = 20_000;

// Freezes the page once its title is "freeze-now", as Chrome freezes a background tab.
export async function freezeMidExport(cdp, sessionId) {
  for (;;) {
    const { result } = await cdp.send(
      "Runtime.evaluate",
      { expression: "document.title", returnByValue: true },
      sessionId,
    );
    const title = result?.value ?? "";
    if (title.startsWith("%7B") || title.startsWith("%7b")) return;
    if (title === "freeze-now") break;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  await cdp.send("Page.setWebLifecycleState", { state: "frozen" }, sessionId);
  await new Promise((resolve) => setTimeout(resolve, FREEZE_MS));
  await cdp.send("Page.setWebLifecycleState", { state: "active" }, sessionId);
}

// Frozen mid-export with work in flight, the export completes without a stall because the SDK's
// timeouts count active time.
export function exportSurvivesFrozenPage() {
  return `
const project = {
  schema_version: 1, id: "frozen", name: "Frozen page",
  settings: { width: 128, height: 96, frame_rate: { num: 30, den: 1 }, sample_rate: 48000 },
  sources: [{ id: "video", kind: "video", locator: "fixture://video" }],
  timeline: { tracks: [{ id: "v", name: "V", kind: "video", clips: [{
    id: "clip", source_id: "video",
    timeline_range: { start: 0, end: 240000 }, source_range: { start: 0, end: 240000 },
  }] }] },
};
const source = await (await fetch("/tests/corpus/h264-bt709-copy.mp4")).blob();
const { WorkerRenderBackend, WorkerExportBackend } = await import("/packages/js/alpha2/dist/worker.js");
const { Alpha2Exporter, exportToSink } = await import("/packages/js/alpha2/dist/exporter.js");
const { classifyBrowserFailure } = await import("/packages/js/alpha2/dist/export-failure.js");
const { canEncodeVideoTrack, MediabunnySink, MediabunnyVideoDecoder } = await import("/packages/js/alpha2/dist/mediabunny.js");
const headers = await loadHeaderReader();
const { decoderConsumerId } = await import("/packages/js/alpha2/dist/media.js");
/** @type {import("/packages/js/alpha2/dist/rate-control.js").VideoRateControl} */
const rateControl = { bitrate: 1_000_000, bitrateMode: "variable" };
const encoding = await canEncodeVideoTrack("avc", { width: 128, height: 96, frameRate: project.settings.frame_rate, rate: rateControl });
if (encoding === null) skip("webcodecs-video", "this browser has no H.264 encoder");
const origin = location.origin;
const worker = new Worker(URL.createObjectURL(new Blob([\`
import init, { WebEffectRegistry } from "\${origin}/packages/js/alpha2/wasm/alpha2_wasm.js";
import { createWasmRenderWorkerHost, installRenderWorker } from "\${origin}/packages/js/alpha2/dist/worker.js";
await init();
installRenderWorker(self, createWasmRenderWorkerHost(WebEffectRegistry, \${JSON.stringify(JSON.stringify(project))}, { renderer: "gpu" }));
self.postMessage({ type: "test-ready" });
\`], { type: "text/javascript" })), { type: "module" });
await new Promise((resolve, reject) => {
  worker.addEventListener("message", function ready(event) {
    if (event.data?.type === "test-ready") { worker.removeEventListener("message", ready); resolve(); }
  });
  worker.addEventListener("error", (event) => reject(new Error(event.message)), { once: true });
});
const backend = new WorkerRenderBackend(worker);
await backend.initialize(new OffscreenCanvas(64, 48));
const decoder = await MediabunnyVideoDecoder.open("video", source, headers);
let frozen = false;
document.addEventListener("freeze", () => (frozen = true));
const resumed = () =>
  new Promise((resolve) => {
    document.addEventListener("resume", resolve, { once: true });
    setTimeout(resolve, 30_000);
  });
let refills = 0;
const refill = async (waiting) => {
  for (const { clipId, readerId, sourceId, mediaTimeTicks } of waiting.missingFrames) {
    refills += 1;
    const decoding = decoder.refill({
      sourceId, mediaTimeTicks, reason: "prefetch", generation: 0, consumerId: decoderConsumerId(clipId, readerId),
    });
    if (refills === 10) {
      document.title = "freeze-now";
      await resumed();
    }
    await backend.uploadVideoFrame(await decoding);
  }
};
const exporter = new Alpha2Exporter(new WorkerExportBackend(backend, "h264"), { num: 30n, den: 1n }, 0n, 240000n);
const sink = new MediabunnySink({
  container: "mp4",
  durationSeconds: 2,
  videoCodec: "avc",
  videoRateControl: rateControl,
  ...(encoding.codecString === undefined ? {} : { videoCodecString: encoding.codecString }),
  frameRate: project.settings.frame_rate,
  destination: { kind: "memory", maxBytes: 1 << 26 },
});
const started = performance.now();
let result = null;
let failure = null;
try {
  result = await exportToSink(exporter, sink, refill);
} catch (error) {
  failure = classifyBrowserFailure(error, { phase: "render" });
} finally {
  decoder.close();
  backend.dispose();
}
if (!frozen) skip("page-freeze", "the driver did not freeze the page");
const softwareFallback = decoder.softwareFallback ?? null;
report({
  ok: failure === null && result?.frames === 60 && softwareFallback === null,
  frames: result?.frames ?? null,
  softwareFallback,
  wallMs: Math.round(performance.now() - started),
  failure: failure && { code: failure.code, stage: failure.stage ?? null, message: failure.message.slice(0, 300) },
});
`;
}

// A cancel that lands while `finish` is pending commits nothing to the OPFS file.
export function exportCancelDuringFinish() {
  return `
const { Alpha2Exporter, exportToSink } = await import("/packages/js/alpha2/dist/exporter.js");
const { WritableFileDestination } = await import("/packages/js/alpha2/dist/export-destination.js");
const { canEncodeVideoTrack, MediabunnySink } = await import("/packages/js/alpha2/dist/mediabunny.js");
/** @type {import("/packages/js/alpha2/dist/rate-control.js").VideoRateControl} */
const rate = { bitrate: 1_000_000, bitrateMode: "variable" };
const frameRate = { num: 30, den: 1 };
const encoding = await canEncodeVideoTrack("avc", { width: 128, height: 96, frameRate, rate });
if (encoding === null) skip("webcodecs-video", "this browser has no H.264 encoder");
const root = await navigator.storage.getDirectory().catch((error) => {
  if (error?.name !== "UnknownError") throw error;
  return skip("opfs-writable", "this browser's origin storage does not open: " + error.message);
});
if (typeof FileSystemFileHandle.prototype.createWritable !== "function")
  skip("opfs-writable", "this browser has no writable OPFS file stream on the page");
const exportOnce = async (name, cancel) => {
  await root.removeEntry(name).catch(() => {});
  const handle = await root.getFileHandle(name, { create: true });
  const sink = new MediabunnySink({
    container: "mp4",
    durationSeconds: 1,
    videoCodec: "avc",
    videoRateControl: rate,
    ...(encoding.codecString === undefined ? {} : { videoCodecString: encoding.codecString }),
    frameRate,
    destination: { kind: "stream", writable: new WritableFileDestination(
      /** @type {import("/packages/js/alpha2/dist/export-destination.js").PositionalFile} */ (await handle.createWritable()),
    ).writable },
  });
  let index = 0;
  /** @type {import("/packages/js/alpha2/dist/exporter.js").ExportBackend} */
  const backend = {
    begin: async () => {
      // Memory-backed frames: some GPU processes restart while encoding canvas-backed ones.
      const pixels = new Uint8Array(128 * 96 * 4).fill((index * 20) & 255);
      const frame = new VideoFrame(pixels, { format: "RGBA", codedWidth: 128, codedHeight: 96, timestamp: Math.round((index * 1e6) / 30) });
      index += 1;
      return { kind: "rendered", retainedBytes: 128 * 96 * 4, readback: Promise.resolve(frame) };
    },
    isDeviceLost: () => false,
    abort() {},
  };
  const controller = new AbortController();
  const wrapped = {
    writeVideo: (frame) => sink.writeVideo(frame),
    finish: () => {
      const finishing = sink.finish();
      if (cancel) controller.abort();
      return finishing;
    },
    abort: (reason) => sink.abort(reason),
  };
  let outcome;
  try {
    await exportToSink(new Alpha2Exporter(backend, { num: 30n, den: 1n }, 0n, 40_000n), wrapped, async () => {}, { signal: controller.signal });
    outcome = "finished";
  } catch (error) {
    outcome = error?.name + ":" + (error?.code ?? "");
  }
  // A late finalize must not commit the file after the export rejected.
  await new Promise((resolve) => setTimeout(resolve, 500));
  const size = (await (await root.getFileHandle(name)).getFile()).size;
  await root.removeEntry(name).catch(() => {});
  return { outcome, size, output: sink.output };
};
const cancelled = await exportOnce("alpha2-cancel-during-finish.mp4", true);
const finished = await exportOnce("alpha2-finished.mp4", false);
report({
  ok: cancelled.outcome === "ExportAbortedError:cancelled" && cancelled.size === 0 && cancelled.output === null
    && finished.outcome === "finished" && finished.size > 0,
  cancelled, finished,
});
`;
}
