use std::cell::Cell;
use std::sync::atomic::AtomicBool;
use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};
use std::time::Instant;

use alpha2_engine::AudioNeed;
use alpha2_media::{DecodeResult, StreamInfo};
use alpha2_time::TimeRange;

use super::*;

const RATE: u32 = 48_000;
const BLOCK: usize = 1_024;

type Log = Arc<Mutex<Vec<String>>>;

struct LoggedConstant {
    name: &'static str,
    value: f32,
    next: i64,
    log: Log,
}

impl LoggedConstant {
    fn block(&mut self) -> AudioBlock {
        let start_sample = self.next;
        self.next += i64::try_from(BLOCK).expect("small");
        AudioBlock {
            start_sample,
            sample_rate: RATE,
            speakers: SpeakerLayout::MONO,
            channels: vec![vec![self.value; BLOCK]],
        }
    }

    fn log(&self, what: &str) {
        self.log
            .lock()
            .expect("log")
            .push(format!("{} {what}", self.name));
    }
}

impl Drop for LoggedConstant {
    fn drop(&mut self) {
        self.log("closes");
    }
}

impl Decoder for LoggedConstant {
    fn streams(&self) -> &[StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        _cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        self.log("seeks");
        self.next = ticks_to_samples(request.time.ticks(), RATE);
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Audio(self.block()),
        })
    }

    fn decode_next(&mut self, _cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        Ok(DecodeEvent::Audio(self.block()))
    }
}

impl WindowedAudioDecoder for LoggedConstant {
    fn channels(&self) -> usize {
        1
    }

    fn speakers(&self) -> SpeakerLayout {
        SpeakerLayout::MONO
    }
}

fn opener(name: &'static str, value: f32, log: &Log) -> OpenAudio<LoggedConstant> {
    let log = Arc::clone(log);
    Arc::new(move |_, _| {
        let stream = LoggedConstant {
            name,
            value,
            next: 0,
            log: Arc::clone(&log),
        };
        stream.log("opens");
        Ok(stream)
    })
}

fn source() -> SourceId {
    SourceId::new("tone").expect("id")
}

fn read(windows: &mut WindowedAudioSources<LoggedConstant>, second: i64) {
    let tick = second * TICKS_PER_SECOND;
    let need = AudioNeed {
        source_id: source(),
        stream: None,
        source_range: TimeRange::new(
            MediaTime::from_ticks(tick),
            MediaTime::from_ticks(tick + TICKS_PER_SECOND / 100),
        )
        .expect("range"),
    };
    windows
        .prepare(&[need], &CancelToken::default())
        .expect("prepares");
}

fn first_value(windows: &WindowedAudioSources<LoggedConstant>, second: i64) -> Option<f32> {
    let start = second * i64::from(RATE);
    let span = windows.block(&source(), None, start, 480)?;
    span.block.channels[0].first().copied()
}

fn taken(log: &Log) -> Vec<String> {
    std::mem::take(&mut log.lock().expect("log"))
}

#[test]
fn forked_windows_decode_on_their_own_and_leave_the_originals() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 20, opener("shared", 0.5, &log));
    read(&mut windows, 9);
    assert_eq!(taken(&log), ["shared opens", "shared seeks"]);
    let (held, peak) = (windows.retained_bytes, windows.peak_bytes);

    let mut fork = windows.fork();
    assert!(fork.streams.is_empty());
    assert_eq!((fork.retained_bytes, fork.peak_bytes), (0, 0));
    assert_eq!(fork.byte_budget, windows.byte_budget);
    for second in 0..4 {
        read(&mut fork, second);
    }
    assert_eq!(taken(&log)[..2], ["shared opens", "shared seeks"]);
    assert_eq!(first_value(&windows, 9), Some(0.5));
    assert_eq!((windows.retained_bytes, windows.peak_bytes), (held, peak));
    drop(fork);
    assert_eq!(taken(&log), ["shared closes"]);

    read(&mut windows, 9);
    assert_eq!(taken(&log), Vec::<String>::new());
}

