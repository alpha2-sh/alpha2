use super::fixtures::{Digest, Scripted, audio_input, digest_values, fnv1a, video_input};
use super::*;
use alpha2_media::SpeakerLayout;
use alpha2_model::{DataInterpolation, DataInterval, DataKind, DataValues, DataWord, Project};
use alpha2_time::{FrameRate, MediaTime, TimeRange};

fn project() -> Project {
    Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [
                { "id": "v", "kind": "video", "locator": "v.mp4", "has_audio": true },
                { "id": "a", "kind": "audio", "locator": "a.m4a" }
            ],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

fn range(start: i64, end: i64) -> TimeRange {
    TimeRange::new(MediaTime(start), MediaTime(end)).expect("range")
}

fn request(
    descriptor: &Descriptor,
    from: InputFrom,
    range: TimeRange,
    passes: Vec<Pass>,
) -> ExtractRequest {
    ExtractRequest {
        extractor: descriptor.id.clone(),
        version: descriptor.version,
        params: serde_json::Map::new(),
        input: RequestInput {
            from,
            source_id: (from == InputFrom::Source)
                .then(|| alpha2_media::SourceId::new("v").expect("id")),
            range,
            passes,
            size: None,
            frame_rate: None,
            stream: None,
            sample_rate: None,
            channels: None,
            node: None,
            tap: None,
        },
        outputs: descriptor
            .outputs
            .iter()
            .map(|output| {
                (
                    output.name().to_owned(),
                    alpha2_model::DataSetId::new(format!("set-{}", output.name())).expect("id"),
                )
            })
            .collect(),
    }
}

/// A source with frames at `pts`, each 4x2 pixels filled with its index, and audio whose sample
/// `n` of channel `c` is `(n + 1000 c) / 1e6`.
struct Fake {
    pts: Vec<i64>,
    slack: i64,
    start_tolerance: i64,
    asked: Vec<Need>,
}

impl Fake {
    fn new(pts: Vec<i64>) -> Self {
        Self {
            pts,
            slack: 0,
            start_tolerance: 0,
            asked: Vec::new(),
        }
    }

    fn frame_at(&self, index: usize) -> SuppliedFrame {
        let fill = u8::try_from(index % 256).expect("byte");
        SuppliedFrame {
            pts: MediaTime(self.pts[index]),
            shown_from: MediaTime(self.pts[index] - self.slack),
            width: 4,
            height: 2,
            rgba: vec![fill; 4 * 2 * 4],
        }
    }
}

impl Supplier for Fake {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        self.asked.push(need.clone());
        let index = match need {
            Need::SourceFrame {
                from: FrameFrom::Start(time),
                ..
            } => Some(
                self.pts
                    .iter()
                    .rposition(|pts| pts - self.start_tolerance <= time.ticks())
                    .unwrap_or(0),
            ),
            Need::SourceFrame {
                from: FrameFrom::After(pts),
                direction: Direction::Forward,
                ..
            } => self
                .pts
                .iter()
                .position(|candidate| *candidate > pts.ticks()),
            Need::SourceFrame {
                from: FrameFrom::After(pts),
                direction: Direction::Backward,
                ..
            } => self
                .pts
                .iter()
                .rposition(|candidate| *candidate < pts.ticks()),
            Need::TimelineFrame { time, .. } => {
                return Ok(Some(SuppliedFrame {
                    pts: *time,
                    shown_from: *time,
                    width: 2,
                    height: 2,
                    rgba: vec![7; 16],
                }));
            }
            _ => return Err("not a frame".to_owned()),
        };
        Ok(index.map(|index| self.frame_at(index)))
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        self.asked.push(need.clone());
        let (Need::SourceAudio {
            start_sample,
            frames,
            channels,
            ..
        }
        | Need::TimelineAudio {
            start_sample,
            frames,
            channels,
            ..
        }) = need
        else {
            return Err("not audio".to_owned());
        };
        let count = if *channels == AudioChannels::Mono {
            1
        } else {
            2
        };
        let mut samples = Vec::new();
        for channel in 0..count {
            for frame in 0..i64::from(*frames) {
                #[allow(clippy::cast_precision_loss)]
                samples.push(((start_sample + frame + 1_000 * channel) as f32) / 1e6);
            }
        }
        Ok(SuppliedAudio {
            speakers: SpeakerLayout::default_for(usize::try_from(count).expect("count"))
                .expect("a layout"),
            samples,
        })
    }
}

fn digest_times(sets: &[alpha2_model::DataSet]) -> Vec<i64> {
    let DataValues::Scalars(samples) = &sets[0].values else {
        panic!("scalars")
    };
    samples.times.iter().map(|time| time.ticks()).collect()
}

fn progress_seen(session: &mut ExtractSession, fake: &mut Fake) -> Vec<(Stage, usize, u64, u64)> {
    let at = |session: &ExtractSession| {
        let (stage, pass) = session.stage();
        let progress = session.progress()[pass];
        (stage, pass, progress.completed, progress.covered)
    };
    let mut seen = vec![at(session)];
    loop {
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    match fake.frame(&need).expect("frame") {
                        Some(frame) => session.supply_video(frame).expect("supply"),
                        None => session.supply_end().expect("end"),
                    }
                }
                _ => session
                    .supply_audio(fake.audio(&need).expect("audio"))
                    .expect("supply"),
            },
            Step::PassBoundary { .. } | Step::Deliver(_) => seen.push(at(session)),
            Step::Done => {
                seen.push(at(session));
                return seen;
            }
        }
    }
}

fn video_session(from: InputFrom, range: TimeRange, passes: Vec<Pass>) -> ExtractSession {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, from, range, passes),
    )
    .expect("session")
}

const PTS: [i64; 6] = [0, 4_000, 8_000, 12_000, 16_000, 20_000];

#[test]
fn a_forward_pass_delivers_the_frames_shown_inside_the_range() {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(5_000, 16_000), vec![]),
    )
    .expect("session");
    let mut fake = Fake::new(PTS.to_vec());
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    // 4000 is shown at the range start; 16000 is past the end and not delivered.
    assert_eq!(digest_times(&sets), vec![4_000, 8_000, 12_000]);
    assert_eq!(fake.asked.len(), 4);
    let DataValues::Scalars(samples) = &sets[0].values else {
        panic!("scalars")
    };
    let expected = digest_values(fnv1a(vec![1_u8; 32]));
    assert_eq!(samples.values[0..2], [Some(expected[0]), Some(expected[1])]);
    assert_eq!(
        sets[0].anchor,
        alpha2_model::DataAnchor::Source {
            source_id: alpha2_media::SourceId::new("v").expect("id")
        }
    );
    assert_eq!(
        sets[0].made_by.as_ref().map(|made| made.extractor.as_str()),
        Some(fixtures::DIGEST_ID)
    );
}

fn emitted_at_frame_times(
    interpolation: DataInterpolation,
    slack: i64,
    pts: &[i64],
    between: &[i64],
) -> Vec<i64> {
    let sample = |time: i64| Emit::Sample {
        output: "track".into(),
        time: MediaTime(time),
        values: vec![Some(0.5)],
    };
    let mut scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        vec![OutputSpec::Data(DataOutputSpec {
            name: "track".into(),
            kind: DataKind::Scalars,
            channels: vec!["a".into()],
            interpolation: Some(interpolation),
            suggest: None,
            label: None,
            description: None,
        })],
        vec![],
        {
            let mut times = [pts, between].concat();
            times.sort_unstable();
            times.into_iter().map(sample).collect()
        },
    );
    let descriptor = scripted.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 20_001), vec![]),
    )
    .expect("session");
    let mut fake = Fake::new(pts.to_vec());
    fake.slack = slack;
    digest_times(&drive(session, &mut scripted, &mut fake).expect("run"))
}

#[test]
fn a_hold_sample_starts_when_its_frame_is_shown() {
    assert_eq!(
        emitted_at_frame_times(DataInterpolation::Hold, 61, &PTS, &[6_000]),
        [0, 3_939, 6_000, 7_939, 11_939, 15_939, 19_939]
    );
}

#[test]
fn a_linear_sample_keeps_the_frame_time() {
    assert_eq!(
        emitted_at_frame_times(DataInterpolation::Linear, 61, &PTS, &[]),
        PTS
    );
}

#[test]
fn hold_samples_closer_than_the_tolerance_stay_in_order() {
    assert_eq!(
        emitted_at_frame_times(
            DataInterpolation::Hold,
            61,
            &[0, 10, 20, 4_000, 4_030, 4_031],
            &[3_990]
        ),
        [0, 1, 2, 3_990, 3_991, 3_992, 3_993]
    );
}

#[test]
fn a_frame_shown_only_after_its_own_time_is_refused() {
    let mut session = video_session(InputFrom::Source, range(0, 16_000), vec![]);
    assert!(matches!(session.next(), Step::PassBoundary { .. }));
    let Step::Need(need) = session.next() else {
        panic!("a need")
    };
    let mut fake = Fake::new(PTS.to_vec());
    fake.slack = -1;
    let frame = fake.frame(&need).expect("supplies").expect("a frame");
    assert!(matches!(
        session.supply_video(frame),
        Err(SessionError::UnexpectedSupply(_))
    ));
}

