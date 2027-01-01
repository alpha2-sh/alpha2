function* boxes(view, from, to) {
  for (let at = from; at + 8 <= to;) {
    const size = view.getUint32(at);
    const type = String.fromCharCode(
      ...new Uint8Array(view.buffer, view.byteOffset + at + 4, 4),
    );
    yield { type, at, end: at + size };
    at += size;
  }
}

function inside(view, box, type) {
  return [...boxes(view, box.at + 8, box.end)].filter(
    (child) => child.type === type,
  );
}

/**
 * `file`, an MP4 whose `moov` is its last box, whose `track`, counted from 0, has the version 0
 * edit list `edits` in place of its own. An edit plays `duration` movie units from `mediaTime` of
 * the media, or nothing when that is -1.
 */
export function withEdits(file, track, edits) {
  const bytes = new Uint8Array(file);
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const moov = [...boxes(view, 0, bytes.length)].at(-1);
  if (moov.type !== "moov") throw new Error("moov is not the last box");
  const trak = inside(view, moov, "trak")[track];
  const [edts] = inside(view, trak, "edts");
  const [elst] = inside(view, edts, "elst");
  const list = new DataView(new ArrayBuffer(16 + edits.length * 12));
  list.setUint32(0, list.byteLength);
  list.setUint32(4, view.getUint32(elst.at + 4));
  list.setUint32(12, edits.length);
  for (const [index, { mediaTime, duration }] of edits.entries()) {
    const at = 16 + index * 12;
    list.setUint32(at, duration);
    list.setInt32(at + 4, mediaTime);
    list.setUint32(at + 8, 0x0001_0000);
  }
  const edited = new Uint8Array(
    bytes.length + list.byteLength - (elst.end - elst.at),
  );
  edited.set(bytes.subarray(0, elst.at));
  edited.set(new Uint8Array(list.buffer), elst.at);
  edited.set(bytes.subarray(elst.end), elst.at + list.byteLength);
  const sizes = new DataView(edited.buffer);
  for (const { at, end } of [moov, trak, edts])
    sizes.setUint32(at, end - at + edited.length - bytes.length);
  return edited;
}
