use std::collections::BTreeSet;

use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::json;

use crate::extract::{
    Descriptor, MaskFormat, Need, RequestError, SessionError, Step, SuppliedAudio, SuppliedFrame,
};

use super::{
    MediaSink, OutputSummary, ProcessEmit, ProcessEmitError, ProcessRequest, ProcessSession,
};

#[derive(Default)]
struct RecordingSink {
    audio: Vec<(String, i64, u32, u32, u32, Vec<f32>)>,
    masks: Vec<(String, MediaTime, u32, u32, Vec<u8>)>,
}

impl MediaSink for RecordingSink {
    fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        samples: &[f32],
    ) -> Result<(), String> {
        self.audio.push((
            output.to_owned(),
            start_sample,
            frames,
            rate,
            channels,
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
            "sources": [],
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
            channels: 2,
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
            width: Some(32),
            height: Some(32),
            frames: 2,
            first_time: Some(MediaTime(0)),
        })
    );
    assert_eq!(sink.masks.len(), 2);
}
