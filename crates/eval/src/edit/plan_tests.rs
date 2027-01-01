use super::tests::{FRAME, clip, corpus, fade_gain, kept_moments_hold, load, timeline_list};
use super::*;
use alpha2_model::{ModelError, Project};
use serde_json::{Value, json};

fn request(value: &Value) -> EditRequest {
    serde_json::from_value(value.clone()).expect("request")
}

fn split(frames: &[i64], target: &Value) -> Value {
    json!({ "op": "split_at", "target": target,
            "times": { "list": frames.iter().map(|frame| frame * FRAME).collect::<Vec<_>>(),
                       "anchor": { "type": "timeline" } } })
}

fn skipped(report: &EditReport) -> Vec<(&str, i64, SkipReason)> {
    report
        .skipped
        .iter()
        .map(|skip| (skip.clip.as_str(), skip.time.ticks() / FRAME, skip.reason))
        .collect()
}

fn one_track(clips: &[Value], transitions: &Value) -> Project {
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" }
        ],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips,
                                   "transitions": transitions }] }
    }))
}

#[test]
fn a_split_inside_a_transition_skips_that_cut_and_keeps_the_rest() {
    let project = load(&corpus());
    let (edited, report) = apply(
        &project,
        &request(&split(&[20, 35, 60], &json!({ "track": "t-mix" }))),
    )
    .expect("split");
    assert_eq!(
        skipped(&report),
        [
            ("ta", 35, SkipReason::InTransition),
            ("tb", 35, SkipReason::InTransition)
        ]
    );
    assert_eq!(report.created.len(), 2);
    kept_moments_hold(&project, &edited, &report, false);
    // A cut on the transition's edge is no cut inside it.
    let (_, report) = apply(
        &project,
        &request(&split(&[30], &json!({ "track": "t-mix" }))),
    )
    .expect("split");
    assert_eq!(skipped(&report), []);
}

