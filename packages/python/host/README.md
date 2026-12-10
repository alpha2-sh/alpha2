# alpha2-host wheels

`build_wheel.py` repackages a bundled native release archive (produced by `scripts/build-native-release.sh`) into the `alpha2-host` platform wheel that the `alpha2` Python package depends on:

```sh
python packages/python/host/build_wheel.py alpha2-0.4.2-linux-x64-bundled.tar.gz dist/
# dist/alpha2_host-0.4.2-py3-none-manylinux_2_35_x86_64.whl
```

- Copies `bin/`, `lib/`, `licenses/`, and `compliance/` under `alpha2_host` (omitting Windows `bin/*.pdb` debug symbols). Nothing is rebuilt or relinked, and `auditwheel` is not used: the binary loads shared FFmpeg libraries from `$ORIGIN/../lib` (`@loader_path/../lib` on macOS) so they remain replaceable under the LGPL.
- Wheels contain no symlinks: each shared library is stored under its soname (`libavutil.so.60`), omitting unversioned development links.
- The platform tag is derived from the binaries: highest required `GLIBC_` symbol version on Linux (`manylinux_2_<n>`), Mach-O minimum OS on macOS, and `win_amd64` on Windows.
- `alpha2_host.host_path()` is queried by `alpha2` after `ALPHA2_HOST_PATH` and before the shared cache, and is used only when `alpha2_host.__version__` matches `alpha2`.
- Wheel versions use PEP 440 spelling (`0.5.0-rc.1` -> `0.5.0rc1`), while `__version__` keeps the archive version. Builds are deterministic (`SOURCE_DATE_EPOCH`, default `1980-01-01`).
- Wheels larger than 5/6 of PyPI's 100 MB limit fail the build.

Tests live in `packages/python/alpha2/tests/test_host_wheel.py`.
