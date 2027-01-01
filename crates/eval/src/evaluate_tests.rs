use alpha2_media::SourceId;
use alpha2_model::{
    Clip, ClipEffect, ClipId, ClipTransition, Easing, MAX_CLIPS_PER_TRACK, MediaKind, MediaSource,
    Project, ProjectId, ProjectSettings, Timeline, Track, TrackId, TrackKind,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use std::collections::BTreeMap;

use crate::{ActiveIndex, evaluate};

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("ordered range")
}

/// One video track per list of clip ranges, with a fade between every two clips that overlap,
/// the later ones listed first.
fn faded(tracks: &[Vec<(i64, i64)>]) -> Project {
    let source = SourceId::new("video").expect("id");
    let tracks = tracks
        .iter()
        .enumerate()
        .map(|(lane, clips)| {
            let mut track = Track::new(
                TrackId::new(format!("t{lane}")).expect("id"),
                "V",
                TrackKind::Video,
            );
            track.clips = clips
                .iter()
                .enumerate()
                .map(|(at, &(start, end))| {
                    Clip::new(
                        ClipId::new(format!("t{lane}c{at}")).expect("id"),
                        source.clone(),
                        range(start, end),
                        range(0, end - start),
                    )
                })
                .collect();
            let mut by_start = track.clips.iter().collect::<Vec<_>>();
            by_start.sort_by_key(|clip| clip.timeline_range.start());
            for (at, from) in by_start.iter().enumerate() {
                for to in &by_start[at + 1..] {
                    let Some(overlap) = from.timeline_range.intersection(to.timeline_range) else {
                        break;
                    };
                    track.transitions.push(ClipTransition {
                        from_clip: from.id.clone(),
                        to_clip: to.id.clone(),
                        timeline_range: overlap,
                        easing: Easing::Linear,
                        effect: ClipEffect {
                            id: "alpha2.transition.fade".into(),
                            version: 1,
                            params: BTreeMap::new(),
                            resources: BTreeMap::new(),
                        },
                    });
                }
            }
            track.transitions.reverse();
            track
        })
        .collect();
    Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new("faded").expect("id"),
        name: "faded".into(),
        audio: alpha2_model::MasterAudio::default(),
        settings: ProjectSettings::new(16, 16, FrameRate::new(24, 1).expect("rate"), 48_000)
            .expect("settings"),
        sources: vec![MediaSource::new(source, "asset://video", MediaKind::Video)],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline { tracks },
    }
}

/// Every transition whose range contains `time`, by start, then track, then place in its list.
fn listed_at(project: &Project, time: MediaTime) -> Vec<(&ClipId, &ClipId)> {
    let mut found = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.transitions)
        .filter(|transition| transition.timeline_range.contains(time))
        .collect::<Vec<_>>();
    found.sort_by_key(|transition| transition.timeline_range.start());
    found
        .into_iter()
        .map(|transition| (&transition.from_clip, &transition.to_clip))
        .collect()
}

fn assert_finds_every_active_transition(tracks: &[Vec<(i64, i64)>]) -> usize {
    let project = faded(tracks);
    let index = ActiveIndex::build(&project).expect("a valid project");
    let end = tracks.iter().flatten().map(|clip| clip.1).max();
    let mut most = 0;
    for ticks in -1..=end.unwrap_or(0) + 1 {
        let time = MediaTime(ticks);
        let frame = evaluate(&project, &index, time).expect("frame");
        let found = frame
            .transitions
            .iter()
            .map(|transition| (transition.from_clip, transition.to_clip))
            .collect::<Vec<_>>();
        assert_eq!(found, listed_at(&project, time), "{tracks:?} at {ticks}");
        most = most.max(found.len());
    }
    most
}

#[test]
fn active_transitions_are_the_ones_whose_range_holds_the_time() {
    for (tracks, most) in [
        (vec![vec![(0, 20), (10, 30)]], 1),
        (vec![vec![(0, 20), (10, 30), (20, 40)]], 1),
        (vec![vec![(0, 30), (10, 40), (20, 50)]], 3),
        (vec![vec![(0, 50), (10, 20), (20, 30), (30, 40)]], 1),
        (vec![vec![(5, 20), (5, 20), (5, 12)]], 3),
        (vec![vec![(0, 40)], vec![(0, 20), (10, 30)]], 1),
        (vec![vec![(0, 20), (10, 30)], vec![(0, 25), (10, 30)]], 2),
        (vec![vec![(0, 10), (10, 20)]], 0),
    ] {
        assert_eq!(
            assert_finds_every_active_transition(&tracks),
            most,
            "{tracks:?}"
        );
    }
}

