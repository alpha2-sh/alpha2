//! One range fetched with its retries, and the probe.

use std::io::{ErrorKind, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use super::protocol::{self, Checked, ObjectFacts, StatusClass};
use super::{
    BACKOFF, BLOCK_BYTES, BODY_IDLE_TIMEOUT, LEAST_PROGRESS, MAX_ATTEMPTS, MAX_RETRY_AFTER,
    NO_PROGRESS_LIMIT, PROBES_AT_ONCE, RangeRequest, RemoteError, RemoteFailure, Shared,
    TransportFailure, WAIT_POLL,
};

const CHUNK_BYTES: usize = 64 * 1024;

pub(super) enum Known {
    Nothing,
    Facts(ObjectFacts),
}

pub(super) struct Progress {
    last_byte: AtomicU64,
}

impl Progress {
    pub const fn new() -> Self {
        Self {
            last_byte: AtomicU64::new(0),
        }
    }

    pub fn mark(&self, shared: &Shared) {
        self.last_byte.store(
            u64::try_from(shared.clock.now().as_nanos()).unwrap_or(u64::MAX),
            Ordering::Release,
        );
    }

    pub fn last_byte(&self) -> Duration {
        Duration::from_nanos(self.last_byte.load(Ordering::Acquire))
    }

    fn wait_left(&self, shared: &Shared, started: Duration) -> Duration {
        let quiet = shared
            .clock
            .now()
            .saturating_sub(started.max(self.last_byte()));
        NO_PROGRESS_LIMIT.saturating_sub(quiet)
    }
}

pub(super) struct ReadBody(Option<Box<dyn Read + Send>>);

impl ReadBody {
    pub fn finish_after_handing_out_the_bytes(self) {
        if let Some(mut body) = self.0 {
            let _ = body.read(&mut [0]);
        }
    }
}

pub(super) enum Ended {
    Whole(ReadBody),
    Stopped,
}

fn transport_failure(shown: &str, failure: TransportFailure) -> Result<String, RemoteError> {
    match failure {
        TransportFailure::Refused { policy, message } => Err(RemoteError::new(
            super::RemoteFailure::Refused(policy),
            message,
        )),
        TransportFailure::Tls(why) => Err(RemoteError::new(
            RemoteFailure::TlsFailed,
            format!("{shown}: the server's certificate or handshake was refused: {why}"),
        )),
        TransportFailure::Rejected(why) => Err(RemoteError::new(
            RemoteFailure::Rejected,
            format!("{shown}: {why}"),
        )),
        TransportFailure::NoRoute(why) => Err(RemoteError::new(
            RemoteFailure::Unreachable,
            format!("{shown}: {why}"),
        )),
        TransportFailure::Unreachable(why) => Ok(why),
    }
}

enum Attempt {
    Ended(Ended),
    AnsweredPart,
    Failed(Failure),
}

struct Failure {
    last: RemoteFailure,
    why: String,
    status: Option<u16>,
    retry_after: Option<Duration>,
}

impl Attempt {
    const fn unanswered(why: String) -> Self {
        Self::Failed(Failure {
            last: RemoteFailure::Unreachable,
            why,
            status: None,
            retry_after: None,
        })
    }
}

struct RangeFetch<'a> {
    shared: &'a Shared,
    url: &'a str,
    shown: &'a str,
    known: &'a mut Known,
    next: u64,
    end: u64,
    most_asked: u64,
    unmarked: u64,
    progress: &'a Progress,
    stop: &'a dyn Fn() -> bool,
    sink: &'a mut dyn FnMut(&[u8]) -> bool,
    chunk: Vec<u8>,
}

