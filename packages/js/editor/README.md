# @alpha2-sh/editor

An editing SDK for alpha2: editing sessions over the engine's project document, with typed commands, validation and undo, and a browser bridge that previews, plays and exports the document with the [`alpha2`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/alpha2/README.md) engine.

## Install

```sh
npm install @alpha2-sh/editor alpha2
```

`alpha2` is a peer dependency at the same version as this package. React is an optional peer, needed only for `@alpha2-sh/editor/react` (React 18 or later; `peerDependencies.react: ">=18"`). The browser requirements are `alpha2`'s.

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
- `dispatch` applies one `Command` (the typed union covers the project, tracks, clips, effects, transitions, caption cues, composition graphs, assets, data sets and markers); a `transaction` applies several and is checked once, by the document it ends with. A command the document's rules refuse returns `{ ok: false, error }` and changes nothing. `canExecute` asks without applying.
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

- `data.remove` is refused with `data_referenced` while anything reads the set; `error.details.references` lists the places (`dataReferences` from `alpha2/project` lists them for any project). `asset.remove`, `clip.delete` and `track.remove` are refused the same way while a data set is anchored to the source or a binding reads through the clip.
- Timeline commands keep data consistent as the engine's edit operations do: a ripple that reaches every track (every other track sync-locked) cuts or opens timeline-anchored sets with the timeline, a split points the right part's bindings that read through the clip at the new part, and a pasted clip's bindings through itself read through its new id. Source-anchored sets never change.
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

- In a page, `bridge.extract(run, { plugin, signal, onProgress })` reads the source's original media held by the bridge and resolves with `{ result, read }` for `applyExtraction`. `plugin` is a plugin the app loaded with `loadPlugin`, shared by many runs, or `{ manifest, sha256, fetch? }` for the bridge to load; `onProgress` reports its files as they arrive (`phase: "load"`), then the extraction. `bridge.extractCapabilities()` says what it runs, for `pluginProblem` from `alpha2/plugins`. It reads a source or the timeline, whose frames it draws on a CPU renderer of its own as every surface reads them, and whose sound it mixes on an engine of its own as an export does: the master output, or the track or bus `input.node` names.
- `bridge.conform()` lists data sets made from media that has since changed in `stale_data`; their `made_by` says how to run them again.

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

- A file the application keeps on disk or a server can be imported, relinked or read as sequence frames without a `File`: pass a media reference `{ url, name, path? }` whose URL answers `Range` requests (`206` with `Content-Range`, readable from the page's workers, with CORS when cross-origin). The bridge reads it by range wherever it reads media (import probes, hashing, preview, proxies, extraction, browser export), and refuses a URL that does not answer ranges (`unreadable_media`).
- Import checks each file with the engine (media, fonts, `.cube` LUTs, SRT and WebVTT captions through `importCaptions`) and adds it to the document in one undoable step. `importSequence` imports numbered PNG or OpenEXR files as one image sequence. A source whose provider reads no file, such as a LaTeX formula (`{ format: "latex", latex, font_size }`), is kept in the project itself: `putProviderSource` adds or edits one in one undoable step, with `then` commands (such as the clip that shows it, sized from what the source opened at) in the same step, and it draws in preview and both exports with no file to relink.
- `bindPreview` draws on a canvas. With `runtimeAssets.workerFactory`, a worker running the `@alpha2-sh/editor/preview-worker` entry renders the preview off the main thread; without one, or when the worker fails, the main thread does. `extractWorkerFactory` (`@alpha2-sh/editor/extract-worker`) runs `bridge.extract`'s plugins off the main thread, one worker per run that a cancel terminates at once; `hashWorkerFactory` (`@alpha2-sh/editor/hash-worker`) and `extensionsWorkerFactory` (`@alpha2-sh/editor/extensions-worker`, with `extensionsWasmUrl` and `extensionModuleUrls` such as `{ pdf }`) move file hashing and SVG, animated image, Lottie, OpenEXR and PDF reading into workers too.
- `seek`, `play` and `pause` move the playhead; with audio, playback follows the audio clock. Audio preview needs a cross-origin isolated page; editing and video preview do not.
- `subscribeAudioLevels(listener)` feeds meters: each block of preview audio's peak and RMS for every track and bus the mix runs and for the master, delivered when the block is heard. Levels are measured only while a listener is subscribed.
- `startExport` returns a job with `result`, progress (`subscribe`) and `cancel`. `container` (`mp4` by default, `mov`, `mkv` or `webm`) names the file and decides the codecs: an absent `videoCodec` or `audioCodec` is the container's default (H.264 and AAC, or VP9 and Opus for WebM, with Opus where a browser cannot encode AAC in MP4 or MKV), and one the container does not offer is refused. The output goes to a temporary file in the origin's private storage by default (`release()` deletes it), to a file the user picked (`output: { kind: "file", handle }`), or to memory (`output: { kind: "memory", maxBytes }`). Whether the browser encodes a codec is the browser's to say: `bridge.videoEncoders()` asks ahead, and an export with a codec the browser does not encode is refused before it renders. `video: false` writes the mix alone, as the only stream of the file or, with `container: "wav"`, as PCM (`pcm-f32` by default, `pcm-s24` or `pcm-s16`), over the range an export with video covers; no frame is rendered and no GPU device is opened. `stems` (`[{ node: { track } | { bus }, tap?, container?, audioCodec?, output? }]`, at most 32) writes each track's or bus's signal as an audio file of its own beside either kind of export, read before the master, so without the master effects, gain and limiter; the artifact lists them in `stems`.

## React

`@alpha2-sh/editor/react` has `EditorProvider`, `useEditor`, `useEditorSelector(selector, equal?)` and `EditorPreview`, which binds a bridge's preview to a canvas it makes:

```jsx
<EditorProvider editor={editor}>
  <EditorPreview bridge={bridge} onError={reportError} />
</EditorProvider>
```

The application owns the session: unmounting the provider does not dispose it.

## Native export

`@alpha2-sh/editor/native-client` (`createNativeClient({ baseUrl })`) exports a document on an HTTP export service that the application runs, for example on top of [`@alpha2-sh/node`](https://github.com/alpha2-sh/alpha2/blob/main/packages/js/node/README.md). It uploads the document's media (`bridge.nativeAssets`) and follows the job to a downloadable file. Media imported from a reference with a `path` is not uploaded: the render request carries it in `paths` (`{ [kind]: { [id]: path } }`, the kinds and ids of the upload URLs), for a service on the same machine to read in place of an upload. A service that takes `paths` should accept them only from pages it trusts and only under directories it allows. A job the service no longer has (an expired lease, a restarted service) is allocated and uploaded again by the next attempt, and an error status is classified by `failureClassOfHttpStatus` from `alpha2/export-failure`: a body past the service's limit (413) fails at once as `RESOURCE_LIMIT`, and 429 or 503 retries as `RESOURCE_BUSY` after `Retry-After`.

## Releases

This package, its `alpha2` peer and `alpha2-host` work together only when they are the same release; before 1.0 no release is compatible with another, so the peer is pinned to this package's own version. `bridge.capabilities` names the engine's `release` (once a preview is bound) and its `projectSchemaVersion`. Documents are checked against the running release: every object of the project format refuses fields it does not know, `schema_version` stays `1` until 1.0, and no release converts the documents of another, so a document written for one release can be refused by the next with `INVALID_INPUT` naming the field. Each release's CHANGELOG marks what it breaks. Open a stored document with the release that will render it, and export natively with the host of that release ([Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases)).

## License

MIT, copyright Alpha2 contributors.
