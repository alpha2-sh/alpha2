import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import test from "node:test";

import { Alpha2NodeClient } from "../../dist/index.js";
import { executable } from "../../../../../scripts/lib/cargo-target.mjs";
import { typeErrors } from "../type-errors.mjs";

const root = resolve(import.meta.dirname, "..", "..", "..", "..", "..");
const hostPath =
  process.env.ALPHA2_HOST_BINARY ?? executable("alpha2-host", "debug");
const SECOND = 120_000;

const declared = (type, answer) =>
  typeErrors(`
import type { ${type} } from "../dist/index.js";
export const answer: ${type} = ${JSON.stringify(answer, null, 1)};
`);

const undeclaredFields = (type, answer) =>
  typeErrors(`
import type { ${type} } from "../dist/index.js";
type Named<T> = keyof { [K in keyof T as string extends K ? never : K]: 1 };
export const fields: readonly Named<${type}>[] = ${JSON.stringify(Object.keys(answer))};
`);

for (const renderer of ["auto", "cpu"])
  test(`the host's answers fit the declared types, renderer ${renderer}`, async () => {
    const client = new Alpha2NodeClient({ hostPath, renderer });
    const directory = await mkdtemp(join(tmpdir(), "alpha2-declared-answers-"));
    try {
      const project = JSON.parse(
        await readFile(
          join(root, "tests/cases/host-parity-project.json"),
          "utf8",
        ),
      );
      const tone = {
        ...project,
        sources: [{ id: "tone", locator: "asset://tone", kind: "audio" }],
        timeline: {
          tracks: [
            {
              id: "a1",
              name: "A1",
              kind: "audio",
              clips: [
                {
                  id: "tone",
                  source_id: "tone",
                  timeline_range: { start: 0, end: SECOND / 2 },
                  source_range: { start: 0, end: SECOND / 2 },
                },
              ],
            },
          ],
        },
      };
      const answers = { HostCapabilities: await client.getCapabilities() };
      const range = {
        startTicks: 0,
        endTicks: SECOND / 2,
        frameRate: { num: 30, den: 1 },
      };
      const assets = {
        "image-source": join(root, "tests/corpus/cross_topology_parity.png"),
      };
      await client.exportProject({
        ...range,
        project,
        assets,
        includeAudio: false,
        videoCodec: "mpeg4-part2",
        output: join(directory, "film.mp4"),
        onResult: (result) => (answers.NativeExportResult = result),
      });
      await client.exportProject({
        ...range,
        project: tone,
        assets: { tone: join(root, "tests/corpus/audio-stereo-pcm.wav") },
        includeVideo: false,
        output: join(directory, "sound.wav"),
        onResult: (result) => (answers.NativeAudioExportResult = result),
      });
      answers.StillResult = await client.stills({
        project,
        assets,
        stills: [{ time: 0, output: join(directory, "still.png") }],
      });
      for (const [type, answer] of Object.entries(answers)) {
        assert.deepEqual(declared(type, answer), [], type);
        assert.deepEqual(undeclaredFields(type, answer), [], type);
      }

      const { HostCapabilities: capabilities } = answers;
      const errors = declared("HostCapabilities", {
        ...capabilities,
        capabilities: {
          ...capabilities.capabilities,
          encode: { ...capabilities.capabilities.encode, undeclared: 1 },
        },
      });
      assert.equal(errors.length, 1, errors.join("\n"));
      assert.match(errors[0], /undeclared.* does not exist/);
    } finally {
      await client.close();
      await rm(directory, { recursive: true, force: true });
    }
  });