#[test]
fn a_backward_pass_delivers_the_same_frames_reversed() {
    let digest = Digest::new(video_input(VideoFormat::Luma8, 960));
    let descriptor = digest.describe().clone();
    let passes = vec![Pass {
        start: MediaTime(15_999),
        direction: Direction::Backward,
    }];
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(5_000, 16_000), passes),
    )
    .expect("session");
    let mut fake = Fake::new(PTS.to_vec());
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![4_000, 8_000, 12_000]);
    let order = fake
        .asked
        .iter()
        .map(|need| match need {
            Need::SourceFrame { from, .. } => *from,
            _ => panic!("frames"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        vec![
            FrameFrom::Start(MediaTime(15_999)),
            FrameFrom::After(MediaTime(12_000)),
            FrameFrom::After(MediaTime(8_000))
        ]
    );
}

fn backward_from(start: i64) -> Vec<Pass> {
    vec![Pass {
        start: MediaTime(start),
        direction: Direction::Backward,
    }]
}

fn tolerant(pts: Vec<i64>) -> Fake {
    Fake {
        start_tolerance: 5,
        ..Fake::new(pts)
    }
}

fn delivered_in_order(session: &mut ExtractSession, fake: &mut Fake) -> Vec<i64> {
    let mut times = Vec::new();
    loop {
        match session.next() {
            Step::Need(need) => match fake.frame(&need).expect("frame") {
                Some(frame) => session.supply_video(frame).expect("supply"),
                None => session.supply_end().expect("end"),
            },
            Step::Deliver(Delivery::Video(frame)) => times.push(frame.time.ticks()),
            Step::Deliver(Delivery::Audio(_)) => panic!("audio from a video input"),
            Step::PassBoundary { .. } => {}
            Step::Done => return times,
        }
    }
}

#[test]
fn a_backward_pass_starts_with_the_last_frame_before_the_range_end() {
    let thirty = (0..60).map(|frame| frame * 4_000).collect::<Vec<_>>();
    let inside = (0..30).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    for start in [119_999, 119_996, 119_900] {
        let mut session = video_session(InputFrom::Source, range(0, 120_000), backward_from(start));
        let times = delivered_in_order(&mut session, &mut tolerant(thirty.clone()));
        assert_eq!(times, inside, "from {start}");
        assert_eq!(session.progress()[0].completed, 30);
    }
    let mut session = video_session(InputFrom::Source, range(0, 120_000), vec![]);
    let forward = delivered_in_order(&mut session, &mut tolerant(thirty));
    assert!(forward.iter().eq(inside.iter().rev()));
}

#[test]
fn a_backward_pass_with_no_frame_before_the_range_end_delivers_nothing() {
    for rate in [None, Some((5, 1))] {
        let mut fake = tolerant(vec![130_000, 134_000]);
        let passes = backward_from(119_999);
        let mut session = match rate {
            None => video_session(InputFrom::Source, range(0, 120_000), passes),
            Some(rate) => gridded(range(0, 120_000), passes, rate).1,
        };
        assert_eq!(delivered_in_order(&mut session, &mut fake), [] as [i64; 0]);
        assert_eq!(fake.asked.len(), 2, "{rate:?}");
    }
}

#[test]
fn a_value_at_the_range_end_is_refused_in_a_backward_pass() {
    let mut session = video_session(InputFrom::Source, range(0, 120_000), backward_from(119_999));
    let mut fake = tolerant((0..60).map(|frame| frame * 4_000).collect());
    while !matches!(session.next(), Step::Deliver(_)) {
        if let Step::Need(need) = session.next() {
            let frame = fake.frame(&need).expect("frame").expect("a frame");
            session.supply_video(frame).expect("supply");
        }
    }
    let refused = session.emit(&[Emit::Sample {
        output: "digest".into(),
        time: MediaTime(120_000),
        values: vec![Some(0.5), Some(0.5)],
    }]);
    let Err(SessionError::InvalidEmit { reason, .. }) = refused else {
        panic!("{refused:?}")
    };
    assert_eq!(reason, "the time is outside the range");
}

#[test]
fn a_backward_grid_pass_goes_on_before_a_frame_at_the_range_end() {
    let pts = (0..40).map(|frame| 3 + frame * 4_000).collect::<Vec<_>>();
    let (_, mut session) = gridded(range(0, 96_002), backward_from(96_001), (5, 1));
    assert_eq!(
        delivered_in_order(&mut session, &mut tolerant(pts.clone())),
        [72_003, 48_003, 24_003, 3]
    );
    let (_, mut session) = gridded(range(0, 96_002), vec![], (5, 1));
    assert_eq!(
        delivered_in_order(&mut session, &mut tolerant(pts)),
        [3, 24_003, 48_003, 72_003]
    );
}

#[test]
fn luma8_is_bt709_of_the_rgb() {
    assert_eq!(
        luma8_from_rgba8(&[255, 255, 255, 0, 255, 0, 0, 255, 0, 0, 255, 255]),
        vec![255, 54, 18]
    );
}

#[test]
fn the_delivered_size_rounds_half_up_and_never_upscales() {
    assert_eq!(delivered_size((1920, 1080), 960), (960, 540));
    assert_eq!(delivered_size((1080, 1920), 960), (540, 960));
    assert_eq!(delivered_size((1001, 3), 100), (100, 1));
    assert_eq!(delivered_size((640, 360), 960), (640, 360));
    assert_eq!(delivered_size((3, 1001), 2), (1, 2));
}

#[test]
fn two_passes_from_a_seed_meet_without_repeating_it() {
    let outputs = vec![OutputSpec::Data(DataOutputSpec {
        name: "track".into(),
        kind: DataKind::Points,
        channels: vec!["a".into()],
        interpolation: None,
        suggest: None,
        label: None,
        description: None,
    })];
    let sample = |time: i64| Emit::Sample {
        output: "track".into(),
        time: MediaTime(time),
        values: vec![Some(0.5), Some(0.5)],
    };
    // Forward from 8000 delivers 8000, 12000, 16000; backward delivers 8000 again, then 4000, 0.
    let per_delivery = vec![
        vec![sample(8_000)],
        vec![sample(12_000)],
        vec![sample(16_000)],
        vec![],
        vec![sample(4_000)],
        vec![sample(0)],
    ];
    let mut scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        outputs,
        per_delivery,
        vec![],
    );
    let descriptor = scripted.describe().clone();
    let passes = vec![
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Forward,
        },
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Backward,
        },
    ];
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 20_000), passes),
    )
    .expect("session");
    let sets = drive(session, &mut scripted, &mut Fake::new(PTS.to_vec())).expect("run");
    let DataValues::Points(samples) = &sets[0].values else {
        panic!("points")
    };
    assert_eq!(
        samples
            .times
            .iter()
            .map(|time| time.ticks())
            .collect::<Vec<_>>(),
        vec![0, 4_000, 8_000, 12_000, 16_000]
    );
}

#[test]
fn a_time_emitted_twice_is_refused_at_finish() {
    let outputs = vec![OutputSpec::Data(DataOutputSpec {
        name: "track".into(),
        kind: DataKind::Scalars,
        channels: vec!["a".into()],
        interpolation: None,
        suggest: None,
        label: None,
        description: None,
    })];
    let sample = |time: i64| Emit::Sample {
        output: "track".into(),
        time: MediaTime(time),
        values: vec![Some(0.5)],
    };
    let mut scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        outputs,
        vec![vec![sample(8_000)], vec![], vec![], vec![sample(8_000)]],
        vec![],
    );
    let descriptor = scripted.describe().clone();
    let passes = vec![
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Forward,
        },
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Backward,
        },
    ];
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 16_000), passes),
    )
    .expect("session");
    let result = drive(session, &mut scripted, &mut Fake::new(PTS.to_vec()));
    assert!(
        matches!(
            result,
            Err(DriveError::Session(SessionError::InvalidResult(_)))
        ),
        "{result:?}"
    );
}

#[test]
fn supply_end_mid_range_ends_the_pass() {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 100_000), vec![]),
    )
    .expect("session");
    let sets = drive(session, &mut digest.clone(), &mut Fake::new(vec![0, 4_000])).expect("run");
    assert_eq!(digest_times(&sets), vec![0, 4_000]);
}

