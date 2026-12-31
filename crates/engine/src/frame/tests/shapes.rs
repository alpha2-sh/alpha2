//! Shapes generators and shape masks rendered end to end.

use super::*;
use crate::EngineProject;

const W: u32 = 64;
const H: u32 = 32;

fn renderer() -> Renderer {
    let mut renderer = Renderer::new(gpu());
    renderer.register_builtins().expect("the built-ins compile");
    renderer
}

fn constant(value: &str) -> String {
    format!(r#"{{ "mode": "constant", "value": {value} }}"#)
}

fn keyed(first: &str, second: &str, end: i64) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {first}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": {end}, "value": {second}, "interpolation": {{ "type": "hold" }} }} ] }}"#
    )
}

const WHITE: &str =
    r#"{ "type": "solid", "color": { "red": 1, "green": 1, "blue": 1, "alpha": 1 } }"#;

/// A square 1/16 of the width wide moving from x 0.25 to x 0.75 over its first second.
fn moving_square() -> String {
    format!(
        r#"{{ "type": "shapes", "items": [
            {{ "type": "rectangle", "center": {center}, "size": {size} }},
            {{ "type": "fill", "paint": {paint} }} ] }}"#,
        center = keyed(
            r#"{ "x": 0.25, "y": 0.5 }"#,
            r#"{ "x": 0.75, "y": 0.5 }"#,
            120_000
        ),
        size = constant(r#"{ "x": 0.0625, "y": 0.125 }"#),
        paint = constant(WHITE),
    )
}

fn project(sources: &str, compositions: &str, clip: &str) -> EngineProject {
    let json = format!(
        r#"{{
          "schema_version": 1, "id": "p", "name": "P",
          "settings": {{ "width": {W}, "height": {H}, "frame_rate": {{ "num": 30, "den": 1 }}, "sample_rate": 48000 }},
          "sources": [
            {{ "id": "white", "kind": "generated", "generator": {{ "type": "fill", "paint": {WHITE} }} }},
            {{ "id": "square", "kind": "generated", "generator": {square} }} {sources}
          ],
          "compositions": [ {compositions} ],
          "timeline": {{ "tracks": [
            {{ "id": "t1", "name": "V", "kind": "video", "clips": [ {clip} ] }}
          ] }}
        }}"#,
        square = moving_square(),
    );
    let project = alpha2_model::Project::from_json(&json).expect("a valid project");
    let saved = serde_json::to_string(&project).expect("serializes");
    assert_eq!(
        alpha2_model::Project::from_json(&saved).expect("reloads"),
        project
    );
    EngineProject::new(project).expect("indexed")
}

fn clip(source: &str, extra: &str) -> String {
    format!(
        r#"{{ "id": "c", "source_id": "{source}", "timeline_range": {{ "start": 60000, "end": 180000 }},
              "source_range": {{ "start": 0, "end": 120000 }} {extra} }}"#
    )
}

fn pixels(renderer: &Renderer, project: &EngineProject, time: i64) -> Vec<u8> {
    let frame = project.evaluate(MediaTime(time)).expect("evaluates");
    let gpu = gpu();
    let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
    let output = renderer
        .render_frame(RenderSize::new(W, H).expect("size"), &frame, &MissingFrames)
        .expect("frame renders");
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
    assert!(output.report.is_complete(), "{:?}", output.report);
    read_rgba8(renderer, &output.texture.expect("a complete frame"))
}

fn red_at(pixels: &[u8], x: u32, y: u32) -> u8 {
    pixels[((y * W + x) * 4) as usize]
}

fn lit(pixels: &[u8], y: u32) -> std::ops::Range<u32> {
    let lit: Vec<u32> = (0..W).filter(|&x| red_at(pixels, x, y) > 128).collect();
    lit.first().copied().unwrap_or(0)..lit.last().map_or(0, |x| x + 1)
}

#[test]
fn a_shapes_clip_animates_in_its_source_time() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let forward = project("", "", &clip("square", ""));
    // Timeline 60000 is source time 0: the square at x 0.25, 4 px wide about pixel 16.
    assert_eq!(lit(&pixels(&renderer, &forward, 60_000), 16), 14..18);
    assert_eq!(lit(&pixels(&renderer, &forward, 120_000), 16), 30..34);
    let reversed = project(
        "",
        "",
        &clip("square", r#", "time_map": { "type": "reverse" }"#),
    );
    let late = lit(&pixels(&renderer, &reversed, 60_000), 16);
    assert!(late.start >= 44, "{late:?}");
}

