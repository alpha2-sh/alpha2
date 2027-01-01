"""Exceptions that leave their process: pickled, copied, and raised in worker processes."""

from __future__ import annotations

import copy
import inspect
import multiprocessing
import pickle
from collections.abc import Callable
from concurrent.futures import ProcessPoolExecutor

import pytest

import alpha2

REPORT = {"ready": False, "sources": [{"id": "s1", "issues": [{"code": "missing"}]}]}

ERRORS: dict[str, BaseException] = {
    "Alpha2AbortError": alpha2.Alpha2AbortError({"outputsInPlace": ["a.png"]}),
    "Alpha2ComposeError": alpha2.Alpha2ComposeError("spec.body: no", "spec.body", "no"),
    "Alpha2ConformError": alpha2.Alpha2ConformError(
        "s1: missing",
        REPORT,
        stderr="tail",
        phase="render",
        failure={"code": "INVALID_INPUT", "retryAfterMs": 5},
    ),
    "Alpha2EditError": alpha2.Alpha2EditError("no clip", "INVALID_INPUT", "unknown_target"),
    "Alpha2GpuInitializationError": alpha2.Alpha2GpuInitializationError("no GPU", stderr="tail"),
    "Alpha2HostError": alpha2.Alpha2HostError(
        "HOST_EXITED",
        "gone",
        phase="encode",
        stderr="tail",
        exit_code=3,
        signal="SIGKILL",
        has_exit=True,
        kept_path="kept.mp4",
        details={"slot": "model"},
    ),
    "Alpha2HostInstallError": alpha2.Alpha2HostInstallError("DOWNLOAD_FAILED", "no route"),
    "Alpha2InternalError": alpha2.Alpha2InternalError("a defect"),
    "Alpha2ProjectValidationError": alpha2.Alpha2ProjectValidationError(["one", "two"]),
}
for _error in ERRORS.values():
    _error.add_note("where it failed")

WAYS: dict[str, Callable[[BaseException], BaseException]] = {
    **{
        f"pickle {protocol}": lambda error, protocol=protocol: pickle.loads(
            pickle.dumps(error, protocol)
        )
        for protocol in range(pickle.HIGHEST_PROTOCOL + 1)
    },
    "copy": copy.copy,
    "deepcopy": copy.deepcopy,
}


def test_every_exported_exception_is_covered() -> None:
    exported = {
        name
        for name in alpha2.__all__
        if inspect.isclass(value := getattr(alpha2, name)) and issubclass(value, BaseException)
    }
    assert exported == set(ERRORS)


@pytest.mark.parametrize("way", WAYS)
@pytest.mark.parametrize("name", ERRORS)
def test_an_exception_survives_pickle_and_copy(name: str, way: str) -> None:
    error = ERRORS[name]
    again = WAYS[way](error)
    assert again is not error
    assert type(again) is type(error)
    assert str(again) == str(error)
    assert again.args == error.args
    assert again.__dict__ == error.__dict__


def raise_named(name: str) -> None:
    if name == "FileNotFoundError":
        open("/nowhere/at/all.png", "rb")
    raise ERRORS[name]


@pytest.mark.parametrize("name", ["FileNotFoundError", "Alpha2ConformError"])
def test_a_worker_process_hands_its_failure_to_the_caller(name: str) -> None:
    context = multiprocessing.get_context("spawn")
    raises = pytest.raises((FileNotFoundError, alpha2.Alpha2HostError))
    with context.Pool(1) as pool, raises as raised:
        pool.apply_async(raise_named, (name,)).get(timeout=20)
    assert type(raised.value).__name__ == name
    with ProcessPoolExecutor(1, mp_context=context) as executor:
        failed = executor.submit(raise_named, name).exception(timeout=20)
        assert type(failed).__name__ == name
        if name in ERRORS:
            assert failed.report == REPORT  # type: ignore[union-attr]
        assert executor.submit(len, "next").result(timeout=20) == 4
