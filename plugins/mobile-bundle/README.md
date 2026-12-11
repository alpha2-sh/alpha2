# alpha2-mobile-bundle

Mobile static library that links `alpha2-mobile` (`plugins` and `linked-plugins` features) with the eight pure-Rust first-party plugins (`beats`, `scenes`, `silence`, `track`, `denoise`, `object`, `matte`, `faces`) into one archive.

The crate lives in its own Cargo workspace with its own `Cargo.lock` so plugin dependencies stay out of the root engine lockfile while `alpha2-plugin-sdk`'s `staticlib-only` feature applies only to this static build. Neural plugins (`object`, `matte`, `faces`) are built with `default-features = false` so they run on the CPU without `tract-wgpu`. `transcribe` is excluded because it requires a native C++ cross build.

## Regenerating `Cargo.lock`

Copy the root `Cargo.lock` before resolving so every shared engine dependency keeps the exact version shipped in the default mobile library:

```sh
cp Cargo.lock plugins/mobile-bundle/Cargo.lock
cargo metadata --manifest-path plugins/mobile-bundle/Cargo.toml --format-version 1 > /dev/null
```

Run `scripts/preflight.sh bundle-fmt bundle-clippy deny` after updating the lockfile.
