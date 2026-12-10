#!/usr/bin/env node
// Generates the TypeScript and Python project and compose types from the JSON schemas in schema/,
// and the TypeScript table of built-in effects from schema/effects.v1.json.
// `--check` writes nothing and fails when a committed file is stale.
//
//   node scripts/generate-project-types.mjs [--check]

import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { format, resolveConfig } from "prettier";

import {
  pythonComposeTypes,
  pythonProjectTypes,
} from "./lib/python-project-types.mjs";
import { withWidestSplit } from "./lib/split-mode.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const schemaPath = join(root, "schema/project.v1.schema.json");
const limitsPath = join(root, "schema/project-limits.v1.json");
const outPath = join(
  root,
  "packages/js/alpha2/src/generated/project-schema.ts",
);
const shapePath = join(
  root,
  "packages/js/alpha2/src/generated/project-shape.ts",
);
const pythonPath = join(root, "packages/python/alpha2/src/alpha2/types.py");
const composeSchemaPath = join(root, "schema/compose.v1.schema.json");
const composeOutPath = join(
  root,
  "packages/js/alpha2/src/generated/compose-schema.ts",
);
const effectsPath = join(root, "schema/effects.v1.json");
const builtinEffectsPath = join(
  root,
  "packages/js/alpha2/src/generated/builtin-effects.ts",
);
const pythonComposePath = join(
  root,
  "packages/python/alpha2/src/alpha2/compose_types.py",
);
const easingPresetsPath = join(root, "schema/easing-presets.v1.json");
const easingPresetsOutPath = join(
  root,
  "packages/js/alpha2/src/generated/easing-presets.ts",
);
const pythonEasingPresetsPath = join(
  root,
  "packages/python/alpha2/src/alpha2/easing_presets.py",
);

/** schemars names an instance `Name_Arg`; each becomes one TypeScript generic `Name<T>`. */
const GENERICS = new Set(["Animated", "Keyframed", "Keyframe", "Styled"]);
const WIDENED_IN_GENERICS = new Map([
  ["TimingInterpolation", "Interpolation"],
  ["ExtrapolationWithoutOffset", "Extrapolation"],
  ["HoldExtrapolation", "Extrapolation"],
]);

const PRIMITIVE_ARGUMENTS = new Map([
  ["float", "number"],
  ["double", "number"],
  ["int32", "number"],
  ["int64", "number"],
  ["uint16", "number"],
  ["uint32", "number"],
  ["uint64", "number"],
  ["string", "string"],
]);

const schema = JSON.parse(readFileSync(schemaPath, "utf8"));
const limits = JSON.parse(readFileSync(limitsPath, "utf8"));
const typedSchema = withWidestSplit(schema, GENERICS);
const composeSchema = JSON.parse(readFileSync(composeSchemaPath, "utf8"));
const typedComposeSchema = withWidestSplit(composeSchema, GENERICS);

function refName(ref) {
  const prefix = "#/$defs/";
  if (!ref.startsWith(prefix)) throw new Error(`unsupported $ref ${ref}`);
  return ref.slice(prefix.length);
}

function genericInstance(name) {
  const split = name.indexOf("_");
  if (split < 0) return undefined;
  const base = name.slice(0, split);
  return GENERICS.has(base) ? [base, name.slice(split + 1)] : undefined;
}

function docText(text) {
  return text
    .replace(/\[`([^`]+)`\](\([^)]*\))?/g, "`$1`")
    .replace(/`(?:crate|Self)::/g, "`")
    .trim();
}

function docComment(lines, indent = "") {
  const body = lines
    .filter((line) => line !== undefined)
    .join("\n\n")
    .split("\n");
  if (body.length === 0 || (body.length === 1 && body[0] === "")) return "";
  return (
    `${indent}/**\n` +
    body.map((line) => `${indent} *${line ? ` ${line}` : ""}`).join("\n") +
    `\n${indent} */\n`
  );
}

function schemaDoc(node) {
  const lines = [];
  if (typeof node.description === "string") {
    lines.push(docText(node.description));
  }
  if (node.default !== undefined) {
    const value = JSON.stringify(node.default);
    if (value.length <= 80) lines.push(`@defaultValue \`${value}\``);
  }
  return lines;
}

