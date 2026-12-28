//! The mix thread: mixes ahead of the output callback and moves on to each new project.

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use alpha2_engine::{EngineProject, NodeLevels};
use alpha2_media::{AudioBlock, CancelToken};

use super::warmup::{LoopStartJob, Place, SecondMix, Warmer, WarmupJob};
use super::{BlockLevels, Control, MIX_BLOCK, MixFailure, Mixer, Rebind, Replacement, Ring, lock};
use crate::project_audio::ProjectAudioSources;

const BLOCK_FAILURES_IN_A_ROW_THAT_STOP_THE_MIX: u32 = 10;

const MAX_SKIPPED_REBINDS: usize = 256;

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
    skipped_rebinds: Option<Vec<Rebind<S>>>,
}

impl<S> WaitingProject<S> {
    fn update(&mut self, replacement: &Replacement<S>) {
        self.snapshot = Arc::clone(&replacement.snapshot);
        replacement.rebind(&mut self.unopened);
        if let Some(skipped) = self.skipped_rebinds.as_mut() {
            skipped.extend(replacement.rebinds.iter().cloned());
        }
        self.skipped_rebinds
            .take_if(|skipped| skipped.len() > MAX_SKIPPED_REBINDS);
    }

    fn skipped(&self) -> Option<Replacement<S>> {
        Some(Replacement {
            snapshot: Arc::clone(&self.snapshot),
            rebinds: self.skipped_rebinds.clone()?,
        })
    }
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
    mix: u64,
    loop_start_ordered_for: Option<(u64, i64)>,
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
            mix: 0,
            loop_start_ordered_for: None,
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
                self.mix += 1;
                self.replace(replacement, plays_on);
            }
            if !plays_on {
                self.install_waiting();
            }
            if !turn.running {
                continue;
            }
            if self.second_failed_before_its_update() {
                self.warm_up_waiting();
            }
            if self.ring.free() < MIX_BLOCK as u64 {
                self.order_loop_start();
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
        let Some(mut waiting) = self.waiting.take() else {
            if self.mixer.follow(&replacement) {
                lock(&self.control.0).forget_replacement_error();
                return;
            }
            if let Some(mut unopened) = plays_on.then(|| self.mixer.sources.fork()).flatten() {
                replacement.rebind(&mut unopened);
                self.waiting = Some(WaitingProject {
                    snapshot: replacement.snapshot,
                    unopened,
                    skipped_rebinds: Some(replacement.rebinds),
                });
                self.warm_up_waiting();
            } else {
                let replaced =
                    self.mixer
                        .replace_shared(Arc::clone(&replacement.snapshot), |sources| {
                            replacement.rebind(sources);
                        });
                let mut state = lock(&self.control.0);
                match replaced {
                    Ok(()) => state.forget_replacement_error(),
                    Err(error) => state.refuse_replacement(&error),
                }
            }
            return;
        };
        let same_graph = replacement.snapshot.has_audio_graph_of(&waiting.snapshot);
        waiting.update(&replacement);
        if plays_on
            && let Some(skipped) = waiting.skipped()
            && self.mixer.follow(&skipped)
        {
            self.drop_second();
            lock(&self.control.0).forget_replacement_error();
            return;
        }
        self.waiting = Some(waiting);
        if !same_graph {
            lock(&self.control.0).forget_taken_replacement_error();
        }
        if plays_on && !(same_graph && self.update_second(replacement)) {
            self.warm_up_waiting();
        }
    }

    fn update_second(&self, replacement: Replacement<S>) -> bool {
        let mut ready = {
            let mut state = lock(&self.control.0);
            match state.second.take() {
                SecondMix::Settling { cancel, mut update } if !cancel.is_cancelled() => {
                    replacement.queue(&mut update);
                    state.second = SecondMix::Settling { cancel, update };
                    return true;
                }
                SecondMix::Ready(ready) => ready,
                _ => return false,
            }
        };
        if ready.mixer.follow(&replacement) {
            lock(&self.control.0).second = SecondMix::Ready(ready);
            return true;
        }
        self.close(ready.mixer);
        false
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
            self.warmer = Warmer::spawn(&self.ring, &self.control).ok();
        }
        let (Some(job), true) = (job, self.warmer.is_some()) else {
            self.install_waiting();
            return;
        };
        self.drop_second();
        {
            let mut state = lock(&self.control.0);
            if state.ended || !state.running {
                return;
            }
            state.second = SecondMix::Settling {
                cancel,
                update: None,
            };
        }
        self.loop_start_ordered_for = None;
        if let Some(warmer) = self.warmer.as_mut() {
            warmer.warm(job);
        }
    }

    fn order_loop_start(&mut self) {
        let Some(start) = self.mixer.loop_start_to_settle() else {
            return;
        };
        if self.loop_start_ordered_for == Some((self.mix, start))
            || matches!(lock(&self.control.0).second, SecondMix::Settling { .. })
        {
            return;
        }
        self.loop_start_ordered_for = Some((self.mix, start));
        let Some(sources) = self.mixer.sources.fork() else {
            return;
        };
        if self.warmer.is_none() {
            self.warmer = Warmer::spawn(&self.ring, &self.control).ok();
        }
        if let Some(warmer) = self.warmer.as_mut() {
            warmer.settle_loop_start(LoopStartJob {
                mix: self.mix,
                start,
                job: WarmupJob {
                    snapshot: Arc::clone(&self.mixer.snapshot),
                    sources,
                    cancel: CancelToken::default(),
                },
            });
        }
    }

    fn install_waiting(&mut self) {
        let Some(waiting) = self.waiting.take() else {
            return;
        };
        self.drop_second();
        match Mixer::over(waiting.snapshot, waiting.unopened) {
            Ok(mixer) => self.take_over(mixer),
            Err(error) => lock(&self.control.0).refuse_replacement(&error),
        }
    }

    fn drop_second(&self) {
        let second = {
            let mut state = lock(&self.control.0);
            state.second.cancel();
            state.second.take()
        };
        if let SecondMix::Ready(ready) = second {
            self.close(ready.mixer);
        }
    }

    fn second_failed_before_its_update(&self) -> bool {
        matches!(
            lock(&self.control.0).second,
            SecondMix::FailedBeforeItsUpdate
        )
    }

    fn take_over(&mut self, mut mixer: Mixer<S>) {
        self.mix += 1;
        mixer.set_levels(self.mixer.levels);
        let old = std::mem::replace(&mut self.mixer, mixer);
        lock(&self.control.0).forget_replacement_error();
        self.close(old);
    }

    fn close(&self, mixer: Mixer<S>) {
        if let Some(warmer) = self.warmer.as_ref() {
            warmer.close(mixer);
        }
    }

    fn mix_block(&mut self, generation: u64, cancel: &CancelToken) -> bool {
        let (at, second, loop_start) = {
            let mut state = lock(&self.control.0);
            if state.generation != generation {
                return true;
            }
            let at = state.place(&self.ring);
            let due = matches!(&state.second, SecondMix::Ready(ready)
                if ready.at.ring_frame <= at.ring_frame || ready.at.looped != at.looped);
            let second = if due {
                state.second.take()
            } else {
                SecondMix::Absent
            };
            (at, second, state.loop_start.take())
        };
        self.mixer.set_loop_start(at.looped.map(|(start, _)| start));
        if let Some(kept) = loop_start
            && kept.mix == self.mix
            && at
                .looped
                .is_some_and(|(start, _)| start == kept.settled.sample())
        {
            self.mixer.keep_loop_start(Some(kept.settled));
        }
        let mut faded = None;
        match second {
            SecondMix::Ready(ready) if ready.at == at => {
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
                self.mixer.set_loop_start(at.looped.map(|(start, _)| start));
            }
            SecondMix::Ready(ready) => {
                self.close(ready.mixer);
                self.warm_up_waiting();
            }
            _ => {}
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
                let stopped = self.failures_in_a_row >= BLOCK_FAILURES_IN_A_ROW_THAT_STOP_THE_MIX;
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
