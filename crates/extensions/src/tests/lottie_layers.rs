use serde_json::{Value, json};

use super::*;

const RED: [f64; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f64; 4] = [0.0, 0.0, 1.0, 1.0];

fn fixed(value: impl Into<Value>) -> Value {
    json!({ "a": 0, "k": value.into() })
}

fn rectangle(x: f64, y: f64, width: f64, height: f64) -> Value {
    json!({
        "ty": "rc", "p": fixed(vec![x + width / 2.0, y + height / 2.0]),
        "s": fixed(vec![width, height]), "r": fixed(0)
    })
}

fn fill(color: [f64; 4]) -> Value {
    json!({ "ty": "fl", "c": fixed(color.to_vec()), "o": fixed(100), "r": 1 })
}

fn stroke(color: [f64; 4], width: f64) -> Value {
    json!({
        "ty": "st", "c": fixed(color.to_vec()), "o": fixed(100), "w": fixed(width),
        "lc": 1, "lj": 1, "ml": 4
    })
}

fn with(mut item: Value, key: &str, value: impl Into<Value>) -> Value {
    item[key] = value.into();
    item
}

fn transform() -> Value {
    json!({
        "p": fixed(vec![0, 0]), "a": fixed(vec![0, 0]), "s": fixed(vec![100, 100]),
        "r": fixed(0), "o": fixed(100)
    })
}

fn group(mut items: Vec<Value>, transform: Value) -> Value {
    items.push(with(transform, "ty", "tr"));
    json!({ "ty": "gr", "it": items })
}

fn layer(shapes: Vec<Value>, transform: Value) -> Value {
    let layer = json!({ "ty": 4, "ip": 0, "op": 60, "st": 0, "sr": 1 });
    with(with(layer, "ks", transform), "shapes", shapes)
}

fn animation(layers: Vec<Value>) -> Value {
    let animation = json!({ "v": "5.7.0", "w": 80, "h": 60, "fr": 30, "ip": 0, "op": 60 });
    with(animation, "layers", layers)
}

fn opened(animation: &Value) -> Box<dyn crate::VisualSource> {
    Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(serde_json::to_vec(animation).expect("json").into()),
            Arc::new(NoResources),
        )
        .expect("opens")
}

fn drawn(animation: &Value, frame: i64) -> crate::VisualFrame {
    opened(animation)
        .render(MediaTime::from_ticks(frame * 4_000), (0, 0))
        .expect("draws")
}

fn same(one: &crate::VisualFrame, other: &crate::VisualFrame) -> bool {
    one.pixels.rgba8() == other.pixels.rgba8()
}

fn assert_near(seen: [u8; 4], expected: [u8; 4], place: &str) {
    let near = (seen.iter().zip(expected)).all(|(seen, expected)| seen.abs_diff(expected) <= 1);
    assert!(near, "{place}: {seen:?}, not {expected:?}");
}

fn is_clear(frame: &crate::VisualFrame) -> bool {
    let pixels = frame.pixels.rgba8().expect("rgba8");
    pixels.iter().all(|&byte| byte == 0)
}

#[test]
fn a_hidden_lottie_shape_draws_nothing_and_is_not_copied() {
    let hidden = |item| with(item, "hd", true);
    let square = || rectangle(20.0, 10.0, 40.0, 40.0);
    let scene = |items| animation(vec![layer(vec![group(items, transform())], transform())]);
    for (name, items) in [
        ("fill", vec![square(), hidden(fill(RED))]),
        ("stroke", vec![square(), hidden(stroke(RED, 8.0))]),
        ("path", vec![hidden(square()), fill(RED), stroke(RED, 8.0)]),
        (
            "group",
            vec![hidden(group(vec![square(), fill(RED)], transform()))],
        ),
    ] {
        let mut repeated = items.clone();
        repeated.push(json!({
            "ty": "rp", "c": fixed(2), "o": fixed(0), "m": 1,
            "tr": with(with(transform(), "so", fixed(100)), "eo", fixed(50))
        }));
        for items in [items, repeated] {
            let scene = scene(items);
            assert!(is_clear(&drawn(&scene, 0)), "{name}");
            assert_eq!(opened(&scene).report().diagnostics, [], "{name}");
        }
    }
    let beside_hidden = scene(vec![
        square(),
        hidden(rectangle(0.0, 0.0, 80.0, 60.0)),
        hidden(with(stroke(BLUE, 8.0), "bm", 1)),
        fill(RED),
    ]);
    let alone = scene(vec![square(), fill(RED)]);
    assert!(same(&drawn(&beside_hidden, 0), &drawn(&alone, 0)));
    assert_eq!(opened(&beside_hidden).report().diagnostics, []);
    let moved = || with(transform(), "p", fixed(vec![10, 5]));
    let moves_by = |transform| {
        animation(vec![layer(
            vec![group(vec![square(), fill(RED)], transform)],
            self::transform(),
        )])
    };
    assert!(same(
        &drawn(&moves_by(hidden(moved())), 0),
        &drawn(&moves_by(moved()), 0)
    ));
}

