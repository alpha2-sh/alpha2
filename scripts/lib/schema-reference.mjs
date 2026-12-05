import { withWidestSplit } from "./split-mode.mjs";

const NODE_KEYWORDS = new Set([
  "$ref",
  "type",
  "description",
  "title",
  "default",
  "properties",
  "required",
  "additionalProperties",
  "items",
  "minItems",
  "maxItems",
  "maxProperties",
  "minimum",
  "maximum",
  "minLength",
  "maxLength",
  "pattern",
  "format",
  "const",
  "enum",
  "oneOf",
  "anyOf",
  "not",
  "x-alpha2-media",
  "x-alpha2-audio",
]);

const ROOT_KEYWORDS = new Set(["$schema", "$id", "$defs"]);

const INTEGER_BOUNDS = {
  uint8: [0, 255],
  uint16: [0, 65535],
  uint32: [0, 4294967295],
  uint64: [0, 18446744073709551615],
  int32: [-2147483648, 2147483647],
  int64: [-9223372036854775808, 9223372036854775807],
};

const SILENT_FORMATS = new Set(["float", "double"]);

/** @returns {never} */
function fail(path, message) {
  throw new Error(`${path}: ${message}`);
}

function checkKeywords(node, path) {
  for (const key of Object.keys(node)) {
    if (!NODE_KEYWORDS.has(key) && !ROOT_KEYWORDS.has(key)) {
      fail(path, `unknown schema keyword \`${key}\``);
    }
  }
}

function refName(ref, path) {
  const match =
    /^(?:https:\/\/alpha2\.sh\/schema\/[a-z0-9.-]+\.json)?#\/\$defs\/(.+)$/.exec(
      ref,
    );
  if (match === null) fail(path, `unknown reference ${ref}`);
  return match[1];
}

/**
 * Rustdoc text as plain Markdown: intra-doc links become code, and a backticked constant that
 * `limits` holds is followed by its number in parentheses.
 *
 * @param {string} text
 * @param {Record<string, number>} limits
 */
export function withLimitNumbers(text, limits) {
  return text
    .replace(/\[`([^`]+)`\](\([^)]*\))?/g, "`$1`")
    .replace(/`(?:crate|Self)::/g, "`")
    .replace(/`([A-Z][A-Z0-9_]+)`/g, (whole, name) =>
      Object.hasOwn(limits, name) ? `${whole} (${limits[name]})` : whole,
    );
}

function checkAscii(text, path) {
  const index = [...text].findIndex((char) => char.charCodeAt(0) > 0x7e);
  if (index >= 0) {
    fail(path, `non-ASCII character in ${JSON.stringify(text.slice(0, 60))}`);
  }
}

