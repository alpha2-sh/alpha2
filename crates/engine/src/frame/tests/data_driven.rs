use std::sync::Arc;

use serde_json::Value;

use super::text_look::look_renderer;
use super::*;

const W: u32 = 160;
const H: u32 = 90;
const PICTURE: (u32, u32) = (128, 72);

/// An opaque 16:9 picture with a coloured quadrant per corner and a white diagonal, so turns,
/// moves and pins all show.
fn picture() -> Vec<u8> {
    let (width, height) = PICTURE;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let diagonal = (i64::from(x) * i64::from(height) - i64::from(y) * i64::from(width))
                .abs()
                < i64::from(width);
            let pixel = match (x < width / 2, y < height / 2) {
                _ if diagonal => [255, 255, 255, 255],
                (true, true) => [220, 40, 40, 255],
                (false, true) => [40, 180, 60, 255],
                (true, false) => [40, 70, 220, 255],
                (false, false) => [230, 200, 40, 255],
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    pixels
}

/// A similarity correction and four picture-space corner points, each held over the clip.
fn data() -> Value {
    serde_json::json!([
        { "id": "stab", "anchor": { "type": "source", "source_id": "v" }, "kind": "similarity",
          "interpolation": "linear", "times": [0, 120_000],
          "values": [0.1, -0.05, 15.0, 0.75, 0.1, -0.05, 15.0, 0.75] },
        { "id": "pins", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
          "channels": ["tl", "tr", "br", "bl"], "interpolation": "linear", "times": [0, 120_000],
          "values": [0.1, 0.15, 0.85, 0.05, 0.95, 0.9, 0.05, 0.8,
                     0.1, 0.15, 0.85, 0.05, 0.95, 0.9, 0.05, 0.8] }
    ])
}

fn project(clip: &Value, compositions: &Value) -> crate::EngineProject {
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": W, "height": H, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000, "background": { "red": 0.1, "green": 0.1, "blue": 0.1 } },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": data(),
        "compositions": compositions,
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [clip] }] }
    });
    let project = alpha2_model::Project::from_json(&document.to_string()).expect("project");
    crate::EngineProject::new(project).expect("indexed")
}

fn clip(extra: &Value) -> Value {
    let mut clip = serde_json::json!({
        "id": "c", "source_id": "v",
        "timeline_range": { "start": 0, "end": 120_000 }, "source_range": { "start": 0, "end": 120_000 }
    });
    for (key, value) in extra.as_object().expect("object") {
        clip[key] = value.clone();
    }
    clip
}

/// A clip corrected by `stab`, and a clip whose corner pin follows `pins`.
fn projects() -> [crate::EngineProject; 2] {
    let pin = |channel: &str| {
        serde_json::json!({ "mode": "data", "data": "pins", "channel": channel,
                            "via": { "node": "media" }, "space": "picture" })
    };
    let pinned = serde_json::json!([{
        "id": "k",
        "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "media", "op": { "type": "media", "source_id": "v" } },
            { "id": "pin", "op": { "type": "effect", "input": "clip", "effect": {
                "id": "alpha2.effect.corner-pin", "version": 1,
                "params": { "top_left": pin("tl"), "top_right": pin("tr"),
                            "bottom_right": pin("br"), "bottom_left": pin("bl") } } } }
        ],
        "output": "pin"
    }]);
    [
        project(
            &clip(&serde_json::json!({ "visual": { "correction": { "data": "stab" } } })),
            &serde_json::json!([]),
        ),
        project(
            &clip(&serde_json::json!({ "composition": { "id": "k" } })),
            &pinned,
        ),
    ]
}

/// The two frames side by side.
fn strip(frames: &[Vec<u8>; 2]) -> Vec<u8> {
    let row = (W * 4) as usize;
    (0..H as usize)
        .flat_map(|y| {
            frames
                .iter()
                .flat_map(move |frame| frame[y * row..(y + 1) * row].iter().copied())
        })
        .collect()
}

const TIME: MediaTime = MediaTime::from_ticks(60_000);

