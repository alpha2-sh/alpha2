"""The emitter a client-side extractor writes to."""

from __future__ import annotations

import gc
import json
import math
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest

from alpha2.extract import Emitter, schema_problem, take_step


class FloatLike:
    """Stands in for ``numpy.float32``, which converts through ``__float__``."""

    def __float__(self) -> float:
        return 0.5


class IndexLike:
    """Stands in for ``numpy.int64``, which converts through ``__index__``."""

    def __index__(self) -> int:
        return 8_000


def test_emits_the_wire_can_carry_are_kept_as_plain_json() -> None:
    out = Emitter()
    out.sample("level", IndexLike(), [FloatLike(), None, 2])
    out.word("words", 0, IndexLike(), "hello", "a")
    out.interval("scenes", 0, 8_000, "cut", FloatLike())
    assert json.loads(json.dumps(out.emits, allow_nan=False)) == [
        {"output": "level", "time": 8_000, "values": [0.5, None, 2]},
        {"output": "words", "start": 0, "end": 8_000, "text": "hello", "speaker": "a"},
        {"output": "scenes", "start": 0, "end": 8_000, "label": "cut", "score": 0.5},
    ]


@pytest.mark.parametrize(
    ("emit", "message"),
    [
        (lambda out: out.sample("level", 0, [math.nan]), r"values\[0\] must be a finite number"),
        (lambda out: out.sample("level", 0, [1, -math.inf]), r"values\[1\] must be"),
        (lambda out: out.sample("level", 0, [10**400]), r"values\[0\] must be a finite number"),
        (lambda out: out.sample("level", 0, [True]), r"values\[0\] must be a finite number"),
        (lambda out: out.sample("level", 0, ["0.5"]), r"values\[0\] must be a finite number"),
        (lambda out: out.sample("level", 1.5, [1]), "time must be an integer tick count"),
        (lambda out: out.sample("level", True, [1]), "time must be an integer tick count"),
        (lambda out: out.sample(7, 0, [1]), "an emit's output must be a string"),
        (lambda out: out.word("words", 0, 4_000, 5), "text must be a string"),
        (lambda out: out.interval("scenes", 0, 1, "cut", math.nan), "score must be a finite"),
    ],
)
def test_an_emit_the_wire_cannot_carry_raises_naming_it(emit: Any, message: str) -> None:
    out = Emitter()
    with pytest.raises(ValueError, match=message):
        emit(out)
    assert out.emits == []


def test_params_are_checked_alike_with_and_without_interface_annotations() -> None:
    corpus_path = Path(__file__).parents[4] / "tests/cases/params-schema-corpus.json"
    corpus = json.loads(corpus_path.read_text(encoding="utf-8"))
    for case in corpus["cases"]:
        for schema in (corpus["schema"], corpus["annotated"]):
            assert schema_problem(schema, case["params"]) == case["problem"], case["name"]


def test_string_lengths_inherited_names_and_object_order_follow_json_schema() -> None:
    label = {"type": "object", "properties": {"label": {"type": "string", "maxLength": 10}}}
    assert schema_problem(label, {"label": "\U0001f389 party \U0001f389"}) is None
    assert (
        schema_problem({"type": "object", "additionalProperties": False}, {"constructor": 1})
        == "params.constructor is not allowed"
    )
    assert (
        schema_problem({"type": "object", "required": ["toString"]}, {})
        == "params.toString is required"
    )
    assert schema_problem({"const": {"a": 1, "b": 2}}, {"b": 2, "a": 1}) is None
    assert schema_problem({"enum": [{"a": 1, "b": 2}]}, {"b": 2, "a": 1}) is None


STEPS: dict[str, dict[str, Any]] = {
    "begin": {"step": "begin", "context": {}},
    "pass_": {"step": "pass", "pass": 0},
    "video": {"step": "video", "time": 0, "width": 1, "height": 1},
    "audio": {
        "step": "audio",
        "start": 0,
        "startSample": 0,
        "frames": 0,
        "rate": 48_000,
        "channels": 1,
    },
    "end": {"step": "end"},
}


async def _async_step(*_: object) -> None: ...


def _generator_step(*_: object) -> Iterator[int]:
    yield 1


@pytest.mark.filterwarnings("error")
@pytest.mark.parametrize("method", STEPS)
def test_a_step_that_returns_something_fails_naming_its_method(method: str) -> None:
    def step(function: Callable[..., object]) -> dict[str, Any]:
        return take_step(type("Made", (), {method: function})(), STEPS[method], [])

    plain = step(_async_step)["error"]["message"]
    assert f"{method} " in plain and "plain function" in plain
    gc.collect()
    for function in (lambda *_: [0.5], _generator_step):
        returned = step(function)["error"]["message"]
        assert f"{method} " in returned and "`out`" in returned
    assert step(lambda *_: None) == {"emits": []}
