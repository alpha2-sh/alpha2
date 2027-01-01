use super::super::*;
use super::built_fonts::{contour, glyf_font, registered};
use super::{identity_states, request};

fn letter_a_of_60_ems_without_advance() -> TextRasterizer {
    let side = 30_000;
    let square = contour(&[
        (-side, -side),
        (0, side),
        (0, side),
        (side, 0),
        (side, 0),
        (0, -side),
        (0, -side),
    ]);
    registered(glyf_font(&[vec![], square], 0, Vec::new()))
}

#[test]
fn letters_with_a_large_outline_are_bounded_together() {
    let mut rasterizer = letter_a_of_60_ems_without_advance();
    assert!(rasterizer.rasterize(&request("AAAAAAAA", 16.0)).is_ok());
    assert!(matches!(
        rasterizer.rasterize(&TextRasterRequest {
            content_version: 2,
            ..request(&"A".repeat(64), 100.0)
        }),
        Err(TextRasterError::TooManySteps { .. })
    ));
}

#[test]
fn an_animated_letter_is_charged_for_each_place() {
    let mut rasterizer = letter_a_of_60_ems_without_advance();
    let mut drawn = |letters: usize| {
        let text = TextRasterRequest {
            content_version: letters as u64,
            ..request(&"A".repeat(letters), 32.0)
        };
        let states = identity_states(&rasterizer, &text);
        rasterizer.rasterize_animated(&text, &states).map(drop)
    };
    assert_eq!(drawn(8), Ok(()));
    assert!(matches!(
        drawn(1_000),
        Err(TextRasterError::TooManySteps { .. })
    ));
}
