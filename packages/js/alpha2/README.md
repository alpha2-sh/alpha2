# alpha2

The alpha2 media engine for the browser: a WebAssembly build of the engine and the TypeScript that drives it. It renders a timeline project on the GPU for preview and export, from frames and audio the application decodes, and hands back the rendered frames and the mixed audio for the application to encode.

For an editor with documents, undo, and a ready preview and export bridge, see [`@alpha2-sh/editor`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/editor/README.md), which is built on this package. The [alpha2 README](https://github.com/alpha2-sh/alpha2#readme) explains the project document and the other packages.

## Install

```sh
npm install alpha2
```

- The package has ES modules only, which `require()` loads too on Node.js 22.21 or a later 22, and 24.5 or later.
- The WebAssembly modules need Chrome 96, Firefox 89 or Safari 26, or later.
- Serve `.wasm` files as `application/wasm`; otherwise the loader falls back to a slower way of compiling them and warns.
- Audio preview needs a cross-origin isolated page (`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy: require-corp`).
- [mediabunny](https://www.npmjs.com/package/mediabunny) is an optional dependency, for the decoders and the MP4, MOV, MKV and WebM writer in `alpha2/mediabunny`. It installs `@types/dom-webcodecs` 0.1.13, whose declarations clash with TypeScript 5.9's DOM library. A TypeScript application either compiles with `skipLibCheck` or adds `"overrides": { "@types/dom-webcodecs": "0.1.19" }` to its `package.json`; one that imports `alpha2/mediabunny` also needs `"ESNext.Disposable"` in its `lib`.

## Render a frame

```js
import init, { WebEffectRegistry } from "alpha2/wasm";
import { ProjectBuilder } from "alpha2/builder";

await init();
const engine = await WebEffectRegistry.createForHtmlCanvas(document.querySelector("canvas"));

const builder = new ProjectBuilder({ name: "Tutorial project", width: 1280, height: 720, frameRate: 30 });
const image = builder.source("image", "asset://image-1", { id: "image-1" });
builder.videoTrack({ name: "Main video" }).clip({ source: image, at: 0, duration: 1 });
const project = builder.build(); // passes validateProject, or throws
engine.loadProject(JSON.stringify(project));

// The application decodes its media; here, one opaque white image (premultiplied sRGB RGBA8).
engine.uploadRgbaImage("image-1", 1280, 720, new Uint8Array(1280 * 720 * 4).fill(255));
engine.renderAt(0n); // draws the frame at time 0 on the canvas
```

- `init()` loads `alpha2_wasm_bg.wasm` from beside the module. A bundler that moves it passes its URL, a `Response`, its bytes, or a compiled `WebAssembly.Module` as `init({ module_or_path })`. The wasm files are:
  - `alpha2/wasm/alpha2_wasm_bg.wasm`: the core engine.
  - `alpha2/wasm/alpha2_audio_worklet.wasm`: the audio worklet.
  - `alpha2/wasm/alpha2_extensions_bg.wasm`: SVG, animated images, Lottie, OpenEXR, image sequences, and LaTeX (loaded on demand).
  - `alpha2/wasm/alpha2_extensions_pdf_bg.wasm`: PDF pages (loaded on demand).
  - `loadExtensions({ core, pdf })` registers custom URLs for the extension modules.
- The development server of Vite 7 and earlier copies a dependency's modules without their `.wasm` files and answers a web page for them: set `optimizeDeps: { exclude: ["alpha2"] }` in its configuration. Vite 8 and `vite build` need nothing.
- `createForHtmlCanvas` draws on a page canvas; a worker passes an `OffscreenCanvas` to `createForCanvas`. Either uses WebGPU, or WebGL2 when WebGPU is unavailable. The WebGPU device is opened before binding the canvas, so failure leaves the canvas free. Pass `{ softwareAdapter: "refuse" }` to reject software adapters (SwiftShader, llvmpipe, WARP, WebGPU fallback) with `GPU_INIT_FAILED`.
- When neither WebGPU nor WebGL2 is available (hardware acceleration off, blocklisted GPU), `WebEffectRegistry.createCpu(canvas)` creates the single-threaded wasm CPU renderer and draws previews to the canvas's 2D context. It matches the native CPU renderer, refuses runtime WGSL effects with `EFFECT_ERROR`, and needs no canvas for export.
- `createRenderer(binding, canvas, mode)` in `alpha2/renderer-choice` creates the requested renderer (`"auto"` picks a hardware GPU, else CPU) and reports which one it chose. `detectBrowserCapabilities()` probes `renderer` on the calling thread via an `OffscreenCanvas`; for a worker host, use `WorkerRenderBackend.detectCapabilities()`.
- A project is the engine's JSON document. `alpha2/project` provides TypeScript types, tick conversions, and `validateProject`; `alpha2/builder` constructs documents with times in seconds. `loadProject` validates again and throws on refusal.
- `setPreviewScale(scale)` sets preview resolution relative to the project (default `0.5`). `setPreviewShutterSamples(samples)` caps preview motion blur samples (rounded down to a power of two, default `8`, `0` to disable, `undefined` for `settings.shutter`). Export always uses `settings.shutter`; on the CPU renderer, `0` or `2` is recommended for preview.
- `renderAt(ticks)` returns JSON listing missing media (`missingSources`, `missingFrames`). `frameNeeds(ticks)` lists the exact source times required; upload them with `uploadVideoFrame`, `uploadRgbaFrame`, or `uploadRgbaImage`. `FrameSupply` in `alpha2/frame-supply` automates decoding and upload.
- `holdFrame(ticks)` answers what `frameNeeds` does and keeps the frame's sources from eviction until it is drawn, another frame is held, or an export begins or ends; call it before the frame's first upload. `setUploadedFrameBudget(bytes)` bounds only what stays uploaded beyond that frame. The frame's own sources may take 4 GiB on a GPU and 2 GiB on the CPU renderer; `holdFrame` refuses a larger frame with `RESOURCE_LIMIT`, naming `failure.requestedBytes` and `failure.sources`.
- A need's `reduction` (2, 4, 8 or 16) says how many times smaller than the output, per axis, the picture may be stored because the project only draws it small. Pass it as the last argument of the upload methods; left out, the picture is stored at the output's size. `FrameSupply` also gives it to `pixelsFor`: draw a Lottie source to fit the output divided by it, rounded up, and its small frames cost less and are resampled only once.
- What an opaque clip covers need not be decoded. `setOpaqueSources(json)` states the displayed shape of each source whose pictures have no alpha (`{"a": {"width": 1920, "height": 1080}}`); clips under one that shows such a source over the whole canvas then leave `frameNeeds`. `loadProject` keeps it for the sources that did not change; `opaqueSourceCount` says how many are left. `FrameSupply` states it from its `opaqueOf` option, again only when it changed, which `MediabunnyVideoDecoder.opaquePicture` answers once a file is open. A file can change its picture size midway: when a picture decoded for a need with `covers` has another displayed shape than stated, state the sources without that one, call `holdFrame` again and supply what it adds before drawing. `FrameSupply` does this itself.
- `MediabunnyVideoDecoder.open(id, file, wasm)` and `new WebCodecsVideoDecoder(id, source, wasm)` read chroma siting, pixel aspect and cropping from the stream's headers with the engine's reader. `wasm` is the `alpha2/wasm` module (`import * as wasm from "alpha2/wasm"`) after `init()`. For a mediabunny `Input` of your own, pass `formats: INPUT_FORMATS` in place of `ALL_FORMATS`: it reads the same formats and gives the times the other hosts give, also where the clock of a transport stream wraps.
- Clips with `frame_interpolation: "mix"` emit needs with `following: true`. Upload the next frame at its own time and link it with `followVideoFrame` (or mark end-of-stream with `holdVideoFrame`); `FrameSupply` handles both for `WebCodecsVideoDecoder` and `MediabunnyVideoDecoder`.
- Upload methods supply decoded frames for declared media sources, not arbitrary application-drawn pixels. The engine's determinism and caching guarantees require uploaded frames to match the source's decoded media; custom graphics should enter as media (such as an image sequence or video with alpha).
- A composition's `time_offset` node evaluates its input at another time. Every video inside it adds a frame need per rendered frame with a distinct `readerId` (for example `earlier/clip`), requiring a separate decoder per tap (`FrameSupply` tracks these by `consumerId`). `lintProject` warns (`many_shifted_reads`) when a clip reads one video at more than four shifted times; stills and generators under an offset incur only draw cost.

## Export

Export renders offscreen at export quality, on the project's exact frame grid, and never touches the canvas. Each frame comes back as planar I420 (BT.709, limited range) with padded rows:

```js
import { videoFrameFromI420 } from "alpha2/video-frames";

engine.beginExport(0n, 120_000n, 30, 1, "h264"); // [start, end) in ticks, 30/1 fps, chroma placed for H.264
for (;;) {
  const ticket = engine.beginExportFrame();
  if (ticket.kind === "complete") break;
  if (ticket.kind === "waiting") throw new Error(`upload ${ticket.missingSources} first`);
  const frame = await ticket.readback;
  const video = await videoFrameFromI420(frame.pixels, {
    format: "I420",
    codedWidth: frame.width,
    codedHeight: frame.height,
    layout: frame.layout,
    colorSpace: frame.colorSpace,
    timestamp: Math.round(Number(frame.timeTicks) / 0.12), // ticks to microseconds
  });
  video.close(); // or hand it to a VideoEncoder
}
engine.endExport();
```

- A `waiting` ticket lists missing source frames (`missingFrames`); upload them and call `beginExportFrame()` again to resume at the same frame.
- `beginExportFrame()` can be called before a prior readback resolves to pipeline GPU rendering and readback.
- `exportToSink` in `alpha2/exporter` drives this loop into an encoder sink. `MediabunnySink` in `alpha2/mediabunny` writes MP4, MOV, MKV, or WebM via WebCodecs. MP4 and MOV files have their index in front of the media, so they need `durationSeconds`, the longest the output can be, and `frameRate` for video.
- `MediabunnyAudioSink` is an audio-only sink for `renderOfflineAudio` in `alpha2/audio`: writes WAVE PCM (`pcm-f32`, `pcm-s24`, or `pcm-s16`) or a single AAC/Opus track in MP4, MOV, MKV, or WebM. Pass the mix for an audio-only export, or tap channels (`audioTapChannel`) for a stem.

## Audio

The engine mixes the project's audio. Upload decoded audio resampled to the project's sample rate with `uploadAudioBlock`, then call `renderAudio` to mix clip gain, pan, fades, effects, track routing, buses, and the master bus. Missing audio is reported by `audioMissingSources` rather than mixed as silence.

- **Buses and routing**: `audio.buses` defines up to 64 buses with `gain`, `pan`, `muted`, `solo`, and `effects`. Tracks and buses route to `output` (default master) and up to 8 `sends` (`{ "to": bus, "gain", "tap" }`, `post_fader` or `pre_fader`). Routing must be acyclic; summing order and latency compensation are deterministic across platforms, block sizes, and seeks. Muted nodes are silent on output, sends, and sidechain keys; soloed nodes keep upstream sources and downstream targets audible.
- **Effects and sidechain**: Clips, tracks, buses, and master each accept up to 16 effects: `eq` (`peaking`, `low_pass`, `high_pass`, `low_shelf`, `high_shelf`, `notch`, `band_pass`, `all_pass`), `compressor`, `expander`, `ducker`, `delay`, `reverb`, and `matrix` (2x2 stereo gain matrix). Track, bus, and master `compressor`/`expander` (and always `ducker`) can take `"sidechain": { "track": id }` or `{ "bus": id }`, read post-effects and pre-fader regardless of solo. A clip's effects stop at its end, tail included; over a cut whose clips continue each other with the same effects and no fade between them they run on.
- **Automation**: Effect level and shape parameters (EQ `frequency_hz`/`q`/`gain_db`, dynamics `threshold_db`/`ratio`/`knee_db`/`makeup_db`/`range_db`, ducker `threshold`/`depth_db`, delay `feedback`/`mix`, reverb `mix`, matrix gains) use tagged animation objects (`{ "mode": "constant", "value": -18 }`) evaluated every 32 samples with linear interpolation. Timing parameters (`attack_ms`, `release_ms`, `hold_ms`, `lookahead_ms`, `time_ms`, `room_size`, `damping`) are plain numbers. The `alpha2/audio-timeline` AudioWorklet master supports constants only (`encodeMasterAudio` throws `RangeError` for animated or keyed effects; use `configureEngineMixedAudio` for those).
- **Taps and meters**: `setAudioTaps` selects up to 32 tracks or buses (`post_fader` or `pre_fader`) to read via `audioTapChannel(index, channel)` aligned with the mix before the master (setting taps resets the mixer). `setAudioLevels(true)` enables `audioLevels()`, returning per-block peak and RMS for every mixed node (`node: null` for master). Neither alters the mix.
- **Channel maps and fades**: Clips fold channels by speaker layout or `audio.channel_map` (`left`/`right` arrays of `{ "channel": index, "gain": weight }` in `[-16, 16]`, indexed over `audio.stream`). `fade_in_shape` and `fade_out_shape` are `linear` (default) or `equal_power`.
- **Speed and pitch**: Non-1x speed resamples audio unless `audio.preserve_pitch` is set. `audio.pitch_cents` (`-2400` to `2400`) shifts pitch via time-stretch and resample (formants shift with pitch; unsupported on loops and freezes). `time_map: "curve"` clips resample along the curve or stretch per monotonic segment with `preserve_pitch`; see [Keyframes and curves](https://github.com/alpha2-sh/alpha2/blob/main/docs/animation.md#time-curves).
- **Preview and analysis**: `alpha2/audio-timeline` streams mixed blocks through a shared-memory ring (`canShareAudioMemory()` checks cross-origin isolation) to `alpha2/audio-worklet`. `alpha2/loudness` measures ITU-R BS.1770-4 / EBU R128 loudness and plans normalization; `alpha2/waveform` computes waveform summaries.

## Extract data

`runExtractor` in `alpha2/extract` runs an extractor of your own over a source or the timeline and resolves with data sets ready to put in `project.data`. The browser decodes the source with mediabunny, in software where its software decoder reads the source and with the browser's own choice of decoder otherwise (`result.sourceDecode` says which); the engine's session in wasm presents and checks every step, and each value is validated as the project validates data:

```js
import { runExtractor } from "alpha2/extract";

const { dataSets } = await runExtractor(
  {
    binding: wasm,
    project,
    media: { interview: file },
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

- **Errors**: Unreadable sources fail with `DECODE_UNAVAILABLE` (codec and browser error in `facts`), frames without planes with `PLANAR_DECODE_UNAVAILABLE` when they are HDR or the project declares a color their track does not state, and unreadable frame buffers with `FRAME_UNREADABLE`.
- **SDR frames without planes**: Firefox decodes most videos to RGB frames. The browser converts these, so their values can differ by a few codes from other browsers and a native run; `result.sourceDecode[id].frameFormat` names the format (`BGRX`, or `opaque` for none).
- **Timeline inputs**: Video timeline extraction requires `timelineFrame(time, width, height)` (such as the CPU renderer's `readRgbaAt`). Audio extraction requires `audioBinding: wasm`, and timeline audio requires `timelineAudio` (`engineTimelineAudio(engine, supply)` with `mediaAudioSupply(engine, media, wasm).supply`).
- **Plugins and processors**: `loadPlugin(binding, manifest, sha256)` in `alpha2/plugins` loads a sandboxed wasm [extractor or processor plugin](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md) verified against its pinned SHA-256 hashes, with `onProgress`, `plugin.prefetch(params)` for lazy resources, and `supplied` resource slots (`File`, directory handle, or file list). `runExtractor(request, plugin)` runs an extractor plugin with the request's `params`, and `runProcessor(request, plugin)` in `alpha2/process` a processor plugin on the engine's `ProcessSession`, writing range-relative 32-bit float WAV and full-range matte MP4 outputs (`codec` reported as `"h264"` or `"vp9"`). `sourceMadeBy(result.madeBy, output)` gives what an output's media source records as `made_by`; it takes the `madeBy` of the native host and the phones too. `transferablePlugin` / `restorePlugin` pass compiled plugins to workers, and `parsePluginManifest(binding, text)` validates manifests without fetching. Both read manifests with the engine's reader, so `binding` is the loaded `alpha2/wasm` module.
- **Applying edits**: `applyEdit` in `alpha2/apply-edit` applies extracted data sets to the project (such as `remove_ranges` over silences).

## Compose

`alpha2/compose` compiles compose specs (videos described by intent: sequences, stacks, grids, media, text and templates) into projects in the browser, with the engine's own compose code, so a spec compiles to the same project here as in Python or in `alpha2-host`. It runs in a wasm module of its own (`alpha2/compose-wasm`, file `alpha2/wasm/alpha2_compose_bg.wasm`), which a page that only plays and exports projects never fetches:

```js
import { bindTemplate, compileCompose, composeRequirements, loadCompose } from "alpha2/compose";

const compose = await loadCompose(); // or loadCompose(wasmUrl) when a bundler moved the .wasm
const spec = bindTemplate(compose, template, { headline: "Summer sale", photo: "beach.jpg" });
const { media, texts } = composeRequirements(compose, spec); // the files to gather facts about
const facts = await describeFiles(media, texts); // the application's own probe, shape below
const fonts = [new Uint8Array(await (await fetch("/fonts/Inter.ttf")).arrayBuffer())];
const { project, assets, loudness, warnings } = compileCompose(compose, spec, { facts, fonts });
```

- `facts` describes the files the spec names: `{ media: { [path]: { width, height, frame_rate, duration_ticks, start_ticks, has_audio } }, texts: { [path]: text } }`. A video the spec plays unmuted needs `has_audio`.
- Fonts are font file bytes; text needs at least one font.
- `compileCompose` takes no templates: bind a spec's own templates with `bindTemplate` first (its `templates` option names node templates, which the template and the nodes in its data may use; `theme` replaces a video template's theme). Built-in `alpha2/` template nodes expand at compile time; `builtinTemplates` lists them.
- The result's `project` is a project document; `assets` maps each source id to the path it reads, `loudness` is `null` or the spec's target (`{ target_lufs, true_peak_ceiling_dbtp }`), and `warnings` are notes for the author.
- `templateDataSchema` gives the JSON Schema of a template's data, for a form, an API or a model to fill in, and `lintTemplate` lists a template's problems as diagnostics (`{ code, severity, level, path, message, help, fixes }`, codes `template.*`).
- A spec, template or data that does not compile or bind throws an `Error` whose message is `path: problem`, with `path` and `problem` as properties.

## Diagnostics

`diagnoseProject(wasm, text)` (in `alpha2/project`), `diagnoseSpec(compose, text)` and `diagnoseTemplate(compose, text)` (in `alpha2/compose`) report every problem the engine finds in a document in one call, for an editor to underline or an agent to repair from. The text need not be JSON: a cut document, a trailing comma, comments or a Markdown code fence are reported and checking goes on. Each diagnostic has a `code` (listed in `schema/diagnostic-codes.v1.json`), a `severity`, a `path` (`project.timeline.tracks[0].clips[0].visual`), a `span` in the text, a `message`, and where it can be known `help` and `fixes`. `report.valid` is the engine's own verdict; a valid project also gets its lint as warnings.

```js
const report = diagnoseProject(wasm, text, { text: true, fix: true });
if (!report.valid) console.log(report.text); // written for a model to read, like a compiler's output
const repaired = report.fixed; // every fix that cannot change the meaning, applied
```

Options: `fix`, `text`, `excerpt` (each diagnostic's source text) and `limit` (50 by default); a spec also takes `facts`, `fonts`, `templates` and `theme`, and is compiled when it has its facts. The report's types are in `alpha2/diagnostics`. Switch on `code`, `severity` and `path`; messages may change between releases.

## Keyframes and curves

`alpha2/project` has constructors for the curve kinds of a keyframe and for what a value does outside its keyframes. A value curve states its handles in the value's own unit, so it can move between two equal keyframes; `after` repeats the keys:

```ts
import { EASING_PRESETS, HOLD, keyed, split, valueBezier } from "alpha2/project";

// Swells to about 1.15 and back every second, forever.
const breathing = keyed(
  [
    { time: 0, value: 1, interpolation: valueBezier(0.2, 0.2) },
    { time: 120_000, value: 1, interpolation: HOLD },
  ],
  { after: "repeat" },
);
const visual = {
  rotation_degrees: keyed(
    [
      { time: 0, value: -5, interpolation: EASING_PRESETS.easeInOutSine },
      { time: 60_000, value: 5, interpolation: HOLD },
    ],
    { after: "ping_pong" },
  ),
  scale: split(breathing, breathing),
};
```

`steps(count, position)` and `easingPoints(points)` are CSS `steps()` and `linear()`, and `EASING_PRESETS` holds 37 named easings. [Keyframes and curves](https://github.com/alpha2-sh/alpha2/blob/main/docs/animation.md) says what every kind and mode means; `alpha2/curves` has what a graph editor needs.

## Preview in a worker

- `alpha2/worker` runs the engine in a worker owning the GPU device and an `OffscreenCanvas` (`installRenderWorker`, `createWasmRenderWorkerHost`), driven from the page by `WorkerRenderBackend`.
- The host's `renderer` option is `"auto"` (hardware WebGPU, else WebGL2, else CPU), `"gpu"` (any adapter, including software), or `"cpu"`. `WorkerRenderBackend.rendererChoice` reports the active renderer and CPU fallback reason. Under `"gpu"`, a renderer that does not open fails with `GPU_INIT_FAILED`. The retry policy tries that again, except in a browser that offers no WebGPU adapter and has no WebGL2 at all, where the error's `failure` is `INVALID_INPUT`. A browser that refuses a WebGL2 context does not say whether it will give one later, so that case is tried again.
- `Alpha2Player` in `alpha2/player` serializes presentations (keeping only the latest pending request), requests missing frames, asks `onRefill` for the first frame of each clip that starts within `lookAheadTicks` (one second by default, 0 for none) so a cut to another file does not wait for its decoder, and recovers from GPU loss via `GpuRecoveryLadder` (`alpha2/gpu-recovery`): retries GPU after a first external loss, or falls back to CPU after `GPU_DEVICE_HUNG`, a repeated loss on the same frame, or a second page-level GPU loss (hosts that lose the GPU to one reset, within a second, count one). Provide `replaceSurface` (supplied automatically by `@alpha2-sh/react`), so that a recovery draws on a fresh canvas. When the browser empties the canvas of a paused player, as it does when its GPU process restarts, the player draws the last time again by itself.

## Subpaths

| Import | What it has |
| --- | --- |
| `alpha2/wasm` | The engine: `init`, `WebEffectRegistry` (rendering, export, audio mixing), and the engine's functions for rate control, captions, loudness and waveforms. |
| `alpha2/project` | The project document's types and limits, tick conversions, `validateProject`, `diagnoseProject`; `audioRouting` (the graph of outputs, sends and effect keys the engine mixes, and what mute and solo leave heard and mixed); `dataReferences` (where a project reads data) and `bindableProperties` (where it could, with the data kinds each place reads); `projectEnd` (where the program ends, as the engine's project extent). |
| `alpha2/project-parts` | `ProjectCutter`: cuts a project for one receiver, such as `WebEffectRegistry.syncProject`, so an edit serializes and sends only the large elements it changed. No wasm, so any JavaScript runtime loads it. |
| `alpha2/project-handle` | `ProjectHandle`: a project held in the engine without a renderer, for repeated questions. `sync(project)` sends only what an edit changed; `layersAt`, `lint` and `bakedValues` answer as `evaluateLayers`, `lintProject` and the values of `applyEdit`'s `bake` do. `dispose()` frees it. |
| `alpha2/builder` | `ProjectBuilder`: documents from seconds, with generated ids. |
| `alpha2/edit` | Editing operations on a project: split, trim, ripple, roll, slip, slide, retime, insert, overwrite, append, move, delete, and transitions. `deleteClips` removes a selection and, with `ripple`, closes the time of all its clips at once. A transition overlaps the end of one clip with the trimmed head of the next, so no other clip moves (`addTransition`, `resizeTransition`, `removeTransition`). A clip on a time curve keeps its curve through each of them; `shiftClip` and `shiftTransition` move one clip or transition with its keyframes. |
| `alpha2/apply-edit` | `applyEdit`: the engine's edit operations that apply data to a project (`remove_ranges`, `split_at`, `bake`), the same canonical result on every surface. |
| `alpha2/extract`, `alpha2/plugins`, `alpha2/process` | `runExtractor`: extractors over a source or the timeline; `loadPlugin(binding, ...)`: sandboxed wasm [plugins](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md), `parsePluginManifest(binding, text)`, and `MAX_PLUGIN_*` limits; `runProcessor`: processor plugins producing derived float WAV and full-range matte MP4 outputs (`codec` reported). |
| `alpha2/extractor` | The extractor contract every surface shares (`Extractor`, `ExtractorDescriptor`, `ExtractRun`, `ExtractResult`), types only, without a media library. |
| `alpha2/compose`, `alpha2/compose-wasm` | Compose specs and templates (`loadCompose`, `composeRequirements`, `compileCompose`, `bindTemplate`, `templateDataSchema`, `lintTemplate`, `diagnoseSpec`, `diagnoseTemplate`, `builtinTemplates`), and the wasm module they load. See [Compose](#compose). |
| `alpha2/diagnostics` | The diagnostics report's types (`DiagnosticReport`, `Diagnostic`, `DiagnoseOptions`). See [Diagnostics](#diagnostics). |
| `alpha2/captions` | SRT and WebVTT import into caption tracks; `<b>`, `<i>` and `<u>` become bold, italic and underlined runs. |
| `alpha2/geometry` | Shape geometry for editors, from the engine's own code: item bounds, hit tests, nearest points, path lengths, trims, resampling, convert to path, motion paths. |
| `alpha2/layers` | Where each clip of a frame lies on the canvas, from the engine's own transform: the corners of its layer and of its source's picture, whether it draws, whether an opaque fill covers it, its opacity and transform. |
| `alpha2/curves` | Keyframe curves for editors. Curve arithmetic bit for bit as the engine's (`cubicBezierAt`, `valueCurveAt`, `curveValueAt`, `stepsAt`, `pointsAt`, `timeHandlesValid`, `timingCurveBetween`, `valueCurveBetween`), and services from the engine's own code: control points, value and velocity, range, inserting a keyframe without changing the curve, timing curve and value curve conversions, computed tangents, handles from other tools' numbers, extrapolation written out as keyframes, the angle of a position's path, a position on a path written as keyframes, named easings and springs. For a clip's time curve: a curve from speed points, source time and speed at a time, the curve's segments, a clip's stretches, an inserted keyframe, computed tangents, and the source time of a timeline time and back for every time map. |
| `alpha2/layout` | Layout generators: `measureLayout` (where every box lies and what overflows, laid out with the engine's fonts, pixels those of the project canvas) and a builder from CSS-like props, flexbox and grid. See [docs/layout.md](https://github.com/alpha2-sh/alpha2/blob/main/docs/layout.md). |
| `alpha2/effects` | Effect, transition and generator definitions and the built-in catalog's types; `RuntimeEffectRegistry`, a typed wrapper for registering WGSL effects and effect resources at run time. |
| `alpha2/extensions`, `alpha2/extensions-wasm`, `alpha2/extensions-pdf-wasm` | SVG, animated image, Lottie, OpenEXR, image sequence, LaTeX and PDF sources, from their own WebAssembly modules (`loadExtensions`). After an abort a module restarts asynchronously; `ready()` resolves once it takes calls again. A refused file or call throws an `ExtensionSourceError` whose `kind` is `unsupported`, `malformed`, `budget`, `missing_resource`, `mismatch` or `invalid_call`. |
| `alpha2/wasm-module` | `WasmModule`, which loads a wasm-bindgen module once per realm and restarts it asynchronously. |
| `alpha2/text` | Text rasterizers: `WasmTextRasterizer` (the engine's, the same pixels as a native export, including styled runs, shaped boxes, highlights and pushed or revealed animation) and `OffscreenTextRasterizer` (the browser's glyphs, lines broken where the engine breaks them; `new OffscreenTextRasterizer(binding)` takes the `alpha2/wasm` module). |
| `alpha2/assets` | Media identity, proxies and conform reports. |
| `alpha2/frame-supply` | `FrameSupply`: decodes and uploads the frames a time needs. |
| `alpha2/media` | Decoder contracts, `WebCodecsVideoDecoder`, `DecoderRefillCoordinator`. |
| `alpha2/mediabunny` | Decoders, audio probing (`probeAudioSource`, `probeAudioStreams`, `probeAudioDecode`, taking the engine binding the application already loaded from `alpha2/wasm`), an MP4, MOV, MKV and WebM sink, and a sink for files of sound alone (those and WAVE), on mediabunny (an optional dependency). |
| `alpha2/hdr-frames`, `alpha2/video-frames` | Uploading planar and HDR `VideoFrame`s; `VideoFrame`s from exported I420 planes. |
| `alpha2/player`, `alpha2/worker` | `Alpha2Player` and the render worker. |
| `alpha2/renderer-choice`, `alpha2/gpu-recovery` | Making the renderer a mode asks for; what a host does after a GPU loss. |
| `alpha2/exporter` | `Alpha2Exporter` and `exportToSink`. |
| `alpha2/export-destination` | Where an export's bytes go: a file, or memory. |
| `alpha2/export-failure`, `alpha2/export-retry` | How export failures are classified, and a retry policy over them. |
| `alpha2/export-metrics` | `ExportMetrics` and `BrowserExportPerformance`: the timing and memory of a browser export, under the names the native host's `performance` uses for the same quantities, and the encoder probe results. |
| `alpha2/worker-error` | Errors as plain data across a worker boundary, keeping their code and failure class (`serializeError`, `Alpha2WasmError`), and `wasmTrapCode`. |
| `alpha2/abort`, `alpha2/active-clock` | `AbortSignal` helpers (`abortError`, `throwIfAborted`, `raceAbort`); timeouts that count active time, so a frozen or sleeping page does not count as a stall (`activeTimeout`, `withinActiveTime`, `ActiveStopwatch`). |
| `alpha2/containers` | The export containers (MP4, MOV, MKV, WebM, and WAVE for sound alone) and the codecs each offers. |
| `alpha2/rate-control` | Output bitrates for the engine's quality levels. |
| `alpha2/audio`, `alpha2/audio-worker` | Offline audio rendering into a sink, in a worker or not. |
| `alpha2/audio-timeline`, `alpha2/audio-worklet`, `alpha2/audio-worklet-processor` | Real-time audio: the shared ring, its pump (which can play or loop a range), and the AudioWorklet and its processor module. |
| `alpha2/loudness`, `alpha2/waveform` | Loudness measurement and normalization; waveform summaries. |
| `alpha2/robustness` | Browser capability detection. |
| `alpha2/schema/*` | The engine's JSON Schemas and catalogs (`project.v1.schema.json`, `compose-core.v1.schema.json`, `compose.v1.schema.json`, `effects.v1.json`, `project-limits.v1.json`, `easing-presets.v1.json`, `plugin-manifest.v1.json`) and the schema reference (`schema/reference/`: `index.json`, `index.md` and one Markdown file per group, written to be read by a person or a model; its README says how to look a name up). Files, not modules: read one with `fs` at `fileURLToPath(import.meta.resolve("alpha2/schema/reference/index.json"))` in Node, or as a bundler's asset import. |
| `alpha2/schema/project.v1.d.ts` | The project document's types as one TypeScript declaration file, the text of `alpha2/project`'s generated types. |
| `alpha2` | `alpha2/assets`, `audio`, `audio-timeline`, `audio-worker`, `audio-worklet`, `compose`, `containers`, `effects`, `exporter`, `export-metrics`, `extensions`, `frame-supply`, `gpu-recovery`, `hdr-frames`, `loudness`, `media`, `player`, `project`, `rate-control`, `renderer-choice`, `robustness`, `text`, `waveform` and `worker` in one import. |

Each module's declarations document its API.

## Releases

`alpha2`, `@alpha2-sh/editor`, `@alpha2-sh/react`, `@alpha2-sh/node`, the Python package, and `alpha2-host` must all be on the same release; before 1.0, releases are not cross-compatible and packages pin each other exactly. The capability report exposes `release` and `projectSchemaVersion`. Documents are validated strictly against the running release (`schema_version` stays `1` until 1.0, unknown fields fail with `INVALID_INPUT`, and no automatic migration is performed); see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## License

MIT, copyright Alpha2 contributors. The package includes [`THIRD_PARTY_NOTICES.md`](https://github.com/alpha2-sh/alpha2/blob/main/THIRD_PARTY_NOTICES.md) for the components built into it, and `wasm/rust-crate-licenses.md` with the licenses of the Rust crates the wasm modules are compiled from.
