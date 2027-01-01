# @alpha2-sh/editor

An editing SDK for alpha2: editing sessions over the engine's project document, with typed commands, validation and undo, and a browser bridge that previews, plays and exports the document with the [`alpha2`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/alpha2/README.md) engine.

## Install

```sh
npm install @alpha2-sh/editor alpha2
```

`alpha2` is a peer dependency at the same version as this package. React is an optional peer, needed only for `@alpha2-sh/editor/react` (React 19.3 or a later 19; `peerDependencies.react: "^19.3.0"`). The browser requirements are `alpha2`'s. The package has ES modules only, which `require()` loads too on Node.js 22.21 or a later 22, and 24.5 or later.

The development server of Vite 7 and earlier copies a dependency's modules without their `.wasm` files and answers a web page for them: set `optimizeDeps: { exclude: ["alpha2"] }` in its configuration. Vite 8 and `vite build` need nothing.

## Documents and commands

The root import is the editing core. It loads no DOM, React, WebAssembly or audio, so it also runs in Node.js.

```js
import { createEditor, createEmptyDocument, serializeDocument, parseDocument } from "@alpha2-sh/editor";

const editor = createEditor({ document: createEmptyDocument({ width: 1280, height: 720 }) });
const result = editor.dispatch({
  type: "track.add",
  track: { id: "video", name: "Video", kind: "video", clips: [] },
});
if (!result.ok) throw result.error; // an EditorError with a `code`
editor.undo();
editor.redo();
const json = serializeDocument(editor.document); // portable JSON; media bytes stay apart
const reopened = parseDocument(json);
editor.dispose();
```

- An editor document holds an engine project (`document.project`), the editor's metadata, and a descriptor of each asset. `serializeDocument` and `parseDocument` write and read it as JSON; `parseDocument` also reads a plain engine project.
- `dispatch` applies one `Command` (the typed union covers the project, tracks, clips, effects, transitions, caption cues, composition graphs, assets, data sets and markers); a `transaction` applies several and is checked once, by the document it ends with. A command the document's rules refuse returns `{ ok: false, error }` and changes nothing; a result that breaks a rule of the project model is `invalid_result`. `canExecute` asks without applying.
- `transition.add`, `transition.resize` and `transition.remove` move only the start of the incoming clip, which shows its trimmed head over the end of the clip before it. A head that is too short is refused with `outside_source`; a still, a title without animation or an adjustment always has enough.
- `clips.delete` removes a selection in one command, and with `ripple` closes the time its clips leave on their tracks and on sync-locked ones, so picture and sound cut at the same times go together.
- Every change that commits is one undo step. The history keeps up to 120 steps and 64 MiB by default (`createEditor({ historyLimit, historyByteLimit })`).
- `beginGesture()` previews a drag: each `update(command)` shows a candidate in `editor.draft` without touching the document or the history, and `commit()` adds one undo step (`cancel()` adds none).
- `subscribe`, `getSnapshot` and `subscribeSelector` notify views of changes. A refusal is an `EditorError`, whose `code` says which check failed.

## Data sets

A project's data sets (tracking points, levels, words, intervals an extractor returned) are changed by commands, so adding one and binding to it is one undo step.

```js
import { dataValue } from "@alpha2-sh/editor";

editor.dispatch({
  type: "transaction",
  commands: [
    { type: "data.put", dataSet: faceTrack }, // replaces the set with its id in place
    {
      type: "clip.update",
      id: "title",
      patch: { visual: { position: dataValue({ data: faceTrack.id, channel: "face", via: { clip: "interview" }, space: "canvas" }) } },
    },
  ],
});
```

