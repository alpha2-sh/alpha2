"""The project builder and the engine's validator, in-process."""

from __future__ import annotations

import json
import os
from itertools import pairwise
from pathlib import Path
from typing import Any

import pytest
from conftest import ROOT, corpus, expand_repeats

import alpha2
from alpha2 import ProjectBuilder, _native, sequential_ids, ticks, to_ticks, validate_project


def test_the_builder_writes_the_minimal_one_second_tutorial_project() -> None:
    expected = corpus("builder-tutorial-project.json")
    builder = ProjectBuilder(
        "Tutorial project", id="tutorial-project", width=1280, height=720, frame_rate=30
    )
    image = builder.source("image", "asset://image-1", id="image-1")
    builder.video_track(id="video-1", name="Main video").clip(image, at=0, duration=1)
    built = builder.build()
    assert built == expected
    assert validate_project(built) == []


def test_assets_maps_each_media_source_the_builder_added_to_its_locator() -> None:
    builder = ProjectBuilder("Assets", width=640, height=360, frame_rate=30)
    image = builder.source("image", "title.png")
    music = builder.source("audio", "/media/music.m4a", id="music")
    builder.generated(
        {
            "type": "fill",
            "paint": {"type": "solid", "color": {"red": 0, "green": 0, "blue": 0, "alpha": 1}},
        }
    )
    assert builder.assets() == {image: "title.png", music: "/media/music.m4a"}


def test_seconds_round_to_ticks_ticks_are_exact_and_ids_are_deterministic() -> None:
    assert to_ticks(1 / 3) == 40_000
    assert to_ticks(ticks(40_001)) == 40_001
    assert to_ticks(-0.5 / 120_000) == -1
    assert alpha2.seconds_to_ticks(alpha2.ticks_to_seconds(120_120)) == 120_120
    with pytest.raises(ValueError):
        ticks(0.5)  # type: ignore[arg-type]
    with pytest.raises(ValueError):
        to_ticks(float("inf"))
    ids = sequential_ids()
    assert [ids("clip"), ids("track"), ids("clip")] == ["clip-1", "track-1", "clip-2"]


def test_the_builder_covers_generated_sources_transitions_audio_and_captions() -> None:
    builder = ProjectBuilder("Everything", width=640, height=360, frame_rate=(30_000, 1_001))
    backdrop = builder.generated(
        {
            "type": "fill",
            "paint": {
                "type": "solid",
                "color": {"red": 0.1, "green": 0.1, "blue": 0.2, "alpha": 1},
            },
        }
    )
    video = builder.source("video", "asset://clip.mp4", has_audio=True)
    music = builder.source("audio", "asset://music.m4a")
    track = builder.video_track()
    first = track.clip(backdrop, at=0, duration=2)
    second = track.clip(
        video, at=1.5, duration=3, source_in=10, source_duration=6, blend_mode="screen"
    )
    track.transition(first, second, {"id": "cross_dissolve", "version": 1, "params": {}})
    builder.audio_track().clip(music, at=0, duration=ticks(540_000))
    builder.caption_track(style={"font_size": 0.06}).cue("Second", at=2, duration=1).cue(
        "First", at=0, duration=2
    )
    project = builder.build()
    assert validate_project(project) == []
    video_track, audio_track, captions = project["timeline"]["tracks"]
    assert video_track["transitions"][0]["timeline_range"] == {"start": 180_000, "end": 240_000}
    assert video_track["clips"][1]["source_range"] == {"start": 1_200_000, "end": 1_920_000}
    assert video_track["clips"][1]["blend_mode"] == "screen"
    assert audio_track["kind"] == "audio"
    assert [cue["text"] for cue in captions["captions"]["cues"]] == ["First", "Second"]


