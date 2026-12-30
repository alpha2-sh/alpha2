//! Project audio for a real-time preview: a thread mixes ahead into a ring that the output
//! callback drains, and the samples the device took drive the preview's clock.
//!
//! The callback only copies from the ring, so it never allocates or waits; when the mix falls
//! behind it plays silence and counts the shortfall. Before rendering a block the mix thread makes
//! ready the audio it reads, so sources are decoded in windows as the mix reaches them. A new
//! project whose effects must settle first settles on another thread while the old one plays on.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alpha2_audio::{ProcessCtx, SettlingHorizon, TransportState};
use alpha2_engine::{AudioCheckpoint, AudioRenderer, EngineProject, NodeLevels};
use alpha2_media::{AudioBlock, CancelToken};

use crate::project_audio::{
    ProjectAudioError, ProjectAudioSources, search_project_audio, settle_project_audio,
};
use alpha2_host_media::{CpalHostError, CpalOutputHost, RealtimeAudioSource};

mod run;
mod warmup;

use run::MixRun;
use warmup::{LoopStart, Place, SecondMix};

/// Stereo frames the ring holds: a fifth of a second at 48 kHz, enough to ride out a busy mix
/// thread without delaying a seek much.
const RING_FRAMES: usize = 1 << 13;

/// Frames mixed at a time.
const MIX_BLOCK: usize = 1024;

const OUTPUT_SAYS_ITS_DELAY_WITHIN: Duration = Duration::from_millis(250);

/// The levels of one mixed block.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockLevels {
    /// The project sample the block starts at.
    pub start_sample: i64,
    /// How many samples the block holds.
    pub frames: usize,
    /// Every track and bus the mix runs, then the master, as [`AudioRenderer::levels`] gives them.
    pub nodes: Vec<NodeLevels>,
}

/// Why the mix failed last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixFailure {
    /// The renderer's or the sources' error.
    pub message: String,
    /// Failures in a row up to now; 0 once a later block mixed.
    pub consecutive: u32,
    /// Whether the mix gave up after 10 failures in a row.
    pub stopped: bool,
}

/// The ring between the mix thread and the output callback: interleaved stereo samples as bits,
/// with monotonic counts of frames written and read. A frame is written before the count that
/// covers it is released and read after it is acquired, so the samples need no ordering of their
/// own.
struct Ring {
    samples: Box<[AtomicU32]>,
    written: AtomicU64,
    read: AtomicU64,
    /// Frames below this count are dropped unread: a reposition discarded them.
    discard: AtomicU64,
    /// Frames the callback wanted and the ring did not have.
    short: AtomicU64,
}

impl Ring {
    fn new() -> Self {
        Self {
            samples: (0..RING_FRAMES * 2).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU64::new(0),
            read: AtomicU64::new(0),
            discard: AtomicU64::new(0),
            short: AtomicU64::new(0),
        }
    }

    fn put(&self, frame: u64, left: f32, right: f32) {
        let at = usize::try_from(frame % RING_FRAMES as u64).unwrap_or(0) * 2;
        self.samples[at].store(left.to_bits(), Ordering::Relaxed);
        self.samples[at + 1].store(right.to_bits(), Ordering::Relaxed);
    }

    fn free(&self) -> u64 {
        let read = self
            .read
            .load(Ordering::Acquire)
            .max(self.discard.load(Ordering::Acquire));
        RING_FRAMES as u64 - (self.written.load(Ordering::Acquire) - read)
    }

    fn get(&self, frame: u64) -> [f32; 2] {
        let at = usize::try_from(frame % RING_FRAMES as u64).unwrap_or(0) * 2;
        [
            f32::from_bits(self.samples[at].load(Ordering::Relaxed)),
            f32::from_bits(self.samples[at + 1].load(Ordering::Relaxed)),
        ]
    }
}

/// Plays the ring.
struct RingSource(Arc<Ring>);

