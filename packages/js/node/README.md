# @alpha2-sh/node

A Node.js client for `alpha2-host`, the native alpha2 renderer: it exports alpha2 projects to MP4, MOV, Matroska or WebM files, or their sound alone to one of those or to WAVE, from Node.js or an Electron main process, with FFmpeg for decoding and encoding and the GPU for rendering.

## Install

```sh
npm install @alpha2-sh/node
```

The package does not include `alpha2-host`. Download it for this package's version and platform:

```sh
npx @alpha2-sh/node install
```

This fetches the platform's `bundled` [native archive](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md) from the [GitHub release](https://github.com/alpha2-sh/alpha2/releases) of the same version, checks it against the SHA-256 this package pins for it (the published package carries the SHA-256 of every archive of its version, so a mirror cannot substitute one; a source checkout checks against the release's `checksums.sha256` instead; the result's `verifiedBy` says which), and unpacks it into the cache: `ALPHA2_HOST_CACHE_DIR` when it is set, else `alpha2` in `$XDG_CACHE_HOME` or `~/.cache` on Linux, `~/Library/Caches` on macOS and `%LOCALAPPDATA%` on Windows. `--force` downloads again, and `installHost(options)` does the same from code. Downloads go through `HTTPS_PROXY` (`HTTP_PROXY` for an `http:` mirror, with `NO_PROXY` exceptions) and trust the system's certificate store as well as Node's own roots, so a proxy that inspects TLS works once its root certificate is in the system store (or in `NODE_EXTRA_CA_CERTS`). `ALPHA2_HOST_DOWNLOAD_URL` (or the `downloadUrl` option) names a mirror laid out like `https://github.com/alpha2-sh/alpha2/releases/download`. Archives are published for `linux-x64`, `linux-arm64` (glibc 2.35 or later; musl systems such as Alpine are refused), `macos-arm64` (also used by an x64 Node under Rosetta) and `win-x64` (not Windows on ARM). To use a system FFmpeg 8, build the host from source (`cargo install alpha2-host`) and set `ALPHA2_HOST_PATH`.

The client looks for `alpha2-host` (`alpha2-host.exe` on Windows) in this order:

1. the `hostPath` option;
2. the `ALPHA2_HOST_PATH` environment variable (a relative path is relative to the `cwd` option, else the working directory);
3. in Electron, `process.resourcesPath/bin/`, then `process.resourcesPath/`;
4. this package's own `bin/` directory;
5. the archive of this package's version in the cache (the `cacheDirectory` option, else the directory above);
6. the directories on `PATH`.

When none has it, the client throws an `Alpha2HostError` with code `HOST_NOT_FOUND`. `installHost` rejects with an `Alpha2HostInstallError` instead, whose `code` is `UNSUPPORTED_PLATFORM`, `DOWNLOAD_FAILED`, `CHECKSUM_MISMATCH`, `EXTRACT_FAILED` or `ABORTED`.

Node.js 22.21 or later (24.5 or later on Node 24).

## Export a project

```js
import { Alpha2NodeClient } from "@alpha2-sh/node";

const client = new Alpha2NodeClient(); // finds the host `npx @alpha2-sh/node install` put in the cache
const output = await client.exportProject({
  project, // an alpha2 project document
  assets: { "image-1": "/media/image.png" }, // the file of each source
  startTicks: 0,
  endTicks: 120_000, // ticks: 120,000 a second
  frameRate: { num: 30, den: 1 },
  videoQuality: "high",
  output: "/exports/tutorial.mp4",
  onProgress: ({ phase, completed, total }) => console.log(phase, completed, total),
});
```

