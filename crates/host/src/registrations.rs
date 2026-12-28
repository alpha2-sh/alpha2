//! Runtime effects and effect resources on the shared renderer, held by the requests that use them.
//!
//! A request holds each id under the identity it defines it with (an effect's definition, a
//! resource's bytes). Two requests holding one id share its registration when their identities
//! match; otherwise the later one waits until the earlier releases it. Registrations nobody holds
//! stay for reuse until a request that does not want them registers its own.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::error::HostPipelineError;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Key {
    Effect(String, u32),
    Resource(String),
}

struct Live {
    identity: String,
    users: usize,
    /// Why registering it failed; nothing is registered then.
    refused: Option<HostPipelineError>,
}

const STOP_POLL: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(crate) struct Registrations {
    live: Mutex<HashMap<Key, Live>>,
    released: Condvar,
}

impl Registrations {
    fn lock(&self) -> MutexGuard<'_, HashMap<Key, Live>> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds every `wanted` key under its identity, and returns, per key, why its registration
    /// was refused, if it was.
    ///
    /// Waits while another request holds a wanted key under another identity, and ends the wait
    /// with a cancelled error once the calling request is cancelled or the host terminates or
    /// retires. No key is taken before the wait ends. `register` runs for a key not registered
    /// under its identity, or registered by nobody's hold with a refusal; `unregister` for each
    /// registration nobody holds that `wanted` does not name as it is. Each key goes into `held`
    /// as soon as its count is taken, so a caller that releases `held` on unwind releases every
    /// count a panicking `register` left.
    pub(crate) fn hold(
        &self,
        wanted: &[(Key, String)],
        held: &mut Vec<Key>,
        register: &mut dyn FnMut(&Key) -> Option<HostPipelineError>,
        unregister: &mut dyn FnMut(&Key),
    ) -> Result<Vec<Option<HostPipelineError>>, HostPipelineError> {
        self.hold_until(
            wanted,
            held,
            register,
            unregister,
            &crate::termination::request_stopped,
        )
        .map_err(crate::termination::cancelled_by_request_or_termination)
    }