impl RangeFetch<'_> {
    fn attempt(&mut self) -> Result<Attempt, RemoteError> {
        let request = RangeRequest {
            url: self.url.to_owned(),
            first: self.next,
            last: self.end.min(self.next.saturating_add(self.most_asked)) - 1,
            precondition: match self.known {
                Known::Nothing => None,
                Known::Facts(facts) => facts.precondition(),
            },
        };
        let mut response = match self.shared.transport.get(&request) {
            Ok(response) => response,
            Err(failure) => {
                let why = transport_failure(self.shown, failure)?;
                return Ok(Attempt::unanswered(why));
            }
        };
        let class = match self.known {
            Known::Nothing => protocol::probe_status(self.shown, &response),
            Known::Facts(_) => protocol::range_status(self.shown, &response),
        };
        match class {
            StatusClass::Failed(error) => return Err(error),
            StatusClass::Retry(delay) => {
                return Ok(Attempt::Failed(Failure {
                    last: RemoteFailure::Unreachable,
                    why: format!("the server answered {}", response.status),
                    status: Some(response.status),
                    retry_after: delay,
                }));
            }
            StatusClass::Partial => {}
        }
        let (total, answered) = match self.known {
            Known::Nothing => {
                let (facts, answered) = protocol::probe_facts(self.shown, &response)?;
                let total = facts.total;
                *self.known = Known::Facts(facts);
                (total, answered)
            }
            Known::Facts(facts) => {
                match protocol::check_range(self.shown, facts, &response, self.next, request.last)?
                {
                    Checked::Until(answered) => (facts.total, answered),
                    Checked::WithoutValidator(why) => {
                        return Ok(Attempt::Failed(Failure {
                            last: RemoteFailure::Changed,
                            why: why.to_owned(),
                            status: Some(response.status),
                            retry_after: None,
                        }));
                    }
                }
            }
        };
        let end = self.end.min(total);
        let until = end.min(answered.saturating_add(1));
        match self.read_body(&mut *response.body, until) {
            Ok(true) => {
                let used_up = until == answered.saturating_add(1);
                let body = ReadBody(used_up.then_some(response.body));
                if self.next >= end {
                    return Ok(Attempt::Ended(Ended::Whole(body)));
                }
                body.finish_after_handing_out_the_bytes();
                Ok(Attempt::AnsweredPart)
            }
            Ok(false) => Ok(Attempt::Ended(Ended::Stopped)),
            Err(why) => Ok(Attempt::unanswered(why)),
        }
    }

    fn read_body(&mut self, body: &mut dyn Read, until: u64) -> Result<bool, String> {
        let mut brought = 0;
        let mut spent = Duration::ZERO;
        while self.next < until {
            if (self.stop)() {
                return Ok(false);
            }
            if spent >= BODY_IDLE_TIMEOUT {
                return Err(format!(
                    "the body brought {brought} bytes in {} s",
                    spent.as_secs()
                ));
            }
            let wanted = usize::try_from(until - self.next)
                .unwrap_or(usize::MAX)
                .min(self.chunk.len());
            let asked = self.shared.clock.now();
            let read = body.read(&mut self.chunk[..wanted]);
            spent += self.shared.clock.now().saturating_sub(asked);
            let read = match read {
                Ok(0) => return Err(format!("the body ended at byte {}", self.next)),
                Ok(read) => read,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(format!("the body failed: {error}")),
            };
            let block = self.next / BLOCK_BYTES;
            self.next += read as u64;
            brought += read as u64;
            if brought >= LEAST_PROGRESS {
                brought = 0;
                spent = Duration::ZERO;
            }
            self.unmarked += read as u64;
            self.shared
                .counters
                .bytes
                .fetch_add(read as u64, Ordering::Relaxed);
            if self.unmarked >= LEAST_PROGRESS
                || self.next / BLOCK_BYTES > block
                || self.next == until
            {
                self.unmarked = 0;
                self.progress.mark(self.shared);
            }
            if !(self.sink)(&self.chunk[..read]) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[expect(clippy::too_many_arguments, reason = "one fetch's whole context")]
pub(super) fn fetch_range(
    shared: &Shared,
    url: &str,
    shown: &str,
    known: &mut Known,
    first: u64,
    end: u64,
    progress: &Progress,
    stop: &dyn Fn() -> bool,
    sink: &mut dyn FnMut(&[u8]) -> bool,
) -> Result<Ended, RemoteError> {
    let started = shared.clock.now();
    let mut fruitless = 0_usize;
    let mut failed_before = false;
    let mut fetch = RangeFetch {
        shared,
        url,
        shown,
        known,
        next: first,
        end,
        most_asked: u64::MAX,
        unmarked: 0,
        progress,
        stop,
        sink,
        chunk: vec![0; CHUNK_BYTES],
    };
    loop {
        if stop() {
            return Ok(Ended::Stopped);
        }
        shared.counters.requests.fetch_add(1, Ordering::Relaxed);
        if failed_before {
            shared.counters.retries.fetch_add(1, Ordering::Relaxed);
        }
        let first = fetch.next;
        let failure = match fetch.attempt()? {
            Attempt::Ended(ended) => return Ok(ended),
            Attempt::AnsweredPart => {
                fruitless = 0;
                failed_before = false;
                fetch.most_asked = fetch.most_asked.saturating_mul(2);
                continue;
            }
            Attempt::Failed(failure) => failure,
        };
        failed_before = true;
        fetch.most_asked = BLOCK_BYTES;
        if fetch.next - first >= LEAST_PROGRESS {
            fruitless = 0;
            continue;
        }
        fruitless += 1;
        let answered = |mut error: RemoteError| {
            error.status = failure.status;
            error
        };
        if fruitless >= MAX_ATTEMPTS {
            let what = match failure.last {
                RemoteFailure::Changed => "not proven to be the same object",
                _ => "unreachable",
            };
            return Err(answered(RemoteError::new(
                failure.last,
                format!(
                    "{shown}: {what} after {MAX_ATTEMPTS} attempts: {}",
                    failure.why
                ),
            )));
        }
        let backoff = BACKOFF[fruitless - 1];
        let wait = failure
            .retry_after
            .map_or(backoff, |delay| delay.max(backoff));
        if failure.retry_after.is_some() && wait > progress.wait_left(shared, started) {
            let capped = wait.min(MAX_RETRY_AFTER);
            return Err(answered(RemoteError::new(
                RemoteFailure::Busy {
                    retry_after_ms: u64::try_from(capped.as_millis()).unwrap_or(u64::MAX),
                },
                format!(
                    "{shown}: the server is busy; it asks to wait {} ms",
                    capped.as_millis()
                ),
            )));
        }
        shared.clock.sleep(wait, stop);
    }
}

fn no_progress(shown: &str) -> RemoteError {
    RemoteError::new(
        RemoteFailure::Unreachable,
        format!(
            "{shown}: no byte arrived for {} s, or fewer than {LEAST_PROGRESS}",
            NO_PROGRESS_LIMIT.as_secs()
        ),
    )
}

pub(super) fn wait_for<T>(
    shared: &Shared,
    shown: &str,
    last_byte: impl Fn() -> Duration,
    mut ready: impl FnMut(Duration) -> Option<Result<T, RemoteError>>,
) -> Result<T, RemoteError> {
    let since = shared.clock.now();
    let result = loop {
        if let Err(error) = shared.waiting() {
            break Err(error);
        }
        if let Some(result) = ready(WAIT_POLL) {
            break result;
        }
        let quiet = shared.clock.now().saturating_sub(since.max(last_byte()));
        if quiet >= NO_PROGRESS_LIMIT {
            break Err(no_progress(shown));
        }
    };
    shared.waited(since);
    result
}

pub(super) type Found = (ObjectFacts, Vec<u8>);

struct Answer {
    index: usize,
    found: Result<Found, RemoteError>,
    sender: mpsc::Sender<(usize, Result<Found, RemoteError>)>,
}

impl Drop for Answer {
    fn drop(&mut self) {
        let found = std::mem::replace(&mut self.found, Err(RemoteError::cancelled()));
        let _ = self.sender.send((self.index, found));
    }
}

struct Probe<'a> {
    index: usize,
    url: &'a str,
    shown: String,
    started: Duration,
    progress: Arc<Progress>,
    stopped: Arc<AtomicBool>,
}

impl Drop for Probe<'_> {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl<'a> Probe<'a> {
    fn start(
        shared: &Arc<Shared>,
        index: usize,
        url: &'a str,
        sender: &mpsc::Sender<(usize, Result<Found, RemoteError>)>,
    ) -> Result<Self, RemoteError> {
        let probe = Self {
            index,
            url,
            shown: super::shown_url(url),
            started: shared.clock.now(),
            progress: Arc::new(Progress::new()),
            stopped: Arc::new(AtomicBool::new(false)),
        };
        let (shared, url, shown, progress, stopped) = (
            Arc::clone(shared),
            url.to_owned(),
            probe.shown.clone(),
            Arc::clone(&probe.progress),
            Arc::clone(&probe.stopped),
        );
        let mut answer = Answer {
            index,
            found: Err(RemoteError::new(
                RemoteFailure::Unreachable,
                format!("{shown}: the probe ended without an answer"),
            )),
            sender: sender.clone(),
        };
        std::thread::Builder::new()
            .name("alpha2-remote-probe".into())
            .spawn(move || {
                let mut known = Known::Nothing;
                let mut bytes = Vec::new();
                let stop = || stopped.load(Ordering::Acquire) || shared.cancel.is_cancelled();
                let result = fetch_range(
                    &shared,
                    &url,
                    &shown,
                    &mut known,
                    0,
                    BLOCK_BYTES,
                    &progress,
                    &stop,
                    &mut |chunk| {
                        bytes.extend_from_slice(chunk);
                        true
                    },
                );
                let (found, body) = match (result, known) {
                    (Ok(Ended::Whole(body)), Known::Facts(facts)) => {
                        (Ok((facts, bytes)), Some(body))
                    }
                    (Err(error), _) => (Err(error), None),
                    _ => (Err(RemoteError::cancelled()), None),
                };
                answer.found = found;
                drop(answer);
                if let Some(body) = body {
                    body.finish_after_handing_out_the_bytes();
                }
            })
            .map_err(|error| {
                RemoteError::new(
                    RemoteFailure::Unreachable,
                    format!("{}: no thread for the probe: {error}", probe.shown),
                )
            })?;
        Ok(probe)
    }
}