#[test]
fn a_correction_and_a_data_driven_corner_pin_draw_their_golden() {
    let _lock = gpu_test_lock();
    let renderer = look_renderer();
    let size = RenderSize::new(PICTURE.0, PICTURE.1).expect("size");
    let texture = rgba_image_texture(&renderer, size, &picture());
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let frames = SingleFrame {
        source: SourceId::new("v").expect("id"),
        texture: &view,
    };
    let canvas = RenderSize::new(W, H).expect("size");
    let drawn = projects().map(|project| {
        let frame = project.evaluate(TIME).expect("frame");
        assert!(frame.visual[0].correction.is_some() || frame.visual[0].composition.is_some());
        let output = renderer
            .render_frame(canvas, &frame, &frames)
            .expect("frame renders");
        read_rgba8(&renderer, &output.texture.expect("complete"))
    });
    // The pinned quad's edges sample between pixels, where 8-bit intermediates round apart, and
    // DX12 on the 8-bit intermediate rounds one edge pixel further than other backends.
    let rgba8 = |name, backend| alpha2_golden_support::Variant {
        name,
        scope: alpha2_golden_support::Scope {
            backend,
            adapter_contains: None,
            intermediate: Some("Rgba8Unorm"),
        },
    };
    alpha2_golden_support::assert_rgba8_golden_tiles(
        &golden_run(),
        &[
            alpha2_golden_support::Variant::everywhere("data_driven"),
            rgba8("data_driven_rgba8", None),
            rgba8("data_driven_dx12_rgba8", Some("Dx12")),
        ],
        (W * 2, H),
        &["whole"],
        &strip(&drawn),
        4,
    );
}

/// Answers every source with one CPU picture.
struct Cpu<'a>(&'a alpha2_render::CpuSource);

impl FrameProvider for Cpu<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::cpu(self.0))
    }
}

#[test]
fn a_correction_and_a_data_driven_corner_pin_draw_their_golden_on_the_cpu() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let size = RenderSize::new(PICTURE.0, PICTURE.1).expect("size");
    let source = alpha2_render::CpuSource::image(Arc::new(
        alpha2_render::CpuImage::from_premultiplied_rgba8(size, &picture()).expect("picture"),
    ));
    let canvas = RenderSize::new(W, H).expect("size");
    let drawn = projects().map(|project| {
        let frame = project.evaluate(TIME).expect("frame");
        renderer
            .render_frame(canvas, &frame, &Cpu(&source))
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    });
    assert_cpu_golden("data_driven", (W * 2, H), &strip(&drawn), 2);
}

#[test]
fn a_held_correction_moves_turns_and_scales_the_picture() {
    let corrected = &projects()[0];
    let frame = corrected.evaluate(TIME).expect("frame");
    let correction = frame.visual[0].correction.expect("a correction");
    assert_eq!(
        (
            correction.translate,
            correction.rotation_degrees,
            correction.scale
        ),
        (Vec2::new(0.1, -0.05), 15.0, 0.75)
    );
    // Without the data set the clip draws uncorrected.
    let plain = project(&clip(&serde_json::json!({})), &serde_json::json!([]));
    assert_eq!(
        plain.evaluate(TIME).expect("frame").visual[0].correction,
        None
    );
}

