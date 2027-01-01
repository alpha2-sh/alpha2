use super::*;

#[test]
fn lint_looks_for_hidden_clips_in_time_linear_in_the_clips() {
    let with_clips = |count: usize| {
        let mut project = project();
        let frame = 4_004;
        let mut tracks: Vec<Track> = Vec::new();
        let mut sources = Vec::new();
        for index in 0..count {
            let at = index % crate::MAX_CLIPS_PER_TRACK;
            if at == 0 {
                tracks.push(Track::new(
                    id(TrackId::new, &format!("t{}", tracks.len())),
                    "V",
                    TrackKind::Video,
                ));
            }
            let source = id(SourceId::new, &format!("s{index}"));
            sources.push(MediaSource::new(
                source.clone(),
                format!("{index}.mp4"),
                MediaKind::Video,
            ));
            let start = MediaTime(i64::try_from(at).expect("index") * frame);
            let range = TimeRange::new(start, MediaTime(start.0 + frame)).expect("range");
            tracks.last_mut().expect("a track").clips.push(Clip::new(
                id(ClipId::new, &format!("c{index}")),
                source,
                range,
                range,
            ));
        }
        let overlay = id(SourceId::new, "overlay");
        sources.push(MediaSource::new(
            overlay.clone(),
            "overlay.png".to_owned(),
            MediaKind::Image,
        ));
        let mut top = Track::new(id(TrackId::new, "top"), "Overlay", TrackKind::Video);
        let whole = TimeRange::new(MediaTime(0), MediaTime(4_096 * frame)).expect("range");
        top.clips.push(Clip::new(
            id(ClipId::new, "watermark"),
            overlay,
            whole,
            whole,
        ));
        tracks.push(top);
        project.sources = sources;
        project.timeline = Timeline { tracks };
        project
    };
    let issues = with_clips(crate::MAX_CLIPS - 1).lint();
    assert!(
        !issues
            .iter()
            .any(|issue| matches!(issue, crate::LintIssue::HiddenClip { .. })),
        "{issues:?}"
    );
    // Measured an eighth of the way up; near the full count the ID maps outgrow CPU caches and
    // skew the ratio.
    alpha2_scaling_support::assert_linear_shared(
        "lint",
        (crate::MAX_CLIPS - 1) / alpha2_scaling_support::GROWTH.pow(2),
        with_clips,
        Project::lint,
    );
}

#[test]
fn an_invalid_matte_is_reported_on_the_first_clip_that_has_one() {
    let mut project = project();
    let template = project.timeline.tracks[0].clips[0].clone();
    project.timeline.tracks[0].clips = (0..6_i64)
        .map(|index| {
            let mut clip = template.clone();
            clip.id = id(ClipId::new, &format!("x{index}"));
            let start = MediaTime(index * 120_000);
            clip.timeline_range =
                TimeRange::new(start, MediaTime(start.0 + 120_000)).expect("range");
            clip.matte = Some(crate::Matte {
                source: clip.id.clone(),
                mode: crate::MatteMode::Alpha,
            });
            clip
        })
        .collect();
    // Each validation hashes with a fresh seed, so a map-chosen order would differ between runs.
    for _ in 0..64 {
        assert_eq!(
            project.validate(),
            Err(crate::ModelError::InvalidMatte {
                clip: id(ClipId::new, "x0")
            })
        );
    }
}

