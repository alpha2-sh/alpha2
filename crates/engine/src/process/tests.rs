use std::collections::BTreeSet;

use alpha2_media::{Speaker, SpeakerLayout};
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::json;

use crate::extract::{
    Delivery, Descriptor, MaskFormat, Need, OutputSpec, RequestError, SessionError, Step,
    SuppliedAudio, SuppliedFrame,
};

use super::{
    MediaSink, OutputSummary, ProcessEmit, ProcessEmitError, ProcessEmitMeta, ProcessRequest,
    ProcessSession,
};

#[derive(Default)]
struct RecordingSink {
    audio: Vec<(String, i64, u32, u32, SpeakerLayout, Vec<f32>)>,
    masks: Vec<(String, MediaTime, u32, u32, Vec<u8>)>,
}

impl MediaSink for RecordingSink {
    fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        speakers: &SpeakerLayout,
        samples: &[f32],
    ) -> Result<(), String> {
        self.audio.push((
            output.to_owned(),
            start_sample,
            frames,
            rate,
            *speakers,
            samples.to_vec(),
        ));
        Ok(())
    }

    fn mask_frame(
        &mut self,
        output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        _format: MaskFormat,
        data: &[u8],
    ) -> Result<(), String> {
        self.masks
            .push((output.to_owned(), time, width, height, data.to_vec()));
        Ok(())
    }
}

fn project() -> Project {
    project_of(&json!([]))
}

fn project_of(sources: &serde_json::Value) -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1,
            "id": "p",
            "name": "P",
            "settings": {
                "width": 64,
                "height": 64,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000
            },
            "sources": sources,
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

fn audio_descriptor() -> Descriptor {
    serde_json::from_value(json!({
        "id": "com.example.gain",
        "version": 1,
        "input": {
            "media": "audio",
            "from": ["timeline"],
            "format": "f32",
            "sample_rate": 48_000,
            "channels": "source",
            "block_frames": 480
        },
        "outputs": [{
            "name": "audio",
            "kind": "audio",
            "format": "f32",
            "sample_rate": 48_000,
            "channels": "source"
        }]
    }))
    .expect("descriptor")
}

fn matte_descriptor() -> Descriptor {
    serde_json::from_value(json!({
        "id": "com.example.matte",
        "version": 1,
        "input": {
            "media": "video",
            "from": ["timeline"],
            "format": "rgba8",
            "max_size": 256
        },
        "outputs": [{
            "name": "matte",
            "kind": "video_matte",
            "format": "luma8",
            "max_size": 128
        }]
    }))
    .expect("descriptor")
}

#[test]
fn rejects_extractor_data_descriptor() {
    let extractor_desc: Descriptor = serde_json::from_value(json!({
        "id": "com.example.data",
        "version": 1,
        "input": { "media": "video", "from": ["timeline"], "format": "luma8" },
        "outputs": [{ "name": "level", "kind": "scalars", "channels": ["y"] }]
    }))
    .expect("descriptor");
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.data",
        "version": 1,
        "input": { "from": "timeline", "range": { "start": 0, "end": 4000 } },
        "outputs": ["level"]
    }))
    .expect("request");
    assert!(matches!(
        ProcessSession::new(&project(), &extractor_desc, request),
        Err(RequestError::InvalidDescriptor(_))
    ));
}

#[test]
fn a_block_with_the_source_channels_feeds_the_speakers_delivered_first() {
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": { "from": "timeline", "range": { "start": 0, "end": 2400 } },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut session =
        ProcessSession::new(&project(), &audio_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineAudio { frames, .. }) = session.next() else {
        panic!("expected audio need");
    };
    let backs = SpeakerLayout::new(&[Speaker::BackLeft, Speaker::BackRight]).expect("a layout");
    session
        .supply_audio(SuppliedAudio {
            speakers: backs,
            samples: vec![0.5; (frames * 2) as usize],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));
    let mut sink = RecordingSink::default();
    session
        .emit(&[audio_block(0, 4, 2)], &mut sink)
        .expect("emit");
    assert_eq!(sink.audio[0].4, backs);
}