pub(super) fn probe_all(
    shared: &Arc<Shared>,
    urls: &[&str],
    mut keep: impl FnMut(&str, Result<Found, RemoteError>),
) {
    let since = shared.clock.now();
    let (sender, receiver) = mpsc::channel();
    let mut left = urls.iter().copied().enumerate();
    let mut open = Vec::<Probe<'_>>::new();
    loop {
        while open.len() < PROBES_AT_ONCE
            && let Some((index, url)) = left.next()
        {
            match Probe::start(shared, index, url, &sender) {
                Ok(probe) => open.push(probe),
                Err(error) => keep(url, Err(error)),
            }
        }
        if open.is_empty() {
            break;
        }
        if let Err(error) = shared.waiting() {
            for url in open
                .iter()
                .map(|probe| probe.url)
                .chain(left.map(|(_, url)| url))
            {
                keep(url, Err(error.clone()));
            }
            break;
        }
        if let Ok((index, found)) = receiver.recv_timeout(WAIT_POLL)
            && let Some(at) = open.iter().position(|probe| probe.index == index)
        {
            keep(open.swap_remove(at).url, found);
        }
        let now = shared.clock.now();
        for probe in open.extract_if(.., |probe| {
            now.saturating_sub(probe.started.max(probe.progress.last_byte())) >= NO_PROGRESS_LIMIT
        }) {
            keep(probe.url, Err(no_progress(&probe.shown)));
        }
    }
    shared.waited(since);
}
