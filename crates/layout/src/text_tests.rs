use super::*;
use alpha2_model::{TextStyle, parse_srt, parse_webvtt};
use alpha2_text::TextFont;
use alpha2_time::MediaTime;

#[test]
fn imported_cues_whose_last_line_is_blank_after_markup_are_drawn() {
    // Lines that end a cue only once markup or references are read: blank or zero width.
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nHello\n<i> </i>\n\n\
                   2\n00:00:03,000 --> 00:00:04,000\nHello\n{\\an8} \n\n\
                   3\n00:00:05,000 --> 00:00:06,000\nHi\n\u{200b}\n\n\
                   4\n00:00:07,000 --> 00:00:08,000\nHello\n<font color=\"#ffffff\"> </font>\n";
    let vtt = "WEBVTT\n\n00:01.000 --> 00:02.000\nHello\n&nbsp;\n\n\
                   00:03.000 --> 00:04.000\nשלום\n&lrm;\n\n\
                   00:05.000 --> 00:06.000\nHello\n\u{feff}\n";
    let cues = [
        parse_srt(srt).expect("SRT").cues,
        parse_webvtt(vtt).expect("WebVTT").cues,
    ]
    .concat();
    assert_eq!(cues.len(), 7);
    let mut rasterizer = TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: std::fs::read("../../tests/fonts/Alpha2Fixture.ttf")
            .expect("fixture font")
            .into(),
        face_index: 0,
    }])
    .expect("font");
    let size = PictureSize::new(1920, 1080).expect("size");
    for style in [
        TextStyle::default(),
        TextStyle {
            strokes: vec![alpha2_model::TextStroke::new(
                Rgba::new(0.0, 0.0, 0.0, 1.0),
                0.08,
            )],
            ..TextStyle::default()
        },
    ] {
        for cue in &cues {
            let text = cue.text.text();
            let key = text_key(&crate::TextAt::from(&*text), &style, size);
            let raster = rasterizer
                .rasterize(&text_request(
                    &crate::TextAt::from(&*text),
                    &style,
                    size,
                    key,
                ))
                .unwrap_or_else(|error| panic!("{:?}: {error}", cue.text));
            assert_eq!(raster.descriptor.line_count, 2, "{:?}", cue.text);
        }
    }
}

#[test]
fn portrait_text_sizes_by_the_shorter_side() {
    let style = TextStyle {
        font_size: 0.05,
        ..TextStyle::default()
    };
    for (width, height) in [(540, 960), (960, 540)] {
        let size = PictureSize::new(width, height).expect("size");
        let request = text_request(
            &crate::TextAt::from("Hi"),
            &style,
            size,
            text_key(&crate::TextAt::from("Hi"), &style, size),
        );
        assert_eq!(
            request.font_size.to_bits(),
            27.0_f32.to_bits(),
            "{width}x{height}"
        );
    }
}

#[test]
fn baselines_lie_a_half_leading_and_an_ascent_below_each_line_top() {
    let rasterizer = TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: std::fs::read("../../tests/fonts/Alpha2Fixture.ttf")
            .expect("fixture font")
            .into(),
        face_index: 0,
    }])
    .expect("font");
    // 40 px lines 56 px apart on a 1000 px tall canvas: 8 px of half-leading, 32 px of ascent.
    let size = PictureSize::new(1000, 1000).expect("size");
    let style = TextStyle {
        font_size: 0.04,
        line_height: 1.4,
        ..TextStyle::default()
    };
    let one =
        measure_text(&rasterizer, &crate::TextAt::from("Hg"), &style, size).expect("measures");
    assert_eq!(one.baselines.first.to_bits(), one.baselines.last.to_bits());
    assert!((one.baselines.first - one.layout.top - 0.04).abs() < 1e-6);
    let three = measure_text(
        &rasterizer,
        &crate::TextAt::from("Hg\nHg\nHg"),
        &style,
        size,
    )
    .expect("measures");
    assert_eq!(three.line_count, 3);
    assert!(
        (three.baselines.last - three.baselines.first - 2.0 * 1.4 * 40.0 / 1000.0).abs() < 1e-6
    );
}

fn fixture() -> TextRasterizer {
    TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: std::fs::read("../../tests/fonts/Alpha2Fixture.ttf")
            .expect("fixture font")
            .into(),
        face_index: 0,
    }])
    .expect("font")
}

fn shape(
    rasterizer: &TextRasterizer,
) -> impl FnMut(&TextRasterRequest) -> Result<std::sync::Arc<ShapedText>, TextRasterError> + '_ {
    |request| rasterizer.shape(request).map(std::sync::Arc::new)
}

const QUICK: &str = "The quick brown fox jumps over the lazy dog again and again";

#[test]
fn a_fitted_word_no_longer_splits_and_the_next_step_would() {
    let rasterizer = fixture();
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle {
        font_size: 0.2,
        max_width: 0.3,
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.01,
            max: None,
        }),
        ..TextStyle::default()
    };
    let word = "Internationalization";
    let fitted =
        fit_text(&crate::TextAt::from(word), &style, size, shape(&rasterizer)).expect("fits");
    assert!(fitted.font_size < 0.2 && fitted.font_size > 0.01);
    let width = |pixels| {
        rasterizer
            .shape(&text_request_at(
                &crate::TextAt::from(word),
                &style,
                size,
                1,
                pixels,
            ))
            .expect("shapes")
            .min_content_width()
    };
    assert!(width(fitted.font_pixels) <= 0.3 * 1920.0);
    let next = (fitted.font_size + 1.0 / alpha2_model::FONT_SIZE_FIT_STEPS) * size.unit();
    assert!(width(next) > 0.3 * 1920.0);
    let bounds =
        measure_text(&rasterizer, &crate::TextAt::from(word), &style, size).expect("measures");
    assert_eq!(bounds.font_size, fitted.font_size);
    assert_eq!(bounds.line_count, 1);
    assert!(!bounds.overflow && !bounds.truncated);
}

#[test]
fn a_fit_that_needs_no_change_draws_the_style_as_it_is() {
    let rasterizer = fixture();
    let size = PictureSize::new(1920, 1080).expect("size");
    let plain = TextStyle::default();
    let fitted = TextStyle {
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.01,
            max: None,
        }),
        ..TextStyle::default()
    };
    let found = fit_text(
        &crate::TextAt::from("Hi"),
        &fitted,
        size,
        shape(&rasterizer),
    )
    .expect("fits");
    assert_eq!(found.font_size, plain.font_size);
    assert_eq!(found.font_pixels, font_pixels(&plain, size));
    let unfitted = fit_text(
        &crate::TextAt::from("Hi"),
        &plain,
        size,
        |_: &TextRasterRequest| Err::<std::sync::Arc<ShapedText>, _>(TextRasterError::NoFonts),
    )
    .expect("a style without a fit shapes nothing");
    assert_eq!(unfitted, found);
}

