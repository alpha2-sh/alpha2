#!/usr/bin/env node
import { readFileSync, writeFileSync } from "node:fs";
import { parseArgs } from "node:util";

import type { DiagnoseDocument } from "./index.js";
import {
  Alpha2HostInstallError,
  OPENH264_LICENSE_URL,
  installHost,
  installOpenH264,
} from "./install.js";

const INSTALL_USAGE = `usage: alpha2-node install [--openh264] [--force]

Downloads alpha2-host for this package's version and platform into the cache
(ALPHA2_HOST_CACHE_DIR, else the platform's cache directory), where
@alpha2-sh/node finds it.

  --openh264  download Cisco's OpenH264 library instead, the software H.264
              encoder alpha2-host loads when no hardware encoder is available
  --force     download and unpack again when it is already installed`;

const DIAGNOSE_USAGE = `usage: alpha2-node diagnose FILE [--kind KIND] [--fix] [--output PATH] [--json]

Prints every problem alpha2-host finds in a document, and exits 1 when it has
an error, 0 otherwise.

  --kind    project, spec, template or plugin_manifest; taken from the
            document when absent
  --fix     apply every certain fix and report on the fixed document
  --output  with --fix, write the fixed document to PATH
  --json    print the report as JSON instead of text`;

const USAGE = `${INSTALL_USAGE}\n\n${DIAGNOSE_USAGE}`;

const KINDS: readonly DiagnoseDocument[] = [
  "project",
  "spec",
  "template",
  "plugin_manifest",
];

async function main(): Promise<number> {
  let parsed;
  try {
    parsed = parseArgs({
      allowPositionals: true,
      options: {
        openh264: { type: "boolean" },
        force: { type: "boolean" },
        kind: { type: "string" },
        fix: { type: "boolean" },
        output: { type: "string" },
        json: { type: "boolean" },
        help: { type: "boolean", short: "h" },
      },
    });
  } catch (error) {
    console.error(`${(error as Error).message}\n\n${USAGE}`);
    return 2;
  }
  const { values, positionals } = parsed;
  if (values.help) {
    console.log(
      positionals[0] === "diagnose"
        ? DIAGNOSE_USAGE
        : positionals[0] === "install"
          ? INSTALL_USAGE
          : USAGE,
    );
    return 0;
  }
  if (positionals[0] === "diagnose") {
    if (
      positionals.length !== 2 ||
      values.openh264 !== undefined ||
      values.force !== undefined ||
      (values.output !== undefined && !values.fix)
    ) {
      console.error(DIAGNOSE_USAGE);
      return 2;
    }
    return diagnose(positionals[1], values);
  }
  if (
    positionals.length !== 1 ||
    positionals[0] !== "install" ||
    values.kind !== undefined ||
    values.fix !== undefined ||
    values.output !== undefined ||
    values.json !== undefined
  ) {
    console.error(USAGE);
    return 2;
  }
  return install(values);
}

async function diagnose(
  file: string,
  values: {
    kind?: string | undefined;
    fix?: boolean | undefined;
    output?: string | undefined;
    json?: boolean | undefined;
  },
): Promise<number> {
  if (
    values.kind !== undefined &&
    !KINDS.includes(values.kind as DiagnoseDocument)
  ) {
    console.error(
      `alpha2-node diagnose: --kind must be one of ${KINDS.join(", ")}`,
    );
    return 2;
  }
  let text;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    console.error(`alpha2-node diagnose: ${(error as Error).message}`);
    return 2;
  }
  const document =
    (values.kind as DiagnoseDocument | undefined) ??
    (await import("alpha2/diagnostics")).documentKind(text);
  const { Alpha2HostError, Alpha2NodeClient } = await import("./index.js");
  let client: InstanceType<typeof Alpha2NodeClient> | undefined;
  try {
    client = new Alpha2NodeClient();
    const report = await client.diagnose({
      document,
      text,
      options: { text: !values.json, fix: values.fix === true },
    });
    if (values.output !== undefined && typeof report.fixed === "string")
      writeFileSync(values.output, report.fixed);
    console.log(
      values.json ? JSON.stringify(report, null, 2) : report.text?.trimEnd(),
    );
    return report.valid ? 0 : 1;
  } catch (error) {
    if (!(error instanceof Alpha2HostError)) throw error;
    console.error(`alpha2-node diagnose: ${error.code}: ${error.message}`);
    return 2;
  } finally {
    await client?.close();
  }
}

async function install(values: {
  openh264?: boolean | undefined;
  force?: boolean | undefined;
}): Promise<number> {
  const what = values.openh264 ? "OpenH264" : "alpha2-host";
  let shown = -1;
  const onProgress = ({
    received,
    total,
  }: {
    received: number;
    total: number | undefined;
  }) => {
    if (!process.stderr.isTTY || total === undefined) return;
    const percent = Math.floor((received / total) * 100);
    if (percent === shown) return;
    shown = percent;
    process.stderr.write(`\rdownloading ${what} ${percent}%`);
  };
  try {
    if (values.openh264) {
      const result = await installOpenH264({
        ...(values.force ? { force: true } : {}),
        onProgress,
      });
      if (shown >= 0) process.stderr.write("\n");
      console.log(
        result.downloaded
          ? `installed OpenH264 ${result.version}: ${result.libraryPath}`
          : `already installed: ${result.libraryPath}`,
      );
      // Cisco's licence asks for its notice wherever the user controls the codec.
      console.log(result.notice);
      console.log(
        `It is Cisco's binary, under Cisco's terms: ${OPENH264_LICENSE_URL}`,
      );
      console.log(
        "alpha2-host uses it for H.264 when no hardware encoder is available; " +
          "set ALPHA2_OPENH264=0 to turn it off.",
      );
      return 0;
    }
    const result = await installHost({
      ...(values.force ? { force: true } : {}),
      onProgress,
    });
    if (shown >= 0) process.stderr.write("\n");
    console.log(
      result.downloaded
        ? `installed ${result.hostPath} (checked against ` +
            (result.verifiedBy === "release-pin"
              ? "the SHA-256 this package pins)"
              : "the release's checksums.sha256)")
        : `already installed: ${result.hostPath}`,
    );
    return 0;
  } catch (error) {
    if (shown >= 0) process.stderr.write("\n");
    if (!(error instanceof Alpha2HostInstallError)) throw error;
    console.error(`alpha2-node install: ${error.message}`);
    return 1;
  }
}

process.exitCode = await main();
