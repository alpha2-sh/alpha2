"""Downloads ``alpha2-host`` into the cache shared with every alpha2 client.

The layout matches ``@alpha2-sh/node``: archives unpack into
``<cache>/alpha2-<version>-<target>-bundled/`` and OpenH264 into
``<cache>/openh264-<version>-<target>/``.
"""

from __future__ import annotations

import base64
import bz2
import contextlib
import functools
import glob
import hashlib
import http.client
import importlib.resources
import json
import os
import platform
import re
import secrets
import shutil
import ssl
import subprocess
import sys
import sysconfig
import tarfile
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import warnings
import zipfile
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from importlib.resources.abc import Traversable
from pathlib import Path
from typing import Literal

from . import _native
from .errors import Alpha2HostInstallError

__all__ = [
    "HOST_DOWNLOAD_URL",
    "LINUX_GLIBC_FLOOR",
    "OPENH264_DOWNLOAD_URL",
    "InstallResult",
    "OpenH264InstallResult",
    "cached_host_binary",
    "host_cache_directory",
    "host_executable_name",
    "host_target",
    "install_host",
    "install_openh264",
    "package_version",
]

HOST_DOWNLOAD_URL = "https://github.com/alpha2-sh/alpha2/releases/download"
"""Where release archives are downloaded from: ``<base>/v<version>/<archive>``."""

LINUX_GLIBC_FLOOR = "2.35"
"""The oldest glibc the Linux archives run on."""

_MACHINES = {"amd64": "x86_64", "x64": "x86_64", "arm64": "aarch64"}


@functools.cache
def _linux_libc() -> tuple[str, str | None]:
    if sys.platform == "win32":
        return "unknown", None
    try:
        reported = os.confstr("CS_GNU_LIBC_VERSION")
    except (ValueError, OSError):
        reported = None
    if reported and reported.startswith("glibc "):
        return "glibc", reported.split()[1]
    return ("musl" if glob.glob("/lib/ld-musl-*.so.1") else "unknown"), None


