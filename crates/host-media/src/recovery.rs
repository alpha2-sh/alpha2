//! Bounded recovery shared by software and hardware-backed native decoders.
use alpha2_media::{CancelToken, DecodeError, SourceId};
use alpha2_time::MediaTime;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};

/// Damaged input handling. Initialization and resource errors are always fatal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecodePolicy {
    /// Fail on the first reported corruption.
    #[default]
    Strict,
    /// Skip damaged input, retaining diagnostics; fail when recovery is unbounded.
    Tolerant,
}

impl DecodePolicy {
    /// The policy's name as `ALPHA2_DECODE_POLICY` and `--decode-policy` spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Tolerant => "tolerant",
        }
    }

    /// The policy `value` names ([`Self::as_str`]); any other value is none.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Strict, Self::Tolerant]
            .into_iter()
            .find(|policy| policy.as_str() == value)
    }

    /// The policy `ALPHA2_DECODE_POLICY` selects; Strict when unset.
    ///
    /// # Errors
    /// Any other value, including non-Unicode, is an error rather than a silent fallback.
    pub fn from_env() -> Result<Self, String> {
        match std::env::var("ALPHA2_DECODE_POLICY") {
            Err(std::env::VarError::NotPresent) => Some(Self::Strict),
            Ok(value) => Self::parse(&value),
            Err(std::env::VarError::NotUnicode(_)) => None,
        }
        .ok_or_else(|| "ALPHA2_DECODE_POLICY must be strict or tolerant".to_owned())
    }
}

/// Counts of what decoders reported: damage Tolerant decoding skipped and silence it inserted.
/// Samples are at the reporting decoder's output rate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeDiagnosticCounts {
    /// Corruption observations; one damaged packet can be observed at more than one stage.
    pub corrupt_packets: u64,
    /// Runs of dropped video between healthy frames, an unrecovered tail included.
    pub video_gaps: u64,
    /// Audio samples decoded as silence in place of damaged input.
    pub concealed_audio_samples: u64,
    /// Audio samples decoded as silence where a clean stream's timestamps jump.
    pub timestamp_gap_samples: u64,
    /// Audio samples dropped because their timestamps repeated samples already decoded.
    pub dropped_audio_samples: u64,
}

impl DecodeDiagnosticCounts {
    /// Counts one report.
    pub fn record(&mut self, diagnostic: &DecodeDiagnostic) {
        let samples = |start: i64, end: i64| u64::try_from(end.saturating_sub(start)).unwrap_or(0);
        match diagnostic {
            DecodeDiagnostic::Corruption(_) => {
                self.corrupt_packets = self.corrupt_packets.saturating_add(1);
            }
            DecodeDiagnostic::VideoGap(_) => self.video_gaps = self.video_gaps.saturating_add(1),
            DecodeDiagnostic::AudioGap(gap) => {
                let count = samples(gap.start_sample, gap.end_sample);
                let total = if gap.reason == "timestamp gap" {
                    &mut self.timestamp_gap_samples
                } else {
                    &mut self.concealed_audio_samples
                };
                *total = total.saturating_add(count);
            }
            DecodeDiagnostic::AudioOverlap(overlap) => {
                self.dropped_audio_samples = self
                    .dropped_audio_samples
                    .saturating_add(samples(overlap.start_sample, overlap.end_sample));
            }
        }
    }

    /// Whether nothing was reported.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug)]
struct LayerDropped {
    code: &'static str,
    reason: String,
}

/// What the decoders of a job reported, per source.
#[derive(Debug, Default)]
pub struct DecodeReport {
    counts: Mutex<BTreeMap<String, DecodeDiagnosticCounts>>,
    dropped_layers: Mutex<BTreeMap<String, LayerDropped>>,
}

impl DecodeReport {
    /// Counts one report of a decoder of `source`.
    pub fn record(&self, source: &SourceId, diagnostic: &DecodeDiagnostic) {
        self.counts
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(source.as_str().to_owned())
            .or_default()
            .record(diagnostic);
    }

    /// Notes a layer the decoder of `source` leaves out, by its code and why. The first note of a
    /// source stays.
    pub fn note_dropped_layer(&self, source: &SourceId, code: &'static str, reason: &str) {
        self.dropped_layers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(source.as_str().to_owned())
            .or_insert_with(|| LayerDropped {
                code,
                reason: reason.to_owned(),
            });
    }

    /// The counts of each source that reported something, then a `layerDropped` entry for each
    /// source with a layer left out.
    #[must_use]
    pub fn entries(&self) -> Vec<serde_json::Value> {
        let counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let dropped_layers = self
            .dropped_layers
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let counts = counts.iter().map(|(source, counts)| {
            json!({
                "source": source,
                "corruptPackets": counts.corrupt_packets,
                "videoGaps": counts.video_gaps,
                "concealedAudioSamples": counts.concealed_audio_samples,
                "timestampGapSamples": counts.timestamp_gap_samples,
                "droppedAudioSamples": counts.dropped_audio_samples,
            })
        });
        let dropped_layers = dropped_layers.iter().map(|(source, dropped)| {
            json!({
                "type": "layerDropped",
                "code": dropped.code,
                "source": source,
                "reason": dropped.reason,
            })
        });
        counts.chain(dropped_layers).collect()
    }
}

/// One observed corruption. Timestamps use the selected stream's time base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorruptPacket {
    /// Pipeline stage reporting damage (may be a frame or demux error).
    pub stage: &'static str,
    /// Best available timestamp, absent when `FFmpeg` cannot identify it.
    pub pts: Option<i64>,
    /// Numerator and denominator of the timestamp time base.
    pub time_base: (i32, i32),
    /// What the decoder said about the damage, when it said anything.
    pub detail: Option<String>,
}

