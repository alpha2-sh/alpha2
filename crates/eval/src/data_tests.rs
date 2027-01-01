use alpha2_model::{LoopMode, Project, TimeMap, Vec2};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use serde_json::{Value, json};

use crate::{
    ActiveIndex, SampleContext, picture_source_time, sample_scalar, sample_visual,
    source_instant_to_timeline, source_range_to_timeline,
};

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

const MAPS: [TimeMap; 5] = [
    TimeMap::Forward,
    TimeMap::Reverse,
    TimeMap::Freeze {
        source_time: MediaTime(1_350),
    },
    TimeMap::Loop {
        mode: LoopMode::Repeat,
    },
    TimeMap::Loop {
        mode: LoopMode::PingPong,
    },
];

/// The timeline ticks of a clip showing a source time in `from..to`, by trying every tick.
fn brute_force(
    timeline: TimeRange,
    source: TimeRange,
    map: &TimeMap,
    rate: FrameRate,
    from: i64,
    to: i64,
) -> Vec<TimeRange> {
    let mut ranges: Vec<TimeRange> = Vec::new();
    for tick in timeline.start().ticks()..timeline.end().ticks() {
        let shown = picture_source_time(timeline, source, map, rate, MediaTime(tick))
            .expect("source time")
            .ticks();
        if !(from..to).contains(&shown) {
            continue;
        }
        match ranges.last_mut() {
            Some(last) if last.end().ticks() == tick => {
                *last = range(last.start().ticks(), tick + 1);
            }
            _ => ranges.push(range(tick, tick + 1)),
        }
    }
    ranges
}

#[test]
fn the_preimage_of_every_time_map_matches_brute_force() {
    // 3000 frames a second: a frame is 40 ticks, so reversed clips mirror by frame.
    let rate = FrameRate::new(3_000, 1).expect("rate");
    let spans = [
        (range(0, 2_400), range(1_000, 3_400)),
        (range(100, 1_300), range(1_000, 3_400)),
        (range(37, 4_837), range(1_000, 2_200)),
        (range(0, 3_000), range(1_200, 1_500)),
    ];
    for map in &MAPS {
        for (timeline, source) in spans {
            for (from, to) in [
                (source.start().ticks(), source.end().ticks()),
                (1_100, 1_400),
                (1_350, 1_351),
                (1_499, 1_900),
                (900, 1_001),
                (3_399, 4_000),
            ] {
                let found = source_range_to_timeline(
                    timeline,
                    source,
                    map,
                    rate,
                    MediaTime(from),
                    MediaTime(to),
                )
                .expect("preimage");
                assert_eq!(
                    found,
                    brute_force(timeline, source, map, rate, from, to),
                    "{map:?} {timeline:?} {source:?} {from}..{to}"
                );
            }
        }
    }
}

#[test]
fn an_instant_is_reached_once_per_pass() {
    let rate = FrameRate::new(3_000, 1).expect("rate");
    let (timeline, source) = (range(0, 900), range(1_000, 1_300));
    let at = |map| {
        source_instant_to_timeline(timeline, source, map, rate, MediaTime(1_100)).expect("times")
    };
    assert_eq!(at(&TimeMap::Forward), vec![MediaTime(300)]);
    assert_eq!(
        at(&TimeMap::Loop {
            mode: LoopMode::Repeat
        }),
        vec![MediaTime(100), MediaTime(400), MediaTime(700)]
    );
    assert_eq!(
        at(&TimeMap::Loop {
            mode: LoopMode::PingPong
        })
        .len(),
        3
    );
    assert_eq!(
        at(&TimeMap::Freeze {
            source_time: MediaTime(1_100)
        }),
        Vec::new()
    );
    for time in at(&TimeMap::Reverse) {
        let shown =
            picture_source_time(timeline, source, &TimeMap::Reverse, rate, time).expect("time");
        let before = picture_source_time(
            timeline,
            source,
            &TimeMap::Reverse,
            rate,
            MediaTime(time.ticks() - 1),
        )
        .expect("time");
        assert!(shown.ticks() <= 1_100 && before.ticks() > 1_100);
    }
}

/// A 1920x1080 project at `rate` frames a second with a video clip `c1` of source `v1` and an
/// audio clip `c3` of `a1`, plus `data` and edits by `edit`.
fn project(rate: (u32, u32), data: &Value, edit: impl FnOnce(&mut Value)) -> Project {
    let mut document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 1920, "height": 1080, "frame_rate": { "num": rate.0, "den": rate.1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v1", "kind": "video", "locator": "v1.mp4",
              "fingerprint": { "streams": { "video": { "width": 1920, "height": 1080 } } } },
            { "id": "v2", "kind": "video", "locator": "v2.mp4" },
            { "id": "a1", "kind": "audio", "locator": "a1.m4a" }
        ],
        "timeline": { "tracks": [
            { "id": "t1", "name": "T1", "kind": "video", "clips": [
                { "id": "c1", "source_id": "v1", "timeline_range": { "start": 0, "end": 240_000 },
                  "source_range": { "start": 0, "end": 240_000 } } ] },
            { "id": "t2", "name": "T2", "kind": "video", "clips": [
                { "id": "c2", "source_id": "v2", "timeline_range": { "start": 0, "end": 240_000 },
                  "source_range": { "start": 0, "end": 240_000 } } ] },
            { "id": "t3", "name": "T3", "kind": "audio", "clips": [
                { "id": "c3", "source_id": "a1", "timeline_range": { "start": 0, "end": 240_000 },
                  "source_range": { "start": 0, "end": 240_000 } } ] }
        ] },
        "data": data
    });
    edit(&mut document);
    Project::from_json(&document.to_string()).expect("valid project")
}

/// Scalars on source `v1` at every 24 fps source frame, valued by frame number.
fn frame_numbers(interpolation: &str) -> Value {
    let times = (0..48).map(|frame| frame * 5_000).collect::<Vec<i64>>();
    let values = (0..48_u8).map(f32::from).collect::<Vec<f32>>();
    json!([{ "id": "frames", "anchor": { "type": "source", "source_id": "v1" }, "kind": "scalars",
             "interpolation": interpolation, "channels": ["n"], "times": times, "values": values }])
}

fn opacity_follows(document: &mut Value) {
    document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
        "rotation_degrees": { "mode": "data", "data": "frames", "channel": "n", "via": { "clip": "c1" } } });
}

fn rotation(project: &Project, index: &ActiveIndex, tick: i64) -> f32 {
    let clip = &project.timeline.tracks[0].clips[0];
    let context = index.sample_context(project);
    sample_scalar(&clip.visual.rotation_degrees, MediaTime(tick), &context)
}