/** Editors show no comment on a union member, so its description moves onto its tag property. */
function documentedTag(variant) {
  if (typeof variant.description !== "string" || variant.type !== "object") {
    return variant;
  }
  const properties = { ...variant.properties };
  const tag = Object.keys(properties).find(
    (name) =>
      properties[name].const !== undefined &&
      properties[name].description === undefined,
  );
  if (tag === undefined) return variant;
  properties[tag] = { ...properties[tag], description: variant.description };
  return { ...variant, properties };
}

function fieldsIgnoreValueType(variant) {
  return ["data", "split"].includes(variant?.properties?.mode?.const);
}

function isIdentifier(name) {
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(name);
}

function enumValues(node) {
  if (
    Array.isArray(node.enum) &&
    node.enum.every((v) => typeof v === "string")
  ) {
    return node.enum;
  }
  const variants = node.oneOf ?? node.anyOf;
  if (
    Array.isArray(variants) &&
    variants.every((variant) => typeof variant.const === "string")
  ) {
    return variants.map((variant) => variant.const);
  }
  return undefined;
}

const upperSnake = (name) =>
  name.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toUpperCase();

/**
 * @param {any} targetSchema
 * @param {{ root: string, header: string, limits?: Record<string, any>, projectSchema?: any }} options
 */
