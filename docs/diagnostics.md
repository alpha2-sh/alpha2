# Diagnostics

`diagnose` takes a document as text and answers every problem it can find in one call: a project, a compose spec, a compose template or a plugin manifest. Each problem comes with a stable code, the path of the value it is about, its place in the text, one sentence, and where it can be known, what to write instead. The same list comes as plain text written for a model to read, so an agent that writes a document can repair it from one answer instead of looping on "valid or not".

It runs locally inside the engine, with the schemas built in. It makes no network call and asks no model.

## Calling it

| Surface | Project | Spec, template, plugin manifest |
| --- | --- | --- |
| JavaScript (`alpha2`) | `diagnoseProject(binding, projectOrText, options?)` in `alpha2/project` | `diagnoseSpec`, `diagnoseTemplate` in `alpha2/compose`; `diagnosePluginManifest`, `diagnose` in `alpha2/diagnostics` |
| Python (`alpha2`) | `alpha2.diagnose_project(project_or_text, ...)` | `alpha2.compose.diagnose(document, kind=..., ...)`; `alpha2.diagnose_plugin_manifest(manifest_or_text, ...)` |
| Command line | `python -m alpha2 diagnose FILE`, `alpha2-node diagnose FILE` | the same, `--kind spec`, `--kind template` or `--kind plugin_manifest`; a spec also takes `--facts FILE` and `--font FILE` |
| Host protocol | the `diagnose` operation, `document: "project"` | `document: "spec"`, `"template"`, `"plugin_manifest"` |
| Swift, Kotlin | `diagnoseProject` | `diagnoseSpec`, `diagnoseTemplate`, `diagnosePluginManifest` |
| Rust | `alpha2_model::diagnose_project` | `alpha2_compose::diagnose_spec`, `diagnose_template`; `alpha2_engine::extract::diagnose_manifest` |

Every surface takes the same options and answers the same report as JSON:

| Option | Default | Meaning |
| --- | --- | --- |
| `fix` | `false` | Apply every certain fix, answer the fixed document in `fixed` and the report of the fixed document. |
| `text` | `false` | Add the text rendering in `text`. |
| `excerpt` | `false` | Add to each diagnostic the text of the value it is about, at most 400 bytes. |
| `limit` | 50 | How many diagnostics are answered; the rest are counted in `omitted`. |
| `facts`, `templates`, `theme` | | A spec only: facts about the files it names (as `requirements` asks for them), the node templates it may use, its theme. With facts the spec is compiled; without, it is compiled only when it names no file. |
| `data`, `templates` | | A template only: the data to bind it to (sample data when absent), the node templates it may use. |

The command lines print the text rendering (`--json` prints the report), write the fixed document with `--fix --output FILE` (the document itself or a new file; another existing file needs `--overwrite`), and exit 1 when the document has an error. Without `--kind` the kind is taken from the document. A document with problems is an answer, not a failure: the host operation answers `ok: true` with the report.

## The report

```json
{
  "document": "project",
  "valid": false,
  "diagnostics": [
    {
      "code": "shape.unknown_field",
      "severity": "error",
      "level": 1,
      "path": "project.timeline.tracks[0].clips[0].visual.opactiy",
      "span": { "offset": 766, "line": 40, "column": 15, "length": 9 },
      "message": "VisualProperties has no field \"opactiy\".",
      "help": ["did you mean \"opacity\"?"],
      "fixes": [
        {
          "title": "rename \"opactiy\" to \"opacity\"",
          "applicability": "likely",
          "edits": [{ "op": "rename_key", "path": "project.timeline.tracks[0].clips[0].visual.opactiy", "to": "opacity" }]
        }
      ],
      "reference": { "topic": "project", "definition": "VisualProperties" },
      "count": 1,
      "data": { "field": "opactiy" }
    }
  ],
  "omitted": 0
}
```

- `valid` is the engine's own verdict: the one `Project::from_json` or the compose compiler gives. It is false whenever the text needed a syntax recovery, even if the recovered document would load. A spec that names files and was given no facts is not compiled: it is valid as far as it was read. An accepted document has no diagnostic of severity `error`, and a refused one has at least one.
- `diagnostics` are ordered by place in the text, errors before warnings at one place. One problem at many places (the same code and message, the same path once indexes are replaced by `*`) is answered once, with `count` and up to three other paths in `also`.
- `text`, `fixed` and `applied` (the fixes applied) are present when asked for.

[`schema/diagnostics.v1.schema.json`](../schema/diagnostics.v1.schema.json) is the JSON Schema of the report.

### A diagnostic

