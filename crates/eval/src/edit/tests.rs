use super::*;
use crate::{ActiveIndex, evaluate};
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

pub(super) const FRAME: i64 = 4_000;

pub(super) fn clip(
    id: &str,
    source: &str,
    timeline: (i64, i64),
    source_range: (i64, i64),
    map: &Value,
) -> Value {
    json!({ "id": id, "source_id": source,
            "timeline_range": { "start": timeline.0 * FRAME, "end": timeline.1 * FRAME },
            "source_range": { "start": source_range.0 * FRAME, "end": source_range.1 * FRAME },
            "time_map": map })
}

fn keyed(times: &[(i64, f64)], curve: &Value) -> Value {
    json!({ "mode": "keyframes", "keyframes": times.iter().map(|(time, value)| json!({ "time": time * FRAME, "value": value, "interpolation": curve })).collect::<Vec<_>>() })
}

fn time_keys(keys: &[(i64, i64, Value)]) -> Vec<Value> {
    keys.iter()
        .map(|(time, source_time, interpolation)| {
            json!({ "time": time * FRAME, "source_time": source_time * FRAME, "interpolation": interpolation })
        })
        .collect()
}

fn curve_clips() -> [Value; 2] {
    let linear = json!({ "type": "linear" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    let held_curve = clip(
        "crv",
        "v",
        (0, 45),
        (0, 90),
        &json!({ "type": "curve", "keyframes": time_keys(&[
            (3, 10, linear.clone()),
            (12, 40, json!({ "type": "value_bezier", "leave": 90_000.0, "arrive": 90_000.0 })),
            (24, 20, json!({ "type": "hold" })),
            (30, 60, eased.clone()),
            (41, 5, linear.clone()),
        ]) }),
    );
    let repeating_curve = clip(
        "crv2",
        "v",
        (45, 90),
        (0, 90),
        &json!({ "type": "curve", "before": "ping_pong", "after": "repeat_offset", "keyframes": time_keys(&[
            (58, 20, json!({ "type": "steps", "count": 3, "position": "end" })),
            (63, 44, json!({ "type": "points", "points": [{ "x": 0.3, "y": 0.9 }, { "x": 0.6, "y": 0.2 }] })),
            (70, 30, linear.clone()),
        ]) }),
    );
    [held_curve, repeating_curve]
}

/// One clip of each time map on its own track, with keyframes, a mask, a keyed transition,
/// captions, an audio clip and a timeline-anchored binding.
pub(super) fn corpus() -> Value {
    let linear = json!({ "type": "linear" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    let mut forward = clip("fwd", "v", (0, 60), (10, 70), &json!({ "type": "forward" }));
    forward["visual"] = json!({ "opacity": keyed(&[(0, 0.2), (30, 1.0), (60, 0.5)], &linear),
                                "rotation_degrees": keyed(&[(5, 0.0), (50, 90.0)], &eased) });
    forward["masks"] = json!([{ "shape": { "type": "ellipse",
        "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
        "size": keyed(&[(0, 0.2), (60, 0.6)], &linear).as_object().map(|object| {
            let mut object = object.clone();
            object["keyframes"].as_array_mut().expect("keys").iter_mut().for_each(|key| {
                let value = key["value"].as_f64().expect("value");
                key["value"] = json!({ "x": value, "y": value });
            });
            Value::Object(object)
        }).expect("size") },
        "feather": keyed(&[(10, 0.0), (40, 0.1)], &linear) }]);
    let fast = clip("fast", "v", (0, 30), (0, 60), &json!({ "type": "forward" }));
    let slow = clip(
        "slow",
        "v",
        (30, 90),
        (0, 30),
        &json!({ "type": "forward" }),
    );
    let reverse = clip("rev", "v", (0, 50), (20, 70), &json!({ "type": "reverse" }));
    let repeat = clip(
        "rep",
        "v",
        (0, 70),
        (0, 20),
        &json!({ "type": "loop", "mode": "repeat" }),
    );
    let pingpong = clip(
        "pp",
        "v",
        (0, 70),
        (0, 20),
        &json!({ "type": "loop", "mode": "ping_pong" }),
    );
    let freeze = clip(
        "frz",
        "v",
        (0, 40),
        (0, 40),
        &json!({ "type": "freeze", "source_time": 50_000 }),
    );
    let [held_curve, repeating_curve] = curve_clips();
    let mut a = clip("ta", "v", (0, 40), (0, 40), &json!({ "type": "forward" }));
    a["visual"] = json!({ "opacity": { "mode": "data", "data": "beat", "channel": "level" } });
    let b = clip("tb", "w", (30, 80), (0, 50), &json!({ "type": "forward" }));
    let angle = json!({ "mode": "keyframes", "keyframes": [
        { "time": 30 * FRAME, "value": { "type": "float", "value": 0.0 }, "interpolation": linear },
        { "time": 40 * FRAME, "value": { "type": "float", "value": 90.0 }, "interpolation": linear } ] });
    let mut audio = clip("au", "a", (0, 90), (0, 90), &json!({ "type": "forward" }));
    audio["audio"] = json!({ "gain": keyed(&[(0, 0.5), (90, 1.0)], &linear),
                             "fade_out": 2 * FRAME });
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" },
            { "id": "a", "kind": "audio", "locator": "a.m4a" }
        ],
        "timeline": { "tracks": [
            { "id": "t-fwd", "name": "F", "kind": "video", "clips": [forward] },
            { "id": "t-speed", "name": "S", "kind": "video", "clips": [fast, slow] },
            { "id": "t-rev", "name": "R", "kind": "video", "clips": [reverse] },
            { "id": "t-rep", "name": "L", "kind": "video", "clips": [repeat] },
            { "id": "t-pp", "name": "P", "kind": "video", "clips": [pingpong] },
            { "id": "t-frz", "name": "Z", "kind": "video", "clips": [freeze] },
            { "id": "t-mix", "name": "M", "kind": "video", "clips": [a, b], "transitions": [
                { "from_clip": "ta", "to_clip": "tb", "timeline_range": { "start": 30 * FRAME, "end": 40 * FRAME },
                  "easing": { "type": "linear" }, "effect": { "id": "alpha2.transition.angular", "version": 1,
                  "params": { "starting_angle": angle } } } ] },
            { "id": "t-audio", "name": "A", "kind": "audio", "clips": [audio] },
            { "id": "t-subs", "name": "C", "kind": "caption", "captions": { "cues": [
                { "timeline_range": { "start": 2 * FRAME, "end": 22 * FRAME }, "text": [
                    { "text": "one ", "time": { "start": 0, "end": 5 * FRAME } },
                    { "text": "two", "time": { "start": 12 * FRAME, "end": 20 * FRAME } } ] },
                { "timeline_range": { "start": 40 * FRAME, "end": 44 * FRAME }, "text": "three" },
                { "timeline_range": { "start": 42 * FRAME, "end": 52 * FRAME }, "text": "over three" } ] } },
            { "id": "t-crv", "name": "K", "kind": "video", "clips": [held_curve, repeating_curve] }
        ] },
        "data": [
            { "id": "beat", "anchor": { "type": "timeline" }, "kind": "scalars", "interpolation": "hold",
              "channels": ["level"], "times": [0, 8 * FRAME, 16 * FRAME, 24 * FRAME, 32 * FRAME], "values": [0.1, 0.9, 0.3, 0.7, 0.5] },
            { "id": "quiet", "anchor": { "type": "source", "source_id": "a" }, "kind": "intervals",
              "intervals": [{ "start": 12 * FRAME, "end": 18 * FRAME }, { "start": 25 * FRAME, "end": 25 * FRAME }] }
        ]
    })
}

pub(super) fn new_time(tick: i64, removed: &[(i64, i64)]) -> Option<i64> {
    let mut moved = tick;
    for (from, to) in removed {
        if (*from..*to).contains(&tick) {
            return None;
        }
        if *to <= tick {
            moved -= to - from;
        }
    }
    Some(moved)
}

pub(super) fn load(document: &Value) -> Project {
    Project::from_json(&document.to_string()).expect("valid project")
}

pub(super) fn fade_gain(clip: &alpha2_model::Clip, time: MediaTime) -> f32 {
    #[expect(clippy::cast_precision_loss, reason = "ticks of a short clip")]
    let ratio = |value: MediaTime, span: MediaTime| {
        (value.ticks().max(0) as f32 / span.ticks() as f32).clamp(0.0, 1.0)
    };
    let audio = &clip.audio;
    let elapsed = MediaTime(time.ticks() - clip.timeline_range.start().ticks());
    let remaining = MediaTime(clip.timeline_range.end().ticks() - time.ticks());
    let mut gain = 1.0;
    if elapsed < audio.fade_in {
        gain *= audio.fade_in_shape.amplitude(ratio(elapsed, audio.fade_in));
    }
    if remaining < audio.fade_out {
        gain *= audio
            .fade_out_shape
            .amplitude(ratio(remaining, audio.fade_out));
    }
    gain
}

/// What a frame shows at `time`, without clip ids (split parts have new ones).
pub(super) fn state(project: &Project, time: i64) -> Vec<String> {
    let index = ActiveIndex::build(project).expect("index");
    let frame = evaluate(project, &index, MediaTime(time)).expect("frame");
    let context = index.sample_context(project);
    let aspect = 16.0 / 9.0;
    let mut out = Vec::new();
    for clip in &frame.visual {
        let masks = clip
            .masks
            .iter()
            .map(|mask| {
                format!(
                    "{:?} {}",
                    crate::evaluate_geometry(&mask.shape, MediaTime(time), aspect, &context),
                    crate::sample_scalar(&mask.feather, MediaTime(time), &context)
                )
            })
            .collect::<Vec<_>>();
        let matte = clip.matte.map(|matte| {
            frame
                .visual
                .iter()
                .find(|other| other.clip_id == &matte.source)
                .map_or_else(
                    || "inactive".to_owned(),
                    |source| format!("{} {}", source.source_id, source.source_time.ticks()),
                )
        });
        out.push(format!(
            "{} {} {:?} {:?} layer={} matte={:?}",
            clip.source_id,
            clip.source_time.ticks(),
            clip.visual,
            masks,
            !clip.is_matte,
            matte
        ));
    }
    let bus = |animation| crate::sample_scalar(animation, MediaTime(time), &context);
    for track in &project.timeline.tracks {
        out.push(format!(
            "track {} gain {} pan {}",
            track.id,
            bus(&track.audio.gain),
            bus(&track.audio.pan)
        ));
    }
    out.push(format!("master gain {}", bus(&project.audio.gain)));
    for clip in &frame.audio {
        let original = project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .find(|candidate| &candidate.id == clip.clip_id)
            .expect("clip");
        out.push(format!(
            "audio {} {} {} fade {}",
            clip.source_id,
            clip.source_time.ticks(),
            crate::sample_scalar(&original.audio.gain, MediaTime(time), &context),
            fade_gain(original, MediaTime(time))
        ));
    }
    for transition in &frame.transitions {
        let params = transition
            .effect
            .params()
            .map(|(name, value)| format!("{name}={value:?}"))
            .collect::<Vec<_>>();
        out.push(format!("transition {} {params:?}", transition.progress));
    }
    for caption in &frame.captions {
        let spoken = match caption.text {
            alpha2_model::TextContent::Runs(runs) => runs
                .iter()
                .map(|run| {
                    run.time
                        .is_some_and(|span| {
                            span.start <= caption.local_time && caption.local_time < span.end
                        })
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(","),
            alpha2_model::TextContent::Plain(_) => String::new(),
        };
        out.push(format!("caption {} {spoken}", caption.text.text()));
    }
    out
}

/// Whether two [`state`]s agree. Keys a cut adds to a bus curve hold `f32` samples of it, so bus
/// lines (`track ...`, `master gain ...`) agree within 1e-6; every other line exactly.
pub(super) fn same_state(before: &[String], after: &[String]) -> bool {
    let bus = |line: &str| line.starts_with("track ") || line.starts_with("master gain ");
    let close = |before: &str, after: &str| {
        before.split(' ').count() == after.split(' ').count()
            && before.split(' ').zip(after.split(' ')).all(|(a, b)| {
                match (a.parse::<f32>(), b.parse::<f32>()) {
                    (Ok(a), Ok(b)) => (a - b).abs() < 1e-6,
                    _ => a == b,
                }
            })
    };
    before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|(before, after)| before == after || (bus(before) && close(before, after)))
}

pub(super) fn kept_moments_hold(
    original: &Project,
    edited: &Project,
    report: &EditReport,
    ripple: bool,
) {
    let removed = report
        .removed
        .iter()
        .map(|range| (range.start().ticks(), range.end().ticks()))
        .collect::<Vec<_>>();
    let holds_at_the_end_of_a_reversed_part = |time: i64| {
        time % FRAME != 0
            && edited.timeline.tracks.iter().any(|track| {
                track.clips.iter().any(|clip| {
                    let end = clip.timeline_range.end();
                    let goes_on = removed.is_empty()
                        && track
                            .clips
                            .iter()
                            .any(|next| next.timeline_range.start() == end);
                    clip.time_map == alpha2_model::TimeMap::Reverse
                        && (end.ticks() - FRAME..end.ticks()).contains(&time)
                        && !goes_on
                })
            })
    };
    for frame in 0..90 {
        for tick in [frame * FRAME, frame * FRAME + 1_333] {
            let Some(moved) = new_time(tick, &removed) else {
                continue;
            };
            let at = if ripple { moved } else { tick };
            if holds_at_the_end_of_a_reversed_part(at) {
                continue;
            }
            // A transition a removed range crosses is removed, so its mix is no kept moment.
            let mixed = original
                .timeline
                .tracks
                .iter()
                .flat_map(|track| &track.transitions)
                .any(|transition| {
                    let (start, end) = (
                        transition.timeline_range.start().ticks(),
                        transition.timeline_range.end().ticks(),
                    );
                    (start..end).contains(&tick)
                        && removed.iter().any(|(from, to)| *from < end && start < *to)
                });
            if mixed {
                continue;
            }
            let (before, after) = (state(original, tick), state(edited, at));
            assert!(
                same_state(&before, &after),
                "kept time {tick} now at {at}\n{before:#?}\n{after:#?}"
            );
        }
    }
}

pub(super) fn remove(
    project: &Project,
    ranges: Ranges,
    target: Target,
    ripple: Ripple,
) -> (Project, EditReport) {
    let (edited, report) = apply(
        project,
        &EditRequest::RemoveRanges {
            ranges,
            target,
            ripple,
            invert: false,
            padding: MediaTime::ZERO,
            min_duration: MediaTime::ZERO,
        },
    )
    .expect("edit");
    (edited.into_project(), report)
}

pub(super) fn timeline_list(ranges: &[(i64, i64)]) -> Ranges {
    Ranges::List(RangeList {
        list: ranges
            .iter()
            .map(|(start, end)| RawRange {
                start: MediaTime(start * FRAME),
                end: MediaTime(end * FRAME),
            })
            .collect(),
        anchor: Some(alpha2_model::DataAnchor::Timeline),
    })
}

#[test]
fn every_kept_moment_renders_as_before_with_timeline_ripple() {
    let project = load(&corpus());
    for ranges in [
        vec![(5, 9)],
        vec![(13, 17), (31, 36), (61, 64)],
        vec![(0, 3), (45, 52)],
    ] {
        let (edited, report) = remove(
            &project,
            timeline_list(&ranges),
            Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
            Ripple::Timeline,
        );
        kept_moments_hold(&project, &edited, &report, true);
        assert_eq!(report.removed.len(), ranges.len());
    }
}

#[test]
fn source_intervals_remove_where_the_target_clip_shows_them() {
    let project = load(&corpus());
    let ranges = Ranges::Data(DataRef {
        data: alpha2_model::DataSetId::new("quiet").expect("id"),
    });
    let (edited, report) = remove(
        &project,
        ranges,
        Target::Clips(vec![alpha2_model::ClipId::new("au").expect("id")]),
        Ripple::Timeline,
    );
    // The audio clip shows source 12..18 frames at timeline 12..18; the instant removes nothing.
    assert_eq!(
        report.removed,
        vec![TimeRange::new(MediaTime(12 * FRAME), MediaTime(18 * FRAME)).expect("range")]
    );
    kept_moments_hold(&project, &edited, &report, true);
    assert_ne!(report.created, Vec::new());
}

#[test]
fn track_ripple_closes_only_the_target_track() {
    let project = load(&corpus());
    let target = Target::Track(alpha2_model::TrackId::new("t-rev").expect("id"));
    let (edited, report) = remove(&project, timeline_list(&[(10, 20)]), target, Ripple::Track);
    let rev = &edited.timeline.tracks[2];
    assert_eq!(
        rev.clips
            .iter()
            .map(|clip| clip.timeline_range.end().ticks())
            .max(),
        Some(40 * FRAME)
    );
    // Other tracks keep their times.
    assert_eq!(edited.timeline.tracks[0], project.timeline.tracks[0]);
    assert_eq!(report.removed.len(), 1);
}

#[test]
fn no_ripple_leaves_a_gap_in_the_target_clips_only() {
    let project = load(&corpus());
    let target = Target::Clips(vec![alpha2_model::ClipId::new("rep").expect("id")]);
    let (edited, report) = remove(&project, timeline_list(&[(10, 33)]), target, Ripple::None);
    kept_moments_hold(&project, &edited, &report, false);
    let loop_track = &edited.timeline.tracks[3];
    assert!(
        loop_track
            .clips
            .iter()
            .all(|clip| !(clip.timeline_range.start().ticks() < 33 * FRAME
                && 10 * FRAME < clip.timeline_range.end().ticks()))
    );
    assert_eq!(edited.timeline.tracks[4], project.timeline.tracks[4]);
}

fn clip_frames(track: &alpha2_model::Track, source: &str) -> Vec<(i64, i64)> {
    track
        .clips
        .iter()
        .filter(|clip| clip.source_id.as_str() == source)
        .map(|clip| {
            (
                clip.timeline_range.start().ticks() / FRAME,
                clip.timeline_range.end().ticks() / FRAME,
            )
        })
        .collect()
}

fn ta() -> Target {
    Target::Clips(vec![alpha2_model::ClipId::new("ta").expect("id")])
}

#[test]
fn no_ripple_cuts_a_transition_partner_only_at_the_overlap() {
    let project = load(&corpus());
    let (edited, report) = remove(
        &project,
        timeline_list(&[(33, 36), (60, 65)]),
        ta(),
        Ripple::None,
    );
    let partner = clip_frames(&edited.timeline.tracks[6], "w");
    assert_eq!(partner, [(36, 80)], "{:?}", report.created);
    assert!(report.created.is_empty(), "{:?}", report.created);
    kept_moments_hold(&project, &edited, &report, false);
}

#[test]
fn no_ripple_leaves_a_transition_partner_fade_alone() {
    let mut document = corpus();
    document["timeline"]["tracks"][6]["clips"][1]["audio"] = json!({ "fade_out": 20 * FRAME });
    let project = load(&document);
    let (edited, report) = remove(
        &project,
        timeline_list(&[(33, 36), (65, 70)]),
        ta(),
        Ripple::None,
    );
    assert_eq!(clip_frames(&edited.timeline.tracks[6], "w"), [(36, 80)]);
    assert!(report.created.is_empty(), "{:?}", report.created);
}

fn transition_chain(partner_time_map: &Value, partner_source: (i64, i64)) -> Project {
    let fade = json!({ "id": "alpha2.transition.fade", "version": 1 });
    let between = |from: &str, to: &str, start: i64, end: i64| {
        json!({ "from_clip": from, "to_clip": to,
                "timeline_range": { "start": start * FRAME, "end": end * FRAME },
                "easing": { "type": "linear" }, "effect": fade })
    };
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [
            { "id": "v", "kind": "video", "locator": "v.mp4" },
            { "id": "w", "kind": "video", "locator": "w.mp4" },
            { "id": "x", "kind": "video", "locator": "x.mp4" }
        ],
        "timeline": { "tracks": [{ "id": "t-chain", "name": "C", "kind": "video",
            "clips": [
                clip("ta", "v", (0, 40), (0, 40), &json!({ "type": "forward" })),
                clip("tb", "w", (30, 80), partner_source, partner_time_map),
                clip("tc", "x", (70, 120), (0, 50), &json!({ "type": "forward" }))
            ],
            "transitions": [between("ta", "tb", 30, 40), between("tb", "tc", 70, 80)] }] }
    }))
}