#[test]
fn a_rebound_fork_opens_with_its_own_opener_only() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 20, opener("old", 0.5, &log));
    let mut fork = windows.fork();
    fork.rebind(opener("new", 0.25, &log), |_| true);
    read(&mut fork, 1);
    read(&mut windows, 1);
    assert_eq!(
        taken(&log),
        ["new opens", "new seeks", "old opens", "old seeks"]
    );
    assert_eq!(first_value(&fork, 1), Some(0.25));
    assert_eq!(first_value(&windows, 1), Some(0.5));
}

fn samples(start: i64, end: i64) -> TimeRange {
    let time = |sample: i64| MediaTime::from_ticks(sample * TICKS_PER_SECOND / i64::from(RATE));
    TimeRange::new(time(start), time(end)).expect("range")
}

fn need(name: &str, start: i64, end: i64) -> AudioNeed {
    AudioNeed {
        source_id: SourceId::new(name).expect("id"),
        stream: None,
        source_range: samples(start, end),
    }
}

fn prepared(windows: &mut WindowedAudioSources<LoggedConstant>, needs: &[AudioNeed]) {
    windows
        .prepare(needs, &CancelToken::default())
        .expect("prepares");
    for need in needs {
        let first = ticks_to_samples(need.source_range.start().ticks(), RATE);
        let end = ticks_to_samples(need.source_range.end().ticks(), RATE);
        let frames = usize::try_from(end - first).expect("small");
        let span = windows
            .block(&need.source_id, None, first, frames)
            .expect("a window");
        assert!(span.covers(first, end), "{first}..{end}");
    }
}

fn count(log: &Log, what: &str) -> usize {
    let log = log.lock().expect("log");
    log.iter().filter(|line| line.ends_with(what)).count()
}

fn opens_of_ten_clips(names: &[&str]) -> usize {
    const CLIPS: i64 = 10;
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 20, opener("one", 0.5, &log));
    let clip_length = i64::from(RATE);
    let mut start = 0;
    while start < CLIPS * clip_length {
        let end = (start + 4_096).min(CLIPS * clip_length);
        let needs = (start / clip_length..=(end - 1) / clip_length)
            .map(|clip| {
                let shift = 2 * clip * clip_length;
                need(
                    names[usize::try_from(clip).expect("small") % names.len()],
                    start.max(clip * clip_length) + shift,
                    end.min((clip + 1) * clip_length) + shift,
                )
            })
            .collect::<Vec<_>>();
        prepared(&mut windows, &needs);
        start = end;
    }
    count(&log, "opens")
}

#[test]
fn a_cut_keeps_the_decoder_of_its_source() {
    let one = opens_of_ten_clips(&["a"]);
    let two = opens_of_ten_clips(&["a", "b"]);
    assert!(one <= 2 && two <= 2, "one source {one}, two {two}");
}

#[test]
fn idle_decoders_are_closed_past_eight() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 20, opener("one", 0.5, &log));
    for source in 0..12 {
        prepared(&mut windows, &[need(&source.to_string(), 0, 480)]);
    }
    assert_eq!((count(&log, "opens"), count(&log, "closes")), (12, 3));
    prepared(&mut windows, &[need("3", 0, 480)]);
    assert_eq!(count(&log, "opens"), 12, "the longest unused close first");
    prepared(&mut windows, &[need("2", 0, 480)]);
    assert_eq!(count(&log, "opens"), 13);
}

#[test]
fn many_short_windows_share_four_decoders() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 24, opener("one", 0.5, &log));
    let spread = |shift: i64| {
        (0..72)
            .map(|index| need("a", shift + index * 96_000, shift + index * 96_000 + 3_840))
            .collect::<Vec<_>>()
    };
    prepared(&mut windows, &spread(0));
    assert_eq!((count(&log, "opens"), count(&log, "seeks")), (4, 72));
    prepared(&mut windows, &spread(0));
    prepared(&mut windows, &spread(48_000));
    assert_eq!((count(&log, "opens"), count(&log, "seeks")), (4, 144));
}

