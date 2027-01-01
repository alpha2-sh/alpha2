# Native archives and commands

alpha2's native programs are distributed as archives on the [GitHub Releases page](https://github.com/alpha2-sh/alpha2/releases): `alpha2-host` (project renderer and exporter) and `alpha2` (single-file media command). Both use FFmpeg 8 for decoding and encoding. `@alpha2-sh/node` runs `alpha2-host` from an archive; other languages talk to it over the [host protocol](host-protocol.md).

## Archives

Each release publishes:

- One bundled archive per target: `alpha2-<version>-<target>-bundled.tar.gz` (`.zip` on Windows) for `linux-x64` and `linux-arm64` (glibc 2.35 or later; not musl), `macos-arm64` (macOS 11 or later; x64 processes under Rosetta also use it; no macOS x64 archive exists), and `win-x64`.
- `alpha2-<version>-schema.tar.gz`: the engine's JSON Schemas and schema reference (matching `share/alpha2/schema/` inside bundled archives).
- `checksums.sha256`: SHA-256 digests of every release asset except `commit.txt` and itself.

Bundled archives include the LGPL FFmpeg shared libraries (`libavcodec`, `libavdevice`, `libavfilter`, `libavformat`, `libavutil`, `libswresample`, `libswscale`) and load them relative to the binaries (`lib/` on Linux and macOS, `bin/` on Windows). Keep `bin/` and `lib/` together when moving or packaging an archive. To use a system FFmpeg instead, build from source (`cargo install alpha2-host` with the development files of FFmpeg 8.1 or a later 8.x release).

```
alpha2-<version>-<target>-bundled/
  bin/alpha2          the media command (alpha2.exe on Windows)
  bin/alpha2-host     the project renderer (alpha2-host.exe on Windows)
  bin/*.dll           the FFmpeg libraries and dxcompiler.dll (Windows)
  bin/*.pdb           debug symbols of both programs (Windows)
  lib/                the FFmpeg libraries (Linux and macOS)
  compliance/         FFmpeg runtime lock, build configuration, source location, notices
  licenses/           license texts of FFmpeg, its dependencies, the Rust crates,
                      and on Windows the DirectX Shader Compiler
  share/alpha2/schema/  the engine's JSON Schemas and the schema reference (see schema/README.md)
  LICENSE.md
```

- **macOS quarantine**: browser downloads are quarantined, and because archives are ad-hoc signed and not notarized, clients fail with `HOST_QUARANTINED` until you run `xattr -dr com.apple.quarantine <unpacked dir>`. Downloads via `curl -LO`, `npx @alpha2-sh/node install`, or `python -m alpha2 install` are not quarantined.
- **Provenance verification**: every archive and Python wheel carries a GitHub build provenance attestation. `checksums.sha256` detects corruption; attestations and installer pins detect tampering:

```sh
gh attestation verify alpha2-<version>-<target>-bundled.tar.gz --repo alpha2-sh/alpha2
```

### Signing the macOS host into an application