function typescriptTypes(
  targetSchema,
  { root: rootName, header, limits: schemaLimits = {}, projectSchema },
) {
  const defs = targetSchema.$defs ?? {};
  const projectDefs = projectSchema?.$defs ?? {};
  const externalPrefix =
    typeof projectSchema?.$id === "string"
      ? `${projectSchema.$id}#/$defs/`
      : undefined;
  const importedProjectTypes = new Set();

  function argumentType(argument, availableDefs, recordImport) {
    if (argument in availableDefs) {
      if (recordImport) importedProjectTypes.add(argument);
      return argument;
    }
    const primitive = PRIMITIVE_ARGUMENTS.get(argument);
    if (primitive === undefined) {
      throw new Error(`unknown generic argument ${argument}`);
    }
    return primitive;
  }

  function renderRef(ref, generic) {
    if (externalPrefix !== undefined && ref.startsWith(externalPrefix)) {
      const name = ref.slice(externalPrefix.length);
      if (!(name in projectDefs)) {
        throw new Error(`dangling external $ref ${ref}`);
      }
      const instance = genericInstance(name);
      if (instance !== undefined) {
        const [base, argument] = instance;
        importedProjectTypes.add(base);
        return `${base}<${argumentType(argument, projectDefs, true)}>`;
      }
      importedProjectTypes.add(name);
      return name;
    }
    const name = refName(ref);
    if (generic !== undefined && name === generic.argument) return "T";
    if (generic !== undefined && WIDENED_IN_GENERICS.has(name)) {
      return WIDENED_IN_GENERICS.get(name);
    }
    const instance = genericInstance(name);
    if (instance !== undefined) {
      const [base, argument] = instance;
      if (generic !== undefined && argument === generic.argument) {
        return `${base}<T>`;
      }
      return `${base}<${argumentType(argument, defs, false)}>`;
    }
    if (!(name in defs)) throw new Error(`dangling $ref ${ref}`);
    return name;
  }

  function render(node, generic, options = {}) {
    if (node === true) return "unknown";
    if (typeof node !== "object" || node === null) {
      throw new Error(`unsupported schema ${JSON.stringify(node)}`);
    }
    if (node.$ref !== undefined) {
      const referenced = renderRef(node.$ref, generic);
      if (node.properties !== undefined) {
        return `(${referenced} & ${renderObject({ ...node, $ref: undefined, additionalProperties: false }, generic)})`;
      }
      return referenced;
    }
    if (node.const !== undefined) return JSON.stringify(node.const);
    if (Array.isArray(node.enum)) {
      return node.enum.map((value) => JSON.stringify(value)).join(" | ");
    }
    const variants = node.oneOf ?? node.anyOf;
    if (Array.isArray(variants)) {
      const union = variants
        .map(
          (variant) =>
            `\n| ${render(
              documentedTag(variant),
              fieldsIgnoreValueType(variant) ? undefined : generic,
              node.properties !== undefined
                ? { allowImplicitAdditional: true }
                : {},
            )}`,
        )
        .join("");
      if (node.properties !== undefined) {
        return `${renderObject(node, generic, { allowImplicitAdditional: true })} & (${union}\n)`;
      }
      return union;
    }
    if (Array.isArray(node.type)) {
      return node.type
        .map((type) => render({ ...node, type }, generic, options))
        .join(" | ");
    }
    if (
      generic !== undefined &&
      !(generic.argument in defs) &&
      (node.format === generic.argument ||
        (generic.argument === "string" &&
          node.type === "string" &&
          node.format === undefined))
    ) {
      return "T";
    }
    switch (node.type) {
      case "null":
        return "null";
      case "boolean":
        return "boolean";
      case "string":
        return "string";
      case "integer":
      case "number":
        return "number";
      case "array":
        return renderArray(node, generic);
      case "object":
        return renderObject(node, generic, options);
      default:
        throw new Error(`unsupported schema ${JSON.stringify(node)}`);
    }
  }

  function renderArray(node, generic) {
    if (Array.isArray(node.prefixItems)) {
      return `readonly [${node.prefixItems.map((item) => render(item, generic)).join(", ")}]`;
    }
    const item = render(node.items ?? true, generic);
    if (
      Number.isInteger(node.minItems) &&
      node.minItems === node.maxItems &&
      node.minItems <= 16
    ) {
      return `readonly [${Array(node.minItems).fill(item).join(", ")}]`;
    }
    return `readonly (${item})[]`;
  }

  function renderObject(node, generic, options = {}) {
    const properties = node.properties ?? {};
    const required = new Set(node.required ?? []);
    const names = Object.keys(properties);
    if (names.length === 0) {
      const values = node.additionalProperties;
      if (typeof values === "object" && values !== null) {
        return `Readonly<Record<string, ${render(values, generic)}>>`;
      }
      if (values === true || values === undefined) {
        return "Readonly<Record<string, unknown>>";
      }
      return "Readonly<Record<string, never>>";
    }
    if (
      node.additionalProperties !== false &&
      node.additionalProperties !== true &&
      !options.allowImplicitAdditional
    ) {
      throw new Error(
        `object with properties must reject unknown fields: ${names.join(", ")}`,
      );
    }
    const members = names.map((name) => {
      const property = properties[name];
      const key = isIdentifier(name) ? name : JSON.stringify(name);
      const optional = required.has(name) ? "" : "?";
      return `${docComment(schemaDoc(property), "  ")}  readonly ${key}${optional}: ${render(property, generic)};`;
    });
    if (node.additionalProperties === true) {
      members.push("  readonly [key: string]: unknown;");
    }
    return `{\n${members.join("\n")}\n}`;
  }

  function declaration(name, node, generic) {
    const doc = docComment(schemaDoc({ description: node.description }));
    const typeName = generic === undefined ? name : `${name}<T>`;
    if (
      node.type === "object" &&
      node.properties !== undefined &&
      node.oneOf === undefined &&
      node.anyOf === undefined &&
      node.$ref === undefined
    ) {
      return `${doc}export interface ${typeName} ${renderObject(node, generic)}\n`;
    }
    return `${doc}export type ${typeName} = ${render(node, generic)};\n`;
  }

  const declarations = [];

  const instances = new Map();
  for (const name of Object.keys(defs)) {
    const instance = genericInstance(name);
    if (instance === undefined) continue;
    const [base, argument] = instance;
    if (!instances.has(base)) instances.set(base, []);
    instances.get(base).push({ name, argument });
  }
  const genericDeclarations = new Map();
  for (const [base, list] of instances) {
    const template = list.find(({ argument }) => argument in defs);
    if (template === undefined) {
      throw new Error(`generic ${base} has no instance with a named argument`);
    }
    const text = declaration(base, defs[template.name], {
      argument: template.argument,
    });
    for (const { name, argument } of list) {
      const other = declaration(base, defs[name], { argument });
      if (other !== text) {
        throw new Error(`${name} is not an instance of ${base}<T>:\n${other}`);
      }
    }
    genericDeclarations.set(base, text);
  }

  declarations.push(
    declaration(rootName, {
      ...targetSchema,
      description: targetSchema.description,
    }),
  );
  const ordered = [
    ...Object.keys(defs).filter((name) => genericInstance(name) === undefined),
    ...genericDeclarations.keys(),
  ].sort();
  for (const name of ordered) {
    declarations.push(
      genericDeclarations.get(name) ?? declaration(name, defs[name]),
    );
  }

  const constants = Object.entries(schemaLimits).map(
    ([name, value]) =>
      `/** Mirrors \`alpha2_model::${name}\`. */\nexport const ${name} = ${JSON.stringify(value)};\n`,
  );

  const enumerations = Object.keys(defs)
    .sort()
    .flatMap((name) => {
      const values = enumValues(defs[name]);
      if (values === undefined) return [];
      return [
        `/** Every {@link ${name}}, in the model's order. */\n` +
          `export const ${upperSnake(name)}_VALUES: readonly ${name}[] = ${JSON.stringify(values)};\n`,
      ];
    });

  const imports =
    importedProjectTypes.size === 0
      ? []
      : [
          `import type {\n${[...importedProjectTypes]
            .sort()
            .map((name) => `  ${name},`)
            .join("\n")}\n} from "./project-schema.js";\n`,
        ];

  return [
    header,
    ...imports,
    ...constants,
    ...enumerations,
    ...declarations,
  ].join("\n");
}

