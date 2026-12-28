#[cfg(target_os = "linux")]
use alpha2_test_support::skip;
use alpha2_test_support::{Capability, available};

use super::tests::{SECOND, test_session};
use super::*;

const HALFTONE: &str = "alpha2.effect.halftone";
const EMBOSS: &str = "alpha2.effect.emboss";

fn request(effects: &[&str]) -> PlayerRequest {
    let clips = (0..=effects.len()).map(|index| {
        let start = i64::try_from(index).expect("index") * SECOND;
        let mut clip = serde_json::json!({"id": format!("c{index}"), "source_id": "fill",
            "timeline_range": {"start": start, "end": start + SECOND},
            "source_range": {"start": 0, "end": SECOND}});
        if index > 0 {
            clip["composition"] = serde_json::json!({"id": format!("k{index}")});
        }
        clip
    });
    let compositions = effects.iter().enumerate().map(|(index, id)| {
        serde_json::json!({"id": format!("k{}", index + 1), "output": "fx", "nodes": [
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "fx", "op": {"type": "effect", "input": "clip",
                "effect": {"id": id, "version": 1}}}]})
    });
    let project = serde_json::json!({"schema_version": 1, "id": "p", "name": "p",
        "settings": {"width": 320, "height": 192, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [{"id": "fill", "kind": "generated", "generator": {"type": "fill",
            "paint": {"type": "solid",
                "color": {"red": 0.8, "green": 0.3, "blue": 0.1, "alpha": 1.0}}}}],
        "compositions": compositions.collect::<Vec<_>>(),
        "timeline": {"tracks": [{"id": "t", "name": "T", "kind": "video",
            "clips": clips.collect::<Vec<_>>()}]}});
    PlayerRequest {
        project_json: project.to_string(),
        ..PlayerRequest::default()
    }
}

fn showing(effects: &[&str]) -> Showing {
    Showing::new(request(effects), Vec::new(), 0).expect("loads")
}

fn renderer() -> Option<Renderer> {
    let gpu = available!(
        Capability::GpuRenderer,
        pollster::block_on(alpha2_gpu::GpuContext::request_product())
    )?;
    let mut renderer = Renderer::new(gpu);
    renderer.register_builtins().expect("built-in effects");
    Some(renderer)
}

fn created(renderer: &Renderer) -> u64 {
    renderer.diagnostics().pipeline_creation.created
}

#[test]
fn the_effects_of_a_project_are_prepared_one_at_a_time() {
    let Some(renderer) = renderer() else {
        return;
    };
    let before = created(&renderer);
    let mut ahead = EffectsAhead::of(&showing(&[HALFTONE, EMBOSS]).snapshot);
    for prepared in 1..=2 {
        assert!(ahead.prepare_next(&renderer));
        assert_eq!(created(&renderer) - before, prepared);
    }
    assert!(!ahead.prepare_next(&renderer));
    assert!(!EffectsAhead::of(&showing(&[]).snapshot).prepare_next(&renderer));
    assert_eq!(created(&renderer) - before, 2);
}

#[test]
fn a_command_goes_before_the_next_effect() {
    let (sender, commands) = mpsc::channel();
    let mut prepared = 0;
    let command = command_after(&commands, || {
        prepared += 1;
        if prepared == 2 {
            sender
                .send(Command::Resize {
                    width: 64,
                    height: 36,
                })
                .expect("send");
        }
        prepared < 5
    });
    assert!(matches!(command, Ok(Command::Resize { width: 64, .. })));
    assert_eq!(prepared, 2);
}

#[test]
fn a_replaced_project_prepares_its_own_effects() {
    let session = test_session(&Alpha2::new(crate::EngineConfig::default()));
    let shared = Arc::new(Shared::default());
    let mut state = State::new(&session, showing(&[HALFTONE]), &shared);
    assert_eq!(state.effects_ahead.0, [EffectId::from_static(HALFTONE, 1)]);
    state.effects_ahead.0.clear();
    let token = shared.render_token();
    state.update(showing(&[EMBOSS]), &session, &shared, &token);
    assert_eq!(state.effects_ahead.0, [EffectId::from_static(EMBOSS, 1)]);
}

#[cfg(target_os = "linux")]
#[test]
fn an_idle_preview_prepares_the_effects_of_its_project() {
    let window = match crate::x11::lasting_window(320, 192) {
        Ok(window) => window,
        Err(error) => {
            skip!(Capability::WindowPresent, "{error}");
            return;
        }
    };
    let engine = Alpha2::new(crate::EngineConfig::default());
    let player = Player::new(Arc::clone(&engine), request(&[HALFTONE, EMBOSS])).expect("player");
    let prepared = || player.shared.effects_prepared.load(Ordering::Acquire);
    let until = |done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        done()
    };
    player.attach_window(window, 320, 192).expect("attach");
    let shown = until(&|| player.frames_presented() > 0 || player.last_error().is_some());
    if let Some(error) = player.last_error()
        && error.starts_with(PRESENT_REFUSED)
    {
        skip!(Capability::WindowPresent, "{error}");
        return;
    }
    assert!(shown, "no first frame");
    assert!(until(&|| prepared() == 2), "{} prepared", prepared());
    assert_eq!(player.frames_presented(), 1);
    player.update(request(&[HALFTONE])).expect("update");
    assert!(until(&|| prepared() == 3), "{} prepared", prepared());
    assert_eq!(player.last_error(), None);
}