function escapeHtml(text) {
  return text
    .split(/(`+[^`]*`+)/)
    .map((part, index) =>
      index % 2 === 1 ? part : part.replace(/<(?=[A-Za-z/!])/g, "\\<"),
    )
    .join("");
}

function proseText(text, context, path) {
  checkAscii(text, path);
  return escapeHtml(withLimitNumbers(text.trim(), context.limits));
}

function cell(text) {
  return text
    .split(/\n\s*\n/)
    .map((paragraph) => paragraph.replace(/\s*\n\s*/g, " ").trim())
    .join("<br>")
    .replaceAll("|", "\\|");
}

/**
 * The first sentence of the first paragraph of `text`, on one line.
 *
 * @param {string} text
 */
export function firstSentence(text) {
  const paragraph = text
    .trim()
    .split(/\n\s*\n/)[0]
    .replace(/\s*\n\s*/g, " ");
  const match = /^(.*?[.:;!?])(\s|$)/.exec(paragraph);
  return (match === null ? paragraph : match[1]).trim();
}

function code(text) {
  const fence = text.includes("`") ? "``" : "`";
  const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
  return `${fence}${pad}${text}${pad}${fence}`;
}

function fixedLength(node) {
  return Number.isInteger(node.minItems) &&
    node.minItems === node.maxItems &&
    node.minItems <= 4
    ? node.minItems
    : undefined;
}

function json(value) {
  return JSON.stringify(value);
}

function termKey(term) {
  return JSON.stringify(term);
}

function term(node, context, path) {
  if (
    node === true ||
    (typeof node === "object" &&
      node !== null &&
      Object.keys(node).length === 0)
  ) {
    return { k: "prim", name: "unknown" };
  }
  if (typeof node !== "object" || node === null)
    fail(path, "a schema is an object");
  checkKeywords(node, path);
  if (node.$ref !== undefined) {
    const name = refName(node.$ref, path);
    const instance = context.instances.get(name);
    if (instance !== undefined) {
      return {
        k: "ref",
        name: instance.family,
        args: [{ k: "tok", t: instance.token }],
      };
    }
    if (!Object.hasOwn(context.defs, name))
      fail(path, `dangling reference ${node.$ref}`);
    return { k: "ref", name };
  }
  if (node.const !== undefined) return { k: "lit", value: node.const };
  if (Array.isArray(node.enum)) {
    return {
      k: "union",
      members: node.enum.map((value) => ({ k: "lit", value })),
    };
  }
  const branches = node.oneOf ?? node.anyOf;
  if (Array.isArray(branches)) {
    return union(
      branches.map((branch, index) =>
        term(branch, context, `${path}/${index}`),
      ),
    );
  }
  if (Array.isArray(node.type)) {
    return union(
      node.type.map((type) => term({ ...node, type }, context, path)),
    );
  }
  switch (node.type) {
    case "string":
    case "number":
    case "integer":
    case "boolean":
    case "null":
      return { k: "prim", name: node.type };
    case "array": {
      const item = term(node.items ?? true, context, `${path}/items`);
      const fixed = fixedLength(node);
      return fixed === undefined
        ? { k: "array", item }
        : { k: "array", item, fixed };
    }
    case "object": {
      if (node.properties === undefined) {
        const values = node.additionalProperties;
        if (typeof values === "object" && values !== null) {
          return {
            k: "map",
            value: term(values, context, `${path}/additionalProperties`),
          };
        }
        return { k: "map", value: { k: "prim", name: "unknown" } };
      }
      return { k: "object" };
    }
    default:
      return fail(path, `unknown schema type ${json(node.type)}`);
  }
}

function union(members) {
  const flat = members.flatMap((member) =>
    member.k === "union" ? member.members : [member],
  );
  const seen = new Set();
  return {
    k: "union",
    members: flat.filter((member) => {
      const key = termKey(member);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    }),
  };
}

function pieces(value, context) {
  switch (value.k) {
    case "T":
      return [{ code: "T" }];
    case "tok":
      return pieces(context.binding(value.t), context);
    case "prim":
      return [{ code: value.name }];
    case "lit":
      return [{ code: json(value.value) }];
    case "object":
      return [{ code: "object" }];
    case "ref": {
      const name = [{ name: value.name }];
      if (value.args === undefined) return name;
      return [
        ...name,
        { code: "<" },
        ...value.args.flatMap((arg, index) => [
          ...(index > 0 ? [{ code: ", " }] : []),
          ...pieces(arg, context),
        ]),
        { code: ">" },
      ];
    }
    case "map":
      return [
        { code: "Record<string, " },
        ...pieces(value.value, context),
        { code: ">" },
      ];
    case "array": {
      const item = pieces(value.item, context);
      if (value.fixed !== undefined) {
        return [
          { code: "[" },
          ...Array.from({ length: value.fixed }, (_, index) => [
            ...(index > 0 ? [{ code: ", " }] : []),
            ...item,
          ]).flat(),
          { code: "]" },
        ];
      }
      return value.item.k === "union"
        ? [{ code: "(" }, ...item, { code: ")[]" }]
        : [...item, { code: "[]" }];
    }
    case "union":
      return value.members.flatMap((member, index) => [
        ...(index > 0 ? [{ code: " | " }] : []),
        ...pieces(member, context),
      ]);
    default:
      throw new Error(`unknown term ${json(value)}`);
  }
}

function piecesMarkdown(list, context) {
  const out = [];
  let text = "";
  const flush = () => {
    if (text !== "") out.push(code(text));
    text = "";
  };
  for (const piece of list) {
    if (piece.code !== undefined) {
      text += piece.code;
    } else {
      flush();
      out.push(`[${code(piece.name)}](${context.link(piece.name)})`);
    }
  }
  flush();
  return out.join("");
}

function piecesPlain(list) {
  return list.map((piece) => piece.code ?? piece.name).join("");
}

function termNames(value, context, names) {
  switch (value.k) {
    case "ref":
      names.add(value.name);
      for (const arg of value.args ?? []) termNames(arg, context, names);
      break;
    case "tok":
      termNames(context.binding(value.t), context, names);
      break;
    case "array":
      termNames(value.item, context, names);
      break;
    case "map":
      termNames(value.value, context, names);
      break;
    case "union":
      for (const member of value.members) termNames(member, context, names);
      break;
    default:
  }
}

/**
 * The type expression of a schema node as TypeScript writes it, with the names it uses.
 *
 * `markdown` links each named type to its section through `context.link`; `text` is the plain
 * expression.
 *
 * @param {any} node
 * @param {ReferenceContext} context
 * @param {string} [path]
 */
export function typeExpression(node, context, path = "#") {
  const value = term(node, context, path);
  const list = pieces(value, context);
  const names = new Set();
  termNames(value, context, names);
  return {
    text: piecesPlain(list),
    markdown: piecesMarkdown(list, context),
    names: [...names],
  };
}

function limitsOf(node, context, path) {
  if (typeof node !== "object" || node === null) return [];
  const limits = [];
  const bounds = INTEGER_BOUNDS[node.format];
  if (node.format !== undefined && !SILENT_FORMATS.has(node.format)) {
    limits.push(`format ${node.format}`);
  }
  if (node.minimum !== undefined && node.minimum !== bounds?.[0]) {
    limits.push(`>= ${node.minimum}`);
  }
  if (node.maximum !== undefined && node.maximum !== bounds?.[1]) {
    limits.push(`<= ${node.maximum}`);
  }
  if (node.minLength !== undefined) limits.push(`length >= ${node.minLength}`);
  if (node.maxLength !== undefined) limits.push(`length <= ${node.maxLength}`);
  if (node.pattern !== undefined) limits.push(`pattern ${code(node.pattern)}`);
  if (node.not !== undefined) {
    if (Object.keys(node.not).join() !== "pattern")
      fail(path, "`not` holds only a pattern");
    limits.push(`not pattern ${code(node.not.pattern)}`);
  }
  for (const key of ["x-alpha2-media", "x-alpha2-audio"]) {
    if (node[key] !== undefined) limits.push(`${key} ${code(json(node[key]))}`);
  }
  const fixed = fixedLength(node) !== undefined;
  if (!fixed && node.minItems !== undefined)
    limits.push(`items >= ${node.minItems}`);
  if (!fixed && node.maxItems !== undefined)
    limits.push(`items <= ${node.maxItems}`);
  if (node.maxProperties !== undefined)
    limits.push(`entries <= ${node.maxProperties}`);
  if (
    node.type === "array" ||
    (Array.isArray(node.type) && node.type.includes("array"))
  ) {
    limits.push(
      ...limitsOf(node.items, context, `${path}/items`).map(
        (limit) => `each ${limit}`,
      ),
    );
  }
  const branches = node.oneOf ?? node.anyOf;
  if (Array.isArray(branches)) {
    const limited = branches
      .map((branch, index) => limitsOf(branch, context, `${path}/${index}`))
      .filter((list) => list.length > 0);
    if (limited.length > 1)
      fail(path, "limits on more than one branch of a union");
    limits.push(...(limited[0] ?? []));
  }
  return limits;
}

function ownText(node) {
  if (typeof node !== "object" || node === null) return undefined;
  if (typeof node.description === "string") return node.description;
  if (typeof node.title === "string") return node.title;
  for (const branch of node.oneOf ?? node.anyOf ?? []) {
    if (typeof branch?.title === "string") return branch.title;
    if (typeof branch?.description === "string") return branch.description;
  }
  return undefined;
}

function bareName(node, context, path) {
  if (typeof node !== "object" || node === null) return undefined;
  const value = term(node, context, path);
  const inner =
    value.k === "union"
      ? value.members.filter(
          (member) => !(member.k === "prim" && member.name === "null"),
        )
      : [value];
  if (inner.length !== 1) return undefined;
  const single = inner[0].k === "array" ? inner[0].item : inner[0];
  return single.k === "ref" ? single.name : undefined;
}

function fieldText(node, context, path) {
  const text = ownText(node);
  if (text !== undefined) return proseText(text, context, path);
  const name = bareName(node, context, path);
  if (name !== undefined)
    return proseText(context.summary(name), context, path);
  return "";
}

function inlineObject(node) {
  if (typeof node !== "object" || node === null) return undefined;
  if (node.type === "object" && node.properties !== undefined)
    return { node, suffix: "." };
  if (
    node.type === "array" &&
    node.items?.type === "object" &&
    node.items.properties !== undefined
  ) {
    return { node: node.items, suffix: "[]." };
  }
  return undefined;
}

function checkObject(node, path) {
  const extra = node.additionalProperties;
  if (extra !== undefined && extra !== false && extra !== true) {
    fail(path, "an object with fields takes no schema for other fields");
  }
}

/**
 * The rows of an object's field table, with `skip` left out. An inline object's fields follow
 * its row, named `field.name` (`field[].name` for an array of them).
 *
 * @param {any} node
 * @param {ReferenceContext} context
 * @param {string} path
 * @param {string[]} [skip]
 * @param {string} [prefix]
 */
export function fieldRows(node, context, path, skip = [], prefix = "") {
  checkKeywords(node, path);
  checkObject(node, path);
  const required = new Set(node.required ?? []);
  const rows = [];
  for (const [name, property] of Object.entries(node.properties ?? {})) {
    if (skip.includes(name)) continue;
    const at = `${path}/properties/${name}`;
    const nested = inlineObject(property);
    const value = term(property, context, at);
    if (
      nested === undefined &&
      JSON.stringify(value).includes('"k":"object"')
    ) {
      fail(at, "an inline object inside a union or a map");
    }
    rows.push({
      name: `${prefix}${name}`,
      term: value,
      required: required.has(name),
      default: property.default,
      limits: limitsOf(property, context, at),
      text: fieldText(property, context, at),
    });
    if (nested !== undefined) {
      rows.push(
        ...fieldRows(
          nested.node,
          context,
          at,
          [],
          `${prefix}${name}${nested.suffix}`,
        ).rows,
      );
    }
  }
  return {
    rows,
    open:
      node.additionalProperties === true ||
      node.additionalProperties === undefined,
  };
}

function isObjectWithFields(node) {
  return (
    typeof node === "object" &&
    node !== null &&
    node.type === "object" &&
    node.properties !== undefined
  );
}

function tagOf(branches) {
  if (!branches.every(isObjectWithFields)) return undefined;
  const [first, ...rest] = branches;
  return Object.keys(first.properties).find(
    (key) =>
      typeof first.properties[key].const === "string" &&
      rest.every((branch) => typeof branch.properties[key]?.const === "string"),
  );
}

function model(node, context, path) {
  checkKeywords(node, path);
  const branches = node.oneOf ?? node.anyOf;
  if (Array.isArray(branches)) {
    if (branches.every((branch) => typeof branch.const === "string")) {
      return {
        kind: "values",
        values: branches.map((branch, index) => {
          checkKeywords(branch, `${path}/${index}`);
          return {
            value: branch.const,
            text: proseText(
              branch.description ?? "",
              context,
              `${path}/${index}`,
            ),
          };
        }),
      };
    }
    const tag = tagOf(branches);
    if (tag !== undefined) {
      return {
        kind: "tagged",
        tag,
        variants: branches.map((branch, index) => {
          const at = `${path}/${index}`;
          return {
            tag,
            value: branch.properties[tag].const,
            text: proseText(branch.description ?? "", context, at),
            ...fieldRows(branch, context, at, [tag]),
          };
        }),
      };
    }
    return {
      kind: "forms",
      forms: branches.map((branch, index) => {
        const at = `${path}/${index}`;
        checkKeywords(branch, at);
        if (isObjectWithFields(branch)) {
          return {
            label: `{ ${Object.keys(branch.properties).join(", ")} }`,
            term: { k: "object" },
            limits: [],
            text: fieldText(branch, context, at),
            ...fieldRows(branch, context, at),
          };
        }
        return {
          term: term(branch, context, at),
          limits: limitsOf(branch, context, at),
          text: fieldText(branch, context, at),
        };
      }),
    };
  }
  if (Array.isArray(node.enum)) {
    return {
      kind: "values",
      values: node.enum.map((value) => ({ value, text: "" })),
    };
  }
  if (isObjectWithFields(node))
    return { kind: "object", ...fieldRows(node, context, path) };
  const value = term(node, context, path);
  return { kind: "scalar", term: value, limits: limitsOf(node, context, path) };
}

function defaultCell(row) {
  if (row.required) return "required";
  if (row.default !== undefined) return `default ${code(json(row.default))}`;
  return "optional";
}

function table(rows, context) {
  if (rows.length === 0) return ["No fields."];
  return [
    "| Field | Type | Required | Limits | Text |",
    "|---|---|---|---|---|",
    ...rows.map(
      (row) =>
        `| ${code(row.name)} | ${cell(piecesMarkdown(pieces(row.term, context), context))} | ${cell(defaultCell(row))} | ${cell(row.limits.join(", "))} | ${cell(row.text)} |`,
    ),
  ];
}

function objectLines(body, context) {
  const lines = table(body.rows, context);
  if (body.open && body.rows.length > 0)
    lines.push("", "Other fields are allowed.");
  return lines;
}

function bodyLines(body, context) {
  switch (body.kind) {
    case "object":
      return objectLines(body, context);
    case "scalar": {
      const type = piecesMarkdown(pieces(body.term, context), context);
      const limits =
        body.limits.length > 0 ? `; ${body.limits.join(", ")}` : "";
      return [`Type: ${type}${limits}.`];
    }
    case "values":
      return [
        "| Value | Text |",
        "|---|---|",
        ...body.values.map(
          (value) =>
            `| ${cell(code(json(value.value)))} | ${cell(value.text)} |`,
        ),
      ];
    case "tagged":
      return body.variants
        .flatMap((variant) => [
          "",
          `### ${body.tag}: ${json(variant.value)}`,
          "",
          ...(variant.text === "" ? [] : [variant.text, ""]),
          ...objectLines(variant, context),
        ])
        .slice(1);
    case "forms": {
      const lines = [
        "| Form | Limits | Text |",
        "|---|---|---|",
        ...body.forms.map(
          (form) =>
            `| ${cell(form.label === undefined ? piecesMarkdown(pieces(form.term, context), context) : code(form.label))} | ${cell(form.limits.join(", "))} | ${cell(form.text)} |`,
        ),
      ];
      for (const form of body.forms) {
        if (form.label === undefined) continue;
        lines.push(
          "",
          `### Form ${form.label}`,
          "",
          ...objectLines(form, context),
        );
      }
      return lines;
    }
    default:
      throw new Error(`unknown section body ${body.kind}`);
  }
}

