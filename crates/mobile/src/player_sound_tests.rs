use std::path::{Path, PathBuf};

use alpha2_host_media::audio_stream::{PcmOnly, WithPcm};

use super::tests::{SECOND, silent_wav, test_session};
use super::*;

pub(super) struct Wav(pub(super) PathBuf);

impl Wav {
    pub(super) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("alpha2-{}-{name}.wav", std::process::id()));
        silent_wav(&path);
        Self(path)
    }
}

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) struct Said(
    Mutex<mpsc::Sender<PlayerEvent>>,
    Mutex<Receiver<PlayerEvent>>,
);

const LAST: PlayerEvent = PlayerEvent::Paused { position_ticks: -1 };

impl Said {
    pub(super) fn of(shared: &Shared) -> Arc<Self> {
        let (sender, receiver) = mpsc::channel();
        let said = Arc::new(Self(Mutex::new(sender), Mutex::new(receiver)));
        shared
            .events
            .set_listener(Some(Arc::clone(&said) as Arc<dyn PlayerListener>));
        said
    }

    pub(super) fn so_far(&self, shared: &Shared) -> Vec<PlayerEvent> {
        shared.events.post(LAST);
        let events = self.1.lock().expect("events");
        std::iter::from_fn(|| events.recv_timeout(Duration::from_secs(60)).ok())
            .take_while(|event| *event != LAST)
            .collect()
    }
}

impl PlayerListener for Said {
    fn on_event(&self, event: PlayerEvent) -> Result<(), crate::diagnostics::ListenerFailure> {
        let _ = self.0.lock().expect("events").send(event);
        Ok(())
    }

    fn on_end(&self) -> Result<(), crate::diagnostics::ListenerFailure> {
        Ok(())
    }
}

pub(super) fn sound_showing(sounds: &[&Path], fps: u32, revision: u64) -> Showing {
    let second = serde_json::json!({"start": 0, "end": SECOND});
    let clip = |clip: &str, source: &str| {
        serde_json::json!({"id": clip, "source_id": source, "timeline_range": second,
            "source_range": second})
    };
    let mut sources = vec![serde_json::json!({"id": "a", "locator": "a.mp4", "kind": "video"})];
    let mut tracks = vec![serde_json::json!({"id": "v", "name": "V", "kind": "video",
        "clips": [clip("c", "a")]})];
    let mut assets = HashMap::new();
    for path in sounds {
        let name = path.file_name().expect("a file").to_string_lossy();
        sources.push(serde_json::json!({"id": name, "locator": name, "kind": "audio"}));
        tracks.push(
            serde_json::json!({"id": format!("t-{name}"), "name": "S", "kind": "audio",
                "clips": [clip(&format!("c-{name}"), &name)]}),
        );
        assets.insert(name.into_owned(), path.to_string_lossy().into_owned());
    }
    Showing::new(
        PlayerRequest {
            project_json: serde_json::json!({
                "schema_version": 1, "id": "p", "name": "p",
                "settings": {"width": 16, "height": 16, "sample_rate": 48_000,
                    "frame_rate": {"num": fps, "den": 1}},
                "sources": sources, "timeline": {"tracks": tracks}
            })
            .to_string(),
            assets,
            ..PlayerRequest::default()
        },
        Vec::new(),
        revision,
    )
    .expect("loads")
}

pub(super) fn sounded_picture(audio: Option<&Path>, opacity: f64, revision: u64) -> Showing {
    let tests = crate::extract_cases::tests_dir();
    let mut project: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for clip in track["clips"].as_array_mut().expect("clips") {
            clip["timeline_range"]["end"] = (60 * SECOND).into();
            clip["source_range"]["end"] = (60 * SECOND).into();
        }
    }
    project["timeline"]["tracks"][0]["clips"][0]["visual"] =
        serde_json::json!({"opacity": {"mode": "constant", "value": opacity}});
    let path = |path: &Path| path.to_string_lossy().into_owned();
    let mut assets = HashMap::from([(
        "image-source".to_owned(),
        path(&tests.join("corpus/cross_topology_parity.png")),
    )]);
    assets.extend(audio.map(|audio| ("audio-source".to_owned(), path(audio))));
    Showing::new(
        PlayerRequest {
            project_json: project.to_string(),
            assets,
            ..PlayerRequest::default()
        },
        Vec::new(),
        revision,
    )
    .expect("loads")
}

