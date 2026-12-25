//! The mix thread: mixes ahead of the output callback and moves on to each new project.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use alpha2_engine::{EngineProject, NodeLevels};
use alpha2_media::{AudioBlock, CancelToken};

use super::warmup::{Place, Warmer, WarmupJob};
use super::{BlockLevels, Control, MIX_BLOCK, MixFailure, Mixer, Replacement, Ring, lock};
use crate::project_audio::ProjectAudioSources;

/// Failures of one block in a row, 5 ms apart, after which the mix stops and the output plays
/// silence.
const MAX_CONSECUTIVE_MIX_FAILURES: u32 = 10;

const MOST_WAITING_LEVELS: usize = 64;

fn keep_levels(
    measured: &mut VecDeque<(u64, BlockLevels)>,
    nodes: &[NodeLevels],
    written: u64,
    start_sample: i64,
    frames: usize,
) {
    if nodes.is_empty() {
        return;
    }
    if measured.len() >= MOST_WAITING_LEVELS {
        measured.pop_front();
    }
    measured.push_back((
        written,
        BlockLevels {
            start_sample,
            frames,
            nodes: nodes.to_vec(),
        },
    ));
}

fn crossfade_frames(sample_rate: u32) -> usize {
    (sample_rate as usize / 200).clamp(64, MIX_BLOCK)
}

fn crossfade(from: &AudioBlock, into: &mut AudioBlock) {
    for (from, into) in from.channels.iter().zip(&mut into.channels) {
        #[expect(clippy::cast_precision_loss, reason = "a block length")]
        let step = std::f32::consts::PI / from.len().max(1) as f32;
        for (index, (old, new)) in from.iter().zip(into).enumerate() {
            #[expect(clippy::cast_precision_loss, reason = "a block length")]
            let weight = 0.5 * (1.0 - (step * (index as f32 + 0.5)).cos());
            *new = *new * weight + old * (1.0 - weight);
        }
    }
}

struct WaitingProject<S> {
    snapshot: Arc<EngineProject>,
    unopened: S,
}

struct Turn<S> {
    generation: u64,
    running: bool,
    cancel: CancelToken,
    replacement: Option<Replacement<S>>,
    levels: Option<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct BlockEnd {
    generation: u64,
    sample: i64,
}

pub(super) struct MixRun<S> {
    mixer: Mixer<S>,
    ring: Arc<Ring>,
    control: Arc<(Mutex<Control<S>>, Condvar)>,
    failure: Arc<Mutex<Option<MixFailure>>>,
    waiting: Option<WaitingProject<S>>,
    warmer: Option<Warmer<S>>,
    last_end: Option<BlockEnd>,
    failures_in_a_row: u32,
}

impl<S: ProjectAudioSources + Send + 'static> MixRun<S> {
    pub(super) fn new(
        mixer: Mixer<S>,
        ring: Arc<Ring>,
        control: Arc<(Mutex<Control<S>>, Condvar)>,
        failure: Arc<Mutex<Option<MixFailure>>>,
    ) -> Self {
        Self {
            mixer,
            ring,
            control,
            failure,
            waiting: None,
            warmer: None,
            last_end: None,
            failures_in_a_row: 0,
        }
    }