- `copy` and `paste` keep what lies between the copied clips: transitions, mattes, node positions and group names. The pasted clips get new ids, and a pasted clip is matted by the pasted copy of its matte when that was copied too. `clips.insert` puts such a set of clips and transitions down in one command.
- `data.remove` is refused with `data_referenced` when anything in the resulting document still reads the set (in a transaction, the document it ends with); `error.details.references` lists the places (`dataReferences` from `alpha2/project` lists them for any project). `asset.remove`, `clip.delete` and `track.remove` are refused the same way while a data set is anchored to the source or a binding reads through the clip.
- Timeline commands keep data consistent as the engine's edit operations do: a ripple that reaches every track (every other track sync-locked) cuts or opens timeline-anchored sets, and moves markers and the export range, with the timeline, a split points the right part's bindings that read through the clip at the new part, and in a paste the bindings that read through a clip pasted with them read through the new clip. Source-anchored sets never change.
- Keyframe helpers throw `data_bound` on a value that follows data (`isDataBound`). `setHandles` takes any time handles the engine does and throws `invalid_curve` for ones that run the curve backwards; it does not clamp. `handlesOf(interpolation, from, to)` gives a `cubic_bezier`'s handles and, between two different values, a `value_bezier`'s in the same fractions; for control points in the value's own unit, and for value curves between equal keyframes, use `curveSegments` from `alpha2/curves`.
- A clip's `time_map` may be a `curve`, source time keyed over timeline time ([Keyframes and curves](https://github.com/alpha2-sh/alpha2/blob/main/docs/animation.md#time-curves)). `clipSourceTime` gives the source tick the engine shows for it. `clipTimelineTime` answers `undefined` for one, since a curve may show a source time several times or never; `clipTimelineTimes` in `alpha2/curves` gives every answer. `clip.retime` scales the curve's keyframe times with the clip (`collapsed_time_map` when two would share a tick) and `clip.slip` moves its source times inside the source range.
- `clip.update` takes `frame_interpolation` (`hold` or `mix`: the weighted sum of the two frames around the source time). The preview mixes sources its decoders read; a source read by seeking a media element or through an extension provider holds in the preview, while an export mixes it.
- A replaced set is held whole in the undo history, so a put of a set near `MAX_DATA_VALUES` can evict most of it under the 64 MiB default.

## Edit operations

The engine's edit operations (`remove_ranges`, `split_at`, `bake`) run in the runtime you already have; the session applies the result as one undo step, refusing it (`stale_edit`) when the document changed after the project was read.

```js
// Desktop: @alpha2-sh/node computes, no WebAssembly in the app.
const request = { op: "remove_ranges", ranges: { data: "silence" }, target: { track: "v1" } };
const { project, read } = editor.editProject();
const applied = await client.edit(project, request);
const result = editor.applyEdit(applied, { read, request }); // { document, report }

// Bake a binding and drop its data set in the same step.
editor.applyEdit(baked, { read, request: bakeRequest, then: [{ type: "data.remove", id: "face" }] });
```

