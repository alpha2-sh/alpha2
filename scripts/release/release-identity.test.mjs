import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";

import {
  decide,
  expectedNames,
  main,
  readRelease,
  verify,
} from "./release-identity.mjs";

const TAG = "v1.2.3";
const HASH = "0".repeat(64);
const COMMIT = "1111111111111111111111111111111111111111\n";
const OTHER_COMMIT = "2222222222222222222222222222222222222222\n";
const LISTED = [
  "Alpha2FFI-1.2.3.xcframework.zip",
  "Alpha2FFI-1.2.3.xcframework.zip.checksum",
  "alpha2-1.2.3-linux-x64.tar.gz",
  "alpha2-android-1.2.3.aar",
];
const CHECKSUMS = LISTED.map((name) => `${HASH}  ${name}\n`).join("");
const OTHER_CHECKSUMS = `${"f".repeat(64)}  ${LISTED[0]}\n`;

const local = {
  commit: COMMIT,
  checksums: CHECKSUMS,
  names: expectedNames(CHECKSUMS),
};
const ALL_ASSETS = ["commit.txt", ...LISTED, "checksums.sha256"];

function release(overrides) {
  return {
    isDraft: false,
    assets: ALL_ASSETS,
    commit: COMMIT,
    checksums: CHECKSUMS,
    ...overrides,
  };
}

describe("expectedNames", () => {
  it("lists both markers and every file of checksums.sha256", () => {
    assert.deepEqual(expectedNames(CHECKSUMS), [
      "commit.txt",
      "checksums.sha256",
      ...LISTED,
    ]);
    assert.deepEqual(expectedNames(`${HASH} *binary.zip\n`), [
      "commit.txt",
      "checksums.sha256",
      "binary.zip",
    ]);
  });

  it("refuses a line that is not a sha256sum line", () => {
    assert.throws(() => expectedNames("not a checksum\n"), /unexpected line/);
  });
});

describe("decide", () => {
  it("publishes when there is no release", () => {
    assert.equal(decide(TAG, null, local).publish, true);
  });

  it("publishes into an empty release, draft or published", () => {
    for (const isDraft of [true, false]) {
      assert.equal(
        decide(
          TAG,
          release({ isDraft, assets: [], commit: null, checksums: null }),
          local,
        ).publish,
        true,
      );
    }
  });

  it("refuses a published release with assets but no commit.txt", () => {
    assert.throws(
      () =>
        decide(
          TAG,
          release({ assets: LISTED, commit: null, checksums: null }),
          local,
        ),
      /no commit\.txt, so this workflow did not make it: re-run .* or bump the version/,
    );
  });

  it("refuses a published release of another build", () => {
    assert.throws(
      () => decide(TAG, release({ commit: OTHER_COMMIT }), local),
      /another commit\.txt .*bump the version/,
    );
    assert.throws(
      () => decide(TAG, release({ checksums: OTHER_CHECKSUMS }), local),
      /another checksums\.sha256 .*bump the version/,
    );
  });

  it("skips a complete published release of this build", () => {
    assert.equal(decide(TAG, release({}), local).publish, false);
  });

  it("resumes a published release of this build missing an asset", () => {
    assert.equal(
      decide(
        TAG,
        release({
          assets: ALL_ASSETS.filter(
            (name) => name !== "Alpha2FFI-1.2.3.xcframework.zip.checksum",
          ),
        }),
        local,
      ).publish,
      true,
    );
  });

  it("resumes a published partial upload that stopped before checksums.sha256", () => {
    assert.equal(
      decide(
        TAG,
        release({
          assets: ["commit.txt", LISTED[0]],
          checksums: null,
        }),
        local,
      ).publish,
      true,
    );
  });

  it("refuses a draft with assets but no commit.txt", () => {
    assert.throws(
      () =>
        decide(
          TAG,
          release({
            isDraft: true,
            assets: LISTED,
            commit: null,
            checksums: null,
          }),
          local,
        ),
      /is a draft: delete the draft \(gh release delete v1\.2\.3, which keeps the tag\) and re-run/,
    );
  });

  it("refuses a draft of another build", () => {
    assert.throws(
      () =>
        decide(TAG, release({ isDraft: true, commit: OTHER_COMMIT }), local),
      /another commit\.txt .*delete the draft/,
    );
    assert.throws(
      () =>
        decide(
          TAG,
          release({ isDraft: true, checksums: OTHER_CHECKSUMS }),
          local,
        ),
      /another checksums\.sha256 .*delete the draft/,
    );
  });

  it("resumes a draft of this build, complete or partial", () => {
    assert.equal(
      decide(TAG, release({ isDraft: true }), local).publish,
      true,
    );
    assert.equal(
      decide(
        TAG,
        release({
          isDraft: true,
          assets: ["commit.txt", LISTED[0]],
          checksums: null,
        }),
        local,
      ).publish,
      true,
    );
  });
});

