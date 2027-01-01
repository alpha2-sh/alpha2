# Layout generators

A layout generator draws boxes laid out by CSS flexbox or grid around their text and shapes: a title card, a lower third, a dashboard, a panel of wrapped text. The engine lays it out with the fonts it draws with, at the size it draws at, so the boxes fit their text in preview and export alike, in the browser and natively. Before rendering, an author can ask where every box lies and whether anything overflows (`measureLayout`).

A layout is a generator, like a fill, a text or shapes: a generated source's `generator`, a composition's generator node, or a media node naming a layout source. Its picture is the canvas's size. A clip places, times and animates that picture and applies effects, masks and transitions to it as to any generator.

```json
{ "id": "lower-third", "kind": "generated", "generator": { "type": "layout", "root": { ... } } }
```

Every animatable value is still written in the project's animated form, `{ "mode": "constant", "value": ... }` or `{ "mode": "keyframes", ... }`, as everywhere in a project; a `scale` also takes `{ "mode": "split", ... }`, one animated number per axis (see [Split values](animation.md#split-values)). What goes in `value` is what this page describes.

## Boxes

Every node of the tree is one kind of box. A box is a container when it has `children`, a leaf when it has `text`, `shape` or `image`, and empty otherwise (a spacer, a bar, a decoration). A field the layout does not take is refused by name: `project.sources[1].generator.root has unknown field "float"`. A field that does not apply where it is written is refused naming it and why: `root.children[0] sets grid_column, a grid item field, in a flex container`.

