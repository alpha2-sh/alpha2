# Recipes

Looks built from built-in effects, composition nodes, masks, and keyframes rather than a single dedicated effect.

- Every fragment comes from a complete project in [`tests/cases/recipes/`](../../tests/cases/recipes/). Each fixture draws generated pictures (unless noted) and is tested on both the CPU and GPU renderers.
- Every built-in effect used here has a CPU kernel, so every recipe runs on both renderers. Runtime WGSL effects run on the GPU only (see [Runtime effects](../runtime-effects.md)).
- Times are in ticks (`120,000` per second).
- Reference docs: [Effects and compositions](../../schema/reference/project/effects.md), [Timeline, tracks and clips](../../schema/reference/project/timeline.md), [Text](../../schema/reference/project/text.md), [Built-in effects](../../schema/reference/effects/effects.md).
- A `0.11.0` minimum engine version means both the engine and host must be `0.11.0` or later; `0.10.0` refuses fields or parameters added in `0.11.0`.

## Index

| Recipe | File | Effects / Nodes | Fixture | Min engine |
| --- | --- | --- | --- | --- |
| [Color adjustment chain](color-and-lighting.md#color-adjustment-chain) | `color-and-lighting.md` | `color-controls`, `shadows-highlights`, `levels`, `sharpen`, `vignette`, `film-grain` | `colour-adjustment-chain.json` | 0.11.0 (0.10.0 without `shadows-highlights` and grain `response`) |
| [Directional light](color-and-lighting.md#directional-light) | `color-and-lighting.md` | `color-controls`, `shapes` generator, `key_mix` | `directional-light.json` | 0.10.0 |
| [Gradient overlay](color-and-lighting.md#gradient-overlay) | `color-and-lighting.md` | `fill` generator, `merge` (`overlay`), `matte` (`alpha`) | `gradient-overlay.json` | 0.10.0 |
| [Color map by LUT](color-and-lighting.md#color-map-by-lut) | `color-and-lighting.md` | `lut-3d`, `lut3d` resource | `thermal-colour-map-by-lut.json` | 0.10.0 |
| [Flash](color-and-lighting.md#flash) | `color-and-lighting.md` | `color-controls` (`exposure`) or `fill` + `merge` (`screen`) | `flash-by-exposure.json`, `flash-by-screened-white.json` | 0.10.0 |
| [Skin smoothing inside face ellipses](stylize-and-blur.md#skin-smoothing-inside-face-ellipses) | `stylize-and-blur.md` | `surface-blur`, `chroma-key`, `alpha-adjust`, `shape_mask`, `key_mix`, `points` data | `skin-smoothing-in-face-ellipses.json` | 0.11.0 |
| [Glowing edges](stylize-and-blur.md#glowing-edges) | `stylize-and-blur.md` | `edge-detect`, `glow` | `glowing-edges.json` | 0.10.0 |
| [Pencil sketch](stylize-and-blur.md#pencil-sketch) | `stylize-and-blur.md` | `black-and-white`, `edge-detect`, `levels`, `merge` (`multiply`) | `pencil-sketch.json` | 0.10.0 |
| [Comic](stylize-and-blur.md#comic) | `stylize-and-blur.md` | `posterize`, `color-controls`, `halftone`, `edge-detect`, `threshold`, `merge` (`multiply`) | `comic.json` | 0.10.0 |
| [Band offset](stylize-and-blur.md#band-offset) | `stylize-and-blur.md` | `shapes` + `displacement-map` or `wave-warp` (`square`) | `band-offset-by-displacement-map.json`, `band-offset-by-square-wave.json` | 0.10.0 (displacement map); 0.11.0 (square wave) |
| [Colored outer glow](stylize-and-blur.md#colored-outer-glow) | `stylize-and-blur.md` | `drop-shadow` (`distance: 0`) | `coloured-outer-glow.json` | 0.10.0 |
| [Bloom](stylize-and-blur.md#bloom) | `stylize-and-blur.md` | `glow` (`knee`, `color`) | `bloom.json` | 0.11.0 (0.10.0 without `knee` and `color`) |
| [Mosaic](stylize-and-blur.md#mosaic) | `stylize-and-blur.md` | `adjustment` source, `pixelate`, `masks` (keyed or `points` data) | `mosaic-over-moving-subject.json`, `mosaic-over-tracked-subject.json` | 0.10.0 |
| [In and out wipe](transitions-and-motion.md#in-and-out-wipe) | `transitions-and-motion.md` | Clip `masks` or `transition` node (`gradient-wipe`) | `wipe-in-and-out-by-mask.json`, `wipe-in-and-out-by-transition-node.json` | 0.10.0 |
| [Push, slide over, slide away, and block dissolve](transitions-and-motion.md#push-slide-over-slide-away-and-block-dissolve) | `transitions-and-motion.md` | Timeline `transitions`: `directional`, `cover`, `uncover`, `block-dissolve` | `push-left.json`, `slide-over-left.json`, `slide-away-left.json`, `block-dissolve.json` | 0.10.0 |
| [Two-track fade](transitions-and-motion.md#two-track-fade) | `transitions-and-motion.md` | Two tracks, keyed `visual.opacity` | `fade-in-over-opaque-shot.json` | 0.10.0 |
| [Swing](transitions-and-motion.md#swing) | `transitions-and-motion.md` | `visual.anchor`, `visual.rotation_degrees` (`ping_pong`) | `swing-and-bounce.json` | 0.10.0 |
| [Bounce](transitions-and-motion.md#bounce) | `transitions-and-motion.md` | `visual.position` (`cubic_bezier`, `repeat`) | `swing-and-bounce.json` | 0.10.0 |
| [Split screen](transitions-and-motion.md#split-screen) | `transitions-and-motion.md` | `tile` | `split-screen-four-way.json` | 0.10.0 |
| [Retimed split screen](transitions-and-motion.md#retimed-split-screen) | `transitions-and-motion.md` | `composition` source, `time_map`, `media`, `transform`, `shape_mask`, `merge` | `retimed-split-screen.json` | 0.11.0 (0.10.0 without per-pane `time_map`) |
| [Linear stagger](text-and-captions.md#linear-stagger) | `text-and-captions.md` | Text `range` selector (`ramp_up`) | `text-linear-stagger.json` | 0.10.0 |
| [Eased stagger](text-and-captions.md#eased-stagger) | `text-and-captions.md` | Text `range` selector with `easing` | `text-eased-stagger.json` | 0.11.0 |
| [From the center](text-and-captions.md#from-the-center) | `text-and-captions.md` | Text `range` selector (`order: "from_center"`) | `text-from-the-centre.json` | 0.11.0 |
| [Alternating tilt](text-and-captions.md#alternating-tilt) | `text-and-captions.md` | Text `nth` selectors (`step: 2`) | `text-alternating-tilt.json` | 0.11.0 |
| [Traveling wave](text-and-captions.md#traveling-wave) | `text-and-captions.md` | Text `wave` selector (`phase`, `after: "linear"`) | `text-travelling-wave.json` | 0.11.0 |
| [Typewriter box](text-and-captions.md#typewriter-box) | `text-and-captions.md` | Text `range` selector (`steps`), `background` (`extent: "revealed"`) | `text-typewriter-box.json` | 0.10.0 |
| [Line boxes rising](text-and-captions.md#line-boxes-rising) | `text-and-captions.md` | Text `range` selector (`based_on: "lines"`), `background` (`follow: "units"`) | `text-line-boxes-rising.json` | 0.11.0 |
| [Caption shade](text-and-captions.md#caption-shade) | `text-and-captions.md` | Caption `background` (`linear_gradient`, `extent: "block"`, `bleed`) | `caption-shade-to-the-frame-edge.json` | 0.11.0 |
| [Speaker label](text-and-captions.md#speaker-label) | `text-and-captions.md` | Caption speaker label (`placement: "line"`, `when: "change"`) | `caption-speaker-label.json` | 0.11.0 |
| [Portrait background blur and replacement](plugins.md#portrait-background-blur-and-replacement) | `plugins.md` | `alpha2.matte` derived MP4, clip `matte` (`luma`), `matte-choker`, `gaussian-blur` | `portrait-background-blur.json` | 0.11.0 |
| [Dynamic object callout and mosaic](plugins.md#dynamic-object-callout-and-mosaic) | `plugins.md` | `alpha2.object` (`track`/`detect`), `pixelate`, `shape_mask`, `drop-shadow`, `via: {node}`, `measure: "extent"` | `object-callout-mosaic.json` | 0.11.0 |
| [Denoised dialogue workflow](plugins.md#denoised-dialogue-workflow) | `plugins.md` | `alpha2.denoise` (`high`/`fast`) derived WAV, `audio.muted` | `denoised-dialogue.json` | 0.11.0 |