The macOS archive is ad-hoc signed and not notarized. Applications shipping the host inside a signed, notarized bundle re-sign it with their Developer ID Application identity without rebuilding, using [`scripts/sign-macos-host.sh`](https://github.com/alpha2-sh/alpha2/blob/main/scripts/sign-macos-host.sh) `<archive-root> <identity> [<entitlements>]`:

1. Signs every `lib/*.dylib`, then `bin/alpha2`, then `bin/alpha2-host` with `codesign --force --sign <identity> --options runtime --timestamp` (omitting `--timestamp` for ad-hoc `-`). Only `bin/alpha2-host` receives the entitlements file.
2. Runs `codesign --verify --deep --strict` on every signed file.
3. Runs `bin/alpha2-host serve` and sends a `capabilities` request to confirm the signed host loads its signed libraries, then names the entitlement set used and, without `disable-library-validation.entitlements`, says that fetched native plugins will not load.

Sign the enclosing app bundle afterward, keeping `bin/` and `lib/` together (for example under `Contents/Resources` or `Contents/Helpers`; binaries resolve libraries via `@executable_path/../lib`).

[Reader processes](host-protocol.md#readers) are `bin/alpha2-host` started again, so they need no signature or entitlement of their own.

Two entitlement sets are provided in `release/macos/` (neither needs JIT or unsigned-executable-memory entitlements):

- `library-validation.entitlements` (empty, same as passing none): keeps library validation enabled. Replaced FFmpeg libraries must be signed with the app's team identity, and Cisco's OpenH264 (signed by Cisco) cannot load; use Apple's hardware H.264 encoder instead. Fetched native plugins cannot load either, since the plugin cache signs them ad hoc; a load answers `PLUGIN_LOAD_FAILED` with the loader's error and names the other entitlement set. Native plugins signed with the app's team identity still load.
- `disable-library-validation.entitlements` (`com.apple.security.cs.disable-library-validation` on `bin/alpha2-host` only): allows replaced FFmpeg libraries, Cisco's OpenH264 and fetched native plugins to load. `bin/alpha2` keeps library validation.

After notarization, verify with `spctl --assess --type execute --verbose <application>` and a `capabilities` run inside the installed bundle. See [FFmpeg and the LGPL](#ffmpeg-and-the-lgpl) for library replacement implications.

### The host cache

`npx @alpha2-sh/node install` and `python -m alpha2 install` unpack versioned archives into a shared cache layout:

- **Location**: `ALPHA2_HOST_CACHE_DIR` if set; otherwise `alpha2` inside `$XDG_CACHE_HOME` (if absolute) or `~/.cache` on Linux, `~/Library/Caches` on macOS, and `%LOCALAPPDATA%` on Windows.
- **Atomic layout**: unpacked beside `<cache>/alpha2-<version>-<target>-bundled/` and renamed into place. Clients resolve `bin/alpha2-host` for their exact version.
- **Reinstalls**: forced reinstalls rename the existing directory to `<name>.old-<random>` first, so an active host fails the reinstall and remains intact; leftovers older than 24 hours are cleaned on the next install.
- **Download and proxy**: fetches `<base>/v<version>/<archive>` where `<base>` is `https://github.com/alpha2-sh/alpha2/releases/download` or `ALPHA2_HOST_DOWNLOAD_URL`, honoring `HTTPS_PROXY`, `HTTP_PROXY`, and `NO_PROXY`.
- **Verification**: published packages pin archive SHA-256 digests (`dist/host-archives.json` in `@alpha2-sh/node`, `alpha2/_host_archives.json` in Python wheels, shaped `{"version": "<version>", "archives": {"<target>": "<sha256>"}}`). Installers verify against the pin (`verifiedBy`/`verified_by`: `release-pin`) without fetching `checksums.sha256`; source checkouts without a pin verify against `<base>/v<version>/checksums.sha256` (`checksums`). See [Security: Clients and installers](security.md#clients-and-installers) and [Cache directory permissions](security.md#cache-directory-permissions).

## `alpha2-host`

`alpha2-host` renders projects on the GPU (or CPU) to MP4, MOV, Matroska, WebM, or audio-only WAVE. MP4 and MOV files have their index first ([Containers, codecs, and color](host-protocol.md#containers-codecs-and-color)). Run `alpha2-host` with no arguments to print all flags.

### Subcommands

- `alpha2-host export`: exports one project, printing the JSON result to stdout and progress to stderr:

  ```sh
  alpha2-host export --project project.json --asset image-1=image.png --out tutorial.mp4
  ```

- `alpha2-host conform`: checks project media without rendering, prints per-source readiness, and exits with status `1` if anything blocks export. Takes `--project`, `--asset`, `--proxy`, `--frames`, `--video-decode`, `--purpose` and `--remote-content-hash` (matching [`conform`](host-protocol.md#conform)) plus the media policy flags and the [reader flags](security.md#readers). Each command refuses the other's flags with `INVALID_INPUT` (`export` does not take `--purpose`; `conform` takes none of the output, encode or render flags).
- `alpha2-host probe-gpu-encode [<width> [<height>]]`: diagnostic checking whether the GPU-resident encode path opens and encodes a test frame (default `1920x1080`; tests every adapter on Windows).
- `alpha2-host serve`: runs the length-prefixed stdio [host protocol](host-protocol.md). On Linux with glibc, caps the allocator at 2 arenas unless `MALLOC_ARENA_MAX` is set. The CPU renderer reuses frame buffers within a request and frees them when the request ends.

Project (`--project`), effects (`--effects`), and `.cube` LUT files are read as UTF-8 (with or without BOM) or UTF-16 with BOM (such as Windows PowerShell 5.1 `Out-File`). Legacy code-page files fail with `INVALID_INPUT` naming the file and first non-UTF-8 byte; unreadable files fail with `IO_ERROR`. `python -m alpha2`, its MCP server, `alpha2-node diagnose` and the editor apply the same rule to the JSON and caption files they read.

### `export` flags

| Flag | Protocol field / Behavior |
| --- | --- |
| `--project <path>` | `project` JSON document |
| `--out <path>` | `output`; writes `<stem>.a2partial.<ext>` beside target and moves into place (kept as `<stem>.a2kept.<ext>` if publish fails) |
| `--overwrite` | `overwrite: true` (replaces an existing regular file at `--out`) |
| `--asset <source-id>=<path\|https-url>` | `assets` entry (file path, or `https:` URL when `--media-origins` allows its origin) |
| `--start-ticks <ticks>`, `--end-ticks <ticks>` | `startTicks`, `endTicks` (default: full timeline) |
| `--frame-rate <num>/<den>` | `frameRate` (default: project frame rate) |
| `--container <id>` | `container` (default: from `--out` extension: `.mp4`, `.mov`, `.mkv`, `.webm`, `.wav`, or `.m4a` for audio-only `mp4`) |
| `--video-codec <id>`, `--audio-codec <id>` | `videoCodec`, `audioCodec` (default: container default, e.g. H.264/AAC or VP9/Opus for WebM) |
| `--video-quality <level\|bps>` | `videoQuality` (`very-low`, `low`, `medium`, `high`, `very-high`, or bitrate in bits per second) |
| `--video-quantizer <n>` | `videoQuality.quantizer` (paired with a bitrate in `--video-quality`) |
| `--video-encoder <name>` | `videoEncoder` |
| `--audio-quality <level\|bps>` | `audioQuality` |
| `--include-audio` | `includeAudio: true` (the default) |
| `--no-audio` | `includeAudio: false` |
| `--no-video` | `includeVideo: false`; writes mix only without opening a GPU/renderer (`.mp4`/`.m4a` with `M4A` major brand, `.mov`, `.mkv`, `.webm`, or `.wav` in 32-bit float PCM or `--audio-codec pcm-s24`/`pcm-s16` rounded half-to-even, clipped, not dithered) |
| `--stem track:<id>[:pre]=<path>` / `--stem bus:<id>[:pre]=<path>` | `stems` (up to 32); writes a track or bus signal over the same range before the master (no master effects, loudness, or limiter); `:pre` taps before fader and pan |
| `--proxy <source-id>=<path>` | `proxies` |
| `--frames <source-id>=<path>,...` | `frames` (empty path for a gap) |
| `--resource <source-id> <locator> <path\|https-url>` | `resources` entry: the file or `https:` URL that stands for `locator` in the source |
| `--media <original\|proxies>` | `media` |
| `--font <path>` | `fonts` |
| `--effects <path>` | `effects` |
| `--effect-asset <resource-id>=<path>` | `effectAssets` |
| `--alpha` | `alpha: true` |
| `--bit-depth <8\|10>` | `bitDepth` |
| `--input-policy <auto\|gpu-required\|cpu-readback>` | `inputPolicy` |
| `--strategy <render\|prefer-copy\|require-copy>` | `strategy` |
| `--loudness-target <lufs>`, `--true-peak-ceiling <dbtp>` | `loudness` |
| `--render-cache <dir>`, `--render-cache-quota <bytes>`, `--render-cache-backlog <skip\|wait>` | `renderCache` |
| `--remote-content-hash <skip\|verify>` | `remoteContentHash` |
| `--renderer <auto\|cpu\|gpu>` | Renderer selection (overrides `ALPHA2_RENDERER`) |
| `--video-decode <auto\|software\|hardware-required>` | Video decode mode (overrides `ALPHA2_VIDEO_DECODE`) |

Audio-only and stem example:

```sh
alpha2-host export --project project.json --asset voice=voice.wav --asset music=music.flac \
  --no-video --out mix.wav --stem bus:music=music-stem.wav
```

### `serve` flags

`alpha2-host serve` accepts soft-limit flags (documented in [Host protocol: Host state](host-protocol.md#host-state)), containment flags (documented in [Security: Network and plugin policy flags](security.md#network-and-plugin-policy-flags)), the limits of its reader processes (`--reader-isolation`, `--reader-memory-limit`, `--reader-call-timeout`; documented in [Security: Readers](security.md#readers)), and the plugin execution flags below:

| Flag | Values | Default | Behavior |
| --- | --- | --- | --- |
| `--plugin-gpu` | `auto`, `off`, `force` | `auto` | Controls native plugin GPU hints passed in `begin` context (`context.gpu`). `auto` allows hardware GPUs and lets each plugin pick CPU or GPU by workload and adapter class; `off` denies GPU access (`allowed: false`) without probing; `force` sets preference to `"gpu"` when a non-software hardware GPU is available. Software adapters are never offered as hardware GPUs, and no GPU probe runs unless `--plugins native` is set, `--plugin-gpu` is not `off`, and a native plugin or `capabilities` asks for it. |
| `--plugin-warm-workers` | `on`, `off` | `on` (`off` when `--max-requests 1`) | Reuses idle native plugin worker processes across runs under `--plugin-isolation process` via a bounded warm pool to avoid repeated library and GPU initialization overhead. Automatically disabled when `--max-requests 1` is set. See [Security: Warm worker pool](security.md#warm-worker-pool) for keying, reset, fail-closed disposal, and multi-tenant isolation details. |

### Environment variables

`alpha2-host` reads these variables; a request field or flag that sets the same thing wins over the variable. Unreadable values fall back to the default unless the row says otherwise.

| Variable | What it changes | Default | Described in |
| --- | --- | --- | --- |
| `ALPHA2_RENDERER` | Renderer: `auto`, `cpu` or `gpu`; another value is fatal at the first request needing a device | `auto` | [GPU or CPU rendering](#gpu-or-cpu-rendering) |
| `ALPHA2_GPU_ADAPTER` | Adapter policy: `auto`, `performance`, an index or a name substring | `auto` | [Which GPU adapter](#which-gpu-adapter) |
| `ALPHA2_RENDER_THREADS` | CPU renderer threads, also for the source frames an extractor or processor is given | every thread the process may run on | [GPU or CPU rendering](#gpu-or-cpu-rendering) |
| `ALPHA2_GPU_TIMEOUT_MS` | Longest GPU wait in milliseconds; the single-step stall limit is 10 s plus this | `30000` | [Host protocol: Progress, stalls, fatal errors, and exit codes](host-protocol.md#progress-stalls-fatal-errors-and-exit-codes) |
| `ALPHA2_GPU_WATCHDOG_MS` | GPU watchdog: a submission seen running for half of it before a device loss makes the loss `GPU_DEVICE_HUNG` | `2000` | [Host protocol: Errors](host-protocol.md#errors) |
| `ALPHA2_GPU_STRICT` | `1` panics on an uncaptured GPU error instead of dropping it (always on in debug builds) | off | - |
| `ALPHA2_DXC_PATH` | DXC library for DX12 shaders (Windows) | `dxcompiler.dll` beside the host | [Installing from crates.io](#installing-from-cratesio) |
| `ALPHA2_GPU_ENCODE` | `0`, `false` or `off` turns off GPU-resident encode (readback only) | on | [Hardware decoding and encoding](#hardware-decoding-and-encoding) |
| `ALPHA2_YUV_TRANSCODE` | `0`, `false` or `off` turns off copying eligible YUV planes straight to the encoder past the renderer | on | - |
| `ALPHA2_VIDEO_DECODE` | Decode mode: `auto`, `software` or `hardware-required`; another value is fatal | `auto` | [Hardware decoding and encoding](#hardware-decoding-and-encoding) |
| `ALPHA2_DECODE_POLICY` | Damaged input: `strict` or `tolerant`; another value is refused | `strict` | [`alpha2`](#alpha2) |
| `ALPHA2_DECODE_CONCURRENCY` | Decode shards per export, 1 to 4 | `2` for video, up to 4 when extension sources (SVG, Lottie, PDF and others) are drawn too | - |
| `ALPHA2_DECODE_LOOKAHEAD` | Frames decoded ahead, 1 to 3 | `2` | - |
| `ALPHA2_DECODE_SURFACES`, `ALPHA2_DECODE_SURFACE_BYTES` | Hardware decode surfaces held at once, and their bytes. Where one frame needs more, `auto` decodes the sources with the fewest pixels in software (`hardwareFallbackReasons.surfaceBudget`), and `hardware-required` refuses the export with `RESOURCE_LIMIT` before it writes output | `32`, 512 MiB | - |
| `ALPHA2_REVERSE_DECODE_SURFACES` | Hardware surfaces for reverse playback, up to 16 | `0`, or `8` when hardware decode is required | - |
| `ALPHA2_DECODER_SESSIONS` | Open decoder sessions, 1 to 32, replacing the workload, memory and cap limits | from the workload | [Decoder sessions](#decoder-sessions) |
| `ALPHA2_EXPORT_IN_FLIGHT_FRAMES` | Frames rendered ahead of the encoder, 1 to 3 | `2` | - |
| `ALPHA2_ENCODE_QUEUE_DEPTH` | Encoder channel depth, up to 8 | from `inFlightBytes` | - |
| `ALPHA2_EXPORT_PIPELINE` | `0`, `false` or `off` exports on one thread | on | - |
| `ALPHA2_FFMPEG_THREADS` | Software codec worker budget, 1 to 64 | the machine's hardware threads, less two from 16 on and less one from 6 to 15; up to 16 per codec | - |
| `ALPHA2_DETERMINISTIC_ENCODE` | `1` makes software encodes byte-identical at the cost of speed: SVT-AV1 runs at parallelism level 1; only `libsvtav1` depends on it | off | [Encoders](#encoders) |
| `ALPHA2_VIDEO_ENCODER_HYBRID` | `hardware` tries Media Foundation's hardware transform first (Windows) | software transform | [Encoders](#encoders) |
| `ALPHA2_EXPORT_IN_FLIGHT_BYTES`, `ALPHA2_DECODE_QUEUE_BYTES`, `ALPHA2_REVERSE_DECODE_CACHE_BYTES`, `ALPHA2_AUDIO_WINDOW_BYTES`, `ALPHA2_PROVIDER_SOURCE_BYTES`, `ALPHA2_DECODER_SESSION_BYTES`, `ALPHA2_REMOTE_CACHE_BYTES` | The export byte budgets `memory.inFlightBytes`, `decodeQueueBytes`, `reverseCacheBytes`, `audioWindowBytes`, `providerSourceBytes`, `decoderSessionBytes` and `remoteCacheBytes` set per request | 256 MiB, 256 MiB, 256 MiB, 256 MiB, 512 MiB, 4 GiB, 64 MiB, scaled to the machine | [Host protocol: Memory budgets and admission](host-protocol.md#memory-budgets-and-admission) |
| `ALPHA2_HOST_CACHE_DIR` | The host cache directory | the platform cache directory | [The host cache](#the-host-cache) |
| `ALPHA2_PLUGIN_CACHE`, `ALPHA2_PLUGIN_CACHE_QUOTA` | Fetched plugin files, copies of native plugins and compiled wasm modules, and the bytes kept before eviction | `<host cache>/plugins`, 4 GiB | [Host protocol: Plugins](host-protocol.md#plugins) |
| `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, also in lowercase | The proxy of `https:` media and plugin fetches, and the hosts it does not serve; an address of a proxy the host cannot use fails every fetch | no proxy | [Security: SSRF and private-address rules](security.md#ssrf-and-private-address-rules) |
| `ALPHA2_OPENH264_LIBRARY`, `ALPHA2_OPENH264_UNVERIFIED`, `ALPHA2_OPENH264` | The OpenH264 library to load, whether its hash may differ from Cisco's, and turning it off | discovered | [OpenH264](#openh264-software-h264) |
| `ALPHA2_EXPORT_FRAMES_Y4M` | Also writes each exported 8-bit frame to this YUV4MPEG2 file | none | [Security: Running contained](security.md#running-contained) |
| `ALPHA2_EXPORT_TRACE` | Writes per-frame export timings to this file | none | [Security: Running contained](security.md#running-contained) |

The export fault-injection hooks `ALPHA2_EXPORT_CANCEL_AT_FRAME`, `ALPHA2_EXPORT_FAIL_READBACK_AT_FRAME`, `ALPHA2_EXPORT_LOSE_DEVICE_AT_FRAME`, `ALPHA2_EXPORT_FAIL_ONCE_MARKER` and the fixed-bitrate `ALPHA2_EXPORT_VIDEO_BITRATE` are read only by a host built with `--features test-hooks`; release builds ignore them. `wgpu`'s own `WGPU_*` variables and glibc's `MALLOC_ARENA_MAX` keep their meaning.

### GPU or CPU rendering

`alpha2-host` selects its renderer once (`export` at startup via `--renderer`; `serve` at the first request needing a device via `ALPHA2_RENDERER` or the client `renderer` option):

- `auto` (default): uses a hardware GPU when available, otherwise falls back to the CPU renderer. Never selects software GPU adapters (lavapipe, llvmpipe, WARP, SwiftShader).
- `cpu`: renders on the CPU and opens no graphics driver; plugin GPU access is switched off with `--plugin-gpu off`. Requires only the host archive.
- `gpu`: requires a hardware GPU adapter. Fails at startup with `GPU_INIT_FAILED` (permanent class `INVALID_INPUT`, listing all seen adapters in `details.adapterChoice` and suggesting `--renderer cpu` or pinning) if none renders. Software adapters run under `gpu` only when explicitly pinned via `ALPHA2_GPU_ADAPTER` (reported as `softwareAdapter: true`).

The CPU renderer executes the same render graph pass for pass with bit-identical output across machines and thread counts (`ALPHA2_RENDER_THREADS`, default all available threads). On x86-64 its blurs use AVX2 where the processor has it; the output does not depend on it. It supports all built-in effects and transitions; projects using custom WGSL runtime effects fail with `EFFECT_ERROR` on CPU hosts before writing output. CPU rendering decodes in software and requires a memory-input encoder (OpenH264, NVENC, or system `libx264` for H.264).

Every result reports `renderer` (`gpu` or `cpu`), `rendererReason`, `softwareAdapter`, and (on CPU) `rendererThreads` and `performance.cpuRenderMs`. `capabilities.features` reports `renderer.gpu`, `renderer.cpu`, and `effects.runtime`.

### Which GPU adapter

When multiple GPUs are present, `ALPHA2_GPU_ADAPTER` selects the adapter once alongside the renderer:

- `auto` (default): ranks rendering hardware adapters by count of GPU-encoded codecs (H.264, HEVC, AV1), then GPU decode support (when decode mode permits), then high-performance order (discrete before integrated). This keeps H.264/HEVC on the GPU even on laptops whose discrete GPU lacks a video encoder.
- `performance`: selects the first hardware adapter in high-performance order regardless of encode/decode support.
- `<index>` or `<substring>`: selects by backend enumeration index (DX12 on Windows, Vulkan on Linux) or case-insensitive name substring. Unmatched values fail startup with `INVALID_INPUT` listing available adapters.

Software adapters rank last unless pinned. `capabilities.adapters` (and failure `environment.adapterChoice` and the startup stderr line) reports the policy, chosen index, reason (`most-gpu-encoders`, `decodes`, `high-performance-order`, `performance-policy`, `pinned`, `only-adapter`, `no-shared-device`, or `no-hardware-adapter`), summary sentence, and every candidate's capabilities.

### GPU containers

With the NVIDIA Container Toolkit:

- Set `NVIDIA_DRIVER_CAPABILITIES` to include `graphics`, `video`, and `compute` (or `all`); the toolkit default (`utility,compute`) omits Vulkan and NVENC/NVDEC.
- Ensure the image includes the Vulkan ICD manifest (`/usr/share/vulkan/icd.d/nvidia_icd.json` or `/etc/vulkan/icd.d/` referencing `libGLX_nvidia.so.0`) and glvnd vendor file (`/usr/share/glvnd/egl_vendor.d/10_nvidia.json` referencing `libEGL_nvidia.so.0`); without them, only Mesa software adapters (lavapipe, llvmpipe) are visible.
- Verify with `capabilities.adapters.candidates`, `capabilities.gpu.adapter` / `softwareAdapter`, or the host stderr startup line (`alpha2-host GPU: <adapter> (<backend>), ...`). Use `--renderer gpu` (`ALPHA2_RENDERER=gpu`) to fail fast (`GPU_INIT_FAILED`) rather than silently falling back to CPU.

### Hardware decoding and encoding

Video decode mode (`--video-decode` on `export`/`conform`, `ALPHA2_VIDEO_DECODE`, or `videoDecode` in `@alpha2-sh/node`) is chosen at startup: `auto` (default, hardware where supported, else software), `software` (CPU only), or `hardware-required` (fails instead of software fallback; this covers exports, stills and extracted timeline frames).

- **Alpha decoding**: hardware decoding is used only when lossless relative to software. VP8 and VP9 in WebM or MKV with alpha (`alpha_mode` 1) keep it in a second stream of the same codec, which decodes on the CPU; the color of VP9 decodes in hardware where supported (refused under `hardware-required`). HEVC with auxiliary alpha decodes its base layer opaque (forced to software on VideoToolbox due to range conversion) and reports `decodeDiagnostics` alpha-dropped. `capabilities.decode.alpha` lists the codecs whose alpha the host keeps: FFV1, GIF, PNG, ProRes 4444, QuickTime Animation (`qtrle`), uncompressed (`rawvideo`), VP8 and VP9. Formats carrying alpha in primary planes (ProRes 4444, QuickTime Animation, PNG) decode in software. Hardware-refused alpha sources increment `performance.hardwareFallbackReasons.alphaChannel`.
- **Small pictures**: on Linux and Windows, hardware decoding starts at a coded size of 48x64 for H.264, 144x144 for HEVC and 128x128 for VP9 and AV1 on an NVIDIA GPU, of 64x64 for H.264 and 32x32 for HEVC on an AMD GPU, and of 64x64 for HEVC on an Intel GPU. A smaller video, or a part of one, decodes in software and increments `performance.hardwareFallbackReasons.unsupportedSize`; `hardware-required` refuses it with a message that names both sizes.
- **Cropped pictures**: VideoToolbox does not keep an H.264 or HEVC crop on the left or top edge. A video with one decodes in software, from the picture the crop begins at when it begins partway, and increments `performance.hardwareFallbackReasons.unsupportedCrop`; `hardware-required` refuses it.
- **Damaged pictures**: a picture that cannot be decoded is damage on a GPU too. A GPU decoder notices damage in the packet headers, and inside a picture only what its driver reports: on Linux where the video queue has `queryResultStatusSupport` (NVIDIA; Mesa RADV has not), on macOS through VideoToolbox. Elsewhere, on Windows too, and with a system FFmpeg in place of the pinned SDK, a damaged picture decoded on the GPU passes unnoticed. Check a doubtful file on the CPU, with `alpha2 decode` or `--video-decode software`.
- **Encode handoff**: frames reach the encoder via GPU-resident handoff or CPU readback, reported per export as `videoPipeline` (`readback`, `gpu-resident`, or `packet-copy`) alongside `videoDecodeMode`. `capabilities` reports `decode` and `encode`.

### Which decoders a source may use

Sources open only supported containers and decode only through a fixed FFmpeg decoder allow-list (`capabilities.decode.sourceDecoders`):

| Category | Allowed formats / codecs |
| --- | --- |
| Containers | MP4, MOV, Matroska, WebM, MPEG-TS, AVI, MP3, AAC, WAV, FLAC, Ogg, PNG, JPEG, WebP, GIF |
| Video decoders | H.264, HEVC, VP8, VP9, AV1, MPEG-4 Part 2, MPEG-1/2, ProRes, DNxHD/DNxHR, FFV1, v210, Motion JPEG, QuickTime Animation, uncompressed video, PNG, WebP, GIF |
| Audio decoders | AAC, MP3, MP2, Opus, Vorbis, FLAC, ALAC, AC-3, E-AC-3, DTS, uncompressed PCM |

- AVI stores no presentation times: its pictures are shown in display order at the times, and so at the rate, that the file stores for its packets.
- Stream probing uses the same allow-list. Disallowed video codecs conform as `unsupported` (naming the decoder); disallowed audio tracks are omitted.
- `--allow-every-decoder` (`serve`, `export`, `conform`) lifts the allow-list for the process (`capabilities.decode.everyDecoder: true`) for trusted inputs; no request can enable it.
- The allow-list bounds decoders only, not FFmpeg demuxer parsers. See [Security: Media decoders](security.md#media-decoders).

### Remote media

`alpha2-host serve`, `export`, and `conform` read `https:` URLs in `assets` (`--asset`) by byte range, and `serve` and `export` also in `resources` (`--resource`), when allowed by `--media-origins https://host[:port],...` (default `none`). `--media-private-addresses allow` permits non-global addresses (refused by default). Servers must serve `206` ranges with a numeric total and a strong `ETag` or `Last-Modified` (version changes fail with `MEDIA_CHANGED`). Signed URL queries are sent and redacted from messages. `@alpha2-sh/node` (`remoteMedia: { origins, privateAddresses }`) and Python (`remote_media={"origins": [...], "private_addresses": ...}`) pass these flags. See [Host protocol: Remote media](host-protocol.md#remote-media), [Media facts: Remote files](media-facts.md#remote-files) and [Security: SSRF and private-address rules](security.md#ssrf-and-private-address-rules).

### Decoder sessions

An export keeps one open video decoder session per simultaneously read video stream (each clip video, each composition media node, and one additional session per video read through a time offset node), with a minimum floor of 8 and a hard cap of 32 (`ALPHA2_DECODER_SESSIONS` overrides to `1`-`32`).

- Sessions are bounded by `memory.decoderSessionBytes` (else `ALPHA2_DECODER_SESSION_BYTES`, else 4 GiB scaled to machine/container memory and `memory.scale`) divided by the largest video's estimated session size (one decoded picture in native format, 10-bit weighted 2x over 8-bit, times `2 * threads + 4`). Decoder threads are reduced, down to 1, until a software session for each concurrent read fits. Where the machine or container has less memory left than the sessions take, threads and then sessions are reduced further before the export is refused ([Host protocol: Memory budgets and admission](host-protocol.md#memory-budgets-and-admission)).
- When a clip stops reading a video that a later or concurrent clip still reads, its session stays open, idle, and the next clip of that video that decodes in the same place (GPU or CPU) takes it over instead of opening the file again: it decodes on from where the earlier clip stopped or seeks the same session, whichever a sped-up clip would do (identical output). An idle session counts toward the session limit and is the first to close when a slot is needed.
- A clip that skips frames, such as a sped-up one, seeks when the container names a keyframe further ahead than the frames a seek costs (twice the decoder threads plus the reordered frames), and decodes every frame between otherwise. Where the container names no keyframe ahead, it seeks for jumps over 2 s. The output is identical.
- Sessions close once the timeline no longer reads that video. When concurrent reads exceed the session limit, the session needed furthest in the future is closed and reopened from its preceding keyframe when needed again (identical output, slower decode).
- A clip hidden for a frame is not read, uploaded or drawn: one at zero opacity or scale, and any clip, transition or caption under a clip that covers the canvas. A clip covers when it shows its source plainly (full opacity, no transform, blend mode, mask, matte, composition, correction, motion blur or frame mixing, and not in a transition) and is a generated opaque fill, or an image or video without alpha whose displayed shape is the canvas's. The host reads alpha and shape from the header of the file it decodes; a picture that turns out not to fill the canvas covers nothing from there on, and its frame is drawn again with what lies below. A hidden clip may still hold a session, which the limit counts from the timeline.
- Results report `performance.decoderSessions`, `decoderSessionLimit` (`workload`, `memory`, `override`, or `cap`), `decoderSessionPeak`, `decoderSessionReopens`, `decoderHandovers` (sessions a clip took over from an earlier clip of the same video; a seek on a taken-over session still counts in `decodeSeeks`), and (when rotation occurred) `decoderSessionsShort` in `decodeDiagnostics`.

### Encoders

The bundled LGPL FFmpeg runtime includes CPU encoders `libvpx-vp9` (VP9), `libsvtav1` (AV1), `mpeg4` (MPEG-4 Part 2), `prores_ks` (ProRes), `aac`, and `libopus` (Opus). VP9 and AV1 use one fixed speed setting each so quality selects bitrate only; software AV1 is slow at 4K. Software AV1 output depends on the encoder's thread parallelism, so two machines (or two worker budgets) can write different bytes unless `ALPHA2_DETERMINISTIC_ENCODE=1` is set.

Because the runtime is LGPL, it ships no built-in software H.264 encoder. H.264 and HEVC come from:

- **Linux**: Vulkan Video (`h264_vulkan`, `hevc_vulkan`, GPU-resident only) and NVENC (`h264_nvenc`, `hevc_nvenc`, `av1_nvenc` on NVIDIA GPUs with an encoder, driver >= 530.41.03). `capabilities` verifies NVENC by a test encode; an export's own encoder session verifies it, so an encoderless GPU (A100/H100) or a container without the `video` capability gives way to the next encoder.
- **macOS**: VideoToolbox hardware encoder.
- **Windows**: Media Foundation `h264_mf` (software transform unless `ALPHA2_VIDEO_ENCODER_HYBRID=hardware`), D3D12 Video (GPU-resident), and NVENC (driver >= 531.61). D3D12 encoders are tested with one frame in a child process when a host starts; a successful test is stored in `<cache>/d3d12va-test-encodes/` of [the host cache](#the-host-cache) for that adapter, driver, Windows, FFmpeg and host version and reused by later hosts. A refusal is not stored, and a host that dies in its first session on a stored answer makes the next one test again. The folder can be deleted at any time.
- **All platforms**: OpenH264 when installed (below).

Selection order: hardware encoders, then `libx264` (source builds linked against system FFmpeg), then OpenH264. If no encoder accepts the frames, export fails with `INVALID_INPUT` explaining why and listing remedies (also reported upfront in `capabilities.encode.h264`: `available`, `gpu-only`, or `unavailable` with `reason` and `remedy`). Pinning a GPU-only encoder (`--video-encoder h264_vulkan` or `h264_d3d12va`) without its shared device fails with `GPU_OUTPUT_UNAVAILABLE`.

### Hosts that share an NVIDIA GPU (Linux)

When several processes use one NVIDIA GPU through Vulkan, the driver can hang the GPU as one of them encodes a smaller picture after a larger one (seen with driver 580.105.08). The kernel log then has an `NVRM: Xid` line, and the affected host answers `GPU_DEVICE_LOST` or `GPU_DEVICE_HUNG` and retires.

- **What `serve` does**: before an export whose width or height is below what its GPU device has encoded with `h264_vulkan` or `hevc_vulkan`, it opens a new GPU device and releases the old one, so that one device does not encode a smaller picture after a larger one. That export starts about a second later and compiles its pipelines again. Exports with `inputPolicy: "cpu-readback"` or a pinned encoder that takes CPU frames keep the device. With `--max-running` above 1, requests that already run finish on the old device, and a second smaller export waits for them. The driver stays loaded between the two devices. When the new device is on another GPU, is not made at all, or has no hardware decode or GPU encoder that the old one had, the host goes on and reports the loss as `gpu` in [`details.degradations`](host-protocol.md#host-state), so that a client can replace it.
- **To avoid the pattern**: run one host per GPU, or give each host one output size.
- **After an `Xid` line**: render again whatever ran on that GPU at that time, in any process. Hardware-decoded pictures can be damaged without an error, since the driver reports those decodes as complete. Software video decode (`ALPHA2_VIDEO_DECODE=software`) does not use the GPU's decoder.

### OpenH264 (software H.264)

On machines without a hardware H.264 encoder (CPU-only servers, serverless, arm64 servers, NVIDIA datacenter GPUs), install Cisco's OpenH264 binary directly from Cisco (opt-in; never redistributed by alpha2, as required by Cisco's patent license):

```sh
python -m alpha2 install --openh264      # or: npx @alpha2-sh/node install --openh264
```

- **Install**: downloads Cisco OpenH264 2.7.0 from `https://ciscobinary.openh264.org` (or `ALPHA2_OPENH264_DOWNLOAD_URL`), verifies archive and library SHA-256 against `release/openh264/manifest.toml`, unpacks to `<cache>/openh264-<version>-<target>/<library>`, and prints `"OpenH264 Video Codec provided by Cisco Systems, Inc."`.
- **Discovery order**: `ALPHA2_OPENH264_LIBRARY` (must match Cisco's SHA-256 unless `ALPHA2_OPENH264_UNVERIFIED=1`; on macOS clear quarantine with `xattr -d com.apple.quarantine <library>`), then the host cache, then system packages (`provider: "system"`: `libopenh264.so.8` on Linux, or absolute Homebrew/MacPorts paths `/opt/homebrew/lib`, `/usr/local/lib`, `/opt/local/lib` for `libopenh264.8.dylib` on macOS, never CWD). Unverified libraries must report API 2.6 or 2.7. Set `ALPHA2_OPENH264=0` to disable.
- **Encoding**: registered as encoder `openh264` (`--video-encoder openh264`, distinct from FFmpeg's `libopenh264`). Encodes 8-bit 4:2:0 High profile with CABAC, 2-second keyframe interval, constant QP per quality level, and height-determined slice/thread counts for cross-machine determinism.
- **Reporting and dependencies**: listed in `capabilities.encode.video` (`provider`, `version`, `library`, `notice`), `capabilities.encode.openh264` (`available`, `not-installed`, `disabled`, `unusable`), and export `videoEncoderLibrary`. Requires `libstdc++.so.6` on Linux (distroless/musl images report it as found but unloadable).

In container images, run the install during image build (using the same user or `ALPHA2_HOST_CACHE_DIR` as runtime) and do not redistribute the resulting image containing the binary:

```dockerfile
RUN pip install alpha2
RUN python -m alpha2 install --openh264
```

Cisco's binary license is reproduced in `THIRD_PARTY_NOTICES.md`.

## `alpha2`

`alpha2` operates on one media file at a time. Run it with no arguments to list all commands.

| Command | Description |
| --- | --- |
| `alpha2 probe <media>` | Prints container, duration, and streams (codec, size, frame rate, color). |
| `alpha2 decode <media>` | Decodes all video frames and prints timestamp, size, and pixel format. |
| `alpha2 decode-audio <media>` | Decodes audio at 48 kHz and prints sample frame count. |
| `alpha2 render <media> <out.png>` | Writes the first video frame as PNG. Replaces an existing PNG, never the input; the output must end in `.png`. |
| `alpha2 thumbnail <media> <out.png> [--auto \| --at <seconds>]` | Writes one PNG frame at a source timestamp or (`--auto`, default) the sharpest non-black/non-white frame among 9 sampled frames. Replaces an existing PNG, never the input; the output must end in `.png`. |
| `alpha2 transcode <media> <out.mp4\|.mov\|.mkv\|.webm> [--proxy half\|quarter] [--video-codec <id>]` | Re-encodes video at full, half, or quarter size into the extension's container (defaults to container codec if a CPU-input encoder exists, else another supported codec, printing which). Writes 8-bit 4:2:0; ProRes, in limited-range 10-bit 4:2:2. An existing output is refused. For the proxy of an editor's preview, use the host operation [`proxy`](host-protocol.md#proxy). |
| `alpha2 export-audio <media> <out.wav>` | Decodes audio resampled to 48 kHz into a WAV file of 32-bit float samples starting at time 0. A WAV file holds 4 GiB: 3.1 hours of stereo, 62 minutes of 5.1. A longer source is refused before the file is made. An existing output is refused. |
| `alpha2 waveform <media> [bucket-ms] [levels]` | Prints JSON waveform summaries (min, max, RMS per bucket; default 10 ms and 6 levels, each 4x coarser). |

- Decoding commands accept `--decode-policy strict|tolerant` (default `ALPHA2_DECODE_POLICY`, else `strict`): `strict` fails on first damaged input; `tolerant` skips damaged input and reports counts at the end. A file cut off before the end its container declares reads to its last whole picture and sound; asking for what follows is damaged input.
  A picture that cannot be decoded, and an HEVC picture that never comes out of the decoder, is damage, in software and on a GPU. So is a WebM or MKV file whose demuxer drops more than four pictures, or any sound, over bytes it cannot read. Bytes that only change a picture are another matter: most decoders make a picture of them, a wrong one. Software decoders notice such damage nearly always in AV1, MPEG-1/2, MPEG-4 Part 2 and DNxHD/DNxHR, mostly in H.264, sometimes in ProRes, and hardly ever in HEVC, VP8, VP9, Motion JPEG and FFV1. `alpha2 decode` checks every picture on the CPU.
- Support diagnostics: `alpha2 probe-encoders [width] [height]` (default `1920x1080`), `alpha2 probe-hwdecode <media> [frame-limit]` (Linux Vulkan Video, default 120 frames), and `alpha2 features` (prints enabled build features: `hwdecode`, `hwencode`, `timeline`, `cpal-host`).

## Installing from crates.io

`cargo install alpha2-host` (or `alpha2-native` for `alpha2`) links against the local FFmpeg, which must be 8.1 or a later 8.x release (`libavutil` 60.13.100 or newer, `libavcodec` 62); the build refuses 8.0:

- **Discovery**: pkg-config (`FFMPEG_PKG_CONFIG_PATH` overrides `lib/pkgconfig`). Windows requires `FFMPEG_LIBS_DIR`, `FFMPEG_INCLUDE_DIR`, and `FFMPEG_LINK_MODE=dynamic` (otherwise static linking is used).
- **Runtime**: dynamic libraries must be discoverable (`LD_LIBRARY_PATH`/system loader on Linux, pkg-config rpath on macOS, `PATH` on Windows).
- **Windows DXC**: `alpha2-host` compiles DX12 shaders with DXC and fails to start without it (`ALPHA2_DXC_PATH` or `dxcompiler.dll` beside `alpha2-host.exe`).

For the pinned FFmpeg runtime, use the release archives.

### Native crate layout

- Host support is split into six acyclic crates: `alpha2-host-media` (media probing, encode/decode glue, remote range reader), `alpha2-host-plugins` (wasm/native plugin loading and worker isolation), `alpha2-host-worker` (worker processes: pipes, deadlines, reaping, idle pool), `alpha2-host-readers` (documents and fonts read in processes of their own), `alpha2-host-protocol` (wire framing and request types), and `alpha2-host-pipeline` (export, still, audio, and extraction pipelines).
- `alpha2-host` accesses FFmpeg through `alpha2-native` with no direct dependency on `alpha2-ffmpeg-bridge`.
- `alpha2-gpu`'s `validation_log` module is gated behind the opt-in `validation-log` feature (enabled only in workspace dev-dependencies); default builds enforce `forbid(unsafe_code)`.

## FFmpeg and the LGPL

Bundled archives ship FFmpeg 8 shared libraries built under LGPL 2.1 or later with GPL and nonfree components disabled. Because alpha2 links dynamically, users may replace the libraries with a compatible build of the same FFmpeg 8.1.x series and configuration (other series such as 8.0 can change struct layouts used by hardware paths). On macOS with library validation enabled, replaced libraries must be signed with the app's team identity ([`release/ffmpeg-lgpl/README.md`](https://github.com/alpha2-sh/alpha2/blob/main/release/ffmpeg-lgpl/README.md#signing-on-macos)).

Each archive's `compliance/` directory contains:

- `SOURCE.md`: FFmpeg source location and applied patches.
- `FFMPEG-RUNTIME.toml`: pinned FFmpeg version, source checksum, build configuration, library names, and checksums.
- FFmpeg build configuration report, `DYNAMIC-LIBRARIES.txt`, `TOOLCHAIN.txt`, and `THIRD_PARTY_NOTICES.md`.
- `DXC.toml` (Windows): DirectX Shader Compiler release, DLL checksums, and license texts.
