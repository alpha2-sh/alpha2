import { posix } from "node:path";

import {
  definitionSection,
  familySection,
  firstSentence,
  referenceContext,
  withLimitNumbers,
} from "./schema-reference.mjs";

/**
 * The anchor a Markdown renderer gives a heading, as GitHub makes it.
 *
 * @param {string} heading
 */
export function anchor(heading) {
  return heading
    .toLowerCase()
    .replace(/[^a-z0-9 _-]/g, "")
    .replaceAll(" ", "-");
}

/**
 * The section of `name` in `text`: from its level-2 heading to the next level-2 heading.
 *
 * @param {string} text
 * @param {string} name
 */
export function sectionOf(text, name) {
  const lines = text.split("\n");
  const start = lines.indexOf(`## ${name}`);
  if (start < 0) return undefined;
  const end = lines.findIndex(
    (line, index) => index > start && line.startsWith("## "),
  );
  return lines
    .slice(start, end < 0 ? undefined : end)
    .join("\n")
    .trimEnd();
}

/**
 * Where each name of a topic's group table is, checked against the names the schema has: each
 * one in exactly one group, and no name the schema does not have.
 *
 * @param {{ topic: string, groups: { id: string, names: string[] }[] }} spec
 * @param {Iterable<string>} expected
 * @returns {Map<string, string>} the group id of each name
 */
export function placeNames(spec, expected) {
  const wanted = new Set(expected);
  const placed = new Map();
  for (const group of spec.groups) {
    for (const name of group.names) {
      if (placed.has(name)) {
        throw new Error(
          `${spec.topic}: ${name} is in two groups, ${placed.get(name)} and ${group.id}`,
        );
      }
      if (!wanted.has(name))
        throw new Error(
          `${spec.topic}: the group table names ${name}, which the schema does not have`,
        );
      placed.set(name, group.id);
    }
  }
  for (const name of wanted) {
    if (!placed.has(name))
      throw new Error(`${spec.topic}: ${name} is in no group`);
  }
  return placed;
}

/** Names to sections across the whole set, for links and for checking them. */
export class Placements {
  constructor() {
    /** @type {Map<string, { file: string, heading: string }>} */
    this.sections = new Map();
  }

  /**
   * @param {string} name
   * @param {string} file
   * @param {string} [heading]
   */
  add(name, file, heading = name) {
    if (this.sections.has(name)) throw new Error(`${name} has two sections`);
    this.sections.set(name, { file, heading });
  }

  /**
   * The link from `from` to the section of `name`.
   *
   * @param {string} from
   * @param {string} name
   */
  link(from, name) {
    const found = this.sections.get(name);
    if (found === undefined) throw new Error(`${from}: no section for ${name}`);
    const target =
      found.file === from
        ? ""
        : posix.relative(posix.dirname(from), found.file);
    return `${target}#${anchor(found.heading)}`;
  }
}

function fileHeader(title, summary, source) {
  return [
    `# ${title}`,
    "",
    summary,
    "",
    `Generated from \`${source}\`; see [the set's README](../README.md).`,
    "",
  ];
}

/**
 * @typedef {object} RenderedSection
 * @property {string} name
 * @property {string} text
 * @property {string} summary
 * @property {string[]} refersTo
 * @property {string[]} [also] Other names the section answers to.
 */

/**
 * @typedef {object} RenderedGroup
 * @property {string} id
 * @property {string} title
 * @property {string} summary
 * @property {string} file Its path in the set.
 * @property {RenderedSection[]} sections
 */

/**
 * The files of a topic: one per group, each a header and the group's sections in order.
 *
 * @param {string} topic
 * @param {string} source The schema file the topic is generated from.
 * @param {RenderedGroup[]} groups
 */
export function topicFiles(topic, source, groups) {
  return new Map(
    groups.map((group) => [
      group.file,
      [
        ...fileHeader(group.title, group.summary, source),
        ...group.sections.map((section) => section.text),
      ]
        .join("\n")
        .trimEnd() + "\n",
    ]),
  );
}

/**
 * The project document's groups, rendered: each definition, generic family and the root once,
 * in the group table's order.
 *
 * @param {typeof import("./reference-groups.mjs").PROJECT_REFERENCE} spec
 * @param {any} schema
 * @param {{ limits: Record<string, number>, placements: Placements }} options
 * @returns {RenderedGroup[]}
 */
