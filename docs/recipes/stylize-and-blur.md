# Stylize and blur recipes

Skin smoothing, edge-based stylized looks, band offsets, outer glows, bloom, and tracked mosaics. See [Recipes](README.md) for fixture paths and minimum engine versions.

### Skin smoothing inside face ellipses

Smooths skin inside tracked face ellipses while preserving eyes, lips, and background. Fixture: `skin-smoothing-in-face-ellipses.json` (reads a video source; tests supply a face picture).

Face `points` data set on the source's clock:

```json
{
  "id": "faces",
  "anchor": {"type": "source", "source_id": "interview"},
  "kind": "points",
  "channels": ["face0.center", "face0.size"],
  "interpolation": "linear",
  "times": [0, 240000],
  "values": [0.42, 0.48, 0.25, 0.6, 0.42, 0.48, 0.25, 0.6]
}
```

```json
{
  "id": "skin",
  "output": "out",
  "nodes": [
    {"id": "clip", "op": {"type": "clip"}},
    {
      "id": "smooth",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.surface-blur",
          "version": 1,
          "params": {
            "radius": {"mode": "constant", "value": {"type": "float", "value": 0.012}},
            "threshold": {"mode": "constant", "value": {"type": "float", "value": 0.3}}
          }
        }
      }
    },
    {
      "id": "range",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.chroma-key",
          "version": 1,
          "params": {
            "key_color": {
              "mode": "constant",
              "value": {"type": "color", "value": [0.85, 0.66, 0.54, 1.0]}
            },
            "threshold": {"mode": "constant", "value": {"type": "float", "value": 0.15}},
            "softness": {"mode": "constant", "value": {"type": "float", "value": 0.08}},
            "spill_suppression": {"mode": "constant", "value": {"type": "float", "value": 0.0}}
          }
        }
      }
    },
    {
      "id": "skin",
      "op": {
        "type": "effect",
        "input": "range",
        "effect": {
          "id": "alpha2.effect.alpha-adjust",
          "version": 1,
          "params": {"invert": {"mode": "constant", "value": {"type": "bool", "value": true}}}
        }
      }
    },
    {
      "id": "faces",
      "op": {
        "type": "shape_mask",
        "input": "skin",
        "masks": [
          {
            "shape": {
              "type": "ellipse",
              "center": {
                "mode": "data",
                "data": "faces",
                "channel": "face0.center",
                "via": {"node": "clip"},
                "space": "picture"
              },
              "size": {
                "mode": "data",
                "data": "faces",
                "channel": "face0.size",
                "via": {"node": "clip"},
                "space": "picture",
                "measure": "extent"
              }
            },
            "feather": {"mode": "constant", "value": 0.03}
          }
        ]
      }
    },
    {
      "id": "out",
      "op": {"type": "key_mix", "backdrop": "clip", "input": "smooth", "mask": "faces"}
    }
  ]
}
```

- `surface-blur` is a bilateral blur: `radius: 0.012` (~13 px at 1080p) smooths pores; `threshold: 0.3` blends neighbors within ~30% color difference while keeping eye and lip edges sharp.
- `chroma-key` (`threshold: 0.15`, `softness: 0.08`, `spill_suppression: 0.0`) followed by `alpha-adjust` (`invert: true`) produces a matte that is opaque on skin tones.
- `shape_mask` restricts the matte to the face ellipse (`feather: 0.03`). Reading `via: {"node": "clip"}` follows the clip's source time across trims, speed changes, and time maps; `measure: "extent"` preserves width and height across aspect ratios.
- `key_mix` composites `smooth` over `clip` through the matte.
- Keyframe `key_mix`'s `opacity` (`0` to `1`) for strength. For multiple faces, add one channel pair and mask per face in the same `shape_mask` (up to 8).

### Glowing edges

Bright colored outlines on black with an outer glow. Fixture: `glowing-edges.json`.

```json
{
  "id": "edges",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.edge-detect",
      "version": 1,
      "params": {
        "width": {"mode": "constant", "value": {"type": "float", "value": 0.002}},
        "strength": {"mode": "constant", "value": {"type": "float", "value": 3.0}},
        "colored": {"mode": "constant", "value": {"type": "bool", "value": true}}
      }
    }
  }
}
```