fn emit_error(emits: Vec<Emit>, outputs: Vec<OutputSpec>) -> SessionError {
    let mut scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        outputs,
        vec![emits],
        vec![],
    );
    let descriptor = scripted.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(4_000, 16_000), vec![]),
    )
    .expect("session");
    match drive(session, &mut scripted, &mut Fake::new(PTS.to_vec())) {
        Err(DriveError::Session(error)) => error,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn scalar_output() -> Vec<OutputSpec> {
    vec![OutputSpec::Data(DataOutputSpec {
        name: "s".into(),
        kind: DataKind::Scalars,
        channels: vec!["a".into()],
        interpolation: None,
        suggest: None,
        label: None,
        description: None,
    })]
}

#[test]
fn emits_that_break_a_rule_are_refused() {
    let sample = |output: &str, time: i64, values: Vec<Option<f32>>| Emit::Sample {
        output: output.into(),
        time: MediaTime(time),
        values,
    };
    let cases = [
        vec![sample("nope", 4_000, vec![Some(1.0)])],
        vec![sample("s", 4_000, vec![Some(1.0), Some(2.0)])],
        vec![sample("s", 4_000, vec![Some(f32::NAN)])],
        vec![sample("s", 4_000, vec![Some(2e9)])],
        vec![sample("s", 2_000, vec![Some(1.0)])],
        vec![sample("s", 8_000, vec![Some(1.0)])],
        vec![
            sample("s", 4_000, vec![Some(1.0)]),
            sample("s", 4_000, vec![Some(1.0)]),
        ],
        vec![Emit::Word {
            output: "s".into(),
            word: DataWord {
                start: MediaTime(4_000),
                end: MediaTime(4_001),
                text: "a".into(),
                speaker: None,
            },
        }],
    ];
    for emits in cases {
        let error = emit_error(emits.clone(), scalar_output());
        assert!(
            matches!(error, SessionError::InvalidEmit { .. }),
            "{emits:?}: {error:?}"
        );
    }
}

#[test]
fn words_and_intervals_follow_their_rules() {
    let outputs = vec![
        OutputSpec::Data(DataOutputSpec {
            name: "w".into(),
            kind: DataKind::Words,
            channels: vec![],
            interpolation: None,
            suggest: None,
            label: None,
            description: None,
        }),
        OutputSpec::Data(DataOutputSpec {
            name: "i".into(),
            kind: DataKind::Intervals,
            channels: vec![],
            interpolation: None,
            suggest: None,
            label: None,
            description: None,
        }),
    ];
    let word = |start, end, text: &str| Emit::Word {
        output: "w".into(),
        word: DataWord {
            start: MediaTime(start),
            end: MediaTime(end),
            text: text.into(),
            speaker: None,
        },
    };
    let spoken = |speaker: &str| Emit::Word {
        output: "w".into(),
        word: DataWord {
            start: MediaTime(4_000),
            end: MediaTime(4_001),
            text: "a".into(),
            speaker: Some(speaker.into()),
        },
    };
    let interval = |start, end| Emit::Interval {
        output: "i".into(),
        interval: DataInterval {
            start: MediaTime(start),
            end: MediaTime(end),
            label: None,
            score: Some(0.5),
        },
    };
    for bad in [
        vec![word(4_000, 4_000, "a")],
        vec![word(4_000, 4_001, "")],
        vec![spoken("")],
        vec![spoken(
            &"s".repeat(alpha2_model::MAX_CAPTION_NAME_BYTES + 1),
        )],
        vec![interval(4_001, 4_000)],
        vec![interval(3_000, 4_000)],
    ] {
        assert!(matches!(
            emit_error(bad, outputs.clone()),
            SessionError::InvalidEmit { .. }
        ));
    }
    // From the end, whole-range work may place items anywhere in the range.
    let mut scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        outputs,
        vec![],
        vec![
            interval(5_000, 15_000),
            word(4_000, 4_500, "hi"),
            interval(4_000, 4_000),
        ],
    );
    let descriptor = scripted.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(4_000, 16_000), vec![]),
    )
    .expect("session");
    let sets = drive(session, &mut scripted, &mut Fake::new(PTS.to_vec())).expect("run");
    let intervals = sets.iter().find_map(|set| match &set.values {
        DataValues::Intervals(items) => Some(items.clone()),
        _ => None,
    });
    assert_eq!(
        intervals
            .expect("intervals")
            .iter()
            .map(|item| item.start.ticks())
            .collect::<Vec<_>>(),
        vec![4_000, 5_000]
    );
}

/// A session over `outputs` that names only `requested`, driven to [`Step::Done`] without emits.
fn session_at_done(outputs: Vec<OutputSpec>, requested: &[&str]) -> ExtractSession {
    let scripted = Scripted::new(
        video_input(VideoFormat::Rgba8, 960),
        outputs,
        vec![],
        vec![],
    );
    let descriptor = scripted.describe().clone();
    let mut read = request(&descriptor, InputFrom::Source, range(4_000, 16_000), vec![]);
    read.outputs
        .retain(|name, _| requested.contains(&name.as_str()));
    let mut session = ExtractSession::new(&project(), &descriptor, read).expect("session");
    let mut fake = Fake::new(PTS.to_vec());
    loop {
        match session.next() {
            Step::Need(need) => match fake.frame(&need).expect("frame") {
                Some(frame) => session.supply_video(frame).expect("supply"),
                None => session.supply_end().expect("end"),
            },
            Step::Deliver(_) | Step::PassBoundary { .. } => {}
            Step::Done => return session,
        }
    }
}

#[test]
fn data_sets_come_sorted_by_output_name() {
    let output = |name: &str, kind| {
        OutputSpec::Data(DataOutputSpec {
            name: name.into(),
            kind,
            channels: vec![],
            interpolation: None,
            suggest: None,
            label: None,
            description: None,
        })
    };
    let outputs = vec![
        output("w", DataKind::Words),
        output("i", DataKind::Intervals),
    ];
    let sets = session_at_done(outputs, &["w", "i"])
        .finish()
        .expect("data sets");
    let kinds: Vec<_> = sets.iter().map(|set| set.values.kind()).collect();
    assert_eq!(kinds, [DataKind::Intervals, DataKind::Words]);
}

fn refused_at(result: Result<(), SessionError>) -> usize {
    match result {
        Err(SessionError::InvalidEmit { index, reason }) => {
            assert!(reason.contains("would hold more than"), "{reason}");
            index
        }
        other => panic!("expected a refusal at a data limit, got {other:?}"),
    }
}

#[test]
fn an_emit_past_a_data_limit_is_refused_when_it_is_emitted() {
    let output = |name: &str, kind: DataKind, channels: usize| {
        OutputSpec::Data(DataOutputSpec {
            name: name.into(),
            kind,
            channels: (0..channels).map(|channel| format!("c{channel}")).collect(),
            interpolation: None,
            suggest: None,
            label: None,
            description: None,
        })
    };
    let interval = |name: &str, score: f32| Emit::Interval {
        output: name.into(),
        interval: DataInterval {
            start: MediaTime(4_000),
            end: MediaTime(4_000),
            label: None,
            score: Some(score),
        },
    };
    let sample = |width: usize| Emit::Sample {
        output: "s".into(),
        time: MediaTime(4_000),
        values: vec![Some(0.5); width],
    };
    let intervals = vec![output("i", DataKind::Intervals, 0)];

    let mut session = session_at_done(intervals.clone(), &["i"]);
    assert_eq!(
        refused_at(session.emit(&vec![interval("i", 0.5); 200_001])),
        200_000
    );
    let mut session = session_at_done(intervals, &["i"]);
    session
        .emit(&vec![interval("i", 0.5); 100_000])
        .expect("inside the limit");
    assert_eq!(
        refused_at(session.emit(&vec![interval("i", 0.5); 100_001])),
        100_000
    );

    let mut session = session_at_done(vec![output("s", DataKind::Scalars, 1)], &["s"]);
    let batch = vec![sample(1); 100_000];
    for _ in 0..40 {
        session.emit(&batch).expect("inside the limit");
    }
    assert_eq!(refused_at(session.emit(&batch[..1])), 0);
    let mut session = session_at_done(vec![output("s", DataKind::Scalars, 64)], &["s"]);
    assert_eq!(refused_at(session.emit(&vec![sample(64); 62_501])), 62_500);

    // An output the request does not name is checked, then neither kept nor counted.
    let both = vec![
        output("i", DataKind::Intervals, 0),
        output("j", DataKind::Intervals, 0),
    ];
    let mut session = session_at_done(both.clone(), &["i"]);
    assert!(matches!(
        session.emit(&[interval("j", f32::NAN)]),
        Err(SessionError::InvalidEmit { index: 0, .. })
    ));
    let mut batch = vec![interval("i", 0.5); 200_000];
    batch.push(interval("j", 0.25));
    session
        .emit(&batch)
        .expect("the unnamed output does not count");
    let sets = session.finish().expect("finish");
    assert_eq!(sets.len(), 1);
    assert!(matches!(&sets[0].values, DataValues::Intervals(items) if items.len() == 200_000));
}

#[test]
fn audio_blocks_are_a_function_of_range_passes_and_block_size() {
    let digest = Digest::new(audio_input(64));
    let descriptor = digest.describe().clone();
    // 48 kHz: 2.5 ticks a sample. 1001..11001 ticks hold samples 401..4401 (4000 samples).
    let passes = vec![
        Pass {
            start: MediaTime(6_001),
            direction: Direction::Forward,
        },
        Pass {
            start: MediaTime(6_001),
            direction: Direction::Backward,
        },
    ];
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(1_001, 11_001), passes),
    )
    .expect("session");
    let mut fake = Fake::new(vec![]);
    drive(session, &mut digest.clone(), &mut fake).expect("run");
    let blocks = fake
        .asked
        .iter()
        .map(|need| match need {
            Need::SourceAudio {
                start_sample,
                frames,
                ..
            } => (*start_sample, *frames),
            _ => panic!("audio"),
        })
        .collect::<Vec<_>>();
    // Forward from sample 2401 to 4401 in 64s, the last shortened; backward from 2401 to 401.
    let forward = blocks
        .iter()
        .take_while(|(start, _)| *start >= 2_401)
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(forward.first(), Some(&(2_401, 64)));
    assert_eq!(forward.last(), Some(&(4_385, 16)));
    assert_eq!(
        forward
            .iter()
            .map(|(_, frames)| u64::from(*frames))
            .sum::<u64>(),
        2_000
    );
    let backward = &blocks[forward.len()..];
    assert_eq!(backward.first(), Some(&(2_337, 64)));
    assert_eq!(backward.last(), Some(&(401, 16)));
    assert_eq!(
        backward
            .iter()
            .map(|(_, frames)| u64::from(*frames))
            .sum::<u64>(),
        2_000
    );
}