impl RealtimeAudioSource for RingSource {
    fn render(&mut self, _ctx: &ProcessCtx, [left, right]: [&mut [f32]; 2]) {
        let ring = &self.0;
        let frames = left.len();
        let read = ring
            .read
            .load(Ordering::Acquire)
            .max(ring.discard.load(Ordering::Acquire));
        let available = ring.written.load(Ordering::Acquire) - read;
        let taken = usize::try_from(available).unwrap_or(usize::MAX).min(frames);
        for index in 0..taken {
            [left[index], right[index]] = ring.get(read + index as u64);
        }
        left[taken..].fill(0.0);
        right[taken..].fill(0.0);
        ring.read.store(read + taken as u64, Ordering::Release);
        if taken < frames {
            ring.short
                .fetch_add((frames - taken) as u64, Ordering::Relaxed);
        }
    }
}

/// A project's mix ahead of the output: each block makes ready what it reads, then renders.
pub struct Mixer<S> {
    snapshot: Arc<EngineProject>,
    renderer: AudioRenderer,
    sources: S,
    levels: bool,
    mixed_to: Option<i64>,
    loops_from: Option<i64>,
    loop_start: Option<AudioCheckpoint>,
    loop_start_is_of_an_older_project: bool,
    followed: bool,
}

fn live_renderer(snapshot: &EngineProject) -> Result<AudioRenderer, String> {
    let mut renderer =
        AudioRenderer::new(snapshot, 2, MIX_BLOCK).map_err(|error| error.to_string())?;
    renderer.set_settling_horizon(SettlingHorizon::Live);
    Ok(renderer)
}

impl<S: ProjectAudioSources> Mixer<S> {
    /// A stereo mix of `snapshot` reading `sources`.
    ///
    /// # Errors
    /// The renderer's refusal of the project.
    pub fn new(snapshot: impl Into<Arc<EngineProject>>, sources: S) -> Result<Self, String> {
        let snapshot = snapshot.into();
        let renderer = live_renderer(&snapshot)?;
        Ok(Self {
            snapshot,
            renderer,
            sources,
            levels: false,
            mixed_to: None,
            loops_from: None,
            loop_start: None,
            loop_start_is_of_an_older_project: false,
            followed: false,
        })
    }

    /// Measures the levels of each block from the next on, or stops.
    pub fn set_levels(&mut self, enabled: bool) {
        self.levels = enabled;
        self.renderer.set_levels(enabled);
    }

    /// The levels of the last block, empty while levels are off.
    #[must_use]
    pub fn levels(&self) -> &[NodeLevels] {
        self.renderer.levels()
    }

    /// Mixes `snapshot` from the next block on, its sources the ones `rebind` leaves. A project
    /// with the same audio graph keeps the mix's state ([`AudioRenderer::follow`]).
    ///
    /// # Errors
    /// The renderer's refusal of the project; the mix is then unchanged.
    pub fn replace(
        &mut self,
        snapshot: impl Into<Arc<EngineProject>>,
        rebind: impl FnOnce(&mut S),
    ) -> Result<(), String> {
        let snapshot = snapshot.into();
        if self.renderer.follow(&snapshot) {
            self.loop_start_is_of_an_older_project = true;
            self.followed = true;
        } else {
            let mut renderer = live_renderer(&snapshot)?;
            renderer.set_levels(self.levels);
            self.renderer = renderer;
            self.mixed_to = None;
            self.loop_start = None;
        }
        self.snapshot = snapshot;
        rebind(&mut self.sources);
        Ok(())
    }

    fn follow(&mut self, replacement: &Replacement<S>) -> bool {
        let follows = self.renderer.follow(&replacement.snapshot);
        if follows {
            self.loop_start_is_of_an_older_project = true;
            self.followed = true;
            self.snapshot = Arc::clone(&replacement.snapshot);
            replacement.rebind(&mut self.sources);
        }
        follows
    }

