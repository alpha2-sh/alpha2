import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

/**
 * @typedef {{
 *   core_rust: boolean,
 *   host_native: boolean,
 *   wasm: boolean,
 *   mobile: boolean,
 *   plugins: boolean,
 *   fuzz: boolean,
 *   js: boolean,
 *   python: boolean,
 *   e2e: boolean,
 *   browser: boolean,
 *   packaging: boolean,
 *   native: boolean,
 * }} ChangeAreas
 */

export const CHANGE_AREA_KEYS = Object.freeze([
  "core_rust",
  "host_native",
  "wasm",
  "mobile",
  "plugins",
  "fuzz",
  "js",
  "python",
  "e2e",
  "browser",
  "packaging",
  "native",
]);

const IGNORED_EXACT = new Set(["README.md", "CHANGELOG.md", "SECURITY.md"]);

const META_EXACT = new Set([
  "scripts/test-report-summary.mjs",
  "scripts/lib/test-report.mjs",
  "scripts/provenance.mjs",
  "scripts/lib/provenance.mjs",
  "scripts/skip-log-summary.mjs",
  "scripts/lib/capabilities.mjs",
  "scripts/preflight.sh",
  "scripts/lib/changes-classifier.mjs",
  "scripts/lib/changes-classifier.test.mjs",
  "scripts/lib/validated-run.mjs",
  "scripts/lib/validated-run.test.mjs",
  "tests/capabilities.json",
]);

const CORE_RUST_EXACT = new Set([
  "Cargo.toml",
  "Cargo.lock",
  "rust-toolchain.toml",
  "clippy.toml",
  "deny.toml",
  "scripts/check-extension-features.sh",
  "scripts/check-schema-fresh.sh",
  "scripts/check-corpus-reproducible.sh",
  "scripts/miri.sh",
  "scripts/set-version.mjs",
  "scripts/crate-licenses.mjs",
  "scripts/lib/cargo-target.mjs",
  "scripts/lib/schema-reference.mjs",
]);

const HOST_NATIVE_CRATES = new Set([
  "host",
  "native",
  "native-gpu",
  "ffmpeg-bridge",
]);

const WASM_CRATES = new Set([
  "wasm",
  "compose-wasm",
  "audio-worklet",
  "extensions-web",
  "extensions-pdf-web",
]);

const MOBILE_CRATES = new Set([
  "mobile",
  "apple-media",
  "android-media",
  "uniffi-bindgen",
]);

const HOST_NATIVE_SCRIPTS_EXACT = new Set([
  "scripts/test-gpu-timeout-race.sh",
  "scripts/check-native-features.sh",
  "scripts/fetch-openh264.sh",
  "scripts/test-host-cli-parity.mjs",
  "scripts/macos-gui-run.sh",
  "scripts/run-with-gpu-display.sh",
  "scripts/fixtures/gpu-export-host.mjs",
  "scripts/lib/parity-tolerance.mjs",
]);

const WASM_SCRIPTS_EXACT = new Set([
  "scripts/test-audio-determinism.mjs",
  "scripts/test-render-determinism.mjs",
  "scripts/test-wgsl-browser.mjs",
]);

const MOBILE_SCRIPTS_EXACT = new Set([
  "scripts/build-android.sh",
  "scripts/build-ios.sh",
  "scripts/android-device-tests.sh",
]);

const JS_ROOT_EXACT = new Set([
  "package.json",
  "package-lock.json",
  "eslint.config.mjs",
  ".prettierrc.json",
  ".prettierignore",
]);

const PACKAGING_EXACT = new Set([
  "Cargo.lock",
  "rust-toolchain.toml",
  "LICENSE.md",
  "THIRD_PARTY_NOTICES.md",
  "scripts/build-native-release.sh",
  "scripts/fetch-ffmpeg-sdk.sh",
  "scripts/fetch-ffmpeg-tools.sh",
  "scripts/lib/pinned-download.sh",
  "scripts/native-release-archive.test.mjs",
  "packages/python/alpha2/pyproject.toml",
  "packages/python/alpha2/src/alpha2/install.py",
  "packages/js/node/src/install.ts",
  "packages/js/node/src/archive.ts",
  "packages/js/node/src/http.ts",
]);