#[test]
fn text_fits_to_its_box_height_and_grows_to_its_maximum() {
    let rasterizer = fixture();
    let size = PictureSize::new(1920, 1080).expect("size");
    let shrink = TextStyle {
        font_size: 0.12,
        max_width: 0.5,
        max_height: Some(0.3),
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.02,
            max: None,
        }),
        ..TextStyle::default()
    };
    let bounds =
        measure_text(&rasterizer, &crate::TextAt::from(QUICK), &shrink, size).expect("measures");
    assert!(bounds.font_size < 0.12);
    assert!(bounds.layout.bottom - bounds.layout.top <= 0.3 + 1.0e-6);
    assert!(!bounds.overflow);
    let grow = TextStyle {
        font_size: 0.05,
        max_width: 0.8,
        max_height: Some(0.4),
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.02,
            max: Some(0.5),
        }),
        ..TextStyle::default()
    };
    let bounds =
        measure_text(&rasterizer, &crate::TextAt::from("Big"), &grow, size).expect("measures");
    assert!(bounds.font_size > 0.3, "{}", bounds.font_size);
    assert_eq!(bounds.line_count, 1);
}

#[test]
fn text_that_fits_at_no_size_is_clamped_at_its_minimum_and_reported() {
    let rasterizer = fixture();
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle {
        font_size: 0.1,
        max_width: 0.3,
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.06,
            max: None,
        }),
        line_clamp: Some(alpha2_model::LineClamp {
            max_lines: Some(2),
            ..alpha2_model::LineClamp::default()
        }),
        ..TextStyle::default()
    };
    let bounds =
        measure_text(&rasterizer, &crate::TextAt::from(QUICK), &style, size).expect("measures");
    assert_eq!(bounds.font_size, 0.06);
    assert_eq!(bounds.line_count, 2);
    assert!(bounds.truncated && !bounds.overflow);
    let unclamped = TextStyle {
        line_clamp: None,
        max_height: Some(0.1),
        ..style
    };
    let bounds =
        measure_text(&rasterizer, &crate::TextAt::from(QUICK), &unclamped, size).expect("measures");
    assert!(bounds.overflow && !bounds.truncated);
}

#[test]
fn a_text_key_changes_with_the_box_height_fit_and_clamp() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let base = TextStyle::default();
    let key = text_key(&crate::TextAt::from("Hi"), &base, size);
    let styles = [
        TextStyle {
            max_height: Some(0.5),
            ..base.clone()
        },
        TextStyle {
            font_size_fit: Some(alpha2_model::FontSizeFit {
                min: 0.01,
                max: None,
            }),
            ..base.clone()
        },
        TextStyle {
            line_clamp: Some(alpha2_model::LineClamp::default()),
            ..base.clone()
        },
        TextStyle {
            line_clamp: Some(alpha2_model::LineClamp {
                block_ellipsis: alpha2_model::BlockEllipsis::NoEllipsis,
                ..alpha2_model::LineClamp::default()
            }),
            ..base.clone()
        },
    ];
    let keys = styles
        .iter()
        .map(|style| text_key(&crate::TextAt::from("Hi"), style, size))
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys.len(), styles.len());
    assert!(!keys.contains(&key));
}

#[test]
fn a_clamped_style_asks_the_text_host_to_cut_at_its_box() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle {
        max_height: Some(0.25),
        line_clamp: Some(alpha2_model::LineClamp {
            max_lines: Some(3),
            block_ellipsis: alpha2_model::BlockEllipsis::String(" (more)".into()),
        }),
        ..TextStyle::default()
    };
    let request = text_request(&crate::TextAt::from(QUICK), &style, size, 1);
    assert_eq!(
        request.clamp,
        Some(alpha2_text::TextClamp {
            max_lines: Some(3),
            max_height: 0.25 * 1080.0,
            ellipsis: Some(" (more)".into()),
        })
    );
    assert_eq!(
        text_request(&crate::TextAt::from(QUICK), &TextStyle::default(), size, 1).clamp,
        None
    );
}

const KEYED: &str =
    r#""font_size": 0.2, "position": { "x": 0.5, "y": 0.5 }, "anchor": { "x": 0.5, "y": 0.5 }"#;

fn keyed_style(extra: &str) -> TextStyle {
    serde_json::from_str(&format!("{{ {KEYED}{extra} }}")).expect("a text style")
}

#[test]
fn animated_keys_differ_for_styles_that_differ_only_in_an_animator() {
    let size = PictureSize::new(640, 360).expect("size");
    let content = alpha2_model::TextContent::Plain("Hello".to_owned());
    let time = alpha2_time::MediaTime::from_ticks(30_000);
    let animated = |animators: &str| keyed_style(&format!(", \"animators\": {animators}"));
    let pairs = [
        (
            r#"[ { "selector": { "type": "range" }, "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.1 } } } } ]"#,
            r#"[ { "selector": { "type": "range" }, "properties": { "offset": { "mode": "constant", "value": { "x": 0, "y": 0.3 } } } } ]"#,
        ),
        (
            r#"[ { "selector": { "type": "range", "shape": "square" }, "properties": { "opacity": { "mode": "constant", "value": 0 } } } ]"#,
            r#"[ { "selector": { "type": "range", "shape": "ramp_up" }, "properties": { "opacity": { "mode": "constant", "value": 0 } } } ]"#,
        ),
        (
            r##"[ { "selector": { "type": "range" }, "properties": { "fill": { "mode": "constant", "value": "#ff0000" } } } ]"##,
            r##"[ { "selector": { "type": "range" }, "properties": { "fill": { "mode": "constant", "value": "#00ff00" } } } ]"##,
        ),
        (
            r##"[ { "selector": { "type": "range" }, "properties": { "fill": { "mode": "constant", "value": "#ff0000" } } } ]"##,
            r##"[ { "selector": { "type": "range" }, "properties": { "fill": { "mode": "constant", "value": "#ff0000" } } },
                  { "selector": { "type": "range" }, "properties": { "scale": { "mode": "constant", "value": { "x": 2, "y": 2 } } } } ]"##,
        ),
    ];
    for (first, second) in pairs {
        let (first, second) = (animated(first), animated(second));
        assert_ne!(
            animated_text_key(&content, &first, size, time),
            animated_text_key(&content, &second, size, time),
            "{:?} and {:?}",
            first.animators,
            second.animators
        );
        assert_eq!(
            animated_text_key(&content, &first, size, time),
            animated_text_key(&content, &first.clone(), size, time)
        );
    }
}