#[test]
fn validation_finds_sources_and_compositions_in_time_linear_in_the_document() {
    // Up to as many compositions as a project holds: a clip for each with its own source and
    // composition, and one in 156 (64 at most) of media nodes.
    let with_compositions = |total: usize| {
        let mut project = project();
        let frame = 4_004;
        let mut tracks = Vec::new();
        let mut sources = Vec::new();
        let mut compositions = Vec::new();
        let mut index = 0_i64;
        let media_compositions = total / 156;
        let clip_count = total - media_compositions;
        let per_track = crate::MAX_CLIPS_PER_TRACK;
        for (track, first) in (0..clip_count).step_by(per_track).enumerate() {
            let count = per_track.min(clip_count - first);
            let mut lane = Track::new(
                id(TrackId::new, &format!("t{track}")),
                "V",
                TrackKind::Video,
            );
            for at in 0..count {
                let source = id(SourceId::new, &format!("s{index}"));
                sources.push(MediaSource::new(
                    source.clone(),
                    format!("{index}.mp4"),
                    MediaKind::Video,
                ));
                let composition = id(crate::CompositionId::new, &format!("c{index}-fx"));
                compositions.push(crate::Composition {
                    id: composition.clone(),
                    nodes: vec![crate::CompositionNode::new(
                        id(crate::NodeId::new, "clip"),
                        crate::NodeOp::Clip {},
                    )],
                    output: Some(id(crate::NodeId::new, "clip")),
                    inputs: Vec::new(),
                    controls: Vec::new(),
                });
                let start = MediaTime(i64::try_from(at).expect("index") * frame);
                let range = TimeRange::new(start, MediaTime(start.0 + frame)).expect("range");
                let mut clip =
                    Clip::new(id(ClipId::new, &format!("c{index}")), source, range, range);
                clip.composition = Some(crate::ClipComposition::new(composition));
                lane.clips.push(clip);
                index += 1;
            }
            tracks.push(lane);
        }
        let last = sources.last().expect("a source").id.clone();
        for group in 0..media_compositions {
            compositions.push(crate::Composition {
                id: id(crate::CompositionId::new, &format!("media-{group}")),
                nodes: (0..crate::MAX_COMPOSITION_NODES)
                    .map(|node| {
                        crate::CompositionNode::new(
                            id(crate::NodeId::new, &format!("m{node}")),
                            crate::NodeOp::Media {
                                source_id: last.clone(),
                                start: MediaTime(0),
                                frame_interpolation: crate::FrameInterpolation::Hold,
                                time_map: None,
                            },
                        )
                    })
                    .collect(),
                output: None,
                inputs: Vec::new(),
                controls: Vec::new(),
            });
        }
        project.sources = sources;
        project.compositions = compositions;
        project.timeline = Timeline { tracks };
        project
    };
    with_compositions(crate::MAX_COMPOSITIONS)
        .validate()
        .expect("a large valid project");
    alpha2_scaling_support::assert_linear_shared(
        "validation",
        crate::MAX_COMPOSITIONS / alpha2_scaling_support::GROWTH,
        with_compositions,
        |project| project.validate().expect("a large valid project"),
    );
}

/// `count` clips of one source; each follows the next in canvas space with its position and,
/// when `back` is set, clip 0 with its scale.
fn follow_chain(count: usize, back: bool) -> Project {
    let mut project = project();
    project.timeline.tracks.truncate(1);
    let source = project.sources[0].id.clone();
    let template = project.timeline.tracks[0].clips[0].clone();
    project.data = vec![
        serde_json::from_value(serde_json::json!({
            "id": "face", "anchor": { "type": "source", "source_id": source.as_str() },
            "kind": "points", "interpolation": "hold", "channels": ["nose"], "times": [0],
            "values": [0.5, 0.5] }))
        .expect("data set"),
    ];
    let binding = |clip: usize| {
        serde_json::json!({ "mode": "data", "data": "face", "channel": "nose",
            "via": { "clip": format!("c{clip}") }, "space": "canvas" })
    };
    let mut tracks = Vec::new();
    for index in 0..count {
        let at = index % crate::MAX_CLIPS_PER_TRACK;
        if at == 0 {
            tracks.push(Track::new(
                id(TrackId::new, &format!("t{}", tracks.len())),
                "V",
                TrackKind::Video,
            ));
        }
        let start = MediaTime(i64::try_from(at).expect("index") * 10);
        let mut clip = template.clone();
        clip.id = id(ClipId::new, &format!("c{index}"));
        clip.timeline_range = TimeRange::new(start, MediaTime(start.0 + 10)).expect("range");
        clip.source_range = TimeRange::new(MediaTime(0), MediaTime(10)).expect("range");
        if index + 1 < count {
            clip.visual.position = serde_json::from_value(binding(index + 1)).expect("binding");
        }
        if back && index > 0 {
            clip.visual.scale = serde_json::from_value(binding(0)).expect("binding");
        }
        tracks.last_mut().expect("a track").clips.push(clip);
    }
    project.timeline = Timeline { tracks };
    project
}