#[test]
fn a_window_that_grows_again_continues_exactly() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 24, opener("one", 0.5, &log));
    let clips = |at: i64| {
        (0..6)
            .map(|index| need("a", index * 960_000 + at, index * 960_000 + at + 1_024))
            .collect::<Vec<_>>()
    };
    prepared(&mut windows, &clips(0));
    prepared(&mut windows, &clips(1_024));
    let (opens, seeks) = (count(&log, "opens"), count(&log, "seeks"));
    assert_eq!((opens, seeks), (6, 8), "two clips lost their decoder once");
    for block in 2..20 {
        prepared(&mut windows, &clips(block * 1_024));
    }
    assert_eq!((count(&log, "opens"), count(&log, "seeks")), (opens, seeks));
}

#[test]
fn a_rebound_source_opens_again() {
    let log = Log::default();
    let mut windows = WindowedAudioSources::new(RATE, 1 << 20, opener("old", 0.5, &log));
    prepared(
        &mut windows,
        &[need("kept", 0, 480), need("changed", 0, 480)],
    );
    prepared(&mut windows, &[]);
    taken(&log);
    windows.rebind(opener("new", 0.25, &log), |source| {
        source.as_str() == "kept"
    });
    assert_eq!(taken(&log), ["old closes"]);
    prepared(
        &mut windows,
        &[need("kept", 0, 480), need("changed", 0, 480)],
    );
    let mut log = taken(&log);
    log.sort();
    assert_eq!(log, ["new opens", "new seeks", "old seeks"]);
}

thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    pub static STREAMS_AT_ONCE: Cell<Option<usize>> = const { Cell::new(None) };
}

const LONG_ENOUGH_ON_ANY_MACHINE: Duration = Duration::from_secs(20);

struct Meeting {
    of: usize,
    arrived: Mutex<usize>,
    changed: Condvar,
}

impl Meeting {
    fn of(of: usize) -> Arc<Self> {
        Arc::new(Self {
            of,
            arrived: Mutex::new(0),
            changed: Condvar::new(),
        })
    }

