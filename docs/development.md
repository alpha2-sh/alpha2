# Development

How to build alpha2 from a checkout and run its checks on one machine.

## Prerequisites

| Requirement | Linux (Ubuntu) | macOS (Apple silicon) | Windows (x64) |
| --- | --- | --- | --- |
| Rust | `rustup` | `rustup` | `rustup` |
| C toolchain | `clang` | Xcode Command Line Tools | Visual Studio Build Tools (MSVC) and LLVM |
| Other packages | `pkg-config libasound2-dev` | `brew install pkg-config` | Git for Windows (run commands in Git Bash) |
| GPU without a GPU | `mesa-vulkan-drivers libegl1 libegl-mesa0` | not needed | not needed |
| JavaScript | Node.js 22 | Node.js 22 | Node.js 22 |

- `rustup` installs the pinned toolchain (`rust-toolchain.toml`: Rust 1.99.0 with clippy, rustfmt, `llvm-tools`, and `wasm32-unknown-unknown`) on the first `cargo` command.
- `bindgen` requires `clang`: on Windows, add LLVM's `bin/` to `PATH` or set `LIBCLANG_PATH`.
- The npm build requires two pinned cargo tools:

  ```sh
  cargo install wasm-bindgen-cli --version 0.2.128 --locked
  cargo install cargo-about --version 0.9.2 --locked --features cli
  ```

- Browser checks require Chrome or Chromium (`ALPHA2_PARITY_CHROME` overrides the binary). Use `--browser edge|firefox|safari` (or `ALPHA2_BROWSER`) for other browsers: Edge (`ALPHA2_EDGE`) via DevTools, Firefox via geckodriver (`ALPHA2_GECKODRIVER`, `ALPHA2_FIREFOX`), and Safari via safaridriver (`ALPHA2_SAFARIDRIVER`).

## FFmpeg

The native crates (`alpha2-ffmpeg-bridge`, `alpha2-native`, `alpha2-native-gpu`, `alpha2-host`) link FFmpeg 8.1 or a later 8.x release. Development and CI use the pinned LGPL FFmpeg SDK in `release/ffmpeg-lgpl/manifest.toml`. `scripts/fetch-ffmpeg-sdk.sh` downloads it once into `target/ffmpeg-sdk-cache/`, verifies it, and prints its directory.

Set the environment in each build shell:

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