#[test]
fn damaged_samples_reach_a_processor_as_silence() {
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": { "from": "timeline", "range": { "start": 0, "end": 10 } },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut session =
        ProcessSession::new(&project(), &audio_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    assert!(matches!(
        session.next(),
        Step::Need(Need::TimelineAudio { frames: 4, .. })
    ));
    session
        .supply_audio(SuppliedAudio {
            speakers: SpeakerLayout::STEREO,
            samples: vec![
                0.5,
                f32::NAN,
                f32::INFINITY,
                0.5,
                0.25,
                0.25,
                f32::NEG_INFINITY,
                0.25,
            ],
        })
        .expect("supply");
    let Step::Deliver(Delivery::Audio(block)) = session.next() else {
        panic!("a block")
    };
    assert_eq!(block.samples, [0.5, 0.0, 0.0, 0.5, 0.25, 0.25, 0.0, 0.25]);
}

#[test]
fn validates_audio_monotonicity_finiteness_and_riff_cap() {
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": { "from": "timeline", "range": { "start": 0, "end": 2400 } },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut session =
        ProcessSession::new(&project(), &audio_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineAudio { frames, .. }) = session.next() else {
        panic!("expected audio need");
    };
    session
        .supply_audio(SuppliedAudio {
            speakers: SpeakerLayout::STEREO,
            samples: vec![0.5; (frames * 2) as usize],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));

    let mut sink = RecordingSink::default();

    let nan_emit = ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample: 0,
        frames: 4,
        rate: 48_000,
        channels: 2,
        samples: vec![0.0, f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    };
    assert!(matches!(
        session.emit(&[nan_emit], &mut sink),
        Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
    ));
    assert_eq!(sink.audio.len(), 0);

    let valid = ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample: 0,
        frames: 4,
        rate: 48_000,
        channels: 2,
        samples: vec![0.25; 8],
    };
    session.emit(&[valid], &mut sink).expect("valid");
    assert_eq!(sink.audio.len(), 1);

    let overlap = ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample: 3,
        frames: 4,
        rate: 48_000,
        channels: 2,
        samples: vec![0.25; 8],
    };
    assert!(matches!(
        session.emit(&[overlap], &mut sink),
        Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
    ));

    let over_riff = ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample: 600_000_000,
        frames: 4,
        rate: 48_000,
        channels: 2,
        samples: vec![0.0; 8],
    };
    assert!(matches!(
        session.emit(&[over_riff], &mut sink),
        Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
    ));
}