describe("verify", () => {
  it("passes a complete public release of this build", () => {
    assert.deepEqual(verify(TAG, release({}), local), []);
  });

  it("fails when the release does not exist", () => {
    assert.deepEqual(verify(TAG, null, local), ["release v1.2.3 not found"]);
  });

  it("fails a draft that holds every asset", () => {
    assert.deepEqual(verify(TAG, release({ isDraft: true }), local), [
      "release v1.2.3 is a draft",
    ]);
  });

  it("fails a public release missing one xcframework checksum file", () => {
    assert.deepEqual(
      verify(
        TAG,
        release({
          assets: ALL_ASSETS.filter(
            (name) => name !== "Alpha2FFI-1.2.3.xcframework.zip.checksum",
          ),
        }),
        local,
      ),
      ["release v1.2.3 lacks Alpha2FFI-1.2.3.xcframework.zip.checksum"],
    );
  });

  it("fails a public release with other or missing markers", () => {
    assert.deepEqual(verify(TAG, release({ commit: OTHER_COMMIT }), local), [
      "release v1.2.3 has another commit.txt than this run",
    ]);
    assert.deepEqual(
      verify(TAG, release({ checksums: OTHER_CHECKSUMS }), local),
      ["release v1.2.3 has another checksums.sha256 than this run"],
    );
    assert.deepEqual(
      verify(
        TAG,
        release({
          assets: ALL_ASSETS.filter((name) => name !== "checksums.sha256"),
          checksums: null,
        }),
        local,
      ),
      ["release v1.2.3 has no checksums.sha256"],
    );
  });
});

function fakeGh(state) {
  const calls = [];
  const gh = (args) => {
    calls.push(args);
    if (args[1] === "view") {
      if (state === null) {
        throw Object.assign(new Error("Command failed"), {
          stderr: "release not found\n",
        });
      }
      if (state === "error") {
        throw Object.assign(new Error("Command failed"), {
          stderr: "HTTP 502: Bad Gateway\n",
        });
      }
      return JSON.stringify({
        isDraft: state.isDraft,
        assets: state.assets.map((name) => ({ name, size: 1 })),
      });
    }
    assert.equal(args[1], "download");
    const name = args[args.indexOf("--pattern") + 1];
    const dir = args[args.indexOf("--dir") + 1];
    writeFileSync(
      join(dir, name),
      name === "commit.txt" ? state.commit : state.checksums,
    );
    return "";
  };
  return { gh, calls };
}

