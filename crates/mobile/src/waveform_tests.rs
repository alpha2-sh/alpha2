use std::path::Path;
use std::time::Duration;

use alpha2_audio::WaveformSummary;
use alpha2_host_media::audio_stream::{PcmOnly, WithPcm};
use alpha2_media::CancelToken;

use super::*;
use crate::samples::floats;
use crate::session::EngineConfig;

const RATE: u32 = 48_000;
const PERIOD: u32 = 100;
const LEFT: i16 = 16_384;
const RIGHT: i16 = 8_192;

fn square_wave(path: &Path, frames: u32) {
    let bytes = frames * 4;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend([1, 0, 2, 0]);
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 4).to_le_bytes());
    wav.extend([4, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for frame in 0..frames {
        let sign: i16 = if frame % PERIOD < PERIOD / 2 { 1 } else { -1 };
        wav.extend((sign * LEFT).to_le_bytes());
        wav.extend((sign * RIGHT).to_le_bytes());
    }
    std::fs::write(path, wav).expect("wav");
}

fn request(path: &Path, base_bucket: u32, levels: u32) -> WaveformRequest {
    WaveformRequest {
        path: path.to_string_lossy().into_owned(),
        stream: None,
        base_bucket,
        levels,
    }
}

fn pcm_summary(request: &WaveformRequest) -> Result<Waveform, Alpha2Error> {
    summarize(
        request,
        std::sync::Arc::new(WithPcm(PcmOnly)),
        (&PauseGate::default(), &CancelToken::default()),
    )
}

fn within<R: Send + 'static>(seconds: u64, body: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(body());
    });
    wait.recv_timeout(Duration::from_secs(seconds))
        .expect("returned in time")
}

#[test]
fn a_waveform_of_a_tone_has_its_peaks_and_rms() {
    let dir = alpha2_test_support::scratch_dir("waveform-tone");
    let path = dir.join("tone.wav");
    square_wave(&path, RATE);
    let engine = Alpha2::new(EngineConfig::default());
    let handle = engine.waveform(request(&path, 1_000, 3)).expect("started");
    let waveform = within(60, move || pollster::block_on(handle.outcome())).expect("waveform");
    assert_eq!(waveform.frames, u64::from(RATE));
    assert_eq!(waveform.sample_rate, RATE);
    let sizes = waveform
        .levels
        .iter()
        .map(|level| (level.bucket_samples, level.channels[0].len() / 12))
        .collect::<Vec<_>>();
    assert_eq!(sizes, [(1_000, 48), (4_000, 12), (16_000, 3)]);
    for level in &waveform.levels {
        assert_eq!(level.channels.len(), 2);
        for (channel, amplitude) in level.channels.iter().zip([0.5_f32, 0.25]) {
            for bucket in floats(channel).chunks(3) {
                assert_eq!(bucket, [-amplitude, amplitude, amplitude]);
            }
        }
    }
}

#[test]
fn a_waveform_says_where_its_sound_starts() {
    for (name, start_sample, frames) in [
        ("audio-surround-offset.mov", 2_400, 4_800),
        ("audio-quad.wav", 0, 4_800),
    ] {
        let summary = pcm_summary(&request(&alpha2_test_support::corpus(name), 480, 1));
        let summary = summary.expect(name);
        assert_eq!(
            (summary.start_sample, summary.frames),
            (start_sample, frames),
            "{name}"
        );
    }
}

