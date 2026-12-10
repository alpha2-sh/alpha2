# Color and lighting recipes

Color grading, directional lighting, gradient overlays, 3D LUT color maps, and camera or white flashes. See [Recipes](README.md) for fixture paths and minimum engine versions.

### Color adjustment chain

Tone, color, detail, vignette, and film grain in a single composition chain. Fixture: `colour-adjustment-chain.json`.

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

- `color-controls` grades in linear light: `exposure` (`0.25` stops), `contrast` (`1.2` about middle gray), `saturation` (`1.15`), `temperature` (`0.2`, warmer), `tint` (`-0.05`, less green).
- `shadows-highlights` lifts darks (`shadows: 0.35`) and pulls brights down (`highlights: -0.3`); `tonal_width: 0.5` keeps midtones mostly unchanged.
- `levels` (`output_black: 0.06`) lifts pure black to dark gray for a faded matte look.
- `sharpen` (`0.5`) runs before `film-grain` so grain is not sharpened.
- `vignette` (`amount: 0.35`, `radius: 0.85`, `softness: 0.5`) darkens corners gradually.
- `film-grain` runs last so the vignette does not scale it: `amount: 0.08`, `size: 1.5` project pixels, `response: 1.0` keeps grain in the midtones.
- Keyframe any parameter in composition time (e.g., `exposure` for a [flash](#flash) or `temperature` across a lighting change).

### Directional light

Two color grades (lit and shaded) blended across the frame with a radial gradient matte. Fixture: `directional-light.json`.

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

- `shade` (`exposure: -0.6`, `temperature: -0.15`) and `lit` (`exposure: 0.6`, `temperature: 0.3`) separate light and shadow by 1.2 stops with warm/cool contrast.
- `light` uses a `shapes` generator (rather than `fill`) so the radial gradient's `paint` can be keyframed. `key_mix` blends `lit` over `shade` through that matte.
- Keyframe the gradient's `center`, `radius`, or `key_mix`'s `opacity` to move or fade the light.

### Gradient overlay

A gradient blended over a clip and masked to the clip's own alpha. Fixture: `gradient-overlay.json`.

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

- `merge` blends `gradient` over `clip` with `overlay` at `opacity: 0.85`, preserving shading while tinting hue (`normal` paints flat, `multiply` darkens, `color` preserves exact luminance).
- `matte` (`mode: "alpha"`) clips the result to `clip`'s alpha so transparent corners stay clear.
- Keyframe the merge layer's `opacity`; for a moving gradient, use a `shapes` generator and keyframe its `paint` (see [Directional light](#directional-light)).

### Color map by LUT

Maps colors through a 3D LUT `.cube` file loaded as an effect resource (here, a 9-point BT.709 thermal ironbow palette). Fixture: `thermal-colour-map-by-lut.json` with `thermal-ironbow.cube`.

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

- Works with any `.cube` color grade registered as a `lut3d` resource.
- For a three-color approximation without a LUT file, use `gradient-map` with `shadows`, `midtones`, and `highlights`.
- Keyframe `strength` (`0` to `1`) to fade the LUT in or out.

### Flash

A brief burst of light, either as a camera flash (bright areas blow out first via `exposure`) or a uniform white flash (screened white fill).

By exposure (fixture: `flash-by-exposure.json`):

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

By screened white fill (fixture: `flash-by-screened-white.json`):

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

- Rises in 0.1 s (3 frames at 30 fps) and decays over 0.4 s with `cubic_bezier(0, 0, 0.58, 1)` (fast drop-off).
- `exposure: 2.5` blows out highlights while keeping deep shadows readable; `screen` at `0.8` retains 20% of the picture's contrast at peak.
- Keyframe the peak value and times; add `after: "repeat"` for a strobe.