```json
{
  "id": "glow",
  "op": {
    "type": "effect",
    "input": "edges",
    "effect": {
      "id": "alpha2.effect.glow",
      "version": 1,
      "params": {
        "threshold": {"mode": "constant", "value": {"type": "float", "value": 0.25}},
        "intensity": {"mode": "constant", "value": {"type": "float", "value": 1.5}},
        "radius": {"mode": "constant", "value": {"type": "float", "value": 0.015}}
      }
    }
  }
}
```

- `edge-detect` (`width: 0.002`, ~2 px at 1080p; `strength: 3.0`; `colored: true`) extracts thin, bright edges in the source's colors. Edge density depends on footage contrast.
- `glow` (`threshold: 0.25`, `intensity: 1.5`, `radius: 0.015`) spreads a halo around every detected line.
- Keyframe `strength` or `intensity` to fade the effect in.

### Pencil sketch

Dark pencil lines over light grayscale shading. Fixture: `pencil-sketch.json`.

```json
[
  {"id": "clip", "op": {"type": "clip"}},
  {
    "id": "gray",
    "op": {
      "type": "effect",
      "input": "clip",
      "effect": {"id": "alpha2.effect.black-and-white", "version": 1, "params": {}}
    }
  },
  {
    "id": "lines",
    "op": {
      "type": "effect",
      "input": "gray",
      "effect": {
        "id": "alpha2.effect.edge-detect",
        "version": 1,
        "params": {
          "width": {"mode": "constant", "value": {"type": "float", "value": 0.0015}},
          "strength": {"mode": "constant", "value": {"type": "float", "value": 2.5}},
          "invert": {"mode": "constant", "value": {"type": "bool", "value": true}}
        }
      }
    }
  },
  {
    "id": "shading",
    "op": {
      "type": "effect",
      "input": "gray",
      "effect": {
        "id": "alpha2.effect.levels",
        "version": 1,
        "params": {"output_black": {"mode": "constant", "value": {"type": "float", "value": 0.55}}}
      }
    }
  },
  {
    "id": "sketch",
    "op": {
      "type": "merge",
      "layers": [{"input": "shading"}, {"input": "lines", "blend_mode": "multiply"}]
    }
  }
]
```

- `edge-detect` with `invert: true`, `width: 0.0015`, and `strength: 2.5` draws dark lines on white from the `black-and-white` branch.
- `levels` (`output_black: 0.55`) lifts dark tones to light gray for paper shading, and `merge` (`multiply`) composites the lines over it.
- Keyframe `strength` or the `lines` layer `opacity` to bring the sketch in.

### Comic

Flat posterized colors, halftone dots, and solid black ink outlines. Fixture: `comic.json`.

```json
[
  {"id": "clip", "op": {"type": "clip"}},
  {
    "id": "bands",
    "op": {
      "type": "effect",
      "input": "clip",
      "effect": {
        "id": "alpha2.effect.posterize",
        "version": 1,
        "params": {"levels": {"mode": "constant", "value": {"type": "float", "value": 5.0}}}
      }
    }
  },
  {
    "id": "flat",
    "op": {
      "type": "effect",
      "input": "bands",
      "effect": {
        "id": "alpha2.effect.color-controls",
        "version": 1,
        "params": {"saturation": {"mode": "constant", "value": {"type": "float", "value": 1.4}}}
      }
    }
  },
  {
    "id": "dots",
    "op": {
      "type": "effect",
      "input": "flat",
      "effect": {
        "id": "alpha2.effect.halftone",
        "version": 1,
        "params": {
          "cells": {"mode": "constant", "value": {"type": "float", "value": 90.0}},
          "angle": {"mode": "constant", "value": {"type": "float", "value": 45.0}}
        }
      }
    }
  },
  {
    "id": "edges",
    "op": {
      "type": "effect",
      "input": "clip",
      "effect": {
        "id": "alpha2.effect.edge-detect",
        "version": 1,
        "params": {
          "width": {"mode": "constant", "value": {"type": "float", "value": 0.002}},
          "strength": {"mode": "constant", "value": {"type": "float", "value": 3.0}},
          "invert": {"mode": "constant", "value": {"type": "bool", "value": true}}
        }
      }
    }
  },
  {
    "id": "ink",
    "op": {
      "type": "effect",
      "input": "edges",
      "effect": {
        "id": "alpha2.effect.threshold",
        "version": 1,
        "params": {"level": {"mode": "constant", "value": {"type": "float", "value": 0.6}}}
      }
    }
  },
  {
    "id": "comic",
    "op": {
      "type": "merge",
      "layers": [
        {"input": "flat"},
        {"input": "dots", "blend_mode": "multiply", "opacity": {"mode": "constant", "value": 0.25}},
        {"input": "ink", "blend_mode": "multiply"}
      ]
    }
  }
]
```