#[test]
fn a_baked_parameter_at_its_bound_renders_as_the_live_binding() {
    // Exposure takes -3..=3; the data drives it to 5 and -4 between in-range samples.
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": W, "height": H, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "data": [{ "id": "drive", "anchor": { "type": "source", "source_id": "v" }, "kind": "scalars",
                   "interpolation": "linear", "channels": ["x"],
                   "times": [0, 30_000, 60_000, 90_000], "values": [0.5, 5.0, -4.0, 1.0] }],
        "compositions": [{ "id": "look", "output": "fx", "nodes": [
            { "id": "clip", "op": { "type": "clip" } },
            { "id": "media", "op": { "type": "media", "source_id": "v" } },
            { "id": "fx", "op": { "type": "effect", "input": "clip", "effect": {
                "id": "alpha2.effect.color-controls", "version": 1,
                "params": { "exposure": { "mode": "data", "data": "drive", "channel": "x",
                                          "via": { "node": "media" } } } } } }] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video",
                                   "clips": [clip(&serde_json::json!({ "composition": { "id": "look" } }))] }] }
    });
    let live = alpha2_model::Project::from_json(&document.to_string()).expect("project");
    let request = serde_json::from_value(serde_json::json!({ "op": "bake", "targets": [
        { "composition": "look", "node": "fx", "property": "effect.params.exposure" }] }))
    .expect("request");
    let (baked, _) = alpha2_eval::edit::apply(&live, &request).expect("bake");
    let renderer = alpha2_render::CpuRenderer::new(2);
    let size = RenderSize::new(PICTURE.0, PICTURE.1).expect("size");
    let source = alpha2_render::CpuSource::image(Arc::new(
        alpha2_render::CpuImage::from_premultiplied_rgba8(size, &picture()).expect("picture"),
    ));
    let canvas = RenderSize::new(W, H).expect("size");
    let projects =
        [live, baked].map(|project| crate::EngineProject::new(project).expect("indexed"));
    for tick in [0, 15_000, 30_000, 41_000, 60_000, 75_000, 100_000] {
        let [live, baked] = projects.each_ref().map(|project| {
            let frame = project.evaluate(MediaTime(tick)).expect("frame");
            renderer
                .render_frame(canvas, &frame, &Cpu(&source))
                .expect("frame renders")
                .texture
                .expect("complete")
                .read_rgba8()
        });
        assert!(live == baked, "tick {tick}");
    }
}

const BOXED: (u32, u32) = (96, 72);

/// A red 4:3 picture with a green box over x 0.25..0.625 and y 0.3..0.7 of it, presented as a
/// host lends it: contained in the canvas between transparent bars.
fn presented_boxed_picture() -> Vec<u8> {
    (0..H)
        .flat_map(|y| {
            (0..W).flat_map(move |x| {
                if !(20..140).contains(&x) {
                    [0, 0, 0, 0]
                } else if (50..95).contains(&x) && (27..63).contains(&y) {
                    [40, 180, 60, 255]
                } else {
                    [200, 30, 30, 255]
                }
            })
        })
        .collect()
}

fn presented_boxed_source() -> alpha2_render::CpuSource {
    let canvas = RenderSize::new(W, H).expect("size");
    alpha2_render::CpuSource::image(Arc::new(
        alpha2_render::CpuImage::from_premultiplied_rgba8(canvas, &presented_boxed_picture())
            .expect("picture"),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    Green,
    Red,
    Dark,
}

fn seen(pixels: &[u8], x: f64, y: f64) -> Seen {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let at = ((y.floor() as usize) * W as usize + x.floor() as usize) * 4;
    match (pixels[at] > 100, pixels[at + 1] > 120) {
        (false, true) => Seen::Green,
        (true, false) => Seen::Red,
        (false, false) => Seen::Dark,
        (true, true) => panic!("({x}, {y}) is neither the box, the picture nor the background"),
    }
}

/// A clip scaled by `scale` whose ellipse mask, if `masked`, is centred on the box and sized to
/// it by data.
fn boxed_project(scale: f32, masked: bool) -> crate::EngineProject {
    let read = |channel: &str, measure: &str| {
        serde_json::json!({ "mode": "data", "data": "box", "channel": channel,
                            "via": { "clip": "c" }, "space": "picture", "measure": measure })
    };
    let masks = if masked {
        serde_json::json!([{ "shape": { "type": "ellipse", "center": read("center", "position"),
                                        "size": read("size", "extent") } }])
    } else {
        serde_json::json!([])
    };
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": W, "height": H, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000, "background": { "red": 0.0, "green": 0.0, "blue": 0.0 } },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4",
                      "fingerprint": { "streams": { "video": { "width": BOXED.0, "height": BOXED.1 } } } }],
        "data": [{ "id": "box", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
                   "channels": ["center", "size"], "interpolation": "hold", "times": [0],
                   "values": [0.4375, 0.5, 0.375, 0.4] }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [clip(&serde_json::json!({
            "visual": { "scale": { "mode": "constant", "value": { "x": scale, "y": scale } } },
            "masks": masks
        }))] }] }
    });
    let project = alpha2_model::Project::from_json(&document.to_string()).expect("project");
    crate::EngineProject::new(project).expect("indexed")
}

