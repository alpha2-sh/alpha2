import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test, { after } from "node:test";

import { documentKind } from "alpha2/diagnostics";
import { Alpha2NodeClient } from "../dist/index.js";

const IO = JSON.stringify(new URL("./fake-host-io.mjs", import.meta.url).href);
const CLI = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
const CASES = JSON.parse(
  await readFile(
    new URL(
      "../../../../tests/cases/diagnose-surface-cases.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

const directories = [];

after(async () => {
  process.chdir(tmpdir());
  await Promise.all(
    directories.map((directory) =>
      rm(directory, { recursive: true, force: true }),
    ),
  );
});

async function reportingHost(prefix) {
  const directory = await mkdtemp(join(tmpdir(), prefix));
  directories.push(directory);
  const log = join(directory, "requests.jsonl");
  await mkdir(directory, { recursive: true });
  await writeFile(
    join(directory, "host.mjs"),
    `import { appendFileSync } from "node:fs";
import { respond, serve } from ${IO};
const cases = ${JSON.stringify(CASES)};
serve((request) => {
  appendFileSync(${JSON.stringify(log)}, JSON.stringify(request) + "\\n");
  const found = cases.find((entry) => entry.text === request.text);
  const report = found ? { ...found.report } : { document: request.document, valid: true, diagnostics: [], omitted: 0, text: "ok" };
  if (request.options?.fix) report.fixed = "{}";
  if (request.options?.text === false) delete report.text;
  respond(request, { ok: true, result: report });
});
`,
  );
  await writeFile(
    join(directory, "package.json"),
    JSON.stringify({ type: "commonjs" }),
  );
  await writeFile(
    join(directory, "serve"),
    'import(require("node:url").pathToFileURL(require("node:path").join(__dirname, "host.mjs")).href);\n',
  );
  const requests = async () =>
    (await readFile(log, "utf8"))
      .split("\n")
      .filter(Boolean)
      .map((line) => JSON.parse(line));
  return { directory, requests };
}

function run(args, cwd) {
  return new Promise((resolve) => {
    execFile(
      process.execPath,
      [CLI, ...args],
      { cwd, env: { ...process.env, ALPHA2_HOST_PATH: process.execPath } },
      (error, stdout, stderr) =>
        resolve({ code: error ? error.code : 0, stdout, stderr }),
    );
  });
}

test("diagnose sends the document as text with its options and absolute fonts", async () => {
  const host = await reportingHost("alpha2-node-diagnose-");
  process.chdir(host.directory);
  const client = new Alpha2NodeClient({ hostPath: process.execPath });
  try {
    const spec = CASES.find((entry) => entry.document === "spec");
    const report = await client.diagnose({
      document: "spec",
      text: spec.text,
      options: { text: true, facts: {} },
      fonts: ["fonts/a.ttf"],
    });
    assert.deepEqual(report, spec.report);
    const [request] = await host.requests();
    assert.equal(request.operation, "diagnose");
    assert.equal(request.document, "spec");
    assert.equal(request.text, spec.text);
    assert.deepEqual(request.options, { text: true, facts: {} });
    assert.deepEqual(request.fonts, [join(process.cwd(), "fonts/a.ttf")]);
  } finally {
    await client.close();
  }
});

test("alpha2-node diagnose prints the text and exits 1 on an error", async () => {
  const host = await reportingHost("alpha2-node-diagnose-cli-");
  for (const entry of CASES) {
    const file = join(host.directory, `${entry.name}.json`);
    await writeFile(file, entry.text);
    const answer = await run(["diagnose", file], host.directory);
    assert.equal(answer.code, entry.report.valid ? 0 : 1, entry.name);
    assert.equal(answer.stdout, `${entry.report.text.trimEnd()}\n`);
    const json = await run(["diagnose", file, "--json"], host.directory);
    assert.deepEqual(
      JSON.parse(json.stdout),
      Object.fromEntries(
        Object.entries(entry.report).filter(([key]) => key !== "text"),
      ),
    );
  }
  const sent = await host.requests();
  assert.deepEqual(
    sent
      .filter((request) => request.options.text)
      .map((request) => request.document),
    CASES.map((entry) => entry.document),
  );
});

test("alpha2-node diagnose --fix --output writes the fixed document", async () => {
  const host = await reportingHost("alpha2-node-diagnose-fix-");
  const file = join(host.directory, "doc.json");
  const output = join(host.directory, "fixed.json");
  await writeFile(file, "{}");
  const answer = await run(
    ["diagnose", file, "--kind", "template", "--fix", "--output", output],
    host.directory,
  );
  assert.equal(answer.code, 0, answer.stderr);
  assert.equal(await readFile(output, "utf8"), "{}");
  const [request] = await host.requests();
  assert.equal(request.document, "template");
  assert.equal(request.options.fix, true);
  assert.equal(
    (await run(["diagnose", file, "--kind", "timeline"], host.directory)).code,
    2,
  );
  assert.equal(
    (await run(["diagnose", file, "--output", output], host.directory)).code,
    2,
  );
  assert.equal((await run(["diagnose"], host.directory)).code, 2);
});

test("a document's kind is taken from its keys, also when it is not JSON", () => {
  const cases = [
    ['{"schema_version": 1, "timeline": {"tracks": []}}', "project"],
    ['{"schema_version": 1, "timeline": {"tracks": [],}}', "project"],
    ['{"template": {"id": "a/b"}, "spec": {}}', "template"],
    ['```json\n{"template": {"id": "a/b"\n', "template"],
    ['{"id": "x", "abi": "alpha2-plugin/1"}', "plugin_manifest"],
    ['{"id": "x", "abi": "alpha2-plugin/1",', "plugin_manifest"],
    ['{"abi": ', "plugin_manifest"],
    ['{"artifacts": []}', "plugin_manifest"],
    ['{"template": "not-an-object"}', "spec"],
    ['{"duration": 1, "body": {"type": "color"}}', "spec"],
    ['{"schema_version": 1}', "project"],
    ["not json", "spec"],
  ];
  for (const [text, kind] of cases)
    assert.equal(documentKind(text), kind, text);
});

test("alpha2-node diagnose without a host exits 2 with one line", async () => {
  const directory = await mkdtemp(join(tmpdir(), "alpha2-node-no-host-"));
  try {
    const file = join(directory, "spec.json");
    await writeFile(file, '{"duration": 1, "body": {"type": "color"}}');
    const answer = await new Promise((resolve) => {
      execFile(
        process.execPath,
        [CLI, "diagnose", file],
        {
          cwd: directory,
          env: {
            ...process.env,
            ALPHA2_HOST_PATH: join(directory, "no-such-alpha2-host"),
          },
        },
        (error, stdout, stderr) =>
          resolve({ code: error ? error.code : 0, stdout, stderr }),
      );
    });
    assert.equal(answer.code, 2, answer.stderr);
    assert.match(answer.stderr, /^alpha2-node diagnose: HOST_NOT_FOUND: /);
    assert.equal(answer.stderr.trimEnd().split("\n").length, 1);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
