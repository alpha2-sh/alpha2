# @alpha2-sh/node

A Node.js client for `alpha2-host`, the native alpha2 renderer: it exports alpha2 projects to MP4, MOV, Matroska or WebM files, or their sound alone to one of those or to WAVE, from Node.js or an Electron main process, with FFmpeg for decoding and encoding and the GPU for rendering.

## Install

```sh
npm install @alpha2-sh/node
```

The package has ES modules only, which `require()` loads too on Node.js 22.21 or a later 22, and 24.5 or later.

The package does not include `alpha2-host`. Download it for this package's version and platform:

```sh
npx @alpha2-sh/node install
```

- Downloads the platform's `bundled` [native archive](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md) from the matching [GitHub release](https://github.com/alpha2-sh/alpha2/releases) and verifies its SHA-256 against the checksums pinned in this package (`checksums.sha256` in a source checkout; reported in `verifiedBy`).
- Unpacks into `ALPHA2_HOST_CACHE_DIR` if set, otherwise `alpha2` under `$XDG_CACHE_HOME` / `~/.cache` (Linux), `~/Library/Caches` (macOS), or `%LOCALAPPDATA%` (Windows).
- `--force` re-downloads; `installHost(options)` runs the same flow programmatically. `ALPHA2_HOST_DOWNLOAD_URL` (or `downloadUrl`) overrides the mirror base URL.
- Honors `HTTPS_PROXY`, `HTTP_PROXY`, and `NO_PROXY`, trusting both the system certificate store and Node's roots (plus `NODE_EXTRA_CA_CERTS`).
- Published archives cover `linux-x64`, `linux-arm64` (glibc 2.35+; musl is refused), `macos-arm64` (also used under Rosetta), and `win-x64`. To use a system FFmpeg 8.1 or a later 8.x release, build with `cargo install alpha2-host` and set `ALPHA2_HOST_PATH`.

The client looks for `alpha2-host` (`alpha2-host.exe` on Windows) in this order:

1. the `hostPath` option;
2. the `ALPHA2_HOST_PATH` environment variable (a relative path is relative to the `cwd` option, else the working directory);
3. in Electron, `process.resourcesPath/bin/`, then `process.resourcesPath/`;
4. this package's own `bin/` directory;
5. the archive of this package's version in the cache (the `cacheDirectory` option, else the directory above);
6. the directories on `PATH`.

When none has it, the client throws an `Alpha2HostError` with code `HOST_NOT_FOUND`. `installHost` rejects with an `Alpha2HostInstallError` instead, whose `code` is `UNSUPPORTED_PLATFORM`, `CACHE_NOT_WRITABLE`, `DOWNLOAD_FAILED`, `CHECKSUM_MISMATCH`, `EXTRACT_FAILED` or `ABORTED`. Its message shows a mirror's address without login and query.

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