    fn settle(&mut self, at: i64, cancel: &CancelToken) -> Result<(), String> {
        settle_project_audio(
            &mut self.renderer,
            &self.snapshot,
            &mut self.sources,
            at,
            cancel,
            || Ok::<_, ProjectAudioError>(()),
        )
        .map(drop)
        .map_err(message_of)
    }

    fn search(&mut self, at: i64, cancel: &CancelToken) -> Result<(), String> {
        search_project_audio(
            &mut self.renderer,
            &self.snapshot,
            &mut self.sources,
            at,
            cancel,
        )
        .map(drop)
        .map_err(message_of)
    }

    fn settle_unless_mixed_to(&mut self, at: i64, cancel: &CancelToken) -> Result<(), String> {
        let followed = std::mem::take(&mut self.followed);
        if self.mixed_to == Some(at) {
            return if followed {
                self.search(at, cancel)
            } else {
                Ok(())
            };
        }
        self.mixed_to = None;
        let kept = self.loop_start.as_ref().filter(|kept| kept.sample() == at);
        if kept.is_some_and(|kept| self.renderer.restore(kept)) {
            self.search(at, cancel)?;
        } else {
            self.settle(at, cancel)?;
            if self.loops_from == Some(at) {
                let settled = self.renderer.checkpoint();
                self.keep_loop_start(settled);
            }
        }
        self.mixed_to = Some(at);
        Ok(())
    }

    /// Mixes a range that starts at project sample `start` over and over, or straight on: the
    /// effects settled at the start of a loop are kept for each return to it.
    pub fn set_loop_start(&mut self, start: Option<i64>) {
        if self.loops_from != start {
            self.loops_from = start;
            self.loop_start = None;
        }
    }

    fn keep_loop_start(&mut self, settled: Option<AudioCheckpoint>) {
        self.loop_start = settled;
        self.loop_start_is_of_an_older_project = false;
    }

    fn loop_start_to_settle(&self) -> Option<i64> {
        let start = self.loops_from?;
        let kept = self.loop_start.is_some() && !self.loop_start_is_of_an_older_project;
        let reaches_back = self.renderer.required_lookahead_samples() > 0
            || (start > 0 && self.renderer.required_history_samples() > 0);
        (!kept && reaches_back).then_some(start)
    }

    /// The mix of `frames` frames, at most 1,024, from project sample `at`. A block that does not
    /// start where the last one ended settles the effects first, one block of history at a time.
    ///
    /// # Errors
    /// What making the sources ready or rendering met, or a cancel by `cancel`.
    pub fn block(
        &mut self,
        at: i64,
        frames: usize,
        cancel: &CancelToken,
    ) -> Result<AudioBlock, String> {
        let frames = frames.min(MIX_BLOCK);
        self.settle_unless_mixed_to(at, cancel)?;
        self.mixed_to = None;
        let needs = self
            .renderer
            .audio_needs(&self.snapshot, at, frames)
            .map_err(|error| error.to_string())?;
        self.sources
            .prepare(&needs, cancel)
            .map_err(|error| error.to_string())?;
        let status = self
            .renderer
            .render(
                &self.snapshot,
                at,
                frames,
                &self.sources,
                TransportState::Playing,
            )
            .map_err(|error| error.to_string())?;
        self.mixed_to = i64::try_from(frames).ok().map(|frames| at + frames);
        Ok(self.renderer.block(&status))
    }
}

fn message_of(error: ProjectAudioError) -> String {
    match error {
        ProjectAudioError::Engine(error) => error.to_string(),
        ProjectAudioError::Sources(error) => error.to_string(),
        error => error.to_string(),
    }
}

type Rebind<S> = Arc<dyn Fn(&mut S) + Send + Sync>;

struct Replacement<S> {
    snapshot: Arc<EngineProject>,
    rebinds: Vec<Rebind<S>>,
}

impl<S> Clone for Replacement<S> {
    fn clone(&self) -> Self {
        Self {
            snapshot: Arc::clone(&self.snapshot),
            rebinds: self.rebinds.clone(),
        }
    }
}

