use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use alpha2_host_media::remote::{
    BLOCK_BYTES, MIN_CACHE_BYTES, RangeRequest, RangeResponse, RangeTransport, RemoteSession,
    ResponseHeaders, SourceLocation, TransportFailure,
};

use super::*;

struct Ranges {
    bytes: Vec<u8>,
    answered: AtomicUsize,
    refused_from: AtomicUsize,
    changed: AtomicBool,
}

impl RangeTransport for Ranges {
    fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure> {
        let index = self.answered.fetch_add(1, Ordering::AcqRel);
        if index >= self.refused_from.load(Ordering::Acquire) {
            return Ok(RangeResponse {
                status: 403,
                headers: ResponseHeaders::default(),
                body: Box::new(std::io::empty()),
            });
        }
        let total = self.bytes.len() as u64;
        let last = request.last.min(total - 1);
        let tag = if self.changed.load(Ordering::Acquire) {
            "\"two\""
        } else {
            "\"one\""
        };
        let range = usize::try_from(request.first).expect("offset")
            ..=usize::try_from(last).expect("offset");
        Ok(RangeResponse {
            status: 206,
            headers: ResponseHeaders {
                content_range: Some(format!("bytes {}-{last}/{total}", request.first)),
                etag: Some(tag.into()),
                ..ResponseHeaders::default()
            },
            body: Box::new(std::io::Cursor::new(self.bytes[range].to_vec())),
        })
    }
}

fn remote(path: &Path) -> (Arc<Ranges>, RemoteSession, SourceLocation) {
    remote_cached_in(path, MIN_CACHE_BYTES)
}

fn remote_cached_in(path: &Path, cache_bytes: u64) -> (Arc<Ranges>, RemoteSession, SourceLocation) {
    let transport = Arc::new(Ranges {
        bytes: fs::read(path).expect("the file"),
        answered: AtomicUsize::new(0),
        refused_from: AtomicUsize::new(usize::MAX),
        changed: AtomicBool::new(false),
    });
    let session = RemoteSession::new(
        Arc::clone(&transport) as Arc<dyn RangeTransport>,
        CancelToken::default(),
        cache_bytes,
    );
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("a name");
    let object = session
        .open(&format!("https://media.example/{name}?signature=secret"))
        .expect("the probe");
    (transport, session, SourceLocation::Remote(object))
}

/// A WAV of `seconds` of stereo 16-bit PCM at 48 kHz, several blocks long.
fn long_wav(name: &str, seconds: u32) -> alpha2_test_support::ScratchDir {
    let directory = alpha2_test_support::scratch_dir(name);
    let frames = 48_000 * seconds;
    let data = frames * 4;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16_u32.to_le_bytes());
    bytes.extend_from_slice(&1_u16.to_le_bytes());
    bytes.extend_from_slice(&2_u16.to_le_bytes());
    bytes.extend_from_slice(&48_000_u32.to_le_bytes());
    bytes.extend_from_slice(&(48_000_u32 * 4).to_le_bytes());
    bytes.extend_from_slice(&4_u16.to_le_bytes());
    bytes.extend_from_slice(&16_u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    for frame in 0..frames {
        let sample = i16::try_from(frame % 20_000).expect("fits").to_le_bytes();
        bytes.extend_from_slice(&sample);
        bytes.extend_from_slice(&sample);
    }
    fs::write(directory.join("long.wav"), bytes).expect("write");
    directory
}

type Blocks = Vec<(i64, Vec<Vec<f32>>)>;

fn audio_of(source: impl Into<SourceLocation>) -> Result<Blocks, DecodeError> {
    let cancel = CancelToken::default();
    let mut decoder = NativeAudioDecoder::open(source, 48_000)?;
    let mut blocks = Vec::new();
    loop {
        match decoder.decode_next(&cancel)? {
            DecodeEvent::Audio(block) => blocks.push((block.start_sample, block.channels)),
            DecodeEvent::EndOfStream => return Ok(blocks),
            _ => {}
        }
    }
}

fn frames_of(source: impl Into<SourceLocation>) -> Vec<(i64, Vec<u8>)> {
    let cancel = CancelToken::default();
    let mut decoder = NativeDecoder::open(source).expect("a decoder");
    let mut frames = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("a frame") {
            DecodeEvent::Video(frame) => frames.push((
                frame.pts.ticks(),
                frame
                    .planes
                    .iter()
                    .flat_map(|plane| plane.bytes.iter().copied())
                    .collect(),
            )),
            DecodeEvent::EndOfStream => return frames,
            _ => {}
        }
    }
}

