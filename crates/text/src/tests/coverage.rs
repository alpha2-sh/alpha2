use ab_glyph_rasterizer::{Rasterizer, point};

use crate::coverage::{CoverageRaster, Window};

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(0xb5ad_4ece);
        self.0 >> 33
    }

    #[expect(clippy::cast_precision_loss, reason = "sizes below 2^12")]
    fn between_and_often_whole(&mut self, low: usize, high: usize) -> f32 {
        let value = low as f32 + (high - low) as f32 * (self.next() % 4097) as f32 / 4096.0;
        if self.next().is_multiple_of(4) {
            value.round()
        } else {
            value
        }
    }
}

fn pixels(read: impl FnOnce(&mut dyn FnMut(usize, f32))) -> Vec<(usize, u32)> {
    let mut held = Vec::new();
    read(&mut |index, value| held.push((index, value.to_bits())));
    held
}

#[test]
fn coverage_is_that_of_the_reference_and_a_window_holds_the_same() {
    let mut random = Random(7);
    for _ in 0..4_000 {
        let side = |random: &mut Random| usize::try_from(random.next() % 40 + 1).expect("fits");
        let (width, height) = (side(&mut random), side(&mut random));
        let mut raster = CoverageRaster::new(width, height);
        for _ in 0..3 {
            let range = |random: &mut Random, size: usize| {
                let (from, to) = (side(random) % size, side(random) % size + 1);
                (from.min(to - 1), to.max(from + 1))
            };
            let ((left, right), (top, bottom)) =
                (range(&mut random, width), range(&mut random, height));
            let window = Window {
                left,
                top,
                right,
                bottom,
            };
            let mut place = || {
                [
                    random.between_and_often_whole(left, right),
                    random.between_and_often_whole(top, bottom),
                ]
            };
            let start = place();
            let mut pen = start;
            let mut reference = Rasterizer::new(width, height);
            let mut whole = CoverageRaster::new(width, height);
            let at = |[x, y]: [f32; 2]| point(x, y);
            for kind in [0, 1, 2, 1, 0, 2, 3] {
                let (first, second, mut to) = (place(), place(), place());
                match kind {
                    0 => {
                        reference.draw_line(at(pen), at(to));
                        for raster in [&mut raster, &mut whole] {
                            raster.line(pen, to);
                        }
                    }
                    1 => {
                        reference.draw_quad(at(pen), at(first), at(to));
                        for raster in [&mut raster, &mut whole] {
                            raster.quad(pen, first, to);
                        }
                    }
                    2 => {
                        reference.draw_cubic(at(pen), at(first), at(second), at(to));
                        for raster in [&mut raster, &mut whole] {
                            raster.cubic([pen, first, second, to]);
                        }
                    }
                    _ => {
                        to = start;
                        reference.draw_line(at(pen), at(to));
                        for raster in [&mut raster, &mut whole] {
                            raster.line(pen, to);
                        }
                    }
                }
                pen = to;
            }
            let expected = pixels(|pixel| reference.for_each_pixel(pixel));
            assert_eq!(pixels(|pixel| whole.read(pixel)), expected);
            let inside = expected
                .into_iter()
                .filter(|(index, _)| {
                    (left..right).contains(&(index % width))
                        && (top..bottom).contains(&(index / width))
                })
                .collect::<Vec<_>>();
            assert_eq!(pixels(|pixel| raster.drain(window, pixel)), inside);
        }
    }
}
