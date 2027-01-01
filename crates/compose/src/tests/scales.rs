use alpha2_model::{AnimatedPoint, Project, Vec2};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::{SECOND, compile, project};

fn color(inset: &Value) -> Value {
    json!({"type": "color", "color": "#203a5a", "duration": 3, "inset": inset})
}

fn grow(size: f64) -> Value {
    json!({"type": "scale", "size": size, "duration": 2, "fade": false, "easing": "linear"})
}

fn node(mut node: Value, fields: &Value) -> Value {
    for (key, value) in fields.as_object().expect("fields") {
        node[key] = value.clone();
    }
    node
}

fn on(body: &Value) -> Project {
    project(&compile(&json!({"canvas": "720p", "body": body})))
}

fn middles_and_scales(project: &Project, time: i64) -> Vec<([f32; 2], f32)> {
    let time = MediaTime::from_ticks(time);
    let none = &alpha2_eval::SampleContext::NONE;
    let clips = project
        .timeline
        .tracks
        .iter()
        .flat_map(|track| &track.clips)
        .filter(|clip| clip.timeline_range.contains(time));
    clips
        .map(|clip| {
            let Vec2 { x, y } =
                alpha2_eval::sample_point(&clip.visual.position, time, 16.0 / 9.0, none);
            let scale = alpha2_eval::sample_vec2(&clip.visual.scale, time, none);
            let Vec2 {
                x: from_x,
                y: from_y,
            } = clip.visual.anchor;
            let middle = [
                1280.0 * (x + scale.x * (0.5 - from_x)),
                720.0 * (y + scale.y * (0.5 - from_y)),
            ];
            (middle, scale.x)
        })
        .collect()
}

fn assert_places(found: &[([f32; 2], f32)], wanted: &[([f32; 2], f32)], what: &str) {
    assert_eq!(found.len(), wanted.len(), "{what}");
    for (found, wanted) in found.iter().zip(wanted) {
        let apart = [
            found.0[0] - wanted.0[0],
            found.0[1] - wanted.0[1],
            found.1 - wanted.1,
        ];
        assert!(
            apart[..2].iter().all(|apart| apart.abs() < 0.05) && apart[2].abs() < 1e-4,
            "{what}: {found:?}, not {wanted:?}"
        );
    }
}

fn about(pivot: [f32; 2], factor: f32, places: &[([f32; 2], f32)]) -> Vec<([f32; 2], f32)> {
    let places = places.iter();
    places
        .map(|([x, y], scale)| {
            let x = pivot[0] + factor * (x - pivot[0]);
            let y = pivot[1] + factor * (y - pivot[1]);
            ([x, y], scale * factor)
        })
        .collect()
}

fn panels() -> Vec<Value> {
    vec![
        color(&json!([100, 100, 100, 100])),
        color(&json!([100, 450, 100, 100])),
        json!({"type": "text", "text": "A card", "duration": 3, "align": "left"}),
        json!({"type": "shape", "duration": 3, "inset": [50, 50, 200, 300],
            "fill": "#ffffff", "shapes": [{"shape": "ellipse"}]}),
    ]
}

#[test]
fn a_scale_on_a_node_of_layers_is_about_the_middle_of_its_area() {
    let grid = json!({"type": "grid", "columns": 2, "gap": 20});
    let nodes = [
        (json!({"type": "stack"}), [640.0, 360.0]),
        (
            json!({"type": "stack", "inset": [0, 200, 100, 0]}),
            [540.0, 310.0],
        ),
        (grid, [640.0, 360.0]),
    ];
    for (parent, pivot) in nodes {
        for (motion, time, factor) in [
            ("enter", SECOND / 2, 0.475),
            ("enter", SECOND * 5 / 2, 1.0),
            ("exit", SECOND / 2, 1.0),
            ("exit", SECOND * 3 / 2, 0.825),
        ] {
            let parent = node(parent.clone(), &json!({"children": panels()}));
            let settled = middles_and_scales(
                &on(&node(parent.clone(), &json!({motion: grow(1.0)}))),
                time,
            );
            let moving = on(&node(parent, &json!({motion: grow(0.3)})));
            let what = format!("{motion} at {time} about {pivot:?}");
            assert_eq!(settled.len(), 4);
            assert_places(
                &middles_and_scales(&moving, time),
                &about(pivot, factor, &settled),
                &what,
            );
        }
    }
}

