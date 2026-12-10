# Transitions and motion recipes

Wipes, timeline transitions, two-track fades, transform-driven motion, and split screens. See [Recipes](README.md) for fixture paths and minimum engine versions.

### In and out wipe

A shot that wipes in from the left and later wipes out to the right over the shot beneath it, with a soft edge and no timeline transition.

By clip mask (fixture: `wipe-in-and-out-by-mask.json`), on the upper clip:

```json
[
  {
    "shape": {
      "type": "rectangle",
      "center": {
        "mode": "keyframes",
        "keyframes": [
          {"time": 0, "value": {"x": 0.0, "y": 0.5}, "interpolation": {"type": "linear"}},
          {"time": 150000, "value": {"x": 0.5, "y": 0.5}, "interpolation": {"type": "hold"}},
          {"time": 180000, "value": {"x": 0.5, "y": 0.5}, "interpolation": {"type": "linear"}},
          {"time": 240000, "value": {"x": 1.0, "y": 0.5}, "interpolation": {"type": "linear"}}
        ]
      },
      "size": {
        "mode": "keyframes",
        "keyframes": [
          {"time": 0, "value": {"x": 0.0, "y": 1.2}, "interpolation": {"type": "linear"}},
          {"time": 150000, "value": {"x": 1.0, "y": 1.2}, "interpolation": {"type": "hold"}},
          {"time": 180000, "value": {"x": 1.0, "y": 1.2}, "interpolation": {"type": "linear"}},
          {"time": 240000, "value": {"x": 0.0, "y": 1.2}, "interpolation": {"type": "linear"}}
        ]
      }
    },
    "feather": {"mode": "constant", "value": 0.02}
  }
]
```

- Mask keyframes are in timeline time. Height `1.2` pushes the feathered top and bottom edges outside the frame; `feather: 0.02` softens the vertical edge.
- Growing `size.x` from `0` to `1` while moving `center.x` from `0` to `0.5` keeps the left edge anchored at `0`; reversing while moving `center.x` to `1.0` wipes out to the right.

By transition node (fixture: `wipe-in-and-out-by-transition-node.json`), between a transparent `fill` and `clip`:

```json
{"id": "nothing", "op": {"type": "generator", "generator": {"type": "fill", "paint": "#00000000"}}}
```

```json
{
  "id": "wipe",
  "op": {
    "type": "transition",
    "from": "nothing",
    "to": "clip",
    "effect": {
      "id": "alpha2.transition.gradient-wipe",
      "version": 1,
      "params": {
        "softness": {"mode": "constant", "value": {"type": "float", "value": 0.1}},
        "reversed": {
          "mode": "keyframes",
          "keyframes": [
            {
              "time": 0,
              "value": {"type": "bool", "value": false},
              "interpolation": {"type": "hold"}
            },
            {
              "time": 180000,
              "value": {"type": "bool", "value": true},
              "interpolation": {"type": "hold"}
            }
          ]
        }
      }
    },
    "progress": {
      "mode": "keyframes",
      "keyframes": [
        {"time": 0, "value": 0.0, "interpolation": {"type": "linear"}},
        {"time": 150000, "value": 1.0, "interpolation": {"type": "hold"}},
        {"time": 180000, "value": 1.0, "interpolation": {"type": "linear"}},
        {"time": 240000, "value": 0.0, "interpolation": {"type": "linear"}}
      ]
    }
  }
}
```

- Effect keyframes are in composition time. `gradient-wipe` defaults to a left-to-right linear edge (`softness: 0.1`).
- Setting `reversed: true` at `180000` (while `progress` is `1.0`) makes the wipe-out continue traveling right as `progress` returns to `0.0`.
- Any built-in transition (`circle-open`, `shape-wipe`, radial `gradient-wipe`) works the same way.

### Push, slide over, slide away, and block dissolve

Timeline transitions between two overlapping clips on one track. Fixtures (`push-left.json`, `slide-over-left.json`, `slide-away-left.json`, `block-dissolve.json`) differ only in the transition's `effect`.