const BROWSER_SCRIPTS_EXACT = new Set([
  "scripts/fetch-test-browsers.sh",
  "scripts/test-editor-package.mjs",
  "scripts/test-wasm-browser.mjs",
  "scripts/test-wgsl-browser.mjs",
]);

/**
 * Returns a ChangeAreas object with every domain set to `value`.
 *
 * @param {boolean} value
 * @returns {ChangeAreas}
 */
export function allAreas(value) {
  return {
    core_rust: value,
    host_native: value,
    wasm: value,
    mobile: value,
    plugins: value,
    fuzz: value,
    js: value,
    python: value,
    e2e: value,
    browser: value,
    packaging: value,
    native: value,
  };
}

/**
 * Classifies repository-relative changed file paths into CI domain flags.
 *
 * @param {Iterable<string>} paths
 * @returns {ChangeAreas}
 */
export function classifyChangedPaths(paths) {
  const areas = allAreas(false);
  let forceAll = false;

  for (const raw of paths) {
    const path = raw.trim().replaceAll("\\", "/");
    if (!path) continue;
    if (IGNORED_EXACT.has(path) || path.startsWith("docs/")) continue;
    if (META_EXACT.has(path) || path.startsWith(".github/")) {
      forceAll = true;
      continue;
    }

    let known = false;

    if (path.startsWith("crates/")) {
      const crate = path.split("/")[1] ?? "";
      if (HOST_NATIVE_CRATES.has(crate)) {
        areas.host_native = true;
      } else if (WASM_CRATES.has(crate)) {
        areas.wasm = true;
      } else if (MOBILE_CRATES.has(crate)) {
        areas.mobile = true;
      } else if (crate === "python") {
        areas.python = true;
      } else {
        areas.core_rust = true;
      }
      known = true;
    }

    if (
      CORE_RUST_EXACT.has(path) ||
      path.startsWith(".cargo/") ||
      path.startsWith("schema/") ||
      path.startsWith("scripts/generate-") ||
      path.startsWith("scripts/lib/reference-")
    ) {
      areas.core_rust = true;
      known = true;
    }

    if (path.startsWith("tests/")) {
      if (path.startsWith("tests/first_party_plugins/")) {
        areas.plugins = true;
      } else if (path.startsWith("tests/fixtures/editor-consumer/")) {
        areas.js = true;
        areas.browser = true;
      } else {
        areas.core_rust = true;
      }
      known = true;
    }

    if (
      path.startsWith("release/ffmpeg-lgpl/") ||
      path.startsWith("release/ffmpeg-tools/") ||
      path.startsWith("release/openh264/") ||
      path.startsWith("release/dxc/")
    ) {
      areas.host_native = true;
      areas.packaging = true;
      known = true;
    } else if (path.startsWith("release/test-browsers/")) {
      areas.js = true;
      areas.browser = true;
      known = true;
    } else if (path.startsWith("release/licenses/")) {
      areas.wasm = true;
      areas.packaging = true;
      known = true;
    } else if (path.startsWith("release/")) {
      areas.packaging = true;
      known = true;
    }

    if (
      HOST_NATIVE_SCRIPTS_EXACT.has(path) ||
      path.startsWith("scripts/test-gpu-") ||
      path.startsWith("scripts/lib/gpu-") ||
      path.startsWith("scripts/test-vulkan-") ||
      path.startsWith("scripts/lib/vulkan-") ||
      path.startsWith("scripts/fetch-ffmpeg-") ||
      path.startsWith("scripts/fetch-dxc") ||
      path.startsWith("scripts/lib/host-cli-parity/") ||
      path.startsWith("scripts/lib/host-")
    ) {
      areas.host_native = true;
      known = true;
    }

    if (
      WASM_SCRIPTS_EXACT.has(path) ||
      path === "packages/js/alpha2/scripts/build-wasm.mjs" ||
      path.startsWith("scripts/test-wasm-")
    ) {
      areas.wasm = true;
      known = true;
    }

    if (
      MOBILE_SCRIPTS_EXACT.has(path) ||
      path.startsWith("packages/android/") ||
      path.startsWith("packages/swift/") ||
      path.startsWith("plugins/mobile-bundle/")
    ) {
      areas.mobile = true;
      known = true;
    }

    if (
      path.startsWith("plugins/") ||
      path === "scripts/pack-plugins.sh" ||
      path === "scripts/lib/prepacked-plugins.mjs"
    ) {
      areas.plugins = true;
      known = true;
    }

    if (path.startsWith("fuzz/") || path === "scripts/fuzz.sh") {
      areas.fuzz = true;
      known = true;
    }

    if (
      path.startsWith("packages/js/") ||
      JS_ROOT_EXACT.has(path) ||
      /^tsconfig[^/]*\.json$/.test(path)
    ) {
      areas.js = true;
      known = true;
    }

    if (
      path.startsWith("packages/js/node/") ||
      path === "scripts/run-node-e2e.mjs"
    ) {
      areas.js = true;
      areas.e2e = true;
      known = true;
    }

    if (
      path.startsWith("packages/python/") ||
      path === "scripts/lib/python-project-types.mjs"
    ) {
      areas.python = true;
      known = true;
    }

    if (
      BROWSER_SCRIPTS_EXACT.has(path) ||
      path.startsWith("scripts/lib/browser-") ||
      path.startsWith("scripts/lib/chrome-cdp") ||
      path.startsWith("scripts/lib/webdriver") ||
      path.startsWith("scripts/lib/wasm-browser/")
    ) {
      areas.js = true;
      areas.browser = true;
      known = true;
    }

    if (
      PACKAGING_EXACT.has(path) ||
      path.startsWith("scripts/packaging/") ||
      path.startsWith("scripts/release/") ||
      path.startsWith("scripts/sign-macos-host.") ||
      path.startsWith("packages/python/host/")
    ) {
      areas.packaging = true;
      if (
        (path.startsWith("scripts/release/") && path.endsWith(".mjs")) ||
        path === "scripts/native-release-archive.test.mjs"
      ) {
        areas.js = true;
      }
      known = true;
    }

    if (path.startsWith("scripts/") && path.endsWith(".mjs")) {
      if (!known) areas.js = true;
      known = true;
    }

    if (path === "scripts/test-clean-consumers.sh") {
      areas.core_rust = true;
      areas.js = true;
      known = true;
    }

    if (!known) {
      forceAll = true;
    }
  }

  if (forceAll) return allAreas(true);

  if (areas.core_rust) {
    areas.host_native = true;
    areas.wasm = true;
    areas.mobile = true;
    areas.plugins = true;
    areas.fuzz = true;
    areas.js = true;
    areas.python = true;
    areas.e2e = true;
    areas.browser = true;
  }

  if (areas.wasm) {
    areas.js = true;
    areas.browser = true;
  }

  if (areas.js) {
    areas.browser = true;
  }

  if (areas.host_native || areas.python) {
    areas.e2e = true;
  }

  if (areas.plugins) {
    areas.e2e = true;
    areas.browser = true;
  }

  areas.native =
    areas.core_rust ||
    areas.host_native ||
    areas.wasm ||
    areas.mobile ||
    areas.plugins ||
    areas.fuzz ||
    areas.python;

  return areas;
}

/**
 * Formats ChangeAreas as GitHub Actions step output lines.
 *
 * @param {ChangeAreas} areas
 * @returns {string}
 */
export function formatOutputs(areas) {
  return CHANGE_AREA_KEYS.map((key) => `${key}=${areas[key]}`).join("\n");
}

const isMain =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMain) {
  const flag = process.argv[2];
  let areas;
  if (flag === "--all") {
    areas = allAreas(true);
  } else if (flag === "--none") {
    areas = allAreas(false);
  } else if (flag === undefined) {
    const input = readFileSync(0, "utf8");
    areas = classifyChangedPaths(input.split(/\r?\n/));
  } else {
    process.stderr.write("usage: changes-classifier.mjs [--all | --none]\n");
    process.exit(2);
  }
  process.stdout.write(`${formatOutputs(areas)}\n`);
}
