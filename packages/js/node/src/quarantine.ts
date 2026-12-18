import { execFile } from "node:child_process";
import { existsSync, lstatSync, readdirSync, statSync } from "node:fs";
import { basename, dirname, join } from "node:path";

/** Quarantine and Gatekeeper queries; `accepted` is `undefined` when Gatekeeper did not answer. */
export interface QuarantineProbe {
  quarantined(path: string): Promise<boolean>;
  accepted(
    path: string,
    kind: "execute" | "library",
  ): Promise<boolean | undefined>;
}

/** Gatekeeper may ask Apple online. */
const ASSESSMENT_TIMEOUT_MS = 10_000;

/** `undefined` when the command did not run or timed out. */
function exitCode(
  command: string,
  args: readonly string[],
  timeout: number,
): Promise<number | undefined> {
  return new Promise((resolve) => {
    execFile(command, args, { timeout }, (error) => {
      if (error === null) resolve(0);
      else if (typeof error.code === "number" && !error.killed)
        resolve(error.code);
      else resolve(undefined);
    });
  });
}

/** `xattr` and `spctl`, as macOS ships them. */
export const DEFAULT_QUARANTINE_PROBE: QuarantineProbe = {
  async quarantined(path) {
    return (
      (await exitCode(
        "/usr/bin/xattr",
        ["-p", "com.apple.quarantine", path],
        ASSESSMENT_TIMEOUT_MS,
      )) === 0
    );
  },
  async accepted(path, kind) {
    const code = await exitCode(
      "/usr/sbin/spctl",
      kind === "execute"
        ? ["--assess", "--type", "execute", path]
        : [
            "--assess",
            "--type",
            "open",
            "--context",
            "context:primary-signature",
            path,
          ],
      ASSESSMENT_TIMEOUT_MS,
    );
    return code === undefined ? undefined : code === 0;
  },
};

/**
 * The executable, the regular `.dylib` files in the sibling `lib/`, and `openh264Library`.
 */
function filesOf(
  binary: string,
  openh264Library: string | null,
): { readonly path: string; readonly kind: "execute" | "library" }[] {
  const files: { path: string; kind: "execute" | "library" }[] = [
    { path: binary, kind: "execute" },
  ];
  const lib = join(dirname(binary), "..", "lib");
  try {
    for (const name of readdirSync(lib).sort())
      if (name.endsWith(".dylib") && lstatSync(join(lib, name)).isFile())
        files.push({ path: join(lib, name), kind: "library" });
  } catch {
    // No lib/ beside it (a host on PATH or built from source).
  }
  if (
    openh264Library &&
    existsSync(openh264Library) &&
    statSync(openh264Library).isFile()
  )
    files.push({ path: openh264Library, kind: "library" });
  return files;
}

/**
 * Why macOS would hold `binary` on an approval prompt: needed files are quarantined and Gatekeeper
 * rejects them. `undefined` otherwise, including when Gatekeeper does not answer, in which case
 * the start timeout reports the hold. `openh264Library` is the OpenH264 library the host will
 * load (`null` for none); it defaults to the one `ALPHA2_OPENH264_LIBRARY` names.
 */
export async function quarantineRefusal(
  binary: string,
  probe: QuarantineProbe = DEFAULT_QUARANTINE_PROBE,
  openh264Library: string | null = process.env.ALPHA2_OPENH264_LIBRARY ?? null,
): Promise<string | undefined> {
  const files = filesOf(binary, openh264Library);
  const quarantined = await Promise.all(
    files.map(async (file) =>
      (await probe.quarantined(file.path)) ? file : undefined,
    ),
  );
  // In parallel, since each may take a round trip to Apple.
  const verdicts = await Promise.all(
    quarantined.map((file) =>
      file === undefined
        ? Promise.resolve(undefined)
        : probe.accepted(file.path, file.kind),
    ),
  );
  const rejected = quarantined.flatMap((file, at) =>
    file !== undefined && verdicts[at] === false ? [file.path] : [],
  );
  if (rejected.length === 0) return undefined;
  const parent = dirname(binary);
  const root = basename(parent) === "bin" ? dirname(parent) : parent;
  const named = rejected.slice(0, 3).join(", ");
  const more = rejected.length > 3 ? ` and ${rejected.length - 3} more` : "";
  return (
    `macOS quarantined ${rejected.length} file(s) alpha2-host needs and Gatekeeper does not ` +
    `accept them, so it would hold alpha2-host on an approval prompt: ${named}${more}. Remove ` +
    `the attribute from the unpacked archive: xattr -dr com.apple.quarantine '${root}' (files ` +
    "downloaded with a browser carry it), or install with `npx @alpha2-sh/node install`, which " +
    "downloads without it."
  );
}

const quarantineChecks = new Map<string, Promise<string | undefined>>();

/**
 * {@link quarantineRefusal}, kept per binary and OpenH264 library once it passes; a refusal is
 * asked again by the next call, so a host released from quarantine starts. `again` asks even after
 * a pass. A probe that throws counts as a pass.
 */
export function quarantineCheck(
  binary: string,
  again = false,
  probe: QuarantineProbe = DEFAULT_QUARANTINE_PROBE,
  openh264Library: string | null = process.env.ALPHA2_OPENH264_LIBRARY ?? null,
): Promise<string | undefined> {
  const key = JSON.stringify([binary, openh264Library]);
  if (again) quarantineChecks.delete(key);
  const kept = quarantineChecks.get(key);
  if (kept !== undefined) return kept;
  const check = quarantineRefusal(binary, probe, openh264Library).catch(
    () => undefined,
  );
  quarantineChecks.set(key, check);
  void check.then((refusal) => {
    if (refusal !== undefined && quarantineChecks.get(key) === check)
      quarantineChecks.delete(key);
  });
  return check;
}