#[test]
fn a_lottie_skew_leans_as_the_format_says() {
    let (position, anchor) = ([40.0, 30.0], [20.0, 15.0]);
    let corners = [[5.0, 5.0], [35.0, 5.0], [35.0, 25.0], [5.0, 25.0]];
    let box_shape = || rectangle(5.0, 5.0, 30.0, 20.0);
    let placed = || {
        let placed = with(transform(), "p", fixed(position.to_vec()));
        with(placed, "a", fixed(anchor.to_vec()))
    };
    let keyed = |angle: f64| {
        let ease = json!({ "x": [1], "y": [1] });
        json!({ "a": 1, "k": [
            { "t": 0, "s": [0.0], "i": ease, "o": { "x": [0], "y": [0] } },
            { "t": 30, "s": [angle] }
        ] })
    };
    for (skew, axis) in [
        (30.0_f64, 0.0_f64),
        (30.0, 45.0),
        (30.0, 90.0),
        (-20.0, 45.0),
    ] {
        let points = corners.map(|[x, y]: [f64; 2]| {
            let (sin, cos) = axis.to_radians().sin_cos();
            let (x, y) = (x - anchor[0], y - anchor[1]);
            let (along, across) = (x * cos - y * sin, x * sin + y * cos);
            let along = along + across * (-skew).to_radians().tan();
            let (x, y) = (along * cos + across * sin, across * cos - along * sin);
            vec![x + position[0], y + position[1]]
        });
        let still = vec![vec![0.0, 0.0]; 4];
        let outline = json!({
            "ty": "sh",
            "ks": fixed(json!({ "c": true, "v": points, "i": still, "o": still }))
        });
        let expected = animation(vec![layer(vec![outline, fill(RED)], transform())]);
        let expected = drawn(&expected, 0);
        for (kind, skew) in [("still", fixed(skew)), ("keyed", keyed(skew))] {
            let leaning = || with(with(placed(), "sk", skew.clone()), "sa", fixed(axis));
            let layered = layer(vec![box_shape(), fill(RED)], leaning());
            let grouped = vec![group(vec![box_shape(), fill(RED)], leaning())];
            for (part, scene) in [("layer", layered), ("group", layer(grouped, transform()))] {
                let seen = drawn(&animation(vec![scene]), 30);
                let most = (expected.pixels.rgba8().expect("rgba8").iter())
                    .zip(seen.pixels.rgba8().expect("rgba8"))
                    .map(|(expected, seen)| expected.abs_diff(*seen))
                    .max();
                assert!(
                    most < Some(8),
                    "{kind} {skew} about {axis} on a {part}: {most:?}"
                );
            }
        }
    }
    let plain = animation(vec![layer(vec![box_shape(), fill(RED)], placed())]);
    let level = with(with(placed(), "sk", fixed(0)), "sa", fixed(45));
    let level = animation(vec![layer(vec![box_shape(), fill(RED)], level)]);
    assert!(same(&drawn(&plain, 0), &drawn(&level, 0)));
}

