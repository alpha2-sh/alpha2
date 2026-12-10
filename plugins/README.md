# Plugins

Runtime extractor plugins loaded by alpha2 hosts, plus the SDK and packaging tools. This directory is a standalone Cargo workspace with its own lock file; nothing here is published from the main repository or bundled in release archives.

- `sdk`: `alpha2-plugin-sdk`. Implement `Extractor` and invoke `export_extractor!` once to build a core wasm module (`wasm32-unknown-unknown`) or C-ABI `cdylib` on native targets. `include/alpha2_plugin.h` exposes the same ABI for C, C++, Zig, and Go; see [`docs/plugin-abi.md`](../docs/plugin-abi.md).
- `pack`: `alpha2-plugin-pack`, which builds plugin artifacts, validates wasm constraints (SIMD allowed; relaxed SIMD, threads, shared memory, and non-`alpha2` imports refused; `getrandom` uses `unsupported`), and writes an upload-ready directory with `manifest.json`, SHA-256 hashes, and sizes.
- `fixtures/`: test-only plugins (never published) and `photos/` test images:
  - `digest`, `scripted`: `alpha2.test.digest` and `alpha2.test.scripted` for loader, surface, and native worker-fault tests (crash, hang, stdout noise, child process).
  - `supplied`: `alpha2.test.supplied`, with a required file slot and an optional directory slot for resource slot tests.

## First-party plugins

Each crate under `first-party/` is a publishable plugin:

- `beats` (`alpha2.beats`): steady-tempo beats, note onsets (instants with `score`), and an `envelope` of onset strength and loudness normalized to `0..1` from 22050 Hz mono log spectral flux. Tested against synthetic click tracks, notes, and silence.
- `faces` (`alpha2.faces`): face bounding boxes and 5-point landmarks (`faces`), presence/score/roll (`presence`) across 8 tracked slots, and optional 36-point face outlines (`oval0`-`oval7`) using YuNet (640x640) and MediaPipe Face Mesh (192x192) via `tract` (see `first-party/faces/model/README.md`). Tested on public-domain photos in `fixtures/photos/`.
- `scenes` (`alpha2.scenes`): shot cuts and black intervals (with `score`) from 4x4 luma-histogram earth mover's distance. Tested on synthetic cuts, fades, dissolves, flashes, noise, and black frames.
- `silence` (`alpha2.silence`): non-speech intervals (with `score`) from Silero VAD via `tract` (see `first-party/silence/model/README.md`). Tested on a LibriVox recording with inserted silences.
- `track` (`alpha2.track`): tracks a selected box via Lucas-Kanade corners and RANSAC similarity, emitting center, motion, and lost marks. Tested on synthetic textured patches.
- `transcribe` (`alpha2.transcribe`, native only): word-level speech transcription from a user-supplied `whisper.cpp` ggml model in the `model` slot (`ggml-*.bin`).
  - Runs on Metal on `aarch64-apple-darwin` unless `device: "cpu"` is set; runs on CPU elsewhere. Requires SSE4.2, AVX, AVX2, BMI2, FMA, and F16C on x86-64 (missing features fail in `begin`).
  - Model tests run when `ALPHA2_TEST_WHISPER_MODEL` (`ggml-tiny.en.bin`) and `ALPHA2_TEST_WHISPER_MODEL_MULTILINGUAL` (`ggml-tiny.bin`) are set.
  - `cmake/whisper.cmake` (wired via `CMAKE_PROJECT_INCLUDE` in `native-env` and `plugins/.cargo/config.toml`) patches MSVC release flags, DTW median filter assertions in whisper.cpp 1.8.3, and failed-load buffer cleanup.
  - Run `cargo` commands from `plugins/` so Cargo loads `plugins/.cargo/config.toml` (`alpha2-plugin-pack` sets these variables itself from any directory). After changing `whisper.cmake` or environment variables, run `cargo clean -p whisper-rs-sys`.

## Packing

```sh
cargo run --manifest-path plugins/Cargo.toml -p alpha2-plugin-pack -- \
  plugins/fixtures/digest --out out/digest --target x86_64-unknown-linux-gnu
```

- `scripts/pack-plugins.sh <directory>` packs every crate under `first-party/` (add `--fixtures` for `fixtures/`) into `<directory>/<group>/<name>`.
- **Crate layout**: `descriptor.json` at crate root (embedded by `Extractor::DESCRIPTOR`), bundled files under `resources/`, external resources or user-supplied slots in `resources.json`, and optional UI metadata in `about.json`.
- **Targets and wasm-only/native-only builds**: `--target` selects the native target triple (default: host; `--no-native` builds wasm only). Crates that cannot build wasm (such as `transcribe`) set `wasm = false` under `[package.metadata.alpha2-plugin]`, so `--no-native` is refused (`alpha2-plugin-pack builds-wasm <plugin-dir>` reports `true` or `false`, and `scripts/pack-plugins.sh --no-native` skips them).
- **Native build env and path remapping**: `[package.metadata.alpha2-plugin.native-env]` declares per-crate native build env vars (strings or `{ path = "..." }`; for example `GGML_NATIVE=OFF` and `GGML_CCACHE=OFF`). Pack sets `CARGO_ENCODED_RUSTFLAGS` (ignoring external `RUSTFLAGS`) and remaps build-machine paths to `/alpha2`, `/cargo`, `/rustc/<commit>`, and `/target` (plus `-ffile-prefix-map` for GCC/Clang C/C++ builds).
- **Licenses and notices**: Beside `manifest.json`, pack writes `licenses/` (crate `LICENSE*`/`NOTICE*` plus `model/` notices under `licenses/model/`) and `THIRD_PARTY_NOTICES.txt` covering linked crates and C sources. Upload these alongside the plugin (they are not listed in `manifest.json`).

## Merging

`alpha2-plugin-pack merge <pack-dir> <pack-dir>... --out <dir>` combines per-platform packs built from the same commit into one directory: the first pack's manifest, wasm artifact (if any), resources, and licenses, plus all unique native target artifacts from the remaining packs. Every input pack must match on `id`, `version`, `abi`, `kind`, `descriptor`, `resources`, `about`, and license/notice files, with no duplicate targets and all hashes verified.

## Model slots

- Plugins that use user-provided models declare a resource slot instead of pinning a model file, and validate supplied files in `begin` via `Context::supplied` (names, sizes, model inputs/outputs, vocabulary), failing with a clear message on mismatch.
- Native plugins whose runtime opens or memory-maps model files directly must request paths via `Host::resource_path` so provenance records what was read (`Host::resource` copies bytes instead).
- Spread multi-gigabyte reads or hashes across `begin` or streaming steps so no single call exceeds the step timeout.