#[test]
fn no_ripple_keeps_a_transition_partners_second_transition() {
    let project = transition_chain(&json!({ "type": "forward" }), (0, 50));
    let (edited, report) = remove(
        &project,
        timeline_list(&[(33, 36), (72, 76)]),
        ta(),
        Ripple::None,
    );
    let chain = &edited.timeline.tracks[0];
    assert_eq!(clip_frames(chain, "w"), [(36, 80)]);
    assert_eq!(clip_frames(chain, "x"), [(70, 120)]);
    assert!(report.created.is_empty(), "{:?}", report.created);
    let [kept] = chain.transitions.as_slice() else {
        panic!("one transition: {:?}", chain.transitions);
    };
    assert_eq!(kept, &project.timeline.tracks[0].transitions[1]);
    kept_moments_hold(&project, &edited, &report, false);

    let looping = transition_chain(&json!({ "type": "loop", "mode": "repeat" }), (0, 42));
    let refused = apply(
        &looping,
        &EditRequest::RemoveRanges {
            ranges: timeline_list(&[(33, 36), (72, 76)]),
            target: ta(),
            ripple: Ripple::None,
            invert: false,
            padding: MediaTime::ZERO,
            min_duration: MediaTime::ZERO,
        },
    );
    assert_eq!(
        refused.expect_err("refused"),
        EditError::InTransition {
            clip: alpha2_model::ClipId::new("tb").expect("id"),
            time: MediaTime(72 * FRAME),
        }
    );
}

