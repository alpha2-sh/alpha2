//! Real-time preview of a project on a window, decoded, rendered and presented on a library thread.
//!
//! Most calls return at once and run on that thread in order; [`Player::detach_window`] and
//! [`Player::end`] wait for the preview thread to release the window or stop. A seek or resize
//! that a later one of its kind replaces before the thread reaches it is skipped. Nothing is drawn
//! without an attached window or while the session is paused for the background. A window, resize,
//! seek or update sent while paused takes effect, with one frame drawn, when the session resumes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{
    self, Receiver, RecvError, RecvTimeoutError, Sender, SyncSender, TryRecvError,
};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use alpha2_engine::{
    EngineProject, FramesWithText, Heard, PlaybackClock, PlaybackPolicy, Player as FramePlayer,
    QualityProfile, StalePresentations, TextTextures,
};
use alpha2_host_media::audio_stream::AudioBackends;
use alpha2_host_media::audio_stream::AudioStream;
use alpha2_host_media::video_stream::{DecodePreference, VideoBackends};
use alpha2_host_pipeline::audio_windows::WindowedAudioSources;
use alpha2_host_pipeline::cursor::{CursorReads, DecodeCursorKey};
use alpha2_host_pipeline::export::{
    BoxedOpener, ExportError, ExportRenderer, FrameBudget, SharedOpener, SourceFrameCache,
    StreamSources,
};
use alpha2_host_pipeline::preview_audio::{PreviewAudio, looped_sample};
use alpha2_host_pipeline::providers::{ProviderMedia, is_drawn_at_its_stored_size};
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::{Project, ProjectParts, ProviderSource, ValidProject};
use alpha2_os::FileStamp;
use alpha2_render::{EffectId, RenderedTexture, Renderer, SurfacePresenter};
use alpha2_time::{FrameRate, MediaTime};

use crate::effects::{EffectSet, RuntimeEffects};
use crate::error::Alpha2Error;
use crate::player_events::{AudioLevels, Notifier, PlayerEvent, PlayerEventReader, PlayerListener};
use crate::project_update::{ProjectPart, load_parts, load_text};
use crate::session::{Alpha2, LoadedFont, PauseGate};
use crate::surface::NativeWindow;
use crate::zero_copy::{DeviceRequest, GpuFrames};

/// How [`Player::last_error`] begins when the GPU refuses the attached window.
pub(crate) const PRESENT_REFUSED: &str = "the GPU cannot present to this window";

pub(crate) const WITHOUT_SOUND: &str = "the preview plays without sound";

/// How often a preview held in the background with a frame to draw checks for the app's return.
const PAUSED_POLL: Duration = Duration::from_millis(50);
const IDLE_SETTLE: Duration = Duration::from_millis(200);
const FIRST_REOPEN: Duration = Duration::from_millis(100);
const LONGEST_REOPEN: Duration = Duration::from_secs(8);

// Below Android's 5 s main-thread ANR limit during SurfaceHolder.surfaceDestroyed.
const DETACH_WAIT: Duration = Duration::from_secs(4);

pub(crate) const AUDIO_STALL: Duration = Duration::from_millis(500);

const MOST_AUDIO_OFFSET_MS: i32 = 2_000;

/// Most bytes of decoded audio a preview's mix holds at once.
const PREVIEW_AUDIO_BYTES: u64 = 64 << 20;

/// Most bytes of decoded source frames a preview keeps.
const PREVIEW_FRAME_BYTES: u64 = 256 << 20;

/// Bytes the open extension sources of a preview may hold.
const PREVIEW_PROVIDER_BYTES: u64 = 256 << 20;

/// What [`Player::new`] previews.
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct PlayerRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox, by source ID.
    pub assets: HashMap<String, String>,
    /// Each image sequence's frame files, by source ID; an empty path where it has a gap.
    pub frames: HashMap<String, Vec<String>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and locator.
    pub resources: HashMap<String, HashMap<String, String>>,
    /// Most shutter samples the preview averages a clip or transform node marked `motion_blur`
    /// from, rounded down to a power of two: 8 when absent, none of them blurred below 2, as many
    /// as the project's shutter allows at 64. More than 64 is refused.
    #[uniffi(default = None)]
    pub shutter_samples: Option<u32>,
    /// The runtime WGSL effects the project's clips name, as
    /// [`crate::StillsRequest::effects_json`]. A definition that does not compile fails the frames
    /// that draw it.
    #[uniffi(default = None)]
    pub effects_json: Option<String>,
    /// The size the preview renders at relative to the project's, in `(0, 8]`: 0.5 when absent.
    /// An update without one keeps the scale in use; [`Player::set_preview_scale`] changes it too.
    #[uniffi(default = None)]
    pub preview_scale: Option<f32>,
    /// Effect resource files in the app's sandbox, by resource ID.
    #[uniffi(default)]
    pub effect_assets: HashMap<String, String>,
}

/// How [`Player::play_with`] plays.
#[derive(Clone, Copy, Debug, PartialEq, uniffi::Record)]
pub struct PlayOptions {
    /// Where the range starts: playing forwards starts here and a loop starts here again;
    /// playing backwards starts on the range's last frame. When unset, playing starts at the
    /// position and a loop starts again at tick 0.
    #[uniffi(default = None)]
    pub start_ticks: Option<i64>,
    /// The tick playing stops before and a loop wraps at; when unset, the end of what the
    /// timeline shows.
    #[uniffi(default = None)]
    pub end_ticks: Option<i64>,
    /// Play the range again from its start (from its end, backwards) instead of ending.
    #[uniffi(default = false)]
    pub looping: bool,
    /// Timeline seconds per second: 1 plays at the project's rate, 0.5 at half, -1 backwards.
    /// Only 1 plays the sound; every other rate is silent.
    #[uniffi(default = 1.0)]
    pub rate: f64,
}

impl Default for PlayOptions {
    fn default() -> Self {
        Self {
            start_ticks: None,
            end_ticks: None,
            looping: false,
            rate: 1.0,
        }
    }
}

impl PlayOptions {
    fn check(&self, content_end: i64) -> Result<(), Alpha2Error> {
        if !self.rate.is_finite() || self.rate == 0.0 {
            return Err(Alpha2Error::invalid(format!(
                "the play rate must be a finite number other than 0, not {}",
                self.rate
            )));
        }
        let (start, end) = (
            self.start_ticks.unwrap_or(0),
            self.end_ticks.unwrap_or(content_end),
        );
        if start < 0 || end > content_end || start >= end {
            return Err(Alpha2Error::invalid(format!(
                "the play range {start}..{end} is not a range within the timeline's \
                 0..{content_end}"
            )));
        }
        Ok(())
    }

    fn range(&self, content_end: MediaTime, rate: FrameRate) -> (MediaTime, MediaTime) {
        let end = self
            .end_ticks
            .map_or(content_end, MediaTime::from_ticks)
            .min(content_end);
        let start = MediaTime::from_ticks(self.start_ticks.unwrap_or(0))
            .min(last_frame(rate, end))
            .max(MediaTime::ZERO);
        (start, end)
    }

    fn forward(&self) -> bool {
        self.rate > 0.0
    }

    fn audible(&self) -> bool {
        PlaybackPolicy::DropVideoKeepAudio.audible(self.rate)
    }
}

fn preview_quality(request: &PlayerRequest, in_use: Option<f32>) -> QualityProfile {
    let preview = QualityProfile::preview();
    let scale = request
        .preview_scale
        .or(in_use)
        .unwrap_or(preview.resolution_scale);
    let preview = preview.with_resolution_scale(scale);
    match request.shutter_samples {
        Some(samples) => preview.with_shutter_samples(Some(samples)),
        None => preview,
    }
}

enum Command {
    Attach {
        window: NativeWindow,
        width: u32,
        height: u32,
    },
    Detach {
        ack: SyncSender<()>,
        generation: u64,
        seek: Option<i64>,
    },
    Resize {
        width: u32,
        height: u32,
    },
    Seek {
        ticks: i64,
        number: u64,
    },
    Update(Box<Showing>, u64),
    Play(PlayOptions),
    Pause,
    AudioLevels(bool),
    AudioOffset(i32),
    PreviewScale(f32),
}

fn check_scale(scale: f32) -> Result<(), Alpha2Error> {
    QualityProfile::preview()
        .with_resolution_scale(scale)
        .validate()
        .map_err(|_| {
            Alpha2Error::invalid(format!(
                "the preview scale {scale} is not in (0, {}]",
                QualityProfile::MAX_RESOLUTION_SCALE
            ))
        })
}

fn coalesce(commands: Vec<Command>) -> Vec<Command> {
    let last = |kind: fn(&Command) -> bool| commands.iter().rposition(kind);
    let last_detach = last(|command| matches!(command, Command::Detach { .. }));
    let pre_detach_seek = last_detach.and_then(|detach| {
        commands[..detach]
            .iter()
            .rev()
            .find_map(|command| match command {
                Command::Seek { ticks, .. }
                | Command::Detach {
                    seek: Some(ticks), ..
                } => Some(*ticks),
                _ => None,
            })
    });
    let last_seek = last(|command| matches!(command, Command::Seek { .. }));
    let last_resize = last(|command| matches!(command, Command::Resize { .. }));
    let last_update = last(|command| matches!(command, Command::Update(..)));
    let last_levels = last(|command| matches!(command, Command::AudioLevels(..)));
    let last_offset = last(|command| matches!(command, Command::AudioOffset(..)));
    let last_scale = last(|command| matches!(command, Command::PreviewScale(..)));
    let first_update = commands
        .iter()
        .position(|command| matches!(command, Command::Update(..)));
    let mut before_first_update = 0;
    let mut kept = commands
        .into_iter()
        .enumerate()
        .filter(|(index, command)| {
            if last_detach.is_some_and(|detach| *index < detach)
                && matches!(
                    command,
                    Command::Attach { .. }
                        | Command::Resize { .. }
                        | Command::Seek { .. }
                        | Command::Play(_)
                )
            {
                return false;
            }
            let keeps = match command {
                Command::Seek { .. } => Some(*index) == last_seek,
                Command::Resize { .. } => Some(*index) == last_resize,
                Command::Update(..) => Some(*index) == last_update,
                Command::AudioLevels(..) => Some(*index) == last_levels,
                Command::AudioOffset(..) => Some(*index) == last_offset,
                Command::PreviewScale(..) => Some(*index) == last_scale,
                _ => true,
            };
            if keeps && first_update.is_some_and(|update| *index < update) {
                before_first_update += 1;
            }
            keeps
        })
        .map(|(index, command)| match command {
            Command::Detach {
                ack,
                generation,
                seek,
            } if Some(index) == last_detach => Command::Detach {
                ack,
                generation,
                seek: seek.or(pre_detach_seek),
            },
            other => other,
        })
        .collect::<Vec<_>>();
    update_before_what_was_asked_of_it(&mut kept, before_first_update);
    kept
}

fn update_before_what_was_asked_of_it(commands: &mut [Command], first_place: usize) {
    let Some(place) = commands
        .iter()
        .position(|command| matches!(command, Command::Update(..)))
    else {
        return;
    };
    let is_asked_of_a_project = |command: &Command| {
        matches!(
            command,
            Command::Seek { .. } | Command::Play(_) | Command::Detach { seek: Some(_), .. }
        )
    };
    if !commands[first_place..place]
        .iter()
        .any(is_asked_of_a_project)
    {
        return;
    }
    commands[first_place..=place].rotate_right(1);
    if let [Command::Update(_, newest), passed @ ..] = &mut commands[first_place..=place] {
        for command in passed {
            if let Command::Seek { number, .. } = command {
                std::mem::swap(number, newest);
            }
        }
    }
}

#[cfg(test)]
struct TestSurface {
    dropped: Arc<AtomicBool>,
    delay_before_drop: Duration,
    release: Option<Arc<(Mutex<bool>, Condvar)>>,
}

#[cfg(test)]
impl Drop for TestSurface {
    fn drop(&mut self) {
        if let Some(gate) = &self.release {
            let (lock, cvar) = &**gate;
            let mut released = lock.lock().expect("release gate");
            while !*released {
                released = cvar.wait(released).expect("release gate");
            }
        }
        if !self.delay_before_drop.is_zero() {
            std::thread::sleep(self.delay_before_drop);
        }
        self.dropped.store(true, Ordering::Release);
    }
}

/// What the preview thread reports back, and the tokens that stop its work.
#[derive(Default)]
struct Shared {
    position: AtomicI64,
    playing: AtomicBool,
    sounding: AtomicBool,
    presented: AtomicU64,
    dropped: AtomicU64,
    revision: AtomicU64,
    content_end: AtomicI64,
    #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
    shortfall: AtomicU64,
    #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
    rendered: Mutex<Option<(u32, u32)>>,
    #[cfg(all(test, target_os = "ios"))]
    lose_device: AtomicBool,
    #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
    lossy: crate::lossy::LossyDevices,
    error: Mutex<Option<String>>,
    events: Notifier,
    /// Set when the player ends: work stops at its next check and no further command runs.
    stop: CancelToken,
    detach: Mutex<Detach>,
    seeks: Mutex<Seeks>,
    exited: Mutex<bool>,
    exited_cv: Condvar,
    #[cfg(test)]
    test_surface: Mutex<Option<TestSurface>>,
    #[cfg(test)]
    effects_prepared: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct Detach {
    token: CancelToken,
    generation: u64,
}

impl Shared {
    fn detach(&self) -> std::sync::MutexGuard<'_, Detach> {
        self.detach.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seeks(&self) -> std::sync::MutexGuard<'_, Seeks> {
        self.seeks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn render_token(&self) -> CancelToken {
        let token = self.detach().token.clone();
        if self.stop.is_cancelled() {
            token.cancel();
        }
        token
    }

    fn cancel_for_detach(&self) -> u64 {
        let mut detach = self.detach();
        detach.token.cancel();
        detach.generation += 1;
        detach.generation
    }

    fn finish_detach(&self, generation: u64) {
        let mut detach = self.detach();
        if detach.generation == generation && !self.stop.is_cancelled() {
            detach.token = CancelToken::default();
        }
    }

    fn mark_exited(&self) {
        *self.exited.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.exited_cv.notify_all();
    }

    fn wait_exited(&self, timeout: Duration) -> bool {
        let exited = self.exited.lock().unwrap_or_else(PoisonError::into_inner);
        let (exited, _) = self
            .exited_cv
            .wait_timeout_while(exited, timeout, |done| !*done)
            .unwrap_or_else(PoisonError::into_inner);
        *exited
    }
}

type Reads = Vec<(DecodeCursorKey, MediaTime)>;

fn decode_reads(needs: &[alpha2_eval::FrameNeed]) -> Reads {
    needs
        .iter()
        .map(|need| {
            let cursor = alpha2_host_pipeline::cursor::decode_cursor_key(need);
            (cursor, need.media_time)
        })
        .collect()
}

fn time_of(reads: &Reads, cursor: &DecodeCursorKey) -> Option<MediaTime> {
    reads
        .iter()
        .find_map(|(read, time)| (read == cursor).then_some(*time))
}

fn decode_goes_on(in_flight: &Reads, next: &Reads) -> bool {
    let mut read_on = in_flight.is_empty();
    for (cursor, time) in in_flight {
        match time_of(next, cursor) {
            Some(next) if !alpha2_host_pipeline::cursor::decodes_on(*time, next) => return false,
            Some(_) => read_on = true,
            None => {}
        }
    }
    read_on
}

fn went_back(before: &Reads, after: &Reads) -> Option<bool> {
    let moves = before.iter().filter_map(|(cursor, time)| {
        let after = time_of(after, cursor)?;
        (after != *time).then_some(after < *time)
    });
    moves.reduce(|any, back| any || back)
}

#[derive(Default)]
struct Seeks {
    token: CancelToken,
    in_flight: Option<Reads>,
    asked: Option<Reads>,
    requested: u64,
    sought: Option<(u64, i64)>,
    position: i64,
}

impl Seeks {
    fn seek(&mut self, ticks: i64, reads: Option<Reads>) -> u64 {
        let number = self.request(reads);
        self.sought = Some((number, ticks));
        number
    }

    fn request(&mut self, reads: Option<Reads>) -> u64 {
        let goes_on = self
            .in_flight
            .as_ref()
            .zip(reads.as_ref())
            .is_some_and(|(in_flight, next)| decode_goes_on(in_flight, next));
        if !goes_on {
            self.stop_in_flight();
        }
        self.asked = reads;
        self.requested += 1;
        self.requested
    }

    fn supersede(&mut self) -> u64 {
        self.request(None)
    }

    fn stop_in_flight(&mut self) {
        std::mem::take(&mut self.token).cancel();
        self.in_flight = None;
    }

    fn token_for(&mut self, number: u64, draws: bool) -> CancelToken {
        if number == self.requested {
            self.in_flight = self.asked.take().filter(|_| draws);
            self.token.clone()
        } else {
            let superseded = CancelToken::default();
            superseded.cancel();
            superseded
        }
    }

    fn finish(&mut self, number: u64, position: MediaTime) {
        self.in_flight = None;
        self.position = position.ticks();
        self.sought.take_if(|(sought, _)| *sought <= number);
    }

    fn position_once_carried_out(&self) -> i64 {
        self.sought.map_or(self.position, |(_, ticks)| ticks)
    }
}

/// A project's preview on an app window, drawn on a GPU device that presents to it whatever the
/// session's [`crate::RendererMode`].
#[derive(uniffi::Object)]
pub struct Player {
    engine: Arc<Alpha2>,
    commands: Mutex<Option<Sender<Command>>>,
    revisions: AtomicU64,
    shared: Arc<Shared>,
    given: Mutex<Given>,
    parts: Mutex<Option<ProjectParts>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

#[uniffi::export]
impl Player {
    /// A preview of `request`, with `engine`'s fonts, decoders and lifecycle.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a project that does not load.
    #[uniffi::constructor]
    pub fn new(engine: Arc<Alpha2>, request: PlayerRequest) -> Result<Arc<Self>, Alpha2Error> {
        Self::spawn(engine, request, Arc::new(Shared::default()))
    }

    /// Shows `request` instead of what the player shows now, as a browser preview's `loadProject`
    /// does: the position stays (within the new timeline), playing goes on, and sources whose
    /// media and files are unchanged keep their decoders and decoded frames. A file changed when
    /// its path, identity, length or times did. Text uses the session's fonts as they are now.
    /// Updates sent faster than the preview takes them are skipped up to the newest.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a project that does not load, leaving the player as is.
    pub fn update(&self, request: PlayerRequest) -> Result<(), Alpha2Error> {
        let mut parts = self.parts();
        self.show(load_text(&request.project_json)?, request)?;
        *parts = None;
        Ok(())
    }

    /// [`Self::update`] for a project in parts, as `alpha2/project-parts` cuts it:
    /// `request.project_json` is the update's `project`, `left_out` its `leftOut` (a JSON list of
    /// `{place, index, key}`) and `parts` its `parts`. Those the project of the last
    /// [`Self::update_parts`] had need not be sent again, also when the preview skipped that
    /// update. The outcome is that of `update` with the complete text, and `update` forgets every
    /// part.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a part that is neither sent nor held or does not fit, and
    /// for a project that does not load, leaving the player and the parts it holds as they are.
    pub fn update_parts(
        &self,
        request: PlayerRequest,
        left_out: String,
        parts: Vec<ProjectPart>,
    ) -> Result<(), Alpha2Error> {
        let mut held = self.parts();
        let loaded = load_parts(held.as_ref(), &request.project_json, &left_out, &parts)?;
        self.show(loaded.project().clone(), request)?;
        *held = Some(loaded);
        Ok(())
    }

    /// Draws into the window `handle` of `width` x `height` pixels, replacing any attached one.
    /// Apps call `Alpha2Android.attach` (Kotlin) or `Player.attach(layer:)` (Swift) instead. The
    /// handle is an `ANativeWindow` whose reference the player takes over, or a `CAMetalLayer`,
    /// which the player retains before this returns.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a null handle or one of another platform.
    pub fn attach_window(&self, handle: u64, width: u32, height: u32) -> Result<(), Alpha2Error> {
        let window = NativeWindow::from_handle(handle).ok_or_else(|| {
            Alpha2Error::invalid("the window handle is null or of another platform")
        })?;
        self.send(Command::Attach {
            window,
            width,
            height,
        });
        Ok(())
    }

