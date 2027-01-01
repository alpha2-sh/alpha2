# Schemas

Generated files; do not edit them by hand.

- `project.v1.schema.json`: the JSON Schema (draft 2020-12) of the project document, derived from `alpha2-model` with its `schema` feature.
- `project-limits.v1.json`: the document limits (`MAX_TRACKS` and the rest), which the TypeScript constants and those in the Python package's generated types are generated from.
- `easing-presets.v1.json`: every named easing (`linear`, the CSS curves, `step-start`, `step-end`, and the `ease-in-`, `ease-out-` and `ease-in-out-` form of ten families) as the easing object it stands for, from `alpha2_model::easing_presets::named`. `EASING_PRESETS` in the TypeScript and Python packages is generated from it.
- `plugin-manifest.v1.json`: the JSON Schema of a plugin manifest, derived from `alpha2-engine` with its `schema` feature. `PluginManifest::from_json` checks the rest: the id against the descriptor's, the semantic version, the descriptor's own rules, repeated targets or resource names, the slot count, pinned names under a directory slot and the pinned total.
- `compose.v1.schema.json`: the JSON Schema of the compose spec, derived from `alpha2-compose` with its `schema` feature. The model types it embeds are stated as in the project schema; the Python package's `compose_types.py` is generated from it.
- `compose-core.v1.schema.json`: the compose spec without its engine-level nodes (`raw`, `layout`), self-contained, for whoever writes specs (a person or a model) rather than a program that needs every node.
- `effects.v1.json`: the catalog of built-in effects, transitions and generators, in the lists `effects`, `transitions` and `generators` (id, version, kind, inputs, resources, a description of what it draws, and each parameter's type, range, step, default and description), from `alpha2-render`'s `builtin_catalog`. `alpha2-model` validates effect invocations against a copy of it (`crates/model/src/builtin-effects.json`), and `packages/js/alpha2/src/generated/builtin-effects.ts` is generated from it.
- `diagnostics.v1.schema.json`: the JSON Schema of a diagnostics report, the answer of `diagnose` on every surface (`document`, `valid`, `diagnostics`, `omitted`, and `text`, `fixed` and `applied` when asked for), derived from `alpha2-diagnose` with its `schema` feature.
- `diagnostic-codes.v1.json`: every code a diagnostic can carry, by name, with its `severity`, its `level` (1 a fact the rules state, 2 a heuristic, 3 a reviewer's finding) and a one-sentence `summary`. A consumer switches on `code`; messages, help and the text rendering are not a contract. A diagnostic's `reference` names a definition of the schema reference, looked up as [`reference/README.md`](reference/README.md) says.

- `reference/`: the schema reference, the project schema, the compose core schema with its engine-level nodes, the effects catalog and the diagnostic codes written as Markdown to be read by a person or a model, one file per group, with `index.md` and `index.json` listing every definition. It is documentation and not a contract: the JSON Schemas are. [`reference/README.md`](reference/README.md) says how to look a name up. `scripts/generate-schema-reference.mjs` writes it, and stops on a definition or catalog entry its group table (`scripts/lib/reference-groups.mjs`) does not place.

Every release carries this directory as it is here: the npm package `alpha2` as `alpha2/schema/*`, the Python package `alpha2` through `alpha2.schemas` and `alpha2.reference` (built into its native module), each native archive in `share/alpha2/schema/`, and the GitHub release as `alpha2-<version>-schema.tar.gz`.

Regenerate them, `packages/js/alpha2/src/generated/`, and the Python package's generated types with

```sh
npm run generate:schema
```

`scripts/check-schema-fresh.sh` (run in CI) fails when any of them differs from what the Rust crates generate.

The project schema describes shape: JSON types, required fields, enumerated and tagged values, the rejection of unknown fields, and the count limit of every list (`maxItems`, and `maxProperties` for an effect or generator node's `inputs`). A document it rejects is never a valid project. The engine reads exactly the forms it states: a tag is a string and not a number, and an object is not written as a list. One it accepts may still be invalid: value ranges, references between items, keyframe order, transition coverage, and what a composition's `time_offset` nodes may read and draw again are checked by `Project::validate` and by `validateProject` in `alpha2/project`.

What a keyframe's `interpolation`, a value's `before` and `after`, the `split` and `path` modes, and motion blur (`settings.shutter`) mean is in [Keyframes and curves](../docs/animation.md).
