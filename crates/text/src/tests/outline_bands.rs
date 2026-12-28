#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "values of small test planes"
)]

use super::fixture;
use super::painted_layers::next_request;
use crate::distance::bands;

fn band(coverage: &[u8], width: usize, radius: f32) -> Vec<u8> {
    let width = u32::try_from(width).expect("small");
    bands(coverage, width, &[radius]).remove(0)
}

fn beyond(row: &[u8]) -> f32 {
    row.iter().map(|&value| f32::from(value) / 255.0).sum()
}

fn edge(columns_of_ink: &[u8], width: usize) -> Vec<u8> {
    let mut row = columns_of_ink.to_vec();
    row.resize(width, 0);
    row.repeat(9)
}

#[test]
fn a_straight_edge_gets_a_band_of_exactly_the_asked_width() {
    for radius in [0.3, 1.0, 2.5, 30.5, 200.0] {
        let band = band(&edge(&[255; 6], 220), 220, radius);
        let wide = beyond(&band[4 * 220 + 6..5 * 220]);
        assert!((wide - radius).abs() < 0.005, "{wide} for {radius}");
    }
}

#[test]
fn a_half_covered_edge_moves_the_band_by_half_a_pixel() {
    let ink = [255, 255, 255, 255, 255, 128];
    for radius in [1.0, 2.5, 30.5] {
        let band = band(&edge(&ink, 60), 60, radius);
        let wide = beyond(&band[4 * 60 + 5..5 * 60]);
        assert!((wide - radius - 0.5).abs() < 0.03, "{wide} for {radius}");
    }
}

#[test]
fn a_wide_band_holds_the_narrower_ones() {
    let mut random = Random(7);
    let ink = random.plane(61 * 47, 5);
    let drawn = bands(&ink, 61, &[0.4, 2.0, 9.5]);
    for (narrow, wide) in std::iter::once(&ink).chain(&drawn).zip(&drawn) {
        assert!(narrow.iter().zip(wide).all(|(narrow, wide)| wide >= narrow));
    }
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    fn plane(&mut self, pixels: usize, percent_of_ink: u32) -> Vec<u8> {
        (0..pixels)
            .map(|_| {
                if self.next() % 100 < percent_of_ink {
                    u8::try_from(self.next() % 256).expect("a byte")
                } else {
                    0
                }
            })
            .collect()
    }
}

fn nearest_ink(coverage: &[u8], width: usize, radius: f32, at: usize) -> f32 {
    let radius = f64::from(radius);
    let [x, y] = [at % width, at / width];
    let edge = coverage
        .iter()
        .enumerate()
        .filter(|&(_, &value)| value > 0)
        .map(|(to, &value)| {
            let missing = 1.0 - f64::from(value) / 255.0;
            if to == at {
                return missing;
            }
            let square = x.abs_diff(to % width).pow(2) + y.abs_diff(to / width).pow(2);
            let square = f64::from(u32::try_from(square).expect("small"));
            (square + missing * (2.0 * radius + 1.0 - missing).max(missing)).sqrt()
        })
        .fold(f64::INFINITY, f64::min);
    ((radius + 1.0 - edge).clamp(0.0, 1.0) * 255.0) as f32
}

