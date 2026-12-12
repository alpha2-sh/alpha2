import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const update = (args) =>
  execFileSync("cargo", args, {
    cwd: root,
    stdio: "inherit",
    env: { ...process.env, ALPHA2_UPDATE_GOLDENS: "1" },
  });

/** @type {[string, () => unknown][]} */
const steps = [
  [
    "PNG goldens and the time-rules table",
    () =>
      update([
        "test",
        "-p",
        "alpha2-render",
        "-p",
        "alpha2-engine",
        "--",
        "--test-threads=1",
      ]),
  ],
  [
    "text rasters",
    () =>
      update([
        "test",
        "-p",
        "alpha2-text",
        "--lib",
        "fixture_requests_match_the_pinned_rasters",
      ]),
  ],
  [
    "frame-selection table",
    () =>
      update([
        "test",
        "-p",
        "alpha2-host",
        "--bin",
        "alpha2-host",
        "the_frame_selection_table_is_the_native_exports",
      ]),
  ],
  [
    "browser audio fixture",
    () =>
      writeFileSync(
        join(root, "tests", "golden", "audio_mix.json"),
        execFileSync(
          "cargo",
          ["run", "--quiet", "-p", "alpha2-audio-determinism", "--", "fixture"],
          { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
        ),
      ),
  ],
  [
    "browser audio bus fixture",
    () =>
      writeFileSync(
        join(root, "tests", "golden", "audio_bus_mix.json"),
        execFileSync(
          "cargo",
          [
            "run",
            "--quiet",
            "-p",
            "alpha2-audio-determinism",
            "--",
            "bus-fixture",
          ],
          { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
        ),
      ),
  ],
];

for (const [name, step] of steps) {
  console.log(`generate:goldens: ${name}`);
  step();
}