function bodyNames(body, context) {
  const names = new Set();
  const rowsOf = (rows) => {
    for (const row of rows) termNames(row.term, context, names);
  };
  switch (body.kind) {
    case "object":
      rowsOf(body.rows);
      break;
    case "scalar":
      termNames(body.term, context, names);
      break;
    case "tagged":
      for (const variant of body.variants) rowsOf(variant.rows);
      break;
    case "forms":
      for (const form of body.forms) {
        termNames(form.term, context, names);
        rowsOf(form.rows ?? []);
      }
      break;
    default:
  }
  return names;
}

function section(heading, intro, body, context, self) {
  const lines = [`## ${heading}`, ""];
  for (const paragraph of intro) {
    if (paragraph !== "") lines.push(paragraph, "");
  }
  lines.push(...bodyLines(body, context), "");
  const names = bodyNames(body, context);
  names.delete(self);
  return { text: lines.join("\n"), refersTo: [...names] };
}

/**
 * The section of one definition: a level-2 heading that is its name, its description, then a
 * field table, one table per variant of a tagged union, the values of an enumeration, or the
 * forms of an untagged union. `refersTo` holds the names its types use.
 *
 * @param {string} name
 * @param {any} node
 * @param {ReferenceContext} context
 * @param {{ heading?: string, intro?: string[], skip?: string[] }} [options]
 */