#[test]
fn a_forward_frame_pass_covers_its_span_by_the_frames_it_delivers() {
    use Stage::{Begin as B, End as E, Pass as P};
    let mut session = video_session(InputFrom::Source, range(5_000, 16_000), vec![]);
    assert_eq!(session.progress()[0].span, 11_000);
    let seen = progress_seen(&mut session, &mut Fake::new(PTS.to_vec()));
    assert_eq!(
        seen,
        vec![
            (B, 0, 0, 0),
            (P, 0, 0, 0),
            (P, 0, 1, 0),
            (P, 0, 2, 3_000),
            (P, 0, 3, 7_000),
            (E, 0, 3, 11_000)
        ]
    );
}

#[test]
fn a_backward_frame_pass_covers_its_span_down_to_the_range_start() {
    use Stage::{Begin as B, End as E, Pass as P};
    let passes = vec![Pass {
        start: MediaTime(15_999),
        direction: Direction::Backward,
    }];
    let mut session = video_session(InputFrom::Source, range(5_000, 16_000), passes);
    assert_eq!(session.progress()[0].span, 10_999);
    let seen = progress_seen(&mut session, &mut Fake::new(PTS.to_vec()));
    assert_eq!(
        seen,
        vec![
            (B, 0, 0, 0),
            (P, 0, 0, 0),
            (P, 0, 1, 3_999),
            (P, 0, 2, 7_999),
            (P, 0, 3, 10_999),
            (E, 0, 3, 10_999)
        ]
    );
}

#[test]
fn each_pass_has_its_own_span_and_an_ended_pass_covers_all_of_it() {
    use Stage::{Begin as B, End as E, Pass as P};
    let passes = vec![
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Forward,
        },
        Pass {
            start: MediaTime(8_000),
            direction: Direction::Backward,
        },
    ];
    let mut session = video_session(InputFrom::Source, range(0, 20_000), passes);
    let seen = progress_seen(&mut session, &mut Fake::new(PTS.to_vec()));
    assert_eq!(
        seen,
        vec![
            (B, 0, 0, 0),
            (P, 0, 0, 0),
            (P, 0, 1, 0),
            (P, 0, 2, 4_000),
            (P, 0, 3, 8_000),
            (P, 1, 0, 0),
            (P, 1, 1, 0),
            (P, 1, 2, 4_000),
            (P, 1, 3, 8_000),
            (E, 1, 3, 8_000)
        ]
    );
    let progress = session.progress();
    assert_eq!((progress[0].covered, progress[0].span), (12_000, 12_000));
    assert_eq!((progress[1].covered, progress[1].span), (8_000, 8_000));
}

#[test]
fn audio_passes_cover_their_span_by_block_edges() {
    let digest = Digest::new(audio_input(64));
    let descriptor = digest.describe().clone();
    let passes = vec![
        Pass {
            start: MediaTime(6_001),
            direction: Direction::Forward,
        },
        Pass {
            start: MediaTime(6_001),
            direction: Direction::Backward,
        },
    ];
    let mut session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(1_001, 11_001), passes),
    )
    .expect("session");
    let progress = session.progress();
    assert_eq!(
        (
            progress[0].span,
            progress[0].total,
            progress[1].span,
            progress[1].total
        ),
        (5_000, Some(32), 5_000, Some(32))
    );
    let seen = progress_seen(&mut session, &mut Fake::new(vec![]));
    let delivered = |pass: usize| {
        seen.iter()
            .filter(|(stage, at, completed, _)| {
                *stage == Stage::Pass && *at == pass && *completed > 0
            })
            .map(|(_, _, _, covered)| *covered)
            .collect::<Vec<_>>()
    };
    for pass in 0..2 {
        assert!(delivered(pass).is_sorted(), "pass {pass} went back");
    }
    let forward = delivered(0);
    assert_eq!((forward[0], forward[31]), (162, 5_000));
    let backward = delivered(1);
    assert_eq!((backward[0], backward[31]), (159, 4_999));
    assert_eq!(seen.last(), Some(&(Stage::End, 1, 32, 5_000)));
}

fn samples_read(
    rate: u32,
    duration: Option<i64>,
    read: TimeRange,
    direction: Direction,
) -> (i64, i64) {
    let digest = Digest::new(audio_input(64));
    let descriptor = digest.describe().clone();
    let mut project = project();
    project.sources[1].fingerprint = duration.map(|duration| alpha2_model::MediaFingerprint {
        duration_ticks: Some(MediaTime(duration)),
        ..alpha2_model::MediaFingerprint::default()
    });
    let passes = vec![Pass {
        start: match direction {
            Direction::Forward => read.start(),
            Direction::Backward => MediaTime(read.end().ticks() - 1),
        },
        direction,
    }];
    let mut request = request(&descriptor, InputFrom::Source, read, passes);
    request.input.source_id = Some(alpha2_media::SourceId::new("a").expect("id"));
    request.input.sample_rate = Some(rate);
    let mut session = ExtractSession::new(&project, &descriptor, request).expect("session");
    let mut fake = Fake::new(vec![]);
    let (mut first, mut last) = (i64::MAX, 0);
    loop {
        match session.next() {
            Step::Need(need) => session
                .supply_audio(fake.audio(&need).expect("audio"))
                .expect("supply"),
            Step::Deliver(Delivery::Audio(block)) => {
                first = first.min(block.start_sample);
                last = last.max(block.start_sample + i64::from(block.frames));
            }
            Step::Deliver(Delivery::Video(_)) => panic!("video from an audio input"),
            Step::PassBoundary { .. } => {}
            Step::Done => return (first, last),
        }
    }
}

const DAMAGED: [f32; 6] = [
    0.5,
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    -1_001.0,
    0.5,
];
const SILENCED: [f32; 6] = [0.5, 0.0, 0.0, 0.0, 0.0, 0.5];

#[test]
fn damaged_samples_reach_an_extractor_as_silence() {
    for (layout, samples, expected) in [
        (SpeakerLayout::MONO, DAMAGED.to_vec(), SILENCED.to_vec()),
        (
            SpeakerLayout::STEREO,
            [DAMAGED, [0.25; 6]].concat(),
            [SILENCED, [0.25; 6]].concat(),
        ),
    ] {
        let digest = Digest::new(audio_input(64));
        let descriptor = digest.describe().clone();
        let mut request = request(&descriptor, InputFrom::Source, range(0, 14), vec![]);
        request.input.channels = Some(if layout == SpeakerLayout::MONO {
            AudioChannels::Mono
        } else {
            AudioChannels::Source
        });
        let mut session = ExtractSession::new(&project(), &descriptor, request).expect("session");
        assert!(matches!(session.next(), Step::PassBoundary { .. }));
        assert!(matches!(
            session.next(),
            Step::Need(Need::SourceAudio { frames: 6, .. })
        ));
        session
            .supply_audio(SuppliedAudio {
                speakers: layout,
                samples,
            })
            .expect("supply");
        let Step::Deliver(Delivery::Audio(block)) = session.next() else {
            panic!("a block")
        };
        assert_eq!(block.samples, expected);
    }
}

#[test]
fn a_damaged_sample_leaves_the_other_channels_in_a_mono_mix() {
    let mixed = |planes: [[f32; 6]; 2]| {
        mono_downmix(
            SpeakerLayout::STEREO.speakers(),
            &planes.map(|plane| plane.to_vec()),
        )
        .expect("a mix")
    };
    assert_eq!(mixed([DAMAGED, [0.25; 6]]), mixed([SILENCED, [0.25; 6]]));
}

#[test]
fn a_read_to_the_end_of_a_source_ends_with_its_last_sample() {
    for (rate, samples) in [
        (48_000, 4_801),
        (44_100, 4_411),
        (96_000, 4_803),
        (44_100, 4_412),
        (44_100, 4_413),
        (11_025, 1_001),
        (96_000, 4_801),
        (48_000, 48_000),
    ] {
        let ticks_times_rate = samples * 120_000;
        let duration = (2 * ticks_times_rate + i64::from(rate)).div_euclid(2 * i64::from(rate));
        let read = |duration: Option<i64>, end: i64| {
            samples_read(rate, duration, range(0, end), Direction::Forward)
        };
        assert_eq!(
            read(Some(duration), duration),
            (0, samples),
            "{samples} at {rate}"
        );
        for (recorded, end) in [
            (None, duration),
            (Some(duration + 1), duration),
            (Some(duration), duration - 1),
        ] {
            let ceil = (end * i64::from(rate) + 119_999).div_euclid(120_000);
            assert_eq!(read(recorded, end), (0, ceil), "{recorded:?} {end}");
        }
    }
}

#[test]
fn a_backward_read_from_the_end_of_a_source_starts_with_its_last_sample() {
    let read = range(6_000, 12_003);
    assert_eq!(
        samples_read(48_000, Some(12_003), read, Direction::Backward),
        (2_400, 4_801)
    );
}

