import { randomBytes } from "node:crypto";
import {
  accessSync,
  closeSync,
  constants,
  fchmodSync,
  fsyncSync,
  lstatSync,
  openSync,
  readlinkSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
  type BigIntStats,
} from "node:fs";
import { basename, dirname, join, resolve } from "node:path";

export class OutputExistsError extends Error {}

export interface OutputFile {
  readonly path: string;
  readonly mode: number | undefined;
  readonly replaces: boolean;
}

function missing(error: unknown): boolean {
  return (error as NodeJS.ErrnoException).code === "ENOENT";
}

function unlinked(path: string): string {
  try {
    return realpathSync(path);
  } catch (error) {
    if (!missing(error)) throw error;
  }
  const link = lstatSync(path, { throwIfNoEntry: false })?.isSymbolicLink();
  return link ? unlinked(resolve(dirname(path), readlinkSync(path))) : path;
}

function sameFile(a: BigIntStats, b: BigIntStats): boolean {
  return a.dev === b.dev && a.ino === b.ino;
}

export function outputFile(
  output: string,
  input: string,
  overwrite: boolean,
): OutputFile {
  const streamed = { path: output, mode: undefined, replaces: false };
  if (/^\/dev\/(stdout|stderr|fd\/\d+)$/.test(output)) return streamed;
  const path = unlinked(output);
  const found = statSync(path, { bigint: true, throwIfNoEntry: false });
  if (found === undefined) return { path, mode: undefined, replaces: true };
  if (!found.isFile()) return streamed;
  if (!overwrite && !sameFile(found, statSync(input, { bigint: true })))
    throw new OutputExistsError(
      `${output} exists; pass --overwrite to replace it`,
    );
  accessSync(path, constants.W_OK);
  return { path, mode: Number(found.mode) & 0o777, replaces: true };
}

export function writeOutput(file: OutputFile, text: string): void {
  if (!file.replaces) {
    writeFileSync(file.path, text);
    return;
  }
  const temporary = join(
    dirname(file.path),
    `.${basename(file.path)}.${randomBytes(6).toString("hex")}.tmp`,
  );
  const descriptor = openSync(temporary, "wx");
  try {
    try {
      if (file.mode !== undefined) fchmodSync(descriptor, file.mode);
      writeFileSync(descriptor, text);
      fsyncSync(descriptor);
    } finally {
      closeSync(descriptor);
    }
    renameSync(temporary, file.path);
  } catch (error) {
    rmSync(temporary, { force: true });
    throw error;
  }
}
