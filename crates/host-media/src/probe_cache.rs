//! What this process learned from encoder probe opens, so failures that cannot change are asked
//! once.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex, MutexGuard};

use alpha2_media::{EncoderRefusal, OpenFailureKind};

/// A probe answer that cannot change while the process runs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeVerdict {
    /// The encoder encoded a frame.
    Runs,
    /// The encoder failed in a way asking again would repeat, with the failure kind and reason.
    Refused(OpenFailureKind, String),
}

/// Unclassified probe failures in a row after which the last one is kept as the verdict.
///
/// Some transforms leak resources on every failed open, so a long-lived host must stop asking.
pub const UNCLASSIFIED_FAILURES_KEPT: u8 = 3;

/// What this process knows about one encoder and way it runs.
#[derive(Debug, Default)]
pub struct ProbeEntry {
    /// The kept verdict, if any.
    verdict: Option<ProbeVerdict>,
    unclassified_failures: u8,
}

/// The probe outcomes kept for this process, by encoder name and way it runs.
pub type ProbeCache = Mutex<HashMap<(String, bool), ProbeEntry>>;

/// The cached verdict for `name` and mode, else `probe`'s answer (cached when it cannot change, or
/// after [`UNCLASSIFIED_FAILURES_KEPT`] unclassified failures in a row); `None` when nothing is
/// cached and there is no `probe`.
///
/// The cache lock is held across the probe, so two exports asking at once probe once.
pub fn cached_probe(
    cache: &ProbeCache,
    name: &str,
    on_hardware: bool,
    probe: Option<impl FnOnce() -> Result<(), (OpenFailureKind, String)>>,
) -> Option<Result<(), EncoderRefusal>> {
    let refusal = |kind, reason| EncoderRefusal {
        encoder: name.to_owned(),
        hardware_accelerated: on_hardware,
        kind,
        reason,
    };
    let mut entries = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let entry = entries.entry((name.to_owned(), on_hardware)).or_default();
    match &entry.verdict {
        Some(ProbeVerdict::Runs) => return Some(Ok(())),
        Some(ProbeVerdict::Refused(kind, reason)) => {
            return Some(Err(refusal(*kind, reason.clone())));
        }
        None => {}
    }
    let outcome = probe?();
    entry.unclassified_failures = match &outcome {
        Err((OpenFailureKind::Unknown, _)) => entry.unclassified_failures.saturating_add(1),
        _ => 0,
    };
    entry.verdict = match &outcome {
        Ok(()) => Some(ProbeVerdict::Runs),
        Err((kind @ (OpenFailureKind::Absent | OpenFailureKind::Unsuitable), reason)) => {
            Some(ProbeVerdict::Refused(*kind, reason.clone()))
        }
        Err((OpenFailureKind::Unknown, reason))
            if entry.unclassified_failures >= UNCLASSIFIED_FAILURES_KEPT =>
        {
            Some(ProbeVerdict::Refused(
                OpenFailureKind::Unknown,
                reason.clone(),
            ))
        }
        Err(_) => None,
    };
    if let Err((kind, error)) = &outcome {
        alpha2_os::diagnostic!(
            "alpha2 native: video encoder {name} {} is registered but did not encode a frame on \
             this machine, so it is not offered that way ({}{}): {error}",
            mode_label(on_hardware),
            kind.as_str(),
            if entry.verdict.is_some() {
                ""
            } else {
                "; asked again at the next export"
            }
        );
    }
    Some(outcome.map_err(|(kind, reason)| refusal(kind, reason)))
}

/// Keeps for the process that `name` runs, because a session of its caller opened.
pub fn record_running(cache: &ProbeCache, name: &str, on_hardware: bool) {
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry((name.to_owned(), on_hardware))
        .or_default()
        .verdict = Some(ProbeVerdict::Runs);
}

/// A hardware encoder this process no longer uses because a probe of it ran past its time limit.
///
/// The machine may still have it: a new process asks again.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LostEncoder {
    /// `FFmpeg` encoder name.
    pub name: String,
    /// The adapter it runs on.
    pub on: String,
    /// What happened, for people.
    pub reason: String,
}

static LOST_ENCODERS: Mutex<Vec<LostEncoder>> = Mutex::new(Vec::new());

/// Lists `lost` in [`lost_encoders`], once per encoder and adapter.
pub fn record_lost_encoder(lost: LostEncoder) {
    let mut encoders = LOST_ENCODERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !encoders
        .iter()
        .any(|known| known.name == lost.name && known.on == lost.on)
    {
        encoders.push(lost);
    }
}

