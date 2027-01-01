# Components and templates

The built-in template nodes, by their bare names and their `alpha2/` ids, and any other template.

Generated from `schema/compose-core.v1.schema.json`; see [the set's README](../README.md).

## title

A title and an optional subtitle over what is under it, fading in and out.

Also written `{"type": "alpha2/title", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | `"center" \| "top" \| "bottom" \| "left" \| "right" \| "top-left" \| "top-right" \| "bottom-left" \| "bottom-right"` | default `"center"` |  | Where it lies, inside twice the theme's margin |
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `fade` | `number` | optional | >= 0, <= 60 | Seconds of fade in and out; 0 for none. Default: the theme's |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `subtitle` | `string` | optional | pattern `^[^\n]*$` | A line under it |
| `text` | `string` | required | length >= 1, pattern `^[^\n]*$` | The title |

## title_card

A title and an optional subtitle on a background of their own, fading in and out as one picture.

Also written `{"type": "alpha2/title-card", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | `"center" \| "top" \| "bottom" \| "left" \| "right" \| "top-left" \| "top-right" \| "bottom-left" \| "bottom-right"` | default `"center"` |  | Where it lies, inside twice the theme's margin |
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `background` | [`SolidColor`](shapes.md#solidcolor) | optional |  | The card's color. Default: the theme's surface |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `fade` | `number` | optional | >= 0, <= 60 | Seconds of fade in and out; 0 for none. Default: the theme's |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `subtitle` | `string` | optional | pattern `^[^\n]*$` | A line under it |
| `text` | `string` | required | length >= 1, pattern `^[^\n]*$` | The title |

## lower_third

A name and an optional role in the lower left, on panels beside an accent bar.

Also written `{"type": "alpha2/lower-third", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `fade` | `number` | optional | >= 0, <= 60 | Seconds of fade in and out; 0 for none. Default: the theme's |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `subtitle` | `string` | optional | pattern `^[^\n]*$` | The role |
| `text` | `string` | required | length >= 1, pattern `^[^\n]*$` | The name |

## end_card

A closing title, an optional subtitle and an optional logo on a background, fading in and out as one picture.

Also written `{"type": "alpha2/end-card", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `background` | [`SolidColor`](shapes.md#solidcolor) | optional |  | The card's color. Default: the theme's surface |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `fade` | `number` | optional | >= 0, <= 60 | Seconds of fade in and out; 0 for none. Default: the theme's |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `logo` | `string` | optional | format uri-reference, length >= 1, x-alpha2-media `{"accept":["image","video"]}` | A logo above the title |
| `subtitle` | `string` | optional | pattern `^[^\n]*$` | A line under it |
| `text` | `string` | required | length >= 1, pattern `^[^\n]*$` | The title |

## logo

An image or video in a corner, inside a margin, at a size relative to the canvas.

Also written `{"type": "alpha2/logo", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `corner` | `"center" \| "top" \| "bottom" \| "left" \| "right" \| "top-left" \| "top-right" \| "bottom-left" \| "bottom-right"` | default `"top-right"` |  | Where it lies |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `margin` | `number` | optional | >= 0, <= 0.5 | Space kept from the edges, as a fraction of the shorter side. Default: the theme's margin |
| `opacity` | `number` | default `1` | >= 0, <= 1 | How opaque it is, from 0 (invisible) to 1 |
| `path` | `string` | required | format uri-reference, length >= 1, x-alpha2-media `{"accept":["image","video"]}` | The logo |
| `size` | `number` | default `0.15` | >= 0.001, <= 1 | Its box's side, as a fraction of the canvas's shorter side |

## reframe

A video whole in the area, over a blurred copy of itself that covers it: a clip of another shape on this canvas.

Also written `{"type": "alpha2/reframe", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `blur` | `number` | default `0.05` | >= 0, <= 1 | The background's blur radius, as a fraction of its shorter side |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `video` | `string` | required | format uri-reference, length >= 1, x-alpha2-media `{"accept":["video","image"]}` | The video |

## comparison_grid

Clips side by side in a grid, each with an optional label; one of them may be heard.

Also written `{"type": "alpha2/comparison-grid", "version": 1, "with": {...}}`, with the fields below other than `at`, `duration`, `enter`, `exit`, `id`, `inset` under `with` and those beside it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `columns` | `number` | optional | >= 1, <= 64 | Columns. Default: as square a grid as the items make |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `gap` | `number` | default `0` | >= 0 | Pixels between cells |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `items` | `object[]` | required | items >= 1 | The clips, row by row |
| `items[].audio` | `boolean` | default `false` |  | Whether its sound plays |
| `items[].label` | `string` | optional | pattern `^[^\n]*$` | Its cell's label |
| `items[].path` | `string` | required | format uri-reference, length >= 1, x-alpha2-media `{"accept":["video","image"]}` | The clip |
| `length` | `"shortest" \| "longest_freeze" \| "longest_loop"` | default `"shortest"` |  | How long the grid lasts when its clips differ |

## alpha2/circle-reveal

Shows a node through a circle that grows from the middle of its area until it covers it.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `version` | `1` | optional |  | The template's version. |
| `with` | `object` | required |  | The template's data. |
| `with.content` | [`Node`](spec.md#node) | required |  | What is revealed |
| `with.ease` | `"linear" \| "ease" \| "ease-in" \| "ease-out" \| "ease-in-out"` | default `"ease-out"` |  | Timing curve |
| `with.seconds` | `number` | default `0.8` | >= 0.05, <= 10 | How long the circle grows |

## alpha2/wipe-reveal

Shows a node as an edge sweeps across its area.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `version` | `1` | optional |  | The template's version. |
| `with` | `object` | required |  | The template's data. |
| `with.content` | [`Node`](spec.md#node) | required |  | What is revealed |
| `with.ease` | `"linear" \| "ease" \| "ease-in" \| "ease-out" \| "ease-in-out"` | default `"ease-in-out"` |  | Timing curve |
| `with.from` | `"left" \| "right" \| "top" \| "bottom"` | default `"left"` |  | The side the edge starts at |
| `with.seconds` | `number` | default `0.6` | >= 0.05, <= 10 | How long the sweep takes |

## owner/name

A node template by its id, bound to `with`.

The `type` is the template's `owner/name` id; its data goes under `with`.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `at` | `number` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number` | optional |  | Length in seconds. Default: the template's own, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion) | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion) | optional |  | How it goes out, ending at its end. |
| `id` | `string` | optional |  | The node's name, for other nodes to refer to. |
| `inset` | [`Inset`](motion.md#inset) | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `version` | `integer` | optional | >= 1 | The template's version; when given, it must be the given template's. |
| `with` | `Record<string, unknown>` | optional |  | The template's data. |