const MAX_AUDIO_RECORDS: usize = 1024;

/// An interval decoded as silence at the decoder's output rate, where damaged input was
/// dropped or timestamps jump.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConcealedAudioGap {
    /// Inclusive source sample position.
    pub start_sample: i64,
    /// Exclusive source sample position.
    pub end_sample: i64,
    /// Output samples per second.
    pub sample_rate: u32,
    /// Why silence was inserted: `"corrupt input"` or `"timestamp gap"`.
    pub reason: &'static str,
}

/// Samples dropped because their timestamps overlapped samples already decoded, at
/// the decoder's output rate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DroppedAudioOverlap {
    /// Inclusive source sample position.
    pub start_sample: i64,
    /// Exclusive source sample position.
    pub end_sample: i64,
    /// Output samples per second.
    pub sample_rate: u32,
}

/// Healthy video boundaries surrounding dropped data. Unknown endpoints remain absent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoRecoveryGap {
    /// Last healthy frame before damage; may be held by a containing-frame reader.
    pub previous_pts: Option<i64>,
    /// First healthy frame after damage, absent at EOF or seek reset.
    pub recovered_pts: Option<i64>,
    /// Numerator and denominator of both timestamps' time base.
    pub time_base: (i32, i32),
}

/// Cumulative diagnostics. Records are bounded; only concealed damage past the bound fails
/// decoding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodeDiagnostics {
    /// Corruption observations, not necessarily distinct encoded packets.
    pub corrupt_packets: Vec<CorruptPacket>,
    /// Concealed audio intervals with original source positions.
    pub audio_gaps: Vec<ConcealedAudioGap>,
    /// Repeated audio intervals dropped, with original source positions.
    pub audio_overlaps: Vec<DroppedAudioOverlap>,
    /// Healthy boundaries around dropped video data; not a guessed CFR interval.
    pub video_gaps: Vec<VideoRecoveryGap>,
}

/// A recovery observation emitted synchronously before decoding continues.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecodeDiagnostic {
    /// Damage reported by the demuxer or decoder.
    Corruption(CorruptPacket),
    /// Explicitly inserted silence at source sample positions.
    AudioGap(ConcealedAudioGap),
    /// Repeated samples dropped at source sample positions.
    AudioOverlap(DroppedAudioOverlap),
    /// Video recovery boundaries without rewriting frame PTS.
    VideoGap(VideoRecoveryGap),
}

/// How a backend classifies a failed decode call for [`Recovery::counts_as_damage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeFailure {
    /// The decoder reported corrupt input.
    InvalidData,
    /// A hardware session could not decode a picture. Hardware decoders report damage this way,
    /// never as corrupt input.
    HardwarePicture,
    /// A software decoder failed with an error that some decoders answer both to a damaged picture
    /// and to another failure.
    MaybeDamaged,
    /// Anything else: resource, configuration or internal errors.
    Other,
}

/// Largest distance of an audio timestamp from zero (2^31 s). Sample counts at the fastest
/// accepted rate then stay below 2^51, so placement cannot overflow; anything further is damage.
const AUDIO_TIMESTAMP_LIMIT_SECONDS: i128 = 1 << 31;

/// Whether an audio timestamp of `pts` units of `num / den` seconds lies within 2^31 s of zero.
/// Decoders record one outside as corruption ([`Recovery::corrupt`]) and drop its samples.
#[must_use]
pub fn audio_timestamp_in_range(pts: i64, num: i64, den: i64) -> bool {
    let (num, den) = (i128::from(num), i128::from(den));
    num > 0 && den > 0 && (i128::from(pts) * num).abs() <= AUDIO_TIMESTAMP_LIMIT_SECONDS * den
}

const END_OF_FILE: &str = "end of file";

fn strict_damage(stage: &str) -> DecodeError {
    DecodeError::Damaged(format!("corrupt input at {stage} (strict decode policy)"))
}

/// Corruption, timestamp and progress budgets for one decoder, with the diagnostics it collected.
#[derive(Default)]
pub struct Recovery {
    /// How damaged input is handled.
    pub policy: DecodePolicy,
    /// Receives each diagnostic as it is recorded.
    pub reporter: Option<Box<dyn Fn(DecodeDiagnostic) + Send + Sync>>,
    /// Everything recorded so far.
    pub diagnostics: DecodeDiagnostics,
    consecutive: usize,
    last_pts: Option<i64>,
    stalled: usize,
    video_damage: bool,
    cut: Option<Cut>,
    time_base: (i32, i32),
    healthy_frames: usize,
    concealed_audio_gaps: usize,
    /// The decoder is a hardware session (see [`Self::error`]).
    hardware: bool,
}