- On macOS, `FFMPEG_PKG_CONFIG_PATH` prevents accidentally linking a Homebrew FFmpeg (`otool -L target/debug/alpha2-host` confirms linked libraries).
- Linux and macOS link FFmpeg dynamically via pkg-config by default; Windows links statically unless `FFMPEG_LINK_MODE=dynamic` is set (required for the SDK's import libraries).
- At runtime, binaries locate shared FFmpeg libraries via `LD_LIBRARY_PATH` (Linux), `PATH` (Windows), or embedded rpath (macOS).
- The 46 SDK-free crates in root `Cargo.toml` `default-members` (engine, renderer, wasm bindings, host support crates, mobile, Python bindings, tests) build and lint without FFmpeg or Vulkan SDKs (`cargo check`, `cargo test`, `npm run lint:rust:core`). Full native builds including `alpha2-ffmpeg-bridge`, `alpha2-native`, `alpha2-native-gpu`, `alpha2-host`, and `tests/alloc_budget` use `--workspace` or `npm run lint:rust`.

## Building

```sh
cargo check                               # 46 SDK-free default-members (no FFmpeg/Vulkan SDK needed)
cargo build --workspace                   # every crate, debug (needs FFmpeg/Vulkan SDK)
cargo build --release -p alpha2-host      # the project renderer
npm ci
npm run build                             # the wasm engine and the four npm packages
```

`npm run build` runs `wasm-bindgen`, generates crate license notices with `cargo-about`, and builds all packages in `packages/`. Incremental builds stamp `wasm-build-stamp.json` in cargo's target directory so unchanged modules and licenses are skipped; pass `npm run build:wasm --workspace alpha2 -- --clean` for a full rebuild.

## Tests

### Rust

```sh
cargo test --workspace --all-features --no-fail-fast
cargo test --workspace --no-default-features --no-fail-fast
```

- `--no-fail-fast` continues across failing test binaries so every crate reports.
- `alpha2-test-watchdog` (`cargo build -p alpha2-test-support --bin alpha2-test-watchdog`): set as `CARGO_TARGET_<TRIPLE>_RUNNER` (used in CI) to dump thread stacks (`gdb`/`eu-stack`, `lldb`/`sample`, `cdb`) and stop a test exceeding `ALPHA2_TEST_WATCHDOG_SECS` (default `600`; `0` disables).
- Timing-sensitive tests require release builds (`cargo test --release --workspace --all-features`).
- `scripts/check-extension-features.sh` and `scripts/check-native-features.sh` verify building each extension format and native feature in isolation.
- `scripts/miri.sh` runs `cargo +nightly miri test` on `alpha2-audio-worklet`, `alpha2-plugin-abi`, `alpha2-plugin-sdk --features testing`, and plugin fixtures (`alpha2-plugin-fixture-digest`, `alpha2-plugin-fixture-scripted`).
- CI Valgrind covers `alpha2-ffmpeg-bridge`, `alpha2-native`, `alpha2-os` (`--lib --bins --tests`), and `alpha2-native-gpu --lib`.
- Fuzz targets in `fuzz/` run via `scripts/fuzz.sh` (including `container_audio` with `OggS` prefix coverage, `compose_template`, and `audio_worklet`); a name that is not a `[[bin]]` of `fuzz/Cargo.toml` fails before anything runs, and a target without a seed recipe runs from the shared seeds (`tests/corpus/hostile/<target>/` and `ALPHA2_FUZZ_SEEDS`). Check `fuzz/deny.toml` with `cargo deny --manifest-path fuzz/Cargo.toml check bans licenses sources`.
- `scripts/pack-plugins.sh --fixtures <dir>` pre-packs all first-party plugins and fixtures for `ALPHA2_PLUGINS_DIR=<dir>`. Use `--fast` (or `ALPHA2_PLUGINS_FAST=1`) to skip LTO for local test runs only (never for publishing).

### GPU

Renderer and engine tests require a GPU adapter (DX12 on Windows, Metal on macOS, Vulkan then GL on Linux; lavapipe on GPU-less Linux). Select an adapter with `ALPHA2_GPU_ADAPTER` (index or substring) or override backend with `WGPU_BACKEND`:

```sh
WGPU_BACKEND=vulkan cargo test -p alpha2-render -p alpha2-engine -- --test-threads=1   # or metal, dx12, gl
```

- **Software adapter pins**: `alpha2-host` defaults to CPU rendering when no hardware GPU exists (`ALPHA2_RENDERER=auto`), and `ALPHA2_RENDERER=gpu` refuses unpinned software adapters. Host GPU tests on headless machines therefore need a per-OS pin (never workflow-wide in CI):
  - Linux: `ALPHA2_GPU_ADAPTER=llvmpipe` (covers lavapipe and Mesa GL llvmpipe).
  - Windows: `ALPHA2_GPU_ADAPTER="Microsoft Basic Render"` (WARP).
  - macOS: none needed (Metal is always hardware).
- **CPU renderer and parity**: set `ALPHA2_RENDERER=cpu` to run host tests on the CPU renderer. Run `cargo test -p alpha2-render --lib cpu_` to verify CPU vs GPU pass parity; failures dump images to `target/cpu-parity/`. Tolerances adapt to measured device filter/`pow` precision; set `ALPHA2_PARITY_REPORT=<file>` to append JSONL comparison metrics.
- **Windows DXC**: `alpha2-host` requires DXC for DX12 shaders (`ALPHA2_DXC_PATH="$(scripts/fetch-dxc.sh)"`); without it, library tests fall back to FXC (printed in the test header).
- **Host binary**: `cargo test` builds `alpha2-host` with test features into `target/<profile>/alpha2-host`; scripts invoking that binary directly should run `cargo build -p alpha2-host` first.
- **Goldens and intermediates**: goldens live in `tests/golden/` (`ALPHA2_UPDATE_GOLDENS=1` rewrites them; `ALPHA2_GOLDEN_ACTUAL_DIR=<dir>` saves mismatches). `ALPHA2_TEST_INTERMEDIATE=rgba8unorm` tests the 8-bit intermediate format.
- **Validation and GPU export scripts**:
  - `npm run test:gpu-validation`: runs GPU tests under backend validation layers (`-- --release`, `--shard <i>/<n>`); Vulkan shader cache lives in `target/gpu-validation-cache/`.
  - Test builds read `ALPHA2_VALIDATION_LOG` (`off`; `report`, the default, prints validation messages; `fail` also fails the test that caused an error; another value panics) and `ALPHA2_VALIDATION_REPORT` (a file the messages are appended to as JSONL).
  - `npm run test:gpu-export`: tests GPU-resident export through one `alpha2-host serve` session (`--repeats`, `--standalone-cancels <n>` default `4`, `--shard <i>/<n>`, `--skip-build`). `npm run test:vulkan-validation` accepts `--shard` and `--skip-build`.
- **Capability skips**: unavailable capabilities skip with names defined in `tests/capabilities.json`. Set `ALPHA2_REQUIRE=<comma list>` (e.g., `videotoolbox,gpu-resident` on macOS or `d3d12-video,d3d12-encode,gpu-resident` on Windows; unknown names fail immediately) to turn skips into failures. `ALPHA2_SKIP_LOG=<absolute path>` logs skips as JSONL across Rust, JS, and Python; summarize with `node scripts/skip-log-summary.mjs <path>`.

### JavaScript and the browser

After `npm run build`:

```sh
npm run test:js            # package, script, and editor unit tests
npm run test:wasm-parity   # packaged wasm against native pins
npm run test:host-parity   # alpha2-host against browser engine in Chrome
npm run test:wasm-browser  # browser cases in Chrome
npm run test:node-e2e      # @alpha2-sh/node driving a debug alpha2-host
npm run test:package       # npm tarball contents and exports
```

- **Chrome/Edge GPU stack**: `ALPHA2_CHROME_GPU` selects `machine` (default on macOS/Windows), `swiftshader` (default on Linux), or `none` (CPU fallback). `ALPHA2_CHROME_GPU_FLAGS` overrides all GPU flags (e.g., `"--use-angle=vulkan --enable-features=Vulkan"`).
- **Linux real-GPU browser runs**: `machine` needs a headed Chrome on DRI3 (Xvfb hangs on Mesa Vulkan). Use `scripts/run-with-gpu-display.sh [--gpu amd|nvidia|any] <command>` (requires `weston`, plus `bwrap` for `--gpu amd`).
- **Browser modes**: `ALPHA2_BROWSER_HEADED=1` shows a window (required for WebGPU in Firefox on macOS; Safari is always headed). `ALPHA2_BROWSER_SETTINGS=stock` disables harness Chrome flags and Firefox prefs (default `harness`). Every run prints a `browser-run:` probe line and writes full reports to `target/browser-reports/`.
- **Safari**: requires `safaridriver --enable`, Develop > Allow Remote Automation, and the same user logged in with the console unlocked; a locked console fails the run. Keep Safari's window uncovered: a covered page counts as hidden and gets no animation frames, and a case that fails there says so. The scripts then also run over SSH. Where an SSH or CI session gets no automation session, use `scripts/macos-gui-run.sh <log> <command>` from a checkout outside `~/Documents`, `~/Desktop`, and `~/Downloads`.
- **Runner options**:
  - `ALPHA2_REQUIRE=wasm,browser` fails instead of skipping when wasm or browser is missing.
  - `scripts/test-wasm-browser.mjs` (or `ALPHA2_SKIP_BUILD=1 npm run test:wasm-browser` / `npm run test:wasm-browser:run`) accepts `--concurrency <n>` (up to 4 Chrome/Edge, 1 Firefox/Safari), `--shard <i>/<n>`, `--filter <pattern>`, `--tier <full|fast>`, `--skip-build`, and `--no-reuse`.
  - `scripts/test-host-cli-parity.mjs` accepts `--release` (`ALPHA2_HOST_PROFILE=release`), `--skip-build`, `ALPHA2_HOST_BINARY`, and `ALPHA2_MEDIA_BINARY` (`npm run test:host-parity:release` builds and runs release parity).
  - `scripts/test-clean-consumers.sh` tests packed npm tarballs and a clean Rust consumer (`--no-rust`, `--rust-only`, `ALPHA2_CONSUMER_TARGET_DIR`, `--no-editor-browser`).

### Mobile targets

Mobile crates build for `aarch64-apple-ios`, `aarch64-apple-ios-sim`, `aarch64-linux-android`, and `x86_64-linux-android` (`rustup target add <triple>`). Never enable `alpha2-native-gpu`'s `hwdevice` feature for mobile targets (it links FFmpeg).

- **iOS**: build on macOS with Xcode.
- **Android**: requires NDK r30 and API 29 clang + bindgen sysroot:

  ```sh
  tc=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64   # darwin-x86_64 on macOS
  export CC_aarch64_linux_android=$tc/bin/aarch64-linux-android29-clang \
    AR_aarch64_linux_android=$tc/bin/llvm-ar \
    CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$tc/bin/aarch64-linux-android29-clang \
    BINDGEN_EXTRA_CLANG_ARGS_aarch64_linux_android=--sysroot=$tc/sysroot
  cargo clippy -p alpha2-os -p alpha2-native-gpu -p alpha2-extensions -p alpha2-text \
    --all-targets --target aarch64-linux-android -- -D warnings
  ```

- **Running Rust tests on devices/simulators**:
  - Android: `scripts/android-device-tests.sh <log> <test binary>...` automates pushing fixtures (`tests/corpus`, `tests/cases`, `tests/fonts`, `tests/golden`, and `plugins/first-party/silence/tests/fixtures/speech.wav`) with a `.corpus-sha256` stamp (`ALPHA2_DEVICE_TEST_FORCE_PUSH=1` forces re-push). On emulators, pass `WGPU_DEBUG=0` for debug builds; on phones, pass `ALPHA2_REQUIRE=ahb-import` to require zero-copy Vulkan hardware-buffer import (`alpha2-native-gpu` `ahb-import`).
  - iOS simulator: `SIMCTL_CHILD_ALPHA2_TESTS_DIR=$PWD/tests xcrun simctl spawn <device> <binary>` (`alpha2-apple-media` tests also run natively on macOS with `cargo test`).
  - Long mobile plugin runs (`plugin_runs_tests`, ignored by default, golden files `tests/golden/plugin-run-*.json`): pack with `scripts/pack-plugins.sh <dir> --no-native`, set `ALPHA2_PLUGINS_DIR=<dir>`, and run `cargo test --release -p alpha2-mobile --features plugins --lib plugin_runs_tests -- --ignored` (`ALPHA2_UPDATE_GOLDENS=1` updates goldens on desktop).

#### The Android library

`scripts/build-android.sh` builds the stripped 16 KB-aligned AAR (`arm64-v8a`, `x86_64`) with uniffi Kotlin bindings and `Alpha2Android` into `packages/android/lib/build/outputs/aar/`. Requires `ANDROID_NDK_HOME`, `cargo-ndk`, Gradle >= 8.11, and `ANDROID_HOME`.

- Apps must call `Alpha2Android.init(context)` once at startup and add `net.java.dev.jna:jna:5.17.0@aar` and `org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2`.
- Consumer R8 rules (`lib/consumer-rules.pro`) preserve `com.sun.jna`, JNA subclasses, and `sh.alpha2`.
- Instrumentation tests (library and R8-minified `consumer` app):

  ```sh
  scripts/build-android.sh :lib:assembleDebugAndroidTest
  adb install -r -t packages/android/lib/build/outputs/apk/androidTest/debug/lib-debug-androidTest.apk
  adb shell am instrument -w sh.alpha2.test/androidx.test.runner.AndroidJUnitRunner

  scripts/build-android.sh :consumer:assembleRelease :consumer:assembleReleaseAndroidTest
  adb install -r packages/android/consumer/build/outputs/apk/release/consumer-release.apk
  adb install -r -t packages/android/consumer/build/outputs/apk/androidTest/release/consumer-release-androidTest.apk
  adb shell am instrument -w sh.alpha2.consumer.test/androidx.test.runner.AndroidJUnitRunner
  ```

- Both mobile build scripts bundle crate license notices when `ALPHA2_NOTICES` is set (`node scripts/crate-licenses.mjs --target <triple> --out <file> alpha2-mobile`, adding `--features plugins` for `--plugins` builds): under `META-INF/alpha2/` in the AAR and beside `PrivacyInfo.xcprivacy` in each XCFramework slice.

#### The Swift package

On macOS, `scripts/build-ios.sh` builds `Alpha2FFI.xcframework` (with `PrivacyInfo.xcprivacy`) and Swift bindings in `packages/swift`. It uses `llvm-nm` (`llvm-tools`) to reject undeclared required-reason API imports. Set `ALPHA2_IOS_SLICES` (default `"aarch64-apple-ios aarch64-apple-ios-sim"`) to build a subset.

```sh
scripts/build-ios.sh
cd packages/swift
xcodebuild test -scheme Alpha2 -destination 'platform=iOS Simulator,id=<device>'
```

Standalone device test binaries require `RUSTFLAGS="-C link-arg=-Wl,-rpath,/usr/lib/swift"`. For app lifecycle rules (backgrounding, memory warnings, foreground services), see the [Android](../packages/android/README.md#app-lifecycle) and [Swift](../packages/swift/README.md#app-lifecycle) READMEs.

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

- `npm run format` and `npm run lint:fix` apply fixes (Prettier covers JS/TS only). `scripts/generate-clippy-configs.mjs` syncs all workspace `clippy.toml` files from one source.
- JS workspaces use TypeScript Project References (`tsBuildInfoFile` under `target/tsbuildinfo/`). Root `tsconfig.json`, `tsconfig.scripts.json`, and ESLint resolve live TS sources directly, so `npm run typecheck` (once wasm exists) and `npm run lint` work without building `packages/js/*/dist/`.

## Before a push

| Command | Scope |
| --- | --- |
| `scripts/preflight.sh quick` | Runs CI lint checks plus cross-platform checks: `cargo fmt --all --check`, `generate-clippy-configs.mjs --check`, clippy on workspace/`fuzz`/`plugins`/wasm crates, Windows & macOS targets (`DOCS_RS=1`), Android (when `ANDROID_NDK_HOME` is set), `cargo check --no-default-features`, schema and feature checks, crate packaging (`cargo publish --dry-run --no-verify`), `cargo-deny` (root, `plugins/`, `plugins/mobile-bundle/`, `fuzz/`), TypeScript, ESLint, Prettier, npm package check, `ruff`, and `mypy`. |
| `scripts/preflight.sh full` | Everything in `quick`, plus Rust tests (both feature sets), plugin and determinism tests, release minute-long plugin runs, `npm run build`, `npm run test:js`, `pytest`, and Chrome (SwiftShader) + Firefox browser cases under lavapipe (`ALPHA2_RENDERER=gpu`, `ALPHA2_GPU_ADAPTER=llvmpipe`). Run before pushing a multi-commit merge. |
| `scripts/preflight.sh list` / `<check>...` | Lists all named checks or runs a specific subset. |

Checks whose prerequisites (target, NDK, Python env, build) are absent on the current machine report as skipped.

## CI

One workflow, `ci`, runs on pull requests and on pushes to `main` and `release/v*`. PRs and pushes to `main` run affected areas; pushes to `release/v*`, nightly runs, manual dispatch, and releases run all jobs, and a newer push to a release branch cancels the older push's run. It has two kinds of lanes:

- **Code lanes**: deterministic, code-only jobs. Zero ledger tolerance.
- **Environment lanes** (`browser-platforms`, `mobile-test`, `mobile-test-ios`, `gpu-validation`, `advisories`): macOS VM and Windows browsers, Android emulators, iOS simulator, GPU validation, RustSec advisories. They never run on pull requests; `gh workflow run ci.yml --ref <branch> -f jobs=<job ids>` runs them for a branch. Steps continue on failure and are evaluated against `.github/known-failures.json`. Lanes fail on unlisted failures, failed steps without failed tests, or expired entries.

Releases require `ci`. A release skips running it only when a run of it, at a commit with the tag's tree and not from a pull request, ran and passed every job; a docs-only or partial run does not count. The last push of the release branch gives that run when `main` gets the same tree.

CI policies and reporting:

- **Known-failure ledger** (`.github/known-failures.json`, environment lanes only): entries record `lane`, `test` (or `*` with `maxFailing`), `reason`, date added, and `until` (release that must ship without it; unknown causes expire at the next release). Entries apply while workspace version <= `until`, except during that release's own run. A prerelease such as `0.12.0-rc.1` counts as before `0.12.0`.
- **No auto-retries**: reruns are manual and tracked in flake metrics.
- **Golden variants only a CI runner draws**: `gh workflow run ci.yml --ref <branch> -f jobs=render-goldens -f golden-variant=<variant> -f golden-test=<test path>` redraws the variant on each backend leg whose adapter it covers (other legs fail with the variant's scope) and uploads it as `golden-update-<backend>`; review the tiles and commit the artifact's files.
- **Test reports and flake metrics**: every job uploads `test-report-*` containing `test-report.jsonl` (lane, suite, test, outcome, seconds from `(<seconds>s)` harness lines), `provenance.json`, and the skip log, with top-10 slowest records in the job summary. Nightly runs generate the flake report (`node scripts/ci-flake-report.mjs --branch <branch>`) and run the environment lanes `OBSERVE_NIGHTLY_RUNS` times (default `1`): once in the full `ci` run, then in runs of those lanes alone.
- **Lane promotion/demotion**: new lanes start as environment lanes and may become code lanes after 50 consecutive unexplained-failure-free runs. A code lane that flakes twice in 30 days on the same commit must be fixed within a week or demoted to an environment lane. Never fix flakes by widening timeouts or margins.
- **Pinned toolchains**: Linux test browsers (`release/test-browsers/manifest.toml`, `scripts/fetch-test-browsers.sh`), Android NDK (`.github/actions/android-ndk`), and Xcode/simulators (`.github/actions/xcode`) are updated in dedicated commits.

## Release archives

```sh
scripts/build-native-release.sh bundled linux-x64     # or linux-arm64, macos-arm64, win-x64
```

- Extracts the verified FFmpeg SDK cleanly, sets FFmpeg env vars, builds `alpha2` and `alpha2-host` in release (`--locked`, macOS 11.0 minimum), and writes root-owned archives to `target/alpha2-native-release/archives/` (see [`release/ffmpeg-lgpl/README.md`](../release/ffmpeg-lgpl/README.md)). Keep the SDK `bin/` off `PATH` outside builds on Windows.
- `scripts/packaging/install-journeys.sh <dir>` verifies the `linux-x64` archive, Python wheels, and `@alpha2-sh/node` tarball in containers: Debian root, proxy (`scripts/packaging/serve-mirror.mjs`, `forward-proxy.mjs`), Alpine (musl refused), Debian `python:3.12-slim` wheel, AlmaLinux 9 (old glibc refused), AlmaLinux 8 (pip client refused), and Ubuntu without CA store. `unicode-cache-install.mjs` tests non-ANSI cache paths on Windows.

## Versions

`npm run version:set -- <x.y.z>` updates the version across the Cargo and plugin workspaces, exact sibling dependencies (`=x.y.z`), npm packages and inter-package pins, Python's `alpha2-host` pin (Python package version comes from Cargo), and refreshes `Cargo.lock`, `fuzz/Cargo.lock`, `plugins/Cargo.lock`, and `package-lock.json`. The release workflow rejects mismatched tags.
