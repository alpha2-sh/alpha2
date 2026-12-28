# alpha2 LGPL FFmpeg 8 runtime

alpha2 does not track FFmpeg binaries in Git. `manifest.toml` locks the shared-SDK release used to build and package native releases: the upstream `repository` and `release_tag`, platform archive and report hashes, FFmpeg `source_tag` and signature identity, seven-library ABI, license policy, OS floors, and ordered `patches` (each referencing an upstream commit or `pending`). `scripts/fetch-ffmpeg-sdk.sh` reads `manifest.toml` and downloads the verified SDK into `target/ffmpeg-sdk-cache/` (never committed).

## Policy enforcement

`verify-runtime.sh` enforces the policy defined in `manifest.toml`: required and forbidden configure options, the seven-library target ABI, and required notices. Both `scripts/fetch-ffmpeg-sdk.sh` (on SDK download) and `scripts/build-native-release.sh` (on archive packaging) run it.

## Local use

```sh
# Print the extracted SDK directory (target defaults to host).
scripts/fetch-ffmpeg-sdk.sh linux-x64

# Build the self-contained bundled release archive.
scripts/build-native-release.sh bundled linux-x64

# Print the release archive name without building.
ALPHA2_RELEASE_PLAN=1 scripts/build-native-release.sh bundled win-x64
```

No release archive links a system FFmpeg (no supported distro ships FFmpeg ABI 62, and Windows DLL search order checks the current working directory before `PATH`). To build against a system FFmpeg 8.1 or a later 8.x release, run `cargo install alpha2-host`.

Each bundled archive ships the seven locked LGPL shared libraries in a private runtime layout:

- Linux: `bin/alpha2` uses `$ORIGIN/../lib` RUNPATH.
- macOS: `bin/alpha2` uses `@executable_path/../lib`, and every FFmpeg install name is `@rpath/`; sign the dylibs before signing the executables or archive.
- Windows: the seven DLLs live beside `alpha2.exe` in `bin/`.

## Archive verification

`smoke-archive.sh` verifies every bundled archive in a clean directory with no loader overrides:

- Unsets `LD_LIBRARY_PATH` and `DYLD_*`; on Linux also bypasses the `ld.so` cache and verifies every FFmpeg library resolves inside the archive; on macOS asserts `@rpath/` install names; on Windows restricts `PATH` to system directories.
- Runs `alpha2 features` (must list `hwdecode`, `hwencode`, `timeline`), `alpha2-host serve` (`capabilities` on CPU), and `alpha2-host export --renderer cpu` on `tests/cases/host-parity-complex-project.json`. Pass `--loader-only` to skip binary execution when testing stand-in executables.

## Compliance and library replacement

- Headers, pkg-config files, and import libraries are build inputs only and are excluded from runtime archives.
- Every archive includes the lock file, platform configure/runtime audit, source/provenance record, alpha2 third-party notices, and notices for FFmpeg, zlib, dav1d, libopus, libvpx, and SVT-AV1 (plus Vulkan-Headers on Linux, nv-codec-headers on Linux/Windows, and DirectX Shader Compiler on Windows).
- Users may replace the bundled shared libraries with another build of the same FFmpeg 8.1.x series and configuration; other series can alter struct layouts read by hardware paths. Patent and codec distribution obligations remain the distributor's responsibility.

## Signing on macOS

The macOS archive is signed ad hoc, so replacing a library requires only an ad hoc re-sign (`codesign --force --sign - <library>`). An application bundling the host ([Signing the macOS host into an application](../../docs/native.md#signing-the-macos-host-into-an-application)) selects one of two entitlement sets:

- Library validation enabled (`release/macos/library-validation.entitlements`, no entitlement): the host loads only same-team code. Replacing an FFmpeg library requires re-signing both the library and the host with a user identity (which voids notarization), and neither Cisco's OpenH264 nor fetched native plugins (signed ad hoc by the plugin cache) can load.
- Library validation disabled (`release/macos/disable-library-validation.entitlements`): replaced FFmpeg libraries, Cisco's OpenH264 and fetched native plugins load with any valid signature.

Integrators choose which entitlement set to ship and document library replacement accordingly.