struct Cut {
    at: Option<i64>,
    end: Option<MediaTime>,
    recorded: bool,
    refused: bool,
}

impl Recovery {
    /// Recovery for a software decoder whose timestamps count `time_base` = `(num, den)` seconds.
    #[must_use]
    pub fn new(time_base: (i32, i32)) -> Self {
        Self {
            time_base,
            ..Self::default()
        }
    }
    /// Recovery for a hardware decode session.
    #[must_use]
    pub fn hardware(time_base: (i32, i32)) -> Self {
        Self {
            hardware: true,
            ..Self::new(time_base)
        }
    }
    /// Marks the decoder as a hardware session or not, keeping what was recorded so far.
    pub fn set_hardware(&mut self, hardware: bool) {
        self.hardware = hardware;
    }
    /// Closes an open video recovery gap at `recovered_pts`.
    pub fn finish_video_gap(&mut self, recovered_pts: Option<i64>) {
        if !self.video_damage {
            return;
        }
        self.video_damage = false;
        let gap = VideoRecoveryGap {
            previous_pts: self.last_pts,
            recovered_pts,
            time_base: self.time_base,
        };
        self.diagnostics.video_gaps.push(gap.clone());
        if let Some(report) = &self.reporter {
            report(DecodeDiagnostic::VideoGap(gap));
        }
    }

    /// Whether a failed decode call counts as damaged input, which [`Self::corrupt`] then records,
    /// rather than a fatal error. Hardware sessions' picture failures count only under
    /// [`DecodePolicy::Tolerant`]; Strict fails them so a host can retry in software. An error that
    /// may not mean damage counts only under Tolerant too, so Strict keeps the decoder's message.
    #[must_use]
    pub fn counts_as_damage(&self, failure: DecodeFailure) -> bool {
        match failure {
            DecodeFailure::InvalidData => true,
            DecodeFailure::HardwarePicture => {
                self.hardware && self.policy == DecodePolicy::Tolerant
            }
            DecodeFailure::MaybeDamaged => !self.hardware && self.policy == DecodePolicy::Tolerant,
            DecodeFailure::Other => false,
        }
    }
    /// Whether a hardware session under [`DecodePolicy::Strict`] has given no picture since the
    /// open or seek. Its failure is then no proof of damage: the software session judges the input.
    #[must_use]
    pub fn awaits_first_hardware_picture(&self) -> bool {
        self.hands_hardware_pictures_over() && self.healthy_frames == 0
    }

    /// Whether a [`DecodeFailure::HardwarePicture`] is left to a software session: a hardware
    /// session under [`DecodePolicy::Strict`].
    #[must_use]
    pub fn hands_hardware_pictures_over(&self) -> bool {
        self.hardware && self.policy == DecodePolicy::Strict
    }
    /// Records damaged input at `stage` and `pts`, failing under Strict or past a budget.
    ///
    /// # Errors
    /// Strict policy, the diagnostic budget, or too many consecutive corruptions.
    pub fn corrupt(&mut self, stage: &'static str, pts: Option<i64>) -> Result<(), DecodeError> {
        self.corrupt_with_detail(stage, pts, None)
    }

