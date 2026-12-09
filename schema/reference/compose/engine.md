# Engine-level nodes

Nodes that take project types as they are; the core schema leaves them out.

Generated from `schema/compose.v1.schema.json`; see [the set's README](../README.md).

## raw

Part of a project (sources, tracks, compositions) at its own times. Overlays only.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `assets` | `Record<string, string>` | optional |  | Each file a media source of the fragment reads, by source id: the export's assets. |
| `compositions` | [`Composition`](../project/effects.md#composition)`[]` | optional |  | Compositions its clips show. |
| `sources` | [`MediaSource`](../project/document.md#mediasource)`[]` | optional |  | Sources its tracks read. Ids must not collide with the compiler's (`s1`, `s2`, ...); a `src-` prefix keeps them apart. |
| `tracks` | [`Track`](../project/timeline.md#track)`[]` | optional |  | Tracks drawn over what comes before, at timeline times. |

## layout

A layout generator: boxes, text and shapes laid out by CSS flexbox and grid.

| Field | Type | Required | Limits | Text |
|---|---|---|---|---|
| `align` | [`Align`](media.md#align)` \| null` | optional |  | Where in its area the picture or text lies. Default `center`. |
| `at` | `number \| null` | optional |  | Seconds from the parent's start (an overlay's: the video's). Ignored in a sequence. |
| `duration` | `number \| null` | optional |  | Length in seconds. Default: the node's own length, else what its parent gives it. |
| `enter` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it comes in at its start. |
| `exit` | [`Motion`](motion.md#motion)` \| null` | optional |  | How it goes out, ending at its end. |
| `id` | `string \| null` | optional |  | The node's name, for other nodes to refer to. |
| `inputs` | `Record<string, `[`Node`](spec.md#node)`>` | optional |  | The pictures its `image` boxes show, by the name a box gives as `input`; at most 8, each shown by a box. Each is drawn over the layout's time as a group draws its children and shown at the canvas's size, except a `media` node of a still image that sets nothing but its `path` (and `id`, `kind`), which is shown as the image itself, at its own size. |
| `inset` | [`Inset`](motion.md#inset)` \| null` | optional |  | Pixels kept clear inside the parent's area: one number, or `[top, right, bottom, left]`. |
| `root` | [`LayoutNode`](../project/layout.md#layoutnode) | required |  | The root box, as a project's layout generator writes it. |