pub(super) fn pcm_session(engine: &Alpha2) -> Session {
    Session {
        audio: Some(Arc::new(WithPcm(PcmOnly))),
        ..test_session(engine)
    }
}

pub(super) fn output_turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Preview {
    pub(super) session: Session,
    pub(super) shared: Arc<Shared>,
    pub(super) state: State,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Preview {
    pub(super) fn new(showing: Showing) -> Self {
        let engine = Alpha2::new(crate::EngineConfig::default());
        let session = pcm_session(&engine);
        let shared = Arc::new(Shared::default());
        let state = State::new(&session, showing, &shared);
        Self {
            session,
            shared,
            state,
            _turn: output_turn(),
        }
    }

    pub(super) fn apply(&mut self, command: Command) {
        self.state.apply(command, &self.session, &self.shared);
    }

    pub(super) fn update(&mut self, showing: Showing) {
        self.apply(Command::Update(Box::new(showing), 0));
    }

    pub(super) fn play(&mut self) {
        self.apply(Command::Play(PlayOptions::default()));
    }

    fn watch(&mut self) {
        self.state.watch_audio(&self.session, &self.shared);
    }

    pub(super) fn sounds(&self) -> bool {
        self.shared.sounding.load(Ordering::Acquire)
    }

    pub(super) fn epoch(&self) -> Instant {
        self.state.run.as_ref().expect("plays").epoch
    }

    fn lose_output(&self, disconnected: bool) {
        self.state
            .audio
            .as_ref()
            .expect("an output")
            .lose_output(disconnected);
    }

    fn falls_silent(&mut self) {
        let until = Instant::now() + Duration::from_secs(20);
        while self.state.audio.is_some() {
            assert!(Instant::now() < until, "the sound plays on");
            self.watch();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

pub(super) fn an_output_opens(wav: &Wav) -> bool {
    let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
    preview.play();
    let opens = preview.sounds();
    if !opens {
        let error = preview.shared.error.lock().expect("error").clone();
        alpha2_test_support::skip!(alpha2_test_support::Capability::AudioOutput, "{error:?}");
    }
    opens
}

fn a_play_sounds_after(name: &str, lose: impl Fn(&Preview)) {
    let wav = Wav::new(name);
    if !an_output_opens(&wav) {
        return;
    }
    let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
    preview.play();
    preview.apply(Command::Pause);
    lose(&preview);
    for play in ["the next", "the one after it"] {
        preview.play();
        preview.watch();
        assert!(preview.sounds(), "{play}");
        let audio = preview.state.audio.as_ref().expect("an output");
        assert_eq!(audio.stream_error(), None, "{play}");
        preview.apply(Command::Pause);
    }
}

#[test]
fn the_play_after_a_pause_sounds() {
    a_play_sounds_after("pause", |_| {});
}

#[test]
fn the_play_after_the_output_reported_an_error_while_paused_sounds() {
    a_play_sounds_after("reported", |preview| preview.lose_output(false));
}

#[test]
fn the_play_after_the_output_was_disconnected_while_paused_sounds() {
    a_play_sounds_after("disconnected", |preview| preview.lose_output(true));
}

#[test]
fn a_dead_output_is_opened_again_once_in_a_run() {
    let wav = Wav::new("dead-output");
    if !an_output_opens(&wav) {
        return;
    }
    let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
    let said = Said::of(&preview.shared);
    preview.play();
    preview.lose_output(true);
    preview.watch();
    assert!(preview.sounds(), "opened again");
    preview.lose_output(true);
    preview.watch();
    assert!(preview.state.audio.is_none(), "opened a third time");
    let said = said.so_far(&preview.shared);
    assert!(
        matches!(
            &said[..],
            [
                PlayerEvent::Playing { sounding: true },
                PlayerEvent::Failed { .. },
                PlayerEvent::Playing { sounding: false },
            ]
        ),
        "{said:?}"
    );
}

fn picture_updates_of_a_silent_run_keep_the_clock(audio: Option<&Path>) {
    let mut preview = Preview::new(sounded_picture(audio, 1.0, 0));
    preview.play();
    preview.falls_silent();
    let epoch = preview.epoch();
    for revision in 1..=10 {
        let opacity = if revision % 2 == 0 { 1.0 } else { 0.5 };
        preview.update(sounded_picture(audio, opacity, revision));
        assert!(preview.state.audio.is_none(), "update {revision}");
        assert_eq!(preview.epoch(), epoch, "update {revision}");
    }
}

#[test]
fn picture_updates_of_a_preview_without_sound_keep_the_clock() {
    let aac = crate::extract_cases::tests_dir().join("corpus/audio-only-aac-priming.m4a");
    picture_updates_of_a_silent_run_keep_the_clock(Some(&aac));
}

#[test]
fn picture_updates_of_a_preview_whose_sound_has_no_file_keep_the_clock() {
    picture_updates_of_a_silent_run_keep_the_clock(None);
}

#[test]
fn picture_updates_of_a_sounding_preview_keep_the_clock() {
    let wav = Wav::new("sounding");
    let mut preview = Preview::new(sounded_picture(Some(&wav.0), 1.0, 0));
    preview.play();
    let (epoch, sounds) = (preview.epoch(), preview.sounds());
    for revision in 1..=10 {
        let opacity = if revision % 2 == 0 { 1.0 } else { 0.5 };
        preview.update(sounded_picture(Some(&wav.0), opacity, revision));
        assert_eq!((preview.epoch(), preview.sounds()), (epoch, sounds));
    }
}

#[test]
fn a_clip_with_a_new_sound_file_starts_the_sound_of_a_silent_run() {
    let wav = Wav::new("new-file");
    if !an_output_opens(&wav) {
        return;
    }
    let aac = crate::extract_cases::tests_dir().join("corpus/audio-only-aac-priming.m4a");
    let mut preview = Preview::new(sound_showing(&[&aac], 30, 0));
    preview.play();
    preview.falls_silent();
    assert!(!preview.sounds());
    preview.update(sound_showing(&[&wav.0], 30, 1));
    assert!(preview.sounds());
}

fn events_around_an_update(name: &str, sound_first: bool) -> Option<Vec<PlayerEvent>> {
    let wav = Wav::new(name);
    if !an_output_opens(&wav) {
        return None;
    }
    let with = |sound: bool, revision| {
        let wavs = [wav.0.as_path()];
        sound_showing(&wavs[..usize::from(sound)], 30, revision)
    };
    let mut preview = Preview::new(with(sound_first, 0));
    let said = Said::of(&preview.shared);
    preview.play();
    assert_eq!(preview.sounds(), sound_first);
    preview.update(with(!sound_first, 1));
    assert_eq!(preview.sounds(), !sound_first);
    Some(said.so_far(&preview.shared))
}

#[test]
fn an_update_that_starts_the_sound_says_so() {
    if let Some(said) = events_around_an_update("starts", false) {
        assert_eq!(
            said,
            [false, true].map(|sounding| PlayerEvent::Playing { sounding })
        );
    }
}

#[test]
fn an_update_that_stops_the_sound_says_so() {
    if let Some(said) = events_around_an_update("stops", true) {
        assert_eq!(
            said,
            [true, false].map(|sounding| PlayerEvent::Playing { sounding })
        );
    }
}

fn behind_what_it_took(preview: &Preview) -> i64 {
    let audio = preview.state.audio.as_ref().expect("an output");
    let taken = audio.taken_run_sample();
    taken - audio.heard_run_sample()
}

#[test]
fn an_audio_offset_moves_the_heard_position() {
    let wav = Wav::new("offset");
    if !an_output_opens(&wav) {
        return;
    }
    let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
    preview.apply(Command::AudioOffset(500));
    preview.play();
    let later = behind_what_it_took(&preview);
    preview.apply(Command::AudioOffset(-500));
    let earlier = behind_what_it_took(&preview);
    assert!((24_000..=72_000).contains(&later), "{later}");
    assert!((-24_000..=24_000).contains(&earlier), "{earlier}");
}

#[test]
fn a_play_ends_when_its_sound_has_been_heard_whatever_the_offset() {
    let wav = Wav::new("offset-end");
    if !an_output_opens(&wav) {
        return;
    }
    for (offset, heard_ms) in [(0, 1000), (-400, 1000), (-1500, 1000), (1500, 2500)] {
        let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
        preview.apply(Command::AudioOffset(offset));
        preview.play();
        let until = Instant::now() + Duration::from_secs(20);
        let last = last_frame(preview.state.showing.frame_rate, preview.state.showing.end);
        let mut without_a_wait = 0;
        while let Some(Turn::Show(time)) = preview.state.turn() {
            assert!(Instant::now() < until, "{offset} ms: goes on at {time:?}");
            assert!(offset >= 0 || preview.state.clock_time() < preview.state.showing.end);
            let wait = preview
                .state
                .until_next_frame(frame_index(preview.state.showing.frame_rate, time));
            if time < last || wait > Duration::ZERO || offset >= 0 {
                without_a_wait = 0;
            } else {
                without_a_wait += 1;
            }
            assert!(without_a_wait < 50, "{offset} ms: the last picture spins");
            std::thread::sleep(Duration::from_millis(2));
        }
        let audio = preview.state.audio.as_ref().expect("an output");
        let unshifted = audio.heard_run_sample() / 48 + i64::from(offset);
        assert!(
            (heard_ms - 80..heard_ms + 300).contains(&unshifted),
            "{offset} ms: ended at {unshifted} ms of sound"
        );
    }
}

#[test]
fn an_audio_offset_beyond_two_seconds_is_refused() {
    let engine = Alpha2::new(crate::EngineConfig::default());
    let request = PlayerRequest {
        project_json: super::tests::project_json(&[("a", "a.mp4")]),
        ..PlayerRequest::default()
    };
    let player = Player::new(engine, request).expect("player");
    for ms in [-2_001, 2_001, i32::MIN, i32::MAX] {
        assert!(matches!(
            player.set_audio_offset(ms),
            Err(Alpha2Error::InvalidInput { .. })
        ));
    }
    for ms in [-2_000, 0, 2_000] {
        player.set_audio_offset(ms).expect("within the range");
    }
    player.end();
}

#[test]
fn a_play_stays_on_its_start_until_it_is_heard() {
    let wav = Wav::new("first-frame");
    if !an_output_opens(&wav) {
        return;
    }
    let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
    preview.apply(Command::AudioOffset(2_000));
    preview.play();
    let audio = preview.state.audio.as_ref().expect("an output");
    let until = Instant::now() + Duration::from_secs(60);
    while audio.taken_run_sample() < 20_000 {
        assert!(Instant::now() < until, "the output takes samples");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(audio.heard_run_sample() < 0);
    assert_eq!(preview.state.clock_time(), MediaTime::ZERO);
}

fn failures_of_repeated_plays(audio: Option<&Path>) {
    let mut preview = Preview::new(sounded_picture(audio, 1.0, 0));
    let said = Said::of(&preview.shared);
    for revision in 1..=3 {
        preview.play();
        preview.falls_silent();
        preview.apply(Command::Pause);
        preview.update(sounded_picture(audio, 0.5, revision));
    }
    let failures = said
        .so_far(&preview.shared)
        .into_iter()
        .filter(|event| matches!(event, PlayerEvent::Failed { .. }))
        .collect::<Vec<_>>();
    let message = preview.shared.error.lock().expect("error").clone();
    let message = message.expect("a reason");
    assert!(message.starts_with(WITHOUT_SOUND), "{message}");
    assert_eq!(failures, [PlayerEvent::Failed { message }]);
}

#[test]
fn a_preview_without_an_output_says_why_once() {
    failures_of_repeated_plays(None);
}

#[test]
fn a_preview_whose_sound_does_not_decode_says_why_once() {
    let aac = crate::extract_cases::tests_dir().join("corpus/audio-only-aac-priming.m4a");
    failures_of_repeated_plays(Some(&aac));
}

#[test]
fn a_loop_that_sounds_goes_on_in_place_when_the_frame_rate_changes() {
    const LENGTH: i64 = SECOND / 2;
    let wav = Wav::new("loop-rate");
    if !an_output_opens(&wav) {
        return;
    }
    for (rounds, fps) in [(0, 60), (1, 30), (1, 60)] {
        let mut preview = Preview::new(sound_showing(&[&wav.0], 30, 0));
        preview.apply(Command::Play(PlayOptions {
            start_ticks: Some(0),
            end_ticks: Some(LENGTH),
            looping: true,
            rate: 1.0,
        }));
        let heard = |preview: &Preview| {
            let audio = preview.state.audio.as_ref().expect("audio");
            preview.state.ticks_at(audio.heard_run_sample())
        };
        while heard(&preview) < rounds * LENGTH + LENGTH / 5 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let before = heard(&preview);
        preview.update(sound_showing(&[&wav.0], fps, 1));
        let turn = preview.state.turn();
        let after = heard(&preview);
        let Some(Turn::Show(shown)) = turn else {
            panic!("round {rounds}, {fps} fps: {turn:?}");
        };
        let frame = SECOND / i64::from(fps);
        assert!(
            (before - frame..=after).any(|heard| heard.rem_euclid(LENGTH) == shown.ticks()),
            "round {rounds}, {fps} fps: {shown:?} between {before} and {after}"
        );
    }
}
