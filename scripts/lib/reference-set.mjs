import { posix } from "node:path";

import { isDeepStrictEqual } from "node:util";

import {
  definitionSection,
  familySection,
  firstSentence,
  referenceContext,
  typeExpression,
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

function fileHeader(title, summary, intro, source) {
  return [
    `# ${title}`,
    "",
    summary,
    "",
    ...(intro === undefined ? [] : [intro, ""]),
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
 * @property {string} [intro] A paragraph its file shows after the summary.
 * @property {string} [source] The schema file it is generated from, where not the topic's.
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
        ...fileHeader(
          group.title,
          group.summary,
          group.intro,
          group.source ?? source,
        ),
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

const PARAMETER_FORMS = new Set(["EffectRamp", "EffectKeys"]);

function tagValue(variant) {
  return variant?.properties?.type?.const;
}

function nodeVariants(schema) {
  const variants = schema.$defs?.Node?.oneOf;
  if (!Array.isArray(variants))
    throw new Error("the compose schema has no Node variants");
  return variants;
}

/**
 * @typedef {object} NodeEntry
 * @property {string} name
 * @property {any} variant
 * @property {string[]} also
 * @property {{ id: string, version: number, placement: string[] }} [template]
 */

/**
 * @param {any[]} variants
 * @returns {NodeEntry[]}
 */
function nodeEntries(variants) {
  /** @type {NodeEntry[]} */
  const entries = [];
  const pairs = new Map();
  for (const variant of variants) {
    const type = variant.properties?.type;
    if (typeof type?.const !== "string") {
      if (typeof type?.pattern !== "string")
        throw new Error("a Node variant has no type");
      entries.push({ name: "owner/name", variant, also: [] });
      continue;
    }
    if (type.const.startsWith("alpha2/")) {
      const bare = variants.find(
        (other) =>
          other !== variant &&
          typeof tagValue(other) === "string" &&
          !tagValue(other).includes("/") &&
          other.description === variant.description,
      );
      if (bare !== undefined) {
        pairs.set(tagValue(bare), variant);
        continue;
      }
    }
    entries.push({ name: type.const, variant, also: [] });
  }
  for (const entry of entries) {
    const id = pairs.get(entry.name);
    if (id === undefined) continue;
    const placement = Object.keys(id.properties).filter(
      (name) => !["type", "version", "with"].includes(name),
    );
    const fields = [
      ...Object.keys(id.properties.with.properties),
      ...placement,
      "type",
    ].sort();
    if (fields.join() !== Object.keys(entry.variant.properties).sort().join()) {
      throw new Error(
        `compose: the fields of ${entry.name} are not those of ${tagValue(id)} and its placement`,
      );
    }
    entry.also.push(tagValue(id));
    entry.template = {
      id: tagValue(id),
      version: id.properties.version.const,
      placement,
    };
    pairs.delete(entry.name);
  }
  if (pairs.size > 0)
    throw new Error(`compose: no node for ${[...pairs.keys()].join(", ")}`);
  for (const entry of entries) {
    const ref = entry.variant.$ref;
    if (ref !== undefined) entry.also.push(ref.split("/").pop());
  }
  return entries;
}

function nodeIntro(entry, context) {
  const intro = [];
  if (entry.template !== undefined) {
    const placement = entry.template.placement
      .map((name) => `\`${name}\``)
      .join(", ");
    intro.push(
      `Also written \`{"type": "${entry.template.id}", "version": ${entry.template.version}, "with": {...}}\`, with the fields below other than ${placement} under \`with\` and those beside it.`,
    );
  }
  if (entry.name === "owner/name") {
    intro.push(
      "The `type` is the template's `owner/name` id; its data goes under `with`.",
    );
  }
  if (entry.variant.$ref !== undefined) {
    const target = entry.also[entry.also.length - 1];
    intro.push(`\`type: "${entry.name}"\` and the fields of \`${target}\`:`);
    const node = context.defs[target];
    if (typeof node?.description === "string") intro.push(node.description);
  }
  return intro;
}

function nodeSection(entry, context) {
  const node =
    entry.variant.$ref === undefined
      ? entry.variant
      : {
          ...context.defs[entry.also[entry.also.length - 1]],
          description: entry.variant.description,
        };
  const skip = entry.variant.$ref === undefined ? ["type"] : [];
  const section = definitionSection(entry.name, node, context, {
    intro: nodeIntro(entry, context),
    skip,
  });
  return section;
}

function nodeOverview(node, entries, context, limits) {
  const lines = [
    "## Node",
    "",
    withLimitNumbers(node.description, limits),
    "",
    "Each node is an object whose `type` names its kind:",
    "",
    "| Type | Text |",
    "|---|---|",
    ...entries.map((entry) => {
      const also = entry.also.filter((name) => name.includes("/"));
      const names = [entry.name, ...also]
        .map((name) => `\`${name}\``)
        .join(", ");
      return `| [${names}](${context.link(entry.name)}) | ${summaryOf(entry.variant.description, limits).replaceAll("|", "\\|")} |`;
    }),
    "",
  ];
  return {
    text: lines.join("\n"),
    refersTo: entries.map((entry) => entry.name),
  };
}

function useSection(name, node, context, catalogFile, kind) {
  const variants = node.oneOf;
  const host = variants[variants.length - 1];
  const builtins = variants.length - 1;
  const forms = [...PARAMETER_FORMS].map((family) =>
    typeExpression(
      { $ref: `#/$defs/${family}_number` },
      context,
    ).markdown.replace(/`<number>`$/, ""),
  );
  const intro = [
    `A built-in ${kind} is written by its short name as \`effect\`, with its parameters${kind === "effect" ? " and image inputs" : ""} by name, as [the built-in ${kind}s](${catalogFile}) list them (${builtins} of them). A parameter takes a value of its type, or an ${forms[0]} or ${forms[1]} of that type${kind === "effect" ? "; an image input takes a [`Node`](" + context.link("Node") + ")" : ""}.`,
    `Any other ${kind}, by its full id:`,
  ];
  const section = definitionSection(
    name,
    { ...host, description: node.description },
    context,
    { intro },
  );
  return {
    text: section.text,
    refersTo: [
      ...new Set([
        ...PARAMETER_FORMS,
        ...(kind === "effect" ? ["Node"] : []),
        ...section.refersTo,
      ]),
    ],
  };
}

/**
 * The compose spec's groups, rendered from the core schema, and its engine-level nodes from the
 * full one. A model type the core schema embeds links to its project section, after a check that
 * it is the project schema's definition.
 *
 * @param {typeof import("./reference-groups.mjs").COMPOSE_REFERENCE} spec
 * @param {{ core: any, full: any, project: any, projectFamilies: import("./schema-reference.mjs").FamilySpec[] }} schemas
 * @param {{ limits: Record<string, number>, placements: Placements }} options
 * @returns {RenderedGroup[]}
 */
export function renderComposeTopic(spec, schemas, options) {
  const projectDefs = schemas.project.$defs ?? {};
  const coreDefs = schemas.core.$defs ?? {};
  for (const [name, node] of Object.entries(coreDefs)) {
    if (
      Object.hasOwn(projectDefs, name) &&
      !isDeepStrictEqual(node, projectDefs[name])
    ) {
      throw new Error(
        `compose: the core schema's ${name} differs from the project schema's`,
      );
    }
  }
  const state = { file: "" };
  const context = referenceContext(
    { $defs: { ...projectDefs, ...coreDefs } },
    {
      families: [...schemas.projectFamilies, ...spec.families],
      limits: options.limits,
      link: (name) => options.placements.link(state.file, name),
    },
  );
  const families = new Set(spec.families.map((family) => family.name));
  const nodes = nodeEntries(nodeVariants(schemas.core));
  const coreTypes = new Set(
    nodes.flatMap((entry) => [entry.name, ...entry.also]),
  );
  const engine = nodeVariants(schemas.full).filter(
    (variant) =>
      typeof tagValue(variant) === "string" &&
      !coreTypes.has(tagValue(variant)),
  );
  /** @type {NodeEntry[]} */
  const engineEntries = engine.map((variant) => ({
    name: tagValue(variant),
    variant,
    also: [],
  }));
  const merged = new Set(
    nodes.flatMap((entry) => entry.also.filter((name) => !name.includes("/"))),
  );
  const names = [
    spec.root,
    ...families,
    ...nodes.map((entry) => entry.name),
    ...Object.keys(coreDefs).filter(
      (name) =>
        !Object.hasOwn(projectDefs, name) &&
        !context.instances.has(name) &&
        !merged.has(name),
    ),
  ];
  const placed = placeNames(spec, names);
  placeNames(
    { topic: spec.topic, groups: [spec.engine] },
    engineEntries.map((entry) => entry.name),
  );
  const fileOf = (id) => `${spec.topic}/${id}.md`;
  for (const [name, id] of placed) options.placements.add(name, fileOf(id));
  for (const entry of engineEntries)
    options.placements.add(entry.name, fileOf(spec.engine.id));
  for (const entry of nodes) {
    for (const also of entry.also)
      options.placements.add(
        also,
        fileOf(placed.get(entry.name) ?? ""),
        entry.name,
      );
  }
  const byName = new Map(
    [...nodes, ...engineEntries].map((entry) => [entry.name, entry]),
  );
  const root = Object.fromEntries(
    Object.entries(schemas.core).filter(([key]) => key !== "$defs"),
  );
  return [...spec.groups, spec.engine].map((group) => {
    state.file = fileOf(group.id);
    return {
      id: group.id,
      title: group.title,
      summary: group.summary,
      file: state.file,
      ...(group === spec.engine
        ? { source: "schema/compose.v1.schema.json" }
        : {}),
      sections: group.names.map((name) => {
        const entry = byName.get(name);
        let rendered;
        let description;
        if (entry !== undefined) {
          rendered = nodeSection(entry, context);
          description = entry.variant.description;
        } else if (name === "Node") {
          rendered = nodeOverview(
            coreDefs.Node,
            nodes,
            context,
            options.limits,
          );
          description = coreDefs.Node.description;
        } else if (name === "EffectUse" || name === "GeneratorUse") {
          const kind = name === "EffectUse" ? "effect" : "generator";
          rendered = useSection(
            name,
            coreDefs[name],
            context,
            `../effects/${kind}s.md`,
            kind,
          );
          description = coreDefs[name].description;
        } else if (families.has(name)) {
          rendered = familySection(name, context);
          description = context.summary(name);
        } else {
          const node = name === spec.root ? root : coreDefs[name];
          rendered = definitionSection(name, node, context);
          description = node.description;
        }
        return {
          name,
          ...(entry !== undefined && entry.also.length > 0
            ? { also: entry.also }
            : {}),
          text: rendered.text,
          summary: summaryOf(description, options.limits),
          refersTo: rendered.refersTo,
        };
      }),
    };
  });
}

const CATALOG_KINDS = {
  effects: {
    prefix: "alpha2.effect.",
    noun: "effect",
    use: (link) =>
      `In a compose spec an effect is an [\`EffectUse\`](${link("EffectUse")}) in a node's \`effects\`, with \`effect\` set to the compose name each entry gives and its parameters by name.`,
  },
  transitions: {
    prefix: "alpha2.transition.",
    noun: "transition",
    use: (link) =>
      `In a compose spec a transition is a [\`Transition\`](${link("Transition")}) with \`type\` set to the compose name each entry gives and its parameters under \`params\`.`,
  },
  generators: {
    prefix: "alpha2.generator.",
    noun: "generator",
    use: (link) =>
      `In a compose spec a generator is a [\`GeneratorUse\`](${link("GeneratorUse")}) in a \`generator\` node, with \`effect\` set to the compose name each entry gives and its parameters by name.`,
  },
};

function float32(value) {
  if (typeof value !== "number") return value;
  for (let digits = 1; digits <= 17; digits += 1) {
    const text = Number(value.toPrecision(digits));
    if (Math.fround(text) === Math.fround(value)) return text;
  }
  return value;
}

function catalogValue(value) {
  return Array.isArray(value) ? value.map(float32) : float32(value);
}

function parameterRow(param) {
  const bound = (value) => (value === null ? "" : `${float32(value)}`);
  const range =
    param.min === null && param.max === null
      ? ""
      : `${bound(param.min)} to ${bound(param.max)}`.trim();
  const choices = param.enumValues
    .map((value, index) => `\`${value}\` (${index})`)
    .join(", ");
  const cells = [
    `\`${param.name}\``,
    param.label,
    `\`${param.type}\``,
    range,
    bound(param.step),
    `\`${JSON.stringify(catalogValue(param.default))}\``,
    param.unit,
    param.animatable ? "yes" : "no",
    choices,
  ];
  return `| ${cells.map((text) => text.replaceAll("|", "\\|")).join(" | ")} |`;
}

function catalogSection(item, kind) {
  if (!item.id.startsWith(kind.prefix)) {
    throw new Error(`effects: ${item.id} is not under ${kind.prefix}`);
  }
  const short = item.id.slice(kind.prefix.length);
  const lines = [
    `## ${item.id}`,
    "",
    `${item.label}, in the group ${item.group}, version ${item.version}. Compose name: \`${short}\`.`,
    "",
  ];
  if (item.inputs.length > 0) {
    lines.push(
      `Image inputs: ${item.inputs.map((input) => `\`${input.name}\``).join(", ")}.`,
      "",
    );
  }
  if (item.resources.length > 0) {
    lines.push(
      `Resources: ${item.resources.map((resource) => `\`${resource.name}\` (${resource.kind})`).join(", ")}.`,
      "",
    );
  }
  if (item.params.length === 0) {
    lines.push("No parameters.", "");
  } else {
    lines.push(
      "| Parameter | Label | Type | Range | Step | Default | Unit | Animatable | Choices |",
      "|---|---|---|---|---|---|---|---|---|",
      ...item.params.map(parameterRow),
      "",
    );
  }
  return { text: lines.join("\n"), short };
}

/**
 * The built-in effects, transitions and generators, one file per entry of `files`: each catalog
 * item in exactly one, by its list and group, under its full id and, in the index, also under the
 * short name a compose spec writes.
 *
 * @param {{ effects: any[], transitions: any[], generators: any[] }} catalog
 * @param {typeof import("./reference-groups.mjs").EFFECT_FILES} files
 * @param {Placements} placements
 * @returns {RenderedGroup[]}
 */
export function renderEffectsTopic(catalog, files, placements) {
  const placed = new Map();
  for (const [list, items] of Object.entries(catalog)) {
    if (!Object.hasOwn(CATALOG_KINDS, list)) continue;
    for (const item of items) {
      const homes = files.filter(
        (file) =>
          file.list === list &&
          (file.groups === undefined || file.groups.includes(item.group)),
      );
      if (homes.length !== 1) {
        throw new Error(
          `effects: ${item.id} (group ${item.group}) is in ${homes.length} files of the table, not one`,
        );
      }
      placed.set(item.id, homes[0].id);
    }
  }
  return files.map((spec) => {
    const kind = CATALOG_KINDS[spec.list];
    const file = `effects/${spec.id}.md`;
    const items = catalog[spec.list].filter(
      (item) => placed.get(item.id) === spec.id,
    );
    const groups = [...new Set(items.map((item) => item.group))];
    for (const item of items) placements.add(item.id, file);
    return {
      id: spec.id,
      title: spec.title,
      summary: `The built-in ${kind.noun}s of the groups ${groups.join(", ")}, with their parameters.`,
      intro: kind.use((name) => placements.link(file, name)),
      file,
      sections: groups
        .flatMap((group) => items.filter((item) => item.group === group))
        .map((item) => {
          const { text, short } = catalogSection(item, kind);
          return {
            name: item.id,
            also: [short],
            text,
            summary: `${item.label} (${item.group}).`,
            refersTo: [],
          };
        }),
    };
  });
}

/**
 * The diagnostics topic: one group, a section per code headed by its name, by layer in the
 * table's order and by name within a layer.
 *
 * @param {Record<string, { severity: string, level: number, summary: string }>} codes
 * @param {typeof import("./reference-groups.mjs").DIAGNOSTICS_REFERENCE} spec
 * @param {Placements} placements
 * @returns {RenderedGroup[]}
 */
export function renderDiagnosticsTopic(codes, spec, placements) {
  const file = `${spec.topic}/${spec.id}.md`;
  const order = new Map(
    spec.layers.map((entry, index) => [entry.layer, index]),
  );
  const layerOf = (name) => name.slice(0, name.indexOf("."));
  for (const name of Object.keys(codes)) {
    if (!order.has(layerOf(name))) {
      throw new Error(
        `diagnostics: the layer of ${name} is not in the layer table`,
      );
    }
  }
  const names = Object.keys(codes).sort(
    (a, b) =>
      order.get(layerOf(a)) - order.get(layerOf(b)) ||
      (a < b ? -1 : a > b ? 1 : 0),
  );
  for (const name of names) placements.add(name, file);
  return [
    {
      id: spec.id,
      title: spec.title,
      summary: spec.summary,
      intro: [
        "A diagnostic's `code` is `layer.name`; the layers are:",
        "",
        ...spec.layers.map((entry) => `- \`${entry.layer}\`: ${entry.text}`),
      ].join("\n"),
      file,
      sections: names.map((name) => {
        const code = codes[name];
        return {
          name,
          text: [
            `## ${name}`,
            "",
            code.summary,
            "",
            `Severity \`${code.severity}\`, level ${code.level}.`,
            "",
          ].join("\n"),
          summary: code.summary,
          refersTo: [],
        };
      }),
    },
  ];
}

