import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

/**
 * @typedef {{ newest: boolean, npmTag: string }} ReleaseLine
 */

/** @param {string} version */
function numbers(version) {
  const match = version.match(/^(\d+)\.(\d+)\.(\d+)$/);
  return match && match.slice(1).map(Number);
}

/**
 * @param {number[]} a
 * @param {number[]} b
 */
function compare(a, b) {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
}

/**
 * Places `version` among the released `tags` (`v<major>.<minor>.<patch>`; others, pre-releases
 * included, do not count): whether it is the newest release, and the npm dist-tag it gets.
 *
 * @param {string} version
 * @param {string[]} tags
 * @returns {ReleaseLine}
 */
export function releaseLine(version, tags) {
  if (/^\d+\.\d+\.\d+-./.test(version)) {
    return { newest: false, npmTag: "next" };
  }
  const own = numbers(version);
  if (!own) throw new Error(`not a version: ${version}`);
  const newest = tags.every((tag) => {
    const other = tag.startsWith("v") ? numbers(tag.slice(1)) : null;
    return !other || compare(own, other) >= 0;
  });
  return {
    newest,
    npmTag: newest ? "latest" : `line-${own[0]}.${own[1]}`,
  };
}

function remoteTags() {
  const listed = execFileSync(
    "git",
    ["ls-remote", "--tags", "--refs", "origin", "v*"],
    { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
  );
  return Array.from(listed.matchAll(/\trefs\/tags\/(.+)$/gm), ([, tag]) => tag);
}

/** @param {string[]} argv */
function main(argv) {
  if (argv.length !== 1) {
    console.error("usage: release-line.mjs <version>");
    return 2;
  }
  const { newest, npmTag } = releaseLine(argv[0], remoteTags());
  const output = `newest=${newest}\nnpm_tag=${npmTag}\n`;
  process.stdout.write(output);
  if (process.env.GITHUB_OUTPUT) {
    appendFileSync(process.env.GITHUB_OUTPUT, output);
  }
  return 0;
}

if (
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  process.exitCode = main(process.argv.slice(2));
}