    /// [`Self::corrupt`], keeping what the decoder said about the damage.
    ///
    /// # Errors
    /// As [`Self::corrupt`].
    ///
    /// # Panics
    /// Never: the record it reports was just pushed.
    pub fn corrupt_with_detail(
        &mut self,
        stage: &'static str,
        pts: Option<i64>,
        detail: Option<String>,
    ) -> Result<(), DecodeError> {
        if self.diagnostics.corrupt_packets.len() >= 1024 {
            return Err(DecodeError::Damaged(
                "corruption diagnostic budget exceeded".into(),
            ));
        }
        self.diagnostics.corrupt_packets.push(CorruptPacket {
            stage,
            pts,
            time_base: self.time_base,
            detail,
        });
        if let Some(report) = &self.reporter {
            report(DecodeDiagnostic::Corruption(
                self.diagnostics.corrupt_packets.last().unwrap().clone(),
            ));
        }
        if stage != END_OF_FILE
            && let Some(cut) = &mut self.cut
        {
            cut.refused = false;
        }
        self.video_damage |= stage.starts_with("video");
        self.consecutive += 1;
        if self.policy == DecodePolicy::Strict {
            return Err(strict_damage(stage));
        }
        if self.consecutive > 32 {
            return Err(DecodeError::Damaged(
                "consecutive corruption budget exceeded".into(),
            ));
        }
        Ok(())
    }
    /// The file ends before the samples it declares, whose first lies at `at`, and the media it
    /// holds ends at `end`. The stream ends there. Tolerant records what is missing once, however
    /// often the end is reached. Strict leaves it to [`Self::past_cut`], and fails here without an
    /// `end`, since media may be missing before the cut.
    ///
    /// # Errors
    /// As [`Self::corrupt`].
    pub fn cut_off(&mut self, at: Option<i64>, end: Option<MediaTime>) -> Result<(), DecodeError> {
        if self.cut.is_some() {
            return Ok(());
        }
        let at = at.or(self.last_pts);
        let recorded = end.is_none() || self.policy == DecodePolicy::Tolerant;
        if recorded {
            self.corrupt(END_OF_FILE, at)?;
        }
        self.cut = Some(Cut {
            at,
            end,
            recorded,
            refused: false,
        });
        Ok(())
    }
    /// What follows the last whole frame is asked for.
    ///
    /// # Errors
    /// [`Self::cut_off`] was met and the policy is Strict.
    pub fn past_cut(&mut self) -> Result<(), DecodeError> {
        let strict = self.policy == DecodePolicy::Strict;
        let Some(cut) = self.cut.as_mut().filter(|_| strict) else {
            return Ok(());
        };
        cut.refused = true;
        if std::mem::replace(&mut cut.recorded, true) {
            return Err(strict_damage(END_OF_FILE));
        }
        let at = cut.at;
        self.corrupt(END_OF_FILE, at)
    }
    /// What is shown or heard at `time` is asked for, and the stream ended before it.
    ///
    /// # Errors
    /// As [`Self::past_cut`], for a time the file's media does not reach.
    pub fn past_cut_at(&mut self, time: MediaTime) -> Result<(), DecodeError> {
        if self
            .cut
            .as_ref()
            .is_some_and(|cut| cut.end.is_some_and(|end| time >= end))
        {
            self.past_cut()?;
        }
        Ok(())
    }
    /// [`alpha2_media::Decoder::cut_end`] of this decoder.
    #[must_use]
    pub fn cut_end(&self) -> Option<MediaTime> {
        let refused = self.cut.as_ref().filter(|cut| cut.refused);
        refused.and_then(|cut| cut.end)
    }
    /// The video stream ended.
    ///
    /// # Errors
    /// The stream ended in damage with no healthy frame since the open or seek.
    pub fn video_eof(&mut self) -> Result<(), DecodeError> {
        self.finish_video_gap(None);
        if self.consecutive != 0 {
            self.damaged_tail("video")?;
        }
        Ok(())
    }
    /// The stream ended in damage. It ends at its last healthy frame, unless none was decoded since
    /// the open or seek, since damaged input cannot succeed with empty output.
    ///
    /// # Errors
    /// No healthy frame since the open or seek.
    pub fn damaged_tail(&self, kind: &str) -> Result<(), DecodeError> {
        if self.healthy_frames == 0 {
            return Err(DecodeError::Damaged(format!(
                "damaged {kind} has no recoverable frames"
            )));
        }
        Ok(())
    }
    /// A healthy frame decoded at `pts`, which is `None` when the frame has no timestamp.
    ///
    /// # Errors
    /// Timestamps stopped advancing for too many frames.
    pub fn progress(&mut self, pts: Option<i64>) -> Result<(), DecodeError> {
        self.healthy_frames = self.healthy_frames.saturating_add(1);
        self.finish_video_gap(pts);
        self.consecutive = 0;
        if let Some(pts) = pts
            && self.last_pts.is_none_or(|previous| pts > previous)
        {
            self.last_pts = Some(pts);
            self.stalled = 0;
        } else {
            self.stalled += 1;
        }
        if self.stalled > 256 {
            return Err(DecodeError::Damaged(
                "decoder PTS progress budget exceeded".into(),
            ));
        }
        Ok(())
    }
    /// Forgets progress after a seek or reopen.
    pub fn reset_progress(&mut self) {
        if let Some(cut) = &mut self.cut {
            cut.refused = false;
        }
        self.finish_video_gap(None);
        self.last_pts = None;
        self.healthy_frames = 0;
        self.stalled = 0;
        self.consecutive = 0;
    }
    /// Audio concealed over damage from `start_sample` to `end_sample`.
    ///
    /// # Errors
    /// The audio gap record budget is spent.
    pub fn audio_gap(
        &mut self,
        start_sample: i64,
        end_sample: i64,
        sample_rate: u32,
        reason: &'static str,
    ) -> Result<(), DecodeError> {
        if self.concealed_audio_gaps >= MAX_AUDIO_RECORDS {
            return Err(DecodeError::Damaged(
                "audio gap diagnostic budget exceeded".into(),
            ));
        }
        self.concealed_audio_gaps += 1;
        self.timestamp_audio_gap(start_sample, end_sample, sample_rate, reason);
        Ok(())
    }
    /// A gap the stream's own timestamps leave: not damage, so never fatal. Past the record budget
    /// it is reported but not recorded.
    pub fn timestamp_gap(&mut self, start_sample: i64, end_sample: i64, sample_rate: u32) {
        self.timestamp_audio_gap(start_sample, end_sample, sample_rate, "timestamp gap");
    }
    fn timestamp_audio_gap(
        &mut self,
        start_sample: i64,
        end_sample: i64,
        sample_rate: u32,
        reason: &'static str,
    ) {
        let gap = ConcealedAudioGap {
            start_sample,
            end_sample,
            sample_rate,
            reason,
        };
        if let Some(report) = &self.reporter {
            report(DecodeDiagnostic::AudioGap(gap.clone()));
        }
        if self.diagnostics.audio_gaps.len() < MAX_AUDIO_RECORDS {
            self.diagnostics.audio_gaps.push(gap);
        }
    }
    /// Samples a frame repeated over ones already placed, which were dropped.
    pub fn timestamp_overlap(&mut self, start_sample: i64, end_sample: i64, sample_rate: u32) {
        let overlap = DroppedAudioOverlap {
            start_sample,
            end_sample,
            sample_rate,
        };
        if let Some(report) = &self.reporter {
            report(DecodeDiagnostic::AudioOverlap(overlap.clone()));
        }
        if self.diagnostics.audio_overlaps.len() < MAX_AUDIO_RECORDS {
            self.diagnostics.audio_overlaps.push(overlap);
        }
    }
}

