from __future__ import annotations

from pathlib import Path
from typing import Literal

import pytest
from conftest import ROOT
from test_e2e import ASSET, HOST, PROJECT, assert_declared

from alpha2 import HostClient, ProjectBuilder
from alpha2.results import AudioExportResult, ExportResult, StillResult


@pytest.mark.parametrize("renderer", ["auto", "cpu"])
def test_the_hosts_answers_have_the_declared_fields(
    tmp_path: Path, renderer: Literal["auto", "cpu"]
) -> None:
    assets = {"image-source": ASSET}
    sound = ProjectBuilder("Sound", width=16, height=16, frame_rate=30)
    tone = sound.source("audio", ROOT / "tests" / "corpus" / "audio-stereo-pcm.wav")
    sound.audio_track().clip(tone, at=0, duration=0.5)
    with HostClient(host_path=HOST, renderer=renderer) as client:
        film = client.export(
            PROJECT,
            tmp_path / "film.mp4",
            assets=assets,
            end_ticks=60_000,
            frame_rate=(30, 1),
            include_audio=False,
            video_codec="mpeg4-part2",
        )
        audio = client.export_audio(sound.build(), tmp_path / "sound.wav", assets=sound.assets())
        still = client.still(PROJECT, 0, tmp_path / "still.png", assets=assets)
    assert_declared(film, ExportResult)
    assert_declared(audio, AudioExportResult)
    assert_declared(still, StillResult)
