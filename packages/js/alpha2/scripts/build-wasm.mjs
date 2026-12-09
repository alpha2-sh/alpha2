// Builds the wasm modules into `wasm/` with pinned wasm-bindgen and Binaryen, plus crate licenses.
//   node scripts/build-wasm.mjs [--clean]

import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  renameSync,
  rmSync,
  rmdirSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";

const WASM_BINDGEN_VERSION = "0.2.128";
const BINARYEN_VERSION = "132";

/** `bindgen: null` writes a bare `<name>.wasm`; otherwise glue is named after `name`. */
const modules = [
  {
    crate: "alpha2-wasm",
    artifact: "alpha2_wasm",
    name: "alpha2_wasm",
    bindgen: [],
  },
  // The compose compiler, loaded only by pages that write specs.
  {
    crate: "alpha2-compose-wasm",
    artifact: "alpha2_compose_wasm",
    name: "alpha2_compose",
    bindgen: [],
  },
  {
    crate: "alpha2-audio-worklet",
    artifact: "alpha2_audio_worklet",
    name: "alpha2_audio_worklet",
    bindgen: null,
  },
  // A provider panic aborts the instance; `alpha2/extensions` replaces it with
  // `__wbg_reset_state_async`.
  {
    crate: "alpha2-extensions-web",
    artifact: "alpha2_extensions_web",
    name: "alpha2_extensions",
    bindgen: ["--experimental-reset-state-function"],
    asyncReset: true,
  },
  {
    crate: "alpha2-extensions-pdf-web",
    artifact: "alpha2_extensions_pdf_web",
    name: "alpha2_extensions_pdf",
    bindgen: ["--experimental-reset-state-function"],
    asyncReset: true,
    // Its own cargo build, so feature unification does not put PDF in the main extension module.
    separate: true,
  },
];

const SYNC_INSTANCE =
  "wasmInstance = new WebAssembly.Instance(wasmModule, __wbg_get_imports());";

/**
 * Adds `__wbg_reset_state_async`, the glue's own `__wbg_reset_state` with an instance from
 * `WebAssembly.instantiate`. It instantiates before resetting, so a failed restart changes nothing.
 */
function addAsyncReset(glue, types) {
  const text = readFileSync(glue, "utf8");
  const reset =
    /^export function __wbg_reset_state \(\) \{\n([\s\S]*?)^\}$/m.exec(text);
  if (reset === null || reset[1].split(SYNC_INSTANCE).length !== 2)
    throw new Error(
      `${glue}: __wbg_reset_state is not the shape wasm-bindgen ${WASM_BINDGEN_VERSION} writes`,
    );
  const body = reset[1].replace(SYNC_INSTANCE, "wasmInstance = instance;");
  appendFileSync(
    glue,
    "\nexport async function __wbg_reset_state_async () {\n" +
      "    const instance = await WebAssembly.instantiate(wasmModule, __wbg_get_imports());\n" +
      body +
      "}\n",
  );
  appendFileSync(
    types,
    "export function __wbg_reset_state_async(): Promise<void>;\n",
  );
}

const { values: flags } = parseArgs({
  options: { clean: { type: "boolean", default: false } },
});

const packageRoot = resolve(import.meta.dirname, "..");
const workspace = resolve(packageRoot, "../../..");
const out = join(packageRoot, "wasm");
const LICENSES = "rust-crate-licenses.md";
const TEMP_PREFIX = ".tmp-";

const run = (command, args, options = {}) =>
  execFileSync(command, args, { cwd: workspace, stdio: "inherit", ...options });
const output = (command, args) =>
  execFileSync(command, args, { cwd: workspace, encoding: "utf8" });
const runAsync = (command, args) =>
  new Promise((done, fail) => {
    const child = spawn(command, args, { cwd: workspace, stdio: "inherit" });
    child.on("error", fail);
    child.on("exit", (code, signal) =>
      code === 0
        ? done(undefined)
        : fail(
            new Error(
              `${command} ${args.join(" ")} failed (${signal ?? `exit ${code}`})`,
            ),
          ),
    );
  });

