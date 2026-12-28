use serde_json::json;

use crate::{Animated, Paint, Rgba, Styled, TextInsets, Vec2};

fn read<T: serde::de::DeserializeOwned + crate::AnimatedValue>(
    value: serde_json::Value,
) -> Result<Styled<T>, serde_json::Error> {
    serde_json::from_value(value)
}

fn keyed(from: &serde_json::Value, to: &serde_json::Value) -> serde_json::Value {
    json!({
        "mode": "keyframes",
        "keyframes": [
            { "time": 0, "value": from, "interpolation": { "type": "linear" } },
            { "time": 24000, "value": to, "interpolation": { "type": "linear" } },
        ],
    })
}

fn reads_bare_and_tagged<T>(bare: &serde_json::Value, other: &serde_json::Value)
where
    T: serde::de::DeserializeOwned + serde::Serialize + crate::AnimatedValue + PartialEq,
    T: std::fmt::Debug,
{
    let value = read::<T>(bare.clone()).expect("a bare value");
    assert!(value.constant().is_some(), "{bare}");
    assert_eq!(&serde_json::to_value(&value).expect("writes"), bare);
    let tagged = read::<T>(json!({ "mode": "constant", "value": bare })).expect("tagged");
    assert_eq!(tagged, value);
    assert_eq!(&serde_json::to_value(&tagged).expect("writes"), bare);
    let animated = keyed(bare, other);
    let value = read::<T>(animated.clone()).expect("keyframes");
    assert!(value.varies());
    assert_eq!(serde_json::to_value(&value).expect("writes"), animated);
    assert_eq!(value.values().count(), 2);
}

#[test]
fn a_style_value_reads_an_object_without_mode_bare_and_one_with_mode_tagged() {
    reads_bare_and_tagged::<f32>(&json!(0.25), &json!(0.5));
    reads_bare_and_tagged::<Vec2>(
        &json!({ "x": 0.25, "y": -0.5 }),
        &json!({ "x": 0.0, "y": 0.0 }),
    );
    reads_bare_and_tagged::<Rgba>(
        &json!({ "red": 1.0, "green": 0.5, "blue": 0.25, "alpha": 1.0 }),
        &json!({ "red": 0.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 }),
    );
    reads_bare_and_tagged::<Paint>(
        &json!({ "type": "solid", "color": { "red": 1.0, "green": 0.5, "blue": 0.25, "alpha": 1.0 } }),
        &json!({ "type": "solid", "color": { "red": 0.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } }),
    );
    reads_bare_and_tagged::<Paint>(
        &json!({
            "type": "linear_gradient",
            "start": { "x": 0.0, "y": 0.0 },
            "end": { "x": 1.0, "y": 0.0 },
            "spread": "pad",
            "stops": [
                { "offset": 0.0, "color": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } },
                { "offset": 1.0, "color": { "red": 0.0, "green": 0.0, "blue": 1.0, "alpha": 1.0 } },
            ],
        }),
        &json!({ "type": "solid", "color": { "red": 0.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 } }),
    );
    reads_bare_and_tagged::<TextInsets>(&json!(0.25), &json!(0.5));
    reads_bare_and_tagged::<TextInsets>(
        &json!({ "top": 0.25_f32, "right": 0.5_f32, "bottom": 0.0, "left": 0.0 }),
        &json!(0.5),
    );
}

#[test]
fn a_hex_color_and_a_shorthand_read_bare() {
    let paint = read::<Paint>(json!("#000000")).expect("a color");
    assert_eq!(
        paint.constant(),
        Some(&Paint::Solid {
            color: Rgba::new(0.0, 0.0, 0.0, 1.0)
        })
    );
    let color = read::<Rgba>(json!("#ff8000")).expect("a hex color");
    assert_eq!(
        color.constant(),
        Some(&Rgba::new(1.0, 128.0 / 255.0, 0.0, 1.0))
    );
    let insets = read::<TextInsets>(json!("0.1 0.3")).expect("a shorthand");
    assert_eq!(insets.get().sides(), [0.1, 0.3, 0.1, 0.3]);
}