#[test]
fn a_remote_source_decodes_as_its_file_does() {
    crate::require_pinned_ffmpeg_for_tests();
    for name in ["h264-1080p.mp4", "vp9-alpha.webm", "h264-bt709-copy.mp4"] {
        let path = corpus(name);
        let (_transport, _session, location) = remote(&path);
        assert_eq!(
            format!("{:?}", probe(&location).expect("probe")),
            format!("{:?}", probe(&path).expect("probe")),
            "{name}"
        );
        assert!(
            frames_of(&location) == frames_of(&path),
            "{name}: the frames differ"
        );
    }
    let wav = long_wav("remote-decodes", 3);
    let path = wav.join("long.wav");
    let (_transport, session, location) = remote(&path);
    assert!(
        audio_of(&location).expect("remote audio") == audio_of(&path).expect("file audio"),
        "the audio differs"
    );
    assert!(
        session.counts().requests > 1,
        "read by range past the first block"
    );
}

#[test]
fn a_source_that_changes_while_it_is_read_fails_the_decode() {
    crate::require_pinned_ffmpeg_for_tests();
    let wav = long_wav("remote-changes", 60);
    let (transport, _session, location) = remote(&wav.join("long.wav"));
    let cancel = CancelToken::default();
    let mut decoder = NativeAudioDecoder::open(&location, 48_000).expect("the decoder opens");
    transport.changed.store(true, Ordering::Release);
    let failed = loop {
        match decoder.decode_next(&cancel) {
            Ok(DecodeEvent::EndOfStream) => panic!("the change was not seen"),
            Ok(_) => {}
            Err(error) => break error,
        }
    };
    let DecodeError::Source(failure) = failed else {
        panic!("not a source failure: {failed:?}");
    };
    assert_eq!(failure.code, "MEDIA_CHANGED");
    assert!(!failure.message.contains("secret"), "{}", failure.message);
    let (transport, _session, location) = remote(&wav.join("long.wav"));
    transport.changed.store(true, Ordering::Release);
    let refused = NativeAudioDecoder::open(&location, 48_000)
        .err()
        .expect("a change while probing fails the open");
    assert!(
        matches!(&refused, DecodeError::Source(failure) if failure.code == "MEDIA_CHANGED"),
        "{refused:?}"
    );
}

#[test]
fn a_copy_plan_reads_no_further_than_its_range() {
    const RUNS: i64 = 400;
    crate::require_pinned_ffmpeg_for_tests();
    let times = |frames: std::ops::Range<i64>| {
        frames
            .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30))
            .collect::<Vec<_>>()
    };
    let plan = |source: &SourceLocation, frames: &[MediaTime], start: i64| {
        let request = crate::PacketCopyRequest {
            source,
            frame_times: frames,
            width: 128,
            height: 96,
            codec: NativeVideoCodec::H264,
            container: alpha2_media::Container::Mp4,
            color: ColorMetadata::EXPORT,
            output_start: MediaTime::from_ticks(start),
            audio: None,
        };
        crate::plan_packet_copy(&request).expect("a run")
    };
    let short = SourceLocation::from(corpus("h264-bt709-copy.mp4"));
    let frames = times(0..60);
    let runs = (0..RUNS)
        .map(|run| plan(&short, &frames, run * 2 * alpha2_time::TICKS_PER_SECOND))
        .collect();
    let directory = alpha2_test_support::scratch_dir("remote-copy-plan");
    let long = directory.join("long.mp4");
    crate::copy_packets(
        &crate::PacketCopy::join(runs).expect("joined runs"),
        &long,
        alpha2_media::Container::Mp4,
        crate::CopyAudio::None,
        &CancelToken::default(),
        &mut |_| {},
    )
    .expect("a long source");
    let length = fs::metadata(&long).expect("the source").len();
    let (_transport, session, location) = remote(&long);
    plan(&location, &times(0..30), 0);
    let read = session.counts().bytes;
    assert!(
        read < length / 2,
        "{read} of {length} bytes read for the first second of {} s",
        2 * RUNS
    );
}

