# Native archives and commands

alpha2's native programs come as archives on the [GitHub Releases page](https://github.com/alpha2-sh/alpha2/releases): `alpha2-host`, which renders and exports projects, and `alpha2`, a media command. Both use FFmpeg 8 to decode and encode. `@alpha2-sh/node` runs `alpha2-host` from an archive; other languages talk to it over its [stdio protocol](host-protocol.md).

## Archives

Each release has one archive per target, `alpha2-<version>-<target>-bundled.tar.gz` (`.zip` on Windows), `alpha2-<version>-schema.tar.gz` with the engine's JSON Schemas and the schema reference (the tree an archive holds in `share/alpha2/schema/`), and `checksums.sha256` with the SHA-256 of every archive. The targets are `linux-x64` and `linux-arm64` (glibc 2.35 or later; not musl), `macos-arm64` (macOS 11 or later; an x64 process under Rosetta uses it too) and `win-x64`.

An archive carries the LGPL FFmpeg shared libraries (`libavcodec`, `libavdevice`, `libavfilter`, `libavformat`, `libavutil`, `libswresample`, `libswscale`) and loads them from the archive: from `lib/` on Linux and macOS, from `bin/` beside the programs on Windows. To use a system FFmpeg 8 instead, build the host from source (`cargo install alpha2-host` with FFmpeg 8 development files).

An archive unpacks into one directory:

```
alpha2-<version>-<target>-bundled/
  bin/alpha2          the media command (alpha2.exe on Windows)
  bin/alpha2-host     the project renderer (alpha2-host.exe on Windows)
  bin/*.dll           the FFmpeg libraries and dxcompiler.dll (Windows)
  bin/*.pdb           debug symbols of both programs (Windows)
  lib/                the FFmpeg libraries (Linux and macOS)
  compliance/         FFmpeg runtime lock, build configuration, source location, notices
  licenses/           license texts of FFmpeg, the libraries it is built with, the Rust crates,
                      and on Windows the DirectX Shader Compiler
  share/alpha2/schema/  the engine's JSON Schemas and the schema reference (see schema/README.md)
  LICENSE.md
```

Keep `bin/` and `lib/` together when the archive is moved or packaged into an application: the programs find the libraries relative to themselves.

On macOS a browser download is quarantined, and as the archive is signed ad hoc and not notarized, the clients refuse its host (`HOST_QUARANTINED`) until `xattr -dr com.apple.quarantine <unpacked dir>` clears it. An archive downloaded with `curl -LO`, or fetched by `npx @alpha2-sh/node install` or `python -m alpha2 install`, is not quarantined.

Every archive (and every Python wheel) of a release has a build provenance attestation from the release workflow. Check a downloaded archive with the GitHub CLI before unpacking it:

```sh
gh attestation verify alpha2-<version>-<target>-bundled.tar.gz --repo alpha2-sh/alpha2
```

`checksums.sha256` comes from the same release as the archives, so it catches a damaged download but not a replaced one; the attestation, and the installers' pins below, do.

### Signing the macOS host into an application

