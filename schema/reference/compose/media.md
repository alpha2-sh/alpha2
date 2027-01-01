# Media and sound

Video, still and sound files, slideshows and music beds, and how a picture fills its area.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## media

A video or still file.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`Align`](#align)` \| null` | optional |  | Where in its area the picture or text lies. Default `center`. |
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `blur` | `number \| null` | optional |  | A Gaussian blur's radius, as a fraction of the picture's shorter side. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `fade_in` | `number \| null` | optional |  | Seconds of fade in from transparent. |
| `fade_out` | `number \| null` | optional |  | Seconds of fade out to transparent. |
| `fit` | [`Fit`](#fit)` \| null` | optional |  | How a picture fills its area. Default `contain`. |
| `frame_interpolation` | [`FrameInterpolation`](../project/timeline.md#frameinterpolation)` \| null` | optional |  | What a video shows at a time between two of its frames: `hold` keeps the earlier frame, `mix` blends the two by how far the time is between them, which smooths slow motion and a frame rate that differs from the output's. Default `hold`. A still takes neither. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `kind` | [`FileKind`](#filekind)` \| null` | optional |  | What the file holds. Default: by its extension. |
| `loop` | `boolean` | optional |  | Plays a video again from its start while the node lasts. Its `speed` must be 1. |
| `motion_blur` | `boolean` | optional |  | Draws its movement (entrance, exit, zoom) with motion blur, averaged over the video's `shutter`. What moves inside a video's own picture is not blurred. |
| `muted` | `boolean` | optional |  | Silences a video's sound. |
| `opacity` | `number \| null` | optional |  | Opacity, 0..=1. Default 1. |
| `path` | `string` | required |  | The file. It becomes the source's locator and the export's asset. |
| `pitch_cents` | `number \| null` | optional |  | Shifts the pitch of a video's sound by this many cents (100 to a semitone), within 2,400 either way, without changing its length. It suits speech and intervals of a few semitones; music and wide intervals sound rougher. Default 0. A video that loops takes none. |
| `preserve_pitch` | `boolean \| null` | optional |  | Keeps a video's sound at its pitch when `speed` is not 1 (time-stretched instead of resampled). Default true. |
| `reverse` | `boolean` | optional |  | Plays a video's trimmed range backward, from `trim_end` to `trim_start`, at its `speed` or stretched to fit; a node that outlasts it then holds the frame at `trim_start`. Not with `speed_points` or a loop. |
| `speed` | `number \| null` | optional |  | Playback speed of a video: 2 plays it twice as fast. Default 1. A video that loops takes only speed 1. |
| `speed_points` | [`SpeedPoint`](#speedpoint)`[]` | optional |  | Speeds of a video over the node's time, for a speed that changes: linear between points, the first point's before it and the last point's after it. A speed of 0 holds the frame. The video's own length is the time its speeds take to play the trimmed range, or the last point's time when they end at 0 before that. Not with a `speed` other than 1, `reverse`, a loop, or `stretch` in `when_short` or `when_long`. |
| `trim_end` | `number \| null` | optional |  | Where in the file a video ends, in seconds; past the end of the file it ends there. Default: its end. |
| `trim_start` | `number \| null` | optional |  | Where in the file a video starts, in seconds. Default: the file's first moment, which is not 0 in every file. |
| `volume` | `number \| null` | optional |  | Linear gain of a video's sound. Default 1. |
| `when_long` | [`WhenLong`](#whenlong)` \| null` | optional |  | What a video does when it outlasts the node. Default `trim`. |
| `when_short` | [`WhenShort`](#whenshort)` \| null` | optional |  | What a video does when the node outlasts it. Default: what its parent asks (a grid's length rule), else `freeze`. |
| `zoom` | [`Anim`](motion.md#anim)`<number> \| null` | optional |  | How large it shows, as a multiple of its fitted size: a constant, a ramp (`{"from": 1, "to": 1.2}` is a slow zoom over the node), or keys. Default 1. |

## audio

A sound file.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duck_depth_db` | `number \| null` | optional |  | How far ducking lowers it, in dB (negative); only with `duck_under`. Default -12. |
| `duck_under` | `string \| null` | optional |  | The `id` of a node (or `body`) whose sound this ducks under, wherever the node stands, a group included. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `fade_in` | `number \| null` | optional |  | Seconds of fade in. |
| `fade_out` | `number \| null` | optional |  | Seconds of fade out. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `loop` | `boolean` | optional |  | Plays the file again from its start while the node lasts. |
| `path` | `string` | required |  | The file. |
| `trim_end` | `number \| null` | optional |  | Where in the file it ends, in seconds; past the end of the file it ends there. Default: its end. |
| `trim_start` | `number \| null` | optional |  | Where in the file it starts, in seconds. Default: the file's first moment, which is not 0 in every file. |
| `volume` | `number \| null` | optional |  | Linear gain. Default 1. |

## music_bed

Music under the video, faded in and out and ducked under speech.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duck_depth_db` | `number \| null` | optional |  | How far ducking lowers it, in dB (negative); only with `duck_under`. Default -12. |
| `duck_under` | `string \| null` | optional |  | The `id` of a node (or `body`) whose sound it ducks under, wherever the node stands, a group included. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `fade_in` | `number \| null` | optional |  | Seconds of fade in. Default 1. |
| `fade_out` | `number \| null` | optional |  | Seconds of fade out at the end. Default 2. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `loop` | `boolean` | default `true` |  | Plays the file again from its start while the video lasts. Default true. |
| `path` | `string` | required |  | The file. |
| `volume` | `number \| null` | optional |  | Linear gain. Default 1. |

## slideshow

Stills or clips in turn, with transitions and slow zooms.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | When it starts in its parent; its length is the slides'. |
| `fit` | [`Fit`](#fit)` \| null` | optional |  | How slides fill the canvas. Default `cover`. |
| `fit_to` | `string \| null` | optional |  | A sound file whose length the slides share out. It is not played; add it as a music bed. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `items` | [`MediaItem`](#mediaitem)`[]` | required |  | The slides. |
| `ken_burns` | `number \| null` | optional |  | How far each slide zooms in over its time, as a multiple (1.15 ends 15% larger). Default none. |
| `seconds` | `number \| null` | optional |  | How long each slide shows, transitions included, in seconds; not with `fit_to`. Default: `fit_to`'s length shared out, else the theme's still length. |
| `transition` | [`TransitionChoice`](containers.md#transitionchoice)` \| null` | optional |  | What joins slides. Default `theme`. |

## captioned_video

A video under its captions.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | When it starts in its parent; it ends with the video. A still or a looped video without a `duration` lasts as long as the captions. |
| `captions` | [`CaptionsNode`](text.md#captionsnode) | required |  | The captions, timed from the video's start. |
| `fit` | [`Fit`](#fit)` \| null` | optional |  | How the video fills the canvas. Default `cover`. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. Its sound is the video's. |
| `video` | [`MediaItem`](#mediaitem) | required |  | The video. |

## MediaItem

A file given by its path alone, or a media node.

| Form | Limits | Text |
|---|---|---|
| `string` |  | The file, everything else by default. |
| [`Node`](spec.md#node) |  | A `media` node. |

## FileKind

What a media file holds, when its extension does not say.

| Value | Text |
|---|---|
| `"video"` | Moving pictures, perhaps with sound. |
| `"image"` | A still picture. |
| `"audio"` | Sound alone. |

## Fit

How a picture fills its area.

| Value | Text |
|---|---|
| `"contain"` | All of it, as large as fits; the rest of the area stays empty. |
| `"cover"` | All of the area, cropped to it. |
| `"fill"` | Stretched to the area. |
| `"none"` | At its own size in pixels, cropped to the area. |

## Align

A point of an area: its center, an edge's middle or a corner.

| Value | Text |
|---|---|
| `"center"` | The center. |
| `"top"` | The top edge's middle. |
| `"bottom"` | The bottom edge's middle. |
| `"left"` | The left edge's middle. |
| `"right"` | The right edge's middle. |
| `"top-left"` | The top-left corner. |
| `"top-right"` | The top-right corner. |
| `"bottom-left"` | The bottom-left corner. |
| `"bottom-right"` | The bottom-right corner. |

## SpeedPoint

The speed of a video at one time of its node.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | required |  | Seconds from the node's start. No point lies before the one it follows; two at one time are a jump in speed. |
| `speed` | `number` | required |  | Playback speed there: 2 plays twice as fast, 0 holds the frame. 0 or more. |

## WhenLong

What a video longer than its node does.

| Value | Text |
|---|---|
| `"trim"` | Ends with the node. |
| `"stretch"` | Speeds up to fit the node. |
| `"error"` | The spec does not compile. |

## WhenShort

What a video shorter than its node does once it ends.

| Value | Text |
|---|---|
| `"freeze"` | Holds its last frame. |
| `"loop"` | Plays again from its start. |
| `"stretch"` | Slows to fill the node. |
| `"blank"` | Shows nothing. |
| `"error"` | The spec does not compile. |