    fn meet(&self) -> Result<(), DecodeError> {
        let mut arrived = self.arrived.lock().expect("arrived");
        *arrived += 1;
        let all = arrived.div_ceil(self.of) * self.of;
        self.changed.notify_all();
        let (arrived, _) = self
            .changed
            .wait_timeout_while(arrived, LONG_ENOUGH_ON_ANY_MACHINE, |now| *now < all)
            .expect("arrived");
        if *arrived < all {
            return Err(DecodeError::Adapter("the others never came".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Open,
    Seek(i64),
    Next,
}

type Script = dyn Fn(&str, Step) -> Result<(), DecodeError> + Send + Sync;

type TakenStep = (String, usize, Step, ThreadId);

#[derive(Clone, Default)]
struct Taken(Arc<Mutex<Vec<TakenStep>>>);

impl Taken {
    fn steps_of(&self, source: &str) -> Vec<(usize, Step)> {
        let taken = self.0.lock().expect("steps");
        let of_source = taken.iter().filter(|(name, ..)| name == source);
        of_source
            .map(|&(_, decoder, step, _)| (decoder, step))
            .collect()
    }

    fn opened(&self, source: &str) -> usize {
        let steps = self.steps_of(source);
        steps.iter().filter(|(_, step)| *step == Step::Open).count()
    }

    fn all_on_this_thread(&self) -> bool {
        let here = thread::current().id();
        let taken = self.0.lock().expect("steps");
        taken.iter().all(|&(.., thread)| thread == here)
    }
}

struct Scripted {
    name: String,
    decoder: usize,
    next: i64,
    script: Arc<Script>,
    taken: Taken,
}

impl Scripted {
    fn first(name: &str) -> i64 {
        i64::from(name.as_bytes()[0] % 3) * 900
    }

    fn end(name: &str) -> i64 {
        i64::from(name.as_bytes()[0] % 5 + 3) * i64::from(RATE)
    }

    fn sample(name: &str, at: i64) -> f32 {
        let mixed = (at + 1).wrapping_mul(0x9e37_79b9) ^ i64::from(name.as_bytes()[0]) << 7;
        f32::from(u16::try_from(mixed.rem_euclid(1 << 16)).expect("small")) / 65_536.0
    }

    fn step(&self, step: Step) -> Result<(), DecodeError> {
        let taken = (
            self.name.clone(),
            self.decoder,
            step,
            thread::current().id(),
        );
        self.taken.0.lock().expect("steps").push(taken);
        (self.script)(&self.name, step)
    }

    fn block(&mut self) -> Option<AudioBlock> {
        let start_sample = self.next;
        let length = 300 + start_sample.rem_euclid(7) * 200;
        self.next = (start_sample + length).min(Self::end(&self.name));
        (start_sample < self.next).then(|| AudioBlock {
            start_sample,
            sample_rate: RATE,
            speakers: SpeakerLayout::MONO,
            channels: vec![
                (start_sample..self.next)
                    .map(|at| Self::sample(&self.name, at))
                    .collect(),
            ],
        })
    }
}

impl Decoder for Scripted {
    fn streams(&self) -> &[StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        let target = ticks_to_samples(request.time.ticks(), RATE);
        self.step(Step::Seek(target))?;
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        self.next = target.max(Self::first(&self.name));
        let block = self.block().ok_or(DecodeError::OutOfRange)?;
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Audio(block),
        })
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        self.step(Step::Next)?;
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        Ok(self
            .block()
            .map_or(DecodeEvent::EndOfStream, DecodeEvent::Audio))
    }
}

impl WindowedAudioDecoder for Scripted {
    fn channels(&self) -> usize {
        1
    }

    fn speakers(&self) -> SpeakerLayout {
        SpeakerLayout::MONO
    }
}

fn scripted(
    script: impl Fn(&str, Step) -> Result<(), DecodeError> + Send + Sync + 'static,
) -> (WindowedAudioSources<Scripted>, Taken) {
    let taken = Taken::default();
    let (script, log): (Arc<Script>, _) = (Arc::new(script), taken.clone());
    let open: OpenAudio<Scripted> = Arc::new(move |source, _| {
        let stream = Scripted {
            name: source.as_str().to_owned(),
            decoder: log.opened(source.as_str()),
            next: 0,
            script: Arc::clone(&script),
            taken: log.clone(),
        };
        stream.step(Step::Open).map_err(AudioWindowError::Decode)?;
        Ok(stream)
    });
    (WindowedAudioSources::new(RATE, 64 << 20, open), taken)
}

fn read_all(
    windows: &mut WindowedAudioSources<Scripted>,
    names: &[&str],
    (start, end): (i64, i64),
    cancel: &CancelToken,
) -> Result<(), AudioWindowError> {
    let needs = names
        .iter()
        .map(|name| need(name, start, end))
        .collect::<Vec<_>>();
    windows.prepare(&needs, cancel)?;
    for name in names {
        let source = SourceId::new(*name).expect("id");
        let frames = usize::try_from(end - start).expect("small");
        let span = windows.block(&source, None, start, frames).expect("held");
        let sounds_from = start.max(Scripted::first(name));
        let first = usize::try_from(sounds_from - span.block.start_sample).expect("inside");
        for (held, at) in span.block.channels[0][first..].iter().zip(sounds_from..end) {
            assert_eq!(*held, Scripted::sample(name, at), "{name} at {at}");
        }
    }
    Ok(())
}

const FOUR: [&str; 4] = ["a", "b", "c", "d"];

#[test]
fn streams_that_jump_open_seek_and_fill_at_the_same_time() {
    STREAMS_AT_ONCE.set(Some(4));
    let meeting = Meeting::of(4);
    let met = Arc::clone(&meeting);
    let (mut windows, taken) = scripted(move |_, step| match step {
        Step::Next => Ok(()),
        _ => met.meet(),
    });
    let cancel = CancelToken::default();
    for start in [48_000, 2_000, 48_000] {
        read_all(&mut windows, &FOUR, (start, start + 1_024), &cancel).expect("all at once");
    }
    assert_eq!(*meeting.arrived.lock().expect("arrived"), 4 + 3 * 4);
    assert!(FOUR.iter().all(|name| taken.opened(name) == 1));

    let met = Meeting::of(4);
    let (mut windows, _) = scripted(move |_, step| match step {
        Step::Next => met.meet(),
        _ => Ok(()),
    });
    let same_blocks_in_each = 48_000 - 48_000 % 7;
    let read = (same_blocks_in_each + 2, same_blocks_in_each + 1_000);
    read_all(&mut windows, &FOUR, read, &cancel).expect("all at once");
}

#[test]
fn at_most_the_allowed_streams_jump_at_the_same_time() {
    STREAMS_AT_ONCE.set(Some(2));
    let running = Arc::new(AtomicU64::new(0));
    let most = Arc::new(AtomicU64::new(0));
    let peak = Arc::clone(&most);
    let (mut windows, _) = scripted(move |_, _| {
        peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(5));
        running.fetch_sub(1, Ordering::SeqCst);
        Ok(())
    });
    read_all(&mut windows, &FOUR, (0, 1_024), &CancelToken::default()).expect("reads");
    assert!(most.load(Ordering::SeqCst) <= 2);
}

#[test]
fn one_jump_makes_no_thread() {
    STREAMS_AT_ONCE.set(Some(4));
    let met = Meeting::of(4);
    let all_jump = Arc::new(AtomicBool::new(false));
    let meets = Arc::clone(&all_jump);
    let (mut windows, taken) = scripted(move |_, step| {
        if meets.load(Ordering::SeqCst) && matches!(step, Step::Seek(_)) {
            met.meet()?;
        }
        Ok(())
    });
    let cancel = CancelToken::default();
    for name in FOUR {
        windows
            .prepare(&[need(name, 0, 1_024)], &cancel)
            .expect("reads");
    }
    for name in FOUR {
        let needs = FOUR.map(|other| {
            let start = if other == name { 96_000 } else { 1_024 };
            need(other, start, start + 1_024)
        });
        let mut fresh = windows.fork();
        STREAMS_AT_ONCE.set(Some(1));
        fresh
            .prepare(&FOUR.map(|other| need(other, 0, 1_024)), &cancel)
            .expect("reads");
        STREAMS_AT_ONCE.set(Some(4));
        fresh.prepare(&needs, &cancel).expect("reads");
    }
    assert!(taken.all_on_this_thread());

    all_jump.store(true, Ordering::SeqCst);
    windows
        .prepare(&FOUR.map(|name| need(name, 96_000, 97_024)), &cancel)
        .expect("reads");
    assert!(!taken.all_on_this_thread());
}

#[test]
fn the_first_failing_stream_in_order_gives_the_error() {
    STREAMS_AT_ONCE.set(Some(4));
    let broken = Arc::new(AtomicBool::new(false));
    let last_failed = Arc::new((Mutex::new(false), Condvar::new()));
    let failing = Arc::clone(&broken);
    let (mut windows, taken) = scripted(move |name, step| {
        if name == "a" || !failing.load(Ordering::SeqCst) || !matches!(step, Step::Seek(_)) {
            return Ok(());
        }
        let (failed, changed) = &*last_failed;
        let mut failed = failed.lock().expect("flag");
        if name == "d" {
            *failed = true;
            changed.notify_all();
        } else {
            drop(
                changed
                    .wait_timeout_while(failed, LONG_ENOUGH_ON_ANY_MACHINE, |failed| !*failed)
                    .expect("flag"),
            );
        }
        Err(DecodeError::Adapter(format!("{name} is broken")))
    });
    let cancel = CancelToken::default();
    read_all(&mut windows, &FOUR, (0, 1_024), &cancel).expect("whole");
    broken.store(true, Ordering::SeqCst);
    let error = read_all(&mut windows, &FOUR, (96_000, 97_024), &cancel);
    assert_eq!(
        error,
        Err(AudioWindowError::Decode(DecodeError::Adapter(
            "b is broken".into()
        )))
    );
    broken.store(false, Ordering::SeqCst);
    read_all(&mut windows, &FOUR, (97_024, 98_048), &cancel).expect("whole again");
    assert_eq!(FOUR.map(|name| taken.opened(name)), [1, 2, 2, 2]);
}

#[test]
fn the_streams_a_cancel_stopped_open_again() {
    STREAMS_AT_ONCE.set(Some(4));
    let cancel = CancelToken::default();
    let (cancels, stopped) = (cancel.clone(), Arc::new(AtomicBool::new(false)));
    let stops = Arc::clone(&stopped);
    let met = Meeting::of(4);
    let (mut windows, taken) = scripted(move |_, step| {
        if stops.load(Ordering::SeqCst) && matches!(step, Step::Seek(_)) {
            met.meet()?;
            cancels.cancel();
        }
        Ok(())
    });
    let with_one_that_reads_on = |start: i64| {
        let mut needs = FOUR.map(|name| need(name, start, start + 1_024)).to_vec();
        needs.push(need("e", 2_000, 3_024));
        needs
    };
    windows
        .prepare(&with_one_that_reads_on(2_000), &cancel)
        .expect("whole");
    stopped.store(true, Ordering::SeqCst);
    assert_eq!(
        windows.prepare(&with_one_that_reads_on(96_000), &cancel),
        Err(AudioWindowError::Decode(DecodeError::Cancelled))
    );
    stopped.store(false, Ordering::SeqCst);
    let cancel = CancelToken::default();
    windows
        .prepare(&with_one_that_reads_on(96_000), &cancel)
        .expect("whole again");
    read_all(&mut windows, &FOUR, (96_000, 97_024), &cancel).expect("held");
    read_all(&mut windows, &FOUR, (97_024, 98_048), &cancel).expect("plays on");
    assert_eq!(FOUR.map(|name| taken.opened(name)), [2; 4]);
    assert_eq!(taken.opened("e"), 1);
}

#[test]
fn a_refused_size_keeps_the_decoders() {
    let (mut windows, taken) = scripted(|_, _| Ok(()));
    let cancel = CancelToken::default();
    read_all(&mut windows, &FOUR, (2_000, 3_024), &cancel).expect("whole");
    windows.byte_budget = ByteBudget::exact(20_000);
    assert!(matches!(
        read_all(&mut windows, &FOUR, (96_000, 97_024), &cancel),
        Err(AudioWindowError::ResourceLimit(_))
    ));
    windows.byte_budget = ByteBudget::exact(64 << 20);
    read_all(&mut windows, &FOUR, (96_000, 97_024), &cancel).expect("whole again");
    assert_eq!(FOUR.map(|name| taken.opened(name)), [1; 4]);
}

#[test]
fn a_panic_of_a_jump_reaches_the_caller() {
    STREAMS_AT_ONCE.set(Some(2));
    let met = Meeting::of(2);
    let caller = thread::current().id();
    let panics = Arc::new(AtomicBool::new(true));
    let once = Arc::clone(&panics);
    let (mut windows, _) = scripted(move |_, step| {
        if matches!(step, Step::Seek(_)) {
            met.meet()?;
            assert!(
                thread::current().id() == caller || !once.swap(false, Ordering::SeqCst),
                "the decoder broke"
            );
        }
        Ok(())
    });
    let cancel = CancelToken::default();
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        read_all(&mut windows, &["a", "b"], (0, 1_024), &cancel)
    }))
    .expect_err("the panic");
    let message = alpha2_host_media::panic_text(&*panic);
    assert!(message.contains("the decoder broke"), "{message}");
    assert!(!panics.load(Ordering::SeqCst));
    read_all(&mut windows, &["a", "b"], (48_000, 49_024), &cancel).expect("works on");
}

