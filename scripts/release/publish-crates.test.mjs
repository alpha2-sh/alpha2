import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import test from "node:test";

const script = resolve(import.meta.dirname, "publish-crates.sh");
const VERSION = "1.2.3";
const CRATES = ["alpha2-time", "alpha2-media", "alpha2"];
const PUBLISH = "publish --locked --workspace";

const STUBS = {
  cargo: `
if [ "$1" = metadata ]; then cat "$STATE/metadata.json"; exit 0; fi
echo "cargo $*" >> "$STATE/calls"
round="$(grep -c '^cargo' "$STATE/calls")"
. "$STATE/publish.sh"
`,
  curl: `
while [ $# -gt 1 ]; do
  if [ "$1" = -o ]; then body="$2"; shift; fi
  shift
done
name="\${1##*/}"
if [ -f "$STATE/index-status" ]; then : > "$body"; cat "$STATE/index-status"; exit 0; fi
if [ -f "$STATE/listed/$name" ]; then cat "$STATE/listed/$name" > "$body"; printf 200; else : > "$body"; printf 404; fi
`,
  sleep: `
echo "sleep $*" >> "$STATE/calls"
echo $(($(cat "$STATE/clock") + $1)) > "$STATE/clock"
`,
  date: `
cat "$STATE/clock"
`,
};

const skip =
  process.platform === "win32" &&
  "POSIX shell scripts stand in for cargo and curl";

/**
 * @param {{
 *   publishStep: string,
 *   listed?: Record<string, string>,
 *   indexStatus?: string,
 * }} scenario `publishStep` is the shell code of the stub `cargo publish`.
 */
function publish({ publishStep, listed = {}, indexStatus }) {
  const state = mkdtempSync(join(tmpdir(), "publish-crates-"));
  try {
    const bin = join(state, "bin");
    mkdirSync(bin);
    mkdirSync(join(state, "listed"));
    for (const [name, body] of Object.entries(STUBS)) {
      writeFileSync(join(bin, name), `#!/bin/sh${body}`);
      chmodSync(join(bin, name), 0o755);
    }
    writeFileSync(
      join(state, "metadata.json"),
      JSON.stringify({
        packages: [
          ...CRATES.map((name) => ({ name, publish: null })),
          { name: "private", publish: [] },
        ],
      }),
    );
    for (const [name, version] of Object.entries(listed))
      writeFileSync(join(state, "listed", name), `{"vers":"${version}"}\n`);
    if (indexStatus) writeFileSync(join(state, "index-status"), indexStatus);
    writeFileSync(join(state, "calls"), "");
    writeFileSync(join(state, "clock"), "1000\n");
    writeFileSync(
      join(state, "publish.sh"),
      `list() { for name; do echo '{"vers":"${VERSION}"}' >> "$STATE/listed/$name"; done; }\nminutes() { echo $(($(cat "$STATE/clock") + 60 * $1)) > "$STATE/clock"; }\n${publishStep}\n`,
    );
    const result = spawnSync("bash", [script], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${bin}${delimiter}${process.env.PATH}`,
        STATE: state,
        VERSION,
      },
    });
    const calls = readFileSync(join(state, "calls"), "utf8")
      .split("\n")
      .filter(Boolean);
    return {
      status: result.status,
      output: result.stdout + result.stderr,
      calls,
      publishes: calls
        .filter((call) => call.startsWith("cargo "))
        .map((call) => call.slice("cargo ".length)),
    };
  } finally {
    rmSync(state, { recursive: true, force: true });
  }
}

test("publishes every crate at the first try", { skip }, () => {
  const run = publish({ publishStep: `list ${CRATES.join(" ")}` });
  assert.equal(run.status, 0, run.output);
  assert.deepEqual(run.calls, [`cargo ${PUBLISH}`]);
});

test(
  "a second round leaves out what the first one uploaded",
  { skip },
  () => {
    const run = publish({
      publishStep: `[ "$round" = 1 ] && { list alpha2-time; exit 101; }; list alpha2-media alpha2`,
    });
    assert.equal(run.status, 0, run.output);
    assert.deepEqual(run.calls, [
      `cargo ${PUBLISH}`,
      "sleep 60",
      `cargo ${PUBLISH} --no-verify --exclude alpha2-time`,
    ]);
  },
);

test(
  "succeeds when the pause was all the last crates needed",
  { skip },
  () => {
    const run = publish({ publishStep: `list ${CRATES.join(" ")}; exit 101` });
    assert.equal(run.status, 0, run.output);
    assert.equal(run.publishes.length, 1);
    assert.match(run.output, /every crate is on crates\.io at 1\.2\.3/);
  },
);

test("verifies again when no crate was uploaded", { skip }, () => {
  const run = publish({
    publishStep: `[ "$round" = 1 ] && exit 101; list ${CRATES.join(" ")}`,
    listed: { "alpha2-time": VERSION },
  });
  assert.equal(run.status, 0, run.output);
  const rest = `${PUBLISH} --exclude alpha2-time`;
  assert.deepEqual(run.publishes, [rest, rest]);
});

test("fails with cargo's status after the last round", { skip }, () => {
  const run = publish({ publishStep: "exit 101" });
  assert.equal(run.status, 101, run.output);
  assert.equal(run.publishes.length, 6);
  assert.equal(run.calls.at(-1), `cargo ${PUBLISH}`);
  assert.match(run.output, /::error::cargo publish failed in round 6 of 6/);
});

test("starts no round after the token has expired", { skip }, () => {
  const run = publish({ publishStep: "minutes 14; exit 101" });
  assert.equal(run.status, 101, run.output);
  assert.deepEqual(run.calls, [
    `cargo ${PUBLISH}`,
    "sleep 60",
    `cargo ${PUBLISH}`,
  ]);
  assert.match(run.output, /token expires/);
});

test("skips a tree that is already published", { skip }, () => {
  const run = publish({
    publishStep: "exit 101",
    listed: Object.fromEntries(CRATES.map((name) => [name, VERSION])),
  });
  assert.equal(run.status, 0, run.output);
  assert.deepEqual(run.calls, []);
});

test("an older version in the index does not count", { skip }, () => {
  const run = publish({
    publishStep: "exit 0",
    listed: { "alpha2-time": "1.2.2" },
  });
  assert.equal(run.status, 0, run.output);
  assert.deepEqual(run.publishes, [PUBLISH]);
});

test("any other index answer fails without publishing", { skip }, () => {
  const run = publish({ publishStep: "exit 0", indexStatus: "503" });
  assert.equal(run.status, 1, run.output);
  assert.deepEqual(run.calls, []);
  assert.match(run.output, /index answered 503 for alpha2-time/);
});
