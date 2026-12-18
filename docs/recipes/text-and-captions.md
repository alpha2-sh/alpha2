# Text and captions recipes

Per-letter and per-line text animators, caption shades, and speaker labels. See [Recipes](README.md) for fixture paths and minimum engine versions.

For a `range` selector below, keyframe its `offset` sweep to adjust pace, or keyframe its `amount` (`1` to `0`) to settle the effect. An `nth` selector takes a keyframed `amount` too, but its `offset` is a whole unit index; a `wave` selector's pace is its `phase` and its strength its `min` and `max`.

### Linear stagger

Letters rise and fade in sequentially, each over the same duration. Fixture: `text-linear-stagger.json`.

```json
[
  {
    "selector": {
      "type": "range",
      "units": "index",
      "start": {"mode": "constant", "value": 0.0},
      "end": {"mode": "constant", "value": 4.0},
      "offset": {
        "mode": "keyframes",
        "keyframes": [
          {"time": 0, "value": -3.5, "interpolation": {"type": "linear"}},
          {"time": 240000, "value": 21.5, "interpolation": {"type": "linear"}}
        ]
      },
      "shape": "ramp_up"
    },
    "properties": {
      "opacity": {"mode": "constant", "value": 0.0},
      "offset": {"mode": "constant", "value": {"x": 0.0, "y": 0.6}}
    }
  }
]
```

- A `range` selector in `index` units with `shape: "ramp_up"` selects letters from their start onward; the animator hides selected letters and offsets them down by `0.6` font sizes.
- Formula: for letter `i` to start at `i * stagger` and finish `duration` later, set `end = duration / stagger` and keyframe `offset` linearly from `0.5 - end` at `time: 0` at `1 / stagger` letters per second. Here `stagger = 0.08` s and `duration = 0.32` s (`end = 4`, `12.5` letters/s).

### Eased stagger

