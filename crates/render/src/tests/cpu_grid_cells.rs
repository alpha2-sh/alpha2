//! Built-ins that cut the picture into cells, on the CPU against the GPU at sizes where cell edges
//! lie on pixel centers, and at 640x360, where none of their defaults puts one there.

use super::cpu_parity::{Parity, Side, Tolerance, test_card};
use super::cpu_transitions::band_card;
use crate::{EffectId, EffectParams, EffectRuntime, RenderSize};

const SIZES: [(u32, u32); 4] = [(640, 360), (320, 180), (960, 540), (854, 480)];

fn sizes() -> impl Iterator<Item = RenderSize> {
    SIZES
        .into_iter()
        .map(|(width, height)| RenderSize::new(width, height).expect("size"))
}

fn check_transition(name: &str, tolerance: Tolerance) {
    let parity = Parity::new();
    let id = EffectId::new(format!("alpha2.transition.{name}"), 1);
    for size in sizes() {
        let from = parity.picture(size, &test_card(size, false));
        let to = parity.picture(size, &band_card(size));
        #[allow(clippy::cast_precision_loss)]
        let ratio = size.width as f32 / size.height as f32;
        for progress in [0.25, 0.5, 0.7] {
            parity.check(
                &format!("cells-{name}-{}x{}-{progress}", size.width, size.height),
                size,
                tolerance,
                |graph, side: Side| {
                    let from = graph.add_source(from.view(side));
                    let to = graph.add_source(to.view(side));
                    graph.add_transition(
                        id.clone(),
                        from,
                        to,
                        EffectParams::new(),
                        EffectRuntime {
                            progress,
                            ratio,
                            ..Default::default()
                        },
                    )
                },
            );
        }
    }
}

fn check_effect(name: &str, tolerance: Tolerance) {
    let parity = Parity::new();
    let id = EffectId::new(format!("alpha2.effect.{name}"), 1);
    for size in sizes() {
        let card = parity.picture(size, &test_card(size, false));
        parity.check(
            &format!("cells-{name}-{}x{}", size.width, size.height),
            size,
            tolerance,
            |graph, side: Side| {
                let source = graph.add_source(card.view(side));
                graph.add_effect(
                    id.clone(),
                    source,
                    EffectParams::new(),
                    EffectRuntime::default(),
                )
            },
        );
    }
}

#[test]
fn strip_datamosh_glitch_cells_match() {
    check_transition("strip-datamosh-glitch", Tolerance::Steps);
}

#[test]
fn static_fade_cells_match() {
    check_transition("static-fade", Tolerance::Edges);
}

#[test]
fn random_squares_cells_match() {
    check_transition("random-squares", Tolerance::Edges);
}

#[test]
fn block_dissolve_cells_match() {
    check_transition("block-dissolve", Tolerance::Edges);
}

#[test]
fn tiles_wave_cells_match() {
    check_transition("tiles-wave", Tolerance::Edges);
}

#[test]
fn grid_flip_cells_match() {
    check_transition("grid-flip", Tolerance::Edges);
}

#[test]
fn drop_zone_flicker_cells_match() {
    check_transition("drop-zone-flicker", Tolerance::Edges);
}

#[test]
fn old_tv_lost_signal_cells_match() {
    check_transition("old-tv-lost-signal", Tolerance::Edges);
}

#[test]
fn screen_melt_cells_match() {
    check_transition("screen-melt", Tolerance::Edges);
}

#[test]
fn glitch_transition_cells_match() {
    check_transition("glitch", Tolerance::Edges);
}

#[test]
fn chessboard_cells_match() {
    check_transition("chessboard", Tolerance::Edges);
}

#[test]
fn pixelize_cells_match() {
    check_transition("pixelize", Tolerance::Edges);
}

#[test]
fn glitch_effect_cells_match() {
    check_effect("glitch", Tolerance::Edges);
}

#[test]
fn pixelate_cells_match() {
    check_effect("pixelate", Tolerance::Edges);
}