export function definitionSection(name, node, context, options = {}) {
  const path = `#/$defs/${name}`;
  const description =
    typeof node.description === "string"
      ? proseText(node.description, context, path)
      : "";
  const body =
    options.skip === undefined
      ? model(node, context, path)
      : { kind: "object", ...fieldRows(node, context, path, options.skip) };
  return section(
    options.heading ?? name,
    [description, ...(options.intro ?? [])],
    body,
    context,
    name,
  );
}

const COMPOSITE_TERMS = {
  ref: (values) =>
    values.every(
      (value) =>
        value.name === values[0].name &&
        value.args !== undefined &&
        value.args.length === values[0].args?.length,
    ),
  array: (values) => values.every((value) => value.fixed === values[0].fixed),
  map: () => true,
  union: (values) =>
    values.every((value) => value.members.length === values[0].members.length),
};

function isTerm(value) {
  return (
    typeof value === "object" && value !== null && typeof value.k === "string"
  );
}

function isRecord(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function merge(values, key, where, differs) {
  const first = JSON.stringify(values[0]);
  if (values.every((value) => JSON.stringify(value) === first))
    return values[0];
  if (key === "limits") return [];
  if (key === "default") return undefined;
  if (values.every(isTerm)) {
    const kind = values[0].k;
    const composite =
      values.every((value) => value.k === kind) &&
      COMPOSITE_TERMS[kind]?.(values) === true;
    if (!composite) return differs(values, where);
    const parts = (pick) => (index) =>
      merge(
        values.map((value) => pick(value)[index]),
        "term",
        where,
        differs,
      );
    switch (kind) {
      case "ref":
        return {
          k: "ref",
          name: values[0].name,
          args: values[0].args.map((_, index) =>
            parts((value) => value.args)(index),
          ),
        };
      case "array": {
        const item = merge(
          values.map((value) => value.item),
          "term",
          where,
          differs,
        );
        return values[0].fixed === undefined
          ? { k: "array", item }
          : { k: "array", item, fixed: values[0].fixed };
      }
      case "map":
        return {
          k: "map",
          value: merge(
            values.map((value) => value.value),
            "term",
            where,
            differs,
          ),
        };
      default:
        return {
          k: "union",
          members: values[0].members.map((_, index) =>
            parts((value) => value.members)(index),
          ),
        };
    }
  }
  if (
    values.every(Array.isArray) &&
    values.every((value) => value.length === values[0].length)
  ) {
    return values[0].map((_, index) =>
      merge(
        values.map((value) => value[index]),
        undefined,
        where,
        differs,
      ),
    );
  }
  if (values.every(isRecord)) {
    const keys = Object.keys(values[0]).join();
    if (values.every((value) => Object.keys(value).join() === keys)) {
      const here =
        typeof values[0].name === "string"
          ? [...where, { field: values[0].name }]
          : typeof values[0].tag === "string" && values[0].rows !== undefined
            ? [
                ...where,
                { variant: `${values[0].tag}: ${json(values[0].value)}` },
              ]
            : where;
      return Object.fromEntries(
        Object.keys(values[0]).map((name) => [
          name,
          merge(
            values.map((value) => value[name]),
            name,
            here,
            differs,
          ),
        ]),
      );
    }
  }
  return fail(
    where.join(" "),
    `differs between instances: ${values.map((value) => JSON.stringify(value)).join(" / ")}`,
  );
}

function foldFamily(family, context, bindings) {
  const pending = [];
  const models = family.instances.map(({ name }) =>
    model(context.defs[name], context, `#/$defs/${name}`),
  );
  family.model = merge(models, undefined, [], (values, where) => {
    const slot = { k: "pending" };
    pending.push({ slot, values, where });
    return slot;
  });
  family.varies = [];
  const found = family.instances.map(() => []);
  for (const { slot, values, where } of pending) {
    const distinct = new Set(values.map(termKey));
    if (distinct.size === values.length) {
      Object.assign(slot, { k: "T" });
      values.forEach((value, index) => found[index].push(value));
      continue;
    }
    const groups = new Map();
    values.forEach((value, index) => {
      const key = termKey(value);
      if (!groups.has(key)) groups.set(key, { term: value, instances: [] });
      groups.get(key).instances.push(family.instances[index].name);
    });
    Object.assign(slot, union([...groups.values()].map((group) => group.term)));
    const fields = where
      .filter((step) => step.field !== undefined)
      .map((step) => step.field);
    const variant = where.find((step) => step.variant !== undefined)?.variant;
    family.varies.push({
      where: `${code(fields.join("."))}${variant === undefined ? "" : ` (${code(variant)})`}`,
      groups: [...groups.values()],
    });
  }
  family.instances.forEach(({ name, token }, index) => {
    if (found[index].some((value) => value.k === "tok" && value.t !== token)) {
      throw new Error(
        `${name} is not an instance of ${family.name}<T>: it mixes arguments`,
      );
    }
    const concrete = found[index].filter((value) => value.k !== "tok");
    const keys = new Set(concrete.map(termKey));
    if (keys.size > 1) {
      throw new Error(
        `${name} is not an instance of ${family.name}<T>: T is bound to ${[...keys].join(" and ")}`,
      );
    }
    if (concrete.length === 0) return;
    const previous = bindings.get(token);
    if (previous !== undefined && termKey(previous) !== termKey(concrete[0])) {
      throw new Error(`${token} is bound to two types`);
    }
    bindings.set(token, concrete[0]);
  });
  family.description = context.defs[family.instances[0].name].description;
}

/**
 * @typedef {object} FamilySpec
 * @property {string} name The family's name, as its section is headed.
 * @property {string[]} [instances] Its instances in order; by default every `<name>_<argument>`.
 */

/**
 * @typedef {object} ReferenceContext
 * @property {Record<string, any>} defs
 * @property {Record<string, number>} limits
 * @property {(name: string) => string} link The link target of a name's section.
 * @property {(name: string) => string} summary The first sentence of a name's description.
 * @property {Map<string, { family: string, token: string }>} instances
 * @property {Map<string, { name: string, instances: { name: string, token: string }[], model?: any, description?: string, varies?: any[] }>} families
 * @property {(token: string) => any} binding
 */

/**
 * A rendering context over `schema`'s definitions: the generic families folded from their
 * instances, the limits by name and the link to each name's section.
 *
 * @param {{ $defs?: Record<string, any> }} schema
 * @param {{ families?: FamilySpec[], limits?: Record<string, number>, link: (name: string) => string }} options
 * @returns {ReferenceContext}
 */
export function referenceContext(schema, options) {
  const specs = options.families ?? [];
  const byPrefix = new Set(
    specs
      .filter((spec) => spec.instances === undefined)
      .map((spec) => spec.name),
  );
  const defs = withWidestSplit(schema, byPrefix).$defs ?? {};
  const instances = new Map();
  const families = new Map();
  for (const spec of specs) {
    const names =
      spec.instances ??
      Object.keys(defs)
        .filter((name) => name.startsWith(`${spec.name}_`))
        .sort();
    if (names.length < 2)
      throw new Error(`family ${spec.name} has fewer than two instances`);
    const list = names.map((name, index) => {
      if (!Object.hasOwn(defs, name))
        throw new Error(`family ${spec.name}: no definition ${name}`);
      const token =
        spec.instances === undefined
          ? name.slice(spec.name.length + 1)
          : `#${index}`;
      return { name, token };
    });
    for (const { name, token } of list) {
      if (instances.has(name)) throw new Error(`${name} is in two families`);
      instances.set(name, { family: spec.name, token });
    }
    families.set(spec.name, { name: spec.name, instances: list });
  }
  const bindings = new Map();
  const context = {
    defs,
    limits: options.limits ?? {},
    link: options.link,
    summary(name) {
      const family = families.get(name);
      const node =
        family === undefined ? defs[name] : defs[family.instances[0].name];
      if (node === undefined) throw new Error(`no definition ${name}`);
      return typeof node.description === "string"
        ? firstSentence(node.description)
        : "";
    },
    instances,
    families,
    binding(token) {
      const bound = bindings.get(token);
      if (bound === undefined) throw new Error(`no type is bound to ${token}`);
      return bound;
    },
  };
  for (const family of families.values()) foldFamily(family, context, bindings);
  for (const family of families.values()) {
    for (const { token } of family.instances) context.binding(token);
  }
  return context;
}

/**
 * The section of a generic family (`Animated<T>`): its fields with `T`, and its instances.
 *
 * @param {string} family
 * @param {ReferenceContext} context
 * @param {{ heading?: string }} [options]
 */
export function familySection(family, context, options = {}) {
  const found = context.families.get(family);
  if (found === undefined) throw new Error(`no family ${family}`);
  const tokens = new Map(
    found.instances.map(({ name, token }) => [name, token]),
  );
  const argument = (name) =>
    piecesMarkdown(pieces({ k: "tok", t: tokens.get(name) }, context), context);
  const names = new Set();
  for (const { token } of found.instances)
    termNames(context.binding(token), context, names);
  const intro = [
    typeof found.description === "string"
      ? proseText(found.description, context, family)
      : "",
    `Generic: ${code(`${family}<T>`)}, where ${code("T")} is one of ${found.instances.map(({ name }) => argument(name)).join(", ")}.`,
    ...(found.varies ?? []).map(
      ({ where, groups }) =>
        `${where} depends on ${code("T")}: ${groups
          .map(
            (group) =>
              `${piecesMarkdown(pieces(group.term, context), context)} where ${code("T")} is ${group.instances.map(argument).join(", ")}`,
          )
          .join("; ")}.`,
    ),
  ];
  const result = section(
    options.heading ?? family,
    intro,
    found.model,
    context,
    family,
  );
  const refersTo = new Set([...result.refersTo, ...names]);
  refersTo.delete(family);
  return { text: result.text, refersTo: [...refersTo] };
}