#[test]
fn an_ellipse_sized_by_an_extent_meets_the_box_it_was_measured_on() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let source = presented_boxed_source();
    let canvas = RenderSize::new(W, H).expect("size");
    let draw = |project: crate::EngineProject| {
        let frame = project.evaluate(TIME).expect("frame");
        renderer
            .render_frame(canvas, &frame, &Cpu(&source))
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    };
    for scale in [0.5_f32, 2.0] {
        let masked = draw(boxed_project(scale, true));
        let plain = draw(boxed_project(scale, false));
        let scale = f64::from(scale);
        let x = |u: f64| 80.0 + (20.0 + u * 120.0 - 80.0) * scale;
        let y = |v: f64| 45.0 + (v * 90.0 - 45.0) * scale;
        let (center_x, center_y) = (x(0.4375), y(0.5));
        for (edge_x, edge_y, inward_x, inward_y) in [
            (x(0.25), center_y, 1.0, 0.0),
            (x(0.625), center_y, -1.0, 0.0),
            (center_x, y(0.3), 0.0, 1.0),
            (center_x, y(0.7), 0.0, -1.0),
        ] {
            let inside = (edge_x + 1.5 * inward_x, edge_y + 1.5 * inward_y);
            let outside = (edge_x - 1.5 * inward_x, edge_y - 1.5 * inward_y);
            let at = format!("scale {scale}: the edge at ({edge_x}, {edge_y})");
            assert_eq!(
                seen(&masked, inside.0, inside.1),
                Seen::Green,
                "{at}, masked"
            );
            assert_eq!(
                seen(&masked, outside.0, outside.1),
                Seen::Dark,
                "{at}, masked"
            );
            assert_eq!(
                seen(&plain, inside.0, inside.1),
                Seen::Green,
                "{at}, unmasked"
            );
            assert_eq!(
                seen(&plain, outside.0, outside.1),
                Seen::Red,
                "{at}, unmasked"
            );
        }
        for (edge, outward) in [(x(0.0), -1.0), (x(1.0), 1.0)] {
            if (2.0..f64::from(W) - 2.0).contains(&edge) {
                let at = format!("scale {scale}: the picture's edge at {edge}");
                assert_eq!(
                    seen(&plain, edge - 1.5 * outward, center_y),
                    Seen::Red,
                    "{at}"
                );
                assert_eq!(
                    seen(&plain, edge + 1.5 * outward, center_y),
                    Seen::Dark,
                    "{at}"
                );
            }
        }
    }
}

/// Four corners of the green box of `presented_boxed_picture` until 0.5 s of source, then of a
/// square at the picture's left edge.
fn outline() -> Value {
    serde_json::json!([{ "id": "outline", "anchor": { "type": "source", "source_id": "v" },
        "kind": "points", "interpolation": "hold", "channels": ["a", "b", "c", "d"],
        "times": [0, 60_000],
        "values": [0.25, 0.3, 0.625, 0.3, 0.625, 0.7, 0.25, 0.7,
                   0.0, 0.3, 0.2, 0.3, 0.2, 0.7, 0.0, 0.7] }])
}

