from __future__ import annotations

from typing import assert_type

from alpha2.results import ExportResult, StillResult
from alpha2.types import DataSetIntervals

MEASURED: DataSetIntervals = {
    "id": "iv",
    "kind": "intervals",
    "anchor": {"type": "timeline"},
    "intervals": [],
    "made_by": {"extractor": "com.example.x", "version": 1, "params": {"threshold": 0.5}},
}


def renderer_of(result: ExportResult | StillResult) -> str:
    assert_type(result["rendererReason"], str | None)
    assert_type(result["softwareAdapter"], bool)
    assert_type(result["rendererThreads"], int)
    return result["adapter"]
