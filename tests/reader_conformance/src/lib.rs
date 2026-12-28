//! What the extraction reader delivers from every native media backend on the fixture corpus.
//!
//! A backend instantiates the cases with [`reader_conformance_tests!`] over its
//! [`alpha2_backend_conformance::Backend`]. Frames are presented on the CPU renderer, so the
//! delivered bytes are the same on every machine and pinned in `tests/golden/extract-recipe.json`.
//! A fixture the backend refuses ([`Backend::refuses`]) must fail as unsupported and is skipped.

#![allow(clippy::missing_panics_doc)]

use std::sync::Arc;

use alpha2_backend_conformance::{Backend, Outcome, corpus, video_or_refusal};
use alpha2_engine::extract::fixtures::{digest_descriptor, fnv1a, video_input};
use alpha2_engine::extract::{
    AudioInput, Descriptor, Direction, Emitter, Extractor, ExtractorError, FrameFrom, InputFrom,
    Pass, PassInfo, RequestInput, RunContext, VideoFormat, VideoInput,
};
use alpha2_host_pipeline::extract::{
    ReaderSupplier, VideoReader, displayed_size, present_for_extraction,
};
use alpha2_media::{CancelToken, Decoder, SourceId};
use alpha2_model::Project;
use alpha2_render::CpuRenderer;
use alpha2_time::{MediaTime, TimeRange};

/// A boxed decoder as a [`Decoder`], so readers take any backend's.
pub struct Boxed(pub Box<dyn alpha2_backend_conformance::VideoDecoder>);

impl Decoder for Boxed {
    fn streams(&self) -> &[alpha2_media::StreamInfo] {
        self.0.streams()
    }

    fn flush(&mut self) -> Result<(), alpha2_media::DecodeError> {
        self.0.flush()
    }