#[test]
fn a_split_channel_may_follow_data() {
    let project = project((24, 1), &frame_numbers("hold"), |document| {
        let bound =
            json!({ "mode": "data", "data": "frames", "channel": "n", "via": { "clip": "c1" } });
        document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
            "position": { "mode": "split", "channels": [bound, { "mode": "constant", "value": 0.25 }] },
            "scale": { "mode": "split", "channels": [{ "mode": "constant", "value": 2.0 }, bound] } });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context = index.sample_context(&project);
    let clip = &project.timeline.tracks[0].clips[0];
    for frame in [0_u8, 1, 7, 23, 40] {
        let tick = i64::from(frame) * 5_000;
        let visual = sample_visual(&clip.visual, MediaTime(tick), 16.0 / 9.0, &context);
        assert_eq!(
            visual.position,
            Vec2::new(f32::from(frame), 0.25),
            "{frame}"
        );
        assert_eq!(visual.scale, Vec2::new(2.0, f32::from(frame)), "{frame}");
    }

    let mut document = serde_json::to_value(&project).expect("JSON");
    document["data"] = points_on_v1();
    document["timeline"]["tracks"][0]["clips"][0]["visual"]["scale"] =
        json!({ "mode": "constant", "value": { "x": 1.0, "y": 1.0 } });
    document["timeline"]["tracks"][0]["clips"][0]["visual"]["position"]["channels"][0] =
        json!({ "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "c1" } });
    let error = Project::from_json(&document.to_string()).expect_err("points on a number");
    assert!(
        error.to_string().contains("visual.position.channels[0]"),
        "{error}"
    );
}

#[test]
fn a_held_set_stays_locked_to_the_frame_shown_at_any_rate() {
    // A 24 fps source on a 60 fps timeline: every timeline frame reads the source frame it shows.
    let project = project((60, 1), &frame_numbers("hold"), opacity_follows);
    let index = ActiveIndex::build(&project).expect("index");
    for frame in 0..119 {
        let tick = frame * 2_000;
        let shown = picture_source_time(
            range(0, 240_000),
            range(0, 240_000),
            &TimeMap::Forward,
            project.settings.frame_rate,
            MediaTime(tick),
        )
        .expect("time");
        #[allow(clippy::cast_precision_loss)]
        let expected = (shown.ticks() / 5_000) as f32;
        assert_eq!(rotation(&project, &index, tick), expected, "frame {frame}");
    }
}

#[test]
fn every_time_map_reads_the_source_time_it_shows() {
    for map in &MAPS {
        for interpolation in ["hold", "linear"] {
            let project = project((30, 1), &frame_numbers(interpolation), |document| {
                opacity_follows(document);
                let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
                clip["time_map"] = serde_json::to_value(map).expect("map");
                clip["source_range"] = json!({ "start": 20_000, "end": 120_000 });
                if let TimeMap::Freeze { .. } = map {
                    clip["time_map"] = json!({ "type": "freeze", "source_time": 37_000 });
                }
            });
            let index = ActiveIndex::build(&project).expect("index");
            let clip = &project.timeline.tracks[0].clips[0];
            for tick in (0..240_000).step_by(3_331) {
                let shown = picture_source_time(
                    clip.timeline_range,
                    clip.source_range,
                    &clip.time_map,
                    project.settings.frame_rate,
                    MediaTime(tick),
                )
                .expect("time")
                .ticks();
                #[allow(clippy::cast_precision_loss)]
                let expected = if interpolation == "hold" {
                    (shown / 5_000) as f32
                } else {
                    crate::animation::interpolate_f32(
                        (shown / 5_000) as f32,
                        (shown / 5_000 + 1) as f32,
                        crate::animation::interpolation_amount(
                            MediaTime(shown / 5_000 * 5_000),
                            MediaTime((shown / 5_000 + 1) * 5_000),
                            MediaTime(shown),
                        ),
                    )
                };
                assert_eq!(
                    rotation(&project, &index, tick),
                    expected,
                    "{map:?} {interpolation} at {tick}"
                );
            }
        }
    }
}

#[test]
fn trimming_and_moving_a_clip_keeps_the_lock() {
    let original = project((30, 1), &frame_numbers("hold"), opacity_follows);
    let moved = project((30, 1), &frame_numbers("hold"), |document| {
        opacity_follows(document);
        let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
        clip["timeline_range"] = json!({ "start": 50_000, "end": 150_000 });
        clip["source_range"] = json!({ "start": 30_000, "end": 130_000 });
    });
    let (before, after) = (
        ActiveIndex::build(&original).expect("index"),
        ActiveIndex::build(&moved).expect("index"),
    );
    for tick in (50_000..150_000).step_by(4_000) {
        // The moved clip shows at `tick` what the original showed at `tick - 20000`.
        assert_eq!(
            rotation(&moved, &after, tick),
            rotation(&original, &before, tick - 20_000)
        );
    }
}

#[test]
fn lost_samples_hold_and_ends_clamp() {
    let samples = alpha2_model::DataSamples {
        interpolation: alpha2_model::DataInterpolation::Linear,
        channels: vec!["a".into()],
        times: vec![
            MediaTime(100),
            MediaTime(200),
            MediaTime(300),
            MediaTime(400),
        ],
        values: vec![Some(1.0), None, Some(3.0), Some(5.0)],
    };
    let at = |tick| crate::sample_channel(&samples, 0, 1, MediaTime(tick)).map(|value| value[0]);
    assert_eq!(at(0), Some(1.0));
    assert_eq!(at(150), Some(1.0));
    assert_eq!(at(250), Some(1.0));
    assert_eq!(at(350), Some(4.0));
    assert_eq!(at(900), Some(5.0));
    let lost = alpha2_model::DataSamples {
        values: vec![None; 4],
        ..samples
    };
    assert_eq!(crate::sample_channel(&lost, 0, 1, MediaTime(250)), None);
}

fn points_on_v1() -> Value {
    json!([{ "id": "face", "anchor": { "type": "source", "source_id": "v1" }, "kind": "points",
             "interpolation": "hold", "channels": ["nose"], "times": [0], "values": [0.25, 0.75] }])
}

#[test]
fn a_point_in_canvas_space_follows_the_other_clips_transform() {
    let project = project((30, 1), &points_on_v1(), |document| {
        document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
            "position": { "mode": "constant", "value": { "x": 0.6, "y": 0.4 } },
            "scale": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
            "rotation_degrees": { "mode": "constant", "value": 90 } });
        document["timeline"]["tracks"][1]["clips"][0]["visual"] = json!({
            "position": { "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "c1" },
                          "space": "canvas", "offset": [0, 0.01] } });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context = index.sample_context(&project);
    let visual = sample_visual(
        &project.timeline.tracks[1].clips[0].visual,
        MediaTime(1_000),
        16.0 / 9.0,
        &context,
    );
    // The point is (-0.25, 0.25) from the anchor, scaled by half in pixels and turned a quarter.
    let aspect = 16.0_f64 / 9.0;
    let (x, y) = (-0.25 * 0.5 * aspect, 0.25 * 0.5);
    #[allow(clippy::cast_possible_truncation)]
    let expected = Vec2::new((0.6 + -y / aspect) as f32, (0.4 + x + 0.01) as f32);
    assert!(
        (visual.position.x - expected.x).abs() < 1e-6
            && (visual.position.y - expected.y).abs() < 1e-6,
        "{visual:?} {expected:?}"
    );
}

#[test]
fn a_mask_follows_a_point_on_its_own_clip() {
    let project = project((30, 1), &points_on_v1(), |document| {
        document["timeline"]["tracks"][0]["clips"][0]["masks"] = json!([{ "shape": { "type": "ellipse",
            "center": { "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "c1" }, "space": "picture" },
            "size": { "mode": "constant", "value": { "x": 0.2, "y": 0.2 } } } }]);
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context = index.sample_context(&project);
    let mask = &project.timeline.tracks[0].clips[0].masks[0];
    let alpha2_geometry::EvaluatedGeometry::Ellipse { center, .. } =
        crate::evaluate_geometry(&mask.shape, MediaTime(0), 16.0 / 9.0, &context)
    else {
        panic!("an ellipse");
    };
    assert_eq!((center.x, center.y), (0.25, 0.75));
}

#[test]
fn a_narrower_picture_maps_into_its_contained_rectangle() {
    let project = project((30, 1), &points_on_v1(), |document| {
        document["sources"][0]["fingerprint"] =
            json!({ "streams": { "video": { "width": 1080, "height": 1080 } } });
        document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
            "position": { "mode": "data", "data": "face", "channel": "nose", "via": { "clip": "c1" }, "space": "picture" } });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context = index.sample_context(&project);
    let position = sample_visual(
        &project.timeline.tracks[0].clips[0].visual,
        MediaTime(0),
        16.0 / 9.0,
        &context,
    )
    .position;
    // A square picture fills 9/16 of the layer's width, centered.
    assert!(
        (position.x - (0.5 - 0.25 * 9.0 / 16.0)).abs() < 1e-6 && (position.y - 0.75).abs() < 1e-6
    );
}

#[test]
fn a_canvas_cycle_fails_to_index() {
    let document = json!({ "data": points_on_v1() });
    let mut both = project((30, 1), &json!([]), |_| {});
    both.data = serde_json::from_value(document["data"].clone()).expect("data");
    both.data.push(serde_json::from_value(json!({ "id": "back", "anchor": { "type": "source", "source_id": "v2" },
        "kind": "points", "interpolation": "hold", "channels": ["nose"], "times": [0], "values": [0.5, 0.5] })).expect("set"));
    let follow = |data: &str, clip: &str| -> alpha2_model::AnimatedPoint {
        serde_json::from_value(json!({ "mode": "data", "data": data, "channel": "nose", "via": { "clip": clip }, "space": "canvas" }))
            .expect("binding")
    };
    both.timeline.tracks[0].clips[0].visual.position = follow("back", "c2");
    both.timeline.tracks[1].clips[0].visual.position = follow("face", "c1");
    assert!(matches!(
        ActiveIndex::build(&both),
        Err(crate::EvalError::InvalidProject(
            alpha2_model::ModelError::InvalidDataBinding { .. }
        ))
    ));
}

/// `links + 1` clips of `v1`, each on its own track; each follows the next in canvas space with
/// its position and its scale.
fn double_follow_chain(links: usize) -> Result<Project, alpha2_model::ProjectLoadError> {
    let follow = |clip: usize| {
        json!({ "mode": "data", "data": "face", "channel": "nose",
        "via": { "clip": format!("c{clip}") }, "space": "canvas" })
    };
    let tracks: Vec<Value> = (0..=links)
        .map(|index| {
            let mut clip = json!({ "id": format!("c{index}"), "source_id": "v1",
                "timeline_range": { "start": 0, "end": 240_000 },
                "source_range": { "start": 0, "end": 240_000 } });
            if index < links {
                clip["visual"] =
                    json!({ "position": follow(index + 1), "scale": follow(index + 1) });
            }
            json!({ "id": format!("t{index}"), "name": "V", "kind": "video", "clips": [clip] })
        })
        .collect();
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 1920, "height": 1080, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v1", "kind": "video", "locator": "v1.mp4" }],
        "timeline": { "tracks": tracks },
        "data": points_on_v1()
    });
    Project::from_json(&document.to_string())
}

#[test]
fn a_double_follow_chain_at_the_depth_limit_evaluates() {
    let project = double_follow_chain(alpha2_model::MAX_FOLLOW_DEPTH).expect("eight links");
    let index = ActiveIndex::build(&project).expect("index");
    let frame = crate::evaluate(&project, &index, MediaTime(1_000)).expect("frame");
    assert_eq!(frame.visual.len(), alpha2_model::MAX_FOLLOW_DEPTH + 1);
    assert!(frame.visual.iter().all(|layer| {
        layer
            .visual
            .is_some_and(|visual| visual.position.x.is_finite() && visual.scale.x.is_finite())
    }));
    assert!(double_follow_chain(alpha2_model::MAX_FOLLOW_DEPTH + 1).is_err());
}

/// An audio clip looping `source` ticks over `timeline` ticks, a one-word `words` set on its
/// source, and a caption track that follows the words through the clip's track.
fn tiny_loop(timeline: i64, source: i64) -> Value {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
        "timeline": { "tracks": [
            { "id": "t-audio", "name": "A", "kind": "audio", "clips": [
                { "id": "lp", "source_id": "a",
                  "timeline_range": { "start": 0, "end": timeline },
                  "source_range": { "start": 0, "end": source },
                  "time_map": { "type": "loop", "mode": "repeat" } } ] },
            { "id": "t-subs", "name": "C", "kind": "caption",
              "captions": { "from_words": { "data": "speech", "track": "t-audio", "max_chars": 40 } } }
        ] },
        "data": [{ "id": "speech", "anchor": { "type": "source", "source_id": "a" }, "kind": "words",
                   "words": [{ "start": 0, "end": source, "text": "Hi" }] }]
    })
}

#[test]
fn a_loop_of_the_most_passes_builds_its_index() {
    let passes = i64::try_from(alpha2_model::MAX_LOOP_PASSES).expect("passes");
    let project = Project::from_json(&tiny_loop(passes, 1).to_string()).expect("valid");
    ActiveIndex::build(&project).expect("index");
    let clip = &project.timeline.tracks[0].clips[0];
    let whole = source_range_to_timeline(
        clip.timeline_range,
        clip.source_range,
        &clip.time_map,
        project.settings.frame_rate,
        MediaTime(0),
        MediaTime(1),
    );
    assert_eq!(whole, Some(vec![clip.timeline_range]));
}

#[test]
fn a_loop_of_more_passes_is_refused_before_it_is_walked() {
    let document = tiny_loop(1 << 40, 1);
    let error = Project::from_json(&document.to_string()).expect_err("too many passes");
    assert_eq!(
        error.to_string(),
        "invalid project: clip lp loops 1099511627776 times; the maximum is 65536"
    );
    let passes = i64::try_from(alpha2_model::MAX_LOOP_PASSES).expect("passes");
    assert!(Project::from_json(&tiny_loop(passes + 1, 1).to_string()).is_err());
    let mut uncaptioned = document;
    uncaptioned["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .pop();
    uncaptioned["data"] = json!([]);
    let split = json!({ "op": "split_at",
        "times": { "list": [0], "anchor": { "type": "source", "source_id": "a" } },
        "target": { "track": "t-audio" } });
    let refused = crate::edit::apply_json(&uncaptioned.to_string(), &split.to_string());
    assert!(matches!(refused, Err(failure) if failure.refusal == "invalid_project"));
}

#[test]
fn words_mapped_through_a_long_loop_stop_at_the_word_limit() {
    let passes = i64::try_from(alpha2_model::MAX_LOOP_PASSES).expect("passes");
    // A two-tick source: each one-tick word is shown once per pass, apart from the next pass's.
    let with_words = |count: usize| {
        let mut document = tiny_loop(2 * passes, 2);
        document["data"][0]["words"] =
            json!(vec![json!({ "start": 0, "end": 1, "text": "Hi" }); count]);
        Project::from_json(&document.to_string()).expect("valid")
    };
    let project = with_words(1);
    let index = ActiveIndex::build(&project).expect("one cue per pass");
    let last_pass = crate::evaluate(&project, &index, MediaTime(2 * passes - 2)).expect("frame");
    assert_eq!(last_pass.captions.len(), 1);
    let bake = json!({ "op": "bake", "targets": [{ "track": "t-subs", "property": "captions" }] });
    let baked = crate::edit::apply_json(
        &serde_json::to_string(&with_words(4)).expect("json"),
        &bake.to_string(),
    );
    assert!(matches!(baked, Err(failure) if failure.refusal == "too_many_cues"));
    let refused = ActiveIndex::build(&with_words(4));
    assert_eq!(
        refused.err().map(|error| error.to_string()),
        Some(
            "cannot index invalid project: track t-subs derives more than 65536 caption cues, \
             maps more than 200000 words, or brings the project's caption tracks past 400000 \
             mapped words"
                .to_owned()
        )
    );
}

#[test]
fn a_gain_bound_to_data_changes_only_at_sample_times() {
    let project = project((30, 1), &frame_numbers("hold"), |document| {
        document["sources"][2]["id"] = json!("a1");
        document["data"][0]["anchor"]["source_id"] = json!("a1");
        document["timeline"]["tracks"][2]["clips"][0]["audio"] = json!({
            "gain": { "mode": "data", "data": "frames", "channel": "n", "via": { "clip": "c3" },
                      "remap": { "input": [0, 48], "output": [0, 1] } } });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context: SampleContext<'_> = index.sample_context(&project);
    let alpha2_model::Animated::Data(binding) = &project.timeline.tracks[2].clips[0].audio.gain
    else {
        panic!("a binding");
    };
    let mut tick = 0;
    let mut knots = Vec::new();
    while let Some(next) = crate::next_data_change(binding, MediaTime(tick), &context) {
        knots.push(next.ticks());
        tick = next.ticks();
    }
    assert_eq!(
        knots,
        (1..48).map(|frame| frame * 5_000).collect::<Vec<i64>>()
    );
}

/// Words on source `a1` every 10000 ticks from 0, each 8000 long, `w0`, `w1`, ...; a sentence
/// ends at `w5`; `w12` on is said by `B`.
fn words_on_a1() -> Value {
    let words = (0..24)
        .map(|index: i64| {
            let text = if index == 5 {
                format!("w{index}.")
            } else {
                format!("w{index}")
            };
            let mut word =
                json!({ "start": index * 10_000, "end": index * 10_000 + 8_000, "text": text });
            if index >= 12 {
                word["speaker"] = json!("B");
            }
            word
        })
        .collect::<Vec<_>>();
    json!([{ "id": "speech", "anchor": { "type": "source", "source_id": "a1" }, "kind": "words", "words": words }])
}

fn with_subtitles(document: &mut Value, clips: Value) {
    document["timeline"]["tracks"][2]["clips"] = clips;
    document["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({
        "id": "subs", "name": "Subs", "kind": "caption",
        "captions": { "from_words": { "data": "speech", "track": "t3", "max_chars": 42 } } }));
}

fn audio_clip(id: &str, timeline: (i64, i64), source: (i64, i64), map: &Value) -> Value {
    json!({ "id": id, "source_id": "a1", "timeline_range": { "start": timeline.0, "end": timeline.1 },
            "source_range": { "start": source.0, "end": source.1 }, "time_map": map })
}

fn cue_texts(project: &Project) -> Vec<(i64, i64, String, Option<String>)> {
    let captions = project.timeline.tracks[3]
        .captions
        .as_ref()
        .expect("captions");
    crate::caption_cues(project, &project.timeline.tracks[3].id, captions)
        .expect("within the limits")
        .into_iter()
        .map(|cue| {
            (
                cue.timeline_range.start().ticks(),
                cue.timeline_range.end().ticks(),
                cue.text.text().into_owned(),
                cue.speaker,
            )
        })
        .collect()
}

#[test]
fn cues_from_a_source_cut_into_three_clips_never_span_a_cut() {
    let forward = json!({ "type": "forward" });
    let project = project((30, 1), &words_on_a1(), |document| {
        with_subtitles(
            document,
            json!([
                audio_clip("x", (0, 30_000), (0, 30_000), &forward),
                audio_clip("y", (30_000, 60_000), (100_000, 130_000), &forward),
                audio_clip("z", (60_000, 120_000), (150_000, 210_000), &forward),
            ]),
        );
    });
    let shown = cue_texts(&project);
    for (from, to, ..) in &shown {
        let cuts = [30_000, 60_000];
        assert!(
            cuts.iter().all(|cut| !(from < cut && cut < to)),
            "cue {from}..{to} spans a cut"
        );
    }
    // Clip x shows w0..w2; y shows w10..w12 (w12 by B); z shows w15..w20.
    let texts = shown.iter().map(|cue| cue.2.as_str()).collect::<Vec<_>>();
    assert_eq!(
        texts,
        vec!["w0 w1 w2", "w10 w11", "w12", "w15 w16 w17 w18 w19 w20"]
    );
    assert_eq!(shown[2].3.as_deref(), Some("B"));
    // Each word keeps its own time as a run from the cue start.
    let index = ActiveIndex::build(&project).expect("index");
    let frame = crate::evaluate(&project, &index, MediaTime(35_000)).expect("frame");
    assert_eq!(frame.captions.len(), 1);
}

fn cut_at(project: &Project, at: i64) -> Project {
    let request = serde_json::from_value(json!({
        "op": "split_at", "times": { "list": [at], "anchor": { "type": "timeline" } },
        "target": { "track": "t3" } }))
    .expect("request");
    let (edited, report) = crate::edit::apply(project, &request).expect("a cut");
    assert_eq!(report.skipped.len(), 0);
    edited.into_project()
}

fn baked(project: &Project) -> Project {
    let request = serde_json::from_value(json!({
        "op": "bake", "targets": [{ "track": "subs", "property": "captions" }] }))
    .expect("request");
    crate::edit::apply(project, &request)
        .expect("a bake")
        .0
        .into_project()
}

fn whole_talk(source_end: i64) -> Project {
    project((30, 1), &words_on_a1(), |document| {
        let forward = json!({ "type": "forward" });
        with_subtitles(
            document,
            json!([audio_clip("x", (0, 240_000), (0, source_end), &forward)]),
        );
    })
}

#[test]
fn a_cut_that_removes_nothing_leaves_the_cues_as_they_were() {
    for source_end in [240_000, 200_001] {
        let whole = whole_talk(source_end);
        let cues = cue_texts(&whole);
        let inside_a_word = 32_000;
        let between_words = cues[0].0 + 28_000;
        let between_cues = cues[1].0;
        for at in [between_words, inside_a_word, between_cues, 120_000] {
            let at = at / 4_000 * 4_000;
            let parts = cut_at(&whole, at);
            assert_eq!(cue_texts(&parts), cues, "cut at {at} of {source_end}");
            assert_eq!(cue_texts(&baked(&parts)), cues, "baked, cut at {at}");
            assert_eq!(cue_texts(&cut_at(&baked(&whole), at)), cues, "cut, baked");
        }
    }
}

#[test]
fn a_cut_inside_any_pass_of_a_loop_leaves_the_cues_as_they_were() {
    for end in [240_000, 212_000] {
        let whole = project((30, 1), &words_on_a1(), |document| {
            let repeat = json!({ "type": "loop", "mode": "repeat" });
            let clips = json!([audio_clip("x", (0, end), (0, 72_000), &repeat)]);
            with_subtitles(document, clips);
        });
        let cues = cue_texts(&whole);
        for at in (4_000..end).step_by(4_000) {
            assert_eq!(cue_texts(&cut_at(&whole, at)), cues, "cut at {at} of {end}");
        }
    }
}

#[test]
fn the_last_pass_of_a_loop_shows_only_words_whose_middle_it_plays() {
    let last_word = |end: i64| {
        let whole = project((30, 1), &words_on_a1(), |document| {
            let repeat = json!({ "type": "loop", "mode": "repeat" });
            let clips = json!([audio_clip("x", (0, end), (0, 30_000), &repeat)]);
            with_subtitles(document, clips);
        });
        let (.., text, _) = cue_texts(&whole).pop().expect("a cue");
        text
    };
    assert_eq!(last_word(43_000), "w0");
    assert_eq!(last_word(45_000), "w0 w1");
}

#[test]
fn a_cut_that_removes_or_moves_something_ends_the_cue() {
    let parts = cut_at(&whole_talk(240_000), 32_000);
    let mut slipped = parts.clone();
    let source = &mut slipped.timeline.tracks[2].clips[1].source_range;
    *source = TimeRange::new(MediaTime(36_000), MediaTime(244_000)).expect("range");
    let mut apart = parts;
    let shown = &mut apart.timeline.tracks[2].clips[1].timeline_range;
    *shown = TimeRange::new(MediaTime(32_001), MediaTime(240_001)).expect("range");
    for (case, project) in [("slipped", slipped), ("apart", apart)] {
        for (from, to, text, _) in cue_texts(&project) {
            assert!(
                to <= 32_000 || from >= 32_000,
                "{case}: {text} {from}..{to}"
            );
        }
    }
}

#[test]
fn derived_cues_draw_their_speaker_label_but_never_hold_it() {
    let project = project((30, 1), &words_on_a1(), |document| {
        with_subtitles(
            document,
            json!([audio_clip(
                "x",
                (0, 240_000),
                (0, 240_000),
                &json!({ "type": "forward" })
            )]),
        );
        document["timeline"]["tracks"][3]["captions"]["speaker_label"] =
            json!({ "text": "{speaker} - " });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let cues = cue_texts(&project);
    assert!(cues.iter().all(|cue| !cue.2.contains(" - ")));
    let drawn = cues
        .iter()
        .map(|(start, ..)| {
            let frame = crate::evaluate(&project, &index, MediaTime(*start)).expect("frame");
            let caption = &frame.captions[0];
            (
                caption.text.text().into_owned(),
                caption.text.runs()[0].generated,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(drawn.len(), cues.len());
    for ((text, generated), (.., cue, speaker)) in drawn.iter().zip(&cues) {
        match speaker {
            Some(speaker) => {
                assert_eq!(*text, format!("{speaker} - {cue}"));
                assert!(*generated);
            }
            None => assert_eq!((text, *generated), (cue, false)),
        }
    }
    assert!(cues.iter().any(|cue| cue.3.is_some()) && cues.iter().any(|cue| cue.3.is_none()));
}

#[test]
fn reversed_and_frozen_clips_give_no_cues_and_loops_repeat() {
    let project = project((30, 1), &words_on_a1(), |document| {
        with_subtitles(
            document,
            json!([
                audio_clip("r", (0, 30_000), (0, 30_000), &json!({ "type": "reverse" })),
                audio_clip(
                    "f",
                    (30_000, 60_000),
                    (0, 30_000),
                    &json!({ "type": "freeze", "source_time": 5_000 })
                ),
                audio_clip(
                    "l",
                    (60_000, 150_000),
                    (0, 30_000),
                    &json!({ "type": "loop", "mode": "repeat" })
                ),
            ]),
        );
    });
    let cues = cue_texts(&project);
    let starts = cues.iter().map(|cue| cue.0).collect::<Vec<_>>();
    assert_eq!(starts, vec![60_000, 90_000, 120_000]);
    assert!(cues.iter().all(|cue| cue.2 == "w0 w1 w2"));
}

fn two_takes(overlap: i64) -> Project {
    let second = 120_000;
    let said = |text: &str, at: i64| {
        text.split(' ')
            .zip(0..)
            .map(|(text, index)| {
                let start = at + index * 36_000;
                json!({ "start": start, "end": start + 33_600, "text": text })
            })
            .collect::<Vec<_>>()
    };
    let words = [
        said("that was the first take.", 984_000),
        said("Sorry again please", 1_230_000),
        said(
            "so we are here to talk about captions today my friends",
            2_412_000,
        ),
    ]
    .concat();
    let data = json!([{ "id": "speech", "anchor": { "type": "source", "source_id": "v1" },
                        "kind": "words", "words": words }]);
    project((30, 1), &data, |document| {
        let cut = 10 * second;
        let clip = |id: &str, from: i64, to: i64, source: i64| {
            json!({ "id": id, "source_id": "v1", "timeline_range": { "start": from, "end": to },
                    "source_range": { "start": source, "end": source + to - from } })
        };
        let tracks = &mut document["timeline"]["tracks"];
        tracks[0]["clips"] = json!([
            clip("a", 0, cut + overlap, 0),
            clip("b", cut, 18 * second, 20 * second)
        ]);
        if overlap > 0 {
            tracks[0]["transitions"] = json!([{
                "from_clip": "a", "to_clip": "b",
                "timeline_range": { "start": cut, "end": cut + overlap },
                "easing": { "type": "linear" },
                "effect": { "id": "alpha2.transition.fade", "version": 1, "params": {} } }]);
        }
        tracks.as_array_mut().expect("tracks").push(json!({
            "id": "subs", "name": "Subs", "kind": "caption",
            "captions": { "from_words": { "data": "speech", "track": "t1", "max_chars": 40 } } }));
    })
}

#[test]
fn a_crossfade_shows_the_lines_of_both_clips_together() {
    let faded = two_takes(60_000);
    let line = |from: i64, to: i64, text: &str| (from, to, text.to_owned(), None);
    let shown = [
        line(984_000, 1_161_600, "that was the first take."),
        line(
            1_212_000,
            1_497_600,
            "so we are here to talk about captions",
        ),
        line(1_230_000, 1_260_000, "Sorry"),
        line(1_500_000, 1_605_600, "today my friends"),
    ];
    assert_eq!(cue_texts(&faded), shown);
    assert_eq!(cue_texts(&baked(&faded)), shown);
    assert_eq!(
        cue_texts(&two_takes(0)),
        [0, 1, 3].map(|index| shown[index].clone())
    );
}

#[test]
fn words_of_too_many_speakers_at_once_are_refused_with_the_time() {
    let talking = |speakers: usize| {
        let words = (0..speakers)
            .map(|speaker| {
                json!({ "start": 4_000, "end": 90_000, "text": "Yes",
                        "speaker": format!("s{speaker}") })
            })
            .collect::<Vec<_>>();
        let data = json!([{ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words",
                            "words": words }]);
        project((30, 1), &data, |document| {
            document["timeline"]["tracks"]
                .as_array_mut()
                .expect("tracks")
                .push(json!({ "id": "subs", "name": "Subs", "kind": "caption",
                    "captions": { "from_words": { "data": "speech", "max_chars": 42 } } }));
        })
    };
    assert_eq!(cue_texts(&talking(256)).len(), 256);
    let refused = ActiveIndex::build(&talking(257)).map(drop);
    assert!(
        refused.as_ref().is_err_and(|error| error
            .to_string()
            .contains("track subs shows more than 256 caption cues at tick 4000")),
        "{refused:?}"
    );
}

#[test]
fn timeline_words_group_as_they_are() {
    let words = json!([{ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words", "words": [
        { "start": 0, "end": 5_000, "text": "Hello" }, { "start": 6_000, "end": 9_000, "text": "there." },
        { "start": 300_000, "end": 305_000, "text": "Later" } ] }]);
    let project = project((30, 1), &words, |document| {
        document["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks")
            .push(json!({
            "id": "subs", "name": "Subs", "kind": "caption",
            "captions": { "from_words": { "data": "speech", "max_chars": 42 } } }));
    });
    let cues = cue_texts(&project);
    assert_eq!(
        cues.iter().map(|cue| cue.2.as_str()).collect::<Vec<_>>(),
        vec!["Hello there.", "Later"]
    );
    assert_eq!(
        project.extent().map(|range| range.end().ticks()),
        Some(305_000)
    );
}

fn changes(project: &Project, index: &ActiveIndex, from: i64) -> Vec<i64> {
    let context = index.sample_context(project);
    let alpha2_model::Animated::Data(binding) =
        &project.timeline.tracks[0].clips[0].visual.rotation_degrees
    else {
        panic!("a binding");
    };
    let mut ticks = Vec::new();
    let mut tick = from;
    while let Some(next) = crate::next_data_change(binding, MediaTime(tick), &context) {
        assert!(next.ticks() > tick, "changes ascend");
        ticks.push(next.ticks());
        tick = next.ticks();
    }
    ticks
}

fn retimed(map: &Value, timeline: (i64, i64), source: (i64, i64)) -> Project {
    project((24, 1), &frame_numbers("hold"), |document| {
        opacity_follows(document);
        let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
        clip["time_map"] = map.clone();
        clip["timeline_range"] = json!({ "start": timeline.0, "end": timeline.1 });
        clip["source_range"] = json!({ "start": source.0, "end": source.1 });
    })
}

#[test]
fn a_held_value_changes_only_where_a_change_is_reported() {
    let key = |time: i64, source_time: i64, interpolation: Value| json!({ "time": time, "source_time": source_time, "interpolation": interpolation });
    let linear = json!({ "type": "linear" });
    let maps = [
        json!({ "type": "forward" }),
        json!({ "type": "reverse" }),
        json!({ "type": "loop", "mode": "repeat" }),
        json!({ "type": "loop", "mode": "ping_pong" }),
        json!({ "type": "curve", "keyframes": [
            key(1_000, 2_000, linear.clone()),
            key(9_000, 21_000, json!({ "type": "value_bezier", "leave": 30_000.0, "arrive": 30_000.0 })),
            key(15_000, 4_000, json!({ "type": "hold" })),
            key(16_000, 14_000, linear.clone())] }),
        json!({ "type": "curve", "after": "ping_pong", "before": "repeat", "keyframes": [
            key(3_000, 0, json!({ "type": "cubic_bezier", "x1": 0.3, "y1": 1.8, "x2": 0.6, "y2": -0.5 })),
            key(7_000, 23_000, linear.clone()),
            key(8_000, 11_000, linear)] }),
    ];
    for map in &maps {
        let project = retimed(map, (0, 30_000), (0, 24_000));
        let index = ActiveIndex::build(&project).expect("index");
        let reported = changes(&project, &index, 0);
        let mut previous = rotation(&project, &index, 0);
        let mut seen = 0;
        for tick in 1..30_000 {
            let value = rotation(&project, &index, tick);
            if value.to_bits() != previous.to_bits() {
                assert!(reported.binary_search(&tick).is_ok(), "{map} at {tick}");
                seen += 1;
            }
            previous = value;
        }
        assert!(seen > 3, "{map} changes");
        assert!(
            reported.len() <= seen + 16,
            "{map}: {} for {seen}",
            reported.len()
        );
    }
}

#[test]
fn captions_from_words_follow_a_time_curve() {
    let key = |time: i64, source_time: i64, kind: &str| json!({ "time": time, "source_time": source_time, "interpolation": { "type": kind } });
    let map = json!({ "type": "curve", "keyframes": [
        key(0, 0, "linear"), key(30_000, 30_000, "hold"),
        key(50_000, 30_000, "linear"), key(80_000, 0, "linear")] });
    let project = project((30, 1), &words_on_a1(), |document| {
        with_subtitles(
            document,
            json!([audio_clip("k", (0, 80_000), (0, 240_000), &map)]),
        );
    });
    let cues = cue_texts(&project);
    let clip = &project.timeline.tracks[2].clips[0];
    let alpha2_model::DataValues::Words(words) = &project.data[0].values else {
        panic!("words");
    };
    for (from, to, text, _) in &cues {
        for tick in *from..*to {
            let shown = picture_source_time(
                clip.timeline_range,
                clip.source_range,
                &clip.time_map,
                FrameRate::new(30, 1).expect("rate"),
                MediaTime(tick),
            )
            .expect("a source time");
            let said = words
                .iter()
                .filter(|word| word.start <= shown && shown < word.end)
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>();
            assert!(
                said.iter()
                    .all(|word| text.split(' ').any(|part| part == *word)),
                "{text:?} at {tick} shows {said:?}"
            );
        }
    }
    let with = |word: &str| {
        cues.iter()
            .filter(|cue| cue.2.split(' ').any(|part| part == word))
            .map(|cue| (cue.0, cue.1))
            .collect::<Vec<_>>()
    };
    assert_eq!(with("w1").len(), 2, "shown forward, then backward");
    assert_eq!(with("w3").len(), 1, "held");
    let held = with("w3")[0];
    assert!(
        held.0 <= 30_000 && held.1 > 50_000,
        "over the hold: {held:?}"
    );
}

#[test]
fn a_linear_value_read_through_a_bending_segment_turns_every_tick() {
    let key = |time: i64, source_time: i64, interpolation: Value| json!({ "time": time, "source_time": source_time, "interpolation": interpolation });
    let map = json!({ "type": "curve", "keyframes": [
        key(0, 0, json!({ "type": "linear" })),
        key(10_000, 12_000, json!({ "type": "value_bezier", "leave": 0.0, "arrive": 0.0 })),
        key(20_000, 22_000, json!({ "type": "linear" })),
        key(30_000, 23_000, json!({ "type": "linear" }))] });
    let project = project((24, 1), &frame_numbers("linear"), |document| {
        opacity_follows(document);
        let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
        clip["time_map"] = map.clone();
        clip["timeline_range"] = json!({ "start": 0, "end": 30_000 });
    });
    let index = ActiveIndex::build(&project).expect("index");
    let context = index.sample_context(&project);
    let bound = &project.timeline.tracks[0].clips[0].visual.rotation_degrees;
    let knot = |tick: i64| crate::next_knot(bound, tick, &context);
    assert_eq!(
        knot(0),
        Some(4_167),
        "a source frame of 5000 ticks at 1.2 times"
    );
    assert_eq!(knot(8_334), Some(10_000), "the keyframe bends the line");
    assert_eq!(knot(10_000), Some(10_001));
    assert_eq!(knot(15_000), Some(15_001));
    assert_eq!(knot(19_999), Some(20_000));
    assert_eq!(knot(20_000), None, "no frame passes on the last line");
    for (from, to) in [
        (0, 4_167),
        (4_167, 8_334),
        (8_334, 10_000),
        (20_000, 29_999),
    ] {
        let (first, last) = (
            rotation(&project, &index, from),
            rotation(&project, &index, to),
        );
        for tick in (from..to).step_by(13) {
            #[expect(clippy::cast_precision_loss, reason = "small tick counts")]
            let along = first + (last - first) * (tick - from) as f32 / (to - from) as f32;
            let value = rotation(&project, &index, tick);
            assert!(
                (value - along).abs() < 2e-3,
                "{from}..{to} at {tick}: {value} for {along}"
            );
        }
    }
}

#[test]
fn an_extent_takes_the_spaces_scale_and_nothing_else() {
    let data = json!([
        { "id": "box", "anchor": { "type": "source", "source_id": "v1" }, "kind": "points",
          "interpolation": "hold", "channels": ["size"], "times": [0], "values": [0.4, 0.5] },
        { "id": "stab", "anchor": { "type": "source", "source_id": "v1" }, "kind": "similarity",
          "interpolation": "hold", "times": [0], "values": [0.1, -0.2, 30.0, 0.8] }
    ]);
    for (scale_x, scale_y) in [(0.5_f32, 0.5_f32), (2.0, 2.0), (-2.0, 0.5)] {
        let project = project((30, 1), &data, |document| {
            document["sources"][0]["fingerprint"] =
                json!({ "streams": { "video": { "width": 1440, "height": 1080 } } });
            document["timeline"]["tracks"][0]["clips"][0]["visual"] = json!({
                "position": { "mode": "constant", "value": { "x": 0.3, "y": 0.6 } },
                "rotation_degrees": { "mode": "constant", "value": 40.0 },
                "scale": { "mode": "constant", "value": { "x": scale_x, "y": scale_y } },
                "correction": { "data": "stab" } });
        });
        let index = crate::DataIndex::new(&project);
        let context = SampleContext::timeline(&project, &index);
        let read = |space: &str| {
            let binding = serde_json::from_value(json!({ "data": "box", "channel": "size",
                "via": { "clip": "c1" }, "space": space, "measure": "extent" }))
            .expect("binding");
            crate::bound_vec2(&binding, MediaTime(0), &context).expect("a value")
        };
        let picture = Vec2::new(0.4 * 0.75, 0.5);
        assert_eq!(read("picture"), picture);
        let canvas = read("canvas");
        let (expected_x, expected_y) = (
            f64::from(picture.x) * 0.8 * f64::from(scale_x.abs()),
            f64::from(picture.y) * 0.8 * f64::from(scale_y.abs()),
        );
        assert!(
            (f64::from(canvas.x) - expected_x).abs() < 1e-6
                && (f64::from(canvas.y) - expected_y).abs() < 1e-6,
            "{canvas:?} at scale ({scale_x}, {scale_y})"
        );
    }
}

#[test]
fn derived_cues_take_only_speakers_an_authored_cue_may_name() {
    let long = "s".repeat(100);
    for speaker in [String::new(), long] {
        let mut document = json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [],
            "data": [{ "id": "words", "anchor": { "type": "timeline" }, "kind": "words",
                "words": [ { "start": 0, "end": 60_000, "text": "hello.", "speaker": speaker } ] }],
            "timeline": { "tracks": [ { "id": "subs", "name": "Subs", "kind": "caption",
                "captions": { "from_words": { "data": "words", "max_chars": 42 }, "speaker_label": {} } } ] }
        });
        let Ok(project) = Project::from_json(&document.to_string()) else {
            continue;
        };
        let captions = project.timeline.tracks[0]
            .captions
            .as_ref()
            .expect("captions");
        let mut cues = crate::caption_cues(&project, &project.timeline.tracks[0].id, captions)
            .expect("within the limits");
        captions
            .speaker_label
            .as_ref()
            .expect("a label")
            .apply(&mut cues);
        let texts: Vec<_> = cues
            .iter()
            .map(|cue| cue.text.text().into_owned())
            .collect();
        document["timeline"]["tracks"][0]["captions"] = json!({
            "cues": [ { "timeline_range": { "start": 0, "end": 60_000 }, "text": "hello.",
                        "speaker": speaker } ] });
        panic!(
            "{} bytes of speaker load and draw {texts:?}; as an authored cue: {:?}",
            speaker.len(),
            Project::from_json(&document.to_string()).err()
        );
    }
}

#[test]
fn a_word_speaker_of_one_to_the_most_bytes_labels_its_cue() {
    for speaker in [
        "a".to_owned(),
        "s".repeat(alpha2_model::MAX_CAPTION_NAME_BYTES),
    ] {
        let document = json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [],
            "data": [{ "id": "words", "anchor": { "type": "timeline" }, "kind": "words",
                "words": [ { "start": 0, "end": 60_000, "text": "hello.", "speaker": speaker } ] }],
            "timeline": { "tracks": [ { "id": "subs", "name": "Subs", "kind": "caption",
                "captions": { "from_words": { "data": "words", "max_chars": 42 },
                              "speaker_label": { "text": "{speaker}: " } } } ] }
        });
        let project = Project::from_json(&document.to_string()).expect("a valid speaker");
        let captions = project.timeline.tracks[0]
            .captions
            .as_ref()
            .expect("captions");
        let mut cues = crate::caption_cues(&project, &project.timeline.tracks[0].id, captions)
            .expect("within the limits");
        captions
            .speaker_label
            .as_ref()
            .expect("a label")
            .apply(&mut cues);
        let texts: Vec<_> = cues
            .iter()
            .map(|cue| cue.text.text().into_owned())
            .collect();
        assert_eq!(texts, [format!("{speaker}: hello.")]);
    }
}

fn cut_talk(words: usize, clips: usize) -> Project {
    let ticks = |value: usize| i64::try_from(value).expect("small");
    let word = 48_000;
    let length = ticks(words) * word;
    let spoken = (0..ticks(words))
        .map(|at| json!({ "start": at * word, "end": at * word + 40_000, "text": "word" }))
        .collect::<Vec<_>>();
    let edge = |at: usize| length / 4_000 * ticks(at) / ticks(clips) * 4_000;
    let shown = (0..clips)
        .map(|at| {
            let range = json!({ "start": edge(at), "end": edge(at + 1) });
            json!({ "id": format!("c{at}"), "source_id": "v", "timeline_range": range, "source_range": range })
        })
        .collect::<Vec<_>>();
    let tracks = json!([
        { "id": "t", "name": "T", "kind": "video", "clips": shown },
        { "id": "s", "name": "S", "kind": "caption",
          "captions": { "from_words": { "data": "speech", "track": "t", "max_chars": 40 } } }]);
    let document = json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{ "id": "speech", "anchor": { "type": "source", "source_id": "v" }, "kind": "words", "words": spoken }],
        "timeline": { "tracks": tracks }
    });
    Project::from_json(&document.to_string()).expect("valid")
}