#[test]
fn a_jump_on_another_thread_beats_the_request() {
    STREAMS_AT_ONCE.set(Some(2));
    let beats = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&beats);
    let _request = watch_request(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let caller = thread::current().id();
    let met = Meeting::of(2);
    let (mut windows, _) = scripted(move |_, step| {
        if !matches!(step, Step::Seek(_)) {
            return Ok(());
        }
        met.meet()?;
        if thread::current().id() == caller {
            return Ok(());
        }
        let beats_of_the_callers_seek = 1;
        let started = Instant::now();
        while beats.load(Ordering::SeqCst) <= beats_of_the_callers_seek {
            if started.elapsed() > LONG_ENOUGH_ON_ANY_MACHINE {
                return Err(DecodeError::Adapter("no beat".into()));
            }
            thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    });
    let read = [need("a", 0, 200), need("b", 0, 200)];
    windows
        .prepare(&read, &CancelToken::default())
        .expect("beats");
}

struct Random(u64);

impl Random {
    fn below(&mut self, end: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i64::try_from(self.0 >> 33).expect("small") % end
    }
}

fn a_run_of_loops_cuts_and_seeks(steps: usize) -> Vec<(u64, Vec<AudioNeed>)> {
    const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];
    let mut random = Random(7);
    let mut at = [0_i64; NAMES.len()];
    let anywhere = |random: &mut Random| random.below(6 * i64::from(RATE));
    (0..steps)
        .map(|_| {
            let block = 256 + random.below(4) * 700;
            let mut silent = None;
            match random.below(12) {
                0 => at = [48_000; NAMES.len()],
                1 => at = [anywhere(&mut random); NAMES.len()],
                2 => at.fill_with(|| anywhere(&mut random)),
                3 | 4 => {
                    for cut in &mut at[1..3] {
                        *cut = anywhere(&mut random);
                    }
                }
                5 | 6 => at = at.map(|at| (at - 2 * block).max(0)),
                7 => silent = Some(random.below(5)),
                _ => {}
            }
            let mut needs = NAMES
                .iter()
                .zip(at)
                .zip(0..)
                .filter(|&(_, index)| silent != Some(index))
                .map(|((name, at), _)| need(name, at, at + block))
                .collect::<Vec<_>>();
            if random.below(3) == 0 {
                let clip = at[0] + 100_000;
                needs.push(need("a", clip, clip + block));
            }
            at = at.map(|at| at + block);
            let budget = [64 << 20, 8 << 20, 1 << 20, 200_000, 60_000];
            let budget = budget[usize::try_from(random.below(5)).expect("small")];
            (budget, needs)
        })
        .collect()
}

