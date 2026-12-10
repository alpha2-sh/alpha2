# alpha2 schema reference

A reference of the project document, the compose spec, the built-in effects and the diagnostic
codes, written to be read by a person or a model. It is generated from the files beside it
(`project.v1.schema.json`, `compose-core.v1.schema.json`, `compose.v1.schema.json`,
`effects.v1.json`, `project-limits.v1.json` and `diagnostic-codes.v1.json`) by
`npm run generate:schema`.

The JSON Schemas are the contract. This reference is documentation: its wording, its tables and how
it is split into files may change in any release. The lookup rule below does not.

Looks built from several effects, nodes and keyframes (a color grade, skin smoothing inside face
ellipses, wipes, pushes and slides, text staggers and more) are written out as whole projects in
the repository's `docs/recipes/README.md`.

## Files

- `index.md`: every group and its definitions, one line each.
- `index.json`: the same for a program: the engine version, then per topic (`project`,
  `compose`, `effects`, `diagnostics`) its groups, each with `id`, `title`, `summary`, `file` and its
  definitions, each with `name`, `summary`, `refers_to` (the names its fields use) and, for a
  definition known by more than one name, `also`.
- `project/<group>.md`: the project document, one file per group.
- `compose/<group>.md`: the compose spec, one file per group; `compose/engine.md` holds the
  engine-level nodes, which take project types as they are.
- `effects/<file>.md`: the built-in effects, transitions and generators with their parameters,
  by catalog group; each entry is headed by its full id, says what it draws and what each
  parameter does, and the index also lists it under the short name a compose spec writes.
- `diagnostics/codes.md`: every diagnostic code, headed by its name, with its severity, level
  and meaning.

## Looking up a name

1. Find the name in `index.json` (or `index.md`), as a `name` or in an `also` list. Its group's
   `file` is the file to read.
2. In that file, the definition's section starts at the line `## <name>` and ends before the next
   line that starts with `## `.
3. The names in its `refers_to` are found the same way, in any topic.

A diagnostic (`diagnostics.v1.schema.json`) is looked up the same way: its `code` is a name of
the `diagnostics` topic, and its `reference`, `{topic, definition}`, names a definition of
that topic. The one topic a reference names that this set does not cover is `plugin_manifest`:
its definitions are under `$defs` in `plugin-manifest.v1.json`.

A section holds the definition's description, then a table of its fields (name, type, required or
default, limits, text), one table per variant of a tagged union, or the values of an enumeration.
Types are written as TypeScript writes them; each named type links to its section. A limit named
by a constant in a description is followed by its number.
