use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use alpha2_host_media::encode::SoundLane;
use alpha2_host_pipeline::ProjectAudioSources;
use alpha2_host_pipeline::audio_windows::{
    AudioWindowError, WindowedAudioDecoder, WindowedAudioSources,
};
use alpha2_host_pipeline::export::FrameBudget;
use alpha2_media::{
    AudioBlock, AudioBlockProvider, AudioBlockSink, AudioSpan, CancelToken, EncodeError, SourceId,
};

use crate::error::Alpha2Error;
use crate::export::{Failure, failed};
use crate::session::PauseGate;

pub(crate) struct SoundCount {
    range: u64,
    passes: u64,
    done: AtomicU64,
    ended: Mutex<bool>,
    changed: Condvar,
}

impl SoundCount {
    pub(crate) const fn new(range: u64, measured_first: bool) -> Self {
        Self {
            range,
            passes: if measured_first { 2 } else { 1 },
            done: AtomicU64::new(0),
            ended: Mutex::new(false),
            changed: Condvar::new(),
        }
    }

    pub(crate) const fn total(&self) -> u64 {
        self.range * self.passes
    }

    pub(crate) fn done(&self) -> u64 {
        self.done.load(Ordering::Acquire)
    }

    pub(crate) fn measured(&self, samples: usize) {
        self.done.store(
            u64::try_from(samples).unwrap_or(u64::MAX),
            Ordering::Release,
        );
    }

    pub(crate) fn mixed(&self, block: &AudioBlock) {
        let samples = block.channels.first().map_or(0, Vec::len);
        self.done
            .fetch_add(u64::try_from(samples).unwrap_or(0), Ordering::AcqRel);
    }

    pub(crate) fn wait_for_end(&self, limit: Duration) -> bool {
        let ended = self.ended.lock().unwrap_or_else(PoisonError::into_inner);
        *self
            .changed
            .wait_timeout_while(ended, limit, |ended| !*ended)
            .unwrap_or_else(PoisonError::into_inner)
            .0
    }

    fn end(&self) {
        *self.ended.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }
}

pub(crate) struct Lanes<'a> {
    pub(crate) pictures: CancelToken,
    pub(crate) sound: CancelToken,
    gate: &'a PauseGate,
}

struct StopSound<'a>(&'a Lanes<'a>);

impl Drop for StopSound<'_> {
    fn drop(&mut self) {
        self.0.stop(&self.0.sound);
    }
}

impl<'a> Lanes<'a> {
    pub(crate) fn new(export: &CancelToken, gate: &'a PauseGate) -> Self {
        Self {
            pictures: export.linked(),
            sound: export.linked(),
            gate,
        }
    }

    fn stop(&self, lane: &CancelToken) {
        lane.cancel();
        self.gate.wake();
    }

    pub(crate) fn run<P, S: Send>(
        &self,
        count: &SoundCount,
        mix: Option<impl FnOnce() -> Result<S, Failure> + Send>,
        draw: impl FnOnce() -> Result<P, Failure>,
    ) -> Result<(P, Option<S>), Failure> {
        let first = Mutex::new(None::<Failure>);
        let fail = |failure: Failure, other: &CancelToken| {
            let mut first = first.lock().unwrap_or_else(PoisonError::into_inner);
            if first.as_ref().is_none_or(Failure::is_cancel) {
                *first = Some(failure);
            }
            drop(first);
            self.stop(other);
        };
        let (drawn, mixed) = std::thread::scope(|scope| {
            let _stop = StopSound(self);
            let mixing = mix
                .map(|mix| {
                    std::thread::Builder::new()
                        .name("alpha2-export-sound".into())
                        .spawn_scoped(scope, || {
                            let mixed =
                                catch_unwind(AssertUnwindSafe(mix)).unwrap_or_else(|panic| {
                                    Err(failed(
                                        "INTERNAL",
                                        format!(
                                            "the sound thread of the export panicked: {}",
                                            alpha2_host_media::panic_text(&*panic)
                                        ),
                                    )
                                    .into())
                                });
                            let mixed = mixed.map_err(|failure| fail(failure, &self.pictures));
                            count.end();
                            mixed.ok()
                        })
                        .map_err(|error| {
                            failed(
                                "RESOURCE_LIMIT",
                                format!("cannot start the sound thread of the export: {error}"),
                            )
                        })
                })
                .transpose()?;
            if mixing.is_none() {
                count.end();
            }
            let drawn = draw().map_err(|failure| fail(failure, &self.sound)).ok();
            let mixed = mixing.and_then(|mixing| mixing.join().ok().flatten());
            Ok::<_, Alpha2Error>((drawn, mixed))
        })?;
        match (
            first.into_inner().unwrap_or_else(PoisonError::into_inner),
            drawn,
        ) {
            (None, Some(drawn)) => Ok((drawn, mixed)),
            (Some(failure), _) => Err(failure),
            (None, None) => Err(failed("INTERNAL", "an export lane ended without a reason").into()),
        }
    }
}

pub(crate) struct MixedSound<'a> {
    pub(crate) lane: Option<&'a mut SoundLane>,
    pub(crate) gate: &'a PauseGate,
    pub(crate) count: &'a SoundCount,
}

impl AudioBlockSink for MixedSound<'_> {
    fn write_audio(&mut self, block: &AudioBlock, cancel: &CancelToken) -> Result<(), EncodeError> {
        self.gate.wait(cancel);
        if let Some(lane) = self.lane.as_deref_mut() {
            lane.write_audio(block, cancel)?;
        }
        self.count.mixed(block);
        Ok(())
    }

    fn finish_audio(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        self.lane
            .as_deref_mut()
            .map_or(Ok(()), |lane| lane.finish_audio(cancel))
    }

    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }
}

pub(crate) struct ShrinkingWindows<'a, D> {
    windows: WindowedAudioSources<D>,
    frames: &'a FrameBudget,
    too_small: Option<u64>,
}

impl<'a, D: WindowedAudioDecoder> ShrinkingWindows<'a, D> {
    pub(crate) const fn new(windows: WindowedAudioSources<D>, frames: &'a FrameBudget) -> Self {
        Self {
            windows,
            frames,
            too_small: None,
        }
    }
}

impl<D: WindowedAudioDecoder> AudioBlockProvider for ShrinkingWindows<'_, D> {
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        start_sample: i64,
        frames: usize,
    ) -> Option<AudioSpan<'_>> {
        self.windows.block(source, stream, start_sample, frames)
    }
}

impl<D: WindowedAudioDecoder> ProjectAudioSources for ShrinkingWindows<'_, D> {
    fn prepare(
        &mut self,
        needs: &[alpha2_engine::AudioNeed],
        cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let ceiling = self.windows.byte_budget.ceiling;
        let frames = self.frames.bytes();
        self.windows.byte_budget.bytes = if self.too_small.is_some_and(|small| frames <= small) {
            ceiling
        } else {
            ceiling.min(frames)
        };
        let mut prepared = self.windows.prepare(needs, cancel);
        if matches!(prepared, Err(AudioWindowError::ResourceLimit(_)))
            && self.windows.byte_budget.bytes < ceiling
        {
            self.too_small = Some(frames);
            self.windows.byte_budget.bytes = ceiling;
            prepared = self.windows.prepare(needs, cancel);
        }
        prepared.map_err(Into::into)
    }
}

#[cfg(test)]
#[path = "export_lanes_tests.rs"]
mod tests;
