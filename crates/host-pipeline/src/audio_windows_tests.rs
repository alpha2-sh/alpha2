use std::sync::Mutex;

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