- `posterize` (`levels: 5.0`) and `color-controls` (`saturation: 1.4`) create flat printed color bands.
- `halftone` (`cells: 90.0`, `angle: 45.0`) multiplied at `opacity: 0.25` adds a subtle dot screen.
- `edge-detect` (`invert: true`) passed through `threshold` (`level: 0.6`) produces solid black ink lines multiplied on top.
- Keyframe edge `strength` and the merge layers' `opacity` to transition into the look.

### Band offset

Horizontal bands shifted sideways, either with still gaps between them (`displacement-map`) or alternating continuously (`wave-warp`).

By displacement map (fixture: `band-offset-by-displacement-map.json`):

```json
{
  "id": "bands",
  "op": {
    "type": "generator",
    "generator": {
      "type": "shapes",
      "items": [
        {
          "type": "group",
          "items": [
            {
              "type": "group",
              "items": [
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.0}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.25}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.5}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.75}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 1.0}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "fill",
                  "paint": {"mode": "constant", "value": {"type": "solid", "color": "#ff0000"}}
                }
              ]
            },
            {
              "type": "group",
              "items": [
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.125}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.375}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.625}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.875}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 0.08}}
                },
                {
                  "type": "fill",
                  "paint": {"mode": "constant", "value": {"type": "solid", "color": "#000000"}}
                }
              ]
            }
          ],
          "transform": {
            "position": {
              "mode": "keyframes",
              "keyframes": [
                {"time": 0, "value": {"x": 0.0, "y": 0.0}, "interpolation": {"type": "linear"}},
                {
                  "time": 120000,
                  "value": {"x": 0.0, "y": 0.25},
                  "interpolation": {"type": "linear"}
                }
              ],
              "after": "repeat"
            }
          }
        }
      ]
    }
  }
}
```

```json
{
  "id": "offset",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.displacement-map",
      "version": 1,
      "params": {
        "channel_x": {"mode": "constant", "value": {"type": "enum", "value": 0}},
        "amount_x": {"mode": "constant", "value": {"type": "float", "value": 0.04}},
        "amount_y": {"mode": "constant", "value": {"type": "float", "value": 0.0}}
      }
    },
    "inputs": {"map": "bands"}
  }
}
```

- Transparent map areas and channel values of `0.5` cause no displacement: red (`1`) shifts left by `amount_x` (`0.04`), black (`0`) shifts right by the same amount, and `amount_y: 0.0` disables vertical shift.
- Keyframing the band group's `position` by `0.25` per second with `after: "repeat"` drifts the bands downward continuously.

By square wave (fixture: `band-offset-by-square-wave.json`):

```json
{
  "id": "offset",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.wave-warp",
      "version": 1,
      "params": {
        "amplitude": {"mode": "constant", "value": {"type": "float", "value": 0.03}},
        "wavelength": {"mode": "constant", "value": {"type": "float", "value": 0.25}},
        "angle": {"mode": "constant", "value": {"type": "float", "value": 90.0}},
        "speed": {"mode": "constant", "value": {"type": "float", "value": 0.5}},
        "wave": {"mode": "constant", "value": {"type": "enum", "value": 1}}
      }
    }
  }
}
```

- `angle: 90.0` runs the wave vertically while shifting pixels horizontally; `wave: 1` (`square`) shifts each half-wavelength (`0.125` height) alternately left and right by `amplitude: 0.03`; `speed: 0.5` scrolls upward by half a wavelength per second.
- Keyframe `amount_x` or `amplitude` for intensity, and the band shapes or `phase` to control motion.

### Colored outer glow

A soft single-color halo following a clip's alpha silhouette, built from a zero-offset `drop-shadow`. Fixture: `coloured-outer-glow.json`.

```json
{
  "id": "glow",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.drop-shadow",
      "version": 1,
      "params": {
        "color": {"mode": "constant", "value": {"type": "color", "value": [0.2, 0.85, 1.0, 1.0]}},
        "opacity": {"mode": "constant", "value": {"type": "float", "value": 1.0}},
        "distance": {"mode": "constant", "value": {"type": "float", "value": 0.0}},
        "softness": {"mode": "constant", "value": {"type": "float", "value": 0.04}}
      }
    }
  }
}
```

