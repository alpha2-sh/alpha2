//! What a player tells its listener, delivered on a thread of its own so the listener cannot
//! delay a frame.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{JoinHandle, ThreadId};

use crate::diagnostics::ListenerFailure;

/// Something a player did.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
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
    /// Playing started.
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
}

/// Receives a player's events.
#[uniffi::export(with_foreign)]
pub trait PlayerListener: Send + Sync {
    /// Called with each event in order on the player's notifier thread, never on the thread
    /// that draws. While it runs, newer frame events replace older ones that wait, so a slow
    /// listener gets the latest frame; every other event waits its turn.
    ///
    /// # Errors
    /// A failure, or anything the listener throws, is a diagnostic line and drops nothing else.
    fn on_event(&self, event: PlayerEvent) -> Result<(), ListenerFailure>;
}

const MOST_WAITING: usize = 64;

#[derive(Default)]
struct Queue {
    listener: Option<Arc<dyn PlayerListener>>,
    waiting: VecDeque<PlayerEvent>,
    delivering: bool,
    ended: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
pub(crate) struct Notifier {
    shared: Arc<Shared>,
    thread: Mutex<Option<(JoinHandle<()>, ThreadId)>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Notifier {
    pub(crate) fn post(&self, event: PlayerEvent) {
        let mut queue = lock(&self.shared.queue);
        if queue.listener.is_none() || queue.ended {
            return;
        }
        let waiting = &mut queue.waiting;
        if matches!(event, PlayerEvent::Frame { .. })
            && let Some(last @ PlayerEvent::Frame { .. }) = waiting.back_mut()
        {
            *last = event;
        } else {
            if waiting.len() >= MOST_WAITING {
                let oldest = waiting
                    .iter()
                    .position(|event| matches!(event, PlayerEvent::Frame { .. }))
                    .unwrap_or(0);
                waiting.remove(oldest);
            }
            waiting.push_back(event);
        }
        self.shared.changed.notify_all();
    }

    pub(crate) fn set_listener(&self, listener: Option<Arc<dyn PlayerListener>>) {
        let starts = listener.is_some();
        {
            let mut queue = lock(&self.shared.queue);
            if queue.ended {
                return;
            }
            queue.listener = listener;
            queue.waiting.clear();
        }
        if starts {
            self.start();
        }
        self.settle();
    }

    pub(crate) fn end(&self) {
        {
            let mut queue = lock(&self.shared.queue);
            queue.ended = true;
            queue.listener = None;
            queue.waiting.clear();
            self.shared.changed.notify_all();
        }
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

    fn settle(&self) {
        let on_notifier = lock(&self.thread)
            .as_ref()
            .is_some_and(|(_, id)| *id == std::thread::current().id());
        if on_notifier {
            return;
        }
        let mut queue = lock(&self.shared.queue);
        while queue.delivering {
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
        let (listener, event) = {
            let mut queue = lock(&shared.queue);
            loop {
                if queue.ended {
                    return;
                }
                if let Some(listener) = queue.listener.clone()
                    && let Some(event) = queue.waiting.pop_front()
                {
                    queue.delivering = true;
                    break (listener, event);
                }
                queue = shared
                    .changed
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let called =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener.on_event(event)));
        match called {
            Ok(Ok(())) => {}
            Ok(Err(failure)) => {
                alpha2_os::diagnostic!("alpha2 preview: the player listener failed: {failure}");
            }
            Err(payload) => {
                alpha2_os::diagnostic!(
                    "alpha2 preview: the player listener panicked: {}",
                    alpha2_host_core::panic_text(&*payload)
                );
            }
        }
        drop(listener);
        lock(&shared.queue).delivering = false;
        shared.changed.notify_all();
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
    }

    impl Latched {
        fn open(&self) {
            *lock(&self.open) = true;
            self.opened.notify_all();
        }

        fn heard(&self) -> Vec<PlayerEvent> {
            lock(&self.heard).clone()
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
    }

    fn frame(position_ticks: i64) -> PlayerEvent {
        PlayerEvent::Frame {
            position_ticks,
            revision: 0,
            exact: true,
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
}
