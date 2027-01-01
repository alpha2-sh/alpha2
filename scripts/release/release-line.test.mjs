import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { releaseLine } from "./release-line.mjs";

const TAGS = ["v0.9.0", "v0.15.0", "v0.16.0"];

describe("releaseLine", () => {
  it("gives a patch of an older line that line's tag", () => {
    assert.deepEqual(releaseLine("0.15.1", [...TAGS, "v0.15.1"]), {
      newest: false,
      npmTag: "line-0.15",
    });
  });

  it("makes the highest version the latest, compared by number", () => {
    const latest = { newest: true, npmTag: "latest" };
    assert.deepEqual(releaseLine("0.17.0", [...TAGS, "v0.17.0"]), latest);
    assert.deepEqual(releaseLine("0.16.1", TAGS), latest);
    assert.deepEqual(releaseLine("0.10.0", ["v0.9.0"]), latest);
    assert.deepEqual(releaseLine("0.1.0", []), latest);
  });

  it("tags a pre-release next", () => {
    assert.deepEqual(releaseLine("0.17.0-rc.1", TAGS), {
      newest: false,
      npmTag: "next",
    });
  });

  it("does not count pre-releases and other tags", () => {
    assert.equal(
      releaseLine("0.17.0", [...TAGS, "v0.18.0-rc.1", "v1", "vendor-9.0.0"])
        .newest,
      true,
    );
  });

  it("refuses what is no version", () => {
    for (const version of ["", "v0.17.0", "0.17", "0.17.0-"])
      assert.throws(() => releaseLine(version, TAGS), /not a version/);
  });
});