#[test]
fn removing_without_ripple_on_one_side_of_a_transition_trims_both_sides() {
    let project = load(&corpus());
    for target in [["ta"].as_slice(), &["tb"], &["ta", "tb"]] {
        let (edited, report) = apply(
            &project,
            &EditRequest::RemoveRanges {
                ranges: timeline_list(&[(35, 38)]),
                target: Target::Clips(
                    target
                        .iter()
                        .map(|id| alpha2_model::ClipId::new(*id).expect("id"))
                        .collect(),
                ),
                ripple: Ripple::None,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
        )
        .expect("edit");
        assert!(
            edited.timeline.tracks[6].transitions.is_empty(),
            "{target:?}"
        );
        kept_moments_hold(&project, &edited, &report, false);
    }
}

/// A loop of 20 source frames over frames 0..70 dissolving into `y` over frames 50..70.
fn loop_into_a_transition() -> Project {
    let looped = clip(
        "lp",
        "v",
        (0, 70),
        (0, 20),
        &json!({ "type": "loop", "mode": "repeat" }),
    );
    let y = clip("y", "w", (50, 100), (0, 50), &json!({ "type": "forward" }));
    one_track(
        &[looped, y],
        &json!([{ "from_clip": "lp", "to_clip": "y",
                  "timeline_range": { "start": 50 * FRAME, "end": 70 * FRAME },
                  "easing": { "type": "linear" }, "effect": { "id": "alpha2.transition.fade", "version": 1 } }]),
    )
}

#[test]
fn a_loop_cut_whose_next_pass_starts_inside_a_transition_is_skipped_or_refused() {
    let project = loop_into_a_transition();
    // Cutting at 45 starts a part mid-pass, so a piece starts at the wrap at 60.
    let (edited, report) = apply(
        &project,
        &request(&split(&[45], &json!({ "clips": ["lp"] }))),
    )
    .expect("split");
    assert_eq!(skipped(&report), [("lp", 45, SkipReason::InTransition)]);
    assert_eq!(*edited, project);
    let (_, report) = apply(
        &project,
        &request(&split(&[40], &json!({ "clips": ["lp"] }))),
    )
    .expect("split");
    assert_eq!(skipped(&report), []);
    let removal = json!({ "op": "remove_ranges", "ranges": { "list": [{ "start": 44 * FRAME, "end": 46 * FRAME }],
                          "anchor": { "type": "timeline" } }, "target": { "clips": ["lp"] }, "ripple": "none" });
    assert_eq!(
        apply(&project, &request(&removal)).expect_err("refused"),
        EditError::InTransition {
            clip: alpha2_model::ClipId::new("lp").expect("id"),
            time: MediaTime(60 * FRAME),
        }
    );
}

fn fade_gains(project: &Project, frames: std::ops::Range<i64>) -> Vec<Option<f32>> {
    frames
        .map(|frame| {
            let time = MediaTime(frame * FRAME);
            project.timeline.tracks[0]
                .clips
                .iter()
                .find(|clip| clip.timeline_range.contains(time))
                .map(|clip| fade_gain(clip, time))
        })
        .collect()
}

fn loop_that_fades(mode: &str, audio: &Value) -> Project {
    let mut looped = clip(
        "lp",
        "v",
        (0, 70),
        (0, 20),
        &json!({ "type": "loop", "mode": mode }),
    );
    looped["audio"] = audio.clone();
    one_track(&[looped], &json!([]))
}

#[test]
fn a_loop_split_whose_next_pass_starts_inside_the_fade_out_is_skipped() {
    for mode in ["repeat", "ping_pong"] {
        let project = loop_that_fades(mode, &json!({ "fade_out": 15 * FRAME }));
        let split_at = |frame| {
            apply(
                &project,
                &request(&split(&[frame], &json!({ "clips": ["lp"] }))),
            )
            .expect("split")
        };
        let (edited, report) = split_at(40);
        assert_eq!(skipped(&report), []);
        assert_eq!(fade_gains(&edited, 0..70), fade_gains(&project, 0..70));
        let (edited, report) = split_at(45);
        assert_eq!(skipped(&report), [("lp", 45, SkipReason::InFade)]);
        assert_eq!(*edited, project);
    }
}

#[test]
fn a_loop_removal_whose_next_pass_starts_inside_the_fade_out_is_refused() {
    let project = loop_that_fades("repeat", &json!({ "fade_out": 15 * FRAME }));
    let remove = |from: i64, to: i64| {
        let removal = json!({ "op": "remove_ranges", "target": { "clips": ["lp"] },
            "ranges": { "list": [{ "start": from * FRAME, "end": to * FRAME }],
                        "anchor": { "type": "timeline" } } });
        apply(&project, &request(&removal))
    };
    assert_eq!(
        remove(44, 46).expect_err("refused"),
        EditError::InFade {
            clip: alpha2_model::ClipId::new("lp").expect("id"),
            time: MediaTime(60 * FRAME),
        }
    );
    let (edited, _) = remove(38, 40).expect("a cut on a pass boundary");
    assert_eq!(fade_gains(&edited, 38..68), fade_gains(&project, 40..70));
}

#[test]
fn a_loop_that_fades_in_is_cut_after_the_fade() {
    for mode in ["repeat", "ping_pong"] {
        let project = loop_that_fades(mode, &json!({ "fade_in": 25 * FRAME }));
        let (edited, report) = apply(
            &project,
            &request(&split(&[20, 30, 45], &json!({ "clips": ["lp"] }))),
        )
        .expect("split");
        assert_eq!(skipped(&report), [("lp", 20, SkipReason::InFade)]);
        assert_eq!(fade_gains(&edited, 0..70), fade_gains(&project, 0..70));
    }
}

#[test]
fn negative_padding_widens_a_range_down_to_time_zero() {
    let project = load(&corpus());
    let widened = json!({ "op": "remove_ranges", "padding": -4_000,
                          "ranges": { "list": [{ "start": 0, "end": 1_000 }], "anchor": { "type": "timeline" } },
                          "target": { "track": "t-fwd" } });
    let (edited, report) = apply(&project, &request(&widened)).expect("edit");
    assert_eq!(
        report.removed,
        [TimeRange::new(MediaTime::ZERO, MediaTime(FRAME)).expect("range")]
    );
    kept_moments_hold(&project, &edited, &report, true);
}

#[test]
fn an_inverted_removal_with_ranges_past_the_target_keeps_the_kept_ranges() {
    let project = one_track(
        &[clip(
            "c",
            "v",
            (0, 100),
            (0, 100),
            &json!({ "type": "forward" }),
        )],
        &json!([]),
    );
    let kept = |ranges: &[(i64, i64)], padding: i64| {
        let list = ranges
            .iter()
            .map(|(start, end)| json!({ "start": start * FRAME, "end": end * FRAME }))
            .collect::<Vec<_>>();
        let (edited, report) = apply(
            &project,
            &request(
                &json!({ "op": "remove_ranges", "ripple": "none", "invert": true,
                "ranges": { "list": list, "anchor": { "type": "timeline" } },
                "target": { "clips": ["c"] }, "padding": padding * FRAME }),
            ),
        )
        .expect("edit");
        let frames =
            |range: TimeRange| (range.start().ticks() / FRAME, range.end().ticks() / FRAME);
        (
            report
                .removed
                .iter()
                .copied()
                .map(frames)
                .collect::<Vec<_>>(),
            edited.timeline.tracks[0]
                .clips
                .iter()
                .map(|clip| frames(clip.timeline_range))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(kept(&[(50, 105)], -15), (vec![(0, 65)], vec![(65, 100)]));
    assert_eq!(
        kept(&[(50, 105), (110, 120)], 0),
        (vec![(0, 50)], vec![(50, 100)])
    );
    assert_eq!(
        kept(&[(50, 105), (110, 120)], -15),
        (vec![(0, 65)], vec![(65, 100)])
    );
}

fn faded() -> Project {
    let mut sound = clip("s", "v", (0, 60), (0, 60), &json!({ "type": "forward" }));
    sound["audio"] = json!({ "fade_in": 10 * FRAME, "fade_out": 10 * FRAME });
    one_track(&[sound], &json!([]))
}

#[test]
fn a_cut_inside_a_fade_is_skipped_or_refused_and_one_outside_it_is_exact() {
    let project = faded();
    let target = json!({ "clips": ["s"] });
    let (edited, report) = apply(&project, &request(&split(&[5, 30, 55], &target))).expect("split");
    assert_eq!(
        skipped(&report),
        [("s", 5, SkipReason::InFade), ("s", 55, SkipReason::InFade)]
    );
    kept_moments_hold(&project, &edited, &report, false);
    let removal = |from: i64, to: i64| json!({ "op": "remove_ranges", "ranges": timeline_ranges(from, to), "target": target });
    assert_eq!(
        apply(&project, &request(&removal(5, 20))).expect_err("refused"),
        EditError::InFade {
            clip: alpha2_model::ClipId::new("s").expect("id"),
            time: MediaTime(5 * FRAME),
        }
    );
    // A removal that takes the whole fade in, or none of either fade, is exact.
    for (from, to) in [(0, 12), (20, 30)] {
        let (edited, report) = apply(&project, &request(&removal(from, to))).expect("edit");
        kept_moments_hold(&project, &edited, &report, true);
    }
}

fn timeline_ranges(from: i64, to: i64) -> Value {
    json!({ "list": [{ "start": from * FRAME, "end": to * FRAME }], "anchor": { "type": "timeline" } })
}

#[test]
fn more_parts_than_a_track_holds_is_refused_by_count() {
    let maximum = alpha2_model::MAX_CLIPS_PER_TRACK;
    let frames = i64::try_from(2 * maximum + 10).expect("frames");
    let project = one_track(
        &[clip(
            "c",
            "v",
            (0, frames),
            (0, frames),
            &json!({ "type": "forward" }),
        )],
        &json!([]),
    );
    let every_other = |count: usize| {
        let ranges = (0..i64::try_from(count).expect("count"))
            .map(|k| json!({ "start": (2 * k + 1) * FRAME, "end": (2 * k + 2) * FRAME }))
            .collect::<Vec<_>>();
        json!({ "op": "remove_ranges", "ranges": { "list": ranges, "anchor": { "type": "timeline" } },
                "target": { "track": "t" }, "ripple": "none" })
    };
    assert!(apply(&project, &request(&every_other(maximum - 1))).is_ok());
    assert_eq!(
        apply(&project, &request(&every_other(maximum))).expect_err("refused"),
        EditError::TooManyClips {
            track: Some(alpha2_model::TrackId::new("t").expect("id")),
            found: maximum + 1,
            maximum,
        }
    );
}

fn clips_and_beats(count: i64, beats: &[i64]) -> Project {
    let clips = (0..count)
        .map(|at| {
            let frames = (10 * at, 10 * at + 10);
            clip(
                &format!("c{at}"),
                "v",
                frames,
                frames,
                &json!({ "type": "forward" }),
            )
        })
        .collect::<Vec<_>>();
    let beats = beats
        .iter()
        .map(|frame| json!({ "start": frame * FRAME, "end": frame * FRAME }))
        .collect::<Vec<_>>();
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{ "id": "beats", "anchor": { "type": "timeline" }, "kind": "intervals", "intervals": beats }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
    }))
}