#[test]
fn validates_matte_dimensions_max_size_and_monotonic_delivered_times() {
    let request = ProcessRequest {
        processor: "com.example.matte".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 8000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let mut session =
        ProcessSession::new(&project(), &matte_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let mut sink = RecordingSink::default();

    for expected_ticks in [0_i64, 4000] {
        let Step::Need(Need::TimelineFrame { time, .. }) = session.next() else {
            panic!("expected frame need");
        };
        assert_eq!(time.ticks(), expected_ticks);
        session
            .supply_video(SuppliedFrame {
                pts: time,
                shown_from: time,
                width: 64,
                height: 64,
                rgba: vec![255; 64 * 64 * 4],
            })
            .expect("supply");
        assert!(matches!(session.next(), Step::Deliver(_)));

        if expected_ticks == 0 {
            let too_big = ProcessEmit::MaskFrame {
                output: "matte".into(),
                time,
                width: 256,
                height: 256,
                format: MaskFormat::Luma8,
                data: vec![0; 256 * 256],
            };
            assert!(matches!(
                session.emit(&[too_big], &mut sink),
                Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
            ));

            let undelivered_time = ProcessEmit::MaskFrame {
                output: "matte".into(),
                time: MediaTime(1234),
                width: 32,
                height: 32,
                format: MaskFormat::Luma8,
                data: vec![0; 32 * 32],
            };
            assert!(matches!(
                session.emit(&[undelivered_time], &mut sink),
                Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
            ));
        }

        let valid = ProcessEmit::MaskFrame {
            output: "matte".into(),
            time,
            width: 32,
            height: 32,
            format: MaskFormat::Luma8,
            data: vec![128; 32 * 32],
        };
        session.emit(&[valid], &mut sink).expect("valid");

        if expected_ticks == 4000 {
            let size_change = ProcessEmit::MaskFrame {
                output: "matte".into(),
                time,
                width: 64,
                height: 64,
                format: MaskFormat::Luma8,
                data: vec![128; 64 * 64],
            };
            assert!(matches!(
                session.emit(&[size_change], &mut sink),
                Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
            ));
        }
    }

    assert_eq!(session.next(), Step::Done);
    let summary = session.finish().expect("finish");
    assert_eq!(
        summary.get("matte"),
        Some(&OutputSummary::VideoMatte {
            width: 32,
            height: 32,
            frames: 2,
        })
    );
    assert_eq!(sink.masks.len(), 2);
}

#[test]
fn a_mask_for_the_frame_at_the_range_end_is_refused_in_a_backward_pass() {
    let mut descriptor = serde_json::to_value(matte_descriptor()).expect("json");
    descriptor["input"]["from"] = json!(["source"]);
    let request = ProcessRequest {
        processor: "com.example.matte".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "source",
            "source_id": "v",
            "range": { "start": 0, "end": 120_000 },
            "passes": [{ "start": 119_999, "direction": "backward" }]
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let descriptor = serde_json::from_value(descriptor).expect("descriptor");
    let project = project_of(&json!([{ "id": "v", "kind": "video", "locator": "v.mp4" }]));
    let mut session = ProcessSession::new(&project, &descriptor, request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { .. }));
    let mut frame_at = |ticks: i64| {
        assert!(matches!(
            session.next(),
            Step::Need(Need::SourceFrame { .. })
        ));
        session
            .supply_video(SuppliedFrame {
                pts: MediaTime(ticks),
                shown_from: MediaTime(ticks),
                width: 4,
                height: 4,
                rgba: vec![255; 64],
            })
            .expect("supply");
    };
    frame_at(120_000);
    frame_at(116_000);
    let Step::Deliver(Delivery::Video(frame)) = session.next() else {
        panic!("a frame")
    };
    assert_eq!(frame.time, MediaTime(116_000));
    let mut mask_at = |ticks: i64| {
        let mask = ProcessEmit::MaskFrame {
            output: "matte".into(),
            time: MediaTime(ticks),
            width: 4,
            height: 4,
            format: MaskFormat::Luma8,
            data: vec![128; 16],
        };
        session.emit(&[mask], &mut RecordingSink::default())
    };
    assert!(matches!(
        mask_at(120_000),
        Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
    ));
    mask_at(116_000).expect("a delivered frame");
}

#[test]
fn refuses_odd_matte_dimensions_and_accepts_even_4x4() {
    let request = ProcessRequest {
        processor: "com.example.matte".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let mut session =
        ProcessSession::new(&project(), &matte_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineFrame { time, .. }) = session.next() else {
        panic!("expected frame need");
    };
    session
        .supply_video(SuppliedFrame {
            pts: time,
            shown_from: time,
            width: 64,
            height: 64,
            rgba: vec![255; 64 * 64 * 4],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));
    let mut sink = RecordingSink::default();

    for (width, height) in [(3, 3), (4, 3), (3, 4)] {
        let odd = ProcessEmit::MaskFrame {
            output: "matte".into(),
            time,
            width,
            height,
            format: MaskFormat::Luma8,
            data: vec![0; (width * height) as usize],
        };
        assert!(
            matches!(
                session.emit(&[odd], &mut sink),
                Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
            ),
            "odd {width}x{height} should be refused"
        );
    }

    let even = ProcessEmit::MaskFrame {
        output: "matte".into(),
        time,
        width: 4,
        height: 4,
        format: MaskFormat::Luma8,
        data: vec![200; 16],
    };
    session.emit(&[even], &mut sink).expect("4x4 accepted");
    assert_eq!(session.next(), Step::Done);
    let summary = session.finish().expect("finish");
    assert_eq!(
        summary.get("matte"),
        Some(&OutputSummary::VideoMatte {
            width: 4,
            height: 4,
            frames: 1,
        })
    );
}

fn audio_block(start_sample: i64, frames: u32, channels: u32) -> ProcessEmit {
    ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample,
        frames,
        rate: 48_000,
        channels,
        samples: vec![0.25; (frames * channels) as usize],
    }
}

#[test]
fn enforces_audio_range_bounds_and_in_pass_delivered_end() {
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": { "from": "timeline", "range": { "start": 120_000, "end": 122_400 } },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut session =
        ProcessSession::new(&project(), &audio_descriptor(), request).expect("session");
    assert_eq!(session.range_start_sample(48_000), 48_000);
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));

    let Step::Need(Need::TimelineAudio {
        start_sample,
        frames,
        ..
    }) = session.next()
    else {
        panic!("expected first audio need");
    };
    assert_eq!((start_sample, frames), (48_000, 480));
    session
        .supply_audio(SuppliedAudio {
            speakers: SpeakerLayout::STEREO,
            samples: vec![0.1; (frames * 2) as usize],
        })
        .expect("supply 1");
    assert!(matches!(session.next(), Step::Deliver(_)));

    let mut sink = RecordingSink::default();
    for bad in [
        audio_block(47_999, 4, 2),
        audio_block(48_478, 4, 2),
        audio_block(48_000, 4, 1),
    ] {
        assert!(matches!(
            session.emit(&[bad], &mut sink),
            Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
        ));
    }

    session
        .emit(&[audio_block(48_000, 480, 2)], &mut sink)
        .expect("first block");

    let Step::Need(Need::TimelineAudio {
        start_sample,
        frames,
        ..
    }) = session.next()
    else {
        panic!("expected second audio need");
    };
    assert_eq!((start_sample, frames), (48_480, 480));
    session
        .supply_audio(SuppliedAudio {
            speakers: SpeakerLayout::STEREO,
            samples: vec![0.1; (frames * 2) as usize],
        })
        .expect("supply 2");
    assert!(matches!(session.next(), Step::Deliver(_)));
    assert_eq!(session.next(), Step::Done);

    assert!(matches!(
        session.emit(&[audio_block(48_480, 481, 2)], &mut sink),
        Err(ProcessEmitError::Session(SessionError::InvalidEmit { .. }))
    ));
    session
        .emit(&[audio_block(48_480, 480, 2)], &mut sink)
        .expect("exact range end accepted");

    let summary = session.finish().expect("finish");
    assert_eq!(
        summary.get("audio"),
        Some(&OutputSummary::Audio {
            sample_rate: 48_000,
            channels: 2,
            frames: 960,
            range_start_sample: 48_000,
        })
    );
}