#[test]
fn the_levels_are_the_browser_modules_summary_of_the_same_samples() {
    let dir = alpha2_test_support::scratch_dir("waveform-same");
    let path = dir.join("tone.wav");
    square_wave(&path, 10_007);
    let waveform = pcm_summary(&request(&path, 7, 4)).expect("waveform");
    let (left, right): (Vec<f32>, Vec<f32>) = (0..10_007)
        .map(|frame| {
            let sign = if frame % PERIOD < PERIOD / 2 {
                1.0
            } else {
                -1.0
            };
            (
                sign * f32::from(LEFT) / 32_768.0,
                sign * f32::from(RIGHT) / 32_768.0,
            )
        })
        .unzip();
    let mut direct = WaveformSummary::new(2, 7, 4).expect("shape");
    direct.push(&[&left, &right]).expect("block");
    let direct = direct.finish();
    assert_eq!(waveform.frames, direct.frames);
    assert_eq!(waveform.levels.len(), direct.levels.len());
    for (level, expected) in waveform.levels.iter().zip(&direct.levels) {
        assert_eq!(level.bucket_samples, expected.bucket_samples as u64);
        let triples = expected
            .channels
            .iter()
            .map(|buckets| {
                buckets
                    .iter()
                    .flat_map(|bucket| [bucket.min, bucket.max, bucket.rms])
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let channels = level
            .channels
            .iter()
            .map(|channel| floats(channel))
            .collect::<Vec<_>>();
        assert_eq!(channels, triples);
    }
}

#[test]
fn a_file_without_audio_is_refused() {
    let video = alpha2_test_support::corpus("video-only.mp4");
    match pcm_summary(&request(&video, 1_000, 2)) {
        Err(Alpha2Error::Unsupported { reason }) => {
            assert_eq!(reason, "the file has no audio stream");
        }
        other => panic!("{other:?}"),
    }
    let mut second = request(&alpha2_test_support::corpus("audio-quad.wav"), 1_000, 2);
    second.stream = Some(1);
    match pcm_summary(&second) {
        Err(Alpha2Error::Unsupported { reason }) => {
            assert_eq!(reason, "the file has no audio stream 1");
        }
        other => panic!("{other:?}"),
    }
    match pcm_summary(&request(
        Path::new("/nonexistent/alpha2/tone.wav"),
        1_000,
        2,
    )) {
        Err(error) => assert_eq!(error.code(), "MISSING_INPUT"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_request_out_of_shape_is_refused_before_it_starts() {
    let engine = Alpha2::new(EngineConfig::default());
    for (base_bucket, levels) in [(0, 1), (1, 0), (1, 17)] {
        let refused = engine.waveform(request(Path::new("tone.wav"), base_bucket, levels));
        assert!(
            matches!(refused, Err(Alpha2Error::InvalidInput { .. })),
            "{base_bucket} {levels}"
        );
    }
    assert!(matches!(
        engine.waveform(request(Path::new(""), 1, 1)),
        Err(Alpha2Error::InvalidInput { .. })
    ));
}

#[test]
fn a_cancel_settles_the_job() {
    let dir = alpha2_test_support::scratch_dir("waveform-cancel");
    let path = dir.join("long.wav");
    square_wave(&path, RATE * 30);
    let engine = Alpha2::new(EngineConfig::default());
    let handle = engine.waveform(request(&path, 1_000, 2)).expect("started");
    handle.cancel();
    let waiting = Arc::clone(&handle);
    let outcome = within(60, move || pollster::block_on(waiting.outcome()));
    assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
    assert!(handle.is_finished());

    let cancelled = CancelToken::default();
    cancelled.cancel();
    assert!(matches!(
        summarize(
            &request(&path, 1_000, 2),
            std::sync::Arc::new(WithPcm(PcmOnly)),
            (&PauseGate::default(), &cancelled)
        ),
        Err(Alpha2Error::Aborted)
    ));
}

#[test]
fn a_paused_engine_holds_a_waveform() {
    let dir = alpha2_test_support::scratch_dir("waveform-paused");
    let path = dir.join("tone.wav");
    square_wave(&path, RATE);
    let engine = Alpha2::new(EngineConfig::default());
    engine.pause();
    let handle = engine.waveform(request(&path, 1_000, 2)).expect("started");
    std::thread::sleep(Duration::from_millis(300));
    assert!(!handle.is_finished());
    engine.resume();
    let waveform = within(60, move || pollster::block_on(handle.outcome())).expect("waveform");
    assert_eq!(waveform.frames, u64::from(RATE));
}

#[test]
fn a_cancel_ends_a_held_waveform() {
    let dir = alpha2_test_support::scratch_dir("waveform-paused-cancel");
    let path = dir.join("tone.wav");
    square_wave(&path, RATE);
    let engine = Alpha2::new(EngineConfig::default());
    engine.pause();
    let handle = engine.waveform(request(&path, 1_000, 2)).expect("started");
    std::thread::sleep(Duration::from_millis(100));
    handle.cancel();
    let outcome = within(60, move || pollster::block_on(handle.outcome()));
    assert!(matches!(outcome, Err(Alpha2Error::Aborted)), "{outcome:?}");
}