- In a page, `bridge.applyEdit(request, { then, label })` does all of it with the bridge's own engine and waits for the engine to load.
- Refusals (`unknown_data`, `nothing_to_bake`, ...) come from the engine call itself. Clips the operation creates keep the editor metadata of the clip they were cut from (`report.created[].from`).
- A step applied with a label (by default the operation's name) shows it as `snapshot.undoLabel` and `snapshot.redoLabel`.

## Extraction

Extractors run in the runtime too; the session puts their data sets in as one undo step. A timeline-anchored result is refused (`stale_extraction`) when the timeline changed while the extractor ran; data put in between does not count.

```js
const { project, read } = editor.extractionProject();
const { dataSets } = await client.extract({ project, assets, request, plugin: { manifest, sha256 } });
editor.applyExtraction({ dataSets, timings: {} }, { read });
```

- In a page, `bridge.extract(run, { plugin, signal, onProgress })` reads original media held by the bridge and resolves with `{ result, read }` for `applyExtraction`.
- `plugin` accepts a preloaded `loadPlugin` instance or `{ manifest, sha256, fetch? }` (`onProgress` reports `phase: "load"` while fetching, then extraction progress). The files a run's parameters ask for are fetched on the page with the same `fetch`, also when the run itself is in a worker, and kept for the next run of that instance. `bridge.pluginCapabilities()` reports what the bridge runs, extractors and processors, for `pluginProblem` in `alpha2/plugins`.
- Timeline extractions draw frames on a dedicated CPU renderer and mix audio on a dedicated engine instance (master output or `input.node`).
- `bridge.conform()` lists data sets whose source media changed in `stale_data`; their `made_by` metadata describes how to re-run them.

## Derived media

A processor plugin turns media into new media: `alpha2.denoise` a cleaner voice, `alpha2.matte` the coverage of the person in a picture. `bridge.process(run, { plugin, signal, onProgress })` runs one as `bridge.extract` runs an extractor, over a source's original or the timeline, and resolves with one file per output. Nothing in the document changes until you import a file.

```js
const range = clip.source_range;
const { outputs } = await bridge.process(
  { params: {}, input: { from: "source", source_id: clip.source_id, range } },
  { plugin: { manifest, sha256 } }, // alpha2.matte
);
const { file, madeBy } = outputs.matte;
const { assetIds: [matteId] } = await bridge.importFiles([file], { madeBy: [madeBy] });
```

- Each output has its `file` (32-bit float WAVE, or MP4 for a matte), its `sha256` and size, and `madeBy`. The file starts at the start of the range that was read, so place it where that part of the input is.
- A matte is the picture of its own clip: put it on a video track and point the other clip at it with `matte: { mode: "luma", source: matteClipId }`.
- `importFiles` records `madeBy` as the source's `made_by`: the processor, its version and parameters, what it read with the fingerprint that had, and the plugin's hashes. That is all a later run needs to make the file again.

## Browser bridge

`@alpha2-sh/editor/browser` connects a session to the engine in the browser: import, preview, playback with audio, and export to an MP4, MOV, MKV or WebM file through WebCodecs, or of the sound alone to one of those or a WAVE file.

```js
import { createEditor, createEmptyDocument } from "@alpha2-sh/editor";
import { createBrowserBridge } from "@alpha2-sh/editor/browser";

const editor = createEditor({ document: createEmptyDocument({ width: 1280, height: 720 }) });
const bridge = createBrowserBridge({
  editor,
  // URLs of alpha2/wasm/alpha2_wasm_bg.wasm, alpha2/wasm/alpha2_audio_worklet.wasm and
  // alpha2/audio-worklet-processor, as the application's bundler serves them.
  runtimeAssets: { wasmUrl, audioWasmUrl, workletUrl },
});
await bridge.bindPreview(canvas);

const { assetIds } = await bridge.importFiles(files); // from an <input type="file">
const trackId = crypto.randomUUID();
const placed = editor.dispatch({
  type: "transaction",
  commands: [
    { type: "track.add", track: { id: trackId, kind: "video", name: "Video", clips: [] } },
    {
      type: "clip.insert",
      trackId,
      clip: {
        id: crypto.randomUUID(),
        source_id: assetIds[0],
        timeline_range: { start: 0, end: 120000 },
        source_range: { start: 0, end: 120000 },
        time_map: { type: "forward" },
      },
    },
  ],
});
if (!placed.ok) throw placed.error;
await bridge.seek(0);

const artifact = await bridge.startExport({ container: "webm" }).result;
// artifact.kind "file": a temporary file in the origin's private storage; release it once downloaded.
if (artifact.kind === "file") await artifact.release();

await bridge.dispose();
await editor.dispose();
```

- **Files that start late**: an imported asset's `start` and `duration`, in seconds, are where its first picture or sound is and where it ends on the file's own timeline (`start_ticks` and `duration_ticks` of the source's fingerprint). Place a whole file from its start, not from 0: a transport stream can begin at any time.
- **Remote and ranged media**: Pass `{ url, name, path? }` for media stored on disk or a server. The URL must answer HTTP `Range` requests (`206` with `Content-Range`, accessible from workers, with CORS when cross-origin); URLs that do not support ranges fail with `unreadable_media`. A file replaced at its URL after the import (another length or another strong `ETag`; expose `ETag` with `Access-Control-Expose-Headers` when cross-origin) fails with `media_changed` instead of mixing the bytes of both. A read that meets a lost connection, a short answer or a busy server (408, 429, 500, 502, 503, 504) is tried up to four times within about two seconds; after that, and at once for any other status, the frame fails with `unreadable_media` and the next one asks again.
- **Import and providers**: Import validates media, fonts, `.cube` LUTs, and SRT/WebVTT captions (`importCaptions`) in one undoable step. `importSequence` imports numbered PNG or OpenEXR sequences. Fileless provider sources such as LaTeX (`{ format: "latex", latex, font_size }`) are added or edited via `putProviderSource` with optional `then` commands in the same undo step. `bridge.getAsset(id).report` tells what the engine found in an SVG, Lottie, animated image, sequence, OpenEXR or PDF source: `diagnostics` such as text without a font, and the `items` of a Lottie package that `selectAnimation(id, name)` takes. Files an SVG or a Lottie document refers to are given by the name it uses, `importFiles([svg], { resources: { "badge.png": file } })`, and again on a `relink`; the report names each one that is not given as `missing_image`.
- **Fonts**: An imported font is an asset of its own. While its file is not linked, the preview draws the texts that need it with the other fonts and says so in `previewIssue`, and exports, `nativeAssets` and timeline extractions are refused with `missing_asset`: relink it, remove it, or give the text another family. `bridge.conform()` lists such fonts in `offline_fonts`, and the families that no imported font has in `unmatched_font_families`, which refuse nothing.
- **Opening another document**: `editor.open` keeps the files of assets that the new document has under the same ID, content revision and content hash. All other media is offline until a `relink`: also image sequences, media imported with `contentHash: false` and documents with `resources`, whose whole content no hash names. `editor.clearHistory()` forgets the steps of relinking a restored project.
- **Workers**: `bindPreview` runs off the main thread when `runtimeAssets.workerFactory` (`@alpha2-sh/editor/preview-worker`) is provided, falling back to the main thread otherwise. Optional worker factories also offload plugins (`extractWorkerFactory` / `@alpha2-sh/editor/extract-worker`), proxies (`proxyWorkerFactory` / `@alpha2-sh/editor/proxy-worker`), hashing (`hashWorkerFactory` / `@alpha2-sh/editor/hash-worker`), and extensions (`extensionsWorkerFactory` / `@alpha2-sh/editor/extensions-worker` with `extensionsWasmUrl` and `extensionModuleUrls`).
- **Proxies**: `generateProxy(id, { longEdge })` makes a smaller H.264 copy of a source's video, `setPreviewMedia("proxies")` makes the preview read the proxies there are, and `listProxies` and `removeProxies` manage them. A proxy keeps every sound track of its original. Where the browser cannot convert one of them, it has only the track played by default, and a clip that names a track plays from the original. An HDR video, one with transparency and one whose edit list plays several parts of it get no proxy (`unsupported_media`) and play from the original. They are kept in the origin's private storage, each with the `recipe` that made it. After a release that makes proxies in another way a kept one is `outdated` in `proxyStatus(id)`: the preview reads it only while its original is offline, and `generateProxy` makes it again. An application that keeps them elsewhere, or makes them with `generateProxy` of `@alpha2-sh/node`, passes its own `proxyStore` (`ProxyStoreLike`): `find` and `generate` answer with the proxy's `record` and a `file`, and `recipe` names how the store makes proxies now (for the host, `capabilities.features.proxyGeneration.recipe`); a `record` with another `recipe`, or none, is outdated. The `file` may be a reference (`{ url, name, path? }`) to a file on disk. `createProxyStore(runtimeAssets)` makes the built-in store, for an own store to fall back to.
- **Video conversion**: `videoConversion: "browser"` on the bridge lets the browser convert SDR video for the preview, which skips copying each picture's planes but ignores how the stream places its chroma. It applies to the preview alone: `startExport` converts with the engine unless its own `videoConversion` is `"browser"`, and timeline frames given to an extractor always do.
- **Playback and metering**: `seek`, `play`, and `pause` control the playhead (following the audio clock when audio is enabled; audio preview requires cross-origin isolation). `subscribeAudioLevels(listener)` delivers per-block peak and RMS for mixed tracks, buses, and master while subscribed.
- **Export**: `startExport` returns a job with `result`, `subscribe` (progress), and `cancel`.
  - `container` (`mp4` default, `mov`, `mkv`, `webm`) determines default codecs (H.264/AAC, or VP9/Opus for WebM; Opus fallback when AAC encoding is unavailable). Query `bridge.videoEncoders()` ahead of time; unsupported codecs are refused before rendering.
  - Output goes to temporary OPFS storage by default (`release()` deletes it), a user-picked file (`output: { kind: "file", handle }`), or memory (`output: { kind: "memory", maxBytes }`).
  - `video: false` writes audio only (including `container: "wav"` with `pcm-f32`, `pcm-s24`, or `pcm-s16`) without opening a GPU device.
  - `hostAudio: { sampleRate, open(startSample) }` writes a mix the host makes itself instead of the project's: `open` returns a reader whose `read(frames, signal)` gives the next stereo block and whose `close()` ends it. The blocks are read while frames encode, so no file is mixed first. It takes no `loudness`, `stems` or `video: false`.
  - `loudness: { targetLufs, truePeakCeilingDbtp? }` normalizes the mix to a target, as on the native host: the audio is mixed once to measure it, then written with the planned gain. `artifact.report.loudness` holds what was measured, applied and written.
  - `stems` (up to 32 entries: `{ node: { track } | { bus }, tap?, container?, audioCodec?, output? }`) writes pre-master stem files alongside either export kind, listed in `artifact.stems`.

## React

`@alpha2-sh/editor/react` has `EditorProvider`, `useEditor`, `useEditorSelector(selector, equal?)` and `EditorPreview`, which binds a bridge's preview to a canvas it makes:

```jsx
<EditorProvider editor={editor}>
  <EditorPreview bridge={bridge} onError={reportError} />
</EditorProvider>
```

The application owns the session: unmounting the provider does not dispose it.

## Native export

An application renders on its own backend by giving an `ExportJob` an `ExportBackend`. `bridge.nativeAssets(document)` lists the files the export reads, for example to pass to a service built on [`@alpha2-sh/node`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/node/README.md):

```js
import { compileEditorDocument } from "@alpha2-sh/editor";
import { ExportJob } from "@alpha2-sh/editor/browser";

const { document, revision } = editor.getSnapshot();
const assets = await bridge.nativeAssets(document);
const { project, end } = compileEditorDocument(document);
const range = document.metadata.exportRange ?? { start: 0, end };

const job = new ExportJob(revision, document, {
  async run(_document, signal, progress, attempt) {
    // renderOnServer is the application's own request.
    const { url } = await renderOnServer({
      project,
      range,
      assets,
      memoryScale: attempt.profile.memoryScale,
      signal,
      onProgress: (fraction) => progress({ phase: "rendering", fraction }),
    });
    return { kind: "url", url, name: "export.mp4" };
  },
});
const artifact = await job.result;
```

- `compileEditorDocument` keeps the clips of a hidden track that something shown reads (a matte, a clip a binding reads through, a track captions take their words from). They draw and play nothing but may lie after `end`, so pass the range: without one a renderer goes on to the last clip.
- Each asset has an `id`, a `kind` (`assets`, `effect-assets`, `caption-fonts`, `proxies`, `frames`, `resources`), a `name`, and either its bytes (`blob`) or, for media imported from a reference with a `path`, that `path`. A service accepting paths should restrict them to trusted callers and allowlisted directories.
- `run` is called once per attempt. A failed attempt is retried by the policy in `alpha2/export-retry`, which reads an `ExportFailureError` (`alpha2/export-failure`) by its `failure`; any other error goes through `classifyBrowserFailure`.
- `dispose({ ok, cancelled })` runs once, when the job settles, and releases what the attempts shared.
- `requireExportFrameRate(frameRate)` throws `invalid_frame_rate` for a rate the engine cannot read.

## Releases

This package, its `alpha2` peer, and `alpha2-host` must all be on the same release; before 1.0, releases are not cross-compatible and the peer is pinned exactly. `bridge.capabilities` reports `release` and `projectSchemaVersion`. Documents are validated strictly against the running release (`schema_version` stays `1` until 1.0, unknown fields fail with `INVALID_INPUT`, and no automatic migration is performed); see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## License

MIT, copyright Alpha2 contributors.
