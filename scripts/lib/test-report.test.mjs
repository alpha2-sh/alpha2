import test from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import {
  collectRecords,
  compareVersions,
  expired,
  harnessTiming,
  judge,
  markdownSummary,
  parseJunit,
  parseTestLog,
  validateLedger,
  workspaceVersion,
} from "./test-report.mjs";

const where = { lane: "rust-tests", step: "rust" };
/** @param {import("./test-report.mjs").TestRecord[]} records */
const brief = (records) =>
  records.map(({ suite, test, outcome }) => `${outcome} ${suite} ${test}`);

const cargoOutput = `     Running unittests src/lib.rs (target/debug/deps/lt_sample-b9fc001a1564a972)

running 3 tests
test tests::fails ... FAILED
test tests::ignored ... ignored, needs gpu
test tests::passes ... ok

failures:

---- tests::fails stdout ----
    indented captured line
ok not-a-harness-case

thread 'tests::fails' (2371438) panicked at src/lib.rs:4:66:
assertion \`left == right\` failed
note: run with \`RUST_BACKTRACE=1\` environment variable to display a backtrace


failures:
    tests::fails

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass \`--lib\`
     Running tests/crash.rs (target/debug/deps/crash-6843d79565033900)

running 2 tests
test before ... ok
test zz_aborts ... error: test failed, to rerun pass \`--test crash\`

Caused by:
  process didn't exit successfully: \`/work/target/debug/deps/crash-6843d79565033900 --test-threads=1\` (signal: 6, SIGABRT: process abort signal)
   Doc-tests lt_sample

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: 2 targets failed:
    \`--lib\`
    \`--test crash\`
`;

test("cargo test output gives each test its binary and outcome, and names the test a crash ended", () => {
  assert.deepEqual(brief(parseTestLog(cargoOutput, where)), [
    "failed lt_sample tests::fails",
    "skipped lt_sample tests::ignored",
    "passed lt_sample tests::passes",
    "passed crash before",
    "crashed crash zz_aborts",
  ]);
});

test("a failure only the final failures list names is recorded once", () => {
  const output = `running 2 tests
test a ... FAILED
test b ... ok

failures:
    a
    hidden

test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
`;
  assert.deepEqual(brief(parseTestLog(output, where)), [
    "failed rust a",
    "passed rust b",
    "failed rust hidden",
  ]);
});

test("a single-threaded run whose status lands on a later line still records it", () => {
  const output = `running 1 test
test slow::case ...
[driver] some uncaptured stderr
ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 9.00s
`;
  assert.deepEqual(brief(parseTestLog(output, where)), [
    "passed rust slow::case",
  ]);
});

test("a binary cut off by the job timeout reports its long-running test as hung", () => {
  const output = `     Running unittests src/lib.rs (target/debug/deps/alpha2_host-0123456789abcdef)

running 4 tests
test fast ... ok
test stuck ...
test stuck has been running for over 60 seconds
`;
  assert.deepEqual(brief(parseTestLog(output, where)), [
    "passed alpha2_host fast",
    "hung alpha2_host stuck",
  ]);
});

test("a watchdog line marks the tests it names as hung in its binary, which it stopped", () => {
  const output = `     Running unittests src/main.rs (target/release/deps/alpha2_host-0123456789abcdef)

running 3 tests
test done ... ok
test a::stuck has been running for over 60 seconds
test-watchdog: alpha2_host-0123456789abcdef exceeded 600s; still running: a::stuck, b::other
   Doc-tests alpha2_os

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
`;
  assert.deepEqual(brief(parseTestLog(output, where)), [
    "passed alpha2_host done",
    "hung alpha2_host a::stuck",
    "hung alpha2_host b::other",
  ]);
});

test("a compile error is a build failure", () => {
  const output = `error[E0425]: cannot find value \`x\` in this scope
error: could not compile \`alpha2-render\` (lib test) due to 1 previous error
`;
  assert.deepEqual(brief(parseTestLog(output, where)), [
    "failed build compile alpha2-render",
  ]);
});