/// A clip masked by the outline directly, or, retimed in reverse, by a shape mask node reading
/// it through the clip node.
fn outlined(retimed: bool) -> alpha2_model::Project {
    let path = |via: Value| {
        serde_json::json!({ "type": "path", "path": { "mode": "data", "data": "outline",
            "channels": ["a", "b", "c", "d"], "closed": true, "via": via, "space": "picture" } })
    };
    let (extra, compositions) = if retimed {
        (
            serde_json::json!({ "composition": { "id": "masked" }, "time_map": { "type": "reverse" } }),
            serde_json::json!([{ "id": "masked", "output": "mask", "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                { "id": "mask", "op": { "type": "shape_mask", "input": "clip",
                    "masks": [{ "shape": path(serde_json::json!({ "node": "clip" })) }] } }] }]),
        )
    } else {
        (
            serde_json::json!({ "masks": [{ "shape": path(serde_json::json!({ "clip": "c" })) }] }),
            serde_json::json!([]),
        )
    };
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": W, "height": H, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000, "background": { "red": 0.0, "green": 0.0, "blue": 0.0 } },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4",
                      "fingerprint": { "streams": { "video": { "width": BOXED.0, "height": BOXED.1 } } } }],
        "data": outline(),
        "compositions": compositions,
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [clip(&extra)] }] }
    });
    alpha2_model::Project::from_json(&document.to_string()).expect("project")
}

#[test]
fn a_mask_path_on_four_points_masks_the_square_they_outline_live_and_baked() {
    let renderer = alpha2_render::CpuRenderer::new(2);
    let source = presented_boxed_source();
    let canvas = RenderSize::new(W, H).expect("size");
    let draw = |project: &crate::EngineProject, tick: i64| {
        let frame = project.evaluate(MediaTime(tick)).expect("frame");
        renderer
            .render_frame(canvas, &frame, &Cpu(&source))
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    };
    let x = |u: f64| 20.0 + u * 120.0;
    let y = |v: f64| v * 90.0;
    let square_box = ((0.25, 0.3, 0.625, 0.7), Seen::Green);
    let square_left = ((0.0, 0.3, 0.2, 0.7), Seen::Red);
    let target = |retimed: bool| {
        if retimed {
            serde_json::json!({ "composition": "masked", "node": "mask",
                                "property": "masks[0].shape.path" })
        } else {
            serde_json::json!({ "clip": "c", "property": "masks[0].shape.path" })
        }
    };
    for (retimed, early, late) in [
        (false, square_box, square_left),
        (true, square_left, square_box),
    ] {
        let live = outlined(retimed);
        let request = serde_json::from_value(
            serde_json::json!({ "op": "bake", "targets": [target(retimed)] }),
        )
        .expect("request");
        let (baked, _) = alpha2_eval::edit::apply(&live, &request).expect("bake");
        let written = serde_json::to_value(&baked).expect("serializes");
        let path = if retimed {
            &written["compositions"][0]["nodes"][1]["op"]["masks"][0]["shape"]["path"]
        } else {
            &written["timeline"]["tracks"][0]["clips"][0]["masks"][0]["shape"]["path"]
        };
        assert_eq!(path["mode"], "keyframes", "retimed {retimed}");
        let projects =
            [live, baked].map(|project| crate::EngineProject::new(project).expect("indexed"));
        for (tick, ((left, top, right, bottom), within)) in [(30_000, early), (90_000, late)] {
            let pixels = draw(&projects[0], tick);
            let (middle_x, middle_y) =
                (x(f64::midpoint(left, right)), y(f64::midpoint(top, bottom)));
            for (edge_x, edge_y, inward_x, inward_y) in [
                (x(left), middle_y, 1.0, 0.0),
                (x(right), middle_y, -1.0, 0.0),
                (middle_x, y(top), 0.0, 1.0),
                (middle_x, y(bottom), 0.0, -1.0),
            ] {
                assert_eq!(
                    seen(&pixels, edge_x + 1.5 * inward_x, edge_y + 1.5 * inward_y),
                    within,
                    "retimed {retimed} tick {tick}: inside the edge at ({edge_x}, {edge_y})"
                );
                assert_eq!(
                    seen(&pixels, edge_x - 1.5 * inward_x, edge_y - 1.5 * inward_y),
                    Seen::Dark,
                    "retimed {retimed} tick {tick}: outside the edge at ({edge_x}, {edge_y})"
                );
            }
        }
        for tick in [0, 30_000, 59_000, 60_000, 61_000, 90_000, 119_000] {
            assert!(
                draw(&projects[0], tick) == draw(&projects[1], tick),
                "retimed {retimed} tick {tick}: the baked path draws as the live one"
            );
        }
    }
}