#[test]
fn timeline_frames_cover_their_span_by_frame_times() {
    let mut session = video_session(InputFrom::Timeline, range(1, 20_000), vec![]);
    assert_eq!(
        (session.progress()[0].span, session.progress()[0].total),
        (19_999, Some(4))
    );
    let seen = progress_seen(&mut session, &mut Fake::new(vec![]));
    assert_eq!(
        seen.iter()
            .map(|(.., covered)| *covered)
            .collect::<Vec<_>>(),
        vec![0, 0, 3_999, 7_999, 11_999, 15_999, 19_999]
    );
    assert_eq!(seen.last(), Some(&(Stage::End, 0, 4, 19_999)));
}

#[test]
fn a_backward_pass_from_the_range_start_has_no_span() {
    use Stage::{Begin as B, End as E, Pass as P};
    let passes = vec![Pass {
        start: MediaTime(4_000),
        direction: Direction::Backward,
    }];
    let mut session = video_session(InputFrom::Source, range(4_000, 16_000), passes);
    assert_eq!(session.progress()[0].span, 0);
    let seen = progress_seen(&mut session, &mut Fake::new(PTS.to_vec()));
    assert_eq!(
        seen,
        vec![(B, 0, 0, 0), (P, 0, 0, 0), (P, 0, 1, 0), (E, 0, 1, 0)]
    );
}

#[test]
fn progress_counts_deliveries_and_cancel_is_not_calling_next() {
    let digest = Digest::new(audio_input(1024));
    let descriptor = digest.describe().clone();
    let mut session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 120_000), vec![]),
    )
    .expect("session");
    assert_eq!(
        session.progress(),
        &[PassProgress {
            completed: 0,
            total: Some(47),
            span: 120_000,
            covered: 0,
        }]
    );
    let mut fake = Fake::new(vec![]);
    let mut delivered = 0;
    while delivered < 3 {
        match session.next() {
            Step::Need(need) => session
                .supply_audio(fake.audio(&need).expect("audio"))
                .expect("supply"),
            Step::Deliver(_) => delivered += 1,
            Step::PassBoundary { .. } => {}
            Step::Done => panic!("not done yet"),
        }
    }
    assert_eq!(session.progress()[0].completed, 3);
    assert_eq!(session.progress()[0].covered, 7_680);
    assert_eq!(
        progress_json(&session),
        serde_json::json!({ "stage": "pass", "pass": 0, "completed": 3, "total": 47,
                            "covered": 7_680, "span": 120_000 })
    );
    // Cancelling: no more `next`; finishing early is refused.
    assert!(matches!(
        session.finish(),
        Err(SessionError::InvalidResult(_))
    ));
}

#[test]
fn timeline_frames_are_every_frame_time_inside_the_range() {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Timeline, range(1, 20_000), vec![]),
    )
    .expect("session");
    let sets = drive(session, &mut digest.clone(), &mut Fake::new(vec![])).expect("run");
    assert_eq!(digest_times(&sets), vec![4_000, 8_000, 12_000, 16_000]);
    assert_eq!(sets[0].anchor, alpha2_model::DataAnchor::Timeline);
}

#[test]
fn requests_that_break_a_rule_are_refused() {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let base = request(&descriptor, InputFrom::Source, range(0, 10_000), vec![]);
    let mut cases = Vec::new();
    let mut wrong = base.clone();
    wrong.version = 2;
    cases.push(wrong);
    let mut too_big = base.clone();
    too_big.input.size = Some(961);
    cases.push(too_big);
    let mut outside = base.clone();
    outside.input.passes = vec![Pass {
        start: MediaTime(10_000),
        direction: Direction::Backward,
    }];
    cases.push(outside);
    let mut undeclared = base.clone();
    undeclared.outputs.insert(
        "other".into(),
        alpha2_model::DataSetId::new("x").expect("id"),
    );
    cases.push(undeclared);
    let mut audio = base.clone();
    audio.input.source_id = Some(alpha2_media::SourceId::new("a").expect("id"));
    cases.push(audio);
    for case in cases {
        assert!(
            ExtractSession::new(&project(), &descriptor, case.clone()).is_err(),
            "{case:?}"
        );
    }
    let mut supply = ExtractSession::new(&project(), &descriptor, base).expect("session");
    assert!(supply.supply_end().is_err());
}

#[test]
fn manifests_are_checked_as_the_shared_corpus_says() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/cases/plugin-manifest-corpus.json"
    );
    let corpus: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("json");
    assert!(corpus.len() >= 10);
    for case in corpus {
        let name = case["name"].as_str().expect("name");
        let read = PluginManifest::from_json(&case["manifest"].to_string());
        match (case["valid"].as_bool(), case["error"].as_str()) {
            (Some(true), _) => {
                let manifest = read.unwrap_or_else(|error| panic!("{name}: {error}"));
                assert_eq!(
                    serde_json::to_value(&manifest).expect("json"),
                    case["manifest"],
                    "{name}"
                );
            }
            (_, Some("abi")) => assert!(
                matches!(read, Err(ManifestError::UnsupportedAbi(_))),
                "{name}: {read:?}"
            ),
            _ => assert!(
                matches!(read, Err(ManifestError::Invalid { .. })),
                "{name}: {read:?}"
            ),
        }
    }
}

#[test]
fn a_manifest_in_a_form_its_schema_lacks_is_refused_at_its_place() {
    let hash = "0".repeat(64);
    let manifest = serde_json::json!({
        "id": "a.b", "version": "0.1.0", "abi": "alpha2-plugin/1", "kind": "extractor",
        "artifacts": [
            { "target": "wasm32", "type": "wasm", "url": "a.wasm", "sha256": hash, "bytes": 1 }
        ],
        "resources": [{ "name": "m", "url": "m.onnx", "sha256": hash, "bytes": 1 }],
        "descriptor": fixtures::digest_descriptor(video_input(VideoFormat::Luma8, 64))
    });
    let written = manifest.to_string().replace("alpha2.test.digest", "a.b");
    PluginManifest::from_json(&written).expect("the manifest reads");
    let manifest: serde_json::Value = serde_json::from_str(&written).expect("json");
    let rows = [
        (
            "/artifacts/0",
            serde_json::json!(["wasm32", "wasm", "a.wasm", hash, 1]),
            vec![PlaceStep::from("artifacts"), PlaceStep::from(0)],
        ),
        (
            "/resources/0",
            serde_json::json!(["m", "m.onnx", hash, 1]),
            vec![PlaceStep::from("resources"), PlaceStep::from(0)],
        ),
        (
            "/kind",
            serde_json::json!({ "extractor": null }),
            vec![PlaceStep::from("kind")],
        ),
    ];
    let read = rows.map(|(pointer, value, place)| {
        let mut changed = manifest.clone();
        *changed.pointer_mut(pointer).expect(pointer) = value;
        (
            pointer,
            place,
            PluginManifest::from_json(&changed.to_string()),
        )
    });
    let accepted: Vec<&str> = read
        .iter()
        .filter(|(_, _, read)| read.is_ok())
        .map(|(pointer, ..)| *pointer)
        .collect();
    assert!(accepted.is_empty(), "these read: {accepted:?}");
    for (pointer, expected, read) in read {
        let Err(ManifestError::Invalid { place, .. }) = &read else {
            panic!("{pointer}: {read:?}");
        };
        assert_eq!(place.as_ref(), Some(&expected), "{pointer}: {read:?}");
    }
}

#[test]
fn a_manifest_finds_its_artifacts_by_target_and_kind() {
    let hash = "0".repeat(64);
    let manifest = PluginManifest::from_json(
        &serde_json::json!({
            "id": "a.b", "version": "0.1.0", "abi": "alpha2-plugin/1", "kind": "extractor",
            "artifacts": [
                { "target": "wasm32", "type": "wasm", "url": "a.wasm", "sha256": hash, "bytes": 1 },
                { "target": "aarch64-apple-ios", "type": "staticlib", "url": "a.a", "sha256": hash, "bytes": 1 }
            ],
            "descriptor": fixtures::digest_descriptor(video_input(VideoFormat::Luma8, 64))
        })
        .to_string()
        .replace("alpha2.test.digest", "a.b"),
    )
    .expect("manifest");
    assert_eq!(
        manifest
            .artifact(WASM_TARGET, ArtifactKind::Wasm)
            .map(|a| a.url.as_str()),
        Some("a.wasm")
    );
    assert!(
        manifest
            .artifact("aarch64-apple-ios", ArtifactKind::Cdylib)
            .is_none()
    );
    assert_eq!(
        PluginManifest::from_json(&"x".repeat(MAX_MANIFEST_BYTES + 1)),
        Err(ManifestError::Invalid {
            message: format!("longer than {MAX_MANIFEST_BYTES} bytes"),
            place: None,
        })
    );
}

#[test]
fn relative_references_refuse_query_and_fragment_while_https_keeps_them() {
    for refused in [
        "a?/../../etc/passwd",
        "a#../../etc/passwd",
        "a.wasm?v=1",
        "a.wasm#frag",
    ] {
        assert!(reference(refused).is_err(), "{refused}");
    }
    assert_eq!(
        reference("https://example.com/a.wasm?token=1#frag"),
        Ok(Reference::Https("https://example.com/a.wasm?token=1#frag"))
    );
    assert_eq!(reference("x/a.wasm"), Ok(Reference::Relative("x/a.wasm")));
}

#[test]
fn a_refused_reference_shows_neither_the_login_nor_the_query_of_its_url() {
    assert_eq!(
        reference("http://ci:secret@example.com/p.wasm?sig=x"),
        Err(
            "http://example.com/p.wasm: only https: URLs and paths under the manifest are allowed"
                .to_owned()
        )
    );
}

