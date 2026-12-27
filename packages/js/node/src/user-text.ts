import { readFileSync } from "node:fs";

/** A file that is not text by {@link decodeUserText}'s rule. */
export class UserTextError extends Error {}

/** The text of the file at `path`, which a message calls `what`. */
export function readUserText(path: string, what: string): string {
  const bytes = readFileSync(path);
  const decoded = decodeUserText(bytes);
  if (typeof decoded === "string") return decoded;
  throw new UserTextError(
    `${what} ${path} is not UTF-8 text (invalid byte at offset ${decoded.badByte}); save it as UTF-8`,
  );
}

const MARKS = [
  { mark: [0xef, 0xbb, 0xbf], encoding: "utf-8" },
  { mark: [0xff, 0xfe], encoding: "utf-16le" },
  { mark: [0xfe, 0xff], encoding: "utf-16be" },
] as const;

/**
 * The text of `bytes` by the rule of `alpha2-host` and `python -m alpha2`: UTF-8 without its mark,
 * or UTF-16 with one, as Windows PowerShell 5.1 writes. Any other file is refused with the offset
 * of its first bad byte.
 */
export function decodeUserText(
  bytes: Uint8Array,
): string | { readonly badByte: number } {
  const found = MARKS.find(({ mark }) =>
    mark.every((byte, index) => bytes[index] === byte),
  );
  const start = found?.mark.length ?? 0;
  const encoding = found?.encoding ?? "utf-8";
  const body = bytes.subarray(start);
  return (
    decoded(body, encoding) ?? { badByte: start + validLength(body, encoding) }
  );
}

function decoded(
  bytes: Uint8Array,
  encoding: string,
  stream = false,
): string | undefined {
  try {
    return new TextDecoder(encoding, { fatal: true, ignoreBOM: true }).decode(
      bytes,
      { stream },
    );
  } catch {
    return undefined;
  }
}

/** The length of the longest start of `bytes` that decodes. */
function validLength(bytes: Uint8Array, encoding: string): number {
  let accepted = 0;
  let refused = bytes.length + 1;
  while (refused - accepted > 1) {
    const middle = Math.floor((accepted + refused) / 2);
    if (decoded(bytes.subarray(0, middle), encoding, true) === undefined)
      refused = middle;
    else accepted = middle;
  }
  while (decoded(bytes.subarray(0, accepted), encoding) === undefined)
    accepted -= 1;
  return accepted;
}