#[test]
fn a_lottie_layer_style_shape_blend_mode_and_repeater_skew_are_reported() {
    let square = || rectangle(20.0, 10.0, 40.0, 40.0);
    let repeater = json!({
        "ty": "rp", "c": fixed(2), "o": fixed(0), "m": 1,
        "tr": with(with(transform(), "sk", fixed(10)), "sa", fixed(0))
    });
    let shapes = vec![
        square(),
        with(fill(RED), "bm", 1),
        with(stroke(BLUE, 2.0), "bm", 0),
        repeater,
    ];
    let styled = with(
        layer(shapes, transform()),
        "sy",
        json!([{ "ty": 1, "nm": "Drop Shadow" }]),
    );
    let unstyled = with(
        layer(vec![square(), fill(RED)], transform()),
        "sy",
        json!([]),
    );
    let report = opened(&animation(vec![styled, unstyled]));
    let found: Vec<_> = (report.report().diagnostics.iter())
        .map(|diagnostic| match diagnostic {
            Diagnostic::UnsupportedFeature {
                feature,
                path,
                count,
            } => (feature.as_str(), path.as_str(), *count),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        found,
        [
            ("blend modes of shapes", "/layers/0/shapes/1", 1),
            ("layer styles", "/layers/0", 1),
            ("the skew of a repeater", "/layers/0/shapes/3/tr", 1),
        ]
    );
}

fn faded(mut item: Value, opacity: impl Into<Value>) -> Value {
    let transform = match item["ty"].as_str() {
        Some(_) => item["it"]
            .as_array_mut()
            .and_then(|items| items.last_mut())
            .expect("a group's transform"),
        None => &mut item["ks"],
    };
    transform["o"] = opacity.into();
    item
}

fn framed() -> Vec<Value> {
    let edge = stroke(BLUE, 8.0);
    vec![rectangle(20.0, 10.0, 40.0, 40.0), edge, fill(RED)]
}

fn overlapping() -> Vec<Value> {
    let box_at = |x| group(vec![rectangle(x, 10.0, 30.0, 40.0), fill(RED)], transform());
    vec![box_at(15.0), box_at(35.0)]
}

fn instance(id: &str, transform: Value) -> Value {
    let layer = json!({ "ty": 0, "refId": id, "ip": 0, "op": 60, "st": 0, "sr": 1 });
    with(with(with(layer, "w", 80), "h", 60), "ks", transform)
}

fn composed(layers: Vec<Value>, inner: Vec<Value>) -> Value {
    let asset = with(json!({ "id": "inner" }), "layers", inner);
    with(animation(layers), "assets", vec![asset])
}

#[test]
fn a_fading_lottie_layer_or_group_fades_as_one_picture() {
    let plain = |shapes| layer(shapes, transform());
    let whole = || {
        layer(
            vec![rectangle(0.0, 0.0, 80.0, 60.0), fill(RED)],
            transform(),
        )
    };
    let matte = |item| with(item, "td", 1);
    let matted = |item| with(item, "tt", 1);
    let half = || fixed(50);
    let inner = || faded(instance("inner", transform()), half());
    let scenes = |shapes: fn() -> Vec<Value>| {
        vec![
            ("layer", animation(vec![faded(plain(shapes()), half())])),
            (
                "group",
                animation(vec![plain(vec![faded(
                    group(shapes(), transform()),
                    half(),
                )])]),
            ),
            (
                "nested group",
                animation(vec![plain(vec![faded(
                    group(vec![group(shapes(), transform())], transform()),
                    half(),
                )])]),
            ),
            (
                "half of a layer's half",
                animation(vec![faded(
                    plain(vec![faded(group(shapes(), transform()), fixed(62.5))]),
                    fixed(80),
                )]),
            ),
            (
                "precomposition",
                composed(vec![inner()], vec![plain(shapes())]),
            ),
            (
                "precomposition of a matted layer",
                composed(vec![inner()], vec![matte(whole()), matted(plain(shapes()))]),
            ),
            (
                "matted layer",
                animation(vec![matte(whole()), matted(faded(plain(shapes()), half()))]),
            ),
        ]
    };
    for (name, scene) in scenes(framed) {
        let frame = drawn(&scene, 0);
        assert_near(
            pixel(&frame, 22, 30),
            [0, 0, 128, 128],
            &format!("{name}, inside the edge"),
        );
        assert_near(
            pixel(&frame, 18, 30),
            [0, 0, 128, 128],
            &format!("{name}, outside the edge"),
        );
        assert_near(
            pixel(&frame, 40, 30),
            [128, 0, 0, 128],
            &format!("{name}, middle"),
        );
        assert_near(pixel(&frame, 5, 30), [0; 4], &format!("{name}, beside"));
        assert_eq!(opened(&scene).report().diagnostics, [], "{name}");
    }
    for (name, scene) in scenes(overlapping) {
        let frame = drawn(&scene, 0);
        for x in [20, 40, 60] {
            assert_near(
                pixel(&frame, x, 30),
                [128, 0, 0, 128],
                &format!("{name} at {x}"),
            );
        }
    }
    let fading_matte = matte(faded(plain(overlapping()), half()));
    let frame = drawn(&animation(vec![fading_matte, matted(whole())]), 0);
    for x in [20, 40, 60] {
        assert_near(
            pixel(&frame, x, 30),
            [128, 0, 0, 128],
            &format!("matte at {x}"),
        );
    }
    let one_matted = composed(vec![inner()], vec![matte(whole()), matted(whole())]);
    assert_eq!(pixel(&drawn(&one_matted, 0), 40, 30), [128, 0, 0, 128]);
}

#[test]
fn a_lottie_opacity_is_read_at_the_layers_own_time() {
    let ease = json!({ "x": [1], "y": [1] });
    let rising = json!({ "a": 1, "k": [
        { "t": 0, "s": [0], "i": ease, "o": { "x": [0], "y": [0] } },
        { "t": 20, "s": [100] }
    ] });
    let stretched = with(with(instance("inner", transform()), "st", 10), "sr", 2);
    let fading = || faded(layer(framed(), transform()), rising.clone());
    let scene = composed(vec![stretched.clone()], vec![fading()]);
    let plain = animation(vec![layer(framed(), transform())]);
    let outer = |inner: i64| 10 + 2 * inner;
    assert_eq!(pixel(&drawn(&scene, outer(10)), 22, 30), [0, 0, 128, 128]);
    assert!(is_clear(&drawn(&scene, outer(0))));
    assert!(same(&drawn(&scene, outer(20)), &drawn(&plain, outer(20))));
    let whole = || {
        layer(
            vec![rectangle(0.0, 0.0, 80.0, 60.0), fill(RED)],
            transform(),
        )
    };
    let matte = with(
        faded(layer(overlapping(), transform()), rising.clone()),
        "td",
        1,
    );
    let scene = composed(vec![stretched], vec![matte, with(whole(), "tt", 1)]);
    assert_eq!(pixel(&drawn(&scene, 30), 40, 30), [128, 0, 0, 128]);
    assert!(is_clear(&drawn(&scene, 10)));
}

#[test]
fn an_opaque_or_single_lottie_paint_draws_as_it_did() {
    let plain = |opacity: Option<f64>| {
        let mut layer = layer(framed(), transform());
        match opacity {
            Some(opacity) => layer["ks"]["o"] = fixed(opacity),
            None => drop(layer["ks"].as_object_mut().expect("object").remove("o")),
        }
        drawn(&animation(vec![layer]), 0)
    };
    assert!(same(&plain(Some(100.0)), &plain(None)));
    let square = || rectangle(20.3, 10.7, 40.0, 40.0);
    let by_color = with(fill([0.9, 0.5, 0.2, 1.0]), "o", fixed(37));
    let by_color = drawn(
        &animation(vec![layer(vec![square(), by_color], transform())]),
        0,
    );
    let one = || vec![square(), fill([0.9, 0.5, 0.2, 1.0])];
    let by_layer = faded(layer(one(), transform()), fixed(37));
    let by_group = layer(
        vec![faded(group(one(), transform()), fixed(37))],
        transform(),
    );
    for scene in [by_layer, by_group] {
        assert!(same(&drawn(&animation(vec![scene]), 0), &by_color));
    }
}

#[test]
fn a_lottie_group_a_later_style_paints_says_that_its_opacity_is_by_shape() {
    let items = vec![
        faded(group(framed(), transform()), fixed(50)),
        stroke(BLUE, 2.0),
    ];
    let source = opened(&animation(vec![layer(items, transform())]));
    assert!(
        matches!(
            source.report().diagnostics.as_slice(),
            [Diagnostic::UnsupportedFeature { feature, path, count: 1 }]
                if feature == "the opacity of a group whose shapes a later style paints"
                    && path == "/layers/0/shapes/0/it/3"
        ),
        "{:?}",
        source.report().diagnostics
    );
}

#[test]
fn thousands_of_fading_lottie_layers_open_within_the_budget() {
    let fading = |count: usize| {
        let small = |at: usize| {
            #[expect(clippy::cast_precision_loss, reason = "a small number")]
            let x = (at % 70) as f64;
            let shapes = vec![rectangle(x, 10.0, 8.0, 8.0), stroke(BLUE, 1.0), fill(RED)];
            faded(layer(shapes, transform()), fixed(50))
        };
        let scene = animation((0..count).map(small).collect());
        Registry::with_defaults()
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(serde_json::to_vec(&scene).expect("json").into()),
                Arc::new(NoResources),
            )
            .map(|mut source| source.render(ms(0), (0, 0)).expect("draws"))
    };
    for count in [600, 1_500] {
        assert!(!is_clear(&fading(count).expect("opens")));
    }
    assert!(matches!(fading(6_000), Err(ExtensionError::Budget(_))));
}