    pub(super) fn run(mut self) {
        while let Some(turn) = self.next_turn() {
            if let Some(enabled) = turn.levels {
                self.mixer.set_levels(enabled);
            }
            let plays_on = turn.running
                && self.failures_in_a_row == 0
                && self
                    .last_end
                    .is_some_and(|end| end.generation == turn.generation);
            if let Some(replacement) = turn.replacement {
                self.replace(replacement, plays_on);
            }
            if !plays_on {
                self.install_waiting();
            }
            if !turn.running {
                continue;
            }
            if self.ring.free() < MIX_BLOCK as u64 {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            if !self.mix_block(turn.generation, &turn.cancel) {
                return;
            }
        }
    }

    fn next_turn(&self) -> Option<Turn<S>> {
        let (control, changed) = &*self.control;
        let mut state = lock(control);
        while !state.running
            && !state.ended
            && state.replacement.is_none()
            && self.waiting.is_none()
        {
            state = changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        (!state.ended).then(|| Turn {
            generation: state.generation,
            running: state.running,
            cancel: state.cancel.clone(),
            replacement: state.replacement.take(),
            levels: state.levels.take(),
        })
    }

    fn replace(&mut self, replacement: Replacement<S>, plays_on: bool) {
        let Replacement { snapshot, rebinds } = replacement;
        let rebind = |sources: &mut S| rebinds.into_iter().for_each(|rebind| rebind(sources));
        if let Some(waiting) = self.waiting.as_mut() {
            waiting.snapshot = snapshot;
            rebind(&mut waiting.unopened);
        } else {
            let forked = if plays_on && !self.mixer.renderer.follow(&snapshot) {
                self.mixer.sources.fork()
            } else {
                None
            };
            let Some(mut unopened) = forked else {
                if let Err(message) = self.mixer.replace_shared(snapshot, rebind) {
                    *lock(&self.failure) = Some(MixFailure::of_replacement(&message));
                }
                return;
            };
            rebind(&mut unopened);
            self.waiting = Some(WaitingProject { snapshot, unopened });
        }
        if plays_on {
            self.warm_up_waiting();
        }
    }

    fn warm_up_waiting(&mut self) {
        let Some(waiting) = self.waiting.as_ref() else {
            return;
        };
        let cancel = CancelToken::default();
        let job = waiting.unopened.fork().map(|sources| WarmupJob {
            snapshot: Arc::clone(&waiting.snapshot),
            sources,
            cancel: cancel.clone(),
        });
        if self.warmer.is_none() {
            self.warmer = Warmer::spawn(&self.ring, &self.control, &self.failure).ok();
        }
        let (Some(job), true) = (job, self.warmer.is_some()) else {
            self.install_waiting();
            return;
        };
        self.drop_ready();
        {
            let mut state = lock(&self.control.0);
            if state.ended || !state.running {
                return;
            }
            state.warmup = cancel;
        }
        if let Some(warmer) = self.warmer.as_mut() {
            warmer.warm(job);
        }
    }

    fn install_waiting(&mut self) {
        let Some(waiting) = self.waiting.take() else {
            return;
        };
        self.drop_ready();
        match Mixer::over(waiting.snapshot, waiting.unopened) {
            Ok(mixer) => self.take_over(mixer),
            Err(message) => {
                *lock(&self.failure) = Some(MixFailure::of_replacement(&message));
            }
        }
    }

    fn drop_ready(&self) {
        let ready = {
            let mut state = lock(&self.control.0);
            state.warmup.cancel();
            state.ready.take()
        };
        if let Some(ready) = ready {
            self.close(ready.mixer);
        }
    }

    fn take_over(&mut self, mut mixer: Mixer<S>) {
        mixer.set_levels(self.mixer.levels);
        let old = std::mem::replace(&mut self.mixer, mixer);
        self.close(old);
    }

    fn close(&self, mixer: Mixer<S>) {
        if let Some(warmer) = self.warmer.as_ref() {
            warmer.close(mixer);
        }
    }

    fn mix_block(&mut self, generation: u64, cancel: &CancelToken) -> bool {
        let (at, ready) = {
            let mut state = lock(&self.control.0);
            if state.generation != generation {
                return true;
            }
            let at = state.place(&self.ring);
            let ready = state.ready.take_if(|ready| {
                ready.at.ring_frame <= at.ring_frame || ready.at.looped != at.looped
            });
            (at, ready)
        };
        let mut faded = None;
        match ready {
            Some(ready) if ready.at == at => {
                let here = BlockEnd {
                    generation,
                    sample: at.sample,
                };
                if self.last_end == Some(here) {
                    let frames = crossfade_frames(self.mixer.renderer.sample_rate());
                    let frames = frames.min(at.block_frames());
                    faded = self.mixer.block(at.sample, frames, cancel).ok();
                }
                self.waiting = None;
                self.take_over(ready.mixer);
            }
            Some(ready) => {
                self.close(ready.mixer);
                self.warm_up_waiting();
            }
            None => {}
        }
        let mixed = self
            .mixer
            .block(at.sample, at.block_frames(), cancel)
            .map(|mut block| {
                if let Some(faded) = faded {
                    crossfade(&faded, &mut block);
                }
                block
            });
        self.put(at, generation, mixed)
    }

    fn put(&mut self, at: Place, generation: u64, mixed: Result<AudioBlock, String>) -> bool {
        let mut state = lock(&self.control.0);
        if state.generation != generation || !state.running || state.ended {
            return true;
        }
        let block = match mixed {
            Ok(block) => block,
            Err(message) => {
                drop(state);
                self.failures_in_a_row += 1;
                let stopped = self.failures_in_a_row >= MAX_CONSECUTIVE_MIX_FAILURES;
                *lock(&self.failure) = Some(MixFailure {
                    message,
                    consecutive: self.failures_in_a_row,
                    stopped,
                });
                if !stopped {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return !stopped;
            }
        };
        if std::mem::take(&mut self.failures_in_a_row) > 0
            && let Some(last) = lock(&self.failure).as_mut()
        {
            last.consecutive = 0;
        }
        let ring = &self.ring;
        let frames = block.channels.first().map_or(0, Vec::len);
        if state.levels != Some(false) {
            keep_levels(
                &mut state.measured,
                self.mixer.levels(),
                at.ring_frame,
                at.sample,
                frames,
            );
        }
        for index in 0..frames {
            let left = block.channels[0][index];
            let right = block.channels.get(1).map_or(left, |plane| plane[index]);
            ring.put(at.ring_frame + index as u64, left, right);
        }
        let (next, _) = at.after(frames);
        ring.written.store(next.ring_frame, Ordering::Release);
        state.next = next.sample;
        self.last_end = Some(BlockEnd {
            generation,
            sample: at.sample + i64::try_from(frames).unwrap_or(0),
        });
        true
    }
}
