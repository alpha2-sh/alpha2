// Checks the built npm packages before they are packed.

import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(import.meta.dirname, "../packages/js/alpha2");
const manifest = JSON.parse(
  readFileSync(resolve(root, "package.json"), "utf8"),
);
for (const [subpath, target] of Object.entries(manifest.exports)) {
  if (typeof target === "string") {
    const path = target.includes("*") ? dirname(target) : target;
    if (!existsSync(resolve(root, path))) {
      throw new Error(`missing export target for ${subpath}: ${target}`);
    }
    continue;
  }
  for (const field of ["types", "import"]) {
    const condition = target[field];
    if (
      typeof condition !== "string" ||
      !existsSync(resolve(root, condition))
    ) {
      throw new Error(`missing ${field} target for ${subpath}: ${condition}`);
    }
  }
}

for (const requiredPath of [
  "dist",
  "wasm",
  "schema",
  "README.md",
  "LICENSE.md",
  "THIRD_PARTY_NOTICES.md",
]) {
  if (!manifest.files.includes(requiredPath)) {
    throw new Error(`npm package files must include ${requiredPath}`);
  }
}

const packaged = (specifier) => fileURLToPath(import.meta.resolve(specifier));
JSON.parse(
  readFileSync(packaged("alpha2/schema/project.v1.schema.json"), "utf8"),
);
const referenceIndex = JSON.parse(
  readFileSync(packaged("alpha2/schema/reference/index.json"), "utf8"),
);
if (
  !readFileSync(packaged("alpha2/schema/project.v1.d.ts"), "utf8").includes(
    "export interface Clip ",
  )
) {
  throw new Error("alpha2/schema/project.v1.d.ts does not declare Clip");
}
const clipGroup = referenceIndex.topics
  .find((topic) => topic.topic === "project")
  ?.groups.find((group) =>
    group.definitions.some((definition) => definition.name === "Clip"),
  );
if (clipGroup === undefined) {
  throw new Error("the packaged schema reference index has no Clip");
}
const clipFile = readFileSync(
  packaged(`alpha2/schema/reference/${clipGroup.file}`),
  "utf8",
).split("\n");
const clipStart = clipFile.indexOf("## Clip");
const clipEnd = clipFile.findIndex(
  (line, index) => index > clipStart && line.startsWith("## "),
);
if (
  clipStart < 0 ||
  !clipFile
    .slice(clipStart, clipEnd)
    .some((line) => line.startsWith("| `id` |"))
) {
  throw new Error(`the Clip section of ${clipGroup.file} has no id field`);
}
const [packed] = JSON.parse(
  execFileSync("npm", ["pack", "--dry-run", "--json", "--ignore-scripts"], {
    cwd: root,
    encoding: "utf8",
  }),
);
const packedFiles = new Set(packed.files.map((file) => file.path));
for (const path of [
  "dist/generated/project-schema.d.ts",
  "schema/README.md",
  "schema/project.v1.schema.json",
  "schema/reference/README.md",
  "schema/reference/index.json",
  ...referenceIndex.topics.flatMap((topic) =>
    topic.groups.map((group) => `schema/reference/${group.file}`),
  ),
]) {
  if (!packedFiles.has(path)) {
    throw new Error(`the packed alpha2 package lacks ${path}`);
  }
}
console.log(
  `the packed alpha2 package is ${packed.size} bytes (${packed.unpackedSize} unpacked) and carries the schema reference`,
);

const workspaceNotices = readFileSync(
  resolve(root, "../../../THIRD_PARTY_NOTICES.md"),
  "utf8",
);
const packageNotices = readFileSync(
  resolve(root, "THIRD_PARTY_NOTICES.md"),
  "utf8",
);
if (packageNotices !== workspaceNotices) {
  throw new Error("npm third-party notices differ from the workspace notices");
}