impl<S> Replacement<S> {
    fn queue(self, untaken: &mut Option<Self>) {
        match untaken {
            Some(untaken) => {
                untaken.snapshot = self.snapshot;
                untaken.rebinds.extend(self.rebinds);
            }
            None => *untaken = Some(self),
        }
    }

    fn rebind(&self, sources: &mut S) {
        for rebind in &self.rebinds {
            rebind(sources);
        }
    }
}

struct ReplacementError {
    message: String,
    taken: bool,
}

/// Where the mix thread mixes, set by the player's thread.
struct Control<S> {
    /// The project sample the next block starts at.
    next: i64,
    /// Bumped by every reposition; a block of an older one is dropped.
    generation: u64,
    running: bool,
    /// Stops the current reposition's source preparation.
    cancel: CancelToken,
    ended: bool,
    replacement: Option<Replacement<S>>,
    second: SecondMix<S>,
    loop_start: Option<LoopStart>,
    replacement_error: Option<ReplacementError>,
    looped: Option<(i64, i64)>,
    levels: Option<bool>,
    measured: VecDeque<(u64, BlockLevels)>,
}

impl<S> Control<S> {
    fn place(&self, ring: &Ring) -> Place {
        Place {
            ring_frame: ring.written.load(Ordering::Acquire),
            sample: self.next,
            looped: self.looped,
        }
    }

    fn refuse_replacement(&mut self, error: &str) {
        let message = format!("the new project's audio does not mix: {error}");
        if self
            .replacement_error
            .as_ref()
            .is_none_or(|last| last.message != message)
        {
            self.replacement_error = Some(ReplacementError {
                message,
                taken: false,
            });
        }
    }

    fn forget_replacement_error(&mut self) {
        self.replacement_error = None;
    }

    fn forget_taken_replacement_error(&mut self) {
        self.replacement_error.take_if(|error| error.taken);
    }

    fn take_replacement_error(&mut self) -> Option<String> {
        let error = self
            .replacement_error
            .as_mut()
            .filter(|error| !error.taken)?;
        error.taken = true;
        Some(error.message.clone())
    }
}

struct MixThread<S> {
    ring: Arc<Ring>,
    control: Arc<(Mutex<Control<S>>, Condvar)>,
    failure: Arc<Mutex<Option<MixFailure>>>,
    thread: Option<JoinHandle<()>>,
}