function withArtifacts(fn) {
  const dir = mkdtempSync(join(tmpdir(), "release-identity-test-"));
  try {
    writeFileSync(join(dir, "commit.txt"), COMMIT);
    writeFileSync(join(dir, "checksums.sha256"), CHECKSUMS);
    return fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

function run(argv, gh, env = {}) {
  const out = [];
  const err = [];
  const code = main(argv, {
    gh,
    env,
    out: (line) => out.push(line),
    err: (line) => err.push(line),
    wait: () => {},
  });
  return { code, out, err };
}

describe("readRelease", () => {
  it("returns null for a missing release and rethrows other errors", () => {
    assert.equal(readRelease({ tag: TAG, gh: fakeGh(null).gh }), null);
    assert.throws(
      () => readRelease({ tag: TAG, gh: fakeGh("error").gh }),
      /Command failed/,
    );
  });

  it("downloads only the markers the release holds", () => {
    const { gh, calls } = fakeGh(
      release({ assets: ["commit.txt", LISTED[0]], checksums: null }),
    );
    assert.deepEqual(readRelease({ tag: TAG, repo: "o/r", gh }), {
      isDraft: false,
      assets: ["commit.txt", LISTED[0]],
      commit: COMMIT,
      checksums: null,
    });
    assert.deepEqual(calls[0], [
      "release",
      "view",
      TAG,
      "--repo",
      "o/r",
      "--json",
      "isDraft,assets",
    ]);
    assert.equal(calls.length, 2);
  });
});

describe("release-identity CLI", () => {
  it("decide writes publish=false for a complete release of this build", () => {
    withArtifacts((dir) => {
      const output = join(dir, "github-output");
      writeFileSync(output, "");
      const result = run(
        ["decide", "--tag", TAG, "--dir", dir],
        fakeGh(release({})).gh,
        { GITHUB_OUTPUT: output },
      );
      assert.equal(result.code, 0, result.err.join("\n"));
      assert.equal(result.out.at(-1), "publish=false");
      assert.equal(readFileSync(output, "utf8"), "publish=false\n");
    });
  });

  it("decide writes publish=true when there is no release", () => {
    withArtifacts((dir) => {
      const result = run(["decide", "--tag", TAG, "--dir", dir], fakeGh(null).gh);
      assert.equal(result.code, 0);
      assert.equal(result.out.at(-1), "publish=true");
    });
  });

  it("decide exits 1 with an annotation for another build's draft", () => {
    withArtifacts((dir) => {
      const result = run(
        ["decide", "--tag", TAG, "--dir", dir],
        fakeGh(release({ isDraft: true, commit: OTHER_COMMIT })).gh,
        { GITHUB_ACTIONS: "true" },
      );
      assert.equal(result.code, 1);
      assert.match(result.err[0], /^::error::.*delete the draft/);
    });
  });

  it("decide exits 1 on a gh error other than a missing release", () => {
    withArtifacts((dir) => {
      const result = run(
        ["decide", "--tag", TAG, "--dir", dir],
        fakeGh("error").gh,
      );
      assert.equal(result.code, 1);
      assert.match(result.err[0], /HTTP 502/);
    });
  });

  it("verify passes a complete public release and fails a draft", () => {
    withArtifacts((dir) => {
      const args = ["verify", "--tag", TAG, "--dir", dir];
      assert.equal(run(args, fakeGh(release({})).gh).code, 0);
      const draft = run(args, fakeGh(release({ isDraft: true })).gh);
      assert.equal(draft.code, 1);
      assert.deepEqual(draft.err, ["release v1.2.3 is a draft"]);
    });
  });

  it("verify reads the release again before failing", () => {
    withArtifacts((dir) => {
      let views = 0;
      const complete = fakeGh(release({})).gh;
      const draft = fakeGh(release({ isDraft: true })).gh;
      const gh = (args) => {
        if (args[1] === "view") views += 1;
        return (views < 2 ? draft : complete)(args);
      };
      const result = run(["verify", "--tag", TAG, "--dir", dir], gh);
      assert.equal(result.code, 0);
      assert.equal(views, 2);
    });
  });

  it("refuses an unknown mode or missing arguments", () => {
    assert.equal(run(["publish", "--tag", TAG, "--dir", "."], () => "").code, 2);
    assert.equal(run(["decide", "--tag", TAG], () => "").code, 2);
  });
});