#[test]
fn deriving_captions_scales_with_the_words_and_the_clips() {
    alpha2_scaling_support::assert_linear_shared(
        "captions from words",
        200,
        |clips| cut_talk(clips * 8, clips),
        |project| {
            let track = &project.timeline.tracks[1];
            crate::caption_cues(
                project,
                &track.id,
                track.captions.as_ref().expect("captions"),
            )
            .expect("cues")
        },
    );
}

#[test]
fn the_words_of_a_range_are_those_whose_middle_it_holds() {
    let mut state = 1_u64;
    let mut below = |limit: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        i64::try_from((state >> 33) % limit).expect("small")
    };
    for longest in [1, 50, 5_000] {
        let mut words = (0..400)
            .map(|_| {
                let start = below(10_000);
                alpha2_model::DataWord {
                    start: MediaTime(start),
                    end: MediaTime(start + 1 + below(longest)),
                    ..serde_json::from_value(json!({ "start": 0, "end": 1, "text": "a" }))
                        .expect("a word")
                }
            })
            .collect::<Vec<_>>();
        words.sort_by_key(|word| (word.start, word.end));
        let by_middle = crate::captions::WordsByMiddle::new(&words);
        for _ in 0..200 {
            let start = below(12_000);
            let range = TimeRange::new(MediaTime(start), MediaTime(start + 1 + below(800)))
                .expect("a range");
            let middle = |word: &alpha2_model::DataWord| {
                MediaTime(i64::midpoint(word.start.ticks(), word.end.ticks()))
            };
            assert!(
                by_middle
                    .inside(range)
                    .eq(words.iter().filter(|word| range.contains(middle(word)))),
                "{range:?} of words up to {longest} ticks long"
            );
        }
    }
}

