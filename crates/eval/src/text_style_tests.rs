use std::borrow::Cow;

use alpha2_model::{MAX_TEXT_PADDING, MAX_TEXT_STROKE_EXTENT, Paint, Rgba, TextStyle, Vec2};
use alpha2_time::MediaTime;

use super::*;

fn style(json: &str) -> TextStyle {
    serde_json::from_str(json).expect("style")
}

fn keyed(from: &str, to: &str) -> String {
    format!(
        r#"{{"mode":"keyframes","keyframes":[{{"time":0,"value":{from},"interpolation":{{"type":"linear"}}}},{{"time":1000,"value":{to},"interpolation":{{"type":"linear"}}}}]}}"#
    )
}

fn extrapolated(from: &str, to: &str) -> String {
    keyed(from, to).replace(
        r#""mode":"keyframes","#,
        r#""mode":"keyframes","before":"linear","after":"linear","#,
    )
}

#[test]
fn a_style_without_keyframes_is_borrowed_even_written_tagged() {
    for json in [
        r##"{"strokes":[{"color":"#000000","width":0.1}],"background":{"color":"#000000"}}"##,
        r##"{"strokes":[{"color":"#000000","width":{"mode":"constant","value":0.1}}]}"##,
    ] {
        let style = style(json);
        assert!(matches!(
            sample_text_style(&style, MediaTime(500)),
            Cow::Borrowed(_)
        ));
    }
}

#[test]
fn keyframed_values_take_their_keyframes_and_interpolate_between() {
    let style = style(&format!(
        r##"{{"fill":{fill},"strokes":[{{"color":"#000000","width":{width}}}],
            "shadows":[{{"color":"#000000","offset":{offset},"blur":{blur}}}],
            "background":{{"color":"#000000","padding":{padding},"radius":{radius}}}}}"##,
        fill = keyed(r##""#000000""##, r##""#ffffff""##),
        width = keyed("0.1", "0.3"),
        offset = keyed(r#"{"x":0,"y":0}"#, r#"{"x":0.2,"y":-0.4}"#),
        blur = keyed("0", "0.5"),
        padding = keyed("0.2", r#""0.4 0.6""#),
        radius = keyed("0", "0.2"),
    ));
    let at = |ticks| sample_text_style(&style, MediaTime(ticks)).into_owned();
    let start = at(0);
    assert_eq!(*start.strokes[0].width.get(), 0.1);
    assert_eq!(
        start.background.as_ref().unwrap().padding.get().sides(),
        [0.2; 4]
    );
    let end = at(1000);
    assert_eq!(*end.strokes[0].width.get(), 0.3);
    assert_eq!(*end.shadows[0].offset.get(), Vec2::new(0.2, -0.4));
    assert_eq!(*end.shadows[0].blur.get(), 0.5);
    let white = Rgba {
        red: 1.0,
        green: 1.0,
        blue: 1.0,
        alpha: 1.0,
    };
    assert_eq!(*end.fill.get(), Paint::Solid { color: white });
    let middle = at(500);
    assert!(!middle.has_keyed_values());
    assert!((middle.strokes[0].width.get() - 0.2).abs() < 1e-6);
    let background = middle.background.as_ref().unwrap();
    assert!((background.radius.get() - 0.1).abs() < 1e-6);
    let sides = background.padding.get().sides();
    for (side, expected) in sides.into_iter().zip([0.3, 0.4, 0.3, 0.4]) {
        assert!((side - expected).abs() < 1e-6, "{sides:?}");
    }
}

#[test]
fn a_value_extrapolated_out_of_its_range_is_clamped() {
    let style = style(&format!(
        r##"{{"strokes":[{{"color":"#000000","width":{width}}}],
            "shadows":[{{"color":"#000000","blur":{blur}}}],
            "background":{{"color":"#000000","padding":{padding}}}}}"##,
        width = extrapolated("0.1", "0.4"),
        blur = extrapolated("0.5", "1"),
        padding = extrapolated("1", "2"),
    ));
    let late = sample_text_style(&style, MediaTime(100_000)).into_owned();
    assert_eq!(*late.strokes[0].width.get(), MAX_TEXT_STROKE_EXTENT);
    assert_eq!(*late.shadows[0].blur.get(), 1.0);
    assert_eq!(
        late.background.as_ref().unwrap().padding.get().sides(),
        [MAX_TEXT_PADDING; 4]
    );
    let early = sample_text_style(&style, MediaTime(-100_000)).into_owned();
    assert_eq!(*early.strokes[0].width.get(), f32::MIN_POSITIVE);
    assert_eq!(*early.shadows[0].blur.get(), 0.0);
    assert_eq!(
        early.background.as_ref().unwrap().padding.get().sides(),
        [0.0; 4]
    );
}