#[test]
fn a_snapshot_made_after_another_draws_what_a_new_one_draws() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let documents = [
        project("", "", &clip("square", "")),
        project("", "", &clip("white", "")),
        project(
            "",
            "",
            &clip("square", r#", "time_map": { "type": "reverse" }"#),
        ),
    ]
    .map(|snapshot| snapshot.project().clone());
    let valid = |document: &alpha2_model::Project| {
        alpha2_model::ValidProject::try_from(document.clone()).expect("a valid project")
    };
    let mut previous: Option<EngineProject> = None;
    for document in documents.iter().chain(documents.iter().rev()) {
        let after =
            EngineProject::of_valid_after(valid(document), previous.as_ref()).expect("indexed");
        let new = EngineProject::of_valid(valid(document)).expect("indexed");
        assert_ne!(after.generation(), new.generation());
        assert_eq!(
            pixels(&renderer, &after, 90_000),
            pixels(&renderer, &new, 90_000)
        );
        previous = Some(after);
    }
}

#[test]
fn a_static_shape_is_built_once() {
    let project = project(
        &format!(
            r#", {{ "id": "still", "kind": "generated", "generator": {} }}"#,
            moving_square().replace(
                &keyed(
                    r#"{ "x": 0.25, "y": 0.5 }"#,
                    r#"{ "x": 0.75, "y": 0.5 }"#,
                    120_000
                ),
                &constant(r#"{ "x": 0.5, "y": 0.5 }"#),
            )
        ),
        "",
        &clip("still", ""),
    );
    let scene = |time| {
        let frame = project.evaluate(MediaTime(time)).expect("evaluates");
        let clip = &frame.visual[0];
        clip.plan
            .and_then(alpha2_eval::GeneratorPlan::shapes)
            .expect("shapes")
            .scene(
                clip.source_time,
                alpha2_geometry::CanvasSize::new(W, H),
                &|| false,
            )
            .expect("not stopped")
    };
    assert!(Arc::ptr_eq(&scene(60_000), &scene(120_000)));
}

#[test]
fn a_generator_node_runs_in_composition_time_and_a_media_node_from_its_start() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let node = |op: &str| {
        format!(r#"{{ "id": "g", "nodes": [ {{ "id": "n", "op": {op} }} ], "output": "n" }}"#)
    };
    let generator = node(&format!(
        r#"{{ "type": "generator", "generator": {} }}"#,
        moving_square()
    ));
    let shown = project(
        "",
        &generator,
        &clip("white", r#", "composition": { "id": "g" }"#),
    );
    // Timeline 60000 is composition time 0.
    assert_eq!(lit(&pixels(&renderer, &shown, 60_000), 16), 14..18);
    let media = node(r#"{ "type": "media", "source_id": "square", "start": 60000 }"#);
    let started = project(
        "",
        &media,
        &clip("white", r#", "composition": { "id": "g" }"#),
    );
    assert_eq!(lit(&pixels(&renderer, &started, 60_000), 16), 30..34);
}

#[test]
fn masks_cut_by_paths_with_their_rule_combine_and_feather() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let square = |x0: f32, y0: f32, x1: f32, y1: f32| {
        format!(
            r#"{{ "closed": true, "vertices": [
                {{ "point": {{ "x": {x0}, "y": {y0} }} }}, {{ "point": {{ "x": {x1}, "y": {y0} }} }},
                {{ "point": {{ "x": {x1}, "y": {y1} }} }}, {{ "point": {{ "x": {x0}, "y": {y1} }} }} ] }}"#
        )
    };
    let ring = format!(
        r#"{{ "subpaths": [ {}, {} ] }}"#,
        square(0.25, 0.0, 0.75, 1.0),
        square(0.375, 0.25, 0.625, 0.75)
    );
    let masked = |rule: &str, feather: f32| {
        project(
            "",
            "",
            &clip(
                "white",
                &format!(
                    r#", "masks": [ {{ "shape": {{ "type": "path", "path": {} }}, "fill_rule": "{rule}",
                        "feather": {} }} ]"#,
                    constant(&ring),
                    constant(&feather.to_string())
                ),
            ),
        )
    };
    let evenodd = pixels(&renderer, &masked("evenodd", 0.0), 90_000);
    assert_eq!(red_at(&evenodd, 20, 4), 255, "in the ring");
    assert_eq!(red_at(&evenodd, 32, 16), 0, "in its hole");
    assert_eq!(red_at(&evenodd, 4, 16), 0, "outside");
    let nonzero = pixels(&renderer, &masked("nonzero", 0.0), 90_000);
    assert_eq!(red_at(&nonzero, 32, 16), 255, "wound twice, inside");
    // The feathered edge at x 16 has its 10-90 percent ramp 6.4 px wide (0.8 of the feather),
    // stored sRGB-encoded since white over black composites in linear light.
    let soft = pixels(&renderer, &masked("nonzero", 0.25), 90_000);
    let coverage: Vec<f64> = (0..32)
        .map(|x| {
            let encoded = f64::from(red_at(&soft, x, 16)) / 255.0;
            if encoded <= 0.040_45 {
                encoded / 12.92
            } else {
                libm::pow((encoded + 0.055) / 1.055, 2.4)
            }
        })
        .collect();
    assert!(
        coverage.windows(2).all(|pair| pair[0] <= pair[1]),
        "{coverage:?}"
    );
    #[allow(clippy::cast_precision_loss)]
    let crossing = |level: f64| {
        (1..32).find(|x| coverage[*x] >= level).map_or(32.0, |x| {
            let (a, b) = (coverage[x - 1], coverage[x]);
            (x - 1) as f64 + 0.5 + (level - a) / (b - a)
        })
    };
    let (low, middle, high) = (crossing(0.1), crossing(0.5), crossing(0.9));
    assert!((middle - 16.0).abs() < 0.3, "{middle}: {coverage:?}");
    assert!(
        (high - low - 6.4).abs() < 0.8,
        "{low}..{high}: {coverage:?}"
    );

    // Eight masks in every mode: added stripes, one subtracted, one intersected, one inverted.
    let rect = |cx: f32, w: f32, extra: &str| {
        format!(
            r#"{{ "shape": {{ "type": "rectangle", "center": {}, "size": {} }} {extra} }}"#,
            constant(&format!(r#"{{ "x": {cx}, "y": 0.5 }}"#)),
            constant(&format!(r#"{{ "x": {w}, "y": 1 }}"#))
        )
    };
    let masks = [
        rect(0.0625, 0.125, ""),
        rect(0.3125, 0.125, ""),
        rect(0.5625, 0.125, ""),
        rect(0.8125, 0.125, ""),
        rect(0.5, 0.0625, r#", "mode": "add""#),
        rect(0.3125, 0.0625, r#", "mode": "subtract""#),
        rect(0.5, 0.875, r#", "mode": "intersect""#),
        rect(0.5, 0.5, r#", "mode": "subtract", "invert": true"#),
    ]
    .join(", ");
    let stack = project(
        "",
        "",
        &clip("white", &format!(r#", "masks": [ {masks} ]"#)),
    );
    let image = pixels(&renderer, &stack, 90_000);
    let lit_columns: Vec<u32> = (0..W).filter(|&x| red_at(&image, x, 16) > 128).collect();
    // Stripes at x 0..8, 16..24, 32..40 and 48..56, plus 30..34, minus 18..22, within 4..60,
    // then outside 16..48 removed.
    let expected: Vec<u32> = (16..18).chain(22..24).chain(30..40).collect();
    assert_eq!(lit_columns, expected);
}

#[test]
fn a_clip_moves_along_its_spatial_curve() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let position = |tangents: bool| {
        let (out_tangent, in_tangent) = if tangents {
            (
                r#", "out_tangent": { "x": 0, "y": -0.4 }"#,
                r#", "in_tangent": { "x": 0, "y": -0.4 }"#,
            )
        } else {
            ("", "")
        };
        format!(
            r#"{{ "mode": "keyframes", "keyframes": [
                {{ "time": 60000, "value": {{ "x": 0.25, "y": 0.5 }}, "interpolation": {{ "type": "linear" }} {out_tangent} }},
                {{ "time": 180000, "value": {{ "x": 0.75, "y": 0.5 }}, "interpolation": {{ "type": "hold" }} {in_tangent} }} ] }}"#
        )
    };
    let moving = |tangents: bool| {
        project(
            "",
            "",
            &clip(
                "white",
                &format!(
                    r#", "visual": {{ "position": {}, "anchor": {{ "x": 0.5, "y": 0.5 }},
                        "scale": {}, "rotation_degrees": {}, "opacity": {} }}"#,
                    position(tangents),
                    constant(r#"{ "x": 0.125, "y": 0.25 }"#),
                    constant("0"),
                    constant("1")
                ),
            ),
        )
    };
    // Halfway in time, a straight path is at the middle of the frame, a curved one above it.
    let straight = pixels(&renderer, &moving(false), 120_000);
    assert!(red_at(&straight, 32, 16) > 128);
    let curved = pixels(&renderer, &moving(true), 120_000);
    assert_eq!(
        red_at(&curved, 32, 16),
        0,
        "the curve passes above the middle"
    );
    let top: Vec<u32> = (0..H).filter(|&y| red_at(&curved, 32, y) > 128).collect();
    assert!(!top.is_empty() && top[top.len() - 1] < 12, "{top:?}");
}

fn arrow_on_a_quarter_turn() -> EngineProject {
    let arrow = format!(
        r#", {{ "id": "arrow", "kind": "generated", "generator": {{ "type": "shapes", "items": [
            {{ "type": "path", "path": {} }},
            {{ "type": "fill", "paint": {} }} ] }} }}"#,
        constant(
            r#"{ "subpaths": [ { "closed": true, "vertices": [
                { "point": { "x": 0.13, "y": 0.21 } },
                { "point": { "x": 0.87, "y": 0.5 } },
                { "point": { "x": 0.13, "y": 0.79 } } ] } ] }"#
        ),
        constant(WHITE),
    );
    let position = format!(
        r#"{{ "mode": "path",
            "path": {{ "subpaths": [ {{ "closed": false, "vertices": [
                {{ "point": {{ "x": 0.23, "y": 0.27 }}, "out_tangent": {{ "x": 0.3, "y": 0 }} }},
                {{ "point": {{ "x": 0.77, "y": 0.73 }}, "in_tangent": {{ "x": 0, "y": -0.26 }} }} ] }} ] }},
            "distance": {} }}"#,
        r#"{ "mode": "keyframes", "keyframes": [
            { "time": 60000, "value": 0, "interpolation": { "type": "linear" } },
            { "time": 180000, "value": 1, "interpolation": { "type": "hold" } } ] }"#,
    );
    project(
        &arrow,
        "",
        &clip(
            "arrow",
            &format!(
                r#", "visual": {{ "position": {position}, "anchor": {{ "x": 0.5, "y": 0.5 }},
                    "scale": {}, "rotation_degrees": {}, "opacity": {}, "orient": "path" }}"#,
                constant(r#"{ "x": 0.25, "y": 0.37 }"#),
                constant("0"),
                constant("1")
            ),
        ),
    )
}

