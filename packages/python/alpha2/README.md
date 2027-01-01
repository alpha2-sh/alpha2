# alpha2 for Python

Build, validate, and render [alpha2](https://github.com/alpha2-sh/alpha2) project documents from Python. A project is a plain `dict` in the engine's `project.v1` shape (`alpha2.types.Project`). Validation runs in-process; rendering runs the native `alpha2-host` process on the GPU, or on the CPU when no GPU is available.

## Install

```sh
pip install alpha2
```

On Linux (glibc 2.35+, not musl) `x86_64`/`aarch64`, macOS `arm64`, and Windows `x64`, this installs the matching `alpha2-host` platform wheel.

On Linux with glibc 2.34 (RHEL 9, Amazon Linux 2023) there is a wheel of `alpha2` and none of `alpha2-host`, so `pip install alpha2` finds no version to install. Install the package without it, and build `alpha2-host` from source (`cargo install alpha2-host` with the development files of FFmpeg 8.1 or a later 8.x release):

```sh
pip install --no-deps alpha2
pip install certifi
export ALPHA2_HOST_PATH=/path/to/alpha2-host
```

An older glibc, musl (Alpine) and macOS on Intel have no wheel of either: install both from a [source checkout](https://github.com/alpha2-sh/alpha2). See [Finding `alpha2-host`](#finding-alpha2-host).

## Quickstart

```python
import alpha2

project = alpha2.ProjectBuilder("Intro", width=1280, height=720, frame_rate=30)
title = project.source("image", "title.png")
project.video_track().clip(title, at=0, duration=3)

result = alpha2.export(
    project.build(),
    "intro.mp4",
    assets=project.assets(),
    on_progress=lambda p: print(f"{p.completed}/{p.total}"),
)
print(result["output"], result["videoPipeline"], result["frames"])
```

- `alpha2.export`, `alpha2.conform` and `alpha2.capabilities` run on a shared `HostClient`; make
  your own (`alpha2.HostClient(concurrency=2)`) to bound or separate them.
- `export` renders from time 0 to where the project ends (its last clip or caption cue) at the
  project's frame rate unless `start_ticks`, `end_ticks` or `frame_rate` say otherwise, and returns
  the host's export result (`alpha2.results.ExportResult`, with `output`). `on_progress` receives
  `ExportProgress(phase, completed, total, restarted)`: `restarted` is true on the first report
  after the export started over (the host moved a GPU-resident export to the readback path, or the
  client reran it with software decode after a hardware decoder stalled). `completed` goes back to
  0 only in such a report and where the phase changes, as from `samples`, while `stems` are mixed,
  to `frames`.
- `alpha2.export_audio(project, "mix.wav", assets=...)` writes the mix alone, with no video: PCM in
  a WAVE file (`pcm-f32` by default; `audio_codec="pcm-s24"` or `"pcm-s16"`), or one AAC or Opus
  stream in `.m4a`, `.mp4`, `.mov`, `.mkv` or `.webm`, over the range `export` covers. The host
  opens no renderer or GPU device for it, so it runs on a machine without a GPU, and it returns an
  `alpha2.results.AudioExportResult`. `stems=[{"node": {"bus": "music"}, "output": "music.wav"}]`,
  on `export` or `export_audio`, also writes that track's or bus's signal as a file of its own,
  read before the master (`"tap": "pre_fader"` reads it before its fader and pan); at most 32.
  When moving one file into place fails, those already moved stay and the error lists them in
  `details["outputsInPlace"]`.
  `python -m alpha2 export --no-video` is the command-line form; `--overwrite` replaces a file
  already at the output.
- The package installs no command. Its command line is `python -m alpha2` with `install`,
  `export`, `still`, `mcp`, `capabilities` and `diagnose`. The `alpha2` program in a
  [native archive](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md) is another
  program, a media tool.
- A client keeps up to `concurrency` `alpha2-host` processes and sends each one request at a
  time, so later requests skip the start. A host serves until it decides a new process would do
  better (memory, request count, idle time) and drains; the client then starts another. A host
  takes only requests with the decode and renderer modes it started with. `client.close()`, or a
  `with` block, ends them; an idle host never keeps Python from exiting. A client that is dropped
  without either ends its hosts when it is collected, with a `ResourceWarning`.
- A client copies `os.environ` when it is made and starts every host with that copy, so changing a
  variable later has no effect on it. The module-level functions (`alpha2.export`, `alpha2.still`
  and the others) share a client that copies it at their first call. To use a changed environment,
  make a new `HostClient`.
- A forked child (`os.fork`, or `multiprocessing` with the `fork` start method) does not use the
  hosts it inherits: it starts its own on its first request, and the parent keeps its hosts.
  Capability reports the parent already had stay cached in the child.
- An existing `output` is refused unless you pass `overwrite=True`, which replaces it only once
  the export is whole. An output that is one of the export's inputs is always refused.
- Setting a `cancel` event (`threading.Event`) or pressing Ctrl-C cancels the request: the client
  sends a cancel message, and the host stops the export, removes its partial output and answers
  before the call returns. An export whose file was already finished when the cancel arrived returns
  as usual; after Ctrl-C the call still raises `KeyboardInterrupt`, so that file may be in place. A
  request that had finished some of its files, such as `stills`, raises `Alpha2AbortError` with
  their absolute paths in `details["outputsInPlace"]`; so does the `PROGRESS_CALLBACK_FAILED` error
  of an `on_progress` that raised after the file was finished. A host that does not answer within
  5 s is ended; a second Ctrl-C ends it at once. On macOS and Linux a terminal's Ctrl-C reaches your
  program only, so with a `SIGINT` handler of your own a running export goes on. The host also exits when the process that started
  it dies.
- Every failure is an `alpha2.Alpha2HostError` with a machine-readable `code` and a classified
  `failure` dict for retry policies. A host that is not ready within `host_start_timeout`
  (seconds, a `HostClient` argument, 30 by default, `None` to wait forever) is killed and the
  request fails with `HOST_START_TIMEOUT`; a host macOS has quarantined is refused before it starts
  with `HOST_QUARANTINED`, one Windows refuses by policy is `HOST_BLOCKED`, and a Linux host whose
  program interpreter is missing (musl) or whose glibc is too old is `HOST_LOAD_FAILED`. A host of
  another alpha2 release (an older `alpha2-host` on `PATH` or in `ALPHA2_HOST_PATH`) is ended at
  once and the request fails with `HOST_VERSION_MISMATCH`.
- An engine defect inside an in-process call (validation, compose, edit operations, measuring)
  raises `alpha2.Alpha2InternalError`, a `RuntimeError` with `code` `INTERNAL`.
- Options you write use snake_case (`loudness={"target_lufs": -14, ...}`); what the host reports
  keeps the protocol's camelCase keys (`result["effectiveRange"]`).

## Authoring helpers

The document is plain dicts, and the helpers write them: values, effects, a clip's `visual`,
layouts and shapes. They write the document's own field names, so a helper and a hand-written dict
mix freely, and `validate_project` checks the result with the engine's messages
([diagnostics](#diagnostics) say where and what to do).

```python
from alpha2 import effect, fx, key, keyframes, visual
from alpha2.layout import box, layout, text
from alpha2.shapes import circle, fill, shapes

card = project.generated(
    layout(
        box(
            text("Hello", font_size="40px", line_height=1.4),
            padding="12px 20px",
            background="#1e2230",
            border_radius="16px",
        )
    )
)
project.video_track().clip(
    card,
    at=0,
    duration=3,
    visual=visual(opacity=keyframes(key(0, 0.0), key(0.5, 1.0)), scale=1.2),
    effects=[effect("alpha2.effect.gaussian-blur", radius=0.002)],
)
dot = project.generated(shapes(circle((0.5, 0.5), 0.2, picture=(1280, 720)), fill("#ffb020")))
```

- `key(at, value)` takes `at` in seconds or `alpha2.Ticks`; `keyframes(*keys)` refuses keys out of
  order instead of sorting them. Every other field takes a plain value, which becomes a constant.
- A key's third argument is how it moves on: `"hold"`, an easing (`alpha2.EASING_PRESETS`,
  `cubic_bezier`, `steps`, `easing_points`), or a value curve, whose handles are in the value's own
  unit so it can move between two equal keys. `before=` and `after=` say what the value does
  outside its keys:

  ```python
  breathing = keyframes(
      key(0, 1.0, alpha2.value_bezier(0.2, 0.2)),
      key(1, 1.0),
      after="repeat",  # swells to about 1.15 and back every second
  )
  sway = keyframes(
      key(0, -5.0, easing=alpha2.EASING_PRESETS["ease_in_out_sine"]),
      key(0.5, 5.0),
      after="ping_pong",
  )
  look = visual(rotation=sway, scale=alpha2.split(breathing, breathing))
  ```

  [Keyframes and curves](https://github.com/alpha2-sh/alpha2/blob/main/docs/animation.md) says
  what every kind and mode means.
- An effect parameter is typed in the document. `fx.param` (which `effect` applies) lifts a
  `float`, a `bool`, an `(x, y)` pair and a hex color; an `int` or a 4-tuple is ambiguous and raises
  `TypeError` naming the constructors (`fx.scalar(1.0)` or `fx.enum(1)`, `fx.vec4` or `fx.color`).
- `alpha2.layout` is the TypeScript `alpha2/layout` builder: `box(*children, **props)`,
  `text(content, **props)`, `shape(items, **props)`. Length and CSS strings are not parsed in
  Python; the engine reports a bad one.

### Units

| What | Unit |
| --- | --- |
| Positions: a clip's `position` and `anchor`, a shape's `center`, path vertices | Per axis: x a fraction of the width, y of the height |
| Sizes of shapes (`rect`, `ellipse`) | Per axis, as positions: `(0.5, 0.5)` is round only on a square picture |
| Lengths: corner radii, stroke widths, dashes, blur radii, layout numbers | A fraction of the picture's shorter side |
| Font sizes (text generators, layouts) | A fraction of the picture's shorter side, or `"40px"` of the canvas in a layout |
| Letter spacing, text stroke widths, text shadow offsets and blur | A fraction of the font size |
| A text run's `font_scale` | A multiple of its text's font size; its letter spacing and stroke widths are fractions of its own size |

`circle(center, diameter, picture=(w, h))` gives a round ellipse: the diameter is a shorter-side
fraction, and `picture` is the size of what the shapes draw on (the canvas for a shapes generator,
the content box for a shape inside a layout box), so it has no default.

### Time bases

| Owner | Keyed in | Why |
| --- | --- | --- |
| A clip's `visual`, its masks, a transition | Timeline time, from the project's start | They place the clip on the timeline. |
| A composition's settings (a clip's `effects`) | Composition time, from the clip's start | The composition moves with the clip that shows it. |
| Shapes, layout and effect generators | Picture time: the source time a clip selects | A generated picture is a source, trimmed and placed by its clips as a video file is. |

A composition's `time_offset` node shows its input as it is `offset` ticks of composition time
later (earlier when negative): what the input is drawn from is sampled at that time, and a `clip`
node under it shows the clip at the matching timeline time, transparent outside the clip (where
Nuke's TimeOffset holds a clip's first or last frame). An echo is offsets merged with falling
opacity.

A keyframe in the wrong base usually falls outside the time its owner is shown.
`alpha2.lint_project(document)` reports each keyframe no frame reaches as `unreached_keyframe`,
with its owner, property and time.

### Layers

A track shows one clip at a time: clips on one track may not overlap, except where a transition
joins them. Overlapping layers are one track each, the later track drawn on top. For many layers in
one place, use `compose.Stack`, a composition `merge` node (up to 32 layers in one clip), or one
shapes or layout generator that draws them all.

### Animated text

A layout `text` takes keyframes of strings, so a count-up is one clip:

```python
count = keyframes(*(key(i / 30, str(i)) for i in range(101)))
counter = project.generated(layout(box(text(count, font_size=0.2), justify_content="center")))
```

Text holds from one key to the next: `text` writes `key`'s default `linear` as `hold`, and refuses
any other interpolation.

### Measure text

`alpha2.TextMeasurer(fonts)` measures text and layout generators with the engine's own placement
code and without a GPU. Give it the font files an export gets, in the same order: it registers the
same faces (every face of a `.ttc`).

```python
measurer = alpha2.TextMeasurer(["fonts/Inter.ttc"])
bounds = measurer.layout(card_layout, picture=(1280, 720))
title = bounds["nodes"][1]
print(title["border"], title["lineCount"], title["overflow"], title["baselines"])
words = measurer.text({"type": "text", "text": "Hi"}, canvas=(1280, 720))
places = measurer.text_layout({"type": "text", "text": "Hi there"}, canvas=(1280, 720))
print(places["words"][1]["boxes"], places["clusters"][0]["range"])
```

`text_layout` answers where each line, word and grapheme cluster of a text generator lies, as
drawn before its animators: boxes, em boxes, baselines and ink. Cluster ranges count code points
of the text (of its runs joined, for runs).

Rectangles are fractions of the picture, `(0, 0)` top-left to `(1, 1)` bottom-right; `baselines`
holds the first and last lines' alphabetic baselines as fractions of its height, to line a text up
with another or with a shape by arithmetic. Measure at the size the picture is drawn at: at another
size lines can break elsewhere. The measurer reads its fonts once, so a loop that shrinks a text
until it fits is quick; measuring releases the GIL.

## Check a frame

`alpha2.still` renders one frame of a project to a PNG, the frame an export draws there, without
encoding a video:

```python
result = alpha2.still(project.build(), 1.5, "check.png", assets=project.assets())
print(result["stills"][0]["frameTime"])  # the grid frame that holds 1.5 s, in ticks
```

- Times are seconds or exact `alpha2.Ticks`. The frame drawn is the one of the project's frame
  grid that holds the time; `frameTime` says which.
- `alpha2.stills(project, [(0, "a.png"), (2.5, "b.png")], ...)` renders up to 256 frames with one
  host, decoding once; `size=(width, height)` renders the project at another canvas size.
- The PNG is 8-bit RGBA, the picture before any video encoding. `overwrite=True` replaces an
  existing file, as for `export`.
- Without a path (`alpha2.still(project, 1.5)`, or `None` in a `stills` pair) nothing is written:
  the PNG comes back as bytes in `result["stills"][i]["png"]`, and `output` is `None`.
- From a shell: `python -m alpha2 still project.json check.png --at 1.5 --asset title=title.png`.

## Extract data

`HostClient.extract(project, request, extractor, assets=...)` runs an extractor of your own over a
source or the timeline and returns `{"dataSets", "timings"}`, data sets ready to put in the
project's `data`. The host decodes and presents the input and calls the extractor step by step;
every value it emits is validated as the project validates data:

```python
class Brightness:
    def describe(self):
        return {
            "id": "com.example.brightness",
            "version": 1,
            "input": {"media": "video", "from": ["source"], "format": "luma8"},
            "outputs": [{"name": "level", "kind": "scalars", "channels": ["y"]}],
        }

    def video(self, frame, out):
        out.sample("level", frame.time, [sum(frame.data) / len(frame.data) / 255])


with alpha2.HostClient() as client:
    result = client.extract(
        project,
        {
            "extractor": "com.example.brightness",
            "version": 1,
            "input": {
                "from": "source",
                "source_id": "interview",
                "range": {"start": 0, "end": 600_000},
                "size": 64,
            },
            "outputs": {"level": "interview-brightness"},
        },
        Brightness(),
        assets={"interview": "interview.mp4"},
    )
```

- `begin(context)`, `pass_(index, direction)`, `audio(block, out)` and `end(out)` are the other
  steps (`alpha2.extract` has the types). `request["params"]` is checked against the
  descriptor's `params_schema` first. Every step is a plain function that returns `None`: one that
  is `async` or returns a value fails the extraction, naming the method.
- Output the project would refuse fails with `INVALID_EMIT`, a step that raises with
  `EXTRACTOR_FAILED`, and a step slower than the host's `--extract-step-timeout`
  (`HostClient(extract_step_timeout=...)` in seconds, `math.inf` for no limit) with
  `EXTRACTOR_TIMEOUT`. A step that calls the client that runs it needs `concurrency` 2 or more, or
  another client: a call that no host could ever take is refused with `INVALID_INPUT`. So is such a
  call from an `on_progress`. `cancel=` and `on_progress=` work as for `export`. An extraction's
  progress (`alpha2.extract.ExtractProgress`) has `stage` (`begin`, `pass` or `end`),
  `pass_index`, `completed`, `total` (`None` for source frames) and `covered` of `span` ticks.
- A [plugin](https://github.com/alpha2-sh/alpha2/blob/main/docs/plugin-abi.md) runs inside the host instead: pass `plugin={"manifest": ..., "sha256": ...}` without an extractor. By default the host reads no manifest: a local one needs `HostClient(plugins={"root": "plugins"})`, one on the network `HostClient(plugins={"origins": ["https://plugins.example"]})`. The host verifies every file against its pinned SHA-256 and runs the wasm artifact sandboxed; failures return `PLUGIN_*` codes with `error.details`.
- A plugin whose manifest declares resource slots takes the user's own files, such as a model
  already on disk: `"supplied"` in `plugin=` maps a slot to a path (relative paths resolve against
  the working directory). The data records the files the plugin read by name and SHA-256 in
  `made_by["plugin"]["supplied"]`.
- `HostClient(plugins={...})` decides what the client's hosts allow: `"mode"` (`"off"`, `"wasm"`
  by default, or `"native"`), `"origins"` (`"none"` by default, `"manifest"` for any `https:`
  origin with a manifest's files on the same one, or a list of the `https:` origins manifests and
  files may come from), `"root"` (`"none"` by default, `"any"`, or the directory local manifests
  must lie under),
  `"isolation"` (`"process"` by default: a native artifact runs in a worker process per run, so a
  crash or a hang fails the request and not the host; or `"in-process"`), `"resource_root"`
  (where supplied files may lie: `"none"` by default, `"any"` or a directory), `"gpu"` (`"auto"`
  by default, `"off"` to deny native plugin GPU access, or `"force"`), `"warm_workers"`
  (`True` by default on multi-request hosts; `False` disposes each isolated native worker after
  its run), `"call_timeout"` (seconds one plugin call may run), `"memory_limit_bytes"` (a wasm
  plugin's memory cap, at most 2 GiB) and `"private_addresses"` (`"refuse"` by default or
  `"allow"`, for plugin downloads). Only under `"mode": "native"` does a request's `"allow_native": True` let a native
  artifact run, with the host's rights.
- `HostClient.process_plugin(project, plugin, input, outputs, *, params=..., assets=..., overwrite=False, on_progress=..., cancel=...)`
  runs a processor plugin inside the host and writes each requested derived-media output (`audio`
  as WAV, `video_matte` as MP4) to its path in `outputs`. Existing outputs are refused unless
  `overwrite=True` is set, and overwriting an input is always refused; multiple outputs publish
  only once every sink succeeds. Each output reports its `path`, `sha256`, `bytes`, `frames`,
  media parameters, and `codec` (`"vp9"`, `"h264"`, or `"av1"`) for `video_matte`;
  `result["madeBy"]["plugin"]` is in the project model's `MadeByPlugin` shape.
- An `https:` URL in `assets` or `resources` is read by range by the host, which must be allowed to:
  `HostClient(remote_media={"origins": ["https://media.example"]})` passes `--media-origins` to
  every host it starts (`"none"` by default), and `"private_addresses": "allow"` lets it reach a
  loopback or private address. Such values, and `http:` ones the host refuses, are sent unchanged;
  every other value is a path resolved against the working directory.
- The host reads documents (SVG, PDF, Lottie, LaTeX) and font files in processes of their own, so a
  file that crashes, hangs or takes memory without end fails its request, with
  `error.details["reader"]`, and not the host. `HostClient(readers={...})` sets the policy:
  `"isolation"` (`"process"` by default, or `"in-process"`), `"memory_limit_bytes"` (one reader's
  memory, from 64 MiB; 2 GiB by default) and `"call_timeout"` (one call's seconds; 30 by default).

## Apply data with edit operations

`alpha2.edit.apply(project, request)` runs one of the engine's edit operations in this process, no
host needed, and returns `Edited(project, project_json, report)`. `remove_ranges` drops ranges
(silences from an extractor, or a list on a source or the timeline) and closes the gaps,
`split_at` cuts at times, and `bake` turns data bindings into keyframes and words into cues.
`split_at` alone changes nothing the project shows or sounds, and `remove_ranges` changes only what
reached into the removed time
([exact terms](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#edit-semantics)):

```python
edited = alpha2.edit.apply(
    project,
    {
        "op": "remove_ranges",
        "ranges": {"data": "interview-silence"},
        "target": {"track": "v1"},
        "padding": 12_000,
        "min_duration": 36_000,
    },
)
```

Kept moments render as before for clip picture and sound, clip keyframes, captions, timeline-anchored data, and track, bus, and master automation; `project_json` is byte-identical across surfaces. Refusals raise `alpha2.Alpha2EditError` with `refusal` (`unknown_data`, `empty_target`, `matte_source`, `read_through`, ...). See [Edit operations](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#edit) for the full specification.

## Renderer and video decode

`renderer=` (`"auto"`, `"gpu"`, `"cpu"`; typed as `alpha2.client.RendererMode`) chooses what draws
the frames, and `video_decode=` (`"software"`, `"auto"`, `"hardware-required"`) how video is
decoded, on `HostClient(...)` for every request or per call to `export`, `still` and
`capabilities`. Unset, the host reads `ALPHA2_RENDERER` and `ALPHA2_VIDEO_DECODE`, else decides:
`auto` renderer and `auto` decode.

- `auto` renders on a hardware GPU when there is one and on the CPU otherwise, never on a software
  GPU adapter (lavapipe, llvmpipe, WARP, SwiftShader). `gpu` renders on a hardware adapter, or on a
  software one only when `ALPHA2_GPU_ADAPTER` pins it, and fails with `GPU_INIT_FAILED` otherwise;
  `cpu` renders on the CPU without opening a graphics driver (for native plugins, set
  `plugins={"gpu": "off"}` to disable plugin GPU access).
- Results and capabilities report `renderer` (`"gpu"` or `"cpu"`), `rendererReason` (why the host
  renders on the CPU), `softwareAdapter` (a pinned software adapter renders) and, on the CPU,
  `rendererThreads`; the capability report's
  `["capabilities"]["features"]` has `renderer.gpu`, `renderer.cpu` and `effects.runtime`. A
  runtime WGSL effect cannot run on the CPU renderer: such an export fails with `EFFECT_ERROR`.
- Under `auto` decode, an export whose hardware decoder stalls runs once more decoding in software.

## Compose: videos by intent

`alpha2.compose` describes a video by what it is made of and compiles it into a project. Times are
seconds, lengths are pixels of the canvas, and files are paths; effect parameters keep the effect
catalog's units (`gaussian-blur` `radius` is a fraction of the picture's shorter side). The
compiled project carries its assets, fonts and loudness to `alpha2.export`.

```python
from pathlib import Path

import alpha2
from alpha2 import compose as c

video = c.Video(
    canvas="1080p",
    body=c.Slideshow(
        sorted(Path("photos").glob("*.jpg")), seconds=6, transition=c.Crossfade(1), ken_burns=1.15
    ),
    overlays=[c.Title("Summer 2026", at=0.5, duration=4)],
    audio=c.MusicBed("music.m4a", fade_out=3),
)
compiled = video.compile(fonts=["DejaVuSans-Bold.ttf"])  # compiled.project is a plain dict
alpha2.export(compiled, "summer.mp4")
```

- Nodes: `Sequence`, `Stack`, `Grid`, `Media`, `Text`, `Color`, `Generator` (noise and patterns:
  `Generator("fractal-noise", scale=4)`), `Captions` (SubRip, WebVTT, cues
  or word timestamps), `Layout`, `Audio`, `Raw` (part of a project, as an overlay); components
  `Slideshow`, `CaptionedVideo`, `Title`, `TitleCard`, `LowerThird`, `EndCard`,
  `ComparisonGrid`, `Reframe`, `Logo`, `MusicBed`. Themes `clean-dark` and `clean-light`, or your
  own (`theme={"base": "clean-light", "accent": "#e63946"}`).
- Wrappers combine any nodes: `Group` (one layer, with `effects=[Effect("gaussian-blur",
  radius=0.01)]`, a transform and a blend mode), `Matte` (one node shown through another's alpha or
  luma), `Mask` (shapes cut out of a node), `Shape` (rectangles, ellipses, polygons and SVG paths)
  and `Box` (CSS flexbox or grid around text, shapes and any other node). `Adjustment` has no
  picture: its effects apply to everything under it (in a `Group`, the children before it), and a
  `Mask` around it limits where. Any value may move:
  `Ramp(0, 1, ease="ease-out")` or `Keys((0, 0), (1, 1))`.
- Motion: `enter=` and `exit=` on visual nodes and containers take `Fade`, `Rise`, `Slide` or
  `Scale`, timed from the node's own start and back from its own end; `Stack` and `Grid` take
  `stagger=` to move children one after another; `Text` takes `reveal=Reveal("word")` (or
  `"line"`); `Counter(0, 1200, thousands=",")` counts on the frame grid. Easings are CSS names
  (`"ease-out"`) or easing objects. All of it compiles to ordinary keyframes. `motion_blur=True`
  on `Media`, `Text` or a `Group`'s transform draws that movement averaged over the video's
  shutter (`Video(shutter={"angle_degrees": 180, "samples": 16})`).
- Helpers for hand-built projects: `alpha2.frames(30).snap(1.234)` (frame-exact seconds),
  `alpha2.EASING_PRESETS`, `alpha2.linear_gradient` and `alpha2.radial_gradient`.
- Compiling needs each file's size and length. `compile` asks the host's `conform` for them (no
  GPU), or takes them as `facts=`; with every fact given it runs without a host. The same spec,
  facts and fonts compile to the same project.
- A spec is JSON (`video.to_json()`, typed as `alpha2.compose_types.VideoSpec`, schema
  `https://alpha2.sh/schema/compose.v1.json`) that every binding compiles the same way.
- An error names where in the spec it lies (`alpha2.Alpha2ComposeError`, `.path ==
  "spec.body.items[3].path"`).

## Templates

A template is a spec with parameters: `{"template": {"id": "acme/promo", "version": 1}, "params":
[...], ...}`, its text, files and colors taken from its data. `c.bind(template, data)` fills it in
and checks the data, `c.data_schema(template)` is the JSON Schema of its data (for a form, an API
or a model), and `c.lint(template)` finds what a template should take from its data but does not.
A `node` template is a node type of its own, `{"type": "acme/card", "with": {...}}`, in any spec
compiled and any template or data bound with `templates=[...]`. `c.TEMPLATES` are the built-in `alpha2/` ones, such as
`alpha2/circle-reveal`.

```python
spec = c.bind(promo, {"headline": "Summer sale", "photo": "beach.jpg"})
alpha2.export(c.compile(spec, fonts=["Inter.ttf"]), "promo.mp4")
```

## Schemas and the schema reference

`alpha2.schemas` has the engine's JSON Schemas and catalogs as the package was built with them:
`project()`, `compose()`, `compose_core()` (the compose schema to write specs against),
`effects()`, `limits()`, `easing_presets()` and `plugin_manifest()`, each parsed once and the same
object on every call (do not mutate it). `alpha2.reference` has the schema reference, the same
schemas written as Markdown to be read by a person or a model: `index()` lists the topics
(`project`, `compose`, `effects`), their groups and every definition with its one-line summary and
the names it refers to, and `definition(topic, name)` is one definition's section.

```python
print(alpha2.reference.definition("project", "Clip"))
print(alpha2.reference.definition("effects", "gaussian-blur"))
```

The reference is documentation, generated from the schemas: its wording and file split may change
in any release, while the schemas are the contract.

## Diagnostics

`alpha2.diagnose_project(document)` reports every syntax, schema, engine, and lint (`lint.*`) problem in a project dict or JSON text (even malformed JSON with trailing commas or code fences). Each diagnostic includes `code`, `path`, `span`, `message`, and optional `help` and `fixes`. Pass `text=True` for model-readable text output and `fix=True` to apply safe fixes (`report["fixed"]`). `alpha2.compose.diagnose(spec_or_template)` does the same for compose specs and templates.

```python
report = alpha2.diagnose_project(document, text=True)
if not report["valid"]:
    print(report["text"])
```

- `validate_project` returns errors as `path: message` lines; `ProjectBuilder.build()` raises `ValueError` with the text rendering.
- CLI: `python -m alpha2 diagnose FILE` (`--fix --output FIXED`, where FIXED may be FILE itself and replaces another file only with `--overwrite`; `--json`, `--kind project|spec|template|plugin_manifest`). Switch on `code`, `severity`, and `path`; messages may change between releases.

## MCP server

`python -m alpha2 mcp` serves compose, templates, schema reference (`compose_reference`, `project_reference`), diagnostics (`check`, `lint_template`, `describe_project`), and rendering (`render_frame`, `render_video`) as MCP tools over stdio:

```sh
claude mcp add alpha2 -- python -m alpha2 mcp --font Inter.ttf --templates ./templates
```

- `--font` supplies fonts for text rendering; `--templates` loads extra template JSON files, and names a broken one on standard error and in the answer of `templates` instead of loading it; `--host` sets the `alpha2-host` binary.
- All file reads and writes are confined to `--root DIR` (default: working directory) with symlinks resolved and symlink outputs refused; `--templates` and `--font` are read at startup outside roots.
- Tools run one at a time; the server answers a ping while one runs. `notifications/cancelled` stops a render and drops a call that waits. `render_video` sends `notifications/progress` in frames to a caller that gave a `progressToken`.
- `--read-only` omits `render_frame` and `render_video`. `--max-seconds` (default `3600`) and `--max-pixels` (default `7680 x 4320`) cap render bounds.

## Finding `alpha2-host`

Lookup order: `host_path` argument, `ALPHA2_HOST_PATH`, matching `alpha2-host` wheel, shared cache archive for this version, then `PATH`.

- `python -m alpha2 install` downloads the platform release archive into the shared cache (`ALPHA2_HOST_CACHE_DIR`, else `~/.cache/alpha2`, `~/Library/Caches/alpha2`, or `%LOCALAPPDATA%\alpha2`), verified against the wheel's pinned SHA-256 (or `checksums.sha256` in a source checkout; reported in `InstallResult.verified_by`).
- Downloads honor `HTTPS_PROXY` and `NO_PROXY`, verifying via the OS certificate store (`truststore` on macOS/Windows, OpenSSL or `certifi` on Linux; `SSL_CERT_FILE` on Linux for custom roots). `ALPHA2_HOST_DOWNLOAD_URL` (or `download_url`) overrides the mirror base URL, which may hold a login (`https://user:password@host/`).
- `install_host` raises `Alpha2HostInstallError`, whose `code` is `UNSUPPORTED_PLATFORM`, `CACHE_NOT_WRITABLE`, `DOWNLOAD_FAILED`, `CHECKSUM_MISMATCH`, `EXTRACT_FAILED` or `ABORTED`. Its message shows a mirror's address without login and query.
- On macOS, clear browser quarantine with `xattr -dr com.apple.quarantine <dir>` (or download with `curl -LO`) to avoid `HOST_QUARANTINED`. On Linux, musl and glibc < 2.35 are refused before downloading. Under Microsoft Store Python, set `ALPHA2_HOST_CACHE_DIR` outside `%LOCALAPPDATA%` to share the cache.
- To use a system FFmpeg 8.1 or a later 8.x release, build from source (`cargo install alpha2-host`) and set `ALPHA2_HOST_PATH`.

## Software H.264 (OpenH264)

Where no hardware H.264 encoder is available, `alpha2-host` can load Cisco's OpenH264 binary at runtime. Neither this package nor the `alpha2-host` wheel bundles it; install it explicitly so Cisco's patent license applies:

```sh
python -m alpha2 install --openh264
```

- Downloads and SHA-256-verifies Cisco's OpenH264 binary into the shared cache (`alpha2.install_openh264()` does the same from code; `--force` re-downloads; `ALPHA2_OPENH264_DOWNLOAD_URL` / `download_url` sets a mirror).
- Active `HostClient` instances in the same process restart hosts and re-probe capabilities after `install_openh264()`.
- Set `ALPHA2_OPENH264=0` to disable loading. See [native archives](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md) for license terms and runtime details.

## Releases

This package, the `alpha2-host` wheel, and the other alpha2 packages must all be on the same release; before 1.0, releases are not cross-compatible, and a mismatched host fails with `HOST_VERSION_MISMATCH`. Documents are validated strictly against the running release (`schema_version` stays `1` until 1.0); see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## Development

The extension module lives in `crates/python` and builds with `maturin`. See [Development](https://github.com/alpha2-sh/alpha2/blob/main/docs/development.md) for full setup, or run from `packages/python/alpha2`:

```sh
uv venv -p 3.11 && uv pip install --group dev
uv pip install --no-deps -e .
.venv/bin/pytest
.venv/bin/mypy && .venv/bin/ruff check
```

## License

MIT, copyright Alpha2 contributors. The `alpha2-host` wheel bundles LGPL FFmpeg; see [native archives](https://github.com/alpha2-sh/alpha2/blob/main/docs/native.md).