/// The project with source `v` fingerprinted at `duration` ticks.
fn project_with_duration(duration: i64) -> Project {
    let mut project = project();
    project.sources[0].fingerprint = Some(
        serde_json::from_value(serde_json::json!({ "duration_ticks": duration }))
            .expect("fingerprint"),
    );
    project
}

#[test]
fn a_range_ends_at_most_at_the_source_duration() {
    let digest = Digest::new(video_input(VideoFormat::Luma8, 64));
    let descriptor = digest.describe().clone();
    let at = |project: &Project, end: i64| {
        ExtractSession::new(
            project,
            &descriptor,
            request(&descriptor, InputFrom::Source, range(0, end), vec![]),
        )
    };
    let fingerprinted = project_with_duration(120_000);
    assert!(at(&fingerprinted, 120_000).is_ok());
    assert_eq!(
        at(&fingerprinted, 120_001).err(),
        Some(RequestError::RangePastSource(120_000))
    );
    assert!(at(&project(), 120_000).is_ok());
    assert!(at(&project(), 120_001).is_ok());
    // The timeline has no fingerprint to stay within.
    let timeline = request(&descriptor, InputFrom::Timeline, range(0, 120_001), vec![]);
    assert!(ExtractSession::new(&fingerprinted, &descriptor, timeline).is_ok());
}

#[test]
fn an_audio_range_up_to_the_last_tick_stays_on_the_sample_grid() {
    // Rates stop below the tick rate, so a sample index is at most 0.8 of its tick.
    let digest = Digest::new(audio_input(65_536));
    let descriptor = digest.describe().clone();
    let mut fastest = request(&descriptor, InputFrom::Timeline, range(0, i64::MAX), vec![]);
    fastest.input.passes = vec![Pass {
        start: MediaTime(i64::MAX - 1),
        direction: Direction::Forward,
    }];
    fastest.input.sample_rate = Some(*alpha2_model::SAMPLE_RATE_RANGE.end());
    let mut session = ExtractSession::new(&project(), &descriptor, fastest).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { .. }));
    assert!(matches!(session.next(), Step::Need(_)));
    let mut past = request(&descriptor, InputFrom::Timeline, range(0, i64::MAX), vec![]);
    past.input.sample_rate = Some(384_000);
    assert_eq!(
        ExtractSession::new(&project(), &descriptor, past).err(),
        Some(RequestError::InvalidAudio)
    );
}

struct Placing {
    digest: Digest,
    buffer: Vec<u8>,
    placed: usize,
}

impl Extractor for Placing {
    fn describe(&self) -> &Descriptor {
        self.digest.describe()
    }

    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError> {
        self.digest.begin(context)
    }

    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError> {
        self.digest.pass(pass)
    }

    fn video(&mut self, frame: &VideoInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        if !frame.bytes.is_empty() {
            return self.digest.video(frame, out);
        }
        self.placed += 1;
        let placed = VideoInput {
            bytes: self.buffer.clone(),
            ..frame.clone()
        };
        self.digest.video(&placed, out)
    }

    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        self.buffer.resize(len, 0);
        Some(&mut self.buffer)
    }

    fn audio(&mut self, block: &AudioInput, out: &mut Emitter) -> Result<(), ExtractorError> {
        self.digest.audio(block, out)
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), ExtractorError> {
        self.digest.end(out)
    }
}

struct FakeInPlace(Fake);

impl Supplier for FakeInPlace {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        self.0.frame(need)
    }

    fn frame_into(
        &mut self,
        need: &Need,
        place: &mut FramePlace<'_>,
    ) -> Result<Option<SuppliedFrame>, String> {
        let Some(mut frame) = self.0.frame(need)? else {
            return Ok(None);
        };
        if let Some(buffer) = place.buffer(frame.rgba.len()) {
            buffer.copy_from_slice(&frame.rgba);
            frame.rgba.clear();
        }
        Ok(Some(frame))
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        self.0.audio(need)
    }
}

#[test]
fn frames_written_into_an_extractors_memory_give_the_data_frames_in_bytes_give() {
    for format in [VideoFormat::Rgba8, VideoFormat::Luma8] {
        let digest = Digest::new(video_input(format, 960));
        let descriptor = digest.describe().clone();
        let session = || {
            ExtractSession::new(
                &project(),
                &descriptor,
                request(&descriptor, InputFrom::Source, range(0, 24_000), vec![]),
            )
            .expect("session")
        };
        let in_bytes = drive(
            session(),
            &mut digest.clone(),
            &mut FakeInPlace(Fake::new(PTS.to_vec())),
        )
        .expect("in bytes");
        let mut placing = Placing {
            digest: digest.clone(),
            buffer: Vec::new(),
            placed: 0,
        };
        let placed = drive(
            session(),
            &mut placing,
            &mut FakeInPlace(Fake::new(PTS.to_vec())),
        )
        .expect("placed");
        assert_eq!(placed, in_bytes, "{format:?}");
        assert_eq!(placing.placed, PTS.len(), "{format:?}");

        let mut offered = Placing {
            digest: digest.clone(),
            buffer: Vec::new(),
            placed: 0,
        };
        let by_default = drive(session(), &mut offered, &mut Fake::new(PTS.to_vec()))
            .expect("a supplier that does not place");
        assert_eq!(by_default, in_bytes, "{format:?}");
        let converted = if format == VideoFormat::Luma8 {
            PTS.len()
        } else {
            0
        };
        assert_eq!(offered.placed, converted, "{format:?}");
    }
}

#[test]
fn a_supplier_that_places_a_frame_of_another_length_fails_the_run() {
    struct Short(Fake);
    impl Supplier for Short {
        fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
            self.0.frame(need)
        }
        fn frame_into(
            &mut self,
            need: &Need,
            place: &mut FramePlace<'_>,
        ) -> Result<Option<SuppliedFrame>, String> {
            let mut frame = self.0.frame(need)?.expect("a frame");
            place.buffer(frame.rgba.len() - 4).expect("memory");
            frame.rgba.clear();
            Ok(Some(frame))
        }
        fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
            self.0.audio(need)
        }
    }
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let session = ExtractSession::new(
        &project(),
        &descriptor,
        request(&descriptor, InputFrom::Source, range(0, 8_000), vec![]),
    )
    .expect("session");
    let mut placing = Placing {
        digest,
        buffer: Vec::new(),
        placed: 0,
    };
    let result = drive(session, &mut placing, &mut Short(Fake::new(PTS.to_vec())));
    assert!(matches!(result, Err(DriveError::Supplier(_))), "{result:?}");
}

fn routed_project() -> Project {
    Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.m4a" }],
            "audio": { "buses": [{ "id": "music" }] },
            "timeline": { "tracks": [
                { "id": "voice", "name": "Voice", "kind": "audio", "clips": [] }
            ] }
        })
        .to_string(),
    )
    .expect("project")
}

fn timeline_audio_request(input: serde_json::Value) -> ExtractRequest {
    let mut input = input;
    input["from"] = "timeline".into();
    input["range"] = serde_json::json!({ "start": 0, "end": 12_000 });
    serde_json::from_value(serde_json::json!({
        "extractor": super::fixtures::DIGEST_ID, "version": 1,
        "input": input, "outputs": { "digest": "set-digest" }
    }))
    .expect("request")
}

fn first_need(project: &Project, descriptor: &Descriptor, request: ExtractRequest) -> Need {
    let mut session = ExtractSession::new(project, descriptor, request).expect("session");
    loop {
        if let Step::Need(need) = session.next() {
            return need;
        }
    }
}

#[test]
fn a_timeline_audio_need_names_the_track_or_bus_the_request_taps() {
    use alpha2_model::{AudioNodeRef, BusId, TrackId};
    let digest = Digest::new(audio_input(1_024));
    let project = routed_project();
    let tap_of = |input: serde_json::Value| match first_need(
        &project,
        digest.describe(),
        timeline_audio_request(input),
    ) {
        Need::TimelineAudio { tap, .. } => tap,
        other => panic!("not timeline audio: {other:?}"),
    };
    assert_eq!(tap_of(serde_json::json!({})), None);
    assert_eq!(
        tap_of(serde_json::json!({ "node": { "bus": "music" } })),
        Some(crate::AudioTap {
            node: AudioNodeRef::Bus(BusId::new("music").expect("id")),
            point: crate::TapPoint::PostFader,
        })
    );
    assert_eq!(
        tap_of(serde_json::json!({ "node": { "track": "voice" }, "tap": "pre_fader" })),
        Some(crate::AudioTap {
            node: AudioNodeRef::Track(TrackId::new("voice").expect("id")),
            point: crate::TapPoint::PreFader,
        })
    );
}