    /// Stops drawing and waits up to 4 s for the preview thread to release the native surface
    /// before returning; call before the app's surface is destroyed (for example in Android
    /// `SurfaceHolder.Callback.surfaceDestroyed`). If the preview thread does not release the
    /// surface within 4 s, a diagnostic is emitted and [`Self::last_error`] is set.
    pub fn detach_window(&self) {
        self.detach_window_within(DETACH_WAIT);
    }

    /// The attached window's new size.
    pub fn resize(&self, width: u32, height: u32) {
        self.send(Command::Resize { width, height });
    }

    /// Moves to timeline tick `ticks` and shows the frame there.
    pub fn seek(&self, ticks: i64) {
        self.command(|| {
            let end = self.shared.content_end.load(Ordering::Acquire);
            let reads = self.given().reads_at(ticks.clamp(0, end));
            let number = self.shared.seeks().seek(ticks, reads);
            Command::Seek { ticks, number }
        });
    }

    /// Plays from the position at the project's rate to the end of the timeline, with its sound.
    pub fn play(&self) {
        self.send(Command::Play(PlayOptions::default()));
    }

    /// Plays as `options` say: a range, looped or ending on its last frame, at any rate other
    /// than 0, backwards when negative. Frames are timed by the sound at 1x and by the wall clock
    /// otherwise; late ones are dropped and counted.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a rate that is 0, infinite or not a number, or a range
    /// that is empty or outside the timeline, as the newest request given the player shows it.
    pub fn play_with(&self, options: PlayOptions) -> Result<(), Alpha2Error> {
        options.check(self.shared.content_end.load(Ordering::Acquire))?;
        self.send(Command::Play(options));
        Ok(())
    }

    /// Stops at the frame shown.
    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    /// Renders the preview at `scale` times the project's size from the next frame on.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a scale that is not in `(0, 8]`.
    pub fn set_preview_scale(&self, scale: f32) -> Result<(), Alpha2Error> {
        check_scale(scale)?;
        self.send(Command::PreviewScale(scale));
        Ok(())
    }

    /// Measures the sound while playing and sends the listener a
    /// [`PlayerEvent::AudioLevels`] for each block as it is heard, or stops. Off at first.
    pub fn set_audio_levels(&self, enabled: bool) {
        self.send(Command::AudioLevels(enabled));
    }

    /// Shifts the picture against its sound by `ms` milliseconds (positive shows it later), for
    /// output delay the system does not report, such as a wireless headset's. When the picture is
    /// ahead, a play stays on the last frame until its sound is over. 0 at first.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] beyond 2000 ms either way.
    pub fn set_audio_offset(&self, ms: i32) -> Result<(), Alpha2Error> {
        if !(-MOST_AUDIO_OFFSET_MS..=MOST_AUDIO_OFFSET_MS).contains(&ms) {
            return Err(Alpha2Error::invalid(format!(
                "the audio offset {ms} ms is not between -{MOST_AUDIO_OFFSET_MS} and \
                 {MOST_AUDIO_OFFSET_MS} ms"
            )));
        }
        self.send(Command::AudioOffset(ms));
        Ok(())
    }

    /// Hands the player's events to `listener` from now on, or to none, as
    /// [`PlayerListener::on_event`] describes, and returns the token
    /// [`Player::clear_listener`] takes (0 for none, or on a player that has ended). Returns
    /// once the listener set before has had its [`PlayerListener::on_end`], unless called from
    /// that listener; no event reaches it afterwards.
    pub fn set_listener(&self, listener: Option<Arc<dyn PlayerListener>>) -> u64 {
        self.shared.events.set_listener(listener)
    }

    /// Clears the listener whose [`Player::set_listener`] returned `token`, as `set_listener`
    /// with none would; does nothing when another listener has replaced it or `token` is 0.
    pub fn clear_listener(&self, token: u64) {
        self.shared.events.clear(token);
    }

    /// Reads the player's events from now on, each when the app asks for the next, so a slow
    /// reader is given the latest frame. Takes the place of the listener or reader before it, as
    /// [`Player::set_listener`] does.
    pub fn event_reader(&self) -> Arc<PlayerEventReader> {
        Arc::new(self.shared.events.reader())
    }

    /// The timeline tick of the frame shown last.
    pub fn position_ticks(&self) -> i64 {
        self.shared.position.load(Ordering::Acquire)
    }

    /// Whether the preview is playing.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    /// Whether the project's audio plays with the picture: false for a silent project, when no
    /// audio output opens, and while paused.
    pub fn is_sounding(&self) -> bool {
        self.shared.sounding.load(Ordering::Acquire)
    }

    /// How many frames were presented so far.
    pub fn frames_presented(&self) -> u64 {
        self.shared.presented.load(Ordering::Acquire)
    }

    /// Frames not presented: playing skipped them because they came due before the previous one
    /// was drawn (a device too slow for the project's rate), or the window did not take them.
    /// With [`Self::frames_presented`] they account for every frame shown.
    pub fn frames_dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Acquire)
    }

    /// The last failure, which a later successful frame does not clear.
    pub fn last_error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The clips the frame at `ticks` places in the project last given to [`Player::new`],
    /// [`Self::update`] or [`Self::update_parts`], as `evaluate_layers` answers, without parsing
    /// it again; an update counts from the moment it returns, before the preview shows it.
    ///
    /// # Errors
    /// As `evaluate_layers` for a project that loaded.
    pub fn layers_at(&self, ticks: i64) -> Result<String, Alpha2Error> {
        let snapshot = Arc::clone(&self.given().snapshot);
        crate::services::layers_json(&snapshot, ticks)
    }

    /// Ends the preview and waits for its thread, which stops the frame or audio decode it is
    /// working on and skips the commands still queued; the player does nothing afterwards. On that
    /// thread, as in a [`crate::DiagnosticListener`] the preview calls, it returns at once.
    /// Dropping the player (Kotlin `close()`, Swift release) ends it too.
    pub fn end(&self) {
        self.shared.events.end();
        self.shared.stop.cancel();
        let _ = self.shared.cancel_for_detach();
        self.shared.seeks().supersede();
        drop(
            self.commands
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let other_thread = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|thread| thread.thread().id() != std::thread::current().id());
        if let Some(thread) = other_thread {
            let _ = thread.join();
        }
    }
}

impl Player {
    fn detach_window_within(&self, timeout: Duration) {
        let (tx, rx) = mpsc::sync_channel(1);
        let sent = {
            let commands = self.commands.lock().unwrap_or_else(PoisonError::into_inner);
            let generation = self.shared.cancel_for_detach();
            self.shared.seeks().supersede();
            commands.as_ref().is_some_and(|sender| {
                sender
                    .send(Command::Detach {
                        ack: tx,
                        generation,
                        seek: None,
                    })
                    .is_ok()
            })
        };
        let timed_out = if sent {
            matches!(rx.recv_timeout(timeout), Err(RecvTimeoutError::Timeout))
        } else {
            !self.shared.wait_exited(timeout)
        };
        if timed_out {
            let limit = if timeout.subsec_nanos() == 0 {
                format!("{} s", timeout.as_secs())
            } else {
                format!("{} ms", timeout.as_millis())
            };
            record(
                &self.shared,
                format!(
                    "detach_window timed out after {limit} before the preview thread released the \
                     surface"
                ),
            );
        }
    }

    fn spawn(
        engine: Arc<Alpha2>,
        request: PlayerRequest,
        shared: Arc<Shared>,
    ) -> Result<Arc<Self>, Alpha2Error> {
        let showing = Showing::new(request, engine.fonts(), 0)?;
        let session = Session {
            video: engine.video_backends(),
            audio: engine.audio_backends(),
            preference: engine.decode_preference(),
            gpu_frames: engine.gpu_frames_allowed(),
            paused: engine.pause_gate(),
            budget: engine.frame_budget(PREVIEW_FRAME_BYTES),
        };
        let (commands, receive) = mpsc::channel();
        shared
            .content_end
            .store(showing.end.ticks(), Ordering::Release);
        let given = Mutex::new(showing.given());
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("alpha2-preview".into())
            .spawn(move || {
                struct ExitGuard(Arc<Shared>);
                impl Drop for ExitGuard {
                    fn drop(&mut self) {
                        self.0.mark_exited();
                    }
                }
                let _exit = ExitGuard(Arc::clone(&thread_shared));
                contained(&thread_shared, || {
                    run(&session, showing, &receive, &thread_shared);
                });
            })
            .map_err(|error| Alpha2Error::Failed {
                details: None,
                code: "RESOURCE_LIMIT".into(),
                reason: format!("cannot start the preview thread: {error}"),
            })?;
        Ok(Arc::new(Self {
            engine,
            commands: Mutex::new(Some(commands)),
            revisions: AtomicU64::new(0),
            shared,
            given,
            parts: Mutex::new(None),
            thread: Mutex::new(Some(thread)),
        }))
    }

    #[cfg(all(test, target_os = "ios"))]
    pub(crate) fn lose_device(&self) {
        self.shared.lose_device.store(true, Ordering::Release);
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
    pub(crate) fn lossy_devices(&self) -> &crate::lossy::LossyDevices {
        &self.shared.lossy
    }

    #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
    pub(crate) fn shown_revision(&self) -> u64 {
        self.shared.revision.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn holds(&self, part: u64) -> bool {
        self.parts().as_ref().is_some_and(|parts| parts.holds(part))
    }

    #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
    pub(crate) fn audio_shortfall(&self) -> u64 {
        self.shared.shortfall.load(Ordering::Acquire)
    }

    #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
    pub(crate) fn rendered_size(&self) -> Option<(u32, u32)> {
        *self
            .shared
            .rendered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, command: Command) {
        self.command(|| command);
    }

    fn command(&self, make: impl FnOnce() -> Command) {
        let commands = self.commands.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(commands) = commands.as_ref() {
            let _ = commands.send(make());
        }
    }

    fn given(&self) -> std::sync::MutexGuard<'_, Given> {
        self.given.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn parts(&self) -> std::sync::MutexGuard<'_, Option<ProjectParts>> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn show(&self, project: ValidProject, request: PlayerRequest) -> Result<(), Alpha2Error> {
        let previous = Arc::clone(&self.given().snapshot);
        let mut showing =
            Showing::after(Some(&previous), project, request, self.engine.fonts(), 0)?;
        self.command(|| {
            showing.revision = self.revisions.fetch_add(1, Ordering::AcqRel) + 1;
            let end = showing.end.ticks();
            self.shared.content_end.store(end, Ordering::Release);
            let next = showing.given();
            let before = std::mem::replace(&mut *self.given(), next.clone());
            let ticks = self.shared.seeks().position_once_carried_out();
            let reads = next
                .reads_at(ticks.clamp(0, end))
                .filter(|reads| before.media_stays_for(reads, &next));
            let number = self.shared.seeks().request(reads);
            Command::Update(Box::new(showing), number)
        });
        Ok(())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.end();
    }
}

struct Session {
    video: Option<Arc<dyn VideoBackends>>,
    audio: Option<Arc<dyn AudioBackends>>,
    preference: DecodePreference,
    /// Whether decoded frames may stay on the GPU.
    gpu_frames: bool,
    paused: Arc<PauseGate>,
    budget: FrameBudget,
}

#[derive(Clone)]
struct Given {
    snapshot: Arc<EngineProject>,
    request: Arc<PlayerRequest>,
    fonts: Arc<[LoadedFont]>,
}

impl Given {
    fn project(&self) -> &Project {
        self.snapshot.project()
    }

    fn reads_at(&self, ticks: i64) -> Option<Reads> {
        let needs = self.snapshot.frame_needs(MediaTime::from_ticks(ticks));
        needs.ok().map(|needs| decode_reads(&needs))
    }

    fn media_stays_for(&self, reads: &Reads, next: &Self) -> bool {
        let stale = stale_sources(self, next);
        !reads.iter().any(|((source, ..), _)| stale.contains(source))
            && !providers_changed(self, next, &stale)
    }
}

struct Showing {
    snapshot: Arc<EngineProject>,
    request: Arc<PlayerRequest>,
    fonts: Arc<[LoadedFont]>,
    frame_rate: FrameRate,
    end: MediaTime,
    decoder_peak: usize,
    kept_peak: usize,
    reads: Arc<CursorReads>,
    effects: EffectSet,
    revision: u64,
    files: FileStamps,
}

impl Showing {
    fn project(&self) -> &Project {
        self.snapshot.project()
    }

    fn given(&self) -> Given {
        Given {
            snapshot: Arc::clone(&self.snapshot),
            request: Arc::clone(&self.request),
            fonts: Arc::clone(&self.fonts),
        }
    }

    fn state_opaque_sources(
        &mut self,
        opaque: &mut crate::covers::OpaqueFiles,
        cancel: &CancelToken,
    ) {
        let Some(range) = self.snapshot.timeline_range() else {
            return;
        };
        let sources = opaque.of(&self.snapshot, range, &asset_paths(&self.request), cancel);
        if !sources.is_empty() {
            Arc::make_mut(&mut self.snapshot).set_opaque_sources(sources);
        }
    }

    fn stamp_files(&mut self) {
        self.files = FileStamps::of(&self.request);
    }

    fn new(
        request: PlayerRequest,
        fonts: Vec<LoadedFont>,
        revision: u64,
    ) -> Result<Self, Alpha2Error> {
        let project = load_text(&request.project_json)?;
        Self::after(None, project, request, fonts, revision)
    }

    fn after(
        previous: Option<&EngineProject>,
        project: ValidProject,
        mut request: PlayerRequest,
        fonts: Vec<LoadedFont>,
        revision: u64,
    ) -> Result<Self, Alpha2Error> {
        request.project_json = String::new();
        let effects = EffectSet::parse(request.effects_json.as_deref())?;
        let snapshot = EngineProject::of_valid_after(project, previous)
            .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
        if let Some(scale) = request.preview_scale {
            check_scale(scale)?;
        }
        preview_quality(&request, None)
            .validate()
            .map_err(|error| Alpha2Error::invalid(error.to_string()))?;
        let rate = snapshot.project().settings.frame_rate;
        let range = snapshot.timeline_range();
        let (decoder_peak, kept_peak, reads) = range.map_or_else(
            || (1, 0, CursorReads::default()),
            |range| {
                let reads = snapshot.index().source_reads(range, |_| true);
                let alpha2_host_pipeline::cursor::VisualDecodeReads {
                    decoder_peak,
                    kept_peak,
                    ..
                } = alpha2_host_pipeline::cursor::visual_decode_reads(&snapshot, range);
                (decoder_peak, kept_peak, CursorReads::new(reads))
            },
        );
        Ok(Self {
            end: range.map_or(MediaTime::ZERO, alpha2_time::TimeRange::end),
            snapshot: Arc::new(snapshot),
            request: Arc::new(request),
            fonts: fonts.into(),
            frame_rate: rate,
            decoder_peak,
            kept_peak,
            reads: Arc::new(reads),
            effects,
            revision,
            files: FileStamps::default(),
        })
    }

    fn providers(&self) -> ProviderMedia {
        let files = crate::export::files_of(
            &self.request.assets,
            &self.request.frames,
            &self.request.resources,
            &self.fonts,
        );
        let providers = ProviderMedia::new(
            std::sync::Arc::new(alpha2_extensions::Registry::with_defaults()),
            &self.snapshot,
            files,
            (
                self.project().settings.width,
                self.project().settings.height,
            ),
            PREVIEW_PROVIDER_BYTES,
        );
        providers.share_budget(self.kept_peak);
        providers
    }
}

#[derive(Default)]
struct FileStamps(HashMap<PathBuf, Option<FileStamp>>);

impl FileStamps {
    fn of(request: &PlayerRequest) -> Self {
        let resources = request.resources.values().flat_map(HashMap::values);
        let paths = request
            .assets
            .values()
            .chain(request.effect_assets.values())
            .chain(resources)
            .filter(|path| !path.is_empty())
            .collect::<HashSet<_>>();
        Self(
            paths
                .into_iter()
                .map(|path| {
                    let path = PathBuf::from(path);
                    let stamp = alpha2_os::file_stamp_at(&path).ok();
                    (path, stamp)
                })
                .collect(),
        )
    }

    fn of_path(&self, path: &Path) -> Option<&FileStamp> {
        self.0.get(path)?.as_ref()
    }
}

fn sources_with_replaced_files(
    previous: &Showing,
    next: &Showing,
    changed_frames: &HashSet<PathBuf>,
) -> HashSet<SourceId> {
    let request = &next.request;
    let replaced = |path: &String| {
        let path = Path::new(path);
        previous.files.of_path(path) != next.files.of_path(path)
    };
    previous
        .project()
        .sources
        .iter()
        .filter(|source| {
            let id = source.id.as_str();
            request.assets.get(id).is_some_and(replaced)
                || request.frames.get(id).is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|path| changed_frames.contains(Path::new(path)))
                })
                || request
                    .resources
                    .get(id)
                    .is_some_and(|files| files.values().any(replaced))
        })
        .map(|source| source.id.clone())
        .collect()
}

fn provider_specs(project: &Project) -> HashMap<&SourceId, &ProviderSource> {
    project
        .used_sources()
        .into_iter()
        .filter_map(|source| source.provider.as_ref().map(|spec| (&source.id, spec)))
        .collect()
}

fn stale_sources(previous: &Given, next: &Given) -> HashSet<SourceId> {
    let (project, next_project) = (previous.project(), next.project());
    let engine = alpha2_engine::stale_sources(project, next_project);
    let declared = match alpha2_engine::stale_presentations(project, next_project) {
        StalePresentations::All => HashSet::new(),
        StalePresentations::Sources(sources) => sources,
    };
    let (before, after) = (&previous.request, &next.request);
    let (stored, next_stored) = (
        previous.snapshot.source_reductions(),
        next.snapshot.source_reductions(),
    );
    project
        .sources
        .iter()
        .filter(|source| {
            let id = source.id.as_str();
            engine.contains(id)
                || declared.contains(id)
                || source
                    .provider
                    .as_ref()
                    .is_some_and(is_drawn_at_its_stored_size)
                    && stored.of(&source.id) != next_stored.of(&source.id)
                || before.assets.get(id) != after.assets.get(id)
                || before.frames.get(id) != after.frames.get(id)
                || before.resources.get(id) != after.resources.get(id)
        })
        .map(|source| source.id.clone())
        .collect()
}

fn providers_changed(previous: &Given, next: &Given, stale: &HashSet<SourceId>) -> bool {
    let (project, next_project) = (previous.project(), next.project());
    let (before, after) = (provider_specs(project), provider_specs(next_project));
    let size = |project: &Project| (project.settings.width, project.settings.height);
    before != after
        || before.keys().any(|source| stale.contains(*source))
        || size(project) != size(next_project)
        || !same_fonts(&previous.fonts, &next.fonts)
}

fn same_fonts(before: &[LoadedFont], after: &[LoadedFont]) -> bool {
    before.len() == after.len()
        && before.iter().zip(after).all(|(before, after)| {
            before.face.is_same_face(&after.face) && before.families == after.families
        })
}

/// The GPU and the window it presents to.
struct Output {
    renderer: Renderer,
    gpu: alpha2_gpu::GpuContext,
    /// Decoders and import for frames that stay on the GPU, when the device imports them.
    frames: Option<GpuFrames>,
    instance: wgpu::Instance,
    presenter: SurfacePresenter,
    surface: Option<(
        wgpu::Surface<'static>,
        wgpu::SurfaceConfiguration,
        NativeWindow,
    )>,
}

fn drop_contained<T>(value: T) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(value)));
}

/// Configures `surface`, or says why the device cannot present to it.
fn configure(
    gpu: &alpha2_gpu::GpuContext,
    surface: &wgpu::Surface<'_>,
    config: &wgpu::SurfaceConfiguration,
) -> Result<(), String> {
    let validation = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(gpu.device(), config);
    match pollster::block_on(validation.pop()) {
        Some(error) => Err(format!("{PRESENT_REFUSED}: {error}")),
        None => Ok(()),
    }
}

impl Output {
    /// Opens a GPU device that presents to `window`; GPU errors no call returns go to `errors`.
    fn open(
        window: NativeWindow,
        size: (u32, u32),
        gpu_frames: bool,
        errors: Arc<Shared>,
    ) -> Result<Self, (String, NativeWindow)> {
        match Self::open_on(&window, size, gpu_frames, errors) {
            Ok((mut output, surface, config)) => {
                output.surface = Some((surface, config, window));
                Ok(output)
            }
            Err(error) => Err((error, window)),
        }
    }