- Exports run in persistent `alpha2-host` processes (see [Concurrency](#concurrency)). Projects are validated with `validateProject` before sending; invalid projects reject with `Alpha2ProjectValidationError`.
- Existing outputs are refused unless `overwrite: true` is set, and overwriting an input is always refused. The host writes to `<stem>.a2partial.<ext>` and moves it into place on completion; if publishing fails (`OUTPUT_PUBLISH_FAILED`), `keptPath` points to the completed partial file.
- `startTicks`, `endTicks`, and `frameRate` are required. `exportProject` resolves with the output path; `onResult` receives frame counts, encoder, rate control, timing, and resolved media. `onProgress` receives `{ phase, completed, total }` (plus `restarted: true` if a fallback restarts the run).
- All request fields and defaults are documented in `ExportProjectRequest` and the [host protocol](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md), including `container` (`mp4`, `mov`, `mkv`, `webm`, `wav`), `videoCodec`, `audioCodec`, `alpha`, `bitDepth`, `videoQuality`, `audioQuality`, `includeAudio`, `loudness`, `fonts`, `effectAssets`, `proxies`, `renderCache`, and `memory`.
- `includeVideo: false` (`AudioExportProjectRequest`) exports audio only (including `wav` PCM `pcm-f32`, `pcm-s24`, `pcm-s16`) without opening a GPU or video encoder; `onResult` receives a `NativeAudioExportResult`. `stems` writes up to 32 pre-master track or bus audio files alongside either export kind; when moving one file into place fails, those already moved stay and the error lists them in `details.outputsInPlace`:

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

`client.getCapabilities()` reports host decode/encode support and per-container codecs (`encode.containers`). `encode.h264` summarizes H.264 readiness (`available`, `gpu-only` for GPU-resident encoders like `h264_vulkan` / `h264_d3d12va`, or `unavailable`) with `reason` and `remedy`:

```js
const { encode } = (await client.getCapabilities()).capabilities;
if (encode.h264.status !== "available") console.warn(encode.h264.reason, encode.h264.remedy);
```

- Capability answers are cached per client and pair of modes (`videoDecode`, `renderer`).
- `videoDecode` (`software`, `auto`, `hardware-required`; default `auto`) selects decode strategy. Under `auto`, a stalled hardware decoder triggers a software-decode retry.
- `renderer` (`auto`, `gpu`, `cpu`; falls back to `ALPHA2_RENDERER`, then `auto`):
  - `auto`: hardware GPU if available, otherwise CPU (never software GPU adapters).
  - `gpu`: hardware GPU, or a software adapter pinned via `ALPHA2_GPU_ADAPTER`; otherwise fails with `GPU_INIT_FAILED`.
  - `cpu`: renders on the CPU without opening a graphics driver (runtime WGSL effects fail with `EFFECT_ERROR`; for native plugins, also set `plugins.gpu: "off"` to disable plugin GPU access).
- Results and capabilities report `renderer`, `rendererReason`, `softwareAdapter`, and `rendererThreads` (on CPU).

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

`begin`, `pass`, `audio` and `end` are the other steps; any may return a promise, which the client awaits, and any other returned value is ignored. `request.params` is checked against the descriptor's `params_schema` first. Output the project would refuse fails with `INVALID_EMIT`, a step that throws with `EXTRACTOR_FAILED`, and a step slower than the host's `--extract-step-timeout` (the client's `extractStepTimeoutMs`, `Infinity` for no limit) with `EXTRACTOR_TIMEOUT`. A step that calls the client that runs it needs `concurrency` 2 or more, or another client: a call that no host could ever take is refused with `INVALID_INPUT`. `signal` and `onProgress` work as for exports. An extraction's progress has `stage` (`begin`, `pass` or `end`), `pass`, `completed`, `total` (`null` for source frames) and `covered` of `span` ticks.

- **Plugins**: To run a [plugin](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md) inside the host, pass `plugin: { manifest, sha256 }` without an `extractor`. By default the host reads no manifest: a local one needs `new Alpha2NodeClient({ plugins: { root: "plugins" } })`, one on the network `plugins: { origins: ["https://plugins.example"] }`. Configure host policy via the client `plugins` option: `mode` (`off`, `wasm` default, `native`), `origins` (`"none"` default, `"manifest"` for any `https:` origin with its files on the same one, or a list of allowed `https:` origins), `root` (`"none"` default, `"any"`, or the directory local manifests must lie under), `isolation` (`process` default or `in-process`), `resourceRoot` (`"none"` default, `"any"`, or a directory), `gpu` (`auto` default, `off`, or `force`, for native plugin GPU access), `warmWorkers` (`true` default on multi-request hosts; `false` disposes each isolated native worker after its run), `callTimeoutMs` (one plugin call's limit), `memoryLimitBytes` (a wasm plugin's memory cap, at most 2 GiB), and `privateAddresses` (`refuse` default or `allow`, for plugin downloads). Native artifacts require `mode: "native"` and `allowNative: true` per request. Supply resource slots via `plugin.supplied` (slot name to path); failures return `PLUGIN_*` codes with `error.details`.
- **Processor plugins**: `client.processPlugin({ project, assets, plugin, input, params, outputs, overwrite, signal, onProgress })` runs a processor plugin inside the host and writes each requested derived-media output (`audio` as WAV, `video_matte` as MP4) to its path in `outputs`. Existing outputs are refused unless `overwrite: true` is set, and overwriting an input is always refused; multiple outputs publish only once every sink succeeds. Each output reports its `path`, `sha256`, `bytes`, `frames`, media parameters, and `codec` (`vp9`, `h264`, or `av1`) for `video_matte`; `madeBy.plugin` is in the project model's `MadeByPlugin` shape.
- **Remote media**: `https:` URLs in `assets` or `resources` are read by range when permitted via `remoteMedia: { origins: ["https://media.example"] }` (passes `--media-origins`; `"none"` by default) and optional `privateAddresses: "allow"`. Remote failures return `MEDIA_*` codes; see [Remote media](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#remote-media).
- **Readers**: The host reads documents (SVG, PDF, Lottie, LaTeX) and font files in processes of their own, so a file that crashes, hangs or takes memory without end fails its request, with `error.details.reader`, and not the host. The client `readers` option sets the policy: `isolation` (`process` default or `in-process`), `memoryLimitBytes` (one reader's memory, from 64 MiB; 2 GiB by default) and `callTimeoutMs` (one call's time; 30000 by default); see [Readers](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#readers).

## Make proxies

`client.generateProxy({ input, outputPath, longEdge, keyframeIntervalSeconds, audio, overwrite, videoDecode, signal, onProgress })` writes a light H.264 MP4 of one media file for previews, without a project, where `capabilities.features.proxyGeneration.available` is `true`:

```js
const proxy = await client.generateProxy({
  input: "interview.mov",
  outputPath: "proxies/interview.mp4",
  longEdge: 960,
});
const { report } = await client.conform({
  project,
  assets: { interview: "interview.mov" },
  proxies: { interview: [{ path: proxy.output }] },
  purpose: "preview_proxy",
});
```

The proxy is upright with square pixels, has a key frame at least every `keyframeIntervalSeconds` (1 by default) unless two pictures are further apart, and shows every picture at the original's time. It keeps every audio stream of the original, which `audioStreams` of the result lists; one the host cannot decode leaves only the default one. AAC sound is copied where possible (`audio: "aac"` always encodes, `"discard"` leaves it out). An HDR original, one with transparency, a file without video, and a proxy smaller than the host's H.264 encoders take reject with `INVALID_INPUT`; a failed or aborted proxy leaves no file. An application that keeps proxies stores the result's `recipe` with the file and compares it with `capabilities.features.proxyGeneration.recipe` before it uses one: after an update that changes what the host makes the two differ, and the proxy should be made again. See [`proxy`](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#proxy) for the result.

## Apply data with edit operations

`client.edit(project, edit)` runs one of the engine's edit operations in the host, without a GPU, and resolves with `{ project, projectJson, report }`. `remove_ranges` drops ranges (silences from an extractor, or a list on a source or the timeline) and closes the gaps, `split_at` cuts at times, and `bake` turns data bindings into keyframes and words into cues. `split_at` alone changes nothing the project shows or sounds, and `remove_ranges` changes only what reached into the removed time ([exact terms](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#edit-semantics)):

```js
const { project: tight } = await client.edit(project, {
  op: "remove_ranges",
  ranges: { data: "interview-silence" },
  target: { track: "v1" },
  padding: 12_000,
});
```

Kept moments render as before for clip picture and sound, clip keyframes, captions, timeline-anchored data, and track, bus, and master automation; `projectJson` is byte-identical across surfaces. Refusals reject with `INVALID_INPUT` and a `refusal` code (`unknown_data`, `empty_target`, `matte_source`, `read_through`, ...). See [Edit operations](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#edit) for the full specification.

## Diagnose documents

`client.diagnose({ document, text, options })` reports every problem in a project, compose spec, template or plugin manifest, in the host and without a GPU: the same report as `diagnoseProject` in `alpha2`, with a `code`, `path`, `span`, `message`, `help` and `fixes` per problem, and the engine's verdict in `valid`. `text` need not be JSON. `options` takes `fix`, `text`, `excerpt` and `limit`, and for a spec `facts`, `templates` and `theme`; `fonts` lists a spec's font files. A document with problems resolves.

`alpha2-node diagnose FILE` prints the same report as text and exits 1 when the document has an error: `--kind` names the document kind (taken from the document otherwise), `--fix` applies the fixes that cannot change its meaning, `--output PATH` writes the fixed document to PATH, which may be FILE itself (`--overwrite` lets it replace another file; a failed write leaves the old one), `--json` prints the report as JSON, and `--limit N` bounds the diagnostics. A spec also takes `--facts FILE` and a repeatable `--font FILE`. The files are UTF-8, or UTF-16 with a byte order mark. It exits 2 when the document cannot be diagnosed or the output not written.

## Software H.264 (OpenH264)

Where no hardware H.264 encoder is available, `alpha2-host` can load Cisco's OpenH264 binary at runtime. Neither this package nor the native archives bundle it; install it explicitly so Cisco's patent license applies:

```sh
npx @alpha2-sh/node install --openh264
```

- Downloads and SHA-256-verifies Cisco's OpenH264 binary into the cache directory (`installOpenH264(options)` does the same from code; `--force` re-downloads; `ALPHA2_OPENH264_DOWNLOAD_URL` / `downloadUrl` sets a mirror).
- Clients in the same process restart hosts and re-probe capabilities after `installOpenH264`.
- Set `ALPHA2_OPENH264=0` to disable loading. Check `encode.openh264` in capabilities, and see [native archives](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md) for license terms and runtime details.

## Errors

Every rejection is an `Alpha2HostError` with a `code` (protocol codes plus client codes such as `HOST_NOT_FOUND`, `HOST_EXITED`, `HOST_OOM_KILLED`, `HOST_LOAD_FAILED`, `HOST_START_TIMEOUT`, `HOST_QUARANTINED`, `HOST_BLOCKED`, `HOST_VERSION_MISMATCH`, and `ABORTED`), a `failure` classification for `alpha2/export-failure` and `alpha2/export-retry`, and trailing host `stderr`. Subclasses:

- `Alpha2ProjectValidationError`: invalid project (`problems`).
- `Alpha2ConformError`: media is missing, offline, or mismatched (`report`); call `client.conform({ project, assets })` to check without exporting.
- `Alpha2GpuInitializationError`: GPU device creation failed (with `renderer: "gpu"`).
- `Alpha2AbortError`: canceled via `signal`.

Startup failures that retries cannot fix:

- `HOST_START_TIMEOUT`: host did not become ready within `hostStartTimeoutMs` (default `30_000`, `Infinity` to disable).
- `HOST_QUARANTINED` (macOS): quarantine attribute blocked by Gatekeeper; clear with `xattr -dr com.apple.quarantine`.
- `HOST_BLOCKED` (Windows): blocked by Smart App Control, App Control, or AppLocker.
- `HOST_LOAD_FAILED` (Linux): missing dynamic loader (musl) or glibc too old.

## Canceling

`signal` (an `AbortSignal`) cancels an export. The client sends the host a `cancel`, which stops the export, removes its partial file and answers; `exportProject` then rejects with `Alpha2AbortError`, and the host serves later requests. An export whose file was already finished when the cancel arrived resolves as usual. A request that had finished some of its files, such as `stills`, rejects with those absolute paths in the error's `details.outputsInPlace`; so does an export whose `onProgress` failed after its file was finished. A host that does not answer within 5 seconds is ended, and the request rejects once it has exited. The host also watches the process that started it: when that process dies, the host cancels its export and exits.

## Stills

`client.still({ project, assets, time, output })` renders one frame to a PNG, the frame an export draws at that time (the frame of the project's grid that holds it, `stills[0].frameTime` in the result), without encoding a video; `client.stills({ ..., stills: [{ time, output }, ...] })` renders up to 256 with one host. `time` is in ticks. A still without an `output` writes no file: its entry in the result has `output: null` and the PNG's bytes as `png`, a `Uint8Array`.

## Concurrency

`concurrency` (default 1) is how many host processes a client runs at once, and so how many exports share the GPU. Each host runs one request at a time and is kept for the next one. A host serves only requests with the `videoDecode` and `renderer` it started with. A request with other modes gets a host of its own, and at the limit an idle host of other modes is ended to make room. Other requests wait for a host to come free.

A client copies `process.env` when it is made and starts every host with that copy, so changing a variable later has no effect on it. To use a changed environment, make a new `Alpha2NodeClient`.

A host decides when a new process would serve better, for example once its memory has grown, and reports that it is draining. The client sends no more requests to a draining host or one that has exited, and starts a new host when it needs one. A request the host turned away while draining (`HOST_RETIRING`) goes to another host. A request whose host exits while running it fails and is not sent again, since only the caller knows whether running an export again is safe.

Idle hosts do not keep Node.js running. `await client.close()` ends a client's hosts; later requests start new ones. A client that is dropped without it ends its hosts when it is collected, with a `ResourceWarning`. On macOS and Linux a terminal's Ctrl-C reaches your program only, not its hosts: with a `SIGINT` handler of your own a running export goes on, and its `signal` option cancels it. The module-level `exportProject(request, options)`, `still`, `stills` and `getCapabilities(options)` share one client, and its hosts, per host binary, `concurrency`, `hostStartTimeoutMs`, `cacheDirectory`, `extractStepTimeoutMs` and the `plugins`, `remoteMedia` and `readers` policies. That client copies `process.env` at the first such call.

## Releases

This package and `alpha2-host` must be on the same release; before 1.0, releases are not cross-compatible and a mismatched host is rejected with `HOST_VERSION_MISMATCH` and terminated. `npx @alpha2-sh/node install` caches each release in its own versioned directory, and `getCapabilities()` reports `release` and `projectSchemaVersion`. Documents are validated strictly against the running release (`schema_version` stays `1` until 1.0, unknown fields fail with `INVALID_INPUT`); see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## Electron

Ship the archive's `bin/` and `lib/` outside the ASAR archive, for example as `bin/` and `lib/` in the application's resources directory (`process.resourcesPath`), where the client finds the host in an Electron main process. A host path inside `app.asar` is read from `app.asar.unpacked` instead.

## License

MIT, copyright Alpha2 contributors. The native archive's FFmpeg is under the LGPL; see [native archives](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md).
