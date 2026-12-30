//! The media a mix needs: what it names, what it leaves out, and how it follows the time map.

use super::*;

/// Supplies exactly each need's sample range widened by `margin`, with no readahead.
struct Needed {
    windows: Vec<(SourceId, AudioBlock)>,
    length: i64,
}

impl Needed {
    fn new(needs: &[(SourceId, TimeRange)], rate: u32, length: i64, margin: i64) -> Self {
        let windows = needs
            .iter()
            .map(|(source, range)| {
                let start = (sample_floor(range.start().ticks(), rate) - margin).max(0);
                let end = (sample_at_or_after(range.end().ticks(), rate) + margin).min(length);
                #[allow(clippy::cast_precision_loss)]
                let plane: Vec<f32> = (start..end)
                    .map(|sample| sample as f32 / length as f32)
                    .collect();
                (
                    source.clone(),
                    AudioBlock {
                        start_sample: start,
                        sample_rate: rate,
                        speakers: alpha2_media::SpeakerLayout::MONO,
                        channels: vec![plane],
                    },
                )
            })
            .collect();
        Self { windows, length }
    }
}

impl AudioBlockProvider for Needed {
    fn block(
        &self,
        source: &SourceId,
        _stream: Option<u32>,
        start: i64,
        _: usize,
    ) -> Option<AudioSpan<'_>> {
        self.windows.iter().find_map(|(id, block)| {
            (id == source && block.start_sample <= start && start < block.end_sample()).then(|| {
                AudioSpan {
                    block,
                    starts_source: block.start_sample <= 0,
                    ends_source: block.end_sample() >= self.length,
                }
            })
        })
    }
}

#[test]
fn a_retimed_clip_mixes_from_exactly_the_media_its_needs_name() {
    let second = MediaTime::from_seconds(1).ticks();
    for rate in [44_100, 48_000, 96_000] {
        let length = i64::from(rate) * 10;
        let whole = Needed {
            windows: vec![(
                SourceId::new("tone".to_owned()).expect("id"),
                AudioBlock {
                    start_sample: 0,
                    sample_rate: rate,
                    speakers: SpeakerLayout::MONO,
                    #[allow(clippy::cast_precision_loss)]
                    channels: vec![
                        (0..length)
                            .map(|sample| sample as f32 / length as f32)
                            .collect(),
                    ],
                },
            )],
            length,
        };
        for (numerator, denominator) in [(5, 2), (4, 1), (8, 1)] {
            for time_map in [TimeMap::Forward, TimeMap::Reverse] {
                let snapshot = rate_project(
                    rate,
                    vec![mapped_clip(
                        &time_map,
                        second,
                        second * numerator / denominator,
                    )],
                );
                for start in [0, i64::from(rate) / 3 + 17] {
                    let mut renderer = AudioRenderer::new(&snapshot, 2, 1024).expect("renderer");
                    let mut reference = AudioRenderer::new(&snapshot, 2, 1024).expect("renderer");
                    for block in 0..4 {
                        let first = start + block * 1024;
                        let needs: Vec<(SourceId, TimeRange)> = renderer
                            .audio_needs(&snapshot, first, 1024)
                            .expect("needs")
                            .into_iter()
                            .map(|need| (need.source_id, need.source_range))
                            .collect();
                        let supplied = Needed::new(&needs, rate, length, 0);
                        let status = renderer
                            .render(&snapshot, first, 1024, &supplied, TransportState::Playing)
                            .expect("render");
                        assert!(
                            status.is_complete(),
                            "{rate} Hz, {numerator}/{denominator}x {time_map:?}, block at {first}: missing"
                        );
                        reference
                            .render(&snapshot, first, 1024, &whole, TransportState::Playing)
                            .expect("render");
                        assert_eq!(renderer.channel(0)[..1024], reference.channel(0)[..1024]);
                    }
                }
            }
        }
    }
}

