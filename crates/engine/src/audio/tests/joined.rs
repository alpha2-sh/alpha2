use alpha2_eval::edit::{EditRequest, Target, TimeList, Times, apply};
use alpha2_model::{DataAnchor, LoopMode};

use super::time_curve_pitch::ramp;
use super::time_curves::same_bits;
use super::*;

const LENGTH: i64 = TICKS_PER_SECOND / 2;
const FRAME: i64 = 4_004;
const CUTS: [i64; 3] = [FRAME * 5, FRAME * 6, FRAME * 9];

fn cut(project: &Project, times: &[i64]) -> Project {
    let request = EditRequest::SplitAt {
        times: Times::List(TimeList {
            list: times.iter().copied().map(MediaTime).collect(),
            anchor: Some(DataAnchor::Timeline),
        }),
        target: Target::Track(TrackId::new("a1").expect("id")),
    };
    let (cut, report) = apply(project, &request).expect("a cut");
    assert_eq!(report.skipped.len(), 0);
    assert!(cut.timeline.tracks[0].clips.len() > times.len());
    cut.into_project()
}

fn snapshot(project: &Project) -> EngineProject {
    EngineProject::new(project.clone()).expect("valid project")
}

fn key(time: i64, value: f32) -> Keyframe<f32> {
    Keyframe {
        time: MediaTime(time),
        value,
        interpolation: Interpolation::Linear,
    }
}

fn delay(mix: Animated<f32>) -> AudioEffect {
    AudioEffect::Delay {
        time_ms: 30.0,
        feedback: 0.4.into(),
        mix,
    }
}

fn compressor() -> AudioEffect {
    AudioEffect::Compressor {
        threshold_db: (-20.0).into(),
        ratio: 6.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 3.0.into(),
        attack_ms: 3.0,
        release_ms: 60.0,
        lookahead_ms: 40.0,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: None,
    }
}

fn chains() -> Vec<(&'static str, Vec<AudioEffect>)> {
    let keyed = Animated::Keyframes {
        keyframes: vec![
            key(5_000, 0.0),
            key(18_000, 0.9),
            key(30_000, 0.2),
            key(50_000, 0.7),
        ],
        before: alpha2_model::Extrapolation::Hold,
        after: alpha2_model::Extrapolation::Hold,
    };
    vec![
        ("no effect", Vec::new()),
        ("delay", vec![delay(0.5.into())]),
        (
            "reverb",
            vec![AudioEffect::Reverb {
                room_size: 0.6,
                damping: 0.3,
                mix: 0.5.into(),
            }],
        ),
        ("compressor", vec![compressor()]),
        ("keyed delay", vec![delay(keyed), compressor()]),
    ]
}

fn reads() -> Vec<(&'static str, Clip)> {
    let faster = LENGTH * 5 / 4 + 1;
    let (curve, curve_end) = ramp(0.5, 1.5);
    let mut reads = vec![
        ("plain", mapped_clip(&TimeMap::Forward, LENGTH, LENGTH)),
        ("faster", mapped_clip(&TimeMap::Forward, LENGTH, faster)),
        ("reversed", mapped_clip(&TimeMap::Reverse, LENGTH, faster)),
        ("curve", mapped_clip(&curve, LENGTH, curve_end)),
    ];
    for (name, preserve_pitch, pitch_cents) in [
        ("faster at its pitch", true, 0.0),
        ("reversed at its pitch", true, 0.0),
        ("curve at its pitch", true, 0.0),
        ("faster, shifted", false, 300.0),
        ("curve, shifted", false, 300.0),
    ] {
        let of = name.split([' ', ',']).next();
        let (_, clip) = reads
            .iter()
            .find(|(name, _)| Some(*name) == of)
            .expect("a read above");
        let mut clip = clip.clone();
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.pitch_cents = pitch_cents;
        reads.push((name, clip));
    }
    reads
}