    fn open_on(
        window: &NativeWindow,
        (width, height): (u32, u32),
        gpu_frames: bool,
        errors: Arc<Shared>,
    ) -> Result<(Self, wgpu::Surface<'static>, wgpu::SurfaceConfiguration), String> {
        let backends = if cfg!(target_vendor = "apple") {
            wgpu::Backends::METAL
        } else {
            wgpu::Backends::VULKAN | wgpu::Backends::GL
        };
        let instance = crate::surface::window_instance(backends);
        let surface = window.surface(&instance)?;
        let request = DeviceRequest::Window(&instance, &surface);
        let open = || crate::zero_copy::open(&request, gpu_frames);
        #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
        if errors.lossy.refuses_open() {
            return Err("the test opens no device".to_owned());
        }
        #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
        let open = || errors.lossy.during(open);
        let (gpu, frames) = open().map_err(|error| error.to_string())?;
        // A window that goes away or a driver that refuses it reports here, not as a crash.
        gpu.set_diagnostic_handler(move |diagnostic| {
            #[cfg(all(test, any(target_os = "linux", target_os = "android")))]
            if matches!(diagnostic, alpha2_gpu::GpuDiagnostic::DeviceLost { .. }) {
                errors.lossy.saw_loss();
            }
            record(&errors, diagnostic.to_string());
        });
        let config = gpu
            .surface_config(&surface, width.max(1), height.max(1))
            .ok_or_else(|| PRESENT_REFUSED.to_owned())?;
        configure(&gpu, &surface, &config)?;
        let presenter = SurfacePresenter::new(gpu.device(), config.format);
        let mut renderer = Renderer::new(gpu.clone());
        renderer
            .register_builtins()
            .map_err(|diagnostics| format!("built-in effects failed to compile: {diagnostics}"))?;
        let output = Self {
            renderer,
            gpu,
            frames,
            instance,
            presenter,
            surface: None,
        };
        Ok((output, surface, config))
    }

    fn is_lost(&self) -> bool {
        self.renderer.poll_gpu_lost().is_some()
    }

    fn release_surface(&mut self) -> Option<(NativeWindow, (u32, u32))> {
        let (surface, config, window) = self.surface.take()?;
        // wgpu-hal panics when a swapchain goes whose acquired image a lost device never presented.
        drop_contained(surface);
        Some((window, (config.width, config.height)))
    }

    fn close(mut self) -> Option<(NativeWindow, (u32, u32))> {
        let window = self.release_surface();
        drop_contained(self);
        window
    }

    /// Presents to `window` from now on, on the same device.
    fn attach(
        &mut self,
        window: NativeWindow,
        width: u32,
        height: u32,
    ) -> Result<(), (String, NativeWindow)> {
        self.release_surface();
        let surface = match window.surface(&self.instance) {
            Ok(surface) => surface,
            Err(error) => return Err((error, window)),
        };
        let Some(config) = self
            .gpu
            .surface_config(&surface, width.max(1), height.max(1))
        else {
            return Err((PRESENT_REFUSED.to_owned(), window));
        };
        if config.format != self.presenter_format() {
            self.presenter = SurfacePresenter::new(self.gpu.device(), config.format);
        }
        if let Err(error) = configure(&self.gpu, &surface, &config) {
            return Err((error, window));
        }
        self.surface = Some((surface, config, window));
        Ok(())
    }

    fn presenter_format(&self) -> wgpu::TextureFormat {
        self.surface
            .as_ref()
            .map_or(wgpu::TextureFormat::Bgra8Unorm, |(_, config, _)| {
                config.format
            })
    }

    fn resize(&mut self, width: u32, height: u32) {
        if let Some((_, config, _)) = self.surface.as_mut() {
            config.width = width.max(1);
            config.height = height.max(1);
            self.reconfigure_unless_lost();
        }
    }

    fn reconfigure_unless_lost(&self) {
        if let Some((surface, config, _)) = self.surface.as_ref()
            && !self.is_lost()
        {
            surface.configure(self.gpu.device(), config);
        }
    }

    /// Draws `texture` on the window; `false` when it cannot take a frame now.
    fn present(&self, texture: &RenderedTexture) -> Result<bool, String> {
        let Some((surface, ..)) = self.surface.as_ref() else {
            return Ok(false);
        };
        let current = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(texture)
            | wgpu::CurrentSurfaceTexture::Suboptimal(texture) => texture,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.reconfigure_unless_lost();
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(false);
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("the window surface is invalid".into());
            }
        };
        let target = current
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        self.presenter
            .draw(self.gpu.device(), &self.gpu, texture.view(), &target);
        drop(target);
        self.gpu.present(current);
        Ok(true)
    }
}

/// Carries out `first` and the commands queued behind it, coalesced. Returns `false` once ended.
fn apply_queued(
    first: Command,
    commands: &Receiver<Command>,
    state: &mut State,
    session: &Session,
    shared: &Arc<Shared>,
) -> bool {
    let mut queued = vec![first];
    queued.extend(commands.try_iter());
    for command in coalesce(queued) {
        if shared.stop.is_cancelled() {
            state.release_surface();
            return false;
        }
        state.apply(command, session, shared);
    }
    if shared.stop.is_cancelled() {
        state.release_surface();
        return false;
    }
    true
}

/// The preview thread: carries out commands, and renders while playing.
fn run(session: &Session, showing: Showing, commands: &Receiver<Command>, shared: &Arc<Shared>) {
    let mut state = State::new(session, showing, shared);
    let mut until_next_frame = Duration::ZERO;
    loop {
        if shared.stop.is_cancelled() {
            return;
        }
        let paused = session.paused.is_paused();
        if paused {
            state.hold(shared);
        } else {
            state.resume(session, shared);
        }
        // In the background nothing touches the GPU, but commands are still carried out: an end
        // or a detach must not wait for the app to return to the foreground.
        let until_due = std::mem::take(&mut until_next_frame);
        let wait = if paused {
            (state.deferred.is_some() || state.held.is_some() || state.reopen.is_some())
                .then_some(PAUSED_POLL)
        } else if state.playing() {
            Some(until_due)
        } else {
            state.reopen.as_ref().map(Reopen::wait)
        };
        let command = if let Some(wait) = wait {
            match commands.recv_timeout(wait) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            state.collect_surfaces();
            match commands.recv_timeout(IDLE_SETTLE) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {
                    state.release_finished_surfaces();
                    let prepare = || {
                        let prepared = !session.paused.is_paused()
                            && !shared.stop.is_cancelled()
                            && state.prepare_next_effect();
                        #[cfg(test)]
                        if prepared {
                            shared.effects_prepared.fetch_add(1, Ordering::AcqRel);
                        }
                        prepared
                    };
                    let Ok(command) = command_after(commands, prepare) else {
                        return;
                    };
                    Some(command)
                }
            }
        };
        if let Some(command) = command {
            if !apply_queued(command, commands, &mut state, session, shared) {
                return;
            }
            continue;
        }
        if paused {
            continue;
        }
        if !state.playing() && state.reopen.as_ref().is_some_and(Reopen::is_due) {
            let token = shared.render_token();
            state.show(session, shared, &token);
            continue;
        }
        state.watch_audio(session, shared);
        state.post_levels(shared);
        let Some(turn) = state.turn() else {
            continue;
        };
        let rate = state.showing.frame_rate;
        let time = match turn {
            Turn::End(last) => {
                let drawn = state.played_frame == Some(frame_index(rate, last));
                state.play_frame(last, shared);
                if !drawn {
                    state.position = last;
                    let token = shared.render_token();
                    state.show(session, shared, &token);
                }
                state.pause_at(last, shared);
                shared.events.post(PlayerEvent::Ended {
                    position_ticks: last.ticks(),
                });
                continue;
            }
            Turn::Wrap(to) => {
                if let Some(options) = state.run.as_ref().map(|run| run.options) {
                    state.start_playing(to, options, session, shared);
                }
                continue;
            }
            Turn::Show(time) => time,
        };
        let frame = state.draw_playing(time, session, shared);
        until_next_frame = state.until_next_frame(frame);
    }
}

/// Runs the preview thread's `body`; a panic in it is recorded and leaves the preview stopped.
fn contained(shared: &Shared, body: impl FnOnce()) {
    if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        record(
            shared,
            format!(
                "the preview thread stopped: {}",
                alpha2_host_media::panic_text(&*payload)
            ),
        );
        shared.playing.store(false, Ordering::Release);
        set_sounding(shared, false);
    }
}

type AudioWindows = WindowedAudioSources<AudioStream>;

struct Reopen {
    window: NativeWindow,
    size: (u32, u32),
    due: Instant,
    delay: Duration,
}

impl Reopen {
    fn wait(&self) -> Duration {
        self.due.saturating_duration_since(Instant::now())
    }

    fn is_due(&self) -> bool {
        self.wait().is_zero()
    }
}

/// The preview thread's state.
fn command_after(
    commands: &Receiver<Command>,
    mut work: impl FnMut() -> bool,
) -> Result<Command, RecvError> {
    while work() {
        match commands.try_recv() {
            Ok(command) => return Ok(command),
            Err(TryRecvError::Disconnected) => return Err(RecvError),
            Err(TryRecvError::Empty) => {}
        }
    }
    commands.recv()
}

struct EffectsAhead(Vec<EffectId>);

impl EffectsAhead {
    fn of(snapshot: &EngineProject) -> Self {
        let effects = snapshot.effects().into_iter();
        Self(
            effects
                .map(|(id, version)| EffectId::new(id.to_owned(), version))
                .collect(),
        )
    }

    fn prepare_next(&mut self, renderer: &Renderer) -> bool {
        let Some(effect) = self.0.pop() else {
            return false;
        };
        let _ = renderer.warmup(&[effect]);
        true
    }
}

struct State {
    showing: Showing,
    opaque: crate::covers::OpaqueFiles,
    output: Option<Output>,
    reopen: Option<Reopen>,
    frames: FramePlayer<RenderedTexture>,
    quality: QualityProfile,
    cache: Option<SourceFrameCache>,
    sources: StreamSources<BoxedOpener>,
    providers: Arc<ProviderMedia>,
    texts: TextTextures,
    position: MediaTime,
    rate: u32,
    run: Option<Run>,
    /// The frame playing last drew, or the one before its first while it starts, counting the
    /// ones it skipped.
    played_frame: Option<i64>,
    reads: Reads,
    sought_back: bool,
    sources_lost_device: bool,
    index: u64,
    /// The project's audio on the output, opened on the first play and kept while it plays: its
    /// heard position is the clock while playing.
    audio: Option<PreviewAudio<AudioWindows>>,
    replacement_from: Option<i64>,
    /// What the session's pause held back, done when it resumes.
    deferred: Option<Deferred>,
    held: Option<PlayOptions>,
    levels: bool,
    audio_offset_ms: i32,
    silent_for: Option<String>,
    taken: TakenClock,
    /// Sources whose dropped layer a diagnostic line already named.
    dropped_named: HashSet<SourceId>,
    resources: HashMap<String, String>,
    effects: RuntimeEffects,
    effects_ahead: EffectsAhead,
    #[cfg(test)]
    test_surface: Option<TestSurface>,
}

/// Tells an audio output that stopped taking samples from one that is playing.
#[derive(Clone, Copy, Debug, Default)]
struct TakenClock {
    sample: i64,
    since: Duration,
}

impl TakenClock {
    fn stalled(&mut self, sample: i64, now: Duration, buffered: bool) -> bool {
        if sample != self.sample || !buffered {
            *self = Self { sample, since: now };
            return false;
        }
        now.saturating_sub(self.since) >= AUDIO_STALL
    }
}

const TICKS_PER_SECOND_F64: f64 = 120_000.0;
const OPEN_AHEAD: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    Show(MediaTime),
    End(MediaTime),
    Wrap(MediaTime),
}

struct Run {
    epoch: Instant,
    from: MediaTime,
    options: PlayOptions,
    clock: PlaybackClock,
    frame_rate: FrameRate,
    gapless: bool,
}

impl Run {
    fn new(from: MediaTime, options: PlayOptions, frame_rate: FrameRate) -> Self {
        Self {
            epoch: Instant::now(),
            from,
            options,
            clock: PlaybackClock::new(
                PlaybackPolicy::DropVideoKeepAudio,
                frame_rate,
                options.rate,
                from.ticks(),
                0.0,
            ),
            frame_rate,
            gapless: false,
        }
    }

    fn stop_position(&self, time: MediaTime, content_end: MediaTime) -> MediaTime {
        let (start, end) = self.options.range(content_end, self.frame_rate);
        time.clamp(
            frame_start(self.frame_rate, start),
            last_frame(self.frame_rate, end),
        )
    }

    fn now_ms(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }

    fn wall(&self, now_ms: f64) -> MediaTime {
        let advanced = now_ms * TICKS_PER_SECOND_F64 / 1000.0 * self.options.rate;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a timeline is far shorter than i64 ticks"
        )]
        MediaTime::from_ticks(self.from.ticks().saturating_add(advanced.floor() as i64))
    }

    fn turn(&mut self, now_ms: f64, heard: Heard, content_end: MediaTime, lead: i64) -> Turn {
        let step = self.clock.step(now_ms, heard, true);
        let (start, end) = self.options.range(content_end, self.frame_rate);
        let (first, last) = (
            frame_start(self.frame_rate, start),
            last_frame(self.frame_rate, end),
        );
        if self.gapless {
            let wrapped =
                MediaTime::from_ticks(looped_sample(step.tick, Some((start.ticks(), end.ticks()))));
            return Turn::Show(frame_start(self.frame_rate, wrapped).clamp(first, last));
        }
        if self.options.forward() && step.tick >= end.ticks().saturating_add(lead) {
            return if self.options.looping {
                Turn::Wrap(start)
            } else {
                Turn::End(last)
            };
        }
        if !self.options.forward() && self.wall(now_ms) < start {
            return if self.options.looping {
                Turn::Wrap(last)
            } else {
                Turn::End(first)
            };
        }
        Turn::Show(MediaTime::from_ticks(step.tick).clamp(first, last))
    }
}

fn frame_start(rate: FrameRate, time: MediaTime) -> MediaTime {
    rate.frame_at_or_before(time.max(MediaTime::ZERO))
        .and_then(|frame| rate.frame_start(frame))
        .unwrap_or(MediaTime::ZERO)
}

fn last_frame(rate: FrameRate, end: MediaTime) -> MediaTime {
    frame_start(rate, MediaTime::from_ticks(end.ticks() - 1))
}

fn frame_index(rate: FrameRate, time: MediaTime) -> i64 {
    rate.frame_at_or_before(time).unwrap_or(i64::MAX)
}

/// The window and size a paused session held back, applied with one frame drawn on resume.
#[derive(Default)]
struct Deferred {
    window: Option<(NativeWindow, u32, u32)>,
    size: Option<(u32, u32)>,
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(output) = self.output.take() {
            output.close();
        }
    }
}

impl State {
    fn new(session: &Session, mut showing: Showing, shared: &Shared) -> Self {
        let mut opaque = crate::covers::OpaqueFiles::default();
        showing.stamp_files();
        showing.state_opaque_sources(&mut opaque, &shared.stop);
        let providers = Arc::new(showing.providers());
        Self {
            opaque,
            effects_ahead: EffectsAhead::of(&showing.snapshot),
            output: None,
            reopen: None,
            frames: FramePlayer::new(preview_quality(&showing.request, None)).unwrap_or_default(),
            quality: preview_quality(&showing.request, None),
            cache: None,
            sources: sources(session, &showing, Arc::clone(&providers), None),
            providers,
            texts: text_textures(&showing.fonts, shared),
            position: MediaTime::ZERO,
            rate: showing.project().settings.sample_rate,
            showing,
            run: None,
            played_frame: None,
            reads: Reads::new(),
            sought_back: false,
            sources_lost_device: false,
            index: 0,
            audio: None,
            replacement_from: None,
            deferred: None,
            held: None,
            levels: false,
            audio_offset_ms: 0,
            silent_for: None,
            taken: TakenClock::default(),
            dropped_named: HashSet::new(),
            resources: HashMap::new(),
            effects: RuntimeEffects::default(),
            #[cfg(test)]
            test_surface: shared
                .test_surface
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        }
    }

    fn release_surface(&mut self) {
        if let Some(deferred) = self.deferred.as_mut() {
            deferred.window = None;
        }
        self.reopen = None;
        if let Some(output) = self.output.as_mut() {
            output.release_surface();
        }
        #[cfg(test)]
        {
            self.test_surface = None;
        }
    }

    /// Stops playing at the position when the session pauses; it goes on in [`Self::resume`].
    fn hold(&mut self, shared: &Shared) {
        let Some(run) = self.run.take() else {
            return;
        };
        self.position = run.stop_position(self.clock_time_of(&run), self.showing.end);
        self.played_frame = None;
        self.sources.cancel_ahead();
        self.quiet_output();
        set_sounding(shared, false);
        self.held = Some(run.options);
    }

    /// Pauses the audio output, keeping its stream for the next play.
    fn quiet_output(&mut self) {
        if let Some(audio) = self.audio.as_mut()
            && let Err(error) = audio.pause()
        {
            alpha2_os::diagnostic!("alpha2 preview: the audio output did not pause: {error}");
            self.audio = None;
        }
    }

    fn post_levels(&self, shared: &Shared) {
        let Some(audio) = self.audio.as_ref().filter(|_| self.levels) else {
            return;
        };
        for block in audio.levels_heard() {
            shared.events.post(PlayerEvent::AudioLevels {
                levels: AudioLevels::from(&block),
            });
        }
    }

    fn watch_audio(&mut self, session: &Session, shared: &Shared) {
        let (Some(audio), Some(run)) = (self.audio.as_ref(), self.run.as_ref()) else {
            return;
        };
        let options = run.options;
        if !options.audible() {
            return;
        }
        let taken = audio.taken_run_sample();
        let proven = taken.saturating_sub(i64::from(self.rate));
        self.replacement_from.take_if(|from| *from <= proven);
        if self.sample_at(run.from) <= proven {
            self.silent_for = None;
        }
        let at = run.epoch;
        if let Some(error) = audio.take_replacement_error() {
            record(shared, error);
        }
        #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
        shared.shortfall.store(audio.shortfall(), Ordering::Release);
        let stopped = audio.stopped();
        let from = self.clock_time();
        if let Some(failure) = stopped {
            let reason = format!("the project's audio stopped mixing: {}", failure.message);
            self.goes_silent(reason, shared);
        } else {
            let reason = audio.stream_error().or_else(|| {
                self.taken
                    .stalled(taken, at.elapsed(), audio.buffered())
                    .then(|| format!("it took no sample for {} ms", AUDIO_STALL.as_millis()))
            });
            let Some(reason) = reason else {
                return;
            };
            let reason = format!("the audio output stopped: {reason}");
            if self.replacement_from.is_some() {
                self.goes_silent(reason, shared);
            } else {
                alpha2_os::diagnostic!("alpha2 preview: {reason}");
                self.audio = None;
                self.open_sound(from, options, session, shared);
                self.replacement_from = Some(self.sample_at(from));
            }
        }
        self.restart_clock(from);
        set_sounding(shared, self.audio.is_some());
    }

    fn open_sound(
        &mut self,
        from: MediaTime,
        options: PlayOptions,
        session: &Session,
        shared: &Shared,
    ) {
        let sample = self.sample_at(from);
        let looped = options.looping.then(|| {
            let (start, end) = options.range(self.showing.end, self.showing.frame_rate);
            (self.sample_at(start), self.sample_at(end))
        });
        let kept = self.audio.take();
        self.replacement_from = None;
        if let Some(mut audio) = kept {
            audio.set_loop(looped);
            let dead = audio
                .stream_error()
                .or_else(|| audio.stopped().map(|failure| failure.message))
                .or_else(|| {
                    audio
                        .reposition(sample)
                        .err()
                        .map(|error| error.to_string())
                });
            match dead {
                None => {
                    self.audio = Some(audio);
                    return;
                }
                Some(error) => {
                    alpha2_os::diagnostic!(
                        "alpha2 preview: opening the audio output again: {error}"
                    );
                    self.replacement_from = Some(sample);
                }
            }
        }
        match open_audio(session, &self.showing, sample, looped, self.levels) {
            Ok(audio) => {
                self.audio = audio;
                self.offset_audio();
            }
            Err(error) => self.goes_silent(error, shared),
        }
    }

