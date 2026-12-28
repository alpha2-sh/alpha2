//! What a player tells its listener, on a thread of its own, or the reader that asks for it.
//!
//! Frame, level and failure events coalesce: a newer one replaces an older one of its kind that
//! still waits behind only coalescing events, and a full queue drops its oldest coalescing event.
//! Playing, pause and end events are never dropped.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread::{JoinHandle, ThreadId};

use crate::diagnostics::ListenerFailure;
use crate::export_audio::AudioNode;

/// Something a player did.
#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum PlayerEvent {
    /// A frame reached the window.
    Frame {
        /// The timeline tick the frame shows.
        position_ticks: i64,
        /// How many updates the frame's project had taken: 0 for the request the player was
        /// made with, then one more for each [`crate::Player::update`].
        revision: u64,
        /// Whether every source the frame needs was there, so it is the frame for its time and
        /// not a held earlier picture.
        exact: bool,
    },
    /// Playing started, or its sound started or stopped.
    Playing {
        /// Whether the project's sound plays with the picture.
        sounding: bool,
    },
    /// Playing stopped at a pause or a detached window.
    Paused {
        /// Where it stopped.
        position_ticks: i64,
    },
    /// Playing reached the end of what the timeline shows and stopped on its last frame.
    Ended {
        /// The last frame's tick.
        position_ticks: i64,
    },
    /// Something failed; the text [`crate::Player::last_error`] now holds.
    Failed {
        /// Why.
        message: String,
    },
    /// The listener now hears a block of the project's sound; sent while
    /// [`crate::Player::set_audio_levels`] is on.
    AudioLevels {
        /// The block's levels.
        levels: AudioLevels,
    },
}

/// The levels of one block of preview audio.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AudioLevels {
    /// The project-rate timeline sample the block starts at.
    pub timeline_sample: i64,
    /// How many samples the block holds.
    pub frames: u32,
    /// Every track and bus the mix runs (one that a solo or mute leaves out is absent), then the
    /// master. Measured after the fader and pan; the master after its limiter.
    pub nodes: Vec<AudioNodeLevels>,
}

/// The levels of one track, bus or the master in a block.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct AudioNodeLevels {
    /// The track or bus measured; `None` is the master output, after its limiter.
    pub node: Option<AudioNode>,
    /// The largest sample magnitude of the left and right channel; the right is 0 in a mono mix.
    pub peak: Vec<f32>,
    /// The root mean square of the left and right channel.
    pub rms: Vec<f32>,
}

impl From<&alpha2_host_pipeline::preview_audio::BlockLevels> for AudioLevels {
    fn from(block: &alpha2_host_pipeline::preview_audio::BlockLevels) -> Self {
        Self {
            timeline_sample: block.start_sample,
            frames: u32::try_from(block.frames).unwrap_or(u32::MAX),
            nodes: block
                .nodes
                .iter()
                .map(|levels| AudioNodeLevels {
                    node: levels.node.as_ref().map(|node| match node {
                        alpha2_model::AudioNodeRef::Track(id) => AudioNode::Track {
                            id: id.as_str().into(),
                        },
                        alpha2_model::AudioNodeRef::Bus(id) => AudioNode::Bus {
                            id: id.as_str().into(),
                        },
                    }),
                    peak: levels.peak.to_vec(),
                    rms: levels.rms.to_vec(),
                })
                .collect(),
        }
    }
}

/// Receives a player's events.
#[uniffi::export(with_foreign)]
pub trait PlayerListener: Send + Sync {
    /// Called with each event in order on the player's notifier thread, never on the thread
    /// that draws. While it runs, newer frame, level and failure events replace older ones that
    /// wait, so a slow listener gets the latest of each; every other event waits its turn.
    ///
    /// # Errors
    /// A failure, or anything the listener throws, is a diagnostic line and drops nothing else.
    fn on_event(&self, event: PlayerEvent) -> Result<(), ListenerFailure>;

