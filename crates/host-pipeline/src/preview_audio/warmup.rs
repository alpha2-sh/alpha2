//! Settles a project with another audio graph in a second mix beside the playing one.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use alpha2_engine::{AudioCheckpoint, EngineProject};
use alpha2_media::CancelToken;

use super::{Control, MIX_BLOCK, Mixer, Replacement, Ring, lock};
use crate::project_audio::ProjectAudioSources;

const MAX_STALLED_BLOCKS: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) ring_frame: u64,
    pub(super) sample: i64,
    pub(super) looped: Option<(i64, i64)>,
}

impl Place {
    pub(super) fn block_frames(&self) -> usize {
        self.looped
            .filter(|&(_, end)| self.sample < end)
            .map_or(MIX_BLOCK, |(_, end)| {
                usize::try_from(end - self.sample).map_or(MIX_BLOCK, |left| left.min(MIX_BLOCK))
            })
    }

    pub(super) fn after(self, frames: usize) -> (Self, bool) {
        let next = self.sample + i64::try_from(frames).unwrap_or(0);
        let wrap = self.looped.filter(|&(_, end)| next >= end);
        let place = Self {
            ring_frame: self.ring_frame + frames as u64,
            sample: wrap.map_or(next, |(start, _)| start),
            looped: self.looped,
        };
        (place, wrap.is_some())
    }

    pub(super) fn next_loop_start(self) -> Self {
        let Some((start, end)) = self.looped else {
            return self;
        };
        let left = u64::try_from(end - self.sample)
            .ok()
            .filter(|left| *left > 0)
            .unwrap_or(MIX_BLOCK as u64);
        Self {
            ring_frame: self.ring_frame + left,
            sample: start,
            looped: self.looped,
        }
    }

    pub(super) fn in_the_round_of(self, live: Self) -> Self {
        let Some(round) = self
            .looped
            .and_then(|(start, end)| u64::try_from(end - start).ok())
            .filter(|round| *round > 0)
        else {
            return self;
        };
        let rounds = live.ring_frame.saturating_sub(self.ring_frame) / round;
        Self {
            ring_frame: self.ring_frame + rounds * round,
            ..self
        }
    }
}

pub(super) struct ReadyMix<S> {
    pub(super) at: Place,
    pub(super) mixer: Mixer<S>,
}

pub(super) enum SecondMix<S> {
    Absent,
    Settling {
        cancel: CancelToken,
        update: Option<Replacement<S>>,
    },
    FailedBeforeItsUpdate,
    Ready(Box<ReadyMix<S>>),
}

impl<S> SecondMix<S> {
    pub(super) fn cancel(&self) {
        if let Self::Settling { cancel, .. } = self {
            cancel.cancel();
        }
    }

    pub(super) fn take(&mut self) -> Self {
        std::mem::replace(self, Self::Absent)
    }
}

pub(super) struct WarmupJob<S> {
    pub(super) snapshot: Arc<EngineProject>,
    pub(super) sources: S,
    pub(super) cancel: CancelToken,
}

pub(super) struct LoopStart {
    pub(super) mix: u64,
    pub(super) settled: AudioCheckpoint,
}

pub(super) struct LoopStartJob<S> {
    pub(super) mix: u64,
    pub(super) start: i64,
    pub(super) job: WarmupJob<S>,
}

enum Order<S> {
    Warm(WarmupJob<S>),
    LoopStart(LoopStartJob<S>),
    Close(Box<Mixer<S>>),
}

pub(super) struct Warmer<S> {
    orders: Option<Sender<Order<S>>>,
    current: CancelToken,
    loop_start: CancelToken,
    thread: Option<JoinHandle<()>>,
}

impl<S: ProjectAudioSources + Send + 'static> Warmer<S> {
    pub(super) fn spawn(
        ring: &Arc<Ring>,
        control: &Arc<(Mutex<Control<S>>, Condvar)>,
    ) -> std::io::Result<Self> {
        let (orders, received) = channel();
        let (ring, control) = (Arc::clone(ring), Arc::clone(control));
        let thread = std::thread::Builder::new()
            .name("alpha2-preview-warmup".into())
            .spawn(move || run(&received, &ring, &control.0))?;
        Ok(Self {
            orders: Some(orders),
            current: CancelToken::default(),
            loop_start: CancelToken::default(),
            thread: Some(thread),
        })
    }

    pub(super) fn warm(&mut self, job: WarmupJob<S>) {
        self.loop_start.cancel();
        self.current = job.cancel.clone();
        self.send(Order::Warm(job));
    }

    pub(super) fn settle_loop_start(&mut self, order: LoopStartJob<S>) {
        self.loop_start.cancel();
        self.loop_start = order.job.cancel.clone();
        self.send(Order::LoopStart(order));
    }

    pub(super) fn close(&self, mixer: Mixer<S>) {
        self.send(Order::Close(Box::new(mixer)));
    }

    fn send(&self, order: Order<S>) {
        if let Some(orders) = self.orders.as_ref() {
            let _ = orders.send(order);
        }
    }
}

