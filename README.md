# α2

alpha2 is a portable, general-purpose media engine for WebAssembly and native. It renders a timeline project (sources, video, audio and caption tracks, clips, effects and transitions) on the GPU, or on the CPU where there is none, for preview and for export.

Every target runs the same rendering code, so a project renders the same in a browser preview, in a server export and in a Rust program.

## Packages

| You are building | Use |
| --- | --- |
| A browser app that previews and exports, decoding and encoding the media itself | [`alpha2`](packages/js/alpha2/README.md) (npm) |
| A browser editor: documents, commands, undo, and a preview and export bridge | [`@alpha2-sh/editor`](packages/js/editor/README.md) (npm) |
| A React canvas over the `alpha2` browser player | [`@alpha2-sh/react`](packages/js/react/README.md) (npm) |
| MP4, MOV, MKV, WebM or WAV export from Node.js or Electron | [`@alpha2-sh/node`](packages/js/node/README.md) (npm) and `alpha2-host` |
| MP4, MOV, MKV, WebM or WAV export from any other language | `alpha2-host serve` and its [stdio protocol](docs/host-protocol.md) |
| Building, validating and exporting projects from Python | [`alpha2`](packages/python/alpha2/README.md) (PyPI) and `alpha2-host` |
| A Rust program | [`alpha2`](crates/alpha2/README.md) (crate) |
| An iOS or Android app (preview) | the mobile library, from the GitHub release or built from source: [Android](packages/android/README.md) (AAR), [Swift](packages/swift/README.md) (Swift package), each also built with extractor plugins; not in a registry |

## Quick start

Each example renders the same project, one second of one image at 1280x720 and 30 fps. Times are in ticks, 120,000 to the second; the format is [`schema/project.v1.schema.json`](schema/project.v1.schema.json), and [`schema/reference/`](schema/reference/README.md) is the same document, the compose spec and the built-in effects written to be read, by a person or a model, a definition at a time. [`docs/diagnostics.md`](docs/diagnostics.md) describes `diagnose`, which answers every problem of a project or a compose spec at once, with its place and what to write instead.

```json
{
  "schema_version": 1,
  "id": "tutorial-project",
  "name": "Tutorial project",
  "settings": {
    "width": 1280,
    "height": 720,
    "frame_rate": { "num": 30, "den": 1 },
    "sample_rate": 48000
  },
  "sources": [{ "id": "image-1", "locator": "asset://image-1", "kind": "image" }],
  "timeline": {
    "tracks": [
      {
        "id": "video-1",
        "name": "Main video",
        "kind": "video",
        "clips": [
          {
            "id": "clip-1",
            "source_id": "image-1",
            "timeline_range": { "start": 0, "end": 120000 },
            "source_range": { "start": 0, "end": 120000 }
          }
        ],
        "transitions": []
      }
    ]
  }
}
```

### Browser

`npm install alpha2`. The application decodes its media and uploads the pixels; the engine draws the frame on a canvas.

```js
import init, { WebEffectRegistry } from "alpha2/wasm";

await init();
const engine = await WebEffectRegistry.createForHtmlCanvas(document.querySelector("canvas"));
engine.loadProject(JSON.stringify(project));
// Source `image-1`: opaque white, premultiplied sRGB RGBA8.
engine.uploadRgbaImage("image-1", 1280, 720, new Uint8Array(1280 * 720 * 4).fill(255));
engine.renderAt(0n); // draws the frame at time 0
```

### Native

Native export runs `alpha2-host` (GPU or CPU rendering, FFmpeg 8 decode/encode: MP4 H.264/AAC by default, plus MOV, MKV, WebM with VP9/AV1/Opus, or audio-only including WAV). Get it one of four ways:

