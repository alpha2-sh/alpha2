import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, it } from "node:test";

import {
  EXIT_ERROR,
  EXIT_NOT_VALIDATED,
  EXIT_VALIDATED,
  findValidatedRun,
  main,
  passedEveryJob,
} from "./validated-run.mjs";

const script = join(resolve(import.meta.dirname), "validated-run.mjs");
const REPO = "owner/repo";

function jobs(success, skipped = 0, other = []) {
  return [
    ...Array.from({ length: success }, (_, i) => ({
      name: `job-${i}`,
      conclusion: "success",
    })),
    ...Array.from({ length: skipped }, (_, i) => ({
      name: `skipped-${i}`,
      conclusion: "skipped",
    })),
    ...other.map((conclusion, i) => ({ name: `other-${i}`, conclusion })),
  ];
}

function fakeApi(runsBySha, jobsByRun) {
  const calls = [];
  const api = (path) => {
    calls.push(path);
    const url = new URL(path, "https://api.invalid/");
    const page = Number(url.searchParams.get("page"));
    const perPage = Number(url.searchParams.get("per_page"));
    assert.ok(page >= 1 && perPage === 100, path);
    const slice = (items) => items.slice((page - 1) * perPage, page * perPage);
    const runMatch = url.pathname.match(/\/actions\/runs\/(\d+)\/jobs$/);
    if (runMatch) {
      return { jobs: slice(jobsByRun[runMatch[1]] ?? []) };
    }
    assert.equal(url.searchParams.get("status"), "success");
    const sha = url.searchParams.get("head_sha") ?? "";
    return { workflow_runs: slice(runsBySha[sha] ?? []) };
  };
  return { api, calls };
}

function find(runsBySha, jobsByRun, shas = Object.keys(runsBySha)) {
  const { api } = fakeApi(runsBySha, jobsByRun);
  return findValidatedRun({ repo: REPO, workflow: "ci.yml", shas, api });
}

describe("passedEveryJob", () => {
  it("refuses an empty job list", () => {
    assert.equal(passedEveryJob([]), false);
  });

  it("refuses a single failed or cancelled job among successes", () => {
    assert.equal(passedEveryJob(jobs(30, 0, ["failure"])), false);
    assert.equal(passedEveryJob(jobs(30, 0, ["cancelled"])), false);
    assert.equal(passedEveryJob(jobs(30, 0, [null])), false);
  });

  it("accepts a run where every job succeeded", () => {
    assert.equal(passedEveryJob(jobs(31)), true);
  });
});