#[test]
fn two_removed_ranges_inside_one_transition_leave_no_hole_between_its_clips() {
    let project = load(&corpus());
    let shown = |ranges: &[(i64, i64)]| {
        let (edited, report) = remove(
            &project,
            timeline_list(ranges),
            Target::Track(alpha2_model::TrackId::new("t-mix").expect("id")),
            Ripple::Timeline,
        );
        assert_eq!(edited.timeline.tracks[6].transitions.len(), 0);
        let mut clips = edited.timeline.tracks[6]
            .clips
            .iter()
            .map(|clip| {
                (
                    clip.timeline_range.start().ticks() / FRAME,
                    clip.timeline_range.end().ticks() / FRAME,
                )
            })
            .collect::<Vec<_>>();
        clips.sort_unstable();
        (clips, report.moved.len())
    };
    assert_eq!(shown(&[(31, 38)]).0, [(0, 31), (31, 73)]);
    let (clips, _) = shown(&[(31, 33), (36, 38)]);
    let holes = clips
        .windows(2)
        .filter(|pair| pair[0].1 < pair[1].0)
        .map(|pair| (pair[0].1, pair[1].0))
        .collect::<Vec<_>>();
    assert_eq!(holes, [], "{clips:?}");
}

#[test]
fn a_dropped_transition_is_in_the_report() {
    let project = load(&corpus());
    let mix = || Target::Track(alpha2_model::TrackId::new("t-mix").expect("id"));
    let dropped = |ranges: &[(i64, i64)], ripple: Ripple| {
        let (edited, report) = remove(&project, timeline_list(ranges), mix(), ripple);
        assert_eq!(
            edited.timeline.tracks[6].transitions.is_empty(),
            !report.transitions.is_empty()
        );
        serde_json::to_value(&report).expect("json")["transitions"].clone()
    };
    let named = json!([{ "track": "t-mix", "from": "ta", "to": "tb" }]);
    for ripple in [Ripple::None, Ripple::Track, Ripple::Timeline] {
        assert_eq!(dropped(&[(31, 33)], ripple), named);
        assert_eq!(dropped(&[(20, 50)], ripple), named);
        assert_eq!(dropped(&[(5, 8), (50, 52)], ripple), Value::Null);
    }
}

fn captioned() -> Project {
    let cue = |start: i64, end: i64, text: &str| json!({ "timeline_range": { "start": start * FRAME, "end": end * FRAME }, "text": text });
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "timeline": { "tracks": [
            { "id": "t-v", "name": "V", "kind": "video",
              "clips": [clip("v1", "v", (0, 60), (0, 60), &json!({ "type": "forward" }))] },
            { "id": "t-subs", "name": "C", "kind": "caption", "captions": { "cues": [
                cue(0, 10, "one"), cue(20, 30, "two"), cue(40, 50, "three")] } }
        ] }
    }))
}

#[test]
fn a_removed_cue_is_named_in_the_report() {
    let project = captioned();
    let video = || Target::Track(alpha2_model::TrackId::new("t-v").expect("id"));
    let removed = |ranges: &[(i64, i64)]| {
        let (_, report) = remove(&project, timeline_list(ranges), video(), Ripple::Timeline);
        report
    };
    let report = removed(&[(18, 32)]);
    assert_eq!(
        report.cues,
        [CuesRemoved {
            track: alpha2_model::TrackId::new("t-subs").expect("id"),
            removed: vec![1],
        }]
    );
    assert_eq!(
        serde_json::to_value(&report).expect("json")["cues"],
        json!([{ "track": "t-subs", "removed": [1] }])
    );
    let report = removed(&[(0, 12), (38, 52)]);
    assert_eq!(report.cues.len(), 1);
    assert_eq!(report.cues[0].removed, [0, 2]);
    let report = removed(&[(25, 28)]);
    assert!(report.cues.is_empty(), "{:?}", report.cues);
    assert!(
        serde_json::to_value(&report)
            .expect("json")
            .get("cues")
            .is_none()
    );
}