    fn hold_until(
        &self,
        wanted: &[(Key, String)],
        held: &mut Vec<Key>,
        register: &mut dyn FnMut(&Key) -> Option<HostPipelineError>,
        unregister: &mut dyn FnMut(&Key),
        stopped: &dyn Fn() -> bool,
    ) -> Result<Vec<Option<HostPipelineError>>, HostPipelineError> {
        assert!(
            held.is_empty(),
            "a request waits only while it holds nothing"
        );
        let mut live = self.lock();
        while wanted.iter().any(|(key, identity)| {
            live.get(key)
                .is_some_and(|held| held.users > 0 && held.identity != *identity)
        }) {
            if stopped() {
                return Err(HostPipelineError::cancelled(
                    "cancelled while waiting for a runtime effect or resource another request holds",
                ));
            }
            let _idle = crate::heartbeat::request_idle();
            live = self
                .released
                .wait_timeout(live, STOP_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let stale = live
            .iter()
            .filter(|(key, live)| {
                live.users == 0
                    && (live.refused.is_some()
                        || wanted
                            .iter()
                            .find(|(wanted, _)| wanted == *key)
                            .is_none_or(|(_, identity)| *identity != live.identity))
            })
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in stale {
            if live.remove(&key).is_some_and(|held| held.refused.is_none()) {
                unregister(&key);
            }
        }
        Ok(wanted
            .iter()
            .map(|(key, identity)| {
                let refused = if let Some(shared) = live.get_mut(key) {
                    shared.users += 1;
                    shared.refused.clone()
                } else {
                    let refused = register(key);
                    live.insert(
                        key.clone(),
                        Live {
                            identity: identity.clone(),
                            users: 1,
                            refused: refused.clone(),
                        },
                    );
                    refused
                };
                held.push(key.clone());
                refused
            })
            .collect())
    }

    pub(crate) fn release(&self, keys: &[Key]) {
        if keys.is_empty() {
            return;
        }
        let mut live = self.lock();
        for key in keys {
            if let Some(held) = live.get_mut(key) {
                held.users = held.users.saturating_sub(1);
            }
        }
        drop(live);
        self.released.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;

    fn effect(id: &str) -> Key {
        Key::Effect(id.to_owned(), 1)
    }

    #[test]
    fn one_identity_is_shared_and_another_waits_for_its_release() {
        let registrations = Arc::new(Registrations::default());
        let mut registered = Vec::new();
        let first = registrations
            .hold(
                &[(effect("tint"), "red".to_owned())],
                &mut Vec::new(),
                &mut |key| {
                    registered.push(key.clone());
                    None
                },
                &mut |_| panic!("nothing to unregister"),
            )
            .expect("not stopped");
        assert_eq!(first, [None]);
        let shared = registrations
            .hold(
                &[(effect("tint"), "red".to_owned())],
                &mut Vec::new(),
                &mut |_| panic!("registered once"),
                &mut |_| panic!("held"),
            )
            .expect("not stopped");
        assert_eq!(shared, [None]);
        assert_eq!(registered, [effect("tint")]);
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiting = {
            let registrations = Arc::clone(&registrations);
            std::thread::spawn(move || {
                registrations
                    .hold(
                        &[(effect("tint"), "blue".to_owned())],
                        &mut Vec::new(),
                        &mut |_| {
                            sender.send("registered").expect("send");
                            Some(HostPipelineError::new("refused"))
                        },
                        &mut |_| sender.send("unregistered").expect("send"),
                    )
                    .expect("not stopped")
            })
        };
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
        registrations.release(&[effect("tint")]);
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
        registrations.release(&[effect("tint")]);
        assert_eq!(
            waiting.join().expect("join"),
            [Some(HostPipelineError::new("refused"))]
        );
        assert_eq!(
            receiver.try_iter().collect::<Vec<_>>(),
            ["unregistered", "registered"]
        );
    }

    #[test]
    fn idle_registrations_go_when_a_request_wants_others() {
        let registrations = Registrations::default();
        registrations
            .hold(
                &[(effect("old"), "a".to_owned())],
                &mut Vec::new(),
                &mut |_| None,
                &mut |_| {},
            )
            .expect("not stopped");
        registrations
            .hold(
                &[(Key::Resource("lut".to_owned()), "bytes".to_owned())],
                &mut Vec::new(),
                &mut |_| None,
                &mut |_| {},
            )
            .expect("not stopped");
        registrations.release(&[effect("old"), Key::Resource("lut".to_owned())]);
        let mut unregistered = Vec::new();
        registrations
            .hold(&[], &mut Vec::new(), &mut |_| None, &mut |key| {
                unregistered.push(key.clone());
            })
            .expect("not stopped");
        unregistered.sort_by_key(|key| format!("{key:?}"));
        assert_eq!(
            unregistered,
            [effect("old"), Key::Resource("lut".to_owned())]
        );
    }

    #[test]
    fn a_registration_that_panics_leaves_no_count_its_holder_cannot_release() {
        let registrations = Arc::new(Registrations::default());
        let mut held = Vec::new();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            registrations
                .hold(
                    &[
                        (effect("first"), "a".to_owned()),
                        (effect("second"), "a".to_owned()),
                    ],
                    &mut held,
                    &mut |key| {
                        assert_ne!(*key, effect("second"), "injected registration panic");
                        None
                    },
                    &mut |_| {},
                )
                .expect("not stopped")
        }));
        assert!(unwound.is_err());
        registrations.release(&held);
        let (sender, receiver) = std::sync::mpsc::channel();
        let other = Arc::clone(&registrations);
        std::thread::spawn(move || {
            let held = other
                .hold(
                    &[(effect("first"), "b".to_owned())],
                    &mut Vec::new(),
                    &mut |_| None,
                    &mut |_| {},
                )
                .expect("not stopped");
            let _ = sender.send(held);
        });
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("not left waiting"),
            [None]
        );
    }

    #[test]
    fn a_refusal_nobody_holds_is_registered_again() {
        let registrations = Registrations::default();
        let mut held = Vec::new();
        let refused = registrations
            .hold(
                &[(Key::Resource("lut".to_owned()), "bytes".to_owned())],
                &mut held,
                &mut |_| Some(HostPipelineError::new("device busy")),
                &mut |_| panic!("a refusal is not registered"),
            )
            .expect("not stopped");
        assert_eq!(refused, [Some(HostPipelineError::new("device busy"))]);
        registrations.release(&held);
        let mut registered = 0;
        let again = registrations
            .hold(
                &[(Key::Resource("lut".to_owned()), "bytes".to_owned())],
                &mut Vec::new(),
                &mut |_| {
                    registered += 1;
                    None
                },
                &mut |_| panic!("a refusal is not registered"),
            )
            .expect("not stopped");
        assert_eq!((again, registered), (vec![None], 1));
    }

    #[test]
    fn a_cancelled_request_stops_waiting_for_a_held_effect() {
        let registrations = Arc::new(Registrations::default());
        registrations
            .hold(
                &[(effect("fade"), "first".to_owned())],
                &mut Vec::new(),
                &mut |_| None,
                &mut |_| panic!("nothing to unregister"),
            )
            .expect("not stopped");
        let id = "registration-wait-cancelled";
        let (sender, receiver) = std::sync::mpsc::channel();
        let waiting = {
            let registrations = Arc::clone(&registrations);
            std::thread::spawn(move || {
                let _request = crate::termination::terminations().begin_request(id);
                sender.send("waiting").expect("send");
                let held = registrations.hold(
                    &[(effect("fade"), "second".to_owned())],
                    &mut Vec::new(),
                    &mut |_| None,
                    &mut |_| {},
                );
                let cancelled = held.is_err_and(|error| error.is_cancelled());
                sender
                    .send(if cancelled { "returned" } else { "held" })
                    .expect("send");
            })
        };
        assert_eq!(receiver.recv().expect("started"), "waiting");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            crate::termination::terminations().cancel_request(id),
            "running"
        );
        let returned = receiver.recv_timeout(Duration::from_secs(1));
        registrations.release(&[effect("fade")]);
        waiting.join().expect("join");
        assert_eq!(
            returned,
            Ok("returned"),
            "the cancelled request still waits for the other holder"
        );
    }

    #[test]
    fn a_retiring_host_ends_the_wait_and_a_stopped_request_does_not_wait() {
        fn ignore(_: alpha2_os::Termination) {}
        let terminations: &'static crate::termination::Terminations = Box::leak(Box::new(
            crate::termination::Terminations::new(ignore, ignore),
        ));
        let registrations = Arc::new(Registrations::default());
        registrations
            .hold(
                &[(effect("fade"), "first".to_owned())],
                &mut Vec::new(),
                &mut |_| None,
                &mut |_| {},
            )
            .expect("not stopped");
        let wait = |registrations: Arc<Registrations>| {
            std::thread::spawn(move || {
                let _request = terminations.begin_request("waits");
                let started = std::time::Instant::now();
                let held = registrations.hold_until(
                    &[(effect("fade"), "second".to_owned())],
                    &mut Vec::new(),
                    &mut |_| None,
                    &mut |_| {},
                    &|| terminations.request_stopped(),
                );
                (
                    held.is_err_and(|error| error.is_cancelled()),
                    started.elapsed(),
                )
            })
        };
        let waiting = wait(Arc::clone(&registrations));
        std::thread::sleep(Duration::from_millis(100));
        assert!(!waiting.is_finished(), "waits while the other holder runs");
        terminations.retire("device-lost");
        let (cancelled, _) = waiting.join().expect("join");
        assert!(cancelled, "the wait ends when the host retires");
        let (cancelled, waited) = wait(Arc::clone(&registrations)).join().expect("join");
        assert!(cancelled);
        assert!(waited < STOP_POLL, "waited {waited:?}");
    }

    fn hold_effect_and_lut(registrations: &Registrations, identity: &str, held: &mut Vec<Key>) {
        registrations
            .hold(
                &[
                    (effect("grade"), identity.to_owned()),
                    (Key::Resource("lut".to_owned()), identity.to_owned()),
                ],
                held,
                &mut |_| None,
                &mut |_| {},
            )
            .expect("not stopped");
    }

    #[test]
    fn two_requests_that_define_an_effect_and_a_lut_differently_take_turns() {
        let registrations = Arc::new(Registrations::default());
        let mut first = Vec::new();
        hold_effect_and_lut(&registrations, "a", &mut first);
        let (sender, receiver) = std::sync::mpsc::channel();
        let other = {
            let registrations = Arc::clone(&registrations);
            std::thread::spawn(move || {
                sender.send("waits").expect("send");
                let mut held = Vec::new();
                hold_effect_and_lut(&registrations, "b", &mut held);
                registrations.release(&held);
                sender.send("held").expect("send");
            })
        };
        assert_eq!(receiver.recv(), Ok("waits"));
        assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
        for key in [effect("grade"), Key::Resource("lut".to_owned())] {
            let live = registrations.lock();
            assert_eq!((live[&key].users, live[&key].identity.as_str()), (1, "a"));
        }
        registrations.release(&std::mem::take(&mut first));
        let (again, taken) = std::sync::mpsc::channel();
        let first = {
            let registrations = Arc::clone(&registrations);
            std::thread::spawn(move || {
                let mut held = Vec::new();
                hold_effect_and_lut(&registrations, "a", &mut held);
                registrations.release(&held);
                again.send("held").expect("send");
            })
        };
        let patience = Duration::from_secs(30);
        assert_eq!(taken.recv_timeout(patience), Ok("held"));
        assert_eq!(receiver.recv_timeout(patience), Ok("held"));
        first.join().expect("join");
        other.join().expect("join");
    }
}
