# Text and captions

Text, counters and captions, and how they look and appear.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## text

Text.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`Align`](media.md#align)` \| null` | optional |  | Where in its area the picture or text lies. Default `center`. |
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `background` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | A box of this color behind each line. |
| `color` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | Color. Default: the theme's text color. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `ellipsis` | [`Ellipsis`](#ellipsis)` \| null` | optional |  | What ends a line `max_lines` cuts: `true` an ellipsis, `false` nothing, or this text. Default `true`. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `fade` | `number \| null` | optional |  | Seconds of fade in and out. Default none. |
| `fit` | [`TextFit`](#textfit)` \| null` | optional |  | The font sizes in pixels it is fitted between, the largest at which it fits its area and `max_lines`. Default with `max_lines`: 0.3 times its font size up to its font size; otherwise its font size alone. |
| `font_family` | `string \| null` | optional |  | Family. Default: the theme's. |
| `font_size` | [`Size`](spec.md#size)` \| null` | optional |  | Font size in pixels, or a theme length. Default: the style's. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `max_lines` | `integer \| null` | optional | format uint32 | The most lines it may take. It first shrinks within `fit`; text still longer is cut after its last line, ended by `ellipsis`. Default: no limit. |
| `motion_blur` | `boolean` | optional |  | Draws its movement (entrance, exit) with motion blur, averaged over the video's `shutter`. A reveal is not blurred. |
| `opacity` | `number \| null` | optional |  | Opacity, 0..=1. Default 1. |
| `reveal` | [`Reveal`](#reveal)` \| null` | optional |  | Reveals the text a word or a line at a time. |
| `shadows` | [`TextShadow`](../project/text.md#textshadow)`[]` | optional |  | Shadows of the glyphs, the first on top, lengths as fractions of the font size (as a text style's `shadows`). |
| `strokes` | [`TextStroke`](../project/text.md#textstroke)`[]` | optional |  | Bands around the glyphs, innermost first, widths as fractions of the font size (as a text style's `strokes`). |
| `style` | [`TextRole`](#textrole) | default `"body"` |  | The theme style it starts from. Default `body`. |
| `text` | `string` | required |  | The text; `\n` starts a line. |

## counter

A number counting from one value to another, as text.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`Align`](media.md#align)` \| null` | optional |  | Where in its area the number lies. Default `center`. |
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `color` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | Color. Default: the theme's text color. |
| `count_duration` | `number \| null` | optional |  | Seconds the count takes from the node's start, at most 100,000 frames; it then holds `end`. Default: the node's whole length. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `easing` | [`EasingChoice`](motion.md#easingchoice)` \| null` | optional |  | The timing curve of the count. Default linear. |
| `end` | `number` | required |  | The value it counts to. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `font_family` | `string \| null` | optional |  | Family. Default: the theme's. |
| `font_size` | [`Size`](spec.md#size)` \| null` | optional |  | Font size in pixels, or a theme length. Default: the style's. |
| `format` | [`NumberFormat`](#numberformat)` \| null` | optional |  | How the number is written. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `opacity` | `number \| null` | optional |  | Opacity, 0..=1. Default 1. |
| `shadows` | [`TextShadow`](../project/text.md#textshadow)`[]` | optional |  | Shadows of the glyphs, as a text node's `shadows`. |
| `start` | `number` | required |  | The value it counts from. |
| `strokes` | [`TextStroke`](../project/text.md#textstroke)`[]` | optional |  | Bands around the glyphs, as a text node's `strokes`. |
| `style` | [`TextRole`](#textrole)` \| null` | optional |  | The theme style it starts from. Default `title`. |

## captions

Timed text from cues, a SubRip or WebVTT file, or word timestamps.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `color` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | Text color. Default: the theme's. |
| `cues` | [`Cue`](#cue)`[]` | optional |  | Cues as given, in seconds from the node's start. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `file` | `string \| null` | optional |  | A SubRip (`.srt`) or WebVTT (`.vtt`) file, read by the binding. |
| `font_size` | [`Size`](spec.md#size)` \| null` | optional |  | Font size in pixels. Default: the theme's caption size. |
| `highlight` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | The color `karaoke` and `pop` give the word being said; only with one of these styles. Default: the theme's accent. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `max_chars` | `integer \| null` | optional | format uint32 | The longest cue `words` are grouped into, in characters; only with `words`. Default 32 on a tall canvas, 42 on a wide one. |
| `position` | `number \| null` | optional |  | Where the text's middle lies, as a fraction of the canvas height. Default depends on the style and the canvas's shape. |
| `speakers` | `Record<string, `[`SpeakerLook`](#speakerlook)`>` | optional |  | Each speaker's look, keyed by a WebVTT voice or a cue's `speaker`; it overrides the style. |
| `srt` | `string \| null` | optional |  | SubRip text. |
| `style` | [`CaptionStyle`](#captionstyle) | default `"outline"` |  | How the captions look. Default `outline`. |
| `vtt` | `string \| null` | optional |  | WebVTT text. |
| `words` | [`Cue`](#cue)`[]` | optional |  | Words with their times, as speech recognition gives them, grouped into cues of up to `max_chars` characters. |

## CaptionsNode

Timed text. Cues take the entrances, exits and transitions of the nodes they are in. Without
fonts, cues that overlap in time keep still, as their rows cannot be measured.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `color` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | Text color. Default: the theme's. |
| `cues` | [`Cue`](#cue)`[]` | optional |  | Cues as given, in seconds from the node's start. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `file` | `string \| null` | optional |  | A SubRip (`.srt`) or WebVTT (`.vtt`) file, read by the binding. |
| `font_size` | [`Size`](spec.md#size)` \| null` | optional |  | Font size in pixels. Default: the theme's caption size. |
| `highlight` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | The color `karaoke` and `pop` give the word being said; only with one of these styles. Default: the theme's accent. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `max_chars` | `integer \| null` | optional | format uint32 | The longest cue `words` are grouped into, in characters; only with `words`. Default 32 on a tall canvas, 42 on a wide one. |
| `position` | `number \| null` | optional |  | Where the text's middle lies, as a fraction of the canvas height. Default depends on the style and the canvas's shape. |
| `speakers` | `Record<string, `[`SpeakerLook`](#speakerlook)`>` | optional |  | Each speaker's look, keyed by a WebVTT voice or a cue's `speaker`; it overrides the style. |
| `srt` | `string \| null` | optional |  | SubRip text. |
| `style` | [`CaptionStyle`](#captionstyle) | default `"outline"` |  | How the captions look. Default `outline`. |
| `vtt` | `string \| null` | optional |  | WebVTT text. |
| `words` | [`Cue`](#cue)`[]` | optional |  | Words with their times, as speech recognition gives them, grouped into cues of up to `max_chars` characters. |

## Cue

Text over an interval.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `end` | `number` | required |  | End in seconds. |
| `speaker` | `string \| null` | optional |  | Who says it: a key of the captions' `speakers` gives the cue its look. |
| `start` | `number` | required |  | Start in seconds. |
| `text` | `string` | required |  | The text. |

## CaptionStyle

How captions look.

| Value | Text |
|---|---|
| `"outline"` | Text with a band around the glyphs, near the bottom: black, or white around dark text. |
| `"boxed"` | Text on a panel behind each line, near the bottom. |
| `"bar-bottom"` | Text centered on a translucent bar across the canvas near the bottom, shown as long as the captions. It is as high as the cues at its place need, measured with the fonts given. A speaker with a `position` has a bar there, shown with their cues. |
| `"bold-center"` | Larger outlined text a little below the middle, as short-form video draws it. |
| `"bold"` | White text, or `color`, with a stroke and a soft shadow, near the bottom. The stroke is black, or white around dark text. |
| `"karaoke"` | `bold`, each word turning the highlight color as it is said. Needs word times (`words` or WebVTT inline timestamps), else draws as `bold`. |
| `"pop"` | `bold`, the word being said growing a little in the highlight color. Needs word times. |

## SpeakerLook

How one speaker's captions look.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `color` | [`SolidColor`](shapes.md#solidcolor)` \| null` | optional |  | Their text color. |
| `position` | [`Vec2`](../project/animation.md#vec2)` \| null` | optional |  | Where their text's middle lies, as fractions of the canvas, `(0, 0)` top-left. |

## TextRole

A theme text style.

| Value | Text |
|---|---|
| `"title"` | The largest. |
| `"subtitle"` | Under a title. |
| `"body"` | Running text. |
| `"label"` | A cell's label. |

## TextFit

The font sizes a text is fitted between, in pixels.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `max` | `number \| null` | optional |  | Largest font size. Default: the text's font size, so it only shrinks. |
| `min` | `number` | required |  | Smallest font size; when nothing larger fits, the text draws at this size. |

## Ellipsis

What ends a cut line: an ellipsis or nothing (`true`, `false`), or a text.

| Form | Limits | Text |
|---|---|---|
| `boolean` |  | An ellipsis, or nothing. |
| `string` |  | This text, 1 to 64 bytes without line breaks or control characters. |

## NumberFormat

How a counter writes its number.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `decimals` | `integer \| null` | optional | format uint32 | Digits after the decimal point, at most 6. Default 0. |
| `point` | `string \| null` | optional |  | The decimal point. Default `.`. |
| `prefix` | `string \| null` | optional |  | Text before the number. |
| `suffix` | `string \| null` | optional |  | Text after the number. |
| `thousands` | `string \| null` | optional |  | Put between each group of three integer digits, as `,`. Default none. |

## Reveal

A text revealed a unit at a time. Each unit changes over `duration` along `easing`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `by` | [`RevealUnit`](#revealunit) | required |  | The unit: `character` (characters other than white space), `word` (words holding a letter or digit) or `line` (laid-out lines). |
| `distance` | `number \| null` | optional |  | How far a `rise` moves, in pixels. Default half the font size. |
| `duration` | `number \| null` | optional |  | Seconds each unit takes. 0 shows the text at once. Default: a spring's settling time, else the theme's fade length. |
| `easing` | [`EasingChoice`](motion.md#easingchoice)` \| null` | optional |  | The timing curve of each unit's change. A curve past its end carries a `rise` past its place; the fade stops at full and none. Default linear. |
| `order` | [`RangeOrder`](../project/text.md#rangeorder)` \| null` | optional |  | The order the units come in: `forward`, `reverse`, `from_center`, `from_edges` or `random`. Default `forward`. |
| `seed` | `integer \| null` | optional | format uint32 | Seeds the `random` order. Default 0. |
| `stagger` | `number \| null` | optional |  | Seconds between one unit's start and the next's. Default half the duration. |
| `type` | [`RevealKind`](#revealkind)` \| null` | optional |  | How each unit appears: `fade`, or `rise` (fading in while moving up). Default `fade`. |

## RevealKind

How a revealed unit appears.

| Value | Text |
|---|---|
| `"fade"` | Opacity alone. |
| `"rise"` | Fading in while moving up. |

## RevealUnit

The unit a text is revealed by.

| Value | Text |
|---|---|
| `"character"` | Characters other than white space; white space shows throughout. |
| `"word"` | Words that hold a letter or digit; other characters show throughout. |
| `"line"` | Laid-out lines. |
