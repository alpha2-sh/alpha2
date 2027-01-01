# Document and settings

The project document, its settings and the sources its clips read.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## Project

The deserialized shape of a `Project` before its invariants are checked.

This is the wire contract the published JSON Schema is derived from; `Project::validate`
then decides whether a well-shaped document is valid.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `$schema` | `string \| null` | default `null` |  | The schema the document follows (`https://alpha2.sh/schema/project.v1.json`), for editors and validators. The engine does not read or keep it. |
| `audio` | [`MasterAudio`](audio.md#masteraudio) | default `{"effects":[],"gain":{"mode":"constant","value":1},"limiter":{"release_ms":50,"threshold":1}}` |  | Master bus applied to the summed track audio. |
| `compositions` | [`Composition`](effects.md#composition)`[]` | default `[]` | items <= 10000 | Composition graphs that clips show. |
| `data` | [`DataSet`](data.md#dataset)`[]` | default `[]` | items <= 1024 | Values derived from media that properties and caption tracks can follow. At most 1024. |
| `effect_resources` | [`EffectResource`](#effectresource)`[]` | default `[]` | items <= 10000 | Non-media resources referenced by effect invocations. |
| `id` | [`ProjectId`](#projectid) | required |  | Stable identity of this project. |
| `name` | `string` | required |  | Human-readable project name. It has no semantic meaning. |
| `schema_version` | `1` | required | format uint32 | Document version. This build reads and writes only `CURRENT_SCHEMA_VERSION` (1). |
| `settings` | [`ProjectSettings`](#projectsettings) | required |  | Output-wide timeline settings. |
| `sources` | [`MediaSource`](#mediasource)`[]` | required | items <= 100000 | Media resources referenced by clips. |
| `timeline` | [`Timeline`](timeline.md#timeline) | required |  | Ordered visual and audio tracks. |

## ProjectId

A stable project identifier.

Type: `string`; length >= 1, length <= 256.

## ProjectSettings

Output-wide settings independent of a renderer or encoder.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `background` | [`Rgb`](animation.md#rgb) | default `{"blue":0,"green":0,"red":0}` |  | Opaque color under every layer, in preview and export alike, so empty canvas is never left to a host or encoder. |
| `blend_space` | [`BlendSpace`](color.md#blendspace) | default `"linear_light"` |  | The space in which clips' blend modes are evaluated, in preview and export alike. |
| `color` | [`ColorPipeline`](color.md#colorpipeline) | default `{"hdr":"tone_map","hdr_peak_nits":1000}` |  | How sources' colors come into the working space. |
| `frame_rate` | [`FrameRate`](#framerate) | required |  | Timeline frame rate. |
| `height` | `integer` | required | format uint32 | Canvas height in output pixels, at most `MAX_CANVAS_DIMENSION` (16384). The canvas is at most `MAX_CANVAS_PIXELS` (67108864) in area. |
| `sample_rate` | `integer` | required | format uint32 | Internal audio sample rate, within `SAMPLE_RATE_RANGE`. |
| `shutter` | [`Shutter`](#shutter) | optional |  | The interval of each frame over which clips and transform nodes marked `motion_blur` are averaged. |
| `width` | `integer` | required | format uint32 | Canvas width in output pixels, at most `MAX_CANVAS_DIMENSION` (16384). |

## FrameRate

A positive rational frame rate in reduced form, at most one frame per tick (120 000 fps).

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `den` | `integer` | required | format uint32, >= 1 | Seconds per `num` frames. Positive. |
| `num` | `integer` | required | format uint32, >= 1 | Frames per `den` seconds. Positive, and at most 120 000 times `den`. |

## Shutter

A rotary shutter: the part of each frame during which motion is recorded.

A clip or transform node marked `motion_blur` is drawn as the average of its placements at the
midpoints of equal parts of the open interval; the picture placed is the one at the frame
time.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `angle_degrees` | `number` | default `180` |  | How long the shutter is open, 360 being one whole frame. Above 0, at most `MAX_SHUTTER_ANGLE_DEGREES` (720). |
| `phase_degrees` | `number` | default `-90` |  | Where the open interval starts relative to the frame time, 360 being one frame. Within `MAX_SHUTTER_PHASE_DEGREES` (360) either way; -90 with an angle of 180 centers the interval on the frame time. |
| `samples` | `integer` | default `16` | format uint32 | Most samples averaged: a power of two from `MIN_SHUTTER_SAMPLES` (2) to `MAX_SHUTTER_SAMPLES` (64). Slow motion uses fewer. |

## HdrSources

What a project does with HDR sources.

| Value | Text |
|---|---|
| `"tone_map"` | Tone-map them into the SDR working space. |
| `"reject"` | Refuse to render them. |

## MediaSource

A host-resolved media resource.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color_metadata` | [`ColorMetadata`](color.md#colormetadata)` \| null` | default `null` |  | The color a `MediaKind::Video` source's pictures are in, overriding frame and stream tags on every host. Recorded at import or declared to correct missing or wrong tags; `None` leaves the tags in charge. A range the decoder already converted is not overridden. Stills are always read as sRGB code values. |
| `composition` | [`CompositionId`](effects.md#compositionid)` \| null` | optional |  | The composition a `MediaKind::Composition` source shows; present exactly for that kind. |
| `fingerprint` | [`MediaFingerprint`](#mediafingerprint)` \| null` | optional |  | What the host found at the locator when the project recorded it, so another host can tell whether media it finds is the same. Generated sources have none. |
| `generator` | [`Generator`](generators.md#generator)` \| null` | default `null` |  | What a `MediaKind::Generated` source draws; present exactly for that kind. |
| `has_audio` | `boolean` | default `false` |  | Whether the media has an audio stream. This is a fact of the file, recorded the same by every host whether or not it can decode the stream; a host that cannot plays the source silent.<br>`MediaKind::Audio` always does. A `MediaKind::Video` source must declare it for its clips on a visual track to contribute to the mix. |
| `id` | [`SourceId`](#sourceid) | required |  | Stable source identity. |
| `kind` | [`MediaKind`](#mediakind) | required |  | Media payload domain. |
| `locator` | `string` | default `""` |  | Opaque URI or host locator; the engine does not open it. Required except for `MediaKind::Generated`, `MediaKind::Composition` and `MediaKind::Adjustment` sources, which have none. |
| `made_by` | [`SourceMadeBy`](#sourcemadeby)` \| null` | optional |  | Which processor made this derived media source, when a processor produced it. Non-host-supplied sources have none. |
| `provider` | [`ProviderSource`](#providersource)` \| null` | optional |  | The extension provider and settings that supply this source's media when the host's own decoders do not read it. |

## SourceId

A stable media-source identifier.

Type: `string`; length >= 1, length <= 256.

## MediaKind

The payload domain of a source.

| Value | Text |
|---|---|
| `"video"` | A video stream, potentially with an audio stream. |
| `"audio"` | An audio stream. |
| `"image"` | A still visual image. |
| `"generated"` | A picture the engine draws from the source's `Generator`; the host supplies nothing. |
| `"composition"` | A composition of the project, drawn with the source time as its own time. The host supplies only the media its nodes read. |
| `"adjustment"` | No picture of its own: a clip of it on a video track applies its composition, masks, opacity and blend mode to everything composited beneath it, its `clip` nodes reading that backdrop. The source has only an ID and this kind. |

## MediaFingerprint

Evidence of a source's media, each part recorded only when known.

A matching content hash proves the same bytes; without one, the other parts can only show
a difference. `modified_ms` narrows a search and never decides identity.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `byte_length` | `integer \| null` | optional | format uint64 | The file's length in bytes. |
| `color` | [`ColorMetadata`](color.md#colormetadata)` \| null` | optional |  | The color the decoded pictures carry. |
| `content_sha256` | `string \| null` | optional |  | SHA-256 of the whole file, as 64 lowercase hexadecimal digits. |
| `duration_ticks` | [`MediaTime`](timeline.md#mediatime)` \| null` | optional |  | Where the media ends on its own timeline, in ticks: first presentation plus length (a stream starting at 1.4 s and lasting 2 s ends at 3.4 s). Non-negative. |
| `modified_ms` | `integer \| null` | optional | format int64 | The file's modification time, in milliseconds since the Unix epoch. |
| `start_ticks` | [`MediaTime`](timeline.md#mediatime)` \| null` | optional |  | Where the first picture or sound is on that timeline, in ticks, before `duration_ticks`. Absent when that is 0 or earlier, or was not measured. Never compared. |
| `streams` | [`StreamTopology`](#streamtopology)` \| null` | optional |  | The streams the file carries: empty for a measured file without pictures or sound that alpha2 reads, absent when they were not measured. |

## StreamTopology

The streams a media file carries.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `audio` | [`AudioStreamShape`](#audiostreamshape)` \| null` | optional |  | The primary audio stream, if there is one. |
| `video` | [`VideoStreamShape`](#videostreamshape)` \| null` | optional |  | The primary video stream, if there is one. |

## VideoStreamShape

A video stream's displayed size and frame rate.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `frame_rate` | [`FrameRate`](#framerate)` \| null` | optional |  | The rate the first frames are presented at, measured from packet times and rounded (`alpha2_assets::FrameRateEvidence`), when measurable. Declared rates are not used because they are guesses for variable-rate media and browsers report none. |
| `height` | `integer` | required | format uint32 | Displayed height in square pixels, after the pixel aspect ratio and orientation. |
| `width` | `integer` | required | format uint32 | Displayed width in square pixels, after the pixel aspect ratio and orientation. |

## AudioStreamShape

An audio stream's channel count and sample rate.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `channels` | `integer` | required | format uint32 | Channel count. |
| `sample_rate` | `integer` | required | format uint32 | Samples per second per channel. |

## MissingFrames

How an image sequence shows a frame missing from its numbering.

| Value | Text |
|---|---|
| `"reject"` | A sequence with a missing frame is refused. |
| `"hold"` | The frame before it is shown. |
| `"blank"` | Nothing is shown: a transparent frame. |

## ProviderSource

A source whose media an extension provider supplies, not the host's video and image decoders.

A host picks the provider by probing the bytes at import, never by file name, and records
it here so every host opens the source the same way. The engine does not read it.

### format: "svg"

A static SVG document, rasterized at its shown size. The source's kind is `image`.

No fields.

### format: "animated_image"

A GIF, animated WebP, or APNG: one cycle of frames, each with its own duration.
Repetition is the clip's. The source's kind is `video`.

No fields.

### format: "lottie"

A Lottie animation (JSON file or dotLottie package), evaluated at its own frames. The
source's kind is `video`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `animation` | `string \| null` | optional |  | The dotLottie animation shown, by ID. Absent means the package's first; always absent for a Lottie JSON file. |

### format: "image_sequence"

Still images played in order at a fixed rate. The source's kind is `video`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `frame_rate` | [`FrameRate`](#framerate) | required |  | The rate the frames play at. |
| `frames` | `(string \| null)[]` | required | items <= 100000 | Each frame's locator, in play order. `null` marks a missing number, allowed only when `missing` says how to show it. |
| `missing` | [`MissingFrames`](#missingframes) | default `"reject"` |  | How a missing frame is shown. |
| `primaries` | [`LinearPrimaries`](color.md#linearprimaries)` \| null` | optional |  | The primaries of OpenEXR frames' linear RGB, overriding the first frame's chromaticities. Only for OpenEXR frames. |
| `start_number` | `integer` | default `0` | format uint64 | The number of the first frame, as its file was numbered. |

### format: "exr"

A still OpenEXR image: linear-light RGB(A), read at half precision. The source's kind is
`image`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `primaries` | [`LinearPrimaries`](color.md#linearprimaries)` \| null` | optional |  | The primaries of its linear RGB, overriding the file's chromaticities (BT.709 when the file has none, as OpenEXR defines). |

### format: "latex"

A LaTeX math formula typeset with the bundled STIX Two Math font. The source's kind is
`image`, and it has no locator or fingerprint since it reads no file. A formula that uses
a character the font lacks, such as Hangul in `\text`, does not open.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`Rgba`](animation.md#rgba) | default `{"alpha":1,"blue":1,"green":1,"red":1}` |  | The ink where the formula sets no `\color` of its own. White when absent. |
| `display` | `boolean` | default `true` |  | Display style, with large operators and limits above and below, or text style when `false`. Display when absent. |
| `font_size` | `number` | required |  | Pixels per em, above `0` and at most `MAX_LATEX_FONT_SIZE` (1024). |
| `latex` | `string` | required |  | Math-mode LaTeX without `$` delimiters. Non-empty, at most `MAX_LATEX_BYTES` (4096) bytes. |

### format: "pdf"

One page of a PDF document. The source's kind is `image`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `background` | [`Rgba`](animation.md#rgba) | default `{"alpha":1,"blue":1,"green":1,"red":1}` |  | Painted under the page, which is itself transparent. White paper when absent. |
| `page` | `integer` | default `1` | format uint32 | The page shown, counted from `1`, at most `MAX_PDF_PAGES` (10000). The first when absent. |

## SourceMadeBy

Which processor made a derived media source. Recorded for hosts; the engine never reads it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input_fingerprint` | [`MediaFingerprint`](#mediafingerprint)` \| null` | optional |  | What the host found at the input source when this derived media was made. |
| `output` | `string \| null` | optional |  | The descriptor output name that produced this file (for example `audio` or `matte`), 1 to `MAX_DATA_ID_BYTES` (64) bytes. |
| `params` | `Record<string, unknown>` | default `{}` |  | The parameters it ran with. |
| `plugin` | [`MadeByPlugin`](data.md#madebyplugin)` \| null` | optional |  | The plugin that ran, when the processor was one. |
| `processor` | `string` | required |  | The processor's reverse-DNS id, 1 to `MAX_DATA_LABEL_BYTES` (256) bytes. |
| `range` | [`TimeRange`](timeline.md#timerange)` \| null` | optional |  | The input clock range that was processed, in media ticks. |
| `source_id` | [`SourceId`](#sourceid)` \| null` | optional |  | The source that was processed, when derived from a project source; provenance only, not enforced as a live reference. |
| `version` | `integer` | required | format uint32 | The processor's output-contract version, at least 1. |

## LoopMode

How each pass of a `TimeMap::Loop` follows the one before.

| Value | Text |
|---|---|
| `"repeat"` | Every pass plays forward from the start. Sound fades out and in over `LOOP_FADE_SECONDS` at each wrap so the jump does not click. |
| `"ping_pong"` | Passes alternate forward and backward. |

## EffectResource

Host-resolved, non-media data consumed by one or more visual effects.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `id` | [`EffectResourceId`](#effectresourceid) | required |  | Stable identity referenced by effect invocations. |
| `kind` | [`EffectResourceKind`](#effectresourcekind) | required |  | Resource representation expected by the effect definition. |
| `locator` | `string` | required |  | Opaque host locator. The core never opens it directly. |

## EffectResourceId

A stable effect-resource identifier.

Type: `string`; length >= 1, length <= 256.

## EffectResourceKind

Portable effect-resource categories supported by the render ABI.

| Value | Text |
|---|---|
| `"lut3d"` | A cubic, filterable RGB lookup table, normally authored as a `.cube` file. |