impl<S> Drop for Warmer<S> {
    fn drop(&mut self) {
        self.current.cancel();
        self.loop_start.cancel();
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run<S: ProjectAudioSources>(
    orders: &Receiver<Order<S>>,
    ring: &Ring,
    control: &Mutex<Control<S>>,
) {
    for order in orders {
        let job = match order {
            Order::Warm(job) => job,
            Order::LoopStart(order) => {
                let mix = order.mix;
                let settled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    settle_loop_start(order)
                }));
                if let Ok(Some(settled)) = settled {
                    lock(control).loop_start = Some(LoopStart { mix, settled });
                }
                continue;
            }
            Order::Close(mixer) => {
                drop(mixer);
                continue;
            }
        };
        let cancel = job.cancel.clone();
        let warmed =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| warm(job, ring, control)))
                .unwrap_or_else(|payload| {
                    Err(format!(
                        "the mix panicked: {}",
                        alpha2_host_media::panic_text(&*payload)
                    ))
                });
        if let Err(message) = warmed {
            let mut state = lock(control);
            if cancel.is_cancelled() {
                continue;
            }
            if let SecondMix::Settling {
                update: Some(_), ..
            } = state.second
            {
                state.second = SecondMix::FailedBeforeItsUpdate;
            } else {
                state.second = SecondMix::Absent;
                state.refuse_replacement(&message);
            }
        }
    }
}

fn settle_loop_start<S: ProjectAudioSources>(order: LoopStartJob<S>) -> Option<AudioCheckpoint> {
    let LoopStartJob { start, job, .. } = order;
    let mut mixer = Mixer::over(job.snapshot, job.sources).ok()?;
    mixer.settle(start, &job.cancel).ok()?;
    mixer.renderer.checkpoint()
}

fn warm<S: ProjectAudioSources>(
    job: WarmupJob<S>,
    ring: &Ring,
    control: &Mutex<Control<S>>,
) -> Result<(), String> {
    let WarmupJob {
        snapshot,
        sources,
        cancel,
    } = job;
    if cancel.is_cancelled() {
        return Ok(());
    }
    let mut mixer = Mixer::over(snapshot, sources)?;
    let mut at = lock(control).place(ring);
    let mut pace = Pace::default();
    loop {
        mixer.set_loop_start(at.looped.map(|(start, _)| start));
        mixer.settle_unless_mixed_to(at.sample, &cancel)?;
        let behind = {
            let mut state = lock(control);
            if cancel.is_cancelled() {
                return Ok(());
            }
            if let SecondMix::Settling { update, .. } = &mut state.second
                && let Some(update) = update.take()
            {
                drop(state);
                if mixer.follow(&update) {
                    continue;
                }
                return Err("an update has another audio graph".to_owned());
            }
            let live = state.place(ring);
            if live.looped != at.looped {
                at = live;
                pace = Pace::default();
                continue;
            }
            if pace.waits_for_loop_start {
                at = live.next_loop_start();
            } else if pace.rounds > 0 {
                at = at.in_the_round_of(live);
            }
            if at.ring_frame > live.ring_frame {
                state.second = SecondMix::Ready(Box::new(ReadyMix { at, mixer }));
                return Ok(());
            }
            live.ring_frame - at.ring_frame
        };
        if pace.falls_behind(behind) {
            let Some((start, _)) = at.looped else {
                return Err("it mixes slower than it plays".to_owned());
            };
            at.sample = start;
            pace.waits_for_loop_start = true;
            continue;
        }
        let frames = at.block_frames();
        mixer.block(at.sample, frames, &cancel)?;
        let (next, wrapped) = at.after(frames);
        at = next;
        pace.rounds += u32::from(wrapped);
    }
}

#[derive(Default)]
struct Pace {
    least_behind: Option<u64>,
    stalled: u32,
    rounds: u32,
    waits_for_loop_start: bool,
}

impl Pace {
    fn falls_behind(&mut self, behind: u64) -> bool {
        if self.least_behind.is_none_or(|least| behind < least) {
            self.least_behind = Some(behind);
            self.stalled = 0;
        } else {
            self.stalled += 1;
        }
        self.rounds > 1 || self.stalled >= MAX_STALLED_BLOCKS
    }
}
