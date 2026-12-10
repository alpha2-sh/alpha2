# Recipes

Looks that are built from several built-in effects, composition nodes, masks and keyframes rather than from one effect of their own. Each section says what the recipe draws, gives the part of the project document that draws it, says why each value is what it is, and says what to keyframe to animate it. The look is defined by what established tools mean by its name; the values are a starting point, not a house style.

Every fragment is cut from a whole project in [`tests/cases/recipes/`](../tests/cases/recipes/), named in the section. Those projects draw generated pictures, so they need no media unless the section says so, and the engine's tests load each one and draw it with the CPU and the GPU renderer. Fragments are composition nodes (see [Effects and compositions](../schema/reference/project/effects.md)), clip fields ([Timeline, tracks and clips](../schema/reference/project/timeline.md)) or text styles ([Text](../schema/reference/project/text.md)); times are ticks, 120,000 to the second. Every effect and parameter named here is described in [the effects reference](../schema/reference/effects/effects.md).

Each section names the engine release a recipe needs. A host or engine of 0.10.0 refuses a document that uses a field or parameter added in 0.11.0, so a recipe marked 0.11.0 needs both the engine and the host at 0.11.0 or later.

| Recipe | Engine |
|---|---|
| [Colour adjustment chain](#colour-adjustment-chain) | 0.11.0; 0.10.0 without `shadows-highlights` and the grain's `response` |
| [Skin smoothing inside face ellipses](#skin-smoothing-inside-face-ellipses) | 0.11.0 |
| [Directional light](#directional-light) | 0.10.0 |
| [Gradient overlay](#gradient-overlay) | 0.10.0 |
| [In and out wipe](#in-and-out-wipe) | 0.10.0 |
| [Flash](#flash), [split screen](#split-screen), [colour map by LUT](#colour-map-by-lut), [swing and bounce](#swing-and-bounce) | 0.10.0 |
| [Glowing edges, sketch, comic](#glowing-edges-sketch-comic) | 0.10.0 |
| [Band offset](#band-offset) | 0.10.0 by displacement map; 0.11.0 by square wave |
| [Coloured outer glow and bloom](#coloured-outer-glow-and-bloom) | outer glow 0.10.0; bloom 0.11.0 |
| [Push, slide over, slide away, block dissolve, two-track fade](#push-slide-over-slide-away-block-dissolve-two-track-fade) | 0.10.0 |
| [Mosaic](#mosaic) | 0.10.0 |
| [Retimed split screen](#retimed-split-screen) | 0.11.0; 0.10.0 without the per-pane time maps |
| [Text staggers and waves](#text-staggers-and-waves) | linear stagger and typewriter box 0.10.0; the others 0.11.0 |
| [Caption shade and speaker label](#caption-shade-and-speaker-label) | 0.11.0 |

Every built-in named here has a CPU kernel, so each recipe draws on the CPU renderer as well as on the GPU. A runtime (WGSL) effect does not ([Runtime effects](runtime-effects.md)); a look that can be built from built-ins is better built from them.

## Colour adjustment chain

Exposure, contrast, saturation, white balance, tonal ranges, fade, sharpening, vignette and grain as one chain, in the order a photo editor applies its panels: tone and colour first, then detail, then the effects laid over the finished picture. Project: `colour-adjustment-chain.json`.

```json
{
  "id": "look",
  "nodes": [
    {"id": "clip", "op": {"type": "clip"}},
    {
      "id": "grade",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.color-controls",
          "version": 1,
          "params": {
            "exposure": {"mode": "constant", "value": {"type": "float", "value": 0.25}},
            "contrast": {"mode": "constant", "value": {"type": "float", "value": 1.2}},
            "saturation": {"mode": "constant", "value": {"type": "float", "value": 1.15}},
            "temperature": {"mode": "constant", "value": {"type": "float", "value": 0.2}},
            "tint": {"mode": "constant", "value": {"type": "float", "value": -0.05}}
          }
        }
      }
    },
    {
      "id": "tones",
      "op": {
        "type": "effect",
        "input": "grade",
        "effect": {
          "id": "alpha2.effect.shadows-highlights",
          "version": 1,
          "params": {
            "shadows": {"mode": "constant", "value": {"type": "float", "value": 0.35}},
            "highlights": {"mode": "constant", "value": {"type": "float", "value": -0.3}},
            "tonal_width": {"mode": "constant", "value": {"type": "float", "value": 0.5}}
          }
        }
      }
    },
    {
      "id": "fade",
      "op": {
        "type": "effect",
        "input": "tones",
        "effect": {
          "id": "alpha2.effect.levels",
          "version": 1,
          "params": {
            "output_black": {"mode": "constant", "value": {"type": "float", "value": 0.06}}
          }
        }
      }
    },
    {
      "id": "detail",
      "op": {
        "type": "effect",
        "input": "fade",
        "effect": {
          "id": "alpha2.effect.sharpen",
          "version": 1,
          "params": {"amount": {"mode": "constant", "value": {"type": "float", "value": 0.5}}}
        }
      }
    },
    {
      "id": "vignette",
      "op": {
        "type": "effect",
        "input": "detail",
        "effect": {
          "id": "alpha2.effect.vignette",
          "version": 1,
          "params": {
            "amount": {"mode": "constant", "value": {"type": "float", "value": 0.35}},
            "radius": {"mode": "constant", "value": {"type": "float", "value": 0.85}},
            "softness": {"mode": "constant", "value": {"type": "float", "value": 0.5}}
          }
        }
      }
    },
    {
      "id": "grain",
      "op": {
        "type": "effect",
        "input": "vignette",
        "effect": {
          "id": "alpha2.effect.film-grain",
          "version": 1,
          "params": {
            "amount": {"mode": "constant", "value": {"type": "float", "value": 0.08}},
            "size": {"mode": "constant", "value": {"type": "float", "value": 1.5}},
            "response": {"mode": "constant", "value": {"type": "float", "value": 1.0}}
          }
        }
      }
    }
  ],
  "output": "grain"
}
```

- `color-controls` grades in linear light. `exposure` 0.25 stops brightens a little; `contrast` 1.2 spreads the tones about middle gray by a fifth; `saturation` 1.15 adds colour without making skin and sky garish; `temperature` 0.2 warms by raising red and lowering blue a tenth of a stop each; `tint` -0.05 takes a trace of green out.
- `shadows-highlights` lifts the dark tones (`shadows` 0.35) and pulls the bright ones down (`highlights` -0.3), the usual recovery of detail at both ends; `tonal_width` 0.5 reaches the lower and upper halves of the luma range, so the midtones move little.
- `levels` with `output_black` 0.06 is the "fade" slider of photo apps: black becomes a dark gray, the matte look of faded film.
- `sharpen` 0.5 restores the edge contrast a grade softens; it comes before the grain so the grain is not sharpened.
- `vignette` `amount` 0.35 darkens the corners enough to lead the eye in without a visible ring; `radius` 0.85 puts the half-dark point 85 percent of the way to the corners and `softness` 0.5 makes the fall-off gradual.
- `film-grain` last, so the vignette does not scale it: `amount` 0.08 is a grain visible on a large screen, `size` 1.5 project pixels a fine one, and `response` 1 keeps it out of pure black and white, as grain in film sits in the midtones.

To key: any parameter, in composition time. Exposure keyed up over a few frames is a [flash](#flash); temperature keyed across a shot follows a change of light. On 0.10.0, leave out the `tones` node (connect `fade` to `grade`) and the grain's `response`.

## Skin smoothing inside face ellipses

The skin inside each face is smoothed and everything else, the eyes and lips inside the face included, stays as it is: the beauty filter of video apps. Three things decide where the smoothing shows: a colour range that keeps skin tones, an ellipse per face from a face data set, and `key_mix`, which puts the smoothed picture over the original through that matte. Project: `skin-smoothing-in-face-ellipses.json`; it reads a video file, which the engine's test lends a picture of a face for.

The faces are a `points` data set on the footage's own clock, with a centre and a size per face, as a face extractor writes them or as a host converts any face table it has:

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

- `surface-blur` is a bilateral blur: `radius` 0.012 of the picture height (about 13 pixels at 1080 lines) is the scale of pores and blemishes, not of features; `threshold` 0.3 lets neighbours that differ by less than about a third of the colour range blend, so skin grain smooths and the edge of an eye or a lip does not.
- `chroma-key` keyed on a skin tone makes skin transparent; `alpha-adjust` with `invert` turns that around, so the matte is opaque on skin. `threshold` 0.15 covers the spread of one person's skin under one light; `softness` 0.08 fades the matte at the edge of the range instead of cutting it. Only the matte's alpha is used, so `spill_suppression` is 0.
- `shape_mask` keeps that matte only inside the face ellipse. Both channels are read through the composition's `clip` node (`via: {"node": "clip"}`), so they follow the clip's source time whatever its speed, trim or time map; `measure: "extent"` reads the size as a width and height, so the ellipse keeps the face's size when the picture's aspect differs from the canvas's. `feather` 0.03 hides where the ellipse cuts across skin.
- `key_mix` replaces the clip by the smoothed picture where the matte is opaque.

To key: the strength, by keying `key_mix`'s `opacity` (0 to 1). More faces: one channel pair and one mask per face slot, all in the same `shape_mask` (at most 8).

## Directional light

A light falling from one side: the side it comes from brighter and warmer, the far side darker and cooler, blended across the frame by a radial gradient. There is no lighting effect to set; it is two grades of the clip mixed by a matte. Project: `directional-light.json`.

```json
{
  "id": "look",
  "nodes": [
    {"id": "clip", "op": {"type": "clip"}},
    {
      "id": "shade",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.color-controls",
          "version": 1,
          "params": {
            "exposure": {"mode": "constant", "value": {"type": "float", "value": -0.6}},
            "temperature": {"mode": "constant", "value": {"type": "float", "value": -0.15}}
          }
        }
      }
    },
    {
      "id": "lit",
      "op": {
        "type": "effect",
        "input": "clip",
        "effect": {
          "id": "alpha2.effect.color-controls",
          "version": 1,
          "params": {
            "exposure": {"mode": "constant", "value": {"type": "float", "value": 0.6}},
            "temperature": {"mode": "constant", "value": {"type": "float", "value": 0.3}}
          }
        }
      }
    },
    {
      "id": "light",
      "op": {
        "type": "generator",
        "generator": {
          "type": "shapes",
          "items": [
            {
              "type": "group",
              "items": [
                {
                  "type": "rectangle",
                  "center": {"mode": "constant", "value": {"x": 0.5, "y": 0.5}},
                  "size": {"mode": "constant", "value": {"x": 1.0, "y": 1.0}}
                },
                {
                  "type": "fill",
                  "paint": {
                    "mode": "keyframes",
                    "keyframes": [
                      {
                        "time": 0,
                        "value": {
                          "type": "radial_gradient",
                          "center": {"x": 0.9, "y": 0.1},
                          "radius": 0.9,
                          "stops": [
                            {"offset": 0.0, "color": "#ffffff"},
                            {"offset": 1.0, "color": "#ffffff00"}
                          ]
                        },
                        "interpolation": {"type": "linear"}
                      },
                      {
                        "time": 240000,
                        "value": {
                          "type": "radial_gradient",
                          "center": {"x": 0.7, "y": 0.1},
                          "radius": 0.9,
                          "stops": [
                            {"offset": 0.0, "color": "#ffffff"},
                            {"offset": 1.0, "color": "#ffffff00"}
                          ]
                        },
                        "interpolation": {"type": "linear"}
                      }
                    ]
                  }
                }
              ]
            }
          ]
        }
      }
    },
    {"id": "out", "op": {"type": "key_mix", "backdrop": "shade", "input": "lit", "mask": "light"}}
  ],
  "output": "out"
}
```

- `shade` and `lit` grade the same clip 1.2 stops apart (-0.6 and +0.6), the difference between a side in shadow and a side in light on an overcast day; the warm and cool temperatures (0.3 and -0.15) are sunlight against skylight.
- The matte is a shapes generator covering the frame with a radial gradient from opaque white at the light to transparent at 0.9 of the shorter side, so `key_mix` shows `lit` near the light and `shade` far from it. A shapes generator rather than a fill generator, because a fill never changes over time and a shape's paint can be keyframed.

To key: the gradient's `center` (here it moves left along the top from the upper right corner over two seconds), its `radius`, or `key_mix`'s `opacity` to fade the light in.

## Gradient overlay

A gradient laid over a clip's picture with a blend mode and kept inside the clip's own shape, as a layer style's gradient overlay is. Project: `gradient-overlay.json`, a logo with transparent corners over a dark backdrop.

```json
{
  "id": "overlay",
  "output": "out",
  "nodes": [
    {"id": "clip", "op": {"type": "clip"}},
    {
      "id": "gradient",
      "op": {
        "type": "generator",
        "generator": {
          "type": "fill",
          "paint": {
            "type": "linear_gradient",
            "start": {"x": 0.3, "y": 0.2},
            "end": {"x": 0.7, "y": 0.8},
            "stops": [{"offset": 0.0, "color": "#ff3c78"}, {"offset": 1.0, "color": "#ffc828"}]
          }
        }
      }
    },
    {
      "id": "blend",
      "op": {
        "type": "merge",
        "layers": [
          {"input": "clip"},
          {
            "input": "gradient",
            "blend_mode": "overlay",
            "opacity": {"mode": "constant", "value": 0.85}
          }
        ]
      }
    },
    {"id": "out", "op": {"type": "matte", "input": "blend", "matte": "clip", "mode": "alpha"}}
  ]
}
```

- `merge` puts the gradient over the clip with `overlay`, which keeps the logo's own shading and takes the gradient's hue; `normal` would paint the gradient flat, `multiply` would darken, `color` would keep the logo's luminance exactly. `opacity` 0.85 lets a little of the logo's own colour through.
- `matte` in `alpha` mode keeps the result only where the clip is opaque. Without it the gradient would also cover the transparent corners, since a blend over transparency shows the layer as it is.

To key: the merge layer's `opacity`; for a moving gradient, draw it with a shapes generator (as in [directional light](#directional-light)) and key its paint.

## In and out wipe

A shot that wipes in from the left and later wipes out to the right over the shot beneath it, with a soft edge. Two ways: an animated rectangle in the clip's `masks`, or a `transition` node inside the clip's composition with keyed `progress`.

By mask (project `wipe-in-and-out-by-mask.json`), on the upper clip:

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

The rectangle's left edge stays at 0 while it grows to the full width (centre at half the width), holds, then its left edge moves to the right while it shrinks. Mask keyframes are in timeline time. The height 1.2 puts the top and bottom edges, which `feather` would soften too, outside the picture; `feather` 0.02 of the shorter side is a soft but readable edge.

By transition node (project `wipe-in-and-out-by-transition-node.json`), between a transparent picture and the clip:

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

`gradient-wipe` defaults to a straight edge travelling left to right (`pattern` `linear`, `angle` 0); `softness` 0.1 is the width of the blend as a fraction of the wipe. Progress 0 to 1 wipes in. For the way out, progress runs back to 0 with `reversed` switched on at that moment, so the edge keeps travelling right instead of retreating; a `bool` keyframe holds, so it switches exactly there, where both settings show the whole clip. Effect keyframes are in composition time. Any transition built in works the same way, so `circle-open`, `shape-wipe` or `gradient-wipe`'s radial pattern give other in and out shapes.

To key: what is keyed here. Either way the shot needs no transition on the timeline and keeps its own motion and effects.

## Flash

A frame-long burst of light. Two meanings: a camera flash, where the bright parts blow out first (keyed exposure), and a white flash, where the whole picture is lifted toward white evenly (a white fill screened over it).

By exposure (project `flash-by-exposure.json`):

```json
{
  "id": "flash",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.color-controls",
      "version": 1,
      "params": {
        "exposure": {
          "mode": "keyframes",
          "keyframes": [
            {
              "time": 108000,
              "value": {"type": "float", "value": 0.0},
              "interpolation": {"type": "linear"}
            },
            {
              "time": 120000,
              "value": {"type": "float", "value": 2.5},
              "interpolation": {
                "type": "cubic_bezier",
                "x1": 0.0,
                "y1": 0.0,
                "x2": 0.58,
                "y2": 1.0
              }
            },
            {
              "time": 168000,
              "value": {"type": "float", "value": 0.0},
              "interpolation": {"type": "linear"}
            }
          ]
        }
      }
    }
  }
}
```

By a screened white fill (project `flash-by-screened-white.json`):

```json
{"id": "white", "op": {"type": "generator", "generator": {"type": "fill", "paint": "#ffffff"}}}
```

```json
{
  "id": "flash",
  "op": {
    "type": "merge",
    "layers": [
      {"input": "clip"},
      {
        "input": "white",
        "blend_mode": "screen",
        "opacity": {
          "mode": "keyframes",
          "keyframes": [
            {"time": 108000, "value": 0.0, "interpolation": {"type": "linear"}},
            {
              "time": 120000,
              "value": 0.8,
              "interpolation": {
                "type": "cubic_bezier",
                "x1": 0.0,
                "y1": 0.0,
                "x2": 0.58,
                "y2": 1.0
              }
            },
            {"time": 168000, "value": 0.0, "interpolation": {"type": "linear"}}
          ]
        }
      }
    ]
  }
}
```

The rise takes 0.1 s (3 frames at 30 fps) and the fall 0.4 s, starting fast (`cubic_bezier` 0, 0, 0.58, 1): a light that comes on at once and fades, as a flash looks. 2.5 stops leaves only the darkest tones readable; `screen` at 0.8 keeps a fifth of the picture's contrast at the peak. To key: the peak value and the times; `after: "repeat"` on the keyframes makes a strobe.

## Split screen

The clip repeated in a two-by-two grid, each copy at half size, the split screen of video apps. Project: `split-screen-four-way.json`.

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

`tile` centres one copy on the frame's centre, so with 2 by 2 tiles the copies would meet off-centre; `offset` 0.25 by 0.25 moves the grid by half a copy, so the seams fall on the centre lines. `tiles` 3 by 3 with no offset gives nine copies, one in the middle; a non-square count such as 2 by 1 squeezes each copy, so for two panes side by side use the per-pane construction of the [retimed split screen](#retimed-split-screen). To key: `offset`, for copies that slide.

## Colour map by LUT

Each colour replaced by a palette chosen by its brightness, here the ironbow palette of thermal cameras (black, deep blue, magenta, red, amber, white). The palette is a 3D LUT in a `.cube` file, an effect resource the host loads. Project: `thermal-colour-map-by-lut.json` and the LUT `thermal-ironbow.cube` beside it, a 9-point table built from BT.709 luma.

```json
[{"id": "ironbow", "kind": "lut3d", "locator": "thermal-ironbow.cube"}]
```

```json
{
  "id": "thermal",
  "op": {
    "type": "effect",
    "input": "clip",
    "effect": {
      "id": "alpha2.effect.lut-3d",
      "version": 1,
      "params": {},
      "resources": {"lut": "ironbow"}
    }
  }
}
```

Any colour grade exported as a `.cube` file is used the same way. A three-colour approximation needs no file: `gradient-map` with `shadows`, `midtones` and `highlights`. To key: `strength` (0 to 1), to fade the map in.

## Swing and bounce

A sign swinging from its top, and a ball bouncing, made with the clip's own transform keyframes. Project: `swing-and-bounce.json`, two clips of generated pictures over a backdrop.

The sign's `visual`:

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

`anchor` (0.5, 0) is the top centre of the picture, where the sign's cord starts, and `position` puts that point on the canvas, so the rotation turns about the cord's end. 12 degrees each way over 0.6 s with an ease-in-out on each half is a pendulum's swing: fastest at the bottom, still at each end. `after: "ping_pong"` swings it back and forth for as long as the clip lasts.

The ball's `visual`:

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

A falling body covers distance with the square of time, so the fall uses a quadratic ease-in (`cubic_bezier` 0.11, 0, 0.5, 0) and the rise the matching ease-out; the turn at the floor is sharp and the one at the top smooth, which is what reads as a bounce. `after: "repeat"` keeps it bouncing. To key: the heights and times per bounce, with smaller heights and shorter times for a bounce that dies away.

## Glowing edges, sketch, comic

Three stylized looks from `edge-detect`, `posterize`, `halftone` and blend modes. The edges come from the picture's own contrast, so they depend on the footage: busy textures give more lines than flat areas.

Glowing edges (project `glowing-edges.json`), bright coloured outlines on black that glow:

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

`width` 0.002 of the height (about 2 pixels at 1080 lines) gives thin lines, `strength` 3 makes faint edges bright and `colored` keeps each edge in the colours that meet there. The `glow` threshold 0.25 lets every line add to the glow, and `radius` 0.015 spreads it well past the lines.

Pencil sketch (project `pencil-sketch.json`), dark lines on paper over light shading:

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

Edges of the black and white picture, inverted to dark lines on white; `strength` 2.5 and `width` 0.0015 give the line weight of a pencil. The shading is the same gray picture with `output_black` 0.55, so the darkest tone is a light pencil gray, and `multiply` draws the lines over it.

Comic (project `comic.json`), flat colours, a halftone dot texture and solid ink outlines:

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

`posterize` 5 levels flattens each channel into bands; `saturation` 1.4 gives printed colours. The halftone of the flat picture multiplied at 0.25 adds a dot texture without darkening much. The inverted edges are cut by `threshold` 0.6 into solid black lines, which `multiply` lays over everything.

To key: line `strength`, glow `intensity` and the merge layers' `opacity`, to bring a look in over a shot.

## Band offset

Horizontal bands of the picture pushed sideways while the rest stays, the refracted or glitched look of a picture seen through a slatted screen.

By displacement map (project `band-offset-by-displacement-map.json`): a shapes generator draws the bands, red ones and black ones on transparency, and `displacement-map` moves the picture by the map's red channel:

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

A map value of 0.5 moves nothing and a transparent map area moves nothing, so only the bands move: red (1) moves the picture left by `amount_x`, black (0) right by the same. `amount_x` 0.04 of the picture height is a clear offset that keeps the bands' content recognizable; `amount_y` 0 keeps them level, since the default would also move them vertically. The bands' group moves down a quarter of the frame a second and repeats, so they drift through the picture.

By square wave (project `band-offset-by-square-wave.json`), alternating bands with no still part between them:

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

With `angle` 90 the wave travels up the frame and shifts pixels sideways; `wave` 1 is `square`, so each half wavelength (an eighth of the height here) moves as one band, alternately left and right by `amplitude` 0.03. `speed` 0.5 moves the bands up by half a wavelength a second.

To key: `amount_x` or `amplitude` to bring the offset in, and the band shapes or `phase` to move them.

## Coloured outer glow and bloom

Two different glows. An outer glow is a soft halo of one colour around the shape of a clip, following its alpha, as a layer style's outer glow is. Bloom is light spilling from the bright parts of the picture, following its brightness.

Coloured outer glow (project `coloured-outer-glow.json`, a logo with transparent corners): a drop shadow that is not moved.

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

`distance` 0 centres the halo on the shape (its `angle` then does nothing); `softness` 0.04 of the shorter side spreads it; `opacity` 1 with a saturated cyan makes a strong glow. `glow` would not do this: it is a bright pass, which brightens whatever is above its threshold and adds nothing around a dark shape.

Bloom (project `bloom.json`):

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

`threshold` 0.75 picks the sun and the brightest sky; `knee` 0.3 fades the glow in over the brightness from 0.6 to 0.9, so it does not start at a hard edge in a gradient; `intensity` 2 and `radius` 0.05 make a broad, visible spill; `color` gives it a warm tint. On 0.10.0, leave out `knee` and `color`: the threshold is then hard and the glow takes the picture's own colours.

To key: `opacity` (outer glow) and `intensity` (bloom), for a glow that pulses or comes in.

## Push, slide over, slide away, block dissolve, two-track fade

Timeline transitions between two overlapping clips of one track. The incoming clip starts before the outgoing one ends, and the transition spans the overlap. The projects (`push-left.json`, `slide-over-left.json`, `slide-away-left.json`, `block-dissolve.json`) differ only in the transition's `effect`; a push:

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

The effect of each:

| Look | `effect` | Parameters |
|---|---|---|
| Push: both pictures move together, the incoming one pushing the outgoing one out | `alpha2.transition.directional` | `direction` [1, 0] brings the incoming picture in from the right (x points right and y up; only the signs count) |
| Slide over: the incoming picture slides in over the outgoing one, which stays | `alpha2.transition.cover` | `direction` 0 (`left`): enters from the right edge, moving left |
| Slide away: the outgoing picture slides off, uncovering the incoming one, which stays | `alpha2.transition.uncover` | `direction` 0 (`left`): leaves through the left edge |
| Block dissolve: the frame switches block by block in a fixed random order | `alpha2.transition.block-dissolve` | `block_size` 0.05: 20 blocks across and 20 down, large enough to read as blocks |

The `easing` (CSS `ease-in-out`) starts and ends a push or slide gently, as a camera move would; use `linear` for a dissolve.

A transition draws both clips as they are at each moment, so it suits clips that keep their own motion. When the incoming clip should simply fade in over an outgoing one that stays fully opaque, put the incoming clip on the track above and key its opacity (project `fade-in-over-opaque-shot.json`):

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

Unlike the `fade` transition, which mixes the two pictures, this never shows the backdrop through a half-faded outgoing clip, and each clip keeps its masks, blend mode and effects. To key: the opacity's times and easing.

## Mosaic

A region of the frame turned to coarse blocks, over a face or a number plate, following it as it moves. An adjustment clip on the top track applies `pixelate` to everything beneath it, and its masks say where.

Keyed (project `mosaic-over-moving-subject.json`):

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

`blocks` 24 across the frame makes a face a few blocks wide at common framings, unrecognizable while the scene stays readable; the ellipse is somewhat larger than the subject so its edge does not reveal the outline, and `feather` 0.01 softens the ellipse just enough not to look cut out. `invert: true` on the mask blurs everything but the region instead. `gaussian-blur` in place of `pixelate` gives a blurred region.

Bound to data (project `mosaic-over-tracked-subject.json`): the same clip with the mask's centre and size read from a `points` data set on the timeline's clock, which a host fills from its own tracking or face table; points on the timeline's clock are canvas positions, which is the adjustment clip's space.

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

To key: the mask's `center` and `size` as above, or `blocks` (fewer blocks hide more).

## Retimed split screen

Two panes side by side, each showing a source on its own clock, and the whole split screen retimed as one: here the right pane plays at half speed, and the clip showing the split screen ramps from half speed to faster than real time. Project: `retimed-split-screen.json`.

The split screen is a composition shown as a source, so a clip can play it and give it a time map:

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

The clip's curve plays the first second at half speed (source time 0.5 s at timeline time 1 s) and catches up by its end. Each pane reads its source through a `media` node, moved to its half of the frame and cut to it; the right pane's node has a time map of its own:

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

The node's map runs its source at half the composition's speed; the left pane has none and plays at the composition's speed. Moving the picture by a quarter of the frame and keeping the half the pane covers shows the middle half of the source, the usual crop of a split screen. A `merge` of both panes and a thin white divider makes the frame. Data bound through a pane's `media` node follows that node's time map, so a mask on a face in one pane stays on it. On 0.10.0, leave out the node's `time_map`; the whole retime works there.

To key: the clip's curve (a speed ramp of the whole), each node's curve (a pane's own speed, freeze or reverse), and the transforms, for panes that slide in.

## Text staggers and waves

Per-letter animation of a text generator (or a caption style) by animators. Each project is one text over a backdrop.

**Linear stagger** (project `text-linear-stagger.json`): letters rise and fade in one after another, each over the same time.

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

A Range selector in `index` units with a `ramp_up` shape selects every letter from its own start onward, and the animator hides selected letters and moves them down by 0.6 of the font size. For letter `i` to start at `i * stagger` and arrive `duration` later, set `end` to `duration / stagger` letters and key `offset` linearly from `0.5 - end` at time 0, one letter per `stagger`. Here the stagger is 0.08 s and the duration 0.32 s, so `end` is 4 and the offset climbs 12.5 letters a second: a lively but readable pace.

**Eased stagger** (project `text-eased-stagger.json`): the same sweep, with each letter eased on its own and overshooting before it settles. The selector adds:

```json
{"type": "cubic_bezier", "x1": 0.36, "y1": 0.0, "x2": 0.66, "y2": -0.56}
```

`easing` shapes each letter's selection. The selection falls from 1 to 0 as the letter arrives, so this CSS ease-in-back read backwards is an ease-out-back arrival: the letter rises past its place and drops back. An ease applied to the offset's keyframes instead would ease the sweep across the text, not each letter.

**From the centre** (project `text-from-the-centre.json`): letters pop in from the middle outward.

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

`order: "from_center"` gives the two middle letters the first rank and counts outward, and the range runs over ranks. `from_edges`, `reverse` and `random` (with `seed`) order the same sweep otherwise. Scale 0 with opacity 0 makes each letter grow from its centre.

**Alternating tilt** (project `text-alternating-tilt.json`): every other letter tilted one way and raised, the rest the other way and lowered.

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

Two `nth` selectors with `step` 2 and offsets 0 and 1 pick alternate letters, counted without spaces so the pattern does not jump at a word break. 10 degrees and 0.06 of the font size are a playful tilt that keeps the word legible.

**Travelling wave** (project `text-travelling-wave.json`): a wave of raised, coloured letters running along the text.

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

The `wave` selector rises and falls once every `wavelength` 8 letters; `phase` keyed with `after: "linear"` keeps increasing, 1.5 cycles a second, so the wave travels toward the end of the text. The selection scales the offset (0.4 of the font size up) and mixes the fill toward amber. `min` below 0 would also push the troughs down.

**Typewriter box** (project `text-typewriter-box.json`): letters typed one at a time, with a box that grows behind the typed part.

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

A Range selector from `start` to the end of the text hides the letters it selects; `start` climbs from 0 to 23 (the length of the text) in `steps` of one letter, so each letter appears whole, 15 a second. `extent: "revealed"` makes the box span only the letters shown.

**Line boxes rising** (project `text-line-boxes-rising.json`): lines rise in one after another, each carrying its own box.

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

`follow: "units"` cuts the background where the motion of the characters differs and moves each piece with its characters, so each line's box rises and fades with its line; by default boxes stay where the layout puts them. The selector counts `lines`, and the ease-in-out easing gives each line its own soft start and stop.

To key: the offset sweep's times set the pace; a selector's `amount` scales everything it does, so keying it from 1 to 0 settles any of these looks.

## Caption shade and speaker label

**Caption shade** (project `caption-shade-to-the-frame-edge.json`): a shade behind the caption lines that runs to the left, right and bottom edges of the frame and fades out upward, so white captions read over any picture without a visible box.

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

`extent: "block"` makes one box over all the lines, so one line or two get one shade. `bleed` runs its left, right and bottom edges on to the frame's edges. The gradient's positions are in the box, top to bottom: transparent at the top, 60 percent black by 0.45 of the way and 80 percent at the frame's edge. The padding of 0.8 of the font size above the text gives the fade room to start well above the first line.

**Speaker label** (project `caption-speaker-label.json`): the speaker's name on a line of its own above the caption, in a yellow pill, only when the speaker changes.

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

Cues name their speaker:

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

`when: "change"` labels a cue only when its speaker differs from the previous cue's, as a script names a speaker; `placement: "line"` puts the label above the text. The label's own style gives it dark bold text on a rounded yellow box, and `shadows: []` keeps the caption's drop shadow off the label.

To key: neither has keyframes of its own; the caption style's values take keyframes in each cue's time.