// Raise a budget when a feature needs it; do not contort code to fit. Keep each budget at least
// 20% over what the pinned toolchain builds, so feature work or a compiler release does not fail.
const wasmBudgets = {
  // Rust 1.99.0 builds 13,651,503 bytes.
  "alpha2_wasm_bg.wasm": 16_390_000,
  // Rust 1.99.0 builds 149,936 bytes.
  "alpha2_audio_worklet.wasm": 180_000,
  // Rust 1.99.0 builds 5,849,319 bytes.
  "alpha2_compose_bg.wasm": 7_020_000,
  // Rust 1.99.0 builds 5,671,743 bytes.
  "alpha2_extensions_bg.wasm": 6_810_000,
  // Rust 1.99.0 builds 6,699,588 bytes.
  "alpha2_extensions_pdf_bg.wasm": 8_100_000,
};
// First Chrome, Firefox and Safari per feature (webassembly.org/features.json), so a new toolchain
// default cannot raise the browser floor unseen. A feature that raises the floor also needs a
// probe in `detectBrowserCapabilities`.
const featureFloors = {
  "+mutable-globals": { Chrome: "74", Firefox: "61", Safari: "13.1" },
  "+nontrapping-fptoint": { Chrome: "75", Firefox: "64", Safari: "15" },
  "+sign-ext": { Chrome: "74", Firefox: "62", Safari: "14.1" },
  "+bulk-memory": { Chrome: "75", Firefox: "79", Safari: "15" },
  "+bulk-memory-opt": { Chrome: "75", Firefox: "79", Safari: "15" },
  "+multivalue": { Chrome: "85", Firefox: "78", Safari: "13.1" },
  "+reference-types": { Chrome: "96", Firefox: "79", Safari: "15" },
  "+call-indirect-overlong": { Chrome: "96", Firefox: "79", Safari: "15" },
  "+simd128": { Chrome: "91", Firefox: "89", Safari: "16.4" },
};
const versionParts = (version) => version.split(".").map(Number);
const later = (a, b) => {
  const [x, y] = [versionParts(a), versionParts(b)];
  for (let i = 0; i < Math.max(x.length, y.length); i += 1) {
    if ((x[i] ?? 0) !== (y[i] ?? 0)) return (x[i] ?? 0) > (y[i] ?? 0) ? a : b;
  }
  return a;
};
const floor = { Chrome: "0", Firefox: "0", Safari: "0" };

for (const [filename, budget] of Object.entries(wasmBudgets)) {
  const bytes = readFileSync(resolve(root, "wasm", filename));
  if (bytes.length < 8 || !bytes.subarray(0, 4).equals(Buffer.from("\0asm"))) {
    throw new Error(`invalid WebAssembly package asset: ${filename}`);
  }
  if (bytes.length > budget) {
    throw new Error(
      `${filename} is ${bytes.length} bytes, over its ${budget}-byte budget`,
    );
  }
  const features = targetFeatures(new WebAssembly.Module(bytes));
  if (!features.includes("+simd128")) {
    throw new Error(
      `${filename} was built without SIMD (target features: ${features.join(" ")})`,
    );
  }
  for (const feature of features) {
    const floors = featureFloors[feature];
    if (floors === undefined) {
      throw new Error(
        `${filename} declares ${feature}, whose browser support the floor does not account for; add it to featureFloors`,
      );
    }
    for (const browser of Object.keys(floor)) {
      floor[browser] = later(floor[browser], floors[browser]);
    }
  }
}

console.log(
  `the packaged modules need Chrome ${floor.Chrome}, Firefox ${floor.Firefox}, Safari ${floor.Safari}`,
);

function targetFeatures(module) {
  const [section] = WebAssembly.Module.customSections(
    module,
    "target_features",
  );
  if (section === undefined) return [];
  const bytes = new Uint8Array(section);
  let at = 0;
  const leb = () => {
    let value = 0;
    for (let shift = 0; ; shift += 7) {
      const byte = bytes[at++];
      value |= (byte & 0x7f) << shift;
      if (byte < 0x80) return value;
    }
  };
  const features = [];
  for (let count = leb(); count > 0; count -= 1) {
    const prefix = String.fromCharCode(bytes[at++]);
    const length = leb();
    features.push(
      prefix + new TextDecoder().decode(bytes.subarray(at, at + length)),
    );
    at += length;
  }
  return features;
}

const wasm = await import("../packages/js/alpha2/wasm/alpha2_wasm.js");
wasm.initSync({
  module: readFileSync(resolve(root, "wasm", "alpha2_wasm_bg.wasm")),
});
const rateTable = JSON.parse(
  readFileSync(
    resolve(root, "../../../tests/cases/video-rate-table.json"),
    "utf8",
  ),
);
for (const rateCase of rateTable.cases) {
  const resolved = JSON.parse(
    wasm.resolveRateControl(
      rateCase.codec,
      rateCase.width,
      rateCase.height,
      rateCase.frameRate.num,
      rateCase.frameRate.den,
      rateCase.level,
    ),
  );
  if (JSON.stringify(resolved) !== JSON.stringify(rateCase.expected)) {
    throw new Error(
      `wasm resolves ${JSON.stringify(rateCase)} to ${JSON.stringify(resolved)}`,
    );
  }
}
console.log(
  `validated ${rateTable.cases.length} pinned rate-control cases through the packaged wasm`,
);