/// The encoders this process lost, in the order it lost them.
#[must_use]
pub fn lost_encoders() -> Vec<LostEncoder> {
    LOST_ENCODERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// How long a hardware encoder probe answer is kept for this process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Keep {
    /// Until the process exits. For a success, a refusal by the device, or a timed-out probe, whose
    /// thread or child may never return.
    Process,
    /// Not kept, so a busy, unstarted or lost probe is asked again next time.
    Never,
    /// Kept after [`UNCLASSIFIED_FAILURES_KEPT`] unclassified failures in a row.
    AfterRepeats,
}

impl Keep {
    /// The rule for a classified open failure, or for success when `kind` is `None`.
    #[must_use]
    pub const fn of_failure(kind: Option<OpenFailureKind>) -> Self {
        match kind {
            None | Some(OpenFailureKind::Absent | OpenFailureKind::Unsuitable) => Self::Process,
            Some(OpenFailureKind::Busy) => Self::Never,
            Some(_) => Self::AfterRepeats,
        }
    }
}

/// How a probe that runs in a child process ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChildProbeEnd {
    /// The child answered; `busy` when the answer says the device was busy.
    Answered {
        /// The device was busy.
        busy: bool,
    },
    /// The child did not start.
    NotStarted,
    /// Waiting for the child failed.
    Lost,
    /// The child did not finish in time and was killed.
    TimedOut,
    /// The child crashed or exited without an answer.
    NoAnswer,
}

impl ChildProbeEnd {
    /// How long the answer of a probe that ended this way is kept.
    #[must_use]
    pub const fn keep(self) -> Keep {
        match self {
            Self::Answered { busy: false } | Self::TimedOut => Keep::Process,
            Self::Answered { busy: true } | Self::NotStarted | Self::Lost => Keep::Never,
            Self::NoAnswer => Keep::AfterRepeats,
        }
    }
}

/// Probe answers by key, kept under [`Keep`]; the first kept answer for a key stays.
#[derive(Debug)]
pub struct KeptAnswers<K, V> {
    entries: Vec<(K, Option<V>, u8)>,
}

impl<K, V> Default for KeptAnswers<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> KeptAnswers<K, V> {
    /// No answers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<K: PartialEq, V: Clone> KeptAnswers<K, V> {
    /// The kept answer for `key`.
    #[must_use]
    pub fn get(&self, key: &K) -> Option<V> {
        self.entries
            .iter()
            .find(|(known, _, _)| known == key)
            .and_then(|(_, answer, _)| answer.clone())
    }

    /// Drops what is kept for `key`.
    pub fn forget(&mut self, key: &K) {
        self.entries.retain(|(known, _, _)| known != key);
    }

    /// Records `answer` for `key` as `keep` says, unless an answer is already kept.
    pub fn record(&mut self, key: K, answer: &V, keep: Keep) {
        let index = if let Some(index) = self.entries.iter().position(|(known, _, _)| *known == key)
        {
            index
        } else {
            self.entries.push((key, None, 0));
            self.entries.len() - 1
        };
        let (_, kept, repeats) = &mut self.entries[index];
        if kept.is_some() {
            return;
        }
        match keep {
            Keep::Process => *kept = Some(answer.clone()),
            Keep::Never => *repeats = 0,
            Keep::AfterRepeats => {
                *repeats = repeats.saturating_add(1);
                if *repeats >= UNCLASSIFIED_FAILURES_KEPT {
                    *kept = Some(answer.clone());
                }
            }
        }
    }
}

/// [`KeptAnswers`] for several threads: a question waits for the probe of its own key and for no
/// other.
#[derive(Debug)]
pub struct SharedAnswers<K, V> {
    state: Mutex<AnswerState<K, V>>,
    ended: Condvar,
}

#[derive(Debug)]
struct AnswerState<K, V> {
    kept: KeptAnswers<K, V>,
    running: Vec<K>,
}

impl<K, V> Default for SharedAnswers<K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K, V> SharedAnswers<K, V> {
    /// No answers.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(AnswerState {
                kept: KeptAnswers::new(),
                running: Vec::new(),
            }),
            ended: Condvar::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, AnswerState<K, V>> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<K: Clone + PartialEq, V: Clone> SharedAnswers<K, V> {
    /// The kept answer for `key`, without waiting for a probe that runs.
    #[must_use]
    pub fn kept(&self, key: &K) -> Option<V> {
        self.state().kept.get(key)
    }

    /// Drops what is kept for `key`, so it is asked again.
    pub fn forget(&self, key: &K) {
        self.state().kept.forget(key);
    }

    /// Announces a probe of `key`; `None` when an answer is kept or a probe already runs.
    #[must_use]
    pub fn begin(&self, key: K) -> Option<RunningProbe<'_, K, V>> {
        let mut state = self.state();
        if state.kept.get(&key).is_some() || state.running.contains(&key) {
            return None;
        }
        state.running.push(key.clone());
        drop(state);
        Some(RunningProbe { answers: self, key })
    }

    /// The kept answer for `key`, once no probe of it runs, else the answer of `probe`.
    pub fn ask(&self, key: &K, probe: impl FnOnce() -> (V, Keep)) -> V {
        let running = loop {
            if let Some(running) = self.begin(key.clone()) {
                break running;
            }
            let mut state = self.state();
            while state.running.contains(key) {
                state = self
                    .ended
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if let Some(answer) = state.kept.get(key) {
                return answer;
            }
        };
        let (answer, keep) = probe();
        running.answer(&answer, keep);
        answer
    }
}