fn assert_same(one: &[f32], other: &[f32], case: &str) {
    let first = one
        .iter()
        .zip(other)
        .position(|(one, other)| one.to_bits() != other.to_bits());
    assert!(
        same_bits(one, other),
        "{case}: differs from sample {first:?}"
    );
}

fn rendered_from(
    snapshot: &EngineProject,
    plane: &Plane,
    start: i64,
    frames: usize,
) -> (Vec<f32>, Vec<AudioNeed>) {
    let mut renderer = AudioRenderer::new(snapshot, 2, 4_096).expect("renderer");
    renderer.set_hold_incomplete_blocks(true);
    let needs = renderer
        .audio_needs(snapshot, start, frames)
        .expect("needs");
    let within = stretched::Within {
        plane,
        needs: needs.clone(),
    };
    let status = renderer
        .render(snapshot, start, frames, &within, TransportState::Playing)
        .expect("render");
    assert_eq!(status.missing_sources, Vec::new());
    (renderer.channel(0)[..frames].to_vec(), needs)
}

fn assert_cuts_are_silent(whole: &Project, times: &[i64], case: &str) {
    let plane = distinct_plane();
    let (cut, whole) = (snapshot(&cut(whole, times)), snapshot(whole));
    let total = RATE as usize * 6 / 10;
    let uncut = render_all(&whole, &plane, total, 480);
    for block in [64, 480, 4_096] {
        let parts = render_all(&cut, &plane, total, block);
        assert_same(&parts, &uncut, &format!("{case} in blocks of {block}"));
    }
    for start in [8_020, 15_500] {
        let (parts, needs) = rendered_from(&cut, &plane, start, 1_500);
        let (uncut, uncut_needs) = rendered_from(&whole, &plane, start, 1_500);
        assert_same(&parts, &uncut, &format!("{case} from {start}"));
        assert_eq!(needs, uncut_needs, "{case} from {start}");
    }
}

fn one_clip(clip: Clip) -> Project {
    project(vec![track("a1", vec![clip])], vec!["tone"])
}

fn off_the_sample_grid(mut project: Project) -> Project {
    project.settings.frame_rate = FrameRate::new(30_000, 1_001).expect("rate");
    project
}