#[test]
fn invert_keeps_exactly_the_ranges() {
    let project = load(&corpus());
    let target = Target::Clips(vec![alpha2_model::ClipId::new("fwd").expect("id")]);
    let request = EditRequest::RemoveRanges {
        ranges: timeline_list(&[(10, 20), (30, 40)]),
        target,
        ripple: Ripple::None,
        invert: true,
        padding: MediaTime::ZERO,
        min_duration: MediaTime::ZERO,
    };
    let (edited, _) = apply(&project, &request).expect("edit");
    let kept = edited.timeline.tracks[0]
        .clips
        .iter()
        .map(|clip| {
            (
                clip.timeline_range.start().ticks() / FRAME,
                clip.timeline_range.end().ticks() / FRAME,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(kept, vec![(10, 20), (30, 40)]);
}

#[test]
fn padding_and_minimum_duration_shape_the_ranges() {
    let project = load(&corpus());
    let target = Target::Clips(vec![alpha2_model::ClipId::new("fwd").expect("id")]);
    let request = EditRequest::RemoveRanges {
        ranges: timeline_list(&[(10, 20), (30, 32)]),
        target,
        ripple: Ripple::None,
        invert: false,
        padding: MediaTime(FRAME),
        min_duration: MediaTime(3 * FRAME),
    };
    let (_, report) = apply(&project, &request).expect("edit");
    assert_eq!(
        report.removed,
        vec![TimeRange::new(MediaTime(11 * FRAME), MediaTime(19 * FRAME)).expect("range")]
    );
}

#[test]
fn split_parts_continue_their_source_and_phase() {
    let project = load(&corpus());
    for track in [
        "t-fwd", "t-speed", "t-rev", "t-rep", "t-pp", "t-frz", "t-audio", "t-crv",
    ] {
        let times = Times::List(TimeList {
            list: vec![
                MediaTime(7 * FRAME),
                MediaTime(25 * FRAME),
                MediaTime(47 * FRAME),
            ],
            anchor: Some(alpha2_model::DataAnchor::Timeline),
        });
        let (edited, report) = apply(
            &project,
            &EditRequest::SplitAt {
                times,
                target: Target::Track(alpha2_model::TrackId::new(track).expect("id")),
            },
        )
        .expect("split");
        kept_moments_hold(&project, &edited, &report, false);
        assert!(!report.created.is_empty(), "{track}");
        let clips = project
            .timeline
            .tracks
            .iter()
            .find(|candidate| candidate.id.as_str() == track)
            .expect("track")
            .clips
            .iter()
            .map(|clip| clip.id.clone())
            .collect::<Vec<_>>();
        assert!(
            report
                .created
                .iter()
                .all(|created| clips.contains(&created.from) && created.id != created.from),
            "{track}"
        );
    }
}

#[test]
fn baking_a_binding_evaluates_alike_at_every_frame() {
    let project = load(&corpus());
    let target = BakeTarget::Clip {
        clip: alpha2_model::ClipId::new("ta").expect("id"),
        property: "visual.opacity".into(),
    };
    let (edited, _) = apply(
        &project,
        &EditRequest::Bake {
            targets: vec![target],
        },
    )
    .expect("bake");
    let clip = &edited.timeline.tracks[6].clips[0];
    assert!(matches!(
        clip.visual.opacity,
        alpha2_model::Animated::Keyframes { .. }
    ));
    for frame in 0..40 {
        assert_eq!(
            state(&project, frame * FRAME),
            state(&edited, frame * FRAME),
            "frame {frame}"
        );
    }
}

#[test]
fn baking_words_writes_their_cues() {
    let mut document = corpus();
    document["data"].as_array_mut().expect("data").push(
        json!({ "id": "speech", "anchor": { "type": "timeline" }, "kind": "words",
        "words": [{ "start": 0, "end": 4_000, "text": "Hi" }] }),
    );
    document["timeline"]["tracks"][8]["captions"] =
        json!({ "from_words": { "data": "speech", "max_chars": 40 } });
    let project = load(&document);
    let target = BakeTarget::Track {
        track: alpha2_model::TrackId::new("t-subs").expect("id"),
        property: "captions".into(),
    };
    let (edited, _) = apply(
        &project,
        &EditRequest::Bake {
            targets: vec![target],
        },
    )
    .expect("bake");
    let captions = edited.timeline.tracks[8]
        .captions
        .as_ref()
        .expect("captions");
    assert!(captions.from_words.is_none());
    assert_eq!(captions.cues.len(), 1);
}

#[test]
#[allow(clippy::too_many_lines)]
fn refusals_name_their_reason() {
    let project = load(&corpus());
    let clip = |id: &str| Target::Clips(vec![alpha2_model::ClipId::new(id).expect("id")]);
    let cases = [
        (
            EditRequest::RemoveRanges {
                ranges: Ranges::Data(DataRef {
                    data: alpha2_model::DataSetId::new("nope").expect("id"),
                }),
                target: clip("fwd"),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "unknown data",
        ),
        (
            EditRequest::RemoveRanges {
                ranges: Ranges::Data(DataRef {
                    data: alpha2_model::DataSetId::new("beat").expect("id"),
                }),
                target: clip("fwd"),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "wrong kind",
        ),
        (
            EditRequest::RemoveRanges {
                ranges: timeline_list(&[(1, 2)]),
                target: clip("ghost"),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "unknown target",
        ),
        (
            EditRequest::RemoveRanges {
                ranges: timeline_list(&[(1, 2)]),
                target: Target::Clips(vec![]),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "empty target",
        ),
        (
            EditRequest::RemoveRanges {
                ranges: Ranges::List(RangeList {
                    list: vec![],
                    anchor: None,
                }),
                target: clip("fwd"),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "missing anchor",
        ),
        (
            EditRequest::RemoveRanges {
                ranges: Ranges::List(RangeList {
                    list: vec![RawRange {
                        start: MediaTime(9),
                        end: MediaTime(5),
                    }],
                    anchor: Some(alpha2_model::DataAnchor::Timeline),
                }),
                target: clip("fwd"),
                ripple: Ripple::Timeline,
                invert: false,
                padding: MediaTime::ZERO,
                min_duration: MediaTime::ZERO,
            },
            "invalid range",
        ),
        (
            EditRequest::Bake {
                targets: vec![BakeTarget::Clip {
                    clip: alpha2_model::ClipId::new("fwd").expect("id"),
                    property: "visual.opacity".into(),
                }],
            },
            "nothing to bake",
        ),
        (
            EditRequest::Bake {
                targets: vec![BakeTarget::Clip {
                    clip: alpha2_model::ClipId::new("fwd").expect("id"),
                    property: "visual.correction".into(),
                }],
            },
            "correction",
        ),
    ];
    for (request, what) in cases {
        let error = apply(&project, &request).expect_err(what);
        let matches = match what {
            "unknown data" => matches!(error, EditError::UnknownData(_)),
            "wrong kind" => matches!(error, EditError::WrongKind { .. }),
            "unknown target" => matches!(error, EditError::UnknownTarget(_)),
            "empty target" => matches!(error, EditError::EmptyTarget),
            "missing anchor" => matches!(error, EditError::MissingAnchor),
            "invalid range" => matches!(error, EditError::InvalidRange(0)),
            "nothing to bake" => matches!(error, EditError::NothingToBake(_)),
            _ => matches!(error, EditError::CorrectionNotBakeable(_)),
        };
        assert!(matches, "{what}: {error:?}");
    }
}

#[test]
fn results_are_canonical() {
    let project = load(&corpus());
    let request: EditRequest = serde_json::from_value(json!({ "op": "remove_ranges",
        "ranges": { "list": [{ "start": 20_000, "end": 60_000 }], "anchor": { "type": "timeline" } },
        "target": { "track": "t-fwd" } }))
    .expect("request");
    let first = serde_json::to_string(&apply(&project, &request).expect("edit").0).expect("json");
    let second = serde_json::to_string(&apply(&project, &request).expect("edit").0).expect("json");
    assert_eq!(first, second);
}

#[test]
fn a_no_op_edit_returns_the_same_document() {
    let project = load(&corpus());
    let (edited, report) = remove(
        &project,
        timeline_list(&[]),
        Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
        Ripple::Timeline,
    );
    assert_eq!(edited, project);
    assert_eq!(report, EditReport::default());
    assert_eq!(
        serde_json::to_string(&edited).expect("json"),
        serde_json::to_string(&project).expect("json")
    );
}

#[test]
fn an_empty_sample_set_survives_a_timeline_ripple() {
    let mut document = corpus();
    document["data"].as_array_mut().expect("data").push(json!({
        "id": "none", "anchor": { "type": "timeline" }, "kind": "points", "interpolation": "linear",
        "channels": ["p"], "times": [], "values": [] }));
    let project = load(&document);
    let (edited, _) = remove(
        &project,
        timeline_list(&[(5, 9)]),
        Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
        Ripple::Timeline,
    );
    let set = edited
        .data
        .iter()
        .find(|set| set.id.as_str() == "none")
        .expect("set");
    let DataValues::Points(samples) = &set.values else {
        panic!("points");
    };
    assert!(samples.times.is_empty() && samples.values.is_empty());
}

/// A timeline `points` data set of `samples` samples of `channels` pseudo-random coordinates.
fn points_set(json: &mut String, id: &str, channels: usize, samples: usize, state: &mut u64) {
    use std::fmt::Write as _;
    write!(json, r#"{{"id":"{id}","anchor":{{"type":"timeline"}},"kind":"points","interpolation":"hold","channels":["#).expect("writes");
    for channel in 0..channels {
        write!(json, "{}\"k{channel}\"", if channel > 0 { "," } else { "" }).expect("writes");
    }
    json.push_str(r#"],"times":["#);
    for sample in 0..samples {
        write!(
            json,
            "{}{}",
            if sample > 0 { "," } else { "" },
            sample * 4004
        )
        .expect("writes");
    }
    json.push_str(r#"],"values":["#);
    for value in 0..samples * channels * 2 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        #[allow(clippy::cast_precision_loss)]
        let coordinate = 0.25 + (*state >> 40) as f32 / (1_u64 << 25) as f32;
        write!(json, "{}{coordinate}", if value > 0 { "," } else { "" }).expect("writes");
    }
    json.push_str("]}");
}

/// A project just under the document cap with a clip that follows a 20,000-sample data set,
/// which `bake` turns into keyframes.
pub(super) fn project_near_the_cap() -> String {
    let cap = alpha2_model::MAX_PROJECT_JSON_BYTES;
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let tracked = 20_000_usize;
    let mut json = String::with_capacity(cap);
    json.push_str(r#"{"schema_version":1,"id":"p","name":"p","settings":{"width":1920,"height":1080,"frame_rate":{"num":30,"den":1},"sample_rate":48000,"background":{"red":0.0,"green":0.0,"blue":0.0}},"sources":[{"id":"v","locator":"asset://v","kind":"video"}],"data":["#);
    points_set(&mut json, "track", 1, tracked, &mut state);
    json.push(',');
    points_set(&mut json, "full", 64, 31_250, &mut state);
    json.push(',');
    let follow = r#"{"mode":"data","data":"track","channel":"k0"}"#;
    let tail = format!(
        r#"],"timeline":{{"tracks":[{{"id":"t","name":"V","kind":"video","clips":[{{"id":"c0","source_id":"v","timeline_range":{{"start":0,"end":{end}}},"source_range":{{"start":0,"end":{end}}},"visual":{{"position":{follow},"scale":{follow}}}}}]}}]}}}}"#,
        end = tracked * 4004
    );
    let room = cap - json.len() - tail.len() - 200_000;
    // About 11 bytes a value, 128 values a sample.
    points_set(&mut json, "rest", 64, room / (128 * 11), &mut state);
    json.push_str(&tail);
    assert!(json.len() <= cap, "{} bytes", json.len());
    json
}

#[test]
fn an_edit_that_grows_a_project_past_the_document_cap_is_refused() {
    let json = project_near_the_cap();
    let request = r#"{"op":"bake","targets":[{"clip":"c0","property":"visual.position"},{"clip":"c0","property":"visual.scale"}]}"#;
    let Err(failure) = apply_json(&json, request) else {
        panic!("the edit applied");
    };
    assert_eq!(
        (failure.code, failure.refusal),
        ("INVALID_INPUT", "result_too_large"),
        "{failure}"
    );
    let project = ValidProject::from_json(&json).expect("the input loads");
    let targets =
        serde_json::from_str::<serde_json::Value>(request).expect("json")["targets"].take();
    assert_eq!(
        baked_values_json(&project, &targets.to_string()),
        Err(failure)
    );
}

#[test]
fn a_rippled_transition_takes_its_keyed_parameters_along() {
    let project = load(&corpus());
    let (edited, _) = remove(
        &project,
        timeline_list(&[(10, 20)]),
        Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
        Ripple::Timeline,
    );
    let angle = |project: &Project, frame: i64| {
        let index = ActiveIndex::build(project).expect("index");
        let frame = evaluate(project, &index, MediaTime(frame * FRAME)).expect("frame");
        frame
            .transitions
            .first()
            .and_then(|transition| transition.effect.param("starting_angle"))
            .map(|value| format!("{value:?}"))
    };
    for frame in 30..40 {
        assert!(angle(&project, frame).is_some(), "frame {frame}");
        assert_eq!(
            angle(&project, frame),
            angle(&edited, frame - 10),
            "frame {frame}"
        );
    }
}

#[test]
fn a_ripple_keeps_every_key_of_a_clip_it_only_moves() {
    let opacity = |frames: &[i64]| {
        let keys = frames
            .iter()
            .map(|frame| {
                (
                    *frame,
                    0.5 + 0.001 * f64::from(i32::try_from(*frame).expect("frame")),
                )
            })
            .collect::<Vec<_>>();
        json!({ "opacity": keyed(&keys, &json!({ "type": "linear" })) })
    };
    let forward = json!({ "type": "forward" });
    let mut early = clip("early", "v", (0, 1), (0, 1), &forward);
    early["visual"] = opacity(&[0, 50, 60, 70]);
    let cut = clip("cut", "v", (1, 10), (1, 10), &forward);
    let mut moved = clip("moved", "v", (20, 40), (20, 40), &forward);
    moved["visual"] = opacity(&[0, 10, 25, 50, 60, 70]);
    let project = load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [early, cut, moved] }] }
    }));
    let keys = |project: &Project, id: &str| {
        let clip = project.timeline.tracks[0]
            .clips
            .iter()
            .find(|clip| clip.id.as_str() == id)
            .expect("clip");
        match &clip.visual.opacity {
            alpha2_model::Animated::Keyframes { keyframes, .. } => keyframes
                .iter()
                .map(|key| key.time.ticks() / FRAME)
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        }
    };
    let target = Target::Track(alpha2_model::TrackId::new("t").expect("id"));
    for ripple in [Ripple::Track, Ripple::Timeline, Ripple::None] {
        let (edited, report) = remove(&project, timeline_list(&[(2, 4)]), target.clone(), ripple);
        assert_eq!(keys(&edited, "early"), [0, 50, 60, 70], "{ripple:?}");
        let shift = if ripple == Ripple::None { 0 } else { 2 };
        assert_eq!(
            keys(&edited, "moved"),
            [0, 10, 25, 50, 60, 70].map(|frame| frame - shift),
            "{ripple:?}"
        );
        kept_moments_hold(&project, &edited, &report, ripple != Ripple::None);
    }
}

pub(super) fn gain_project(keys: &Value) -> Project {
    load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
        "timeline": { "tracks": [{ "id": "t-audio", "name": "A", "kind": "audio",
            "clips": [clip("au", "a", (0, 600), (0, 600), &json!({ "type": "forward" }))],
            "audio": { "gain": keys, "pan": keys } }] },
        "audio": { "gain": keys }
    }))
}

/// The largest change of the track gain, track pan and master gain over kept ticks.
pub(super) fn worst_bus_change(
    original: &Project,
    edited: &Project,
    removed: &[(i64, i64)],
) -> [f32; 3] {
    let removed = removed
        .iter()
        .map(|(from, to)| (from * FRAME, to * FRAME))
        .collect::<Vec<_>>();
    let values = |project: &Project, tick: i64| {
        let track = &project.timeline.tracks[0].audio;
        [&track.gain, &track.pan, &project.audio.gain].map(|animation| {
            crate::sample_scalar(animation, MediaTime(tick), &crate::SampleContext::NONE)
        })
    };
    let mut worst = [0.0_f32; 3];
    for tick in (0..600 * FRAME).step_by(997) {
        let Some(at) = new_time(tick, &removed) else {
            continue;
        };
        let (before, after) = (values(original, tick), values(edited, at));
        for place in 0..3 {
            worst[place] = worst[place].max((before[place] - after[place]).abs());
        }
    }
    worst
}

#[test]
fn a_ripple_keeps_hold_linear_and_eased_bus_curves() {
    let hold = json!({ "type": "hold" });
    let linear = json!({ "type": "linear" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    let overshoot = json!({ "type": "cubic_bezier", "x1": 0.3, "y1": -0.4, "x2": 0.6, "y2": 1.3 });
    let mixed = json!({ "mode": "keyframes", "keyframes": [
        { "time": 0, "value": 0.2, "interpolation": eased },
        { "time": 100 * FRAME, "value": 0.9, "interpolation": hold },
        { "time": 200 * FRAME, "value": 0.4, "interpolation": overshoot },
        { "time": 400 * FRAME, "value": 0.6, "interpolation": linear },
        { "time": 500 * FRAME, "value": 0.1, "interpolation": linear } ] });
    for keys in [
        keyed(&[(0, 0.2), (300, 1.0)], &hold),
        keyed(&[(0, 0.2), (300, 1.0)], &linear),
        keyed(&[(0, 0.0), (300, 1.0)], &eased),
        mixed,
    ] {
        let project = gain_project(&keys);
        for ranges in [
            vec![(120, 180)],
            vec![(20, 30), (40, 45), (90, 150), (220, 230), (390, 410)],
        ] {
            let target = Target::Track(alpha2_model::TrackId::new("t-audio").expect("id"));
            for ripple in [Ripple::Track, Ripple::Timeline] {
                let (edited, _) = remove(&project, timeline_list(&ranges), target.clone(), ripple);
                let [gain, pan, master] = worst_bus_change(&project, &edited, &ranges);
                assert!(
                    gain < 1e-6 && pan < 1e-6,
                    "{keys} {ranges:?} {ripple:?}: {gain} {pan}"
                );
                if ripple == Ripple::Timeline {
                    assert!(master < 1e-6, "{keys} {ranges:?}: master {master}");
                } else {
                    assert_eq!(edited.audio.gain, project.audio.gain);
                }
            }
        }
    }
}

#[test]
fn kept_moments_hold_with_bus_automation_under_a_timeline_ripple() {
    let mut document = corpus();
    let hold = json!({ "type": "hold" });
    let eased = json!({ "type": "cubic_bezier", "x1": 0.42, "y1": 0.0, "x2": 0.58, "y2": 1.0 });
    document["timeline"]["tracks"][7]["audio"] = json!({
        "gain": keyed(&[(0, 0.2), (80, 1.0)], &hold),
        "pan": keyed(&[(0, -0.5), (70, 0.5)], &eased) });
    document["audio"] = json!({ "gain": keyed(&[(10, 0.5), (60, 1.0)], &eased) });
    let project = load(&document);
    for ranges in [
        vec![(5, 9)],
        vec![(13, 17), (31, 36), (61, 64)],
        vec![(0, 3), (45, 52)],
    ] {
        let (edited, report) = remove(
            &project,
            timeline_list(&ranges),
            Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
            Ripple::Timeline,
        );
        kept_moments_hold(&project, &edited, &report, true);
    }
}

#[test]
fn a_timeline_sample_set_reads_as_before_at_every_kept_tick() {
    for interpolation in ["linear", "hold"] {
        let project = load(&json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
            "timeline": { "tracks": [{ "id": "t-audio", "name": "A", "kind": "audio",
                "clips": [clip("au", "a", (0, 600), (0, 600), &json!({ "type": "forward" }))] }] },
            "data": [{ "id": "ramp", "anchor": { "type": "timeline" }, "kind": "points",
                       "interpolation": interpolation, "channels": ["x", "y"],
                       "times": [0, 100 * FRAME, 300 * FRAME],
                       "values": [0.0, 1.0, 4.0, 5.0, 10.0, 3.0, 6.0, 2.0, 2.0, 8.0, null, null] }]
        }));
        let read = |project: &Project, tick: i64| {
            let samples = project.data[0].values.samples().expect("samples");
            (0..2)
                .map(|channel| crate::sample_channel(samples, channel, 2, MediaTime(tick)))
                .collect::<Vec<_>>()
        };
        let target = Target::Track(alpha2_model::TrackId::new("t-audio").expect("id"));
        for ranges in [
            vec![(120, 180)],
            vec![(10, 20), (90, 110), (250, 260)],
            vec![(280, 350)],
            vec![(400, 450)],
        ] {
            let (edited, _) = remove(
                &project,
                timeline_list(&ranges),
                target.clone(),
                Ripple::Timeline,
            );
            let removed = ranges
                .iter()
                .map(|(from, to)| (from * FRAME, to * FRAME))
                .collect::<Vec<_>>();
            for tick in (0..600 * FRAME).step_by(331) {
                let Some(at) = new_time(tick, &removed) else {
                    continue;
                };
                let (before, after) = (read(&project, tick), read(&edited, at));
                let close =
                    before
                        .iter()
                        .zip(&after)
                        .all(|(before, after)| match (before, after) {
                            (Some(before), Some(after)) => {
                                before.iter().zip(after).all(|(a, b)| (a - b).abs() < 1e-5)
                            }
                            (None, None) => true,
                            _ => false,
                        });
                assert!(
                    close,
                    "{interpolation} {ranges:?} at {tick}: {before:?} {after:?}"
                );
            }
        }
    }
}

#[test]
fn a_linear_set_with_lost_samples_reads_as_before_at_every_kept_tick() {
    let lost = json!([1.0, 2.0, null, 4.0, null, 3.0, 5.0, 1.0]);
    let lost_last = json!([1.0, 2.0, 7.0, 4.0, null, null, 5.0, null]);
    let lost_first = json!([null, 2.0, 7.0, null, 3.0, null, 5.0, 6.0]);
    let known = json!([1.0, 2.0, 1.0, 4.0, 1.0, 3.0, 5.0, 1.0]);
    let mut wrong = Vec::new();
    for (name, values) in [
        ("lost", &lost),
        ("lost last", &lost_last),
        ("lost first", &lost_first),
        ("known", &known),
    ] {
        for interpolation in ["linear", "hold"] {
            for cut in [
                (65, 75),
                (30, 60),
                (40, 60),
                (20, 40),
                (20, 70),
                (100, 110),
                (0, 40),
                (5, 8),
                (5, 40),
            ] {
                let project = load(&json!({
                    "schema_version": 1, "id": "p", "name": "P",
                    "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
                    "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
                    "timeline": { "tracks": [
                        { "id": "t-audio", "name": "A", "kind": "audio",
                          "clips": [clip("au", "a", (0, 120), (0, 120), &json!({ "type": "forward" }))] }
                    ] },
                    "data": [{ "id": "s", "anchor": { "type": "timeline" }, "kind": "scalars",
                               "interpolation": interpolation, "channels": ["x", "y"],
                               "times": [10 * FRAME, 30 * FRAME, 60 * FRAME, 90 * FRAME],
                               "values": values }]
                }));
                let read = |project: &Project, channel: usize, tick: i64| {
                    let samples = project.data[0].values.samples().expect("samples");
                    crate::sample_channel(samples, channel, 1, MediaTime(tick))
                };
                let target = Target::Track(alpha2_model::TrackId::new("t-audio").expect("id"));
                let (edited, _) = remove(&project, timeline_list(&[cut]), target, Ripple::Timeline);
                let removed = [(cut.0 * FRAME, cut.1 * FRAME)];
                for tick in (0..120 * FRAME)
                    .step_by(usize::try_from(FRAME / 4).expect("a step"))
                    .chain([cut.0 * FRAME - 1, cut.1 * FRAME + 1])
                {
                    let Some(at) = new_time(tick, &removed).filter(|_| tick >= 0) else {
                        continue;
                    };
                    for channel in [0, 1] {
                        let before = read(&project, channel, tick).expect("a value")[0];
                        let after = read(&edited, channel, at).expect("a value")[0];
                        if (before - after).abs() > 1e-4 {
                            wrong.push(format!(
                                "{name} {interpolation} {cut:?} {channel} at {tick}: {after}, was {before}"
                            ));
                            break;
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}: {wrong:#?}", wrong.len());
}

#[test]
fn parts_of_a_time_curve_clip_show_what_the_clip_showed() {
    let project = load(&corpus());
    let curves = || {
        Target::Clips(vec![
            alpha2_model::ClipId::new("crv").expect("id"),
            alpha2_model::ClipId::new("crv2").expect("id"),
        ])
    };
    for ranges in [
        vec![(1, 2), (13, 26), (50, 59)],
        vec![(0, 31), (64, 89)],
        vec![(25, 29), (46, 47), (71, 72)],
    ] {
        for ripple in [Ripple::None, Ripple::Track] {
            let rippled = ripple != Ripple::None;
            let (edited, report) = remove(&project, timeline_list(&ranges), curves(), ripple);
            if !rippled {
                kept_moments_hold(&project, &edited, &report, false);
            }
            let parts = &edited.timeline.tracks[9].clips;
            assert!(parts.len() > 2, "{ranges:?}");
            for part in parts {
                let alpha2_model::TimeMap::Curve { keyframes, .. } = &part.time_map else {
                    panic!("a part of a curve clip keeps a curve");
                };
                assert!(keyframes.len() >= 2, "{ranges:?}");
            }
            let shown = |project: &Project, track: &alpha2_model::Track, tick: i64| {
                let clip = track
                    .clips
                    .iter()
                    .find(|clip| clip.timeline_range.contains(MediaTime(tick)))?;
                crate::picture_source_time(
                    clip.timeline_range,
                    clip.source_range,
                    &clip.time_map,
                    project.settings.frame_rate,
                    MediaTime(tick),
                )
            };
            let removed = report
                .removed
                .iter()
                .map(|range| (range.start().ticks(), range.end().ticks()))
                .collect::<Vec<_>>();
            for tick in (0..90 * FRAME).step_by(331) {
                let Some(moved) = new_time(tick, &removed) else {
                    continue;
                };
                let at = if rippled { moved } else { tick };
                assert_eq!(
                    shown(&project, &project.timeline.tracks[9], tick),
                    shown(&edited, &edited.timeline.tracks[9], at),
                    "{ranges:?} {ripple:?}: {tick} now at {at}"
                );
            }
        }
    }
    let trimmed = remove(&project, timeline_list(&[(0, 31)]), curves(), Ripple::None).0;
    let alpha2_model::TimeMap::Curve { keyframes, .. } =
        &trimmed.timeline.tracks[9].clips[0].time_map
    else {
        panic!("a curve");
    };
    assert_eq!(
        keyframes
            .iter()
            .map(|key| key.time.ticks() / FRAME)
            .collect::<Vec<_>>(),
        [30, 41],
        "a part keeps only the keys that decide it"
    );
}

#[test]
fn a_part_shorter_than_a_source_tick_shows_the_tick_it_showed_before() {
    let project = load(&json!({
        "schema_version": 1, "id": "edit", "name": "Edit",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000 },
        "sources": [{ "id": "v1", "kind": "video", "locator": "a.mp4" }],
        "timeline": { "tracks": [{ "id": "t1", "name": "Video", "kind": "video", "clips": [
            { "id": "A", "source_id": "v1", "timeline_range": { "start": 0, "end": 12_000 },
              "source_range": { "start": 0, "end": 4_000 } }] }] }
    }));
    let clip = &project.timeline.tracks[0].clips[0];
    for (window, shown) in [
        ((0, 1), (0, 1)),
        ((1, 2), (0, 1)),
        ((11_998, 12_000), (3_999, 4_000)),
        ((11_999, 12_000), (3_999, 4_000)),
    ] {
        let parts = split::pieces(clip, window);
        let source = parts[0].source_range;
        assert_eq!(
            (source.start().ticks(), source.end().ticks()),
            shown,
            "{window:?}"
        );
    }
}

#[test]
fn a_clip_window_is_what_a_split_leaves_of_the_clip() {
    let keys = json!({"mode": "keyframes", "keyframes": [
        {"time": 0, "value": 0.0, "interpolation": {"type": "linear"}},
        {"time": 120_000, "value": 1.0, "interpolation": {"type": "linear"}}]});
    for time_map in [
        json!({"type": "forward"}),
        json!({"type": "reverse"}),
        json!({"type": "loop", "mode": "repeat"}),
        json!({"type": "loop", "mode": "ping_pong"}),
    ] {
        let project = load(&json!({
            "schema_version": 1, "id": "edit", "name": "Edit",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 },
                          "sample_rate": 48000 },
            "sources": [{ "id": "v1", "kind": "video", "locator": "a.mp4" }],
            "timeline": { "tracks": [{ "id": "t1", "name": "Video", "kind": "video", "clips": [
                { "id": "A", "source_id": "v1", "timeline_range": { "start": 0, "end": 120_000 },
                  "source_range": { "start": 0, "end": 32_000 }, "time_map": time_map,
                  "visual": { "opacity": keys } }] }] }
        }));
        let (start, end) = (MediaTime(40_000), MediaTime(112_000));
        let times = Times::List(TimeList {
            list: vec![start, end],
            anchor: Some(alpha2_model::DataAnchor::Timeline),
        });
        let clip = ClipId::new("A").expect("an id");
        let (split, _) = split_at(&project, &times, &Target::Clips(vec![clip])).expect("splits");
        let window = TimeRange::new(start, end).expect("ordered");
        let mut made = 0;
        let cut = clip_window(
            &project.timeline.tracks[0].clips[0],
            window,
            &project.settings,
            || {
                made += 1;
                ClipId::new(format!("new{made}")).expect("an id")
            },
        );
        let ids = cut
            .iter()
            .map(|clip| clip.id.to_string())
            .collect::<Vec<_>>();
        let further = (1..cut.len()).map(|index| format!("new{index}"));
        assert_eq!(
            ids,
            std::iter::once("A".to_owned())
                .chain(further)
                .collect::<Vec<_>>()
        );
        let without_ids = |clips: &[alpha2_model::Clip]| {
            clips
                .iter()
                .filter(|clip| {
                    clip.timeline_range.start() >= start && clip.timeline_range.end() <= end
                })
                .cloned()
                .map(|mut clip| {
                    clip.id = ClipId::new("any").expect("an id");
                    clip
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            without_ids(&cut),
            without_ids(&split.timeline.tracks[0].clips),
            "{time_map}"
        );
    }
}

#[test]
fn a_reversed_split_is_the_mirror_of_the_forward_split() {
    let clip = |map: &str, start: i64, end: i64, source: (i64, i64)| {
        load(&json!({
            "schema_version": 1, "id": "edit", "name": "Edit",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 },
                          "sample_rate": 48000 },
            "sources": [{ "id": "v1", "kind": "video", "locator": "a.mp4" }],
            "timeline": { "tracks": [{ "id": "t1", "name": "Video", "kind": "video", "clips": [
                { "id": "A", "source_id": "v1", "timeline_range": { "start": start, "end": end },
                  "source_range": { "start": source.0, "end": source.1 },
                  "time_map": { "type": map } }] }] }
        }))
        .timeline
        .tracks[0]
            .clips[0]
            .clone()
    };
    let source_of = |clip: &alpha2_model::Clip, window: (i64, i64)| {
        let parts = split::pieces(clip, window);
        assert_eq!(parts.len(), 1, "{window:?}");
        (
            parts[0].source_range.start().ticks(),
            parts[0].source_range.end().ticks(),
        )
    };
    let mut checked = 0;
    for start in [0, 4_000, 7_001] {
        for length in [12_000, 40_000, 120_001] {
            for source in [(0, 10_000), (3_000, 7_001), (500, 120_000), (0, 360_007)] {
                let end = start + length;
                let reversed = clip("reverse", start, end, source);
                let forward = clip("forward", start, end, source);
                for at in [start + 1, start + 4_000, start + length / 3, end - 1_333] {
                    let mirror = start + end - at;
                    assert_eq!(
                        [
                            source_of(&reversed, (start, at)),
                            source_of(&reversed, (at, end))
                        ],
                        [
                            source_of(&forward, (mirror, end)),
                            source_of(&forward, (start, mirror))
                        ],
                        "{start}..{end} from {source:?} cut at {at}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 144);
}

#[test]
fn a_split_keeps_what_the_first_motion_blurred_frame_of_a_part_samples() {
    let key = |time: i64, x: f64| json!({ "time": time, "value": { "x": x, "y": 0.5 }, "interpolation": { "type": "linear" } });
    let project = load(&json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [ { "id": "v", "kind": "video", "locator": "v.mp4" } ],
        "timeline": { "tracks": [ { "id": "t", "name": "T", "kind": "video", "clips": [
            { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 240_000 },
              "source_range": { "start": 0, "end": 240_000 }, "motion_blur": true,
              "visual": { "position": { "mode": "keyframes",
                "keyframes": [key(0, 0.0), key(120_000, 1.0), key(240_000, 0.0)] } } } ] } ] }
    }));
    let (edited, report) = apply(
        &project,
        &EditRequest::SplitAt {
            times: Times::List(TimeList {
                list: vec![MediaTime(120_000)],
                anchor: Some(alpha2_model::DataAnchor::Timeline),
            }),
            target: Target::Clips(vec![alpha2_model::ClipId::new("c").expect("id")]),
        },
    )
    .expect("split");
    let [created] = report.created.as_slice() else {
        panic!("one new part: {report:?}");
    };
    let right = edited.timeline.tracks[0]
        .clips
        .iter()
        .find(|clip| clip.id == created.id)
        .expect("the right part");
    let shutter = crate::FrameShutter::new(project.settings.shutter, project.settings.frame_rate);
    let first_frame = |visual: &alpha2_model::VisualProperties| {
        let mut samples = Vec::new();
        crate::sample_shutter(
            visual,
            &shutter,
            MediaTime(120_000),
            shutter.shutter.samples,
            16.0 / 9.0,
            &crate::SampleContext::NONE,
            &mut samples,
        );
        samples
            .iter()
            .map(|sample| sample.position.x)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        first_frame(&right.visual),
        first_frame(&project.timeline.tracks[0].clips[0].visual)
    );
}

#[test]
fn parts_of_an_oriented_clip_keep_its_angle() {
    let linear = json!({ "type": "linear" });
    let hold = json!({ "type": "hold" });
    let key = |time: i64, x: f64, y: f64, interpolation: &Value| json!({ "time": time * FRAME, "value": { "x": x, "y": y }, "interpolation": interpolation });
    let mut swung = key(30, 0.8, 0.2, &linear);
    swung["out_tangent"] = json!({ "x": 0.0, "y": -0.3 });
    let stops = [
        key(0, 0.2, 0.2, &linear),
        key(20, 0.8, 0.2, &hold),
        key(30, 0.8, 0.2, &linear),
        key(40, 0.8, 0.8, &linear),
    ];
    let standing_between_curves = [
        key(0, 0.2, 0.2, &linear),
        key(10, 0.8, 0.2, &linear),
        key(20, 0.8, 0.2, &hold),
        swung,
        key(40, 0.8, 0.2, &linear),
        key(45, 0.8, 0.2, &linear),
    ];
    for keys in [json!(stops), json!(standing_between_curves)] {
        let mut clip = clip("c", "v", (0, 60), (0, 60), &json!({ "type": "forward" }));
        clip["visual"] =
            json!({ "orient": "path", "position": { "mode": "keyframes", "keyframes": keys } });
        let project = load(&json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 320, "height": 180, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [ { "id": "v", "kind": "video", "locator": "v.mp4" } ],
            "timeline": { "tracks": [ { "id": "t", "name": "T", "kind": "video", "clips": [clip] } ] }
        }));
        for cuts in [
            vec![10],
            vec![15],
            vec![22, 28],
            vec![25],
            vec![35],
            vec![42],
            vec![50],
            vec![50, 55],
        ] {
            let (edited, _) = apply(
                &project,
                &EditRequest::SplitAt {
                    times: Times::List(TimeList {
                        list: cuts.iter().map(|cut| MediaTime(cut * FRAME)).collect(),
                        anchor: Some(alpha2_model::DataAnchor::Timeline),
                    }),
                    target: Target::Clips(vec![alpha2_model::ClipId::new("c").expect("id")]),
                },
            )
            .expect("split");
            assert_eq!(
                edited.timeline.tracks[0].clips.len(),
                cuts.len() + 1,
                "{cuts:?}"
            );
            for frame in 0..60 {
                let time = frame * FRAME;
                assert_eq!(
                    state(&project, time),
                    state(&edited, time),
                    "cut at {cuts:?}, frame {frame}"
                );
            }
        }
    }
}

#[test]
fn a_split_without_motion_blur_keeps_only_the_keys_of_its_window() {
    let key = |time: i64, x: f64| json!({ "time": time, "value": { "x": x, "y": 0.5 }, "interpolation": { "type": "linear" } });
    let split_keys = |motion_blur: bool| {
        let project = load(&json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 36, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [ { "id": "v", "kind": "video", "locator": "v.mp4" } ],
            "timeline": { "tracks": [ { "id": "t", "name": "T", "kind": "video", "clips": [
                { "id": "c", "source_id": "v", "timeline_range": { "start": 0, "end": 240_000 },
                  "source_range": { "start": 0, "end": 240_000 }, "motion_blur": motion_blur,
                  "visual": { "position": { "mode": "keyframes",
                    "keyframes": [key(0, 0.0), key(120_000, 1.0), key(240_000, 0.0)] } },
                  "audio": { "gain": { "mode": "keyframes", "keyframes": [
                    { "time": 0, "value": 1.0, "interpolation": { "type": "linear" } },
                    { "time": 119_000, "value": 0.5, "interpolation": { "type": "linear" } },
                    { "time": 240_000, "value": 1.0, "interpolation": { "type": "linear" } } ] } } } ] } ] }
        }));
        let (edited, _) = apply(
            &project,
            &EditRequest::SplitAt {
                times: Times::List(TimeList {
                    list: vec![MediaTime(120_000)],
                    anchor: Some(alpha2_model::DataAnchor::Timeline),
                }),
                target: Target::Clips(vec![alpha2_model::ClipId::new("c").expect("id")]),
            },
        )
        .expect("split");
        let right = &edited.timeline.tracks[0].clips[1];
        let times = |value: &Value| {
            value["keyframes"]
                .as_array()
                .map(|keys| {
                    keys.iter()
                        .filter_map(|key| key["time"].as_i64())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        };
        let right = serde_json::to_value(right).expect("serializes");
        (
            times(&right["visual"]["position"]),
            times(&right["audio"]["gain"]),
        )
    };
    assert_eq!(
        split_keys(false),
        (vec![120_000, 240_000], vec![119_000, 240_000])
    );
    assert_eq!(
        split_keys(true),
        (vec![0, 120_000, 240_000], vec![119_000, 240_000])
    );
}

#[test]
fn the_parts_of_a_clip_with_an_id_at_the_limit_have_ids_a_document_takes() {
    let limit = alpha2_model::MAX_ID_BYTES;
    let long = format!("{}x", "\u{20ac}".repeat(limit / 3));
    let mut document = corpus();
    for track in document["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        if track["id"] == "t-fwd" {
            track["clips"][0]["id"] = json!(long);
        }
    }
    let project = load(&document);
    let (edited, report) = apply(
        &project,
        &EditRequest::SplitAt {
            times: Times::List(TimeList {
                list: (1..14).map(|at| MediaTime(at * FRAME)).collect(),
                anchor: Some(alpha2_model::DataAnchor::Timeline),
            }),
            target: Target::Track(alpha2_model::TrackId::new("t-fwd").expect("id")),
        },
    )
    .expect("split");
    let parts = report
        .created
        .iter()
        .filter(|created| created.from.as_str() == long)
        .count();
    assert_eq!((long.len(), parts), (limit, 13));
    let json = edited.to_json().expect("valid");
    Project::from_json(&json).expect("the project loads");
}

#[test]
fn a_cut_keeps_the_pictures_of_a_clip_played_backward() {
    let passes = 36_000;
    for (num, den) in [
        (30, 1),
        (24, 1),
        (30_000, 1_001),
        (48_000, 1_001),
        (90, 1),
        (144, 1),
    ] {
        let rate = alpha2_time::FrameRate::new(num, den).expect("rate");
        let start_of = |frame| rate.frame_start(frame).expect("a frame").ticks();
        for (start_shift, end_shift) in [(0, 0), (1_333, 0), (0, 700), (1_333, 1), (1, 399)] {
            for (time_map, speed) in [
                (json!({"type": "reverse"}), 1),
                (json!({"type": "reverse"}), 2),
                (json!({"type": "loop", "mode": "ping_pong"}), 1),
            ] {
                let (start, end) = (start_of(10) + start_shift, start_of(95) + end_shift);
                let source = if time_map["type"] == "loop" {
                    passes
                } else {
                    (end - start) * speed
                };
                let project = load(&json!({
                    "schema_version": 1, "id": "edit", "name": "Edit",
                    "settings": { "width": 64, "height": 36,
                                  "frame_rate": { "num": num, "den": den }, "sample_rate": 48000 },
                    "sources": [{ "id": "v1", "kind": "video", "locator": "a.mp4" }],
                    "timeline": { "tracks": [{ "id": "t1", "name": "Video", "kind": "video", "clips": [
                        { "id": "A", "source_id": "v1",
                          "timeline_range": { "start": start, "end": end },
                          "source_range": { "start": 280_000, "end": 280_000 + source },
                          "time_map": time_map }] }] }
                }));
                for cut in [13, 40, 57, 94] {
                    let times = Times::List(TimeList {
                        list: vec![MediaTime(start_of(cut))],
                        anchor: Some(alpha2_model::DataAnchor::Timeline),
                    });
                    let target = Target::Clips(vec![ClipId::new("A").expect("an id")]);
                    let (split, _) = split_at(&project, &times, &target).expect("splits");
                    let shown = |project: &Project, tick: i64| {
                        let clips = &project.timeline.tracks[0].clips;
                        let clip = clips
                            .iter()
                            .find(|clip| clip.timeline_range.contains(MediaTime(tick)))
                            .expect("a clip");
                        crate::picture_source_time(
                            clip.timeline_range,
                            clip.source_range,
                            &clip.time_map,
                            rate,
                            MediaTime(tick),
                        )
                        .expect("a source time")
                        .ticks()
                    };
                    assert!(split.timeline.tracks[0].clips.len() > 1);
                    for tick in (10..95).map(start_of).filter(|tick| *tick >= start) {
                        let (was, is) = (shown(&project, tick), shown(&split, tick));
                        assert!(
                            (was - is).abs() <= 3,
                            "{num}/{den} +{start_shift} +{end_shift} {time_map} x{speed} \
                             cut at {cut}, {tick}: {was} became {is}"
                        );
                    }
                }
            }
        }
    }
}
