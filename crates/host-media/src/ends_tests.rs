use std::path::Path;
use std::sync::{Arc, Mutex};

use alpha2_test_support::corpus;

use super::*;
use crate::remote::{
    DEFAULT_CACHE_BYTES, RangeRequest, RangeResponse, RangeTransport, RemoteSession,
    ResponseHeaders, TransportFailure,
};

const MIB: u64 = 1024 * 1024;

struct Served {
    bytes: Vec<u8>,
    furthest: Mutex<u64>,
}

impl RangeTransport for Served {
    fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure> {
        let total = self.bytes.len() as u64;
        let last = request.last.min(total - 1);
        {
            let mut furthest = self.furthest.lock().expect("lock");
            *furthest = last.max(*furthest);
        }
        let range = usize::try_from(request.first).expect("offset")
            ..=usize::try_from(last).expect("offset");
        Ok(RangeResponse {
            status: 206,
            headers: ResponseHeaders {
                content_range: Some(format!("bytes {}-{last}/{total}", request.first)),
                etag: Some("\"v1\"".into()),
                ..ResponseHeaders::default()
            },
            body: Box::new(std::io::Cursor::new(self.bytes[range].to_vec())),
        })
    }
}

fn remote_end_and_furthest_byte(bytes: Vec<u8>) -> (Option<MediaTime>, u64) {
    let served = Arc::new(Served {
        bytes,
        furthest: Mutex::new(0),
    });
    let session = RemoteSession::new(
        Arc::clone(&served) as Arc<dyn RangeTransport>,
        CancelToken::default(),
        DEFAULT_CACHE_BYTES,
    );
    let object = session.open("https://media.example/take").expect("probe");
    let ends = media_ends(&SourceLocation::Remote(object), &CancelToken::default())
        .expect("measured")
        .expect("a container");
    let furthest = *served.furthest.lock().expect("lock");
    (ends.file, furthest)
}

fn read(name: &str) -> Vec<u8> {
    std::fs::read(corpus(name)).expect("corpus file")
}

fn local_end(path: &Path) -> Option<MediaTime> {
    media_ends(&path.into(), &CancelToken::default())
        .expect("measured")
        .expect("a container")
        .file
}

fn padded_to(mut file: Vec<u8>, length: u64) -> Vec<u8> {
    let rest = length - file.len() as u64;
    file.extend_from_slice(&u32::try_from(rest).expect("box size").to_be_bytes());
    file.extend_from_slice(b"free");
    file.resize(usize::try_from(length).expect("length"), 0);
    file
}

#[test]
fn a_large_remote_file_that_must_be_counted_has_no_length() {
    let frames = read("audio-adts.aac");
    let copies = usize::try_from(MAX_COUNTED_REMOTE_BYTES).expect("bytes") / frames.len() + 1;
    let (end, furthest) = remote_end_and_furthest_byte(frames.repeat(copies));
    assert_eq!(end, None);
    assert!(furthest < 4 * MIB, "byte {furthest} was read");

    let indexed = padded_to(read("h264-bt709-copy.mp4"), MAX_COUNTED_REMOTE_BYTES + MIB);
    let (end, _) = remote_end_and_furthest_byte(indexed);
    assert_eq!(end, Some(MediaTime::from_ticks(240_000)));
}

#[test]
fn a_remote_file_within_the_limit_is_as_long_as_the_same_file_on_disk() {
    for name in ["audio-adts-rate-change.aac", "audio-mp3-mpeg2-id3v1.mp3"] {
        let (end, _) = remote_end_and_furthest_byte(read(name));
        assert!(end.is_some(), "{name}");
        assert_eq!(end, local_end(&corpus(name)), "{name}");
    }
}

#[test]
fn a_measurement_stops_at_its_cancel() {
    let cancel = CancelToken::default();
    cancel.cancel();
    let ends = media_ends(&corpus("audio-adts.aac").into(), &cancel);
    assert_eq!(ends, Err(DecodeError::Cancelled));
}

#[test]
fn every_corpus_file_starts_and_ends_where_the_evidence_table_says() {
    let table =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/cases/media-evidence-corpus.json");
    let table: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(table).expect("table")).expect("JSON");
    let files = table["files"].as_array().expect("files");
    assert!(files.len() > 150, "{} files", files.len());
    for case in files {
        let name = case["file"].as_str().expect("file");
        if Path::new(name).extension().is_some_and(|kind| kind == "ts") {
            continue;
        }
        let ends = media_ends(&corpus(name).into(), &CancelToken::default())
            .expect("measured")
            .expect("a container");
        assert_eq!(
            [ends.start, ends.file].map(|at| at.map(MediaTime::ticks)),
            [&case["start_ticks"], &case["duration_ticks"]].map(serde_json::Value::as_i64),
            "{name}"
        );
    }
}

#[test]
fn a_failed_read_is_an_error_and_not_an_end() {
    for name in [
        "audio-adts.aac",
        "audio-mp3-mpeg2-id3v1.mp3",
        "h264-bt709-copy.mkv",
    ] {
        let bytes = read(name);
        let mut failures = 0;
        for eighth in 0..8 {
            let at = bytes.len() as u64 * eighth / 8;
            let (source, failed) = alpha2_test_support::FailsOnce::at(at, bytes.clone());
            let ends = source_ends(source, true, &CancelToken::default());
            if failed.load(std::sync::atomic::Ordering::Relaxed) {
                assert!(matches!(&ends, Err(DecodeError::Adapter(_))), "{ends:?}");
                failures += 1;
            } else {
                let file = ends.expect("measured").expect("a container").file;
                assert_eq!(file, local_end(&corpus(name)), "{name}");
            }
        }
        assert!(failures > 0, "{name}");
    }
}

#[test]
fn sound_ends_with_the_pictures_when_it_is_less_than_a_millisecond_longer() {
    let at = |ticks: i64| Some(MediaTime::from_ticks(ticks));
    for (pictures, sound, end) in [
        (at(148_000), at(148_001), at(148_000)),
        (at(148_000), at(148_119), at(148_000)),
        (at(148_000), at(148_120), at(148_120)),
        (at(148_000), at(148_240), at(148_240)),
        (at(148_000), at(140_000), at(148_000)),
        (at(148_000), None, at(148_000)),
        (None, at(148_001), at(148_001)),
        (None, None, None),
    ] {
        assert_eq!(file_end(pictures, sound), end, "{pictures:?} {sound:?}");
    }
}