/// The longest a decoder operation (seek, next frame, open) may go without a step forward (a packet
/// of its stream read, a packet accepted, or a frame) before failing with "decode progress budget
/// exceeded".
///
/// A call that blocks and then returns is such a step, so a slow read does not fail a decode that
/// advances. A call that never returns is the stall watcher's, which allows this plus its own GPU
/// wait limit from the last [`watch_decode_progress`] report.
pub const DECODE_WORK_LIMIT: Duration = Duration::from_secs(10);

/// The most loop steps a decoder operation takes without producing a frame.
const DECODE_WORK_STEPS: usize = 65_536;

thread_local! {
    static DECODE_PROGRESS_WATCH: std::cell::RefCell<Option<Box<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
    static INPUT_WAIT: std::cell::Cell<Duration> = const { std::cell::Cell::new(Duration::ZERO) };
}

/// Tells this thread's work budgets that a read waited `waited` for its input (a remote source's
/// bytes). The wait has its own bound, so a budget does not count it.
pub fn report_input_wait(waited: Duration) {
    INPUT_WAIT.with(|total| total.set(total.get().saturating_add(waited)));
}

fn input_wait() -> Duration {
    INPUT_WAIT.with(std::cell::Cell::get)
}

#[cfg(any(test, feature = "test-hooks"))]
thread_local! {
    /// [`DECODE_WORK_LIMIT`] as a test on this thread sets it, else
    /// `ALPHA2_TEST_DECODE_WORK_LIMIT_MS` (longer under valgrind). Test builds only.
    pub static WORK_LIMIT: std::cell::Cell<Duration> =
        std::cell::Cell::new(test_work_limit(std::env::var("ALPHA2_TEST_DECODE_WORK_LIMIT_MS").ok().as_deref()));
    /// [`DECODE_WORK_STEPS`] as a test on this thread sets it.
    pub static WORK_STEPS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(DECODE_WORK_STEPS) };
    /// Delay a seek on this thread takes after each decoded frame, slept or added to
    /// [`VIRTUAL_CLOCK`] when set.
    pub static FRAME_DELAY: std::cell::Cell<Duration> =
        const { std::cell::Cell::new(Duration::ZERO) };
    /// When set, the clock work budgets on this thread measure, advanced only by [`FRAME_DELAY`],
    /// so tests do not depend on real decode speed.
    pub static VIRTUAL_CLOCK: std::cell::Cell<Option<Duration>> =
        const { std::cell::Cell::new(None) };
}

/// The test builds' default [`WORK_LIMIT`]: `setting` milliseconds when positive.
#[cfg(any(test, feature = "test-hooks"))]
fn test_work_limit(setting: Option<&str>) -> Duration {
    setting
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map_or(DECODE_WORK_LIMIT, Duration::from_millis)
}

/// Takes [`FRAME_DELAY`] after a decoded frame. Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
pub fn take_frame_delay() {
    let delay = FRAME_DELAY.with(std::cell::Cell::get);
    match VIRTUAL_CLOCK.with(std::cell::Cell::get) {
        Some(now) => VIRTUAL_CLOCK.with(|clock| clock.set(Some(now.saturating_add(delay)))),
        None => std::thread::sleep(delay),
    }
}

/// Calls `progressed` on this thread each time a decoder operation produces a frame or a packet
/// copy plan reads a source packet, until the guard drops.
///
/// Lets an outside stall watcher see a long seek as alive rather than blocked.
#[must_use = "the watch ends when the guard drops"]
pub fn watch_decode_progress(progressed: impl Fn() + 'static) -> DecodeProgressWatch {
    let previous = DECODE_PROGRESS_WATCH.with(|watch| watch.replace(Some(Box::new(progressed))));
    DecodeProgressWatch {
        previous,
        thread: std::marker::PhantomData,
    }
}

/// Tells this thread's [`watch_decode_progress`] watch, if any, that the current operation
/// produced a frame or packet.
pub fn report_decode_progress() {
    DECODE_PROGRESS_WATCH.with(|watch| {
        if let Some(progressed) = watch.borrow().as_ref() {
            progressed();
        }
    });
}

/// Ends a [`watch_decode_progress`] watch, restoring the one before it.
pub struct DecodeProgressWatch {
    previous: Option<Box<dyn Fn()>>,
    thread: std::marker::PhantomData<*const ()>,
}