#[test]
fn a_curved_clip_mixes_from_exactly_the_media_its_needs_name() {
    for rate in [44_100, 48_000, 96_000] {
        let length = i64::from(rate) * 10;
        let whole = Needed::new(
            &[(
                SourceId::new("tone".to_owned()).expect("id"),
                TimeRange::new(MediaTime(0), MediaTime::from_seconds(10)).expect("range"),
            )],
            rate,
            length,
            0,
        );
        let snapshot = rate_project(rate, vec![time_curves::mixed_clip()]);
        for start in [0, i64::from(rate) / 3 + 17, i64::from(rate) + 5] {
            let mut renderer = AudioRenderer::new(&snapshot, 2, 1024).expect("renderer");
            let mut reference = AudioRenderer::new(&snapshot, 2, 1024).expect("renderer");
            for block in 0..12 {
                let first = start + block * 1024;
                let needs: Vec<(SourceId, TimeRange)> = renderer
                    .audio_needs(&snapshot, first, 1024)
                    .expect("needs")
                    .into_iter()
                    .map(|need| (need.source_id, need.source_range))
                    .collect();
                let supplied = Needed::new(&needs, rate, length, 0);
                let status = renderer
                    .render(&snapshot, first, 1024, &supplied, TransportState::Playing)
                    .expect("render");
                assert!(status.is_complete(), "{rate} Hz, block at {first}: missing");
                reference
                    .render(&snapshot, first, 1024, &whole, TransportState::Playing)
                    .expect("render");
                assert_eq!(
                    renderer.channel(0)[..1024],
                    reference.channel(0)[..1024],
                    "{rate} Hz, block at {first}"
                );
            }
        }
    }
}

#[test]
fn needs_leave_out_tracks_the_mix_does_not_hear() {
    let second = MediaTime::from_seconds(1).ticks();
    let mut muted = track("muted", vec![audio_clip("c1", "music", 0, second)]);
    muted.audio.muted = true;
    let mut soloed = track("soloed", vec![audio_clip("c2", "voice", 0, second)]);
    let unsoloed = track("unsoloed", vec![audio_clip("c3", "room", 0, second)]);
    soloed.audio.solo = true;
    let snapshot = EngineProject::new(project(
        vec![muted, soloed, unsoloed],
        vec!["music", "voice", "room"],
    ))
    .expect("project");
    let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let needs = renderer.audio_needs(&snapshot, 4_800, 512).expect("needs");
    let sources: Vec<&str> = needs.iter().map(|need| need.source_id.as_str()).collect();
    assert_eq!(sources, ["voice"]);
}

#[test]
fn a_seek_needs_each_clip_only_from_where_its_own_stages_settle() {
    let seconds = MediaTime::from_seconds(30).ticks();
    let mut verb = track("verb", vec![audio_clip("c1", "wet", 0, seconds)]);
    verb.audio.effects = vec![alpha2_model::AudioEffect::Reverb {
        room_size: 0.5,
        damping: 0.5,
        mix: 0.5.into(),
    }];
    let dry = track("dry", vec![audio_clip("c2", "dry", 0, seconds)]);
    let mut project = project(vec![verb, dry], vec!["wet", "dry"]);
    project.settings = ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), RATE_LOW)
        .expect("settings");
    let snapshot = EngineProject::new(project).expect("project");
    let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let target = 20 * i64::from(RATE_LOW);
    let history = renderer.required_history_samples();
    assert!(
        history > i64::from(RATE_LOW),
        "the reverb must need a long history"
    );
    let needs = renderer.audio_needs(&snapshot, target, 512).expect("needs");
    let start = |source: &str| {
        needs
            .iter()
            .filter(|need| need.source_id.as_str() == source)
            .map(|need| sample_floor(need.source_range.start().ticks(), RATE_LOW))
            .min()
            .expect("need")
    };
    assert!(start("wet") <= target - history + 1);
    assert!(
        start("dry") >= target - 512,
        "the dry clip is needed from {} though nothing it feeds needs history",
        start("dry")
    );
}