/// A probe that [`SharedAnswers::begin`] announced. Dropping it without an answer lets the next
/// question probe again.
#[derive(Debug)]
pub struct RunningProbe<'a, K: Clone + PartialEq, V: Clone> {
    answers: &'a SharedAnswers<K, V>,
    key: K,
}

impl<K: Clone + PartialEq, V: Clone> RunningProbe<'_, K, V> {
    /// Keeps `answer` as `keep` says and wakes the questions that wait for it.
    pub fn answer(self, answer: &V, keep: Keep) {
        self.answers
            .state()
            .kept
            .record(self.key.clone(), answer, keep);
    }
}

impl<K: Clone + PartialEq, V: Clone> Drop for RunningProbe<'_, K, V> {
    fn drop(&mut self) {
        self.answers.state().running.retain(|key| *key != self.key);
        self.answers.ended.notify_all();
    }
}

/// The kept answer of `answers`, else `probe` on its own thread, bounded by `timeout` and kept as
/// the [`Keep`] it returns says.
///
/// A probe still running at `timeout` is kept as a refusal for the process, so at most one probe
/// thread is ever stuck, and `name` on `adapter` is listed in [`lost_encoders`]. The lock is held
/// across the wait, so concurrent callers probe once.
///
/// # Errors
/// The probe's refusal, or why it did not answer.
pub fn bounded_kept_probe<V: Clone + Send + 'static>(
    answers: &Mutex<KeptAnswers<(), Result<V, String>>>,
    name: &str,
    adapter: &str,
    timeout: std::time::Duration,
    probe: impl FnOnce() -> (Result<V, String>, Keep) + Send + 'static,
) -> Result<V, String> {
    let mut answers = answers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(answer) = answers.get(&()) {
        return answer;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name(format!("alpha2 {name} probe"))
        .spawn(move || {
            let _ = sender.send(probe());
        });
    let (answer, keep) = match spawned {
        Err(error) => (
            Err(format!("{name}: the probe did not start: {error}")),
            Keep::Never,
        ),
        Ok(_) => match receiver.recv_timeout(timeout) {
            Ok(answered) => answered,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                let reason = format!(
                    "{name}'s probe session did not finish within {timeout:?}, so the path is \
                     off for this process"
                );
                record_lost_encoder(LostEncoder {
                    name: name.to_owned(),
                    on: adapter.to_owned(),
                    reason: reason.clone(),
                });
                (Err(reason), Keep::Process)
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (
                Err(format!("{name}'s probe ended without an answer")),
                Keep::AfterRepeats,
            ),
        },
    };
    answers.record((), &answer, keep);
    answer
}

/// How an encoder runs, for diagnostics.
#[must_use]
pub const fn mode_label(on_hardware: bool) -> &'static str {
    if on_hardware { "on GPU" } else { "on CPU" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_waits_for_its_own_codec_only() {
        let answers = SharedAnswers::new();
        let slow = answers.begin("hevc").expect("nothing runs");
        assert!(answers.begin("hevc").is_none(), "it runs already");
        assert_eq!(
            answers.ask(&"h264", || ("encodes", Keep::Process)),
            "encodes"
        );
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| answers.ask(&"hevc", || ("asked twice", Keep::Process)));
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
            while std::time::Instant::now() < deadline {
                assert!(!waiting.is_finished(), "its probe still runs");
                std::thread::yield_now();
            }
            slow.answer(&"slow", Keep::Process);
            assert_eq!(waiting.join().expect("the question"), "slow");
        });
        assert_eq!(answers.kept(&"hevc"), Some("slow"));
    }

    #[test]
    fn a_probe_that_keeps_nothing_or_dies_is_asked_again() {
        let answers = SharedAnswers::new();
        let busy = answers.begin("h264").expect("nothing runs");
        busy.answer(&"busy", Keep::Never);
        drop(answers.begin("h264").expect("nothing is kept"));
        assert_eq!(
            answers.ask(&"h264", || ("encodes", Keep::Process)),
            "encodes"
        );
        assert_eq!(
            answers.ask(&"h264", || ("not asked", Keep::Process)),
            "encodes"
        );
        answers.forget(&"h264");
        assert_eq!(
            answers.ask(&"h264", || ("refuses", Keep::Process)),
            "refuses"
        );
    }

    #[test]
    fn a_busy_or_lost_probe_is_asked_again_and_a_timeout_or_refusal_is_kept() {
        let mut answers = KeptAnswers::new();
        answers.record(
            "h264",
            &"busy",
            ChildProbeEnd::Answered { busy: true }.keep(),
        );
        assert_eq!(answers.get(&"h264"), None);
        answers.record("h264", &"not started", ChildProbeEnd::NotStarted.keep());
        answers.record("h264", &"lost", ChildProbeEnd::Lost.keep());
        assert_eq!(answers.get(&"h264"), None);
        answers.record("h264", &"timed out", ChildProbeEnd::TimedOut.keep());
        assert_eq!(answers.get(&"h264"), Some("timed out"));
        answers.record(
            "h264",
            &"later",
            ChildProbeEnd::Answered { busy: false }.keep(),
        );
        assert_eq!(
            answers.get(&"h264"),
            Some("timed out"),
            "the first kept answer stays"
        );

        answers.record(
            "hevc",
            &"refused",
            ChildProbeEnd::Answered { busy: false }.keep(),
        );
        assert_eq!(answers.get(&"hevc"), Some("refused"));

        for crash in 1..=UNCLASSIFIED_FAILURES_KEPT {
            assert_eq!(answers.get(&"av1"), None, "after {} crashes", crash - 1);
            answers.record("av1", &"crashed", ChildProbeEnd::NoAnswer.keep());
        }
        assert_eq!(answers.get(&"av1"), Some("crashed"));
        assert_eq!(Keep::of_failure(None), Keep::Process);
        assert_eq!(
            Keep::of_failure(Some(OpenFailureKind::Unsuitable)),
            Keep::Process
        );
        assert_eq!(Keep::of_failure(Some(OpenFailureKind::Busy)), Keep::Never);
        assert_eq!(
            Keep::of_failure(Some(OpenFailureKind::Unknown)),
            Keep::AfterRepeats
        );
    }

    #[test]
    fn a_probe_that_outlives_its_timeout_runs_once_for_every_later_question() {
        let answers = Mutex::new(KeptAnswers::new());
        let (start, starts) = std::sync::mpsc::channel();
        let hang = std::sync::Arc::new(Mutex::new(()));
        let hanging = hang.lock().expect("the probes hang");
        for _ in 0..3 {
            let (start, hang) = (start.clone(), std::sync::Arc::clone(&hang));
            let answer = bounded_kept_probe(
                &answers,
                "h264_videotoolbox",
                "hung",
                std::time::Duration::from_millis(20),
                move || {
                    start.send(()).expect("counted");
                    drop(hang.lock());
                    (Ok(()), Keep::Process)
                },
            );
            assert!(answer.expect_err("timed out").contains("did not finish"));
        }
        drop((hanging, start));
        assert_eq!(starts.iter().count(), 1);
        let lost = |adapter| {
            lost_encoders()
                .into_iter()
                .filter(|lost| lost.name == "h264_videotoolbox" && lost.on == adapter)
                .count()
        };
        assert_eq!(lost("hung"), 1);

        let busy = Mutex::new(KeptAnswers::new());
        let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        for _ in 0..2 {
            let counted = std::sync::Arc::clone(&runs);
            let _ = bounded_kept_probe(
                &busy,
                "h264_videotoolbox",
                "busy",
                std::time::Duration::from_secs(5),
                move || {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (Err::<(), _>("busy".to_owned()), Keep::Never)
                },
            );
        }
        assert_eq!(
            runs.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "busy is asked again"
        );
        assert_eq!(lost("busy"), 0);
    }

    #[test]
    fn unclassified_probe_failures_are_kept_after_a_run_of_them() {
        let cache = ProbeCache::default();
        let probes = std::cell::Cell::new(0);
        let ask = |kind| {
            cached_probe(
                &cache,
                "hevc_mf",
                false,
                Some(|| {
                    probes.set(probes.get() + 1);
                    Err((kind, format!("failure {}", probes.get())))
                }),
            )
        };
        // A busy answer between unclassified ones restarts the run.
        ask(OpenFailureKind::Unknown);
        ask(OpenFailureKind::Busy);
        for _ in 0..UNCLASSIFIED_FAILURES_KEPT {
            ask(OpenFailureKind::Unknown);
        }
        let asked = probes.get();
        assert_eq!(asked, usize::from(UNCLASSIFIED_FAILURES_KEPT) + 2);
        let kept = ask(OpenFailureKind::Unknown);
        assert_eq!(probes.get(), asked, "probed after the run was kept");
        let Some(Err(refusal)) = kept else {
            panic!("{kept:?}");
        };
        assert_eq!(refusal.kind, OpenFailureKind::Unknown);
        assert_eq!(refusal.reason, format!("failure {asked}"));
    }
}