- **Node.js cache**: `npx @alpha2-sh/node install` fetches the version-pinned archive and verifies its SHA-256 checksum.
- **Release archive**: download `alpha2-<version>-<target>-bundled` (includes FFmpeg) from the [Releases page](https://github.com/alpha2-sh/alpha2/releases). Verify provenance with `gh attestation verify <archive> --repo alpha2-sh/alpha2`. On macOS, clear browser quarantine with `xattr -dr com.apple.quarantine <unpacked dir>` or download with `curl -LO`.
- **Build archive from source** (on the target platform; Git Bash on Windows) into `target/alpha2-native-release/archives/`:

  ```sh
  git clone https://github.com/alpha2-sh/alpha2.git
  cd alpha2
  scripts/build-native-release.sh bundled
  ```

- **Cargo**: `cargo install alpha2-host` builds against a system FFmpeg 8.1 or a later 8.x release.

Then export from the command line:

```sh
alpha2-host export --project project.json --asset image-1=image.png --out tutorial.mp4
```

or from Node.js (`npm install @alpha2-sh/node`, then `npx @alpha2-sh/node install`):

```js
import { readFile } from "node:fs/promises";
import { exportProject } from "@alpha2-sh/node";

const project = JSON.parse(await readFile("project.json", "utf8"));
await exportProject(
  {
    project,
    assets: { "image-1": "image.png" },
    startTicks: 0,
    endTicks: 120_000, // one second
    frameRate: { num: 30, den: 1 },
    output: "tutorial.mp4",
  },
  // finds the host in the cache; { hostPath } names an unpacked archive's bin/alpha2-host instead
);
```

Each `--asset` gives the file of the project source with that id. [`docs/native.md`](docs/native.md) covers the archives, every `alpha2-host` command and `alpha2`, the archives' second program, which probes, transcodes and thumbnails media files.

### Rust

`cargo add alpha2`. The program lends the engine its decoded frames and takes back rendered frames and YUV planes; [`crates/alpha2`](crates/alpha2/README.md) has the whole example.

## Platform support

| Platform | GPU | Hardware decode and encode | Archive |
| --- | --- | --- | --- |
| Browser | WebGPU; WebGL2 when drawing on a canvas without WebGPU | by the application | none |
| Linux x64, arm64 (glibc 2.35 or later; not musl) | Vulkan | Vulkan Video | `linux-x64`, `linux-arm64` |
| macOS (Apple silicon; x64 under Rosetta uses the arm64 host) | Metal | VideoToolbox | `macos-arm64` |
| Windows x64 | Direct3D 12 | D3D12VA | `win-x64` |
| Windows on ARM | not supported | | none |
| iOS 17 or later (preview) | Metal | VideoToolbox | `alpha2-swift-<version>.zip`, `Alpha2FFI-<version>.xcframework.zip`; with plugins `alpha2-swift-<version>-plugins.zip`, `Alpha2FFI-<version>-plugins.xcframework.zip` |
| Android API 29 or later (preview) | Vulkan | MediaCodec | `alpha2-android-<version>.aar`; with plugins `alpha2-android-<version>-plugins.aar` |

Native exports encode on the GPU wherever the device and codec allow it. Hardware decoding is on by default (`--video-decode software` on `alpha2-host export`, `videoDecode: "software"` in `@alpha2-sh/node` turn it off).

- **Browsers**: Chrome 96, Firefox 89 or Safari 26, or later. Audio preview needs a cross-origin isolated page (`Cross-Origin-Opener-Policy: same-origin`, `Cross-Origin-Embedder-Policy: require-corp`). Serve `.wasm` files as `application/wasm`.
- **Windows N/KN** without the Media Feature Pack and **Windows Server** without Media Foundation have no default software H.264: install OpenH264 (`install --openh264`) or use a D3D12/NVENC GPU.
- **Node.js**: 22.21 or a later 22, or 24.5 or later.
- **Python**: 3.11.4 or later.
- **React**: `@alpha2-sh/react` needs React 18 or later, `@alpha2-sh/editor/react` React 19.3 or a later 19.
- **Rust**: 1.99 or later.

## Documentation

| Guide | Covers |
| --- | --- |
| [Keyframes and curves](docs/animation.md) | Animation modes, interpolation curves, motion paths, time curves, and motion blur (`settings.shutter`) |
| [Layout generators](docs/layout.md) | CSS flexbox/grid layout trees, text fitting/clamping, text animators, images, and `measureLayout` |
| [Recipes](docs/recipes/README.md) | Multi-node looks built from built-in effects, masks, transitions, and text animators |
| [Runtime effects](docs/runtime-effects.md) | Custom WGSL effects, transitions, and generators registered at runtime |
| [Diagnostics](docs/diagnostics.md) | `diagnose` report schema, error/warning codes, fixes, and plain-text output |
| [Native host and CLI](docs/native.md) | Release archives, `alpha2-host` commands, `alpha2` media CLI, and FFmpeg/OpenH264 runtime |
| [Host protocol](docs/host-protocol.md) | `alpha2-host serve` stdio JSON protocol, operations, and error codes |
| [Media facts](docs/media-facts.md) | How the length, size, color, sound and default track of a source file are measured |
| [Mobile libraries](docs/mobile.md) | Shared iOS and Android API for export, still rendering, and preview |
| [Plugin ABI](docs/plugin-abi.md) | Plugin manifests, C/Wasm ABI, host functions, and resource slots |
| [Security](docs/security.md) | Threat model, SSRF rules, path/process containment, and cache permissions |
| [Development](docs/development.md) | Building from source, running tests, and contributor workflow |
| [Schemas](schema/README.md) | JSON Schemas, catalogs, and the Markdown [schema reference](schema/reference/README.md) |

## Security

[`docs/security.md`](docs/security.md) describes what alpha2 treats as hostile input, what it bounds, and how to run it for untrusted work. [SECURITY.md](SECURITY.md) says how to report a vulnerability.

## License

alpha2 is available under the [MIT License](LICENSE.md), copyright Alpha2 contributors. Third-party components are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