- `distance: 0.0` centers the halo on the clip's alpha (`angle` has no effect); `softness: 0.04` sets the spread as a fraction of the shorter side.
- Unlike `alpha2.effect.glow` (which is a bright-pass bloom), `drop-shadow` works around dark shapes because it follows alpha rather than brightness.
- Keyframe `opacity` to pulse or fade the glow.

### Bloom

Light spilling from bright areas of the picture with a soft threshold knee and warm tint. Fixture: `bloom.json`.

```json
{
  "id": "bloom",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.glow",
      "version": 1,
      "params": {
        "threshold": {"mode": "constant", "value": {"type": "float", "value": 0.75}},
        "knee": {"mode": "constant", "value": {"type": "float", "value": 0.3}},
        "intensity": {"mode": "constant", "value": {"type": "float", "value": 2.0}},
        "radius": {"mode": "constant", "value": {"type": "float", "value": 0.05}},
        "color": {"mode": "constant", "value": {"type": "color", "value": [1.0, 0.9, 0.75, 1.0]}}
      }
    }
  }
}
```

- `threshold: 0.75` selects bright highlights; `knee: 0.3` fades the bloom smoothly across `0.6` to `0.9` brightness instead of a hard cutoff. A `knee` counts up to twice `threshold`.
- `intensity: 2.0` and `radius: 0.05` create a broad spill; `color` tints the bloom warm.
- Keyframe `intensity` to pulse or bring the bloom in.

### Mosaic

A pixelated region following a moving subject (such as a face or license plate), using an `adjustment` clip on the top track with `pixelate` and an ellipse mask.

Keyed (fixture: `mosaic-over-moving-subject.json`):

```json
{"id": "blur", "kind": "adjustment"}
```

```json
{
  "id": "adjust",
  "name": "Adjust",
  "kind": "video",
  "clips": [
    {
      "id": "mosaic",
      "source_id": "blur",
      "timeline_range": {"start": 0, "end": 240000},
      "source_range": {"start": 0, "end": 240000},
      "composition": {"id": "mosaic"},
      "masks": [
        {
          "shape": {
            "type": "ellipse",
            "center": {
              "mode": "keyframes",
              "keyframes": [
                {"time": 0, "value": {"x": 0.25, "y": 0.55}, "interpolation": {"type": "linear"}},
                {
                  "time": 240000,
                  "value": {"x": 0.75, "y": 0.45},
                  "interpolation": {"type": "linear"}
                }
              ]
            },
            "size": {"mode": "constant", "value": {"x": 0.2, "y": 0.42}}
          },
          "feather": {"mode": "constant", "value": 0.01}
        }
      ]
    }
  ]
}
```

```json
{
  "id": "mosaic",
  "output": "mosaic",
  "nodes": [
    {"id": "clip", "op": {"type": "clip"}},
    {
      "id": "mosaic",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.pixelate",
          "version": 1,
          "params": {"blocks": {"mode": "constant", "value": {"type": "float", "value": 24.0}}}
        }
      }
    }
  ]
}
```

- `blocks: 24.0` turns the masked area into coarse blocks while keeping the surrounding scene readable; `feather: 0.01` softens the ellipse edge.
- Set `invert: true` on the mask to pixelate everything outside the region, or replace `pixelate` with `gaussian-blur` for a blurred region. From a `radius` of 0.02 (~22 px at 1080p) the blur is drawn on a reduced copy, so a wide blur costs less than one just below that.

Data-bound (fixture: `mosaic-over-tracked-subject.json`): reads `center` and `size` from a timeline-anchored `points` data set (canvas space, matching the adjustment clip):

```json
{
  "id": "subject",
  "anchor": {"type": "timeline"},
  "kind": "points",
  "channels": ["center", "size"],
  "interpolation": "linear",
  "times": [0, 240000],
  "values": [0.25, 0.55, 0.2, 0.42, 0.75, 0.45, 0.2, 0.42]
}
```

```json
[
  {
    "shape": {
      "type": "ellipse",
      "center": {"mode": "data", "data": "subject", "channel": "center"},
      "size": {"mode": "data", "data": "subject", "channel": "size"}
    },
    "feather": {"mode": "constant", "value": 0.01}
  }
]
```

- Keyframe the mask's `center` and `size`, or `blocks` (fewer blocks obscure more).