def test_an_invalid_document_is_refused_with_the_engines_own_words() -> None:
    builder = ProjectBuilder("Broken", width=64, height=64, frame_rate=30)
    image = builder.source("image", "asset://a.png")
    track = builder.video_track()
    track.clip(image, at=0, duration=2)
    track.clip("missing", at=5, duration=1)
    with pytest.raises(ValueError, match="missing"):
        builder.build()


def test_clips_show_compositions_an_effect_chain_or_a_graph_added_by_id() -> None:
    builder = ProjectBuilder("Looks", width=64, height=64, frame_rate=30)
    image = builder.source("image", "asset://a.png")
    other = builder.source("image", "asset://b.png")
    blur = {"id": "alpha2.effect.gaussian-blur", "version": 1}
    invert = {"id": "alpha2.effect.invert", "version": 1}
    graph = builder.composition(
        [
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "b", "op": {"type": "media", "source_id": other}},
            {
                "id": "out",
                "op": {
                    "type": "merge",
                    "layers": [{"input": "clip"}, {"input": "b", "blend_mode": "multiply"}],
                },
            },
        ],
        "out",
    )
    track = builder.video_track()
    track.clip(image, at=0, duration=1, effects=[blur, invert])
    track.clip(image, at=1, duration=1, composition={"id": graph})
    project = builder.build()
    assert validate_project(project) == []
    chain, merged = project["timeline"]["tracks"][0]["clips"]
    assert merged["composition"]["id"] == graph
    composition = next(c for c in project["compositions"] if c["id"] == chain["composition"]["id"])
    assert [(node["id"], node["op"].get("input")) for node in composition["nodes"]] == [
        ("clip", None),
        ("effect-0", "clip"),
        ("effect-1", "effect-0"),
    ]
    assert composition["output"] == "effect-1"
    assert composition["nodes"][2]["op"]["effect"] == invert


def test_generated_ids_skip_the_ids_already_given_explicitly() -> None:
    builder = ProjectBuilder("Mixed ids", width=64, height=64, frame_rate=30)
    image = builder.source("image", "asset://a.png", id="source-1")
    other = builder.source("image", "asset://b.png")
    assert other == "source-2"
    graph = builder.composition(
        [{"id": "clip", "op": {"type": "clip"}}], "clip", id="composition-1"
    )
    builder.video_track(id="track-2")
    track = builder.video_track()
    assert track.id == "track-1"
    assert builder.caption_track().id == "track-3"
    ids = [
        track.clip(image, id="clip-2", at=0, duration=1),
        track.clip(image, at=1, duration=1),
        track.clip(image, at=2, duration=1),
        track.clip(other, at=3, duration=1, effects=[{"id": "alpha2.effect.invert", "version": 1}]),
        track.clip(other, at=4, duration=1, composition={"id": graph}),
    ]
    assert ids == ["clip-2", "clip-1", "clip-3", "clip-4", "clip-5"]
    project = builder.build()
    assert [c["id"] for c in project["compositions"]] == ["composition-1", "composition-2"]
    assert project["timeline"]["tracks"][1]["clips"][3]["composition"]["id"] == "composition-2"


def test_a_clip_id_is_unique_across_tracks_and_a_generator_that_only_repeats_is_refused() -> None:
    builder = ProjectBuilder(
        "Ids", width=64, height=64, frame_rate=30, ids=lambda kind: f"{kind}-only"
    )
    image = builder.source("image", "asset://a.png")
    builder.video_track(id="a").clip(image, at=0, duration=1)
    second = builder.video_track(id="b")
    with pytest.raises(ValueError, match="clip-only"):
        second.clip(image, at=0, duration=1)
    with pytest.raises(ValueError):
        builder.source("image", "asset://b.png")
    second.clip(image, id="clip-only", at=1, duration=1)
    with pytest.raises(ValueError, match="clip-only"):
        builder.build()