#[test]
fn jumps_at_the_same_time_decode_what_jumps_in_turn_do() {
    let run = a_run_of_loops_cuts_and_seeks(600);
    let decoded = |at_once: usize| {
        STREAMS_AT_ONCE.set(Some(at_once));
        let (mut windows, taken) = scripted(|_, _| Ok(()));
        let cancel = CancelToken::default();
        let held = run
            .iter()
            .map(|(budget, needs)| {
                windows.byte_budget = ByteBudget::exact(*budget);
                let prepared = windows.prepare(needs, &cancel);
                let blocks = windows
                    .streams
                    .values()
                    .flat_map(|stream| &stream.windows)
                    .map(|window| (window.samples.clone(), window.covered_start, window.ended))
                    .collect::<Vec<_>>();
                (prepared, blocks, windows.retained_bytes)
            })
            .collect::<Vec<_>>();
        let steps = ["a", "b", "c", "d", "e"].map(|name| taken.steps_of(name));
        (held, steps, windows.peak_bytes, taken.all_on_this_thread())
    };
    let (in_turn, in_turn_steps, in_turn_peak, alone) = decoded(1);
    assert!(alone);
    let refused = in_turn.iter().filter(|(done, ..)| done.is_err()).count();
    assert!((20..300).contains(&refused), "{refused} refused");
    for at_once in [2, 4, 8] {
        let (held, steps, peak, alone) = decoded(at_once);
        assert!(!alone);
        for (step, (held, expected)) in held.iter().zip(&in_turn).enumerate() {
            assert!(
                held == expected,
                "step {step} differs with {at_once} at once"
            );
        }
        assert!(
            steps == in_turn_steps,
            "other decoders with {at_once} at once"
        );
        assert_eq!(peak, in_turn_peak);
    }
}