test("harness lines, emulator binaries, XCTest and instrumentation", () => {
  const output = `browser-run: browser=chrome version=1
ok export-roundtrip {"frames":3}
FAIL audio-clock-tracking: drifted 40 ms
skip webcodecs-hevc: [webcodecs-video] no encoder
ok alpha2_render-0123456789abcdef on lavapipe (vulkan) (3 VUID-x)
FAIL alpha2_engine-0123456789abcdef on lavapipe (vulkan): exited 101: test result: FAILED.
     Running target/mobile-tests/alpha2_mobile-0123456789abcdef

running 1 test
test device_tests::plays ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.00s

Test Case '-[Alpha2Tests.PlayerTests testEnds]' passed (0.120 seconds).
Test Case '-[Alpha2Tests.PlayerTests testExports]' failed (2.500 seconds).
There was 1 failure:
1) exportsOnce(sh.alpha2.test.ExportTest)
java.lang.AssertionError
`;
  assert.deepEqual(brief(parseTestLog(output, { lane: "x", step: "cases" })), [
    "passed cases export-roundtrip",
    "failed cases audio-clock-tracking",
    "skipped cases webcodecs-hevc",
    "passed cases alpha2_render",
    "failed cases alpha2_engine",
    "passed alpha2_mobile device_tests::plays",
    "passed Alpha2Tests.PlayerTests testEnds",
    "failed Alpha2Tests.PlayerTests testExports",
    "failed sh.alpha2.test.ExportTest exportsOnce",
  ]);
});

test("a trailing timing on harness lines becomes the record's seconds", () => {
  const output = `ok export-roundtrip (1.23s)
ok export-roundtrip-details {"frames":3} (0.50s)
FAIL audio-clock-tracking: drifted 40 ms (12s)
skip webcodecs-hevc: [webcodecs-video] no encoder (the page: {"a":1}) (0.07s)
ok untimed {"frames":3}
FAIL untimed-failure: exited (vulkan)
ok alpha2_render-0123456789abcdef on lavapipe (vulkan) (3 VUID-x) (4.00s)
`;
  assert.deepEqual(
    parseTestLog(output, { lane: "x", step: "cases" }).map(
      ({ test, outcome, seconds }) => [test, outcome, seconds],
    ),
    [
      ["export-roundtrip", "passed", 1.23],
      ["export-roundtrip-details", "passed", 0.5],
      ["audio-clock-tracking", "failed", 12],
      ["webcodecs-hevc", "skipped", 0.07],
      ["untimed", "passed", null],
      ["untimed-failure", "failed", null],
      ["alpha2_render", "passed", 4],
    ],
  );
});

test("an ok line keeps a multi-word case name and drops its details", () => {
  const output = `ok the export reports the GPU-resident path (0.50s)
ok a frame drawn on the GPU matches (12 frames)
FAIL a frame drawn on the GPU matches: off by 3
ok shard 1/2 has none of the 7 test binaries
`;
  assert.deepEqual(brief(parseTestLog(output, { lane: "x", step: "gpu" })), [
    "passed gpu the export reports the GPU-resident path",
    "passed gpu a frame drawn on the GPU matches",
    "failed gpu a frame drawn on the GPU matches",
    "passed gpu shard 1/2 has none of the 7 test binaries",
  ]);
});

test("the harness timing suffix round-trips through the parser", () => {
  assert.equal(harnessTiming(1234.5), " (1.23s)");
  const [record] = parseTestLog(`FAIL case: why${harnessTiming(61_250)}\n`, {
    lane: "x",
    step: "cases",
  });
  assert.deepEqual([record.test, record.seconds], ["case", 61.25]);
});

test("JUnit from Node's test runner names tests by their describe blocks", () => {
  const xml = `<?xml version="1.0" encoding="utf-8"?>
<testsuites>
	<testsuite name="group" time="0.002" tests="3" failures="1" skipped="1">
		<testcase name="passes" time="0.000571" classname="test"/>
		<testcase name="fails &lt;x>" time="0.000632" classname="test" failure="1 == 2">
			<failure type="testCodeFailure" message="1 == 2">
Error: 1 == 2 at TestContext.&lt;anonymous>
			</failure>
		</testcase>
		<testcase name="skipped" time="0.000103" classname="test">
			<skipped type="skipped" message="no gpu"/>
		</testcase>
	</testsuite>
	<testcase name="top" time="0.000909" classname="test"/>
</testsuites>`;
  const records = parseJunit(xml, { lane: "js", step: "js", suite: "js" });
  assert.deepEqual(brief(records), [
    "passed js group > passes",
    "failed js group > fails <x>",
    "skipped js group > skipped",
    "passed js top",
  ]);
  assert.equal(records[0].seconds, 0.000571);
});

