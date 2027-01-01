# Captions

Caption cues and captions made from word times.

Generated from `schema/project.v1.schema.json`; see [the set's README](../README.md).

## Captions

What a caption track shows: its cues, in its style.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `cues` | [`CaptionCue`](#captioncue)`[]` | default `[]` | items <= 65536 | Cues in the order they start, at most `MAX_CUES_AT_ONCE` (256) shown at once. Empty when `from_words` gives the cues.<br>Cues shown together are stacked when their styles have the same `position` and `anchor`. Each takes the first free row when it starts and keeps it. The first row stands where the style puts it; a higher one stands past the cues of lower rows it is shown with at any moment: above them, or below them when `anchor.y` is under 0.5. |
| `from_words` | [`CaptionsFromWords`](#captionsfromwords)` \| null` | optional |  | Cues built at evaluation from a `words` data set, instead of `cues`. |
| `speaker_label` | [`SpeakerLabel`](#speakerlabel)` \| null` | optional |  | Text drawn before the text of cues that name a speaker, derived cues included. |
| `style` | [`TextStyle`](text.md#textstyle) | default `{"align":"center","anchor":{"x":0.5,"y":1},"background":null,"fill":{"color":{"alpha":1,"blue":1,"green":1,"red":1},"type":"solid"},"font_size":0.05,"font_weight":400,"letter_spacing":0,"line_height":1.2,"max_width":0.9,"position":{"x":0.5,"y":0.92}}` |  | The style every cue starts from. |
| `styles` | `Record<string, `[`TextStylePatch`](text.md#textstylepatch)`>` | optional |  | Named changes to `style` for cues that name one or whose speaker has one. At most `MAX_CAPTION_STYLES` (32), names 1 to 64 bytes. |

## CaptionCue

Text shown over one timeline interval.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `speaker` | `string \| null` | optional |  | Who says it, as the source names them (a WebVTT voice), at most 64 bytes. A track style of that name applies when the cue names no style. |
| `style` | `string \| null` | optional |  | The name of one of the track's `styles`, applied over its style. |
| `text` | [`TextContent`](text.md#textcontent) | required |  | The text, a string or runs; `\n` starts a line. Non-empty, at most `MAX_TEXT_CONTENT_BYTES` (4096) bytes. Run times are from the cue's start and lie within it. |
| `timeline_range` | [`TimeRange`](timeline.md#timerange) | required |  | When the cue shows. Non-empty and not before zero. |

## CaptionsFromWords

Caption cues built from a `words` data set.

A word of a source-anchored set shows where a clip plays its middle, and only as far as the
clip shows it. A cue never runs over a cut, except one between joined clips: where the next
clip starts at the end of the one before and reads the same source on from there at the same
speed, cues and words are those of one uncut clip.

A cue ends where the next one starts. Two are shown together, stacked, where that would hide
a word of the first for more than half its time: when people talk at once, or when a
transition blends two clips.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `data` | [`DataSetId`](data.md#datasetid) | required |  | The data set, a `words` one. |
| `max_chars` | `integer` | required | format uint32 | Most characters of one cue, at least 1. |
| `track` | [`TrackId`](timeline.md#trackid)` \| null` | optional |  | For a source-anchored set, the track whose clips showing the source give the words their timeline times; forbidden for a timeline-anchored set. |

## SpeakerLabel

Text the engine puts before a cue's text naming its speaker, as CSS `::before` content
with `attr()`. It is a run of its own with no class and no time, so no selector counts it,
the highlight and timed runs pass it by, and it draws in the cue's style changed by `style`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `placement` | [`LabelPlacement`](#labelplacement) | optional |  | Where the label goes. Default `inline`. |
| `style` | [`TextRunStyle`](text.md#textrunstyle) | optional |  | Changes to the cue's style for the label's characters, as a run's `style`. |
| `text` | `string` | optional |  | The label, each `{speaker}` replaced by the cue's speaker: 1 to `MAX_SPEAKER_LABEL_BYTES` (256) bytes on one line. Default `"{speaker}: "`; an `inline` label is spaced from the text by its own characters. |
| `when` | [`LabelWhen`](#labelwhen) | optional |  | Which cues are labeled. Default `always`. |

## LabelPlacement

Where a `SpeakerLabel` goes.

| Value | Text |
|---|---|
| `"inline"` | On the cue's first line, before its text. |
| `"line"` | On a line of its own above the cue's text. |

## LabelWhen

Which cues a `SpeakerLabel` labels; a cue without a speaker never is.

| Value | Text |
|---|---|
| `"always"` | Every cue with a speaker. |
| `"change"` | A cue whose speaker differs from the previous cue's, as a script names a speaker only when the speaker changes. |