#[test]
fn the_request_hash_covers_the_background_box_and_the_emoji_policy() {
    let size = PictureSize::new(640, 360).expect("size");
    let request =
        |extra: &str| text_request(&crate::TextAt::from("Hello"), &keyed_style(extra), size, 1);
    let keys = [
        request(r##", "background": { "color": "#ff0000", "padding": 0.2 }"##),
        request(r##", "background": { "color": "#0000ff", "padding": 0.2 }"##),
        request(r##", "background": { "color": "#ff0000", "padding": 0.6 }"##),
        request(r##", "background": { "color": "#ff0000", "padding": 0.6, "bleed": { "left": true } }"##),
        request(r##", "background": { "color": "#ff0000", "padding": 0.6, "bleed": { "top": true } }"##),
        request(r##", "background": { "color": "#ff0000", "padding": 0.6, "follow": "units" }"##),
        request(""),
    ]
    .iter()
    .map(|request| layout_text_key(request, &[], &[]))
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys.len(), 7);
    let plain = request("");
    let monochrome = TextRasterRequest {
        emoji_policy: alpha2_media::EmojiPolicy::Monochrome,
        ..plain.clone()
    };
    assert_ne!(
        layout_text_key(&plain, &[], &[]),
        layout_text_key(&monochrome, &[], &[])
    );
}

fn looked(stroke: &str, fill: &str, offset: &str, padding: &str) -> TextStyle {
    keyed_style(&format!(
        r##", "fill": {fill}, "strokes": [{{ "color": "#000000", "width": {stroke} }}],
        "shadows": [{{ "color": "#000000", "offset": {offset} }}],
        "background": {{ "color": "#00000080", "padding": {padding} }}"##
    ))
}

fn two_keys(from: &str, to: &str) -> String {
    format!(
        r#"{{ "mode": "keyframes", "keyframes": [
            {{ "time": 0, "value": {from}, "interpolation": {{ "type": "linear" }} }},
            {{ "time": 1000, "value": {to}, "interpolation": {{ "type": "linear" }} }}] }}"#
    )
}

const RED: &str = r##"{ "type": "linear_gradient", "start": { "x": 0, "y": 0 }, "end": { "x": 1, "y": 0 },
    "stops": [{ "offset": 0, "color": "#ff0000" }, { "offset": 1, "color": "#000000" }] }"##;
const BLUE: &str = r##"{ "type": "linear_gradient", "start": { "x": 0, "y": 0 }, "end": { "x": 1, "y": 0 },
    "stops": [{ "offset": 0, "color": "#0000ff" }, { "offset": 1, "color": "#000000" }] }"##;

#[test]
fn a_style_value_written_as_a_tagged_constant_keys_and_asks_as_the_bare_one() {
    let size = PictureSize::new(640, 360).expect("size");
    let constant = |value: &str| format!(r#"{{ "mode": "constant", "value": {value} }}"#);
    let bare = looked("0.1", RED, r#"{ "x": 0, "y": 0.1 }"#, "0.2");
    let tagged = looked(
        &constant("0.1"),
        &constant(RED),
        &constant(r#"{ "x": 0, "y": 0.1 }"#),
        &constant("0.2"),
    );
    let text = TextAt::from("Hello");
    assert_eq!(text_key(&text, &bare, size), text_key(&text, &tagged, size));
    assert_eq!(
        text_request(&text, &bare, size, 1),
        text_request(&text, &tagged, size, 1)
    );
    assert_eq!(
        text_draw_of(&text, &bare, size),
        text_draw_of(&text, &tagged, size)
    );
}

fn text_draw_of(text: &TextAt<'_>, style: &TextStyle, size: PictureSize) -> TextDraw {
    text_draw(text, style, size, 1, font_pixels(style, size))
}

#[test]
fn a_keyframed_style_asks_for_its_value_at_the_text_time() {
    let size = PictureSize::new(640, 360).expect("size");
    let keyed = looked(
        &two_keys("0.1", "0.3"),
        &two_keys(RED, BLUE),
        &two_keys(r#"{ "x": 0, "y": 0 }"#, r#"{ "x": 0.2, "y": 0.4 }"#),
        &two_keys("0.2", "0.6"),
    );
    let content = alpha2_model::TextContent::from("Hello");
    for (ticks, expected) in [
        (0, looked("0.1", RED, r#"{ "x": 0, "y": 0 }"#, "0.2")),
        (
            1000,
            looked("0.3", BLUE, r#"{ "x": 0.2, "y": 0.4 }"#, "0.6"),
        ),
    ] {
        let at = TextAt::new(&content, MediaTime(ticks));
        let widest = 0.3 * font_pixels(&keyed, size);
        let mut draw = text_draw_of(&at, &expected, size);
        draw.request.stroke_reach = widest;
        assert_eq!(text_draw_of(&at, &keyed, size), draw);
        assert_eq!(text_request(&at, &keyed, size, 1), draw.request);
        assert_eq!(
            text_key(&at, &keyed, size) == text_key(&at, &expected, size),
            ticks == 1000
        );
    }
    let start = text_key(&TextAt::new(&content, MediaTime(0)), &keyed, size);
    let middle = text_key(&TextAt::new(&content, MediaTime(500)), &keyed, size);
    assert_ne!(start, middle);
}

fn runs(json: serde_json::Value) -> alpha2_model::TextContent {
    serde_json::from_value(json).expect("runs")
}

fn rich_fixture() -> TextRasterizer {
    TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: std::fs::read("../../tests/fonts/Alpha2Fixture.ttf")
            .expect("fixture font")
            .into(),
        face_index: 0,
    }])
    .expect("font")
}

#[test]
fn unstyled_runs_keep_the_plain_key() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle::default();
    let content = runs(serde_json::json!([{ "text": "Hel", "class": ["a"] }, { "text": "lo" }]));
    assert_eq!(
        text_key(&TextAt::new(&content, MediaTime::ZERO), &style, size),
        text_key(&TextAt::from("Hello"), &style, size)
    );
    let request = text_request(&TextAt::new(&content, MediaTime::ZERO), &style, size, 1);
    assert_eq!(
        request,
        text_request(&TextAt::from("Hello"), &style, size, 1)
    );
    assert_eq!(request.spans, []);
}

#[test]
fn a_run_style_changes_the_text_key() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle::default();
    let plain = text_key(&TextAt::from("Hello"), &style, size);
    let keys = [
        serde_json::json!({ "font_weight": 700 }),
        serde_json::json!({ "font_style": "italic" }),
        serde_json::json!({ "underline": true }),
        serde_json::json!({ "background_color": "#ff0000" }),
        serde_json::json!({ "font_scale": { "mode": "constant", "value": 1.5 } }),
        serde_json::json!({ "fill": "#00ff00" }),
    ]
    .into_iter()
    .map(|run_style| {
        let content =
            runs(serde_json::json!([{ "text": "Hel", "style": run_style }, { "text": "lo" }]));
        text_key(&TextAt::new(&content, MediaTime::ZERO), &style, size)
    })
    .chain([text_key(
        &TextAt::from("Hello"),
        &TextStyle {
            font_style: alpha2_model::FontStyle::Italic,
            ..TextStyle::default()
        },
        size,
    )])
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys.len(), 7);
    assert!(!keys.contains(&plain));
}

#[test]
fn font_synthesis_reaches_the_request_and_its_spans_and_keys_the_text() {
    use alpha2_model::FontSynthesis;
    let size = PictureSize::new(1920, 1080).expect("size");
    let plain = TextStyle {
        font_weight: 700,
        ..TextStyle::default()
    };
    let synthesized = TextStyle {
        font_synthesis_weight: FontSynthesis::Auto,
        ..plain.clone()
    };
    let hello = TextAt::from("Hello");
    assert!(!text_request(&hello, &plain, size, 1).synthesize_bold);
    assert!(text_request(&hello, &synthesized, size, 1).synthesize_bold);
    assert_ne!(
        text_key(&hello, &plain, size),
        text_key(&hello, &synthesized, size)
    );
    let content = runs(serde_json::json!([
        { "text": "Hel", "style": { "font_synthesis_weight": "none" } },
        { "text": "lo" }
    ]));
    let spanned = text_request(
        &TextAt::new(&content, MediaTime::ZERO),
        &synthesized,
        size,
        1,
    );
    assert_eq!(
        spanned
            .spans
            .iter()
            .map(|span| span.synthesize_bold)
            .collect::<Vec<_>>(),
        [false, true]
    );
}

#[test]
fn embolden_reaches_the_request_and_keys_the_text_only_when_set() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let emboldened = |embolden| TextStyle {
        embolden,
        ..TextStyle::default()
    };
    let hello = TextAt::from("Hello");
    let request = text_request(&hello, &emboldened(0.05), size, 1);
    assert_eq!(request.embolden.to_bits(), 0.05_f32.to_bits());
    let key = |embolden| text_key(&hello, &emboldened(embolden), size);
    assert_eq!(key(0.0), text_key(&hello, &TextStyle::default(), size));
    assert_eq!(key(-0.0), key(0.0));
    assert_ne!(key(0.05), key(0.0));
    assert_ne!(key(0.05), key(0.06));
}

