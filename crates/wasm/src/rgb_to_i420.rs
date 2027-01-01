//! Converts the pictures of a browser whose encoder gives RGB other colors than the file says.

#[cfg(target_arch = "wasm32")]
use crate::web::invalid_input;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

const KR: f64 = 0.2126;
const KB: f64 = 0.0722;
const LUMA_BITS: usize = 15;
const CHROMA_BITS: usize = 16;

/// Writes the limited-range BT.709 I420 picture of `pixels` to `planes`. A pixel has four bytes: red,
/// green, blue and one unused, or blue first with `blue_first`. Chroma is the mean of its four
/// pixels, as browsers place it; the blue difference is multiplied by `blue_gain`, the red one by
/// `red_gain`.
///
/// # Errors
/// Rejects an odd or empty size, and numbers of bytes that are not those of the size.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(js_name = rgbToI420)]
pub fn rgb_to_i420(
    pixels: &[u8],
    planes: &mut [u8],
    blue_first: bool,
    width: usize,
    height: usize,
    blue_gain: f64,
    red_gain: f64,
) -> Result<(), JsValue> {
    convert(
        pixels,
        planes,
        blue_first,
        [width, height],
        [blue_gain, red_gain],
    )
    .ok_or_else(|| invalid_input(format!("no {width}x{height} picture to convert")))
}

fn convert(
    pixels: &[u8],
    planes: &mut [u8],
    blue_first: bool,
    [width, height]: [usize; 2],
    [blue_gain, red_gain]: [f64; 2],
) -> Option<()> {
    let size = width.checked_mul(height)?;
    let even = size > 0 && width.is_multiple_of(2) && height.is_multiple_of(2);
    if !even || size.checked_mul(4) != Some(pixels.len()) || planes.len() != size + size / 2 {
        return None;
    }
    let (luma, chroma) = planes.split_at_mut(size);
    let (blue, red) = chroma.split_at_mut(size / 4);

    let weights = luma_weights(blue_first);
    let pixels = pixels.as_chunks::<4>().0;
    for (pixel, code) in pixels.iter().zip(luma) {
        *code = code_of(outer_and_green(*pixel), weights, 16, LUMA_BITS);
    }

    let [blue_weights, red_weights] = chroma_weights(blue_first, blue_gain, red_gain);
    let rows = pixels
        .chunks_exact(2 * width)
        .map(|rows| rows.split_at(width));
    for (((upper, lower), blue), red) in rows
        .zip(blue.chunks_exact_mut(width / 2))
        .zip(red.chunks_exact_mut(width / 2))
    {
        let pairs = upper
            .as_chunks::<2>()
            .0
            .iter()
            .zip(lower.as_chunks::<2>().0);
        for (((upper, lower), blue), red) in pairs.zip(blue).zip(red) {
            let sums = sum_of_four(*upper, *lower);
            *blue = code_of(sums, blue_weights, 128, CHROMA_BITS);
            *red = code_of(sums, red_weights, 128, CHROMA_BITS);
        }
    }
    Some(())
}

#[inline]
fn outer_and_green(pixel: [u8; 4]) -> [u32; 2] {
    let pixel = u32::from_le_bytes(pixel);
    [pixel & 0x00ff_00ff, pixel >> 8 & 0xff]
}

#[inline]
fn sum_of_four(upper: [[u8; 4]; 2], lower: [[u8; 4]; 2]) -> [u32; 2] {
    let [a, b, c, d] = [upper[0], upper[1], lower[0], lower[1]].map(outer_and_green);
    [0, 1].map(|half| {
        a[half]
            .wrapping_add(b[half])
            .wrapping_add(c[half])
            .wrapping_add(d[half])
    })
}

#[inline]
fn code_of([outer, green]: [u32; 2], weights: [i32; 3], zero: i32, bits: usize) -> u8 {
    let [first, second, third] = [outer & 0xffff, green, outer >> 16].map(u32::cast_signed);
    let sum = first
        .wrapping_mul(weights[0])
        .wrapping_add(second.wrapping_mul(weights[1]))
        .wrapping_add(third.wrapping_mul(weights[2]))
        .wrapping_add((zero << bits) + (1 << (bits - 1)));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the gains leave every code within 8 bits"
    )]
    let code = (sum >> bits) as u8;
    code
}

fn luma_weights(blue_first: bool) -> [i32; 3] {
    let scale = 219.0 / 255.0 * f64::from(1 << LUMA_BITS);
    in_order(
        [KR, 1.0 - KR - KB, KB].map(|share| fixed(share * scale)),
        blue_first,
    )
}

