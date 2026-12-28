use std::collections::VecDeque;

use alpha2_container::{Packet, TrackInfo};
use alpha2_host_media::video_stream::{
    BackendError, BackendFrame, BackendImage, BackendKind, Poll, Submit, VideoDecodeBackend,
};
use alpha2_media::{Plane, YuvFormat};
use alpha2_test_support::corpus;

use super::*;

pub(super) struct Gray;

struct Session {
    kind: BackendKind,
    size: (u32, u32),
    out: VecDeque<i64>,
    ended: bool,
}

impl VideoBackends for Gray {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        let video = track.video.as_ref().expect("video");
        Ok(Box::new(Session {
            kind,
            size: (video.width, video.height),
            out: VecDeque::new(),
            ended: false,
        }))
    }
}

fn plane(width: u32, height: u32) -> Plane {
    Plane {
        bytes: bytes::Bytes::from(vec![128; (width * height) as usize]),
        stride: width,
        width,
        height,
    }
}

impl VideoDecodeBackend for Session {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn name(&self) -> Option<&str> {
        Some("gray")
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.out.push_back(packet.pts);
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        let Some(pts) = self.out.pop_front() else {
            return Ok(if self.ended {
                Poll::Drained
            } else {
                Poll::Pending
            });
        };
        let (width, height) = self.size;
        Ok(Poll::Frame(BackendFrame {
            pts,
            image: BackendImage::Cpu {
                format: YuvFormat::I420,
                planes: vec![
                    plane(width, height),
                    plane(width / 2, height / 2),
                    plane(width / 2, height / 2),
                ],
            },
            coded: self.size,
            visible: None,
            sample_aspect_ratio: None,
            color: None,
            chroma_location: None,
        }))
    }

    fn presentation_order(&self) -> bool {
        true
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.ended = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.out.clear();
        self.ended = false;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Reads {
    Pictures,
    Sound,
}

fn exported(file: &str, seconds: (i64, i64), reads: Reads) -> Result<serde_json::Value, String> {
    exported_with(
        &Arc::new(Encoders::default()),
        Arc::new(Gray),
        file,
        seconds,
        reads,
    )
}

pub(super) fn exported_with(
    encoders: &Arc<Encoders>,
    decoders: Arc<dyn VideoBackends>,
    file: &str,
    seconds: (i64, i64),
    reads: Reads,
) -> Result<serde_json::Value, String> {
    exported_at(encoders, decoders, file, seconds, (reads, None))
}

fn exported_at(
    encoders: &Arc<Encoders>,
    decoders: Arc<dyn VideoBackends>,
    file: &str,
    seconds: (i64, i64),
    (reads, loudness): (Reads, Option<export_options::LoudnessTarget>),
) -> Result<serde_json::Value, String> {
    let second = alpha2_time::TICKS_PER_SECOND;
    let (from, to) = seconds;
    let clips = |id: &str| {
        json!([{"id": id, "source_id": id,
            "timeline_range": {"start": 0, "end": (to - from) * second},
            "source_range": {"start": from * second, "end": to * second}}])
    };
    let (kind, clips) = match reads {
        Reads::Pictures => ("video", clips("s")),
        Reads::Sound => ("audio", clips("s")),
    };
    let project = json!({
        "schema_version": 1, "id": "cut", "name": "Cut",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "s", "locator": "s", "kind": kind}],
        "timeline": {"tracks": [{"id": "t", "name": "T", "kind": kind, "clips": clips}]}
    });
    let thread = std::thread::current().id();
    let output = temp_output(&format!("{file}-{from}-{reads:?}-{thread:?}.mkv"));
    let request = crate::ExportRequest {
        project_json: project.to_string(),
        assets: HashMap::from([("s".to_owned(), corpus(file).to_string_lossy().into_owned())]),
        output_path: output.to_string_lossy().into_owned(),
        video_codec: Some("vp9".into()),
        audio_codec: Some("aac".into()),
        include_audio: matches!(reads, Reads::Sound),
        loudness,
        ..crate::ExportRequest::default()
    };
    let answer = run_decoding(encoders, request, crate::RendererMode::Cpu, decoders);
    let _ = std::fs::remove_file(&output);
    answer
        .map(|outcome| serde_json::from_str(&outcome.report_json).expect("report"))
        .map_err(|error| format!("{error:?}"))
}

#[test]
fn a_whole_source_exports_to_its_end() {
    for file in ["h264-pcm-index-first.mov", "h264-pcm-index-first.mkv"] {
        for reads in [Reads::Pictures, Reads::Sound] {
            let report = exported(file, (0, 10), reads).expect(file);
            assert_eq!(report["frames"], 300, "{file} {reads:?}");
            assert_eq!(report["decodeDiagnostics"], json!([]), "{file} {reads:?}");
        }
    }
}

#[test]
fn a_cut_off_source_fails_the_export_that_reads_past_the_cut() {
    for file in [
        "h264-cut-inside-a-picture.mov",
        "h264-cut-between-pictures.mov",
        "h264-cut-inside-a-picture.mkv",
    ] {
        for reads in [Reads::Pictures, Reads::Sound] {
            exported(file, (0, 5), reads).expect(file);
            for clip in [(0, 10), (8, 10)] {
                let error = exported(file, clip, reads).expect_err(file);
                assert!(
                    error.contains("end of file"),
                    "{file} {reads:?} {clip:?}: {error}"
                );
            }
        }
    }
}

#[test]
fn an_export_counts_a_gap_that_became_silence_once() {
    for loudness in [
        None,
        Some(export_options::LoudnessTarget {
            target_lufs: -16.0,
            true_peak_ceiling_dbtp: None,
        }),
    ] {
        let report = exported_at(
            &Arc::new(Encoders::default()),
            Arc::new(Gray),
            "audio-gap.mkv",
            (0, 3),
            (Reads::Sound, loudness),
        )
        .expect("exported");
        assert_eq!(
            report["decodeDiagnostics"],
            json!([{"source": "s", "corruptPackets": 0, "videoGaps": 0,
                "concealedAudioSamples": 0, "timestampGapSamples": 48_000,
                "droppedAudioSamples": 0}]),
            "{loudness:?}"
        );
    }
}