fn growing() -> alpha2_model::TextContent {
    runs(serde_json::json!([
        { "text": "small " },
        { "text": "grows", "style": { "font_scale": { "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 1, "interpolation": { "type": "linear" } },
            { "time": 12000, "value": 4, "interpolation": { "type": "hold" } },
            { "time": 24000, "value": 4, "interpolation": { "type": "hold" } }] } } },
        { "text": " tail" }
    ]))
}

#[test]
fn a_keyframed_run_scale_lays_out_again_each_frame() {
    let rasterizer = rich_fixture();
    let size = PictureSize::new(640, 360).expect("size");
    let style = TextStyle {
        font_size: 0.08,
        max_width: 0.5,
        ..TextStyle::default()
    };
    let content = growing();
    let lines = |ticks: i64| {
        measure_text(
            &rasterizer,
            &TextAt::new(&content, MediaTime(ticks)),
            &style,
            size,
        )
        .expect("measures")
        .line_count
    };
    assert_eq!(lines(0), 1);
    assert!(lines(12_000) > 1, "the grown word wraps the line");
    let key = |ticks: i64| text_key(&TextAt::new(&content, MediaTime(ticks)), &style, size);
    assert_ne!(key(0), key(6_000));
    let request = text_request(&TextAt::new(&content, MediaTime(6_000)), &style, size, 1);
    let unit = 0.08 * 360.0;
    assert_eq!(request.spans[1].font_size, unit * 2.5);
    assert_eq!(request.spans[0].font_size, request.font_size);
}

#[test]
fn a_held_run_scale_shares_its_key() {
    let size = PictureSize::new(640, 360).expect("size");
    let style = TextStyle::default();
    let content = growing();
    let key = |ticks: i64| animated_text_key(&content, &style, size, MediaTime(ticks));
    assert_eq!(key(12_000), key(18_000));
    assert_eq!(key(12_000), key(30_000));
    assert_ne!(key(11_000), key(12_000));
}

#[test]
fn box_fields_change_the_text_key() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let background = |value: serde_json::Value| TextStyle {
        background: Some(serde_json::from_value(value).expect("a box")),
        ..TextStyle::default()
    };
    let plain = background(serde_json::json!({ "color": "#000000", "padding": 0.2 }));
    let key = |style: &TextStyle| text_key(&TextAt::from("Hi"), style, size);
    assert_eq!(
        key(&plain),
        key(&background(
            serde_json::json!({ "color": "#000000", "padding": "0.2 0.2" })
        )),
        "the same sides key alike however written"
    );
    let keys = [
        serde_json::json!({ "color": "#000000", "padding": "0.2 0.3" }),
        serde_json::json!({ "color": "#000000", "padding": 0.2, "radius": 0.1 }),
        serde_json::json!({ "color": "#000000", "padding": 0.2,
            "border": { "width": 0.05, "color": "#ffffff" } }),
        serde_json::json!({ "color": "#000000", "padding": 0.2,
            "border": { "width": 0.05, "color": "#ffffff", "dash": { "pattern": [0.1] } } }),
        serde_json::json!({ "color": "#000000", "padding": 0.2,
            "border": { "width": 0.05, "color": "#ffffff", "dash": { "pattern": [0.1], "offset": 0.2 } } }),
    ]
    .into_iter()
    .map(|value| key(&background(value)))
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(keys.len(), 5);
    assert!(!keys.contains(&key(&plain)));
}

/// Every word grows to `peak` and back over a quarter second along a back-out curve, its
/// advance pushing the rest of its line.
fn popping(peak: f32, extra: &str) -> TextStyle {
    serde_json::from_value(serde_json::json!({
        "font_size": 0.06,
        "max_width": 0.5,
        "align": "center",
        "animators": [{
            "selector": { "type": "range", "based_on": "words" },
            "properties": {
                "scale": { "mode": "keyframes", "keyframes": [
                    { "time": 0, "value": { "x": 1, "y": 1 },
                      "interpolation": { "type": "cubic_bezier", "x1": 0.34, "y1": 1.56, "x2": 0.64, "y2": 1 } },
                    { "time": 15000, "value": { "x": peak, "y": peak }, "interpolation": { "type": "linear" } },
                    { "time": 30000, "value": { "x": 1, "y": 1 }, "interpolation": { "type": "linear" } }
                ] },
                "advance_follows_scale": true
            }
        }],
        "animator_grouping": "word",
    }))
    .map(|mut style: TextStyle| {
        if !extra.is_empty() {
            style.animator_pivot = serde_json::from_str(extra).expect("a pivot");
        }
        style
    })
    .expect("a text style")
}

