"""Writes an output file whole or not at all."""

from __future__ import annotations

import contextlib
import errno
import os
import re
import secrets
import stat
from dataclasses import dataclass


class OutputExistsError(ValueError):
    """An output that names another file than its input, without leave to replace it."""


@dataclass(frozen=True)
class OutputFile:
    path: str
    mode: int | None
    replaces: bool


def output_file(output: str, source: str, *, overwrite: bool) -> OutputFile:
    """The file ``output`` names.

    Raises :class:`OutputExistsError` when it is there, is not ``source``, and ``overwrite`` is off.
    """
    streamed = OutputFile(output, None, replaces=False)
    if re.fullmatch(r"/dev/(stdout|stderr|fd/\d+)", output):
        return streamed
    path = os.path.realpath(output)
    try:
        found = os.stat(path)
    except FileNotFoundError:
        return OutputFile(path, None, replaces=True)
    if not stat.S_ISREG(found.st_mode):
        return streamed
    if not overwrite and not os.path.samestat(found, os.stat(source)):
        raise OutputExistsError(f"{output} exists; pass --overwrite to replace it")
    if not os.access(path, os.W_OK):
        raise PermissionError(errno.EACCES, os.strerror(errno.EACCES), output)
    return OutputFile(path, stat.S_IMODE(found.st_mode) & 0o777, replaces=True)


def write_output(file: OutputFile, text: str) -> None:
    """Writes ``text``, leaving what was there when any step fails."""
    if not file.replaces:
        with open(file.path, "w", encoding="utf-8", newline="") as stream:
            stream.write(text)
        return
    directory, name = os.path.split(file.path)
    temporary = os.path.join(directory, f".{name}.{secrets.token_hex(6)}.tmp")
    stream = open(temporary, "x", encoding="utf-8", newline="")
    try:
        with stream:
            if file.mode is not None:
                os.chmod(temporary, file.mode)
            stream.write(text)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temporary, file.path)
    except BaseException:
        with contextlib.suppress(OSError):
            os.unlink(temporary)
        raise