#[test]
fn a_block_ahead_needs_what_it_reads_once_playback_is_there() {
    let half = MediaTime::from_seconds(2).ticks();
    let mut verb = track(
        "verb",
        vec![
            audio_clip("c1", "first", 0, half),
            audio_clip("c2", "second", half, 2 * half),
        ],
    );
    verb.audio.effects = vec![alpha2_model::AudioEffect::Reverb {
        room_size: 0.5,
        damping: 0.5,
        mix: 0.5.into(),
    }];
    let mut project = project(vec![verb], vec!["first", "second"]);
    project.settings = ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), RATE_LOW)
        .expect("settings");
    let snapshot = EngineProject::new(project).expect("project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let target = 2 * i64::from(RATE_LOW) + 512;
    let ahead = renderer
        .audio_needs_ahead(&snapshot, target, 512)
        .expect("needs");
    let sources: Vec<_> = ahead.iter().map(|need| need.source_id.as_str()).collect();
    assert_eq!(
        sources,
        ["second"],
        "the clip before the cut is not read again"
    );
    let whole = TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(2 * half)).expect("range");
    let store = Needed::new(
        &["first", "second"].map(|source| (SourceId::new(source).expect("source"), whole)),
        RATE_LOW,
        4 * i64::from(RATE_LOW),
        0,
    );
    let mut start = 0;
    while start < target {
        let frames = usize::try_from((target - start).min(512)).expect("frames");
        renderer
            .render(&snapshot, start, frames, &store, TransportState::Playing)
            .expect("render");
        start += i64::try_from(frames).expect("frames");
    }
    assert_eq!(
        renderer.audio_needs(&snapshot, target, 512).expect("needs"),
        ahead
    );
}

/// The needs of one 480-sample block at sample 4800, as sample ranges per source.
fn block_needs(project: Project) -> Vec<(String, i64, i64)> {
    let snapshot = EngineProject::new(project).expect("project");
    let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut needs: Vec<_> = renderer
        .audio_needs(&snapshot, 4_800, 480)
        .expect("needs")
        .into_iter()
        .map(|need| {
            (
                need.source_id.as_str().to_owned(),
                sample_floor(need.source_range.start().ticks(), RATE),
                sample_at_or_after(need.source_range.end().ticks(), RATE),
            )
        })
        .collect();
    needs.sort();
    needs
}

#[test]
fn needs_name_the_samples_read_and_skip_clips_not_heard() {
    let second = MediaTime::from_seconds(1).ticks();
    let one = |edit: &dyn Fn(&mut Clip)| {
        let mut clip = audio_clip("c1", "tone", 0, second);
        edit(&mut clip);
        project(vec![track("a1", vec![clip])], vec!["tone"])
    };
    assert_eq!(block_needs(one(&|_| {})), [("tone".into(), 4_800, 5_280)]);
    assert_eq!(block_needs(one(&|clip| clip.audio.muted = true)), []);
    assert_eq!(
        block_needs(one(
            &|clip| clip.audio.gain = Animated::Constant { value: 0.0 }
        )),
        []
    );
}

#[test]
fn needs_follow_the_time_map() {
    let second = MediaTime::from_seconds(1).ticks();
    let mapped = |time_map: &TimeMap, source_end: i64| {
        project(
            vec![track("a1", vec![mapped_clip(time_map, second, source_end)])],
            vec!["tone"],
        )
    };
    // Reversed, sample n reads sample 47999 - n.
    assert_eq!(
        block_needs(mapped(&TimeMap::Reverse, second)),
        [("tone".into(), 42_720, 43_200)]
    );
    assert_eq!(
        block_needs(mapped(
            &TimeMap::Freeze {
                source_time: MediaTime(1_000)
            },
            second
        )),
        []
    );
    let period = second * 105 / 1_000;
    assert_eq!(
        block_needs(mapped(
            &TimeMap::Loop {
                mode: LoopMode::Repeat
            },
            period
        )),
        [("tone".into(), 0, 240), ("tone".into(), 4_800, 5_040)]
    );
    assert_eq!(
        block_needs(mapped(
            &TimeMap::Loop {
                mode: LoopMode::PingPong
            },
            period
        )),
        [("tone".into(), 4_800, 5_040)]
    );
}