def test_effects_and_a_composition_together_are_refused_and_add_nothing() -> None:
    builder = ProjectBuilder("Both", width=64, height=64, frame_rate=30)
    image = builder.source("image", "asset://a.png")
    graph = builder.composition([{"id": "clip", "op": {"type": "clip"}}], "clip")
    track = builder.video_track()
    with pytest.raises(ValueError, match=r"effects.*composition"):
        track.clip(
            image,
            at=0,
            duration=1,
            effects=[{"id": "alpha2.effect.invert", "version": 1}],
            composition={"id": graph, "offset": 5},
        )
    with pytest.raises(ValueError, match="source_range"):
        track.clip(image, at=0, duration=1, source_range={"start": 0, "end": 1})
    project = builder.build()
    assert project["timeline"]["tracks"][0]["clips"] == []
    assert [c["id"] for c in project["compositions"]] == [graph]


def test_validation_is_the_engines_and_names_what_it_refuses() -> None:
    project = corpus("builder-tutorial-project.json")
    assert validate_project(project) == []
    assert validate_project({**project, "schema_version": 999}) != []
    [problem] = validate_project({**project, "settings": {**project["settings"], "width": 0}})
    assert problem == "project.settings.width: canvas dimensions must be positive"
    assert validate_project({**project, "name": float("nan")})[0].startswith(
        "project cannot be written as JSON"
    )
    # A case is a document, or (`json`) its text for what only text can express.
    for case in expand_repeats(corpus("project-validation-corpus.json")):
        problems = (
            _native.check_project_json(case["json"])[0]
            if "json" in case
            else validate_project(case["project"])
        )
        assert (problems == []) == case["valid"], case["name"]
        if "error" in case:
            named = any(case["error"] in problem for problem in problems)
            assert named, (case["name"], problems)


def test_caption_cues_take_speakers_styles_and_timed_runs() -> None:
    builder = ProjectBuilder("Captions", width=640, height=360, frame_rate=(30, 1))
    track = builder.caption_track(
        style={"font_size": 0.08},
        styles={"Ann": {"fill": "#ffd040"}, "loud": {"font_size": 0.12}},
        speaker_label={"text": "{speaker}: ", "when": "change"},
    )
    second = 120_000
    track.cue(
        [
            {"text": "Hello ", "time": {"start": 0, "end": second}},
            {"text": "there", "class": ["key"], "time": {"start": second, "end": 2 * second}},
        ],
        at=0,
        duration=2,
        speaker="Ann",
    )
    track.cue("Loud", at=2, duration=1, style="loud")
    project = builder.build()
    captions = project["timeline"]["tracks"][0]["captions"]
    assert captions["styles"]["Ann"] == {"fill": "#ffd040"}
    assert captions["speaker_label"] == {"text": "{speaker}: ", "when": "change"}
    assert captions["cues"][0]["speaker"] == "Ann"
    assert captions["cues"][0]["text"][1]["class"] == ["key"]
    assert captions["cues"][1]["style"] == "loud"
    assert validate_project(project) == []


def test_a_faster_clip_can_keep_its_pitch() -> None:
    builder = ProjectBuilder("Speed", width=640, height=360, frame_rate=(30, 1))
    music = builder.source("audio", "music.m4a")
    clip_id = builder.audio_track().clip(
        music, at=0, duration=2, source_duration=3, preserve_pitch=True
    )
    project = builder.build()
    clip = project["timeline"]["tracks"][0]["clips"][0]
    assert clip["id"] == clip_id
    assert clip["audio"] == {"preserve_pitch": True}
    assert validate_project(project) == []


