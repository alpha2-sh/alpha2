use super::layout::{Both, H, W, at, c, graph_nodes, layout, len, project, solid, square, text};
use super::text_look::look_renderer;
use super::*;
use crate::layout::paint::PaintItem;

fn moved(x: f32, y: f32) -> String {
    format!(
        r#", "translate": {}"#,
        c(&format!(r#"{{ "x": {x}, "y": {y} }}"#))
    )
}

fn alone(node: &str) -> crate::EngineProject {
    project(&layout(&format!(r#"{{ "children": [ {node} ] }}"#)), "", "")
}

fn most_apart(one: &[u8], other: &[u8]) -> u8 {
    one.iter()
        .zip(other)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .expect("pixels")
}

fn drawn_pixels(pixels: &[u8]) -> usize {
    let backdrop = at(pixels, 0, H - 1);
    pixels
        .chunks(4)
        .filter(|pixel| most_apart(pixel, &backdrop) > 60)
        .count()
}

fn red() -> String {
    solid(0.9, 0.1, 0.1, 1.0)
}

fn blue() -> String {
    solid(0.1, 0.2, 0.9, 1.0)
}

fn ellipse(left: f32, top: f32, extra: &str) -> String {
    format!(
        r##"{{ "position": "absolute", "inset": {{ "left": {left}, "top": {top} }},
             "width": {side}, "height": {side}, "shape": {{ "items": [
                {{ "type": "ellipse", "center": {centre}, "size": {size} }},
                {{ "type": "fill", "paint": {{ "mode": "constant", "value": {{ "type": "linear_gradient",
                   "start": {{ "x": 0, "y": 0 }}, "end": {{ "x": 1, "y": 1 }}, "stops": [
                     {{ "offset": 0, "color": "#ff0000" }}, {{ "offset": 1, "color": "#0000ff" }} ] }} }} }} ] }} {extra} }}"##,
        left = len(left),
        top = len(top),
        side = len(0.5),
        centre = c(r#"{ "x": 0.5, "y": 0.5 }"#),
        size = c(r#"{ "x": 0.8, "y": 0.6 }"#),
    )
}

fn clipped(left: f32, top: f32, extra: &str) -> String {
    let triangle = format!(
        r#"{{ "shape": {{ "type": "ellipse", "center": {}, "size": {} }} }}"#,
        c(r#"{ "x": 0.5, "y": 0.5 }"#),
        c(r#"{ "x": 0.9, "y": 0.9 }"#),
    );
    let inside = square(0.2, 0.2, &blue(), "");
    square(
        left,
        top,
        &red(),
        &format!(
            r#", "overflow": "hidden", "clip_path": {triangle}, "children": [ {inside} ] {extra}"#
        ),
    )
}

fn nested(left: f32, top: f32, extra: &str) -> String {
    let inside = square(
        0.1,
        0.1,
        &blue(),
        &format!(r#"{}, "opacity": {}"#, moved(0.1, 0.2), c("0.5")),
    );
    square(
        left,
        top,
        &red(),
        &format!(r#", "children": [ {inside} ] {extra}"#),
    )
}

fn shadowed(left: f32, top: f32, extra: &str) -> String {
    let word = text(
        "HI",
        0.3,
        r##", "shadows": [ { "color": "#0000ff", "offset": { "x": 0.2, "y": 0.2 }, "blur": 0.2 } ]"##,
    );
    square(
        left,
        top,
        &solid(1.0, 1.0, 0.8, 1.0),
        &format!(r#", "children": [ {word} ] {extra}"#),
    )
}

fn blended_text(left: f32, top: f32, extra: &str) -> String {
    text(
        "HI",
        0.5,
        &format!(
            r#", "position": "absolute", "inset": {{ "left": {}, "top": {} }},
               "fill": {}, "blend_mode": "difference" {extra}"#,
            len(left),
            len(top),
            solid(1.0, 1.0, 1.0, 1.0)
        ),
    )
}

type Card = fn(f32, f32, &str) -> String;

const CARDS: [(&str, Card); 5] = [
    ("fill", |left, top, extra| square(left, top, &red(), extra)),
    ("shape", ellipse),
    ("clipped", clipped),
    ("nested group", nested),
    ("shadowed text", shadowed),
];

#[test]
fn a_box_laid_out_past_the_canvas_is_drawn_where_it_moves_to() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let blended: (&str, Card) = ("blended text", blended_text);
    for (what, card) in CARDS.into_iter().chain([blended]) {
        let still = both.draw(&alone(&card(0.6, 0.2, &moved(0.0, 0.0))));
        for (side, left, top) in [
            ("right", 1.9, 0.2),
            ("crossing the right edge", 1.5, 0.2),
            ("below", 0.6, 1.4),
            ("above and left", -0.9, -0.8),
        ] {
            let outside = both.draw(&alone(&card(left, top, &moved(0.6 - left, 0.2 - top))));
            for ((name, still), (_, outside)) in still.iter().zip(&outside) {
                assert!(drawn_pixels(still) > 2_000, "{what}, {name}");
                let apart = most_apart(still, outside);
                assert!(apart <= 2, "{what}, laid out {side}, {name}: {apart}");
            }
        }
    }
}

fn scenes(project: &crate::EngineProject, ticks: i64) -> Vec<u128> {
    fn collect(items: &[PaintItem], keys: &mut Vec<u128>) {
        for item in items {
            match item {
                PaintItem::Vector { scene, .. } => keys.push(scene.key),
                PaintItem::Group { items, clip, .. } => {
                    collect(items, keys);
                    keys.extend(clip.iter().map(|clip| clip.key));
                }
                PaintItem::Text { .. } | PaintItem::Image { .. } => {}
            }
        }
    }
    let size = RenderSize::new(W, H).expect("size");
    let cpu = alpha2_render::CpuRenderer::new(1);
    let mut texts = super::layout::texts();
    let frame = project.evaluate(MediaTime(ticks)).expect("evaluates");
    texts.prepare(&cpu, &frame, size).expect("prepared");
    let (plan, time) = crate::text::frame_layouts(&frame).next().expect("a layout");
    let key = crate::text::layout_key(plan.evaluate(time).key, size);
    let mut keys = Vec::new();
    collect(&texts.layout(key).expect("prepared").items, &mut keys);
    keys
}

fn sliding(axis: &str, from: f32, to: f32) -> String {
    let point = |value: f32| {
        if axis == "x" {
            format!(r#"{{ "x": {value}, "y": 0 }}"#)
        } else {
            format!(r#"{{ "x": 0, "y": {value} }}"#)
        }
    };
    format!(
        r#", "translate": {{ "mode": "keyframes", "keyframes": [
             {{ "time": 0, "value": {}, "interpolation": {{ "type": "linear" }} }},
             {{ "time": 120000, "value": {}, "interpolation": {{ "type": "hold" }} }} ] }}"#,
        point(from),
        point(to),
    )
}

#[test]
fn a_moved_card_keeps_its_picture_in_the_cache() {
    for (what, card) in CARDS {
        let project = alone(&card(2.0, 0.2, &sliding("x", 0.0, -3.0)));
        let first = scenes(&project, 0);
        assert!(!first.is_empty(), "{what}");
        for ticks in [20_000, 61_000, 120_000] {
            assert_eq!(scenes(&project, ticks), first, "{what} at {ticks}");
        }
    }
}

const ROWS: usize = 6;

fn column(rows: &[String], top: f32, extra: &str) -> String {
    format!(
        r#"{{ "position": "absolute", "flex_direction": "column",
             "inset": {{ "left": {}, "top": {} }} {extra}, "children": [ {} ] }}"#,
        len(0.4),
        len(top),
        rows.join(", ")
    )
}

fn row(content: &str) -> String {
    format!(
        r#"{{ "width": {}, "height": {}, "flex_shrink": {} {content} }}"#,
        len(1.0),
        len(0.6),
        c("0")
    )
}

fn credits(shown: impl Fn(usize) -> bool) -> Vec<String> {
    let words = ["Aa", "Bb", "Cc", "Dd", "Ee", "Ff"];
    (0..ROWS)
        .map(|index| {
            if !shown(index) {
                return row("");
            }
            let paint = if index % 2 == 0 { red() } else { blue() };
            row(&format!(
                r#", "background": {paint}, "border_radius": {}, "children": [ {} ]"#,
                len(0.1),
                text(words[index], 0.3, "")
            ))
        })
        .collect()
}

fn far_apart(one: &[u8], other: &[u8]) -> usize {
    one.chunks(4)
        .zip(other.chunks(4))
        .filter(|(a, b)| most_apart(a, b) > 48)
        .count()
}

#[test]
fn a_scrolled_column_shows_what_started_below_the_canvas() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let fade = format!(r#", "opacity": {}"#, c("0.5"));
    let blend = r#", "blend_mode": "multiply""#;
    let glow = r##", "shadows": [ { "color": "#00ff00", "offset": { "x": 0.1, "y": 0.1 }, "blur": 0.3 } ]"##;
    let glowing = (0..ROWS)
        .map(|_| row(&format!(r#", "children": [ {} ]"#, text("Glow", 0.3, glow))))
        .collect::<Vec<_>>();
    let plain = credits(|_| true);
    for (what, rows, extra, scrolls) in [
        ("plain", &plain, "", [0.6, 1.5, 3.2]),
        ("faded", &plain, fade.as_str(), [0.6, 1.5, 3.2]),
        ("blended", &plain, blend, [0.6, 1.5, 3.2]),
        ("shadowed", &glowing, "", [0.6, 1.2, 2.4]),
    ] {
        for scroll in scrolls {
            let still = both.draw(&alone(&column(rows, -scroll, extra)));
            let scrolled = both.draw(&alone(&column(
                rows,
                0.0,
                &format!("{extra}{}", moved(0.0, -scroll)),
            )));
            for ((name, still), (_, scrolled)) in still.iter().zip(&scrolled) {
                assert!(drawn_pixels(still) > 2_000, "{what}, {name}");
                let apart = most_apart(still, scrolled);
                assert!(apart <= 2, "{what} scrolled by {scroll}, {name}: {apart}");
            }
        }
    }
}

#[test]
fn a_tall_column_scrolled_turned_and_scaled_matches_its_parts() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    for (what, transform) in [
        (
            "turned",
            format!(r#"{}, "rotation_degrees": {}"#, moved(0.1, -1.0), c("30")),
        ),
        (
            "grown and turned",
            format!(
                r#"{}, "rotation_degrees": {}, "scale": {}"#,
                moved(0.0, -0.8),
                c("-15"),
                c(r#"{ "x": 1.5, "y": 1.5 }"#)
            ),
        ),
        (
            "shrunk to fit",
            format!(
                r#"{}, "scale": {}"#,
                moved(0.0, -1.3),
                c(r#"{ "x": 0.25, "y": 0.25 }"#)
            ),
        ),
        (
            "stretched",
            format!(
                r#"{}, "scale": {}"#,
                moved(0.0, -0.4),
                c(r#"{ "x": 1.4, "y": 0.7 }"#)
            ),
        ),
    ] {
        let whole = both.draw(&alone(&column(&credits(|_| true), 0.0, &transform)));
        let parts = (0..ROWS)
            .map(|shown| {
                both.draw(&alone(&column(
                    &credits(|index| index == shown),
                    0.0,
                    &transform,
                )))
            })
            .collect::<Vec<_>>();
        for (index, (name, whole)) in whole.iter().enumerate() {
            let backdrop = at(&both.draw(&alone(&row("")))[index].1, 0, 0);
            let expected = (0..whole.len() / 4)
                .flat_map(|pixel| {
                    parts
                        .iter()
                        .map(|part| &part[index].1[pixel * 4..][..4])
                        .max_by_key(|part| most_apart(part, &backdrop))
                        .expect("a part")
                        .to_vec()
                })
                .collect::<Vec<_>>();
            let drawn = drawn_pixels(&expected);
            assert!(drawn > 2_000, "{what}, {name}: {drawn}");
            let apart = far_apart(whole, &expected);
            assert!(apart * 50 < drawn, "{what}, {name}: {apart} of {drawn}");
        }
    }
}

#[test]
fn a_rolling_column_shows_through_a_box_that_hides_its_overflow() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let counter = |top: f32, extra: &str| {
        let digits = column(&credits(|_| true), top, extra).replace(
            &format!(r#""left": {}"#, len(0.4)),
            &format!(r#""left": {}"#, len(0.0)),
        );
        alone(&square(
            0.5,
            0.2,
            &solid(1.0, 1.0, 1.0, 1.0),
            &format!(r#", "overflow": "hidden", "children": [ {digits} ]"#),
        ))
    };
    for roll in [0.3, 1.2, 2.7] {
        let still = both.draw(&counter(-roll, ""));
        let rolled = both.draw(&counter(0.0, &moved(0.0, -roll)));
        for ((name, still), (_, rolled)) in still.iter().zip(&rolled) {
            let apart = most_apart(still, rolled);
            assert!(apart <= 2, "rolled by {roll}, {name}: {apart}");
            assert_eq!(at(rolled, 40, 90), at(rolled, 2, 2), "outside, {name}");
        }
    }
}

#[test]
fn a_turning_box_shows_in_an_unevenly_scaled_tall_column() {
    let _lock = gpu_test_lock();
    let mut both = Both::new();
    let scene = |filler: &str| {
        let card = square(
            0.2,
            0.1,
            &red(),
            &format!(r#", "rotation_degrees": {}"#, c("30")),
        );
        alone(&format!(
            r#"{{ "position": "absolute", "inset": {{ "left": {zero}, "top": {below} }},
                 "width": {wide}, "height": {tall} {place},
                 "scale": {scale}, "children": [ {card} {filler} ] }}"#,
            zero = len(0.4),
            below = len(1.1),
            wide = len(1.0),
            tall = len(0.8),
            place = moved(0.0, -1.0),
            scale = c(r#"{ "x": 1.6, "y": 0.8 }"#),
        ))
    };
    let filler = format!(
        r#", {{ "position": "absolute", "inset": {{ "left": {}, "top": {} }}, "width": {}, "height": {}, "background": {} }}"#,
        len(0.0),
        len(2.0),
        len(0.2),
        len(2.0),
        blue(),
    );
    let short = both.draw(&scene(""));
    let tall = both.draw(&scene(&filler));
    for ((name, short), (_, tall)) in short.iter().zip(&tall) {
        let drawn = drawn_pixels(short);
        assert!(drawn > 2_000, "{name}: {drawn}");
        let apart = far_apart(short, tall);
        assert!(apart * 50 < drawn, "{name}: {apart} of {drawn}");
    }
}

#[test]
fn the_graph_keeps_its_shape_through_a_scroll() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let mut texts = super::layout::texts();
    let project = alone(&column(&credits(|_| true), 1.2, &sliding("y", 0.0, -6.0)));
    let nodes = (0..=12)
        .map(|step| graph_nodes(&renderer, &mut texts, &project, step * 10_000))
        .collect::<Vec<_>>();
    assert_eq!(nodes, vec![nodes[0]; nodes.len()]);
}

#[test]
fn placements_compose_as_their_maps_do() {
    use crate::layout::paint::Placement;
    let place = |x: f64, y: f64, scale: [f64; 2], turn: f64| Placement {
        anchor: [x, -y],
        position: [3.0 * y, x + 7.0],
        scale,
        rotation_degrees: turn,
        ..Placement::IDENTITY
    };
    let uneven = place(5.0, -11.0, [1.5, 0.25], 40.0);
    let even = place(-3.0, 8.0, [1.75, 1.75], -65.0);
    let mirrored = place(2.0, 9.0, [-0.5, -0.5], 20.0);
    let still = place(30.0, 4.0, [0.5, 3.0], 0.0);
    for (outer, inner) in [
        (uneven, still),
        (even, uneven),
        (mirrored, uneven),
        (even, mirrored),
        (still, still),
    ] {
        let both = outer.then(inner).affine().as_coeffs();
        let maps = (outer.affine() * inner.affine()).as_coeffs();
        for (one, other) in both.iter().zip(maps) {
            assert!((one - other).abs() < 1.0e-9, "{outer:?} {inner:?}");
        }
    }
}