    fn seek(
        &mut self,
        request: alpha2_media::DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeResult, alpha2_media::DecodeError> {
        self.0.seek(request, cancel)
    }

    fn decode_next(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeEvent, alpha2_media::DecodeError> {
        self.0.decode_next(cancel)
    }
}

/// A reader over `name`, `None` when the backend refuses it as it says it does.
fn reader(backend: &dyn Backend, name: &str) -> Result<Option<VideoReader<Boxed>>, String> {
    // A refusal is checked on a decoder of its own: it may consume the first picture.
    if video_or_refusal(backend, name)?.is_none() {
        return Ok(None);
    }
    let decoder = backend
        .open_video(&corpus(name))
        .map_err(|error| format!("{name}: {error}"))?;
    let slack = decoder.presentation_slack();
    Ok(Some(VideoReader::new(
        Boxed(decoder),
        SourceId::new("v").expect("id"),
        slack,
        CancelToken::default(),
    )))
}

fn project() -> Project {
    Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

struct Deliveries {
    descriptor: Descriptor,
    frames: Vec<(i64, u32)>,
}

impl Extractor for Deliveries {
    fn describe(&self) -> &Descriptor {
        &self.descriptor
    }

    fn begin(&mut self, _context: &RunContext) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn pass(&mut self, _pass: &PassInfo) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn video(&mut self, frame: &VideoInput, _out: &mut Emitter) -> Result<(), ExtractorError> {
        self.frames
            .push((frame.time.ticks(), fnv1a(frame.bytes.iter().copied())));
        Ok(())
    }

    fn audio(&mut self, _block: &AudioInput, _out: &mut Emitter) -> Result<(), ExtractorError> {
        Ok(())
    }

    fn end(&mut self, _out: &mut Emitter) -> Result<(), ExtractorError> {
        Ok(())
    }
}

fn deliveries(
    backend: &dyn Backend,
    name: &str,
    range: (i64, i64),
    passes: Vec<Pass>,
    size: u32,
) -> Result<Option<Vec<(i64, u32)>>, String> {
    let Some(reader) = reader(backend, name)? else {
        return Ok(None);
    };
    let mut extractor = Deliveries {
        descriptor: digest_descriptor(video_input(VideoFormat::Rgba8, 960)),
        frames: Vec::new(),
    };
    let descriptor = extractor.descriptor.clone();
    let request = alpha2_engine::extract::ExtractRequest {
        extractor: descriptor.id.clone(),
        version: descriptor.version,
        params: serde_json::Map::new(),
        input: RequestInput {
            from: InputFrom::Source,
            source_id: Some(SourceId::new("v").expect("id")),
            range: TimeRange::new(MediaTime(range.0), MediaTime(range.1)).expect("range"),
            passes,
            size: Some(size),
            frame_rate: None,
            stream: None,
            sample_rate: None,
            channels: None,
            node: None,
            tap: None,
        },
        outputs: [(
            "digest".to_owned(),
            alpha2_model::DataSetId::new("d").expect("id"),
        )]
        .into(),
    };
    let renderer = CpuRenderer::new(1);
    let mut supplier = ReaderSupplier::<Boxed, Boxed>::new(&renderer, Some(reader), None);
    alpha2_host_pipeline::extract::run(
        &project(),
        request,
        &mut extractor,
        &mut supplier,
        None,
        &mut |_| Ok(()),
    )
    .map_err(|error| error.to_string())?;
    extractor.frames.sort_unstable();
    Ok(Some(extractor.frames))
}

/// A forward run delivers exactly the frames shown inside the range, by their own pts.
///
/// # Errors
/// What differed.
pub fn reader_delivers_the_frames_shown_inside_the_range(backend: &dyn Backend) -> Outcome {
    // vfr.mp4 presents frames at 0, 4000, 12000, 24000 and 40000 ticks.
    let Some(frames) = deliveries(backend, "vfr.mp4", (5_000, 30_000), vec![], 64)? else {
        return Ok(());
    };
    let times = frames.into_iter().map(|(time, _)| time).collect::<Vec<_>>();
    if times == [4_000, 12_000, 24_000] {
        Ok(())
    } else {
        Err(format!("vfr.mp4 delivered {times:?}"))
    }
}

/// Past the stream's end the reader answers that no frame exists, and the pass ends.
///
/// # Errors
/// What differed.
pub fn reader_ends_at_the_stream_end(backend: &dyn Backend) -> Outcome {
    let Some(frames) = deliveries(backend, "vfr.mp4", (30_000, 10_000_000), vec![], 64)? else {
        return Ok(());
    };
    let times = frames.into_iter().map(|(time, _)| time).collect::<Vec<_>>();
    if times == [24_000, 40_000] {
        Ok(())
    } else {
        Err(format!("vfr.mp4 delivered {times:?}"))
    }
}

/// A backward run delivers the same frames, with the same bytes, as a forward run.
///
/// # Errors
/// What differed.
pub fn reader_backward_equals_forward_reversed(backend: &dyn Backend) -> Outcome {
    let name = "h264-bt709-copy.mp4";
    let Some(forward) = deliveries(backend, name, (0, 1_000_000), vec![], 48)? else {
        return Ok(());
    };
    let last = forward.last().map_or(0, |(time, _)| *time);
    let backward = deliveries(
        backend,
        name,
        (0, 1_000_000),
        vec![Pass {
            start: MediaTime(last),
            direction: Direction::Backward,
        }],
        48,
    )?
    .unwrap_or_default();
    if forward.len() > 10 && forward == backward {
        Ok(())
    } else {
        Err(format!(
            "{name}: forward {} frames, backward {}",
            forward.len(),
            backward.len()
        ))
    }
}

/// Rotation and pixel aspect give the displayed size, and odd sizes round half up.
///
/// # Errors
/// What differed.
pub fn reader_delivers_the_displayed_size(backend: &dyn Backend) -> Outcome {
    let renderer = CpuRenderer::new(1);
    let mut failures = Vec::new();
    for name in [
        "rotation.mp4",
        "sar-16-15.mp4",
        "sar-16-15-rotation.mp4",
        "odd-dimensions.avi",
        "hdr-pq.mp4",
    ] {
        let Some(mut reader) = reader(backend, name)? else {
            continue;
        };
        let frame = reader
            .frame(FrameFrom::Start(MediaTime::ZERO), Direction::Forward)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("{name}: no frame"))?;
        let displayed = displayed_size(&frame);
        let delivered = present_for_extraction(&renderer, Arc::clone(&frame), MediaTime::ZERO, 100)
            .map_err(|error| format!("{name}: {error}"))?;
        let expected = alpha2_engine::extract::delivered_size(displayed, 100);
        if (delivered.width, delivered.height) != expected
            || delivered.rgba.len() != (expected.0 * expected.1 * 4) as usize
        {
            failures.push(format!(
                "{name}: delivered {}x{}, expected {expected:?}",
                delivered.width, delivered.height
            ));
        }
        let rotated = frame.orientation.rotation.swaps_axes();
        let wide = frame.visible_rect.width > frame.visible_rect.height;
        if name.contains("rotation") && rotated && (displayed.0 > displayed.1) == wide {
            failures.push(format!("{name}: displayed {displayed:?} is not turned"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// The frames' own times, the delivered bytes and the stream's presentation slack are the ones
/// pinned in `tests/golden/extract-recipe.json` (`ALPHA2_UPDATE_GOLDENS=1` rewrites it from a
/// backend that refuses none of them).
///
/// # Errors
/// What differed.
pub fn reader_bytes_match_the_pinned_recipe(backend: &dyn Backend) -> Outcome {
    let mut found = serde_json::Map::new();
    for name in [
        "h264-bt709-copy.mp4",
        "hevc-hvc1.mp4",
        "rotation.mp4",
        "sar-16-15.mp4",
        "hdr-pq.mp4",
    ] {
        let Some(frames) = deliveries(backend, name, (0, 40_000), vec![], 96)? else {
            continue;
        };
        let slack = backend
            .open_video(&corpus(name))
            .map_err(|error| format!("{name}: {error}"))?
            .presentation_slack();
        let frames = frames
            .iter()
            .map(|(time, hash)| serde_json::json!([time, format!("{hash:08x}")]))
            .collect::<Vec<_>>();
        found.insert(
            name.to_owned(),
            serde_json::json!({ "slack": slack.ticks(), "frames": frames }),
        );
    }
    let path = alpha2_backend_conformance::tests_dir().join("golden/extract-recipe.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&serde_json::Value::Object(found.clone())).expect("json")
    );
    if std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        std::fs::write(&path, &text).map_err(|error| error.to_string())?;
        return Ok(());
    }
    let pinned: serde_json::Map<String, serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?,
    )
    .map_err(|error| format!("{}: {error}", path.display()))?;
    // MPEG-4 Part 2: its inverse transform is not bit-exact across decoders.
    let inexact = ["rotation.mp4", "sar-16-15.mp4"];
    let times = |stream: Option<&serde_json::Value>| {
        let stream = stream?;
        let frames = stream["frames"].as_array()?;
        let times = frames.iter().map(|frame| frame[0].clone());
        Some((stream["slack"].clone(), times.collect::<Vec<_>>()))
    };
    let differ = found
        .iter()
        .filter(|(name, stream)| {
            if inexact.contains(&name.as_str()) && !backend.pins_inexact_codecs() {
                times(pinned.get(*name)) != times(Some(stream))
            } else {
                pinned.get(*name) != Some(stream)
            }
        })
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    if differ.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}: {differ:?} differ from the delivered bytes:\n{text}",
            path.display()
        ))
    }
}

/// Audio blocks at any position hold exactly the samples a decode from the start holds there.
///
/// # Errors
/// What differed.
pub fn reader_audio_blocks_match_a_linear_decode(backend: &dyn Backend) -> Outcome {
    let name = "audio-3.0.wav";
    let rate = 48_000;
    let open = || {
        backend
            .open_audio(&corpus(name), rate, None)
            .map_err(|error| format!("{name}: {error}"))
    };
    let mut linear = open()?;
    let cancel = CancelToken::default();
    let mut planes: Vec<Vec<f32>> = Vec::new();
    while planes.first().map_or(0, Vec::len) < 20_000 {
        match linear
            .decode_next(&cancel)
            .map_err(|error| error.to_string())?
        {
            alpha2_media::DecodeEvent::Audio(block) => {
                planes.resize(block.channels.len(), Vec::new());
                for (plane, more) in planes.iter_mut().zip(block.channels) {
                    plane.extend(more);
                }
            }
            alpha2_media::DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    let mut reader = alpha2_host_pipeline::extract::AudioReader::new(
        DecoderBox(open()?),
        SourceId::new("a").expect("id"),
        rate,
        cancel,
    );
    // The fixture holds 4800 frames; the last block runs past them into silence.
    for (start, frames) in [
        (1_000_i64, 500_u32),
        (1_500, 256),
        (0, 777),
        (2_345, 1_000),
        (4_500, 600),
    ] {
        let block = reader
            .block(start, frames, alpha2_engine::extract::AudioChannels::Source)
            .map_err(|error| error.to_string())?;
        let length = frames as usize;
        let from = usize::try_from(start).unwrap_or(0);
        let expected = planes
            .iter()
            .flat_map(|plane| {
                (from..from + length).map(|index| plane.get(index).copied().unwrap_or(0.0))
            })
            .collect::<Vec<f32>>();
        if block.samples != expected {
            return Err(format!(
                "{name}: block {start}+{frames} differs from the linear decode"
            ));
        }
    }
    Ok(())
}

/// A boxed audio decoder as a [`Decoder`].
pub struct DecoderBox(pub Box<dyn Decoder>);

impl Decoder for DecoderBox {
    fn streams(&self) -> &[alpha2_media::StreamInfo] {
        self.0.streams()
    }

    fn flush(&mut self) -> Result<(), alpha2_media::DecodeError> {
        self.0.flush()
    }

    fn seek(
        &mut self,
        request: alpha2_media::DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeResult, alpha2_media::DecodeError> {
        self.0.seek(request, cancel)
    }

    fn decode_next(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<alpha2_media::DecodeEvent, alpha2_media::DecodeError> {
        self.0.decode_next(cancel)
    }
}

/// Writes one test per reader case for `$backend`.
#[macro_export]
macro_rules! reader_conformance_tests {
    ($backend:expr) => {
        $crate::reader_conformance_tests!(@cases $backend;
            reader_delivers_the_frames_shown_inside_the_range,
            reader_ends_at_the_stream_end,
            reader_backward_equals_forward_reversed,
            reader_delivers_the_displayed_size,
            reader_bytes_match_the_pinned_recipe,
            reader_audio_blocks_match_a_linear_decode,
        );
    };
    (@cases $backend:expr; $($case:ident),* $(,)?) => {
        $(
            #[test]
            fn $case() {
                let backend = $backend;
                if let Err(failure) = $crate::$case(&backend) {
                    panic!("{failure}");
                }
            }
        )*
    };
}