@functools.cache
def _apple_silicon() -> bool:
    try:
        completed = subprocess.run(
            ["/usr/sbin/sysctl", "-n", "hw.optional.arm64"],
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError:
        return False
    return completed.stdout.strip() == "1"


def _this_machine() -> tuple[str, str]:
    if sys.platform == "win32":
        name = sysconfig.get_platform()
        return sys.platform, {"win-amd64": "amd64", "win-arm64": "arm64"}.get(name, name)
    return sys.platform, platform.machine()


def _target_for(system: str, machine: str) -> tuple[str | None, str]:
    machine = machine.lower()
    unpublished = f"no alpha2-host archive is published for {system}-{machine}"
    if system == "darwin":
        if machine in ("arm64", "aarch64"):
            return "macos-arm64", ""
        if machine in ("x86_64", "amd64"):
            # An x86_64 Python under Rosetta can still start the arm64 host natively.
            if _apple_silicon():
                return "macos-arm64", ""
            return None, "Intel Macs are not supported"
        return None, unpublished
    if system == "win32":
        if machine in ("amd64", "x86_64", "x64"):
            return "win-x64", ""
        if machine in ("arm64", "aarch64"):
            return None, (
                "there is no Windows on ARM alpha2-host; an x64 Node.js/Python runs the x64 host "
                "under emulation (not supported or tested)"
            )
        return None, unpublished
    if system.startswith("linux"):
        machine = _MACHINES.get(machine, machine)
        if machine == "x86_64":
            return "linux-x64", ""
        if machine == "aarch64":
            return "linux-arm64", ""
    return None, unpublished


def host_executable_name() -> str:
    return "alpha2-host.exe" if sys.platform == "win32" else "alpha2-host"


def host_target(system: str | None = None, machine: str | None = None) -> str | None:
    """The release target that carries ``alpha2-host``, such as ``macos-arm64``.

    For this interpreter, or for ``system`` (``sys.platform``) and ``machine``
    (``platform.machine()``). ``None`` when no archive is published for them.
    """
    this_system, this_machine = _this_machine()
    target, _ = _target_for(
        system if system is not None else this_system,
        machine if machine is not None else this_machine,
    )
    return target


def _version_tuple(version: str) -> tuple[int, ...]:
    return tuple(int(part) for part in re.findall(r"\d+", version))


def _install_target(version: str | None) -> str:
    system, machine = _this_machine()
    target, refusal = _target_for(system, machine)
    if target is None:
        raise Alpha2HostInstallError("UNSUPPORTED_PLATFORM", refusal)
    if system.startswith("linux"):
        kind, libc_version = _linux_libc()
        if kind != "glibc" or libc_version is None:
            library = (
                "is musl (Alpine and other musl distributions are not supported)"
                if kind == "musl"
                else "is not glibc"
            )
            raise Alpha2HostInstallError(
                "UNSUPPORTED_PLATFORM",
                f"alpha2-host is built for glibc {LINUX_GLIBC_FLOOR} or later; "
                f"this system's C library {library}",
            )
        if _version_tuple(libc_version) < _version_tuple(LINUX_GLIBC_FLOOR):
            host = f"alpha2-host {version}" if version else "alpha2-host"
            raise Alpha2HostInstallError(
                "UNSUPPORTED_PLATFORM",
                f"{host} needs glibc {LINUX_GLIBC_FLOOR} or later; this system has glibc "
                f"{libc_version}. Build it from source (cargo install alpha2-host with the "
                "development files of FFmpeg 8.1 or a later 8.x release) and set ALPHA2_HOST_PATH",
            )
    return target


def _is_store_python() -> bool:
    return "WindowsApps" in Path(sys.prefix).parts or (
        "PythonSoftwareFoundation.Python." in sys.prefix
    )


_STORE_PYTHON_WARNING = (
    "this is the Microsoft Store Python: Windows keeps what it writes under %LOCALAPPDATA% "
    "private to it, so other alpha2 clients will not see this install; set "
    "ALPHA2_HOST_CACHE_DIR to a folder outside %LOCALAPPDATA% to share it"
)


def _warn_if_private(cache: Path) -> None:
    local = os.environ.get("LOCALAPPDATA", "")
    if not local.strip() or not _is_store_python():
        return
    if os.path.normcase(os.path.abspath(cache)).startswith(
        os.path.normcase(os.path.abspath(local)) + os.sep
    ):
        warnings.warn(RuntimeWarning(_STORE_PYTHON_WARNING), stacklevel=3)


def host_cache_directory(cwd: str | os.PathLike[str] | None = None) -> Path:
    """The directory :func:`install_host` unpacks archives into and the client looks in.

    ``ALPHA2_HOST_CACHE_DIR`` when it is set (relative to ``cwd``), else ``alpha2`` in the
    platform's cache directory: ``$XDG_CACHE_HOME`` or ``~/.cache`` on Linux,
    ``~/Library/Caches`` on macOS, ``%LOCALAPPDATA%`` on Windows.
    """
    from_environment = os.environ.get("ALPHA2_HOST_CACHE_DIR", "")
    if from_environment.strip():
        return Path(cwd or os.getcwd(), from_environment).resolve()
    if sys.platform == "win32":
        local = os.environ.get("LOCALAPPDATA", "")
        base = Path(local) if local.strip() else Path.home() / "AppData" / "Local"
        return base / "alpha2"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Caches" / "alpha2"
    xdg = os.environ.get("XDG_CACHE_HOME", "")
    base = Path(xdg) if xdg and os.path.isabs(xdg) else Path.home() / ".cache"
    return base / "alpha2"


def package_version() -> str | None:
    """The matching ``alpha2-host`` version, spelled as Cargo does (``0.5.0-rc.1``)."""
    return _native.__version__


def _archive_base(version: str, target: str) -> str:
    return f"alpha2-{version}-{target}-bundled"


def cached_host_binary(cache_directory: str | os.PathLike[str]) -> Path | None:
    """The installed ``alpha2-host`` of this package's version, or ``None``."""
    version = package_version()
    target = host_target()
    if version is None or target is None:
        return None
    candidate = (
        Path(cache_directory) / _archive_base(version, target) / "bin" / host_executable_name()
    )
    return candidate if candidate.is_file() else None


@dataclass(frozen=True)
class InstallResult:
    """What :func:`install_host` installed."""

    host_path: Path
    """The installed ``alpha2-host``."""
    directory: Path
    """The archive's directory in the cache, which holds ``bin/`` and ``lib/``."""
    downloaded: bool
    """Whether it was downloaded now; ``False`` when it was already installed."""
    verified_by: Literal["release-pin", "checksums"] | None
    """``"release-pin"`` (the SHA-256 the package pins), ``"checksums"`` (the release's
    ``checksums.sha256``, when unpinned), or ``None`` when nothing was downloaded."""


def _pins_file() -> Traversable:
    return importlib.resources.files("alpha2") / "_host_archives.json"


def _pinned_archive_sha256(version: str, target: str) -> str | None:
    file = _pins_file()
    try:
        text = file.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except (OSError, UnicodeDecodeError) as error:
        raise _pins_error(file, str(error)) from error
    try:
        pins = json.loads(text)
    except ValueError as error:
        raise _pins_error(file, str(error)) from error
    if (
        not isinstance(pins, dict)
        or not isinstance(pins.get("version"), str)
        or not isinstance(pins.get("archives"), dict)
    ):
        raise _pins_error(file, "it has no version and archives")
    if pins["version"] != version:
        return None
    pinned = pins["archives"].get(target)
    if pinned is None:
        return None
    if not isinstance(pinned, str) or not re.fullmatch(r"[0-9a-f]{64}", pinned):
        raise _pins_error(file, f"its {target} entry is not a SHA-256")
    return pinned


def _pins_error(file: Traversable, reason: str) -> Alpha2HostInstallError:
    return Alpha2HostInstallError(
        "CHECKSUM_MISMATCH",
        f"cannot read the release pins in {file} ({reason}); reinstall the alpha2 package",
    )


def install_host(
    *,
    cache_directory: str | os.PathLike[str] | None = None,
    force: bool = False,
    download_url: str | None = None,
    on_progress: Callable[[int, int | None], None] | None = None,
    cancel: threading.Event | None = None,
) -> InstallResult:
    """Download and atomically unpack the native archive for this package version and platform.

    - ``download_url``: mirror URL (defaults to ``ALPHA2_HOST_DOWNLOAD_URL`` or
      :data:`HOST_DOWNLOAD_URL`). Verified against the wheel's SHA-256 pin or ``checksums.sha256``.
    - ``force``: re-download even if already installed (leaves running copies intact).
    - ``on_progress(received, total)``: byte progress callback (``total`` may be ``None``).
    - ``cancel``: event that aborts the install when set.
    - Honors ``HTTPS_PROXY``/``HTTP_PROXY``/``NO_PROXY`` and system CA certificates; Linux requires
      glibc >= :data:`LINUX_GLIBC_FLOOR`. Raises :class:`~alpha2.Alpha2HostInstallError`.
    """
    version = package_version()
    if version is None:
        raise Alpha2HostInstallError("UNSUPPORTED_PLATFORM", "cannot read this package's version")
    target = _install_target(version)

    cache = Path(cache_directory) if cache_directory is not None else host_cache_directory()
    _warn_if_private(cache)
    base = _archive_base(version, target)
    directory = cache / base
    host_path = directory / "bin" / host_executable_name()
    if not force and host_path.is_file():
        return InstallResult(host_path, directory, downloaded=False, verified_by=None)

    pinned = _pinned_archive_sha256(version, target)
    archive = f"{base}.{'zip' if target == 'win-x64' else 'tar.gz'}"
    from_environment = os.environ.get("ALPHA2_HOST_DOWNLOAD_URL", "")
    url = download_url or (from_environment if from_environment.strip() else HOST_DOWNLOAD_URL)
    release_url = f"{url.rstrip('/')}/v{version}"
    source = _Source("host", _address_name(download_url, "ALPHA2_HOST_DOWNLOAD_URL"))

    staging = _staging_directory(cache, base)
    try:
        expected = pinned
        if expected is None:
            listing = _download_text(f"{release_url}/checksums.sha256", source, cancel)
            expected = _checksum_of(listing, archive)
            if expected is None:
                listed = _shown_url(f"{release_url}/checksums.sha256", source.name)
                raise Alpha2HostInstallError("DOWNLOAD_FAILED", f"{listed} lists no {archive}")
        archive_path = staging / archive
        actual = _download_file(
            f"{release_url}/{archive}", archive_path, cache, source, on_progress, cancel
        )
        if actual != expected:
            expects = "checksums.sha256 says" if pinned is None else "the release pins"
            raise Alpha2HostInstallError(
                "CHECKSUM_MISMATCH", f"{archive} has SHA-256 {actual}; {expects} {expected}"
            )
        unpacked = staging / "unpacked"
        with _in_cache(cache):
            unpacked.mkdir()
        _extract(archive_path, unpacked)
        staged = unpacked / base
        if not (staged / "bin" / host_executable_name()).is_file():
            raise Alpha2HostInstallError(
                "EXTRACT_FAILED", f"{archive} does not hold {base}/bin/{host_executable_name()}"
            )
        downloaded = _replace_directory(
            staged, directory, force=force, is_installed=host_path.is_file
        )
        verified_by: Literal["release-pin", "checksums"] | None = None
        if downloaded:
            verified_by = "checksums" if pinned is None else "release-pin"
        return InstallResult(host_path, directory, downloaded, verified_by)
    finally:
        shutil.rmtree(staging, ignore_errors=True)


OPENH264_VERSION = "2.7.0"
"""The OpenH264 release :func:`install_openh264` installs."""

OPENH264_DOWNLOAD_URL = "https://ciscobinary.openh264.org"
"""Where Cisco publishes its OpenH264 binaries: ``<base>/<archive>``."""

OPENH264_NOTICE = "OpenH264 Video Codec provided by Cisco Systems, Inc."
"""Text Cisco's binary licence requires wherever the user controls the codec."""

OPENH264_LICENSE_URL = "https://www.openh264.org/BINARY_LICENSE.txt"
"""Cisco's licence for its OpenH264 binaries."""


@dataclass(frozen=True)
class _OpenH264Archive:
    archive: str
    archive_sha256: str
    library: str
    library_sha256: str


# Mirrors release/openh264/manifest.toml, which the package does not ship.
_OPENH264_TARGETS: dict[str, _OpenH264Archive] = {
    "linux-x64": _OpenH264Archive(
        "libopenh264-2.7.0-linux64.8.so.bz2",
        "44ad0dd2c5af2bac84d26f89f2eb4e268708b8739323d15d33837f7221ce4980",
        "libopenh264-2.7.0-linux64.8.so",
        "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3",
    ),
    "linux-arm64": _OpenH264Archive(
        "libopenh264-2.7.0-linux-arm64.8.so.bz2",
        "74c7a1d02003d80daf2b4bc7bbb02f73e5548debd4c158b495e1f83d80ebd136",
        "libopenh264-2.7.0-linux-arm64.8.so",
        "9ac664b0154fd0868491c2a904397b8a05779874c0603b8b1f16ad15de1ffd82",
    ),
    "macos-arm64": _OpenH264Archive(
        "libopenh264-2.7.0-mac-arm64.dylib.bz2",
        "c9f2338359093a3e0628e01717be373c6948994a6070a706d303f052013e2b5f",
        "libopenh264-2.7.0-mac-arm64.dylib",
        "2e1ae3cd10c08328ca03a1f304fd2a1a2a7e5658c6d5a8582101a963f7995ef0",
    ),
    "win-x64": _OpenH264Archive(
        "openh264-2.7.0-win64.dll.bz2",
        "7073fda55e904ac515f787d9728c4bcf9965ec7c91c9f84eae3f260ef9b9b37c",
        "openh264-2.7.0-win64.dll",
        "0ef5e7f3b38753b15c13afa0418d4d7805fa228e6adfd3e425bbf758cff1c288",
    ),
}


@dataclass(frozen=True)
class OpenH264InstallResult:
    """What :func:`install_openh264` installed."""

    library_path: Path
    """The installed library."""
    directory: Path
    """Its directory in the cache, ``openh264-<version>-<target>/``."""
    downloaded: bool
    """Whether it was downloaded now; ``False`` when it was already installed."""
    version: str
    """The OpenH264 release."""
    notice: str
    """:data:`OPENH264_NOTICE`, which Cisco's licence requires be shown to the user."""


_openh264_installs = 0


def openh264_install_generation() -> int:
    """How many times :func:`install_openh264` downloaded in this process. A host looks for the
    library once, so clients start new hosts after it changes."""
    return _openh264_installs


def install_openh264(
    *,
    cache_directory: str | os.PathLike[str] | None = None,
    force: bool = False,
    download_url: str | None = None,
    on_progress: Callable[[int, int | None], None] | None = None,
    cancel: threading.Event | None = None,
) -> OpenH264InstallResult:
    """Download Cisco's prebuilt OpenH264 software H.264 encoder for this platform.

    - ``download_url``: mirror URL (defaults to ``ALPHA2_OPENH264_DOWNLOAD_URL`` or
      :data:`OPENH264_DOWNLOAD_URL`); both the ``.bz2`` archive and unpacked library are
      hash-checked.
    - ``force``, ``on_progress``, and ``cancel`` behave as in :func:`install_host`.
    - Raises :class:`~alpha2.Alpha2HostInstallError`.
    """
    target = _install_target(package_version())
    entry = _OPENH264_TARGETS.get(target)
    if entry is None:
        raise Alpha2HostInstallError(
            "UNSUPPORTED_PLATFORM", f"there is no OpenH264 binary for alpha2-host on {target}"
        )

    cache = Path(cache_directory) if cache_directory is not None else host_cache_directory()
    _warn_if_private(cache)
    base = f"openh264-{OPENH264_VERSION}-{target}"
    directory = cache / base
    library_path = directory / entry.library

    def installed() -> bool:
        return _sha256_of_file(library_path) == entry.library_sha256

    def result(downloaded: bool) -> OpenH264InstallResult:
        return OpenH264InstallResult(
            library_path, directory, downloaded, OPENH264_VERSION, OPENH264_NOTICE
        )

    if not force and installed():
        return result(False)

    from_environment = os.environ.get("ALPHA2_OPENH264_DOWNLOAD_URL", "")
    url = download_url or (from_environment if from_environment.strip() else OPENH264_DOWNLOAD_URL)
    url = f"{url.rstrip('/')}/{entry.archive}"
    source = _Source("openh264", _address_name(download_url, "ALPHA2_OPENH264_DOWNLOAD_URL"))

    staging = _staging_directory(cache, base)
    try:
        archive_path = staging / entry.archive
        actual = _download_file(
            url, archive_path, cache, source, on_progress, cancel, f"; {entry.archive} is not there"
        )
        if actual != entry.archive_sha256:
            raise Alpha2HostInstallError(
                "CHECKSUM_MISMATCH",
                f"{entry.archive} has SHA-256 {actual}; "
                f"OpenH264 {OPENH264_VERSION} has {entry.archive_sha256}",
            )
        _check_cancel(cancel)
        try:
            library = bz2.decompress(archive_path.read_bytes())
        except (OSError, ValueError, EOFError) as error:
            raise Alpha2HostInstallError(
                "EXTRACT_FAILED", f"cannot decompress {entry.archive}: {error}"
            ) from error
        library_hash = hashlib.sha256(library).hexdigest()
        if library_hash != entry.library_sha256:
            raise Alpha2HostInstallError(
                "CHECKSUM_MISMATCH",
                f"{entry.library} has SHA-256 {library_hash}; "
                f"OpenH264 {OPENH264_VERSION} has {entry.library_sha256}",
            )
        staged = staging / base
        with _in_cache(cache):
            staged.mkdir()
            (staged / entry.library).write_bytes(library)

        downloaded = _replace_directory(staged, directory, force=force, is_installed=installed)
        if downloaded:
            global _openh264_installs
            _openh264_installs += 1
        return result(downloaded)
    finally:
        shutil.rmtree(staging, ignore_errors=True)


def _sha256_of_file(path: Path) -> str | None:
    try:
        data = path.read_bytes()
    except OSError:
        return None
    return hashlib.sha256(data).hexdigest()


def _checksum_of(listing: str, file: str) -> str | None:
    for line in listing.splitlines():
        match = re.fullmatch(r"([0-9a-fA-F]{64}) [ *](.+)", line)
        if match and match.group(2) == file:
            return match.group(1).lower()
    return None


@contextlib.contextmanager
def _in_cache(cache: Path) -> Iterator[None]:
    """Around work on the cache's files, whose failures are ``CACHE_NOT_WRITABLE``."""
    try:
        yield
    except OSError as error:
        raise Alpha2HostInstallError(
            "CACHE_NOT_WRITABLE",
            f"cannot write to the cache directory {cache}: {error}; "
            "set ALPHA2_HOST_CACHE_DIR to a directory with room that can be written to",
        ) from error


def _staging_directory(cache: Path, base: str) -> Path:
    """Inside the cache, so one rename publishes what is staged."""
    with _in_cache(cache):
        cache.mkdir(parents=True, exist_ok=True)
        _remove_stale(cache, base)
        return Path(tempfile.mkdtemp(prefix=".install-", dir=cache))


_DAY_SECONDS = 24 * 60 * 60


def _remove_stale(cache: Path, base: str) -> None:
    try:
        names = os.listdir(cache)
    except OSError:
        return
    now = time.time()
    for name in names:
        if not name.startswith((".install-", f"{base}.old-")):
            continue
        path = cache / name
        try:
            if now - path.stat().st_mtime > _DAY_SECONDS:
                shutil.rmtree(path)
        except OSError:
            pass


_RENAME_DELAYS = (0.05, 0.1, 0.2, 0.4, 0.8, 1.0)
_RENAME_BUDGET = 10.0


def _retries_renames() -> bool:
    return sys.platform == "win32"


def _rename(source: Path, destination: Path) -> None:
    os.rename(source, destination)


def _rename_with_retry(source: Path, destination: Path) -> None:
    waited = 0.0
    attempt = 0
    while True:
        try:
            _rename(source, destination)
            return
        except PermissionError as error:
            delay = _RENAME_DELAYS[min(attempt, len(_RENAME_DELAYS) - 1)]
            transient = getattr(error, "winerror", None) in (None, 5, 32)
            if not _retries_renames() or not transient or waited + delay > _RENAME_BUDGET:
                raise
            time.sleep(delay)
            waited += delay
            attempt += 1


def _replace_directory(
    staged: Path, directory: Path, *, force: bool, is_installed: Callable[[], bool]
) -> bool:
    aside: Path | None = None
    if directory.exists() and (force or not is_installed()):
        aside = directory.with_name(f"{directory.name}.old-{secrets.token_hex(4)}")
        try:
            _rename_with_retry(directory, aside)
        except OSError as error:
            raise Alpha2HostInstallError(
                "EXTRACT_FAILED",
                f"cannot replace {directory}: it is in use (is an alpha2-host from it running?); "
                "the installed copy is unchanged",
            ) from error
    try:
        _rename_with_retry(staged, directory)
    except OSError as error:
        if not force and is_installed():
            return False
        if aside is not None:
            try:
                os.rename(aside, directory)
            except OSError:
                pass
        raise Alpha2HostInstallError(
            "EXTRACT_FAILED", f"cannot move {directory.name} into {directory.parent}: {error}"
        ) from error
    if aside is not None:
        shutil.rmtree(aside, ignore_errors=True)
    return True


_CHUNK = 1 << 16
_TIMEOUT_SECONDS = 60


def _check_cancel(cancel: threading.Event | None) -> None:
    if cancel is not None and cancel.is_set():
        raise Alpha2HostInstallError("ABORTED", "the install was aborted")


_RELEASE_NOT_FOUND = "; the release may not be published yet, or not for this platform"


@functools.cache
def _ssl_context() -> ssl.SSLContext:
    if sys.platform in ("darwin", "win32"):
        try:
            import truststore
        except ImportError:
            return ssl.create_default_context()
        return truststore.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    paths = ssl.get_default_verify_paths()
    has_store = bool(paths.cafile) or bool(paths.capath and _non_empty_directory(paths.capath))
    if has_store or os.environ.get("SSL_CERT_FILE") or os.environ.get("SSL_CERT_DIR"):
        return ssl.create_default_context()
    try:
        import certifi
    except ImportError:
        return ssl.create_default_context()
    return ssl.create_default_context(cafile=certifi.where())


def _non_empty_directory(path: str) -> bool:
    try:
        return any(os.scandir(path))
    except OSError:
        return False


@dataclass(frozen=True)
class _Source:
    kind: Literal["host", "openh264"]
    name: str
    """What a message calls the address when it cannot show it."""


def _address_name(option: str | None, variable: str) -> str:
    if option:
        return "a file from the download address given"
    return f"a file from the address in {variable}"


def _split_url(address: str) -> urllib.parse.SplitResult | None:
    """``None`` for an address that is not a URL."""
    try:
        parts = urllib.parse.urlsplit(address)
        parts.port  # noqa: B018 - raises for a port that is not a number
    except ValueError:
        return None
    if not parts.scheme or re.search(r"[\x00-\x20\x7f]", address):
        return None
    return parts


def _shown_url(address: str, name: str) -> str:
    """``address`` as a message shows it: scheme, host, port and path, without user info, query or
    fragment, which may carry credentials. A path with an ``@`` may be the rest of a password with
    an unescaped ``/``, so it is left out. An address that does not parse is not repeated; ``name``
    says where it came from.
    """
    parts = _split_url(address)
    if parts is None or parts.scheme not in ("http", "https") or not parts.hostname:
        return name
    path = "/..." if "@" in parts.path else parts.path
    return f"{parts.scheme}://{parts.netloc.rpartition('@')[2]}{path}"


def _request(address: str) -> urllib.request.Request:
    """A login in the address becomes a header that a redirect does not carry on."""
    parts = _split_url(address)
    if parts is None:
        raise urllib.error.URLError("it is not a valid URL")
    login, has_login, host = parts.netloc.rpartition("@")
    request = urllib.request.Request(urllib.parse.urlunsplit(parts._replace(netloc=host)))
    if has_login:
        user, _, password = login.partition(":")
        pair = f"{urllib.parse.unquote(user)}:{urllib.parse.unquote(password)}"
        encoded = base64.b64encode(pair.encode()).decode("ascii")
        request.add_unredirected_header("Authorization", f"Basic {encoded}")
    return request


def _remedy(kind: str) -> str:
    base, variable = (
        (HOST_DOWNLOAD_URL, "ALPHA2_HOST_DOWNLOAD_URL")
        if kind == "host"
        else (OPENH264_DOWNLOAD_URL, "ALPHA2_OPENH264_DOWNLOAD_URL")
    )
    return (
        "Behind a proxy set HTTPS_PROXY (and NO_PROXY); a proxy that inspects TLS needs its root "
        "certificate in the system store or in SSL_CERT_FILE; or download from a mirror laid out "
        f"like {base} with {variable}"
    )


def _failure(url: str, source: _Source, error: object) -> Alpha2HostInstallError:
    reason = error.reason if isinstance(error, urllib.error.URLError) else error
    if isinstance(error, http.client.InvalidURL):
        reason = "it is not a valid URL"
    elif isinstance(error, http.client.HTTPException):
        reason = f"{type(error).__name__}: {error}"
    return Alpha2HostInstallError(
        "DOWNLOAD_FAILED",
        f"cannot download {_shown_url(url, source.name)}: {reason}\n{_remedy(source.kind)}",
    )


class _SecureRedirects(urllib.request.HTTPRedirectHandler):
    def redirect_request(  # type: ignore[no-untyped-def]
        self, req: urllib.request.Request, fp, code, msg, headers, newurl: str
    ) -> urllib.request.Request | None:
        if req.type == "https" and not newurl.lower().startswith("https:"):
            shown = _shown_url(newurl, f"{urllib.parse.urlsplit(newurl).scheme}:")
            raise urllib.error.URLError(f"redirected to an insecure URL {shown}")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def _open(  # type: ignore[no-untyped-def]
    url: str, source: _Source, cancel: threading.Event | None, not_found: str = _RELEASE_NOT_FOUND
):
    _check_cancel(cancel)
    try:
        opener = urllib.request.build_opener(
            urllib.request.HTTPSHandler(context=_ssl_context()), _SecureRedirects()
        )
        return opener.open(_request(url), timeout=_TIMEOUT_SECONDS)
    except urllib.error.HTTPError as error:
        hint = not_found if error.code == 404 else f"\n{_remedy(source.kind)}"
        raise Alpha2HostInstallError(
            "DOWNLOAD_FAILED", f"{_shown_url(url, source.name)} answered {error.code}{hint}"
        ) from None
    except (OSError, http.client.HTTPException) as error:
        raise _failure(url, source, error) from None


def _download_text(url: str, source: _Source, cancel: threading.Event | None) -> str:
    with _open(url, source, cancel) as response:
        try:
            data: bytes = response.read()
        except (OSError, http.client.HTTPException) as error:
            raise _failure(url, source, error) from None
    return data.decode("utf-8", errors="replace")


def _download_file(
    url: str,
    path: Path,
    cache: Path,
    source: _Source,
    on_progress: Callable[[int, int | None], None] | None,
    cancel: threading.Event | None,
    not_found: str = _RELEASE_NOT_FOUND,
) -> str:
    digest = hashlib.sha256()
    with _open(url, source, cancel, not_found) as response:
        length = response.headers.get("Content-Length")
        total = int(length) if length and length.isdigit() and int(length) > 0 else None
        received = 0
        with _in_cache(cache):
            file = path.open("wb")
        try:
            while True:
                _check_cancel(cancel)
                try:
                    chunk = response.read(_CHUNK)
                except (OSError, http.client.HTTPException) as error:
                    raise _failure(url, source, error) from None
                if not chunk:
                    break
                digest.update(chunk)
                with _in_cache(cache):
                    file.write(chunk)
                received += len(chunk)
                if on_progress is not None:
                    on_progress(received, total)
            with _in_cache(cache):
                file.close()
        finally:
            with contextlib.suppress(OSError):
                file.close()
        if total is not None and received != total:
            raise _failure(url, source, f"the connection closed after {received} of {total} bytes")
    return digest.hexdigest()


def _extract(archive: Path, destination: Path) -> None:
    try:
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as bundle:
                root = destination.resolve()
                for name in bundle.namelist():
                    if not (root / name).resolve().is_relative_to(root):
                        raise Alpha2HostInstallError(
                            "EXTRACT_FAILED", f"{archive.name} has a member outside it: {name}"
                        )
                bundle.extractall(destination)
            return
        with tarfile.open(archive) as bundle:
            bundle.extractall(destination, filter="data")
    except (tarfile.TarError, zipfile.BadZipFile, OSError) as error:
        raise Alpha2HostInstallError(
            "EXTRACT_FAILED", f"cannot unpack {archive.name}: {error}"
        ) from error
