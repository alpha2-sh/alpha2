//! Request cancellation and graceful process termination on signals or parent exit.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use alpha2_media::CancelToken;
use alpha2_os::Termination;

use crate::lifecycle::DrainReason;

pub(crate) struct Terminations {
    state: Mutex<State>,
    /// Called when a termination was requested and the last request being handled is answered.
    on_idle: fn(Termination),
    /// Called when a termination's grace runs out, whatever still runs.
    on_deadline: fn(Termination),
    deadline_started: std::sync::atomic::AtomicBool,
}

struct State {
    requested: Option<Termination>,
    /// Requests from their frame being read until answered.
    busy: usize,
    /// Export cancel tokens and the request each belongs to, if known.
    running: Vec<(u64, Option<u64>, CancelToken)>,
    next: u64,
    /// Requests being handled, from [`Terminations::begin_request`] until answered.
    active: Vec<Active>,
    /// Set once the host retires: every export starts cancelled.
    retiring: Option<&'static str>,
    /// Ids cancelled before they were read or started, oldest first. A cancel for a request that
    /// already ended stays until newer ones push it out.
    pending: VecDeque<String>,
}

const MAX_PENDING_CANCELS: usize = 1024;

struct Active {
    sequence: u64,
    id: String,
    stop: Option<Stop>,
}

/// Why a request being handled was stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stop {
    /// A `cancel` line named it.
    Client,
    /// The host retires for this drain reason ([`Terminations::retire`]).
    Retiring(&'static str),
    /// Its cause is recorded as the export's failure ([`Terminations::stop_for_recorded_cause`]).
    Recorded,
}

