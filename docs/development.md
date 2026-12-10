# Development

How to build alpha2 from a checkout and run its checks on one machine.

## Prerequisites

| | Linux (Ubuntu) | macOS (Apple silicon) | Windows (x64) |
| --- | --- | --- | --- |
| Rust | rustup | rustup | rustup |
| C toolchain | `clang` | Xcode Command Line Tools | Visual Studio Build Tools (MSVC) and LLVM |
| Other packages | `pkg-config libasound2-dev` | `brew install pkg-config` | Git for Windows (the commands below run in Git Bash) |
| GPU without a GPU | `mesa-vulkan-drivers libegl1 libegl-mesa0` | not needed | not needed |
| JavaScript | Node.js 22 | Node.js 22 | Node.js 22 |

- rustup installs the pinned toolchain (`rust-toolchain.toml`: Rust 1.99.0 with clippy, rustfmt, `llvm-tools` and the `wasm32-unknown-unknown` target) on the first `cargo` command.
- bindgen needs clang: on Windows, LLVM's `bin/` must be on `PATH` or `LIBCLANG_PATH` must name it.
- The npm build also needs two cargo tools at these exact versions:

  ```sh
  cargo install wasm-bindgen-cli --version 0.2.128 --locked
  cargo install cargo-about --version 0.9.2 --locked --features cli
  ```

- The browser checks need Chrome or Chromium. They look for the usual install locations; `ALPHA2_PARITY_CHROME` names another executable. `--browser edge|firefox|safari` (or `ALPHA2_BROWSER`) runs them in another browser: Edge (`ALPHA2_EDGE`) through the same DevTools runner, Firefox through geckodriver (`ALPHA2_GECKODRIVER`, `ALPHA2_FIREFOX`) and Safari through safaridriver (`ALPHA2_SAFARIDRIVER`).

## FFmpeg

The native crates (`alpha2-ffmpeg-bridge`, `alpha2-native`, `alpha2-native-gpu`, `alpha2-host`) link FFmpeg 8. Development and CI build against the same LGPL FFmpeg SDK the releases ship, pinned in `release/ffmpeg-lgpl/manifest.toml`. `scripts/fetch-ffmpeg-sdk.sh` downloads it once into `target/ffmpeg-sdk-cache/`, checks it against the manifest and prints its directory.

Set the environment in each shell that builds:

Linux:

```sh
sdk=$(scripts/fetch-ffmpeg-sdk.sh)
export FFMPEG_PKG_CONFIG_PATH=$sdk/lib/pkgconfig LD_LIBRARY_PATH=$sdk/lib
```

macOS:

```sh
export FFMPEG_PKG_CONFIG_PATH=$(scripts/fetch-ffmpeg-sdk.sh)/lib/pkgconfig
```

Windows (Git Bash):

```sh
sdk=$(cygpath -m "$(scripts/fetch-ffmpeg-sdk.sh)")
export FFMPEG_INCLUDE_DIR=$sdk/include FFMPEG_LIBS_DIR=$sdk/lib FFMPEG_LINK_MODE=dynamic
export PATH="$sdk/bin:$PATH"
```