/** The set's README, the same in every artifact that carries it. */
export const README = `# alpha2 schema reference

A reference of the project document, the compose spec, the built-in effects and the diagnostic
codes, written to be read by a person or a model. It is generated from the files beside it
(\`project.v1.schema.json\`, \`compose-core.v1.schema.json\`, \`compose.v1.schema.json\`,
\`effects.v1.json\`, \`project-limits.v1.json\` and \`diagnostic-codes.v1.json\`) by
\`npm run generate:schema\`.

The JSON Schemas are the contract. This reference is documentation: its wording, its tables and how
it is split into files may change in any release. The lookup rule below does not.

## Files

- \`index.md\`: every group and its definitions, one line each.
- \`index.json\`: the same for a program: the engine version, then per topic (\`project\`,
  \`compose\`, \`effects\`, \`diagnostics\`) its groups, each with \`id\`, \`title\`, \`summary\`, \`file\` and its
  definitions, each with \`name\`, \`summary\`, \`refers_to\` (the names its fields use) and, for a
  definition known by more than one name, \`also\`.
- \`project/<group>.md\`: the project document, one file per group.
- \`compose/<group>.md\`: the compose spec, one file per group; \`compose/engine.md\` holds the
  engine-level nodes, which take project types as they are.
- \`effects/<file>.md\`: the built-in effects, transitions and generators with their parameters,
  by catalog group; each entry is headed by its full id, and the index also lists it under the
  short name a compose spec writes.
- \`diagnostics/codes.md\`: every diagnostic code, headed by its name, with its severity, level
  and meaning.

## Looking up a name

1. Find the name in \`index.json\` (or \`index.md\`), as a \`name\` or in an \`also\` list. Its group's
   \`file\` is the file to read.
2. In that file, the definition's section starts at the line \`## <name>\` and ends before the next
   line that starts with \`## \`.
3. The names in its \`refers_to\` are found the same way, in any topic.

A diagnostic (\`diagnostics.v1.schema.json\`) is looked up the same way: its \`code\` is a name of
the \`diagnostics\` topic, and its \`reference\`, \`{topic, definition}\`, names a definition of
that topic. The one topic a reference names that this set does not cover is \`plugin_manifest\`:
its definitions are under \`$defs\` in \`plugin-manifest.v1.json\`.

A section holds the definition's description, then a table of its fields (name, type, required or
default, limits, text), one table per variant of a tagged union, or the values of an enumeration.
Types are written as TypeScript writes them; each named type links to its section. A limit named
by a constant in a description is followed by its number.
`;