def test_a_clip_takes_a_time_map() -> None:
    builder = ProjectBuilder("Ramp", width=640, height=360, frame_rate=(30, 1))
    video = builder.source("video", "talk.mp4")
    curve: Any = {
        "type": "curve",
        "keyframes": [
            {"time": 0, "source_time": 0, "interpolation": {"type": "linear"}},
            {"time": 120_000, "source_time": 120_000, "interpolation": {"type": "linear"}},
            {"time": 240_000, "source_time": 480_000, "interpolation": {"type": "linear"}},
        ],
    }
    track = builder.video_track()
    track.clip(video, at=0, duration=2, source_duration=4, time_map=curve)
    track.clip(video, at=2, duration=1, time_map={"type": "reverse"})
    project = builder.build()
    ramped, reversed_ = project["timeline"]["tracks"][0]["clips"]
    assert ramped["time_map"] == curve
    assert reversed_["time_map"] == {"type": "reverse"}
    assert validate_project(project) == []

    late = ProjectBuilder("Late", width=640, height=360, frame_rate=(30, 1))
    late.video_track().clip(
        late.source("video", "talk.mp4"),
        at=0,
        duration=2,
        source_duration=4,
        time_map={**curve, "keyframes": curve["keyframes"][::-1]},
    )
    with pytest.raises(ValueError, match="time curve"):
        late.build()


def test_a_clip_can_shift_its_pitch() -> None:
    builder = ProjectBuilder("Pitch", width=640, height=360, frame_rate=(30, 1))
    voice = builder.source("audio", "voice.m4a")
    track = builder.audio_track()
    track.clip(voice, at=0, duration=2, pitch_cents=-300)
    track.clip(
        voice,
        at=2,
        duration=2,
        source_duration=3,
        preserve_pitch=True,
        pitch_cents=700,
        audio={"muted": False},
    )
    project = builder.build()
    lowered, raised = project["timeline"]["tracks"][0]["clips"]
    assert lowered["audio"] == {"pitch_cents": -300}
    assert raised["audio"] == {"muted": False, "preserve_pitch": True, "pitch_cents": 700}
    assert validate_project(project) == []


TIME_RULES = json.loads((ROOT / "tests/golden/time-rules-corpus.json").read_text(encoding="utf-8"))
"""The engine's time rules, which the Rust and TypeScript suites replay too."""


def test_seconds_round_to_ticks_as_the_engine_rounds_them() -> None:
    for seconds, expected in TIME_RULES["secondsToTicks"]:
        assert alpha2.seconds_to_ticks(seconds) == expected, seconds
    # Halves away from zero; the largest double below a half is not a half.
    assert alpha2.seconds_to_ticks(0.5 / alpha2.TICKS_PER_SECOND) == 1
    assert alpha2.seconds_to_ticks(-0.5 / alpha2.TICKS_PER_SECOND) == -1
    assert alpha2.seconds_to_ticks(0.49999999999999994 / alpha2.TICKS_PER_SECOND) == 0


def test_a_source_takes_a_path_and_nothing_that_is_none() -> None:
    builder = ProjectBuilder("Path", width=16, height=16, frame_rate=30)
    image = builder.source("image", Path("media") / "a.png")
    builder.video_track().clip(image, at=0, duration=1)
    document = builder.build()
    assert document["sources"][0]["locator"] == os.path.join("media", "a.png")
    assert builder.assets() == {image: os.path.join("media", "a.png")}
    for locator in (b"a.png", 5, None):
        with pytest.raises(ValueError, match="locator must be a str or an"):
            builder.source("image", locator)  # type: ignore[arg-type]


def test_a_rate_of_one_or_three_numbers_is_no_frame_rate() -> None:
    for rate in ((30,), (30, 1, 1), ()):
        with pytest.raises(ValueError, match="is not a frame rate"):
            alpha2.frames(rate)  # type: ignore[arg-type]
        with pytest.raises(ValueError, match="is not a frame rate"):
            ProjectBuilder("Rate", width=16, height=16, frame_rate=rate)  # type: ignore[arg-type]


def test_frame_starts_are_where_the_engine_puts_them() -> None:
    for grid in TIME_RULES["frames"]:
        frames = alpha2.frames((grid["rate"]["num"], grid["rate"]["den"]))
        for case in grid["cases"]:
            label = (grid["rate"], case["tick"])
            assert frames.start_ticks(case["frame"]) == case["frameStart"], label
            assert frames.start_ticks(case["frame"]) <= case["tick"], label
            assert case["tick"] < frames.start_ticks(case["frame"] + 1), label