- `FFMPEG_PKG_CONFIG_PATH` matters most on macOS: without it the build finds a Homebrew FFmpeg and links that one without saying so. `otool -L target/debug/alpha2-host` shows which libraries a build loads.
- Linux and macOS link FFmpeg dynamically through pkg-config by default. On Windows the build takes the libraries from `FFMPEG_LIBS_DIR` and links them statically unless `FFMPEG_LINK_MODE=dynamic` says otherwise, which the SDK's import libraries need.
- To run, the test binaries and programs must find the SDK's shared libraries: on Linux through `LD_LIBRARY_PATH`, on Windows through `PATH`. On macOS the build writes the SDK's directory into each binary as an rpath, so nothing is needed.
- The crates that do not link FFmpeg or the Vulkan SDK (46 crates listed in root `Cargo.toml`'s `default-members`: the engine, renderer, wasm bindings, host support crates, mobile, Python bindings and tests) build, check and lint without any of this (`cargo check`, `cargo test`, `npm run lint:rust:core`). Full native builds that include `alpha2-ffmpeg-bridge`, `alpha2-native`, `alpha2-native-gpu`, `alpha2-host` and `tests/alloc_budget` use `--workspace` or `npm run lint:rust`.

## Building

```sh
cargo check                               # 46 SDK-free default-members (no FFmpeg/Vulkan SDK needed)
cargo build --workspace                   # every crate, debug (needs FFmpeg/Vulkan SDK)
cargo build --release -p alpha2-host      # the project renderer
npm ci
npm run build                             # the wasm engine and the four npm packages
```

`npm run build` compiles the wasm with `wasm-bindgen`, writes the crate license list with `cargo-about`, and builds each package in `packages/`. The wasm step reruns `wasm-bindgen` and `wasm-opt` only for modules whose cargo output changed, and the license list only when its inputs changed (the record is `wasm-build-stamp.json` in cargo's target directory); `npm run build:wasm --workspace alpha2 -- --clean` rebuilds everything.

## Tests

### Rust

```sh
cargo test --workspace --all-features --no-fail-fast
cargo test --workspace --no-default-features --no-fail-fast
```

- `--no-fail-fast` keeps going after a failing test binary, so every crate reports.
- `alpha2-test-watchdog` (`cargo build -p alpha2-test-support --bin alpha2-test-watchdog`) is a cargo test runner: with `CARGO_TARGET_<TRIPLE>_RUNNER` pointing at it, a test that runs longer than `ALPHA2_TEST_WATCHDOG_SECS` (600 by default, 0 turns it off) gets its name printed and every thread's stack (gdb or eu-stack, lldb or `sample`, cdb) before its binary is stopped, and cargo goes on with the next binary. CI runs the Rust tests through it.
- The tests that time work are meant for release builds: run `cargo test --release --workspace --all-features` as well before trusting a timing failure or a pass.
- `scripts/check-extension-features.sh` and `scripts/check-native-features.sh` build each extension format and each native feature alone, as a consumer that enables only one of them gets it.
- `scripts/miri.sh` runs Miri (`cargo +nightly miri test`) across `alpha2-audio-worklet`, `alpha2-plugin-abi`, `alpha2-plugin-sdk` (`--features testing`), and the plugin fixtures (`alpha2-plugin-fixture-digest`, `alpha2-plugin-fixture-scripted`).
- Valgrind in CI covers `alpha2-ffmpeg-bridge`, `alpha2-native`, and `alpha2-os` (`--lib --bins --tests`) plus `alpha2-native-gpu --lib`.
- Fuzz targets live in `fuzz/` and run via `scripts/fuzz.sh` (including `container_audio` with `OggS` prefix coverage, `compose_template`, and `audio_worklet`). `fuzz/` has its own `fuzz/deny.toml` checked with `cargo deny --manifest-path fuzz/Cargo.toml check bans licenses sources`.
- The plugin tests (Rust, Node, Python, the editor and the browser cases) pack the plugins they load. `scripts/pack-plugins.sh --fixtures <dir>` packs every first-party plugin and fixture once; with `ALPHA2_PLUGINS_DIR=<dir>` the tests take them from there. `--fast` (or `ALPHA2_PLUGINS_FAST=1`) packs without LTO into a target directory of its own, for tests only, never for publishing.

### GPU

The renderer and engine tests need a GPU adapter. They run on DX12 on Windows, Metal on macOS and Vulkan (then GL) on Linux, on the adapter `ALPHA2_GPU_ADAPTER` names (an enumeration index or part of the name) or else a discrete GPU before an integrated one, which on a machine with two GPUs can differ from the one the host's `auto` renders on, and on lavapipe (software Vulkan) on Linux without a GPU. `WGPU_BACKEND` picks another backend for a second run:

```sh
WGPU_BACKEND=vulkan cargo test -p alpha2-render -p alpha2-engine -- --test-threads=1   # or metal, dx12, gl
```

- `alpha2-host` renders on the CPU when the machine has no hardware GPU (`ALPHA2_RENDERER=auto`), and `ALPHA2_RENDERER=gpu` refuses to start on a software adapter that `ALPHA2_GPU_ADAPTER` does not pin. The host tests ask for the GPU renderer in code, so on a machine without a hardware GPU they need the pin: `ALPHA2_GPU_ADAPTER=llvmpipe` on Linux (lavapipe, and Mesa's GL llvmpipe), `ALPHA2_GPU_ADAPTER="Microsoft Basic Render"` on Windows (WARP), none on macOS, whose Metal device is never a software adapter. CI sets the pin per runner system on the jobs and steps that render on a software adapter, never workflow-wide: on another system it names no adapter and the host does not start. `ALPHA2_RENDERER=cpu` runs the tests that read the variable on the CPU renderer. The CPU renderer's parity tests (`cargo test -p alpha2-render --lib cpu_`) compare every CPU pass with the GPU's; a failure writes both pictures to `target/cpu-parity/`. Their tolerance classes widen by the test device's measured filter and `pow` precision, which the first parity test prints; `ALPHA2_PARITY_REPORT=<file>` appends one JSON line per comparison (class, worst difference, histogram, device and its precision).
- On Windows the host compiles its DX12 shaders with DXC and refuses to start without it: set `ALPHA2_DXC_PATH="$(scripts/fetch-dxc.sh)"` for the host and its tests (a release ships `dxcompiler.dll` beside `alpha2-host.exe`). Without it the library and its tests compile with FXC, and the test header line says which one ran.
- `cargo test` builds `alpha2-host` with its test features and copies it to `target/<profile>/alpha2-host`: scripts that run that path build it with `cargo build -p alpha2-host` first.
- Render goldens live in `tests/golden/`. `ALPHA2_UPDATE_GOLDENS=1` rewrites them instead of comparing, and `ALPHA2_GOLDEN_ACTUAL_DIR=<dir>` keeps a mismatching render for inspection.
- `ALPHA2_TEST_INTERMEDIATE=rgba8unorm` runs the renderer on its 8-bit intermediate.
- `npm run test:gpu-validation` runs the GPU test binaries under the backend's validation layer (`-- --release` for release binaries, `--shard <i>/<n>` for a part of them); the Vulkan layer keeps its shader cache in `target/gpu-validation-cache/`. `npm run test:gpu-export` runs the GPU-resident export checks through one `alpha2-host serve` session, with `--repeats` cancels of which `--standalone-cancels <n>` (4 by default) run as separate exports; it and `npm run test:vulkan-validation` take `--shard <i>/<n>` over their check groups and `--skip-build` to use the binaries already built.
- A test that cannot run on this machine skips and names the capability it lacks (the list, with what each probe checks, is `tests/capabilities.json`). `ALPHA2_REQUIRE=<comma list>` turns the skips of the capabilities it names into failures, for example `ALPHA2_REQUIRE=videotoolbox,gpu-resident` on a Mac or `ALPHA2_REQUIRE=d3d12-video,d3d12-encode,gpu-resident` on Windows; an unknown name fails at once. `ALPHA2_SKIP_LOG=<absolute path>` appends one JSON line per skip from Rust, JavaScript and Python alike, and `node scripts/skip-log-summary.mjs <path>` prints it per capability and suite.

### JavaScript and the browser

After `npm run build`:

```sh
npm run test:js            # the packages' unit tests, the scripts' tests and the editor's
npm run test:wasm-parity   # the packaged wasm against what native code pins
npm run test:host-parity   # alpha2-host against the browser engine in Chrome
npm run test:wasm-browser  # the browser cases in Chrome
npm run test:node-e2e      # @alpha2-sh/node driving a debug alpha2-host
npm run test:package       # the npm tarballs' contents and exports
```

- `ALPHA2_CHROME_GPU` picks Chrome's (and Edge's) GPU stack: `machine` (the machine's GPU; the default on macOS and Windows), `swiftshader` (the default on Linux) or `none` (no GPU process: `auto` renders on the CPU). `ALPHA2_CHROME_GPU_FLAGS` replaces the GPU flags altogether (for example `"--use-angle=vulkan --enable-features=Vulkan"`).
- On Linux, `machine` needs a headed Chrome on an X display with DRI3; Xvfb has none, and Chrome's GPU process hangs there on Mesa's Vulkan drivers. `scripts/run-with-gpu-display.sh [--gpu amd|nvidia|any] <command>` starts a headless weston with Xwayland and runs the command on it in that mode (needs weston, and bwrap for `--gpu amd`).
- `ALPHA2_BROWSER_HEADED=1` runs Chrome, Edge or Firefox in a window (Safari always has one). Headless Firefox on macOS has no WebGPU adapter.
- `ALPHA2_BROWSER_SETTINGS=stock` starts the browser as a user's would: none of the harness's Chrome flags (sandbox, unsafe WebGPU, 3D API blocking, autoplay, GPU stack) and no Firefox preferences. The default is `harness`.
- Safari needs `safaridriver --enable` run once, Develop > Allow Remote Automation in Safari, and an unlocked console session; a run on a locked Mac fails at once. Without a GUI session (a CI service, some SSH sessions), `scripts/macos-gui-run.sh <log> <command>` runs the command in the logged-in user's session through a LaunchAgent, from a checkout outside `~/Documents`, `~/Desktop` and `~/Downloads`.
- Every browser run starts with one probe page and prints a `browser-run:` line naming the browser, its version, the GPU mode, the flags and the WebGPU adapter; the full report goes to `target/browser-reports/`. A browser that cannot start ends the run before its first case.
- `ALPHA2_REQUIRE=wasm,browser` turns a skip for a missing wasm build or browser into a failure.
- `ALPHA2_SKIP_BUILD=1 npm run test:wasm-browser` (or `npm run test:wasm-browser:run`) runs the cases on the current build, for a second browser after the first. `scripts/test-wasm-browser.mjs` also accepts `--concurrency <n>` (pooled tab concurrency; up to 4 on Chrome and Edge, 1 on Firefox and Safari), `--shard <i>/<n>`, `--filter <pattern>`, `--tier <full|fast>` (default `full`; `fast` skips the heaviest CPU and Safari-simulation cases and shortens audio clock tracking), `--skip-build`, and `--no-reuse` (a fresh browser process per case).
- `scripts/test-host-cli-parity.mjs` accepts `--release` (or `ALPHA2_HOST_PROFILE=release`) to run against release binaries, `--skip-build` to reuse binaries already built, and `ALPHA2_HOST_BINARY` and `ALPHA2_MEDIA_BINARY` to name the `alpha2-host` and `alpha2` executables. `npm run test:host-parity:release` builds those release binaries and runs parity with `--release`.
- `scripts/test-clean-consumers.sh` installs the packed npm tarballs and checks a clean Rust consumer; pass `--no-rust` to skip the Rust check, `--rust-only` to run only the Rust check (reusing a cargo target directory via `ALPHA2_CONSUMER_TARGET_DIR`), and `--no-editor-browser` to skip the editor browser check.

### Mobile targets

The crates an iOS or Android app links build for `aarch64-apple-ios`, `aarch64-apple-ios-sim`, `aarch64-linux-android` and `x86_64-linux-android`. Add the targets once with `rustup target add <triple>`.

- iOS builds run on a Mac with Xcode, whose iOS SDKs the build scripts compile against.
- Android builds need the NDK (r30) and its API 29 clang for each triple, plus bindgen's sysroot:

  ```sh
  tc=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64   # darwin-x86_64 on a Mac
  export CC_aarch64_linux_android=$tc/bin/aarch64-linux-android29-clang \
    AR_aarch64_linux_android=$tc/bin/llvm-ar \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$tc/bin/aarch64-linux-android29-clang \
    BINDGEN_EXTRA_CLANG_ARGS_aarch64_linux_android=--sysroot=$tc/sysroot
  cargo clippy -p alpha2-os -p alpha2-native-gpu -p alpha2-extensions -p alpha2-text \
    --all-targets --target aarch64-linux-android -- -D warnings
  ```

- Never enable `alpha2-native-gpu`'s `hwdevice` feature for a mobile target: it links FFmpeg, which mobile builds do not use.
- Test binaries run on a device or emulator with `adb push` and `adb shell`, and in the iOS simulator with `xcrun simctl spawn <device> <binary>`. The media and session suites read the repository's `tests/` from the directory `ALPHA2_TESTS_DIR` names, so push `tests/corpus`, `tests/cases`, `tests/fonts` and `tests/golden` there first, and beside that directory the one file the extraction cases read from outside it:

  ```sh
  cargo test --no-run --target x86_64-linux-android -p alpha2-android-media -p alpha2-mobile --lib
  adb shell mkdir -p /data/local/tmp/alpha2-test/tests /data/local/tmp/alpha2-test/plugins/first-party/silence/tests/fixtures
  adb push tests/corpus tests/cases tests/fonts tests/golden /data/local/tmp/alpha2-test/tests/
  adb push plugins/first-party/silence/tests/fixtures/speech.wav /data/local/tmp/alpha2-test/plugins/first-party/silence/tests/fixtures/
  adb push <test binary> /data/local/tmp/alpha2-test/
  adb shell "cd /data/local/tmp/alpha2-test && ALPHA2_TESTS_DIR=/data/local/tmp/alpha2-test/tests TMPDIR=/data/local/tmp/alpha2-test ./<test binary> --test-threads 1"
  ```

  `scripts/android-device-tests.sh <log> <test binary>...` automates the Android push and run sequence, recording a `.corpus-sha256` stamp on the device to skip re-pushing unchanged fixtures unless `ALPHA2_DEVICE_TEST_FORCE_PUSH=1`.

  The simulator passes environment variables prefixed with `SIMCTL_CHILD_`, so run them there with `SIMCTL_CHILD_ALPHA2_TESTS_DIR=$PWD/tests xcrun simctl spawn <device> <binary>`; macOS runs `alpha2-apple-media`'s tests natively with `cargo test`. Debug builds name GPU objects, which the Android emulator's Vulkan driver crashes on; run them there with `WGPU_DEBUG=0`. A test process has no app context, so audio output and anything else that needs one is tested through the Android library below.

  The tests of decoded frames that stay on the GPU (hardware decoder buffers imported into the renderer's Vulkan device, `alpha2-native-gpu`'s `ahb-import` feature) skip as `ahb-import` where there is no hardware decoder or no import, as on the emulator. On a phone, add `ALPHA2_REQUIRE=ahb-import` so those skips fail.

  Built with `--features plugins`, the session suite also runs the first-party wasm plugins over a minute of timeline each (`plugin_runs_tests`) and compares their data with the desktop's in `tests/golden/plugin-run-*.json`. These four tests are ignored by default; run them in release with `cargo test --release -p alpha2-mobile --features plugins --lib plugin_runs_tests -- --ignored`, and add `--ignored` on a device too. Pack them with `scripts/pack-plugins.sh <dir> --no-native`, push `<dir>` and name it in `ALPHA2_PLUGINS_DIR`; without it they skip as `packed-plugins` on a device, while a desktop build packs them itself. `ALPHA2_UPDATE_GOLDENS=1` on a desktop build rewrites the goldens.

#### The Android library

`scripts/build-android.sh` builds the AAR in `packages/android/lib/build/outputs/aar/`: the Rust library for arm64-v8a and x86_64 with 16 KB pages, stripped, its Kotlin bindings generated by uniffi from that library, and the `Alpha2Android` object for what uniffi cannot express (the app context, and the native window of a `Surface`). It needs the NDK (`ANDROID_NDK_HOME`), `cargo-ndk`, Gradle 8.11 or later and the Android SDK (`ANDROID_HOME`). Gradle tasks given as arguments replace the default `:lib:assembleRelease`; the library's instrumentation tests run in an app process, where audio output and windows exist:

```sh
scripts/build-android.sh :lib:assembleDebugAndroidTest
adb install -r -t packages/android/lib/build/outputs/apk/androidTest/debug/lib-debug-androidTest.apk
adb shell am instrument -w sh.alpha2.test/androidx.test.runner.AndroidJUnitRunner
```

An app calls `Alpha2Android.init(context)` once, before anything else. An app that takes the AAR file itself also adds its dependencies: `net.java.dev.jna:jna:5.17.0@aar` and `org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2`.

The AAR ships consumer shrinker rules (`lib/consumer-rules.pro`): JNA and the generated bindings reach native code by class, field and method names, so an app's R8 build keeps `com.sun.jna`, the classes that implement or extend JNA types, and `sh.alpha2`. The `consumer` module is an app built that way (release, R8 with only those rules); its instrumentation test runs capabilities and an export against it:

```sh
scripts/build-android.sh :consumer:assembleRelease :consumer:assembleReleaseAndroidTest
adb install -r packages/android/consumer/build/outputs/apk/release/consumer-release.apk
adb install -r -t packages/android/consumer/build/outputs/apk/androidTest/release/consumer-release-androidTest.apk
adb shell am instrument -w sh.alpha2.consumer.test/androidx.test.runner.AndroidJUnitRunner
```

Both mobile build scripts ship the Rust crates' license notices when `ALPHA2_NOTICES` names them (`node scripts/crate-licenses.mjs --target <triple> --out <file> alpha2-mobile`, with `--features plugins` for a `--plugins` build): the AAR in `META-INF/alpha2/`, each XCFramework slice beside its privacy manifest. The release workflow builds both packages that way, without and with `--plugins`, and checks their sizes and the AAR's 16 KB alignment.

#### The Swift package

On a Mac, `scripts/build-ios.sh` builds `packages/swift`: the Rust library as static libraries for iOS devices and the simulator in `Alpha2FFI.xcframework`, with `PrivacyInfo.xcprivacy`, and its Swift bindings generated by uniffi. Set `ALPHA2_IOS_SLICES` (default `"aarch64-apple-ios aarch64-apple-ios-sim"`) to build a subset of targets, such as `aarch64-apple-ios-sim` for simulator tests alone. It refuses a library that imports a required-reason API the manifest does not declare (read with the toolchain's `llvm-nm`, from the `llvm-tools` component). The package's tests run in the simulator:

```sh
scripts/build-ios.sh
cd packages/swift
xcodebuild test -scheme Alpha2 -destination 'platform=iOS Simulator,id=<device>'
```

Test binaries for an iPhone link a Swift overlay through a dependency, so build them with `RUSTFLAGS="-C link-arg=-Wl,-rpath,/usr/lib/swift"`; an app gets that path from Xcode.

#### App lifecycle

Pausing for the background, memory warnings and Android foreground services are described for app developers in the [Android library](../packages/android/README.md#app-lifecycle) and [Swift package](../packages/swift/README.md#app-lifecycle) READMEs.

## Lint and format

```sh
cargo fmt --all --check
npm run lint:rust:core     # clippy on the 46 SDK-free default-members, warnings as errors
npm run lint:rust          # clippy on every crate and target (--workspace), warnings as errors
node scripts/generate-clippy-configs.mjs --check
npm run lint
npm run format:check
npm run typecheck
```

`npm run format` and `npm run lint:fix` apply the fixes. Prettier covers the JavaScript and TypeScript files only. `scripts/generate-clippy-configs.mjs` generates every workspace `clippy.toml` from one source; `--check` verifies they are in sync.

The JavaScript workspaces use TypeScript Project References (`composite` builds writing `tsBuildInfoFile` under `target/tsbuildinfo/` so incremental metadata never enters `dist/` or npm tarballs). Root `tsconfig.json`, `tsconfig.scripts.json` and ESLint resolve live TypeScript sources directly, so `npm run typecheck` (once wasm artifacts exist) and `npm run lint` run on a clean checkout without building `packages/js/*/dist/`.

## Before a push

`scripts/preflight.sh quick` runs the checks CI's lint jobs run, under the same names, plus what this machine can check for other platforms: formatting (`cargo fmt --all --check`), `scripts/generate-clippy-configs.mjs --check`, clippy on the workspace, `fuzz`, `plugins` and all wasm crates, the Windows and macOS targets (`DOCS_RS=1`), Android when `ANDROID_NDK_HOME` names an NDK, `cargo check --no-default-features`, the schema and feature checks, `cargo-deny` across root, `plugins/` and `fuzz/`, the TypeScript, ESLint and Prettier checks, the npm package check and ruff and mypy. `scripts/preflight.sh full` adds the Rust tests with both feature sets, the plugin and determinism tests, the minute-long plugin runs in release, `npm run build`, `npm run test:js`, pytest and the browser cases in Chrome (SwiftShader) and Firefox, with lavapipe, `ALPHA2_RENDERER=gpu` and `ALPHA2_GPU_ADAPTER=llvmpipe` as CI uses them. Run `full` before pushing a merge of more than a few commits. A check that needs something this machine lacks (a target, the NDK, the Python environment, a build) says so and is reported as skipped; `scripts/preflight.sh list` names the checks and `scripts/preflight.sh <check>...` runs some of them.

## CI

Pushes to `main` and `prerelease-v*` run two workflows on the same commit:

- `ci` is the gate: the jobs whose result depends only on the code. A push runs the jobs of the areas it touches (pull requests compare with their base, a push with the commit before it); the nightly run, a dispatch and a release run every job.
- `observe` runs the lanes that depend on their environment: the browsers on the macOS VM and Windows runners, the Android emulators, the iOS simulator, GPU validation, and the RustSec advisory check, which a new advisory fails without a code change. Its test steps keep going after a failure, and each lane is judged at the end against the known-failure ledger, `.github/known-failures.json`: the lane fails for a failure the ledger does not name, for a failed step with no failed test, and for an expired entry.

A ledger entry names the lane (as the job's test report names it, for example `mobile-test-android-29`), the test as the report records it or `*` with `maxFailing`, the reason, the date it was added and `until`, the release that must ship without it. An entry counts while the workspace version is at most `until`, except in that release's own run, so a release ships only with its known failures fixed or moved to a later release. An entry whose cause is unknown says so and expires at the next release. Only observe lanes read the ledger.

A release runs both workflows and requires both. No job or test is retried automatically; a rerun is a person's decision, and the flake report counts its result.

Every job writes a test report: the summary lists its failed tests, and the `test-report-*` artifact holds `test-report.jsonl` (lane, suite, test, outcome, seconds), `provenance.json` (runner image, toolchains, browsers, drivers, devices) and the skip log. Harness lines that end in `(<seconds>s)` fill `seconds`, and the summary lists the ten slowest records. The nightly schedule writes the flake report of the active branch (`node scripts/ci-flake-report.mjs --branch <branch>`): green rates, lane pass rates, and the jobs and tests whose result changed at one commit with the provenance that differed. It also runs `observe` `OBSERVE_NIGHTLY_RUNS` times (once unless that repository variable is set); more runs measure the observe lanes on one commit.

A lane moves between the workflows by its measured record:

- A new lane starts in `observe`. After 50 consecutive runs (push and nightly) without a failure the ledger does not explain, it can move to `ci`.
- A `ci` lane whose result changes at one commit twice within 30 days is fixed within a week or moves to `observe`. `ci` has no ledger and no tolerance.
- Widening a timeout or a margin does not fix a flaky test: inject the slow part or compare with time measured in the same process.

The browser lanes on Linux use the Chrome for Testing, Firefox and geckodriver builds pinned in `release/test-browsers/manifest.toml` (`scripts/fetch-test-browsers.sh`); the Android jobs the NDK and the iOS jobs the Xcode, device and runtime pinned in `.github/actions/android-ndk` and `.github/actions/xcode`. Updating any of them is a commit of its own.

## Release archives

```sh
scripts/build-native-release.sh bundled linux-x64     # or linux-arm64, macos-arm64, win-x64
```

It extracts the SDK afresh from its checked download, sets the FFmpeg environment itself, builds `alpha2` and `alpha2-host` in release (`--locked`, for macOS 11.0), and writes the bundled archive to `target/alpha2-native-release/archives/`, its members recorded as root's. [`release/ffmpeg-lgpl/README.md`](../release/ffmpeg-lgpl/README.md) describes what it holds. Keep the SDK cache's `bin/` off `PATH` outside the build: on Windows it holds the FFmpeg DLLs, which every program started from such a shell would then load.

`scripts/packaging/install-journeys.sh <dir>` installs a packaging job's outputs (the linux-x64 archive, the wheels and the `npm pack` tarball of `@alpha2-sh/node`) in containers: Debian as root, through a proxy, Alpine (refused: musl), the wheel on Debian (`python:3.12-slim`), AlmaLinux 9 (refused: glibc older than the floor), AlmaLinux 8 (where pip refuses the client too) and Ubuntu without a CA store. `scripts/packaging/serve-mirror.mjs` and `forward-proxy.mjs` are the mirror and proxy it uses; `unicode-cache-install.mjs` installs into caches named outside the ANSI code page, which the Windows packaging job runs.

## Versions

`npm run version:set -- <x.y.z>` sets one version in the Cargo workspace and the plugin workspace, each crate's exact requirement (`=x.y.z`) on its siblings, the npm packages and their pins on each other, and the Python package's `alpha2-host` pin (the Python package takes its own version from Cargo), then updates `Cargo.lock`, `fuzz/Cargo.lock`, `plugins/Cargo.lock` and `package-lock.json`. The release workflow refuses a tag that does not match it.