const POP: &str = "Every word here pops and pushes the others";

#[test]
fn a_pushed_line_fits_its_box_at_every_sampled_time() {
    let mut rasterizer = fixture();
    let size = PictureSize::new(1280, 720).expect("size");
    let style = popping(1.5, "");
    let text = crate::TextAt::from(POP);
    assert!(
        advance_headroom(&text, &style) > 1.5,
        "the curve overshoots its peak"
    );
    let mut widest = 0_i64;
    for step in 0..=60 {
        let time = MediaTime::from_ticks(step * 500);
        let key = animated_text_key(&text.content, &style, size, time);
        let mut draw = text_draw(&text, &style, size, key, font_pixels(&style, size));
        draw.animation = Some(crate::TextAnimation {
            animators: alpha2_eval::sample_text_animators(&style.animators, time),
            runs: Vec::new(),
            time,
        });
        let (states, _) = draw
            .states(&rasterizer.layout(&draw.request).expect("lays out"))
            .expect("animated");
        let drawn = rasterizer
            .rasterize_animated(&draw.request, &states)
            .expect("draws");
        let descriptor = &drawn.descriptor;
        let width = usize::try_from(descriptor.texture.width).expect("width");
        #[allow(clippy::cast_possible_truncation)]
        let (left, right) = drawn
            .pixels
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[3] > 0)
            .map(|(index, _)| i64::try_from(index % width).expect("x") - descriptor.layout_x as i64)
            .fold((i64::MAX, i64::MIN), |(left, right), x| {
                (left.min(x), right.max(x))
            });
        #[allow(clippy::cast_possible_truncation)]
        let box_width = descriptor.layout_width as i64;
        assert!(
            left >= -1 && right <= box_width + 1,
            "{time:?}: {left}..{right} in {box_width}"
        );
        widest = widest.max(right - left);
    }
    #[allow(clippy::cast_possible_truncation)]
    let half = (0.25 * 1280.0) as i64;
    assert!(widest > half, "the pop widens its lines");
}

#[test]
fn lines_never_change_while_a_push_animates() {
    let rasterizer = fixture();
    let size = PictureSize::new(1280, 720).expect("size");
    let style = popping(1.5, "");
    let text = crate::TextAt::from(POP);
    let lines = |time| {
        let key = animated_text_key(&text.content, &style, size, time);
        let draw = text_draw(&text, &style, size, key, font_pixels(&style, size));
        let layout = rasterizer.layout(&draw.request).expect("lays out");
        layout
            .lines
            .iter()
            .map(|line| line.clusters.clone())
            .collect::<Vec<_>>()
    };
    let rest = lines(MediaTime::ZERO);
    assert!(rest.len() > 1);
    for step in 1..=30 {
        assert_eq!(lines(MediaTime::from_ticks(step * 1_000)), rest);
    }
}

#[test]
fn a_fit_reserves_the_headroom() {
    let rasterizer = fixture();
    let size = PictureSize::new(1280, 720).expect("size");
    let fitted = |style: &TextStyle| {
        let style = TextStyle {
            font_size: 0.2,
            max_height: Some(0.12),
            font_size_fit: Some(alpha2_model::FontSizeFit {
                min: 0.01,
                max: None,
            }),
            ..style.clone()
        };
        measure_text(
            &rasterizer,
            &crate::TextAt::from("Pop goes the word"),
            &style,
            size,
        )
        .expect("measures")
    };
    let still = fitted(&TextStyle {
        animators: Vec::new(),
        ..popping(2.0, "")
    });
    let pushing = fitted(&popping(2.0, ""));
    assert!(pushing.advance_headroom > 2.0);
    assert!(
        pushing.font_size < still.font_size,
        "{} vs {}",
        pushing.font_size,
        still.font_size
    );
    assert!(!pushing.overflow && !still.overflow);
}

#[test]
fn a_fixed_size_text_wraps_within_its_headroom_and_reports_a_split_word() {
    let rasterizer = fixture();
    let size = PictureSize::new(1920, 1080).expect("size");
    let word = crate::TextAt::from("Internationalization");
    let style = TextStyle {
        font_size: 0.05,
        max_width: 0.5,
        ..popping(3.0, "")
    };
    let still = TextStyle {
        animators: Vec::new(),
        ..style.clone()
    };
    let rest = measure_text(&rasterizer, &word, &still, size).expect("measures");
    assert_eq!(rest.line_count, 1);
    assert!(!rest.overflow);
    let pushed = measure_text(&rasterizer, &word, &style, size).expect("measures");
    assert!(pushed.line_count > 1, "split to fit its largest moment");
    assert!(pushed.overflow, "and reported as a split word");
}

#[test]
fn text_without_pushing_animators_measures_as_before() {
    let rasterizer = fixture();
    let size = PictureSize::new(1280, 720).expect("size");
    let text = crate::TextAt::from(POP);
    let mut scaling = popping(1.5, "");
    scaling.animators[0].properties.advance_follows_scale = false;
    let still = TextStyle {
        animators: Vec::new(),
        animator_grouping: alpha2_model::AnimatorGrouping::Character,
        ..scaling.clone()
    };
    let measured = measure_text(&rasterizer, &text, &scaling, size).expect("measures");
    assert_eq!(
        measured,
        measure_text(&rasterizer, &text, &still, size).expect("measures")
    );
    assert_eq!(measured.advance_headroom, 1.0);
    assert_eq!(
        text_key(&text, &scaling, size),
        text_key(
            &text,
            &TextStyle {
                animator_grouping: alpha2_model::AnimatorGrouping::Word,
                ..still
            },
            size
        )
    );
}

#[test]
fn a_settled_highlight_shares_its_key() {
    let size = PictureSize::new(640, 360).expect("size");
    let content = runs(serde_json::json!([
        { "text": "one ", "time": { "start": 0, "end": 60_000 } },
        { "text": "two", "time": { "start": 60_000, "end": 120_000 } }
    ]));
    let style: TextStyle = serde_json::from_value(serde_json::json!({
        "highlight": { "color": "#ffd040", "transition": 12_000 }
    }))
    .expect("a style");
    let key = |ticks| animated_text_key(&content, &style, size, MediaTime::from_ticks(ticks));
    assert_eq!(key(10_000), key(50_000), "held on one");
    assert_ne!(key(50_000), key(66_000), "sliding to two");
    assert_ne!(key(66_000), key(70_000));
    assert_eq!(key(80_000), key(110_000), "settled on two");
    assert_ne!(key(10_000), key(80_000));
    let request = text_request(
        &TextAt::new(&content, MediaTime::from_ticks(66_000)),
        &style,
        size,
        1,
    );
    let highlight = request.highlight.expect("a highlight");
    assert_eq!(highlight.steps, [(0..4, 1.0), (4..7, 0.5)]);
}