Same sweep as [Linear stagger](#linear-stagger), with per-letter easing and overshoot. Fixture: `text-eased-stagger.json`.

Add `easing` to the `range` selector:

```json
{"type": "cubic_bezier", "x1": 0.36, "y1": 0.0, "x2": 0.66, "y2": -0.56}
```

- `easing` shapes each letter's selection individually (easing the `offset` keyframes would ease the sweep across the line instead).
- Because selection falls from `1` to `0` as a letter arrives, a CSS `ease-in-back` curve read backwards produces an `ease-out-back` arrival that overshoots and settles.

### From the center

Letters scale and fade in from the middle of the text outward. Fixture: `text-from-the-centre.json`.

```json
{
  "selector": {
    "type": "range",
    "units": "index",
    "start": {"mode": "constant", "value": 0.0},
    "end": {"mode": "constant", "value": 4.0},
    "offset": {
      "mode": "keyframes",
      "keyframes": [
        {"time": 0, "value": -3.5, "interpolation": {"type": "linear"}},
        {"time": 240000, "value": 21.5, "interpolation": {"type": "linear"}}
      ]
    },
    "shape": "ramp_up",
    "order": "from_center"
  },
  "properties": {
    "opacity": {"mode": "constant", "value": 0.0},
    "scale": {"mode": "constant", "value": {"x": 0.0, "y": 0.0}}
  }
}
```

- `order: "from_center"` ranks the middle letters first and counts outward. Other orders: `from_edges`, `reverse`, `random` (with `seed`).
- `scale: {x: 0.0, y: 0.0}` with `opacity: 0.0` grows each letter from its center.

### Alternating tilt

Alternating letters tilted and shifted up and down. Fixture: `text-alternating-tilt.json`.

```json
[
  {
    "selector": {"type": "nth", "based_on": "characters_excluding_spaces", "step": 2, "offset": 0},
    "properties": {
      "rotation_degrees": {"mode": "constant", "value": -10.0},
      "offset": {"mode": "constant", "value": {"x": 0.0, "y": -0.06}}
    }
  },
  {
    "selector": {"type": "nth", "based_on": "characters_excluding_spaces", "step": 2, "offset": 1},
    "properties": {
      "rotation_degrees": {"mode": "constant", "value": 10.0},
      "offset": {"mode": "constant", "value": {"x": 0.0, "y": 0.06}}
    }
  }
]
```

- Two `nth` selectors (`step: 2`, `offset: 0` and `1`) alternate letters using `characters_excluding_spaces` so word breaks do not flip the pattern.

### Traveling wave

A continuous wave of raised, amber-tinted letters moving along the text. Fixture: `text-travelling-wave.json`.

```json
[
  {
    "selector": {
      "type": "wave",
      "wavelength": 8.0,
      "phase": {
        "mode": "keyframes",
        "keyframes": [
          {"time": 0, "value": 0.0, "interpolation": {"type": "linear"}},
          {"time": 120000, "value": 1.5, "interpolation": {"type": "linear"}}
        ],
        "after": "linear"
      }
    },
    "properties": {
      "offset": {"mode": "constant", "value": {"x": 0.0, "y": -0.4}},
      "fill": {"mode": "constant", "value": "#ffd040"}
    }
  }
]
```

- `wave` cycles every `wavelength: 8.0` letters; `phase` with `after: "linear"` advances `1.5` cycles per second continuously.
- The selection scales `offset.y` (`-0.4` font sizes) and blends `fill` toward `#ffd040`. Setting `min` below `0` also pushes troughs downward.

### Typewriter box

Letters appear one at a time while a background box grows behind the revealed text. Fixture: `text-typewriter-box.json`.

```json
{
  "font_family": "Alpha2 Fixture",
  "font_size": 0.09,
  "position": {"x": 0.5, "y": 0.5},
  "anchor": {"x": 0.5, "y": 0.5},
  "fill": "#101010",
  "max_width": 0.95,
  "background": {"color": "#f4f0e4", "padding": "0.2 0.35", "radius": 0.2, "extent": "revealed"},
  "animators": [
    {
      "selector": {
        "type": "range",
        "units": "index",
        "end": {"mode": "constant", "value": 4096.0},
        "start": {
          "mode": "keyframes",
          "keyframes": [
            {"time": 0, "value": 0.0, "interpolation": {"type": "steps", "count": 23}},
            {"time": 184000, "value": 23.0, "interpolation": {"type": "linear"}}
          ]
        }
      },
      "properties": {"opacity": {"mode": "constant", "value": 0.0}}
    }
  ]
}
```

- `start` steps from `0` to `23` (the character count) using `steps` (`count: 23`), revealing 15 whole letters per second.
- `background.extent: "revealed"` sizes the box to only the visible letters.

### Line boxes rising

Lines rise and fade in one after another, each carrying its own background box. Fixture: `text-line-boxes-rising.json`.

```json
{"color": "#d02860", "padding": "0.1 0.25", "follow": "units"}
```

```json
[
  {
    "selector": {
      "type": "range",
      "based_on": "lines",
      "units": "index",
      "start": {"mode": "constant", "value": 0.0},
      "end": {"mode": "constant", "value": 1.0},
      "offset": {
        "mode": "keyframes",
        "keyframes": [
          {"time": 0, "value": -0.5, "interpolation": {"type": "linear"}},
          {"time": 180000, "value": 3.5, "interpolation": {"type": "linear"}}
        ]
      },
      "shape": "ramp_up",
      "easing": {"type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0}
    },
    "properties": {
      "opacity": {"mode": "constant", "value": 0.0},
      "offset": {"mode": "constant", "value": {"x": 0.0, "y": 0.8}}
    }
  }
]
```

- `follow: "units"` splits the background wherever character motion differs and moves each piece with its line (by default, boxes stay stationary).
- `based_on: "lines"` with `cubic_bezier(0.42, 0, 0.58, 1)` eases each line's rise and fade individually.

### Caption shade

A full-width bottom gradient shade behind caption lines that bleeds to the left, right, and bottom frame edges. Fixture: `caption-shade-to-the-frame-edge.json`.

```json
{
  "color": {
    "type": "linear_gradient",
    "start": {"x": 0.5, "y": 0.0},
    "end": {"x": 0.5, "y": 1.0},
    "stops": [
      {"offset": 0.0, "color": "#00000000"},
      {"offset": 0.45, "color": "#00000099"},
      {"offset": 1.0, "color": "#000000cc"}
    ]
  },
  "padding": "0.8 0 0.3",
  "extent": "block",
  "bleed": {"left": true, "right": true, "bottom": true}
}
```

- `extent: "block"` draws a single box behind all lines; `bleed` extends it to the left, right, and bottom frame edges.
- Top padding of `0.8` font sizes gives the gradient room to fade from transparent (`0.0`) to 60% black (`0.45`) and 80% black (`1.0`).
- Caption style values take keyframes in each cue's time.

### Speaker label

Displays the speaker's name in a yellow pill above the caption whenever the speaker changes. Fixture: `caption-speaker-label.json`.

```json
{
  "text": "{speaker}",
  "placement": "line",
  "when": "change",
  "style": {
    "fill": "#1c1c1c",
    "font_weight": 700,
    "background": {"color": "#ffd040", "padding": "0.05 0.3", "radius": 0.3},
    "shadows": []
  }
}
```

Cues declare their `speaker`:

```json
{"timeline_range": {"start": 60000, "end": 108000}, "text": "From the top.", "speaker": "Ana"}
```

```json
{
  "timeline_range": {"start": 108000, "end": 180000},
  "text": "Then the middle, then the end.",
  "speaker": "Ben"
}
```

- `when: "change"` shows the label only when `speaker` differs from the previous cue; `placement: "line"` places it on its own line above the caption.
- `shadows: []` clears any drop shadow inherited from the caption style.
- Caption style values take keyframes in each cue's time.
