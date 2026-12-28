//! An export's mix on a thread of its own, a few blocks ahead of the loop that encodes it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use alpha2_audio::TransportState;
use alpha2_engine::{AudioRenderer, EngineProject, ExportAudioWindow};
use alpha2_host_media::request_watch::{beat_request, watch_request};
use alpha2_media::{AudioBlock, CancelToken, EncodeError};

use crate::project_audio::{ProjectAudioError, ProjectAudioSources, settle_project_audio};

const BLOCKS_AHEAD: usize = 4;
const LOOK: Duration = Duration::from_millis(100);

/// One block of the mix and what it cost.
#[derive(Clone, Debug)]
pub struct AheadBlock {
    /// The block; the window's first sample is its sample zero.
    pub block: AudioBlock,
    /// How long the sources took to make ready what it reads. The first block includes the
    /// settling before it.
    pub decode: Duration,
    /// How long it took to mix.
    pub mix: Duration,
    /// The most bytes the sources have held.
    pub peak_window_bytes: u64,
}

/// Mixes a window of a project on its own thread and hands the blocks over in order.
///
/// Dropping it stops the thread and waits for it.
pub struct AudioAhead {
    cancel: CancelToken,
    steps: Arc<AtomicU64>,
    seen: u64,
    blocks: Option<Receiver<AheadBlock>>,
    thread: Option<JoinHandle<Result<AudioRenderer, ProjectAudioError>>>,
    renderer: Option<AudioRenderer>,
}

impl AudioAhead {
    /// Starts mixing `window` with `renderer`, in blocks of its largest size.
    ///
    /// # Errors
    /// [`ProjectAudioError::Sources`] when the thread cannot start.
    pub fn spawn<S: ProjectAudioSources + Send + 'static>(
        renderer: AudioRenderer,
        snapshot: EngineProject,
        sources: S,
        window: ExportAudioWindow,
        cancel: &CancelToken,
    ) -> Result<Self, ProjectAudioError> {
        let cancel = cancel.linked();
        let steps = Arc::new(AtomicU64::new(0));
        let (sender, blocks) = sync_channel(BLOCKS_AHEAD);
        let mix = Mix {
            renderer,
            snapshot,
            sources,
            window,
            cancel: cancel.clone(),
        };
        let counted = Arc::clone(&steps);
        let thread = Builder::new()
            .name("alpha2-audio-mix".into())
            .spawn(move || {
                let _watch = watch_request(move || {
                    counted.fetch_add(1, Ordering::Relaxed);
                });
                mix.run(&sender)
            })
            .map_err(|error| ProjectAudioError::Sources(Box::new(error)))?;
        Ok(Self {
            cancel,
            steps,
            seen: 0,
            blocks: Some(blocks),
            thread: Some(thread),
            renderer: None,
        })
    }

    /// The next block, waiting for it; `None` after the last one. A wait during which the mix goes
    /// on beats the request of the calling thread
    /// ([`alpha2_host_media::request_watch::beat_request`]).
    ///
    /// # Errors
    /// What stopped the mix, after the blocks before it.
    pub fn next_block(&mut self) -> Result<Option<AheadBlock>, ProjectAudioError> {
        let Some(blocks) = self.blocks.as_ref() else {
            return Ok(None);
        };
        loop {
            match blocks.recv_timeout(LOOK) {
                Ok(block) => return Ok(Some(block)),
                Err(RecvTimeoutError::Timeout) => {
                    if self.cancel.is_cancelled() {
                        return Err(ProjectAudioError::Sink(EncodeError::Cancelled));
                    }
                    let steps = self.steps.load(Ordering::Relaxed);
                    if steps != self.seen {
                        self.seen = steps;
                        beat_request();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.blocks = None;
                    self.renderer = self.join().transpose()?;
                    return Ok(None);
                }
            }
        }
    }

    /// The renderer after the last block, for its reports.
    ///
    /// # Errors
    /// What stopped the mix, or a cancel when blocks are left.
    pub fn finish(mut self) -> Result<AudioRenderer, ProjectAudioError> {
        self.blocks = None;
        if let Some(renderer) = self.join().transpose()? {
            return Ok(renderer);
        }
        self.renderer
            .take()
            .ok_or(ProjectAudioError::Sink(EncodeError::Cancelled))
    }

    fn join(&mut self) -> Option<Result<AudioRenderer, ProjectAudioError>> {
        let joined = self.thread.take()?.join();
        Some(joined.unwrap_or_else(|payload| {
            let message = payload
                .downcast_ref::<&str>()
                .map(ToString::to_string)
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "no message".into());
            Err(ProjectAudioError::Panicked(message))
        }))
    }
}

impl Drop for AudioAhead {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.blocks = None;
        drop(self.join());
    }
}

struct Mix<S> {
    renderer: AudioRenderer,
    snapshot: EngineProject,
    sources: S,
    window: ExportAudioWindow,
    cancel: CancelToken,
}

impl<S: ProjectAudioSources> Mix<S> {
    fn run(mut self, blocks: &SyncSender<AheadBlock>) -> Result<AudioRenderer, ProjectAudioError> {
        let ExportAudioWindow {
            start_sample,
            frames,
        } = self.window;
        if frames == 0 {
            return Ok(self.renderer);
        }
        let settled = settle_project_audio(
            &mut self.renderer,
            &self.snapshot,
            &mut self.sources,
            start_sample,
            &self.cancel,
            || {
                beat_request();
                Ok::<_, ProjectAudioError>(())
            },
        )?;
        if !settled.missing_sources.is_empty() {
            return Err(ProjectAudioError::MissingSources(settled.missing_sources));
        }
        let (mut decode, mut mix) = (settled.decode, settled.mix);
        let mut done = 0;
        while done < frames {
            beat_request();
            if self.cancel.is_cancelled() {
                return Err(ProjectAudioError::Sink(EncodeError::Cancelled));
            }
            let count = self.renderer.max_block().min(frames - done);
            let offset = i64::try_from(done).unwrap_or(i64::MAX);
            let at = start_sample.saturating_add(offset);
            let needs = self
                .renderer
                .audio_needs(&self.snapshot, at, count)
                .map_err(ProjectAudioError::Engine)?;
            let started = Instant::now();
            self.sources
                .prepare(&needs, &self.cancel)
                .map_err(ProjectAudioError::Sources)?;
            let prepared = Instant::now();
            let status = self
                .renderer
                .render(
                    &self.snapshot,
                    at,
                    count,
                    &self.sources,
                    TransportState::Playing,
                )
                .map_err(ProjectAudioError::Engine)?;
            if !status.missing_sources.is_empty() {
                return Err(ProjectAudioError::MissingSources(status.missing_sources));
            }
            let mut block = self.renderer.block(&status);
            block.start_sample = offset;
            let ahead = AheadBlock {
                block,
                decode: std::mem::take(&mut decode) + (prepared - started),
                mix: std::mem::take(&mut mix) + prepared.elapsed(),
                peak_window_bytes: self.sources.peak_bytes(),
            };
            if blocks.send(ahead).is_err() {
                return Err(ProjectAudioError::Sink(EncodeError::Cancelled));
            }
            done += count;
        }
        Ok(self.renderer)
    }
}

#[cfg(test)]
#[path = "audio_ahead_tests.rs"]
mod tests;