    /// Restarts playing the pause held, then applies the deferred window or size and draws a frame.
    fn resume(&mut self, session: &Session, shared: &Arc<Shared>) {
        if let Some(options) = self.held.take() {
            self.start_playing(self.position, options, session, shared);
        }
        let Some(deferred) = self.deferred.take() else {
            return;
        };
        if let Some((window, width, height)) = deferred.window {
            self.attach(window, (width, height), session, shared);
            return;
        }
        if let Some(size) = deferred.size {
            self.resize(size);
        }
        self.frames.reset();
        let token = shared.render_token();
        self.show(session, shared, &token);
    }

    /// The work held back for the resume while the session is paused, `None` when it is not.
    fn defer(&mut self, session: &Session) -> Option<&mut Deferred> {
        session
            .paused
            .is_paused()
            .then(|| self.deferred.get_or_insert_with(Deferred::default))
    }

    fn attach(
        &mut self,
        window: NativeWindow,
        (width, height): (u32, u32),
        session: &Session,
        shared: &Arc<Shared>,
    ) {
        let mut lost = self.reopen.take().is_some();
        if self.lost_output() {
            self.drop_output(session, shared);
            lost = true;
        }
        let attached = match self.output.as_mut() {
            Some(output) => match output.attach(window, width, height) {
                Err((_, window)) if self.lost_output() => {
                    self.drop_output(session, shared);
                    lost = true;
                    self.open_output(window, (width, height), session, shared)
                }
                attached => attached,
            },
            None => self.open_output(window, (width, height), session, shared),
        };
        match attached {
            Ok(()) => {
                // A new window shows the frame at the position at once.
                self.frames.reset();
                let token = shared.render_token();
                self.show(session, shared, &token);
            }
            Err((error, window)) => {
                record(shared, error);
                if lost {
                    self.reopen_after(FIRST_REOPEN, window, (width, height));
                }
            }
        }
    }

    fn resize(&mut self, (width, height): (u32, u32)) {
        if let Some(output) = self.output.as_mut() {
            output.resize(width, height);
        }
        if let Some(reopen) = self.reopen.as_mut() {
            reopen.size = (width, height);
        }
    }

    fn open_output(
        &mut self,
        window: NativeWindow,
        size: (u32, u32),
        session: &Session,
        shared: &Arc<Shared>,
    ) -> Result<(), (String, NativeWindow)> {
        let output = Output::open(window, size, session.gpu_frames, Arc::clone(shared))?;
        register_resources(&mut self.resources, &output.renderer, &self.showing, shared);
        self.effects
            .apply(Some(&output.renderer), self.showing.effects.clone());
        self.cache = Some(SourceFrameCache::for_renderer(
            ExportRenderer::Gpu(&output.renderer),
            session.budget.bytes(),
        ));
        self.sources = sources(
            session,
            &self.showing,
            Arc::clone(&self.providers),
            output.frames.as_ref(),
        );
        self.effects_ahead = EffectsAhead::of(&self.showing.snapshot);
        self.output = Some(output);
        Ok(())
    }

    fn drop_output(
        &mut self,
        session: &Session,
        shared: &Shared,
    ) -> Option<(NativeWindow, (u32, u32))> {
        self.frames.reset();
        self.texts = text_textures(&self.showing.fonts, shared);
        self.resources.clear();
        self.effects = RuntimeEffects::default();
        self.cache = None;
        self.sources = sources(session, &self.showing, Arc::clone(&self.providers), None);
        self.output.take()?.close()
    }

    fn lost_output(&self) -> bool {
        self.output.as_ref().is_some_and(Output::is_lost)
    }

    fn reopen_after(&mut self, delay: Duration, window: NativeWindow, size: (u32, u32)) {
        self.reopen = Some(Reopen {
            window,
            size,
            due: Instant::now() + delay,
            delay,
        });
    }

    fn give_up_output(&mut self, delay: Duration, session: &Session, shared: &Shared) {
        alpha2_os::diagnostic!("alpha2 preview: the GPU device was lost; opening a new one");
        if let Some((window, size)) = self.drop_output(session, shared) {
            self.reopen_after(delay, window, size);
        }
    }

    fn reopen_due(&mut self, session: &Session, shared: &Arc<Shared>) -> Option<Duration> {
        let Reopen {
            window,
            size,
            delay,
            ..
        } = self.reopen.take_if(|reopen| reopen.is_due())?;
        let next = (delay * 2).clamp(FIRST_REOPEN, LONGEST_REOPEN);
        if let Err((error, window)) = self.open_output(window, size, session, shared) {
            record(shared, error);
            self.reopen_after(next, window, size);
        }
        Some(next)
    }

    const fn playing(&self) -> bool {
        self.run.is_some()
    }

    fn prepare_next_effect(&mut self) -> bool {
        match &self.output {
            Some(output) if output.surface.is_some() && !output.is_lost() => {
                self.effects_ahead.prepare_next(&output.renderer)
            }
            _ => false,
        }
    }

    fn has_surface(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|output| output.surface.is_some())
    }

    fn clock_time(&self) -> MediaTime {
        self.run
            .as_ref()
            .map_or(self.position, |run| self.clock_time_of(run))
    }

    fn clock_time_of(&self, run: &Run) -> MediaTime {
        let time = self.led_time_of(run);
        if self.ticks_ahead_of_sound(run) == 0 {
            return time;
        }
        let (_, end) = run.options.range(self.showing.end, self.showing.frame_rate);
        time.min(MediaTime::from_ticks(end.ticks() - 1))
    }

    fn ticks_ahead_of_sound(&self, run: &Run) -> i64 {
        if self.audio.is_none() || !run.options.audible() || run.gapless {
            return 0;
        }
        i64::from(self.audio_offset_ms.min(0).unsigned_abs()) * alpha2_time::TICKS_PER_SECOND / 1000
    }

    fn led_time_of(&self, run: &Run) -> MediaTime {
        let audio = self.audio.as_ref().filter(|_| run.options.audible());
        audio
            .map_or_else(
                || run.wall(run.now_ms()),
                |audio| {
                    let (start, _) = run.options.range(self.showing.end, self.showing.frame_rate);
                    let first = if run.gapless { start } else { run.from };
                    MediaTime::from_ticks(self.ticks_at(audio.heard_sample())).max(first)
                },
            )
            .max(MediaTime::ZERO)
    }

    fn ticks_at(&self, sample: i64) -> i64 {
        let ticks = i128::from(sample) * i128::from(alpha2_time::TICKS_PER_SECOND)
            / i128::from(self.rate.max(1));
        i64::try_from(ticks).unwrap_or(0)
    }

    fn turn(&mut self) -> Option<Turn> {
        let audible = self.run.as_ref()?.options.audible();
        let heard = self
            .audio
            .as_ref()
            .filter(|_| audible)
            .map_or(Heard::None, |audio| Heard::At {
                tick: self.ticks_at(audio.heard_run_sample()),
                waiting: !audio.buffered(),
            });
        let end = self.showing.end;
        let lead = self.ticks_ahead_of_sound(self.run.as_ref()?);
        let run = self.run.as_mut()?;
        let now = run.now_ms();
        Some(run.turn(now, heard, end, lead))
    }

    fn until_next_frame(&self, frame: i64) -> Duration {
        let Some(run) = self.run.as_ref() else {
            return Duration::ZERO;
        };
        let rate = self.showing.frame_rate;
        let start = |frame: i64| rate.frame_start(frame).map_or(i64::MAX, MediaTime::ticks);
        let (this, mut next) = (start(frame), start(frame.saturating_add(1)));
        let (_, end) = run.options.range(self.showing.end, rate);
        if next >= end.ticks() {
            next = next.saturating_add(self.ticks_ahead_of_sound(run));
        }
        let span = next.saturating_sub(this).max(1);
        let now = self.led_time_of(run).ticks();
        let ahead = if run.options.forward() {
            next.saturating_sub(now)
        } else {
            now.saturating_sub(this).saturating_add(1)
        };
        let ticks = u32::try_from(ahead.clamp(0, span)).unwrap_or(u32::MAX);
        Duration::from_secs_f64(
            (f64::from(ticks) / TICKS_PER_SECOND_F64 / run.options.rate.abs()).min(0.1),
        )
    }

    fn goes_silent(&mut self, reason: String, shared: &Shared) {
        self.audio = None;
        if self.silent_for.as_ref() != Some(&reason) {
            record(shared, format!("{WITHOUT_SOUND}: {reason}"));
            self.silent_for = Some(reason);
        }
    }

    fn offset_audio(&mut self) {
        if let Some(audio) = self.audio.as_mut() {
            audio.set_offset(self.audio_offset_ms);
        }
    }

    fn restart_clock(&mut self, from: MediaTime) {
        let sounding = self.audio.is_some();
        if let Some(run) = self.run.as_mut() {
            *run = Run::new(from, run.options, self.showing.frame_rate);
            run.gapless = run.options.looping && run.options.audible() && sounding;
        }
    }

    fn play_from(&self, options: &PlayOptions) -> MediaTime {
        let (start, end) = options.range(self.showing.end, self.showing.frame_rate);
        let (first, last) = (
            frame_start(self.showing.frame_rate, start),
            last_frame(self.showing.frame_rate, end),
        );
        match options.start_ticks {
            Some(_) if options.forward() => start,
            Some(_) => last,
            None if options.forward() && self.position >= end => start,
            None if !options.forward() && self.position <= first => last,
            None => self.position.clamp(first, last),
        }
    }

    /// Counts the frames between the last one drawn while playing and `time`'s as dropped.
    fn play_frame(&mut self, time: MediaTime, shared: &Shared) {
        let frame = frame_index(self.showing.frame_rate, time);
        if let Some(last) = self.played_frame
            && frame.abs_diff(last) > 1
        {
            shared
                .dropped
                .fetch_add(frame.abs_diff(last) - 1, Ordering::AcqRel);
        }
        self.played_frame = Some(frame);
    }

    fn draw_playing(&mut self, time: MediaTime, session: &Session, shared: &Arc<Shared>) -> i64 {
        let frame = frame_index(self.showing.frame_rate, time);
        if let (Some(run), Some(last)) = (self.run.as_ref(), self.played_frame) {
            let forward = run.options.forward();
            if (forward && frame < last) || (!forward && frame > last) {
                self.played_frame = Some(frame + if forward { -1 } else { 1 });
            }
        }
        if self.played_frame != Some(frame) {
            self.play_frame(time, shared);
            self.position = time;
            let token = shared.render_token();
            self.show(session, shared, &token);
            if self.has_surface() {
                self.look_ahead();
            }
        }
        frame
    }

    fn look_ahead(&mut self) {
        let Some(options) = self.run.as_ref().map(|run| run.options) else {
            return;
        };
        if !options.forward() {
            return;
        }
        let (start, end) = options.range(self.showing.end, self.showing.frame_rate);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "half a second of a playing rate"
        )]
        let played = (TICKS_PER_SECOND_F64 * OPEN_AHEAD.as_secs_f64() * options.rate) as i64;
        let until = MediaTime::from_ticks(self.position.ticks().saturating_add(played));
        let (until, looped) = if options.looping {
            (until, alpha2_time::TimeRange::new(start, end).ok())
        } else {
            (until.min(end), None)
        };
        self.sources
            .open_ahead(&self.showing.snapshot, (self.position, until), looped);
    }

    fn collect_surfaces(&self) {
        if let Some(frames) = self
            .output
            .as_ref()
            .and_then(|output| output.frames.as_ref())
        {
            frames.import.collect();
        }
    }

    fn release_finished_surfaces(&self) {
        if let Some(output) = &self.output
            && output.frames.is_some()
            && output.renderer.reclaim_external_leases().is_ok()
        {
            self.collect_surfaces();
        }
    }

    fn pause_at(&mut self, time: MediaTime, shared: &Shared) {
        self.position = time;
        shared.seeks().position = time.ticks();
        self.held = None;
        self.run = None;
        self.played_frame = None;
        self.sources.cancel_ahead();
        self.quiet_output();
        shared.playing.store(false, Ordering::Release);
        set_sounding(shared, false);
    }

    fn detach(&mut self, ack: SyncSender<()>, generation: u64, seek: Option<i64>, shared: &Shared) {
        self.release_surface();
        self.sources.cancel_ahead();
        if let Some(run) = self.run.take() {
            self.position = run.stop_position(self.clock_time_of(&run), self.showing.end);
        }
        self.held = None;
        self.quiet_output();
        if let Some(ticks) = seek {
            let time = MediaTime::from_ticks(ticks.clamp(0, self.showing.end.ticks()));
            self.position = time;
        }
        shared
            .position
            .store(self.position.ticks(), Ordering::Release);
        shared.seeks().position = self.position.ticks();
        let playing = shared.playing.swap(false, Ordering::AcqRel);
        set_sounding(shared, false);
        if playing {
            shared.events.post(PlayerEvent::Paused {
                position_ticks: self.position.ticks(),
            });
        }
        shared.finish_detach(generation);
        let _ = ack.try_send(());
    }

    fn apply(&mut self, command: Command, session: &Session, shared: &Arc<Shared>) {
        match command {
            Command::Attach {
                window,
                width,
                height,
            } => match self.defer(session) {
                Some(deferred) => {
                    deferred.window = Some((window, width, height));
                    deferred.size = None;
                }
                None => self.attach(window, (width, height), session, shared),
            },
            Command::Detach {
                ack,
                generation,
                seek,
            } => self.detach(ack, generation, seek, shared),
            Command::Resize { width, height } => match self.defer(session) {
                Some(Deferred {
                    window: Some((_, window_width, window_height)),
                    ..
                }) => (*window_width, *window_height) = (width, height),
                Some(deferred) => deferred.size = Some((width, height)),
                None => {
                    self.resize((width, height));
                    self.frames.reset();
                    let token = shared.render_token();
                    self.show(session, shared, &token);
                }
            },
            Command::Seek { ticks, number } => {
                let time = MediaTime::from_ticks(ticks.clamp(0, self.showing.end.ticks()));
                let playing = self.run.as_ref().map(|run| run.options).or(self.held);
                let token = shared.seeks().token_for(number, playing.is_none());
                self.sources.cancel_ahead();
                self.position = time;
                if let Some(options) = playing {
                    self.start_playing(time, options, session, shared);
                }
                self.show(session, shared, &token);
                shared.seeks().finish(number, self.position);
            }
            Command::Update(next, number) => {
                let token = shared.seeks().token_for(number, self.run.is_none());
                self.update(*next, session, shared, &token);
                shared.seeks().finish(number, self.position);
            }
            Command::Play(options) => {
                let from = self.play_from(&options);
                let sounding = self.start_run(from, options, session, shared);
                shared.sounding.store(sounding, Ordering::Release);
                shared.playing.store(true, Ordering::Release);
                shared.events.post(PlayerEvent::Playing { sounding });
            }
            Command::PreviewScale(scale) => {
                self.quality = self.quality.with_resolution_scale(scale);
                if let Some(cache) = self.cache.as_mut() {
                    cache.clear();
                }
                self.frames = FramePlayer::new(self.quality).unwrap_or_default();
                if !self.playing() {
                    let token = shared.render_token();
                    self.show(session, shared, &token);
                }
            }
            Command::AudioOffset(ms) => {
                self.audio_offset_ms = ms;
                self.offset_audio();
            }
            Command::AudioLevels(enabled) => {
                self.levels = enabled;
                if let Some(audio) = self.audio.as_ref() {
                    audio.set_levels(enabled);
                }
            }
            Command::Pause => {
                let playing = shared.playing.load(Ordering::Acquire);
                let end = self.showing.end;
                let time = self.run.as_ref().map_or(self.position.min(end), |run| {
                    run.stop_position(self.clock_time_of(run), end)
                });
                self.pause_at(time, shared);
                let token = shared.render_token();
                self.show(session, shared, &token);
                if playing {
                    shared.events.post(PlayerEvent::Paused {
                        position_ticks: time.ticks(),
                    });
                }
            }
        }
    }

    fn start_playing(
        &mut self,
        from: MediaTime,
        options: PlayOptions,
        session: &Session,
        shared: &Shared,
    ) {
        let sounding = self.start_run(from, options, session, shared);
        set_sounding(shared, sounding);
    }

    fn start_run(
        &mut self,
        from: MediaTime,
        options: PlayOptions,
        session: &Session,
        shared: &Shared,
    ) -> bool {
        if session.paused.is_paused() {
            self.position = from;
            self.held = Some(options);
            return false;
        }
        // Frames from `from` on count: one the clock passes before the first draw (audio that
        // starts a little in) is dropped like any other.
        let step = if options.forward() { -1 } else { 1 };
        self.played_frame = Some(frame_index(self.showing.frame_rate, from) + step);
        self.taken = TakenClock::default();
        self.run = Some(Run::new(from, options, self.showing.frame_rate));
        if !options.audible() {
            self.quiet_output();
            return false;
        }
        self.open_sound(from, options, session, shared);
        self.restart_clock(from);
        self.audio.is_some()
    }

    fn sample_at(&self, time: MediaTime) -> i64 {
        let sample = i128::from(time.ticks()) * i128::from(self.rate)
            / i128::from(alpha2_time::TICKS_PER_SECOND);
        i64::try_from(sample).unwrap_or(0)
    }

    /// Renders and presents the frame at the position unless `cancel` stops it first, which is
    /// neither counted nor an error. While the session is paused, the frame waits for the resume.
    fn show(&mut self, session: &Session, shared: &Arc<Shared>, cancel: &CancelToken) {
        if self.defer(session).is_some() {
            return;
        }
        #[cfg(all(test, target_os = "ios"))]
        if shared.lose_device.swap(false, Ordering::AcqRel)
            && let Some(output) = self.output.as_ref()
        {
            output.gpu.device().destroy();
            let _ = output.gpu.poll(wgpu::PollType::wait_indefinitely());
        }
        if self.lost_output() {
            self.give_up_output(Duration::ZERO, session, shared);
        }
        let mut next = self.reopen_due(session, shared);
        let mut rendered = self.render(session, shared, cancel);
        if std::mem::take(&mut self.sources_lost_device) || self.lost_output() {
            self.give_up_output(next.unwrap_or_default(), session, shared);
            if next.is_none() && !cancel.is_cancelled() {
                next = self.reopen_due(session, shared);
                rendered = self.render(session, shared, cancel);
                if std::mem::take(&mut self.sources_lost_device) || self.lost_output() {
                    self.give_up_output(next.unwrap_or_default(), session, shared);
                }
            }
        }
        match rendered {
            Ok(()) => {}
            Err(_) if cancel.is_cancelled() => {
                if let Some(cache) = self.cache.as_mut() {
                    cache.unpin();
                }
            }
            Err(error) => record(shared, error),
        }
        for (source, dropped) in self.sources.dropped_layers() {
            if self.dropped_named.insert(source.clone()) {
                alpha2_os::diagnostic!(
                    "alpha2 preview: source {source} draws opaque ({}): {}",
                    dropped.code,
                    dropped.reason
                );
            }
        }
    }

    fn render(
        &mut self,
        session: &Session,
        shared: &Shared,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        if !self.has_surface() {
            shared
                .position
                .store(self.position.ticks(), Ordering::Release);
            return Ok(());
        }
        if self.output.is_none() || self.cache.is_none() || cancel.is_cancelled() {
            return Ok(());
        }
        let time = self.position;
        let size = self
            .quality
            .render_size(&self.showing.project().settings)
            .map_err(|error| error.to_string())?;
        #[cfg(all(test, any(target_os = "android", target_os = "ios")))]
        {
            *shared
                .rendered
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some((size.width, size.height));
        }
        self.fill(session, size, time, cancel)?;
        let (Some(output), Some(cache)) = (self.output.as_ref(), self.cache.as_mut()) else {
            return Ok(());
        };
        let showing = &self.showing;
        let snapshot = &showing.snapshot;
        self.texts
            .prepare_at(&output.renderer, snapshot, time, size)
            .map_err(|error| error.to_string())?;
        let provider = FramesWithText::new(cache.provider(), &self.texts);
        let frame = self
            .frames
            .render_at(snapshot, &output.renderer, &provider, time)
            .map_err(|error| self.effects.explain(&error))?;
        if cancel.is_cancelled() {
            cache.unpin();
            return Ok(());
        }
        // A frame the window did not take (not ready, occluded, being rebuilt) is dropped.
        let presented = match frame.texture {
            Some(texture) => output.present(texture)?,
            None => false,
        };
        let count = if presented {
            &shared.presented
        } else {
            &shared.dropped
        };
        count.fetch_add(1, Ordering::AcqRel);
        cache.unpin();
        shared.revision.store(showing.revision, Ordering::Release);
        shared.position.store(time.ticks(), Ordering::Release);
        if presented {
            shared.events.post(PlayerEvent::Frame {
                position_ticks: time.ticks(),
                revision: showing.revision,
                exact: !frame.repeated && frame.missing_sources.is_empty(),
            });
        }
        Ok(())
    }

    fn fill(
        &mut self,
        session: &Session,
        size: alpha2_render::RenderSize,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        let (Some(output), Some(cache)) = (self.output.as_ref(), self.cache.as_mut()) else {
            return Ok(());
        };
        let color = alpha2_engine::color_policy(&self.showing.project().settings.color);
        let mut needs = self
            .showing
            .snapshot
            .frame_needs(time)
            .map_err(|error| error.to_string())?;
        let reads = decode_reads(&needs);
        if let Some(back) = went_back(&self.reads, &reads) {
            self.sought_back = back;
        }
        self.reads = reads;
        if self.run.as_ref().is_some_and(|run| run.options.forward()) {
            self.sources.park_finished(time);
        }
        self.index += 1;
        cache.follow(
            &session.budget,
            alpha2_host_pipeline::export::SourceFrames::held_bytes(&self.sources),
        );
        ExportRenderer::Gpu(&output.renderer).keep_pictures(&session.budget, size);
        cache.keep_passed(passed_share(
            self.run.as_ref().map(|run| run.options),
            self.sought_back,
            session.budget.bytes(),
        ));
        loop {
            if let Err(error) = cache.fill(
                ExportRenderer::Gpu(&output.renderer),
                size,
                color,
                (self.index, &needs),
                &mut self.sources,
                cancel,
            ) {
                self.sources_lost_device = matches!(
                    error,
                    ExportError::Render {
                        code: alpha2_engine::ErrorCode::GpuDeviceLost,
                        ..
                    }
                );
                return Err(error.to_string());
            }
            let Some(source) = cache.refuted_cover(&self.showing.snapshot, &needs) else {
                break;
            };
            self.opaque.withdraw(
                &source,
                Arc::make_mut(&mut self.showing.snapshot),
                &asset_paths(&self.showing.request),
            );
            needs = self
                .showing
                .snapshot
                .frame_needs(time)
                .map_err(|error| error.to_string())?;
            self.reads = decode_reads(&needs);
        }
        Ok(())
    }

    fn read_as(&mut self, next: &Showing, stale: &HashSet<SourceId>, session: &Session) {
        self.sources.forget(stale);
        self.sources
            .retain_cursors(|cursor| next.reads.knows(cursor));
        let frames = self
            .output
            .as_ref()
            .and_then(|output| output.frames.as_ref());
        self.sources
            .set_shared_opener(opener(session, next, frames));
        self.sources
            .set_session_limit(next.decoder_peak + crate::export::SPARE_SESSIONS);
        self.sources.set_reads(Arc::clone(&next.reads));
    }

    fn update(
        &mut self,
        mut next: Showing,
        session: &Session,
        shared: &Arc<Shared>,
        token: &CancelToken,
    ) {
        next.stamp_files();
        next.state_opaque_sources(&mut self.opaque, &shared.stop);
        let (before, after) = (self.showing.given(), next.given());
        let mut stale = stale_sources(&before, &after);
        let changed_frames = self.providers.changed_frames();
        stale.extend(sources_with_replaced_files(
            &self.showing,
            &next,
            &changed_frames,
        ));
        let all_frames = matches!(
            alpha2_engine::stale_presentations(self.showing.project(), next.project()),
            StalePresentations::All
        );
        if providers_changed(&before, &after, &stale) {
            stale.extend(provider_specs(before.project()).into_keys().cloned());
            self.providers = Arc::new(next.providers());
            self.sources.set_providers(Arc::clone(&self.providers));
        } else {
            self.providers.share_budget(next.kept_peak);
        }
        if let Some(cache) = self.cache.as_mut() {
            if all_frames {
                cache.clear();
            } else {
                cache.release_sources(&stale);
            }
        }
        self.read_as(&next, &stale, session);
        self.dropped_named.retain(|source| !stale.contains(source));
        if let Some(output) = self.output.as_ref() {
            register_resources(&mut self.resources, &output.renderer, &next, shared);
            self.effects
                .apply(Some(&output.renderer), next.effects.clone());
        }
        if !same_fonts(&self.showing.fonts, &next.fonts) {
            self.texts = text_textures(&next.fonts, shared);
        }
        let quality = preview_quality(&next.request, Some(self.quality.resolution_scale));
        if quality.resolution_scale.to_bits() != self.quality.resolution_scale.to_bits()
            && let Some(cache) = self.cache.as_mut()
        {
            cache.clear();
        }
        self.quality = quality;
        self.frames = FramePlayer::new(quality).unwrap_or_default();
        let playing = self.run.as_ref().map(|run| run.options);
        let now = if playing.is_some() {
            self.clock_time()
        } else {
            self.position
        };
        let rate = next.project().settings.sample_rate;
        let previous_rate = self.showing.frame_rate;
        let previous_end = self.showing.end;
        let gains_audio = self.audio.is_none()
            && playing.is_some()
            && sound_changed(&self.showing, &next, &stale);
        self.showing = next;
        self.effects_ahead = EffectsAhead::of(&self.showing.snapshot);
        let end = self.showing.end;
        let time = now.min(end).max(MediaTime::ZERO);
        self.position = time;
        if end == MediaTime::ZERO && (self.run.is_some() || self.held.is_some()) {
            self.end_emptied(rate, session, shared, token);
            return;
        }
        if rate == self.rate {
            let had_audio = self.audio.is_some();
            if !audible(self.showing.project()) {
                self.audio = None;
            } else if let Err(error) = self.replace_audio(session, &stale) {
                self.goes_silent(error, shared);
            }
            if let Some(options) = playing {
                let previous = (previous_end, previous_rate);
                self.follow_update(
                    options,
                    now,
                    previous,
                    (had_audio, gains_audio),
                    session,
                    shared,
                );
            }
            if self.audio.is_none() {
                set_sounding(shared, false);
            }
        } else {
            self.rate = rate;
            self.audio = None;
            if let Some(options) = playing {
                self.start_playing(time, options, session, shared);
            }
        }
        if playing.is_none() {
            self.show(session, shared, token);
        }
    }

    fn follow_update(
        &mut self,
        options: PlayOptions,
        now: MediaTime,
        (previous_end, previous_rate): (MediaTime, FrameRate),
        (had_audio, gains_audio): (bool, bool),
        session: &Session,
        shared: &Shared,
    ) {
        let rate = self.showing.frame_rate;
        let range = options.range(self.showing.end, rate);
        let time = now.min(self.showing.end).max(MediaTime::ZERO);
        let in_range = now.clamp(range.0, last_frame(rate, range.1));
        let range_moved = options.looping && options.range(previous_end, previous_rate) != range;
        let opens_audio = gains_audio && options.audible() && audible(self.showing.project());
        if range_moved || opens_audio {
            let target = if range_moved { in_range } else { time };
            self.start_playing(target, options, session, shared);
            return;
        }
        if now < range.0 || now >= range.1 {
            let step = if options.forward() { -1 } else { 1 };
            self.played_frame = Some(frame_index(rate, in_range) + step);
            self.restart_clock(in_range);
        } else if rate != previous_rate {
            self.played_frame = Some(frame_index(rate, time));
            self.restart_clock(time);
        }
        if had_audio && self.audio.is_none() {
            self.restart_clock(time);
        }
    }

    fn end_emptied(
        &mut self,
        rate: u32,
        session: &Session,
        shared: &Arc<Shared>,
        token: &CancelToken,
    ) {
        self.rate = rate;
        self.audio = None;
        self.pause_at(MediaTime::ZERO, shared);
        shared.events.post(PlayerEvent::Ended { position_ticks: 0 });
        self.show(session, shared, token);
    }

    fn replace_audio(&self, session: &Session, stale: &HashSet<SourceId>) -> Result<(), String> {
        let (Some(audio), Some(decoders)) = (self.audio.as_ref(), session.audio.as_ref()) else {
            return Ok(());
        };
        let open = crate::export::audio_opener(
            self.showing.project(),
            &asset_paths(&self.showing.request),
            Arc::clone(decoders),
            self.rate,
            None,
        )
        .map_err(|error| error.to_string())?;
        let stale = stale.clone();
        audio.replace(Arc::clone(&self.showing.snapshot), move |sources| {
            sources.rebind(Arc::clone(&open), |source| !stale.contains(source));
        });
        Ok(())
    }
}

