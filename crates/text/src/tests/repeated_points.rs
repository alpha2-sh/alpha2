use super::super::*;
use super::built_fonts::{contour, glyf_font, registered};
use super::painted_layers::next_request;

fn square_with_a_corner_repeated(count: usize) -> TextRasterizer {
    let mut points = vec![(100, 100)];
    points.extend(vec![(0, 0); count - 1]);
    points.extend([(0, 500), (500, 0), (0, -500)]);
    registered(glyf_font(&[vec![], contour(&points)], 800, Vec::new()))
}

#[test]
fn emboldening_repeated_points_is_linear() {
    alpha2_scaling_support::assert_linear(
        "emboldening an outline of equal points",
        250,
        square_with_a_corner_repeated,
        |rasterizer| {
            let request = TextRasterRequest {
                embolden: 0.01,
                ..next_request("A", 40.0)
            };
            drop(rasterizer.rasterize(&request).expect("draws"));
        },
    );
}

#[test]
fn drawing_repeated_points_is_linear() {
    alpha2_scaling_support::assert_linear(
        "drawing an outline of equal points",
        250,
        square_with_a_corner_repeated,
        |rasterizer| {
            drop(
                rasterizer
                    .rasterize(&next_request("A", 40.0))
                    .expect("draws"),
            );
        },
    );
}