#[test]
fn active_transitions_are_found_among_any_overlapping_clips() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut below = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        i64::try_from(state % bound).expect("small")
    };
    let mut most = 0;
    for _ in 0..400 {
        let tracks = (0..=below(3))
            .map(|_| {
                (0..below(9))
                    .map(|_| {
                        let start = below(24);
                        (start, start + 1 + below(16))
                    })
                    .collect()
            })
            .collect::<Vec<_>>();
        most = most.max(assert_finds_every_active_transition(&tracks));
    }
    assert!(most > 3, "{most}");
}

#[test]
fn a_frames_transitions_are_found_without_reading_the_ones_before_it() {
    const STEP: i64 = 4_000;
    let chained = |count: usize| {
        let clips = (0..i64::try_from(count).expect("count"))
            .map(|at| (at * STEP, at * STEP + STEP * 3 / 2))
            .collect::<Vec<_>>();
        let project = faded(
            &clips
                .chunks(MAX_CLIPS_PER_TRACK)
                .map(<[_]>::to_vec)
                .collect::<Vec<_>>(),
        );
        let index = ActiveIndex::build(&project).expect("a large valid project");
        let last = MediaTime((i64::try_from(count).expect("count") - 1) * STEP + 1);
        (project, index, last)
    };
    alpha2_scaling_support::assert_growth_below_shared(
        "a frame's transitions",
        1_000,
        3,
        chained,
        |(project, index, last)| {
            let frame = evaluate(project, index, *last).expect("frame");
            assert_eq!(frame.transitions.len(), 1);
            frame.time
        },
    );
}

#[test]
fn overlapping_cues_of_a_track_are_shown_in_rows() {
    use alpha2_model::{CaptionCue, Captions, TextStylePatch, Vec2};

    let mut project = faded(&[]);
    let mut track = Track::new(
        TrackId::new("subs").expect("id"),
        "Subtitles",
        TrackKind::Caption,
    );
    let cue = |start, end, text: &str| {
        CaptionCue::new(range(start, end), alpha2_model::TextContent::from(text))
    };
    let mut captions = Captions {
        cues: vec![
            cue(0, 400, "a"),
            cue(100, 200, "b"),
            CaptionCue {
                speaker: Some("top".into()),
                ..cue(120, 180, "elsewhere")
            },
            cue(300, 500, "c"),
            cue(450, 600, "d"),
        ],
        ..Captions::default()
    };
    captions.styles.insert(
        "top".into(),
        TextStylePatch {
            position: Some(Vec2::new(0.5, 0.1)),
            ..TextStylePatch::default()
        },
    );
    track.captions = Some(captions);
    project.timeline.tracks.push(track);
    let index = ActiveIndex::build(&project).expect("a valid project");
    let shown = |time| {
        evaluate(&project, &index, MediaTime(time))
            .expect("a frame")
            .captions
            .iter()
            .map(|caption| {
                let over = caption
                    .over
                    .iter()
                    .map(|lower| {
                        caption.stack.cues()[*lower as usize]
                            .text
                            .text()
                            .into_owned()
                    })
                    .collect::<String>();
                (caption.text.text().into_owned(), caption.row, over)
            })
            .collect::<Vec<_>>()
    };
    let expected = |shown: &[(&str, usize, &str)]| {
        shown
            .iter()
            .map(|(text, row, over)| ((*text).to_owned(), *row, (*over).to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(shown(50), expected(&[("a", 0, "")]));
    assert_eq!(
        shown(150),
        expected(&[("a", 0, ""), ("b", 1, "a"), ("elsewhere", 0, "")])
    );
    assert_eq!(shown(350), expected(&[("a", 0, ""), ("c", 1, "ad")]));
    assert_eq!(shown(475), expected(&[("c", 1, "ad"), ("d", 0, "")]));
    assert_eq!(shown(550), expected(&[("d", 0, "")]));
    assert_eq!(shown(600), []);
}