```json
{
  "id": "video",
  "name": "Video",
  "kind": "video",
  "clips": [
    {
      "id": "outgoing",
      "source_id": "day",
      "timeline_range": {"start": 0, "end": 150000},
      "source_range": {"start": 0, "end": 150000}
    },
    {
      "id": "incoming",
      "source_id": "dusk",
      "timeline_range": {"start": 90000, "end": 240000},
      "source_range": {"start": 0, "end": 150000}
    }
  ],
  "transitions": [
    {
      "from_clip": "outgoing",
      "to_clip": "incoming",
      "timeline_range": {"start": 90000, "end": 150000},
      "easing": {"type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0},
      "effect": {
        "id": "alpha2.transition.directional",
        "version": 1,
        "params": {
          "direction": {"mode": "constant", "value": {"type": "vec2", "value": [1.0, 0.0]}}
        }
      }
    }
  ]
}
```

| Look | `effect` | Parameters |
| --- | --- | --- |
| Push: incoming pushes outgoing off-screen | `alpha2.transition.directional` | `direction: [1.0, 0.0]` enters from the right (`x` right, `y` up; only signs matter) |
| Slide over: incoming slides over stationary outgoing | `alpha2.transition.cover` | `direction: 0` (`left`): enters from the right edge, moving left |
| Slide away: outgoing slides off, uncovering stationary incoming | `alpha2.transition.uncover` | `direction: 0` (`left`): exits through the left edge |
| Block dissolve: frame switches block by block in fixed random order | `alpha2.transition.block-dissolve` | `block_size: 0.05` (20 x 20 grid) |

- Use CSS `ease-in-out` (`cubic_bezier(0.42, 0, 0.58, 1)`) for pushes and slides, and `linear` for dissolves.

### Two-track fade

Fades an incoming clip in over a fully opaque outgoing clip on the track below. Fixture: `fade-in-over-opaque-shot.json`.

```json
[
  {
    "id": "outgoing",
    "name": "Outgoing",
    "kind": "video",
    "clips": [
      {
        "id": "outgoing",
        "source_id": "day",
        "timeline_range": {"start": 0, "end": 150000},
        "source_range": {"start": 0, "end": 150000}
      }
    ]
  },
  {
    "id": "incoming",
    "name": "Incoming",
    "kind": "video",
    "clips": [
      {
        "id": "incoming",
        "source_id": "dusk",
        "timeline_range": {"start": 90000, "end": 240000},
        "source_range": {"start": 0, "end": 150000},
        "visual": {
          "opacity": {
            "mode": "keyframes",
            "keyframes": [
              {
                "time": 90000,
                "value": 0.0,
                "interpolation": {
                  "type": "cubic_bezier",
                  "x1": 0.42,
                  "y1": 0.0,
                  "x2": 0.58,
                  "y2": 1.0
                }
              },
              {"time": 150000, "value": 1.0, "interpolation": {"type": "linear"}}
            ]
          }
        }
      }
    ]
  }
]
```

- Unlike a `fade` transition, the outgoing clip stays opaque so the backdrop never shows through, and each clip retains its own masks, blend mode, and effects.
- Keyframe `visual.opacity` times and easing to adjust the fade.

### Swing

A hanging sign swinging continuously from its top center using clip `visual` keyframes. Fixture: `swing-and-bounce.json`.

```json
{
  "anchor": {"x": 0.5, "y": 0.0},
  "position": {"mode": "constant", "value": {"x": 0.3, "y": 0.0}},
  "rotation_degrees": {
    "mode": "keyframes",
    "keyframes": [
      {
        "time": 0,
        "value": -12.0,
        "interpolation": {"type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0}
      },
      {
        "time": 72000,
        "value": 12.0,
        "interpolation": {"type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0}
      }
    ],
    "after": "ping_pong"
  }
}
```

- `anchor: {x: 0.5, y: 0.0}` places the rotation pivot at the top center of the picture.
- Swinging `-12` to `+12` degrees over `0.6` s with `cubic_bezier(0.42, 0, 0.58, 1)` and `after: "ping_pong"` produces a continuous pendulum motion.

### Bounce

A bouncing ball with quadratic acceleration and sharp floor reversal using clip `visual` keyframes. Fixture: `swing-and-bounce.json`.