fn frames(count: usize) -> i64 {
    i64::try_from(count).expect("a small count")
}

#[test]
fn removing_ranges_from_one_clip_scales_with_the_ranges() {
    alpha2_scaling_support::assert_linear_shared(
        "remove_ranges",
        500,
        |count| {
            let length = 2 * frames(count) + 10;
            let project = one_track(
                &[clip(
                    "c",
                    "v",
                    (0, length),
                    (0, length),
                    &json!({ "type": "forward" }),
                )],
                &json!([]),
            );
            let ranges = (0..frames(count))
                .map(|k| json!({ "start": (2 * k + 1) * FRAME, "end": (2 * k + 2) * FRAME }))
                .collect::<Vec<_>>();
            let removal = request(&json!({ "op": "remove_ranges", "target": { "track": "t" },
                "ranges": { "list": ranges, "anchor": { "type": "timeline" } } }));
            (project, removal)
        },
        |(project, removal)| apply(project, removal).expect("edit"),
    );
}

#[test]
fn splitting_clips_at_timeline_beats_scales_with_the_clips_and_the_beats() {
    alpha2_scaling_support::assert_linear_shared(
        "split_at",
        250,
        |count| {
            let beats = (0..frames(count)).map(|at| 10 * at + 5).collect::<Vec<_>>();
            clips_and_beats(frames(count), &beats)
        },
        |project| {
            let split = json!({ "op": "split_at", "target": { "track": "t" }, "times": { "data": "beats" } });
            apply(project, &request(&split)).expect("edit")
        },
    );
}

