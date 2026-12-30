use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use alpha2_extensions::ExtensionError;
use alpha2_host_worker::{CancelCheck, IdlePool};

use crate::client::{LiveReader, ReaderPolicy};
use crate::failure::not_started;

pub(crate) const MAX_READERS: usize = 16;
const IDLE_TTL: Duration = Duration::from_secs(60);
const WAIT_INTERVAL: Duration = Duration::from_millis(20);

struct Places {
    taken: usize,
    holders: Vec<Weak<Holder>>,
}

pub(crate) struct Pool {
    policy: ReaderPolicy,
    idle: IdlePool<(), LiveReader>,
    places: Mutex<Places>,
    freed: Condvar,
    replaced: AtomicBool,
    clock: AtomicU64,
}

#[derive(Default)]
pub(crate) struct Holder {
    lease: Mutex<Option<Lease>>,
    used: AtomicU64,
}

impl Holder {
    pub(crate) fn take(&self) -> Option<Lease> {
        self.lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub(crate) fn put(&self, lease: Lease) {
        let pool = Arc::clone(&lease.pool);
        self.used.store(
            pool.clock.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        *self.lease.lock().unwrap_or_else(PoisonError::into_inner) = Some(lease);
        pool.freed.notify_all();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    }
}

impl Pool {
    pub(crate) fn new(policy: ReaderPolicy) -> Self {
        Self {
            idle: IdlePool::new("reader", policy.max_idle, IDLE_TTL),
            policy,
            places: Mutex::new(Places {
                taken: 0,
                holders: Vec::new(),
            }),
            freed: Condvar::new(),
            replaced: AtomicBool::new(false),
            clock: AtomicU64::new(0),
        }
    }

    fn places(&self) -> MutexGuard<'_, Places> {
        self.places.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn is_replaced(&self) -> bool {
        self.replaced.load(Ordering::Relaxed)
    }

    pub(crate) fn shutdown(&self) {
        self.idle.shutdown();
    }

    pub(crate) fn idle_count(&self) -> usize {
        self.idle.idle_count()
    }

    pub(crate) fn holder(&self) -> Arc<Holder> {
        let holder = Arc::new(Holder::default());
        let mut places = self.places();
        places.holders.retain(|known| known.strong_count() > 0);
        places.holders.push(Arc::downgrade(&holder));
        holder
    }

    fn give_up(&self) -> Option<Lease> {
        let mut holders = self
            .places()
            .holders
            .iter()
            .filter_map(Weak::upgrade)
            .collect::<Vec<_>>();
        holders.sort_by_key(|holder| holder.used.load(Ordering::Relaxed));
        holders.iter().find_map(|holder| holder.take())
    }
}

pub(crate) struct Lease {
    reader: Option<LiveReader>,
    pool: Arc<Pool>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.reader.take());
        self.pool.places().taken -= 1;
        self.pool.freed.notify_all();
    }
}

impl Lease {
    pub(crate) fn take(pool: &Arc<Pool>, cancel: &CancelCheck) -> Result<Self, ExtensionError> {
        let mut lease = Self::place(pool, cancel)?;
        if !lease.reader.as_mut().is_some_and(LiveReader::reset) {
            lease.reader = None;
        }
        if lease.reader.is_none() {
            lease.reader = pool.idle.take(&());
        }
        if lease.reader.is_none() {
            let started = LiveReader::start(&pool.policy, Arc::clone(cancel));
            lease.reader = Some(started.map_err(|failed| {
                if failed.replaced {
                    pool.replaced.store(true, Ordering::Relaxed);
                }
                failed.error
            })?);
        }
        Ok(lease)
    }

    fn place(pool: &Arc<Pool>, cancel: &CancelCheck) -> Result<Self, ExtensionError> {
        loop {
            {
                let mut places = pool.places();
                if places.taken < MAX_READERS {
                    places.taken += 1;
                    return Ok(Self {
                        reader: None,
                        pool: Arc::clone(pool),
                    });
                }
            }
            if let Some(lease) = pool.give_up() {
                return Ok(lease);
            }
            if cancel() {
                return Err(ExtensionError::Cancelled);
            }
            let places = pool.places();
            if places.taken >= MAX_READERS {
                let _waiting = alpha2_extensions::bounded_wait();
                drop(
                    pool.freed
                        .wait_timeout(places, WAIT_INTERVAL)
                        .unwrap_or_else(PoisonError::into_inner),
                );
            }
        }
    }

    pub(crate) fn reader(&mut self) -> Result<&mut LiveReader, ExtensionError> {
        self.reader
            .as_mut()
            .ok_or_else(|| not_started("it is gone"))
    }

    pub(crate) fn settle(mut self, failed: Option<&ExtensionError>) {
        if failed.is_some_and(ends_reader) {
            return;
        }
        if let Some(mut reader) = self.reader.take()
            && self.pool.policy.max_idle > 0
            && reader.reset()
        {
            self.pool.idle.put((), reader);
        }
    }
}

pub(crate) const fn ends_reader(error: &ExtensionError) -> bool {
    matches!(
        error,
        ExtensionError::Reader { .. } | ExtensionError::Cancelled
    )
}