#[test]
fn finish_fails_empty_requested_output_and_allows_empty_unrequested_output() {
    let multi_desc: Descriptor = serde_json::from_value(json!({
        "id": "com.example.multi",
        "version": 1,
        "input": {
            "media": "audio",
            "from": ["timeline"],
            "format": "f32",
            "sample_rate": 48_000,
            "channels": "source",
            "block_frames": 480
        },
        "outputs": [
            {
                "name": "vocals",
                "kind": "audio",
                "format": "f32",
                "sample_rate": 48_000,
                "channels": "source"
            },
            {
                "name": "drums",
                "kind": "audio",
                "format": "f32",
                "sample_rate": 48_000,
                "channels": "source"
            }
        ]
    }))
    .expect("descriptor");

    let drive_audio = |outputs: BTreeSet<String>, emit_vocals: bool| {
        let request = ProcessRequest {
            processor: "com.example.multi".into(),
            version: 1,
            params: serde_json::Map::new(),
            input: serde_json::from_value(json!({
                "from": "timeline",
                "range": { "start": 0, "end": 1200 }
            }))
            .expect("input"),
            outputs,
        };
        let mut session = ProcessSession::new(&project(), &multi_desc, request).expect("session");
        assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
        let Step::Need(Need::TimelineAudio { frames, .. }) = session.next() else {
            panic!("expected audio need");
        };
        session
            .supply_audio(SuppliedAudio {
                speakers: SpeakerLayout::STEREO,
                samples: vec![0.1; (frames * 2) as usize],
            })
            .expect("supply");
        assert!(matches!(session.next(), Step::Deliver(_)));
        let mut sink = RecordingSink::default();
        if emit_vocals {
            session
                .emit(
                    &[ProcessEmit::AudioBlock {
                        output: "vocals".into(),
                        start_sample: 0,
                        frames: 480,
                        rate: 48_000,
                        channels: 2,
                        samples: vec![0.1; 960],
                    }],
                    &mut sink,
                )
                .expect("emit vocals");
        }
        assert_eq!(session.next(), Step::Done);
        session.finish()
    };

    let only_vocals = drive_audio(BTreeSet::from(["vocals".to_owned()]), true);
    assert!(only_vocals.is_ok(), "unrequested empty output must succeed");

    let missing_drums = drive_audio(
        BTreeSet::from(["vocals".to_owned(), "drums".to_owned()]),
        true,
    );
    assert_eq!(
        missing_drums,
        Err(SessionError::EmptyOutput("drums".to_owned()))
    );

    let missing_all = drive_audio(BTreeSet::from(["vocals".to_owned()]), false);
    assert_eq!(
        missing_all,
        Err(SessionError::EmptyOutput("vocals".to_owned()))
    );
}