#[test]
fn where_a_highlight_ends_is_part_of_the_key() {
    let size = PictureSize::new(640, 360).expect("size");
    let style: TextStyle = serde_json::from_value(serde_json::json!({
        "highlight": { "color": "#ffd040" }
    }))
    .expect("a style");
    let whole = runs(serde_json::json!([
        { "text": "New York", "time": { "start": 0, "end": 60_000 } },
        { "text": " now", "time": { "start": 60_000, "end": 120_000 } }
    ]));
    let split = runs(serde_json::json!([
        { "text": "New ", "time": { "start": 0, "end": 30_000 } },
        { "text": "York", "time": { "start": 30_000, "end": 60_000 } },
        { "text": " now", "time": { "start": 60_000, "end": 120_000 } }
    ]));
    let steps = |content, ticks| {
        text_request(
            &TextAt::new(content, MediaTime::from_ticks(ticks)),
            &style,
            size,
            1,
        )
        .highlight
        .expect("a highlight")
        .steps
    };
    let key =
        |content, ticks| animated_text_key(content, &style, size, MediaTime::from_ticks(ticks));
    assert_eq!(steps(&whole, 10_000), [(0..8, 1.0)]);
    assert_eq!(steps(&split, 10_000), [(0..4, 1.0)]);
    assert_ne!(
        key(&split, 10_000),
        key(&split, 40_000),
        "control: another start"
    );
    assert_ne!(key(&whole, 10_000), key(&split, 10_000), "another end");
}

#[test]
fn highlighted_text_measures_and_fits_once_a_run_has_started() {
    let rasterizer = fixture();
    let size = PictureSize::new(640, 360).expect("size");
    let content = runs(serde_json::json!([
        { "text": "one ", "time": { "start": 0, "end": 60_000 } },
        { "text": "two", "time": { "start": 60_000, "end": 120_000 } }
    ]));
    let style: TextStyle = serde_json::from_value(serde_json::json!({
        "highlight": { "color": "#ffd040", "transition": 12_000 }
    }))
    .expect("a style");
    let text = TextAt::new(&content, MediaTime::from_ticks(66_000));
    let request = text_request(&text, &style, size, 1);
    let fitted = TextStyle {
        font_size_fit: Some(alpha2_model::FontSizeFit {
            min: 0.01,
            max: None,
        }),
        ..style.clone()
    };
    let results = [
        rasterizer.measure(&request).err(),
        rasterizer.shape(&request).err(),
        measure_text(&rasterizer, &text, &style, size).err(),
        fit_text(&text, &fitted, size, shape(&rasterizer)).err(),
    ];
    assert_eq!(
        results,
        [None, None, None, None],
        "measure, shape, measure_text, fit_text"
    );
}

fn shadowed_runs() -> alpha2_model::TextContent {
    serde_json::from_value(serde_json::json!([
        { "text": "own " },
        { "text": "same ", "style": { "shadows": [
            { "color": "#000000", "offset": { "x": 0.1, "y": 0.1 } }
        ] } },
        { "text": "lit ", "style": {
            "shadows": [{ "color": "#ff0000", "blur": 0.2 }],
            "background": { "color": "#0000ff", "padding": 0.25 }
        } },
        { "text": "big", "style": {
            "font_scale": { "mode": "constant", "value": 2 },
            "shadows": [{ "color": "#ff0000", "blur": 0.2 }]
        } }
    ]))
    .expect("runs")
}

#[test]
fn runs_cast_from_a_plane_per_distinct_list_in_pixels() {
    let size = PictureSize::new(640, 360).expect("size");
    let style = TextStyle {
        shadows: vec![alpha2_model::TextShadow::new(
            Rgba::new(0.0, 0.0, 0.0, 1.0),
            alpha2_model::Vec2::new(0.1, 0.1),
            0.0,
        )],
        ..TextStyle::default()
    };
    let content = shadowed_runs();
    let text = TextAt::new(&content, MediaTime::ZERO);
    let draw = text_draw_of(&text, &style, size);
    let font = draw.request.font_size;
    assert_eq!(
        draw.request
            .spans
            .iter()
            .map(|span| span.caster)
            .collect::<Vec<_>>(),
        [0, 0, 1, 2],
        "a run with the text's list casts with the text; a list at another size is its own"
    );
    assert_eq!(draw.run_shadows.len(), 2);
    assert_eq!(draw.run_shadows[0][0].sigma, 0.2 * font * 0.5);
    assert_eq!(draw.run_shadows[1][0].sigma, 0.2 * 2.0 * font * 0.5);
    let run_box = draw.request.spans[2]
        .background
        .as_ref()
        .expect("a run box");
    assert_eq!(run_box.padding, [0.25 * font; 4]);
    assert_eq!(run_box.color, [0, 0, 255, 255]);
    assert!(
        draw.request.split_background,
        "shadows lie over the run box"
    );
    let plain = text_draw_of(&TextAt::from("own same lit big"), &style, size);
    assert_eq!(plain.run_shadows.len(), 0);
    let unshadowed = serde_json::from_value::<alpha2_model::TextContent>(serde_json::json!([
        { "text": "own " }, { "text": "same " }, { "text": "lit " }, { "text": "big",
          "style": { "font_scale": { "mode": "constant", "value": 2 } } }
    ]))
    .expect("runs");
    let without = TextAt::new(&unshadowed, MediaTime::ZERO);
    assert_ne!(
        text_key(&text, &style, size),
        text_key(&without, &style, size)
    );
    let fonts = TextRasterizer::new(vec![TextFont {
        family: "Alpha2 Fixture".into(),
        bytes: std::fs::read("../../tests/fonts/Alpha2Fixture.ttf")
            .expect("fixture font")
            .into(),
        face_index: 0,
    }])
    .expect("font");
    assert_eq!(
        crate::text_layout(&fonts, &text, &style, size).expect("report"),
        crate::text_layout(&fonts, &without, &style, size).expect("report"),
        "run shadows and boxes leave the layout report"
    );
}

#[test]
fn the_report_marks_a_generated_label() {
    let rasterizer = fixture();
    let size = PictureSize::new(640, 360).expect("size");
    let mut content = runs(serde_json::json!([{ "text": "Ada: " }, { "text": "Hello" }]));
    if let alpha2_model::TextContent::Runs(runs) = &mut content {
        runs[0].generated = true;
    }
    let style = TextStyle {
        font_family: Some("Alpha2 Fixture".into()),
        ..TextStyle::default()
    };
    let report = crate::text_layout(
        &rasterizer,
        &TextAt::new(&content, MediaTime::ZERO),
        &style,
        size,
    )
    .expect("lays out");
    let generated = report
        .clusters
        .iter()
        .map(|cluster| cluster.generated)
        .collect::<Vec<_>>();
    assert_eq!(generated, [[true; 5].as_slice(), &[false; 5]].concat());
    let plain = runs(serde_json::json!([{ "text": "Ada: " }, { "text": "Hello" }]));
    assert_ne!(
        text_key(&TextAt::new(&content, MediaTime::ZERO), &style, size),
        text_key(&TextAt::new(&plain, MediaTime::ZERO), &style, size),
    );
}