#[test]
fn nested_scales_and_slides_compose_from_the_inside_out() {
    let slide = json!({"type": "slide", "direction": "right", "distance": 400, "duration": 2,
        "fade": false, "easing": "linear"});
    let nested = |outer: Value, inner: Value, leaf: Value| {
        on(&json!({"type": "stack", "enter": outer, "children": [
                {"type": "stack", "inset": [0, 0, 0, 640], "enter": inner,
                    "children": [node(color(&json!([100, 100, 100, 100])), &leaf)]}]}))
    };
    let still = json!({"type": "fade", "duration": 2});
    let time = SECOND;
    let settled = middles_and_scales(&nested(still.clone(), still, json!({})), time);

    let two = middles_and_scales(&nested(grow(0.5), grow(0.2), json!({})), time);
    let wanted = about([640.0, 360.0], 0.75, &about([960.0, 360.0], 0.6, &settled));
    assert_places(&two, &wanted, "two scales");

    let leaf = json!({"enter": slide});
    let slid = middles_and_scales(&nested(grow(0.5), slide, leaf), time);
    let ([x, y], scale) = settled[0];
    let wanted = about([640.0, 360.0], 0.75, &[([x - 400.0, y], scale)]);
    assert_places(&slid, &wanted, "a scale over two slides");
}

#[test]
fn a_staggered_scale_is_about_each_childs_own_area() {
    let stack = |size: f64| {
        on(
            &json!({"type": "stack", "stagger": 0.5, "enter": grow(size), "children": [
            {"type": "stack", "children": panels()},
            {"type": "stack", "inset": [0, 0, 0, 640], "children": panels()}]}),
        )
    };
    let time = SECOND;
    let settled = middles_and_scales(&stack(1.0), time);
    let found = middles_and_scales(&stack(0.5), time);
    let first = about([640.0, 360.0], 0.75, &settled[..4]);
    let second = about([960.0, 360.0], 0.625, &settled[4..]);
    assert_places(&found[..4], &first, "the first child");
    assert_places(&found[4..], &second, "the second child");
}

#[test]
fn a_box_with_pictures_scales_as_one() {
    let boxed = |size: f64| {
        on(&json!({"type": "stack", "enter": grow(size), "children": [
            {"type": "box", "duration": 3, "background": "#000000", "inset": [0, 640, 0, 0],
                "children": [{"type": "box", "width": "200px", "height": "200px",
                    "children": [{"type": "media", "path": "logo.png"}]}]}]}))
    };
    let time = SECOND;
    let wanted = about([640.0, 360.0], 0.75, &middles_and_scales(&boxed(1.0), time));
    assert_places(&middles_and_scales(&boxed(0.5), time), &wanted, "a box");

    let logo = |size: f64| {
        on(&json!({"type": "stack", "children": [color(&json!(0)),
            {"type": "logo", "path": "logo.png", "enter": grow(size)}]}))
    };
    assert_eq!(middles_and_scales(&logo(0.5), time).len(), 2);
}

#[test]
fn a_mask_scales_with_what_it_shows() {
    let masked = |size: f64| {
        on(&json!({"type": "stack", "enter": grow(size), "children": [
            {"type": "mask", "shapes": [{"shape": "ellipse"}], "inset": [0, 640, 0, 0],
                "content": color(&json!([0, 320, 0, 0]))}]}))
    };
    let time = SECOND;
    let wanted = about(
        [640.0, 360.0],
        0.75,
        &middles_and_scales(&masked(1.0), time),
    );
    assert_eq!(wanted.len(), 2);
    assert_places(
        &middles_and_scales(&masked(0.5), time),
        &wanted,
        "a mask and its content",
    );
}

#[test]
fn a_scale_on_one_picture_keeps_its_place() {
    let compiled = on(
        &json!({"type": "media", "path": "wide.mp4", "align": "left",
        "inset": [0, 640, 0, 0], "enter": grow(0.5)}),
    );
    let position = &compiled.timeline.tracks[0].clips[0].visual.position;
    assert!(
        matches!(position, AnimatedPoint::Constant { .. }),
        "{position:?}"
    );
}