const source = typescriptTypes(typedSchema, {
  root: "Project",
  header:
    "// Generated by scripts/generate-project-types.mjs from\n" +
    "// schema/project.v1.schema.json and schema/project-limits.v1.json.\n" +
    "// Do not edit; change the Rust model and run `npm run generate:schema`.\n",
  limits,
});

const composeSource = typescriptTypes(typedComposeSchema, {
  root: "ComposeSpec",
  header:
    "// Generated by scripts/generate-project-types.mjs from\n" +
    "// schema/compose.v1.schema.json.\n" +
    "// Do not edit; change the Rust spec and run `npm run generate:schema`.\n",
  projectSchema: typedSchema,
});

const SHAPE_KEYWORDS = new Set([
  "$ref",
  "$defs",
  "type",
  "properties",
  "required",
  "additionalProperties",
  "enum",
  "const",
  "oneOf",
  "anyOf",
  "items",
  "prefixItems",
  "minItems",
  "maxItems",
  "maxProperties",
  "minimum",
  "maximum",
  "minLength",
  "pattern",
]);

const SHAPE_FORMATS = new Set(["float", "uint16", "uint32", "uint64", "int64"]);

/** The schema without prose, for `validateProject` and `canonicalProject` at run time. */
function shapeOnly(node, key) {
  if (Array.isArray(node)) return node.map((item) => shapeOnly(item));
  if (typeof node !== "object" || node === null) return node;
  const kept = {};
  for (const [name, value] of Object.entries(node)) {
    // Under `properties` and `$defs` the keys are names, not keywords.
    if (key === "properties" || key === "$defs") {
      kept[name] = shapeOnly(value);
    } else if (SHAPE_KEYWORDS.has(name)) {
      kept[name] = shapeOnly(value, name);
    } else if (name === "default") {
      // A value, not a schema; `canonicalProject` writes it in.
      kept[name] = value;
    } else if (name === "format") {
      if (!SHAPE_FORMATS.has(value)) {
        throw new Error(`unsupported schema format ${value}`);
      }
      kept[name] = value;
    } else if (
      name !== "description" &&
      name !== "title" &&
      name !== "$schema" &&
      name !== "$id"
    ) {
      throw new Error(`unsupported schema keyword ${name}`);
    }
  }
  return kept;
}

const shapeSource =
  "// Generated by scripts/generate-project-types.mjs from\n" +
  "// schema/project.v1.schema.json. Do not edit.\n\n" +
  "/** The project schema's shape rules, without its documentation. */\n" +
  `export const PROJECT_SHAPE: unknown = ${JSON.stringify(shapeOnly(schema))};\n`;

/** What validation reads of each built-in: its contract without labels or defaults. */
function builtinEffectRules(catalog) {
  const rules = {};
  for (const spec of [
    ...catalog.effects,
    ...catalog.transitions,
    ...catalog.generators,
  ]) {
    rules[spec.id] = {
      version: spec.version,
      kind: spec.kind,
      inputs: spec.inputs.map((input) => input.name),
      resources: spec.resources.map((resource) => resource.name),
      params: Object.fromEntries(
        spec.params.map((param) => [
          param.name,
          {
            type: param.type,
            ...(param.min === null ? {} : { min: param.min }),
            ...(param.max === null ? {} : { max: param.max }),
            ...(param.type === "enum"
              ? { choices: param.enumValues.length }
              : {}),
          },
        ]),
      ),
    };
  }
  return rules;
}

