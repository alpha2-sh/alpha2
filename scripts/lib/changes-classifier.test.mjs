import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { join, resolve } from "node:path";
import { describe, it } from "node:test";

import {
  allAreas,
  CHANGE_AREA_KEYS,
  classifyChangedPaths,
  formatOutputs,
} from "./changes-classifier.mjs";

const script = join(resolve(import.meta.dirname), "changes-classifier.mjs");

function expected(overrides) {
  return { ...allAreas(false), ...overrides };
}

describe("classifyChangedPaths", () => {
  it("ignores docs-only changes", () => {
    assert.deepEqual(
      classifyChangedPaths([
        "docs/development.md",
        "README.md",
        "CHANGELOG.md",
        "SECURITY.md",
      ]),
      allAreas(false),
    );
  });

  it("handles empty path lists", () => {
    assert.deepEqual(classifyChangedPaths([]), allAreas(false));
    assert.deepEqual(classifyChangedPaths(["", "   "]), allAreas(false));
  });

  it("isolates fuzz-only changes to fuzz", () => {
    assert.deepEqual(
      classifyChangedPaths(["fuzz/fuzz_targets/evaluate.rs"]),
      expected({ fuzz: true, native: true }),
    );
    assert.deepEqual(
      classifyChangedPaths(["scripts/fuzz.sh"]),
      expected({ fuzz: true, native: true }),
    );
  });

  it("maps packages/swift to mobile without triggering js or browser", () => {
    assert.deepEqual(
      classifyChangedPaths(["packages/swift/Sources/Alpha2/Session.swift"]),
      expected({ mobile: true, native: true }),
    );
  });

  it("maps packages/android to mobile without triggering js or browser", () => {
    assert.deepEqual(
      classifyChangedPaths(["packages/android/lib/src/main/Alpha2.kt"]),
      expected({ mobile: true, native: true }),
    );
  });

  it("maps mobile crates and mobile scripts to mobile only", () => {
    for (const file of [
      "crates/mobile/src/lib.rs",
      "crates/apple-media/src/decode.rs",
      "crates/android-media/src/decode.rs",
      "crates/uniffi-bindgen/src/main.rs",
      "scripts/build-ios.sh",
      "scripts/build-android.sh",
      "scripts/android-device-tests.sh",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ mobile: true, native: true }),
        file,
      );
    }
  });

  it("maps plugins changes to plugins, e2e, and browser without core_rust or host_native", () => {
    for (const file of [
      "plugins/first-party/silence/src/lib.rs",
      "tests/first_party_plugins/src/lib.rs",
      "scripts/pack-plugins.sh",
      "scripts/lib/prepacked-plugins.mjs",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ plugins: true, e2e: true, browser: true, native: true }),
        file,
      );
    }
  });

  it("maps plugins/mobile-bundle changes to mobile and plugins", () => {
    assert.deepEqual(
      classifyChangedPaths(["plugins/mobile-bundle/src/lib.rs"]),
      expected({
        mobile: true,
        plugins: true,
        e2e: true,
        browser: true,
        native: true,
      }),
    );
  });

  it("maps host_native crates without triggering wasm, mobile, fuzz, plugins, or js", () => {
    for (const file of [
      "crates/host/src/main.rs",
      "crates/native/src/lib.rs",
      "crates/native-gpu/src/lib.rs",
      "crates/ffmpeg-bridge/src/lib.rs",
      "scripts/fixtures/gpu-export-host.mjs",
      "scripts/lib/parity-tolerance.mjs",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ host_native: true, e2e: true, native: true }),
        file,
      );
    }
  });

  it("maps pinned native release manifests to host_native and packaging", () => {
    assert.deepEqual(
      classifyChangedPaths(["release/openh264/manifest.toml"]),
      expected({
        host_native: true,
        e2e: true,
        packaging: true,
        native: true,
      }),
    );
  });

  it("maps wasm crates to wasm, js, and browser without host_native, mobile, or python", () => {
    for (const file of [
      "crates/wasm/src/web.rs",
      "crates/compose-wasm/src/lib.rs",
      "crates/audio-worklet/src/lib.rs",
      "crates/extensions-web/src/lib.rs",
      "crates/extensions-pdf-web/src/lib.rs",
      "packages/js/alpha2/scripts/build-wasm.mjs",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ wasm: true, js: true, browser: true, native: true }),
        file,
      );
    }
  });

  it("maps python changes to python and e2e without wasm, js, or browser", () => {
    for (const file of [
      "crates/python/src/lib.rs",
      "packages/python/alpha2/src/alpha2/client.py",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ python: true, e2e: true, native: true }),
        file,
      );
    }
  });

  it("maps python packaging files to python, e2e, and packaging", () => {
    assert.deepEqual(
      classifyChangedPaths(["packages/python/alpha2/pyproject.toml"]),
      expected({ python: true, e2e: true, packaging: true, native: true }),
    );
    assert.deepEqual(
      classifyChangedPaths(["packages/python/host/build_wheel.py"]),
      expected({ python: true, e2e: true, packaging: true, native: true }),
    );
  });

  it("maps non-node JS packages to js and browser without e2e or native", () => {
    assert.deepEqual(
      classifyChangedPaths(["packages/js/editor/src/index.ts"]),
      expected({ js: true, browser: true }),
    );
    assert.deepEqual(
      classifyChangedPaths(["packages/js/react/src/canvas.tsx"]),
      expected({ js: true, browser: true }),
    );
  });

  it("maps packages/js/node to js, e2e, and browser, plus packaging for install files", () => {
    assert.deepEqual(
      classifyChangedPaths(["packages/js/node/src/client.ts"]),
      expected({ js: true, e2e: true, browser: true }),
    );
    assert.deepEqual(
      classifyChangedPaths(["packages/js/node/src/install.ts"]),
      expected({ js: true, e2e: true, browser: true, packaging: true }),
    );
  });

  it("propagates core_rust changes across all runtime domains except packaging", () => {
    for (const file of [
      "crates/render/src/lib.rs",
      "crates/model/src/project.rs",
      "scripts/lib/schema-reference.mjs",
      "scripts/lib/reference-groups.mjs",
      "scripts/lib/reference-set.mjs",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        {
          ...allAreas(true),
          packaging: false,
        },
        file,
      );
    }
    assert.deepEqual(classifyChangedPaths(["Cargo.lock"]), allAreas(true));
  });

  it("forces everything on workflow, harness meta, and unknown files", () => {
    for (const file of [
      ".github/workflows/ci.yml",
      "scripts/preflight.sh",
      "scripts/lib/test-report.mjs",
      "scripts/lib/changes-classifier.mjs",
      "scripts/lib/validated-run.mjs",
      "tests/capabilities.json",
      "unknown-top-level.txt",
    ]) {
      assert.deepEqual(classifyChangedPaths([file]), allAreas(true), file);
    }
  });

  it("maps packaging-only scripts without enabling unrelated domains", () => {
    assert.deepEqual(
      classifyChangedPaths(["scripts/packaging/install-journeys.sh"]),
      expected({ packaging: true }),
    );
  });

  it("runs the JS tests for Node scripts of the release workflow", () => {
    for (const file of [
      "scripts/release/release-identity.mjs",
      "scripts/release/release-identity.test.mjs",
      "scripts/native-release-archive.test.mjs",
    ]) {
      assert.deepEqual(
        classifyChangedPaths([file]),
        expected({ packaging: true, js: true, browser: true }),
        file,
      );
    }
    assert.deepEqual(
      classifyChangedPaths(["scripts/release/distribute.sh"]),
      expected({ packaging: true }),
    );
  });

  it("combines multiple domains cleanly across mixed diffs", () => {
    assert.deepEqual(
      classifyChangedPaths([
        "docs/development.md",
        "packages/swift/Sources/Alpha2/Session.swift",
        "fuzz/fuzz_targets/evaluate.rs",
      ]),
      expected({ mobile: true, fuzz: true, native: true }),
    );
  });

  it("supports CLI stdin, --all, and --none modes", () => {
    const fromStdin = execFileSync(process.execPath, [script], {
      input: "fuzz/fuzz_targets/evaluate.rs\n",
      encoding: "utf8",
    });
    assert.equal(
      fromStdin.trim(),
      formatOutputs(expected({ fuzz: true, native: true })),
    );

    const allOut = execFileSync(process.execPath, [script, "--all"], {
      encoding: "utf8",
    });
    assert.equal(
      allOut.trim(),
      CHANGE_AREA_KEYS.map((key) => `${key}=true`).join("\n"),
    );

    const noneOut = execFileSync(process.execPath, [script, "--none"], {
      encoding: "utf8",
    });
    assert.equal(
      noneOut.trim(),
      CHANGE_AREA_KEYS.map((key) => `${key}=false`).join("\n"),
    );
  });
});