#[test]
fn baking_lost_samples_scales_with_the_samples() {
    alpha2_scaling_support::assert_linear_shared(
        "bake over lost samples",
        1_000,
        |count| {
            let mut document = serde_json::to_value(clips_and_beats(1, &[])).expect("json");
            let times = (0..count).map(|at| at * 10).collect::<Vec<_>>();
            let values = (0..count)
                .map(|at| if at == 0 { json!(0.5) } else { json!(null) })
                .collect::<Vec<_>>();
            document["data"] = json!([{ "id": "level", "anchor": { "type": "timeline" }, "kind": "scalars",
                "interpolation": "hold", "channels": ["x"], "times": times, "values": values }]);
            let range = json!({ "start": 0, "end": count * 10 });
            document["timeline"]["tracks"][0]["clips"][0]["timeline_range"] = range.clone();
            document["timeline"]["tracks"][0]["clips"][0]["source_range"] = range;
            document["timeline"]["tracks"][0]["clips"][0]["visual"] =
                json!({ "opacity": { "mode": "data", "data": "level", "channel": "x" } });
            load(&document)
        },
        |project| {
            let bake = json!({ "op": "bake", "targets": [{ "clip": "c0", "property": "visual.opacity" }] });
            apply(project, &request(&bake)).expect("edit")
        },
    );
}

#[test]
fn removing_source_ranges_scales_with_the_clips_and_the_ranges() {
    alpha2_scaling_support::assert_linear_shared(
        "remove_ranges on a source",
        250,
        |count| {
            let ranges = (0..frames(count))
                .map(|k| json!({ "start": (10 * k + 3) * FRAME, "end": (10 * k + 5) * FRAME }))
                .collect::<Vec<_>>();
            let removal = request(&json!({ "op": "remove_ranges", "target": { "track": "t" },
                "ranges": { "list": ranges, "anchor": { "type": "source", "source_id": "v" } },
                "ripple": "track" }));
            (clips_and_beats(frames(count), &[]), removal)
        },
        |(project, removal)| apply(project, removal).expect("edit"),
    );
}

#[test]
fn cutting_lost_samples_scales_with_the_samples_and_the_ranges() {
    alpha2_scaling_support::assert_linear_shared(
        "remove_ranges over lost samples",
        500,
        |count| {
            let length = 2 * frames(count) + 10;
            let mut document =
                serde_json::to_value(clips_and_beats(length / 10 + 1, &[])).expect("json");
            let times = (0..length).map(|at| at * FRAME).collect::<Vec<_>>();
            let values = times
                .iter()
                .map(|time| if *time == 0 { json!(0.5) } else { json!(null) })
                .collect::<Vec<_>>();
            document["data"] = json!([{ "id": "level", "anchor": { "type": "timeline" }, "kind": "scalars",
                "interpolation": "linear", "channels": ["x"], "times": times, "values": values }]);
            let ranges = (0..frames(count))
                .map(|k| json!({ "start": (2 * k + 1) * FRAME, "end": (2 * k + 2) * FRAME }))
                .collect::<Vec<_>>();
            let removal = request(&json!({ "op": "remove_ranges", "target": { "track": "t" },
                "ranges": { "list": ranges, "anchor": { "type": "timeline" } }, "ripple": "timeline" }));
            (load(&document), removal)
        },
        |(project, removal)| apply(project, removal).expect("edit"),
    );
}

