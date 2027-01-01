"""Decodes user text files as ``alpha2-host`` does: UTF-8 (BOM dropped), or UTF-16 with a BOM
(as Windows PowerShell 5.1 writes). Legacy code pages are refused rather than guessed.
"""

from __future__ import annotations

import codecs
import json
import os
from typing import Any


class UserTextError(ValueError):
    """A file that is not text by the rule, or not the JSON it should be; the message names the
    file and what to do."""


def read_user_text(path: str | os.PathLike[str], what: str, limit: int | None = None) -> str:
    """The text of the file at ``path``, which a message calls ``what``.

    Raises :class:`OSError` when the file cannot be read, and :class:`UserTextError` when it is
    longer than ``limit`` bytes or is not text by the rule (naming the first offending byte).
    """
    with open(path, "rb") as file:
        data = file.read() if limit is None else file.read(limit + 1)
    if limit is not None and len(data) > limit:
        raise UserTextError(f"{what} {os.fspath(path)} is larger than {limit} bytes")
    try:
        return decode_user_text(data)
    except UnicodeDecodeError as error:
        raise UserTextError(
            f"{what} {os.fspath(path)} is not UTF-8 text (invalid byte at offset "
            f"{error.start}); save it as UTF-8"
        ) from None


def parse_user_json(text: str, what: str) -> Any:
    """The JSON document ``text``, which a message calls ``what``.

    Raises :class:`UserTextError` when it is not JSON or gives a field of one object twice.
    """

    def without_repeats(fields: list[tuple[str, Any]]) -> dict[str, Any]:
        document: dict[str, Any] = {}
        for name, value in fields:
            if name in document:
                raise UserTextError(
                    f'{what} gives the field "{name}" twice; '
                    "`python -m alpha2 diagnose` shows where"
                )
            document[name] = value
        return document

    try:
        return json.loads(text, object_pairs_hook=without_repeats)
    except json.JSONDecodeError as error:
        raise UserTextError(f"{what} is not JSON: {error}") from None
    except RecursionError:
        raise UserTextError(f"{what} is nested too deeply") from None


def decode_user_text(data: bytes) -> str:
    """Raises :class:`UnicodeDecodeError` with ``start`` counted from the start of ``data``."""
    for mark, encoding in (
        (codecs.BOM_UTF8, "utf-8"),
        (codecs.BOM_UTF16_LE, "utf-16-le"),
        (codecs.BOM_UTF16_BE, "utf-16-be"),
    ):
        if data.startswith(mark):
            try:
                return data[len(mark) :].decode(encoding)
            except UnicodeDecodeError as error:
                raise UnicodeDecodeError(
                    error.encoding,
                    data,
                    error.start + len(mark),
                    error.end + len(mark),
                    error.reason,
                ) from None
    return data.decode("utf-8")