| Field | Meaning |
| --- | --- |
| `code` | `layer.name`, the field to switch on. |
| `severity` | `error` (the document is refused for it), `warning` (accepted, probably not what was meant), `hint`. |
| `level` | 1 a fact the engine's rules state; 2 a heuristic; 3 a reviewer's finding. A fact with a heuristic help line stays 1. |
| `path` | The value it is about, under the document's root name (`project`, `spec`, `template`, `plugin_manifest`). It always names a value of the document as read. |
| `span` | Byte offset, line, column (both from 1) and length in the text. |
| `message` | What is wrong, in one sentence. |
| `help` | What to do about it. A guess says so ("did you mean"). |
| `fixes` | Each a `title`, an `applicability` and `edits` applied together. |
| `reference` | The section of the [schema reference](../schema/reference/README.md) about the value. |
| `subject` | The object it is about by id, as lint writes it: `{"type": "clip", "clip": "clip-1"}`. |
| `data` | Fields the code defines: what was found, a limit and the count found, the parts of a lint issue. |
| `origin` | Who found it, when not the engine. |
| `excerpt` | The value's text, when asked for. |

## Codes

A code is `layer.name`. The layers:

| Layer | What it reports |
| --- | --- |
| `syntax` | Text that is not JSON. The reader recovers from what a model commonly writes (a Markdown code fence or prose around the document, trailing or missing commas, comments, single quotes, unquoted keys, `True`/`None`/`NaN`, a byte-order mark, text cut short) and goes on checking the recovered document. |
| `shape` | A value the document's JSON Schema does not allow: unknown or missing fields, wrong types, integers, ranges, enum values, union kinds. |
| `load` | The project as a whole: too large, a schema version this engine does not read, a refusal of the parser no shape rule states. |
| `model` | A project invariant: unknown or repeated ids, ranges, limits, effects and their parameters, keyframe order. One code per kind of refusal. |
| `lint` | Accepted but probably wrong (warnings): a keyframe never reached, a clip shorter than one frame, overlapping compose motions. |
| `compose`, `template` | A spec the compiler refuses; template parameter problems. |
| `manifest` | A plugin manifest the engine refuses. |

[`schema/diagnostic-codes.v1.json`](../schema/diagnostic-codes.v1.json) lists every code with its severity, level and a one-sentence summary; the schema reference has the same as [`diagnostics/codes.md`](../schema/reference/diagnostics/codes.md). `code`, `severity`, `level`, `path`, `span`, `subject`, `reference`, the edits of a fix and `valid` are the contract. Messages, help lines, fix titles and the text rendering are for reading and may change between releases.

## Fixes

An edit is one of `replace`, `rename_key`, `remove`, `insert` and `move` on a path, or `text` (an offset, a length and a replacement), the syntax recoveries' own kind.

- `certain`: the document's meaning cannot change. Syntax recoveries, `1920.0` spelled `1920` where an integer belongs, a field written in another case or with other separators when exactly one field of the type matches (`sourceId` for `source_id`). With `fix: true` the engine applies these and diagnoses the result.
- `likely`: probably right and never applied by the engine: a close name, a field moved one level, a bare value wrapped in its tagged form, seconds written as ticks. A program may apply one after its own checks.

Two certain fixes on one place are both left unapplied.

## The text form

```
project: invalid, 1 error

error[shape.unknown_field] project.timeline.tracks[0].clips[0].visual.opactiy (line 40, column 15)
  VisualProperties has no field "opactiy".
  help: did you mean "opacity"?
  fix (likely): rename "opactiy" to "opacity"
  see: project VisualProperties
```

One header line with the counts, then per diagnostic its severity, code, path and line, the message, the help lines, the fix titles and the reference. Plain ASCII without color or tables, so a model reads it as it reads a compiler's output; a character outside printable ASCII (a control character, a tab, any non-ASCII character) is written as `\uXXXX`, one per UTF-16 unit.

## A reviewer (level 3)

The engine calls no model, but a host can add one. What it needs is in the report:

- `excerpt: true` gives each diagnostic the text of its value, and the `reference` names resolve to sections of the schema reference (the Python MCP server answers them by name).
- A reviewer's findings are diagnostics of the same shape with a `review.` code, level 3 and an `origin` naming the reviewer. Merged into a report, they render like the engine's own (`alpha2_diagnose::render::diagnostics_text` in Rust).

The engine does not send anything anywhere; a host that wants a review sends the report, the excerpts and the referenced sections itself and merges what comes back.

## Limits

Diagnosing is linear in the document's size. A diagnosis costs about five times the time and seven times the memory of loading the same document, most of it the tree that keeps every value's place in the text.

| Applies to | Limit |
| --- | --- |
| The document | The loader's limits come first: 64 MiB of text, nesting depth 127. A compose document keeps that depth with its templates expanded. |
| Diagnostics | At most 1000 are collected and `limit` are answered; the rest count in `omitted`. |
| Each layer (syntax, shape and the loader's checks) | Keeps at most 1000, and only while the keys of their paths together hold no more bytes than the text, or 256 KiB for a shorter text; its first is always kept. The rest count in `omitted`, except that the shape check stops at its 1000th. |
| Fixes | Fix mode applies at most 1000 over all its rounds. |
| A string's fix | Raw control characters or `\'` escapes get one fix that rewrites the whole string, and none when the string also holds an escape or a half surrogate pair whose meaning is unknown. |