| Group | Fields | Notes |
| --- | --- | --- |
| Content (one of) | `children`, `text`, `shape`, `image` | See [Images](#images). |
| Container | `display` (`flex`, `grid`), `gap`, `row_gap`, `column_gap`, `justify_content`, `align_items`, `align_content` | Not on a box with `text`, `shape` or `image`. Defaults: `flex`, 0, `start`, `stretch`, `stretch`. `row_gap` and `column_gap` replace `gap` on their axis. |
| Flex container | `flex_direction`, `flex_wrap` | Defaults `row`, `nowrap`. Not on a grid. |
| Grid container | `grid_template_columns`, `grid_template_rows`, `grid_auto_columns`, `grid_auto_rows`, `grid_auto_flow`, `justify_items` | Only with `display: "grid"`. See [Grid](#grid). |
| Box | `padding`, `background`, `border` (`width`, `paint`), `border_radius`, `overflow` | `border-box` sizing: a width includes padding and border. `overflow: hidden` clips the content to the padding box. |
| Item | `width`, `height`, `min_width`, `min_height`, `max_width`, `max_height`, `aspect_ratio`, `margin`, `align_self`, `position` (`relative`, `absolute`), `inset` | Not on the root. Absent sizes are `auto`; `min_*` auto is the CSS automatic minimum size. No `auto` margins. A flex item with an `aspect_ratio` keeps it when it grows, shrinks or has a `flex_basis`. It is larger than the ratio gives when its content needs it, unless `overflow: hidden`, and is not squeezed below the ratio unless `min_width: 0` (`min_height: 0` in a column). |
| Flex item | `flex_grow`, `flex_shrink`, `flex_basis` | In a flex container only. |
| Grid item | `grid_column`, `grid_row`, `justify_self` | In a grid only. |
| Text style | `font_family`, `font_size`, `font_weight`, `font_synthesis_weight`, `embolden`, `fill`, `line_height`, `letter_spacing`, `text_align`, `strokes`, `shadows` | On any box; inherited. See [Text](#text). |
| Own text | `font_size_fit`, `line_clamp`, `text_animators`, `text_animator_grouping`, `text_animator_pivot` | The box's own text only; not inherited. See [Line clamping](#line-clamping), [Font size fitting](#font-size-fitting), and [Text animators](#text-animators). |
| Drawn after layout | `opacity`, `translate`, `scale`, `rotation_degrees`, `blend_mode`, `clip_path` | About the border box's center; they never move other boxes. A box with any of them, or with hidden overflow, is drawn as one group: its opacity is group opacity, and a text's shadows and run boxes fade, scale and turn with its glyphs. All of it shows where it is moved to, also what was laid out outside the canvas and content larger than it, such as a long column scrolled with `translate`. `blend_mode` takes a clip's `blend_mode` values; see below. |

`blend_mode` is CSS `mix-blend-mode`: the box, drawn as one group, blends with what is drawn before it inside its nearest ancestor drawn as one group, or inside the layout's picture when there is none; the layout's picture then lies over the clips under it as one layer, as a CSS stacking context isolates its children. Any value, `normal` too, makes the box a group.

`clip_path` is CSS `clip-path` with a shape and the `padding-box` reference box: `{ "shape": <a shape mask's outline>, "fill_rule": "nonzero" | "evenodd" }`. The outline's unit square is the box's padding box (x a fraction of its width, y of its height, a corner radius a fraction of its shorter side), its values keyed in picture time as a shape node's are. Nothing of the box (background, border, content) is drawn outside it, and it moves with the box's `translate`, `scale` and `rotation_degrees`. With `overflow: hidden` the content is inside both. For example, `{ "shape": { "type": "polystar", "kind": "polygon", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } }, "points": { "mode": "constant", "value": 3 }, "outer_radius": { "mode": "constant", "value": 0.5 } } }` keeps a triangle.

The root is the picture: its border box is the canvas, so it takes no size, margin or item field. Place its content with its own `justify_content`, `align_items` and `padding`, as with Remotion's `AbsoluteFill`.

Boxes are drawn in document order, each box's background and border under its content; reversed directions and grid placements move boxes, not their order, and there is no z-index.

## Units

A length is written three ways:

| Written | Means |
| --- | --- |
| `0.05` (a number) | A fraction of the picture's shorter side: the same numbers keep their proportions on a 16:9 and a 9:16 canvas. |
| `"12px"` | Pixels of the project canvas. On a 1920x1080 project, `"108px"` is `0.1`. |
| `"50%"` | A percent of the parent's content box along the field's axis: sizes and insets only, as in CSS. |

Every layout length takes the first two: sizes, padding, margin, gap, inset, `border_radius`, border width, `font_size`, `translate`. Percent is refused where CSS and the layout give it no meaning (`gap: "5%"` is `percent is not allowed here`). Pixels are converted once, against the project canvas: a preview at half size draws `"12px"` as 6 preview pixels, keeping the picture's proportions. Within one keyframe sequence, pixels and numbers mix freely; a percent does not mix with either.

`padding` and `margin` take the CSS shorthand: one length for every side, or a string of one to four (`"8px 16px"`: top and bottom 8, left and right 16; `"1px 2px 3px 4px"`: top, right, bottom, left), or the sides object (missing sides 0). `inset` takes no shorthand: it is an object of up to four sides, `{ "left", "top", "right", "bottom" }`, each its own animated length, and a missing side is `auto`. `translate` takes one or two lengths as CSS writes them (`"10px 20px"`, y 0 when missing) or `{ "x", "y" }`.

Colors, here and everywhere in a project, may be CSS hex (`"#1e2230"`, `"#fff"`, `"#000000c0"`) or the `{ red, green, blue, alpha }` object. Where a paint is read (`background`, a border's `paint`, a shape's fill), a color is a solid paint of it: `"background": { "mode": "constant", "value": "#1e2230" }`. A gradient stays tagged. The engine writes colors back as objects and paints tagged. Code that reads a document (an editor, a converter) can take it in that one form: `canonicalProject` from `alpha2/project` returns the document with every color the object, every paint tagged, every padding and margin the four sides and every `translate` `{ x, y }`, typed `CanonicalProject`; `canonicalRgba` and `canonicalPaint` do the same for one value.

Boxes are laid out in render pixels and rounded to whole pixels, so text textures are drawn 1:1. A value animated slowly therefore moves in whole-pixel steps, as in browsers: animate `translate` or `scale` for smooth motion.

## Names and values

Field names are CSS property names in snake_case, and keyword values CSS keywords in snake_case: `"flex_direction": "column"`, `"justify_content": "space_between"`, `"grid_auto_flow": "row_dense"`. The CSS value strings of track lists and grid lines are their own grammar and keep CSS spelling: `"repeat(auto-fill, minmax(160px, 1fr))"`, `"min-content"`. A misspelling says which was meant: `unknown track "min_content" (write min-content)`, `unknown track "1 fr" (write 1fr)`.

## Text

A box's `text` is its content: one paragraph, wrapped at the box's content width, drawn in the style the box sets or inherits. `\n` starts a line. A line that breaks at a soft hyphen (`U+00AD`) ends with the font's hyphen, and breaks there only when the hyphen fits. Lines are aligned in the content width; there is no vertical alignment inside a text box, so align it from its parent. In a row a text box is as wide as its text, up to the room it has; in a column it takes the column's width.

The text style is inherited, as CSS inherits it: `font_family`, `font_size`, `font_weight`, `font_synthesis_weight`, `embolden`, `fill`, `line_height`, `letter_spacing`, `text_align`, `strokes` and `shadows` may be set on any box and apply to every text in it that does not set its own (`strokes` and `shadows` as whole lists, as CSS inherits `text-shadow`). The root's are the initial values: the host's first font, `0.05`, `400`, `none`, `0`, white, `1.2`, `0`, `start` (as in CSS), no strokes and no shadows. A `fill` is a color or a gradient over the text's layout box. `fill`, `strokes` and `shadows` may be keyframed (see [Keyframes and curves](animation.md#modes)). An animated `font_size` on a container animates every text that inherits it. A `font_size` is at most the picture's shorter side; in pixels, it is held to that on the project canvas.

Lines are `line_height` font sizes apart, baseline to baseline. Each line's em box, 0.8 of a font size above its baseline and 0.2 below, is centered in its line when the line is taller than an em, as CSS splits the leading in half above and below. Unlike CSS, the em box is these nominal metrics, not the font's own ascent and descent, so a line's place does not depend on which font in the stack draws it. When lines are closer than an em, the first line's em box is flush with the box's top and the box grows to hold the last one's.

`letter_spacing` is CSS `letter-spacing` in font sizes, from `-0.5` to `1`, and does not animate: the space after each character (grapheme cluster), spaces included, except a line's last, which a line's width and wrapping leave out. Characters of cursive scripts (Arabic, Syriac, N'Ko, Mongolian and the others CSS lists) take none, so their joins stay whole, as Chrome and Firefox draw them. A spacing other than `0` turns optional ligatures (`liga`, `clig`, `dlig`) off.

`font_weight` and `font_synthesis_weight`:

- `font_weight` is a CSS `font-weight` number from `1` to `1000` (does not animate).
- A family's faces are narrowed in this order: faces that carry the requested name themselves (`Foo Condensed` in the family `Foo`), the width nearest to normal (the narrower of two as near), the style, the weight. In a family the text did not ask for, the width nearest to that of its first registered face stands in place of normal.
- Weight matching follows CSS Fonts 4: an exact weight wins; for `400`-`500`, faces up to `500` come first, then lighter, then over `500`; below `400`, lighter faces first; above `500`, heavier faces first. A variable font draws at the requested weight clamped to its `wght` axis.
- A host registers every face of a font collection (`.ttc`) so each weight can be matched; missing glyphs fall back to other faces of the same family before other families.
- `font_synthesis_weight` defaults to `none` (CSS defaults to `auto`). With `none`, missing weights draw the nearest available face without emboldening.
- With `font_synthesis_weight: "auto"`, weights of `600` or more drawn from a face whose weight (or `wght` axis) stays below `600` embolden outlines by 1/48 em on each side (as FreeType does). Advances do not change, so line breaks and measured boxes stay identical; color and bitmap emoji draw unchanged.

`embolden` grows every glyph's outline on each side by a fraction of its font size, from `0` (the default) to `0.1`, at any weight and on top of a synthesized bold. It does not animate. As with a synthesized bold, advances, line breaks, and measured boxes do not change, and color and bitmap emoji draw unchanged.

```json
{
  "font_family": "Inter",
  "fill": "#f5f5f0",
  "font_size": { "mode": "constant", "value": "32px" },
  "children": [
    { "text": { "mode": "constant", "value": "Revenue" } },
    { "text": { "mode": "constant", "value": "Margin" }, "fill": "#ffb020" }
  ]
}
```

A text may be empty (it then takes no room) and may change over time, but its keyframes must all `hold`: strings do not interpolate. They may repeat (`after: "repeat"` or `"ping_pong"`, see [Keyframes and curves](animation.md)).

A box's `text` can be a plain string or an array of styled runs (as in captions and text generators):

- Run `style` overrides over the box's inherited text style: `font_family`, `font_weight`, `font_synthesis_weight`, `font_style` (`normal`, `italic`, `oblique`), `font_scale` (multiplier of box font size, `0.1` to `10`, constant only in layout boxes), `letter_spacing`, `fill`, `strokes`, `shadows`, `background_color`, `background` (padded, rounded, bordered box behind the run, equivalent to text-style `background` with `extent: "line"`; casts no shadow), `underline`, and `line_through`.
- A run's `fill`, `strokes`, `shadows`, and `background` accept keyframes in picture time. Layout runs take `style` only (no `class` or `time`, which are for captions and text generators).
- Runs with different sizes, faces, or spacing are shaped separately and wrapped together; each line is at least as tall as its largest run or the box's `font_size` (CSS 2.1 10.8).
- Families without an italic face are slanted by 14 degrees; color emoji stay upright.
- `underline` and `line_through` use the run font's position and thickness without skipping descenders (CSS `text-decoration-skip-ink: none`).

```json
{
  "text": { "mode": "constant", "value": [
    { "text": "Revenue " },
    { "text": "+12%", "style": { "font_scale": { "mode": "constant", "value": 1.5 }, "font_weight": 700, "fill": "#40d070" } }
  ] }
}
```

### Line clamping

`line_clamp` keeps a text box (or a caption/text generator with `max_width` and `max_height`) within a line count and box height, following CSS `line-clamp`:

- `max_lines`: maximum number of lines to keep (CSS `max-lines`).
- `block_ellipsis`: CSS `block-ellipsis`, one of `"ellipsis"` (`U+2026`, default), `"no_ellipsis"`, or `{ "string": " ..." }` (1 to 64 bytes on one line).
- Clamp point: after the last line within `max_lines` that fits inside the content box's height, and never before the first line. Height always applies (unlike CSS, which applies height only for `max-lines: auto`). A blank line counts as a line: the clamp can end at one, which then holds the ellipsis. A box with `height: auto` ends at the clamp point.
- Truncation: lines after the clamp point are omitted. The last kept line trims back to the last word boundary (or character, if needed) that leaves room for the ellipsis, drawn at the line's end (left for RTL) in the text's style.

### Font size fitting

`font_size_fit` scales text to fit its box (also available on caption and text generator styles using `max_width` and `max_height`):

- `{ "min": 0.02, "max": 0.1 }` picks the largest size in `[min, max]` where no word splits mid-word, all lines fit the content height, and line count does not exceed `line_clamp.max_lines`.
- `max` defaults to the box's `font_size` (shrink-only); `min` wins if greater than `max`. Both accept a number or `"<n>px"`.
- Sizes are chosen by bisection on steps of 1/8192 of the shorter side for cross-platform determinism. Text that still does not fit draws at `min` (then clamped by `line_clamp`, if set) and is reported as overflowing by `measureLayout`.
- Box layout runs at `font_size` first; fitting never changes the box's size. In a box with `height: auto`, fitting only shrinks to satisfy width or `max_lines`. Animated `font_size` re-fits each frame; caption cues fit individually.
- Text animators do not affect fitting, except when `advance_follows_scale` is enabled: text wraps at `width / max_advance_factor` (the largest horizontal scale times largest selection across all pushing animators, including overshooting curves) and automatic width grows by the same factor so lines never re-break during playback.

```json
{
  "width": { "mode": "constant", "value": "60%" },
  "height": { "mode": "constant", "value": "240px" },
  "font_size": { "mode": "constant", "value": "64px" },
  "font_size_fit": { "min": "24px" },
  "line_clamp": { "max_lines": 3 },
  "text": { "mode": "constant", "value": "A headline that may be longer than the card" }
}
```

### Text animators

Layout text boxes support per-unit text animation with the following fields and rules:

- `text_animators`: accepts every selector supported by text styles except `timing` and `class`.
- Ligatures: text with an animator that counts characters is set without optional ligatures (`liga`, `clig`, `dlig`, `hlig`), so each letter is a unit. Joined scripts keep their forms.
- Ellipsis handling: animators do not count the `line_clamp` ellipsis as a unit; it moves, scales, and fades with the preceding character.
- Combined scale: scales from multiple animators multiply and are clamped to at most `10` per axis.
- `text_animator_grouping`: `character` (default), `word`, `line`, or `all` (like After Effects Anchor Point Grouping), setting the unit each animator scales and rotates around.
- `text_animator_pivot`: `{ "x", "y" }` in fractions of each unit's box (advances by em boxes, like CSS `transform-origin`; `{ "x": 0.5, "y": 0.8 }` is the baseline center).
- `advance_follows_scale`: allows scaled characters to push neighboring characters apart along the line.
- `reveal`: `{ "progress", "angle_degrees", "feather" }` wipes each unit along a straight edge, clipping fill and strokes alike.
- Backgrounds: layout text has no text-wide `background` or `highlight` (`follow`, `bleed`); use the layout box's own `background`, `padding`, `border`, and `border_radius`, or a run's `background` for a single run.

## Grid

`"display": "grid"` lays a box's children out in a CSS grid.

- `grid_template_columns` and `grid_template_rows` are track lists as CSS writes them: lengths (a bare number is a fraction), percents, `<n>fr`, `auto`, `min-content`, `max-content`, `minmax(min, max)`, `fit-content(length)`, and `repeat(count, tracks)` with a count of 1 to 64, `auto-fill` or `auto-fit`. At most 64 tracks are written on an axis, `repeat()` counts expanded; an `auto-fill` or `auto-fit` repeat counts its tracks once, and lays out as many as fit the container. `auto-fill` and `auto-fit` repeat tracks of a fixed size only, as CSS requires, once per list, beside fixed-size tracks.
- `grid_auto_columns` and `grid_auto_rows` size the implicit tracks (no `repeat()`); `grid_auto_flow` (`row`, `column`, `row_dense`, `column_dense`) places the items without a placement.
- An item's `grid_column` and `grid_row` are lines as CSS writes them: `2`, `"1 / 3"`, `"span 2"`, `"2 / span 3"`, `"1 / -1"`, `"auto"`. Lines count from 1, or from -1 at the end, up to 65 either way; spans are 1 to 64.
- `justify_items` and `align_items` place the items in their areas; `justify_self` and `align_self` place one. `justify_content` and `align_content` place the tracks in the grid.

Named lines and `grid_template_areas` are not supported. A grid cell's text is measured and wraps as in a flex box, and overflow is reported the same way.

```json
{
  "type": "layout",
  "root": {
    "display": "grid",
    "grid_template_columns": "1fr 1fr",
    "gap": { "mode": "constant", "value": "24px" },
    "padding": { "mode": "constant", "value": "48px 64px" },
    "font_family": "Inter",
    "fill": "#f5f5f0",
    "children": [
      { "text": { "mode": "constant", "value": "Revenue" }, "font_size": { "mode": "constant", "value": "32px" } },
      { "text": { "mode": "constant", "value": "Margin" }, "font_size": { "mode": "constant", "value": "32px" }, "fill": "#ffb020" },
      {
        "grid_column": "1 / -1",
        "height": { "mode": "constant", "value": "50%" },
        "background": { "mode": "constant", "value": "#1e2230" },
        "border_radius": { "mode": "constant", "value": "12px" }
      }
    ]
  }
}
```

## Shapes

A shape box draws a shapes content tree (the `items` a shapes generator takes) on a picture the size of its content box: positions normalized to that box, lengths fractions of its shorter side, like an SVG viewBox. It has no size of its own: give it `width` and `height`, an `aspect_ratio`, or `flex_grow`.

Paints of a box's background and border are normalized to its border box: a linear gradient from `x` 0 to 1 spans the box, and a radial radius is a fraction of the box's shorter side.

## Images

An image box shows one of its generator node's inputs, a picture drawn by another node of the composition (a media node's video or still, an effect, a group), as CSS shows an `<img>` or a `<video>`:

```json
{ "id": "card", "op": { "type": "generator", "inputs": { "photo": "clip-photo" }, "generator": { "type": "layout", "root": {
  "padding": { "mode": "constant", "value": "24px" }, "children": [
    { "width": { "mode": "constant", "value": "50%" }, "border_radius": { "mode": "constant", "value": "16px" },
      "overflow": "hidden",
      "image": { "input": "photo", "fit": "cover", "position": { "mode": "constant", "value": { "x": 0.5, "y": 0.3 } } } } ] } } } }
```

| Field | Means |
| --- | --- |
| `input` | The name of one of the node's `inputs`: letters, digits and `_`, not starting with a digit. |
| `fit` | CSS `object-fit`: `fill` (the default) stretches the picture to the content box; `contain` fits it inside, keeping its proportions; `cover` fills the box, keeping its proportions and cutting what overflows; `none` keeps its natural size; `scale_down` is `none` or `contain`, whichever is smaller. |
| `position` | CSS `object-position` as fractions: where the picture lies in the space the fit leaves, from `{ "x": 0, "y": 0 }` (top left) to `{ "x": 1, "y": 1 }`; `{ "x": 0.5, "y": 0.5 }` when absent. Keyframed in the picture's time, like any value. |

The picture is cut to the box's content box, and drawn under the box's own `opacity`, transforms, `blend_mode`, `clip_path` and hidden overflow, and those of the boxes around it, as its text would be: inside a rounded box with `overflow: hidden` its corners are rounded. An image box is a leaf, so it takes no container field; its background and border are drawn under the picture.

Its natural size, the size it takes when its width and height are `auto`, is the picture's: a media node of a video or image source whose `fingerprint` records the stream's `width` and `height` gives that size in project pixels; any other input (a source without a recorded size, an effect, a group, a generator) is the canvas's size. With one side set, the other follows the natural proportions, as a CSS image does; a box stretched by its container is stretched, and with `fit: "fill"` so is its picture.

The node's `inputs` (at most 8) maps names to node ids, as an effect node's `inputs` does; an input may be unconnected (`null`) while the document is built. Only the inputs an image box shows are drawn, and a box showing an unconnected one fails to plan, as an effect's unconnected input does. A name no box shows is kept and ignored. Each input is drawn at the node's time, so a media node with a `time_map` shows its retimed frames in the box.

A generated source has no inputs, so a layout used as a generated source, or through a media node naming one, refuses image boxes: `source title has an invalid layout: root.children[0].image shows an image, which a generated source has no inputs to give`. Put the layout in a composition's generator node and connect its inputs there.

## Limits

A layout tree holds at most 256 boxes, the root included, nested at most 16 deep (the root is depth 1). Any of them may have text or an image, and at most 64 are drawn as one group (a box with `opacity`, `translate`, `scale`, `rotation_degrees`, `blend_mode`, `clip_path` or hidden overflow). Its shape boxes hold at most 1,024 shape items together. A tree past a limit is refused.

A text box is drawn at most 16,384 pixels wide and tall at the size the picture is drawn at. A frame with a wider or taller text box fails; measuring reports that box as overflowing. Its raster, the box with its outlines, padding, moved boxes and overhanging ink, has the same limit. Font size, outlines, padding and offsets keep their share of the picture at every size; none has a limit in pixels of its own. An animated text is drawn on one raster of its box plus, on each side, the reach of a moved character's ink past the box; a frame whose raster is over 16,384 pixels on a side or 2^25 pixels fails. A frame with a text that takes more than 2^29 drawing steps fails, and so does one whose animated letters take more than 256 MiB while drawn. On a picture of more than 1920x1080 pixels the steps grow with its pixels, up to 2^31 from 3840x2160 on, and the memory up to 512 MiB, so an outlined text that draws at 1080p also draws at 4K. A stroke takes 5 steps for each pixel of the text's raster (of each character's, in an animated text), whatever its width. A letter takes a step for each pixel of its box and more for its edges, layers of a color glyph and scaled bitmaps, each time it is drawn.

## Animation

Numeric values are keyframed in the picture's time, as shapes are: a clip's source time, a generator node's composition time, a media node's composition time plus its `start`, or the source time its `time_map` names. Keywords, track lists, grid lines and booleans do not animate. A layout without keyframes is laid out once and every later frame reuses it.

## Measuring

`measureLayout` (from `alpha2/layout`, using `WasmTextMeasurer` from `alpha2/wasm`) lays out a layout with the given fonts, picture size, and time identically to rendering, returning per-node metrics:

- Border and content boxes as fractions of the picture.
- Text line count and `baselines: { first, last }` (fractions of picture height; `null` without text).
- `fontSize`: drawn font size after `font_size_fit` (`null` without text).
- `truncated`: whether `line_clamp` cut the text.
- `advanceHeadroom`: maximum horizontal advance multiplier reserved by pushing text animators (omitted when none; lines wrap at `content_width / advanceHeadroom`).
- `overflow`: `true` if text (after fitting and clamping) exceeds its box height or splits a word, if an in-flow child extends past the padding box, or if the text box exceeds the 16,384 px render limit (see [Limits](#limits)). A fitted text that still overflows did not fit at `min`.

Rendering still draws overflowing boxes, and `translate` can bring into view what lies past the canvas, so measure at the target render size and adjust the document. Pass the project canvas size as `canvas` when measuring at another size so `"<n>px"` lengths resolve against the project canvas. Because `measureLayout` does not inspect composition inputs, it treats image boxes as having the canvas's natural size; set explicit `width` and `height` on image boxes to measure them as drawn.

```ts
import init, { WasmTextMeasurer } from "alpha2/wasm";
import { measureLayout } from "alpha2/layout";

await init();
const measurer = new WasmTextMeasurer();
measurer.addFont("Inter", interBytes, 0);
const picture = { width: 1920, height: 1080 };
const { nodes } = measureLayout(measurer, generator, picture, 0, picture);
const overflowing = nodes.filter((node) => node.overflow).map((node) => node.at);
```

Natively, `alpha2_engine::measure_layout` and `TextTextures::measure_layout` answer the same, to the bit. In an editor, `@alpha2-sh/editor`'s `BrowserBridge.measureLayout(generator, time)` measures with the fonts and canvas preview draws the draft with.

## Building

`alpha2/layout` also writes the document from CSS-like props: a value that is not animated becomes a constant, `[top, right, bottom, left]` the sides object, `[x, y]` a vector, and a color is a solid paint. The same forms work as the values of keyframes. Lengths and CSS value strings are written as the document writes them (`gap: "24px"`, `width: "50%"`, `grid_template_columns: "1fr 1fr"`), and one the engine cannot read throws its message. Its output is a plain document that `validateProject` accepts.

```ts
import { box, layout, text } from "alpha2/layout";

const dashboard = layout(
  box(
    { display: "grid", grid_template_columns: "1fr 1fr", gap: "24px", padding: "48px 64px", font_family: "Inter", fill: "#f5f5f0" },
    text("Revenue", { font_size: "32px" }),
    text("Margin", { font_size: "32px", fill: "#ffb020" }),
    box({ grid_column: "1 / -1", height: "50%", background: "#1e2230", border_radius: "12px" }),
  ),
);
```

## Examples

These are the documents the engine's golden images (`tests/golden/layout_*.png`) are drawn from, on a 320 x 180 canvas.

### Title card

A gradient backdrop with a bordered, rounded card in its middle: a radial-gradient icon beside a title, over a centered subtitle. The card's text color is set once, on the card.

```ts
import { box, layout, shape, text } from "alpha2/layout";

const icon = shape(
  [
    { type: "ellipse", center: { mode: "constant", value: { x: 0.5, y: 0.5 } }, size: { mode: "constant", value: { x: 1, y: 1 } } },
    { type: "fill", paint: { mode: "constant", value: { type: "radial_gradient", center: { x: 0.5, y: 0.5 }, radius: 0.5,
      stops: [ { offset: 0, color: { red: 1, green: 0.9, blue: 0.2, alpha: 1 } }, { offset: 1, color: { red: 1, green: 0.4, blue: 0, alpha: 1 } } ] } } },
  ],
  { width: 0.12, height: 0.12 },
);
const titleCard = layout(
  box(
    {
      justify_content: "center",
      align_items: "center",
      background: { type: "linear_gradient", start: { x: 0, y: 0 }, end: { x: 1, y: 1 }, spread: "pad",
        stops: [ { offset: 0, color: { red: 0.05, green: 0.1, blue: 0.3, alpha: 1 } }, { offset: 1, color: { red: 0.3, green: 0.05, blue: 0.2, alpha: 1 } } ] },
    },
    box(
      {
        flex_direction: "column",
        align_items: "center",
        gap: 0.03,
        padding: [0.05, 0.08, 0.05, 0.08],
        background: { red: 0.95, green: 0.95, blue: 0.92, alpha: 1 },
        border: { width: 0.012, paint: { red: 0.9, green: 0.5, blue: 0.1, alpha: 1 } },
        border_radius: 0.06,
        fill: { red: 0.1, green: 0.1, blue: 0.15, alpha: 1 },
      },
      box({ flex_direction: "row", align_items: "center", gap: 0.03 }, icon, text("Title", { font_size: 0.14 })),
      text("a centred subtitle", { font_size: 0.07, fill: { red: 0.3, green: 0.3, blue: 0.35, alpha: 1 } }),
    ),
  ),
);
```

### Lower third

A card that sizes to its text up to 60% of the picture's content width, where the subtitle wraps. The accent bar stretches to the card's inner height; `flex_shrink: 0` keeps it from giving up its width when the text is long. The card fades and rises in as one group over 0.3 s, without moving any other box.

```json
{
  "type": "layout",
  "root": {
    "flex_direction": "column",
    "justify_content": "end",
    "align_items": "start",
    "padding": { "mode": "constant", "value": "0.06 0.06 0.08" },
    "children": [
      {
        "flex_direction": "row",
        "gap": { "mode": "constant", "value": 0.016 },
        "padding": { "mode": "constant", "value": "0.022 0.03 0.022 0.022" },
        "background": { "mode": "constant", "value": { "red": 0.06, "green": 0.07, "blue": 0.09, "alpha": 0.92 } },
        "border_radius": { "mode": "constant", "value": 0.012 },
        "max_width": { "mode": "constant", "value": "60%" },
        "opacity": { "mode": "keyframes", "keyframes": [
          { "time": 0, "value": 0, "interpolation": { "type": "cubic_bezier", "x1": 0.2, "y1": 0.0, "x2": 0.0, "y2": 1.0 } },
          { "time": 36000, "value": 1, "interpolation": { "type": "hold" } }
        ] },
        "translate": { "mode": "keyframes", "keyframes": [
          { "time": 0, "value": "0 0.03", "interpolation": { "type": "cubic_bezier", "x1": 0.2, "y1": 0.0, "x2": 0.0, "y2": 1.0 } },
          { "time": 36000, "value": "0 0", "interpolation": { "type": "hold" } }
        ] },
        "children": [
          {
            "width": { "mode": "constant", "value": 0.005 },
            "flex_shrink": { "mode": "constant", "value": 0 },
            "background": { "mode": "constant", "value": { "red": 1.0, "green": 0.62, "blue": 0.1, "alpha": 1.0 } },
            "border_radius": { "mode": "constant", "value": 0.0025 }
          },
          {
            "flex_direction": "column",
            "gap": { "mode": "constant", "value": 0.006 },
            "children": [
              { "text": { "mode": "constant", "value": "Ada Lovelace" }, "font_size": { "mode": "constant", "value": 0.07 } },
              {
                "text": { "mode": "constant", "value": "Wrote the first published algorithm for a machine, 1843" },
                "font_size": { "mode": "constant", "value": 0.045 },
                "fill": { "red": 0.8, "green": 0.82, "blue": 0.86, "alpha": 1.0 }
              }
            ]
          }
        ]
      }
    ]
  }
}
```

### Text panel

A paragraph aligned to its end in a fixed-width card, a box with hidden overflow clipping a child twice its size, and a tilted badge placed absolutely from the bottom-right corner.

```ts
import { box, layout, text } from "alpha2/layout";

const panel = layout(
  box(
    { flex_direction: "row", gap: 0.04, padding: 0.05, align_items: "start" },
    box(
      { width: 0.9, padding: 0.03, background: { red: 1, green: 1, blue: 1, alpha: 0.9 }, border_radius: 0.03 },
      text("Layout resolves where text is drawn, so a paragraph wraps the same in preview and export.", {
        font_size: 0.06, fill: "#000000", text_align: "end", line_height: 1.1,
      }),
    ),
    box(
      { width: 0.4, height: 0.4, overflow: "hidden", border_radius: 0.03,
        background: { red: 0.1, green: 0.3, blue: 0.8, alpha: 1 },
        border: { width: 0.01, paint: "#ffffff" } },
      box({ width: 0.6, height: 0.6, flex_shrink: 0, background: { red: 0.9, green: 0.1, blue: 0.1, alpha: 1 }, margin: { left: 0.1, top: 0.1 } }),
    ),
    box(
      { position: "absolute", inset: { right: 0.05, bottom: 0.05 }, padding: "0.01 0.03",
        background: { red: 0.1, green: 0.6, blue: 0.3, alpha: 1 }, border_radius: 0.5, rotation_degrees: -8 },
      text("NEW", { font_size: 0.06 }),
    ),
  ),
);
```

### Grid dashboard

Two text cards, a bar column spanning both rows, and a bar chart that is itself a grid, its bars aligned to its bottom; written in canvas pixels.

```json
{
  "type": "layout",
  "root": {
    "display": "grid", "grid_template_columns": "1fr 2fr 60px", "grid_template_rows": "minmax(40px, auto) 1fr",
    "gap": { "mode": "constant", "value": "8px" }, "padding": { "mode": "constant", "value": "12px 16px" },
    "background": { "mode": "constant", "value": "#101418" },
    "font_size": { "mode": "constant", "value": "14px" }, "fill": "#f5f5f0", "line_height": 1.1,
    "children": [
      { "text": { "mode": "constant", "value": "Revenue 4.2M" }, "background": { "mode": "constant", "value": "#1e2230" },
        "padding": { "mode": "constant", "value": "6px 8px" }, "border_radius": { "mode": "constant", "value": "6px" } },
      { "text": { "mode": "constant", "value": "Margin up four points" }, "background": { "mode": "constant", "value": "#1e2230" },
        "padding": { "mode": "constant", "value": "6px 8px" }, "border_radius": { "mode": "constant", "value": "6px" },
        "fill": "#ffb020", "text_align": "end" },
      { "grid_row": "1 / 3", "grid_column": 3, "background": { "mode": "constant", "value": "#2b5c3a" },
        "border_radius": { "mode": "constant", "value": "6px" } },
      { "grid_column": "1 / span 2", "background": { "mode": "constant", "value": "#1e2230" },
        "border_radius": { "mode": "constant", "value": "6px" },
        "display": "grid", "grid_template_columns": "repeat(4, 1fr)", "align_items": "end",
        "padding": { "mode": "constant", "value": "6px 8px" }, "column_gap": { "mode": "constant", "value": "6px" },
        "children": [
          { "height": { "mode": "constant", "value": "30%" }, "background": { "mode": "constant", "value": "#4c8dff" } },
          { "height": { "mode": "constant", "value": "60%" }, "background": { "mode": "constant", "value": "#4c8dff" } },
          { "height": { "mode": "constant", "value": "45%" }, "background": { "mode": "constant", "value": "#4c8dff" } },
          { "height": { "mode": "constant", "value": "80%" }, "justify_self": "center", "width": { "mode": "constant", "value": "50%" },
            "background": { "mode": "constant", "value": "#ff5c7a" } }
        ] }
    ]
  }
}
```

## Not supported

Block and inline layout; named grid lines and `grid_template_areas`; subgrid; baseline alignment; `auto` margins; `em` and `rem`; color names and color functions; per-side border widths and per-corner radii; box shadows; `text-overflow` (a line never overflows its box sideways: a word wider than the line is broken between characters); right-to-left flex direction; and percent padding and margin. Bidirectional text inside a paragraph is shaped as text generators shape it.
