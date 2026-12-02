import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import test from "node:test";

import {
  EXPORT_CONTAINERS,
  ExportFormatError,
  containerFromAudioOnlyExtension,
  containerFromExtension,
  containerPolicy,
  defaultVideoCodec,
  isPcmAudioCodec,
  offeredAudioCodecs,
  resolveEngineExportFormat,
  resolveExportFormat,
  resolvePixels,
} from "../dist/containers.js";

const corpus = JSON.parse(
  readFileSync(
    resolve(
      import.meta.dirname,
      "../../../../tests/cases/export-container-corpus.json",
    ),
    "utf8",
  ),
);

const browserCodec = (codec) => (codec === "h264" ? "avc" : codec);
const engineCodec = (codec) => (codec === "avc" ? "h264" : codec);

test("the container policy matches the shared corpus", () => {
  assert.deepEqual(
    EXPORT_CONTAINERS.map((policy) => policy.id),
    corpus.containers.map((entry) => entry.id),
  );
  for (const entry of corpus.containers) {
    const policy = containerPolicy(entry.id);
    assert.deepEqual(policy.extensions, entry.extensions);
    assert.deepEqual(policy.audioOnlyExtensions, entry.audioOnlyExtensions);
    assert.equal(policy.mimeType, entry.mime);
    assert.equal(policy.audioMimeType, entry.audioMime);
    assert.deepEqual(policy.video, entry.video);
    assert.deepEqual(policy.audio, entry.audio);
    assert.equal(policy.video[0] ?? null, entry.defaultVideoCodec);
    assert.equal(policy.audio[0], entry.defaultAudioCodec);
    if (entry.defaultVideoCodec === null)
      assert.throws(() => defaultVideoCodec(entry.id), {
        name: "ExportFormatError",
        reason: "video-not-offered",
      });
    else
      assert.equal(
        engineCodec(defaultVideoCodec(entry.id)),
        entry.defaultVideoCodec,
      );
    assert.deepEqual(offeredAudioCodecs(entry.id), entry.audio);
    for (const codec of entry.audio)
      assert.equal(isPcmAudioCodec(codec), entry.id === "wav");
  }
});

test("every resolve case matches the shared corpus", () => {
  for (const entry of corpus.resolve) {
    const request = {
      ...(entry.container === null ? {} : { container: entry.container }),
      ...(entry.extension === null ? {} : { extension: entry.extension }),
      ...(entry.video === null
        ? {}
        : { videoCodec: browserCodec(entry.video) }),
      ...(entry.audio === null ? {} : { audioCodec: entry.audio }),
      ...(entry.includeVideo === undefined
        ? {}
        : { includeVideo: entry.includeVideo }),
      ...(entry.includeAudio === undefined
        ? {}
        : { includeAudio: entry.includeAudio }),
    };
    if (entry.ok) {
      const format = resolveExportFormat(request);
      assert.deepEqual(
        [
          format.container,
          format.videoCodec === null ? null : engineCodec(format.videoCodec),
          format.audioCodec,
        ],
        entry.ok,
        JSON.stringify(entry),
      );
    } else {
      assert.throws(
        () => resolveExportFormat(request),
        (error) =>
          error instanceof ExportFormatError &&
          error instanceof RangeError &&
          error.reason === entry.error,
        JSON.stringify(entry),
      );
    }
  }
});

test("every resolve case matches the shared corpus in the engine's spelling", () => {
  for (const entry of corpus.resolve) {
    const request = Object.fromEntries(
      [
        ["container", entry.container],
        ["extension", entry.extension],
        ["videoCodec", entry.video],
        ["audioCodec", entry.audio],
        ["includeVideo", entry.includeVideo ?? null],
        ["includeAudio", entry.includeAudio ?? null],
      ].filter(([, value]) => value !== null),
    );
    if (entry.ok) {
      const format = resolveEngineExportFormat(request);
      assert.deepEqual(
        [format.container, format.videoCodec, format.audioCodec],
        entry.ok,
        JSON.stringify(entry),
      );
    } else {
      assert.throws(
        () => resolveEngineExportFormat(request),
        (error) =>
          error instanceof ExportFormatError && error.reason === entry.error,
        JSON.stringify(entry),
      );
    }
  }
  assert.equal(
    resolveEngineExportFormat({ container: "mov", videoCodec: "mpeg4-part2" })
      .videoCodec,
    "mpeg4-part2",
  );
});

