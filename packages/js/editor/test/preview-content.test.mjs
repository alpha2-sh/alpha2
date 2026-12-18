import test from "node:test";
import assert from "node:assert/strict";

import { hasContent } from "../dist/browser/runtime/content.js";

const project = (tracks, data = []) => ({
  schema_version: 1,
  id: "p",
  name: "Content",
  settings: {
    width: 64,
    height: 36,
    frame_rate: { num: 30, den: 1 },
    sample_rate: 48000,
  },
  sources: [],
  data,
  timeline: { tracks },
});

const words = (anchor) => ({
  id: "w",
  kind: "words",
  anchor,
  words: [{ start: 0, end: 120000, text: "Hello" }],
});

const captionTrack = (captions) => ({
  id: "c",
  name: "Captions",
  kind: "caption",
  ...(captions === undefined ? {} : { captions }),
});

test("nothing loaded and an empty timeline have no content", () => {
  assert.equal(hasContent(null), false);
  assert.equal(hasContent(undefined), false);
  assert.equal(hasContent(project([])), false);
});

test("a clip or a literal cue is content", () => {
  assert.equal(
    hasContent(
      project([
        {
          id: "v",
          name: "V",
          kind: "video",
          clips: [
            {
              id: "a",
              source_id: "s",
              timeline_range: { start: 0, end: 4000 },
              source_range: { start: 0, end: 4000 },
            },
          ],
        },
      ]),
    ),
    true,
  );
  assert.equal(
    hasContent(
      project([
        captionTrack({
          cues: [{ timeline_range: { start: 0, end: 4000 }, text: "Hi" }],
        }),
      ]),
    ),
    true,
  );
});

test("a caption track with neither cues nor words has no content", () => {
  assert.equal(hasContent(project([captionTrack(undefined)])), false);
  assert.equal(hasContent(project([captionTrack({})])), false);
});

test("captions from timeline-anchored words are content and from source-anchored words are not", () => {
  const fromWords = captionTrack({ from_words: { data: "w", max_chars: 32 } });
  assert.equal(
    hasContent(project([fromWords], [words({ type: "timeline" })])),
    true,
  );
  assert.equal(
    hasContent(
      project([fromWords], [words({ type: "source", source_id: "v" })]),
    ),
    false,
  );
  assert.equal(hasContent(project([fromWords])), false);
});