#[test]
fn finish_fails_empty_requested_matte_output() {
    let request = ProcessRequest {
        processor: "com.example.matte".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let mut session =
        ProcessSession::new(&project(), &matte_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineFrame { time, .. }) = session.next() else {
        panic!("expected frame need");
    };
    session
        .supply_video(SuppliedFrame {
            pts: time,
            shown_from: time,
            width: 64,
            height: 64,
            rgba: vec![255; 64 * 64 * 4],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));
    assert_eq!(session.next(), Step::Done);
    assert_eq!(
        session.finish(),
        Err(SessionError::EmptyOutput("matte".to_owned()))
    );
}

#[test]
fn check_emit_validates_metadata_without_payload() {
    let multi_desc: Descriptor = serde_json::from_value(json!({
        "id": "com.example.matte_pair",
        "version": 1,
        "input": {
            "media": "video",
            "from": ["timeline"],
            "format": "rgba8",
            "max_size": 256
        },
        "outputs": [
            { "name": "fg", "kind": "video_matte", "format": "luma8", "max_size": 128 },
            { "name": "bg", "kind": "video_matte", "format": "luma8", "max_size": 128 }
        ]
    }))
    .expect("descriptor");
    let request = ProcessRequest {
        processor: "com.example.matte_pair".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["fg".to_owned()]),
    };
    let mut session = ProcessSession::new(&project(), &multi_desc, request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineFrame { time, .. }) = session.next() else {
        panic!("expected frame need");
    };
    session
        .supply_video(SuppliedFrame {
            pts: time,
            shown_from: time,
            width: 64,
            height: 64,
            rgba: vec![0; 64 * 64 * 4],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));

    assert!(matches!(
        session.check_emit(ProcessEmitMeta::MaskFrame {
            output: "bg",
            time,
            width: 5,
            height: 5,
            format: MaskFormat::Luma8,
            byte_len: 25,
        }),
        Err(SessionError::InvalidEmit { .. })
    ));

    assert_eq!(
        session.check_emit(ProcessEmitMeta::MaskFrame {
            output: "bg",
            time,
            width: 8,
            height: 8,
            format: MaskFormat::Luma8,
            byte_len: 64,
        }),
        Ok(false)
    );
    assert_eq!(
        session.check_emit(ProcessEmitMeta::MaskFrame {
            output: "fg",
            time,
            width: 8,
            height: 8,
            format: MaskFormat::Luma8,
            byte_len: 64,
        }),
        Ok(true)
    );
    assert_eq!(session.next(), Step::Done);
    let summary = session.finish().expect("finish");
    assert_eq!(summary.len(), 1);
    assert_eq!(
        summary.get("fg"),
        Some(&OutputSummary::VideoMatte {
            width: 8,
            height: 8,
            frames: 1,
        })
    );
}