test("JUnit from pytest names tests by module and function", () => {
  const xml = `<?xml version="1.0" encoding="utf-8"?><testsuites><testsuite name="pytest" errors="1" failures="0" skipped="0" tests="2"><testcase classname="tests.test_client" name="test_export" time="1.5" /><testcase classname="tests.test_client" name="test_probe[3.11]" time="0.1"><error message="fixture failed">boom</error></testcase></testsuite></testsuites>`;
  assert.deepEqual(
    brief(parseJunit(xml, { lane: "py", step: "pytest", suite: "pytest" })),
    [
      "passed pytest tests.test_client::test_export",
      "failed pytest tests.test_client::test_probe[3.11]",
    ],
  );
});

test("records come from every log and JUnit file, by step", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "test-report-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(join(dir, "logs"));
  mkdirSync(join(dir, "results"));
  writeFileSync(join(dir, "logs", "cases.log"), "FAIL one: why\n");
  writeFileSync(
    join(dir, "logs", "validation.alpha2_render-0123456789abcdef.log"),
    "running 1 test\ntest gpu::draws ... ok\n\ntest result: ok. 1 passed; 0 failed\n",
  );
  writeFileSync(
    join(dir, "results", "js.editor.xml"),
    '<testsuites><testcase name="t" classname="test"/></testsuites>',
  );
  const records = collectRecords({
    lane: "browser",
    logsDir: join(dir, "logs"),
    resultsDir: join(dir, "results"),
  });
  assert.deepEqual(
    records.map(({ step, suite, test }) => `${step} ${suite} ${test}`),
    [
      "cases cases one",
      "validation alpha2_render gpu::draws",
      "js js.editor t",
    ],
  );
});

const entry = (overrides = {}) => ({
  lane: "mobile-test-android-29",
  test: "device_tests::exports_twice",
  reason: "emulator encoder keyframes vary",
  added: "2026-11-17",
  until: "0.7.0",
  ...overrides,
});

test("the ledger is validated as a whole", () => {
  assert.deepEqual(validateLedger({ failures: [entry()] }), [entry()]);
  assert.throws(() => validateLedger([]), /"failures" array/);
  assert.throws(
    () =>
      validateLedger({
        failures: [
          entry({ until: "next", extra: 1 }),
          entry({ test: "*" }),
          entry({ maxFailing: 2 }),
          entry({ added: "17.11.2026" }),
        ],
      }),
    (/** @type {Error} */ error) => {
      assert.match(error.message, /failures\[0\] has unknown key extra/);
      assert.match(error.message, /failures\[0\]\.until is not a release/);
      assert.match(error.message, /failures\[1\]\.maxFailing must be/);
      assert.match(error.message, /failures\[2\]\.maxFailing is only for/);
      assert.match(error.message, /failures\[3\]\.added is not YYYY-MM-DD/);
      return true;
    },
  );
});

test("an entry lives through its release's development and expires at that release", () => {
  assert.equal(compareVersions("0.10.0", "0.9.9"), 1);
  assert.equal(compareVersions("0.6.0", "0.6.0"), 0);
  const e = entry({ until: "0.6.0" });
  assert.equal(expired(e, { version: "0.6.0", release: false }), false);
  assert.equal(expired(e, { version: "0.6.0", release: true }), true);
  assert.equal(expired(e, { version: "0.6.1", release: false }), true);
  assert.equal(expired(e, { version: "0.5.3", release: true }), false);
});

test("a prerelease workspace version comes before its release", () => {
  assert.equal(compareVersions("0.12.0-rc.1", "0.12.0"), -1);
  assert.equal(compareVersions("0.12.0-rc.1", "0.12.1"), -1);
  assert.equal(compareVersions("0.12.0-rc.1", "0.11.9"), 1);
  const e = entry({ until: "0.12.1" });
  assert.equal(expired(e, { version: "0.12.0-rc.1", release: false }), false);
  assert.equal(expired(e, { version: "0.12.0-rc.1", release: true }), false);
  assert.equal(
    expired(entry({ until: "0.12.0" }), {
      version: "0.12.0-rc.1",
      release: true,
    }),
    false,
  );
});

test("prerelease versions compare by SemVer precedence", () => {
  assert.equal(compareVersions("0.12.0", "0.12.0"), 0);
  assert.equal(compareVersions("0.12.0-rc.1", "0.12.0-rc.1"), 0);
  assert.equal(compareVersions("0.12.0-rc.2", "0.12.0-rc.10"), -1);
  assert.equal(compareVersions("0.12.0-alpha", "0.12.0-1"), 1);
  assert.equal(compareVersions("0.12.0-alpha", "0.12.0-alpha.1"), -1);
  assert.equal(compareVersions("0.12.0-beta", "0.12.0-alpha.9"), 1);
  assert.equal(compareVersions("0.12.0", "0.12.0-rc.1"), 1);
  assert.throws(() => compareVersions("0.12", "0.12.0"), /0\.12/);
  assert.throws(() => compareVersions("0.12.x", "0.12.0"), /0\.12\.x/);
  assert.throws(() => compareVersions("0.12.0-rc..1", "0.12.0"), /rc\.\.1/);
});