#[test]
fn shaped_keys_differ_for_requests_whose_spans_shape_differently() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle::default();
    let plain = text_request(&TextAt::from("Big sale"), &style, size, 1);
    let styled_runs = [
        serde_json::json!({ "font_weight": 900 }),
        serde_json::json!({ "font_scale": { "mode": "constant", "value": 2 } }),
        serde_json::json!({ "font_style": "italic" }),
    ];
    for run_style in styled_runs {
        let content = runs(serde_json::json!([
            { "text": "Big " },
            { "text": "sale", "style": run_style },
        ]));
        let styled = text_request(&TextAt::new(&content, MediaTime::ZERO), &style, size, 1);
        assert_eq!(styled.text, plain.text);
        assert_ne!(styled.spans, plain.spans, "{run_style}");
        assert_ne!(shaped_key(&styled), shaped_key(&plain), "{run_style}");
    }
}

#[test]
fn shaped_keys_ignore_what_shaping_does_not_read() {
    let size = PictureSize::new(1920, 1080).expect("size");
    let style = TextStyle::default();
    let content = runs(serde_json::json!([
        { "text": "Big " },
        { "text": "sale", "style": { "font_weight": 900 } },
    ]));
    let request = text_request(&TextAt::new(&content, MediaTime::ZERO), &style, size, 1);
    assert_ne!(request.spans, []);
    let mut painted = request.clone();
    painted.max_width = 120.0;
    painted.fill = alpha2_text::TextFill::Solid([10, 20, 30, 255]);
    painted.spans[0].fill = alpha2_text::TextFill::Solid([200, 0, 0, 255]);
    painted.embolden = 0.05;
    painted.content_version += 1;
    assert_eq!(shaped_key(&painted), shaped_key(&request));
    let mut bolder = request.clone();
    bolder.spans.last_mut().expect("a span").font_weight = 500;
    assert_ne!(shaped_key(&bolder), shaped_key(&request));
}

#[test]
fn shaping_refuses_a_highlight_step_past_the_text_as_rasterizing_does() {
    let mut rasterizer = fixture();
    let size = PictureSize::new(640, 360).expect("size");
    let content = runs(serde_json::json!([
        { "text": "one ", "time": { "start": 0, "end": 60_000 } },
        { "text": "two", "time": { "start": 60_000, "end": 120_000 } }
    ]));
    let style: TextStyle = serde_json::from_value(serde_json::json!({
        "highlight": { "color": "#ffd040", "transition": 12_000 }
    }))
    .expect("a style");
    let mut request = text_request(
        &TextAt::new(&content, MediaTime::from_ticks(66_000)),
        &style,
        size,
        1,
    );
    let highlight = request.highlight.as_mut().expect("a highlight");
    let past = request.text.len() + 1;
    highlight.steps.push((0..past, 1.0));
    assert_eq!(
        rasterizer.shape(&request).err(),
        Some(alpha2_text::TextRasterError::InvalidRequest)
    );
    assert_eq!(
        rasterizer.rasterize(&request).err(),
        Some(alpha2_text::TextRasterError::InvalidRequest)
    );
}

fn near(got: f32, expected: f32) -> bool {
    (got - expected).abs() < 1.0e-3
}

const HEIGHTS: [u32; 4] = [360, 1_080, 2_160, 4_320];

fn at_height(text: &TextAt, style: &serde_json::Value, height: u32) -> TextRasterRequest {
    let style: TextStyle = serde_json::from_value(style.clone()).expect("a style");
    let size = PictureSize::new(height * 16 / 9, height).expect("size");
    text_request(text, &style, size, 1)
}

#[test]
fn strokes_keep_their_share_of_the_font_at_every_render_size() {
    for (font, widths) in [
        (0.05, vec![0.1]),
        (0.12, vec![0.5]),
        (0.25, vec![0.25, 0.25]),
    ] {
        let strokes = widths
            .iter()
            .map(|width| serde_json::json!({ "color": "#ff0000", "width": width }))
            .collect::<Vec<_>>();
        let style = serde_json::json!({ "font_size": font, "strokes": strokes });
        for height in HEIGHTS {
            let request = at_height(&TextAt::from("Hello"), &style, height);
            let shares = request
                .strokes
                .iter()
                .map(|stroke| stroke.width / request.font_size)
                .collect::<Vec<_>>();
            assert!(
                shares.len() == widths.len()
                    && shares.iter().zip(&widths).all(|(a, b)| near(*a, *b)),
                "{shares:?} for {widths:?} of {font} at {height}"
            );
        }
    }
}

#[test]
fn a_box_keeps_its_share_of_the_font_at_every_render_size() {
    for share in [0.3, 1.2, 2.0] {
        let style = serde_json::json!({
            "font_size": 0.2,
            "background": {
                "color": "#000000",
                "padding": share,
                "offset": { "x": -share, "y": share },
                "min_size": { "x": 16.0 * share, "y": share },
            },
        });
        for height in HEIGHTS {
            let request = at_height(&TextAt::from("Hello"), &style, height);
            let background = request.background.expect("a box");
            let expected = [(background.padding.to_vec(), vec![share; 4])]
                .into_iter()
                .chain([
                    (background.offset.to_vec(), vec![-share, share]),
                    (background.min_size.to_vec(), vec![16.0 * share, share]),
                ]);
            for (pixels, shares) in expected {
                assert!(
                    pixels
                        .iter()
                        .zip(&shares)
                        .all(|(side, share)| near(side / request.font_size, *share)),
                    "{pixels:?} for {shares:?} at {height}"
                );
            }
        }
    }
}

#[test]
fn a_run_keeps_its_scale_at_every_render_size() {
    let content = runs(serde_json::json!([
        { "text": "one " },
        { "text": "two", "style": {
            "font_scale": { "mode": "constant", "value": 4.0 },
            "strokes": [{ "color": "#ff0000", "width": 0.5 }],
        } },
    ]));
    let style = serde_json::json!({ "font_size": 0.25 });
    for height in HEIGHTS {
        let text = TextAt::new(&content, MediaTime::ZERO);
        let request = at_height(&text, &style, height);
        let [_, span] = &request.spans[..] else {
            panic!("two spans: {:?}", request.spans);
        };
        assert!(near(span.font_size / request.font_size, 4.0), "{height}");
        assert!(
            near(span.strokes[0].width / span.font_size, 0.5),
            "{height}"
        );
    }
}

