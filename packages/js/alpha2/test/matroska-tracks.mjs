const ID = {
  segment: 0x18538067,
  tracks: 0x1654ae6b,
  trackEntry: 0xae,
  trackNumber: 0xd7,
  cluster: 0x1f43b675,
  simpleBlock: 0xa3,
  blockGroup: 0xa0,
  block: 0xa1,
  cues: 0x1c53bb6b,
  cuePoint: 0xbb,
  cueTrackPositions: 0xb7,
  cueTrack: 0xf7,
};
const MASTERS = new Set([
  ID.segment,
  ID.tracks,
  ID.trackEntry,
  ID.cluster,
  ID.blockGroup,
  ID.cues,
  ID.cuePoint,
  ID.cueTrackPositions,
]);
const TRACK_NUMBERS = new Set([ID.trackNumber, ID.cueTrack]);
const BLOCKS = new Set([ID.simpleBlock, ID.block]);

function vint(bytes, at, keepMarker) {
  const length = Math.clz32(bytes[at]) - 23;
  let value = keepMarker ? bytes[at] : bytes[at] & (0xff >> length);
  for (let index = 1; index < length; index += 1)
    value = value * 256 + bytes[at + index];
  return { value, length };
}

export function withOneByteTrackNumbers(file, renumber) {
  const bytes = Uint8Array.from(file);
  const walk = (start, end) => {
    for (let at = start; at < end;) {
      const id = vint(bytes, at, true);
      const size = vint(bytes, at + id.length, false);
      const from = at + id.length + size.length;
      const to = Math.min(end, from + size.value);
      if (MASTERS.has(id.value)) walk(from, to);
      else if (TRACK_NUMBERS.has(id.value))
        bytes[to - 1] = renumber(bytes[to - 1]);
      else if (BLOCKS.has(id.value))
        bytes[from] = 0x80 | renumber(bytes[from] & 0x7f);
      at = to;
    }
  };
  walk(0, bytes.length);
  return bytes;
}
