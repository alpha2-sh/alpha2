# Schemas

Generated files; do not edit them by hand.

- `project.v1.schema.json`: the JSON Schema (draft 2020-12) of the project document, derived from `alpha2-model` with its `schema` feature.
- `project-limits.v1.json`: the document limits (`MAX_TRACKS` and the rest), which the TypeScript constants and those in the Python package's generated types are generated from.
- `easing-presets.v1.json`: every named easing (`linear`, the CSS curves, `step-start`, `step-end`, and the `ease-in-`, `ease-out-` and `ease-in-out-` form of ten families) as the easing object it stands for, from `alpha2_model::easing_presets::named`. `EASING_PRESETS` in the TypeScript and Python packages is generated from it.
- `plugin-manifest.v1.json`: the JSON Schema of a plugin manifest, derived from `alpha2-engine` with its `schema` feature. `PluginManifest::from_json` checks the rest: the id against the descriptor's, the semantic version, the descriptor's own rules, repeated targets or resource names, the slot count, pinned names under a directory slot and the pinned total.
- `compose.v1.schema.json`: the JSON Schema of the compose spec, derived from `alpha2-compose` with its `schema` feature. The model types it embeds are stated as in the project schema; the Python package's `compose_types.py` is generated from it.
- `compose-core.v1.schema.json`: the compose spec without its engine-level nodes (`raw`, `layout`), self-contained, for whoever writes specs (a person or a model) rather than a program that needs every node.
- `effects.v1.json`: the catalog of built-in effects, transitions and generators, in the lists `effects`, `transitions` and `generators` (id, version, kind, inputs, resources, and each parameter's type, range, step and default), from `alpha2-render`'s `builtin_catalog`. `alpha2-model` validates effect invocations against a copy of it (`crates/model/src/builtin-effects.json`), and `packages/js/alpha2/src/generated/builtin-effects.ts` is generated from it.

Regenerate them, `packages/js/alpha2/src/generated/`, and the Python package's generated types with

```sh
npm run generate:schema
```

`scripts/check-schema-fresh.sh` (run in CI) fails when any of them differs from what the Rust crates generate.

The project schema describes shape: JSON types, required fields, enumerated and tagged values, the rejection of unknown fields, and the count limit of every list (`maxItems`, and `maxProperties` for an effect node's `inputs`). A document it rejects is never a valid project. One it accepts may still be invalid: value ranges, references between items, keyframe order, transition coverage, and what a composition's `time_offset` nodes may read and draw again are checked by `Project::validate` and by `validateProject` in `alpha2/project`.

What a keyframe's `interpolation`, a value's `before` and `after`, and the `split` and `path` modes mean is in [Keyframes and curves](../docs/animation.md).

Motion blur is two fields of the project document. `settings.shutter` is the part of each frame during which motion is recorded: `angle_degrees` (360 is one frame; default 180), `phase_degrees` (where the open interval starts from the frame time; default -90, which centres the default angle on it) and `samples` (a power of two from 2 to 64; default 16). A clip on a video track or a composition `transform` node with `motion_blur: true` is drawn as the average of its transform's placements (position, scale, rotation with what `orient` adds, opacity) at the midpoints of equal parts of that interval, in the project's blend space; the picture placed is the one at the frame time, so motion inside it (video content, shape and text animation, effect parameters) is not blurred. Each placement is the keyframed value at its own time, which lies between frames, so a `steps` or `hold` segment jumps at its tick inside the interval. A layer that does not move during the interval is drawn as without the flag, byte for byte. A moving layer is averaged from the smallest power of two of samples that is at least the distance in project pixels its fastest corner travels over the interval, at least 2 and at most `samples`, so the count does not depend on the render size. A transform node's interval is one project frame of composition time. The samples are added in one pass and the sum is stored once, so a renderer that stores 8 bits between passes draws the blurred layer within a code of one that stores half floats; where the layer's faint edges then meet what is under it, an 8-bit renderer stays within 10 codes of a half-float one and differs between devices, as with any soft edge it stores. The cost is the samples: each one filters the picture as an unblurred layer does, so a layer shown much smaller than its picture pays its many filter taps once per sample on either renderer, and on the CPU renderer a 1080p layer costs a few milliseconds per sample (a fast full-frame turn at 64 samples took about a third of a second a frame on 24 threads).
