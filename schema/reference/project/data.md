# Data sets

Data sets that values follow, how they are anchored, and who made them.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## DataSet

Values derived from media, anchored to a source's clock or the timeline's.

### kind: "points"

Named channels of normalized `(x, y)` points, each pair `null` when lost.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`DataAnchor`](#dataanchor) | required |  | The clock the times are on. |
| `channels` | `string[]` | required | items <= 64 | Channel names, unique, 1 to 256 bytes each. |
| `id` | [`DataSetId`](#datasetid) | required |  | Stable identity, 1 to 64 bytes. |
| `interpolation` | [`DataInterpolation`](#datainterpolation) | required |  | How the values read between samples. |
| `made_by` | [`MadeBy`](#madeby)` \| null` | default `null` |  | Which extractor made it. |
| `made_from` | [`MediaFingerprint`](document.md#mediafingerprint)` \| null` | default `null` |  | The original source's fingerprint when it was made. |
| `times` | [`MediaTime`](timeline.md#mediatime)`[]` | required | items <= 4000000 | Sample times in ticks on the anchor's clock, strictly ascending. A `hold` sample is read from its time on, so one taken from a frame starts when that frame is first shown. |
| `values` | `(number \| null)[]` | required | items <= 4000000 | `times.len() * channels.len() * 2` numbers, sample after sample, channel after channel. |

### kind: "scalars"

Named channels of numbers, each `null` when lost.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`DataAnchor`](#dataanchor) | required |  | The clock the times are on. |
| `channels` | `string[]` | required | items <= 64 | Channel names, unique, 1 to 256 bytes each. |
| `id` | [`DataSetId`](#datasetid) | required |  | Stable identity, 1 to 64 bytes. |
| `interpolation` | [`DataInterpolation`](#datainterpolation) | required |  | How the values read between samples. |
| `made_by` | [`MadeBy`](#madeby)` \| null` | default `null` |  | Which extractor made it. |
| `made_from` | [`MediaFingerprint`](document.md#mediafingerprint)` \| null` | default `null` |  | The original source's fingerprint when it was made. |
| `times` | [`MediaTime`](timeline.md#mediatime)`[]` | required | items <= 4000000 | Sample times in ticks on the anchor's clock, strictly ascending. A `hold` sample is read from its time on, so one taken from a frame starts when that frame is first shown. |
| `values` | `(number \| null)[]` | required | items <= 4000000 | `times.len() * channels.len()` numbers, sample after sample, channel after channel. |

### kind: "similarity"

Translation (normalized), rotation (degrees) and uniform scale about the picture's
center, per sample; four `null`s when lost.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`DataAnchor`](#dataanchor) | required |  | The clock the times are on. |
| `id` | [`DataSetId`](#datasetid) | required |  | Stable identity, 1 to 64 bytes. |
| `interpolation` | [`DataInterpolation`](#datainterpolation) | required |  | How the values read between samples. |
| `made_by` | [`MadeBy`](#madeby)` \| null` | default `null` |  | Which extractor made it. |
| `made_from` | [`MediaFingerprint`](document.md#mediafingerprint)` \| null` | default `null` |  | The original source's fingerprint when it was made. |
| `times` | [`MediaTime`](timeline.md#mediatime)`[]` | required | items <= 4000000 | Sample times in ticks on the anchor's clock, strictly ascending. A `hold` sample is read from its time on, so one taken from a frame starts when that frame is first shown. |
| `values` | `(number \| null)[]` | required | items <= 4000000 | `times.len() * 4` numbers: `tx`, `ty`, rotation, scale per sample. |

### kind: "words"

Timed words.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`DataAnchor`](#dataanchor) | required |  | The clock the times are on. |
| `id` | [`DataSetId`](#datasetid) | required |  | Stable identity, 1 to 64 bytes. |
| `made_by` | [`MadeBy`](#madeby)` \| null` | default `null` |  | Which extractor made it. |
| `made_from` | [`MediaFingerprint`](document.md#mediafingerprint)` \| null` | default `null` |  | The original source's fingerprint when it was made. |
| `words` | [`DataWord`](#dataword)`[]` | required | items <= 200000 | Words sorted by `(start, end)`. |

### kind: "intervals"

Timed ranges.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `anchor` | [`DataAnchor`](#dataanchor) | required |  | The clock the times are on. |
| `id` | [`DataSetId`](#datasetid) | required |  | Stable identity, 1 to 64 bytes. |
| `intervals` | [`DataInterval`](#datainterval)`[]` | required | items <= 200000 | Intervals sorted by `(start, end)`. |
| `made_by` | [`MadeBy`](#madeby)` \| null` | default `null` |  | Which extractor made it. |
| `made_from` | [`MediaFingerprint`](document.md#mediafingerprint)` \| null` | default `null` |  | The original source's fingerprint when it was made. |

## DataSetId

A stable data-set identifier.

Type: `string`; length >= 1, length <= 256.

## DataAnchor

### type: "source"

Source time, the presentation times the source's pictures and sound carry once decoded.
Points are normalized to the displayed source picture.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `source_id` | [`SourceId`](document.md#sourceid) | required |  | The source. |

### type: "timeline"

Timeline time. Points are normalized to the canvas.

No fields.

## DataVia

The reader whose clock maps time onto a source-anchored data set.

| Form | Limits | Text |
|---|---|---|
| `{ clip }` |  | A timeline clip showing the anchor's source; its picture time map gives source time. |
| `{ node }` |  | A `media` node of the same composition reading the anchor's source, whose start plus the composition time, or whose time map, gives source time; or the composition's `clip` node, where every timeline clip showing the composition, directly or through groups, shows the anchor's source and gives source time as that node shows it. Where no clip shows the composition (a composition source) a value read through the `clip` node has no samples. |

### Form { clip }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `clip` | [`ClipId`](timeline.md#clipid) | required |  | A stable timeline-clip identifier. |

### Form { node }

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `node` | [`NodeId`](effects.md#nodeid) | required |  | A stable identifier of a node within one composition graph. |

## DataSpace

Where a bound point is read.

| Value | Text |
|---|---|
| `"picture"` | The normalized source picture, unchanged: effect params and the clip's own masks. |
| `"canvas"` | Normalized canvas coordinates through the `via` clip's presentation and evaluated visual: another clip's position. |

## DataMeasure

What a bound point is read as.

| Value | Text |
|---|---|
| `"position"` | A position, mapped into its space with the space's scale and translation. |
| `"extent"` | A width and height, mapped with the space's scale only: the contained picture's size, and with `space: canvas` through a clip also the absolute scale of the clip's correction and visual. Never rotated; a rotation follows its own channel. |

## DataRemap

A linear map from `input` to `output`, clamped to `output`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `input` | `[number, number]` | required |  | The input values mapped to `output[0]` and `output[1]`; distinct and finite. |
| `output` | `[number, number]` | required |  | The output range; finite. |

## DataInterpolation

How a sampled data set reads between its samples.

| Value | Text |
|---|---|
| `"hold"` | The sample at or before the time, as the picture shown at that time is chosen. |
| `"linear"` | A straight line between the samples around the time. |

## DataInterval

One timed range; `start == end` is an instant.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`MediaTime`](timeline.md#mediatime) | required |  | When it ends; not before `start`. |
| `label` | `string \| null` | optional |  | A free label, at most `MAX_DATA_LABEL_BYTES` (256) bytes. Edit operations ignore it. |
| `score` | `number \| null` | optional |  | A free, finite score of at most `MAX_DATA_SCALAR` (1000000000) in magnitude; edit operations ignore it. |
| `start` | [`MediaTime`](timeline.md#mediatime) | required |  | When it starts, in ticks on the anchor's clock. |

## DataWord

One timed word.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | [`MediaTime`](timeline.md#mediatime) | required |  | When it ends; after `start`. |
| `speaker` | `string \| null` | optional |  | Who says it, 1 to `MAX_CAPTION_NAME_BYTES` (64) bytes, as a cue's speaker. |
| `start` | [`MediaTime`](timeline.md#mediatime) | required |  | When the word starts, in ticks on the anchor's clock. |
| `text` | `string` | required |  | The word, non-empty, at most `MAX_DATA_LABEL_BYTES` (256) bytes. |

## CorrectionRef

A `similarity` data set applied to a clip's own picture before its transform.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `data` | [`DataSetId`](#datasetid) | required |  | The data set, a `similarity` one anchored to the clip's source. |

## MadeBy

Which extractor made a data set. Recorded for hosts; the engine never reads it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `extractor` | `string` | required |  | The extractor's reverse-DNS id. |
| `params` | `Record<string, unknown>` | default `{}` |  | The parameters it ran with. |
| `plugin` | [`MadeByPlugin`](#madebyplugin)` \| null` | optional |  | The plugin that ran, when the extractor was one. |
| `version` | `integer` | required | format uint32 | The extractor's output-contract version. |

## MadeByPlugin

The plugin build that made a data set or derived media source.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `artifact_sha256` | `string` | required |  | SHA-256 of the artifact that ran, as 64 lowercase hexadecimal digits. |
| `manifest_sha256` | `string` | required |  | SHA-256 of the manifest's bytes, 64 lowercase hex digits; it covers the pinned resources. |
| `supplied` | [`SuppliedFile`](#suppliedfile)`[]` | optional |  | The slot files the run read, sorted by name; at most `MAX_SUPPLIED_FILES` (1024). |
| `version` | `string` | required |  | The package's semantic version. |

## SuppliedFile

A file of a resource slot that a plugin run read, by name and content, never by path.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `bytes` | `integer` | required | format uint64 | Its length in bytes. |
| `name` | `string` | required |  | The resource name the plugin read it by, `<slot>` or `<slot>/<relative path>`; at most `MAX_SUPPLIED_NAME_BYTES` (512) bytes. |
| `sha256` | `string` | required |  | SHA-256 of its bytes, as 64 lowercase hexadecimal digits. |
