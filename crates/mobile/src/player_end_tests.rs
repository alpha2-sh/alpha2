use std::sync::mpsc;

use alpha2_host_media::audio_stream::{PcmOnly, WithPcm};

use super::*;

const MISSING: &str = "sound-without-a-file";

struct LetsGoOfThePlayer {
    player: Mutex<Option<Arc<Player>>>,
    how: fn(Arc<Player>),
    done: Mutex<mpsc::Sender<String>>,
}

impl crate::DiagnosticListener for LetsGoOfThePlayer {
    fn on_diagnostic(&self, line: String) -> Result<(), crate::ListenerFailure> {
        if line.contains(MISSING)
            && let Some(player) = self.player.lock().expect("player").take()
        {
            while Arc::strong_count(&player) > 1 {
                std::thread::yield_now();
            }
            (self.how)(player);
            let thread = std::thread::current().name().unwrap_or_default().to_owned();
            self.done.lock().expect("done").send(thread).expect("heard");
        }
        Ok(())
    }
}

struct Sounds;

impl crate::platform::Platform for Sounds {
    fn media_capabilities(&self) -> serde_json::Value {
        serde_json::json!({})
    }

    fn open_check(
        &self,
        _path: &Path,
        _kind: alpha2_model::MediaKind,
    ) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn export(
        &self,
        _job: crate::platform::ExportJob,
    ) -> Result<crate::session::ExportOutcome, Alpha2Error> {
        Err(Alpha2Error::Aborted)
    }

    fn audio_decoders(&self) -> Option<Arc<dyn AudioBackends>> {
        Some(Arc::new(WithPcm(PcmOnly)))
    }
}

fn player_without_its_sound() -> Arc<Player> {
    let engine = Alpha2::with_platform(crate::EngineConfig::default(), Arc::new(Sounds));
    let range = serde_json::json!({"start": 0, "end": 10 * alpha2_time::TICKS_PER_SECOND});
    let project_json = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "p",
        "settings": {"width": 16, "height": 16, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [{"id": MISSING, "locator": "a.wav", "kind": "audio"}],
        "timeline": {"tracks": [{"id": "t", "name": "t", "kind": "audio", "clips": [{
            "id": "c", "source_id": MISSING, "timeline_range": range, "source_range": range}]}]}
    })
    .to_string();
    let request = PlayerRequest {
        project_json,
        ..PlayerRequest::default()
    };
    Player::new(engine, request).expect("player")
}

fn let_go_in_the_listener(how: fn(Arc<Player>)) {
    let _turn = crate::diagnostics::listener_turn();
    let player = player_without_its_sound();
    let shared = Arc::clone(&player.shared);
    let (done, heard) = mpsc::channel();
    crate::set_diagnostic_listener(Some(Arc::new(LetsGoOfThePlayer {
        player: Mutex::new(Some(Arc::clone(&player))),
        how,
        done: Mutex::new(done),
    })));
    player.play();
    drop(player);
    let thread = heard.recv_timeout(Duration::from_secs(20));
    let exited = shared.wait_exited(Duration::from_secs(2));
    crate::set_diagnostic_listener(None);
    assert_eq!(thread.as_deref(), Ok("alpha2-preview"));
    assert!(exited, "the preview thread goes on");
}

#[test]
fn a_diagnostic_listener_may_end_the_player() {
    static ENDED: Mutex<Option<Arc<Player>>> = Mutex::new(None);
    let_go_in_the_listener(|player| {
        player.end();
        *ENDED.lock().expect("ended") = Some(player);
    });
    let player = ENDED.lock().expect("ended").take().expect("the player");
    player.end();
}

#[test]
fn a_diagnostic_listener_may_drop_the_player() {
    let_go_in_the_listener(drop);
}

#[test]
fn ending_a_player_from_another_thread_waits_for_its_thread() {
    let player = player_without_its_sound();
    player.play();
    player.end();
    assert!(player.shared.wait_exited(Duration::ZERO));
}
