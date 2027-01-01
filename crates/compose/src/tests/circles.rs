use alpha2_model::{Clip, Generator, Project, ShapeGeometry, ShapeItem};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{SECOND, compile, project};

fn on(canvas: &Value, body: &Value) -> Project {
    project(&compile(&json!({"canvas": canvas, "body": body})))
}

fn reveal(canvas: (u32, u32), extra: &Value) -> Project {
    let mut body = json!({"type": "alpha2/circle-reveal",
        "with": {"content": {"type": "color", "color": "#ff8800", "duration": 3}}});
    for (key, value) in extra.as_object().expect("fields") {
        body[key] = value.clone();
    }
    on(&json!({"width": canvas.0, "height": canvas.1}), &body)
}

fn mask_clip(project: &Project) -> &Clip {
    let mut clips = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips);
    clips.rfind(|clip| !clip.masks.is_empty()).expect("a mask")
}

fn radii_px(project: &Project, time: i64) -> [f32; 2] {
    let size = match &mask_clip(project).masks[0].shape {
        ShapeGeometry::Ellipse(ellipse) => &ellipse.size,
        other => panic!("not a circle: {other:?}"),
    };
    let none = &alpha2_eval::SampleContext::NONE;
    let size = alpha2_eval::sample_vec2(size, MediaTime::from_ticks(time), none);
    let (width, height) = (project.settings.width, project.settings.height);
    #[expect(clippy::cast_precision_loss, reason = "a canvas size")]
    let canvas = (width as f32, height as f32);
    [size.x * canvas.0 / 2.0, size.y * canvas.1 / 2.0]
}

#[test]
fn a_circle_reveal_reaches_every_corner_of_its_area() {
    for (canvas, inset, area) in [
        ((1920, 1080), json!(0), (1920.0, 1080.0)),
        ((1080, 1920), json!(0), (1080.0, 1920.0)),
        ((1080, 1080), json!(0), (1080.0, 1080.0)),
        ((2560, 1080), json!(0), (2560.0, 1080.0)),
        ((1080, 2340), json!(0), (1080.0, 2340.0)),
        ((1280, 720), json!([240, 0, 240, 0]), (1280.0, 240.0)),
    ] {
        let shown = reveal(canvas, &json!({"inset": inset}));
        let [x, y] = radii_px(&shown, 5 * SECOND / 2);
        assert!((x - y).abs() < 0.01, "{canvas:?}: {x} by {y}");
        let corner = libm::hypotf(area.0, area.1) / 2.0;
        assert!(x > corner * 1.05, "{canvas:?} {inset}: {x} of {corner}");
    }
}

#[test]
fn a_circle_reveal_of_a_16_9_area_grows_as_it_did() {
    for canvas in [(1920, 1080), (1080, 1920)] {
        let shown = reveal(
            canvas,
            &json!({"with": {"ease": "linear",
            "content": {"type": "color", "color": "#ff8800", "duration": 3}}}),
        );
        for tenth in 1..=8 {
            let [radius, _] = radii_px(&shown, tenth * SECOND / 10);
            #[expect(clippy::cast_precision_loss, reason = "up to 8")]
            let before = 1.1 * 1080.0 * tenth as f32 / 8.0;
            assert!(
                (radius / before - 1.0).abs() < 0.003,
                "{radius}, not {before}"
            );
        }
    }
}

#[test]
fn a_circle_shape_is_round_and_half_of_the_diagonal_wide_by_default() {
    let shape = json!({"type": "shape", "duration": 2, "shapes": [{"shape": "circle"}]});
    let circle = |body: &Value| {
        let shown = on(&json!("720p"), body);
        let drawn = shown
            .sources
            .iter()
            .find_map(|source| match &source.generator {
                Some(Generator::Shapes { items }) => items.iter().find_map(|item| match item {
                    ShapeItem::Ellipse(ellipse) => Some(ellipse.clone()),
                    _ => None,
                }),
                _ => None,
            });
        let drawn = drawn.expect("a circle");
        let none = &alpha2_eval::SampleContext::NONE;
        let size = alpha2_eval::sample_vec2(&drawn.size, MediaTime::ZERO, none);
        [size.x * 1280.0, size.y * 720.0]
    };
    for (body, area) in [
        (shape.clone(), (1280.0, 720.0)),
        (
            json!({"type": "box", "duration": 2, "children": [
                {"box": {"width": "300px", "height": "400px"}, "node": shape}]}),
            (300.0, 400.0),
        ),
    ] {
        let across = libm::hypotf(area.0, area.1) / 2.0;
        let found = circle(&body);
        assert!(
            found.iter().all(|found| (found - across).abs() < 0.01),
            "{body}: {found:?}, not {across}"
        );
    }
}
