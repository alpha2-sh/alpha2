import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import test from "node:test";

import { executable } from "../../../../../scripts/lib/cargo-target.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..", "..");
const hostPath =
  process.env.ALPHA2_HOST_BINARY ?? executable("alpha2-host", "debug");
const skip =
  process.platform === "win32" && "Windows has no process groups or pgrep";
const FRAMES = 2_400;

const SHARED = `
  import { spawnSync } from "node:child_process";
  import { readFileSync } from "node:fs";
  import { Alpha2NodeClient } from ${JSON.stringify(new URL("../../dist/index.js", import.meta.url).href)};
  const hostPath = ${JSON.stringify(hostPath)};
  const hosts = () =>
    spawnSync("pgrep", ["-P", String(process.pid)], { encoding: "utf8" }).stdout.split("\\n").filter(Boolean)
      .filter((pid) => spawnSync("ps", ["-o", "command=", "-p", pid], { encoding: "utf8" }).stdout.includes("serve"));
  const request = (output, onProgress) => {
    const project = JSON.parse(readFileSync(${JSON.stringify(join(root, "tests", "cases", "host-parity-project.json"))}, "utf8"));
    const [clip] = project.timeline.tracks[0].clips;
    clip.timeline_range.end = clip.source_range.end = ${FRAMES * 5_000};
    return {
      project, output, onProgress,
      assets: { "image-source": ${JSON.stringify(join(root, "tests", "corpus", "cross_topology_parity.png"))} },
      startTicks: 0, endTicks: ${FRAMES * 5_000}, frameRate: { num: 24, den: 1 },
      includeAudio: false, videoCodec: "mpeg4-part2",
    };
  };
`;

const EXPORT = `${SHARED}
  const [output, handled] = process.argv.slice(1);
  let interrupts = 0;
  if (handled === "handled") process.on("SIGINT", () => { interrupts += 1; });
  const client = new Alpha2NodeClient({ hostPath, renderer: "cpu" });
  let told = false;
  await client.exportProject(request(output, ({ phase, completed }) => {
    if (phase !== "frames" || completed === 0 || told) return;
    told = true;
    console.log("running " + hosts().join());
  }));
  console.log("finished " + interrupts);
  await client.close();
`;

const DROP = `${SHARED}
  const warnings = [];
  process.on("warning", ({ name }) => warnings.push(name));
  const pause = (milliseconds) => new Promise((next) => setTimeout(next, milliseconds));
  const drop = async () => {
    for (let index = 0; index < 20; index += 1)
      await new Alpha2NodeClient({ hostPath, renderer: "cpu" }).getCapabilities();
  };
  await drop();
  const until = Date.now() + 2_000;
  do {
    gc();
    await pause(50);
  } while (hosts().length > 0 && Date.now() < until);
  const left = hosts().length;
  const dropped = warnings.length;
  const running = new Alpha2NodeClient({ hostPath, renderer: "cpu" }).exportProject(
    request(process.argv[1], () => gc()),
  );
  const output = await running;
  await (async () => {
    const closed = new Alpha2NodeClient({ hostPath, renderer: "cpu" });
    await closed.getCapabilities();
    await closed.close();
  })();
  console.log(JSON.stringify({ left, dropped, names: [...new Set(warnings)], output }));
`;

function program(source, ...args) {
  return spawn(
    process.execPath,
    ["--expose-gc", "--input-type=module", "-e", source, ...args],
    { stdio: ["ignore", "pipe", "inherit"], detached: true },
  );
}

async function scratch(t) {
  const directory = await mkdtemp(join(tmpdir(), "alpha2-node-e2e-owner-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return directory;
}

async function interruptedExport(t, handled) {
  const output = join(await scratch(t), "out.mp4");
  const child = program(EXPORT, output, handled);
  const lines = [];
  const reader = createInterface({ input: child.stdout });
  reader.on("line", (line) => lines.push(line));
  const exited = once(child, "exit");
  await once(reader, "line");
  const host = Number(/^running (\d+)$/.exec(lines[0])?.[1]);
  assert.ok(host > 0, lines[0]);
  process.kill(-child.pid, "SIGINT");
  return { output, host, lines, exit: await exited };
}

const running = (pid) =>
  spawnSync("ps", ["-o", "stat=", "-p", String(pid)], { encoding: "utf8" })
    .stdout.trim()
    .replace(/^Z.*/, "") !== "";

test(
  "Ctrl-C reaches a program with a handler and not its host",
  { skip },
  async (t) => {
    const { output, lines, exit } = await interruptedExport(t, "handled");
    assert.deepEqual(exit, [0, null]);
    assert.deepEqual(lines.slice(1), ["finished 1"]);
    assert.ok(existsSync(output));
  },
);

test(
  "Ctrl-C that ends a program ends its host and leaves no file",
  { skip },
  async (t) => {
    const { output, host, exit } = await interruptedExport(t, "default");
    assert.deepEqual(exit, [null, "SIGINT"]);
    const until = Date.now() + 2_000;
    while (running(host) && Date.now() < until)
      await new Promise((next) => setTimeout(next, 20));
    assert.equal(running(host), false);
    assert.equal(existsSync(output), false);
    assert.equal(existsSync(output.replace(".mp4", ".a2partial.mp4")), false);
  },
);

test(
  "a dropped client ends its host with a warning, after the request it runs",
  { skip },
  async (t) => {
    const output = join(await scratch(t), "out.mp4");
    const child = program(DROP, output);
    let printed = "";
    child.stdout.setEncoding("utf8").on("data", (text) => (printed += text));
    assert.deepEqual(await once(child, "close"), [0, null]);
    assert.deepEqual(JSON.parse(printed), {
      left: 0,
      dropped: 20,
      names: ["ResourceWarning"],
      output,
    });
  },
);
