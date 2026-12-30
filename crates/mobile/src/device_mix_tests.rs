//! The mix of a preview over a phone's own decoders.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use alpha2_host_pipeline::preview_audio::Mixer;
use alpha2_media::CancelToken;
use serde_json::{Value, json};

use crate::device_tests::{sound_export_time, sound_project, write_pcm};
use crate::measurements::measured;

const RATE: i64 = 48_000;
const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;
const RING: Duration = Duration::from_millis(171);
const BLOCK: i64 = 1_024;
const TRACKS: usize = 4;
const EMULATED: bool = cfg!(target_arch = "x86_64");

struct Recording(PathBuf);

impl Recording {
    fn new(name: &str) -> Self {
        let temp = |end: &str| std::env::temp_dir().join(format!("alpha2-mix-{name}.{end}"));
        let (wav, sound) = (temp("wav"), temp("m4a"));
        write_pcm(&wav, 48_000, 24 * 48_000, |index| {
            let mixed = index.wrapping_mul(0x9e37_79b9) ^ (index >> 7).wrapping_mul(0x85eb_ca6b);
            i16::try_from((mixed >> 13) % 401).expect("small") - 200
        });
        sound_export_time(sound_project(24, 1), &wav, &sound);
        let _ = std::fs::remove_file(wav);
        Self(sound)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn layered(tracks: usize, effects: &Value) -> String {
    let whole = json!({"start": 0, "end": 24 * SECOND});
    let sources = (0..tracks)
        .map(|track| {
            json!({"id": format!("sound-{track}"), "locator": "fixture://sound", "kind": "audio"})
        })
        .collect::<Vec<_>>();
    let made = (0..tracks)
        .map(|track| {
            let effects = if track == 0 {
                effects.clone()
            } else {
                json!([])
            };
            json!({"id": format!("track-{track}"), "name": "Sound", "kind": "audio",
                "audio": {"effects": effects},
                "clips": [{"id": format!("clip-{track}"), "source_id": format!("sound-{track}"),
                    "timeline_range": whole, "source_range": whole}]})
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1, "id": "layers", "name": "Layers",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": RATE},
        "sources": sources,
        "timeline": {"tracks": made}
    })
    .to_string()
}

fn compressor_and_reverb() -> Value {
    let constant = |value: f64| json!({"mode": "constant", "value": value});
    json!([
        {"type": "compressor", "threshold_db": constant(-18.0), "ratio": constant(4.0),
            "attack_ms": 10.0, "release_ms": 300.0, "lookahead_ms": 0.0},
        {"type": "reverb", "room_size": 0.9, "damping": 0.2, "mix": constant(0.3)}
    ])
}

fn mixer_of(
    recording: &Recording,
    tracks: usize,
    effects: &Value,
) -> Mixer<impl alpha2_host_pipeline::ProjectAudioSources + use<>> {
    let project = alpha2_model::Project::from_json(&layered(tracks, effects)).expect("loads");
    let assets: HashMap<String, PathBuf> = (0..tracks)
        .map(|track| (format!("sound-{track}"), recording.0.clone()))
        .collect();
    let decoders = crate::platform::current()
        .audio_decoders()
        .expect("audio decoders");
    let sources =
        crate::export::audio_windows(&project, &assets, decoders, (48_000, 64 << 20), None)
            .expect("sources");
    let snapshot = alpha2_engine::EngineProject::new(project).expect("snapshot");
    Mixer::new(snapshot, sources).expect("mix")
}

#[test]
fn a_loop_wrap_mixes_within_the_ring() {
    let recording = Recording::new("wrap");
    let mut mixer = mixer_of(&recording, TRACKS, &compressor_and_reverb());
    let start = 20 * RATE;
    mixer.set_loop_start(Some(start));
    let cancel = CancelToken::default();
    let mut firsts = Vec::new();
    for _ in 0..5 {
        for block in 0..RATE / BLOCK {
            let started = Instant::now();
            mixer
                .block(start + block * BLOCK, 1_024, &cancel)
                .expect("mixes");
            if block == 0 {
                firsts.push(started.elapsed());
            }
        }
    }
    measured(&format!(
        "{TRACKS} tracks, a compressor and a reverb, a loop from 20 s: the first block takes \
         {:.1?}, then at each wrap {:.1?}",
        firsts[0],
        &firsts[1..]
    ));
    let slowest = firsts[1..].iter().max().expect("wraps");
    let longest = if EMULATED { firsts[0] / 2 } else { RING };
    assert!(*slowest < longest, "{slowest:?} of {longest:?}");
}

fn measured_history(name: &str, tracks: usize) {
    let recording = Recording::new(name);
    let constant = |value: f64| json!({"mode": "constant", "value": value});
    let compressor = json!([{"type": "compressor", "threshold_db": constant(-18.0),
        "ratio": constant(4.0), "attack_ms": 10.0, "release_ms": 300.0, "lookahead_ms": 0.0}]);
    let reverb = json!([{"type": "reverb", "room_size": 0.9, "damping": 0.2,
        "mix": constant(0.3)}]);
    let cancel = CancelToken::default();
    for (effect, effects) in [
        ("the default limiter only", json!([])),
        ("a compressor with a release of 300 ms on one", compressor),
        ("a reverb of room 0.9 on one", reverb),
    ] {
        let first_block_at = |start: i64| {
            let least = (0..3)
                .map(|_| {
                    let mut mixer = mixer_of(&recording, tracks, &effects);
                    let started = Instant::now();
                    mixer.block(start, 1_024, &cancel).expect("mixes");
                    started.elapsed()
                })
                .min();
            least.expect("rounds")
        };
        let (at_the_start, late) = (first_block_at(0), first_block_at(20 * RATE));
        measured(&format!(
            "{tracks} tracks, {effect}: the first block takes {at_the_start:.1?} at 0 s and \
             {late:.1?} at 20 s; the ring holds {RING:.1?}"
        ));
    }
}

#[test]
fn measure_the_history_of_one_track() {
    measured_history("history-one", 1);
}

#[test]
fn measure_the_history_of_four_tracks() {
    measured_history("history-four", TRACKS);
}

#[cfg(target_os = "ios")]
fn plays_a_loop_without_a_gap(name: &str, tracks: usize, effects: &Value, start: i64) {
    use alpha2_test_support::{Capability, skip};

    let recording = Recording::new(name);
    let assets = (0..tracks)
        .map(|track| {
            let path = recording.0.to_string_lossy().into_owned();
            (format!("sound-{track}"), path)
        })
        .collect();
    let request = crate::PlayerRequest {
        project_json: layered(tracks, effects),
        assets,
        ..crate::PlayerRequest::default()
    };
    let engine = crate::Alpha2::new(crate::EngineConfig::default());
    let player = crate::Player::new(engine, request).expect("player");
    player
        .play_with(crate::PlayOptions {
            start_ticks: Some(start * SECOND),
            end_ticks: Some((start + 1) * SECOND),
            looping: true,
            rate: 1.0,
        })
        .expect("plays");
    let until = Instant::now() + Duration::from_secs(5);
    while !player.is_sounding() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    if !player.is_sounding() {
        skip!(Capability::AudioOutput, "{:?}", player.last_error());
        player.end();
        return;
    }
    std::thread::sleep(Duration::from_millis(300));
    let mut before = player.audio_shortfall();
    let missed = (0..4)
        .map(|_| {
            std::thread::sleep(Duration::from_millis(1_025));
            let now = player.audio_shortfall();
            now - std::mem::replace(&mut before, now)
        })
        .collect::<Vec<_>>();
    measured(&format!(
        "{name}: {missed:?} frames played silent in four rounds"
    ));
    player.end();
    crate::device_tests::assert_no_shortfall_in_each_round(&missed);
    assert_eq!(player.last_error(), None, "{name}");
}

#[cfg(target_os = "ios")]
#[test]
fn a_loop_at_the_start_with_effects_has_no_gap() {
    plays_a_loop_without_a_gap("loop-start", TRACKS, &compressor_and_reverb(), 0);
}

#[cfg(target_os = "ios")]
#[test]
fn a_loop_at_twenty_seconds_without_an_effect_has_no_gap() {
    plays_a_loop_without_a_gap("loop-plain", TRACKS, &json!([]), 20);
}

#[cfg(target_os = "ios")]
#[test]
fn a_loop_at_twenty_seconds_with_effects_has_no_gap() {
    plays_a_loop_without_a_gap("loop-effects", TRACKS, &compressor_and_reverb(), 20);
}
