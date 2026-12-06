# alpha2

The alpha2 media engine for the browser: a WebAssembly build of the engine and the TypeScript that drives it. It renders a timeline project on the GPU for preview and export, from frames and audio the application decodes, and hands back the rendered frames and the mixed audio for the application to encode.

For an editor with documents, undo, and a ready preview and export bridge, see [`@alpha2-sh/editor`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/editor/README.md), which is built on this package. The [alpha2 README](https://github.com/alpha2-sh/alpha2#readme) explains the project document and the other packages.

## Install

```sh
npm install alpha2
```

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

- `init()` loads `alpha2_wasm_bg.wasm` from beside the module. A bundler that moves it passes its URL, a `Response`, its bytes or a compiled `WebAssembly.Module` as `init({ module_or_path })`; the files are `alpha2/wasm/alpha2_wasm_bg.wasm` (the engine), `alpha2/wasm/alpha2_audio_worklet.wasm` (the audio worklet) `alpha2/wasm/alpha2_extensions_bg.wasm` (SVG, animated images, Lottie, OpenEXR, image sequences and LaTeX, loaded only for such a source) and `alpha2/wasm/alpha2_extensions_pdf_bg.wasm` (PDF pages, loaded only for a PDF). `loadExtensions` takes the extension files' URLs by module name, `{ core, pdf }`.
- `createForHtmlCanvas` draws on a page canvas; a worker passes an `OffscreenCanvas` to `createForCanvas`. Either renders with WebGPU, or with WebGL2 when the browser has no WebGPU. The WebGPU device is opened before the canvas is bound, so a failure leaves the canvas free for another context. `{ softwareAdapter: "refuse" }` refuses software adapters (SwiftShader, llvmpipe, WARP, a WebGPU fallback adapter) and rejects `GPU_INIT_FAILED` when the browser offers nothing else.
- With neither (Chrome with acceleration off, a blocklisted GPU), `WebEffectRegistry.createCpu(canvas)` makes the engine's CPU renderer: the same calls, drawn in wasm on one thread, the preview put on the canvas's 2D context. It draws exactly what the native CPU renderer draws, refuses runtime WGSL effects with `EFFECT_ERROR`, and needs no canvas to export. `createRenderer(binding, canvas, mode)` in `alpha2/renderer-choice` makes the renderer a mode asks for (`"auto"` draws on a hardware GPU, else on the CPU renderer, as the native host's `auto` does) and says which it made. `detectBrowserCapabilities()` reports which renderer `"auto"` gets on the calling thread (`renderer`), probing WebGL2 on an `OffscreenCanvas`, as render hosts draw; a worker host's answer comes from `WorkerRenderBackend.detectCapabilities()`.
- A project is the engine's JSON document. `alpha2/project` has its TypeScript types, tick conversions and `validateProject`, which reports what the engine would refuse before the document is sent; `alpha2/builder` writes one with times in seconds. `loadProject` checks the document again and throws what it refuses.
- `setPreviewScale(scale)` sets the preview's size as a multiple of the project's (default 0.5), and `setPreviewShutterSamples(samples)` how many shutter samples the preview averages a clip or transform node marked `motion_blur` from: at most `samples` rounded down to a power of two (default 8), `0` to draw them unblurred, `undefined` for as many as the project's `settings.shutter` allows. Export always uses the project's shutter. On the CPU renderer every sample costs about as much as drawing the layer once more, so a preview there may want `0` or `2`.
- `renderAt(ticks)` returns JSON that names the sources it had no frame for (`missingSources`, `missingFrames`). The engine decides which frame of each source a time needs: `frameNeeds(ticks)` lists them with the exact source time, and the application decodes and uploads those (`uploadVideoFrame` for a `VideoFrame`, `uploadRgbaFrame` for pixels at a source time, `uploadRgbaImage` for a still). `FrameSupply` in `alpha2/frame-supply` does this for a decoder per clip, and keeps the uploads within a byte budget. A need of a clip that mixes frames (`frame_interpolation: "mix"`) carries `following: true`: upload the frame after it at its own time and link the two with `followVideoFrame`, or say there is none with `holdVideoFrame`; until one of the two the frame stays missing. `FrameSupply` does both when its decoder answers `following`, as `WebCodecsVideoDecoder` and `MediabunnyVideoDecoder` do. The upload methods supply the frames of the media sources a project declares; they are not a way to draw. The engine's promises (the same project and files give the same frames and export bytes, and its caches reuse a frame only while its inputs are unchanged) hold for frames that are the source's decoded media. For pixels an application draws itself and uploads under a source, there is none: the engine cannot know what they depend on, and the native host, which reads every input from files, never sees them. Graphics the engine cannot draw from the project come in as media, such as an image sequence or a video with alpha.
- A composition's `time_offset` node shows its input as it is at another time, so an echo or a trail is offsets merged with falling opacity. What the node reads is drawn once more, and every video in it (a `clip` node of a video clip, a `media` node) is one more frame need per frame, with the reading step as its `readerId` (`earlier/clip`): the application decodes that video at two times at once, with a decoder and its frames in memory for each, as `FrameSupply` does per `consumerId`. Four taps of one video are five decoders. `lintProject` reports a clip that reads one video at more than four other times as `many_shifted_reads`. A still or a generated picture under an offset costs only its drawing.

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

A `waiting` ticket names the source frames the next frame needs (`missingFrames`); upload them and ask again, and the export continues at the same frame. `beginExportFrame` can be called again before a readback resolves, so that the GPU renders the next frame while the last one is read back. `exportToSink` in `alpha2/exporter` runs an export this way into an encoder sink, and `MediabunnySink` in `alpha2/mediabunny` is a WebCodecs sink for it that writes MP4, MOV, MKV or WebM. A file of sound alone is `MediabunnyAudioSink`, a sink for `renderOfflineAudio` in `alpha2/audio`: WAVE with PCM (`pcm-f32`, `pcm-s24` or `pcm-s16`), or one AAC or Opus track in MP4, MOV, MKV or WebM. Given the mix it is an export without video; given a tap's channels (`audioTapChannel`) it is a stem.

## Audio

The engine mixes the project's audio. The application uploads each source's decoded audio, resampled to the project's sample rate (`uploadAudioBlock`), and `renderAudio` mixes a block of the timeline: clip gain, pan, fades and effects; track gain, pan, mute, solo and effects; buses; and the master bus. A block that needs audio the engine does not have yet is listed by `audioMissingSources` rather than mixed with a gap.

`audio.buses` names up to 64 buses, each with `gain`, `pan`, `muted`, `solo` and `effects` like a track's. A track or a bus plays into the bus its `output` names (the master when absent) and copies itself into other buses through up to 8 `sends` (`{ "to": bus, "gain", "tap" }`), each with its own animated gain, taken after the fader and pan (`post_fader`, the default) or before them (`pre_fader`). Outputs, sends and keys must form no cycle. Every sum adds its inputs in a fixed order and every path stays aligned whatever its effects delay, so a routed mix is the same samples on every platform, for every block size and after a seek. A muted track or bus is silent on its output, its sends and as a key. With a solo anywhere, an output or send is heard when its source is soloed or fed by something soloed, or its target is soloed or feeds something soloed.

A clip, a track, a bus and the master each take a chain of up to 16 effects: `eq` (bands of eight shapes: `peaking`, `low_pass`, `high_pass`, `low_shelf`, `high_shelf`, `notch`, `band_pass`, `all_pass`), `compressor` (soft knee, makeup gain, peak or RMS detection, a filter before the detector), `expander` (with `hold_ms` and a high `ratio`, a gate), `ducker`, `delay`, `reverb` and `matrix` (a two-by-two gain matrix over the stereo pair: width, swap, mono, polarity, balance). A `compressor` and an `expander` on a track, a bus or the master can follow another track or bus instead of their own input, and a `ducker` always does: `"sidechain": { "track": id }` or `{ "bus": id }`, read after that node's effects and before its fader, whatever is soloed. A clip's effects take no `sidechain`. A de-esser is a compressor whose `detector_filter` is a high-pass; multiband compression is sends through pass filters into compressors.

Levels and shapes of effects animate like `gain` and `pan`, by keyframes or a data binding: a band's `frequency_hz`, `q` and `gain_db`; `threshold_db`, `ratio`, `knee_db`, `makeup_db` and `range_db`; a ducker's `threshold` and `depth_db`; a delay's `feedback` and `mix`; a reverb's `mix`; a matrix's gains. They are written as tagged objects (`{ "mode": "constant", "value": -18 }`), never bare numbers. Times and sizes are plain numbers (`attack_ms`, `release_ms`, `hold_ms`, `lookahead_ms`, a delay's `time_ms`, a reverb's `room_size` and `damping`). A parameter is evaluated at every 32nd sample of the effect's own input, counted from timeline zero, and the effect moves in a straight line between two such points. The AudioWorklet master of `alpha2/audio-timeline` holds constants: `encodeMasterAudio` throws a `RangeError` for an animated parameter or a keyed effect, and such a master previews through `configureEngineMixedAudio`.

`setAudioTaps` chooses up to 32 tracks or buses to read beside the mix (`[{ "node": { "bus": "music" }, "tap": "post_fader" }]`; `pre_fader` reads before the fader and pan). After `renderAudio`, `audioTapChannel(index, channel)` holds each tap's samples for the same block, sample for sample in line with the mix and before the master. A tapped track or bus is mixed even when a solo leaves it out; a muted one taps silence. Setting taps resets the mixer as a seek does. `setAudioLevels(true)` makes `audioLevels()` return, for every mixed track and bus and for the master output, the peak and the RMS of each channel over the block (`[{ node, startSample, frames, peak, rms }]`; `node` is `null` for the master). Neither changes a sample of the mix.

A clip plays every channel of its audio stream folded by speaker position, or, with `audio.channel_map`, what the map says: `left` and `right` are each a list of `{ "channel": index, "gain": weight }` (gain 1 when absent, from -16 to 16, negative inverts polarity; terms naming one channel add; an empty list is silence). A mono project plays the average of the two. `audio.stream` chooses which of the file's audio streams the indices count over. `fade_in_shape` and `fade_out_shape` are each `linear` (the default) or `equal_power`.

A clip at a speed other than 1 is resampled, so its pitch moves with its speed, unless `audio.preserve_pitch` time-stretches it instead. `audio.pitch_cents` (-2400 to 2400; 100 cents are a semitone) shifts a clip's pitch without changing its length: from the source's pitch with `preserve_pitch`, from the pitch the speed gives without it. The shift is a time stretch followed by resampling, so formants move with the pitch: it is fit for speech and for intervals of a few semitones, while music and wide intervals sound rougher. Loops and freezes take neither. A clip whose `time_map` is a `curve` (keyframed source time: speed ramps, reverse play and holds in one clip) is resampled along its curve, or with `preserve_pitch` stretched one rising or falling stretch at a time, and is silent where the curve stands still; [Keyframes and curves](https://github.com/alpha2-sh/alpha2/blob/main/docs/animation.md#time-curves) has the rules.

For preview, `alpha2/audio-timeline` moves the mixed blocks to the audio thread through a ring in shared memory, which needs a cross-origin isolated page (`canShareAudioMemory()` says whether this page is one), and `alpha2/audio-worklet` plays them in an AudioWorklet. `alpha2/loudness` measures loudness (ITU-R BS.1770-4, EBU R128) and plans normalization; `alpha2/waveform` computes waveform summaries.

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

A source no decoder gives a first frame of is refused with `DECODE_UNAVAILABLE` (its `facts` name the codec and the browser's error), frames without planes with `PLANAR_DECODE_UNAVAILABLE`, and a frame the browser cannot read back with `FRAME_UNREADABLE`.

A timeline input needs `timelineFrame(time, width, height)`, such as the CPU renderer's `readRgbaAt`, and an audio input `audioBinding: wasm`. An audio extractor over the timeline needs `timelineAudio`, which mixes the timeline's sound: `engineTimelineAudio(engine, supply)` does on an engine with the project loaded and no other mixing to do, the master output or the track or bus `input.node` names, and `mediaAudioSupply(engine, media, wasm).supply` uploads what each block reads from the sources' files. `loadPlugin(manifest, sha256)` in `alpha2/plugins` loads an [extractor plugin](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md)'s wasm artifact, checked against its pinned hashes, with `onProgress` as its files arrive and `supplied` filling its resource slots (a `File`, or a directory handle or a directory picker's files); run `plugin.extractor(params)`, which records `made_by.plugin` with the slot files it read. `transferablePlugin(plugin)` is a value `postMessage` copies to a worker, where `restorePlugin` makes the plugin again without fetching or compiling it. `parsePluginManifest(text)` checks a manifest by the same rules without fetching anything, for an interface that shows a plugin before it is installed, with `about` and the outputs' `label`s. `applyEdit` in `alpha2/apply-edit` then applies data to the project, such as `remove_ranges` over silences.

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

- `facts` describes the files the spec names: `{ media: { [path]: { width, height, frame_rate, duration_ticks, has_audio } }, texts: { [path]: text } }`. A video the spec plays unmuted needs `has_audio`.
- Fonts are font file bytes; text needs at least one font.
- `compileCompose` takes no templates: bind a spec's own templates with `bindTemplate` first (its `templates` option names node templates; `theme` replaces a video template's theme). Built-in `alpha2/` template nodes expand at compile time; `builtinTemplates` lists them.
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

`alpha2/worker` runs the engine in a worker that owns the GPU device and an `OffscreenCanvas` (`installRenderWorker`, `createWasmRenderWorkerHost`), and `WorkerRenderBackend` drives it from the page. The host's `renderer` option is `"auto"` (WebGPU, else WebGL2, on a hardware adapter, else the CPU renderer), `"gpu"` (any adapter, software ones included) or `"cpu"`; `WorkerRenderBackend.rendererChoice` says which renderer the worker made and why it draws on the CPU, as the native host's `renderer` and `rendererReason` do. `Alpha2Player` in `alpha2/player` presents times through such a backend: it serializes presentations (one runs and only the latest request waits), asks for the frames a presentation lacks and shows them once they arrive, and recovers a lost GPU through `GpuRecoveryLadder` (`alpha2/gpu-recovery`): the GPU again after a first external loss, the CPU renderer once the loss was the work's own (`GPU_DEVICE_HUNG`), recurred at the same frame, or the page has lost the GPU twice (the browser withdraws GPU access after its next reset). A recovery that needs a new canvas takes one from the player's `replaceSurface` option; `@alpha2-sh/react` supplies it.

## Subpaths

| Import | What it has |
| --- | --- |
| `alpha2/wasm` | The engine: `init`, `WebEffectRegistry` (rendering, export, audio mixing), and the engine's functions for rate control, captions, loudness and waveforms. |
| `alpha2/project` | The project document's types and limits, tick conversions, `validateProject`, `diagnoseProject`; `audioRouting` (the graph of outputs, sends and effect keys the engine mixes, and what mute and solo leave heard and mixed); `dataReferences` (where a project reads data) and `bindableProperties` (where it could, with the data kinds each place reads). |
| `alpha2/builder` | `ProjectBuilder`: documents from seconds, with generated ids. |
| `alpha2/edit` | Editing operations on a project: split, trim, ripple, roll, slip, slide, retime, insert, overwrite, append, move. A clip on a time curve keeps its curve through each of them. |
| `alpha2/apply-edit` | `applyEdit`: the engine's edit operations that apply data to a project (`remove_ranges`, `split_at`, `bake`), the same canonical result on every surface. |
| `alpha2/extract`, `alpha2/plugins` | `runExtractor`: extractors of your own over a source or the timeline, decoded in the browser; `loadPlugin`: [extractor plugins](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md) run sandboxed; `parsePluginManifest` and the `MAX_PLUGIN_*` limits. |
| `alpha2/extractor` | The extractor contract every surface shares (`Extractor`, `ExtractorDescriptor`, `ExtractRun`, `ExtractResult`), types only, without a media library. |
| `alpha2/compose`, `alpha2/compose-wasm` | Compose specs and templates (`loadCompose`, `composeRequirements`, `compileCompose`, `bindTemplate`, `templateDataSchema`, `lintTemplate`, `diagnoseSpec`, `diagnoseTemplate`, `builtinTemplates`), and the wasm module they load. See [Compose](#compose). |
| `alpha2/diagnostics` | The diagnostics report's types (`DiagnosticReport`, `Diagnostic`, `DiagnoseOptions`). See [Diagnostics](#diagnostics). |
| `alpha2/captions` | SRT and WebVTT import into caption tracks; `<b>`, `<i>` and `<u>` become bold, italic and underlined runs. |
| `alpha2/geometry` | Shape geometry for editors, from the engine's own code: item bounds, hit tests, nearest points, path lengths, trims, resampling, convert to path, motion paths. |
| `alpha2/layers` | Where each clip of a frame lies on the canvas, from the engine's own transform: the corners of its layer and of its source's picture, whether it draws, its opacity and transform. |
| `alpha2/curves` | Keyframe curves for editors. Curve arithmetic bit for bit as the engine's (`cubicBezierAt`, `valueCurveAt`, `curveValueAt`, `stepsAt`, `pointsAt`, `timeHandlesValid`, `timingCurveBetween`, `valueCurveBetween`), and services from the engine's own code: control points, value and velocity, range, inserting a keyframe without changing the curve, timing curve and value curve conversions, computed tangents, handles from other tools' numbers, extrapolation written out as keyframes, the angle of a position's path, a position on a path written as keyframes, named easings and springs. For a clip's time curve: a curve from speed points, source time and speed at a time, the curve's segments, a clip's stretches, an inserted keyframe, computed tangents, and the source time of a timeline time and back for every time map. |
| `alpha2/layout` | Layout generators: `measureLayout` (where every box lies and what overflows, laid out with the engine's fonts, pixels those of the project canvas) and a builder from CSS-like props, flexbox and grid. See [docs/layout.md](https://github.com/alpha2-sh/alpha2/blob/main/docs/layout.md). |
| `alpha2/effects` | Effect, transition and generator definitions and the built-in catalog's types; `RuntimeEffectRegistry`, a typed wrapper for registering WGSL effects and effect resources at run time. |
| `alpha2/extensions`, `alpha2/extensions-wasm`, `alpha2/extensions-pdf-wasm` | SVG, animated image, Lottie, OpenEXR, image sequence, LaTeX and PDF sources, from their own WebAssembly modules (`loadExtensions`). After an abort a module restarts asynchronously; `ready()` resolves once it takes calls again. |
| `alpha2/wasm-module` | `WasmModule`, which loads a wasm-bindgen module once per realm and restarts it asynchronously. |
| `alpha2/text` | Text rasterizers: `WasmTextRasterizer` (the engine's, the same pixels as a native export, including styled runs, shaped boxes, highlights and pushed or revealed animation) and `OffscreenTextRasterizer` (the browser's). |
| `alpha2/assets` | Media identity, proxies and conform reports. |
| `alpha2/frame-supply` | `FrameSupply`: decodes and uploads the frames a time needs. |
| `alpha2/media` | Decoder contracts, `WebCodecsVideoDecoder`, `DecoderRefillCoordinator`. |
| `alpha2/mediabunny` | Decoders, an MP4, MOV, MKV and WebM sink, and a sink for files of sound alone (those and WAVE), on mediabunny (an optional dependency). |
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
| `alpha2/audio-timeline`, `alpha2/audio-worklet`, `alpha2/audio-worklet-processor` | Real-time audio: the shared ring, its pump, and the AudioWorklet and its processor module. |
| `alpha2/loudness`, `alpha2/waveform` | Loudness measurement and normalization; waveform summaries. |
| `alpha2/robustness` | Browser capability detection. |
| `alpha2/schema/*` | The engine's JSON Schemas and catalogs (`project.v1.schema.json`, `compose-core.v1.schema.json`, `compose.v1.schema.json`, `effects.v1.json`, `project-limits.v1.json`, `easing-presets.v1.json`, `plugin-manifest.v1.json`) and the schema reference (`schema/reference/`: `index.json`, `index.md` and one Markdown file per group, written to be read by a person or a model; its README says how to look a name up). Files, not modules: read one with `fs` at `fileURLToPath(import.meta.resolve("alpha2/schema/reference/index.json"))` in Node, or as a bundler's asset import. |
| `alpha2/schema/project.v1.d.ts` | The project document's types as one TypeScript declaration file, the text of `alpha2/project`'s generated types. |
| `alpha2` | `alpha2/assets`, `audio`, `audio-timeline`, `audio-worker`, `audio-worklet`, `compose`, `containers`, `effects`, `exporter`, `export-metrics`, `extensions`, `frame-supply`, `gpu-recovery`, `hdr-frames`, `loudness`, `media`, `player`, `project`, `rate-control`, `renderer-choice`, `robustness`, `text`, `waveform` and `worker` in one import. |

Each module's declarations document its API.

## Releases

`alpha2`, `@alpha2-sh/editor`, `@alpha2-sh/react`, `@alpha2-sh/node`, the Python package and `alpha2-host` work together only when they are the same release; before 1.0 no release is compatible with another, and the packages pin each other exactly. The capability report names the engine's release and the project schema it reads (`release`, `projectSchemaVersion`). Documents are checked against the running release: every object of the project format refuses fields it does not know, `schema_version` stays `1` until 1.0, and no release converts the documents of another, so a document written for one release can be refused by the next with `INVALID_INPUT` naming the field. Each release's CHANGELOG marks what it breaks. An application that updates its parts separately keeps them on one release ([Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases)).

## License

MIT, copyright Alpha2 contributors. The package includes [`THIRD_PARTY_NOTICES.md`](https://github.com/alpha2-sh/alpha2/blob/main/THIRD_PARTY_NOTICES.md) for the components built into it, and `wasm/rust-crate-licenses.md` with the licenses of the Rust crates the wasm modules are compiled from.