const cargoVersion = (relativeManifest) => {
  const cargo = readFileSync(resolve(root, relativeManifest), "utf8");
  const direct = cargo.match(/^version = "([^"]+)"$/m)?.[1];
  const workspace = cargo.includes("version.workspace = true")
    ? readFileSync(resolve(root, "../../../Cargo.toml"), "utf8").match(
        /^version = "([^"]+)"$/m,
      )?.[1]
    : undefined;
  const version = direct ?? workspace;
  if (version === undefined)
    throw new Error(`missing version in ${relativeManifest}`);
  return version;
};
for (const cargoManifest of [
  "../../../crates/wasm/Cargo.toml",
  "../../../crates/audio-worklet/Cargo.toml",
]) {
  const version = cargoVersion(cargoManifest);
  if (version !== manifest.version) {
    throw new Error(
      `version mismatch: alpha2@${manifest.version} and ${cargoManifest}@${version}`,
    );
  }
}
console.log(
  `validated ${Object.keys(manifest.exports).length} alpha2 npm exports and wasm assets`,
);

const nodeRoot = resolve(root, "../node");
const nodeManifest = JSON.parse(
  readFileSync(resolve(nodeRoot, "package.json"), "utf8"),
);
for (const [subpath, target] of Object.entries(nodeManifest.exports)) {
  for (const field of ["types", "import"]) {
    const condition = target[field];
    if (
      typeof condition !== "string" ||
      !existsSync(resolve(nodeRoot, condition))
    ) {
      throw new Error(
        `missing @alpha2-sh/node ${field} target for ${subpath}: ${condition}`,
      );
    }
  }
}
for (const requiredPath of ["dist", "README.md", "LICENSE.md"]) {
  if (!nodeManifest.files.includes(requiredPath)) {
    throw new Error(
      `@alpha2-sh/node package files must include ${requiredPath}`,
    );
  }
}
if (
  nodeManifest.version !== manifest.version ||
  nodeManifest.dependencies?.alpha2 !== manifest.version
) {
  throw new Error("@alpha2-sh/node and alpha2 package versions must match");
}
console.log(
  `validated ${Object.keys(nodeManifest.exports).length} @alpha2-sh/node npm export and package metadata`,
);

const reactRoot = resolve(root, "../react");
const reactManifest = JSON.parse(
  readFileSync(resolve(reactRoot, "package.json"), "utf8"),
);
for (const [subpath, target] of Object.entries(reactManifest.exports)) {
  for (const field of ["types", "import"]) {
    const condition = target[field];
    if (
      typeof condition !== "string" ||
      !existsSync(resolve(reactRoot, condition))
    ) {
      throw new Error(
        `missing @alpha2-sh/react ${field} target for ${subpath}: ${condition}`,
      );
    }
  }
}
for (const requiredPath of ["dist", "README.md", "LICENSE.md"]) {
  if (!reactManifest.files.includes(requiredPath)) {
    throw new Error(
      `@alpha2-sh/react package files must include ${requiredPath}`,
    );
  }
}
if (
  reactManifest.version !== manifest.version ||
  reactManifest.peerDependencies?.alpha2 !== manifest.version
) {
  throw new Error("@alpha2-sh/react and alpha2 package versions must match");
}
console.log(
  `validated ${Object.keys(reactManifest.exports).length} @alpha2-sh/react npm export and package metadata`,
);

const editorRoot = resolve(root, "../editor");
const editorManifest = JSON.parse(
  readFileSync(resolve(editorRoot, "package.json"), "utf8"),
);
for (const [subpath, target] of Object.entries(editorManifest.exports)) {
  for (const field of ["types", "import"]) {
    if (!existsSync(resolve(editorRoot, target[field])))
      throw new Error(`Missing editor ${field} export: ${subpath}`);
  }
}
if (editorManifest.peerDependencies.alpha2 !== manifest.version)
  throw new Error("Editor peer version does not match tested SDK");
console.log(
  `validated ${Object.keys(editorManifest.exports).length} @alpha2-sh/editor npm exports`,
);