fn audible(project: &Project) -> bool {
    project
        .sources
        .iter()
        .any(alpha2_model::MediaSource::is_audible)
}

fn sound_changed(previous: &Showing, next: &Showing, stale: &HashSet<SourceId>) -> bool {
    let inputs = sound_inputs(next);
    inputs != sound_inputs(previous)
        || inputs.iter().any(|(source, _)| stale.contains(source))
        || !next.snapshot.has_audio_graph_of(&previous.snapshot)
}

fn sound_inputs(showing: &Showing) -> BTreeSet<(SourceId, Option<&String>)> {
    showing
        .project()
        .used_sources()
        .into_iter()
        .filter(|source| source.is_audible())
        .map(|source| {
            let path = showing.request.assets.get(source.id.as_str());
            (source.id.clone(), path)
        })
        .collect()
}

fn asset_paths(request: &PlayerRequest) -> HashMap<String, PathBuf> {
    request
        .assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect()
}

fn effect_asset_paths(request: &PlayerRequest) -> HashMap<String, PathBuf> {
    request
        .effect_assets
        .iter()
        .map(|(id, path)| (id.clone(), PathBuf::from(path)))
        .collect()
}

fn text_textures(fonts: &[LoadedFont], shared: &Shared) -> TextTextures {
    crate::export::text_textures(fonts).unwrap_or_else(|error| {
        record(shared, error.to_string());
        TextTextures::new()
    })
}

fn passed_share(playing: Option<PlayOptions>, sought_back: bool, budget: u64) -> u64 {
    match playing {
        Some(options) if !options.forward() => budget,
        None if sought_back => budget / 2,
        _ => 0,
    }
}

/// The decode side of a preview: one stream per source and cursor, opened on first use and kept
/// while the preview lives, the least recently read closed past the timeline's peak of cursors
/// reading at once plus a spare. With `frames`, hardware-decoded frames stay on the GPU.
fn sources(
    session: &Session,
    showing: &Showing,
    providers: Arc<ProviderMedia>,
    frames: Option<&GpuFrames>,
) -> StreamSources<BoxedOpener> {
    let sources = StreamSources::shared(opener(session, showing, frames))
        .with_providers(providers)
        .with_reads(Arc::clone(&showing.reads))
        .with_session_limit(showing.decoder_peak + crate::export::SPARE_SESSIONS);
    match frames {
        Some(frames) => sources.with_surface_import(Arc::clone(&frames.import)),
        None => sources,
    }
}

fn opener(session: &Session, showing: &Showing, frames: Option<&GpuFrames>) -> SharedOpener {
    let assets = asset_paths(&showing.request);
    let video = frames
        .map(|frames| Arc::clone(&frames.decoders))
        .or_else(|| session.video.clone());
    Arc::new(crate::export::source_opener(
        showing.project(),
        assets,
        video,
        session.preference,
    ))
}

/// The project's audio on the default output from project sample `sample`, its sources read in
/// windows of at most [`PREVIEW_AUDIO_BYTES`] as the mix reaches them; `None` for a project
/// without audible sources or a build without audio decoders.
///
/// # Errors
/// A source without an asset, or no output to open.
fn open_audio(
    session: &Session,
    showing: &Showing,
    sample: i64,
    looped: Option<(i64, i64)>,
    levels: bool,
) -> Result<Option<PreviewAudio<AudioWindows>>, String> {
    let Some(decoders) = session.audio.as_ref() else {
        return Ok(None);
    };
    if !audible(showing.project()) {
        return Ok(None);
    }
    let assets = asset_paths(&showing.request);
    let sources = crate::export::audio_windows(
        showing.project(),
        &assets,
        Arc::clone(decoders),
        (showing.project().settings.sample_rate, PREVIEW_AUDIO_BYTES),
        None,
    )
    .map_err(|error| error.to_string())?;
    PreviewAudio::start(
        Arc::clone(&showing.snapshot),
        sources,
        sample,
        looped,
        levels,
    )
    .map(Some)
    .map_err(|error| error.to_string())
}

fn register_resources(
    registered: &mut HashMap<String, String>,
    renderer: &Renderer,
    showing: &Showing,
    shared: &Shared,
) {
    let effect_assets = effect_asset_paths(&showing.request);
    let wanted = showing
        .project()
        .effect_resources
        .iter()
        .map(|resource| {
            let path = effect_assets.get(resource.id.as_str());
            let file = path.and_then(|path| showing.files.of_path(path));
            (
                resource.id.as_str(),
                format!("{resource:?} {path:?} {file:?}"),
            )
        })
        .collect::<HashMap<_, _>>();
    registered.retain(|id, declared| {
        let kept = wanted.get(id.as_str()) == Some(declared);
        if !kept {
            renderer.unregister_effect_resource(id);
        }
        kept
    });
    let unregistered = showing
        .project()
        .effect_resources
        .iter()
        .filter(|resource| !registered.contains_key(resource.id.as_str()))
        .collect::<Vec<_>>();
    for resource in crate::export::read_resources(unregistered, &effect_assets) {
        let read = resource.and_then(|(id, data)| {
            renderer
                .register_lut3d(id, &data)
                .map(|()| id)
                .map_err(|error| format!("effect resource {id}: {error}"))
        });
        match read {
            Ok(id) => {
                registered.insert(id.to_owned(), wanted[id].clone());
            }
            Err(error) => record(shared, error),
        }
    }
}

fn set_sounding(shared: &Shared, sounding: bool) {
    if shared.sounding.swap(sounding, Ordering::AcqRel) != sounding
        && shared.playing.load(Ordering::Acquire)
    {
        shared.events.post(PlayerEvent::Playing { sounding });
    }
}

fn record(shared: &Shared, error: String) {
    alpha2_os::diagnostic!("alpha2 preview: {error}");
    *shared.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(error.clone());
    shared.events.post(PlayerEvent::Failed { message: error });
}

#[cfg(all(test, target_os = "linux"))]
#[path = "player_cover_tests.rs"]
mod cover_tests;
#[cfg(test)]
#[path = "player_cut_tests.rs"]
mod cut_tests;
#[cfg(test)]
#[path = "player_end_tests.rs"]
mod end_tests;
#[cfg(test)]
#[path = "player_files_tests.rs"]
mod files_tests;
#[cfg(test)]
#[path = "player_parts_tests.rs"]
mod parts_tests;
#[cfg(test)]
#[path = "player_sound_tests.rs"]
mod sound_tests;

