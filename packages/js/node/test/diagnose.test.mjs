import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs";
import {
  chmod,
  lstat,
  mkdtemp,
  mkdir,
  readFile,
  readdir,
  realpath,
  rm,
  stat,
  symlink,
  writeFile,
} from "node:fs/promises";
import { syncBuiltinESMExports } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test, { after } from "node:test";

import { documentKind } from "alpha2/diagnostics";
import { Alpha2NodeClient } from "../dist/index.js";
import { decodeUserText } from "../dist/user-text.js";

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
  const directory = await realpath(await mkdtemp(join(tmpdir(), prefix)));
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
  if (request.options?.fix)
    report.fixed = request.text.includes("long") ? JSON.stringify({ name: "n".repeat(8000) }) : "{}";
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

function run(args, cwd, [command, ...before] = [process.execPath]) {
  return new Promise((resolve) => {
    execFile(
      command,
      [...before, CLI, ...args],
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

test("alpha2-node diagnose keeps the report and exits 2 with one line when the output cannot be written", async () => {
  const host = await reportingHost("alpha2-node-diagnose-unwritable-");
  const file = join(host.directory, "doc.json");
  await writeFile(file, "{}");
  const args = ["diagnose", file, "--kind", "template", "--fix", "--output"];
  const written = await run(
    [...args, join(host.directory, "fixed.json")],
    host.directory,
  );
  assert.equal(written.code, 0, written.stderr);
  const refused = await run(
    [...args, join(host.directory, "missing", "fixed.json")],
    host.directory,
  );
  assert.equal(refused.code, 2, refused.stderr);
  assert.match(refused.stderr, /^alpha2-node diagnose: IO_ERROR: /);
  assert.equal(refused.stderr.trimEnd().split("\n").length, 1);
  assert.equal(refused.stdout, written.stdout);
});

async function fixedIn(prefix, text) {
  const host = await reportingHost(prefix);
  const file = join(host.directory, "doc.json");
  await writeFile(file, text);
  const fix = ["diagnose", file, "--kind", "template", "--fix", "--output"];
  return {
    file,
    in: (name) => join(host.directory, name),
    fixInto: (output, options = [], command = undefined) =>
      run([...fix, output, ...options], host.directory, command),
    requests: host.requests,
    temporaries: async () =>
      (await readdir(host.directory)).filter((name) => name.endsWith(".tmp")),
  };
}

test("alpha2-node diagnose --output replaces only its input without --overwrite", async () => {
  const here = await fixedIn("alpha2-node-diagnose-overwrite-", "{ }");
  const notes = here.in("notes.txt");
  await writeFile(notes, "precious notes");
  await chmod(notes, 0o640);
  const refused = await here.fixInto(notes);
  assert.equal(refused.code, 2, refused.stderr);
  assert.equal(
    refused.stderr.trimEnd(),
    `alpha2-node diagnose: ${notes} exists; pass --overwrite to replace it`,
  );
  assert.equal(refused.stdout, "");
  assert.equal(await readFile(notes, "utf8"), "precious notes");

  assert.equal((await here.fixInto(notes, ["--overwrite"])).code, 0);
  assert.equal(await readFile(notes, "utf8"), "{}");
  if (process.platform !== "win32")
    assert.equal((await stat(notes)).mode & 0o777, 0o640);

  assert.equal((await here.fixInto(here.file)).code, 0);
  assert.equal(await readFile(here.file, "utf8"), "{}");
  assert.equal(
    (await run(["diagnose", here.file, "--fix", "--overwrite"], here.in("")))
      .code,
    2,
  );
  assert.deepEqual(await here.temporaries(), []);
});

test(
  "alpha2-node diagnose --output writes through a link and into a stream",
  { skip: process.platform === "win32" && "links need a privilege" },
  async () => {
    const here = await fixedIn("alpha2-node-diagnose-link-", "{ }");
    const link = here.in("link.json");
    await symlink(here.file, link);
    assert.equal((await here.fixInto(link)).code, 0);
    assert.ok((await lstat(link)).isSymbolicLink());
    assert.equal(await readFile(here.file, "utf8"), "{}");

    const dangling = here.in("dangling.json");
    await symlink("made.json", dangling);
    assert.equal((await here.fixInto(dangling)).code, 0);
    assert.ok((await lstat(dangling)).isSymbolicLink());
    assert.equal(await readFile(here.in("made.json"), "utf8"), "{}");

    const piped = ["bash", "-c", '"$@" | cat', "bash", process.execPath];
    const streamed = await here.fixInto("/dev/stdout", [], piped);
    assert.equal(streamed.code, 0, streamed.stderr);
    assert.ok(streamed.stdout.endsWith("{}"), streamed.stdout);
  },
);

test(
  "alpha2-node diagnose --output leaves the old document when the disk is full",
  { skip: process.platform === "win32" && "needs ulimit" },
  async () => {
    const here = await fixedIn("alpha2-node-diagnose-full-", '{"long": true }');
    const limited = ["bash", "-c", 'ulimit -f 4; exec "$@"', "bash"];
    const failed = await here.fixInto(
      here.file,
      [],
      [...limited, process.execPath],
    );
    assert.equal(failed.code, 2, failed.stderr);
    assert.match(failed.stderr, /^alpha2-node diagnose: IO_ERROR: /);
    assert.equal(await readFile(here.file, "utf8"), '{"long": true }');
    assert.deepEqual(await here.temporaries(), []);
  },
);

test("a failed write leaves the old file and no other", async (context) => {
  const here = await fixedIn("alpha2-node-diagnose-failed-", "{ }");
  const { outputFile, writeOutput } = await import("../dist/output-file.js");
  const target = outputFile(here.file, here.file, false);
  context.mock.method(fs, "fsyncSync", () => {
    throw new Error("the disk is full");
  });
  syncBuiltinESMExports();
  try {
    assert.throws(() => writeOutput(target, "{}"), /the disk is full/);
  } finally {
    context.mock.restoreAll();
    syncBuiltinESMExports();
  }
  assert.equal(await readFile(here.file, "utf8"), "{ }");
  assert.deepEqual(await here.temporaries(), []);
  writeOutput(target, "{}");
  assert.equal(await readFile(here.file, "utf8"), "{}");
});

const utf16be = (text) => Buffer.from(text, "utf16le").swap16();

test("alpha2-node diagnose reads UTF-8 and UTF-16 by their marks and refuses other text", async () => {
  const host = await reportingHost("alpha2-node-diagnose-encodings-");
  const file = join(host.directory, "doc.json");
  const text = '{"schema_version": 1, "name": "\u00e9\ud55c\ud83d\ude80"}';
  const texts = [
    Buffer.from(text),
    Buffer.from(`\ufeff${text}`),
    Buffer.from(`\ufeff${text}`, "utf16le"),
    utf16be(`\ufeff${text}`),
  ];
  for (const bytes of texts) {
    await writeFile(file, bytes);
    const answer = await run(["diagnose", file], host.directory);
    assert.equal(answer.code, 0, answer.stderr);
  }
  const sent = await host.requests();
  assert.deepEqual(
    sent.map((request) => [request.document, request.text]),
    texts.map(() => ["project", text]),
  );
  await writeFile(file, Buffer.from(text, "latin1"));
  const refused = await run(["diagnose", file], host.directory);
  assert.equal(refused.code, 2);
  assert.equal(
    refused.stderr,
    `alpha2-node diagnose: INVALID_INPUT: document ${file} is not UTF-8 text (invalid byte at offset 31); save it as UTF-8\n`,
  );
  assert.equal((await host.requests()).length, texts.length);
});

test("a text's first bad byte is found in each encoding", () => {
  for (const [bytes, badByte] of [
    [Buffer.from('{"a": "\xc7\xd1"}', "latin1"), 7],
    [Buffer.from("ab\xe2\x82", "latin1"), 2],
    [Buffer.from("\xef\xbb\xbfab\xff", "latin1"), 5],
    [Buffer.from('\xff\xfe{\0"', "latin1"), 4],
    [Buffer.from("\xff\xfe{\0\x00\xd8", "latin1"), 4],
    [Buffer.from("\xff\xfe{\0\x00\xd8a\0b\0", "latin1"), 4],
    [Buffer.from("\xfe\xff\0{\xd8\0\0a", "latin1"), 4],
    [Buffer.concat([Buffer.alloc(100_000, "a"), Buffer.from([0x80])]), 100_000],
  ])
    assert.deepEqual(decodeUserText(bytes), { badByte });
  assert.equal(decodeUserText(new Uint8Array()), "");
});

test("alpha2-node diagnose takes a limit for every document, and facts and fonts for a spec", async () => {
  const host = await reportingHost("alpha2-node-diagnose-flags-");
  const file = join(host.directory, "doc.json");
  const facts = join(host.directory, "facts.json");
  await writeFile(file, "{}");
  await writeFile(facts, '\ufeff{"a.mp4": {"duration": 1}}');
  const limited = await run(
    ["diagnose", file, "--json", "--limit", "1"],
    host.directory,
  );
  assert.equal(limited.code, 0, limited.stderr);
  const spec = ["--facts", facts, "--font", "a.ttf", "--font", "b.ttf"];
  const args = ["diagnose", file, "--kind"];
  await run([...args, "spec", ...spec], host.directory);
  const sent = await host.requests();
  assert.equal(sent[0].options.limit, 1);
  assert.deepEqual(sent[1].options.facts, { "a.mp4": { duration: 1 } });
  assert.deepEqual(
    sent[1].fonts,
    ["a.ttf", "b.ttf"].map((font) => join(host.directory, font)),
  );
  for (const refused of [
    ["project", ...spec],
    ["template", "--facts", facts],
    ["plugin_manifest", "--font", "a.ttf"],
    ["project", "--limit", "x"],
    ["spec", "--facts", join(host.directory, "none.json")],
    ["spec", "--limit", "-1"],
  ])
    assert.equal(
      (await run([...args, ...refused], host.directory)).code,
      2,
      refused.join(" "),
    );
  assert.equal((await host.requests()).length, 2);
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