    /// Called once, on the notifier thread after the listener's last event, when another
    /// listener replaces it, [`crate::Player::clear_listener`] clears it or the player ends.
    /// Called at once when the listener is set on a player that has ended.
    ///
    /// # Errors
    /// As [`PlayerListener::on_event`].
    fn on_end(&self) -> Result<(), ListenerFailure>;
}

const MOST_WAITING: usize = 64;

#[derive(Clone)]
enum Target {
    Listener(Arc<dyn PlayerListener>),
    Reader,
}

#[derive(Default)]
struct Queue {
    target: Option<(u64, Target)>,
    issued: u64,
    waiting: VecDeque<PlayerEvent>,
    ending: VecDeque<Arc<dyn PlayerListener>>,
    listeners_retired: u64,
    listeners_ended: u64,
    readers: Vec<Waker>,
    ended: bool,
}

impl Queue {
    fn replace_target(&mut self, target: Option<Target>) -> u64 {
        if let Some((_, Target::Listener(listener))) = self.target.take() {
            self.ending.push_back(listener);
            self.listeners_retired += 1;
        }
        self.waiting.clear();
        let Some(target) = target else {
            return 0;
        };
        self.issued += 1;
        self.target = Some((self.issued, target));
        self.issued
    }

    fn is_current(&self, token: u64) -> bool {
        self.target
            .as_ref()
            .is_some_and(|(current, _)| *current == token)
    }
}