test("extensions name containers case-insensitively", () => {
  assert.equal(containerFromExtension("MOV"), "mov");
  assert.equal(containerFromExtension("Webm"), "webm");
  assert.equal(containerFromExtension(""), undefined);
  assert.equal(containerFromExtension("mp4.partial"), undefined);
  assert.throws(() => containerPolicy("matroska"), {
    name: "ExportFormatError",
    message:
      'unknown container "matroska"; expected one of mp4, mov, mkv, webm, wav',
  });
});

test("m4a is accepted only without video", () => {
  assert.equal(containerFromExtension("m4a"), undefined);
  assert.equal(containerFromAudioOnlyExtension("M4A"), "mp4");
  assert.equal(containerFromAudioOnlyExtension("mp4"), undefined);
  assert.deepEqual(
    resolveEngineExportFormat({ extension: "m4a", includeVideo: false }),
    { container: "mp4", videoCodec: null, audioCodec: "aac" },
  );
  assert.throws(() => resolveEngineExportFormat({ extension: "m4a" }), {
    reason: "audio-only-extension",
    message:
      '".m4a" names a mp4 output without video; a mp4 output with video ends in .mp4, .m4v',
  });
  assert.throws(
    () =>
      resolveEngineExportFormat({
        container: "mp4",
        extension: "mka",
        includeVideo: false,
      }),
    { message: 'a mp4 output must end in .mp4, .m4v, .m4a, not ".mka"' },
  );
});

test("an output without video is refused what only video takes", () => {
  const refusals = [
    [
      { extension: "wav" },
      "video-not-offered",
      "wav holds sound only; it takes an output without video",
    ],
    [
      { extension: "mkv", videoCodec: "hevc", includeVideo: false },
      "video-codec-without-video",
      "video codec hevc was named for an output without video",
    ],
    [
      { includeVideo: false, includeAudio: false },
      "no-streams",
      "an output without video and without audio holds nothing",
    ],
    [
      { extension: "ogg", includeVideo: false },
      "unknown-extension",
      'the output extension ".ogg" names no container; use one of .mp4, .m4v, .m4a, .mov, .mkv, .webm, .wav',
    ],
    [
      { extension: "avi" },
      "unknown-extension",
      'the output extension ".avi" names no container; use one of .mp4, .m4v, .mov, .mkv, .webm',
    ],
    [
      { extension: "wav", audioCodec: "opus", includeVideo: false },
      "audio-codec-not-offered",
      "wav does not offer audio codec opus; it offers pcm-f32, pcm-s24, pcm-s16",
    ],
    [
      { audioCodec: "mp3" },
      "unknown-audio-codec",
      'unknown audio codec "mp3"; expected one of aac, opus, pcm-f32, pcm-s24, pcm-s16',
    ],
  ];
  for (const [request, reason, message] of refusals)
    assert.throws(
      () => resolveEngineExportFormat(request),
      { name: "ExportFormatError", reason, message },
      JSON.stringify(request),
    );
  assert.deepEqual(
    resolveExportFormat({
      container: "wav",
      audioCodec: "pcm-s16",
      includeVideo: false,
    }),
    { container: "wav", videoCodec: null, audioCodec: "pcm-s16" },
  );
});

test("refusals name what the container offers", () => {
  assert.throws(
    () => resolveExportFormat({ container: "webm", videoCodec: "avc" }),
    { message: "webm does not offer video codec h264; it offers vp9, av1" },
  );
  assert.throws(
    () => resolveExportFormat({ container: "mov", audioCodec: "opus" }),
    { message: "mov does not offer audio codec opus; it offers aac" },
  );
});

test("the pixel policy matches the shared corpus", () => {
  for (const entry of corpus.pixels) {
    const request = {
      ...(entry.bitDepth === null ? {} : { bitDepth: entry.bitDepth }),
      alpha: entry.alpha,
    };
    if (entry.ok !== undefined) {
      assert.equal(
        resolvePixels(entry.codec, entry.container, request).format,
        entry.ok,
        JSON.stringify(entry),
      );
    } else {
      assert.throws(
        () => resolvePixels(entry.codec, entry.container, request),
        (error) =>
          error instanceof ExportFormatError && error.reason === entry.error,
        JSON.stringify(entry),
      );
    }
  }
});