#[cfg(test)]
#[path = "player_effects_tests.rs"]
mod effects_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_update::cut::By;

    #[test]
    fn passed_frames_take_the_whole_budget_playing_backward_and_half_after_a_seek_back() {
        let backward = PlayOptions {
            rate: -1.0,
            ..PlayOptions::default()
        };
        assert_eq!(passed_share(Some(backward), false, 1000), 1000);
        assert_eq!(passed_share(Some(backward), true, 1000), 1000);
        assert_eq!(passed_share(None, true, 1000), 500);
        assert_eq!(passed_share(None, false, 1000), 0);
        assert_eq!(passed_share(Some(PlayOptions::default()), true, 1000), 0);
    }

    fn names(commands: &[Command]) -> Vec<String> {
        commands
            .iter()
            .map(|command| match command {
                Command::Attach { width, .. } => format!("attach {width}"),
                Command::Detach {
                    seek: Some(ticks), ..
                } => format!("detach seek {ticks}"),
                Command::Detach { seek: None, .. } => "detach".into(),
                Command::Resize { width, .. } => format!("resize {width}"),
                Command::Seek { ticks, .. } => format!("seek {ticks}"),
                Command::Update(showing, _) => format!("update {}", showing.revision),
                Command::Play(_) => "play".into(),
                Command::Pause => "pause".into(),
                Command::AudioLevels(enabled) => format!("levels {enabled}"),
                Command::AudioOffset(ms) => format!("offset {ms}"),
                Command::PreviewScale(scale) => format!("scale {scale}"),
            })
            .collect()
    }

    const fn seek(ticks: i64) -> Command {
        Command::Seek { ticks, number: 0 }
    }

    pub(super) const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;

    fn cursor(clip: &str) -> DecodeCursorKey {
        (
            SourceId::new("a").expect("id"),
            alpha2_model::ClipId::new(clip).expect("id"),
            None,
        )
    }

    fn at(ticks: i64) -> Reads {
        vec![(cursor("clip"), MediaTime(ticks))]
    }

    #[test]
    fn a_decode_in_flight_goes_on_for_reads_ahead_within_the_gap() {
        let two = |first: i64, second: i64| {
            vec![
                (cursor("clip"), MediaTime(first)),
                (cursor("other"), MediaTime(second)),
            ]
        };
        let goes_on = |next: &Reads| decode_goes_on(&at(SECOND), next);
        assert!(goes_on(&at(SECOND)));
        assert!(goes_on(&at(SECOND + 1)));
        assert!(goes_on(&at(3 * SECOND)));
        assert!(goes_on(&two(SECOND, 0)));
        assert!(!goes_on(&at(3 * SECOND + 1)));
        assert!(!goes_on(&at(SECOND - 1)));
        assert!(!goes_on(&vec![(cursor("other"), MediaTime(SECOND))]));
        assert!(decode_goes_on(&two(SECOND, SECOND), &at(SECOND)));
        assert!(!decode_goes_on(&two(SECOND, SECOND), &two(SECOND, 0)));
        assert!(decode_goes_on(&Reads::new(), &at(SECOND)));
    }

    #[test]
    fn a_seek_elsewhere_cancels_the_one_in_flight() {
        for elsewhere in [SECOND - 1, 0, 3 * SECOND + 1, 60 * SECOND] {
            let mut seeks = Seeks::default();
            let first = seeks.request(Some(at(SECOND)));
            let drawing = seeks.token_for(first, true);
            assert!(!drawing.is_cancelled());
            let next = seeks.request(Some(at(elsewhere)));
            assert!(drawing.is_cancelled(), "a seek to {elsewhere}");
            assert!(!seeks.token_for(next, true).is_cancelled());
        }
        let mut seeks = Seeks::default();
        let first = seeks.request(Some(at(SECOND)));
        let drawing = seeks.token_for(first, true);
        seeks.request(Some(at(2 * SECOND)));
        assert!(!drawing.is_cancelled(), "ahead within the gap");
    }

    #[test]
    fn the_token_a_queued_seek_runs_with_is_the_newest() {
        let mut seeks = Seeks::default();
        let first = seeks.request(Some(at(SECOND)));
        let drawing = seeks.token_for(first, true);
        let skipped = seeks.request(Some(at(SECOND + 10)));
        let newest = seeks.request(Some(at(SECOND + 20)));
        seeks.finish(first, MediaTime(SECOND));
        assert!(!drawing.is_cancelled(), "finished while newer seeks queued");
        assert!(seeks.token_for(skipped, true).is_cancelled());
        let token = seeks.token_for(newest, true);
        assert!(!token.is_cancelled(), "the newest goes on");

        let mut seeks = Seeks::default();
        let first = seeks.request(Some(at(SECOND)));
        let drawing = seeks.token_for(first, true);
        let queued = seeks.request(Some(at(2 * SECOND)));
        let media_changed = seeks.request(None);
        assert!(drawing.is_cancelled(), "its media is not read any more");
        assert!(seeks.token_for(queued, true).is_cancelled());
        let update = seeks.token_for(media_changed, true);
        assert!(!update.is_cancelled());
        let after = seeks.request(Some(at(3 * SECOND)));
        assert!(update.is_cancelled(), "what it reads is not known");
        assert!(!seeks.token_for(after, true).is_cancelled());

        let mut seeks = Seeks::default();
        let playing = seeks.request(Some(at(SECOND)));
        let drawn = seeks.token_for(playing, false);
        seeks.request(Some(at(SECOND + 10)));
        assert!(
            drawn.is_cancelled(),
            "a seek while playing is never in flight"
        );
    }

    const fn resize(width: u32) -> Command {
        Command::Resize { width, height: 1 }
    }

    fn detach() -> (Command, Receiver<()>) {
        let (tx, rx) = mpsc::sync_channel(1);
        (
            Command::Detach {
                ack: tx,
                generation: 0,
                seek: None,
            },
            rx,
        )
    }

    #[test]
    fn update_does_not_cancel_render_token_but_detach_cancels_and_resets_it() {
        let shared = Shared::default();
        let playing = shared.render_token();
        let update = shared.seeks().supersede();
        let update_token = shared.seeks().token_for(update, true);
        assert!(!playing.is_cancelled());
        assert!(!update_token.is_cancelled());
        let seek_number = shared.seeks().request(Some(at(SECOND)));
        let seek_token = shared.seeks().token_for(seek_number, true);
        assert!(!playing.is_cancelled());
        assert!(update_token.is_cancelled());

        let first = shared.cancel_for_detach();
        shared.seeks().supersede();
        assert!(playing.is_cancelled());
        assert!(seek_token.is_cancelled());
        assert!(shared.render_token().is_cancelled());

        let second = shared.cancel_for_detach();
        shared.finish_detach(first);
        assert!(shared.render_token().is_cancelled());
        shared.finish_detach(second);
        assert!(!shared.render_token().is_cancelled());

        let (player, _dropped) = player_with_surface(Duration::ZERO);
        let in_flight = player.shared.render_token();
        let update = player.shared.seeks().supersede();
        let in_flight_update = player.shared.seeks().token_for(update, true);
        assert!(!in_flight.is_cancelled());
        assert!(!in_flight_update.is_cancelled());
        player.detach_window();
        assert!(in_flight.is_cancelled());
        assert!(in_flight_update.is_cancelled());
        assert!(!player.shared.render_token().is_cancelled());
        player.end();
        assert!(player.shared.render_token().is_cancelled());
    }

    #[test]
    fn coalescing_keeps_the_last_seek_and_resize_and_the_order_of_the_rest() {
        let (detach_cmd, _rx) = detach();
        let commands = vec![
            seek(1),
            resize(10),
            Command::Play(PlayOptions::default()),
            seek(2),
            resize(20),
            detach_cmd,
            seek(3),
            Command::Pause,
        ];
        assert_eq!(
            names(&coalesce(commands)),
            ["detach seek 2", "seek 3", "pause"]
        );
        let (detach_cmd, _rx) = detach();
        assert_eq!(
            names(&coalesce(vec![
                Command::Play(PlayOptions::default()),
                Command::Pause,
                detach_cmd
            ])),
            ["pause", "detach"]
        );
        assert_eq!(names(&coalesce(vec![seek(4)])), ["seek 4"]);
        assert_eq!(
            names(&coalesce(vec![
                Command::AudioLevels(true),
                Command::AudioOffset(1),
                Command::Pause,
                Command::AudioOffset(2),
                Command::AudioLevels(false)
            ])),
            ["pause", "offset 2", "levels false"]
        );
    }

    #[test]
    fn queued_seek_before_detach_keeps_newest_target_and_drops_resize() {
        let (first_detach, first_rx) = detach();
        let (second_detach, second_rx) = detach();
        let coalesced = coalesce(vec![
            seek(10),
            resize(100),
            Command::Play(PlayOptions::default()),
            first_detach,
            seek(20),
            resize(200),
            second_detach,
            seek(30),
            resize(300),
        ]);
        assert_eq!(
            names(&coalesced),
            ["detach", "detach seek 20", "seek 30", "resize 300"]
        );
        assert_eq!(first_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(second_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    #[test]
    fn seek_then_detach_preserves_target_position_for_resume() {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let shown = showing(&[("a", "a.mp4")], &[], 0);
        let session = Session {
            video: engine.video_backends(),
            audio: engine.audio_backends(),
            preference: engine.decode_preference(),
            gpu_frames: engine.gpu_frames_allowed(),
            paused: engine.pause_gate(),
            budget: engine.frame_budget(PREVIEW_FRAME_BYTES),
        };
        let shared = Arc::new(Shared::default());
        shared
            .content_end
            .store(shown.end.ticks(), Ordering::Release);
        let mut state = State::new(&session, shown, &shared);
        let (tx, rx) = mpsc::channel();
        let (detach_cmd, ack_rx) = detach();
        tx.send(seek(60_000)).expect("send second seek");
        tx.send(detach_cmd).expect("send detach");
        assert!(apply_queued(
            seek(30_000),
            &rx,
            &mut state,
            &session,
            &shared
        ));
        assert_eq!(ack_rx.try_recv(), Ok(()));
        assert_eq!(state.position, MediaTime::from_ticks(60_000));
        assert_eq!(shared.position.load(Ordering::Acquire), 60_000);
        assert_eq!(
            state.play_from(&PlayOptions::default()),
            MediaTime::from_ticks(60_000)
        );
        state.apply(Command::Play(PlayOptions::default()), &session, &shared);
        assert_eq!(
            state.run.as_ref().expect("resumed playback").from,
            MediaTime::from_ticks(60_000)
        );
    }

    #[test]
    fn detach_window_timeout_sets_last_error_and_posts_failed_event() {
        struct Capture(Sender<PlayerEvent>);
        impl PlayerListener for Capture {
            fn on_event(
                &self,
                event: PlayerEvent,
            ) -> Result<(), crate::diagnostics::ListenerFailure> {
                let _ = self.0.send(event);
                Ok(())
            }

            fn on_end(&self) -> Result<(), crate::diagnostics::ListenerFailure> {
                Ok(())
            }
        }

        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let (player, dropped) =
            player_with_gated_surface(Duration::ZERO, Some(Arc::clone(&release)));
        let (tx, rx) = mpsc::channel();
        player.set_listener(Some(Arc::new(Capture(tx))));
        player.detach_window_within(Duration::from_millis(20));

        let last_error = player.last_error().expect("timeout must set last_error");
        assert!(
            last_error.contains("detach_window timed out"),
            "{last_error}"
        );
        let event = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Failed event for detach timeout");
        assert!(
            matches!(
                event,
                PlayerEvent::Failed { ref message } if message.contains("detach_window timed out")
            ),
            "expected Failed event for detach timeout: {event:?}"
        );
        {
            let (lock, cvar) = &*release;
            *lock.lock().expect("release gate") = true;
            cvar.notify_all();
        }
        player.end();
        assert!(dropped.load(Ordering::Acquire));
    }

    fn player_with_surface(delay_before_drop: Duration) -> (Arc<Player>, Arc<AtomicBool>) {
        player_with_gated_surface(delay_before_drop, None)
    }

    fn player_with_gated_surface(
        delay_before_drop: Duration,
        release: Option<Arc<(Mutex<bool>, Condvar)>>,
    ) -> (Arc<Player>, Arc<AtomicBool>) {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let dropped = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared::default());
        *shared.test_surface.lock().expect("test surface") = Some(TestSurface {
            dropped: Arc::clone(&dropped),
            delay_before_drop,
            release,
        });
        let player = Player::spawn(
            engine,
            PlayerRequest {
                project_json: project_json(&[]),
                ..PlayerRequest::default()
            },
            shared,
        )
        .expect("player");
        (player, dropped)
    }

    pub(super) fn silent_wav(path: &std::path::Path) {
        let frames: u32 = 48_000;
        let bytes = frames * 4;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend([1, 0, 2, 0]);
        wav.extend(48_000_u32.to_le_bytes());
        wav.extend(192_000_u32.to_le_bytes());
        wav.extend([4, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        wav.resize(wav.len() + bytes as usize, 0);
        std::fs::write(path, wav).expect("wav");
    }

    #[test]
    fn an_update_that_supplies_a_missing_audio_asset_starts_the_sound() {
        let _turn = super::sound_tests::output_turn();
        let tests = crate::extract_cases::tests_dir();
        let wav = std::env::temp_dir().join(format!(
            "alpha2-mobile-{}-preview-silence.wav",
            std::process::id()
        ));
        silent_wav(&wav);
        let showing = |audio: bool, revision: u64| {
            let mut assets = HashMap::from([(
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            )]);
            if audio {
                assets.insert(
                    "audio-source".to_owned(),
                    wav.to_string_lossy().into_owned(),
                );
            }
            Showing::new(
                PlayerRequest {
                    project_json: std::fs::read_to_string(
                        tests.join("cases/host-audio-export-project.json"),
                    )
                    .expect("project"),
                    assets,
                    ..PlayerRequest::default()
                },
                Vec::new(),
                revision,
            )
            .expect("loads")
        };
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = Session {
            video: engine.video_backends(),
            audio: Some(Arc::new(alpha2_host_media::audio_stream::WithPcm(
                alpha2_host_media::audio_stream::PcmOnly,
            ))),
            preference: engine.decode_preference(),
            gpu_frames: engine.gpu_frames_allowed(),
            paused: engine.pause_gate(),
            budget: engine.frame_budget(PREVIEW_FRAME_BYTES),
        };
        let shared = Arc::new(Shared::default());
        let mut heard = State::new(&session, showing(true, 0), &shared);
        heard.apply(Command::Play(PlayOptions::default()), &session, &shared);
        let output = heard.audio.is_some();
        drop(heard);
        if !output {
            std::fs::remove_file(&wav).expect("cleanup");
            eprintln!("no audio output opens here; skipped");
            return;
        }
        let shared = Arc::new(Shared::default());
        let mut state = State::new(&session, showing(false, 0), &shared);
        state.apply(Command::Play(PlayOptions::default()), &session, &shared);
        let before = state.audio.is_some();
        state.apply(
            Command::Update(Box::new(showing(true, 1)), 0),
            &session,
            &shared,
        );
        let (after, sounding) = (
            state.audio.is_some(),
            shared.sounding.load(Ordering::Acquire),
        );
        drop(state);
        std::fs::remove_file(&wav).expect("cleanup");
        assert!(!before, "the missing asset plays silent at first");
        assert!(
            after && sounding,
            "after the update supplies the asset: audio {after}, sounding {sounding}"
        );
    }

    #[test]
    fn an_update_that_removes_every_sound_plays_on_by_the_wall_clock() {
        let _turn = super::sound_tests::output_turn();
        let tests = crate::extract_cases::tests_dir();
        let wav = std::env::temp_dir().join(format!(
            "alpha2-mobile-{}-preview-unsounded.wav",
            std::process::id()
        ));
        silent_wav(&wav);
        let mut project: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
                .expect("project"),
        )
        .expect("JSON");
        let assets = HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "audio-source".to_owned(),
                wav.to_string_lossy().into_owned(),
            ),
        ]);
        let showing = |project: &serde_json::Value, revision: u64| {
            Showing::new(
                PlayerRequest {
                    project_json: project.to_string(),
                    assets: assets.clone(),
                    ..PlayerRequest::default()
                },
                Vec::new(),
                revision,
            )
            .expect("loads")
        };
        let sounded = showing(&project, 0);
        project["sources"]
            .as_array_mut()
            .expect("sources")
            .retain(|source| source["kind"] != "audio");
        project["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks")
            .retain(|track| track["kind"] != "audio");
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = Session {
            audio: Some(Arc::new(alpha2_host_media::audio_stream::WithPcm(
                alpha2_host_media::audio_stream::PcmOnly,
            ))),
            ..test_session(&engine)
        };
        let shared = Arc::new(Shared::default());
        let mut state = State::new(&session, sounded, &shared);
        state.apply(Command::Play(PlayOptions::default()), &session, &shared);
        if state.audio.is_none() {
            drop(state);
            std::fs::remove_file(&wav).expect("cleanup");
            eprintln!("no audio output opens here; skipped");
            return;
        }
        state.apply(
            Command::Update(Box::new(showing(&project, 1)), 0),
            &session,
            &shared,
        );
        let silenced = (
            state.audio.is_some(),
            shared.sounding.load(Ordering::Acquire),
        );
        let before = state.clock_time();
        std::thread::sleep(Duration::from_millis(50));
        let after = state.clock_time();
        drop(state);
        std::fs::remove_file(&wav).expect("cleanup");
        assert_eq!(silenced, (false, false), "audio stream, sounding");
        assert!(after > before, "the clock stays at {before:?}");
    }

    #[test]
    fn playing_without_a_window_advances_and_ends_at_the_range_end() {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let player = Player::new(
            engine,
            PlayerRequest {
                project_json: project_json(&[("a", "a.mp4")]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let end = SECOND / 4;
        player
            .play_with(PlayOptions {
                start_ticks: Some(0),
                end_ticks: Some(end),
                ..PlayOptions::default()
            })
            .expect("plays");
        let deadline = Instant::now() + Duration::from_secs(2);
        while !player.is_playing() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(player.is_playing(), "playing starts");
        while player.is_playing() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let (playing, position) = (player.is_playing(), player.position_ticks());
        player.end();
        assert!(
            !playing && position > 0 && position < end,
            "playing {playing} at {position} two seconds after a quarter-second range began"
        );
    }

    #[test]
    fn detach_window_does_not_return_until_surface_is_dropped() {
        let (player, dropped) = player_with_surface(Duration::from_millis(80));
        let started = Instant::now();
        player.detach_window();
        assert!(dropped.load(Ordering::Acquire));
        assert!(started.elapsed() >= Duration::from_millis(70));
        player.end();
    }

    #[test]
    fn concurrent_detach_window_and_end_never_deadlock_and_drop_surface_before_detach_returns() {
        for iteration in 0..20 {
            let (player, dropped) = player_with_surface(Duration::from_millis(10));
            if iteration % 2 == 0 {
                player.seek(1_000);
                player.resize(32, 32);
            }
            let barrier = Arc::new(std::sync::Barrier::new(2));
            let (done_tx, done_rx) = mpsc::channel();
            let detach_thread = {
                let (player, dropped, barrier, done_tx) = (
                    Arc::clone(&player),
                    Arc::clone(&dropped),
                    Arc::clone(&barrier),
                    done_tx.clone(),
                );
                std::thread::spawn(move || {
                    barrier.wait();
                    player.detach_window();
                    assert!(
                        dropped.load(Ordering::Acquire),
                        "detach_window returned before surface dropped on iteration {iteration}"
                    );
                    let _ = done_tx.send("detach");
                })
            };
            let end_thread = {
                let (player, barrier, done_tx) = (Arc::clone(&player), barrier, done_tx);
                std::thread::spawn(move || {
                    barrier.wait();
                    player.end();
                    let _ = done_tx.send("end");
                })
            };
            for _ in 0..2 {
                done_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("concurrent detach_window and end deadlocked");
            }
            detach_thread.join().expect("detach thread");
            end_thread.join().expect("end thread");
            assert!(dropped.load(Ordering::Acquire));
        }
    }

    pub(super) fn project_json(sources: &[(&str, &str)]) -> String {
        let clips = sources
            .iter()
            .enumerate()
            .map(|(index, (id, _))| {
                let start = i64::try_from(index).expect("index") * alpha2_time::TICKS_PER_SECOND;
                serde_json::json!({
                    "id": format!("clip-{id}"),
                    "source_id": id,
                    "timeline_range": {"start": start, "end": start + alpha2_time::TICKS_PER_SECOND},
                    "source_range": {"start": 0, "end": alpha2_time::TICKS_PER_SECOND}
                })
            })
            .collect::<Vec<_>>();
        let sources = sources
            .iter()
            .map(|(id, locator)| serde_json::json!({"id": id, "locator": locator, "kind": "video"}))
            .collect::<Vec<_>>();
        serde_json::json!({
            "schema_version": 1,
            "id": "p",
            "name": "p",
            "settings": {
                "width": 16, "height": 16,
                "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48_000
            },
            "sources": sources,
            "timeline": {"tracks": [{"id": "t", "name": "t", "kind": "video", "clips": clips}]}
        })
        .to_string()
    }

    fn showing(sources: &[(&str, &str)], assets: &[(&str, &str)], revision: u64) -> Showing {
        Showing::new(
            PlayerRequest {
                project_json: project_json(sources),
                assets: assets
                    .iter()
                    .map(|(id, path)| ((*id).to_owned(), (*path).to_owned()))
                    .collect(),
                ..PlayerRequest::default()
            },
            Vec::new(),
            revision,
        )
        .expect("loads")
    }

    fn update(revision: u64) -> Command {
        Command::Update(Box::new(showing(&[("a", "a.mp4")], &[], revision)), 0)
    }

    pub(super) fn ids(ids: &[&str]) -> HashSet<SourceId> {
        ids.iter()
            .map(|id| SourceId::new(*id).expect("id"))
            .collect()
    }

    pub(super) fn graded(locator: &str, path: Option<&std::path::Path>) -> Showing {
        let mut project: serde_json::Value =
            serde_json::from_str(&project_json(&[])).expect("JSON");
        project["effect_resources"] =
            serde_json::json!([{"id": "grade", "kind": "lut3d", "locator": locator}]);
        let mut showing = Showing::new(
            PlayerRequest {
                project_json: project.to_string(),
                effect_assets: path
                    .map(|path| ("grade".to_owned(), path.to_string_lossy().into_owned()))
                    .into_iter()
                    .collect(),
                ..PlayerRequest::default()
            },
            Vec::new(),
            0,
        )
        .expect("loads");
        showing.stamp_files();
        showing
    }

    #[test]
    fn an_update_reads_only_the_effect_resources_it_changed_and_drops_the_gone() {
        let Some(gpu) = alpha2_test_support::available!(
            alpha2_test_support::Capability::GpuRenderer,
            pollster::block_on(alpha2_gpu::GpuContext::request_product())
        ) else {
            return;
        };
        let renderer = Renderer::new(gpu);
        let tests = std::env::var_os("ALPHA2_TESTS_DIR")
            .map_or_else(
                || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests"),
                std::path::PathBuf::from,
            )
            .join("corpus");
        let copy =
            std::env::temp_dir().join(format!("alpha2-mobile-grade-{}.cube", std::process::id()));
        std::fs::copy(tests.join("parity-grade.cube"), &copy).expect("copy");
        let shared = Shared::default();
        let error = || shared.error.lock().expect("error").take();
        let mut registered = HashMap::new();
        register_resources(
            &mut registered,
            &renderer,
            &graded("asset://grade", Some(&copy)),
            &shared,
        );
        assert_eq!(error(), None);
        assert_eq!(registered.len(), 1);
        let unchanged = graded("asset://grade", Some(&copy));
        std::fs::remove_file(&copy).expect("remove");
        register_resources(&mut registered, &renderer, &unchanged, &shared);
        assert_eq!(error(), None, "an unchanged resource was read again");
        assert_eq!(registered.len(), 1);
        register_resources(
            &mut registered,
            &renderer,
            &graded("asset://grade", Some(&copy)),
            &shared,
        );
        assert!(
            error().is_some_and(|error| error.starts_with("effect resource grade")),
            "a resource whose file is gone was not read again"
        );
        assert!(registered.is_empty());
        register_resources(
            &mut registered,
            &renderer,
            &graded("asset://grade", Some(&tests.join("parity-grade.cube"))),
            &shared,
        );
        assert_eq!(error(), None);
        assert_eq!(registered.len(), 1);
        register_resources(&mut registered, &renderer, &showing(&[], &[], 0), &shared);
        assert!(registered.is_empty());
    }

    #[test]
    fn play_options_are_validated() {
        let second = alpha2_time::TICKS_PER_SECOND;
        let with = |rate: f64, start: Option<i64>, end: Option<i64>| {
            PlayOptions {
                start_ticks: start,
                end_ticks: end,
                looping: false,
                rate,
            }
            .check(10 * second)
        };
        for rate in [0.0, -0.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            assert!(
                matches!(
                    with(rate, None, None),
                    Err(Alpha2Error::InvalidInput { .. })
                ),
                "{rate}"
            );
        }
        for (start, end) in [
            (Some(second), Some(second)),
            (Some(2 * second), Some(second)),
            (Some(-1), None),
            (None, Some(11 * second)),
            (Some(10 * second), None),
        ] {
            assert!(
                matches!(with(1.0, start, end), Err(Alpha2Error::InvalidInput { .. })),
                "{start:?}..{end:?}"
            );
        }
        for rate in [0.25, 1.0, 2.0, -1.0] {
            assert!(with(rate, Some(second), Some(2 * second)).is_ok(), "{rate}");
        }
        assert!(with(1.0, None, None).is_ok());
    }

    #[test]
    fn reverse_play_keeps_running_when_the_timeline_ends_before_its_range() {
        let frame_rate = FrameRate::new(30, 1).expect("rate");
        let options = PlayOptions {
            start_ticks: Some(1_200_000),
            end_ticks: Some(2_400_000),
            looping: false,
            rate: -1.0,
        };
        let content_end = MediaTime::from_ticks(600_000);
        let mut run = Run::new(MediaTime::from_ticks(2_000_000), options, frame_rate);
        let time = match run.turn(0.0, Heard::None, content_end, 0) {
            Turn::Show(time) | Turn::End(time) | Turn::Wrap(time) => time,
        };
        assert!(time >= MediaTime::ZERO && time < content_end, "{time:?}");
    }

    #[test]
    fn a_looping_range_past_a_shortened_timeline_still_holds_a_frame() {
        let frame_rate = FrameRate::new(30, 1).expect("rate");
        let options = PlayOptions {
            start_ticks: Some(1_200_000),
            end_ticks: Some(2_400_000),
            looping: true,
            rate: 1.0,
        };
        let (start, end) = options.range(MediaTime::from_ticks(600_000), frame_rate);
        assert!(
            start <= last_frame(frame_rate, end),
            "{start:?}..{end:?} has no frame to clamp a position into"
        );
    }

    #[test]
    fn a_forward_loop_over_a_shortened_timeline_shows_a_frame_before_wrapping() {
        let frame_rate = FrameRate::new(30, 1).expect("rate");
        let options = PlayOptions {
            start_ticks: Some(1_200_000),
            end_ticks: Some(2_400_000),
            looping: true,
            rate: 1.0,
        };
        let content_end = MediaTime::from_ticks(600_000);
        let (start, _) = options.range(content_end, frame_rate);
        let mut run = Run::new(start, options, frame_rate);
        assert_ne!(
            run.turn(0.0, Heard::None, content_end, 0),
            Turn::Wrap(start)
        );
    }

    fn frames_asked(rate: f64, from: i64, range: (i64, i64)) -> (Vec<i64>, Turn) {
        let frame_rate = FrameRate::new(30, 1).expect("rate");
        let options = PlayOptions {
            start_ticks: Some(range.0),
            end_ticks: Some(range.1),
            looping: false,
            rate,
        };
        let mut run = Run::new(MediaTime::from_ticks(from), options, frame_rate);
        let mut asked = Vec::<i64>::new();
        for ms in 0..100_000 {
            match run.turn(
                f64::from(ms),
                Heard::None,
                MediaTime::from_ticks(range.1 * 2),
                0,
            ) {
                Turn::Show(time) => {
                    if asked.last() != Some(&time.ticks()) {
                        asked.push(time.ticks());
                    }
                }
                ended => return (asked, ended),
            }
        }
        panic!("playing at {rate} did not end: {asked:?}");
    }

    #[test]
    fn the_frame_asked_for_follows_the_clock_at_each_rate() {
        let frame = alpha2_time::TICKS_PER_SECOND / 30;
        let grid = |first: i64, last: i64| {
            (first..=last)
                .map(|index| index * frame)
                .collect::<Vec<_>>()
        };
        for rate in [0.5, 1.0, 2.0] {
            let (asked, ended) = frames_asked(rate, 3 * frame, (3 * frame, 20 * frame));
            assert_eq!(asked, grid(3, 19), "{rate}");
            assert_eq!(
                ended,
                Turn::End(MediaTime::from_ticks(19 * frame)),
                "{rate}"
            );
        }
        let (asked, ended) = frames_asked(-1.0, 19 * frame, (3 * frame, 20 * frame));
        assert_eq!(asked, grid(3, 19).into_iter().rev().collect::<Vec<_>>());
        assert_eq!(ended, Turn::End(MediaTime::from_ticks(3 * frame)));
        let looped = PlayOptions {
            start_ticks: Some(3 * frame),
            end_ticks: Some(6 * frame),
            looping: true,
            rate: 1.0,
        };
        let mut run = Run::new(
            MediaTime::from_ticks(3 * frame),
            looped,
            FrameRate::new(30, 1).expect("rate"),
        );
        assert_eq!(
            run.turn(200.0, Heard::None, MediaTime::from_ticks(60 * frame), 0),
            Turn::Wrap(MediaTime::from_ticks(3 * frame))
        );
        let mut gapless = Run::new(
            MediaTime::from_ticks(3 * frame),
            looped,
            FrameRate::new(30, 1).expect("rate"),
        );
        gapless.gapless = true;
        assert_eq!(
            gapless.turn(200.0, Heard::None, MediaTime::from_ticks(60 * frame), 0),
            Turn::Show(MediaTime::from_ticks(3 * frame))
        );
        assert_eq!(
            gapless.turn(250.0, Heard::None, MediaTime::from_ticks(60 * frame), 0),
            Turn::Show(MediaTime::from_ticks(4 * frame))
        );
        let mut backwards = Run::new(
            MediaTime::from_ticks(3 * frame),
            PlayOptions {
                rate: -1.0,
                ..looped
            },
            FrameRate::new(30, 1).expect("rate"),
        );
        assert_eq!(
            backwards.turn(40.0, Heard::None, MediaTime::from_ticks(60 * frame), 0),
            Turn::Wrap(MediaTime::from_ticks(5 * frame))
        );
    }

    #[test]
    fn a_mix_that_falls_behind_holds_the_picture() {
        let options = PlayOptions {
            start_ticks: None,
            end_ticks: None,
            looping: false,
            rate: 1.0,
        };
        let shown_after = |waiting| {
            let rate = FrameRate::new(30, 1).expect("rate");
            let mut run = Run::new(MediaTime::ZERO, options, rate);
            let mut shown = Turn::Show(MediaTime::ZERO);
            for ms in (0..2_000_u32).step_by(10) {
                let heard = Heard::At {
                    tick: i64::from(ms.min(500)) * 120,
                    waiting: waiting && ms > 500,
                };
                shown = run.turn(f64::from(ms), heard, MediaTime::from_ticks(1_200_000), 0);
            }
            let Turn::Show(time) = shown else {
                panic!("playing ended: {shown:?}");
            };
            time.ticks()
        };
        assert!((60_000..=72_000).contains(&shown_after(true)));
        assert!(shown_after(false) > 180_000);
    }

    #[test]
    fn a_picture_ahead_of_its_sound_stays_on_the_last_frame_until_the_sound_is_over() {
        let rate = FrameRate::new(30, 1).expect("rate");
        let end = MediaTime::from_ticks(SECOND);
        let last = last_frame(rate, end);
        let lead = 400 * SECOND / 1000;
        for (options, over) in [
            (PlayOptions::default(), Turn::End(last)),
            (
                PlayOptions {
                    looping: true,
                    ..PlayOptions::default()
                },
                Turn::Wrap(MediaTime::ZERO),
            ),
        ] {
            let mut run = Run::new(MediaTime::ZERO, options, rate);
            let mut ended = None;
            for ms in (0..=1500).step_by(10) {
                let heard = Heard::At {
                    tick: i64::from(ms) * SECOND / 1000,
                    waiting: false,
                };
                let turn = run.turn(f64::from(ms), heard, end, lead);
                if !matches!(turn, Turn::Show(_)) {
                    ended = Some((ms, turn));
                    break;
                }
                assert!(ms < 1000 || turn == Turn::Show(last), "{ms} ms: {turn:?}");
            }
            let (ms, turn) = ended.expect("an end");
            assert_eq!(turn, over);
            assert!((1383..=1400).contains(&ms), "{ms}");
        }
    }

    fn state_at_rate(numerator: u32) -> (State, Arc<Shared>) {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let mut project: serde_json::Value =
            serde_json::from_str(&project_json(&[])).expect("JSON");
        project["settings"]["frame_rate"] = serde_json::json!({"num": numerator, "den": 1});
        let shown = Showing::new(
            PlayerRequest {
                project_json: project.to_string(),
                ..PlayerRequest::default()
            },
            Vec::new(),
            0,
        )
        .expect("loads");
        let shared = Arc::new(Shared::default());
        let state = State::new(&test_session(&engine), shown, &shared);
        (state, shared)
    }

    pub(super) fn test_session(engine: &Alpha2) -> Session {
        Session {
            video: engine.video_backends(),
            audio: engine.audio_backends(),
            preference: engine.decode_preference(),
            gpu_frames: engine.gpu_frames_allowed(),
            paused: engine.pause_gate(),
            budget: engine.frame_budget(PREVIEW_FRAME_BYTES),
        }
    }

    #[test]
    fn a_range_inside_a_shortened_timeline_is_unchanged() {
        let rate = FrameRate::new(30, 1).expect("rate");
        let options = PlayOptions {
            start_ticks: Some(4_000),
            end_ticks: Some(400_000),
            looping: true,
            rate: 1.0,
        };
        assert_eq!(
            options.range(MediaTime::from_ticks(600_000), rate),
            (MediaTime::from_ticks(4_000), MediaTime::from_ticks(400_000))
        );
        assert_eq!(
            options.range(MediaTime::from_ticks(200_000), rate),
            (MediaTime::from_ticks(4_000), MediaTime::from_ticks(200_000))
        );
    }

    #[test]
    fn frame_numbers_at_thirty_frames_match_whole_frame_lengths() {
        let rate = FrameRate::new(30, 1).expect("rate");
        for frame in 0..10_000_i64 {
            for offset in [0, 1, 3_999] {
                let time = MediaTime::from_ticks(frame * 4_000 + offset);
                assert_eq!(frame_index(rate, time), frame, "{time:?}");
            }
        }
    }

    #[test]
    fn emptying_the_timeline_while_held_ends_playing_and_does_not_resume() {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = test_session(&engine);
        let shared = Arc::new(Shared::default());
        let mut state = State::new(&session, showing(&[("a", "a.mp4")], &[], 0), &shared);
        state.held = Some(PlayOptions::default());
        state.position = MediaTime::from_ticks(SECOND / 2);
        shared.playing.store(true, Ordering::Release);
        state.update(
            showing(&[], &[], 1),
            &session,
            &shared,
            &CancelToken::default(),
        );
        assert_eq!(
            (
                state.held,
                state.run.is_some(),
                state.position,
                shared.playing.load(Ordering::Acquire)
            ),
            (None, false, MediaTime::ZERO, false)
        );
        state.resume(&session, &shared);
        assert!(state.run.is_none(), "resumed an emptied timeline");
    }

    #[test]
    fn playing_every_frame_in_turn_counts_none_dropped_at_rates_that_do_not_divide_a_second() {
        for numerator in [144, 90] {
            let (mut state, shared) = state_at_rate(numerator);
            let rate = state.showing.frame_rate;
            for frame in 0..5000 {
                let time = rate.frame_start(frame).expect("frame start");
                state.play_frame(time, &shared);
            }
            assert_eq!(shared.dropped.load(Ordering::Acquire), 0, "{numerator} fps");
        }
    }

    #[test]
    fn the_wait_for_the_next_frame_lasts_until_it_starts_at_rates_that_do_not_divide_a_second() {
        let (mut state, _shared) = state_at_rate(144);
        let rate = state.showing.frame_rate;
        let frame = 2000;
        let from = rate.frame_start(frame).expect("frame start");
        let next = rate.frame_start(frame + 1).expect("next frame start");
        state.run = Some(Run::new(from, PlayOptions::default(), rate));
        let wait = state.until_next_frame(frame);
        let whole = Duration::from_nanos(
            u64::try_from((next.ticks() - from.ticks()) * 1_000_000_000 / SECOND).expect("ahead"),
        );
        assert!(
            wait >= whole.mul_f64(0.75),
            "waits {wait:?} of the {whole:?} until frame {} starts",
            frame + 1
        );
    }

    #[test]
    fn coalescing_keeps_the_last_update_and_its_place_among_seeks() {
        assert_eq!(
            names(&coalesce(vec![
                update(1),
                seek(1),
                update(2),
                Command::Play(PlayOptions::default()),
                seek(2),
                update(3),
                resize(10),
            ])),
            ["update 3", "play", "seek 2", "resize 10"]
        );
        assert_eq!(
            names(&coalesce(vec![update(1), seek(1), update(2), seek(2)])),
            ["update 2", "seek 2"]
        );
    }

    #[test]
    fn an_asset_path_that_changed_makes_its_source_stale() {
        let sources = [("a", "a.mp4"), ("b", "b.mp4"), ("c", "c.mp4")];
        let before = showing(&sources, &[("a", "/a"), ("b", "/b"), ("c", "/c")], 0);
        let moved = showing(&sources, &[("a", "/a"), ("b", "/b-copy"), ("c", "/c")], 1);
        assert_eq!(stale_sources(&before.given(), &moved.given()), ids(&["b"]));
        let unchanged = showing(&sources, &[("a", "/a"), ("b", "/b"), ("c", "/c")], 1);
        assert!(stale_sources(&before.given(), &unchanged.given()).is_empty());
        let relocated = showing(
            &[("a", "a.mp4"), ("b", "b.mp4"), ("c", "c2.mp4")],
            &[("a", "/a"), ("b", "/b"), ("c", "/c")],
            1,
        );
        assert_eq!(
            stale_sources(&before.given(), &relocated.given()),
            ids(&["c"])
        );
        let mut framed = showing(&sources, &[("a", "/a"), ("b", "/b"), ("c", "/c")], 1);
        Arc::make_mut(&mut framed.request)
            .frames
            .insert("a".into(), vec!["/a/0.png".into()]);
        assert_eq!(stale_sources(&before.given(), &framed.given()), ids(&["a"]));
    }

    #[test]
    fn a_sticker_stored_at_another_size_is_drawn_anew() {
        let shown_at = |scale: f32, format: &str| {
            let mut project: serde_json::Value =
                serde_json::from_str(&project_json(&[("a", "a.json"), ("b", "b.json")]))
                    .expect("JSON");
            project["sources"][0]["provider"] = serde_json::json!({"format": format});
            project["timeline"]["tracks"][0]["clips"][0]["visual"] = serde_json::json!({
                "scale": {"mode": "constant", "value": {"x": scale, "y": scale}}
            });
            Showing::new(
                PlayerRequest {
                    project_json: project.to_string(),
                    ..PlayerRequest::default()
                },
                Vec::new(),
                0,
            )
            .expect("loads")
        };
        for (from, to, format, stale) in [
            (0.1, 0.12, "lottie", &[][..]),
            (0.1, 0.4, "lottie", &["a"]),
            (0.4, 0.1, "lottie", &["a"]),
            (0.1, 0.4, "animated_image", &[]),
        ] {
            let (before, after) = (shown_at(from, format).given(), shown_at(to, format).given());
            let found = stale_sources(&before, &after);
            assert_eq!(found, ids(stale), "{format} from {from} to {to}");
            assert_eq!(
                providers_changed(&before, &after, &found),
                !stale.is_empty(),
                "{format} from {from} to {to}"
            );
        }
    }

    #[test]
    fn the_cursors_a_showing_reads_follow_its_clips() {
        let before = showing(&[("a", "a.mp4"), ("b", "b.mp4")], &[], 0);
        let clip = |id: &str| {
            (
                SourceId::new(id).expect("id"),
                alpha2_model::ClipId::new(format!("clip-{id}")).expect("id"),
                None,
            )
        };
        assert!(before.reads.knows(&clip("a")) && before.reads.knows(&clip("b")));
        assert_eq!(before.end.ticks(), 2 * alpha2_time::TICKS_PER_SECOND);
        let after = showing(&[("b", "b.mp4")], &[], 1);
        assert!(!after.reads.knows(&clip("a")) && after.reads.knows(&clip("b")));
    }

    #[test]
    fn an_update_that_does_not_load_leaves_the_player_as_it_was() {
        for by in By::EACH {
            let engine = Alpha2::new(crate::EngineConfig::default());
            let request = |project_json| PlayerRequest {
                project_json,
                ..PlayerRequest::default()
            };
            let player =
                Player::new(engine, request(project_json(&[("a", "a.mp4")]))).expect("player");
            let refused = by.update(&player, request("{\"schema_version\": 1}".into()));
            assert!(
                matches!(refused, Err(Alpha2Error::InvalidInput { .. })),
                "{refused:?}"
            );
            let too_many_samples = by.update(
                &player,
                PlayerRequest {
                    shutter_samples: Some(65),
                    ..request(project_json(&[("a", "a.mp4")]))
                },
            );
            assert!(matches!(
                too_many_samples,
                Err(Alpha2Error::InvalidInput { .. })
            ));
            assert_eq!(player.revisions.load(Ordering::Acquire), 0);
            assert_eq!(player.position_ticks(), 0);
            assert_eq!(player.frames_presented() + player.frames_dropped(), 0);
            assert_eq!(player.last_error(), None);

            by.update(&player, request(project_json(&[("b", "b.mp4")])))
                .expect("loads");
            assert_eq!(player.revisions.load(Ordering::Acquire), 1);
            player.end();
            assert_eq!(
                by.update(&player, request(project_json(&[("c", "c.mp4")])))
                    .ok(),
                Some(())
            );
            assert_eq!(
                player.revisions.load(Ordering::Acquire),
                1,
                "an ended player takes no update"
            );
        }
    }

    #[test]
    fn the_output_counts_as_stopped_when_it_takes_no_sample_with_samples_waiting() {
        let ms = Duration::from_millis;
        let mut clock = TakenClock::default();
        let moving = [(100, 0), (900, 20), (1_700, 40), (2_500, 60)];
        assert!(
            moving
                .into_iter()
                .all(|(sample, at)| !clock.stalled(sample, ms(at), true))
        );
        assert!(!clock.stalled(2_500, ms(300), true), "200 ms still");
        assert!(!clock.stalled(2_500, ms(559), true), "499 ms still");
        assert!(clock.stalled(2_500, ms(560), true), "500 ms still");
        assert!(!clock.stalled(3_300, ms(580), true), "it moved again");

        let mut starved = TakenClock::default();
        assert!(!starved.stalled(0, ms(0), false));
        assert!(
            !starved.stalled(0, ms(2_000), false),
            "an empty ring is a mix that fell behind, not a stopped output"
        );
        assert!(!starved.stalled(0, ms(2_100), true));
        assert!(starved.stalled(0, ms(2_600), true));
    }

    #[test]
    fn a_panic_on_the_preview_thread_is_recorded_and_stops_the_preview() {
        let shared = Shared::default();
        shared.playing.store(true, Ordering::Release);
        shared.sounding.store(true, Ordering::Release);
        contained(&shared, || panic!("the frame broke"));
        let error = shared.error.lock().expect("lock").clone();
        assert_eq!(
            error.as_deref(),
            Some("the preview thread stopped: the frame broke")
        );
        assert!(!shared.playing.load(Ordering::Acquire));
        assert!(!shared.sounding.load(Ordering::Acquire));
    }

    #[test]
    fn a_request_caps_the_previews_shutter_samples() {
        let quality = |shutter_samples| {
            preview_quality(
                &PlayerRequest {
                    shutter_samples,
                    ..PlayerRequest::default()
                },
                None,
            )
        };
        assert_eq!(quality(None), QualityProfile::preview());
        assert_eq!(quality(None).shutter_samples, Some(8));
        assert_eq!(quality(Some(0)).shutter_samples, Some(0));
        assert_eq!(quality(Some(64)).validate(), Ok(()));
        assert!(quality(Some(65)).validate().is_err());
    }

    #[test]
    fn a_scale_outside_its_range_is_refused() {
        for scale in [0.0, -0.5, 8.01, f32::NAN, f32::INFINITY] {
            assert!(
                matches!(check_scale(scale), Err(Alpha2Error::InvalidInput { .. })),
                "{scale}"
            );
            let request = PlayerRequest {
                project_json: project_json(&[]),
                preview_scale: Some(scale),
                ..PlayerRequest::default()
            };
            assert!(Showing::new(request, Vec::new(), 0).is_err(), "{scale}");
        }
        for scale in [0.01, 0.25, 1.0, 8.0] {
            assert!(check_scale(scale).is_ok(), "{scale}");
        }
        let scaled = |request: Option<f32>, in_use| {
            let request = PlayerRequest {
                preview_scale: request,
                ..PlayerRequest::default()
            };
            preview_quality(&request, in_use).resolution_scale
        };
        assert_eq!(scaled(None, None), 0.5);
        assert_eq!(scaled(None, Some(2.0)), 2.0);
        assert_eq!(scaled(Some(0.25), Some(2.0)), 0.25);
    }

    fn three_clips(revision: u64) -> Command {
        let clips = [("a", "a.mp4"), ("b", "b.mp4"), ("c", "c.mp4")];
        Command::Update(Box::new(showing(&clips, &[], revision)), 0)
    }

    fn applied(commands: Vec<Command>) -> (State, Arc<Shared>) {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = test_session(&engine);
        let shared = Arc::new(Shared::default());
        let mut state = State::new(&session, showing(&[("a", "a.mp4")], &[], 0), &shared);
        for command in commands {
            state.apply(command, &session, &shared);
        }
        (state, shared)
    }

    #[test]
    fn a_seek_between_two_queued_updates_lands_where_it_asked() {
        let target = 5 * SECOND / 2;
        let commands = || vec![three_clips(1), seek(target), three_clips(2)];
        let (one_by_one, _) = applied(commands());
        assert_eq!(one_by_one.position.ticks(), target, "applied one by one");
        let (without_the_second, _) = applied(coalesce(vec![three_clips(1), seek(target)]));
        assert_eq!(without_the_second.position.ticks(), target, "one update");
        let (queued, _) = applied(coalesce(commands()));
        assert_eq!(
            queued.position.ticks(),
            target,
            "taken from the queue together"
        );
    }

    #[test]
    fn a_range_played_between_two_queued_updates_starts_where_it_asked() {
        let range = PlayOptions {
            start_ticks: Some(2 * SECOND),
            end_ticks: Some(3 * SECOND),
            ..PlayOptions::default()
        };
        let commands = || vec![three_clips(1), Command::Play(range), three_clips(2)];
        let start = |state: &State| state.run.as_ref().expect("plays").from.ticks();
        assert_eq!(start(&applied(commands()).0), 2 * SECOND, "one by one");
        let (mut queued, _) = applied(coalesce(commands()));
        let turn = queued.turn();
        assert_eq!(start(&queued), 2 * SECOND, "together, the turn is {turn:?}");
    }

    fn ten_frames_a_second(clips: &[(&str, &str)]) -> PlayerRequest {
        let mut project: serde_json::Value =
            serde_json::from_str(&project_json(clips)).expect("JSON");
        project["settings"]["frame_rate"] = serde_json::json!({"num": 10, "den": 1});
        PlayerRequest {
            project_json: project.to_string(),
            ..PlayerRequest::default()
        }
    }

    #[test]
    fn a_seek_sent_between_two_updates_while_playing_lands_where_it_asked() {
        for by in By::EACH {
            let sought = |second_update: bool| {
                let engine = Alpha2::new(crate::EngineConfig::default());
                let one = [("a", "a.mp4")];
                let three = [("a", "a.mp4"), ("b", "b.mp4"), ("c", "c.mp4")];
                let player = Player::new(engine, ten_frames_a_second(&one)).expect("player");
                player.play();
                let deadline = Instant::now() + Duration::from_secs(5);
                while player.position_ticks() < SECOND / 10 && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                by.update(&player, ten_frames_a_second(&three))
                    .expect("update");
                player.seek(2 * SECOND);
                if second_update {
                    by.update(&player, ten_frames_a_second(&three))
                        .expect("update");
                }
                std::thread::sleep(Duration::from_millis(500));
                let position = player.position_ticks();
                player.end();
                position
            };
            let (one, two) = (sought(false), sought(true));
            assert!(
                (2 * SECOND..=3 * SECOND).contains(&one),
                "one update: {one}"
            );
            assert!(
                (2 * SECOND..=3 * SECOND).contains(&two),
                "two updates: {two}"
            );
        }
    }

    pub(super) fn queueing_player() -> (Player, Receiver<Command>) {
        let shown = showing(&[("a", "a.mp4"), ("b", "b.mp4")], &[], 0);
        let shared = Arc::new(Shared::default());
        shared
            .content_end
            .store(shown.end.ticks(), Ordering::Release);
        let (commands, receive) = mpsc::channel();
        let player = Player {
            engine: Alpha2::new(crate::EngineConfig::default()),
            commands: Mutex::new(Some(commands)),
            revisions: AtomicU64::new(0),
            shared,
            given: Mutex::new(shown.given()),
            parts: Mutex::new(None),
            thread: Mutex::new(None),
        };
        (player, receive)
    }

    struct CarriedOut {
        order: String,
        position: i64,
        drawn_at: Option<i64>,
    }

    fn carried_out(player: &Player, queued: &Receiver<Command>) -> CarriedOut {
        let commands = coalesce(queued.try_iter().collect());
        let order = names(&commands).join(", ");
        let (mut position, mut drawn_at) = (0, None);
        for command in commands {
            let number = match command {
                Command::Seek { ticks, number } => {
                    position = ticks;
                    number
                }
                Command::Update(_, number) => number,
                _ => panic!("another command"),
            };
            if !player.shared.seeks().token_for(number, true).is_cancelled() {
                drawn_at = Some(position);
            }
            player.shared.seeks().finish(number, MediaTime(position));
        }
        CarriedOut {
            order,
            position,
            drawn_at,
        }
    }

    fn two_clips() -> PlayerRequest {
        PlayerRequest {
            project_json: project_json(&[("a", "a.mp4"), ("b", "b.mp4")]),
            ..PlayerRequest::default()
        }
    }

    #[test]
    fn a_seek_beside_another_threads_call_is_drawn() {
        type Call = fn(&Player);
        let seek: Call = |player| player.seek(SECOND);
        let others: [Call; 3] = [
            |player| By::Text.update(player, two_clips()).expect("update"),
            |player| By::Parts.update(player, two_clips()).expect("update"),
            |player| player.seek(SECOND / 2),
        ];
        for other in others {
            let (player, queued) = queueing_player();
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for _ in 0..1_000 {
                        barrier.wait();
                        other(&player);
                        barrier.wait();
                    }
                });
                for _ in 0..1_000 {
                    barrier.wait();
                    seek(&player);
                    barrier.wait();
                    let done = carried_out(&player, &queued);
                    assert_eq!(done.drawn_at, Some(done.position), "{}", done.order);
                }
            });
        }
    }

    #[test]
    fn calls_between_two_updates_draw_once_at_the_end() {
        type Call = fn(&Player);
        let updates: [Call; 2] = [
            |player| By::Text.update(player, two_clips()).expect("update"),
            |player| By::Parts.update(player, two_clips()).expect("update"),
        ];
        let seek: Call = |player| player.seek(SECOND);
        for calls in updates.into_iter().flat_map(|update| {
            [
                vec![update, seek, update],
                vec![seek, update, update],
                vec![update, update, seek],
                vec![update, seek, update, seek, update],
            ]
        }) {
            let (player, queued) = queueing_player();
            for call in calls {
                call(&player);
            }
            let done = carried_out(&player, &queued);
            assert_eq!(done.drawn_at, Some(SECOND), "{}", done.order);
        }
    }

    fn orders(of: &[usize]) -> Vec<Vec<usize>> {
        if of.is_empty() {
            return vec![Vec::new()];
        }
        of.iter()
            .flat_map(|&first| {
                let rest = of.iter().copied().filter(|&other| other != first);
                orders(&rest.collect::<Vec<_>>())
                    .into_iter()
                    .map(move |rest| [vec![first], rest].concat())
            })
            .collect()
    }

    #[test]
    fn every_order_of_two_updates_and_other_calls_keeps_what_each_call_means() {
        let kinds = ["update 1", "update 2", "seek 5", "play", "detach"];
        for order in orders(&[0, 1, 2, 3, 4]) {
            let commands = order
                .iter()
                .map(|&kind| match kind {
                    0 | 1 => update(u64::try_from(kind).expect("small") + 1),
                    2 => seek(5),
                    3 => Command::Play(PlayOptions::default()),
                    _ => detach().0,
                })
                .collect();
            let asked = order.iter().map(|&kind| kinds[kind]).collect::<Vec<_>>();
            let done = names(&coalesce(commands));
            let sent = |name: &str| asked.iter().position(|other| *other == name).expect("sent");
            let at = |name: &str| done.iter().position(|other| other == name);
            let context = format!("{asked:?} became {done:?}");
            let last = if sent("update 1") > sent("update 2") {
                "update 1"
            } else {
                "update 2"
            };
            let first = if last == "update 1" {
                "update 2"
            } else {
                "update 1"
            };
            assert_eq!(at(first), None, "{context}");
            let place = at(last).expect(&context);
            for call in ["seek 5", "play"] {
                let before_the_detach = sent(call) < sent("detach");
                assert_eq!(at(call).is_none(), before_the_detach, "{context}");
                if at(call).is_some() && sent(call) > sent(first) {
                    assert!(at(call) > Some(place), "{context}");
                }
                if sent(call) < sent(first) && !before_the_detach {
                    assert!(at(call) < Some(place), "{context}");
                }
            }
            let sought = at("detach seek 5");
            assert_eq!(
                sought.is_some(),
                sent("seek 5") < sent("detach"),
                "{context}"
            );
            if sought.is_some() && sent("detach") > sent(first) {
                assert!(sought > Some(place), "{context}");
            }
        }
    }

    fn trimmed(clips: &[(&str, i64)], assets: &[(&str, &str)]) -> PlayerRequest {
        let ids = clips.iter().map(|(id, _)| (*id, "a.mp4"));
        let mut project: serde_json::Value =
            serde_json::from_str(&project_json(&ids.collect::<Vec<_>>())).expect("JSON");
        let tracks = clips.iter().map(|(id, start)| {
            serde_json::json!({"id": id, "name": id, "kind": "video", "clips": [
                {"id": format!("clip-{id}"), "source_id": id,
                    "timeline_range": {"start": 0, "end": SECOND},
                    "source_range": {"start": start, "end": start + SECOND}}]})
        });
        project["timeline"]["tracks"] = tracks.collect::<Vec<_>>().into();
        PlayerRequest {
            project_json: project.to_string(),
            assets: assets
                .iter()
                .map(|(id, path)| ((*id).to_owned(), (*path).to_owned()))
                .collect(),
            ..PlayerRequest::default()
        }
    }

    fn cancelled_by(before: PlayerRequest, update: PlayerRequest) -> bool {
        let [text, parts] =
            By::EACH.map(|by| cancelled_by_update(by, before.clone(), update.clone()));
        assert_eq!(text, parts);
        text
    }

    fn cancelled_by_update(by: By, before: PlayerRequest, update: PlayerRequest) -> bool {
        let (player, queued) = queueing_player();
        by.update(&player, before).expect("update");
        player.seek(SECOND / 2);
        let Some(Command::Seek { ticks, number }) = queued.try_iter().last() else {
            panic!("a seek is queued");
        };
        let drawing = player.shared.seeks().token_for(number, true);
        assert!(!drawing.is_cancelled());
        assert_eq!(ticks, SECOND / 2);
        by.update(&player, update).expect("update");
        drawing.is_cancelled()
    }

    #[test]
    fn an_update_that_moves_the_source_time_on_keeps_the_decode() {
        let files = [("a", "/a"), ("b", "/b")];
        let clip = |start: i64| trimmed(&[("a", start)], &files);
        assert!(!cancelled_by(clip(SECOND), clip(SECOND)), "the same frame");
        assert!(!cancelled_by(clip(SECOND), clip(SECOND + 2_000)));
        assert!(cancelled_by(clip(SECOND), clip(SECOND - 2_000)), "back");
        assert!(cancelled_by(clip(SECOND), clip(9 * SECOND)), "far ahead");
        let two = || trimmed(&[("a", 0), ("b", SECOND)], &files);
        assert!(!cancelled_by(two(), clip(0)), "one of two is gone");
        assert!(cancelled_by(two(), trimmed(&[("c", 0)], &files)), "both");
    }

    #[test]
    fn an_update_of_another_file_cancels_the_decode() {
        let clips = [("a", 0), ("b", 0)];
        let files = [("a", "/a"), ("b", "/b")];
        let with = |b: &str| trimmed(&clips, &[("a", "/a"), ("b", b)]);
        assert!(!cancelled_by(with("/b"), trimmed(&clips, &files)));
        assert!(cancelled_by(with("/b"), with("/other")));
    }

    #[test]
    fn an_update_finds_the_playhead_at_a_seek_not_carried_out() {
        for by in By::EACH {
            let files = [("a", "/a")];
            let (player, queued) = queueing_player();
            by.update(&player, trimmed(&[("a", 0)], &files))
                .expect("update");
            player.seek(SECOND / 2);
            let number = |command: Option<Command>| match command {
                Some(Command::Seek { number, .. } | Command::Update(_, number)) => number,
                _ => panic!("a seek or an update"),
            };
            let first = number(queued.try_iter().last());
            let drawing = player.shared.seeks().token_for(first, true);
            let time = |player: &Player| {
                let seeks = player.shared.seeks();
                time_of(
                    seeks.asked.as_ref().expect("reads"),
                    &(
                        SourceId::new("a").expect("id"),
                        alpha2_model::ClipId::new("clip-a").expect("id"),
                        None,
                    ),
                )
            };
            for trim in [100, 200] {
                by.update(&player, trimmed(&[("a", trim)], &files))
                    .expect("update");
                assert_eq!(time(&player), Some(MediaTime(SECOND / 2 + trim)));
            }
            assert!(!drawing.is_cancelled());
            player.shared.seeks().finish(first, MediaTime(SECOND / 2));
            by.update(&player, trimmed(&[("a", 300)], &files))
                .expect("update");
            assert_eq!(time(&player), Some(MediaTime(SECOND / 2 + 300)));
        }
    }

    #[test]
    fn an_update_that_moves_the_source_time_back_keeps_passed_frames() {
        let reads = |clips: &[(&str, i64)]| {
            Showing::new(trimmed(clips, &[]), Vec::new(), 0)
                .expect("loads")
                .given()
                .reads_at(SECOND / 2)
                .expect("reads")
        };
        let from = |start: i64| reads(&[("a", start)]);
        assert_eq!(went_back(&from(SECOND), &from(SECOND - 2_000)), Some(true));
        assert_eq!(went_back(&from(SECOND), &from(SECOND + 2_000)), Some(false));
        assert_eq!(went_back(&from(SECOND), &from(SECOND)), None);
        assert_eq!(went_back(&from(SECOND), &reads(&[("b", 0)])), None);
        let two = |a: i64, b: i64| reads(&[("a", a), ("b", b)]);
        assert_eq!(went_back(&two(0, SECOND), &two(2_000, 0)), Some(true));
    }

    const TENTH: i64 = SECOND / 10;

    fn stopped_after(
        ms: u64,
        end_ticks: Option<i64>,
        stop: impl Fn(&mut State, &Session, &Arc<Shared>),
    ) -> (MediaTime, Option<PlayerEvent>) {
        let mut project: serde_json::Value =
            serde_json::from_str(&project_json(&[("a", "a.mp4")])).expect("JSON");
        project["settings"]["frame_rate"] = serde_json::json!({"num": 10, "den": 1});
        let request = PlayerRequest {
            project_json: project.to_string(),
            ..PlayerRequest::default()
        };
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = test_session(&engine);
        let shared = Arc::new(Shared::default());
        let showing = Showing::new(request, Vec::new(), 0).expect("loads");
        let mut state = State::new(&session, showing, &shared);
        let options = PlayOptions {
            start_ticks: Some(0),
            end_ticks,
            ..PlayOptions::default()
        };
        let mut run = Run::new(MediaTime::ZERO, options, state.showing.frame_rate);
        run.epoch = Instant::now()
            .checked_sub(Duration::from_millis(ms))
            .expect("the clock is older");
        state.run = Some(run);
        shared.playing.store(true, Ordering::Release);
        let said = super::sound_tests::Said::of(&shared);
        stop(&mut state, &session, &shared);
        assert!(state.run.is_none());
        (state.position, said.so_far(&shared).pop())
    }

    fn pause(state: &mut State, session: &Session, shared: &Arc<Shared>) {
        state.apply(Command::Pause, session, shared);
    }

    #[test]
    fn a_pause_in_the_middle_stops_on_a_frame_of_the_timeline() {
        let (position, said) = stopped_after(450, None, pause);
        assert!((4 * TENTH..SECOND).contains(&position.ticks()));
        let position_ticks = position.ticks();
        assert_eq!(said, Some(PlayerEvent::Paused { position_ticks }));
    }

    #[test]
    fn a_pause_in_the_last_frame_stops_on_it() {
        let (position, said) = stopped_after(950, None, pause);
        let position_ticks = 9 * TENTH;
        assert_eq!(position.ticks(), position_ticks);
        assert_eq!(said, Some(PlayerEvent::Paused { position_ticks }));
    }

    #[test]
    fn a_pause_in_the_last_frame_of_a_range_stops_on_it() {
        let (position, _) = stopped_after(450, Some(5 * TENTH), pause);
        assert_eq!(position.ticks(), 4 * TENTH);
    }

    #[test]
    fn a_detach_in_the_last_frame_stops_on_it() {
        let (position, _) = stopped_after(950, None, |state, _, shared| {
            state.detach(mpsc::sync_channel(1).0, 1, None, shared);
        });
        assert_eq!(position.ticks(), 9 * TENTH);
    }

    #[test]
    fn going_to_the_background_in_the_last_frame_stops_on_it() {
        let (position, _) = stopped_after(950, None, |state, _, shared| state.hold(shared));
        assert_eq!(position.ticks(), 9 * TENTH);
    }

    #[test]
    fn a_playing_preview_takes_a_command_at_once() {
        const TURNS: u32 = 21;
        const LONGEST_WAIT: Duration = Duration::from_millis(100);
        let engine = Alpha2::new(crate::EngineConfig::default());
        let request = PlayerRequest {
            project_json: project_json(&[("a", "a.mp4"), ("b", "b.mp4")]),
            ..PlayerRequest::default()
        };
        let player = Player::new(engine, request).expect("player");
        let median_until = |playing: bool, call: &dyn Fn(&Player)| {
            let mut took = (0..TURNS)
                .map(|_| {
                    let options = PlayOptions {
                        start_ticks: Some(0),
                        looping: true,
                        rate: 0.1,
                        ..PlayOptions::default()
                    };
                    player.play_with(options).expect("plays");
                    while !player.is_playing() {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                    if !playing {
                        player.pause();
                        player.detach_window();
                    }
                    std::thread::sleep(LONGEST_WAIT / 10);
                    let asked = Instant::now();
                    call(&player);
                    asked.elapsed()
                })
                .collect::<Vec<_>>();
            took.sort_unstable();
            took[took.len() / 2]
        };
        let idle = median_until(false, &Player::detach_window);
        let playing = median_until(true, &Player::detach_window);
        player.end();
        assert!(
            playing < idle + LONGEST_WAIT / 2,
            "{playing:?} and {idle:?}"
        );
    }

    fn after_a_cut(rate: f64) -> (Option<Turn>, Option<Turn>) {
        let three = [("a", "a.mp4"), ("b", "b.mp4"), ("c", "c.mp4")];
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = test_session(&engine);
        let shared = Arc::new(Shared::default());
        let mut state = State::new(&session, showing(&three, &[], 0), &shared);
        let options = PlayOptions {
            start_ticks: Some(0),
            rate,
            ..PlayOptions::default()
        };
        let from = MediaTime::from_ticks(3 * SECOND - TENTH);
        state.run = Some(Run::new(from, options, state.showing.frame_rate));
        let cut = Box::new(showing(&three[..1], &[], 1));
        state.apply(Command::Update(cut, 0), &session, &shared);
        let first = state.turn();
        if let Some(run) = state.run.as_mut() {
            run.epoch = run
                .epoch
                .checked_sub(Duration::from_millis(100))
                .expect("the clock is older");
        }
        (first, state.turn())
    }

    #[test]
    fn playing_backwards_goes_on_at_once_after_an_update_cuts_the_timeline() {
        let last = MediaTime::from_ticks(SECOND - SECOND / 30);
        let (first, after) = after_a_cut(-1.0);
        assert!(matches!(first, Some(Turn::Show(time)) if time <= last));
        assert!(
            matches!(after, Some(Turn::Show(time)) if time < last),
            "{after:?}"
        );
    }

    #[test]
    fn playing_forwards_ends_after_an_update_cuts_the_timeline() {
        let (_, after) = after_a_cut(1.0);
        let last = MediaTime::from_ticks(SECOND - SECOND / 30);
        assert_eq!(after, Some(Turn::End(last)));
    }
}
