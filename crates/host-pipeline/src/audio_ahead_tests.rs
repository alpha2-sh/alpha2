use std::sync::atomic::AtomicBool;

use alpha2_engine::AudioNeed;
use alpha2_host_media::DecodedAudioSources;
use alpha2_media::{AudioBlockProvider, AudioSpan, SourceId};

use super::*;
use crate::project_audio::ProjectAudioRequest;
use crate::project_audio::tests::{CollectSink, audio_project, decoded};

const WINDOW: ExportAudioWindow = ExportAudioWindow {
    start_sample: 1_000,
    frames: 10_000,
};

struct Watched<F> {
    audio: DecodedAudioSources,
    before: F,
    _held: Arc<()>,
}

impl<F> AudioBlockProvider for Watched<F> {
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        start: i64,
        frames: usize,
    ) -> Option<AudioSpan<'_>> {
        self.audio.block(source, stream, start, frames)
    }
}

impl<F: FnMut() -> Result<(), &'static str>> ProjectAudioSources for Watched<F> {
    fn prepare(
        &mut self,
        _needs: &[AudioNeed],
        _cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        (self.before)().map_err(Into::into)
    }
}

fn ahead(
    before: impl FnMut() -> Result<(), &'static str> + Send + 'static,
    cancel: &CancelToken,
) -> (AudioAhead, Arc<()>) {
    let snapshot = audio_project(0.5);
    let renderer = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
    let held = Arc::new(());
    let sources = Watched {
        audio: decoded(0.8, 48_000),
        before,
        _held: Arc::clone(&held),
    };
    let ahead = AudioAhead::spawn(renderer, snapshot, sources, WINDOW, cancel).expect("a thread");
    (ahead, held)
}

#[test]
fn blocks_equal_an_inline_mix() {
    let snapshot = audio_project(0.5);
    let mut sink = CollectSink::default();
    crate::render_project_audio(
        &snapshot,
        &ProjectAudioRequest {
            channels: 2,
            start_sample: WINDOW.start_sample,
            total_frames: WINDOW.frames,
            block_sizes: &[1_024],
            taps: &[],
        },
        &mut decoded(0.8, 48_000),
        &mut sink,
        &CancelToken::default(),
    )
    .expect("an inline mix");

    let (mut ahead, _) = ahead(|| Ok(()), &CancelToken::default());
    let (mut samples, mut starts) = (Vec::new(), Vec::new());
    while let Some(next) = ahead.next_block().expect("a block") {
        starts.push(next.block.start_sample);
        samples.extend_from_slice(&next.block.channels[0]);
    }
    assert!(ahead.next_block().expect("the end stays").is_none());
    assert!(ahead.finish().is_ok());
    assert_eq!(starts, sink.starts);
    assert_eq!(samples, sink.samples);
}

#[test]
fn an_error_arrives_in_its_place() {
    let mut calls = 0;
    let (mut ahead, _) = ahead(
        move || {
            calls += 1;
            if calls > 6 {
                Err("a torn file")
            } else {
                Ok(())
            }
        },
        &CancelToken::default(),
    );
    for _ in 0..6 {
        assert!(
            ahead
                .next_block()
                .expect("a block before the error")
                .is_some()
        );
    }
    let error = ahead.next_block().expect_err("the seventh block");
    assert!(error.to_string().contains("a torn file"), "{error}");
}

#[test]
fn dropping_it_ends_a_waiting_thread() {
    let cancel = CancelToken::default();
    let (mut ahead, held) = ahead(|| Ok(()), &cancel);
    assert!(ahead.next_block().expect("a block").is_some());
    drop(ahead);
    assert_eq!(Arc::strong_count(&held), 1);
    assert!(!cancel.is_cancelled());
}

#[test]
fn a_cancel_ends_the_wait_for_a_block() {
    let cancel = CancelToken::default();
    let gate = Arc::new(AtomicBool::new(false));
    let open = Arc::clone(&gate);
    let (mut ahead, _) = ahead(
        move || {
            while !open.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            Ok(())
        },
        &cancel,
    );
    cancel.cancel();
    let error = ahead.next_block().expect_err("cancelled");
    assert!(matches!(
        error,
        ProjectAudioError::Sink(EncodeError::Cancelled)
    ));
    gate.store(true, Ordering::Release);
    assert!(ahead.finish().is_err());
}

#[test]
fn a_panic_in_the_mix_is_an_error() {
    let (mut ahead, _) = ahead(|| panic!("a defect"), &CancelToken::default());
    let error = ahead.next_block().expect_err("the thread is gone");
    assert!(matches!(&error, ProjectAudioError::Panicked(message) if message == "a defect"));
    assert!(ahead.finish().is_err());
}

#[test]
fn a_mix_that_goes_on_beats_the_request_that_waits_for_it() {
    let beaten = Arc::new(AtomicBool::new(false));
    let (beats, seen) = (Arc::clone(&beaten), Arc::clone(&beaten));
    let _request = watch_request(move || beats.store(true, Ordering::Release));
    let (mut ahead, _) = ahead(
        move || {
            while !seen.load(Ordering::Acquire) {
                beat_request();
                std::thread::yield_now();
            }
            Ok(())
        },
        &CancelToken::default(),
    );
    assert!(ahead.next_block().expect("a block").is_some());
    assert!(beaten.load(Ordering::Acquire));
}
