//! Workers kept between runs.

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A worker an [`IdlePool`] keeps.
pub trait Parked: Send + 'static {
    /// Whether it can take more work.
    fn is_alive(&self) -> bool;
    /// Ends it and waits for its end.
    fn terminate(self);
}

impl Parked for super::LiveWorker {
    fn is_alive(&self) -> bool {
        Self::is_alive(self)
    }

    fn terminate(self) {
        Self::terminate(self);
    }
}

struct IdleEntry<K, W> {
    key: K,
    worker: W,
    parked_at: Instant,
}

struct Entries<K, W> {
    shut_down: bool,
    idle: VecDeque<IdleEntry<K, W>>,
}

struct State<K, W> {
    max_idle: usize,
    idle_ttl: Duration,
    entries: Mutex<Entries<K, W>>,
    wake: Condvar,
}

impl<K, W> State<K, W> {
    fn lock(&self) -> MutexGuard<'_, Entries<K, W>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Inner<K, W: Parked> {
    state: Arc<State<K, W>>,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl<K, W: Parked> Inner<K, W> {
    fn shutdown(&self) {
        let drained = {
            let mut entries = self.state.lock();
            entries.shut_down = true;
            std::mem::take(&mut entries.idle)
        };
        self.state.wake.notify_all();
        for entry in drained {
            entry.worker.terminate();
        }
        if let Some(handle) = self
            .reaper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl<K, W: Parked> Drop for Inner<K, W> {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_reaper<K, W: Parked>(state: &State<K, W>) {
    let mut entries = state.lock();
    loop {
        if entries.shut_down {
            break;
        }
        let now = Instant::now();
        let mut expired = Vec::new();
        while let Some(front) = entries.idle.front() {
            if now.saturating_duration_since(front.parked_at) >= state.idle_ttl {
                if let Some(entry) = entries.idle.pop_front() {
                    expired.push(entry.worker);
                }
            } else {
                break;
            }
        }
        if !expired.is_empty() {
            drop(entries);
            for worker in expired {
                worker.terminate();
            }
            entries = state.lock();
            continue;
        }
        let wait = entries.idle.front().map(|front| {
            state
                .idle_ttl
                .saturating_sub(now.saturating_duration_since(front.parked_at))
        });
        entries = match wait {
            Some(duration) => {
                state
                    .wake
                    .wait_timeout(entries, duration.max(Duration::from_millis(1)))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => state
                .wake
                .wait(entries)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
}

/// A bounded pool of idle workers, each taken only for the key it was put back with. Clones share
/// it; the last one dropped shuts it down.
pub struct IdlePool<K, W: Parked> {
    inner: Arc<Inner<K, W>>,
}

impl<K, W: Parked> Clone for IdlePool<K, W> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<K: PartialEq + Send + 'static, W: Parked> IdlePool<K, W> {
    /// Creates a pool that keeps at most `max_idle` workers for up to `idle_ttl`; `name` is part
    /// of the name of the thread that ends the older ones.
    #[must_use]
    pub fn new(name: &str, max_idle: usize, idle_ttl: Duration) -> Self {
        let state = Arc::new(State {
            max_idle,
            idle_ttl,
            entries: Mutex::new(Entries {
                shut_down: false,
                idle: VecDeque::new(),
            }),
            wake: Condvar::new(),
        });
        let reaper = if max_idle > 0 && !idle_ttl.is_zero() {
            let watched = Arc::clone(&state);
            std::thread::Builder::new()
                .name(format!("alpha2-{name}-pool-reaper"))
                .spawn(move || run_reaper(&watched))
                .ok()
        } else {
            None
        };
        Self {
            inner: Arc::new(Inner {
                state,
                reaper: Mutex::new(reaper),
            }),
        }
    }

    /// Ends every idle worker at once and stops keeping any; idempotent.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// How many workers are idle.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.inner.state.lock().idle.len()
    }

    /// Whether [`Self::shutdown`] ran.
    #[must_use]
    pub fn is_shut_down(&self) -> bool {
        self.inner.state.lock().shut_down
    }

    /// The worker that was put back last with `key` and still lives.
    #[must_use]
    pub fn take(&self, key: &K) -> Option<W> {
        let mut stale = Vec::new();
        let found = {
            let mut entries = self.inner.state.lock();
            if entries.shut_down {
                return None;
            }
            let now = Instant::now();
            let mut matched = None;
            while let Some(index) = entries.idle.iter().rposition(|entry| entry.key == *key) {
                let Some(entry) = entries.idle.remove(index) else {
                    break;
                };
                let expired =
                    now.saturating_duration_since(entry.parked_at) >= self.inner.state.idle_ttl;
                if !expired && entry.worker.is_alive() {
                    matched = Some(entry.worker);
                    break;
                }
                stale.push(entry.worker);
            }
            matched
        };
        for worker in stale {
            worker.terminate();
        }
        found
    }

    /// Keeps `worker` for a later [`Self::take`], ending the oldest past the pool's size.
    pub fn put(&self, key: K, worker: W) {
        let evicted = {
            let mut entries = self.inner.state.lock();
            if entries.shut_down
                || self.inner.state.max_idle == 0
                || self.inner.state.idle_ttl.is_zero()
            {
                drop(entries);
                worker.terminate();
                return;
            }
            let mut evicted = Vec::new();
            while entries.idle.len() >= self.inner.state.max_idle {
                if let Some(oldest) = entries.idle.pop_front() {
                    evicted.push(oldest.worker);
                }
            }
            entries.idle.push_back(IdleEntry {
                key,
                worker,
                parked_at: Instant::now(),
            });
            self.inner.state.wake.notify_all();
            evicted
        };
        for worker in evicted {
            worker.terminate();
        }
    }
}

impl<K, W: Parked> PartialEq for IdlePool<K, W> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl<K, W: Parked> Eq for IdlePool<K, W> {}

impl<K, W: Parked> fmt::Debug for IdlePool<K, W> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self.inner.state.lock();
        formatter
            .debug_struct("IdlePool")
            .field("max_idle", &self.inner.state.max_idle)
            .field("idle_ttl", &self.inner.state.idle_ttl)
            .field("idle_count", &entries.idle.len())
            .field("shut_down", &entries.shut_down)
            .finish()
    }
}
