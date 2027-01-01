# Plugins

Runtime extractor and processor plugins loaded by alpha2 hosts, plus the SDK and packaging tools. This directory is a standalone Cargo workspace with its own lock file; nothing here is published from the main repository or bundled in release archives.

- `sdk`: `alpha2-plugin-sdk`. Implement `Extractor` (`export_extractor!`) or `Processor` (`export_processor!`) once to build a core wasm module (`wasm32-unknown-unknown`), C-ABI `cdylib` on native targets, and `plugin_table()` for iOS staticlib umbrella builds. `include/alpha2_plugin.h` exposes the same ABI for C, C++, Zig, and Go; see [`docs/plugin-abi.md`](../docs/plugin-abi.md).
- `pack`: `alpha2-plugin-pack`, which builds plugin artifacts, validates wasm constraints (the loaders' feature set, SIMD128 included; other features and non-`alpha2` imports refused; `getrandom` uses `unsupported`), applies Android 16 KB ELF page alignment, records optional `--staticlib-entry` metadata, and writes an upload-ready directory with `manifest.json`, SHA-256 hashes, and sizes.
- `fixtures/`: test-only plugins (never published) and `photos/` test images:
  - `audio-gain`: `alpha2.test.audio-gain` processor scaling 48 kHz `f32` audio by `params.gain`.
  - `digest`, `scripted`: `alpha2.test.digest` and `alpha2.test.scripted` extractors for loader, surface, and native worker-fault tests (crash, hang, stdout noise, child process).
  - `lazy-mode`: `alpha2.test.lazy-mode` extractor with `mode_a.bin` and `mode_b.bin` lazy pinned resources gated by `when`.
  - `matte-box`: `alpha2.test.matte-box` processor emitting a deterministic 256x256 full-range `luma8` matte pattern.
  - `supplied`: `alpha2.test.supplied` extractor with a required file slot and an optional directory slot for resource slot tests.

## First-party plugins

Each of the nine crates under `first-party/` is a publishable `alpha2-plugin/1` plugin:

- `beats` (`alpha2.beats` `1.0.2`, `extractor`, `recommended_backend: "cpu"`): steady-tempo beats, note onsets (instants with `score`), and an `envelope` of onset strength and loudness normalized to `0..1` from 22050 Hz mono log spectral flux. Tested against synthetic click tracks, notes, and silence.
- `denoise` (`alpha2.denoise` `1.0.3`, `processor`, `recommended_backend: "cpu"`): 48 kHz audio noise reduction preserving input channel layout and exact sample count, emitting derived `audio` (`f32`) with dry/wet `strength`:
  - `quality: "high"` (default): DeepFilterNet3 ONNX (`enc.onnx`, `erb_dec.onnx`, `df_dec.onnx`, lazy-loaded via `when: { "quality": ["high"] }`) via `tract-onnx` and `rustfft`, with optional `attenuation_limit_db` (6-100 dB).
  - `quality: "fast"`: embedded 48 kHz RNNoise via `nnnoiseless` with zero external model download and optional `vad_grace_ms` (0-500 ms; `0` disables the voice gate, and positive values enable a -20 dB floor voice gate with that hold time).
  - See `first-party/denoise/model/README.md`.
- `faces` (`alpha2.faces` `1.1.1`, `extractor`, `recommended_backend: "gpu"`): face bounding boxes and 5-point landmarks (`faces`), presence/score/roll (`presence`) across up to 8 tracked slots (`max_faces` limits simultaneous emitted tracks after linking, keeping the highest mean-confidence tracks; a face missed for up to about a second keeps its place), and optional 36-point face outlines (`oval0`-`oval7`) using YuNet (640x640) and MediaPipe Face Mesh (192x192, `landmarks.tflite`, lazy-loaded via `when: { "contours": [true] }`) via `tract` with opt-in native GPU (`tract-wgpu`, `params.device`) and CPU fallback (see `first-party/faces/model/README.md`). Tested on public-domain photos in `fixtures/photos/`.
- `matte` (`alpha2.matte` `1.1.2`, `processor`, `recommended_backend: "gpu"`): soft full-range `luma8` foreground matte video (`matte`) at the input frame's size (each side rounded down to even), its grays sRGB-encoded coverage for `luma` mattes, with motion-aware `temporal_smoothing`, `threshold`, `softness`, and opt-in native GPU (`tract-wgpu`, `params.device`) with CPU fallback:
  - Ships `subject: "person"` backed by MediaPipe Selfie Segmenter TFLite via `tract-tflite`, with `quality` (`"auto"`, `"fast"`, `"balanced"`) lazily selecting `person_landscape.tflite` (256x144) and/or `person_square.tflite` (256x256) via `when`; the model sets the matte's detail and speed, not its size.
  - See `first-party/matte/model/README.md`.
- `object` (`alpha2.object` `1.0.3`, `extractor`, `recommended_backend: "gpu"`): unified neural object detector and single-object tracker sharing one `tract-onnx` binary and 8-slot output contract (`objects`, `presence`, `appearances`), with shared `confidence` and `smoothing`:
  - `mode: "detect"` (default): lazy YOLOX-Nano (`detector.onnx`), with `max_objects` (1-8), optional COCO-80 `classes` filter (drops detections whose best class is not listed), and opt-in native GPU (`tract-wgpu`, `params.device`) with CPU fallback.
  - `mode: "track"`: lazy VitTrack (`tracker.onnx`), following a picked `region` box across forward and backward passes in slot `obj0` (CPU-recommended; stays on CPU).
  - See `first-party/object/model/README.md`.
- `scenes` (`alpha2.scenes` `1.0.3`, `extractor`, `recommended_backend: "cpu"`): shot cuts and black intervals (with `score`) from 4x4 luma-histogram earth mover's distance. Tested on synthetic cuts, fades, dissolves, flashes, noise, and black frames.
- `silence` (`alpha2.silence` `1.2.4`, `extractor`, `recommended_backend: "cpu"`): non-speech intervals (with `score`) from Silero VAD via `tract` (see `first-party/silence/model/README.md`); reads forward passes only, and reports nothing before the first delivered audio. Tested on a LibriVox recording with inserted silences.
- `track` (`alpha2.track` `2.0.1`, `extractor`, `recommended_backend: "cpu"`): lightweight planar tracker following a selected box via Lucas-Kanade corners and RANSAC similarity, emitting center, the correction that holds the box, and lost marks. Tested on synthetic textured patches.
- `transcribe` (`alpha2.transcribe` `1.4.1`, `extractor`, native only, `recommended_backend: "gpu"`): word-level speech transcription from a user-supplied `whisper.cpp` ggml model in the `model` slot (`ggml-*.bin`); passes run in any direction, and only delivered audio is transcribed. Text of languages written without spaces comes in timed pieces of about one character.
  - Runs on a GPU unless `device: "cpu"` is set or the host denies GPU access (`--plugin-gpu off`): Metal on `aarch64-apple-darwin`, Vulkan on `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-gnu`. Vulkan is used only in a plugin worker process (`context.isolated`, engine `0.16.0` and later), because a driver error can end the process. It takes a discrete GPU before an integrated one, among those with enough free memory for the model. Without a Vulkan loader or such a GPU, or when loading the model or the first window fails there, the run continues on the CPU; the log says which device runs it. The Vulkan shaders make the artifact large: a download of about 57 MB on Windows and 40 MB on Linux. On its first use the GPU driver may compile them for several seconds and then keeps them. The build downloads the Vulkan headers and a shader compiler, pinned by hash. Requires SSE4.2, AVX, AVX2, BMI2, FMA, and F16C on x86-64 (missing features fail in `begin`).
  - Model tests run when `ALPHA2_TEST_WHISPER_MODEL` (`ggml-tiny.en.bin`) and `ALPHA2_TEST_WHISPER_MODEL_MULTILINGUAL` (`ggml-tiny.bin`) are set; with `ALPHA2_TEST_WHISPER_REQUIRED` set, a missing model variable fails them instead of skipping (CI sets all three on Linux).
  - `cmake/whisper.cmake` (wired via `CMAKE_PROJECT_INCLUDE` in `native-env` and `plugins/.cargo/config.toml`) patches MSVC release flags, DTW median filter assertions in whisper.cpp 1.8.3, and failed-load buffer cleanup. For Vulkan it also turns driver errors and failed allocations into failed calls and leaves the loader unlinked (`src/vulkan_loader.rs` opens it).
  - Run `cargo` commands from `plugins/` so Cargo loads `plugins/.cargo/config.toml` (`alpha2-plugin-pack` sets these variables itself from any directory). After changing `whisper.cmake` or environment variables, run `cargo clean -p whisper-rs-sys`.

## Packing

```sh
cargo run --manifest-path plugins/Cargo.toml -p alpha2-plugin-pack -- \
  plugins/fixtures/digest --out out/digest --target x86_64-unknown-linux-gnu
```

- `scripts/pack-plugins.sh <directory>` packs every crate under `first-party/` (add `--fixtures` for `fixtures/`, `--ios-staticlib` to add iOS `staticlib` manifest entries for the eight pure-Rust first-party plugins) into `<directory>/<group>/<name>`.
- **Crate layout**: `descriptor.json` at crate root (embedded by `Extractor::DESCRIPTOR` or `Processor::DESCRIPTOR`), bundled files directly under `resources/` (a subdirectory or any other non-file fails the pack), external resources, lazy resource metadata (`lazy`/`when` merged into matching `resources/` files), or user-supplied slots in `resources.json`, and optional UI metadata in `about.json`. Processor crates set `kind = "processor"` under `[package.metadata.alpha2-plugin]` in `Cargo.toml`.
- **Targets and mobile builds**: `--target` selects the native target triple (default: host; `--no-native` builds wasm only). Targets containing `android` automatically add `-C link-arg=-Wl,-z,max-page-size=16384` for 16 KB ELF page alignment. `--staticlib-entry <triple>` records `staticlib` manifest metadata for iOS umbrella builds. Targets ending in `-windows-msvc` add `-C target-feature=+crt-static`, which links the Visual C++ runtime statically (Windows does not ship it), and a packed DLL that still imports that runtime is refused: build C and C++ parts with `/MT` when `CARGO_CFG_TARGET_FEATURE` has `crt-static`, as the `cc` crate does. Crates that cannot build wasm (such as `transcribe`) set `wasm = false` under `[package.metadata.alpha2-plugin]`, so `--no-native` is refused (`alpha2-plugin-pack builds-wasm <plugin-dir>` reports `true` or `false`, and `scripts/pack-plugins.sh --no-native` skips them).
- **Native build env and path remapping**: `[package.metadata.alpha2-plugin.native-env]` declares per-crate native build env vars (strings or `{ path = "..." }`; for example `GGML_NATIVE=OFF` and `GGML_CCACHE=OFF`). Pack sets `CARGO_ENCODED_RUSTFLAGS` (ignoring external `RUSTFLAGS`) and remaps build-machine paths to `/alpha2`, `/cargo`, `/rustc/<commit>`, and `/target` (plus `-ffile-prefix-map` for GCC/Clang C/C++ builds).
- **Licenses and notices**: Beside `manifest.json`, pack writes `licenses/` (crate `LICENSE*`/`NOTICE*` plus `model/` notices under `licenses/model/`) and `THIRD_PARTY_NOTICES.txt` covering linked crates and C sources. Upload these alongside the plugin (they are not listed in `manifest.json`).

## Merging

`alpha2-plugin-pack merge <pack-dir> <pack-dir>... --out <dir>` combines per-platform packs built from the same commit into one directory: the first pack's manifest, wasm artifact (if any), resources, and licenses, plus all unique native target artifacts from the remaining packs. Every input pack must match on `id`, `version`, `abi`, `kind`, `descriptor`, `resources`, `about`, and license/notice files, with no duplicate targets and all hashes verified.

## Model slots

- Plugins that use user-provided models declare a resource slot instead of pinning a model file, and validate supplied files in `begin` via `Context::supplied` (names, sizes, model inputs/outputs, vocabulary), failing with a clear message on mismatch.
- Native plugins whose runtime opens or memory-maps model files directly must request paths via `Host::resource_path` so provenance records what was read (`Host::resource` copies bytes instead).
- Spread multi-gigabyte reads or hashes across `begin` or streaming steps so no single call exceeds the step timeout.

## GPU acceleration

Native plugins can opt into GPU execution using the additive `context.gpu` hints delivered to `begin` (see [`docs/plugin-abi.md`](../docs/plugin-abi.md#begin-context) and host `--plugin-gpu` / `--plugin-warm-workers` flags in [`docs/native.md`](../docs/native.md#serve-flags)). Wasm artifacts always run deterministically on CPU (`context.gpu.allowed` is `false`); gate native GPU crates behind `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]` so wasm builds stay free of GPU dependencies.

- **Advisory `recommended_backend`**: set `"recommended_backend": "cpu"` or `"gpu"` in `descriptor.json` so UIs and CLIs can surface a hint. The field is advisory only and never blocks CPU or wasm execution.
- **`params.device` and `DeviceChoice::resolve`**: declare an optional `params.device` enum (`"auto"`, `"cpu"`, `"gpu"`, default `"auto"`) and call `DeviceChoice::resolve(context.device_param()?, context.gpu.as_ref(), workload)` in `begin`.
- **Crossover rules (`GpuWorkload`)**:
  - `GpuWorkload::CpuPreferred`: small, audio, or sequential workloads where CPU beats GPU transfer and dispatch overhead; `"auto"` always picks CPU.
  - `GpuWorkload::CompactVision`: compact vision CNNs (256-640 px); `"auto"` picks GPU on `Discrete` and `AppleUnified` adapters when `allowed` is `true`, and stays on CPU on `Integrated` and `Mobile` adapters where small-model dispatch overhead causes slowdowns.
  - `GpuWorkload::Heavy`: compute-heavy models (HD matting, depth, upscaling, ViT, large speech models); `"auto"` picks GPU on all non-software hardware classes (`Discrete`, `AppleUnified`, `Integrated`, `Mobile`) when `allowed` is `true`.
- **CPU fallback on init and first-inference errors**: under `"auto"`, catch GPU runtime, model preparation, and first-inference errors, emit a warning via `host.log` (`log_level::WARN`), and fall back to CPU execution for the rest of the run (a driver trap ends the run; see [`docs/plugin-abi.md`](../docs/plugin-abi.md#sdk-gpu-device-selection)). Surface an error only when `params.device` is explicitly `"gpu"` and GPU execution is disallowed or fails to initialize.

### First-party backend summary

| Plugin | Mode / Platform | Backend support |
| --- | --- | --- |
| `alpha2.matte` | Native (`tract-wgpu`) | Opt-in GPU (`CompactVision`, `params.device`), CPU fallback; wasm CPU. |
| `alpha2.faces` | Native (`tract-wgpu`) | Opt-in GPU (`CompactVision`, `params.device`), CPU fallback; wasm CPU. |
| `alpha2.object` | `mode: "detect"` (native `tract-wgpu`) | Opt-in GPU (`CompactVision`, `params.device`), CPU fallback; wasm CPU. |
| `alpha2.transcribe` | Native (`whisper.cpp`) | GPU unless `device: "cpu"` or host denies GPU: Metal on Apple silicon, Vulkan on Windows and Linux x86-64 in a worker process with CPU fallback. |
| `alpha2.beats`, `alpha2.scenes`, `alpha2.track`, `alpha2.silence`, `alpha2.denoise`, `alpha2.object` (`mode: "track"`) | All | CPU-recommended (always runs on CPU). |