#[allow(clippy::cast_precision_loss)]
fn held_numbers(times: &[i64]) -> Value {
    json!([{ "id": "frames", "anchor": { "type": "source", "source_id": "v1" }, "kind": "scalars",
             "interpolation": "hold", "channels": ["n"], "times": times,
             "values": (0..times.len()).map(|frame| frame as f32).collect::<Vec<_>>() }])
}

#[test]
fn a_split_of_a_slowed_clip_keeps_its_held_values() {
    use crate::edit::{EditRequest, apply};
    let mut wrong = Vec::new();
    let speeds = [(1, 3), (2, 3), (1, 2), (3, 4)];
    let shown = ["forward", "reverse"]
        .into_iter()
        .flat_map(|map| speeds.map(|(num, den)| (map, num, den)));
    for (map, num, den) in shown {
        let source = 48_000 * num;
        let project = project(
            (30, 1),
            &held_numbers(&(0..60).map(|frame| frame * 4_000).collect::<Vec<_>>()),
            |document| {
                opacity_follows(document);
                let clip = &mut document["timeline"]["tracks"][0]["clips"][0];
                clip["timeline_range"] = json!({ "start": 0, "end": 48_000 * den });
                clip["source_range"] = json!({ "start": 0, "end": source });
                clip["time_map"] = json!({ "type": map });
            },
        );
        let read = |project: &Project, tick: i64| {
            let index = ActiveIndex::build(project).expect("index");
            let clip = project.timeline.tracks[0]
                .clips
                .iter()
                .find(|clip| clip.timeline_range.contains(MediaTime(tick)))
                .expect("a clip");
            sample_scalar(
                &clip.visual.rotation_degrees,
                MediaTime(tick),
                &index.sample_context(project),
            )
        };
        for cut in 1..=4_i64 {
            let edit: EditRequest = serde_json::from_value(json!({ "op": "split_at",
                "times": { "list": [cut * 4_000], "anchor": { "type": "timeline" } },
                "target": { "clips": ["c1"] } }))
            .expect("edit");
            let (split, _) = apply(&project, &edit).expect("splits");
            let late = (0..12 * den)
                .filter(|frame| {
                    let tick = frame * 4_000;
                    (read(&project, tick) - read(&split, tick)).abs() > 0.5
                })
                .collect::<Vec<_>>();
            if !late.is_empty() {
                wrong.push(format!(
                    "{map} at {num}/{den} speed cut at frame {cut}: frames {late:?}"
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "kept frames read another sample: {wrong:#?}"
    );
}

#[test]
fn a_split_keeps_when_a_held_key_of_a_slowed_composition_comes() {
    use crate::edit::{EditRequest, apply};
    let keys = (0..12)
        .map(
            |key| json!({ "time": key * 4_000, "value": key, "interpolation": { "type": "hold" } }),
        )
        .collect::<Vec<_>>();
    let mut wrong = Vec::new();
    for (num, den) in [(1, 3), (2, 3), (1, 2)] {
        let project = project((30, 1), &json!([]), |document| {
            document["compositions"] = json!([{ "id": "look", "output": "turned", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "turned", "op": { "type": "transform", "input": "clip", "transform": {
                    "rotation_degrees": { "mode": "keyframes", "keyframes": keys } } } }] }]);
            document["timeline"]["tracks"][0]["clips"][0]["composition"] =
                json!({ "id": "look", "scale": { "num": num, "den": den } });
        });
        let turned = |project: &Project, tick: i64| {
            let index = ActiveIndex::build(project).expect("index");
            let frame = crate::evaluate(project, &index, MediaTime(tick)).expect("frame");
            let shown = frame.visual[0].composition.expect("a composition");
            let alpha2_model::NodeOp::Transform { transform, .. } =
                &project.compositions[0].nodes[1].op
            else {
                panic!("a transform");
            };
            sample_scalar(
                &transform.rotation_degrees,
                shown.time(),
                &index.sample_context(project),
            )
        };
        for cut in 1..=3_i64 {
            let edit: EditRequest = serde_json::from_value(json!({ "op": "split_at",
                "times": { "list": [cut * 4_000], "anchor": { "type": "timeline" } },
                "target": { "clips": ["c1"] } }))
            .expect("edit");
            let (split, _) = apply(&project, &edit).expect("splits");
            let late = (0..36)
                .filter(|frame| {
                    let tick = frame * 4_000;
                    (turned(&project, tick) - turned(&split, tick)).abs() > 0.5
                })
                .collect::<Vec<_>>();
            if !late.is_empty() {
                wrong.push(format!("{num}/{den} cut at frame {cut}: frames {late:?}"));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a held key comes at another frame: {wrong:#?}"
    );
}

#[test]
fn lost_samples_read_alike_with_and_without_the_index_of_known_ones() {
    let lost_every = |step: usize, offset: usize| {
        (0..12)
            .map(|sample| {
                (sample % step == offset).then(|| f32::from(u8::try_from(sample).expect("small")))
            })
            .collect::<Vec<_>>()
    };
    for channels in [
        [lost_every(3, 2), lost_every(5, 0)],
        [lost_every(1, 0), lost_every(20, 13)],
        [lost_every(20, 11), lost_every(20, 0)],
    ] {
        for interpolation in [
            alpha2_model::DataInterpolation::Hold,
            alpha2_model::DataInterpolation::Linear,
        ] {
            let samples = alpha2_model::DataSamples {
                interpolation,
                channels: vec!["x".to_owned(), "y".to_owned()],
                times: (0..12).map(|sample| MediaTime(10 * sample + 5)).collect(),
                values: (0..12)
                    .flat_map(|sample| [channels[0][sample], channels[1][sample]])
                    .collect(),
            };
            let known = crate::data::KnownSamples::default();
            for channel in 0..2 {
                for tick in 0..130 {
                    assert_eq!(
                        known.sample(&samples, channel, 1, MediaTime(tick)),
                        crate::sample_channel(&samples, channel, 1, MediaTime(tick)),
                        "channel {channel} at {tick}"
                    );
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
#[expect(clippy::cast_precision_loss, reason = "a small whole number")]
fn cpu_ms<T>(mut work: impl FnMut() -> T) -> f64 {
    let now = || {
        std::fs::read_to_string("/proc/thread-self/schedstat")
            .expect("schedstat")
            .split(' ')
            .next()
            .and_then(|value| value.parse::<u64>().ok())
            .expect("nanoseconds")
    };
    (0..3)
        .map(|_| {
            let (before, mut runs) = (now(), 0_u32);
            while now() - before < 100_000_000 {
                for _ in 0..4 {
                    std::hint::black_box(work());
                }
                runs += 4;
            }
            (now() - before) as f64 / 1e6 / f64::from(runs)
        })
        .fold(f64::INFINITY, f64::min)
}

#[cfg(target_os = "linux")]
fn long_document(clips: i64, data: &Value) -> String {
    let clips = (0..clips)
        .map(|at| {
            let range = json!({ "start": at * 40_000, "end": (at + 1) * 40_000 });
            json!({ "id": format!("c{at}"), "source_id": "v", "timeline_range": range, "source_range": range,
                "visual": { "opacity": { "mode": "keyframes", "keyframes": [
                    { "time": 0, "value": 0.0, "interpolation": { "type": "linear" } },
                    { "time": 8_000, "value": 1.0, "interpolation": { "type": "hold" } }] } } })
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": data,
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
    })
    .to_string()
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "a measurement, for a release build"]
#[expect(clippy::cast_precision_loss, reason = "a small whole number")]
fn loading_and_indexing_reads_and_checks_a_document_once() {
    let samples = 300_000_i64;
    let points = json!([{ "id": "track", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
        "interpolation": "linear", "channels": ["a"],
        "times": (0..samples).map(|at| at * 4_000).collect::<Vec<_>>(),
        "values": (0..samples * 2).map(|at| f64::from(u32::try_from(at % 9_973).expect("small")) / 9_973.0).collect::<Vec<_>>() }]);
    let words = json!([{ "id": "speech", "anchor": { "type": "source", "source_id": "v" }, "kind": "words",
        "words": (0..10_000).map(|at| json!({ "start": at * 40_000, "end": at * 40_000 + 30_000, "text": "word" })).collect::<Vec<_>>() }]);
    let mut wasted = Vec::new();
    for (name, text) in [
        ("300,000 points, 2,000 clips", long_document(2_000, &points)),
        ("10,000 words, 1,000 clips", long_document(1_000, &words)),
        ("4,000 clips", long_document(4_000, &json!([]))),
        ("100 clips", long_document(100, &json!([]))),
    ] {
        let parse = cpu_ms(|| serde_json::from_str::<Project>(&text).expect("valid"));
        let project = alpha2_model::ValidProject::from_json(&text).expect("valid");
        let build = cpu_ms(|| ActiveIndex::build(&project).expect("index"));
        let validate = cpu_ms(|| project.validate().expect("valid"));
        let index = build - validate;
        let both = cpu_ms(|| {
            let loaded = alpha2_model::ValidProject::from_json(&text).expect("valid");
            ActiveIndex::of_valid(&loaded).expect("index")
        });
        let share = (both - parse - index) / both * 100.0;
        println!(
            "{name}: {:.2} MB, parse and check {parse:.3} ms, index {index:.3} ms, both {both:.3} ms, a second check would take {validate:.3} ms: {share:.0} % is neither",
            text.len() as f64 / 1e6
        );
        wasted.push(share);
    }
    assert!(
        wasted.iter().all(|share| *share < 10.0),
        "{wasted:?} percent"
    );
}
