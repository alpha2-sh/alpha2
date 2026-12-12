#!/usr/bin/env bash
# usage: android-device-tests.sh <log> <test binary>...
set -uo pipefail

log=$1
shift
dir=/data/local/tmp/alpha2-test
speech=plugins/first-party/silence/tests/fixtures

corpus_sha256() {
  if command -v node > /dev/null 2>&1; then
    node -e '
      const { createHash } = require("node:crypto");
      const { lstatSync, readdirSync, readFileSync } = require("node:fs");
      const { join } = require("node:path");
      const files = [];
      const walk = (p) => {
        const st = lstatSync(p);
        if (st.isDirectory()) {
          for (const entry of readdirSync(p).sort()) walk(join(p, entry));
        } else {
          files.push(p.split("\\").join("/"));
        }
      };
      for (const root of process.argv.slice(1)) walk(root);
      files.sort();
      const hash = createHash("sha256");
      for (const file of files) {
        const data = readFileSync(file);
        hash.update(file);
        hash.update("\0");
        hash.update(String(data.length));
        hash.update("\0");
        hash.update(data);
        hash.update("\0");
      }
      process.stdout.write(hash.digest("hex"));
    ' "$@"
  else
    local hasher
    if command -v sha256sum > /dev/null 2>&1; then
      hasher="sha256sum"
    else
      hasher="shasum -a 256"
    fi
    LC_ALL=C find "$@" -type f | LC_ALL=C sort | while IFS= read -r file; do
      printf '%s\0' "$file"
      $hasher "$file" | awk '{ print $1 }'
    done | $hasher | awk '{ print $1 }'
  fi
}

local_hash=$(corpus_sha256 tests/corpus tests/cases tests/fonts tests/golden "$speech/speech.wav") || exit 1
remote=$(adb shell "cat $dir/.corpus-sha256 2>/dev/null" | tr -d '\r\n')
if [ "${ALPHA2_DEVICE_TEST_FORCE_PUSH:-}" = 1 ] || [ -z "$local_hash" ] || [ "$remote" != "$local_hash" ]; then
  adb shell "rm -rf $dir/.corpus-sha256 $dir/tests $dir/$speech && mkdir -p $dir/tests $dir/$speech" || exit 1
  adb push tests/corpus tests/cases tests/fonts tests/golden "$dir/tests/" > /dev/null || exit 1
  adb push "$speech/speech.wav" "$dir/$speech/" > /dev/null || exit 1
  adb shell "printf '%s\n' '$local_hash' > $dir/.corpus-sha256" || exit 1
fi
status=0
for binary in "$@"; do
  name=$(basename "$binary")
  adb push "$binary" "$dir/" > /dev/null
  echo "     Running $name" | tee -a "$log"
  adb shell "cd $dir && chmod 755 $name && ALPHA2_TESTS_DIR=$dir/tests TMPDIR=$dir ALPHA2_SKIP_LOG=$dir/skip-log.jsonl ${ALPHA2_DEVICE_TEST_ENV:-} ./$name --test-threads 1" 2>&1 |
    tee -a "$log" || status=1
done
adb pull "$dir/skip-log.jsonl" "$ALPHA2_SKIP_LOG" > /dev/null 2>&1 || true
exit "$status"
