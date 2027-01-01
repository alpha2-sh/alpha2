# Plugin ABI

A plugin is a runtime-loadable package consisting of a manifest, one or more code artifacts, and their resources. This document specifies `alpha2-plugin/1`, implemented as either a core wasm module or a C-ABI native library. Rust plugins use `plugins/sdk` (from a checkout of this repository, as a `plugins` workspace member or path dependency; not published to crates.io) to build both from one `Extractor` or `Processor` implementation. C, C++, Zig, or Go plugins implement [`plugins/sdk/include/alpha2_plugin.h`](../plugins/sdk/include/alpha2_plugin.h) directly.

A plugin of kind `extractor` provides one extractor emitting project data sets; a plugin of kind `processor` provides one media processor emitting derived audio or foreground matte video. `alpha2-host` runs extractors via `extract` and processors via `processPlugin` (`plugin` field; see [`host-protocol.md`](host-protocol.md#plugins) and [`host-protocol.md#processplugin`](host-protocol.md#processplugin)), and Rust hosts load them via `alpha2_host_plugins`. Every emitted record is validated by the session so a plugin cannot produce invalid project data or malformed media.

## Manifest

```json
{
  "id": "com.example.silence",
  "version": "1.0.0",
  "abi": "alpha2-plugin/1",
  "kind": "extractor",
  "artifacts": [
    { "target": "wasm32", "type": "wasm", "url": "silence.wasm", "sha256": "...", "bytes": 412000 },
    { "target": "x86_64-unknown-linux-gnu", "type": "cdylib", "url": "libsilence.so", "sha256": "...", "bytes": 980000 }
  ],
  "resources": [
    { "name": "vad.onnx", "url": "https://example.com/vad.onnx", "sha256": "...", "bytes": 1800000 },
    { "name": "model", "supplied": { "shape": "directory", "required": false, "accept": [".onnx"] } }
  ],
  "about": {
    "name": "Silence",
    "summary": "Finds the pauses in speech.",
    "author": "Example Inc.",
    "homepage": "https://example.com/silence",
    "license": "MIT"
  },
  "descriptor": {
    "id": "com.example.silence",
    "version": 1,
    "input": { "media": "audio", "from": ["source"], "format": "f32", "sample_rate": 16000, "channels": "mono", "block_frames": 512 },
    "params_schema": {
      "type": "object",
      "properties": {
        "threshold": {
          "type": "number", "minimum": 0.05, "maximum": 0.95,
          "title": "Speech threshold", "default": 0.5, "x-alpha2-display": "percent", "x-alpha2-step": 0.05
        }
      }
    },
    "outputs": [
      { "name": "silence", "kind": "intervals", "suggest": "remove_ranges", "label": "Silences", "description": "Stretches without speech." }
    ]
  }
}
```

JSON Schema: [`schema/plugin-manifest.v1.json`](../schema/plugin-manifest.v1.json).

- **`id`, `version`, and `kind`**: `id` names the plugin and must equal `descriptor.id` (`alpha2.` prefix is reserved for first-party plugins). `version` is the package semver; `descriptor.version` versions the output contract. `kind` is `"extractor"` (project data outputs: `points`, `scalars`, `similarity`, `words`, `intervals`) or `"processor"` (derived media outputs: `audio`, `video_matte`).
- **`artifacts`**: one entry per build (`target`: `wasm32` with `type: "wasm"`, or a Rust target triple with `type: "cdylib"` or `staticlib`). Loaders pick the host's native artifact when native code is allowed (`--plugins native` plus request `allow_native` in `alpha2-host`), else `wasm32`, else `PLUGIN_NO_ARTIFACT`.
- **`url`, `sha256`, `bytes`**: `url` is a `/`-separated relative path that stays under the manifest directory (a `..` may not climb above it; no backslash, `?` or `#`, and no `.` or `..` written with `%2e`) or an absolute `https://` URL; neither holds a control character or a space at either end. Anything else fails with `PLUGIN_LOAD_FAILED`, before any file is fetched. Every artifact and pinned resource is pinned by 64-hex lowercase `sha256` and exact `bytes`.
- **`resources`**: either pinned (`url`, `sha256`, `bytes`, with optional `lazy` and `when`) or a caller-filled slot (`supplied`):
  - **Lazy pinned resources**: setting `"lazy": true` (default `false`) defers fetching until a run starts. An optional `"when"` object (allowed only when `lazy` is `true`; at most 16 keys) maps top-level parameter names declared in `descriptor.params_schema.properties` to non-empty arrays of 1-16 JSON scalars (`string`, finite `number`, or `boolean`). Before `begin`, the host merges request `params` with `descriptor.params_schema.properties[*].default`, selects every `lazy: true` resource where `when` is omitted or every `(key, allowed)` pair matches the effective parameter value, fetches and SHA-256-verifies only those resources (from cache when present), and exposes them to `resource`. Unmatched lazy resources are never fetched and read as absent (`null` / `-1`).
  - **Supplied slots**: `shape` (`file` or `directory`), `required` (default `true`; empty optional slots read as undeclared), `max_bytes` (largest single file, checked at load for `file` and on first read for `directory`), and UI-only `accept` (file suffix list such as `.onnx`, `.gguf`). Slot names are 1-64 characters of `A-Z a-z 0-9 . _ -`, not starting with `.`.
  - **Limits**: at most 16 slots within 64 total resources; the 4 GiB total covers pinned resources only; no pinned name may sit under a directory slot (`<slot>/...`).
- **`about`** (optional, UI-only, covered by manifest SHA-256): `name` (1-80 code points), `summary` (<= 400), `author` (<= 80), `homepage` (printable ASCII `https:` URL <= 2048), `license` (SPDX expression <= 256, e.g. `MIT OR Apache-2.0`). Plain text only; Unicode `Cc` control characters (including line breaks) fail with `PLUGIN_LOAD_FAILED`.
- **`descriptor`**: must match what the artifact's `describe` returns exactly. An optional additive `"recommended_backend"` field (`"cpu"` or `"gpu"`) advises UIs and CLIs on preferred compute hardware; omitting it means unspecified (`"cpu"`). It is advisory only and never causes a host to refuse execution when no GPU is present. Outputs may include plain-text UI `label` (1-80) and `description` (<= 400) under the same control-character rule. Processor outputs are allowed only when `kind` is `"processor"`:
  - `audio`: `{ "name", "kind": "audio", "format": "f32", "sample_rate"?: <integer>, "channels": "source" | "mono", "label"?, "description"? }` (emits 32-bit float planar audio blocks written to a derived 32-bit IEEE float WAV file).
  - `video_matte`: `{ "name", "kind": "video_matte", "format": "luma8", "max_size"?: <integer>, "label"?, "description"? }` (emits full-range `0..=255` grayscale matte frames written to a derived full-range BT.709 MP4 video file).

## Interface annotations

Properties in `params_schema` may carry UI annotations. The engine and validators ignore them (along with `suggest` and slot `accept`), so they never affect parameter validation.

| Keyword | Value | Meaning |
| --- | --- | --- |
| `title` | string | Field label. |
| `description` | string | Help text. |
| `default` | schema-valid value | Initial form value; must match the plugin's default when omitted. |
| `x-alpha2-unit` | string (`ms`, `s`, `%`, `dB`, `px`, ...) | Unit shown beside the value. |
| `x-alpha2-step` | number | Scrub or arrow-key step in the parameter's unit. |
| `x-alpha2-display` | `percent`, `seconds`, `db`, `box`, or `point` | Presentation/picker mode: `percent` (0-1 as 0%-100%), `seconds` (from `x-alpha2-unit: "ms"` or ticks), `db` (linear amplitude in dB), `box` (object `{x, y, width, height}` as frame fractions from top-left), `point` (object `{x, y}` as frame fractions from top-left; `description` identifies which frame). |
| `x-alpha2-order` | number | Form ordering (lowest first; unannotated fields follow in `properties` order). |
| `x-alpha2-group` | string | Group heading title. |
| `x-alpha2-advanced` | boolean | Place under a collapsed "advanced" section. |

Interfaces ignore unknown keywords, including future `x-alpha2-` additions. Changing annotations alters the manifest SHA-256 but does not require bumping `descriptor.version`.

## Trust

- **wasm artifacts**: sandboxed with no filesystem, network, or clock access, one 32-bit memory capped by the host (<= 2 GiB), and <= 1,048,576 table elements across all tables. Plugins must not depend on NaN bit patterns (emits reject NaN).
- **wasm features**: native and browser loaders run one check and accept the same set: WebAssembly 2.0 (SIMD128, bulk memory, `funcref` reference types, multi-value, sign extension, saturating float-to-int), tail calls, and extended constant expressions. Everything else is rejected with `PLUGIN_UNSUPPORTED_FEATURE`, including relaxed SIMD, threads and shared memory, multi-memory, 64-bit memory, exceptions, typed function references, GC, and `externref`. Browsers write the memory cap and the table bound into the module's limits before compiling it, so growth past either fails inside the call as it does natively, and a trap after such a refusal ends with `PLUGIN_LIMIT` on every host. The exported name `alpha2_growth_refused` is taken by the browser loader; a module that exports it is refused.
- **Native artifacts**: run with full user rights and require explicit opt-in (`--plugins native` plus `allow_native` in `alpha2-host`). They must not ship libraries colliding with host FFmpeg symbol names, and floating-point results may vary across targets.
- **Host isolation and policy**: `alpha2-host` runs native plugins in a dedicated `alpha2-host plugin-worker` process per run by default (`--plugin-isolation process`), enforces fail-closed origin/root policies, and confines supplied slot files to `--plugin-resource-root`. Rust hosts can use `alpha2_host_plugins::Isolation::Child` with a subcommand calling `alpha2_host_plugins::worker::main()`. See [Security: Plugin isolation](security.md#plugin-isolation) and [Network and plugin policy flags](security.md#network-and-plugin-policy-flags).
- **Supplied slot provenance**: loaders record accessed slot files by name, SHA-256, and byte length in `made_by.plugin.supplied` (and manifest digest in `made_by.plugin.manifest_sha256`), but cannot track files a native runtime opens directly or detect post-hash modifications to native paths.

## Browsers

`loadPlugin` in `alpha2/plugins` runs only the wasm artifact, supporting both extractors and processors. `runExtractor` and `runProcessor` take the loaded plugin itself, or `plugin.extractor(params?)` and `plugin.processor(params?)`. The plugin always gets the params of the run's request; a run whose request has other params than a given `params` rejects with `INVALID_INPUT`.

- `loadPlugin` skips `lazy: true` pinned resources at load time. Before invoking synchronous `alpha2_begin`, the runner's `async begin(context)` evaluates `when` against effective `params`, fetches and SHA-256-verifies any uncached matching resources (reporting `onProgress`), and caches them on the loaded plugin. Call `await plugin.prefetch(params, options)` ahead of time to pre-populate lazy resources before handing a plugin to a worker via `transferablePlugin`.
- `supplied` accepts a `File` for `file` slots, and a `FileSystemDirectoryHandle` or `<input webkitdirectory>` `File` list (keyed by `webkitRelativePath`) for `directory` slots.
- Slots are validated before fetching artifacts with the same `details.reason` codes as native hosts.
- Source audio is decoded in windows at fixed places of the source, so a sample of a lossy stream does not depend on the run's range, block size or direction.
- In a worker, supplied files are read and hashed lazily (`FileReaderSync`); on the main thread, filled slot files are read into memory at run start and hashed on first plugin access, except a file past its slot's `max_bytes` or 2 GiB, which is not read and fails the call that asks for it. Accessed files are recorded in `made_by.plugin.supplied`.

## Mobile apps

Because App Store and Google Play policies prohibit downloading executable code, mobile apps bundle the manifest, artifacts, and resources at their manifest-relative paths (as produced by `pack`).

- In builds with the `plugins` feature (`--plugins` on `scripts/build-android.sh` and `scripts/build-ios.sh`), `Plugin.load(manifestPath, sha256, supplied)` runs wasm-only plugins, while `Plugin.loadBundled(manifestPath, sha256, nativeDir, supplied)` enables bundled native execution with wasm fallback. Both expose `id()`, `kind()`, `selectedArtifact()` (`target` and `kind`: `"wasm"`, `"cdylib"`, or `"staticlib"`), `descriptorJson()`, and `aboutJson()`. `Alpha2.extractPlugin(request, plugin)` runs extractors and `Alpha2.processPlugin(request, plugin, progress)` runs processors in the app process (`progress` is nullable); see [`mobile.md#derived-media-and-bundled-plugins`](mobile.md#derived-media-and-bundled-plugins) for the full mobile API.
- **Android**: `Plugin.loadBundled` resolves a bundled `cdylib` (`aarch64-linux-android` or `x86_64-linux-android`) under `nativeDir` (the app's `applicationInfo.nativeLibraryDir`, built with 16 KB ELF page alignment via `-Wl,-z,max-page-size=16384`), verifies its SHA-256 against the manifest, and loads it in-process. Package plugin `.so` files as `lib*.so` under `jniLibs/<abi>/` with native library extraction enabled (`useLegacyPackaging = true` in Gradle or `android:extractNativeLibs="true"` in `AndroidManifest.xml`) so files exist on disk under `nativeLibraryDir`.
- **iOS**: the `--plugins` XCFramework (`plugins/mobile-bundle`) statically links the eight pure-Rust first-party plugins (`alpha2.beats`, `alpha2.scenes`, `alpha2.silence`, `alpha2.track`, `alpha2.denoise`, `alpha2.object`, `alpha2.matte`, `alpha2.faces`) into one unified static library and registers their tables in `StaticPluginRegistry` automatically on first use. Linked plugins run on the CPU in this release (without `tract-wgpu`), and `alpha2.transcribe` is not bundled on iOS. `Plugin.loadBundled` matches `staticlib` manifest entries (emitted with `--staticlib-entry aarch64-apple-ios --staticlib-entry aarch64-apple-ios-sim` or `scripts/pack-plugins.sh --ios-staticlib`) against the registry while verifying manifest `descriptor` and bundled resource hashes.
- When no native artifact is bundled for the target, `Plugin.loadBundled` falls back to `wasm32` (compiled by wasmtime on Android; interpreted on iOS). `Plugin.load` refuses plugins without a `wasm32` artifact (`PLUGIN_NATIVE_REFUSED`), and `https:` URLs in bundled manifests always fail with `PLUGIN_FETCH_FAILED`.
- `supplied` takes absolute paths inside the app sandbox (relative paths fail with `INVALID_REQUEST`). On iOS, wrap security-scoped URLs with `startAccessingSecurityScopedResource()` / `stopAccessingSecurityScopedResource()`; on Android, copy `content:` documents into app storage first.

## Calls

Every call except `describe` returns a status: `0` (ok), `1` (failed after calling `fail`), or `2` (panic caught at boundary). All numbers are little-endian; times are signed 64-bit ticks (`1/120000` s) on the input clock.

| Call | Arguments | Purpose |
| --- | --- | --- |
| `describe` | none | Returns descriptor JSON (UTF-8), matching the manifest. |
| `begin` | `context` (UTF-8 JSON) | Called once first. Load models and validate resources/params here. |
| `pass` | `pass`, `direction` (`0` forward, `1` backward) | Called at the start of each pass. |
| `video` | `time`, `width`, `height`, `format` (`0` `rgba8`, `1` `luma8`), `pixels` | Tightly packed top-first frame: `rgba8` is straight-alpha sRGB; `luma8` is BT.709 luma. A source's frames are read with its declared `color_metadata`, as renders are. |
| `audio` | `start`, `start_sample`, `frames`, `rate`, `channels`, `samples` | `frames` x `channels` planar `f32` samples. `start` is the tick at or before the first sample; `start_sample` is its index from clock zero at `rate`. |
| `end` | none | Called once last. Emit whole-range results here. |

### `begin` context

```json
{
  "range": { "start": 0, "end": 480000 },
  "passes": [{ "start": 0, "direction": "forward" }],
  "from": "source",
  "video": { "size": 640, "format": "luma8" },
  "audio": null,
  "frame_rate": null,
  "params": { "threshold": 0.5 },
  "supplied": {
    "model": {
      "shape": "directory",
      "files": [
        { "name": "model/encoder_model.onnx", "bytes": 33000000 },
        { "name": "model/tokenizer.json", "bytes": 2400000 }
      ]
    }
  },
  "gpu": {
    "allowed": true,
    "preference": "auto",
    "adapter_class": "discrete",
    "backend": "vulkan"
  },
  "isolated": true
}
```

- `video`: `{ "size", "format" }` (longer delivered edge and pixel format) for video plugins; `null` otherwise.
- `audio`: `{ "rate", "channels", "block_frames" }` (`channels`: `mono` or `source`) for audio plugins; `null` otherwise.
- `frame_rate`: `{ "num", "den" }` for timeline video and gridded source video; `null` otherwise.
- `params`: request parameters. Every host checks them against the descriptor's `params_schema` before it fetches the artifact or a resource and refuses a run that breaks it with `INVALID_INPUT`; a plugin still checks what the schema cannot say.
- `supplied`: sorted map of filled slots (`{}` if none). A `file` slot exposes `<slot>`; a `directory` slot exposes each regular file as `<slot>/<relative path>` (with `/` separators, following symlinks such as Hugging Face `blobs/`, skipping `.`-prefixed names). Plugins should verify expected files/schemas in `begin` and fail with a clear message on mismatch.
- `gpu` (optional additive object): host GPU policy and probed adapter hints. Missing or `null` (including on older hosts and in wasm) means `{ "allowed": false, "preference": "cpu", "adapter_class": "none", "backend": "none" }`.
- `isolated` (optional additive boolean): `true` when a native plugin runs in a worker process, where a crash fails only the run; `false` in the host's own process and in wasm. Missing (older hosts, and browsers, which run plugins as wasm) means `false`. A native plugin whose GPU runtime can end the process should use it only when this is `true`.

| `gpu` field | Type / Values | Meaning |
| --- | --- | --- |
| `allowed` | `boolean` | `false` when `--plugin-gpu off`, when only a software adapter is available, or in wasm. |
| `preference` | `"auto"`, `"gpu"`, `"cpu"` | Host-level preference derived from `--plugin-gpu` (`off` -> `"cpu"`, `auto` -> `"auto"`, `force` -> `"gpu"` when `allowed` is `true`, else `"cpu"`). |
| `adapter_class` | `"discrete"`, `"apple_unified"`, `"integrated"`, `"mobile"`, `"none"` | Hardware class of the detected host GPU adapter (`"none"` when no hardware adapter is available). |
| `backend` | `"vulkan"`, `"metal"`, `"dx12"`, `"none"` | Primary hardware graphics API detected on the host (`"none"` when unavailable). |

#### SDK GPU device selection

In `alpha2-plugin-sdk`, native plugins combine optional `params.device` (`"auto"`, `"cpu"`, or `"gpu"`), `context.gpu`, and a `GpuWorkload` tier via `DeviceChoice::resolve(param_device, context.gpu.as_ref(), workload)`:

| `GpuWorkload` | `"auto"` GPU selection (when `allowed` is `true`) |
| --- | --- |
| `CpuPreferred` | Always selects `DeviceChoice::Cpu` (unless `params.device` is `"gpu"`). |
| `CompactVision` | Selects `DeviceChoice::Gpu` when `preference` is `"gpu"`, or under `preference: "auto"` when `adapter_class` is `Discrete` or `AppleUnified`; selects `DeviceChoice::Cpu` on `Integrated`, `Mobile`, or `None`. |
| `Heavy` | Selects `DeviceChoice::Gpu` on all non-software hardware classes (`Discrete`, `AppleUnified`, `Integrated`, `Mobile`). |

- `params.device == "cpu"` always resolves to `DeviceChoice::Cpu`.
- `params.device == "gpu"` resolves to `DeviceChoice::Gpu` on native targets when `allowed` is `true`, and returns an error on wasm or when `allowed` is `false`.
- `None` or `"auto"` always resolves to `DeviceChoice::Cpu` on wasm, when `allowed` is `false`, or when `preference` is `"cpu"`.
- **CPU fallback requirement**: when `DeviceChoice::Gpu` is chosen under `"auto"` (`params.device` omitted or `"auto"`), plugins must catch GPU runtime, model preparation, and first-inference errors, emit a warning via `host.log` (`log_level::WARN`), and fall back cleanly to CPU execution for the rest of the run. After one inference succeeds on GPU, later inference errors fail the run. A driver trap or panic is not recoverable and ends the run (`PLUGIN_TRAPPED`).

### Host functions

| Function | Arguments | Behavior |
| --- | --- | --- |
| `emit` | `records` | Submits a batch of [emit records](#emit-records). Returns `0`, or `1` if refused (plugin should then return `1`). |
| `resource` | `name` | Returns bytes of a declared pinned or supplied resource. Supplied files are read and hashed on first access. |
| `resource_path` | `name` | Native only: returns absolute UTF-8 path of a supplied file, filled directory slot, or subdirectory (see [Native artifacts](#native-artifacts)). |
| `fail` | `message` | Records UTF-8 error message before returning `1` (first 4,096 bytes kept). |
| `log` | `level` (`0` debug, `1` info, `2` warn), `message` | Emits UTF-8 diagnostic (2,048 bytes/line, 64 KiB/run, then one truncation notice). |

- Resource read failures (post-load pinned hash change -> `PLUGIN_HASH_MISMATCH`, mid-run supplied file change -> `PLUGIN_FETCH_FAILED`, directory file > `max_bytes` -> `PLUGIN_RESOURCE_INVALID`, timeout/cancel) return nothing and fail the call regardless of plugin return code. Reading and hashing count against the call deadline.
- Emit a frame's result at that frame's `time`. The session stores a sample of a `hold` output emitted at a frame's `time` from the first tick at which a player shows that frame, which lies before it by up to half the time unit of the file plus a tick; samples of `linear` outputs keep the frame's `time`. Do not subtract a tolerance in the plugin.
- In-pass emits may not exceed the pass's delivered timestamp (or delivered sample end for `audio_block`); `end` may emit anywhere in the range. All standard extraction validation rules apply. Every requested processor output must receive at least one frame or non-empty audio block, or the run fails with `EXTRACTOR_FAILED`.

## Native artifacts

A dynamic native artifact (`cdylib`) exports one symbol, `alpha2_plugin_v1()`, returning a pointer to a static `Alpha2PluginV1` table (exact types in `alpha2_plugin.h`). Statically linked Rust plugins (`staticlib` umbrella builds, such as iOS) expose `pub fn plugin_table() -> &'static PluginV1` instead and register into `StaticPluginRegistry`. Both `Alpha2PluginV1` and `Alpha2HostV1` begin with `abi` and `size`. Hosts reject tables shorter than expected or containing null pointers with `PLUGIN_LOAD_FAILED`.

- **Lifecycle**: loaders load from their own verified copy. In worker processes with warm pooling enabled (`--plugin-warm-workers on`, default in `alpha2-host`), a library may serve multiple sequential runs with a fresh `create`/`destroy` instance per run ([Security: Plugin isolation](security.md#plugin-isolation)); in-process, libraries load once and are never unloaded. `destroy` ends one instance, not the library, so avoid per-run statics and lingering threads.
- **Threading and borrowing**: `create(host)` returns an instance or null; `Alpha2HostV1` stays valid until `destroy` and every host function takes `context` first. One instance serves one run on one thread at a time; host functions may only be called during a host callback on that thread. Pixels, samples, context, strings, and `emit` records are borrowed read-only for the call (worker video frames are mapped read-only in shared memory, so writing triggers `PLUGIN_TRAPPED`; pipe fallback buffers cannot trap writes).
- **`resource(context, name, name_len, &len)`**: returns bytes valid until `destroy`, or null for undeclared names, empty optional slots, or failed reads.
- **`resource_path(context, name, name_len, &len)`** (appended to `Alpha2HostV1` within `/1`, for runtimes like onnxruntime, whisper.cpp, or llama.cpp):
  - Returns the absolute UTF-8 path of a supplied file, filled directory slot, or subdirectory (valid until `destroy`): canonical slot path plus enumerated relative path without resolving symlinks below the slot, preserving sibling lookups (external tensor data, split models). Strips Windows `\\?\` prefix when a plain path exists.
  - Returns null for pinned resources (preserving pin guarantees), empty optional slots, undeclared names, or non-UTF-8 paths.
  - Hashes the file (or all enumerated files under a directory) on first call; later disk changes are not observed, and `.`-prefixed entries are not offered or recorded. Request every file or enclosing directory a runtime opens so it is recorded.
  - On Windows, convert UTF-8 paths to UTF-16 when calling narrow C APIs that expect the ANSI code page.
  - Guard calls with `ALPHA2_HOST_HAS(host, resource_path)` (`Host::resource_path` in the Rust SDK returns `None` on older hosts and wasm).
- **Panics and future ABIs**: catch all panics at the C boundary and return `2` (handled automatically by the SDK). Future breaking ABIs add new symbols (`alpha2_plugin_v2`) so one library can export multiple versions.

## wasm artifacts

A wasm artifact is a core module (not a component) exporting `memory` and the functions below (`i32` byte offsets/lengths). A module without one of them, or with another type of an export or a host import, is refused when it is loaded (`PLUGIN_LOAD_FAILED`):

| Export | Signature | Notes |
| --- | --- | --- |
| `alpha2_abi` | `() -> i32` | Returns `1`. |
| `alpha2_alloc` | `(size: i32, align: i32) -> i32` | Allocates memory for host-written call inputs. |
| `alpha2_free` | `(ptr: i32, size: i32, align: i32)` | Frees memory returned by `alpha2_alloc`. |
| `alpha2_describe` | `() -> i64` | Descriptor JSON: offset in low 32 bits, length in high 32 bits. |
| `alpha2_begin` | `(ptr: i32, len: i32) -> i32` | |
| `alpha2_pass` | `(pass: i32, direction: i32) -> i32` | |
| `alpha2_video` | `(time: i64, width: i32, height: i32, format: i32, ptr: i32, len: i32) -> i32` | |
| `alpha2_audio` | `(start: i64, start_sample: i64, frames: i32, rate: i32, channels: i32, ptr: i32, count: i32) -> i32` | `count` 4-byte aligned `f32` samples. |
| `alpha2_end` | `() -> i32` | |

The host allocates input buffers with `alpha2_alloc`, invokes the call, and frees them afterward (plugins must not retain pointers). One module instance serves one run.

Host imports from module `alpha2`:

| Import | Signature | Notes |
| --- | --- | --- |
| `emit` | `(ptr: i32, len: i32) -> i32` | |
| `resource_size` | `(name: i32, name_len: i32) -> i64` | Byte length, or `-1` if undeclared or an empty optional slot. A supplied file past its slot's `max_bytes` or 2 GiB answers `-1` and fails the call with `PLUGIN_RESOURCE_INVALID` (`too_large`). |
| `resource_read` | `(name: i32, name_len: i32, dst: i32, dst_len: i32) -> i32` | Streams and verifies resource into `dst`; returns `0` on full copy. |
| `fail` | `(ptr: i32, len: i32)` | |
| `log` | `(level: i32, ptr: i32, len: i32)` | |

Traps fail with `PLUGIN_TRAPPED`; exceeding memory, table, or time bounds fails with `PLUGIN_LIMIT`.

## Emit records

`emit` receives tightly packed records (no padding or alignment), each with an 8-byte header followed by its body:

| Header field | Meaning |
| --- | --- |
| `u8` | Tag: `1` sample, `2` word, `3` interval, `4` audio_block, `5` mask_frame |
| `u8` | Reserved (`0`) |
| `u16` | Output index in `descriptor.outputs` |
| `u32` | Body length in bytes |

| Kind | Body layout |
| --- | --- |
| `sample` | `i64` time, `u32` count, `ceil(count / 32)` `u32` lost masks, `count` `f32` values |
| `word` | `i64` start, `i64` end, `u32` text length, `u32` speaker length, `text`, `speaker` |
| `interval` | `i64` start, `i64` end, `u32` flags, `f32` score, `u32` label length, `label` |
| `audio_block` | `i64` start_sample, `u32` frames, `u32` rate, `u32` channels, `frames * channels` planar `f32` samples (channel 0, then channel 1, ...) |
| `mask_frame` | `i64` time, `u32` width, `u32` height, `u32` format (`0` = `luma8`, full range `0..=255`), `width * height` tightly packed bytes top row first |

- Sample component counts match output kind (`2` per channel for `points`, `1` for `scalars`, `4` for `similarity`). Bit `i % 32` of mask `i / 32` marks value `i` lost (float ignored); padding bits past `count` must be `0`.
- Texts are UTF-8. Speaker or label length `0xFFFFFFFF` denotes absence (word `text` is required); a present word speaker is 1 to 64 bytes, as a caption cue's speaker. Interval `flags` bit 0 indicates `score` is present; other bits must be `0`.
- Tags `1`-`3` are valid only for `extractor` outputs; tags `4` (`audio_block`) and `5` (`mask_frame`) are valid only for `processor` outputs matching `audio` or `video_matte`. `audio_block` is bounded to `<= 65,536` frames and `<= 24` channels per record, requires finite samples, constant `rate` and `channels`, monotonic `start_sample`, and samples inside the request range (in a pass, not past the delivered end). Derived WAV outputs begin at the request range start in samples, padding any leading gap with silence. An output with `"channels": "source"` names the speakers of its input: the default layout of its channel count in a plain header, any other in a `WAVE_FORMAT_EXTENSIBLE` channel mask, and speakers a mask cannot name with mask 0 (the file claims no positions). A WAV file holds less than 4 GiB: at 48 kHz about 6 hours 12 minutes of mono, 3 hours 6 minutes of stereo and 62 minutes of 5.1. A run whose range is longer than its `audio` output can hold is refused with `RESOURCE_LIMIT` at its first audio block, before the plugin works, even if the plugin would emit less. `mask_frame` requires `format == 0` (`luma8`, `0` background to `255` foreground), even non-zero `width` and `height`, constant dimensions across the output, and `<= 2048 * 2048` (`4,194,304`) pixels per frame. A derived matte file holds each mask at its emitted time in ticks, relative to the request range start, whatever the project's frame rate; a mask whose frame begins before the range is at zero.
- Unknown tags, nonzero reserved bytes, length mismatches, non-UTF-8 text, > 256 values/sample, > 256-byte text, a record tag that does not match the output kind, exceeding dataset/media caps (`MAX_DATA_VALUES`, `MAX_DATA_WORDS`, `MAX_DATA_INTERVALS`), or exceeding the 256 MiB per-call emitted record payload budget reject the whole batch (`INVALID_EMIT`). A wasm plugin calling `emit` again after a refusal traps and ends with `INVALID_EMIT`.

### Fixed slots

Because output channel counts are fixed by the descriptor, variable-count extractors use fixed slots. For example, `alpha2.faces` (`plugins/first-party/faces`) defines 8 slots: `faces` (`points`, 56 channels / 112 values: `face<k>.center`, `face<k>.size`, and 5 landmarks such as `face<k>.nose`), `presence` (`scalars`, 24 channels: `face<k>.present`, `face<k>.score`, `face<k>.roll_degrees`), and optional `contours` (`oval0`-`oval7`, 36 outline points each). Tracked faces keep their slot, and between two detections their place, until gone; empty slots set `present` and `size` to `0` (not marked lost) and hold their last known position (or frame center if never used) so bound masks shrink smoothly in place.

## Versions

`alpha2-plugin/1` evolves strictly through backward-compatible additions:

- **Native tables**: new fields append to the end. Plugins reject host tables shorter than `ALPHA2_HOST_V1_BASE_SIZE` (`alpha2_plugin_abi::HOST_V1_BASE_BYTES`) and check `size` before accessing appended fields (such as `resource_path`).
- **wasm imports**: modules using newer `/1` host imports fail on older hosts with `PLUGIN_UNSUPPORTED_FEATURE` naming the missing import.
- **Emit record tags**: new tags are emitted only by plugins aware of them.
- **Manifest and descriptor fields**: manifests disallow unknown fields, so older loaders reject newer optional fields (such as `about` or output `label`) with `PLUGIN_LOAD_FAILED`. Use new manifest fields only when targeting loaders that support them (first release noted in `CHANGELOG.md`).
- **Breaking ABI changes**: bump to `alpha2-plugin/2` with a new manifest `abi`, `alpha2_abi` value, and native symbol. Unsupported ABIs fail with `PLUGIN_ABI_UNSUPPORTED`.

### Additive `/1` releases

| Release | Additive `alpha2-plugin/1` additions |
| --- | --- |
| `0.11.0` | `kind: "processor"`, `audio` (`f32`) and `video_matte` (`luma8`) outputs, emit record tags `4` (`audio_block`) and `5` (`mask_frame`), `lazy` + `when` on pinned resources, optional `descriptor.recommended_backend`, optional `begin` context `gpu` hints, and mobile bundled native execution (`Plugin.loadBundled`, `plugin_table()`, `StaticPluginRegistry`). `PluginV1`, `HostV1`, `alpha2_plugin_v1`, and `alpha2_abi() -> 1` are unchanged. |
| `0.16.0` | Optional `begin` context `isolated`. |

## Errors

All surfaces report the same canonical error codes (see also [`host-protocol.md#errors`](host-protocol.md#errors)):

| Code | Meaning |
| --- | --- |
| `PLUGIN_FETCH_FAILED` | Manifest, artifact, or resource could not be read or downloaded, or a supplied file changed mid-run. |
| `PLUGIN_HASH_MISMATCH` | SHA-256 or byte length mismatch against the pin. |
| `PLUGIN_ABI_UNSUPPORTED` | Plugin ABI version is not implemented by this loader. |
| `PLUGIN_NO_ARTIFACT` | No runnable artifact for this host (message lists offered targets). |
| `PLUGIN_NATIVE_REFUSED` | Native-only plugin refused because native plugins are disabled or not requested. |
| `PLUGIN_REFUSED` | Blocked by host plugin policy (`details.policy: "resource_root"` for `--plugin-resource-root`). |
| `PLUGIN_DESCRIPTOR_MISMATCH` | Artifact `describe` output differs from manifest `descriptor`. |
| `PLUGIN_UNSUPPORTED_FEATURE` | Unsupported wasm feature or unknown host import. |
| `PLUGIN_LOAD_FAILED` | Malformed manifest, disallowed URL, or unloadable artifact. |
| `PLUGIN_TRAPPED` | wasm trap, caught native panic, worker exit without reply (`details.exit`/`details.signal`), or worker protocol violation (`details.wire`). |
| `PLUGIN_LIMIT` | Memory/table cap exceeded, a wasm module that takes too much memory or time to compile (on `alpha2-host`), or call deadline exceeded (wasm or worker-isolated native). |
| `PLUGIN_RESOURCE_INVALID` | Invalid supplied slot file (`details`: `{ "slot", "reason" }` where `reason` is `missing`, `unknown_slot`, `shape`, `too_large`, `too_many_files` (> 1,024 across slots), `too_deep` (> 8 or cyclic), `name_too_long` (> 512 bytes), or `not_utf8`). |
| `INVALID_EMIT` | Emit batch refused by session validation or data limits. |
| `EXTRACTOR_FAILED` | Plugin call returned `1` (carries the plugin's `fail` message). |