impl Drop for DecodeProgressWatch {
    fn drop(&mut self) {
        let previous = self.previous.take();
        DECODE_PROGRESS_WATCH.with(|watch| {
            watch.replace(previous);
        });
    }
}

/// Why a [`WorkBudget`] stops an operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetSpent {
    /// The operation was cancelled.
    Cancelled,
    /// The time or step limit passed without a frame.
    Exhausted,
}

impl From<BudgetSpent> for DecodeError {
    fn from(spent: BudgetSpent) -> Self {
        match spent {
            BudgetSpent::Cancelled => Self::Cancelled,
            BudgetSpent::Exhausted => Self::Adapter("decode progress budget exceeded".into()),
        }
    }
}

const TURN_LIMIT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Turn {
    /// On the awake clock, so system sleep does not count.
    at: alpha2_os::AwakeInstant,
    input_wait: Duration,
    #[cfg(any(test, feature = "test-hooks"))]
    at_virtual: Option<Duration>,
}

impl Turn {
    fn now() -> Self {
        Self {
            at: alpha2_os::AwakeInstant::now(),
            input_wait: input_wait(),
            #[cfg(any(test, feature = "test-hooks"))]
            at_virtual: VIRTUAL_CLOCK.with(std::cell::Cell::get),
        }
    }

    fn since(self, earlier: Self) -> Duration {
        #[cfg(any(test, feature = "test-hooks"))]
        if let (Some(now), Some(earlier)) = (self.at_virtual, earlier.at_virtual) {
            return now.saturating_sub(earlier);
        }
        self.at
            .duration_since(earlier.at)
            .saturating_sub(self.input_wait.saturating_sub(earlier.input_wait))
    }
}

/// Time a decoder operation has spent since it started or last stepped forward, and loop steps
/// since it started or last produced a frame, checked against [`DECODE_WORK_LIMIT`] and a bound of
/// 65,536 steps. One step counts for at most 1 s, so a process the system froze inside one goes on
/// decoding.
pub struct WorkBudget {
    last: Turn,
    spent: Duration,
    steps: usize,
}
impl Default for WorkBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkBudget {
    /// A budget starting now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            last: Turn::now(),
            spent: Duration::ZERO,
            steps: 0,
        }
    }

    /// One loop step of the operation.
    ///
    /// # Errors
    /// Cancellation, or the operation's time or step limit is spent.
    pub fn step(&mut self, cancel: &CancelToken) -> Result<(), BudgetSpent> {
        if cancel.is_cancelled() {
            return Err(BudgetSpent::Cancelled);
        }
        self.steps += 1;
        let now = Turn::now();
        self.spent += now.since(self.last).min(TURN_LIMIT);
        self.last = now;
        #[cfg(any(test, feature = "test-hooks"))]
        let (limit, steps) = (
            WORK_LIMIT.with(std::cell::Cell::get),
            WORK_STEPS.with(std::cell::Cell::get),
        );
        #[cfg(not(any(test, feature = "test-hooks")))]
        let (limit, steps) = (DECODE_WORK_LIMIT, DECODE_WORK_STEPS);
        if self.steps > steps || self.spent > limit {
            return Err(BudgetSpent::Exhausted);
        }
        Ok(())
    }

    /// The operation read a packet of its stream or the decoder accepted one: the time limit starts
    /// again from now. The step count does not, so a stream that never gives a frame still ends.
    pub fn advanced(&mut self) {
        self.last = Turn::now();
        self.spent = Duration::ZERO;
    }

    /// The operation produced a frame: its limits start again from now.
    pub fn progressed(&mut self) {
        self.advanced();
        self.steps = 0;
        report_decode_progress();
    }
}

