//! The preview on a device its driver reports lost.

use std::sync::Arc;
use std::time::{Duration, Instant};

use alpha2_test_support::{Capability, skip};

use crate::own_process::in_own_process;
use crate::{Alpha2, EngineConfig, Player, PlayerRequest};

const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;
const DRAWS_WITHIN: Duration = Duration::from_secs(60);

fn request() -> PlayerRequest {
    let end = 60 * SECOND;
    let project = serde_json::json!({"schema_version": 1, "id": "p", "name": "p",
        "settings": {"width": 320, "height": 192, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [{"id": "noise", "kind": "generated", "generator": {"type": "effect",
            "effect": {"id": "alpha2.generator.fractal-noise", "version": 1, "params": {
                "evolution": {"mode": "keyframes", "keyframes": [
                    {"time": 0, "value": {"type": "float", "value": 0.0},
                        "interpolation": {"type": "linear"}},
                    {"time": end, "value": {"type": "float", "value": 360.0},
                        "interpolation": {"type": "hold"}}
                ]}}}}}],
        "timeline": {"tracks": [{"id": "t", "name": "T", "kind": "video", "clips": [{"id": "c",
            "source_id": "noise", "timeline_range": {"start": 0, "end": end},
            "source_range": {"start": 0, "end": end}}]}]}});
    PlayerRequest {
        project_json: project.to_string(),
        ..PlayerRequest::default()
    }
}

fn shows_more_than(player: &Player, frames: u64) -> bool {
    let deadline = Instant::now() + DRAWS_WITHIN;
    while player.frames_presented() <= frames && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    player.frames_presented() > frames
}

fn attached(window: u64) -> Option<Arc<Player>> {
    let player = Player::new(Alpha2::new(EngineConfig::default()), request()).expect("player");
    player.lossy_devices().enable();
    player.attach_window(window, 320, 192).expect("attach");
    let shown = shows_more_than(&player, 0);
    match player.last_error() {
        Some(error) if error.starts_with(crate::player::PRESENT_REFUSED) => {
            skip!(Capability::WindowPresent, "{error}");
            return None;
        }
        error => assert!(shown, "no first frame: {error:?}"),
    }
    if player.lossy_devices().newest().is_none() {
        skip!(Capability::Vulkan, "no Vulkan 1.2 device presents here");
        return None;
    }
    Some(player)
}

fn window() -> Option<u64> {
    match crate::x11::lasting_window(320, 192) {
        Ok(window) => Some(window),
        Err(reason) => {
            skip!(Capability::WindowPresent, "{reason}");
            None
        }
    }
}

#[test]
fn a_preview_draws_again_after_the_driver_lost_its_device() {
    in_own_process(|| {
        let Some(window) = window() else {
            return;
        };
        for submissions in 0..=4 {
            let Some(player) = attached(window) else {
                return;
            };
            let before = player.frames_presented();
            let switch = player.lossy_devices().newest().expect("a switch");
            switch.lose_after_submissions(submissions);
            for step in 1..=3 {
                let shown = player.frames_presented();
                player.seek(step * SECOND);
                assert!(
                    shows_more_than(&player, shown),
                    "seek {step} with a loss after {submissions} submissions: {} frames after \
                 {before}, last error {:?}",
                    player.frames_presented(),
                    player.last_error()
                );
            }
            let devices = player.lossy_devices();
            assert!(devices.count() >= 2, "a new device");
            assert!(
                devices.count() <= 1 + devices.losses(),
                "{} devices after {} losses",
                devices.count(),
                devices.losses()
            );
            player.end();
        }
    });
}

#[test]
fn a_paused_preview_draws_again_when_the_new_device_is_lost_too() {
    in_own_process(|| {
        let Some(window) = window() else {
            return;
        };
        for submissions in 0..=2 {
            let Some(player) = attached(window) else {
                return;
            };
            let devices = player.lossy_devices();
            devices.newest().expect("a switch").lose_now();
            devices.lose_next_after(submissions);
            let shown = player.frames_presented();
            player.seek(SECOND);
            assert!(
                shows_more_than(&player, shown),
                "the new device lost after {submissions} submissions: {:?}",
                player.last_error()
            );
            player.end();
        }
    });
}

#[test]
fn a_paused_preview_draws_again_once_a_device_opens() {
    in_own_process(|| {
        let Some(window) = window() else {
            return;
        };
        let Some(player) = attached(window) else {
            return;
        };
        let devices = player.lossy_devices();
        devices.newest().expect("a switch").lose_now();
        devices.refuse_opens(3);
        let shown = player.frames_presented();
        player.seek(SECOND);
        assert!(
            shows_more_than(&player, shown),
            "after three refusals: {:?}",
            player.last_error()
        );
        player.end();
    });
}

#[test]
fn a_window_detached_before_a_device_opens_is_not_drawn_into() {
    in_own_process(|| {
        let Some(window) = window() else {
            return;
        };
        let Some(player) = attached(window) else {
            return;
        };
        let devices = player.lossy_devices();
        devices.newest().expect("a switch").lose_now();
        devices.refuse_opens(1);
        let shown = player.frames_presented();
        let opened = devices.count();
        player.seek(SECOND);
        player.detach_window();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(player.frames_presented(), shown);
        assert_eq!(devices.count(), opened);
        player.end();
    });
}

#[test]
fn a_lost_device_leaves_the_window_to_the_next_player() {
    in_own_process(|| {
        let Some(window) = window() else {
            return;
        };
        for detach_first in [false, true] {
            let Some(player) = attached(window) else {
                return;
            };
            let switch = player.lossy_devices().newest().expect("a switch");
            switch.lose_now();
            if detach_first {
                player.detach_window();
                player.attach_window(window, 320, 192).expect("attach");
                let shown = player.frames_presented();
                assert!(shows_more_than(&player, shown), "{:?}", player.last_error());
            } else {
                player.resize(300, 180);
            }
            player.end();
            let Some(next) = attached(window) else {
                panic!("the next player does not present");
            };
            next.end();
        }
    });
}