#[test]
fn disjoint_intervals_of_one_source_stay_separate_needs() {
    let second = MediaTime::from_seconds(1).ticks();
    let cut = |id: &str, start: i64, end: i64, source: i64, length: i64| {
        let mut clip = audio_clip(id, "tone", start, end);
        clip.source_range =
            TimeRange::new(MediaTime(source), MediaTime(source + length)).expect("range");
        clip
    };
    // Two cuts from far apart in the source meet at sample 5000, inside the block.
    let join = 12_500;
    let tracks = || {
        vec![
            track("a1", vec![cut("c1", 0, join, 0, join)]),
            track(
                "a2",
                vec![cut("c2", join, second, 2 * second, second - join)],
            ),
        ]
    };
    assert_eq!(
        block_needs(project(tracks(), vec!["tone"])),
        [
            ("tone".into(), 4_800, 5_000),
            ("tone".into(), 96_000, 96_280)
        ]
    );
    // A fast clip spanning both merges them into one need.
    let mut bridged = tracks();
    bridged.push(track(
        "a3",
        vec![cut("c3", 12_000, 13_200, 12_000, 229_200)],
    ));
    let needs = block_needs(project(bridged, vec!["tone"]));
    assert_eq!(needs.len(), 1, "{needs:?}");
    assert!(needs[0].1 <= 4_800 && needs[0].2 >= 96_280, "{needs:?}");
}

fn preserved(rate: u32, time_map: &TimeMap, timeline_end: i64, source_end: i64) -> EngineProject {
    let mut clip = mapped_clip(time_map, timeline_end, source_end);
    clip.audio.preserve_pitch = true;
    rate_project(rate, vec![clip])
}

#[test]
fn a_fast_clip_with_its_pitch_kept_needs_seconds_not_minutes() {
    let second = MediaTime::from_seconds(1).ticks();
    let snapshot = preserved(RATE, &TimeMap::Forward, 10 * second, 2_000 * second);
    let renderer = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
    let segment_border = 3 * 64 * 960;
    let needs = renderer
        .audio_needs(&snapshot, segment_border - 512, 1_024)
        .expect("needs");
    let ticks: i64 = needs
        .iter()
        .map(|need| need.source_range.duration().expect("range").ticks())
        .sum();
    assert!(ticks < 30 * second, "{} s", ticks / second);
}

#[test]
fn a_clip_with_its_pitch_kept_needs_one_range_up_to_sixteen_times() {
    let second = MediaTime::from_seconds(1).ticks();
    for speed in [1, 2, 8, 16] {
        let snapshot = preserved(
            RATE,
            &TimeMap::Reverse,
            10 * second,
            10 * speed * second + second / 7,
        );
        let renderer = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
        for start in [0, 91_000, 200_000] {
            let needs = renderer
                .audio_needs(&snapshot, start, 1_024)
                .expect("needs");
            assert_eq!(needs.len(), 1, "{speed}x from {start}");
        }
    }
}

#[test]
fn a_stretched_clip_mixes_from_exactly_the_media_its_needs_name() {
    let second = MediaTime::from_seconds(1).ticks();
    let (ramp, ramp_end) = time_curve_pitch::ramp(0.5, 80.0);
    let snapshots = [5, 68, 160, 800]
        .into_iter()
        .flat_map(|quarter_speeds| {
            [TimeMap::Forward, TimeMap::Reverse].map(|time_map| {
                let source_end = 2 * second * quarter_speeds / 4;
                let name = format!("{quarter_speeds}/4x {time_map:?}");
                (name, preserved(RATE_LOW, &time_map, 2 * second, source_end))
            })
        })
        .chain([(
            "a ramp".to_owned(),
            preserved(RATE_LOW, &ramp, 2 * second, ramp_end),
        )]);
    let length = i64::from(RATE_LOW) * 400;
    let whole = Needed::new(
        &[(
            SourceId::new("tone".to_owned()).expect("id"),
            TimeRange::new(MediaTime(0), MediaTime::from_seconds(400)).expect("range"),
        )],
        RATE_LOW,
        length,
        0,
    );
    for (name, snapshot) in snapshots {
        for start in [0, 4_000, 5_003] {
            let mut renderer = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
            let mut reference = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
            for block in 0..8 {
                let first = start + block * 1_024;
                let needs: Vec<(SourceId, TimeRange)> = renderer
                    .audio_needs(&snapshot, first, 1_024)
                    .expect("needs")
                    .into_iter()
                    .map(|need| (need.source_id, need.source_range))
                    .collect();
                let supplied = Needed::new(&needs, RATE_LOW, length, 0);
                let status = renderer
                    .render(&snapshot, first, 1_024, &supplied, TransportState::Playing)
                    .expect("render");
                assert!(status.is_complete(), "{name}, block at {first}: missing");
                reference
                    .render(&snapshot, first, 1_024, &whole, TransportState::Playing)
                    .expect("render");
                let differ = (0..1_024)
                    .filter(|&at| {
                        renderer.channel(0)[at].to_bits() != reference.channel(0)[at].to_bits()
                    })
                    .count();
                assert_eq!(differ, 0, "{name}, block at {first}");
            }
        }
    }
}