#[test]
fn canvas_follows_chain_at_most_eight_deep() {
    follow_chain(crate::MAX_FOLLOW_DEPTH + 1, false)
        .validate()
        .expect("eight links");
    let error = follow_chain(crate::MAX_FOLLOW_DEPTH + 2, false)
        .validate()
        .expect_err("nine links");
    assert_eq!(
        error.to_string(),
        "clip c0 visual.position follows clips in canvas space more than 8 deep"
    );
}

#[test]
fn canvas_follows_are_checked_in_time_linear_in_the_clips() {
    let cycle = |project: &Project| match project.validate() {
        Err(crate::ModelError::InvalidDataBinding {
            owner,
            problem: crate::BindingProblem::Cycle,
            ..
        }) => owner,
        other => panic!("expected a cycle, got {other:?}"),
    };
    assert_eq!(
        cycle(&follow_chain(20_000, true)),
        crate::DataOwner::Clip(id(ClipId::new, "c0"))
    );
    alpha2_scaling_support::assert_linear_shared(
        "follow check",
        2_500,
        |count| follow_chain(count, true),
        cycle,
    );
}

/// A document at a count limit, built rather than stored: `count` sources, clips, clips on
/// one track, transitions on one track, or compositions. The TypeScript tests build the same
/// documents.
fn document_with(limit: &str, count: usize) -> String {
    use serde_json::json;
    let clip = |index: usize, source: &str| {
        json!({
            "id": format!("c{index}"),
            "source_id": source,
            "timeline_range": {"start": index * 10, "end": index * 10 + 10},
            "source_range": {"start": 0, "end": 10}
        })
    };
    let track = |id: &str, clips: Vec<serde_json::Value>, transitions: Vec<serde_json::Value>| json!({"id": id, "name": id, "kind": "video", "clips": clips, "transitions": transitions});
    let mut sources = vec![json!({"id": "v", "kind": "video", "locator": "v.mp4"})];
    let mut tracks = Vec::new();
    let mut compositions = Vec::new();
    match limit {
        "sources" => sources.extend(
            (1..count).map(|index| json!({"id": format!("s{index}"), "kind": "audio", "locator": format!("{index}.m4a")})),
        ),
        "clips_on_a_track" => tracks.push(track("t", (0..count).map(|index| clip(index, "v")).collect(), Vec::new())),
        "clips" => {
            let mut index = 0;
            while index < count {
                let end = (index + crate::MAX_CLIPS_PER_TRACK).min(count);
                tracks.push(track(&format!("t{index}"), (index..end).map(|at| clip(at, "v")).collect(), Vec::new()));
                index = end;
            }
        }
        "transitions_on_a_track" => {
            let transition = json!({
                "from_clip": "c0", "to_clip": "c1",
                "timeline_range": {"start": 5, "end": 10},
                "easing": {"type": "linear"},
                "effect": {"id": "cross_dissolve", "version": 1, "params": {}}
            });
            tracks.push(track("t", vec![clip(0, "v"), clip(1, "v")], vec![transition; count]));
        }
        "compositions" => compositions.extend((0..count).map(|index| {
            json!({"id": format!("k{index}"), "nodes": [{"id": "clip", "op": {"type": "clip"}}], "output": "clip"})
        })),
        other => panic!("no limit {other}"),
    }
    json!({
        "schema_version": crate::CURRENT_SCHEMA_VERSION,
        "id": "limits",
        "name": "Limits",
        "settings": {"width": 64, "height": 36, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": sources,
        "compositions": compositions,
        "timeline": {"tracks": tracks}
    })
    .to_string()
}

#[test]
fn count_limits_admit_their_maximum_and_refuse_one_more() {
    use crate::{ModelError, ProjectLoadError};
    // The parser refuses a sequence over its own limit, validation a total across sequences.
    for (limit, maximum) in [
        ("sources", crate::MAX_CLIPS),
        ("clips_on_a_track", crate::MAX_CLIPS_PER_TRACK),
        ("transitions_on_a_track", crate::MAX_TRANSITIONS_PER_TRACK),
        ("compositions", crate::MAX_COMPOSITIONS),
    ] {
        let over = Project::from_json(&document_with(limit, maximum + 1));
        assert!(
            matches!(&over, Err(ProjectLoadError::Json(error))
                if error.to_string().contains(&format!("at most {maximum} elements"))),
            "{limit} at {}: {over:?}",
            maximum + 1
        );
        let at = Project::from_json(&document_with(limit, maximum));
        // Two clips hold one transition, so a full track of them is refused, but not for its count.
        if limit == "transitions_on_a_track" {
            assert!(
                matches!(at, Err(ProjectLoadError::InvalidProject(_))),
                "{limit} at {maximum}"
            );
        } else {
            assert!(at.is_ok(), "{limit} at {maximum}: {:?}", at.err());
        }
    }
    Project::from_json(&document_with("clips", crate::MAX_CLIPS)).expect("all clips");
    assert!(matches!(
        Project::from_json(&document_with("clips", crate::MAX_CLIPS + 1)),
        Err(ProjectLoadError::InvalidProject(
            ModelError::TooManyClips { .. }
        ))
    ));
}

fn far_apart_composition_clips(nodes: usize) -> Project {
    let mut project = project();
    let frame = 4_004;
    let source = id(SourceId::new, "shared");
    project.sources = vec![MediaSource::new(
        source.clone(),
        "shared.mp4".to_owned(),
        MediaKind::Video,
    )];
    let composition = id(crate::CompositionId::new, "reads");
    project.compositions = vec![crate::Composition {
        id: composition.clone(),
        nodes: (0..nodes)
            .map(|node| {
                crate::CompositionNode::new(
                    id(crate::NodeId::new, &format!("m{node}")),
                    crate::NodeOp::Media {
                        source_id: source.clone(),
                        start: MediaTime(0),
                        frame_interpolation: crate::FrameInterpolation::Hold,
                        time_map: None,
                    },
                )
            })
            .collect(),
        output: None,
        inputs: Vec::new(),
        controls: Vec::new(),
    }];
    let mut tracks: Vec<Track> = Vec::new();
    for index in 0..100 * nodes {
        let at = index % crate::MAX_CLIPS_PER_TRACK;
        if at == 0 {
            tracks.push(Track::new(
                id(TrackId::new, &format!("t{}", tracks.len())),
                "V",
                TrackKind::Video,
            ));
        }
        let start = MediaTime(i64::try_from(at).expect("index") * frame);
        let range = TimeRange::new(start, MediaTime(start.0 + frame)).expect("range");
        let mut clip = Clip::new(
            id(ClipId::new, &format!("c{index}")),
            source.clone(),
            range,
            range,
        );
        let mut shown = crate::ClipComposition::new(composition.clone());
        shown.offset = MediaTime(i64::try_from(index).expect("index") * 1_000_000);
        clip.composition = Some(shown);
        tracks.last_mut().expect("a track").clips.push(clip);
    }
    project.timeline = Timeline { tracks };
    project
}

#[test]
fn lint_follows_composition_times_in_time_linear_in_clips_and_nodes() {
    far_apart_composition_clips(crate::MAX_COMPOSITION_NODES)
        .validate()
        .expect("a large valid project");
    alpha2_scaling_support::assert_linear_shared(
        "lint of shown composition times",
        crate::MAX_COMPOSITION_NODES / alpha2_scaling_support::GROWTH,
        far_apart_composition_clips,
        Project::lint,
    );
}

#[test]
fn a_keyframe_past_every_span_of_many_composition_clips_is_still_unreached() {
    use crate::{Extrapolation, Interpolation, LintIssue};
    let mut project = far_apart_composition_clips(3);
    assert_eq!(
        project
            .timeline
            .tracks
            .iter()
            .map(|track| track.clips.len())
            .sum::<usize>(),
        300
    );
    let opacity = crate::Animated::Keyframes {
        keyframes: [0, 350_000_000, 400_000_000]
            .into_iter()
            .map(|time| crate::Keyframe {
                time: MediaTime(time),
                value: 1.0,
                interpolation: Interpolation::Linear,
            })
            .collect(),
        before: Extrapolation::Hold,
        after: Extrapolation::Hold,
    };
    let transform = crate::VisualProperties {
        opacity,
        ..crate::VisualProperties::default()
    };
    project.compositions[0]
        .nodes
        .push(crate::CompositionNode::new(
            id(crate::NodeId::new, "placed"),
            crate::NodeOp::Transform {
                input: None,
                transform,
                motion_blur: false,
            },
        ));
    let unreached = project
        .lint()
        .into_iter()
        .filter_map(|issue| match issue {
            LintIssue::UnreachedKeyframe { time, .. } => Some(time.ticks()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(unreached, [400_000_000]);
}

#[test]
fn reading_missing_commas_under_a_long_key_is_linear() {
    let options = crate::diagnose::DiagnoseOptions::default();
    let text = |key: bool, size: usize| {
        let (long, ones) = ("K".repeat(size), "1 ".repeat(size / 2));
        if key {
            format!("{{\"{long}\":[{ones}]}}")
        } else {
            format!("{{\"x\":\"{long}\",\"y\":[{ones}]}}")
        }
    };
    for (what, key) in [
        ("control: missing commas beside a long value", false),
        ("missing commas under a long key", true),
    ] {
        alpha2_scaling_support::assert_growth_below_shared(
            what,
            80_000,
            14,
            |size| text(key, size),
            |text| crate::diagnose::diagnose_project(text, &options),
        );
    }
}

#[test]
fn a_report_holds_no_multiple_of_the_document() {
    let mut document = serde_json::to_value(project()).expect("JSON");
    let unknown = (0..1_000)
        .map(|index| (format!("x{index}"), serde_json::json!(0)))
        .collect::<serde_json::Map<_, _>>();
    let mut report = |long: bool| {
        let name = "K".repeat(100_000);
        let mut fields = unknown.clone();
        if !long {
            fields.insert(name.clone(), serde_json::json!(0));
        }
        document["timeline"]["tracks"][0]["captions"] = serde_json::json!({
            "cues": [], "styles": {(if long { name.as_str() } else { "Ann" }): fields}});
        let text = document.to_string();
        let options = crate::diagnose::DiagnoseOptions {
            limit: 1_000,
            ..Default::default()
        };
        let report = crate::diagnose::diagnose_project(&text, &options);
        let paths: usize = report
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic.path.to_string().len())
            .sum();
        (report.diagnostics.len(), paths / text.len())
    };
    let (count, times) = report(false);
    assert!(
        count >= 1_000 && times < 5,
        "control: {count} paths, {times} times the document"
    );
    let (count, times) = report(true);
    assert!(times < 5, "{count} paths hold {times} times the document");
}

#[test]
fn a_wide_map_is_walked_in_linear_time() {
    let mut document = serde_json::to_value(project()).expect("JSON");
    let mut text = |names: usize| {
        let styles = (0..names)
            .map(|index| (format!("speaker {index}"), serde_json::json!({})))
            .collect::<serde_json::Map<_, _>>();
        document["timeline"]["tracks"][0]["captions"] =
            serde_json::json!({"cues": [], "styles": styles});
        document.to_string()
    };
    let options = crate::diagnose::DiagnoseOptions::default();
    alpha2_scaling_support::assert_linear_shared("a map of many keys", 8_000, &mut text, |text| {
        crate::diagnose::diagnose_project(text, &options)
    });
}

#[test]
fn fixing_a_project_costs_no_multiple_of_diagnosing_it() {
    let text = |clips: i64| {
        let mut project = project();
        let clip = project.timeline.tracks[0].clips[0].clone();
        project.timeline.tracks[0].clips = (0..clips)
            .map(|index| {
                let mut clip = clip.clone();
                clip.id = id(ClipId::new, &format!("c{index}"));
                clip.timeline_range =
                    TimeRange::new(MediaTime(index * 4_004), MediaTime((index + 1) * 4_004))
                        .expect("a range");
                clip
            })
            .collect();
        let mut document = serde_json::to_value(&project).expect("JSON");
        let clips = document["timeline"]["tracks"][0]["clips"]
            .as_array_mut()
            .expect("clips");
        for (index, clip) in (1_i64..).zip(clips) {
            clip["timeline_range"]["end"] =
                serde_json::from_str(&format!("{}.0", index * 4_004)).expect("a number");
        }
        document.to_string()
    };
    let took = |text: &str, fix: bool| {
        let options = crate::diagnose::DiagnoseOptions {
            fix,
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let report = crate::diagnose::diagnose_project(text, &options);
        (
            started.elapsed(),
            report.applied.map_or(0, |list| list.len()),
        )
    };
    let ratios = [50, 200, 800].map(|clips| {
        let text = text(clips);
        let (plain, _) = took(&text, false);
        let (fixed, applied) = took(&text, true);
        assert_eq!(
            i64::try_from(applied).expect("a count"),
            clips,
            "every end is fixed"
        );
        (
            clips,
            plain,
            fixed,
            fixed.as_secs_f64() / plain.as_secs_f64(),
        )
    });
    assert!(
        ratios[2].3 < 20.0,
        "(clips, diagnosed in, fixed in, ratio): {ratios:?}"
    );
}

#[test]
fn naming_unknown_sources_is_linear_in_the_document() {
    let text = |known: bool, count: usize| {
        let mut project = project();
        let clip = project.timeline.tracks[0].clips[0].clone();
        project.sources = (0..count)
            .map(|index| {
                MediaSource::new(
                    id(SourceId::new, &format!("source-{index}")),
                    format!("{index}.mp4"),
                    MediaKind::Video,
                )
            })
            .collect();
        project.timeline.tracks[0].clips = (0..count)
            .map(|index| {
                let start = i64::try_from(index).expect("a count") * 4_004;
                let mut clip = clip.clone();
                clip.id = id(ClipId::new, &format!("c{index}"));
                clip.timeline_range =
                    TimeRange::new(MediaTime(start), MediaTime(start + 4_004)).expect("a range");
                let prefix = if known { "source" } else { "clip-source" };
                clip.source_id = id(SourceId::new, &format!("{prefix}-{index}"));
                clip
            })
            .collect();
        serde_json::to_string(&project).expect("JSON")
    };
    let options = crate::diagnose::DiagnoseOptions::default();
    for (what, known) in [("control: known sources", true), ("unknown sources", false)] {
        alpha2_scaling_support::assert_linear_shared(
            what,
            125,
            |count| text(known, count),
            |text| crate::diagnose::diagnose_project(text, &options),
        );
    }
}
fn fills(count: usize, alpha: f32) -> Project {
    let mut project = project();
    let frame = 4_004;
    let whole = TimeRange::new(MediaTime(0), MediaTime(frame)).expect("range");
    let source = id(SourceId::new, "fill");
    project.sources = vec![
        serde_json::from_value(serde_json::json!({
            "id": "fill", "kind": "generated", "generator": {"type": "fill", "paint": {
                "type": "solid", "color": {"red": 0, "green": 0, "blue": 0, "alpha": alpha}}}
        }))
        .expect("a fill"),
    ];
    let mut tracks: Vec<Track> = Vec::new();
    for index in 0..count {
        if index % crate::MAX_CLIPS_PER_TRACK == 0 {
            tracks.push(Track::new(
                id(TrackId::new, &format!("t{}", tracks.len())),
                "V",
                TrackKind::Video,
            ));
        }
        let start = i64::try_from(index).expect("index") * frame;
        tracks.last_mut().expect("a track").clips.push(Clip::new(
            id(ClipId::new, &format!("c{index}")),
            source.clone(),
            TimeRange::new(MediaTime(start), MediaTime(start + frame)).expect("range"),
            whole,
        ));
    }
    project.timeline = Timeline { tracks };
    project
}

#[test]
fn lint_looks_behind_see_through_fills_in_time_linear_in_the_clips() {
    alpha2_scaling_support::assert_linear_shared(
        "lint of see-through fills",
        (crate::MAX_CLIPS - 1) / alpha2_scaling_support::GROWTH.pow(2),
        |count| fills(count, 0.5),
        Project::lint,
    );
}

#[test]
fn lint_looks_behind_opaque_fills_in_time_linear_in_the_clips() {
    assert!(fills(100, 1.0).lint().is_empty(), "no fill covers another");
    alpha2_scaling_support::assert_linear_shared(
        "lint of opaque fills",
        (crate::MAX_CLIPS - 1) / alpha2_scaling_support::GROWTH.pow(2),
        |count| fills(count, 1.0),
        Project::lint,
    );
}

#[test]
fn shifted_reads_are_linted_in_time_linear_in_the_clips() {
    let with_clips = |count: usize| {
        let mut project = fills(count, 0.5);
        project.sources = (0..count)
            .map(|index| {
                MediaSource::new(
                    id(SourceId::new, &format!("s{index}")),
                    format!("{index}.mp4"),
                    MediaKind::Video,
                )
            })
            .collect();
        project.compositions = serde_json::from_value(serde_json::json!([{
            "id": "look",
            "nodes": [
                {"id": "clip", "op": {"type": "clip"}},
                {"id": "late", "op": {"type": "time_offset", "input": "clip", "offset": -4000}},
            ],
            "output": "late",
        }]))
        .expect("a composition");
        let clips = project
            .timeline
            .tracks
            .iter_mut()
            .flat_map(|track| &mut track.clips);
        for (clip, source) in clips.zip(&project.sources) {
            clip.source_id = source.id.clone();
            clip.composition =
                Some(serde_json::from_value(serde_json::json!({"id": "look"})).expect("a use"));
        }
        project
    };
    alpha2_scaling_support::assert_linear_shared(
        "lint of clips through a composition with a time offset",
        500,
        with_clips,
        Project::lint,
    );
}

#[test]
fn caption_animators_are_linted_in_time_linear_in_the_cues() {
    let with_cues = |count: usize| {
        let mut project = project();
        let keyframes: Vec<_> = (0..count)
            .map(|index| {
                serde_json::json!({
                    "time": 40_000 + index, "value": 0, "interpolation": {"type": "hold"}
                })
            })
            .collect();
        let cues: Vec<_> = (0..count)
            .map(|index| {
                serde_json::json!({
                    "timeline_range": {"start": index * 4_004, "end": (index + 1) * 4_004},
                    "text": "cue",
                })
            })
            .collect();
        let mut track = Track::new(id(TrackId::new, "subs"), "Subs", TrackKind::Caption);
        track.captions = serde_json::from_value(serde_json::json!({
            "cues": cues,
            "style": {"animators": [{
                "selector": {
                    "type": "range", "offset": {"mode": "keyframes", "keyframes": keyframes},
                },
                "properties": {"opacity": {"mode": "constant", "value": 0}},
            }]},
        }))
        .expect("captions");
        project.timeline.tracks = vec![track];
        project
    };
    let small = 500;
    assert_eq!(
        with_cues(small)
            .lint()
            .iter()
            .filter(|issue| matches!(issue, crate::LintIssue::UnreachedKeyframe { .. }))
            .count(),
        small - 1
    );
    alpha2_scaling_support::assert_linear_shared(
        "lint of a caption track's animators",
        small,
        with_cues,
        Project::lint,
    );
}