fn assert_cut_sound_is_whole(reads: impl Iterator<Item = (&'static str, Clip)>) {
    for (read, clip) in reads {
        for (chain, effects) in chains() {
            let mut clip = clip.clone();
            clip.audio.effects = effects;
            let whole = off_the_sample_grid(one_clip(clip));
            assert_cuts_are_silent(&whole, &CUTS, &format!("{read}, {chain}"));
        }
    }
}

#[test]
fn the_sound_of_a_cut_clip_is_that_of_the_whole() {
    assert_cut_sound_is_whole(reads().into_iter().filter(|(_, clip)| !pitched(clip)));
}

#[test]
fn the_sound_of_a_cut_clip_at_another_pitch_is_that_of_the_whole() {
    let line = |(_, clip): &(_, Clip)| pitched(clip) && !curved(clip);
    assert_cut_sound_is_whole(reads().into_iter().filter(line));
}

#[test]
fn the_sound_of_a_cut_curve_at_another_pitch_is_that_of_the_whole() {
    let curve = |(_, clip): &(_, Clip)| pitched(clip) && curved(clip);
    assert_cut_sound_is_whole(reads().into_iter().filter(curve));
}

fn pitched(clip: &Clip) -> bool {
    clip.audio.preserve_pitch || clip.audio.pitch_cents != 0.0
}

fn curved(clip: &Clip) -> bool {
    matches!(clip.time_map, TimeMap::Curve { .. })
}

#[test]
fn a_loop_cut_where_it_goes_on_keeps_its_effects_running() {
    let pass = 8_000;
    for (mode, cuts) in [
        (LoopMode::Repeat, vec![pass * 2, pass * 4]),
        (LoopMode::PingPong, vec![pass * 7 / 2]),
    ] {
        for (chain, effects) in chains() {
            let mut clip = mapped_clip(&TimeMap::Loop { mode }, LENGTH, pass);
            clip.audio.effects = effects;
            assert_cuts_are_silent(&one_clip(clip), &cuts, &format!("{mode:?}, {chain}"));
        }
    }
}

#[test]
fn a_clip_cut_many_times_keeps_its_sound() {
    let mut clip = mapped_clip(&TimeMap::Forward, LENGTH, LENGTH * 7 / 9);
    clip.audio.preserve_pitch = true;
    clip.audio.effects = vec![delay(0.5.into()), compressor()];
    let whole = off_the_sample_grid(one_clip(clip));
    let mut parts = whole.clone();
    for at in (1..14).map(|cut| cut * 4_004) {
        parts = cut_once(&parts, at);
    }
    let plane = distinct_plane();
    let total = RATE as usize / 2;
    assert_same(
        &render_all(&snapshot(&parts), &plane, total, 480),
        &render_all(&snapshot(&whole), &plane, total, 480),
        "thirteen cuts",
    );
}

fn cut_once(project: &Project, at: i64) -> Project {
    let request = EditRequest::SplitAt {
        times: Times::List(TimeList {
            list: vec![MediaTime(at)],
            anchor: Some(DataAnchor::Timeline),
        }),
        target: Target::Track(TrackId::new("a1").expect("id")),
    };
    apply(project, &request).expect("a cut").0.into_project()
}

type Change = fn(&mut [Clip]);

#[test]
fn effects_start_anew_where_the_next_clip_does_not_go_on() {
    let mut clip = mapped_clip(&TimeMap::Forward, LENGTH, LENGTH);
    clip.audio.effects = vec![delay(0.5.into()), compressor()];
    let parts = cut(&one_clip(clip), &[32_000]);
    let changes: [(&str, Change); 5] = [
        ("another effect", |clips| {
            clips[0].audio.effects[0] = delay(0.4.into());
        }),
        ("a fade out", |clips| {
            clips[0].audio.fade_out = MediaTime(5_000);
        }),
        ("a fade in", |clips| {
            clips[1].audio.fade_in = MediaTime(5_000);
        }),
        ("a muted part", |clips| clips[0].audio.muted = true),
        ("another channel map", |clips| {
            clips[0].audio.channel_map = Some(alpha2_model::ChannelMap {
                left: vec![alpha2_model::ChannelTerm::new(0)],
                right: Vec::new(),
            });
        }),
    ];
    let plane = distinct_plane();
    let total = RATE as usize / 2;
    let after = 12_800;
    let heard_after =
        |project: &Project| render_all(&snapshot(project), &plane, total, 480)[after..].to_vec();
    let joined = heard_after(&parts);
    for (case, change) in changes {
        let mut edited = parts.clone();
        change(&mut edited.timeline.tracks[0].clips);
        let mut alone = edited.clone();
        alone.timeline.tracks[0].clips.remove(0);
        let heard = heard_after(&edited);
        assert_same(&heard, &heard_after(&alone), case);
        assert!(
            !same_bits(&heard, &joined) || case == "a muted part",
            "{case}"
        );
    }
}

#[test]
fn an_edit_that_parts_two_joined_clips_changes_the_audio_graph() {
    let mut clip = mapped_clip(&TimeMap::Forward, LENGTH, LENGTH);
    clip.audio.effects = vec![delay(0.5.into())];
    let parts = cut(&one_clip(clip), &[32_000]);
    let mut slipped = parts.clone();
    let source = &mut slipped.timeline.tracks[0].clips[1].source_range;
    *source = TimeRange::new(MediaTime(source.start().ticks() - 4_000), MediaTime(56_000))
        .expect("range");
    let mut louder = parts.clone();
    louder.timeline.tracks[0].clips[1].audio.gain = 0.5.into();
    let parts = snapshot(&parts);
    assert!(!parts.has_audio_graph_of(&snapshot(&slipped)));
    assert!(parts.has_audio_graph_of(&snapshot(&louder)));
}