#[test]
fn a_node_or_tap_the_input_cannot_take_is_refused() {
    let project = routed_project();
    let audio = Digest::new(audio_input(1_024));
    let refusal = |descriptor: &Descriptor, request: ExtractRequest| match ExtractSession::new(
        &project, descriptor, request,
    ) {
        Err(RequestError::InvalidInput(why)) => why,
        other => panic!("not refused as input: {other:?}"),
    };
    let timeline = |input| refusal(audio.describe(), timeline_audio_request(input));
    assert_eq!(
        timeline(serde_json::json!({ "node": { "bus": "drums" } })),
        "unknown bus drums"
    );
    assert_eq!(
        timeline(serde_json::json!({ "node": { "track": "music" } })),
        "unknown track music"
    );
    assert_eq!(
        timeline(serde_json::json!({ "tap": "pre_fader" })),
        "tap needs node"
    );
    let mut source = timeline_audio_request(serde_json::json!({ "node": { "bus": "music" } }));
    source.input.from = InputFrom::Source;
    source.input.source_id = Some(alpha2_media::SourceId::new("a").expect("id"));
    assert_eq!(
        refusal(audio.describe(), source),
        "source input takes no node or tap"
    );
    let video = Digest::new(video_input(VideoFormat::Luma8, 64));
    assert_eq!(
        refusal(
            video.describe(),
            timeline_audio_request(serde_json::json!({ "node": { "bus": "music" } }))
        ),
        "video input takes no audio fields"
    );
}

fn gridded(range: TimeRange, passes: Vec<Pass>, rate: (u32, u32)) -> (Digest, ExtractSession) {
    let digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let descriptor = digest.describe().clone();
    let mut request = request(&descriptor, InputFrom::Source, range, passes);
    request.input.frame_rate = Some(FrameRate::new(rate.0, rate.1).expect("rate"));
    let session = ExtractSession::new(&project(), &descriptor, request).expect("session");
    (digest, session)
}

fn starts(fake: &Fake) -> Vec<i64> {
    fake.asked
        .iter()
        .map(|need| match need {
            Need::SourceFrame {
                from: FrameFrom::Start(time),
                ..
            } => time.ticks(),
            other => panic!("a grid asks for the frame shown at a time, not {other:?}"),
        })
        .collect()
}

#[test]
fn a_source_read_at_a_higher_frame_rate_has_no_total_and_covers_its_span() {
    let twenty_four = (0..48).map(|frame| frame * 5_000).collect::<Vec<_>>();
    let (_, mut session) = gridded(range(0, 240_000), vec![], (30, 1));
    assert_eq!(session.progress()[0].total, None);
    let seen = progress_seen(&mut session, &mut Fake::new(twenty_four));
    assert_eq!(seen.last(), Some(&(Stage::End, 0, 48, 240_000)));
    assert_eq!(session.progress()[0].span, 240_000);
    assert_eq!(session.progress()[0].total, None);
}

#[test]
fn a_source_read_at_a_frame_rate_delivers_the_frame_shown_at_each_grid_time() {
    let thirty = (0..30).map(|frame| frame * 4_000).collect::<Vec<_>>();
    let (digest, session) = gridded(range(0, 120_000), vec![], (5, 1));
    assert_eq!(
        session.context().frame_rate.map(FrameRate::numerator),
        Some(5)
    );
    assert_eq!(session.progress()[0].total, None);
    let mut fake = Fake::new(thirty.clone());
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![0, 24_000, 48_000, 72_000, 96_000]);
    assert_eq!(starts(&fake), vec![0, 24_000, 48_000, 72_000, 96_000]);

    let backward = vec![Pass {
        start: MediaTime(119_999),
        direction: Direction::Backward,
    }];
    let (digest, session) = gridded(range(0, 120_000), backward, (5, 1));
    let mut fake = Fake::new(thirty);
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![0, 24_000, 48_000, 72_000, 96_000]);
    assert_eq!(starts(&fake), vec![96_000, 72_000, 48_000, 24_000, 0]);
}

#[test]
fn a_frame_shown_at_several_grid_times_is_delivered_once_at_its_own_time() {
    let uneven = vec![0, 1_000, 9_000, 10_000, 30_000, 31_000, 50_000, 70_000];
    let (digest, session) = gridded(range(0, 60_000), vec![], (10, 1));
    let mut fake = Fake::new(uneven.clone());
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![0, 10_000, 31_000]);
    assert_eq!(starts(&fake), vec![0, 12_000, 24_000, 36_000, 48_000]);

    let backward = vec![Pass {
        start: MediaTime(59_999),
        direction: Direction::Backward,
    }];
    let (digest, session) = gridded(range(0, 60_000), backward, (10, 1));
    let mut fake = Fake::new(uneven);
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![0, 10_000, 31_000]);
    assert_eq!(starts(&fake), vec![48_000, 24_000, 0]);
}

#[test]
fn a_grid_before_the_first_frame_waits_for_it_and_ends_at_the_range_end() {
    let late = vec![30_000, 34_000, 38_000, 130_000];
    let (digest, session) = gridded(range(0, 120_000), vec![], (5, 1));
    let mut fake = Fake::new(late);
    let sets = drive(session, &mut digest.clone(), &mut fake).expect("run");
    assert_eq!(digest_times(&sets), vec![30_000, 38_000]);
    assert_eq!(starts(&fake), vec![0, 48_000, 72_000, 96_000]);
}

#[test]
fn extract_session_refuses_media_outputs() {
    let audio_descriptor = Descriptor {
        id: "com.example.denoise".to_owned(),
        version: 1,
        input: audio_input(480),
        params_schema: serde_json::json!({ "type": "object" }),
        outputs: vec![OutputSpec::Audio {
            name: "audio".to_owned(),
            format: AudioFormat::F32,
            sample_rate: Some(48_000),
            channels: AudioChannels::Source,
            label: None,
            description: None,
        }],
        recommended_backend: None,
    };
    let req = request(
        &audio_descriptor,
        InputFrom::Timeline,
        range(0, 12_000),
        vec![],
    );
    assert!(matches!(
        ExtractSession::new(&project(), &audio_descriptor, req),
        Err(RequestError::InvalidDescriptor(_))
    ));

    let matte_descriptor = Descriptor {
        id: "com.example.matte".to_owned(),
        version: 1,
        input: video_input(VideoFormat::Rgba8, 512),
        params_schema: serde_json::json!({ "type": "object" }),
        outputs: vec![OutputSpec::VideoMatte {
            name: "matte".to_owned(),
            format: MaskFormat::Luma8,
            max_size: Some(512),
            label: None,
            description: None,
        }],
        recommended_backend: None,
    };
    let req = request(
        &matte_descriptor,
        InputFrom::Timeline,
        range(0, 12_000),
        vec![],
    );
    assert!(matches!(
        ExtractSession::new(&project(), &matte_descriptor, req),
        Err(RequestError::InvalidDescriptor(_))
    ));
}

#[test]
fn resolve_lazy_resources_merges_schema_defaults_and_evaluates_when_predicates() {
    let hash = "0".repeat(64);
    let manifest = PluginManifest::from_json(
        &serde_json::json!({
            "id": "com.example.multi",
            "version": "1.0.0",
            "abi": "alpha2-plugin/1",
            "kind": "processor",
            "artifacts": [
                { "target": "wasm32", "type": "wasm", "url": "p.wasm", "sha256": hash, "bytes": 4 }
            ],
            "resources": [
                { "name": "eager.bin", "url": "resources/eager.bin", "sha256": hash, "bytes": 4 },
                { "name": "always-lazy.bin", "url": "resources/always-lazy.bin", "sha256": hash, "bytes": 4, "lazy": true },
                {
                    "name": "high.onnx",
                    "url": "resources/high.onnx",
                    "sha256": hash,
                    "bytes": 4,
                    "lazy": true,
                    "when": { "quality": ["high"], "passes": [1, 2], "fast": [false] }
                },
                {
                    "name": "square.tflite",
                    "url": "resources/square.tflite",
                    "sha256": hash,
                    "bytes": 4,
                    "lazy": true,
                    "when": { "quality": ["auto", "balanced"], "scale": [0.5] }
                },
                {
                    "name": "optional.bin",
                    "url": "resources/optional.bin",
                    "sha256": hash,
                    "bytes": 4,
                    "lazy": true,
                    "when": { "extra": ["yes"] }
                },
                { "name": "weights", "supplied": { "shape": "file", "required": false } }
            ],
            "descriptor": {
                "id": "com.example.multi",
                "version": 1,
                "input": { "media": "video", "from": ["source"], "format": "rgba8", "max_size": 512 },
                "params_schema": {
                    "type": "object",
                    "properties": {
                        "quality": { "type": "string", "default": "high" },
                        "passes": { "type": "integer", "default": 2 },
                        "fast": { "type": "boolean", "default": false },
                        "scale": { "type": "number", "default": 0.5 },
                        "extra": { "type": "string" }
                    }
                },
                "outputs": [
                    { "name": "matte", "kind": "video_matte", "format": "luma8" }
                ]
            }
        })
        .to_string(),
    )
    .expect("manifest");

    let names = |params: serde_json::Value| -> Vec<&str> {
        let map = params.as_object().cloned().expect("object");
        resolve_lazy_resources(&manifest, &map)
            .into_iter()
            .map(|r| r.name.as_str())
            .collect()
    };

    assert_eq!(
        names(serde_json::json!({})),
        vec!["always-lazy.bin", "high.onnx"]
    );
    assert_eq!(
        names(serde_json::json!({ "quality": "fast" })),
        vec!["always-lazy.bin"]
    );
    assert_eq!(
        names(serde_json::json!({ "quality": "balanced" })),
        vec!["always-lazy.bin", "square.tflite"]
    );
    assert_eq!(
        names(serde_json::json!({ "quality": "high", "passes": 1.0, "extra": "yes" })),
        vec!["always-lazy.bin", "high.onnx", "optional.bin"]
    );
    assert_eq!(
        names(serde_json::json!({ "quality": null })),
        vec!["always-lazy.bin"]
    );
    assert_eq!(
        names(serde_json::json!({ "fast": true })),
        vec!["always-lazy.bin"]
    );
}

