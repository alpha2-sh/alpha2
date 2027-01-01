use super::super::*;
use super::built_fonts::{contour, glyf_font, registered, words};
use super::request;

fn square(side: i16) -> Vec<u8> {
    contour(&[(0, 0), (0, side), (side, 0), (0, -side)])
}

fn letter_a_of_a_square_and_small_layers(layers: usize, side: i16, small: i16) -> Vec<u8> {
    let records = [[3, 0].as_slice(), &[2, 0].repeat(layers)].concat();
    let count = u16::try_from(layers + 1).expect("few layers");
    let colr = words(
        &[
            &[0, 1, 0, 14, 0, 20, count, 1, 0, count],
            records.as_slice(),
        ]
        .concat(),
    );
    let cpal = [words(&[0, 1, 1, 1, 0, 14, 0]), vec![40, 40, 220, 255]].concat();
    glyf_font(
        &[vec![], square(1), square(small), square(side)],
        800,
        vec![(*b"COLR", colr), (*b"CPAL", cpal)],
    )
}

pub(super) fn next_request(text: &str, size: f32) -> TextRasterRequest {
    use std::sync::atomic::{AtomicU64, Ordering};
    static VERSIONS: AtomicU64 = AtomicU64::new(1);
    TextRasterRequest {
        content_version: VERSIONS.fetch_add(1, Ordering::Relaxed),
        ..request(text, size)
    }
}

#[test]
fn small_painted_layers_cost_their_own_area() {
    alpha2_scaling_support::assert_growth_below(
        "2,000 small layers in a larger glyph",
        2_000_000,
        5,
        |area| {
            let side = area.isqrt();
            registered(letter_a_of_a_square_and_small_layers(
                2_000,
                i16::try_from(side).expect("fits"),
                60,
            ))
        },
        |rasterizer| drop(rasterizer.rasterize(&next_request("A", 100.0))),
    );
}

#[test]
fn letters_of_many_large_layers_are_refused_and_of_small_ones_drawn() {
    let letters = next_request("AAAAAAAA", 432.0);
    assert!(matches!(
        registered(letter_a_of_a_square_and_small_layers(2_000, 5_000, 5_000)).rasterize(&letters),
        Err(TextRasterError::TooManySteps { .. })
    ));
    assert!(
        registered(letter_a_of_a_square_and_small_layers(2_000, 5_000, 60))
            .rasterize(&letters)
            .is_ok()
    );
}