enum Call {
    Event(Arc<dyn PlayerListener>, PlayerEvent),
    End(Arc<dyn PlayerListener>),
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

impl Shared {
    fn change<T>(&self, change: impl FnOnce(&mut Queue) -> T) -> T {
        let (changed, readers) = {
            let mut queue = lock(&self.queue);
            let changed = change(&mut queue);
            (changed, std::mem::take(&mut queue.readers))
        };
        self.changed.notify_all();
        for reader in readers {
            reader.wake();
        }
        changed
    }
}

#[derive(Default)]
pub(crate) struct Notifier {
    shared: Arc<Shared>,
    thread: Mutex<Option<(JoinHandle<()>, ThreadId)>>,
}

fn coalesces(event: &PlayerEvent) -> bool {
    matches!(
        event,
        PlayerEvent::Frame { .. } | PlayerEvent::AudioLevels { .. } | PlayerEvent::Failed { .. }
    )
}

fn same_kind(one: &PlayerEvent, other: &PlayerEvent) -> bool {
    std::mem::discriminant(one) == std::mem::discriminant(other)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Notifier {
    pub(crate) fn post(&self, event: PlayerEvent) {
        self.shared.change(|queue| {
            if queue.target.is_none() || queue.ended {
                return;
            }
            let waiting = &mut queue.waiting;
            let replaced = coalesces(&event)
                .then(|| {
                    waiting
                        .iter()
                        .rev()
                        .take_while(|waiting| coalesces(waiting))
                        .position(|waiting| same_kind(waiting, &event))
                })
                .flatten();
            if let Some(back) = replaced {
                waiting.remove(waiting.len() - 1 - back);
            } else if waiting.len() >= MOST_WAITING
                && let Some(oldest) = waiting.iter().position(coalesces)
            {
                waiting.remove(oldest);
            }
            waiting.push_back(event);
        });
    }

    pub(crate) fn set_listener(&self, listener: Option<Arc<dyn PlayerListener>>) -> u64 {
        let token = self.hand_over(listener.clone().map(Target::Listener));
        if token.is_none()
            && let Some(listener) = listener
        {
            call(Call::End(listener));
        }
        token.unwrap_or(0)
    }

    pub(crate) fn reader(&self) -> PlayerEventReader {
        PlayerEventReader {
            token: self.hand_over(Some(Target::Reader)).unwrap_or(0),
            shared: Arc::clone(&self.shared),
        }
    }

    fn hand_over(&self, target: Option<Target>) -> Option<u64> {
        let (token, retired) = self.shared.change(|queue| {
            (!queue.ended).then(|| (queue.replace_target(target), queue.listeners_retired))
        })?;
        self.start();
        self.wait_for_ends(retired);
        Some(token)
    }

    pub(crate) fn clear(&self, token: u64) {
        let retired = self.shared.change(|queue| {
            queue.is_current(token).then(|| {
                queue.replace_target(None);
                queue.listeners_retired
            })
        });
        if let Some(retired) = retired {
            self.wait_for_ends(retired);
        }
    }

    pub(crate) fn end(&self) {
        self.shared.change(|queue| {
            queue.ended = true;
            queue.replace_target(None);
        });
        let thread = lock(&self.thread).take();
        match thread {
            Some((thread, id)) if id != std::thread::current().id() => {
                let _ = thread.join();
            }
            _ => {}
        }
    }

    fn start(&self) {
        let mut thread = lock(&self.thread);
        if thread.is_some() {
            return;
        }
        {
            let queue = lock(&self.shared.queue);
            let listens = matches!(queue.target, Some((_, Target::Listener(_))));
            if !listens && queue.ending.is_empty() {
                return;
            }
        }
        let shared = Arc::clone(&self.shared);
        match std::thread::Builder::new()
            .name("alpha2-player-events".into())
            .spawn(move || deliver(&shared))
        {
            Ok(handle) => {
                let id = handle.thread().id();
                *thread = Some((handle, id));
            }
            Err(error) => {
                alpha2_os::diagnostic!("alpha2 preview: no thread for the listener: {error}");
            }
        }
    }

    fn wait_for_ends(&self, retired: u64) {
        let (running, on_notifier) = {
            let thread = lock(&self.thread);
            let on_notifier = thread
                .as_ref()
                .is_some_and(|(_, id)| *id == std::thread::current().id());
            (thread.is_some(), on_notifier)
        };
        if on_notifier {
            return;
        }
        if !running {
            loop {
                let Some(listener) = lock(&self.shared.queue).ending.pop_front() else {
                    return;
                };
                call(Call::End(listener));
                lock(&self.shared.queue).listeners_ended += 1;
            }
        }
        let mut queue = lock(&self.shared.queue);
        while queue.listeners_ended < retired {
            queue = self
                .shared
                .changed
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        self.end();
    }
}

fn deliver(shared: &Shared) {
    loop {
        let next = {
            let mut queue = lock(&shared.queue);
            loop {
                if let Some(listener) = queue.ending.pop_front() {
                    break Call::End(listener);
                }
                if queue.ended {
                    return;
                }
                if let Some((_, Target::Listener(listener))) = queue.target.clone()
                    && let Some(event) = queue.waiting.pop_front()
                {
                    break Call::Event(listener, event);
                }
                queue = shared
                    .changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let ends = matches!(next, Call::End(_));
        call(next);
        if ends {
            shared.change(|queue| queue.listeners_ended += 1);
        }
    }
}

/// Reads a player's events in order, each when the app asks for it. Dropping it ends it.
#[derive(uniffi::Object)]
pub struct PlayerEventReader {
    token: u64,
    shared: Arc<Shared>,
}

#[uniffi::export]
impl PlayerEventReader {
    /// The next event, waiting for one. Frame, level and failure events that came since the last
    /// call are the latest of each; every other event comes in turn. `None` once another reader
    /// or listener took this one's place, it was ended or the player ended.
    pub async fn next(&self) -> Option<PlayerEvent> {
        NextEvent(self).await
    }

    /// Ends the reader: waiting and later calls of [`PlayerEventReader::next`] give `None`.
    pub fn end(&self) {
        self.shared.change(|queue| {
            if queue.is_current(self.token) {
                queue.replace_target(None);
            }
        });
    }
}

impl Drop for PlayerEventReader {
    fn drop(&mut self) {
        self.end();
    }
}

struct NextEvent<'a>(&'a PlayerEventReader);

impl Future for NextEvent<'_> {
    type Output = Option<PlayerEvent>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let mut queue = lock(&self.0.shared.queue);
        if !queue.is_current(self.0.token) {
            return Poll::Ready(None);
        }
        if let Some(event) = queue.waiting.pop_front() {
            return Poll::Ready(Some(event));
        }
        if !queue
            .readers
            .iter()
            .any(|reader| reader.will_wake(context.waker()))
        {
            queue.readers.push(context.waker().clone());
        }
        Poll::Pending
    }
}

fn call(call: Call) {
    let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || match call {
        Call::Event(listener, event) => listener.on_event(event),
        Call::End(listener) => listener.on_end(),
    }));
    match called {
        Ok(Ok(())) => {}
        Ok(Err(failure)) => {
            alpha2_os::diagnostic!("alpha2 preview: the player listener failed: {failure}");
        }
        Err(payload) => {
            alpha2_os::diagnostic!(
                "alpha2 preview: the player listener panicked: {}",
                alpha2_host_media::panic_text(&*payload)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    #[derive(Default)]
    struct Latched {
        open: Mutex<bool>,
        opened: Condvar,
        heard: Mutex<Vec<PlayerEvent>>,
        entered: AtomicBool,
        ends: Mutex<Vec<usize>>,
    }

    impl Latched {
        fn open(&self) {
            *lock(&self.open) = true;
            self.opened.notify_all();
        }

        fn heard(&self) -> Vec<PlayerEvent> {
            lock(&self.heard).clone()
        }

        fn ends(&self) -> Vec<usize> {
            lock(&self.ends).clone()
        }
    }

    impl PlayerListener for Latched {
        fn on_event(&self, event: PlayerEvent) -> Result<(), ListenerFailure> {
            self.entered.store(true, Ordering::Release);
            let mut open = lock(&self.open);
            while !*open {
                open = self
                    .opened
                    .wait(open)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            drop(open);
            lock(&self.heard).push(event);
            Ok(())
        }

        fn on_end(&self) -> Result<(), ListenerFailure> {
            let heard = lock(&self.heard).len();
            lock(&self.ends).push(heard);
            Ok(())
        }
    }

    fn frame(position_ticks: i64) -> PlayerEvent {
        PlayerEvent::Frame {
            position_ticks,
            revision: 0,
            exact: true,
        }
    }

    fn levels(timeline_sample: i64) -> PlayerEvent {
        PlayerEvent::AudioLevels {
            levels: AudioLevels {
                timeline_sample,
                frames: 1024,
                nodes: Vec::new(),
            },
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn frame_events_coalesce_to_the_latest_and_state_events_all_arrive_in_order() {
        let notifier = Notifier::default();
        let listener = Arc::new(Latched::default());
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(PlayerEvent::Playing { sounding: true });
        until("the first event is being delivered", || {
            listener.entered.load(Ordering::Acquire)
        });
        for position in 1..=50 {
            notifier.post(frame(position));
        }
        notifier.post(PlayerEvent::Ended { position_ticks: 50 });
        notifier.post(frame(60));
        notifier.post(frame(61));
        notifier.post(PlayerEvent::Failed {
            message: "late".into(),
        });
        listener.open();
        until("every event arrives", || listener.heard().len() == 5);
        assert_eq!(
            listener.heard(),
            [
                PlayerEvent::Playing { sounding: true },
                frame(50),
                PlayerEvent::Ended { position_ticks: 50 },
                frame(61),
                PlayerEvent::Failed {
                    message: "late".into()
                },
            ]
        );
    }

    #[test]
    fn frame_and_level_events_each_coalesce_to_their_latest() {
        let notifier = Notifier::default();
        let listener = Arc::new(Latched::default());
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(PlayerEvent::Playing { sounding: true });
        until("the first event is being delivered", || {
            listener.entered.load(Ordering::Acquire)
        });
        for position in 1..=20 {
            notifier.post(frame(position));
            notifier.post(levels(position * 1024));
        }
        notifier.post(PlayerEvent::Paused { position_ticks: 20 });
        notifier.post(levels(30_000));
        listener.open();
        until("every event arrives", || listener.heard().len() == 5);
        assert_eq!(
            listener.heard(),
            [
                PlayerEvent::Playing { sounding: true },
                frame(20),
                levels(20 * 1024),
                PlayerEvent::Paused { position_ticks: 20 },
                levels(30_000),
            ]
        );
    }

    #[test]
    fn state_events_arrive_behind_a_long_run_of_failures() {
        let notifier = Notifier::default();
        let listener = Arc::new(Latched::default());
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(PlayerEvent::Failed {
            message: "first".into(),
        });
        until("the first event is being delivered", || {
            listener.entered.load(Ordering::Acquire)
        });
        notifier.post(PlayerEvent::Paused { position_ticks: 10 });
        for frame in 0..70 {
            notifier.post(PlayerEvent::Failed {
                message: format!("frame {frame}"),
            });
        }
        notifier.post(PlayerEvent::Ended { position_ticks: 20 });
        listener.open();
        until("the last event arrives", || {
            listener
                .heard()
                .contains(&PlayerEvent::Ended { position_ticks: 20 })
        });
        let heard = listener.heard();
        let paused = heard
            .iter()
            .position(|event| *event == PlayerEvent::Paused { position_ticks: 10 });
        let ended = heard
            .iter()
            .position(|event| *event == PlayerEvent::Ended { position_ticks: 20 });
        assert!(
            paused.is_some_and(|paused| ended.is_some_and(|ended| paused < ended)),
            "paused at {paused:?}, ended at {ended:?} of {} events",
            heard.len()
        );
    }

    #[test]
    fn no_event_arrives_after_the_listener_is_cleared() {
        let notifier = Notifier::default();
        let listener = Arc::new(Latched::default());
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(frame(1));
        notifier.post(PlayerEvent::Paused { position_ticks: 1 });
        until("the first event is being delivered", || {
            listener.entered.load(Ordering::Acquire)
        });
        let clearing = std::thread::spawn({
            let listener = Arc::clone(&listener);
            move || {
                std::thread::sleep(Duration::from_millis(50));
                listener.open();
            }
        });
        notifier.set_listener(None);
        assert_eq!(
            listener.heard(),
            [frame(1)],
            "the call in progress ended first"
        );
        notifier.post(frame(2));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(listener.heard(), [frame(1)]);
        clearing.join().expect("opener");
        notifier.end();
        notifier.post(frame(3));
        assert_eq!(listener.heard(), [frame(1)]);
    }

    struct Unruly(Mutex<Vec<PlayerEvent>>);

    impl PlayerListener for Unruly {
        fn on_event(&self, event: PlayerEvent) -> Result<(), ListenerFailure> {
            lock(&self.0).push(event.clone());
            match event {
                PlayerEvent::Frame {
                    position_ticks: 1, ..
                } => panic!("the app's listener broke"),
                PlayerEvent::Frame {
                    position_ticks: 2, ..
                } => Err(ListenerFailure::Failed {
                    reason: "the app said no".into(),
                }),
                _ => Ok(()),
            }
        }

        fn on_end(&self) -> Result<(), ListenerFailure> {
            panic!("the app's listener broke at its end")
        }
    }

    #[test]
    fn a_listener_that_panics_or_fails_does_not_stop_the_events() {
        let notifier = Notifier::default();
        let listener = Arc::new(Unruly(Mutex::default()));
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(frame(1));
        until("the panicking call", || lock(&listener.0).len() == 1);
        notifier.post(frame(2));
        until("the failing call", || lock(&listener.0).len() == 2);
        notifier.post(PlayerEvent::Paused { position_ticks: 2 });
        until("the call after them", || lock(&listener.0).len() == 3);
        notifier.end();
    }

    struct Clears(Arc<Notifier>, Mutex<u32>);

    impl PlayerListener for Clears {
        fn on_event(&self, _event: PlayerEvent) -> Result<(), ListenerFailure> {
            *lock(&self.1) += 1;
            self.0.set_listener(None);
            Ok(())
        }

        fn on_end(&self) -> Result<(), ListenerFailure> {
            Err(ListenerFailure::Failed {
                reason: "the app said no to its end".into(),
            })
        }
    }

    #[test]
    fn a_listener_may_clear_itself() {
        let notifier = Arc::new(Notifier::default());
        let listener = Arc::new(Clears(Arc::clone(&notifier), Mutex::default()));
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        notifier.post(frame(1));
        until("the call", || *lock(&listener.1) == 1);
        notifier.post(frame(2));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*lock(&listener.1), 1);
        notifier.end();
    }

    fn listening() -> Arc<Latched> {
        let listener = Arc::new(Latched::default());
        listener.open();
        listener
    }

    #[test]
    fn a_stale_or_zero_token_keeps_the_current_listener() {
        let notifier = Notifier::default();
        let (first, second) = (listening(), listening());
        let stale = notifier.set_listener(Some(Arc::clone(&first) as Arc<dyn PlayerListener>));
        let current = notifier.set_listener(Some(Arc::clone(&second) as Arc<dyn PlayerListener>));
        assert!(stale != 0 && current != 0 && stale != current);
        assert_eq!(first.ends(), [0]);
        notifier.clear(stale);
        notifier.clear(0);
        notifier.post(frame(1));
        until("the current listener hears the frame", || {
            second.heard() == [frame(1)]
        });
        assert_eq!(second.ends(), Vec::<usize>::new());
        notifier.clear(current);
        assert_eq!(second.ends(), [1]);
        notifier.post(frame(2));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(second.heard(), [frame(1)]);
        assert_eq!(first.ends(), [0], "the first listener ends once");
        notifier.end();
        assert_eq!(second.ends(), [1], "a cleared listener does not end again");
    }

    #[test]
    fn a_replaced_listener_ends_after_its_last_event_before_the_replacement_returns() {
        let notifier = Notifier::default();
        let replaced = Arc::new(Latched::default());
        notifier.set_listener(Some(Arc::clone(&replaced) as Arc<dyn PlayerListener>));
        notifier.post(PlayerEvent::Playing { sounding: false });
        until("the first event is being delivered", || {
            replaced.entered.load(Ordering::Acquire)
        });
        notifier.post(frame(1));
        let opener = std::thread::spawn({
            let replaced = Arc::clone(&replaced);
            move || {
                std::thread::sleep(Duration::from_millis(50));
                replaced.open();
            }
        });
        notifier.set_listener(Some(listening() as Arc<dyn PlayerListener>));
        assert_eq!(replaced.heard(), [PlayerEvent::Playing { sounding: false }]);
        assert_eq!(replaced.ends(), [1]);
        opener.join().expect("opener");
        notifier.end();
        assert_eq!(replaced.ends(), [1]);
    }

    #[test]
    fn the_listener_ends_with_the_notifier_and_one_set_afterwards_ends_at_once() {
        let notifier = Notifier::default();
        let current = listening();
        notifier.set_listener(Some(Arc::clone(&current) as Arc<dyn PlayerListener>));
        notifier.end();
        assert_eq!(current.ends(), [0]);
        let late = listening();
        assert_eq!(
            notifier.set_listener(Some(Arc::clone(&late) as Arc<dyn PlayerListener>)),
            0
        );
        assert_eq!(late.ends(), [0]);
    }

    #[test]
    fn a_failing_or_panicking_end_does_not_stop_the_events() {
        let notifier = Arc::new(Notifier::default());
        notifier.set_listener(Some(
            Arc::new(Unruly(Mutex::default())) as Arc<dyn PlayerListener>
        ));
        notifier.set_listener(Some(
            Arc::new(Clears(Arc::clone(&notifier), Mutex::default())) as Arc<dyn PlayerListener>,
        ));
        let last = listening();
        notifier.set_listener(Some(Arc::clone(&last) as Arc<dyn PlayerListener>));
        notifier.post(frame(1));
        until("the listener after them hears the frame", || {
            last.heard() == [frame(1)]
        });
        notifier.end();
        assert_eq!(last.ends(), [1]);
    }

    #[test]
    fn replacing_a_listener_returns_once_the_old_one_ended_also_when_the_new_one_is_slow() {
        let notifier = Arc::new(Notifier::default());
        let (old, new) = (Arc::new(Latched::default()), Arc::new(Latched::default()));
        notifier.set_listener(Some(Arc::clone(&old) as Arc<dyn PlayerListener>));
        notifier.post(frame(1));
        until("the old listener is busy", || {
            old.entered.load(Ordering::Acquire)
        });
        let (returned, wait) = std::sync::mpsc::channel();
        let setting = std::thread::spawn({
            let (notifier, new) = (Arc::clone(&notifier), Arc::clone(&new));
            move || {
                notifier.set_listener(Some(new as Arc<dyn PlayerListener>));
                returned.send(()).expect("the test waits");
            }
        });
        until("the new listener is set", || {
            lock(&notifier.shared.queue).issued == 2
        });
        notifier.post(frame(2));
        old.open();
        let returned = wait.recv_timeout(Duration::from_secs(10));
        until("the new listener is busy", || {
            new.entered.load(Ordering::Acquire)
        });
        new.open();
        setting.join().expect("set");
        assert_eq!(returned, Ok(()), "it waited for the new listener");
        assert_eq!(old.ends(), [1]);
        notifier.end();
    }

    #[derive(Default)]
    struct Woken(std::sync::atomic::AtomicUsize);

    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn poll(reader: &PlayerEventReader, woken: &Arc<Woken>) -> Poll<Option<PlayerEvent>> {
        let waker = Waker::from(Arc::clone(woken));
        Pin::new(&mut NextEvent(reader)).poll(&mut Context::from_waker(&waker))
    }

    #[test]
    fn a_slow_reader_gets_the_latest_frame_and_every_pause() {
        let notifier = Notifier::default();
        let reader = notifier.reader();
        let paused = |position_ticks| PlayerEvent::Paused { position_ticks };
        for second in 0..3 {
            for position in 0..30 {
                notifier.post(frame(second * 30 + position));
                notifier.post(levels(second * 30 + position));
            }
            notifier.post(paused(second));
        }
        notifier.post(frame(90));
        for second in 0..3 {
            let last = second * 30 + 29;
            for event in [frame(last), levels(last), paused(second)] {
                assert_eq!(pollster::block_on(reader.next()), Some(event));
            }
        }
        assert_eq!(pollster::block_on(reader.next()), Some(frame(90)));
        assert!(poll(&reader, &Arc::default()).is_pending());
        notifier.end();
        assert_eq!(pollster::block_on(reader.next()), None);
    }

    #[test]
    fn a_reader_ends_when_a_listener_takes_its_place() {
        let notifier = Notifier::default();
        let first = notifier.reader();
        let woken = Arc::default();
        assert!(poll(&first, &woken).is_pending());
        let second = notifier.reader();
        assert_eq!(woken.0.load(Ordering::Acquire), 1);
        assert_eq!(poll(&first, &woken), Poll::Ready(None));
        drop(first);
        assert!(poll(&second, &woken).is_pending());
        let listener = listening();
        notifier.set_listener(Some(Arc::clone(&listener) as Arc<dyn PlayerListener>));
        assert_eq!(poll(&second, &woken), Poll::Ready(None));
        second.end();
        notifier.post(frame(1));
        until("the listener hears the frame", || {
            listener.heard() == [frame(1)]
        });
        let third = notifier.reader();
        assert_eq!(listener.ends(), [1]);
        assert!(poll(&third, &woken).is_pending());
        third.end();
        assert_eq!(poll(&third, &woken), Poll::Ready(None));
        notifier.end();
        assert_eq!(poll(&notifier.reader(), &woken), Poll::Ready(None));
    }

    #[test]
    fn dropping_a_waiting_next_loses_no_event() {
        let notifier = Notifier::default();
        let reader = notifier.reader();
        let woken = Arc::default();
        assert!(poll(&reader, &woken).is_pending());
        notifier.post(PlayerEvent::Playing { sounding: false });
        notifier.post(frame(1));
        assert_eq!(woken.0.load(Ordering::Acquire), 1);
        assert_eq!(
            pollster::block_on(reader.next()),
            Some(PlayerEvent::Playing { sounding: false })
        );
        assert_eq!(pollster::block_on(reader.next()), Some(frame(1)));
    }
}