const SKIN: [u8; 3] = [224, 172, 140];

fn grained_skin(x: u32, y: u32) -> [u8; 4] {
    let grain = u8::try_from((x * 7 + y * 13) % 5).expect("below five") * 6;
    [
        SKIN[0] - 12 + grain,
        SKIN[1] - 12 + grain,
        SKIN[2] - 12 + grain,
        255,
    ]
}

fn presented_head_and_hand() -> Vec<u8> {
    (0..H)
        .flat_map(|y| {
            (0..W).flat_map(move |x| {
                let head = (40..105).contains(&x) && (18..72).contains(&y);
                let eye = (60..68).contains(&x) && (36..40).contains(&y);
                let hand = (108..133).contains(&x) && (54..81).contains(&y);
                if !(20..140).contains(&x) {
                    [0, 0, 0, 0]
                } else if eye {
                    [40, 30, 30, 255]
                } else if head || hand {
                    grained_skin(x, y)
                } else if (x / 5 + y / 5) % 2 == 0 {
                    [30, 90, 160, 255]
                } else {
                    [20, 140, 130, 255]
                }
            })
        })
        .collect()
}

fn skin_smoothed_project(output: &str) -> crate::EngineProject {
    let read = |channel: &str, measure: &str| {
        serde_json::json!({ "mode": "data", "data": "faces", "channel": channel,
                            "via": { "node": "clip" }, "space": "picture", "measure": measure })
    };
    let constant = |kind: &str, value: Value| serde_json::json!({ "mode": "constant", "value": { "type": kind, "value": value } });
    let effect = |id: &str, input: &str, effect: &str, params: Value| {
        serde_json::json!({ "id": id, "op": { "type": "effect", "input": input, "effect": {
            "id": format!("alpha2.effect.{effect}"), "version": 1, "params": params } } })
    };
    let skin = SKIN.map(|channel| f32::from(channel) / 255.0);
    let nodes = serde_json::json!([
        { "id": "clip", "op": { "type": "clip" } },
        effect("smooth", "clip", "surface-blur", serde_json::json!({
            "radius": constant("float", 0.02.into()), "threshold": constant("float", 0.3.into()) })),
        effect("range", "clip", "chroma-key", serde_json::json!({
            "key_color": constant("color", serde_json::json!([skin[0], skin[1], skin[2], 1.0])),
            "threshold": constant("float", 0.15.into()), "softness": constant("float", 0.05.into()),
            "spill_suppression": constant("float", 0.0.into()) })),
        effect("skin", "range", "alpha-adjust", serde_json::json!({
            "invert": constant("bool", true.into()) })),
        { "id": "faces", "op": { "type": "shape_mask", "input": "skin", "masks": [{ "shape": {
            "type": "ellipse", "center": read("face0.center", "position"),
            "size": read("face0.size", "extent") } }] } },
        { "id": "out", "op": { "type": "key_mix", "backdrop": "clip", "input": "smooth",
                               "mask": "faces" } }
    ]);
    let document = serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": W, "height": H, "frame_rate": { "num": 30, "den": 1 },
                      "sample_rate": 48000, "background": { "red": 0.0, "green": 0.0, "blue": 0.0 } },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4",
                      "fingerprint": { "streams": { "video": { "width": BOXED.0, "height": BOXED.1 } } } }],
        "data": [{ "id": "faces", "anchor": { "type": "source", "source_id": "v" }, "kind": "points",
                   "channels": ["face0.center", "face0.size"], "interpolation": "hold", "times": [0],
                   "values": [0.4375, 0.5, 0.375, 0.4] }],
        "compositions": [{ "id": "skin", "output": output, "nodes": nodes }],
        "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video",
                                   "clips": [clip(&serde_json::json!({ "composition": { "id": "skin" } }))] }] }
    });
    let project = alpha2_model::Project::from_json(&document.to_string()).expect("project");
    crate::EngineProject::new(project).expect("indexed")
}