#[test]
fn a_band_ends_at_its_radius_from_the_nearest_ink() {
    let mut random = Random(0x2545_f491);
    for (width, height) in [(1, 1), (7, 3), (40, 23), (31, 45)] {
        for percent in [0, 1, 3, 40, 100] {
            let coverage = random.plane(width * height, percent);
            for radius in [0.01, 0.3, 1.0, 1.49, 3.7, 11.2, 64.0] {
                let drawn = band(&coverage, width, radius);
                for (at, &value) in drawn.iter().enumerate() {
                    let expected = nearest_ink(&coverage, width, radius, at);
                    assert!(
                        (f32::from(value) - expected).abs() <= 1.0,
                        "{value} for {expected} at {at} of {width}x{height}, {percent}% {radius}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_band_of_a_plane_is_the_highest_of_its_parts() {
    let (width, height) = (90, 41);
    let whole = Random(11).plane(width * height, 4);
    let part = |odd: usize| {
        let of_cells = |(at, &value): (usize, &u8)| {
            let cell = at % width / 7 + at / width / 5;
            if cell % 2 == odd { value } else { 0 }
        };
        whole.iter().enumerate().map(of_cells).collect::<Vec<_>>()
    };
    for radius in [0.4, 2.0, 9.3, 30.0] {
        let [even, odd] = [0, 1].map(|odd| band(&part(odd), width, radius));
        let highest = even.iter().zip(odd).map(|(&a, b)| a.max(b));
        assert_eq!(band(&whole, width, radius), highest.collect::<Vec<_>>());
    }
}

const FINE: usize = 8;

fn dilated(set: &[bool], width: usize, radius: usize) -> Vec<bool> {
    let height = set.len() / width;
    let reach = (0..=radius)
        .map(|down| (radius * radius - down * down).isqrt())
        .collect::<Vec<_>>();
    let mut out = vec![false; set.len()];
    for y in 0..height {
        for x in (0..width).filter(|x| set[y * width + x]) {
            let inside = x > 0 && x + 1 < width && set[y * width + x - 1] && set[y * width + x + 1];
            for (down, &across) in reach.iter().enumerate() {
                let columns = if inside {
                    x..x + 1
                } else {
                    x.saturating_sub(across)..(x + across + 1).min(width)
                };
                for row in [y.checked_sub(down), Some(y + down)].into_iter().flatten() {
                    if row < height {
                        out[row * width..][columns.clone()].fill(true);
                    }
                }
            }
        }
    }
    out
}

fn averaged(fine: &[bool], width: usize) -> Vec<u8> {
    let (coarse, rows) = (width / FINE, fine.len() / width / FINE);
    (0..coarse * rows)
        .map(|at| {
            let [x, y] = [at % coarse * FINE, at / coarse * FINE];
            let held = (y..y + FINE)
                .flat_map(|y| &fine[y * width + x..][..FINE])
                .filter(|&&set| set)
                .count();
            u8::try_from(held * 255 / (FINE * FINE)).expect("a byte")
        })
        .collect()
}

#[test]
fn the_band_is_close_to_a_supersampled_dilation() {
    let mut rasterizer = fixture();
    for (size, radius) in [
        (14.0, 0.625),
        (14.0, 2.0),
        (24.0, 1.875),
        (40.0, 3.25),
        (60.0, 15.0),
    ] {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "whole"
        )]
        let fine_radius = (radius * FINE as f32) as usize;
        let large = rasterizer
            .rasterize(&next_request("Ag", size * FINE as f32))
            .expect("draws");
        let texture = &large.descriptor.texture;
        let (columns, rows) = (texture.width as usize, texture.height as usize);
        let around = fine_radius + 2 * FINE;
        let [width, height] =
            [columns, rows].map(|side| (side + 2 * around).next_multiple_of(FINE));
        let mut fine = vec![false; width * height];
        for (at, pixel) in large.pixels.rgba8.as_chunks::<4>().0.iter().enumerate() {
            fine[(at / columns + around) * width + at % columns + around] = pixel[3] >= 128;
        }
        let expected = averaged(&dilated(&fine, width, fine_radius), width);
        let drawn = band(&averaged(&fine, width), width / FINE, radius);
        let rim = drawn
            .iter()
            .zip(&expected)
            .filter(|&(&a, &b)| [a, b].iter().any(|value| (1..255).contains(value)))
            .map(|(&drawn, &expected)| f32::from(drawn) - f32::from(expected))
            .collect::<Vec<_>>();
        let mean = |total: f32| total / rim.len() as f32;
        let error = mean(rim.iter().map(|off| off.abs()).sum());
        let bias = mean(rim.iter().sum());
        assert!(
            error < 32.0 && bias.abs() < 24.0,
            "{size} px, {radius}: {error} {bias}"
        );
    }
}

#[test]
fn a_wide_outline_costs_what_a_thin_one_does() {
    let (thin, wide) = (4, 400);
    let ink = Random(3).plane(600 * 600, 1);
    alpha2_scaling_support::assert_growth_below(
        "a band as it widens",
        wide / alpha2_scaling_support::GROWTH,
        2,
        |size| if size == wide { 400.0 } else { thin as f32 },
        |radius| drop(std::hint::black_box(band(&ink, 600, *radius))),
    );
}
