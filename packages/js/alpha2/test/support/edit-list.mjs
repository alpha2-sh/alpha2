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
 * `file`, an MP4 whose `track`, counted from 0, has one version 0 edit, with that edit playing
 * `duration` movie units from `mediaTime` of the media.
 */
export function withEdit(file, track, { mediaTime, duration }) {
  const bytes = new Uint8Array(file).slice();
  const view = new DataView(bytes.buffer);
  const moov = [...boxes(view, 0, bytes.length)].find(
    ({ type }) => type === "moov",
  );
  const trak = inside(view, moov, "trak")[track];
  const [elst] = inside(view, inside(view, trak, "edts")[0], "elst");
  if (view.getUint8(elst.at + 8) !== 0 || view.getUint32(elst.at + 12) !== 1)
    throw new Error("not one edit of version 0");
  view.setUint32(elst.at + 16, duration);
  view.setInt32(elst.at + 20, mediaTime);
  return bytes;
}