fn assert_no_refusal_is_taken_for_a_fact<T: PartialEq + std::fmt::Debug>(
    path: &Path,
    read: impl Fn(&SourceLocation) -> Result<T, DecodeError>,
) {
    let one_block = BLOCK_BYTES;
    let whole = read(&SourceLocation::from(path)).expect("the file is read");
    let (transport, _session, location) = remote_cached_in(path, one_block);
    assert_eq!(read(&location).as_ref(), Ok(&whole));
    let answers = transport.answered.load(Ordering::Acquire);
    assert!(answers > 1, "{answers} answers");
    let mut refused = 0;
    for from in 1..answers {
        let (transport, _session, location) = remote_cached_in(path, one_block);
        transport.refused_from.store(from, Ordering::Release);
        match read(&location) {
            Err(DecodeError::Source(failure)) => {
                assert_eq!(failure.code, "MEDIA_REJECTED");
                refused += 1;
            }
            other => assert_eq!(other.as_ref(), Ok(&whole), "refused from answer {from}"),
        }
    }
    assert!(refused > 0, "no read was refused in {answers} answers");
}

#[test]
fn a_photo_whose_orientation_cannot_be_read_fails_the_probe() {
    crate::require_pinned_ffmpeg_for_tests();
    let directory = alpha2_test_support::scratch_dir("remote-photo");
    let photo = directory.join("photo.jpg");
    let turned = fs::read(corpus("exif-orientation-6.jpg")).expect("the photo");
    let comment = [&[0xff, 0xfe, 0xff, 0xff][..], &vec![0; 0xffff - 2]].concat();
    let bytes = [&turned[..2], &comment.repeat(6), &turned[2..]].concat();
    fs::write(&photo, bytes).expect("write");
    let orientation = |source: &SourceLocation| {
        let probed = probe(source)?;
        Ok(probed
            .selected_video_stream()
            .expect("a picture")
            .orientation)
    };
    assert_eq!(
        orientation(&SourceLocation::from(&photo)),
        orientation(&SourceLocation::from(corpus("exif-orientation-6.jpg")))
    );
    assert_ne!(
        orientation(&SourceLocation::from(&photo)),
        Ok(alpha2_media::Orientation::default())
    );
    assert_no_refusal_is_taken_for_a_fact(&photo, orientation);
    assert_no_refusal_is_taken_for_a_fact(&photo, |source| {
        crate::file_facts(source, true, &CancelToken::default())
    });
}

#[test]
fn a_transport_stream_whose_end_cannot_be_read_fails_the_probe() {
    crate::require_pinned_ffmpeg_for_tests();
    let directory = alpha2_test_support::scratch_dir("remote-transport-stream");
    let path = directory.join("long.ts");
    let bytes = fs::read(corpus("ts-offset-100.ts")).expect("the stream");
    fs::write(&path, bytes.repeat(24)).expect("write");
    assert_no_refusal_is_taken_for_a_fact(&path, |source| {
        crate::file_facts(source, false, &CancelToken::default())
    });
}

#[test]
fn a_photo_whose_header_is_cut_has_no_orientation() {
    let directory = alpha2_test_support::scratch_dir("cut-photo");
    let photo = directory.join("photo.jpg");
    let bytes = fs::read(corpus("exif-orientation-6.jpg")).expect("the photo");
    fs::write(&photo, &bytes[..60]).expect("write");
    assert_eq!(
        crate::decode::still_info(&SourceLocation::from(&photo)),
        Ok(None)
    );
}

#[test]
fn a_remote_file_is_cut_off_as_a_local_one_is() {
    for (name, cut) in [
        ("h264-cut-between-pictures.mov", true),
        ("h264-cut-inside-a-picture.mkv", true),
        ("h264-pcm-index-first.mov", false),
        ("h264-pcm-index-first.mkv", false),
    ] {
        let (_transport, _session, source) = remote(&corpus(name));
        let mut decoder = NativeDecoder::open(source).expect(name);
        let failed = loop {
            match decoder.decode_next(&CancelToken::default()) {
                Ok(DecodeEvent::EndOfStream) => break false,
                Ok(_) => {}
                Err(DecodeError::Damaged(_)) => break true,
                Err(error) => panic!("{name}: {error}"),
            }
        };
        assert_eq!(failed, cut, "{name}");
    }
}