const sha256 = (data) => createHash("sha256").update(data).digest("hex");
const fileSha256 = (path) => sha256(readFileSync(path));

function filesUnder(dir) {
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) =>
      relative(dir, join(entry.parentPath, entry.name)).split(sep).join("/"),
    )
    .sort();
}

const hashes = (dir, files) =>
  Object.fromEntries(files.map((file) => [file, fileSha256(join(dir, file))]));

const outputsMatch = (entry) =>
  entry !== undefined &&
  Object.entries(entry.outputs).every(
    ([file, hash]) =>
      existsSync(join(out, file)) && fileSha256(join(out, file)) === hash,
  );

const bindgenVersion = output("wasm-bindgen", ["--version"]).split(/\s+/)[1];
if (bindgenVersion !== WASM_BINDGEN_VERSION) {
  console.error(
    `wasm-bindgen CLI ${WASM_BINDGEN_VERSION} is required; found ${bindgenVersion}`,
  );
  process.exit(1);
}
// Binaryen's node script, not the `.bin` shim, which Windows cannot exec.
const wasmOpt = join(workspace, "node_modules/binaryen/bin/wasm-opt");
const runWasmOpt = (args) => runAsync(process.execPath, [wasmOpt, ...args]);
let binaryenVersion;
try {
  binaryenVersion = output(process.execPath, [wasmOpt, "--version"]).split(
    /\s+/,
  )[2];
} catch {
  console.error("pinned wasm-opt is required; run npm ci");
  process.exit(1);
}
if (binaryenVersion !== BINARYEN_VERSION) {
  console.error(
    `Binaryen ${BINARYEN_VERSION} is required; found ${binaryenVersion}`,
  );
  process.exit(1);
}
// The size budgets in scripts/check-npm-package.mjs assume the pinned Rust release.
run("sh", [join(workspace, "scripts/lib/check-rust-toolchain.sh")], {
  stdio: ["ignore", "ignore", "inherit"],
});

// CARGO_TARGET_DIR or a cargo config can move cargo's output.
const metadata = JSON.parse(
  output("cargo", [
    "metadata",
    "--format-version",
    "1",
    "--no-deps",
    "--manifest-path",
    join(workspace, "Cargo.toml"),
  ]),
);
const cargoOut = join(
  metadata.target_directory,
  "wasm32-unknown-unknown/release",
);
const stampPath = join(metadata.target_directory, "wasm-build-stamp.json");

if (flags.clean) rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
for (const entry of readdirSync(out))
  if (entry.startsWith(TEMP_PREFIX))
    rmSync(join(out, entry), { recursive: true, force: true });

let stamp = { modules: {}, licenses: undefined };
if (!flags.clean && existsSync(stampPath)) {
  try {
    stamp = { ...stamp, ...JSON.parse(readFileSync(stampPath, "utf8")) };
  } catch {
    // An unreadable stamp means every output is rebuilt.
  }
}

// Optimize for speed (readback and worklet DSP throughput); SIMD comes from .cargo/config.toml.
const cargoBuild = (crates) =>
  run("cargo", [
    "build",
    "--manifest-path",
    join(workspace, "Cargo.toml"),
    ...crates.flatMap((crate) => ["-p", crate]),
    "--release",
    "--target",
    "wasm32-unknown-unknown",
  ]);
cargoBuild(
  modules.filter((module) => !module.separate).map((module) => module.crate),
);
for (const module of modules.filter((module) => module.separate))
  cargoBuild([module.crate]);

const scriptSha256 = fileSha256(import.meta.filename);