#[test]
fn splitting_a_clip_and_its_matte_source_scales_with_the_cuts() {
    alpha2_scaling_support::assert_linear_shared(
        "split_at of a matte and its clip",
        250,
        |count| {
            let length = 2 * frames(count);
            let whole = |id: &str| {
                clip(
                    id,
                    "v",
                    (0, length),
                    (0, length),
                    &json!({ "type": "forward" }),
                )
            };
            let mut shown = whole("shown");
            shown["matte"] = json!({ "source": "matte", "mode": "alpha" });
            let mut document = serde_json::to_value(clips_and_beats(1, &[])).expect("json");
            document["timeline"]["tracks"] = json!([
                { "id": "m", "name": "M", "kind": "video", "clips": [whole("matte")] },
                { "id": "t", "name": "T", "kind": "video", "clips": [shown] }
            ]);
            let cuts = (1..length / 2).map(|k| 2 * k).collect::<Vec<_>>();
            let both = json!({ "clips": ["matte", "shown"] });
            (load(&document), request(&split(&cuts, &both)))
        },
        |(project, split)| {
            let (_, report) = apply(project, split).expect("edit");
            assert!(report.skipped.is_empty(), "{:?}", report.skipped.first());
        },
    );
}

#[test]
fn ids_of_new_parts_are_the_first_free_ones() {
    let forward = json!({ "type": "forward" });
    let long = "x".repeat(alpha2_model::MAX_ID_BYTES);
    let long = long.as_str();
    let clips = [
        clip("a", "v", (0, 14), (0, 14), &forward),
        clip("a.2", "v", (14, 20), (14, 20), &forward),
        clip(long, "v", (20, 34), (20, 34), &forward),
        clip("a.11", "v", (34, 36), (34, 36), &forward),
    ];
    let cuts = (1..36).collect::<Vec<_>>();
    let (edited, report) = apply(
        &one_track(&clips, &json!([])),
        &request(&split(&cuts, &json!({ "track": "t" }))),
    )
    .expect("split");
    let made_from = |from: &str| {
        report
            .created
            .iter()
            .filter(|created| created.from.as_str() == from)
            .map(|created| created.id.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    let numbered = |stem: &str, numbers: &[u32]| {
        numbers
            .iter()
            .map(|number| format!("{stem}.{number}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        made_from("a"),
        numbered("a", &[1, 3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15])
    );
    assert_eq!(made_from("a.2"), numbered("a.2", &[1, 2, 3, 4, 5]));
    let mut cut_short = numbered(&long[2..], &[1, 2, 3, 4, 5, 6, 7, 8, 9]);
    cut_short.extend(numbered(&long[3..], &[10, 11, 12, 13]));
    assert_eq!(made_from(long), cut_short);
    assert_eq!(edited.timeline.tracks[0].clips.len(), 36);
}

fn equal_tracks(count: usize, track: &Value) -> Value {
    let tracks = (0..count)
        .map(|position| {
            let mut track = track.clone();
            track["id"] = json!(format!("t{position}"));
            for clip in track["clips"].as_array_mut().expect("clips") {
                clip["id"] = json!(format!("{}{position}", clip["id"].as_str().expect("id")));
            }
            track
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v" }, { "id": "a", "kind": "audio", "locator": "a" }],
        "timeline": { "tracks": tracks }
    })
}

fn split_every_clip(tracks: usize, cuts: i64) -> Value {
    let clips = (0..tracks)
        .map(|position| format!("c{position}"))
        .collect::<Vec<_>>();
    split(&(1..=cuts).collect::<Vec<_>>(), &json!({ "clips": clips }))
}

#[test]
fn a_split_past_the_clip_limit_of_the_project_is_refused() {
    let tracks = 25;
    let on_a_track = alpha2_model::MAX_CLIPS / tracks;
    let clips = (0..i64::try_from(on_a_track).expect("count"))
        .map(|k| {
            let frames = (3 * k, 3 * k + 3);
            clip(
                &format!("c{k}-"),
                "v",
                frames,
                frames,
                &json!({ "type": "forward" }),
            )
        })
        .collect::<Vec<_>>();
    let one = load(&equal_tracks(
        1,
        &json!({ "name": "T", "kind": "video", "clips": clips }),
    ));
    let mut project = one.clone();
    project.timeline.tracks = (0..tracks)
        .map(|position| {
            let mut track = one.timeline.tracks[0].clone();
            track.id = alpha2_model::TrackId::new(format!("t{position}")).expect("id");
            for clip in &mut track.clips {
                clip.id = alpha2_model::ClipId::new(format!("{}{position}", clip.id)).expect("id");
            }
            track
        })
        .collect();
    project.timeline.tracks[0].clips.pop();
    let target = json!({ "clips": ["c0-00"] });
    let (edited, _) =
        apply(&project, &request(&split(&[1], &target))).expect("as many as it holds");
    let held: usize = edited
        .timeline
        .tracks
        .iter()
        .map(|track| track.clips.len())
        .sum();
    assert_eq!(held, alpha2_model::MAX_CLIPS);
    assert_eq!(
        apply(&project, &request(&split(&[1, 2], &target))).expect_err("refused"),
        EditError::TooManyClips {
            track: None,
            found: alpha2_model::MAX_CLIPS + 1,
            maximum: alpha2_model::MAX_CLIPS,
        }
    );
}

#[test]
fn a_split_that_adds_too_much_audio_state_is_refused() {
    let reverb = json!({ "type": "reverb", "room_size": 0.5, "damping": 0.5,
                         "mix": { "mode": "constant", "value": 0.2 } });
    let mut whole = clip("c", "a", (0, 100), (0, 100), &json!({ "type": "forward" }));
    whole["audio"] = json!({ "effects": vec![reverb; 16] });
    let track = json!({ "name": "T", "kind": "audio", "clips": [whole] });
    let cut = |tracks: usize| {
        apply(
            &load(&equal_tracks(tracks, &track)),
            &request(&split_every_clip(tracks, 50)),
        )
    };
    assert!(cut(1).is_ok());
    let refused = cut(30).expect_err("refused");
    assert!(
        matches!(
            refused,
            EditError::ResultTooLarge(
                ModelError::TooManyAudioEffects { .. } | ModelError::TooMuchAudioDelay { .. }
            )
        ),
        "{refused}"
    );
    let failure = EditFailure::from(refused);
    assert_eq!(
        (failure.code, failure.refusal),
        ("INVALID_INPUT", "result_too_large")
    );
}

#[test]
fn a_result_that_breaks_a_rule_that_is_no_limit_is_a_defect() {
    let mut project = load(&corpus());
    project.timeline.tracks[0].clips[0].visual.opacity =
        alpha2_model::Animated::Constant { value: 2.0 };
    let refused = apply(
        &project,
        &request(&split(&[20], &json!({ "track": "t-rev" }))),
    )
    .expect_err("refused");
    let failure = EditFailure::from(refused);
    assert_eq!(
        (failure.code, failure.refusal),
        ("INTERNAL", "invalid_result")
    );
}

#[test]
fn a_bake_writes_more_cues_than_a_track_holds_clips_and_too_many_cues_are_refused_by_count() {
    let mut document = corpus();
    let words = (0..5_000_i64)
        .map(|k| json!({ "start": k * 10 * FRAME, "end": k * 10 * FRAME + 5 * FRAME, "text": "Yes." }))
        .collect::<Vec<_>>();
    document["data"].as_array_mut().expect("data").push(
        json!({ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words", "words": words }),
    );
    document["timeline"]["tracks"][8]["captions"] =
        json!({ "from_words": { "data": "speech", "max_chars": 40 } });
    let project = load(&document);
    let bake = json!({ "op": "bake", "targets": [{ "track": "t-subs", "property": "captions" }] });
    let (baked, _) = apply(&project, &request(&bake)).expect("a bake");
    let mut baked = Project::clone(&baked);
    let cues = &mut baked.timeline.tracks[8]
        .captions
        .as_mut()
        .expect("captions")
        .cues;
    assert_eq!(cues.len(), 5_000);
    let maximum = alpha2_model::MAX_CAPTION_FILE_CUES;
    cues.resize(maximum + 1, cues[4_999].clone());
    assert_eq!(
        apply(
            &baked,
            &request(&split(&[20], &json!({ "track": "t-rev" })))
        )
        .expect_err("refused"),
        EditError::TooManyCues {
            track: alpha2_model::TrackId::new("t-subs").expect("id"),
            found: Some(maximum + 1),
            maximum,
        }
    );
}
