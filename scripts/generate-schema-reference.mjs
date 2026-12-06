#!/usr/bin/env node
// usage: generate-schema-reference.mjs [--check]

import {
  mkdirSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, relative } from "node:path";

import {
  COMPOSE_REFERENCE,
  DIAGNOSTICS_REFERENCE,
  EFFECT_FILES,
  PROJECT_REFERENCE,
} from "./lib/reference-groups.mjs";
import {
  Placements,
  README,
  indexMarkdown,
  renderComposeTopic,
  renderDiagnosticsTopic,
  renderEffectsTopic,
  renderSchemaTopic,
  topicFiles,
  topicIndex,
} from "./lib/reference-set.mjs";
import { workspaceVersion } from "./lib/test-report.mjs";

const root = join(import.meta.dirname, "..");
const schemaDir = join(root, "schema");
const outDir = join(schemaDir, "reference");
const read = (name) => JSON.parse(readFileSync(join(schemaDir, name), "utf8"));

const limits = read("project-limits.v1.json");
const placements = new Placements();
const project = renderSchemaTopic(
  PROJECT_REFERENCE,
  read("project.v1.schema.json"),
  { limits, placements },
);
const compose = renderComposeTopic(
  COMPOSE_REFERENCE,
  {
    core: read("compose-core.v1.schema.json"),
    full: read("compose.v1.schema.json"),
    project: read("project.v1.schema.json"),
    projectFamilies: PROJECT_REFERENCE.families,
  },
  { limits, placements },
);
const effects = renderEffectsTopic(
  read("effects.v1.json"),
  EFFECT_FILES,
  placements,
);
const diagnostics = renderDiagnosticsTopic(
  read("diagnostic-codes.v1.json"),
  DIAGNOSTICS_REFERENCE,
  placements,
);
const topics = [
  topicIndex("project", project),
  topicIndex("compose", compose),
  topicIndex("effects", effects),
  topicIndex("diagnostics", diagnostics),
];

const files = new Map([
  ["README.md", README],
  ...topicFiles("project", "schema/project.v1.schema.json", project),
  ...topicFiles("compose", "schema/compose-core.v1.schema.json", compose),
  ...topicFiles("effects", "schema/effects.v1.json", effects),
  ...topicFiles("diagnostics", "schema/diagnostic-codes.v1.json", diagnostics),
  ["index.md", indexMarkdown(topics, placements)],
  [
    "index.json",
    JSON.stringify({ engine: workspaceVersion(), topics }, null, 2) + "\n",
  ],
]);
for (const [path, text] of files) {
  if (/[^\x09\x0a\x20-\x7e]/.test(text)) {
    throw new Error(`schema/reference/${path} has a non-ASCII character`);
  }
}

function committed(dir) {
  return readdirSync(dir, { withFileTypes: true, recursive: true })
    .filter((entry) => entry.isFile())
    .map((entry) => relative(outDir, join(entry.parentPath, entry.name)));
}

if (process.argv.includes("--check")) {
  let stale = false;
  let present = [];
  try {
    present = committed(outDir);
  } catch {
    // A missing directory is reported file by file below.
  }
  for (const path of present) {
    if (!files.has(path)) {
      console.error(`schema/reference/${path} is not generated; remove it`);
      stale = true;
    }
  }
  for (const [path, text] of files) {
    let current;
    try {
      current = readFileSync(join(outDir, path), "utf8");
    } catch {
      current = undefined;
    }
    if (current !== text) {
      console.error(
        `schema/reference/${path} is stale; run \`npm run generate:schema\` and commit the result`,
      );
      stale = true;
    }
  }
  if (stale) process.exit(1);
} else {
  rmSync(outDir, { recursive: true, force: true });
  for (const [path, text] of files) {
    mkdirSync(dirname(join(outDir, path)), { recursive: true });
    writeFileSync(join(outDir, path), text);
  }
}