export function renderSchemaTopic(spec, schema, options) {
  const state = { file: "" };
  const context = referenceContext(schema, {
    families: spec.families,
    limits: options.limits,
    link: (name) => options.placements.link(state.file, name),
  });
  const families = new Set(context.families.keys());
  const names = [
    spec.root,
    ...families,
    ...Object.keys(context.defs).filter((name) => !context.instances.has(name)),
  ];
  const placed = placeNames(spec, names);
  const fileOf = (id) => `${spec.topic}/${id}.md`;
  for (const [name, id] of placed) options.placements.add(name, fileOf(id));
  const root = Object.fromEntries(
    Object.entries(schema).filter(([key]) => key !== "$defs"),
  );
  return spec.groups.map((group) => {
    state.file = fileOf(group.id);
    return {
      id: group.id,
      title: group.title,
      summary: group.summary,
      file: state.file,
      sections: group.names.map((name) => {
        const node = name === spec.root ? root : context.defs[name];
        const rendered = families.has(name)
          ? familySection(name, context)
          : definitionSection(name, node, context);
        return {
          name,
          text: rendered.text,
          summary: summaryOf(
            families.has(name) ? context.summary(name) : node.description,
            options.limits,
          ),
          refersTo: rendered.refersTo,
        };
      }),
    };
  });
}

/**
 * A definition's summary line: the first sentence of its description, rustdoc links as code.
 *
 * @param {string | undefined} description
 * @param {Record<string, number>} limits
 */
export function summaryOf(description, limits) {
  return typeof description === "string"
    ? withLimitNumbers(firstSentence(description), limits)
    : "";
}

/**
 * The index entry of a topic, as `index.json` holds it.
 *
 * @param {string} topic
 * @param {RenderedGroup[]} groups
 */
export function topicIndex(topic, groups) {
  return {
    topic,
    groups: groups.map((group) => ({
      id: group.id,
      title: group.title,
      summary: group.summary,
      file: group.file,
      definitions: group.sections.map((section) => ({
        name: section.name,
        ...(section.also === undefined ? {} : { also: section.also }),
        summary: section.summary,
        refers_to: section.refersTo,
      })),
    })),
  };
}

/**
 * `index.md`: every group and its definitions, one line each.
 *
 * @param {ReturnType<typeof topicIndex>[]} topics
 * @param {Placements} placements
 */
export function indexMarkdown(topics, placements) {
  const lines = [
    "# alpha2 schema reference: index",
    "",
    "Every group of the reference and its definitions. [README.md](README.md) says how to look one up.",
  ];
  for (const topic of topics) {
    lines.push("", `## ${topic.topic}`);
    for (const group of topic.groups) {
      lines.push(
        "",
        `### [${group.title}](${group.file})`,
        "",
        group.summary,
        "",
      );
      for (const definition of group.definitions) {
        const also =
          definition.also === undefined
            ? ""
            : ` (also ${definition.also.map((name) => `\`${name}\``).join(", ")})`;
        const summary =
          definition.summary === "" ? "" : `: ${definition.summary}`;
        lines.push(
          `- [\`${definition.name}\`](${placements.link("index.md", definition.name)})${also}${summary}`,
        );
      }
    }
  }
  return lines.join("\n") + "\n";
}

/** The set's README, the same in every artifact that carries it. */
export const README = `# alpha2 schema reference

A reference of the project document, the compose spec and the built-in effects, written to be read
by a person or a model. It is generated from the files beside it (\`project.v1.schema.json\`,
\`compose-core.v1.schema.json\`, \`compose.v1.schema.json\`, \`effects.v1.json\` and
\`project-limits.v1.json\`) by \`npm run generate:schema\`.

The JSON Schemas are the contract. This reference is documentation: its wording, its tables and how
it is split into files may change in any release. The lookup rule below does not.

## Files

- \`index.md\`: every group and its definitions, one line each.
- \`index.json\`: the same for a program: the engine version, then per topic (\`project\`,
  \`compose\`, \`effects\`) its groups, each with \`id\`, \`title\`, \`summary\`, \`file\` and its
  definitions, each with \`name\`, \`summary\`, \`refers_to\` (the names its fields use) and, for a
  definition known by more than one name, \`also\`.
- \`project/<group>.md\`: the project document, one file per group.
- \`compose/<group>.md\`: the compose spec, one file per group; \`compose/engine.md\` holds the
  engine-level nodes, which take project types as they are.
- \`effects/effects.md\`, \`effects/transitions.md\`, \`effects/generators.md\`: the built-in effects,
  transitions and generators with their parameters.

## Looking up a name

1. Find the name in \`index.json\` (or \`index.md\`), as a \`name\` or in an \`also\` list. Its group's
   \`file\` is the file to read.
2. In that file, the definition's section starts at the line \`## <name>\` and ends before the next
   line that starts with \`## \`.
3. The names in its \`refers_to\` are found the same way, in any topic.

A section holds the definition's description, then a table of its fields (name, type, required or
default, limits, text), one table per variant of a tagged union, or the values of an enumeration.
Types are written as TypeScript writes them; each named type links to its section. A limit named
by a constant in a description is followed by its number.
`;