thread_local! {
    /// The request this thread handles, set by [`Terminations::begin_request`].
    static CURRENT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

impl Terminations {
    pub(crate) const fn new(on_idle: fn(Termination), on_deadline: fn(Termination)) -> Self {
        Self {
            state: Mutex::new(State {
                requested: None,
                busy: 0,
                running: Vec::new(),
                next: 0,
                active: Vec::new(),
                retiring: None,
                pending: VecDeque::new(),
            }),
            on_idle,
            on_deadline,
            deadline_started: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Once per process: calls `on_deadline` after `grace` on a thread of its own, so a request
    /// that cannot stop, or an output nobody reads, cannot keep the process alive.
    pub(crate) fn start_deadline(&'static self, termination: Termination, grace: Duration) {
        if self
            .deadline_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("alpha2-termination-deadline".to_owned())
            .spawn(move || {
                std::thread::sleep(grace);
                (self.on_deadline)(termination);
            });
        if spawned.is_err() {
            self.deadline_started
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Cancels every running export. Returns whether the process is idle and can exit now.
    pub(crate) fn request(&self, termination: Termination) -> bool {
        let mut state = self.lock();
        state.requested.get_or_insert(termination);
        for (_, _, token) in &state.running {
            token.cancel();
        }
        state.busy == 0
    }

    pub(crate) fn requested(&self) -> Option<Termination> {
        self.lock().requested
    }

    /// Held until the guard drops, on the thread that handles the request. A cancel that named
    /// `id` earlier is taken now ([`RequestGuard::cancelled_before_start`]).
    pub(crate) fn begin_request(&'static self, id: &str) -> RequestGuard {
        let mut state = self.lock();
        state.busy += 1;
        let cancelled = take_pending(&mut state.pending, id);
        let sequence = state.next;
        state.next += 1;
        state.active.push(Active {
            sequence,
            id: id.to_owned(),
            stop: cancelled.then_some(Stop::Client),
        });
        drop(state);
        CURRENT.with(|current| current.set(Some(sequence)));
        RequestGuard {
            owner: self,
            sequence,
            cancelled_before_start: cancelled,
        }
    }

    pub(crate) fn take_pending_cancel(&self, id: &str) -> bool {
        take_pending(&mut self.lock().pending, id)
    }

    /// `running` when a request with id `target` is being handled (a request with nothing to
    /// cancel finishes); otherwise `pending`, kept for a later request with that id.
    pub(crate) fn cancel_request(&self, target: &str) -> &'static str {
        let mut state = self.lock();
        let State {
            active, running, ..
        } = &mut *state;
        let mut found = false;
        for request in active.iter_mut().filter(|request| request.id == target) {
            request.stop.get_or_insert(Stop::Client);
            found = true;
            cancel_tokens_of(running, Some(request.sequence));
        }
        if found {
            return "running";
        }
        if state.pending.len() >= MAX_PENDING_CANCELS {
            state.pending.pop_front();
        }
        state.pending.push_back(target.to_owned());
        "pending"
    }

    /// Stops `request` for a cause the caller recorded as its failure (the Linux memory watchdog),
    /// so the export reports that cause, not a cancel: its running exports are cancelled and
    /// those it starts later begin cancelled. Cancels every running export when `request` is
    /// unknown.
    pub(crate) fn stop_for_recorded_cause(&self, request: Option<u64>) {
        let mut state = self.lock();
        let State {
            active, running, ..
        } = &mut *state;
        match request {
            Some(_) => {
                for entry in active
                    .iter_mut()
                    .filter(|entry| Some(entry.sequence) == request)
                {
                    entry.stop.get_or_insert(Stop::Recorded);
                }
                cancel_tokens_of(running, request);
            }
            None => {
                for (_, _, token) in running.iter() {
                    token.cancel();
                }
            }
        }
    }

    /// Stops every request being handled and makes every later export start cancelled, for a host
    /// that cannot take another request. Unlike [`Self::request`] it leaves the exit status alone.
    pub(crate) fn retire(&self, reason: &'static str) {
        let mut state = self.lock();
        state.retiring.get_or_insert(reason);
        for request in &mut state.active {
            request.stop.get_or_insert(Stop::Retiring(reason));
        }
        for (_, _, token) in &state.running {
            token.cancel();
        }
    }

    pub(crate) fn request_stopped(&self) -> bool {
        let state = self.lock();
        state.requested.is_some()
            || state.retiring.is_some()
            || stop_of(&state, current_request()).is_some()
    }

    /// The drain reason, when the host stopped request `sequence` because it retires.
    fn retired(&self, sequence: u64) -> Option<&'static str> {
        match stop_of(&self.lock(), Some(sequence)) {
            Some(Stop::Retiring(reason)) => Some(reason),
            _ => None,
        }
    }

    /// For a process that answers a single request and then exits through `main`.
    pub(crate) fn hold_busy(&self) {
        self.lock().busy += 1;
    }

    /// Belongs to the request this thread handles. Already cancelled when a termination was asked
    /// for or a cancel named the request.
    pub(crate) fn export_cancel(&'static self) -> ExportCancel {
        let token = CancelToken::default();
        let request = current_request();
        let mut state = self.lock();
        let stopped = stop_of(&state, request).is_some();
        if state.requested.is_some() || state.retiring.is_some() || stopped {
            token.cancel();
        }
        let id = state.next;
        state.next += 1;
        state.running.push((id, request, token.clone()));
        ExportCancel {
            token,
            id,
            owner: self,
        }
    }

    fn wait_idle(&self, limit: Duration) {
        let started = Instant::now();
        while self.lock().busy != 0 && started.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn stop_of(state: &State, request: Option<u64>) -> Option<Stop> {
    state
        .active
        .iter()
        .find(|active| Some(active.sequence) == request)
        .and_then(|active| active.stop)
}

/// Tokens of no known request are cancelled with any request, as they may be its.
fn cancel_tokens_of(running: &[(u64, Option<u64>, CancelToken)], request: Option<u64>) {
    for (_, owner, token) in running {
        if owner.is_none() || *owner == request {
            token.cancel();
        }
    }
}

/// The request the calling thread handles, if it handles one.
pub(crate) fn current_request() -> Option<u64> {
    CURRENT.with(std::cell::Cell::get)
}

fn take_pending(pending: &mut VecDeque<String>, id: &str) -> bool {
    match pending.iter().position(|cancelled| cancelled == id) {
        Some(at) => {
            pending.remove(at);
            true
        }
        None => false,
    }
}

pub(crate) struct RequestGuard {
    owner: &'static Terminations,
    sequence: u64,
    cancelled_before_start: bool,
}

impl RequestGuard {
    pub(crate) const fn cancelled_before_start(&self) -> bool {
        self.cancelled_before_start
    }

    pub(crate) const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The drain reason, when the host stopped this request because it retires.
    pub(crate) fn retired(&self) -> Option<&'static str> {
        self.owner.retired(self.sequence)
    }
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| {
            if current.get() == Some(self.sequence) {
                current.set(None);
            }
        });
        let mut state = self.owner.lock();
        state.busy = state.busy.saturating_sub(1);
        state
            .active
            .retain(|active| active.sequence != self.sequence);
        let idle = (state.busy == 0).then_some(state.requested).flatten();
        drop(state);
        if let Some(termination) = idle {
            (self.owner.on_idle)(termination);
        }
    }
}

pub(crate) struct ExportCancel {
    token: CancelToken,
    id: u64,
    owner: &'static Terminations,
}

impl std::ops::Deref for ExportCancel {
    type Target = CancelToken;

    fn deref(&self) -> &CancelToken {
        &self.token
    }
}

impl Drop for ExportCancel {
    fn drop(&mut self) {
        self.owner
            .lock()
            .running
            .retain(|(id, _, _)| *id != self.id);
    }
}

static TERMINATIONS: Terminations = Terminations::new(exit_on_termination, exit_at_deadline);

fn exit_on_termination(termination: Termination) {
    crate::lifecycle::announce_termination();
    crate::exit_unflushed(termination.exit_code());
}

/// Writes and flushes nothing: a blocked writer may hold either stream.
fn exit_at_deadline(termination: Termination) {
    alpha2_os::exit_without_handlers(termination.exit_code());
}

/// How long a termination waits for running requests: past the stall limit the host itself calls a
/// step stuck. After the parent's exit nobody reads the answers, so only a healthy stop is awaited.
fn grace(termination: Termination) -> Duration {
    #[cfg(test)]
    if let Some(grace) = *TEST_GRACE.lock().unwrap_or_else(PoisonError::into_inner) {
        return grace;
    }
    if termination.parent_exited() {
        PARENT_EXIT_GRACE
    } else {
        stop_grace()
    }
}

fn stop_grace() -> Duration {
    #[cfg(test)]
    if let Some(grace) = *TEST_GRACE.lock().unwrap_or_else(PoisonError::into_inner) {
        return grace;
    }
    crate::config::configured_stall_timeout().saturating_add(SIGNAL_GRACE_MARGIN)
}

const PARENT_EXIT_GRACE: Duration = Duration::from_secs(5);
const SIGNAL_GRACE_MARGIN: Duration = Duration::from_secs(5);

/// A short grace for the serve children of the tests.
#[cfg(test)]
pub(crate) static TEST_GRACE: Mutex<Option<Duration>> = Mutex::new(None);

pub(crate) fn terminations() -> &'static Terminations {
    &TERMINATIONS
}

pub(crate) fn requested() -> Option<Termination> {
    TERMINATIONS.requested()
}

pub(crate) fn export_cancel() -> ExportCancel {
    TERMINATIONS.export_cancel()
}

pub(crate) struct WatchedCalls {
    _watch: alpha2_extensions::CancelWatch,
    _cancel: ExportCancel,
}

pub(crate) fn watch_provider_calls() -> WatchedCalls {
    let cancel = export_cancel();
    let token = (*cancel).clone();
    WatchedCalls {
        _watch: alpha2_extensions::watch_cancel(std::sync::Arc::new(move || token.is_cancelled())),
        _cancel: cancel,
    }
}

pub(crate) fn request_stopped() -> bool {
    TERMINATIONS.request_stopped()
}

const CODES_OF_STOPPED_WORK: [&str; 2] = ["CANCELLED", "ALPHA2_ERROR"];
const CODES_OF_A_LOST_DEVICE: [&str; 3] = ["GPU_DEVICE_LOST", "GPU_DEVICE_HUNG", "GPU_TIMEOUT"];

pub(crate) fn caused_by_retiring(code: &str, reason: &str) -> bool {
    CODES_OF_STOPPED_WORK.contains(&code)
        || reason == DrainReason::DeviceLost.as_str() && CODES_OF_A_LOST_DEVICE.contains(&code)
}

/// Once the request was cancelled or a termination asked for, the failure is reported as the
/// cancel, whatever the export stopped at. A retirement keeps the failures it did not cause
/// ([`caused_by_retiring`]).
pub(crate) fn cancelled_by_request_or_termination(
    error: crate::error::HostPipelineError,
) -> crate::error::HostPipelineError {
    let request = current_request();
    let state = TERMINATIONS.lock();
    let stop = stop_of(&state, request);
    if let Some(Stop::Retiring(reason)) = stop {
        return if caused_by_retiring(error.code(), reason) {
            crate::error::HostPipelineError::cancelled(retiring_message(reason))
        } else {
            error
        };
    }
    if error.is_cancelled() {
        return error;
    }
    if let Some(termination) = state.requested {
        return crate::error::HostPipelineError::cancelled(format!(
            "native export was cancelled: the host was asked to terminate ({})",
            termination.name()
        ));
    }
    match (stop, request) {
        (Some(Stop::Client), Some(request)) => {
            let id = state
                .active
                .iter()
                .find(|active| active.sequence == request)
                .map_or("", |active| active.id.as_str());
            crate::error::HostPipelineError::cancelled(format!(
                "native export was cancelled: the client cancelled request {id}"
            ))
        }
        _ => error,
    }
}

/// The answer of a request the host stopped because it retires for `reason`.
pub(crate) fn retiring_message(reason: &str) -> String {
    format!("{} and left no output", retiring_stopped_message(reason))
}

pub(crate) fn retiring_stopped_message(reason: &str) -> String {
    format!("the host is retiring ({reason}); the request was stopped")
}

/// How long a retiring host waits for the requests it stopped: as long as a termination does.
pub(crate) fn retire_grace() -> Duration {
    stop_grace()
}

/// # Errors
/// When the operating system refuses the handler.
pub(crate) fn install() -> std::io::Result<()> {
    alpha2_os::on_termination(|termination| {
        TERMINATIONS.start_deadline(termination, grace(termination));
        // A client may have closed the pipe already, so nothing may depend on this line.
        let _ = writeln!(
            std::io::stderr(),
            "alpha2-host: {} received; cancelling the running request",
            termination.name()
        );
        if TERMINATIONS.request(termination) {
            exit_on_termination(termination);
        }
        // The system ends the process when this returns, so give the export time to stop and
        // remove its partial.
        if termination.closing() {
            TERMINATIONS.wait_idle(Duration::from_secs(4));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static IDLE: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

    fn record_idle(termination: Termination) {
        IDLE.lock().expect("idle").push(termination.name());
    }

    static DEADLINES: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn record_deadline(termination: Termination) {
        DEADLINES
            .lock()
            .expect("deadlines")
            .push(termination.exit_code());
    }

    fn leaked() -> &'static Terminations {
        Box::leak(Box::new(Terminations::new(record_idle, record_deadline)))
    }

    fn sigterm() -> Termination {
        Termination::new("SIGTERM", 143, false)
    }

    #[test]
    fn a_termination_cancels_every_running_export_and_any_that_starts_after_it() {
        let terminations = leaked();
        let request = terminations.begin_request("export");
        let running = terminations.export_cancel();
        let ended = terminations.export_cancel();
        drop(ended);
        assert!(!running.is_cancelled());
        assert!(
            !terminations.request(sigterm()),
            "a process answering a request is not idle"
        );
        assert!(running.is_cancelled());
        assert_eq!(terminations.requested(), Some(sigterm()));
        assert!(terminations.export_cancel().is_cancelled());
        drop(running);
        assert!(IDLE.lock().expect("idle").is_empty());
        drop(request);
        assert_eq!(*IDLE.lock().expect("idle"), ["SIGTERM"]);
        assert!(terminations.request(sigterm()), "idle once answered");
    }

    #[test]
    fn a_cancel_stops_the_request_it_names_and_only_that_request() {
        let terminations = leaked();
        let request = terminations.begin_request("export");
        let running = terminations.export_cancel();
        assert_eq!(terminations.cancel_request("another"), "pending");
        assert!(!running.is_cancelled());
        assert_eq!(terminations.cancel_request("export"), "running");
        assert!(running.is_cancelled());
        assert!(terminations.export_cancel().is_cancelled());
        assert_eq!(terminations.requested(), None, "a cancel is no termination");
        drop(running);
        drop(request);
        let next = terminations.begin_request("next");
        assert!(!next.cancelled_before_start());
        assert!(!terminations.export_cancel().is_cancelled());
        drop(next);
        assert!(
            !terminations
                .begin_request("export")
                .cancelled_before_start()
        );
    }

    #[test]
    fn a_cancel_for_a_request_not_started_yet_is_kept_for_it() {
        let terminations = leaked();
        assert_eq!(terminations.cancel_request("later"), "pending");
        let later = terminations.begin_request("later");
        assert!(later.cancelled_before_start());
        assert!(terminations.export_cancel().is_cancelled());
        drop(later);
        assert!(!terminations.take_pending_cancel("later"), "taken once");
        for index in 0..=MAX_PENDING_CANCELS {
            terminations.cancel_request(&index.to_string());
        }
        assert!(!terminations.take_pending_cancel("0"), "the oldest goes");
        assert!(terminations.take_pending_cancel("1"));
    }

    #[test]
    fn retiring_stops_what_runs_and_every_later_export_without_a_termination() {
        let terminations = leaked();
        let first = terminations.begin_request("first");
        let running = terminations.export_cancel();
        terminations.retire("threads-abandoned");
        assert!(running.is_cancelled());
        assert_eq!(first.retired(), Some("threads-abandoned"));
        assert_eq!(terminations.requested(), None, "the exit status stays");
        let later = terminations.begin_request("later");
        assert!(terminations.export_cancel().is_cancelled());
        assert_eq!(
            later.retired(),
            None,
            "it was not running when the host retired"
        );
    }

    #[test]
    fn a_deadline_ends_a_busy_process_once_whatever_runs() {
        // Its own idle hook: the shared one is asserted on by tests that run beside it.
        fn ignore_idle(_: Termination) {}
        let terminations: &'static Terminations =
            Box::leak(Box::new(Terminations::new(ignore_idle, record_deadline)));
        let _request = terminations.begin_request("stuck");
        assert!(!terminations.request(sigterm()));
        terminations.start_deadline(sigterm(), Duration::from_millis(50));
        terminations.start_deadline(sigterm(), Duration::from_millis(50));
        let started = Instant::now();
        while DEADLINES.lock().expect("deadlines").is_empty() {
            assert!(started.elapsed() < Duration::from_secs(10), "no deadline");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(*DEADLINES.lock().expect("deadlines"), [143]);
    }

    #[test]
    fn the_parent_exit_takes_the_short_grace() {
        let parent = Termination::new("PARENT_EXITED", 143, false);
        assert!(parent.parent_exited());
        assert_eq!(grace(parent), PARENT_EXIT_GRACE);
        assert!(!sigterm().parent_exited());
        assert_eq!(
            grace(sigterm()),
            crate::config::configured_stall_timeout() + SIGNAL_GRACE_MARGIN
        );
    }

    #[test]
    fn a_retirement_restates_only_the_failures_it_caused() {
        alpha2_test_support::in_own_process(|| {
            use crate::error::HostPipelineError as Error;
            use alpha2_media::EncodeError;

            let _request = terminations().begin_request("export");
            terminations().retire(DrainReason::DeviceLost.as_str());
            let reported = |error: Error| cancelled_by_request_or_termination(error).code();
            for caused in [
                Error::new("decode worker was cancelled"),
                Error::from_error(EncodeError::Cancelled),
                Error::from_error(alpha2_media::DecodeError::Cancelled),
                Error::coded("GPU_DEVICE_LOST", "the device was lost"),
            ] {
                assert_eq!(reported(caused.clone()), "CANCELLED", "{caused:?}");
            }
            for own in ["ENCODE_ERROR", "INVALID_INPUT", "MEDIA_DAMAGED"] {
                assert_eq!(reported(Error::coded(own, "its own")), own);
            }
        });
    }

    #[test]
    fn an_idle_process_can_exit_at_once() {
        let terminations = leaked();
        assert!(terminations.request(sigterm()));
    }
}
