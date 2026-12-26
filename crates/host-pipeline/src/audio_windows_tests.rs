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

    fn audio_duration(&self) -> Option<MediaTime> {
        None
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
    assert!(fork.sources.is_empty());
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