const TURN_TIMES: [i64; 5] = [60_000, 91_000, 120_000, 149_000, 179_000];

fn side_by_side(frames: &[Vec<u8>]) -> Vec<u8> {
    let row = (W * 4) as usize;
    (0..H as usize)
        .flat_map(|y| {
            frames
                .iter()
                .flat_map(move |frame| frame[y * row..(y + 1) * row].iter().copied())
        })
        .collect()
}

#[test]
fn an_arrow_follows_its_path_and_turns_with_it() {
    let _lock = gpu_test_lock();
    let renderer = renderer();
    let project = arrow_on_a_quarter_turn();
    let frames = TURN_TIMES.map(|time| pixels(&renderer, &project, time));
    let lit_columns = |frame: &[u8]| {
        (0..W)
            .filter(|&x| (0..H).any(|y| red_at(frame, x, y) > 128))
            .collect::<Vec<_>>()
    };
    let (first, last) = (lit_columns(&frames[0]), lit_columns(&frames[4]));
    assert!(
        first[first.len() - 1] < 32 && last[0] > 32,
        "{first:?} {last:?}"
    );
    assert!(
        first.len() > last.len(),
        "it is longer than wide, and has turned"
    );
    assert_golden("motion_path_orient", (W * 5, H), &side_by_side(&frames), 2);
}

#[test]
fn the_cpu_draws_the_arrow_on_its_path_the_same() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let project = arrow_on_a_quarter_turn();
    let size = RenderSize::new(W, H).expect("size");
    let frames = TURN_TIMES.map(|time| {
        let frame = project.evaluate(MediaTime(time)).expect("evaluates");
        renderer
            .render_frame(size, &frame, &MissingFrames)
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    });
    assert_cpu_golden("motion_path_orient", (W * 5, H), &side_by_side(&frames), 2);
}