#[test]
fn descriptor_round_trips_recommended_backend() {
    let base = serde_json::json!({
        "id": "com.example.backend",
        "version": 1,
        "input": { "media": "video", "from": ["source"], "format": "rgba8" },
        "outputs": [{ "name": "level", "kind": "scalars", "channels": ["y"] }]
    });
    let omitted: Descriptor = serde_json::from_value(base.clone()).expect("omitted");
    assert_eq!(omitted.recommended_backend, None);
    let omitted_value = serde_json::to_value(&omitted).expect("serialize omitted");
    assert!(omitted_value.get("recommended_backend").is_none());

    for (wire, expected) in [
        ("cpu", BackendRecommendation::Cpu),
        ("gpu", BackendRecommendation::Gpu),
    ] {
        let mut with_backend = base.clone();
        with_backend["recommended_backend"] = serde_json::json!(wire);
        let parsed: Descriptor = serde_json::from_value(with_backend).expect(wire);
        assert_eq!(parsed.recommended_backend, Some(expected));
        let serialized = serde_json::to_value(&parsed).expect("serialize");
        assert_eq!(serialized["recommended_backend"], serde_json::json!(wire));
    }
}

#[test]
fn gpu_hints_round_trips_json_and_honors_probe_and_preference() {
    let hardware = alpha2_gpu::PluginGpuInfo {
        allowed: true,
        adapter_class: alpha2_gpu::PluginAdapterClass::Discrete,
        backend: alpha2_gpu::PluginGpuBackend::Vulkan,
    };
    let software = alpha2_gpu::PluginGpuInfo::default();

    let from_auto = GpuHints::from_probe(hardware, GpuPreference::Auto);
    assert_eq!(
        from_auto,
        GpuHints {
            allowed: true,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }
    );
    let json = serde_json::to_value(from_auto).expect("serialize");
    assert_eq!(
        json,
        serde_json::json!({
            "allowed": true,
            "preference": "auto",
            "adapter_class": "discrete",
            "backend": "vulkan"
        })
    );
    assert_eq!(
        serde_json::from_value::<GpuHints>(json).expect("deserialize"),
        from_auto
    );

    let prefer_gpu = GpuHints::from_probe(hardware, GpuPreference::Gpu);
    assert!(prefer_gpu.allowed);
    assert_eq!(prefer_gpu.preference, GpuPreference::Gpu);

    let force_cpu = GpuHints::from_probe(hardware, GpuPreference::Cpu);
    assert!(!force_cpu.allowed);
    assert_eq!(force_cpu.preference, GpuPreference::Cpu);
    assert_eq!(force_cpu.adapter_class, AdapterClass::Discrete);
    assert_eq!(force_cpu.backend, GpuBackend::Vulkan);

    for preference in [GpuPreference::Auto, GpuPreference::Gpu, GpuPreference::Cpu] {
        assert_eq!(
            GpuHints::from_probe(software, preference),
            GpuHints::disabled()
        );
    }
}

#[test]
fn client_emits_with_mistyped_or_unknown_fields_are_refused() {
    let accepted = [
        serde_json::json!({"output": "o", "start": 0, "end": 10, "label": 5}),
        serde_json::json!({"output": "o", "start": 0, "end": 10, "score": "0.5"}),
        serde_json::json!({"output": "o", "start": 0, "end": 10, "text": "a", "speaker": 1}),
        serde_json::json!({"output": "o", "start": 0, "end": 10, "lable": "x"}),
        serde_json::json!({"output": "o", "start": 0, "end": 10, "text": 42}),
    ]
    .into_iter()
    .filter_map(|emit| {
        emit_from_json(&emit)
            .ok()
            .map(|parsed| format!("{emit} -> {parsed:?}"))
    })
    .collect::<Vec<_>>();
    assert!(accepted.is_empty(), "accepted: {accepted:#?}");
}

#[test]
fn a_refused_client_emit_names_the_field() {
    for (emit, field) in [
        (
            serde_json::json!({"output": "o", "time": 0, "values": [], "start": 0}),
            "`start`",
        ),
        (
            serde_json::json!({"output": "o", "start": 0, "end": 10, "text": "a", "label": "x"}),
            "`label`",
        ),
        (
            serde_json::json!({"output": "o", "start": 0, "end": 10, "score": true}),
            "`score`",
        ),
        (
            serde_json::json!({"output": 1, "time": 0, "values": []}),
            "`output`",
        ),
        (
            serde_json::json!({"output": "o", "time": 0.5, "values": []}),
            "`time`",
        ),
    ] {
        let reason = emit_from_json(&emit).expect_err("refused");
        assert!(reason.contains(field), "{emit}: {reason}");
    }
    assert!(emit_from_json(&serde_json::json!(["o", 0])).is_err());
}

#[test]
fn client_emits_with_every_optional_field_set_or_null_parse() {
    let parsed = |emit: serde_json::Value| emit_from_json(&emit).expect("parses");
    assert_eq!(
        parsed(serde_json::json!({"output": "o", "time": 4, "values": [0.5, null]})),
        Emit::Sample {
            output: "o".to_owned(),
            time: MediaTime(4),
            values: vec![Some(0.5), None],
        }
    );
    let word = |speaker: Option<&str>| Emit::Word {
        output: "o".to_owned(),
        word: DataWord {
            start: MediaTime(0),
            end: MediaTime(10),
            text: "a".to_owned(),
            speaker: speaker.map(str::to_owned),
        },
    };
    assert_eq!(
        parsed(
            serde_json::json!({"output": "o", "start": 0, "end": 10, "text": "a", "speaker": "s"})
        ),
        word(Some("s"))
    );
    for emit in [
        serde_json::json!({"output": "o", "start": 0, "end": 10, "text": "a", "speaker": null}),
        serde_json::json!({"output": "o", "start": 0, "end": 10, "text": "a"}),
    ] {
        assert_eq!(parsed(emit), word(None));
    }
    let interval = |label: Option<&str>, score: Option<f32>| Emit::Interval {
        output: "o".to_owned(),
        interval: DataInterval {
            start: MediaTime(0),
            end: MediaTime(10),
            label: label.map(str::to_owned),
            score,
        },
    };
    assert_eq!(
        parsed(
            serde_json::json!({"output": "o", "start": 0, "end": 10, "label": "x", "score": 0.5})
        ),
        interval(Some("x"), Some(0.5))
    );
    for emit in [
        serde_json::json!({"output": "o", "start": 0, "end": 10, "label": null, "score": null}),
        serde_json::json!({"output": "o", "start": 0, "end": 10}),
    ] {
        assert_eq!(parsed(emit), interval(None, None));
    }
}

#[test]
fn a_need_names_a_stream_only_when_the_run_does() {
    let digest = Digest::new(audio_input(64));
    let descriptor = digest.describe().clone();
    for stream in [None, Some(0), Some(1)] {
        let mut request = request(&descriptor, InputFrom::Source, range(0, 1_000), Vec::new());
        request.input.stream = stream;
        let session = ExtractSession::new(&project(), &descriptor, request).expect("session");
        let mut fake = Fake::new(vec![]);
        drive(session, &mut digest.clone(), &mut fake).expect("run");
        let mut asked = fake
            .asked
            .iter()
            .map(|need| match need {
                Need::SourceAudio { stream, .. } => Some(*stream),
                _ => None,
            })
            .collect::<Vec<_>>();
        asked.dedup();
        assert_eq!(asked, [Some(stream)]);
    }
}

#[test]
fn params_are_judged_as_the_shared_corpus_says() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/cases/params-schema-corpus.json"
    );
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("json");
    let cases = corpus["cases"].as_array().expect("cases");
    assert!(cases.len() >= 20);
    for case in cases {
        let params = case["params"].as_object().expect("params");
        for schema in ["schema", "annotated"] {
            assert_eq!(
                params_problem(&corpus[schema], params).as_deref(),
                case["problem"].as_str(),
                "{} with {schema}",
                case["name"]
            );
        }
    }
}

#[test]
fn a_run_with_params_outside_the_schema_does_not_start() {
    let mut descriptor = Digest::new(audio_input(64)).describe().clone();
    descriptor.params_schema = serde_json::json!({
        "type": "object",
        "properties": { "gain": { "type": "number", "maximum": 4.0 } },
        "additionalProperties": false
    });
    let mut request = request(&descriptor, InputFrom::Source, range(0, 1_000), Vec::new());
    for (params, problem) in [
        (
            serde_json::json!({ "gain": 5 }),
            "params.gain must be at most 4",
        ),
        (
            serde_json::json!({ "gian": 1 }),
            "params.gian is not allowed",
        ),
    ] {
        request.params = params.as_object().expect("params").clone();
        assert_eq!(
            ExtractSession::new(&project(), &descriptor, request.clone()).err(),
            Some(RequestError::InvalidParams(problem.to_owned()))
        );
    }
    request.params = serde_json::Map::from_iter([("gain".to_owned(), serde_json::json!(4))]);
    ExtractSession::new(&project(), &descriptor, request).expect("params that fit");
}