impl<S: ProjectAudioSources + Send + 'static> MixThread<S> {
    fn spawn(
        ring: Arc<Ring>,
        mixer: Mixer<S>,
        start_sample: i64,
        looped: Option<(i64, i64)>,
    ) -> std::io::Result<Self> {
        let control = Arc::new((
            Mutex::new(Control {
                next: start_sample,
                generation: 0,
                running: true,
                cancel: CancelToken::default(),
                ended: false,
                replacement: None,
                second: SecondMix::Absent,
                loop_start: None,
                replacement_error: None,
                looped,
                levels: None,
                measured: VecDeque::new(),
            }),
            Condvar::new(),
        ));
        let failure = Arc::new(Mutex::new(None));
        let (mixer_ring, mixer_control, mixer_failure) = (
            Arc::clone(&ring),
            Arc::clone(&control),
            Arc::clone(&failure),
        );
        let thread = std::thread::Builder::new()
            .name("alpha2-preview-audio".into())
            .spawn(move || {
                let run = MixRun::new(mixer, mixer_ring, mixer_control, Arc::clone(&mixer_failure));
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run.run()));
                if let Err(payload) = ran {
                    *lock(&mixer_failure) = Some(MixFailure {
                        message: format!(
                            "the mix thread panicked: {}",
                            alpha2_host_media::panic_text(&*payload)
                        ),
                        consecutive: 0,
                        stopped: true,
                    });
                }
            })?;
        Ok(Self {
            ring,
            control,
            failure,
            thread: Some(thread),
        })
    }

    fn pause(&self) {
        let (control, changed) = &*self.control;
        let mut control = lock(control);
        control.running = false;
        control.cancel.cancel();
        control.second.cancel();
        changed.notify_all();
    }

    fn reposition(&self, sample: i64) -> u64 {
        let (control, changed) = &*self.control;
        let mut control = lock(control);
        control.cancel.cancel();
        control.cancel = CancelToken::default();
        control.second.cancel();
        control.generation += 1;
        control.next = sample;
        control.running = true;
        let written = self.ring.written.load(Ordering::Acquire);
        self.ring.discard.store(written, Ordering::Release);
        control.measured.clear();
        changed.notify_all();
        written
    }

    fn replace(
        &self,
        snapshot: impl Into<Arc<EngineProject>>,
        rebind: impl Fn(&mut S) + Send + Sync + 'static,
    ) {
        let replacement = Replacement {
            snapshot: snapshot.into(),
            rebinds: vec![Arc::new(rebind) as Rebind<S>],
        };
        let (control, changed) = &*self.control;
        replacement.queue(&mut lock(control).replacement);
        changed.notify_all();
    }

    fn set_loop(&self, looped: Option<(i64, i64)>) {
        lock(&self.control.0).looped = looped.filter(|(start, end)| start < end);
    }

    fn set_levels(&self, enabled: bool) {
        let mut control = lock(&self.control.0);
        control.levels = Some(enabled);
        if !enabled {
            control.measured.clear();
        }
    }

    fn levels_before(&self, frame: u64) -> Vec<BlockLevels> {
        let mut control = lock(&self.control.0);
        let reached = control
            .measured
            .iter()
            .take_while(|(at, _)| *at <= frame)
            .count();
        control
            .measured
            .drain(..reached)
            .map(|(_, levels)| levels)
            .collect()
    }
}

