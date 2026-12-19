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
fn text_box_padding_shorthand_reads_only_the_numbers_its_pattern_allows() {
    let accepted: Vec<_> = ["5e-2 1e-1", "+0.1", "1E-1", "0.1 +0.2"]
        .into_iter()
        .filter(|padding| background(json!({ "color": "#000000", "padding": padding })).is_ok())
        .collect();
    assert_eq!(accepted, Vec::<&str>::new());
}

#[test]
fn text_box_padding_shorthand_reads_plain_and_leading_point_numbers() {
    for padding in ["0.1 0.3", ".5", "0 1.25 0.5 2"] {
        assert!(
            background(json!({ "color": "#000000", "padding": padding })).is_ok(),
            "{padding}"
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

#[test]
fn run_shadows_and_run_boxes_read_and_write_back_and_are_bounded() {
    use crate::text_animation::FontSelection;
    let base = crate::TextStyle::default();
    let invalid = |runs: serde_json::Value| {
        serde_json::from_value::<crate::TextContent>(runs)
            .expect("runs")
            .invalid_run_style(FontSelection::of(&base))
    };
    let shadow = |x: f32| json!({ "color": "#000000", "offset": { "x": x, "y": 0.05 } });
    let styled = json!([
        { "text": "plain " },
        { "text": "lit", "style": {
            "shadows": [shadow(0.05)],
            "background": { "color": "#ffcc00", "padding": 0.1, "radius": 0.2 }
        } },
        { "text": " none", "style": { "shadows": [] } }
    ]);
    let content = serde_json::from_value::<crate::TextContent>(styled.clone()).expect("runs");
    let written = serde_json::to_value(&content).expect("writes");
    assert_eq!(
        written[2]["style"],
        json!({ "shadows": [] }),
        "empty is kept"
    );
    assert_eq!(
        serde_json::from_value::<crate::TextContent>(written).expect("reads back"),
        content
    );
    assert_eq!(invalid(styled), None);
    let run = |style: serde_json::Value| json!([{ "text": "a", "style": style }]);
    for refused in [
        run(json!({ "background_color": "#000000",
                     "background": { "color": "#000000", "padding": 0.1 } })),
        run(json!({ "background": { "color": "#000000", "padding": 0.1, "extent": "block" } })),
        run(json!({ "background": { "color": "#000000", "padding": 0.1,
                                     "bleed": { "bottom": true } } })),
        run(json!({ "background": { "color": "#000000", "padding": 0.1, "follow": "units" } })),
        run(json!({ "background": { "color": "#000000", "padding": 3 } })),
        run(json!({ "shadows": [shadow(2.0)] })),
    ] {
        assert_eq!(invalid(refused.clone()), Some(0), "{refused}");
    }
    let lists = |count: u8, scale: Option<f32>| {
        (0_u8..count)
            .map(|index| {
                let mut style = json!({ "shadows": [shadow(0.01 * f32::from(index))] });
                if let Some(scale) = scale {
                    style["font_scale"] = json!({ "mode": "constant", "value": scale });
                }
                json!({ "text": "a", "style": style })
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(invalid(json!(lists(4, None))), None);
    assert_eq!(invalid(json!(lists(5, None))), Some(4), "a fifth list");
    let repeated = [lists(4, None), lists(4, None)].concat();
    assert_eq!(
        invalid(json!(repeated)),
        None,
        "a list repeated counts once"
    );
    let rescaled = [lists(4, None), lists(1, Some(2.0))].concat();
    assert_eq!(
        invalid(json!(rescaled)),
        Some(4),
        "a list at another scale counts again"
    );
}

#[test]
fn a_box_bleeds_by_edge_written_only_when_set() {
    let read = |extra: serde_json::Value| {
        let mut value = json!({ "color": "#000000", "padding": 0.1 });
        value
            .as_object_mut()
            .expect("an object")
            .extend(extra.as_object().expect("fields").clone());
        background(value)
    };
    let set = read(json!({ "extent": "block", "bleed": { "left": true, "bottom": true } }))
        .expect("a box");
    assert!(set.is_valid());
    assert_eq!(
        set.bleed,
        crate::TextBoxBleed {
            left: true,
            bottom: true,
            ..crate::TextBoxBleed::default()
        }
    );
    assert_eq!(
        serde_json::to_value(&set).expect("writes")["bleed"],
        json!({ "left": true, "right": false, "top": false, "bottom": true })
    );
    for unset in [json!({}), json!({ "bleed": {} })] {
        let written = serde_json::to_value(read(unset).expect("a box")).expect("writes");
        assert!(written.get("bleed").is_none());
    }
    assert!(
        !read(json!({ "extent": "revealed", "bleed": { "top": true } }))
            .expect("a box")
            .is_valid(),
        "a revealed box does not bleed"
    );
    assert!(read(json!({ "bleed": { "middle": true } })).is_err());
}

#[test]
fn a_box_follows_units_only_where_its_pieces_are_defined() {
    let style = |extra: serde_json::Value| {
        let mut value =
            json!({ "font_size": 0.1, "background": { "color": "#000000", "follow": "units" } });
        for (key, field) in extra.as_object().expect("fields") {
            match key.as_str() {
                "animator_grouping" => value["animator_grouping"] = field.clone(),
                _ => value["background"][key] = field.clone(),
            }
        }
        serde_json::from_value::<crate::TextStyle>(value).expect("a style")
    };
    let line = style(json!({}));
    assert!(line.is_valid(1.0));
    assert_eq!(
        serde_json::to_value(&line).expect("writes")["background"]["follow"],
        json!("units")
    );
    let layout = background(json!({ "color": "#000000" })).expect("a box");
    assert!(
        serde_json::to_value(layout)
            .expect("writes")
            .get("follow")
            .is_none()
    );
    assert!(style(json!({ "extent": "block", "animator_grouping": "all" })).is_valid(1.0));
    for refused in [
        json!({ "extent": "block" }),
        json!({ "extent": "revealed" }),
        json!({ "bleed": { "bottom": true } }),
    ] {
        assert!(!style(refused.clone()).is_valid(1.0), "{refused}");
    }
}
