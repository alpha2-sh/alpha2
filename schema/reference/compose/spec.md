# The spec and its settings

The spec's root, its canvas, loudness and theme, and the list of node types.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## VideoSpec

A whole video: a body, what is drawn over it, and what plays under it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `$schema` | `string \| null` | optional |  | The schema the spec follows (`https://alpha2.sh/schema/compose.v1.json`), for editors and validators. The compiler does not read it. |
| `audio` | [`Node`](#node)`[]` | optional |  | Sound beside the body's: `audio` and `music_bed` nodes, placed as overlays are. |
| `body` | [`Node`](#node) | required |  | The main picture, from time zero. Its length is the video's unless `duration` says otherwise. |
| `canvas` | [`Canvas`](#canvas) | default `"1080p"` |  | Size, rate and background. Default `1080p`. |
| `compose_version` | `1` | default `1` | format uint32 | Spec version. This build reads only `COMPOSE_VERSION`. |
| `duration` | `number \| null` | optional |  | The video's length in seconds. Default: to the end of the body. |
| `loudness` | [`Loudness`](#loudness)` \| null` | optional |  | The loudness an export normalizes the mix to. Returned as an export option, not stored in the project. |
| `name` | `string \| null` | optional |  | The project's name. Default `video`. |
| `overlays` | [`Node`](#node)`[]` | optional |  | Nodes drawn over the body in order, placed by their own `at` (default 0) and lasting to the end unless they say otherwise. |
| `shutter` | [`Shutter`](../project/document.md#shutter)` \| null` | optional |  | The part of each frame over which nodes marked `motion_blur` are averaged: the project's `settings.shutter`. Default: 180 degrees centered on the frame time, 16 samples. |
| `theme` | [`ThemeChoice`](#themechoice) | default `"clean-dark"` |  | Fonts, colors, sizes and default timings. Default `clean-dark`. |

## Node

One part of a video. Nodes nest at most 64 deep, those of expanded templates included.

Each node is an object whose `type` names its kind:

| Type | Text |
|---|---|
| [`sequence`](containers.md#sequence) | Children one after another, with transitions between them. |
| [`stack`](containers.md#stack) | Children over each other, each over the ones before. |
| [`grid`](containers.md#grid) | Children in the cells of a grid, row by row. |
| [`media`](media.md#media) | A video or still file. |
| [`text`](text.md#text) | Text. |
| [`color`](shapes.md#color) | An area painted one color. |
| [`generator`](shapes.md#generator) | An area drawn by a generator: noise, a pattern, or a generator the host registers. |
| [`captions`](text.md#captions) | Timed text from cues, a SubRip or WebVTT file, or word timestamps. |
| [`audio`](media.md#audio) | A sound file. |
| [`slideshow`](media.md#slideshow) | Stills or clips in turn, with transitions and slow zooms. |
| [`captioned_video`](media.md#captioned_video) | A video under its captions. |
| [`music_bed`](media.md#music_bed) | Music under the video, faded in and out and ducked under speech. |
| [`counter`](text.md#counter) | A number counting from one value to another, as text. |
| [`group`](containers.md#group) | Children drawn together into one picture, which then takes an opacity, a blend mode, effects and a transform as one layer. |
| [`adjustment`](containers.md#adjustment) | No picture of its own: its effects apply to everything under it. |
| [`shape`](shapes.md#shape) | Shapes drawn with one fill and one stroke: bars, frames, dividers, badges, icons. |
| [`matte`](shapes.md#matte) | A node shown only where another node's picture is. |
| [`mask`](shapes.md#mask) | A node shown only inside outlines. |
| [`box`](containers.md#box) | Boxes laid out by CSS flexbox or grid around text, shapes and any other node. |
| [`alpha2/circle-reveal`](templates.md#alpha2circle-reveal) | Shows a node through a circle that grows from the middle of its area until it covers it. |
| [`alpha2/wipe-reveal`](templates.md#alpha2wipe-reveal) | Shows a node as an edge sweeps across its area. |
| [`title`, `alpha2/title`](templates.md#title) | A title and an optional subtitle over what is under it, fading in and out. |
| [`title_card`, `alpha2/title-card`](templates.md#title_card) | A title and an optional subtitle on a background of their own, fading in and out as one picture. |
| [`lower_third`, `alpha2/lower-third`](templates.md#lower_third) | A name and an optional role in the lower left, on panels beside an accent bar. |
| [`end_card`, `alpha2/end-card`](templates.md#end_card) | A closing title, an optional subtitle and an optional logo on a background, fading in and out as one picture. |
| [`logo`, `alpha2/logo`](templates.md#logo) | An image or video in a corner, inside a margin, at a size relative to the canvas. |
| [`reframe`, `alpha2/reframe`](templates.md#reframe) | A video whole in the area, over a blurred copy of itself that covers it: a clip of another shape on this canvas. |
| [`comparison_grid`, `alpha2/comparison-grid`](templates.md#comparison_grid) | Clips side by side in a grid, each with an optional label; one of them may be heard. |
| [`owner/name`](templates.md#ownername) | A node template by its id, bound to `with`. |

## Canvas

The canvas: a preset name, or its parts.

| Form | Limits | Text |
|---|---|---|
| `string` |  | A preset at 30 fps: `1080p` (1920x1080), `4k` (3840x2160), `720p` (1280x720), `vertical` (1080x1920), `square` (1080x1080) or `portrait` (1080x1350). |
| [`CustomCanvas`](#customcanvas) |  | A preset with some parts replaced, or every part given. |

## CustomCanvas

A canvas by its parts.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `background` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | The opaque color under everything. Default: the theme's. |
| `frame_rate` | [`FrameRateChoice`](#frameratechoice)` \| null` | optional |  | Frames per second: an integer, 23.976, 29.97 or 59.94, or the project's exact `{num, den}`. |
| `height` | `integer \| null` | optional | format uint32 | Height in pixels. |
| `preset` | `string \| null` | optional |  | The preset the other parts replace parts of. Default `1080p`. |
| `width` | `integer \| null` | optional | format uint32 | Width in pixels. |

## FrameRateChoice

A frame rate, as a number or exactly.

| Form | Limits | Text |
|---|---|---|
| `number` |  | Frames per second: an integer, or 23.976, 29.97 or 59.94 for the NTSC rates. |
| [`FrameRate`](../project/document.md#framerate) |  | The project's exact rate. |

## Loudness

The loudness an export normalizes to: a target, or a target and a ceiling.

| Form | Limits | Text |
|---|---|---|
| `number` |  | Integrated loudness in LUFS, under a -1 dBTP ceiling. |
| [`LoudnessTarget`](#loudnesstarget) |  | Integrated loudness and a true-peak ceiling. |

## LoudnessTarget

The loudness an export normalizes to.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `target_lufs` | `number` | required |  | Integrated loudness, -60..=0 LUFS. |
| `true_peak_ceiling_dbtp` | `number` | default `-1` |  | True-peak ceiling, -20..=0 dBTP. Default -1. |

## ThemeChoice

A theme by name, or one built on a named theme.

| Form | Limits | Text |
|---|---|---|
| `string` |  | A built-in theme: `clean-dark` or `clean-light`. |
| [`Theme`](#theme) |  | A theme of its own. |

## Theme

How text, panels and timings look. Parts left out come from the base theme. Sizes are
fractions of the canvas's shorter side, so a theme looks the same on wide and tall canvases.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `accent` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | A highlight: a lower third's bar. |
| `background` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | The canvas background. |
| `base` | `string \| null` | optional |  | The built-in theme this one changes. Default `clean-dark`. |
| `body_size` | `number \| null` | optional |  | Body text size. |
| `caption_size` | `number \| null` | optional |  | Caption size. |
| `fade_seconds` | `number \| null` | optional |  | How long text and cards fade in and out, in seconds. |
| `font_family` | `string \| null` | optional |  | Font family, as the font names it. Unset, text draws in the first font an export registers. |
| `label_size` | `number \| null` | optional |  | Label size: a grid cell's. |
| `margin` | `number \| null` | optional |  | The space kept clear at the canvas's edges. |
| `panel` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | The boxes behind labels, lower thirds and boxed captions. |
| `still_seconds` | `number \| null` | optional |  | How long a still shows when nothing says, in seconds. |
| `subtitle_size` | `number \| null` | optional |  | Subtitle size. |
| `surface` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | What title and end cards are drawn on. |
| `text` | [`Rgba`](../project/animation.md#rgba)` \| null` | optional |  | Text color. |
| `text_seconds` | `number \| null` | optional |  | How long a card or text shows when nothing says, in seconds. |
| `title_size` | `number \| null` | optional |  | Title size. |
| `transition` | [`Transition`](containers.md#transition)` \| null` | optional |  | The transition a slideshow, or a sequence asking for `theme`, puts between children. |

## ThemeColor

A theme color, so a design follows whatever theme it is drawn with.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `$theme` | [`ThemeToken`](#themetoken) | required |  | Which of the theme's colors. |
| `alpha` | `number \| null` | optional |  | Opacity multiplied into it, 0..=1. Default 1. |

## ThemeToken

A theme's named colors.

| Value | Text |
|---|---|
| `"text"` | Text. |
| `"background"` | The canvas behind everything. |
| `"surface"` | Cards and title cards. |
| `"panel"` | Bars behind text. |
| `"accent"` | Highlights. |

## ThemeLength

One of the theme's lengths times `scale`, as a fraction of the picture's shorter side.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `$theme` | [`LengthToken`](#lengthtoken) | required |  | Which of the theme's lengths. |
| `scale` | `number \| null` | optional |  | What it is multiplied by. Default 1. |

## LengthToken

A theme's named lengths.

| Value | Text |
|---|---|
| `"margin"` | Space kept from the edges. |
| `"title_size"` | The title style's font size. |
| `"subtitle_size"` | The subtitle style's font size. |
| `"body_size"` | The body style's font size. |
| `"caption_size"` | Captions' font size. |
| `"label_size"` | The label style's font size. |

## Size

A size in pixels, or one of the theme's lengths.

| Form | Limits | Text |
|---|---|---|
| `number` |  | Pixels of the canvas. |
| [`ThemeLength`](#themelength) |  | A theme length. |