async function buildModule(module, artifact) {
  const { name, bindgen } = module;
  const scratch = join(out, `${TEMP_PREFIX}${name}`);
  mkdirSync(scratch);
  if (bindgen === null) {
    await runWasmOpt(["-O3", artifact, "-o", join(scratch, `${name}.wasm`)]);
  } else {
    await runAsync("wasm-bindgen", [
      "--target",
      "web",
      "--out-dir",
      scratch,
      "--out-name",
      name,
      ...bindgen,
      artifact,
    ]);
    if (module.asyncReset)
      addAsyncReset(join(scratch, `${name}.js`), join(scratch, `${name}.d.ts`));
    const wasm = join(scratch, `${name}_bg.wasm`);
    const optimized = join(scratch, `${name}_bg.opt.wasm`);
    await runWasmOpt(["-O3", wasm, "-o", optimized]);
    renameSync(optimized, wasm);
  }
  const files = filesUnder(scratch);
  const outputs = hashes(scratch, files);
  for (const file of files) {
    mkdirSync(dirname(join(out, file)), { recursive: true });
    renameSync(join(scratch, file), join(out, file));
  }
  rmSync(scratch, { recursive: true, force: true });
  return outputs;
}

const jobs = modules.map(async (module) => {
  const artifact = join(cargoOut, `${module.artifact}.wasm`);
  const key = sha256(
    JSON.stringify({
      artifact: fileSha256(artifact),
      wasmBindgen: WASM_BINDGEN_VERSION,
      binaryen: BINARYEN_VERSION,
      bindgen: module.bindgen,
      asyncReset: module.asyncReset ?? false,
      script: scriptSha256,
    }),
  );
  const previous = stamp.modules[module.name];
  if (previous?.key === key && outputsMatch(previous)) {
    console.log(`${module.name}: up to date`);
    return;
  }
  delete stamp.modules[module.name];
  stamp.modules[module.name] = {
    key,
    outputs: await buildModule(module, artifact),
  };
});

const licenseCrates = modules.map((module) => module.crate);
let cargoAbout;
try {
  cargoAbout = output("cargo", ["about", "--version"]).trim();
} catch {
  cargoAbout = null;
}
const licenseKey = sha256(
  JSON.stringify({
    cargoAbout,
    crates: licenseCrates,
    inputs: [
      join(workspace, "Cargo.lock"),
      join(workspace, "Cargo.toml"),
      join(workspace, "release/licenses/about.toml"),
      join(workspace, "scripts/crate-licenses.mjs"),
      ...metadata.packages.map((pkg) => pkg.manifest_path).sort(),
    ].map((path) => [relative(workspace, path), fileSha256(path)]),
  }),
);
const licensesJob = (async () => {
  if (stamp.licenses?.key === licenseKey && outputsMatch(stamp.licenses)) {
    console.log(`${LICENSES}: up to date`);
    return;
  }
  stamp.licenses = undefined;
  await runAsync(process.execPath, [
    join(workspace, "scripts/crate-licenses.mjs"),
    "--target",
    "wasm32-unknown-unknown",
    "--out",
    join(out, LICENSES),
    ...licenseCrates,
  ]);
  stamp.licenses = { key: licenseKey, outputs: hashes(out, [LICENSES]) };
})();

const results = await Promise.allSettled([...jobs, licensesJob]);
writeFileSync(stampPath, JSON.stringify(stamp, null, 2) + "\n");
const failure = results.find((result) => result.status === "rejected");
if (failure !== undefined) throw failure.reason;

const expected = new Set([
  ...Object.values(stamp.modules).flatMap((entry) =>
    Object.keys(entry.outputs),
  ),
  LICENSES,
]);
for (const file of filesUnder(out))
  if (!expected.has(file)) rmSync(join(out, file));
for (const entry of readdirSync(out, { recursive: true, withFileTypes: true })
  .filter((entry) => entry.isDirectory())
  .map((entry) => join(entry.parentPath, entry.name))
  .sort((a, b) => b.length - a.length))
  if (readdirSync(entry).length === 0) rmdirSync(entry);