fn timed_runs() -> alpha2_model::TextContent {
    runs(serde_json::json!([
        { "text": "Hi ", "time": { "start": 24_000, "end": 48_000 } },
        { "text": "Hi", "time": { "start": 72_000, "end": 96_000 } },
    ]))
}

fn caption_style(extra: &str) -> TextStyle {
    serde_json::from_str(&format!(
        r#"{{ "font_size": 0.1, "position": {{ "x": 0.5, "y": 0.9 }} {extra} }}"#
    ))
    .expect("a style")
}

fn first_baselines(content: &alpha2_model::TextContent, style: &TextStyle) -> Vec<f32> {
    let (fonts, size) = (
        rich_fixture(),
        PictureSize::new(1920, 1080).expect("a size"),
    );
    [0, 30_000, 60_000, 80_000, 120_000]
        .map(|ticks| {
            measure_text(&fonts, &TextAt::new(content, MediaTime(ticks)), style, size)
                .expect("a measure")
                .baselines
                .first
        })
        .to_vec()
}

#[test]
fn a_caption_stays_in_place_while_its_highlight_comes_and_goes() {
    let content = timed_runs();
    let padded = r##"{ "color": "#e04020", "padding": 0.2, "gap": "GAP" }"##;
    for gap in ["hide", "hold"] {
        let style = caption_style(&format!(r#", "highlight": {}"#, padded.replace("GAP", gap)));
        let baselines = first_baselines(&content, &style);
        let bare = first_baselines(&content, &caption_style(""))[0];
        assert!(
            baselines
                .iter()
                .all(|at| at.to_bits() == baselines[0].to_bits()),
            "{gap}: {baselines:?}"
        );
        assert!((bare - baselines[0] - 22.0 / 1080.0).abs() < 1e-5);
        let untimed = alpha2_model::TextContent::from("Hi Hi");
        assert_eq!(first_baselines(&untimed, &style), [bare; 5]);
        let size = PictureSize::new(1920, 1080).expect("a size");
        let [timed, untimed] = [&content, &untimed]
            .map(|content| animated_text_key(content, &style, size, MediaTime::ZERO));
        assert_ne!(timed, untimed);
    }
}

#[test]
fn a_caption_stays_in_place_while_its_stroke_width_changes() {
    let content = alpha2_model::TextContent::from("Hi");
    let stroke = |width: &str| {
        caption_style(&format!(
            r##", "strokes": [{{ "color": "#000000", "width": {width} }}]"##
        ))
    };
    let keyed = stroke(
        r#"{ "mode": "keyframes", "keyframes": [
            { "time": 0, "value": 0.02, "interpolation": { "type": "linear" } },
            { "time": 120000, "value": 0.2, "interpolation": { "type": "hold" } }] }"#,
    );
    assert_eq!(
        first_baselines(&content, &keyed),
        first_baselines(&content, &stroke("0.2"))
    );
}

#[test]
fn a_text_key_changes_with_a_width_its_stroke_takes_at_another_time() {
    let size = PictureSize::new(640, 360).expect("size");
    let [narrow, wide] = ["0.2", "0.3"].map(|to| {
        caption_style(&format!(
            r##", "strokes": [{{ "color": "#000000", "width": {} }}]"##,
            two_keys("0.1", to)
        ))
    });
    let text = TextAt::from("Hi");
    assert_ne!(text_key(&text, &narrow, size), text_key(&text, &wide, size));
    let [narrow, wide] = [narrow, wide].map(|style| text_request(&text, &style, size, 1));
    assert_eq!(narrow.strokes, wide.strokes);
    assert_ne!(
        layout_text_key(&narrow, &[], &[]),
        layout_text_key(&wide, &[], &[])
    );
}

fn revealing(based_on: &str, shown: f32) -> TextStyle {
    serde_json::from_value(serde_json::json!({
        "font_size": 0.1,
        "animators": [{
            "selector": { "type": "range", "based_on": based_on, "units": "index", "start": { "mode": "constant", "value": shown }, "end": { "mode": "constant", "value": 100.0 } },
            "properties": { "opacity": { "mode": "constant", "value": 0.0 } },
        }],
    }))
    .expect("a text style")
}

fn shown_bytes(content: &str, style: &TextStyle) -> (usize, String) {
    let rasterizer = fixture();
    let text = TextAt::from(content);
    let size = PictureSize::new(1280, 720).expect("size");
    let mut draw = text_draw(&text, style, size, 1, font_pixels(style, size));
    draw.animation = Some(crate::TextAnimation {
        animators: alpha2_eval::sample_text_animators(&style.animators, MediaTime::ZERO),
        runs: Vec::new(),
        time: MediaTime::ZERO,
    });
    let layout = rasterizer.layout(&draw.request).expect("lays out");
    let (states, _) = draw.states(&layout).expect("animated");
    let shown = layout
        .clusters
        .iter()
        .zip(&states)
        .filter(|(_, state)| state.opacity > 0.0)
        .map(|(cluster, _)| &content[cluster.bytes.clone()])
        .collect();
    (layout.clusters.len(), shown)
}

#[test]
fn a_text_animated_by_character_shows_a_ligature_letter_by_letter() {
    for (unit, text, shown, expected) in [
        ("characters", "office", 2.0, (6, "of")),
        (
            "characters_excluding_spaces",
            "an office",
            4.0,
            (9, "an of"),
        ),
        ("characters", "orange", 2.0, (6, "or")),
        ("words", "office", 1.0, (4, "office")),
        (
            "characters",
            "\u{633}\u{644}\u{627}\u{645}",
            2.0,
            (3, "\u{633}\u{644}\u{627}"),
        ),
        (
            "characters",
            "\u{1f1eb}\u{1f1f7}\u{1f1e9}\u{1f1ea}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
            1.0,
            (3, "\u{1f1eb}\u{1f1f7}"),
        ),
    ] {
        let (count, drawn) = shown_bytes(text, &revealing(unit, shown));
        assert_eq!((count, drawn.as_str()), expected, "{text} by {unit}");
    }
    let still = fixture()
        .layout(&text_request(
            &TextAt::from("office"),
            &TextStyle::default(),
            PictureSize::new(1280, 720).expect("size"),
            1,
        ))
        .expect("lays out");
    assert_eq!(still.clusters.len(), 4);
}

#[test]
fn a_text_animated_by_character_is_shaped_and_kept_apart_from_one_by_word() {
    let size = PictureSize::new(1280, 720).expect("size");
    let text = TextAt::from("office");
    let (letters, words) = (revealing("characters", 2.0), revealing("words", 2.0));
    assert_ne!(
        text_key(&text, &letters, size),
        text_key(&text, &words, size)
    );
    assert_ne!(
        shaped_key(&text_request(&text, &letters, size, 1)),
        shaped_key(&text_request(&text, &words, size, 1))
    );
}