#[test]
fn a_style_value_refuses_data_split_and_empty_keyframes() {
    let data = json!({ "mode": "data", "data": "set", "channel": "x" });
    assert!(read::<f32>(data).is_err());
    let split = json!({ "mode": "split", "channels": [
        { "mode": "constant", "value": 0.0 },
        { "mode": "constant", "value": 0.0 },
    ] });
    assert!(read::<Vec2>(split).is_err());
    assert!(read::<f32>(json!({ "mode": "keyframes", "keyframes": [] })).is_err());
    assert!(read::<TextInsets>(json!({ "mode": 0.1 })).is_err());
    assert!(Styled::keyed(Animated::<f32>::keyed(Vec::new())).is_none());
}

#[test]
fn every_sides_object_with_a_mode_key_is_read_tagged() {
    let error = read::<TextInsets>(json!({ "mode": "constant", "top": 0.1 }))
        .expect_err("not a sides object");
    assert!(error.to_string().contains("value"), "{error}");
}

#[test]
fn keyed_style_paints_require_matching_structure() {
    let solid = json!({ "type": "solid", "color": "#ff0000" });
    let solid_other = json!({ "type": "solid", "color": "#0000ff" });
    let linear_pad = json!({
        "type": "linear_gradient",
        "start": { "x": 0.0, "y": 0.0 },
        "end": { "x": 1.0, "y": 0.0 },
        "spread": "pad",
        "stops": [
            { "offset": 0.0, "color": "#ff0000" },
            { "offset": 1.0, "color": "#0000ff" },
        ],
    });
    let linear_reflect = json!({
        "type": "linear_gradient",
        "start": { "x": 0.0, "y": 0.0 },
        "end": { "x": 1.0, "y": 0.0 },
        "spread": "reflect",
        "stops": [
            { "offset": 0.0, "color": "#ff0000" },
            { "offset": 1.0, "color": "#0000ff" },
        ],
    });
    let linear_three = json!({
        "type": "linear_gradient",
        "start": { "x": 0.0, "y": 0.0 },
        "end": { "x": 1.0, "y": 0.0 },
        "spread": "pad",
        "stops": [
            { "offset": 0.0, "color": "#ff0000" },
            { "offset": 0.5, "color": "#00ff00" },
            { "offset": 1.0, "color": "#0000ff" },
        ],
    });

    assert!(
        read::<Paint>(keyed(&solid, &solid_other))
            .expect("solid pair")
            .valid_paint()
    );
    assert!(
        read::<Paint>(keyed(&linear_pad, &linear_pad))
            .expect("matching gradient pair")
            .valid_paint()
    );
    for (label, first, second) in [
        ("solid to gradient", &solid, &linear_pad),
        ("different spread", &linear_pad, &linear_reflect),
        ("different stop count", &linear_pad, &linear_three),
    ] {
        let mismatched = read::<Paint>(keyed(first, second)).expect(label);
        assert!(!mismatched.valid_paint(), "{label}");
    }

    let mismatched_fill = keyed(&solid, &linear_pad);
    let style: crate::TextStyle = serde_json::from_value(json!({
        "fill": mismatched_fill
    }))
    .expect("parses");
    assert!(!style.is_valid(1.0));

    let run_style: crate::TextRunStyle = serde_json::from_value(json!({
        "fill": mismatched_fill
    }))
    .expect("parses");
    assert!(!run_style.is_valid());

    let background: crate::TextBackground = serde_json::from_value(json!({
        "color": mismatched_fill
    }))
    .expect("parses");
    assert!(!background.is_valid());
}

#[test]
fn a_repeated_field_is_refused_in_a_styled_value() {
    for (repeated, text) in [
        ("red", r#"{"red":1,"red":0.5,"green":0,"blue":0,"alpha":1}"#),
        (
            "red",
            r#"{"type":"solid","color":{"red":1,"red":0.5,"green":0,"blue":0,"alpha":1}}"#,
        ),
        (
            "color",
            r##"{"mode":"constant","value":{"type":"solid","color":"#fff","color":"#000"}}"##,
        ),
    ] {
        let error = serde_json::from_str::<Styled<Paint>>(text)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("duplicate field `{repeated}`")),
            "{text}: {error}"
        );
    }
}

#[test]
fn a_value_without_repeats_reads_as_serde_json_reads_it() {
    for text in [
        "null",
        r#"[1,-1,0.5,1e300,18446744073709551615,-9223372036854775808,true,"a\u00e9"]"#,
        r#"{"b":{"a":[{}, []]},"a":null}"#,
    ] {
        let mut reader = serde_json::Deserializer::from_str(text);
        assert_eq!(
            crate::bounded::unique_value(&mut reader).unwrap(),
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        );
    }
}