#[test]
fn a_block_past_a_wav_at_a_higher_rate_than_delivered_is_refused() {
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": {
            "from": "timeline",
            "range": { "start": 0, "end": 1_800_000_000 },
            "passes": [{ "start": 1_799_999_999, "direction": "backward" }]
        },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut descriptor = audio_descriptor();
    let OutputSpec::Audio { sample_rate, .. } = &mut descriptor.outputs[0] else {
        panic!("an audio output");
    };
    *sample_rate = None;
    let mut session = ProcessSession::new(&project(), &descriptor, request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineAudio {
        start_sample,
        frames,
        ..
    }) = session.next()
    else {
        panic!("expected audio need");
    };
    session
        .supply_audio(SuppliedAudio {
            speakers: SpeakerLayout::MONO,
            samples: vec![0.0; frames as usize],
        })
        .expect("supply");
    assert!(matches!(session.next(), Step::Deliver(_)));
    let mut sink = RecordingSink::default();
    let over_riff = ProcessEmit::AudioBlock {
        output: "audio".into(),
        start_sample: start_sample * 2,
        frames: 4,
        rate: 96_000,
        channels: 1,
        samples: vec![0.0; 4],
    };
    let err = session
        .emit(&[over_riff], &mut sink)
        .expect_err("over RIFF limit must fail");
    let ProcessEmitError::Session(SessionError::OutputTooLarge { output, bytes, .. }) = err else {
        panic!("expected OutputTooLarge, got {err:?}");
    };
    assert_eq!(output, "audio");
    assert!(bytes > super::MAX_WAV_RIFF_BYTES, "{bytes}");
}

fn refused_at(minutes: i64, at_minute: i64) -> Option<(&'static str, SessionError)> {
    let minute = 60 * alpha2_time::TICKS_PER_SECOND;
    let request: ProcessRequest = serde_json::from_value(json!({
        "processor": "com.example.gain",
        "version": 1,
        "input": {
            "from": "timeline",
            "range": { "start": 0, "end": minutes * minute },
            "passes": [{ "start": at_minute * minute, "direction": "forward" }]
        },
        "outputs": ["audio"]
    }))
    .expect("request");
    let mut session =
        ProcessSession::new(&project(), &audio_descriptor(), request).expect("session");
    assert!(matches!(session.next(), Step::PassBoundary { pass: 0, .. }));
    let Step::Need(Need::TimelineAudio {
        start_sample,
        frames,
        ..
    }) = session.next()
    else {
        panic!("expected audio need");
    };
    if let Err(error) = session.supply_audio(SuppliedAudio {
        speakers: SpeakerLayout::default_for(6).expect("a layout"),
        samples: vec![0.0; (frames * 6) as usize],
    }) {
        return Some(("supply", error));
    }
    assert!(matches!(session.next(), Step::Deliver(_)));
    match session.emit(
        &[audio_block(start_sample, frames, 6)],
        &mut RecordingSink::default(),
    ) {
        Ok(()) => None,
        Err(ProcessEmitError::Session(error)) => Some(("emit", error)),
        Err(error) => panic!("{error:?}"),
    }
}

#[test]
fn a_sound_too_long_for_a_wav_is_refused_at_its_first_block() {
    assert_eq!(refused_at(60, 0), None);
    assert_eq!(refused_at(60, 59), None);
    for at_minute in [0, 63] {
        let (when, error) = refused_at(70, at_minute).expect("refused");
        assert_eq!(when, "supply");
        let SessionError::OutputTooLarge {
            output,
            longest_ticks,
            ..
        } = &error
        else {
            panic!("expected OutputTooLarge, got {error:?}");
        };
        assert_eq!(output, "audio");
        let minutes = longest_ticks / alpha2_time::TICKS_PER_SECOND / 60;
        assert_eq!(minutes, 62);
        assert_eq!(refused_at(minutes, 0), None, "what the message names fits");
    }
}