def test_equal_parts_of_a_length_in_seconds_meet() -> None:
    for total, count in ((10, 7), (60, 7)):
        builder = ProjectBuilder(name="Slideshow", width=640, height=360, frame_rate=30)
        image = builder.source("image", "slide.png")
        track = builder.video_track()
        captions = builder.caption_track()
        each = total / count
        for index in range(count):
            track.clip(image, at=index * each, duration=each)
            captions.cue(f"Part {index}", at=index * each, duration=each)
        pictures, words = builder.build()["timeline"]["tracks"]
        for parts in (pictures["clips"], words["captions"]["cues"]):
            for before, after in pairwise(parts):
                assert before["timeline_range"]["end"] == after["timeline_range"]["start"]


@pytest.mark.parametrize("source_duration", [None, 10 / 7])
def test_a_clip_at_normal_speed_has_equally_long_ranges(source_duration: float | None) -> None:
    builder = ProjectBuilder(name="P", width=640, height=360, frame_rate=30)
    video = builder.source("video", "a.mp4")
    builder.video_track().clip(
        video, at=10 / 7, duration=10 / 7, source_in=0.1, source_duration=source_duration
    )
    clip = builder.build()["timeline"]["tracks"][0]["clips"][0]
    shown, read = clip["timeline_range"], clip["source_range"]
    assert shown["end"] - shown["start"] == read["end"] - read["start"]


def test_a_built_document_equals_the_next_one() -> None:
    builder = _two_parts()
    assert builder.build() == builder.build()


def test_editing_a_built_document_leaves_the_builder_and_other_documents_alone() -> None:
    builder = _two_parts()
    first, second = builder.build(), builder.build()
    original = json.loads(json.dumps(second))
    first["timeline"]["tracks"][0]["clips"][0]["source_range"]["end"] += 120_000
    first["sources"][0]["locator"] = "other.mp4"
    first["settings"]["frame_rate"]["num"] = 60
    first["timeline"]["tracks"][1]["captions"]["cues"][0]["text"] = "changed"
    changed = {
        name: [
            place
            for place, value in {
                "clip": document["timeline"]["tracks"][0] == original["timeline"]["tracks"][0],
                "source": document["sources"] == original["sources"],
                "settings": document["settings"] == original["settings"],
                "cue": document["timeline"]["tracks"][1] == original["timeline"]["tracks"][1],
            }.items()
            if not value
        ]
        for name, document in {"second": second, "next": builder.build()}.items()
    }
    assert changed == {"second": [], "next": []}


def _two_parts() -> ProjectBuilder:
    builder = ProjectBuilder("Variants", width=640, height=360, frame_rate=30)
    video = builder.source("video", "talk.mp4")
    builder.video_track().clip(video, at=0, duration=2, source_in=1)
    builder.caption_track().cue("Hello", at=0, duration=1)
    return builder


def test_a_built_document_takes_a_shutter() -> None:
    builder = ProjectBuilder("Blur", width=320, height=180, frame_rate=30)
    image = builder.source("image", "asset://image-1")
    builder.video_track().clip(image, at=0, duration=1, motion_blur=True)
    project: Any = builder.build()
    project["settings"]["shutter"] = {"angle_degrees": 360, "samples": 32}
    assert validate_project(project) == []


def test_the_builder_sets_the_shutter() -> None:
    options: dict[str, Any] = {"shutter": {"angle_degrees": 360, "samples": 32}}
    builder = ProjectBuilder("Blur", width=320, height=180, frame_rate=30, **options)
    image = builder.source("image", "asset://image-1")
    builder.video_track().clip(image, at=0, duration=1, motion_blur=True)
    assert builder.build()["settings"]["shutter"] == {"angle_degrees": 360, "samples": 32}