fn chroma_weights(blue_first: bool, blue_gain: f64, red_gain: f64) -> [[i32; 3]; 2] {
    let scale = 224.0 / 255.0 / 2.0 / 4.0 * f64::from(1 << CHROMA_BITS);
    let blue = scale * blue_gain / (1.0 - KB);
    let red = scale * red_gain / (1.0 - KR);
    let blue_of = [fixed(-KR * blue), fixed((1.0 - KB) * blue)];
    let red_of = [fixed((1.0 - KR) * red), fixed(-KB * red)];
    [blue_of, red_of]
        .map(|[of_red, of_blue]| in_order([of_red, -of_red - of_blue, of_blue], blue_first))
}

fn in_order([red, green, blue]: [i32; 3], blue_first: bool) -> [i32; 3] {
    if blue_first {
        [blue, green, red]
    } else {
        [red, green, blue]
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a weight is far below 2^31"
)]
fn fixed(weight: f64) -> i32 {
    weight.round() as i32
}

#[cfg(test)]
mod tests {
    fn convert(
        pixels: &[u8],
        blue_first: bool,
        size: [usize; 2],
        gains: [f64; 2],
    ) -> Option<Vec<u8>> {
        let mut planes = vec![0; size[0] * size[1] * 3 / 2];
        super::convert(pixels, &mut planes, blue_first, size, gains).map(|()| planes)
    }

    fn codes([red, green, blue]: [f64; 3]) -> [f64; 3] {
        let luma = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
        [
            16.0 + 219.0 / 255.0 * luma,
            128.0 + 224.0 / 255.0 * (blue - luma) / 1.8556,
            128.0 + 224.0 / 255.0 * (red - luma) / 1.5748,
        ]
    }

    fn near(code: u8, wanted: f64) -> bool {
        (f64::from(code) - wanted).abs() <= 1.0
    }

    #[test]
    fn grays_and_full_colors_become_the_codes_of_the_export_shader() {
        let grays = [0, 1, 64, 128, 200, 255].map(|value| [value; 3]);
        let colors = [1, 2, 3, 4, 5, 6].map(|bits: u8| [0, 1, 2].map(|at| (bits >> at & 1) * 255));
        for [red, green, blue] in grays.into_iter().chain(colors) {
            let wanted = codes([red, green, blue].map(f64::from));
            for (pixel, blue_first) in [
                ([red, green, blue, 7], false),
                ([blue, green, red, 7], true),
            ] {
                let planes =
                    convert(&pixel.repeat(16), blue_first, [4, 4], [1.0; 2]).expect("even");
                assert_eq!(planes.len(), 24);
                for (at, code) in planes.iter().enumerate() {
                    let plane = at.saturating_sub(12) / 4;
                    assert!(
                        near(*code, wanted[plane]),
                        "{pixel:?}, plane {plane}: {code}, not {wanted:?}"
                    );
                }
            }
        }
        let white = convert(&[255; 16], false, [2, 2], [1.0; 2]).expect("even");
        assert_eq!(white, [235, 235, 235, 235, 128, 128]);
    }

    #[test]
    fn chroma_is_the_mean_of_its_four_pixels_times_its_gain() {
        let (red, blue) = ([255, 0, 0, 255], [0, 0, 255, 255]);
        let pixels = [red, blue, blue, blue, blue, blue, blue, blue].concat();
        for (gain, blue_gain) in [(1.0, 1.0), (1.05, 1.05)] {
            let planes = convert(&pixels, false, [4, 2], [blue_gain, 1.0]).expect("even");
            let [_, mixed_u, mixed_v] = codes([63.75, 0.0, 191.25]);
            let [_, blue_u, blue_v] = codes([0.0, 0.0, 255.0]);
            let gained = |code: f64| 128.0 + (code - 128.0) * gain;
            let wanted = [gained(mixed_u), gained(blue_u).min(255.0), mixed_v, blue_v];
            for (code, wanted) in planes[8..].iter().zip(wanted) {
                assert!(near(*code, wanted), "{planes:?}: {code}, not {wanted}");
            }
        }
    }

    #[test]
    fn a_size_that_is_odd_or_not_that_of_the_bytes_is_refused() {
        assert_eq!(convert(&[0; 24], false, [3, 2], [1.0; 2]), None);
        assert_eq!(convert(&[0; 24], false, [2, 3], [1.0; 2]), None);
        assert_eq!(convert(&[0; 12], false, [2, 2], [1.0; 2]), None);
        assert_eq!(convert(&[], false, [0, 0], [1.0; 2]), None);
        for planes in [5, 7] {
            let planes = &mut vec![0; planes];
            let converted = super::convert(&[0; 16], planes, false, [2, 2], [1.0; 2]);
            assert_eq!(converted, None);
        }
    }
}