#[test]
fn a_stretched_clip_settles_and_goes_on_with_one_chain_of_media_at_a_time() {
    let second = MediaTime::from_seconds(1).ticks();
    let rate = i64::from(RATE_LOW);
    let whole = Needed::new(
        &[(
            SourceId::new("tone".to_owned()).expect("id"),
            TimeRange::new(MediaTime(0), MediaTime::from_seconds(80)).expect("range"),
        )],
        RATE_LOW,
        rate * 80,
        0,
    );
    let supply = |needs: Vec<AudioNeed>| {
        let ticks: i64 = needs
            .iter()
            .map(|need| need.source_range.duration().expect("range").ticks())
            .sum();
        let needs: Vec<_> = needs
            .into_iter()
            .map(|need| (need.source_id, need.source_range))
            .collect();
        (ticks, Needed::new(&needs, RATE_LOW, rate * 80, 0))
    };
    let (speed, chain_grains, outer_reach) = (8, 72, second / 10);
    let segment = 64 * rate / 50;
    for time_map in [TimeMap::Forward, TimeMap::Reverse] {
        let snapshot = preserved(RATE_LOW, &time_map, 10 * second, speed * 10 * second);
        let chain = speed * chain_grains * second / 50 + outer_reach;
        for start in [0, 5_003, 3 * segment - 100, 3 * segment + 40] {
            let name = format!("{time_map:?} from {start}");
            let mut settled = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
            let mut settling = settled.begin_settling(&snapshot, start).expect("begins");
            while !settling.is_done() {
                let needs = settled.settling_needs(&snapshot, &settling).expect("needs");
                let (ticks, supplied) = supply(needs);
                assert!(ticks <= chain, "{name}: a step needs {ticks}");
                let missing = settled
                    .step_settling(&snapshot, &mut settling, &supplied, TransportState::Playing)
                    .expect("steps");
                assert_eq!(missing, [], "{name}");
            }
            let checkpoint = settled.checkpoint().expect("settled");
            for pass in ["settled", "restored"] {
                let mut cold = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
                for block in 0..30 {
                    let first = start + block * 512;
                    let needs = settled.audio_needs(&snapshot, first, 512).expect("needs");
                    let (ticks, supplied) = supply(needs);
                    assert!(ticks <= chain, "{name}, {pass}: {first} needs {ticks}");
                    let status = settled
                        .render(&snapshot, first, 512, &supplied, TransportState::Playing)
                        .expect("render");
                    assert!(status.is_complete(), "{name}, {pass}: {first} misses media");
                    cold.render(&snapshot, first, 512, &whole, TransportState::Playing)
                        .expect("render");
                    assert!(
                        (0..512)
                            .all(|at| settled.channel(0)[at].to_bits()
                                == cold.channel(0)[at].to_bits()),
                        "{name}, {pass}: {first} differs"
                    );
                }
                assert!(settled.restore(&checkpoint), "{name}");
            }
        }
    }
}

#[test]
fn a_search_without_its_media_is_reported_and_left_to_the_render() {
    let second = MediaTime::from_seconds(1).ticks();
    let snapshot = preserved(RATE_LOW, &TimeMap::Forward, 10 * second, 80 * second);
    let nothing = Needed::new(&[], RATE_LOW, 0, 0);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let mut settling = renderer.begin_settling(&snapshot, 30_000).expect("begins");
    assert!(!settling.is_done());
    let missing = renderer
        .step_settling(&snapshot, &mut settling, &nothing, TransportState::Playing)
        .expect("steps");
    assert_eq!(missing.len(), 1);
    assert!(settling.is_done());
}