describe("findValidatedRun", () => {
  it("refuses a docs-only push run that skipped every test job", () => {
    assert.equal(
      find({ a: [{ id: 1, event: "push" }] }, { 1: jobs(2, 29) }),
      null,
    );
  });

  it("accepts the same push run when every job ran and succeeded", () => {
    const found = find({ a: [{ id: 1, event: "push" }] }, { 1: jobs(31) });
    assert.equal(found?.run.id, 1);
    assert.equal(found?.sha, "a");
    assert.equal(found?.jobs.length, 31);
  });

  it("refuses a partial dispatch and accepts a full one", () => {
    assert.equal(
      find({ a: [{ id: 2, event: "workflow_dispatch" }] }, { 2: jobs(6, 28) }),
      null,
    );
    assert.equal(
      find({ a: [{ id: 3, event: "workflow_dispatch" }] }, { 3: jobs(34) })?.run
        .id,
      3,
    );
  });

  it("refuses a push run that skipped only the environment lanes", () => {
    const environment = (conclusion) =>
      [
        "Browser (macOS VM Metal, software adapter)",
        "Mobile tests (iOS simulator)",
        "GPU validation (dx12)",
        "advisories",
      ].map((name) => ({ name, conclusion }));
    const runs = { a: [{ id: 13, event: "push" }] };
    assert.equal(
      find(runs, { 13: [...jobs(55), ...environment("skipped")] }),
      null,
    );
    const unified = [...jobs(55), ...environment("success")];
    assert.equal(find(runs, { 13: unified })?.jobs.length, unified.length);
  });

  it("refuses a pull request run and accepts a release branch push", () => {
    assert.equal(
      find({ a: [{ id: 4, event: "pull_request" }] }, { 4: jobs(31) }),
      null,
    );
    assert.equal(
      find(
        {
          a: [
            { id: 4, event: "pull_request" },
            { id: 5, event: "push", head_branch: "release/v1.2.3" },
          ],
        },
        { 4: jobs(31), 5: jobs(31) },
      )?.run.id,
      5,
    );
  });

  it("refuses a run with no jobs and a run with one failure", () => {
    assert.equal(find({ a: [{ id: 6, event: "push" }] }, { 6: [] }), null);
    assert.equal(
      find({ a: [{ id: 7, event: "push" }] }, { 7: jobs(30, 0, ["failure"]) }),
      null,
    );
    assert.equal(
      find(
        { a: [{ id: 8, event: "push" }] },
        { 8: jobs(30, 0, ["cancelled"]) },
      ),
      null,
    );
  });

  it("reads every page of jobs", () => {
    const { api, calls } = fakeApi(
      { a: [{ id: 9, event: "push" }] },
      { 9: jobs(103) },
    );
    const found = findValidatedRun({
      repo: REPO,
      workflow: "ci.yml",
      shas: ["a"],
      api,
    });
    assert.equal(found?.jobs.length, 103);
    assert.deepEqual(
      calls.filter((path) => path.includes("/jobs")),
      [
        "repos/owner/repo/actions/runs/9/jobs?per_page=100&page=1",
        "repos/owner/repo/actions/runs/9/jobs?per_page=100&page=2",
      ],
    );
  });

  it("refuses a run whose skipped job is on the second page", () => {
    assert.equal(
      find({ a: [{ id: 10, event: "push" }] }, { 10: jobs(102, 1) }),
      null,
    );
  });

  it("reads every page of runs", () => {
    const partial = Array.from({ length: 100 }, (_, i) => ({
      id: 100 + i,
      event: "push",
    }));
    const jobsByRun = Object.fromEntries(
      partial.map((run) => [run.id, jobs(2, 29)]),
    );
    jobsByRun[500] = jobs(31);
    assert.equal(
      find({ a: [...partial, { id: 500, event: "push" }] }, jobsByRun)?.run.id,
      500,
    );
  });

  it("returns the full run of a later commit when the first has only a partial one", () => {
    const found = find(
      {
        a: [{ id: 11, event: "push" }],
        b: [{ id: 12, event: "push" }],
      },
      { 11: jobs(2, 29), 12: jobs(31) },
      ["a", "b"],
    );
    assert.equal(found?.run.id, 12);
    assert.equal(found?.sha, "b");
  });

  it("propagates API errors", () => {
    assert.throws(
      () =>
        findValidatedRun({
          repo: REPO,
          workflow: "ci.yml",
          shas: ["a"],
          api: () => {
            throw new Error("HTTP 502");
          },
        }),
      /HTTP 502/,
    );
  });

  it("refuses a response without a list", () => {
    assert.throws(
      () =>
        findValidatedRun({
          repo: REPO,
          workflow: "ci.yml",
          shas: ["a"],
          api: () => ({ message: "Not Found" }),
        }),
      /no workflow_runs list/,
    );
  });
});

describe("validated-run CLI", () => {
  const args = ["--repo", REPO, "--workflow", "ci.yml", "a"];

  it("exits 0 for a validated tree and 1 for an unvalidated one", () => {
    const full = fakeApi({ a: [{ id: 1, event: "push" }] }, { 1: jobs(31) });
    assert.equal(main(args, full.api), EXIT_VALIDATED);
    const partial = fakeApi(
      { a: [{ id: 1, event: "push" }] },
      { 1: jobs(2, 29) },
    );
    assert.equal(main(args, partial.api), EXIT_NOT_VALIDATED);
  });

  it("exits 2 on an API error and on missing arguments", () => {
    assert.equal(
      main(args, () => {
        throw new Error("HTTP 401");
      }),
      EXIT_ERROR,
    );
    assert.equal(
      main(["--repo", REPO, "a"], () => ({})),
      EXIT_ERROR,
    );
    assert.equal(
      main(["--repo", REPO, "--workflow", "ci.yml"], () => ({})),
      EXIT_ERROR,
    );
  });

  it(
    "exits 2 from the command line when gh fails",
    {
      skip:
        process.platform === "win32" && "a POSIX shell script stands in for gh",
    },
    () => {
      const bin = mkdtempSync(join(tmpdir(), "validated-run-gh-"));
      try {
        const gh = join(bin, "gh");
        writeFileSync(
          gh,
          "#!/bin/sh\necho 'HTTP 401: Bad credentials' >&2\nexit 1\n",
        );
        chmodSync(gh, 0o755);
        const result = spawnSync(process.execPath, [script, ...args], {
          encoding: "utf8",
          env: { ...process.env, PATH: `${bin}:${process.env.PATH}` },
        });
        assert.equal(result.status, EXIT_ERROR, result.stderr);
        assert.match(result.stderr, /Bad credentials/);
      } finally {
        rmSync(bin, { recursive: true, force: true });
      }
    },
  );
});
