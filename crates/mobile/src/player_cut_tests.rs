use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;

use alpha2_container::{Packet, TrackInfo};
use alpha2_host_media::video_stream::{
    BackendError, BackendFrame, BackendImage, BackendKind, Poll, Submit, VideoDecodeBackend,
};
use alpha2_host_pipeline::export::SourceFrames;
use alpha2_media::{Plane, YuvFormat};

use super::tests::{SECOND, project_json, test_session};
use super::*;

const FRAME: i64 = SECOND / 30;
const MOST_REORDERED: usize = 4;

#[derive(Clone, Default)]
struct Decoders {
    opened: Arc<AtomicUsize>,
    packets: Arc<AtomicUsize>,
}

impl VideoBackends for Decoders {
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        self.opened.fetch_add(1, Ordering::Relaxed);
        let video = track.video.as_ref().expect("a video track");
        Ok(Box::new(Decoder {
            packets: Arc::clone(&self.packets),
            kind,
            size: (video.width, video.height),
            queued: VecDeque::new(),
            ended: false,
        }))
    }
}

struct Decoder {
    packets: Arc<AtomicUsize>,
    kind: BackendKind,
    size: (u32, u32),
    queued: VecDeque<i64>,
    ended: bool,
}

impl VideoDecodeBackend for Decoder {
    fn kind(&self) -> BackendKind {
        self.kind
    }

    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        self.packets.fetch_add(1, Ordering::Relaxed);
        self.queued.push_back(packet.pts);
        self.queued.make_contiguous().sort_unstable();
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        if self.queued.is_empty() && self.ended {
            return Ok(Poll::Drained);
        }
        if !self.ended && self.queued.len() < MOST_REORDERED {
            return Ok(Poll::Pending);
        }
        let Some(pts) = self.queued.pop_front() else {
            return Ok(Poll::Pending);
        };
        let (width, height) = self.size;
        let plane = |value: u8, width: u32, height: u32| Plane {
            bytes: bytes::Bytes::from(vec![value; (width * height) as usize]),
            stride: width,
            width,
            height,
        };
        let half = (width.div_ceil(2), height.div_ceil(2));
        Ok(Poll::Frame(BackendFrame {
            pts,
            image: BackendImage::Cpu {
                format: YuvFormat::I420,
                planes: vec![
                    plane(64, width, height),
                    plane(128, half.0, half.1),
                    plane(128, half.0, half.1),
                ],
            },
            coded: self.size,
            visible: None,
            sample_aspect_ratio: None,
            color: None,
            chroma_location: None,
        }))
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.ended = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.queued.clear();
        self.ended = false;
        Ok(())
    }
}

fn cut_into(pieces: i64) -> Showing {
    let edges = |piece: i64| piece * 30 / pieces * FRAME;
    let clips = (0..pieces).map(|piece| {
        let range = serde_json::json!({"start": edges(piece), "end": edges(piece + 1)});
        serde_json::json!({"id": format!("c{piece}"), "source_id": "a",
            "timeline_range": range, "source_range": range})
    });
    let mut project: serde_json::Value =
        serde_json::from_str(&project_json(&[("a", "a.mp4")])).expect("JSON");
    project["timeline"]["tracks"][0]["clips"] = clips.collect::<Vec<_>>().into();
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/h264-long-gop.mp4");
    let request = PlayerRequest {
        project_json: project.to_string(),
        assets: HashMap::from([("a".to_owned(), file.to_string_lossy().into_owned())]),
        ..PlayerRequest::default()
    };
    Showing::new(request, Vec::new(), 0).expect("loads")
}

fn played(pieces: i64) -> (usize, usize) {
    let engine = Alpha2::new(crate::EngineConfig::default());
    let decoders = Decoders::default();
    let mut session = test_session(&engine);
    session.video = Some(Arc::new(decoders.clone()));
    let showing = cut_into(pieces);
    let mut sources = sources(&session, &showing, Arc::new(showing.providers()), None);
    for frame in 0..30 {
        let time = MediaTime::from_ticks(frame * FRAME);
        sources.park_finished(time);
        for need in showing.snapshot.frame_needs(time).expect("needs") {
            let index = u64::try_from(frame).expect("frame");
            sources
                .frame(&need, index, &CancelToken::default())
                .expect("a frame");
        }
    }
    (
        decoders.opened.load(Ordering::Relaxed),
        decoders.packets.load(Ordering::Relaxed),
    )
}

#[test]
fn a_recording_cut_into_pieces_plays_from_one_open_file() {
    let whole = played(1);
    assert_eq!(whole.0, 1);
    assert_eq!(played(4), whole);
}