/// The closure refers to the same packet until send accepts it: `true` requests receive/drain,
/// `false` send; its result means progress.
///
/// # Errors
/// The step's error, cancellation, a spent budget, or no progress.
pub fn submit_packet(
    mut step: impl FnMut(bool) -> Result<bool, DecodeError>,
    budget: &mut WorkBudget,
    cancel: &CancelToken,
) -> Result<(), DecodeError> {
    for _ in 0..64 {
        budget.step(cancel)?;
        if step(false)? {
            budget.advanced();
            return Ok(());
        }
        budget.step(cancel)?;
        if !step(true)? {
            return Err(DecodeError::Adapter(
                "decoder send/receive made no progress".into(),
            ));
        }
    }
    Err(DecodeError::Adapter("packet retry budget exceeded".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_input_wait_is_not_counted_against_a_work_budget() {
        const LIMIT: Duration = Duration::from_millis(50);
        WORK_LIMIT.with(|limit| limit.set(LIMIT));
        let cancel = CancelToken::default();
        let mut budget = WorkBudget::new();
        let waited = std::time::Instant::now();
        std::thread::sleep(LIMIT * 2);
        report_input_wait(waited.elapsed());
        assert!(budget.step(&cancel).is_ok(), "a wait for input is not work");
        std::thread::sleep(LIMIT * 2);
        assert!(
            budget.step(&cancel).is_err(),
            "time past the wait still counts"
        );
        WORK_LIMIT.with(|limit| limit.set(DECODE_WORK_LIMIT));
    }

    #[test]
    fn a_policy_is_named_as_the_host_names_it() {
        for policy in [DecodePolicy::Strict, DecodePolicy::Tolerant] {
            assert_eq!(DecodePolicy::parse(policy.as_str()), Some(policy));
        }
        assert_eq!(DecodePolicy::Tolerant.as_str(), "tolerant");
        assert_eq!(DecodePolicy::parse("Tolerant"), None);
        assert_eq!(DecodePolicy::parse(""), None);
    }

    #[test]
    fn an_audio_timestamp_is_in_range_up_to_two_to_the_31_seconds() {
        let limit = (1_i64 << 31) * 48_000;
        assert!(audio_timestamp_in_range(limit, 1, 48_000));
        assert!(audio_timestamp_in_range(-limit, 1, 48_000));
        assert!(!audio_timestamp_in_range(limit + 1, 1, 48_000));
        assert!(!audio_timestamp_in_range(i64::MIN, 1, 48_000));
        assert!(!audio_timestamp_in_range(i64::MAX, 1, 1));
        assert!(audio_timestamp_in_range(1 << 31, 1, 1));
        assert!(!audio_timestamp_in_range(0, 0, 1));
        assert!(!audio_timestamp_in_range(0, 1, 0));
    }

    #[test]
    fn counts_tell_concealed_damage_from_a_timestamp_gap() {
        let mut counts = DecodeDiagnosticCounts::default();
        assert!(counts.is_empty());
        let gap = |start_sample, end_sample, reason| {
            DecodeDiagnostic::AudioGap(ConcealedAudioGap {
                start_sample,
                end_sample,
                sample_rate: 48_000,
                reason,
            })
        };
        for diagnostic in [
            DecodeDiagnostic::Corruption(CorruptPacket {
                stage: "audio send",
                pts: None,
                time_base: (1, 48_000),
                detail: None,
            }),
            gap(1024, 2048, "corrupt input"),
            gap(4096, 4196, "timestamp gap"),
            DecodeDiagnostic::AudioOverlap(DroppedAudioOverlap {
                start_sample: 10,
                end_sample: 15,
                sample_rate: 48_000,
            }),
            DecodeDiagnostic::VideoGap(VideoRecoveryGap {
                previous_pts: Some(1),
                recovered_pts: None,
                time_base: (1, 10),
            }),
        ] {
            counts.record(&diagnostic);
        }
        assert_eq!(
            counts,
            DecodeDiagnosticCounts {
                corrupt_packets: 1,
                video_gaps: 1,
                concealed_audio_samples: 1024,
                timestamp_gap_samples: 100,
                dropped_audio_samples: 5,
            }
        );
        assert!(!counts.is_empty());
    }
    /// Under Tolerant a hardware session's undecodable picture counts as damage, since hardware
    /// sessions never report corrupt input.
    #[test]
    fn a_hardware_sessions_picture_failure_is_damage_only_when_tolerant() {
        let mut tolerant = Recovery::hardware((1, 30));
        tolerant.policy = DecodePolicy::Tolerant;
        assert!(tolerant.counts_as_damage(DecodeFailure::HardwarePicture));
        assert!(!Recovery::hardware((1, 30)).counts_as_damage(DecodeFailure::HardwarePicture));
        let mut software = Recovery::new((1, 30));
        software.policy = DecodePolicy::Tolerant;
        assert!(!software.counts_as_damage(DecodeFailure::HardwarePicture));
        assert!(software.counts_as_damage(DecodeFailure::InvalidData));
        assert!(!software.counts_as_damage(DecodeFailure::Other));
    }

    #[test]
    fn strict_tolerant_and_fatal_errors() {
        let mut state = Recovery::default();
        assert!(state.corrupt("send", Some(12)).is_err());
        state.policy = DecodePolicy::Tolerant;
        state.reset_progress();
        assert!(state.counts_as_damage(DecodeFailure::InvalidData));
        assert!(state.corrupt("send", Some(13)).is_ok());
        assert_eq!(state.diagnostics.corrupt_packets.len(), 2);
        for _ in 0..31 {
            state.corrupt("receive", None).unwrap();
        }
        assert!(state.corrupt("receive", None).is_err());
    }
    #[test]
    fn progress_and_cancellation_are_bounded() {
        let mut state = Recovery::default();
        state.progress(Some(10)).unwrap();
        for _ in 0..256 {
            state.progress(Some(10)).unwrap();
        }
        assert!(state.progress(Some(10)).is_err());
        state.reset_progress();
        state.progress(Some(0)).unwrap();
        let cancel = CancelToken::default();
        let mut budget = WorkBudget::new();
        for _ in 0..65_536 {
            budget.step(&cancel).unwrap();
        }
        assert!(budget.step(&cancel).is_err());
        // The production limit, whatever `ALPHA2_TEST_DECODE_WORK_LIMIT_MS` gives this run.
        WORK_LIMIT.with(|limit| limit.set(DECODE_WORK_LIMIT));
        VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
        let mut budget = WorkBudget::new();
        let mut turn = |seconds: u64| {
            VIRTUAL_CLOCK.with(|clock| {
                clock.set(clock.get().map(|now| now + Duration::from_secs(seconds)));
            });
            budget.step(&cancel)
        };
        for seconds in [1, 11, 60, 1, 1, 1, 1, 1, 1, 1] {
            assert_eq!(turn(seconds), Ok(()));
        }
        assert_eq!(turn(1), Err(BudgetSpent::Exhausted));
        VIRTUAL_CLOCK.with(|clock| clock.set(None));
        cancel.cancel();
        assert_eq!(WorkBudget::new().step(&cancel), Err(BudgetSpent::Cancelled));
    }
    #[test]
    fn eagain_drains_and_retries_the_same_packet_until_accepted() {
        let mut actions = Vec::new();
        let mut sends = 0;
        submit_packet(
            |drain| {
                actions.push(drain);
                if drain {
                    return Ok(true);
                }
                sends += 1;
                Ok(sends == 3)
            },
            &mut WorkBudget::new(),
            &CancelToken::default(),
        )
        .unwrap();
        assert_eq!(actions, [false, true, false, true, false]);
        assert!(
            submit_packet(
                |_| Ok(false),
                &mut WorkBudget::new(),
                &CancelToken::default()
            )
            .is_err()
        );
        assert!(submit_packet(Ok, &mut WorkBudget::new(), &CancelToken::default()).is_err());
        let cancel = CancelToken::default();
        let result = submit_packet(
            |drain| {
                if drain {
                    cancel.cancel();
                }
                Ok(drain)
            },
            &mut WorkBudget::new(),
            &cancel,
        );
        assert_eq!(result, Err(DecodeError::Cancelled));
    }

    #[test]
    fn the_time_limit_runs_from_the_last_step_forward_and_the_step_limit_from_the_last_frame() {
        let cancel = CancelToken::default();
        let limit = Duration::from_secs(10);
        WORK_LIMIT.with(|cell| cell.set(limit));
        VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
        let advance = |by: Duration| {
            VIRTUAL_CLOCK.with(|clock| clock.set(clock.get().map(|now| now + by)));
        };
        // A read that blocks past the limit and returns its packet is a step forward.
        let mut budget = WorkBudget::new();
        budget.step(&cancel).unwrap();
        advance(Duration::from_secs(11));
        budget.advanced();
        budget.step(&cancel).expect("a slow read that returned");
        // Nothing read or accepted for the limit still fails.
        for _ in 0..10 {
            advance(Duration::from_secs(1));
            budget.step(&cancel).unwrap();
        }
        advance(Duration::from_secs(1));
        assert!(budget.step(&cancel).is_err());
        // Packets that never give a frame still end at the step limit.
        WORK_STEPS.with(|cell| cell.set(100));
        let mut budget = WorkBudget::new();
        for _ in 0..100 {
            budget.step(&cancel).unwrap();
            budget.advanced();
        }
        assert!(budget.step(&cancel).is_err());
        WORK_STEPS.with(|cell| cell.set(DECODE_WORK_STEPS));
        VIRTUAL_CLOCK.with(|clock| clock.set(None));
    }

    #[test]
    fn an_accepted_packet_restarts_the_time_limit() {
        let cancel = CancelToken::default();
        WORK_LIMIT.with(|cell| cell.set(Duration::from_secs(10)));
        VIRTUAL_CLOCK.with(|clock| clock.set(Some(Duration::ZERO)));
        let mut budget = WorkBudget::new();
        submit_packet(
            |_| {
                // The send blocks for 11 s, then accepts.
                VIRTUAL_CLOCK.with(|clock| {
                    clock.set(clock.get().map(|now| now + Duration::from_secs(11)));
                });
                Ok(true)
            },
            &mut budget,
            &cancel,
        )
        .unwrap();
        budget
            .step(&cancel)
            .expect("the accepted packet was a step forward");
        VIRTUAL_CLOCK.with(|clock| clock.set(None));
    }

    #[test]
    fn clean_timestamp_gaps_leave_concealment_allowed() {
        let mut recovery = Recovery::new((1, 48_000));
        recovery.policy = DecodePolicy::Tolerant;
        for gap in 0..i64::try_from(MAX_AUDIO_RECORDS).expect("small") {
            recovery.timestamp_gap(gap * 10, gap * 10 + 5, 48_000);
        }
        assert!(
            recovery
                .audio_gap(20_000, 20_100, 48_000, "corrupt input")
                .is_ok(),
            "concealment after {MAX_AUDIO_RECORDS} clean timestamp gaps"
        );
    }

    #[test]
    fn concealed_damage_past_the_record_budget_fails() {
        let mut recovery = Recovery::new((1, 48_000));
        recovery.policy = DecodePolicy::Tolerant;
        for gap in 0..i64::try_from(MAX_AUDIO_RECORDS).expect("small") {
            recovery
                .audio_gap(gap * 10, gap * 10 + 5, 48_000, "corrupt input")
                .expect("within the budget");
        }
        assert!(
            recovery
                .audio_gap(20_000, 20_100, 48_000, "corrupt input")
                .is_err()
        );
    }
}
