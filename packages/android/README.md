# alpha2 for Android (preview)

The alpha2 media engine as an Android library: export a timeline project to video or audio, render stills, and play a live preview into a `Surface`, using MediaCodec for decoding and encoding and Vulkan (or the CPU renderer) for drawing. Kotlin bindings are generated from `alpha2-mobile` via UniFFI in package `sh.alpha2`, alongside `Alpha2Android` for platform hooks.

Mobile is a preview in this release and is not published to Maven; take the AAR from a GitHub release or build from source. APIs, result shapes, and error codes may change between releases. See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for the shared contract and [alpha2 for Swift](https://github.com/alpha2-sh/alpha2/blob/main/packages/swift/README.md) for iOS.

## Install

Each [GitHub release](https://github.com/alpha2-sh/alpha2/releases) publishes `alpha2-android-<version>.aar` (without plugins) and `alpha2-android-<version>-plugins.aar` (built with `--plugins` for bundled wasm and native plugins), each with `alpha2-android-<version>[-plugins]-symbols.zip`, the unstripped native libraries for symbolicating crashes. Verify against `checksums.sha256` and the build provenance attestation:

```sh
grep -F alpha2-android-<version>.aar checksums.sha256 | sha256sum -c
gh attestation verify alpha2-android-<version>.aar --repo alpha2-sh/alpha2
```

Add the AAR and its two runtime dependencies to Gradle:

```kotlin
dependencies {
    implementation(files("libs/alpha2.aar"))
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
}
```

- Requires Android 10 (API 29) or later on `arm64-v8a` or `x86_64`.
- Native libraries are linked for 16 KB page sizes, and the AAR bundles R8 keep rules for JNA and `sh.alpha2`.
- `META-INF/alpha2/` contains `LICENSE.md`, `THIRD_PARTY_NOTICES.md`, and Rust crate licenses (when built with `ALPHA2_NOTICES`).
- Compose is built in. Plugins (`Plugin.load(manifestPath, sha256, supplied)`, `Plugin.loadBundled(manifestPath, sha256, nativeDir, supplied)`, `extractPlugin(request, plugin, progress)`, `processPlugin(request, plugin, progress)`) require the `-plugins` AAR. For bundled native Android `.so` plugins, package them as `lib*.so` under `jniLibs/<abi>/`, enable native library extraction (`packaging { jniLibs { useLegacyPackaging = true } }` in Gradle or `android:extractNativeLibs="true"` in `AndroidManifest.xml`) so `applicationInfo.nativeLibraryDir` holds extracted files, and check `plugin.selectedArtifact()` (`target`, `kind`) to confirm `"cdylib"` rather than wasm fallback; see [Derived media and bundled plugins](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md#derived-media-and-bundled-plugins). Copy `content:` URIs from the Storage Access Framework into app storage before passing paths in `supplied`.

### Build from source

Run `scripts/build-android.sh` (pass `--plugins` for bundled plugins) from the repository root to produce `packages/android/lib/build/outputs/aar/lib-release.aar`. Unstripped symbols stay in `lib/build/native/`. Set `PROFILE=debug` for unoptimized builds or `ALPHA2_ANDROID_ABIS=x86_64` for emulator-only builds. See [Development](https://github.com/alpha2-sh/alpha2/blob/main/docs/development.md#mobile-targets) for NDK, `cargo-ndk`, Gradle, and test setup.

## Quickstart

Call `Alpha2Android.init(context)` once (typically in `Application.onCreate`) before any other call so audio output and codec enumeration can access Android services:

```kotlin
import sh.alpha2.*

class App : Application() {
    override fun onCreate() {
        super.onCreate()
        Alpha2Android.init(this)
    }
}
```

Create an `Alpha2` session (`AutoCloseable`; keep one per app or close with `use`) and register fonts before rendering text:

```kotlin
val engine = Alpha2(EngineConfig(RendererMode.AUTO, VideoDecodeMode.AUTO, VideoFrameMode.AUTO))
engine.setFonts(listOf(FontFile(fontBytes, 0u)))
```

## Export

```kotlin
val request = ExportRequest(
    projectJson = projectJson,
    assets = mapOf("image-1" to File(filesDir, "image.png").absolutePath),
    frames = emptyMap(),
    resources = emptyMap(),
    outputPath = File(cacheDir, "export.mp4").absolutePath,
    overwrite = true,
    container = null, // inferred from extension: mp4, mov, mkv, webm
    videoCodec = null,
    audioCodec = null,
    includeAudio = true,
    startTicks = null,
    endTicks = null,
)
val progress = object : ExportProgress {
    override fun onProgress(event: ExportProgressEvent) {
        Log.i("export", "${event.framesDone} of ${event.framesTotal} frames, ${event.soundDone} of ${event.soundTotal} samples")
    }
}
val outcome = engine.export(request, progress).use { handle -> handle.outcome() }
val report = JSONObject(outcome.reportJson)
```

- Android MediaCodec encoders always apply bitrate rate control (reported in `videoRateControl.applied`).
- `bitDepth = 10` writes HEVC Main 10 and requires Android 13 (API 33) or later; `framesRenderedInPlace` in the report is `0` on Android.
- All shared export options (`frameRate`, `videoQuality`, `audioQuality`, `loudness`, `includeVideo`, `stems`, `effectsJson`, `effectAssets`), stills, frames, conform, probe, capabilities, compose, edit operations, extraction, waveform, and editor services are documented in [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md).

## Preview

`Player` renders into an Android `Surface` on its own library thread:

```kotlin
val player = Player(engine, PlayerRequest(projectJson, assets, emptyMap(), emptyMap()))

// In SurfaceHolder.Callback:
override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
    Alpha2Android.attach(player, holder.surface, width.toUInt(), height.toUInt())
}
override fun surfaceDestroyed(holder: SurfaceHolder) = player.detachWindow()

player.play()
player.seek(60_000) // ticks (120,000 per second)
player.pause()
player.close()
```

- `Alpha2Android.attach` replaces any previously attached surface; always call `detachWindow()` before the surface is destroyed (waits up to 4 s for the preview thread to release the native surface, emitting a diagnostic and setting `lastError()` on timeout) and `resize(width, height)` on size changes.
- Observe events with `player.events()` (a Kotlin `Flow`; a slow collector gets the latest frame) or `setListener(listener)` (`PlayerListener`).
- See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for `update`, `updateParts`, `playWith`, `previewScale`, `shutterSamples`, `setAudioLevels`, and `layersAt`.

## App lifecycle

- Call `engine.pause()` and `engine.resume()` when leaving and returning to the foreground if no foreground service is running.
- Call `engine.memoryWarning()` from `onTrimMemory` at `TRIM_MEMORY_RUNNING_LOW` and above to halve decoded frame caches and release idle renderers.
- Background exports require a foreground service of type `dataSync` (API 29+) or `mediaProcessing` (API 35+), started while the app is visible on API 31+.
- `setDiagnosticListener(listener)` receives diagnostic log lines; without a listener, lines go to logcat under tag `alpha2`.

## Errors

Failing calls throw `Alpha2Exception` (`InvalidInput`, `EditRefused`, `Unsupported`, `EncodersRefused`, `GpuInitFailed`, `OutputPublishFailed`, `Aborted`, `Failed`). See [Mobile API reference](https://github.com/alpha2-sh/alpha2/blob/main/docs/mobile.md) for error fields and canonical protocol codes.

## Releases

Mobile is a preview in this release; APIs, result shapes, and error codes may change between releases. Keep the AAR and any project documents on the same release; see [Releases](https://github.com/alpha2-sh/alpha2/blob/main/docs/host-protocol.md#releases).

## License

MIT, copyright Alpha2 contributors. Third-party components are listed in [`THIRD_PARTY_NOTICES.md`](https://github.com/alpha2-sh/alpha2/blob/main/THIRD_PARTY_NOTICES.md).