const builtinEffectsSource =
  "// Generated by scripts/generate-project-types.mjs from\n" +
  "// schema/effects.v1.json. Do not edit.\n\n" +
  'import type { BuiltinEffectRules } from "../project.js";\n\n' +
  "/** Each built-in effect, transition and generator's contract, by id. */\n" +
  `export const BUILTIN_EFFECT_RULES: Readonly<Record<string, BuiltinEffectRules>> = ${JSON.stringify(
    builtinEffectRules(JSON.parse(readFileSync(effectsPath, "utf8"))),
  )};\n`;

const easingPresets = JSON.parse(readFileSync(easingPresetsPath, "utf8"));
const presetEntries = (key) =>
  Object.fromEntries(
    Object.entries(easingPresets).map(([name, easing]) => [key(name), easing]),
  );
const easingPresetsSource =
  "// Generated by scripts/generate-project-types.mjs from\n" +
  "// schema/easing-presets.v1.json. Do not edit.\n\n" +
  'import type { Easing } from "./project-schema.js";\n\n' +
  "/**\n * The named easings: the CSS curves, `stepStart` and `stepEnd`, and the `easeIn`, `easeOut` and\n" +
  " * `easeInOut` form of `Sine`, `Quad`, `Cubic`, `Quart`, `Quint`, `Expo`, `Circ`, `Back`, `Elastic`\n" +
  " * and `Bounce`. A family is an exact `cubic_bezier` where one exists and a `points` table within\n" +
  " * 0.0005 of its equation otherwise.\n */\n" +
  `export const EASING_PRESETS = ${JSON.stringify(
    presetEntries((name) =>
      name.replace(/-(.)/g, (_, letter) => letter.toUpperCase()),
    ),
  )} as const satisfies Readonly<Record<string, Easing>>;\n`;
const pythonEasingPresetsSource =
  "# Generated by scripts/generate-project-types.mjs from\n" +
  "# schema/easing-presets.v1.json.\n" +
  "# Do not edit; change the Rust model and run `npm run generate:schema`.\n" +
  '"""The named easings, by name: the CSS curves, the two step easings and the easing families."""\n\n' +
  "from __future__ import annotations\n\n" +
  "import json\n" +
  "from collections.abc import Mapping\n" +
  "from typing import cast\n\n" +
  "from .types import Easing\n\n" +
  "EASING_PRESETS: Mapping[str, Easing] = cast(\n" +
  '    "Mapping[str, Easing]",\n' +
  "    json.loads(\n" +
  Object.entries(presetEntries((name) => name.replaceAll("-", "_")))
    .map(
      ([name, easing], index, all) =>
        `        '${index === 0 ? "{" : ""}${JSON.stringify(name)}: ${JSON.stringify(easing)}${index + 1 === all.length ? "}" : ","}'\n`,
    )
    .join("") +
  "    ),\n" +
  ")\n";

const outputs = [
  [outPath, source],
  [composeOutPath, composeSource],
  [easingPresetsOutPath, easingPresetsSource],
  [pythonEasingPresetsPath, pythonEasingPresetsSource],
  [builtinEffectsPath, builtinEffectsSource],
  [shapePath, shapeSource],
  [pythonPath, pythonProjectTypes(typedSchema, limits)],
  [pythonComposePath, pythonComposeTypes(typedComposeSchema, typedSchema)],
];
let stale = false;
for (const [path, text] of outputs) {
  // Prettier formats the TypeScript; the Python is written formatted.
  const formatted = path.endsWith(".py")
    ? text
    : await format(text, {
        ...(await resolveConfig(path)),
        filepath: path,
      });
  if (process.argv.includes("--check")) {
    let committed = "";
    try {
      committed = readFileSync(path, "utf8");
    } catch {
      // Reported as stale below.
    }
    if (committed !== formatted) {
      console.error(
        `${path} is stale; run \`npm run generate:schema\` and commit the result`,
      );
      stale = true;
    }
  } else {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, formatted);
  }
}
if (stale) process.exit(1);