struct Uploaded<'a>(&'a alpha2_render::UploadTexture);

impl FrameProvider for Uploaded<'_> {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::from(self.0))
    }
}

/// Mirrors `Tolerance::Unstable` of the render crate's CPU parity tests.
fn assert_unstable_parity(gpu: &[u8], cpu: &[u8]) {
    const LOOSE_SHARE: usize = 500;
    const CAP: u8 = 64;
    assert_eq!(gpu.len(), cpu.len());
    let differences: Vec<u8> = gpu.iter().zip(cpu).map(|(a, b)| a.abs_diff(*b)).collect();
    let over_four = differences
        .iter()
        .filter(|&&difference| difference > 4)
        .count();
    let worst = differences.iter().copied().max().unwrap_or(0);
    assert!(
        over_four <= differences.len().div_ceil(LOOSE_SHARE) && worst <= CAP,
        "{over_four} of {} samples differ by more than 4, the worst by {worst}",
        differences.len()
    );
}

#[test]
fn skin_smoothed_inside_data_bound_face_ellipses_draws_alike_on_the_cpu_and_the_gpu() {
    use alpha2_render::RenderControls;

    let _lock = gpu_test_lock();
    let gpu = look_renderer();
    let cpu = alpha2_render::CpuRenderer::new(2);
    cpu.set_quality_controls(gpu.quality_controls().max_filter_samples);
    let canvas = RenderSize::new(W, H).expect("size");
    let picture = presented_head_and_hand();
    let uploaded = gpu.upload_rgba8(canvas, &picture).expect("upload");
    let source = alpha2_render::CpuSource::image(Arc::new(
        alpha2_render::CpuImage::from_premultiplied_rgba8(canvas, &picture).expect("picture"),
    ));
    let on_cpu = |project: &crate::EngineProject| {
        let frame = project.evaluate(TIME).expect("frame");
        cpu.render_frame(canvas, &frame, &Cpu(&source))
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8()
    };
    let smoothed = skin_smoothed_project("out");
    let plain = on_cpu(&skin_smoothed_project("clip"));
    let drawn = on_cpu(&smoothed);
    let frame = smoothed.evaluate(TIME).expect("frame");
    let output = gpu
        .render_frame(canvas, &frame, &Uploaded(&uploaded))
        .expect("frame renders");
    assert_unstable_parity(
        &read_rgba8(&gpu, &output.texture.expect("complete")),
        &drawn,
    );

    let face = (48..97, 25..65);
    for y in 0..H {
        for x in 0..W {
            if !(face.0.contains(&x) && face.1.contains(&y)) {
                let at = ((y * W + x) * 4) as usize;
                assert_eq!(
                    drawn[at..at + 4],
                    plain[at..at + 4],
                    "({x}, {y}) outside the face"
                );
            }
        }
    }
    let eye = ((38 * W + 64) * 4) as usize;
    assert_eq!(
        drawn[eye..eye + 4],
        plain[eye..eye + 4],
        "the eye is not skin"
    );
    let roughness = |pixels: &[u8], (left, top): (u32, u32), (width, height): (u32, u32)| -> u32 {
        (top..top + height)
            .flat_map(|y| (left..left + width).map(move |x| ((y * W + x) * 4) as usize))
            .map(|at| u32::from(pixels[at].abs_diff(pixels[at + 4])))
            .sum()
    };
    for (corner, size) in [
        ((66, 46), (16, 8)),
        ((52, 43), (4, 4)),
        ((89, 43), (4, 4)),
        ((70, 29), (4, 4)),
        ((70, 57), (4, 4)),
    ] {
        let [smoothed, sharp] = [&drawn, &plain].map(|pixels| roughness(pixels, corner, size));
        assert!(
            smoothed * 2 < sharp,
            "skin at {corner:?} is smoothed: {smoothed} against {sharp}"
        );
    }
}