Exports run in `alpha2-host` processes that the client keeps between requests (see [Concurrency](#concurrency)). The project is checked with `validateProject` from `alpha2/project` before it is sent to a host; an invalid one is refused with an `Alpha2ProjectValidationError` listing the problems. An existing output is refused unless the request sets `overwrite: true`, and an output that is one of the request's inputs is always refused: the host writes `<stem>.a2partial.<ext>` beside it and moves it into place when it is complete. A finished file that cannot be moved there is kept beside it, and the error (`OUTPUT_PUBLISH_FAILED`) names it in `keptPath`. `exportProject` resolves with the output path once the file is complete; `onResult` receives what the host reports about the export (frames, encoder, rate control, timing, which media each source read). `startTicks`, `endTicks` and `frameRate` are required. `onProgress` receives `{ phase, completed, total }`; when the export starts over (the host moved a GPU-resident export to the readback path, or the client reran it with software decode after a hardware decoder stalled), the first report of the new run carries `restarted: true`, and only such a report sets `completed` back to 0.

The request's fields are typed and described in `ExportProjectRequest`; the [host protocol](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md) lists them with their defaults. Among them: `container` (`mp4`, `mov`, `mkv`, `webm`, or `wav` for sound alone; by default the one the output's extension names), `videoCodec` and `audioCodec` (by default the container's: `h264` and `aac`, or `vp9` and `opus` for WebM; `hevc`, `av1`, `mpeg4-part2` and `prores` (MOV) are the other video codecs, and each container offers only some, as `encode.containers` lists), `alpha` and `bitDepth` (transparency with VP9 in WebM or ProRes 4444, and 10-bit pictures), `videoQuality` and `audioQuality` (a level, `very-low` to `very-high`, `high` by default, which the host turns into a rate for the codec, size and frame rate, or an explicit bitrate), `includeAudio`, `loudness`, `fonts`, `effectAssets`, `proxies` with `media: "proxies"`, `renderCache` and `memory`.

`includeVideo: false` writes the mix alone (`AudioExportProjectRequest`): the only stream of an MP4 (`.mp4` or `.m4a`), MOV, Matroska or WebM file, or PCM in a WAVE file (`pcm-f32` by default, `pcm-s24` or `pcm-s16` as `audioCodec`), over the range the same request covers with video. The host opens no renderer, GPU device or video encoder for it, so it runs on a machine without a GPU; `videoCodec`, `alpha`, `bitDepth` and `videoEncoder` are refused with it, progress has the phase `samples`, and `onResult` receives a `NativeAudioExportResult`. `stems`, with or without video, writes up to 32 further audio files, each the signal of one track or bus read before the master:

```js
await client.exportProject({
  project,
  assets: { voice: "/media/voice.wav", music: "/media/music.flac" },
  startTicks: 0,
  endTicks: 1_200_000,
  frameRate: { num: 30, den: 1 },
  includeVideo: false,
  output: "/exports/mix.wav",
  stems: [{ node: { bus: "music" }, output: "/exports/music.wav" }], // tap: "pre_fader" reads before the fader
  onResult: ({ audioFrames, stems }) => console.log(audioFrames, stems.map((stem) => stem.output)),
});
```

## Capabilities

`client.getCapabilities()` reports what the host can decode and encode, and `encode.containers` which codecs each container offers. An MP4, MOV or Matroska export without `videoCodec` gets H.264, and a host that cannot encode it refuses the export instead of writing another codec. A host encodes H.264 either with an encoder listed in `encode.video` or through its GPU-resident path, `encode.gpuOutputPath`, whose encoder takes frames on the GPU only (`h264_vulkan` on Linux, `h264_d3d12va` on Windows) and so is not in `encode.video`. `encode.h264` sums this up: `available` (every export can), `gpu-only` (only exports the GPU-resident path takes) or `unavailable`, with a `reason` and a `remedy`:

```js
const { encode } = (await client.getCapabilities()).capabilities;
if (encode.h264.status !== "available") console.warn(encode.h264.reason, encode.h264.remedy);
```

The first `getCapabilities` call for a host environment (decode mode, renderer and environment variables) asks a host; calls made while it runs share it, and its answer serves later calls for that environment.

`videoDecode` (`software`, `auto`, `hardware-required`) chooses how the host decodes video, as a client option or per export; by default the host decides, which is `auto`. Under `auto`, an export whose hardware decoder stalls runs once more decoding in software.

`renderer` (`auto`, `gpu`, `cpu`) chooses what draws the frames, as a client option or per export; unset, the host reads `ALPHA2_RENDERER`, else uses `auto`. `auto` renders on a hardware GPU when there is one and on the CPU otherwise, never on a software GPU adapter (lavapipe, llvmpipe, WARP, SwiftShader); `gpu` renders on a hardware adapter, or on a software one only when `ALPHA2_GPU_ADAPTER` pins it, and fails with `GPU_INIT_FAILED` otherwise; `cpu` opens no graphics driver. Results and capabilities report `renderer` (`gpu` or `cpu`), `rendererReason` (why the host renders on the CPU), `softwareAdapter` (a pinned software adapter renders) and, on the CPU, `rendererThreads`; `capabilities.features` has `renderer.gpu`, `renderer.cpu` and `effects.runtime`. A runtime WGSL effect cannot run on the CPU renderer: such an export fails with `EFFECT_ERROR`.

## Extract data

`client.extract(request, extractor)` runs an extractor of your own over a source or the timeline and resolves with the data sets it made, ready to put in `project.data`. The host decodes and presents the input and calls the extractor step by step; every value it emits is validated as the project validates data:

```js
const { dataSets } = await client.extract(
  {
    project,
    assets: { interview: "interview.mp4" },
    request: {
      extractor: "com.example.brightness",
      version: 1,
      input: { from: "source", source_id: "interview", range: { start: 0, end: 600_000 }, size: 64 },
      outputs: { level: "interview-brightness" },
    },
  },
  {
    describe: () => ({
      id: "com.example.brightness",
      version: 1,
      input: { media: "video", from: ["source"], format: "luma8" },
      outputs: [{ name: "level", kind: "scalars", channels: ["y"] }],
    }),
    video(frame, out) {
      const sum = frame.data.reduce((total, value) => total + value, 0);
      out.sample("level", frame.time, [sum / frame.data.length / 255]);
    },
  },
);
```

`begin`, `pass`, `audio` and `end` are the other steps; any may return a promise. `request.params` is checked against the descriptor's `params_schema` first. Output the project would refuse fails with `INVALID_EMIT`, a step that throws with `EXTRACTOR_FAILED`, and a step slower than the host's `--extract-step-timeout` with `EXTRACTOR_TIMEOUT`. `signal` and `onProgress` work as for exports. An extraction's progress has `stage` (`begin`, `pass` or `end`), `pass`, `completed`, `total` (`null` for source frames) and `covered` of `span` ticks.

A [plugin](../../../docs/plugin-abi.md) runs inside the host instead: pass `plugin: { manifest, sha256 }` in the request and no extractor. The host fetches the manifest (an `https:` URL or a path), checks every file against its pinned SHA-256 and runs the wasm artifact sandboxed. The client option `plugins` decides what its hosts allow: `mode` (`off`, `wasm` by default, or `native`), `origins` (`"none"` or the `https:` origins manifests and files may come from), `root` (the directory local manifests must lie under, or `"none"`), `isolation` (`process` by default: a native artifact runs in a worker process per run, so a crash or a hang fails the request and not the host; or `in-process`) and `resourceRoot` (where files a request supplies may lie: `"none"` by default, `"any"` or a directory). Only under `mode: "native"` does a request's `allowNative: true` let a native artifact run, with the host's rights. A plugin whose manifest declares resource slots takes the user's own files, such as a model already on disk, through `plugin.supplied`, slot name to path (relative paths resolve against the working directory); the data records the files it read by name and SHA-256 in `made_by.plugin.supplied`. A plugin that is refused, does not load, traps or runs past its limits fails with a `PLUGIN_*` code, and `error.details` carries what the host sent with it, such as `{ slot, reason }` for `PLUGIN_RESOURCE_INVALID`.

An `https:` URL in `assets` or `resources` is read by range by the host, which must be allowed to: the client option `remoteMedia: { origins: ["https://media.example"] }` passes `--media-origins` to every host it starts (`"none"` by default), and `privateAddresses: "allow"` lets it reach a loopback or private address. Such values, and `http:` ones the host refuses, are sent unchanged; every other value is a path resolved against the working directory. A remote read that fails has a `MEDIA_*` code ([Remote media](../../../docs/host-protocol.md#remote-media)).

## Apply data with edit operations

`client.edit(project, edit)` runs one of the engine's edit operations in the host, without a GPU, and resolves with `{ project, projectJson, report }`. `remove_ranges` drops ranges (silences from an extractor, or a list on a source or the timeline) and closes the gaps, `split_at` cuts at times, and `bake` turns data bindings into keyframes and words into cues:

```js
const { project: tight } = await client.edit(project, {
  op: "remove_ranges",
  ranges: { data: "interview-silence" },
  target: { track: "v1" },
  padding: 12_000,
});
```

Kept moments render as before for clip picture and sound, clip keyframes, captions, timeline-anchored data and track, bus and master automation, a matte or a binding read through another clip follows the part beside it or the edit is refused (`matte_source`, `read_through`), and `projectJson` is the same bytes on every surface. The host protocol lists what is not exact in this release. A refusal rejects with `INVALID_INPUT`, whose `refusal` names why (`unknown_data`, `empty_target`, ...). [The host protocol](../../../docs/host-protocol.md#edit) lists the fields.

## Diagnose documents

`client.diagnose({ document, text, options })` reports every problem in a project, compose spec, template or plugin manifest, in the host and without a GPU: the same report as `diagnoseProject` in `alpha2`, with a `code`, `path`, `span`, `message`, `help` and `fixes` per problem, and the engine's verdict in `valid`. `text` need not be JSON. `options` takes `fix`, `text`, `excerpt` and `limit`, and for a spec `facts`, `templates` and `theme`; `fonts` lists a spec's font files. A document with problems resolves.

`alpha2-node diagnose FILE` prints the same report as text and exits 1 when the document has an error: `--kind` names the document kind (taken from the document otherwise), `--fix` applies the fixes that cannot change its meaning, `--output PATH` writes the fixed document, and `--json` prints the report as JSON.

## Software H.264 (OpenH264)

Where no hardware H.264 encoder is available, `alpha2-host` can encode H.264 in software with Cisco's OpenH264 library, which it loads at run time. Neither this package nor the native archives include that library, and nothing downloads it unless you ask: Cisco's patent licence covers its binary only when the user fetches it from Cisco.

```sh
npx @alpha2-sh/node install --openh264
```

This downloads Cisco's OpenH264 2.7.0 binary for the platform from `https://ciscobinary.openh264.org`, checks the download and the library in it against their SHA-256s, and puts the library in the cache beside the host archives, in `openh264-2.7.0-<target>/`, where `alpha2-host` finds it. It installs only the library, not `alpha2-host`. `--force` downloads again, `installOpenH264(options)` does the same from code, and `ALPHA2_OPENH264_DOWNLOAD_URL` (or the `downloadUrl` option) names a mirror. A client made with `cacheDirectory` gives its hosts that directory, so they find a library installed there. After `installOpenH264` downloads, the clients of this process start new hosts and probe capabilities again; an install made by another process is not seen by a running client. Every run prints Cisco's notice:

```text
OpenH264 Video Codec provided by Cisco Systems, Inc.
```

The library is Cisco's binary, under [Cisco's terms](https://www.openh264.org/BINARY_LICENSE.txt). Set `ALPHA2_OPENH264=0` to keep `alpha2-host` from using it. `encode.openh264` in the capabilities says whether the host loaded it, and an export that used it names it as `videoEncoder: "openh264"` with `videoEncoderLibrary`.

## Errors

Every rejection is an `Alpha2HostError` with a `code`, the protocol's error codes and the client's own (`HOST_NOT_FOUND`, `HOST_EXITED`, `HOST_OOM_KILLED` (a host the kernel's out-of-memory killer ended, on Linux), `HOST_LOAD_FAILED`, `HOST_START_TIMEOUT`, `HOST_QUARANTINED`, `HOST_BLOCKED`, `HOST_VERSION_MISMATCH` (a host of another alpha2 release, which is ended at once), `ABORTED`, and others). Its `failure` classifies it for a retry policy (`alpha2/export-failure`, `alpha2/export-retry`): the step and frame it failed at, and whether it is evidence of a lost device, running out of memory or bad input. `stderr` holds the end of the host's standard error. Subclasses:

- `Alpha2ProjectValidationError`: the project is invalid (`problems`).
- `Alpha2ConformError`: the media is not ready, so nothing was rendered (`report` says, per source, what is missing, offline or not the media the project recorded). `client.conform({ project, assets })` asks the same question without exporting.
- `Alpha2GpuInitializationError`: the host could not create its GPU device (only with `renderer: "gpu"`).
- `Alpha2AbortError`: the request's `signal` aborted it.

A host that does not report that it is ready within `hostStartTimeoutMs` (a client option, 30 000 by default, `Infinity` to wait forever) is killed and the request fails with `HOST_START_TIMEOUT`: something held it before it ran, a Gatekeeper check on macOS, or an antivirus scan or an App Control policy on Windows. On macOS a host whose files carry the quarantine attribute of a browser download, and which Gatekeeper does not accept, is refused before it starts with `HOST_QUARANTINED`, whose message names the `xattr -dr com.apple.quarantine` command that clears it. A host Windows refuses by policy (Smart App Control, App Control, AppLocker) is `HOST_BLOCKED`, and a Linux host whose program interpreter is missing (a glibc build on musl, such as Alpine) or whose glibc is too old is `HOST_LOAD_FAILED`; no retry mends any of the three.

## Cancelling

`signal` (an `AbortSignal`) cancels an export. The client sends the host a `cancel`, which stops the export, removes its partial file and answers; `exportProject` then rejects with `Alpha2AbortError`, and the host serves later requests. A host that does not answer within 5 seconds is ended, and the request rejects once it has exited. The host also watches the process that started it: when that process dies, the host cancels its export and exits.

## Stills

`client.still({ project, assets, time, output })` renders one frame to a PNG, the frame an export draws at that time (the frame of the project's grid that holds it, `stills[0].frameTime` in the result), without encoding a video; `client.stills({ ..., stills: [{ time, output }, ...] })` renders up to 256 with one host. `time` is in ticks. A still without an `output` writes no file: its entry in the result has `output: null` and the PNG's bytes as `png`, a `Uint8Array`.

## Concurrency

`concurrency` (default 1) is how many host processes a client runs at once, and so how many exports share the GPU. Each host runs one request at a time and is kept for the next one. A host reads its environment when it starts, so it serves only requests that would start a host with the same environment: the same `videoDecode`, `renderer` and environment variables (`process.env` when the request is made). A request for another environment gets a host of its own, and at the limit an idle host of another environment is ended to make room. Other requests wait for a host to come free.

A host decides when a new process would serve better, for example once its memory has grown, and reports that it is draining. The client sends no more requests to a draining host or one that has exited, and starts a new host when it needs one. A request the host turned away while draining (`HOST_RETIRING`) goes to another host. A request whose host exits while running it fails and is not sent again, since only the caller knows whether running an export again is safe.

Idle hosts do not keep Node.js running. `await client.close()` ends a client's hosts; later requests start new ones. The module-level `exportProject(request, options)`, `still`, `stills` and `getCapabilities(options)` share one client, and its hosts, per host binary, `concurrency`, `hostStartTimeoutMs` and `cacheDirectory`.

## Releases

This package and `alpha2-host` work together only when they are the same release, and so do the other alpha2 packages; before 1.0 no release is compatible with another. The client refuses a host of another release, or one that names none, with `HOST_VERSION_MISMATCH` and ends it. An application whose parts update separately (a desktop shell and the web code it loads, a server and its workers) keeps them in step by installing and starting the host of this package's own release: `npx @alpha2-sh/node install` puts it in a directory of the cache named for the release, beside the hosts of other releases, and the client starts that one unless `hostPath` or `ALPHA2_HOST_PATH` names another. `getCapabilities()` reports the host's `release` and `projectSchemaVersion` in `capabilities`. Documents are checked against the running release: every object of the project format refuses fields it does not know, `schema_version` stays `1` until 1.0, and no release converts the documents of another, so a document written for one release can be refused by the next with `INVALID_INPUT` naming the field. Each release's CHANGELOG marks what it breaks. [The host protocol](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases) states the rule for clients in other languages.

## Electron

Ship the archive's `bin/` and `lib/` outside the ASAR archive, for example as `bin/` and `lib/` in the application's resources directory (`process.resourcesPath`), where the client finds the host in an Electron main process. A host path inside `app.asar` is read from `app.asar.unpacked` instead.

## License

MIT, copyright Alpha2 contributors. The native archive's FFmpeg is under the LGPL; see [native archives](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md).