impl<S> Drop for MixThread<S> {
    fn drop(&mut self) {
        {
            let (control, changed) = &*self.control;
            let mut control = lock(control);
            control.ended = true;
            control.cancel.cancel();
            control.second.cancel();
            changed.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A project's audio on the default output, one stream for the preview's life: paused,
/// repositioned and given a new project in place.
pub struct PreviewAudio<S> {
    mix: MixThread<S>,
    host: CpalOutputHost,
    looped: Option<(i64, i64)>,
    start_sample: i64,
    origin: u64,
    offset_ms: i32,
}

impl<S> std::fmt::Debug for PreviewAudio<S> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PreviewAudio")
            .field("start_sample", &self.start_sample)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S: ProjectAudioSources + Send + 'static> PreviewAudio<S> {
    /// Starts `snapshot`'s mix of `sources` at project sample `start_sample` on the default
    /// output, with `looped` and `levels` as [`Self::set_loop`] and [`Self::set_levels`] take them.
    ///
    /// # Errors
    /// No output device, none at the project rate, or a platform without audio output for this
    /// process (Android before the app hands over its context).
    pub fn start(
        snapshot: impl Into<Arc<EngineProject>>,
        sources: S,
        start_sample: i64,
        looped: Option<(i64, i64)>,
        levels: bool,
    ) -> Result<Self, CpalHostError> {
        let snapshot = snapshot.into();
        let rate = snapshot.project().settings.sample_rate;
        let ring = Arc::new(Ring::new());
        let host = open_output(RingSource(Arc::clone(&ring)), rate)?;
        let mut mixer = Mixer::new(snapshot, sources).map_err(CpalHostError::Device)?;
        mixer.set_levels(levels);
        let looped = looped.filter(|(start, end)| start < end);
        let mix = MixThread::spawn(ring, mixer, start_sample, looped)
            .map_err(|error| CpalHostError::Device(error.to_string()))?;
        let audio = Self {
            mix,
            host,
            looped,
            start_sample,
            origin: 0,
            offset_ms: 0,
        };
        audio.begin()?;
        Ok(audio)
    }

    /// Plays once the first blocks are in, so playback does not open on silence.
    fn begin(&self) -> Result<(), CpalHostError> {
        let until = Instant::now() + Duration::from_millis(200);
        let wanted = self.origin + (MIX_BLOCK * 2) as u64;
        while self.mix.ring.written.load(Ordering::Acquire) < wanted
            && self.stopped().is_none()
            && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.host.play()
    }

    /// Stops the output and the mix where they are; [`Self::reposition`] plays again.
    ///
    /// # Errors
    /// The device error cpal reports.
    pub fn pause(&mut self) -> Result<(), CpalHostError> {
        self.mix.pause();
        self.host.pause()
    }

    /// Plays from project sample `sample`: the mix stops at its block boundary, the ring's
    /// unplayed frames are dropped, and the mix starts again there.
    ///
    /// # Errors
    /// The device error cpal reports.
    pub fn reposition(&mut self, sample: i64) -> Result<(), CpalHostError> {
        self.origin = self.mix.reposition(sample);
        self.start_sample = sample;
        self.begin()
    }

    /// Mixes `snapshot` from the next block on, with the sources `rebind` leaves of the current
    /// ones; `snapshot` must have the sample rate the output opened at.
    ///
    /// While playing, a project with another audio graph ([`AudioRenderer::follow`]) is heard once
    /// a second mix, over sources [`ProjectAudioSources::fork`] opens again, has settled its
    /// effects; the current project plays on until then and stays when that mix fails
    /// ([`Self::take_replacement_error`]). `rebind` runs on the sources of each mix. A pause or
    /// [`Self::reposition`] takes the newest project over at once.
    pub fn replace(
        &self,
        snapshot: impl Into<Arc<EngineProject>>,
        rebind: impl Fn(&mut S) + Send + Sync + 'static,
    ) {
        self.mix.replace(snapshot, rebind);
    }

    /// Mixes the project samples `start..end` over and over, without a gap, from the next
    /// [`Self::reposition`] on, which must be within them; `None` mixes straight on again.
    pub fn set_loop(&mut self, looped: Option<(i64, i64)>) {
        self.looped = looped.filter(|(start, end)| start < end);
        self.mix.set_loop(self.looped);
    }

    /// Counts the sound as heard `ms` milliseconds later than the system says (earlier when
    /// negative), for a delay it does not report, such as a wireless headset's.
    pub fn set_offset(&mut self, ms: i32) {
        self.offset_ms = ms;
    }

    /// The project sample the listener hears now: [`Self::heard_run_sample`], not before where
    /// playing started, and taken round the loop if one is set.
    #[must_use]
    pub fn heard_sample(&self) -> i64 {
        looped_sample(self.heard_run_sample().max(self.start_sample), self.looped)
    }

    /// What the listener hears now if the loop did not wrap: [`Self::taken_run_sample`] less the
    /// output's delay. Until the first sample is heard it is before where playing started.
    #[must_use]
    pub fn heard_run_sample(&self) -> i64 {
        self.taken_run_sample() - self.behind_taken()
    }

    /// The sample the device takes next if the loop did not wrap. It only grows while playing.
    #[must_use]
    pub fn taken_run_sample(&self) -> i64 {
        self.start_sample + self.taken()
    }

    fn taken(&self) -> i64 {
        let read = self.mix.ring.read.load(Ordering::Acquire);
        i64::try_from(read.saturating_sub(self.origin)).unwrap_or(i64::MAX)
    }

    fn behind_taken(&self) -> i64 {
        let rate = self.host.sample_rate();
        let output = match self.host.output_delay() {
            Some(delay) => samples_in(delay, rate),
            None if self.taken() < samples_in(OUTPUT_SAYS_ITS_DELAY_WITHIN, rate) => self.taken(),
            None => 0,
        };
        let offset = i64::from(self.offset_ms) * i64::from(rate) / 1_000;
        output + i64::from(self.host.latency_samples()) + offset
    }

    /// Whether the ring holds mixed samples the device has not taken.
    #[must_use]
    pub fn buffered(&self) -> bool {
        let ring = &self.mix.ring;
        let read = ring
            .read
            .load(Ordering::Acquire)
            .max(ring.discard.load(Ordering::Acquire));
        ring.written.load(Ordering::Acquire) > read
    }

    /// Output frames that played silent because the mix fell behind, plus stream errors.
    #[must_use]
    pub fn shortfall(&self) -> u64 {
        self.mix.ring.short.load(Ordering::Relaxed) + self.host.underruns()
    }

    /// The last error the output stream reported, `None` while it reported none.
    #[must_use]
    pub fn stream_error(&self) -> Option<String> {
        self.host.stream_error()
    }

    /// Why the newest project handed over does not mix, while the one before it plays on. Each
    /// failure is returned once, and not again when an update with the same audio graph fails
    /// alike.
    #[must_use]
    pub fn take_replacement_error(&self) -> Option<String> {
        lock(&self.mix.control.0).take_replacement_error()
    }

    /// The playing mix's last failure, `None` while every block mixed.
    #[must_use]
    pub fn last_error(&self) -> Option<MixFailure> {
        lock(&self.mix.failure).clone()
    }

    /// The failure the mix gave up on, `None` while it goes on. A mix that gave up stays silent
    /// at every place.
    #[must_use]
    pub fn stopped(&self) -> Option<MixFailure> {
        self.last_error().filter(|failure| failure.stopped)
    }

    /// Ends the output as a device that went away does; see [`CpalOutputHost::lose_output`].
    #[cfg(feature = "test-hooks")]
    pub fn lose_output(&self, disconnected: bool) {
        self.host.lose_output(disconnected);
    }

    /// Measures the levels of every track, bus and the master in each block mixed from now on,
    /// or stops and drops the levels not handed out.
    pub fn set_levels(&self, enabled: bool) {
        self.mix.set_levels(enabled);
    }

    /// The levels of the blocks whose first sample the listener hears now or heard, oldest first,
    /// each handed out once. A reposition drops the levels of what was mixed and not played.
    #[must_use]
    pub fn levels_heard(&self) -> Vec<BlockLevels> {
        let read = self.mix.ring.read.load(Ordering::Acquire);
        self.mix
            .levels_before(read.saturating_add_signed(-self.behind_taken()))
    }
}

fn samples_in(time: Duration, sample_rate: u32) -> i64 {
    let samples = time.as_micros() * u128::from(sample_rate) / 1_000_000;
    i64::try_from(samples).unwrap_or(i64::MAX)
}

/// Where `sample`, counted on as if `looped` did not wrap, falls within the loop.
#[must_use]
pub fn looped_sample(sample: i64, looped: Option<(i64, i64)>) -> i64 {
    match looped {
        Some((start, end)) if sample >= end && start < end => {
            start + (sample - start).rem_euclid(end - start)
        }
        _ => sample,
    }
}

/// Opens the default output playing `source` at `rate`.
#[cfg(not(target_os = "android"))]
fn open_output(source: RingSource, rate: u32) -> Result<CpalOutputHost, CpalHostError> {
    CpalOutputHost::open(source, rate, MIX_BLOCK)
}

/// Opens the default output playing `source` at `rate`.
///
/// cpal panics on Android before the app hands its context to `ndk_context`, which offers no way
/// to ask first; that panic is an output that cannot open, reported with its message.
#[cfg(target_os = "android")]
fn open_output(source: RingSource, rate: u32) -> Result<CpalOutputHost, CpalHostError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        CpalOutputHost::open(source, rate, MIX_BLOCK)
    }))
    .unwrap_or_else(|payload| {
        Err(CpalHostError::Device(format!(
            "this process has no audio output: {}",
            alpha2_host_media::panic_text(&*payload)
        )))
    })
}

#[cfg(test)]
#[path = "preview_audio_tests.rs"]
mod tests;
