//! GPU devices a test can lose, for whatever a job or a preview opens.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};

use alpha2_gpu::lossy::LossSwitch;

#[derive(Default)]
struct Devices {
    enabled: bool,
    lose_next_after: Option<u64>,
    refused_opens: usize,
    losses: usize,
    switches: Vec<LossSwitch>,
}

#[derive(Clone, Default)]
pub(crate) struct LossyDevices(Arc<Mutex<Devices>>);

thread_local! {
    #[cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]
    static OPENING: RefCell<Option<LossyDevices>> = const { RefCell::new(None) };
}

pub(crate) fn opening() -> Option<LossyDevices> {
    OPENING.with_borrow(Clone::clone)
}

impl LossyDevices {
    pub(crate) fn enable(&self) {
        self.lock().enabled = true;
    }

    pub(crate) fn lose_next_after(&self, submissions: u64) {
        let mut devices = self.lock();
        devices.enabled = true;
        devices.lose_next_after = Some(submissions);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn refuse_opens(&self, count: usize) {
        self.lock().refused_opens = count;
    }

    pub(crate) fn refuses_open(&self) -> bool {
        let mut devices = self.lock();
        let refuses = devices.refused_opens > 0;
        devices.refused_opens = devices.refused_opens.saturating_sub(1);
        refuses
    }

    pub(crate) fn saw_loss(&self) {
        self.lock().losses += 1;
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn losses(&self) -> usize {
        self.lock().losses
    }

    pub(crate) fn opened(&self, switch: LossSwitch) {
        let mut devices = self.lock();
        if let Some(submissions) = devices.lose_next_after.take() {
            switch.lose_after_submissions(submissions);
        }
        devices.switches.push(switch);
    }

    pub(crate) fn count(&self) -> usize {
        self.lock().switches.len()
    }

    pub(crate) fn newest(&self) -> Option<LossSwitch> {
        self.lock().switches.last().cloned()
    }

    pub(crate) fn during<T>(&self, open: impl FnOnce() -> T) -> T {
        struct Restore(Option<LossyDevices>);
        impl Drop for Restore {
            fn drop(&mut self) {
                OPENING.set(self.0.take());
            }
        }
        let enabled = self.lock().enabled;
        let _restore = Restore(OPENING.replace(enabled.then(|| self.clone())));
        open()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Devices> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
