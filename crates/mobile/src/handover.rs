use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use alpha2_media::CancelToken;

use crate::error::Alpha2Error;
use crate::export::failed;

const POLL: Duration = Duration::from_millis(20);

struct State<T> {
    item: Option<T>,
    working: bool,
    ended: bool,
    abandoned: bool,
}

pub(crate) enum Put<T> {
    Taken,
    Back(T),
}

pub(crate) struct Handover<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

impl<T> Handover<T> {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                item: None,
                working: false,
                ended: false,
                abandoned: false,
            }),
            changed: Condvar::new(),
        }
    }

    pub(crate) fn put(
        &self,
        item: T,
        gives_way: &dyn Fn() -> bool,
        cancel: &CancelToken,
    ) -> Result<Put<T>, Alpha2Error> {
        let mut state = self.lock();
        loop {
            if cancel.is_cancelled() {
                return Err(Alpha2Error::Aborted);
            }
            if state.abandoned {
                return Err(failed("INTERNAL", "the delivery thread ended"));
            }
            if state.item.is_none() && !state.working {
                state.item = Some(item);
                drop(state);
                self.changed.notify_all();
                return Ok(Put::Taken);
            }
            if gives_way() {
                return Ok(Put::Back(item));
            }
            state = self
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub(crate) fn sender(&self) -> SenderEnd<'_, T> {
        SenderEnd(self)
    }

    pub(crate) fn each(&self, mut work: impl FnMut(T)) {
        let _receiver = ReceiverEnd(self);
        while let Some(item) = self.next() {
            work(item);
        }
    }

    fn next(&self) -> Option<T> {
        let mut state = self.lock();
        state.working = false;
        self.changed.notify_all();
        loop {
            if let Some(item) = state.item.take() {
                state.working = true;
                return Some(item);
            }
            if state.ended {
                return None;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct SenderEnd<'a, T>(&'a Handover<T>);

impl<T> Drop for SenderEnd<'_, T> {
    fn drop(&mut self) {
        self.0.lock().ended = true;
        self.0.changed.notify_all();
    }
}

struct ReceiverEnd<'a, T>(&'a Handover<T>);

impl<T> Drop for ReceiverEnd<'_, T> {
    fn drop(&mut self) {
        self.0.lock().abandoned = true;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    const WAIT: Duration = Duration::from_secs(20);

    #[test]
    fn pictures_come_in_order_and_one_ahead() {
        let handover = Handover::new();
        let cancel = CancelToken::default();
        let (started, starts) = channel();
        let (release, released) = channel();
        std::thread::scope(|scope| {
            let delivering = &handover;
            scope.spawn(move || {
                delivering.each(|item: u32| {
                    started.send(item).expect("started");
                    released.recv_timeout(WAIT).expect("released");
                });
            });
            let sender = handover.sender();
            let put = |item, gives_way: bool| {
                handover
                    .put(item, &|| gives_way, &cancel)
                    .expect("delivering")
            };
            assert!(matches!(put(0, true), Put::Taken));
            assert_eq!(starts.recv_timeout(WAIT), Ok(0));
            assert!(matches!(put(1, true), Put::Back(1)));
            release.send(()).expect("release");
            assert!(matches!(put(1, false), Put::Taken));
            assert_eq!(starts.recv_timeout(WAIT), Ok(1));
            assert!(matches!(put(2, true), Put::Back(2)));
            cancel.cancel();
            assert!(matches!(
                handover.put(2, &|| false, &cancel),
                Err(Alpha2Error::Aborted)
            ));
            release.send(()).expect("release");
            drop(sender);
        });
        assert!(starts.try_recv().is_err());
    }
}