The macOS archive is signed ad hoc and not notarized. An application that ships the host inside its own signed, notarized bundle signs it again with its own Developer ID Application identity; the archive needs no rebuild for that. [`scripts/sign-macos-host.sh`](https://github.com/alpha2-sh/alpha2/blob/main/scripts/sign-macos-host.sh) `<archive-root> <identity> [<entitlements>]` does it in this order and checks the result:

1. Every `lib/*.dylib`, then `bin/alpha2`, then `bin/alpha2-host`, each with `codesign --force --sign <identity> --options runtime --timestamp` (the hardened runtime and a secure timestamp, both of which notarization requires; an ad hoc identity, `-`, takes no timestamp). Only `bin/alpha2-host` takes the entitlements file.
2. `codesign --verify --deep --strict` on every file it signed.
3. `bin/alpha2-host serve` must answer a `capabilities` request, which proves the signed host loads its signed libraries.

Sign the enclosing application bundle after the script, as its own last step. Keep `bin/` and `lib/` together inside it (in `Contents/Resources` or `Contents/Helpers`, for example): the programs find the libraries at `@executable_path/../lib`.

Two entitlement sets are supported, as files in `release/macos/`:

- `library-validation.entitlements` (no entitlement, the same as passing none): library validation stays on, so the host loads only code signed by the application's own team. A replaced FFmpeg library must be signed again with that team, and Cisco's OpenH264, which Cisco signs with its own team, does not load; encode H.264 with the Mac's hardware encoder instead.
- `disable-library-validation.entitlements` (`com.apple.security.cs.disable-library-validation` on the host only): replaced libraries and Cisco's OpenH264 load. `bin/alpha2` keeps library validation.

Neither set needs the JIT or unsigned-executable-memory entitlements. After notarizing the application, `spctl --assess --type execute --verbose <application>` reports whether Gatekeeper accepts it, and the host's own `capabilities` run in the installed application shows that it starts there. Notarization and Gatekeeper's verdict depend on the application's team and Apple's service, so this repository does not test them. Which set a distribution offers is the integrator's choice; [FFmpeg and the LGPL](#ffmpeg-and-the-lgpl) states what each means for replacing the libraries.

There is no macOS x64 archive: an Intel Mac has no host.

### The host cache

`npx @alpha2-sh/node install` downloads the archive of the package's own version for the platform, checks it, and unpacks it into a cache that clients share. A client for another language that installs the host should use the same layout, so one download serves both:

- The cache is `ALPHA2_HOST_CACHE_DIR` when it is set; else `alpha2` in `$XDG_CACHE_HOME` (when it is an absolute path) or `~/.cache` on Linux, in `~/Library/Caches` on macOS, and in `%LOCALAPPDATA%` on Windows.
- Each archive is unpacked under its own name, `<cache>/alpha2-<version>-<target>-bundled/`, and appears there whole: it is unpacked beside it and renamed into place. A client looks for `bin/alpha2-host` of its own version.
- A forced reinstall renames the installed directory aside to `<name>.old-<random>` before the new one moves in, so a copy that is in use (a host from it is running) fails the install and stays whole; leftovers older than a day are removed by the next install.
- The archives come from `<base>/v<version>/<archive>` with `<base>` `https://github.com/alpha2-sh/alpha2/releases/download`, or `ALPHA2_HOST_DOWNLOAD_URL`, a mirror with the same layout. Downloads honour `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`.
- The published client packages pin the archives' SHA-256s: `@alpha2-sh/node` those of every target in `dist/host-archives.json`, an `alpha2` wheel that of its own target in `alpha2/_host_archives.json`, both as `{"version": "<version>", "archives": {"<target>": "<sha256>"}}`. With a pin for its version and target, an installer checks the download against it and does not fetch `checksums.sha256`, from GitHub or a mirror; without one (a source checkout), it checks against `<base>/v<version>/checksums.sha256`. Both report which (`verifiedBy` / `verified_by`: `release-pin` or `checksums`).

## `alpha2-host`

`alpha2-host` renders a project on the GPU, or on the CPU where there is no GPU, and encodes it to MP4, MOV, Matroska or WebM, or writes its sound alone to one of those or to WAVE. Run it without arguments to print every flag.

- `alpha2-host export` exports one project and prints the result as JSON on standard output; progress goes to standard error.

  ```sh
  alpha2-host export --project project.json --asset image-1=image.png --out tutorial.mp4
  ```

  Each `--asset <source-id>=<path>` gives the file of one source of the project, or an `https:` URL it is read from by range when the host is started with `--media-origins` listing its origin (below). The output must not exist yet unless `--overwrite` is given, which replaces a regular file there: the export writes `<stem>.a2partial.<ext>` beside it and moves that into place when it is finished, replacing a file only with `--overwrite`; a finished file that cannot be moved there is kept beside it as `<stem>.a2kept.<ext>`. `--start-ticks` and `--end-ticks` choose the range (the whole timeline by default), `--frame-rate <num>/<den>` the output rate (the project's by default), the output's extension (`.mp4`, `.mov`, `.mkv`, `.webm`) or `--container` the container, `--video-codec` and `--audio-codec` the codecs (the container's by default: H.264 and AAC, or VP9 and Opus for WebM), `--video-quality` a level (`very-low`, `low`, `medium`, `high`, `very-high`) or a bitrate in bits per second, and `--no-audio` leaves the audio out. The other flags set the [export request](host-protocol.md#export) field of the same meaning: `--proxy <source-id>=<path>` `proxies`, `--frames <source-id>=<path>,...` `frames` (an empty path for a gap), `--media` `media`, `--font` `fonts`, `--effect-asset <resource-id>=<path>` `effectAssets`, `--alpha` `alpha`, `--bit-depth` `bitDepth`, `--input-policy` `inputPolicy`, `--strategy` `strategy`, `--video-quantizer` the `quantizer` of `videoQuality` (with a bitrate as `--video-quality`), `--audio-quality` `audioQuality`, `--loudness-target` and `--true-peak-ceiling` `loudness`, `--render-cache`, `--render-cache-quota` and `--render-cache-backlog` `renderCache`, and `--remote-content-hash` `remoteContentHash`.
- `--no-video` writes the mix alone and opens no renderer or GPU device, so it runs on a machine without a GPU. The output is then an MP4 (`.mp4`, or `.m4a`, whose major brand is `M4A`), MOV, Matroska or WebM file with one audio stream, or a WAVE file (`.wav`) of 32-bit float PCM, or with `--audio-codec pcm-s24` or `pcm-s16` of integer PCM (rounded to the nearest integer, a tie to the even one, clipped, not dithered). `--stem track:<id>=<path>` or `--stem bus:<id>=<path>`, with or without `--no-video` and up to 32 times, also writes that track's or bus's signal over the same range as an audio file of its own, in the container its extension names; `:pre` after the id (`bus:music:pre=music.wav`) reads it before its fader and pan. A stem is taken before the master: it carries no master effects, loudness normalization or limiter.

  ```sh
  alpha2-host export --project project.json --asset voice=voice.wav --asset music=music.flac \
    --no-video --out mix.wav --stem bus:music=music-stem.wav
  ```
- `alpha2-host conform` checks a project's media without rendering: it prints what each source would read and what is missing or unusable, and exits with status 1 when something blocks the export. `--proxy`, `--purpose` and `--remote-content-hash` set the [`conform` request](host-protocol.md#conform)'s `proxies`, `purpose` and `remoteContentHash`.
- The project (`--project`), effects (`--effects`) and `.cube` LUT files are read as UTF-8, with or without a byte order mark, or as UTF-16 when they start with its byte order mark (what Windows PowerShell 5.1's `Out-File` writes). A file in a legacy code page fails with `INVALID_INPUT` naming the file and the first byte that is not UTF-8; a project file that cannot be read fails with `IO_ERROR` naming it. `python -m alpha2` and the editor read project and caption files by the same rule.
- `alpha2-host probe-gpu-encode [<width> [<height>]]` reports whether the GPU-resident encode path opens and encodes a test frame at that size (1920x1080 by default; on Windows, on every adapter). It is a diagnostic for support cases.
- `alpha2-host serve` reads requests on standard input and answers on standard output in length-prefixed frames, each a JSON header and binary attachments: the [host protocol](host-protocol.md). On Linux with glibc it caps the C allocator at two arenas unless `MALLOC_ARENA_MAX` is set, since glibc's per-thread arenas grow a long-lived process that starts threads for every request. The CPU renderer keeps frame buffers between the frames of a request and frees them when the request ends.

### GPU or CPU rendering

`alpha2-host` chooses its renderer once: `export` when it starts, from `--renderer <mode>`, and `serve` at the first request that needs a device, from `ALPHA2_RENDERER` (the Node and Python clients' `renderer` option):

- `auto` (the default) renders on a hardware GPU when the machine has one, and otherwise on the CPU. It never takes a software GPU adapter (lavapipe, llvmpipe, WARP, SwiftShader), which draws the same pictures many times slower.
- `cpu` renders on the CPU and opens no graphics driver at all: a CPU-only server, a container or a serverless function needs nothing but the host archive.
- `gpu` renders on a hardware GPU adapter. When no hardware adapter renders, the host does not start: it fails with `GPU_INIT_FAILED`, a permanent failure (class `INVALID_INPUT`), whose message lists every adapter it saw with its backend and whether it is a software adapter, and names the two remedies, `--renderer cpu` or a pin; `details.adapterChoice` carries the same records as `capabilities.adapters`. A software adapter renders under `gpu` only when `ALPHA2_GPU_ADAPTER` pins it (by name or number, as below), and every result and `capabilities.gpu` then say `softwareAdapter: true`.

The CPU renderer draws the same render graph as the GPU, pass for pass, and its pictures are the same bytes on every machine and for any number of threads. It draws every built-in effect and transition; an effect defined as WGSL in the export request needs a GPU, and an export that uses one on a CPU host fails with `EFFECT_ERROR` before any output is written (render it with `--renderer gpu`). It decodes video in software and feeds the encoders that take frames in memory, so H.264 needs an H.264 encoder that does (OpenH264 below, NVENC, or `libx264` from a system FFmpeg). `ALPHA2_RENDER_THREADS` sets its threads; it takes every thread the process may run on by default.

Every result says which renderer drew it: `renderer` (`gpu` or `cpu`), `rendererReason` (why `auto` chose the CPU), `softwareAdapter` (whether the adapter rasterizes in software), and on the CPU `rendererThreads` and, in `performance`, `cpuRenderMs`. `capabilities` reports `renderer.gpu`, `renderer.cpu` and `effects.runtime` in `features`.

### Which GPU adapter

On a machine with several GPUs, `alpha2-host` chooses the adapter it renders on once, with its renderer (when `export` starts, at the first request of `serve` that needs a device), by `ALPHA2_GPU_ADAPTER`:

- `auto` (the default) ranks the hardware adapters that render by how many codecs each encodes on the GPU (H.264, HEVC, AV1), then by whether it decodes on the GPU when the decode mode allows it, then by the high-performance order (a discrete GPU before an integrated one). On a laptop whose discrete GPU has no video encoder, the integrated GPU renders, so H.264 and HEVC exports stay on the GPU. The rule is the same on every OS and does not change with the decode mode.
- `performance` takes the first hardware adapter in the high-performance order, whatever it encodes or decodes.
- A number takes the adapter at that position of the backend's enumeration (DX12 on Windows, Vulkan on Linux), and any other text the first adapter whose name contains it, ignoring case. A setting that names no adapter refuses to start with `INVALID_INPUT` listing the adapters.

Software adapters come last unless named. `capabilities` reports the choice as `adapters`: the policy, the chosen adapter's index, the reason (`most-gpu-encoders`, `decodes`, `high-performance-order`, `performance-policy`, `pinned`, `only-adapter` or `no-shared-device`, and in the details of a `gpu` host that does not start, `no-hardware-adapter`), a sentence naming the chosen adapter and the runner-up, and every candidate with what it renders, decodes and encodes on the GPU, or why not. A failure report carries the same object as `environment.adapterChoice`, and the host's start line on standard error states it.

### GPU containers

A container sees the GPU only through the driver files its runtime mounts. With the NVIDIA Container Toolkit:

- `NVIDIA_DRIVER_CAPABILITIES` must include `graphics` (the Vulkan and EGL driver), `video` (NVENC and NVDEC) and `compute`; the toolkit's default, `utility,compute`, mounts neither the Vulkan driver nor the video encoder. `NVIDIA_DRIVER_CAPABILITIES=all` includes them.
- The Vulkan loader finds the driver through its ICD manifest, `/usr/share/vulkan/icd.d/nvidia_icd.json` (or `/etc/vulkan/icd.d/`), which names `libGLX_nvidia.so.0`; GL and EGL find it through the glvnd vendor file `/usr/share/glvnd/egl_vendor.d/10_nvidia.json`, which names `libEGL_nvidia.so.0`. An image built on a base without the driver packages may lack both files; the toolkit mounts the libraries, not always the manifests, so the image adds them. Without them the only adapters left are Mesa's software ones (lavapipe, llvmpipe).
- Check the result before sending work: `capabilities.adapters.candidates` lists every adapter the host saw with `software` and `renders`, `capabilities.gpu.adapter` and `softwareAdapter` name the one it renders on, and the host's start line on standard error (`alpha2-host GPU: <adapter> (<backend>), ...`) says the same. `--renderer gpu` (`ALPHA2_RENDERER=gpu`) on a container that sees only software adapters fails at start with `GPU_INIT_FAILED` listing them, where `auto` would render on the CPU.

### Hardware decoding and encoding

`alpha2-host` decodes video in one of three modes, chosen when it starts: `software` decodes every frame on the CPU; `auto` decodes on the GPU where the device and the stream allow it and on the CPU otherwise; `hardware-required` fails instead of decoding a frame on the CPU. The default is `auto`. `export` and `conform` take `--video-decode <mode>`, and without it, like `serve`, read `ALPHA2_VIDEO_DECODE`; `@alpha2-sh/node` takes the `videoDecode` option.

A source with alpha decodes in hardware wherever that loses nothing a software decode keeps. VP9 with alpha (WebM's `alpha_mode` 1) decodes its colour like any VP9 stream, in hardware where the device decodes VP9, and the alpha stream its blocks carry on the CPU beside it with FFmpeg's own `vp9`; `hardware-required` refuses such a source, since its alpha plane decodes on the CPU. HEVC with an auxiliary alpha layer decodes its base layer opaque in hardware and in software alike, except on VideoToolbox, which returns that base layer range-converted and so leaves it to software; the export's `decodeDiagnostics` reports the alpha dropped. A format whose own planes carry alpha (ProRes 4444, QuickTime Animation, PNG) decodes in software. A source refused a hardware session for its alpha in either case is counted under `alphaChannel` in `performance.hardwareFallbackReasons`.

An export hands its frames to the encoder either by reading them back from the GPU or, where the host has a GPU-resident encode path that takes the codec and the output size, without leaving the GPU. The `capabilities` request reports the decode mode and the hardware decoders (`decode`), and the encoders and the GPU-resident path (`encode`); every export result reports the decode mode it ran (`videoDecodeMode`) and how its frames reached the encoder (`videoPipeline`: `readback`, `gpu-resident` or `packet-copy`).

### Which decoders a source may use

A source opens only with the containers alpha2 reads (MP4 and MOV, Matroska and WebM, MPEG-TS, AVI, MP3, AAC, WAV, FLAC, Ogg, PNG, JPEG, WebP and GIF) and decodes only with a fixed list of FFmpeg decoders: the codecs alpha2 documents and tests and mainstream production codecs (H.264, HEVC, VP8, VP9, AV1, MPEG-4 Part 2, MPEG-1 and 2, ProRes, DNxHD and DNxHR, FFV1, v210, Motion JPEG, QuickTime Animation, uncompressed video, PNG, WebP, GIF; AAC, MP3, MP2, Opus, Vorbis, FLAC, ALAC, AC-3, E-AC-3, DTS and uncompressed PCM). Reading a file's stream information opens only those decoders too. A video stream of another codec conforms as `unsupported` with a reason naming its decoder, and an audio track of another codec is left out like one the runtime cannot decode. The `capabilities` request lists the decoders in `decode.sourceDecoders`. An integrator who decodes only trusted files and needs another codec starts the host with `--allow-every-decoder` (`serve`, `export` and `conform`), which lets every decoder of the linked FFmpeg run, and `decode.everyDecoder` then says `true`; no request can set it. The list bounds decoders, not FFmpeg's parsers, which the demuxers run by codec.

### Remote media

`alpha2-host serve`, `export` and `conform` read an `https:` URL in a request's `assets` or `resources` (`--asset`, `--resource` on the command line) by byte range, without downloading the file first, only from the origins `--media-origins https://host[:port],...` lists; the default `none` reads no URL. `--media-private-addresses allow` lets it connect to loopback, private and link-local addresses, which it refuses by default. The server must answer ranges (`206` with a numeric total) and name a strong `ETag` or a `Last-Modified`, which the host sends back with every later range so that a file that changes during a request fails it (`MEDIA_CHANGED`) instead of mixing its versions. Signed object-store URLs work as they are: the query is sent and never shown in a message. `@alpha2-sh/node` (`remoteMedia: { origins, privateAddresses }`) and the Python client (`remote_media={"origins": [...], "private_addresses": ...}`) pass these flags to every host they start. The [host protocol](host-protocol.md#remote-media) has the rules, timeouts and error codes.

### Decoder sessions

An export keeps one video decoder session open for each video it reads at once: each clip's own video, each media node of its compositions that reads one, and each of these once more for every time offset node it is read through, counted over the exported range, and never fewer than 8. A session holds decoded frames outside every other budget, so their number is also held to the decoder session budget (`memory.decoderSessionBytes` in the request, else `ALPHA2_DECODER_SESSION_BYTES`, else 4 GiB, which a machine or container with less memory shrinks, scaled by `memory.scale`) over an estimate of one session of the largest video: one decoded picture in the decoder's own format (a 10-bit stream counts twice an 8-bit one) times two per decoder thread plus four. A session whose estimate is more than the budget runs with fewer decoder threads, down to one. At most 32 are open. `ALPHA2_DECODER_SESSIONS` sets the number instead, from 1 to 32. A session closes once the timeline reads its video no more.

A time offset node makes every video its input reads one more read, with a session of its own. An echo of four earlier frames over one 1080p H.264 clip held five sessions where the clip alone held one; on a workstation with a discrete GPU its 300-frame export took 2.4 s against 1.2 s, waited 0.65 s for decoded frames against 0.02 s, and peaked at 425 MiB of memory against 378 MiB (on the CPU renderer, 16 s against 5.6 s and 525 MiB against 298 MiB).

With fewer sessions than videos read at once, the videos take turns: when a session is needed, the one whose video is read next the latest is closed, and reopened (decoding again from the keyframe before its time) when its turn comes. The frames are the same; the export is slower. The result reports `performance.decoderSessions`, `decoderSessionLimit` (`workload`, `memory`, `override` or `cap`), `decoderSessionPeak` and `decoderSessionReopens`, and, when sessions ran short, a `decoderSessionsShort` entry in `decodeDiagnostics`.

### Encoders

The pinned FFmpeg runtime encodes on the CPU with `libvpx-vp9` (VP9), `libsvtav1` (AV1), `mpeg4` (MPEG-4 Part 2), `prores_ks` (ProRes), `aac` and `libopus` (Opus), so a host without a GPU encoder still writes VP9 or AV1 in MP4, Matroska or WebM, and ProRes in MOV. VP9 and AV1 run at one fixed speed setting each, so the quality level chooses only the rate; software AV1 is slow at 4K.

The runtime is LGPL and has no software H.264 encoder of its own. H.264 (the default codec of MP4, MOV and Matroska) and HEVC come from:

- Linux: Vulkan Video (`h264_vulkan`, `hevc_vulkan`), on the GPU-resident path only, and NVENC (`h264_nvenc`, `hevc_nvenc`, `av1_nvenc`) on NVIDIA GPUs that have an encoder, with driver 530.41.03 or newer. NVENC is offered only after it has encoded a test frame on the machine, so an NVIDIA GPU without an encoder (A100, H100) or a container without the driver's `video` capability gets a clear refusal instead of a failed export.
- macOS: VideoToolbox, the Mac's hardware encoder.
- Windows: Media Foundation's `h264_mf`, which is a software transform unless `ALPHA2_VIDEO_ENCODER_HYBRID=hardware` asks for the hardware one, D3D12 Video on the GPU-resident path, and NVENC (driver 531.61 or newer).
- Everywhere: OpenH264, when it is installed (below).

The order is hardware encoders first, then `libx264` (from a system FFmpeg a source build links), then OpenH264. When no encoder takes the export's frames, the export fails with `INVALID_INPUT` naming why the GPU-resident path was not taken, what the runtime offers, whether OpenH264 is installed, and the ways out. `capabilities` reports the same before any export: `encode.h264.status` is `available`, `gpu-only` (only the GPU-resident path encodes H.264, so an export it declines fails) or `unavailable`, with `reason` and `remedy`. A pinned encoder that takes GPU frames only (`--video-encoder h264_vulkan` on Linux, `h264_d3d12va` on Windows) needs the GPU-resident path: without its shared device the export fails with `GPU_OUTPUT_UNAVAILABLE` naming the device that was not made and why, the reason the host's start line on standard error also gives.

### OpenH264 (software H.264)

On a machine without an H.264 encoder (CPU-only servers, serverless, arm64 servers, NVIDIA datacenter GPUs), install Cisco's OpenH264 library. It is opt-in, and it is never part of anything alpha2 publishes: the user downloads it from Cisco, which is what Cisco's patent licence for its binary requires.

```sh
python -m alpha2 install --openh264      # or: npx @alpha2-sh/node install --openh264
```

- The command downloads Cisco's OpenH264 2.7.0 for the platform from `https://ciscobinary.openh264.org` (or `ALPHA2_OPENH264_DOWNLOAD_URL`), checks the SHA-256 of the download and of the library against the pins in `release/openh264/manifest.toml`, and unpacks it into the host cache as `<cache>/openh264-<version>-<target>/<library>`. It prints the notice "OpenH264 Video Codec provided by Cisco Systems, Inc.".
- `alpha2-host` loads it at run time, and looks, in order, at `ALPHA2_OPENH264_LIBRARY` (a path; its SHA-256 must be Cisco's unless `ALPHA2_OPENH264_UNVERIFIED=1`, for a distro package that fetched Cisco's binary itself; on macOS a library downloaded with a browser is quarantined, and Gatekeeper refuses to load it until `xattr -d com.apple.quarantine <library>` removes the attribute), the cache, and a system package, reported as provider `system`: the loader's `libopenh264.so.8` on Linux, and on macOS only Homebrew's and MacPorts' `libopenh264.8.dylib` by absolute path (`/opt/homebrew/lib`, `/usr/local/lib`, `/opt/local/lib`), never one in the working directory. A library that is not hash-verified must report the 2.6 or 2.7 API. `ALPHA2_OPENH264=0` turns it off.
- It is the encoder `openh264` (`--video-encoder openh264` pins it), distinct from FFmpeg's `libopenh264`. It encodes 8-bit 4:2:0 High profile with CABAC, a keyframe every two seconds, and a quality level as a constant QP. Its slice and thread count follow the frame height alone, so an export is the same bytes on every machine.
- `capabilities` lists it in `encode.video` with `provider`, `version`, `library` and `notice`, and reports `encode.openh264` (`available`, `not-installed`, `disabled` or `unusable`, with `reason` and `remedy`). An export that used it reports `videoEncoderLibrary`.
- The library needs `libstdc++.so.6`; on an image without it (distroless, musl) the host says it was found but is not loadable, with the loader's message.

In a container image, the image build runs the install, which is the download Cisco's terms ask for. It goes into the build user's cache, so run the host as the same user or set `ALPHA2_HOST_CACHE_DIR` for both. Do not copy the library into an image you publish.

```dockerfile
RUN pip install alpha2
RUN python -m alpha2 install --openh264
```

Cisco's binary is under Cisco's own licence, reproduced in `THIRD_PARTY_NOTICES.md`.

## `alpha2`

`alpha2` works on one media file at a time. Run it without arguments to print every command.

| Command | What it does |
| --- | --- |
| `alpha2 probe <media>` | Prints the container, its duration and its streams (codec, size, frame rate, color). |
| `alpha2 decode <media>` | Decodes every video frame and prints each one's time, size and pixel format. |
| `alpha2 decode-audio <media>` | Decodes the audio at 48 kHz and prints how many sample frames it holds. |
| `alpha2 render <media> <out.png>` | Writes the first video frame as PNG. |
| `alpha2 thumbnail <media> <out.png> [--auto \| --at <seconds>]` | Writes one frame as PNG: the frame at a time on the source's own timeline, or by default (`--auto`) the sharpest of nine frames spread over the video that is neither black nor white. |
| `alpha2 transcode <media> <out.mp4\|.mov\|.mkv\|.webm> [--proxy half\|quarter] [--video-codec <id>]` | Encodes the video again at its own size, or at half or a quarter of it for a proxy, into the container the output's extension names. Without `--video-codec` it uses the container's default codec (H.264, or VP9 for WebM) when the runtime has an encoder for it that takes frames from memory, and otherwise another codec the runtime encodes that the container offers; it prints which. |
| `alpha2 export-audio <media> <out.wav>` | Decodes the audio, resampled to 48 kHz, into a WAV file that starts at the source's time zero. |
| `alpha2 waveform <media> [bucket-ms] [levels]` | Prints a waveform summary as JSON: the minimum, maximum and RMS of each bucket of samples (10 ms by default), at that size and at coarser levels each four times the last (6 levels by default). |

The commands that decode take `--decode-policy strict|tolerant`: `strict` fails at the first damaged input, `tolerant` skips damaged input and reports what it skipped when it ends. Without the flag the policy is `ALPHA2_DECODE_POLICY`, else `strict`.

Three more commands are diagnostics for support cases: `alpha2 probe-encoders [width] [height]` reports what every video encoder of the runtime declares and whether it opens and encodes a frame at that size (1920x1080 by default), on Linux `alpha2 probe-hwdecode <media> [frame-limit]` decodes up to that many frames (120 by default) with Vulkan Video and reports what it did, and `alpha2 features` lists the optional features the binary was built with (`hwdecode`, `hwencode`, `timeline`, `cpal-host`), one per line.

## Installing from crates.io

`cargo install alpha2-host` (or `alpha2-native`, which installs `alpha2`) builds the programs against the FFmpeg on the machine that installs them, and the programs load that FFmpeg when they run:

- The build finds FFmpeg with pkg-config; `FFMPEG_PKG_CONFIG_PATH` names the `lib/pkgconfig` directory of another FFmpeg. On Windows it needs `FFMPEG_LIBS_DIR` and `FFMPEG_INCLUDE_DIR`, and `FFMPEG_LINK_MODE=dynamic`: without it the build links those libraries statically.
- The FFmpeg must be version 8 (libavutil 60, libavcodec 62).
- The programs link FFmpeg's shared libraries. On Linux the system loader must find them, on macOS they are found where pkg-config said they were, and on Windows their DLLs must be on `PATH`.
- On Windows `alpha2-host` compiles its DX12 shaders with DXC and refuses to start without it: `ALPHA2_DXC_PATH` names a `dxcompiler.dll`, else it loads the one beside `alpha2-host.exe`, as an archive ships it.

The archives are the way to get the programs with the FFmpeg runtime alpha2 is released with.

### Native crate layout

- Host support logic is split into four acyclic crates: `alpha2-host-media` (media probing, encode/decode glue, remote range reader), `alpha2-host-plugins` (wasm and native plugin loading and worker isolation), `alpha2-host-protocol` (wire framing and request types), and `alpha2-host-pipeline` (export, still, audio and extraction pipelines).
- `alpha2-host` accesses FFmpeg through `alpha2-native` and has no direct dependency on `alpha2-ffmpeg-bridge`.
- `alpha2-gpu`'s `validation_log` module is gated behind the opt-in `validation-log` feature (enabled only in workspace dev-dependencies); default builds enforce `forbid(unsafe_code)`.

## FFmpeg and the LGPL

The FFmpeg in the archives is FFmpeg 8 built as shared libraries under the LGPL 2.1 or later, with its GPL and nonfree components disabled. alpha2 links it dynamically, and the libraries of a `bundled` archive can be replaced with a build of the same FFmpeg release series (8.1.x) and the same configuration. In a macOS application that signs the host with library validation on, a replaced library loads only once it is signed with the same identity as the host, which means signing the application again ([`release/ffmpeg-lgpl/README.md`](https://github.com/alpha2-sh/alpha2/blob/main/release/ffmpeg-lgpl/README.md#signing-on-macos)). Another series, FFmpeg 8.0 among them, can change the layout of structures the hardware paths read while keeping the same library names.

Each archive's `compliance/` directory holds:

- `SOURCE.md`: where to get the corresponding FFmpeg source and the patches applied to it.
- `FFMPEG-RUNTIME.toml`: the lock file of the FFmpeg runtime the archive was built with (version, source checksum, build configuration, library names, checksums).
- the FFmpeg build's configuration report, the dynamic libraries each program links (`DYNAMIC-LIBRARIES.txt`), the Rust toolchain (`TOOLCHAIN.txt`), and alpha2's third-party notices (`THIRD_PARTY_NOTICES.md`).
- `DXC.toml` (Windows): the DirectX Shader Compiler release `dxcompiler.dll` comes from, with the checksums of the DLL and its license texts.
