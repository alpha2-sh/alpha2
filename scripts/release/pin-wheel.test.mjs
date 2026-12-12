import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  mkdirSync,
  mkdtempSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const pinWheel = resolve(import.meta.dirname, "pin-wheel.py");
const root = resolve(import.meta.dirname, "..", "..");
const VERSION = "0.10.1";
const TARGET = "linux-x64";
const WHEEL = `alpha2-${VERSION}-py3-none-any.whl`;

function findPython() {
  const repoVenv =
    process.platform === "win32"
      ? join(
          root,
          "packages",
          "python",
          "alpha2",
          ".venv",
          "Scripts",
          "python.exe",
        )
      : join(root, "packages", "python", "alpha2", ".venv", "bin", "python");
  const candidates = [
    ...(process.env.PYTHON ? [[process.env.PYTHON]] : []),
    ["python3"],
    ["python"],
    ["py", "-3"],
    [repoVenv],
    ["uv", "run", "--no-project", "--python", "3.11", "python"],
  ];
  const probe = [
    "import sys",
    "assert sys.version_info >= (3, 9)",
    "try:",
    "    import ensurepip, venv",
    "    print('venv')",
    "except Exception:",
    "    print('plain')",
  ].join("\n");
  /** @type {{ command: string, prefix: string[], hasVenv: boolean } | null} */
  let fallback = null;
  for (const [command, ...prefix] of candidates) {
    const result = spawnSync(command, [...prefix, "-c", probe], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
    if (result.status !== 0) continue;
    const hasVenv = result.stdout.trim() === "venv";
    if (hasVenv) return { command, prefix, hasVenv: true };
    fallback ??= { command, prefix, hasVenv: false };
  }
  return fallback;
}

const python = findPython();
const noPython = python === null && "no Python 3 interpreter on this machine";

const WRITE_WHEEL = `
import base64, hashlib, json, sys, zipfile
path, entries = sys.argv[1], json.loads(sys.argv[2])
def digest(data):
    return "sha256=" + base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
dist_info = "alpha2-${VERSION}.dist-info"
rows = []
with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as wheel:
    for name, text, mode, record in entries:
        data = text.encode()
        info = zipfile.ZipInfo(name, (2026, 12, 9, 10, 20, 30))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (0o100000 | int(mode, 8)) << 16
        wheel.writestr(info, data)
        rows.append(record if record is not None else f"{name},{digest(data)},{len(data)}")
    rows.append(f"{dist_info}/RECORD,,")
    info = zipfile.ZipInfo(f"{dist_info}/RECORD", (2026, 12, 9, 10, 20, 30))
    info.compress_type = zipfile.ZIP_DEFLATED
    info.external_attr = 0o100644 << 16
    wheel.writestr(info, "".join(row + "\\n" for row in rows))
`;

const READ_WHEEL = `
import base64, hashlib, json, sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as wheel:
    assert wheel.testzip() is None
    print(json.dumps([
        {
            "name": info.filename,
            "data": wheel.read(info).decode(),
            "date": list(info.date_time),
            "attr": info.external_attr,
            "sha256": base64.urlsafe_b64encode(hashlib.sha256(wheel.read(info)).digest()).rstrip(b"=").decode(),
        }
        for info in wheel.infolist()
    ]))
`;

const dist = `alpha2-${VERSION}.dist-info`;
const baseEntries = () => [
  ["alpha2/__init__.py", "from alpha2.version import V\n", "644", null],
  ["alpha2/_native.abi3.so", "native", "755", null],
  [
    "alpha2/version.py",
    "import importlib.resources\nV = importlib.resources.files('alpha2').joinpath('_host_archives.json').read_text()\n",
    "644",
    null,
  ],
  [
    `${dist}/METADATA`,
    `Metadata-Version: 2.4\nName: alpha2\nVersion: ${VERSION}\n`,
    "644",
    null,
  ],
  [
    `${dist}/WHEEL`,
    "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
    "644",
    null,
  ],
  [`${dist}/licenses/LICENSE.md`, "MIT\n", "644", null],
];

/** @param {string[]} args */
function run(args) {
  assert.ok(python !== null);
  return spawnSync(python.command, [...python.prefix, ...args], {
    encoding: "utf8",
  });
}

/** @param {import("node:test").TestContext} t */
function fixture(t, entries = baseEntries()) {
  const dir = mkdtempSync(join(tmpdir(), "pin-wheel-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(join(dir, "in"));
  const wheel = join(dir, "in", WHEEL);
  const made = run(["-c", WRITE_WHEEL, wheel, JSON.stringify(entries)]);
  assert.equal(made.status, 0, made.stderr);
  const archive = join(dir, `alpha2-${VERSION}-${TARGET}-bundled.tar.gz`);
  writeFileSync(archive, "archive bytes");
  return { dir, wheel, archive, out: join(dir, "out") };
}

/** @param {string} wheel */
function read(wheel) {
  const listed = run(["-c", READ_WHEEL, wheel]);
  assert.equal(listed.status, 0, listed.stderr);
  /** @type {{ name: string, data: string, date: number[], attr: number, sha256: string }[]} */
  const entries = JSON.parse(listed.stdout);
  return entries;
}

const sha256 = createHash("sha256").update("archive bytes").digest("hex");
const expectedPins = `{"version": "${VERSION}", "archives": {"${TARGET}": "${sha256}"}}\n`;

test(
  "the pinned wheel holds the pins file and a RECORD that matches every entry",
  { skip: noPython },
  (t) => {
    const { wheel, archive, out } = fixture(t);
    const pinned = run([pinWheel, wheel, TARGET, archive, out]);
    assert.equal(pinned.status, 0, pinned.stderr);
    const before = read(wheel);
    const after = read(join(out, WHEEL));
    assert.equal(statSync(join(out, WHEEL)).mode, statSync(wheel).mode);

    assert.deepEqual(
      after.map((entry) => entry.name),
      [
        "alpha2/__init__.py",
        "alpha2/_host_archives.json",
        "alpha2/_native.abi3.so",
        "alpha2/version.py",
        `${dist}/METADATA`,
        `${dist}/WHEEL`,
        `${dist}/licenses/LICENSE.md`,
        `${dist}/RECORD`,
      ],
    );
    const pins = after.find(
      (entry) => entry.name === "alpha2/_host_archives.json",
    );
    assert.equal(pins?.data, expectedPins);
    assert.deepEqual(pins?.date, [2026, 12, 9, 10, 20, 30]);
    assert.equal(pins?.attr, 0o100644 * 65536);
    for (const original of before.filter(
      (entry) => !/RECORD$/.test(entry.name),
    ))
      assert.deepEqual(
        after.find((entry) => entry.name === original.name),
        original,
      );

    const record = after.find((entry) => entry.name === `${dist}/RECORD`);
    const rows = (record?.data ?? "").trimEnd().split("\n");
    assert.equal(rows.at(-1), `${dist}/RECORD,,`);
    assert.deepEqual(
      rows.slice(0, -1),
      after
        .filter((entry) => entry.name !== `${dist}/RECORD`)
        .map(
          (entry) =>
            `${entry.name},sha256=${entry.sha256},${Buffer.byteLength(entry.data)}`,
        ),
    );
  },
);

test(
  "a pins file already in the wheel is replaced, not duplicated",
  { skip: noPython },
  (t) => {
    const entries = baseEntries();
    entries.splice(3, 0, [
      "alpha2/_host_archives.json",
      '{"version": "0.0.0", "archives": {}}\n',
      "644",
      null,
    ]);
    const { wheel, archive, out } = fixture(t, entries);
    const pinned = run([pinWheel, wheel, TARGET, archive, out]);
    assert.equal(pinned.status, 0, pinned.stderr);
    const after = read(join(out, WHEEL));
    const pins = after.filter(
      (entry) => entry.name === "alpha2/_host_archives.json",
    );
    assert.deepEqual(
      pins.map((entry) => entry.data),
      [expectedPins],
    );
    const record = after.find((entry) => entry.name === `${dist}/RECORD`);
    assert.equal(
      (record?.data.match(/^alpha2\/_host_archives\.json,/gm) ?? []).length,
      1,
    );
  },
);

test(
  "a wrong target, another version or a damaged RECORD is refused",
  { skip: noPython },
  (t) => {
    const { dir, wheel, archive, out } = fixture(t);
    const wrongTarget = run([pinWheel, wheel, "win-x64", archive, out]);
    assert.notEqual(wrongTarget.status, 0);
    assert.match(wrongTarget.stderr, /not a bundled win-x64 archive/);

    const otherVersion = join(dir, `alpha2-0.10.2-${TARGET}-bundled.tar.gz`);
    writeFileSync(otherVersion, "archive bytes");
    const mismatch = run([pinWheel, wheel, TARGET, otherVersion, out]);
    assert.notEqual(mismatch.status, 0);
    assert.match(mismatch.stderr, /is not version 0\.10\.2/);

    const damaged = baseEntries();
    damaged[1][3] = "alpha2/_native.abi3.so,sha256=AAAA,6";
    const broken = fixture(t, damaged);
    const refused = run([
      pinWheel,
      broken.wheel,
      TARGET,
      broken.archive,
      broken.out,
    ]);
    assert.notEqual(refused.status, 0);
    assert.match(refused.stderr, /_native\.abi3\.so does not match its/);
  },
);

test(
  "pip installs the pinned wheel and the package reads its pins",
  {
    skip:
      noPython ||
      (!python?.hasVenv &&
        "Python 3 on this machine has no venv/ensurepip module"),
  },
  (t) => {
    const { dir, wheel, archive, out } = fixture(t);
    assert.equal(run([pinWheel, wheel, TARGET, archive, out]).status, 0);
    const venv = join(dir, "venv");
    const made = run(["-m", "venv", venv]);
    assert.equal(made.status, 0, made.stderr);
    const venvPython =
      process.platform === "win32"
        ? join(venv, "Scripts", "python.exe")
        : join(venv, "bin", "python");
    const installed = spawnSync(
      venvPython,
      [
        "-m",
        "pip",
        "install",
        "--no-index",
        "--no-deps",
        "--disable-pip-version-check",
        "--quiet",
        join(out, WHEEL),
      ],
      { encoding: "utf8" },
    );
    assert.equal(installed.status, 0, installed.stderr);
    const imported = spawnSync(
      venvPython,
      [
        "-c",
        'import alpha2, sys; sys.stdout.buffer.write(alpha2.V.encode("utf-8"))',
      ],
      { encoding: "utf8", cwd: dir },
    );
    assert.equal(imported.status, 0, imported.stderr);
    assert.equal(imported.stdout, expectedPins);
  },
);
