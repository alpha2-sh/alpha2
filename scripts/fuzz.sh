#!/usr/bin/env bash
# Usage: scripts/fuzz.sh [SECONDS] [TARGET...]
set -euo pipefail
cd "$(dirname "$0")/.."

seconds=${1:-1800}
shift || true
targets=("$@")
mapfile -t known < <(sed -n 's/^name = "\(.*\)"$/\1/p' fuzz/Cargo.toml | grep -vx alpha2-fuzz)
if [ ${#targets[@]} -eq 0 ]; then
  targets=("${known[@]}")
fi
unknown=()
for target in "${targets[@]}"; do
  printf '%s\n' "${known[@]}" | grep -qxF -- "$target" || unknown+=("$target")
done
if [ ${#unknown[@]} -gt 0 ]; then
  echo "not a fuzz target of fuzz/Cargo.toml: ${unknown[*]}" >&2
  exit 2
fi
toolchain=${ALPHA2_FUZZ_TOOLCHAIN:-nightly-2026-11-16}
timeout=${ALPHA2_FUZZ_TIMEOUT:-20}
rss=${ALPHA2_FUZZ_RSS_MB:-2560}

timeout_of() {
  case $1 in
    extension_pdf | extension_svg | text_raster) echo "${ALPHA2_FUZZ_TIMEOUT:-120}" ;;
    *) echo "$timeout" ;;
  esac
}
corpus=tests/corpus/extensions

projects() {
  node --input-type=module -e '
    import fs from "node:fs";
    import { expandRepeats } from "./scripts/lib/validation-corpus.mjs";
    const [dir, compositions] = process.argv.slice(1);
    const write = (name, project) =>
      fs.writeFileSync(`${dir}/${name}.json`, typeof project === "string" ? project : JSON.stringify(project));
    for (const corpus of ["project-validation", "lint", "used-sources", "edit"]) {
      const cases = expandRepeats(JSON.parse(fs.readFileSync(`tests/cases/${corpus}-corpus.json`, "utf8")));
      cases.forEach((test, index) => write(`${corpus}-${index}`, test.project ?? test.json));
    }
    const conformance = JSON.parse(fs.readFileSync("tests/cases/surface-conformance.json", "utf8"));
    for (const [name, project] of Object.entries(conformance.projects)) write(`conformance-${name}`, project);
    for (const file of fs.readdirSync("tests/cases").filter((name) => name.endsWith("-project.json"))) {
      fs.copyFileSync(`tests/cases/${file}`, `${dir}/${file}`);
    }
    if (compositions) {
      const base = JSON.parse(fs.readFileSync("tests/cases/lint-corpus.json", "utf8"))[0].project;
      const issues = JSON.parse(fs.readFileSync("tests/cases/composition-issues-corpus.json", "utf8"));
      issues.cases.forEach((test, index) =>
        write(`composition-issues-${index}`, {
          ...base,
          sources: test.sources,
          compositions: test.compositions,
          timeline: { tracks: [] },
        }));
    }' "$1" "${2:-}"
}

hostile() {
  cargo run --locked --quiet -p alpha2-extensions --example hostile_seeds -- "$1" "$2"
}

seed() {
  local target=$1 dir=fuzz/corpus/$1
  mkdir -p "$dir"
  case $target in
    extension_svg)
      cp "$corpus"/*.svg "$dir"/
      hostile "$target" "$dir"
      ;;
    extension_animated)
      cp "$corpus"/*.gif "$corpus"/*.webp "$corpus"/*.png "$dir"/
      hostile "$target" "$dir"
      ;;
    extension_exr)
      cp "$corpus"/*.exr "$dir"/
      hostile "$target" "$dir"
      ;;
    still_decode) cp tests/corpus/*.jpg tests/corpus/*.png "$corpus"/*.webp "$dir"/ ;;
    container_mp4)
      find tests/corpus -maxdepth 1 \( -name '*.mp4' -o -name '*.mov' -o -name '*.m4a' \) -size -64k \
        -exec cp {} "$dir"/ \;
      cp tests/cases/container-mp4-fragmented.mp4 "$dir"/
      ;;
    container_matroska)
      # Header: the seek target (i64), then the file.
      find tests/corpus tests/cases -maxdepth 1 \( -name '*.mkv' -o -name '*.webm' \) -size -64k \
        -print0 | while IFS= read -r -d '' file; do
        { head -c 8 /dev/zero; cat "$file"; } >"$dir/$(basename "$file")"
      done
      ;;
    container_audio)
      # Header: the prefix selector (0, none) and the seek target (i64), then the file.
      for file in tests/corpus/*.wav tests/corpus/*.mp3 tests/corpus/*.aac tests/corpus/*.flac \
        tests/corpus/*.ogg; do
        { head -c 9 /dev/zero; cat "$file"; } >"$dir/$(basename "$file")"
      done
      ;;
    container_layout)
      printf '\x00\x06\x02\x11\xb0' >"$dir/aac-5.1"
      printf '\x00\x04\x10\x11\x80\x04\xc4\x04\x00\x21\x10\x04\x4c\x61\x76\x63\x56\xe5\x00' >"$dir/aac-pce-quad"
      printf '\x00\x02\x05\x13\x10\x56\xe5\x98' >"$dir/aac-sbr-sync"
      printf '\x04\x06\x00\x0b\x77\x00\x00\x0a\xef\x00\x00' >"$dir/ac3-5.1"
      printf '\x05\x08\x00\x0b\x77\x00\x1f\x3f\xff\x80\x00\x0b\x77\x80\x1f\x2f\x00\x80\x00' >"$dir/eac3-dependent"
      printf '\x06\x06\x00\x7f\xfe\x80\x01\xfc\x3c\xa7\x9e\x8c\xa0\x00\x00\x00\x00\x00\x00' >"$dir/dts-core"
      ;;
    extension_pdf)
      cp "$corpus"/*.pdf "$dir"/
      hostile "$target" "$dir"
      ;;
    extension_latex)
      # A style byte, then the formula.
      index=0
      for formula in 'x^2' '\frac{a}{b}' '\sqrt[3]{x}' '\begin{pmatrix}1&2\\3&4\end{pmatrix}' \
        '\sum_{i=0}^n i' '\widehat{ABC}' '\color{red}x' '\text{if } x'; do
        printf '%s%s' "$index" "$formula" >"$dir/formula-$index"
        index=$((index + 1))
      done
      ;;
    extension_lottie)
      cp "$corpus"/*.lottie "$dir"/
      for file in moving split unsupported; do cp "$corpus/$file.json" "$dir/$file.json"; done
      node -e '
        const [cases, dir] = process.argv.slice(1);
        const fs = require("fs");
        JSON.parse(fs.readFileSync(cases, "utf8")).forEach((test, index) => {
          if (test.animation) fs.writeFileSync(`${dir}/case-${index}.json`, JSON.stringify(test.animation));
        });' "$corpus/normalize-cases.json" "$dir"
      hostile "$target" "$dir"
      ;;
    project_from_json | project_lint | project_data | diagnose_read | diagnose_project) projects "$dir" ;;
    edit_apply)
      node -e '
        const [table, dir] = process.argv.slice(1);
        const fs = require("fs");
        const { projects, edit } = JSON.parse(fs.readFileSync(table, "utf8"));
        for (const test of edit)
          fs.writeFileSync(`${dir}/${test.name}.json`, JSON.stringify({ project: projects[test.project], request: test.request }));
      ' tests/cases/surface-conformance.json "$dir"
      ;;
    plugin_manifest)
      node -e '
        const [cases, dir] = process.argv.slice(1);
        const fs = require("fs");
        JSON.parse(fs.readFileSync(cases, "utf8")).forEach((test) =>
          fs.writeFileSync(`${dir}/${test.name}.json`, JSON.stringify(test.manifest)));
      ' tests/cases/plugin-manifest-corpus.json "$dir"
      ;;
    plugin_records)
      # Records as docs/plugin-abi.md lays them out: a sample, a word, an interval, and all three.
      node -e '
        const dir = process.argv[1];
        const fs = require("fs");
        const record = (tag, output, body) => {
          const head = Buffer.alloc(8);
          head.writeUInt8(tag, 0);
          head.writeUInt16LE(output, 2);
          head.writeUInt32LE(body.length, 4);
          return Buffer.concat([head, body]);
        };
        const i64 = (value) => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(value)); return b; };
        const u32 = (value) => { const b = Buffer.alloc(4); b.writeUInt32LE(value); return b; };
        const f32 = (value) => { const b = Buffer.alloc(4); b.writeFloatLE(value); return b; };
        const sample = record(1, 0, Buffer.concat([i64(4000), u32(2), u32(2), f32(0.5), f32(0)]));
        const word = record(2, 1, Buffer.concat([i64(0), i64(8000), u32(2), u32(1), Buffer.from("hiA")]));
        const interval = record(3, 2, Buffer.concat([i64(0), i64(4000), u32(1), f32(0.5), u32(5), Buffer.from("quiet")]));
        for (const [name, bytes] of Object.entries({ sample, word, interval, all: Buffer.concat([sample, word, interval]) }))
          fs.writeFileSync(`${dir}/${name}`, bytes);
      ' "$dir"
      ;;
    plugin_wire)
      node -e '
        const dir = process.argv[1];
        const fs = require("fs");
        const frame = (tag, payload) => {
          const head = Buffer.alloc(5);
          head.writeUInt32LE(payload.length, 0);
          head.writeUInt8(tag, 4);
          return Buffer.concat([head, payload]);
        };
        const u32 = (value) => { const b = Buffer.alloc(4); b.writeUInt32LE(value); return b; };
        const hello = frame(0x40, Buffer.from(JSON.stringify({ wire: 1, host_core: "0.7.0" })));
        const log = frame(0x41, Buffer.concat([u32(1), Buffer.from("loading")]));
        const returned = frame(0x49, Buffer.concat([u32(1), u32(0)]));
        const start = Buffer.concat([Buffer.from("running 1 test\n"), Buffer.from("A2PLUGW\n"), hello]);
        fs.writeFileSync(`${dir}/start`, start);
        fs.writeFileSync(`${dir}/call`, Buffer.concat([start, log, returned]));
      ' "$dir"
      ;;
    reader_wire)
      node -e '
        const dir = process.argv[1];
        const fs = require("fs");
        const message = (value) => {
          const payload = Buffer.from(JSON.stringify(value));
          const head = Buffer.alloc(5);
          head.writeUInt32LE(payload.length, 0);
          head.writeUInt8(1, 4);
          return Buffer.concat([head, payload]);
        };
        const stream = (name, ...values) =>
          fs.writeFileSync(`${dir}/${name}`, Buffer.concat([
            Buffer.from("running 1 test\nA2READR\n"), ...values.map(message)]));
        const hello = { kind: "hello", wire: 1, version: "0.14.0", memory_limit: 2147483648 };
        const picture = { width: 2, height: 2, format: "rgba8", index: 0, start: 0, end: 4000, diagnostics: [] };
        const report = { format: "lottie", width: 2, height: 2, timing: { kind: "frames", durations: [4000, 4000] },
          loop_count: 0, items: ["a"], item: "a", color: null, diagnostics: [] };
        stream("start", hello);
        stream("open", hello, { kind: "opened", sequence: 1, report, resident: 9 },
          { kind: "opened", sequence: 2, report: { ...report, timing: { kind: "static" } }, resident: 9 });
        stream("draw", hello,
          { kind: "need_fonts", held: null }, { kind: "need", locator: "a.png" }, { kind: "need_region", bytes: 16 },
          { kind: "drawn", sequence: 1, picture, place: { at: "region", offset: 0, length: 16 }, resident: 9 },
          { kind: "drawn", sequence: 2, picture, place: { at: "stream", length: 16 }, resident: 9 },
          { kind: "drawn", sequence: 3, picture, place: { at: "same" }, resident: 9 });
        stream("refusals", hello,
          { kind: "failed", sequence: 1, failure: { kind: "malformed", text: "no" } },
          { kind: "font_read", sequence: 2, refusal: { face: 0, reason: "no" } },
          { kind: "probed", sequence: 3, report: null }, { kind: "closed", sequence: 4, live: 0 });
        stream("asked",
          { kind: "open", sequence: 1, source: { format: "svg" }, bytes: 9, share: 0 },
          { kind: "render", sequence: 2, ticks: 0, fit: [2, 2], share: 0 });
      ' "$dir"
      ;;
    extract_emits)
      node -e '
        const dir = process.argv[1];
        const fs = require("fs");
        fs.writeFileSync(`${dir}/each-kind.json`, JSON.stringify([
          [{ output: "s", time: 0, values: [0.5, 0.25] }, { output: "i", start: 0, end: 4000, label: "a", score: 0.5 }],
          [{ output: "p", time: 4000, values: [0.1, 0.2] }, { output: "w", start: 0, end: 8000, text: "hi", speaker: "A" }],
          [{ output: "m", time: 8000, values: [1, 2, 30, 1] }],
          [{ output: "i", start: 8000, end: 12000 }],
        ]));
        fs.writeFileSync(`${dir}/lost.json`, JSON.stringify([[{ output: "s", time: 0, values: [null, 1] }]]));
        const batches = [[{ output: "i", start: 0, end: 4000 }], [{ output: "s", time: 4000, values: [0, 1] }]];
        fs.writeFileSync(`${dir}/source-video.json`, JSON.stringify({
          input: { from: "source", source_id: "v", range: { start: 0, end: 12000 }, size: 16 }, batches }));
        fs.writeFileSync(`${dir}/range-past-source.json`, JSON.stringify({
          input: { from: "source", source_id: "v", range: { start: 0, end: 12001 }, size: 16 }, batches }));
        fs.writeFileSync(`${dir}/source-audio-backward.json`, JSON.stringify({
          audio: true, batches,
          input: { from: "source", source_id: "v", range: { start: 0, end: 12000 }, sample_rate: 96000,
                   passes: [{ start: 11999, direction: "backward" }] } }));
      ' "$dir"
      ;;
    composition_plan) projects "$dir" compositions ;;
    caption_import)
      for file in tests/corpus/captions/*; do
        case $file in *.srt) format=0 ;; *) format=1 ;; esac
        { printf %s "$format"; cat "$file"; } >"$dir/$(basename "$file")"
        # Git checks the seeds out with LF.
        { printf %s "$format"; sed 's/$/\r/' "$file"; } >"$dir/crlf-$(basename "$file")"
      done
      ;;
    layout_resolve)
      # Header: width and height (u16 LE), time in hundreds of ticks (i16 LE).
      node -e '
        const [golden, dir] = process.argv.slice(1);
        const fs = require("fs");
        for (const test of JSON.parse(fs.readFileSync(golden, "utf8")).cases) {
          const head = Buffer.alloc(6);
          head.writeUInt16LE(test.width, 0);
          head.writeUInt16LE(test.height, 2);
          head.writeInt16LE(Math.trunc(test.time / 100), 4);
          fs.writeFileSync(`${dir}/${test.name}`, Buffer.concat([head, Buffer.from(JSON.stringify(test.generator.root))]));
        }' tests/golden/layout_measure.json "$dir"
      ;;
    layout_values)
      node -e '
        const [golden, dir] = process.argv.slice(1);
        const fs = require("fs");
        const strings = new Set();
        const walk = (value) => {
          if (typeof value === "string") strings.add(value);
          else if (value && typeof value === "object") Object.values(value).forEach(walk);
        };
        JSON.parse(fs.readFileSync(golden, "utf8")).cases.forEach((test) => walk(test.generator));
        [...strings].forEach((text, index) => fs.writeFileSync(`${dir}/value-${index}`, text));
      ' tests/golden/layout_measure.json "$dir"
      ;;
    compose_compile | diagnose_spec)
      # The spec, a NUL, then the facts the golden cases compile with.
      node -e '
        const [golden, dir] = process.argv.slice(1);
        const fs = require("fs");
        const { cases, facts } = JSON.parse(fs.readFileSync(golden, "utf8"));
        cases.forEach((test, index) =>
          fs.writeFileSync(`${dir}/spec-${index}.json`, `${JSON.stringify(test.spec)}\0${JSON.stringify(facts)}`));
      ' crates/compose/tests/old-specs.golden.json "$dir"
      ;;
    compose_template) cp crates/compose/src/templates/*.json "$dir"/ ;;
    effect_validate)
      for file in crates/shaders/shaders/runtime/*/*.wgsl; do
        cp "$file" "$dir/$(basename "$(dirname "$file")")-$(basename "$file")"
      done
      node -e '
        const [dir, ...files] = process.argv.slice(1);
        const fs = require("fs");
        for (const file of files)
          JSON.parse(fs.readFileSync(file, "utf8")).forEach((effect, index) =>
            fs.writeFileSync(`${dir}/${file.split("/").pop()}-${index}.wgsl`, effect.wgslBody));
      ' "$dir" tests/cases/gpu-watchdog/*-effects.json
      ;;
    lut_cube) cp tests/corpus/*.cube "$dir"/ ;;
    text_raster)
      node -e '
        const [golden, dir] = process.argv.slice(1);
        const fs = require("fs");
        const neverInUtf8 = 0xff;
        const request = [6, 0, 40, 64, 64, 0, 0, 1, 128];
        const undistorted = [128, 128, 26, 26, 0, 255, 128, 26, 0, 0, 128, 128];
        const revealed = [0, 255, 0];
        const strokeKept = [0, 255, 0];
        const regularWeight = [1, 0];
        const tail = Buffer.from([neverInUtf8, ...request, ...undistorted, ...revealed, ...strokeKept, ...regularWeight]);
        JSON.parse(fs.readFileSync(golden, "utf8")).cases.forEach((test, index) => {
          const text = test.request.text ?? test.request.runs?.map((run) => run.text ?? "").join("");
          if (text) fs.writeFileSync(`${dir}/text-${index}`, Buffer.concat([Buffer.from(text), tail]));
        });
      ' tests/golden/text_raster.json "$dir"
      ;;
    font_bytes) cp tests/fonts/*.ttf tests/fonts/*.ttc tests/fonts/*.otf "$dir"/ ;;
    host_frames)
      # Frames as docs/host-protocol.md lays them out: one plain, one with an attachment, both.
      node -e '
        const dir = process.argv[1];
        const fs = require("fs");
        const frame = (header, attachments = Buffer.alloc(0)) => {
          const json = Buffer.from(JSON.stringify(header));
          const lengths = Buffer.alloc(8);
          lengths.writeUInt32LE(json.length, 0);
          lengths.writeUInt32LE(attachments.length, 4);
          return Buffer.concat([lengths, json, attachments]);
        };
        const plain = frame({ id: 1, op: "probe" });
        const attached = frame({ id: 2, attachments: [{ type: "image/png", bytes: 3 }] }, Buffer.from("png"));
        for (const [name, bytes] of Object.entries({ plain, attached, both: Buffer.concat([plain, attached]) }))
          fs.writeFileSync(`${dir}/${name}`, bytes);
      ' "$dir"
      ;;
    host_requests)
      node -e '
        const [cases, dir] = process.argv.slice(1);
        const fs = require("fs");
        JSON.parse(fs.readFileSync(cases, "utf8")).forEach((test, index) =>
          fs.writeFileSync(`${dir}/request-${index}.json`, JSON.stringify(test.request)));
      ' tests/cases/host-protocol-corpus.json "$dir"
      ;;
    audio_render)
      start_sample_i64='\0\0\0\0\0\0\0\0' frames_u16='\0\2' paused='\0'
      plain=$(mktemp -d)
      projects "$plain"
      find "$plain" -name '*.json' -size -8k -print0 | while IFS= read -r -d '' file; do
        { printf %b "$start_sample_i64$frames_u16$paused"; cat "$file"; } >"$dir/$(basename "$file")"
      done
      rm -r "$plain"
      ;;
    curve_ops)
      plain=$(mktemp -d)
      projects "$plain"
      node -e '
        const [from, dir] = process.argv.slice(1);
        const fs = require("fs");
        const choices = Buffer.from([0, 1, 2, 3, 4, 5, 6, 7]);
        for (const file of fs.readdirSync(from)) {
          let project;
          try {
            project = JSON.parse(fs.readFileSync(`${from}/${file}`, "utf8"));
          } catch {
            continue;
          }
          let index = 0;
          const walk = (value) => {
            if (!value || typeof value !== "object") return;
            const keys = value.keyframes;
            if (Array.isArray(keys) && keys.length > 0 && keys.every((key) => typeof key?.value === "number"))
              fs.writeFileSync(`${dir}/${file}-${index++}`, Buffer.concat([choices, Buffer.from(JSON.stringify(value))]));
            Object.values(value).forEach(walk);
          };
          walk(project);
        }' "$plain" "$dir"
      rm -r "$plain"
      ;;
    parameter_sets) cp tests/corpus/h264-*.ts "$dir"/ ;;
    *) ;;
  esac
  if [ -d "tests/corpus/hostile/$target" ]; then
    cp "tests/corpus/hostile/$target"/* "$dir"/
  fi
  if [ -n "${ALPHA2_FUZZ_SEEDS:-}" ] && [ -d "$ALPHA2_FUZZ_SEEDS/$target" ]; then
    cp "$ALPHA2_FUZZ_SEEDS/$target"/* "$dir"/
  fi
}

rustup toolchain install "$toolchain" --profile minimal
mkdir -p fuzz/logs
for target in "${targets[@]}"; do seed "$target"; done
for target in "${targets[@]}"; do cargo "+$toolchain" fuzz build -O "$target"; done

pids=()
for target in "${targets[@]}"; do
  mkdir -p "fuzz/artifacts/$target"
  cargo "+$toolchain" fuzz run -O "$target" -- \
    -max_total_time="$seconds" -timeout="$(timeout_of "$target")" -rss_limit_mb="$rss" -malloc_limit_mb="$rss" \
    -max_len=65536 -print_final_stats=1 >"fuzz/logs/$target.log" 2>&1 &
  pids+=($!)
done

status=0
for index in "${!pids[@]}"; do
  target=${targets[$index]}
  if wait "${pids[$index]}"; then
    echo "$target: no finding ($(grep -o 'stat::number_of_executed_units: *[0-9]*' "fuzz/logs/$target.log" | grep -o '[0-9]*$') runs, slowest $(grep -o 'Slowest unit: [0-9]* s' "fuzz/logs/$target.log" | tail -1 | grep -o '[0-9]* s' || echo 'under 10 s'))"
  else
    echo "$target: FINDING, see fuzz/logs/$target.log and fuzz/artifacts/$target/"
    status=1
  fi
done
# libFuzzer keeps inputs slower than 10 s; not findings, but worth running natively.
ls fuzz/artifacts/*/slow-unit-* 2>/dev/null | sed 's/^/slow (not a finding): /' || true
exit $status
