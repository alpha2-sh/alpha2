# alpha2 for Swift (preview)

The alpha2 media engine as a Swift package for iOS: export a timeline project to video or audio, render stills, and play a live preview into a `CAMetalLayer`, using VideoToolbox and AudioToolbox for decoding and encoding and Metal (or the CPU renderer) for drawing. Swift bindings are generated from `alpha2-mobile` via UniFFI in module `Alpha2` over a static XCFramework (`Alpha2FFI`).

Mobile is a preview in this release and is not published to a package registry; take the archive from a GitHub release or build from source. APIs, result shapes, and error codes may change between releases. See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for the shared contract and [alpha2 for Android](https://github.com/alpha2-sh/alpha2/blob/main/packages/android/README.md) for Android.

## Install

Each [GitHub release](https://github.com/alpha2-sh/alpha2/releases) publishes `alpha2-swift-<version>.zip` (full local Swift package) and `Alpha2FFI-<version>.xcframework.zip` with its `.checksum`, plus `-plugins` variants built with `--plugins` for bundled wasm and statically linked first-party plugins. Verify against `checksums.sha256` and the build provenance attestation:

```sh
grep -F alpha2-swift-<version>.zip checksums.sha256 | shasum -a 256 -c
gh attestation verify alpha2-swift-<version>.zip --repo alpha2-sh/alpha2
```

Unzip `alpha2-swift-<version>.zip` and add it as a local package in Xcode or `Package.swift`:

```swift
dependencies: [.package(path: "../alpha2/packages/swift")]
```

- Requires iOS 17 or later (simulator slice is `arm64` only).
- Each framework slice includes `PrivacyInfo.xcprivacy`, `LICENSE.md`, `THIRD_PARTY_NOTICES.md`, and Rust crate licenses (when built with `ALPHA2_NOTICES`).
- Compose is built in. Plugins (`Plugin.load(manifestPath:sha256:supplied:)`, `Plugin.loadBundled(manifestPath:sha256:nativeDir:supplied:)`, `extractPlugin(request:plugin:progress:)`, `processPlugin(request:plugin:progress:)`) require the `-plugins` build, which statically links and registers the eight pure-Rust first-party plugins on CPU (`alpha2.transcribe` is not bundled). Inspect `plugin.selectedArtifact()` (`target`, `kind`) to confirm `"staticlib"` rather than `"wasm"`, and see [Derived media and bundled plugins](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md#derived-media-and-bundled-plugins). For security-scoped document-picker URLs in `supplied`, wrap plugin runs with `startAccessingSecurityScopedResource()` / `stopAccessingSecurityScopedResource()`.

### Build from source

On macOS with Xcode, run `scripts/build-ios.sh` (pass `--plugins` for bundled plugins) from the repository root to build `Alpha2FFI.xcframework` and `Sources/Alpha2`. Requires Rust targets `aarch64-apple-ios` and `aarch64-apple-ios-sim` plus `llvm-tools` (the script verifies required-reason APIs against `PrivacyInfo.xcprivacy`). Set `PROFILE=debug` for unoptimized builds. See [Development](https://github.com/alpha2-sh/alpha2/blob/main/docs/development.md#mobile-targets) for setup and tests.

## Quickstart

Create an `Alpha2` session (keep one for the app's lifetime) and register fonts before rendering text:

```swift
import Alpha2

let engine = Alpha2(config: EngineConfig(renderer: .auto, videoDecode: .auto, videoFrames: .auto))
try engine.setFonts(fonts: [FontFile(bytes: fontData, faceIndex: 0)])
```

- Under `VideoFrameMode.auto`, Metal samples `VideoToolbox` pixel buffers directly on the GPU and renders 8-bit and 10-bit H.264/HEVC export frames directly into encoder pixel buffers (`surfaceFrames`, `surfaceFallbacks`, and `framesRenderedInPlace` in the export report). Use `.cpu` to copy frames through system memory instead.

## Export

```swift
final class Progress: ExportProgress {
    func onProgress(event: ExportProgressEvent) throws {
        print("\(event.framesDone) of \(event.framesTotal) frames, \(event.soundDone) of \(event.soundTotal) samples")
    }
}

let output = FileManager.default.temporaryDirectory.appendingPathComponent("export.mp4").path
let handle = try engine.export(request: ExportRequest(
    projectJson: projectJson,
    assets: ["image-1": imageURL.path],
    frames: [:], resources: [:], outputPath: output, overwrite: true,
    container: nil, // inferred from extension: mp4, mov, mkv, webm
    videoCodec: nil, audioCodec: nil,
    includeAudio: true,
    startTicks: nil, endTicks: nil
), progress: Progress())
let outcome = try await handle.outcome()
let report = try JSONSerialization.jsonObject(with: Data(outcome.reportJson.utf8))
```

- VideoToolbox maps explicit quantizer rate control to its quality scale (reported in `videoRateControl.applied`) and encodes 10-bit output as HEVC Main 10.
- All shared export options (`frameRate`, `videoQuality`, `audioQuality`, `loudness`, `includeVideo`, `stems`, `effectsJson`, `effectAssets`), stills, frames, conform, probe, capabilities, compose, edit operations, extraction, waveform, and editor services are documented in [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md).

## Preview

`Player` renders into a `CAMetalLayer` on its own library thread:

```swift
let player = try Player(engine: engine, request: PlayerRequest(
    projectJson: projectJson, assets: assets, frames: [:], resources: [:]
))
try player.attach(layer: metalLayer, width: 1280, height: 720)
player.play()
player.seek(ticks: 60_000) // ticks (120,000 per second)
player.pause()
player.detachWindow()
player.end()
```

- `attach(layer:width:height:)` replaces any previously attached layer and retains it until detached or replaced; `detachWindow()` waits up to 4 s for the preview thread to release the native surface (emitting a diagnostic and setting `lastError()` on timeout), and `resize(width:height:)` updates the size.
- Observe events with `for await event in player.events()` (a slow loop gets the latest frame) or `setListener(listener:)` (`PlayerListener`).
- See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for `update`, `updateParts`, `playWith`, `previewScale`, `shutterSamples`, `setAudioLevels`, and `layersAt`.

## App lifecycle

- iOS forbids GPU work in the background: call `engine.pause()` when leaving the foreground and `engine.resume()` when returning.
- Call `engine.memoryWarning()` from `didReceiveMemoryWarning` to halve decoded frame caches and release idle renderers.
- `setDiagnosticListener(listener:)` receives diagnostic log lines; without a listener, lines go to standard error.

## Errors

Failing calls throw `Alpha2Error` (`InvalidInput`, `EditRefused`, `Unsupported`, `EncodersRefused`, `GpuInitFailed`, `OutputPublishFailed`, `Aborted`, `Failed`):

```swift
do {
    _ = try await handle.outcome()
} catch Alpha2Error.Failed(let code, let reason, _) {
    print("\(code): \(reason)")
}
```

See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for error fields and canonical protocol codes.

## Releases

Mobile is a preview in this release; APIs, result shapes, and error codes may change between releases. Keep the package and any project documents on the same release; see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## License

MIT, copyright Alpha2 contributors. Third-party components are listed in [`THIRD_PARTY_NOTICES.md`](https://github.com/alpha2-sh/alpha2/blob/main/THIRD_PARTY_NOTICES.md).