```json
{
  "position": {
    "mode": "keyframes",
    "keyframes": [
      {
        "time": 0,
        "value": {"x": 0.75, "y": 0.25},
        "interpolation": {"type": "cubic_bezier", "x1": 0.11, "y1": 0.0, "x2": 0.5, "y2": 0.0}
      },
      {
        "time": 48000,
        "value": {"x": 0.75, "y": 0.72},
        "interpolation": {"type": "cubic_bezier", "x1": 0.5, "y1": 1.0, "x2": 0.89, "y2": 1.0}
      },
      {"time": 96000, "value": {"x": 0.75, "y": 0.25}, "interpolation": {"type": "linear"}}
    ],
    "after": "repeat"
  }
}
```

- Quadratic ease-in (`0.11, 0, 0.5, 0`) on the fall and quadratic ease-out (`0.5, 1, 0.89, 1`) on the rise produce a sharp floor turnaround and smooth apex.
- `after: "repeat"` loops the bounce; for a decaying bounce, keyframe decreasing heights and shorter intervals explicitly.

### Split screen

Repeats a clip in a 2 x 2 grid at half size. Fixture: `split-screen-four-way.json`.

```json
{
  "id": "split",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.tile",
      "version": 1,
      "params": {
        "tiles": {"mode": "constant", "value": {"type": "vec2", "value": [2.0, 2.0]}},
        "offset": {"mode": "constant", "value": {"type": "vec2", "value": [0.25, 0.25]}}
      }
    }
  }
}
```

- `tile` centers one copy on the frame center, so `offset: [0.25, 0.25]` shifts a 2 x 2 grid by half a tile to place the seams on the center lines. `tiles: [3.0, 3.0]` needs no offset.
- Non-square counts (such as `2 x 1`) stretch each copy; for two side-by-side panes, use the per-pane construction in [Retimed split screen](#retimed-split-screen).
- Keyframe `offset` to slide the tiles.

### Retimed split screen

Two side-by-side panes showing independent sources (the right pane at half speed) inside a composition source whose clip applies an overall speed ramp. Fixture: `retimed-split-screen.json`.

Composition source and clip with an overall time curve:

```json
{"id": "split", "kind": "composition", "composition": "panes"}
```

```json
{
  "id": "split",
  "source_id": "split",
  "timeline_range": {"start": 0, "end": 240000},
  "source_range": {"start": 0, "end": 240000},
  "time_map": {
    "type": "curve",
    "keyframes": [
      {"time": 0, "source_time": 0, "interpolation": {"type": "linear"}},
      {"time": 120000, "source_time": 60000, "interpolation": {"type": "linear"}},
      {"time": 240000, "source_time": 240000, "interpolation": {"type": "linear"}}
    ]
  }
}
```

Right pane (`media` node with its own `time_map`, positioned and cropped to the right half):

```json
{
  "id": "right",
  "op": {
    "type": "media",
    "source_id": "runner",
    "time_map": {
      "keyframes": [
        {"time": 0, "source_time": 0, "interpolation": {"type": "linear"}},
        {"time": 240000, "source_time": 120000, "interpolation": {"type": "linear"}}
      ]
    }
  }
}
```

```json
{
  "id": "right-placed",
  "op": {
    "type": "transform",
    "input": "right",
    "transform": {"position": {"mode": "constant", "value": {"x": 0.75, "y": 0.5}}}
  }
}
```

```json
{
  "id": "right-pane",
  "op": {
    "type": "shape_mask",
    "input": "right-placed",
    "masks": [
      {
        "shape": {
          "type": "rectangle",
          "center": {"mode": "constant", "value": {"x": 0.75, "y": 0.5}},
          "size": {"mode": "constant", "value": {"x": 0.5, "y": 1.0}}
        }
      }
    ]
  }
}
```

- The clip's `time_map` plays the first second at 0.5x speed and accelerates to catch up by `240000`.
- The right pane's `media.time_map` runs at half the composition's speed; the left pane omits `time_map` and runs at composition speed.
- Shifting by `0.25` and masking to `size.x: 0.5` crops the center half of each source; a `merge` combines both panes with a thin white divider.
- Data bound through a pane's `media` node follows that node's `time_map`.
- Keyframe the clip's curve for global speed ramps, each `media` node's curve for per-pane speed/freeze/reverse, and each pane's `transform` to slide panes in.
