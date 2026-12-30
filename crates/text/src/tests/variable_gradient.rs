use super::super::*;
use super::built_fonts::{contour, glyf_font, long, registered, words};
use super::painted_layers::next_request;

fn f2dot14(value: f32) -> u16 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "at most 1"
    )]
    let bits = (value * 16_384.0) as u16;
    bits
}

fn square_red_then_blue_from_a_fifth_at_400_to_four_fifths_at_700(stops_vary: bool) -> Vec<u8> {
    const NONE: u32 = u32::MAX;
    let (stop_index, point_index) = if stops_vary { (0, NONE) } else { (NONE, 0) };
    let (delta_of_what_moves, delta_of_each_field) = if stops_vary {
        (f2dot14(0.6), vec![0, 1])
    } else {
        (600, vec![0, 1, 0, 1, 0, 1])
    };
    let line = |color| {
        [
            words(&[f2dot14(0.2), color, f2dot14(1.0)]),
            stop_index.to_be_bytes().to_vec(),
        ]
        .concat()
    };
    let color_line = [vec![0], words(&[2]), line(0), line(1)].concat();
    let gradient = [
        vec![5, 0, 0, 20],
        words(&[0, 0, 1000, 0, 0, 1000]),
        point_index.to_be_bytes().to_vec(),
        color_line,
    ]
    .concat();
    let paint = [vec![10, 0, 0, 6], words(&[2]), gradient].concat();
    let glyphs = [long(1).to_vec(), words(&[1]), long(10).to_vec(), paint].concat();
    let count = u16::try_from(delta_of_each_field.len()).expect("fits");
    let index_map = [vec![0, 3], words(&[count]), delta_of_each_field].concat();
    let store_with_one_region_from_the_default_to_the_end = [
        words(&[1]),
        long(12).to_vec(),
        words(&[1]),
        long(22).to_vec(),
        words(&[1, 1, 0, f2dot14(1.0), f2dot14(1.0)]),
        words(&[2, 1, 1, 0, delta_of_what_moves, 0]),
    ]
    .concat();
    let map_at = 34 + glyphs.len();
    let colr = [
        words(&[1, 0, 0, 0, 0, 0, 0]),
        long(34).to_vec(),
        long(0).to_vec(),
        long(0).to_vec(),
        long(map_at).to_vec(),
        long(map_at + index_map.len()).to_vec(),
        glyphs,
        index_map,
        store_with_one_region_from_the_default_to_the_end,
    ]
    .concat();
    let cpal = [
        words(&[0, 2, 1, 2, 0, 14, 0]),
        vec![0, 0, 255, 255, 255, 0, 0, 255],
    ]
    .concat();
    let fvar = [
        words(&[1, 0, 16, 2, 1, 20, 0, 8]),
        b"wght".to_vec(),
        words(&[400, 0, 400, 0, 700, 0, 0, 256]),
    ]
    .concat();
    let square = |side| contour(&[(0, 0), (0, side), (side, 0), (0, -side)]);
    glyf_font(
        &[vec![], square(1), square(1000)],
        800,
        vec![(*b"COLR", colr), (*b"CPAL", cpal), (*b"fvar", fvar)],
    )
}

fn share_of_red(rasterizer: &mut TextRasterizer, weight: u16) -> f64 {
    let request = TextRasterRequest {
        font_weight: weight,
        ..next_request("A", 100.0)
    };
    let raster = rasterizer.rasterize(&request).expect("draws");
    let picture = &raster.pixels.texture;
    let width = picture.width as usize * 4;
    let row = &raster.pixels.rgba8[picture.height as usize / 2 * width..][..width];
    let count = |channel: usize| row.chunks(4).filter(|pixel| pixel[channel] > 200).count();
    let (red, blue) = (count(0), count(2));
    assert!(red + blue > 90, "{red} red, {blue} blue");
    #[expect(clippy::cast_precision_loss, reason = "a row of about 100 pixels")]
    let share = red as f64 / (red + blue) as f64;
    share
}

#[test]
fn a_variable_gradient_moves_with_the_weight() {
    for (what, stops_vary) in [
        ("control: its points vary", false),
        ("its stops vary", true),
    ] {
        let mut rasterizer =
            registered(square_red_then_blue_from_a_fifth_at_400_to_four_fifths_at_700(stops_vary));
        let at = [400, 700].map(|weight| share_of_red(&mut rasterizer, weight));
        assert!(
            (at[0] - 0.2).abs() < 0.03 && (at[1] - 0.8).abs() < 0.03,
            "{what}: {at:.2?}"
        );
    }
}