/** @param {string} test @param {import("./test-report.mjs").Outcome} [outcome] @param {string} [step] */
const record = (test, outcome = "failed", step = "device") => ({
  lane: "mobile-test-android-29",
  step,
  suite: "alpha2_mobile",
  test,
  outcome,
  seconds: null,
});
const at = { lane: "mobile-test-android-29", version: "0.6.0", release: false };

test("an environment lane passes when the ledger explains every failure", () => {
  const verdict = judge(
    [record("device_tests::exports_twice"), record("ok", "passed")],
    { device: { outcome: "failure", conclusion: "success" } },
    [entry()],
    at,
  );
  assert.equal(verdict.unexplained.length, 0);
  assert.equal(verdict.known.length, 1);
  assert.equal(verdict.expired.length, 0);
});

test("a failure the ledger does not name, an expired entry or a silent failed step fail the lane", () => {
  const ledger = [entry(), entry({ test: "old", until: "0.5.3" })];
  const verdict = judge(
    [record("device_tests::exports_twice"), record("new_failure")],
    {
      device: { outcome: "failure", conclusion: "success" },
      boot: { outcome: "failure", conclusion: "success" },
      setup: { outcome: "success", conclusion: "success" },
    },
    ledger,
    at,
  );
  assert.deepEqual(
    verdict.unexplained.map(({ test }) => test),
    ["new_failure", "step boot failed without a failed test"],
  );
  assert.deepEqual(
    verdict.expired.map(({ test }) => test),
    ["old"],
  );
});

test("a wildcard entry explains at most maxFailing failures, and other lanes' entries none", () => {
  const wildcard = entry({ test: "*", maxFailing: 2 });
  const two = [record("a"), record("b")];
  assert.equal(judge(two, {}, [wildcard], at).unexplained.length, 0);
  assert.equal(
    judge([...two, record("c")], {}, [wildcard], at).unexplained.length,
    3,
  );
  assert.equal(
    judge(two, {}, [entry({ test: "*", maxFailing: 2, lane: "other" })], at)
      .unexplained.length,
    2,
  );
});

test("the summary lists failures, and for an environment lane the ledger's view", () => {
  const records = [record("a"), record("b", "passed"), record("c", "hung")];
  const gate = markdownSummary(records, { lane: "rust-tests" });
  assert.match(gate, /### Tests: rust-tests/);
  assert.match(gate, /1 failed, 1 passed, 1 hung/);
  assert.match(gate, /\| hung \| alpha2_mobile \| c \|/);
  const verdict = judge(records, {}, [entry({ test: "a" })], at);
  const observe = markdownSummary(records, { lane: "x", verdict });
  assert.match(observe, /Not in the known-failure ledger\*\* \(1\)/);
  assert.match(observe, /\| failed \| alpha2_mobile \| a \| emulator encoder/);
});

test("the summary lists the slowest timed records, and none when nothing is timed", () => {
  const timed = (test, seconds) => ({ ...record(test, "passed"), seconds });
  const records = [
    timed("fast", 0.1),
    record("untimed", "passed"),
    timed("slowest", 30),
    timed("middle", 2.5),
  ];
  const summary = markdownSummary(records, { lane: "x", slowest: 2 });
  assert.match(summary, /\*\*Slowest cases\*\* \(2\)/);
  assert.match(
    summary,
    /\| 30\.00 \| passed \| alpha2_mobile \| slowest \|\n\| 2\.50 \| passed \| alpha2_mobile \| middle \|\n\n/,
  );
  assert.doesNotMatch(summary, /\| fast \|/);
  const verdict = judge(records, {}, [], at);
  assert.match(
    markdownSummary(records, { lane: "x", verdict }),
    /Slowest cases\*\* \(3\)/,
  );
  assert.doesNotMatch(markdownSummary([record("a")], { lane: "x" }), /Slowest/);
});

test("the workspace version is read from Cargo.toml", () => {
  assert.match(workspaceVersion(), /^\d+\.\d+\.\d+$/);
});
