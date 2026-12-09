use serde_json::json;

use crate::{TextBackground, TextInsets};

fn background(value: serde_json::Value) -> Result<TextBackground, serde_json::Error> {
    serde_json::from_value(value)
}

#[test]
fn text_box_padding_reads_a_number_the_shorthand_or_the_sides() {
    let sides = |padding: serde_json::Value| {
        background(json!({ "color": "#000000", "padding": padding }))
            .expect("a box")
            .padding
            .get()
            .sides()
    };
    assert_eq!(sides(json!(0.2)), [0.2; 4]);
    assert_eq!(sides(json!("0.1 0.3")), [0.1, 0.3, 0.1, 0.3]);
    assert_eq!(sides(json!("0.1 0.3 0.2")), [0.1, 0.3, 0.2, 0.3]);
    assert_eq!(sides(json!(" 0.1  0.2 0.3 0.4 ")), [0.1, 0.2, 0.3, 0.4]);
    assert_eq!(sides(json!({ "left": 0.5 })), [0.0, 0.0, 0.0, 0.5]);
    for refused in [
        json!("4px"),
        json!("0.1 0.2 0.3 0.4 0.5"),
        json!(""),
        json!([0.1]),
    ] {
        assert!(
            background(json!({ "color": "#000000", "padding": refused })).is_err(),
            "{refused}"
        );
    }
}

#[test]
fn a_text_box_writes_its_padding_as_one_number_when_every_side_is_the_same() {
    let uniform = background(json!({ "color": "#000000", "padding": "0.25" })).expect("a box");
    assert_eq!(
        serde_json::to_value(&uniform).expect("writes")["padding"],
        json!(0.25)
    );
    let sides = TextInsets {
        top: 0.1,
        ..TextInsets::all(0.2)
    };
    let written = serde_json::to_value(TextBackground {
        padding: sides.into(),
        ..uniform
    })
    .expect("writes");
    assert_eq!(
        written["padding"],
        json!({ "top": 0.1_f32, "right": 0.2_f32, "bottom": 0.2_f32, "left": 0.2_f32 })
    );
    assert_eq!(
        background(json!({ "color": "#000000", "padding": 0.2 })).expect("a box"),
        TextBackground::padded(crate::Rgba::new(0.0, 0.0, 0.0, 1.0), 0.2)
    );
}

#[test]
fn a_box_paint_writes_a_color_as_a_color_and_a_gradient_tagged() {
    let color = json!({ "red": 0.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 });
    for written in [
        json!({ "color": "#000000" }),
        json!({ "color": color }),
        json!({ "color": { "type": "solid", "color": color } }),
        json!({ "color": { "mode": "constant", "value": color } }),
    ] {
        let read = background(written).expect("a box");
        assert!(read.is_valid());
        assert_eq!(
            serde_json::to_value(&read).expect("writes"),
            json!({ "color": color, "padding": 0.0 })
        );
    }
    let gradient = json!({
        "type": "linear_gradient", "start": { "x": 0.0, "y": 0.0 }, "end": { "x": 1.0, "y": 0.0 },
        "spread": "pad",
        "stops": [{ "offset": 0.0, "color": color }, { "offset": 1.0, "color": color }],
    });
    let read = background(json!({ "color": gradient, "padding": 0.0 })).expect("a box");
    assert!(read.is_valid());
    assert_eq!(
        serde_json::to_value(&read).expect("writes"),
        json!({ "color": gradient, "padding": 0.0 })
    );
}

#[test]
fn a_box_offset_and_min_size_are_bounded_and_written_only_when_set() {
    let read = |extra: serde_json::Value| {
        let mut value = json!({ "color": "#000000" });
        value
            .as_object_mut()
            .expect("an object")
            .extend(extra.as_object().expect("fields").clone());
        background(value).expect("a box")
    };
    let set =
        read(json!({ "offset": { "x": 0.5, "y": -2.0 }, "min_size": { "x": 32.0, "y": 1.0 } }));
    assert!(set.is_valid());
    let written = serde_json::to_value(&set).expect("writes");
    assert_eq!(written["offset"], json!({ "x": 0.5, "y": -2.0 }));
    assert_eq!(written["min_size"], json!({ "x": 32.0, "y": 1.0 }));
    let unset = serde_json::to_value(read(json!({}))).expect("writes");
    assert!(unset.get("offset").is_none() && unset.get("min_size").is_none());
    for refused in [
        json!({ "offset": { "x": 2.5, "y": 0.0 } }),
        json!({ "min_size": { "x": 33.0, "y": 0.0 } }),
        json!({ "min_size": { "x": -1.0, "y": 0.0 } }),
    ] {
        assert!(!read(refused.clone()).is_valid(), "{refused}");
    }
}
