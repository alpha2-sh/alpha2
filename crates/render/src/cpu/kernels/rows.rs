use std::any::Any;

use super::{KernelContext, shade_row};
use crate::RenderSize;
use crate::cpu::image::CpuImage;
use crate::cpu::instructions::Loop;

const WINDOW_BYTES: usize = 4 << 20;

#[derive(Default)]
pub(crate) struct KernelScratch {
    pub(super) constants: Constants,
    pub(super) rows: RowWindow,
    pub(super) to_rows: RowWindow,
    pub(super) line: Vec<[f32; 4]>,
}

#[derive(Default)]
pub(super) struct Constants(Option<Box<dyn Any + Send>>);

impl Constants {
    pub(super) fn get<T: Any + Send>(&mut self, make: impl FnOnce() -> T) -> &T {
        self.0
            .get_or_insert_with(|| Box::new(make()))
            .downcast_ref()
            .expect("a pass keeps one kind of constants")
    }
}

#[derive(Default)]
pub(super) struct RowWindow {
    first: i64,
    width: usize,
    held: Vec<Option<u32>>,
    texels: Vec<[f32; 4]>,
    transparent: Vec<[f32; 4]>,
    #[cfg(test)]
    decoded: usize,
}

impl RowWindow {
    pub(super) fn fit(&mut self, image: &CpuImage, first: i64, width: usize, rows: u64) {
        let rows = rows.min(image.size().height.into());
        let most = WINDOW_BYTES / (width.max(1) * size_of::<[f32; 4]>());
        let capacity = usize::try_from(rows).map_or(most, |rows| rows.min(most));
        self.fit_exactly(first, width, capacity.max(2));
    }

    fn fit_exactly(&mut self, first: i64, width: usize, capacity: usize) {
        if (self.first, self.width, self.held.len()) == (first, width, capacity) {
            return;
        }
        (self.first, self.width) = (first, width);
        self.held.clear();
        self.held.resize(capacity, None);
        self.texels.resize(capacity * width, [0.0; 4]);
        self.transparent.clear();
        self.transparent.resize(width, [0.0; 4]);
    }

    pub(super) fn row(&mut self, image: &CpuImage, y: i64) -> Option<&[[f32; 4]]> {
        let slot = self.hold(image, y)?;
        Some(self.slot(Some(slot)))
    }

    pub(super) fn pair(&mut self, image: &CpuImage, y: i64) -> Option<[&[[f32; 4]]; 2]> {
        let slots = [self.hold(image, y), self.hold(image, y + 1)];
        (slots != [None; 2]).then(|| slots.map(|slot| self.slot(slot)))
    }

    fn slot(&self, slot: Option<usize>) -> &[[f32; 4]] {
        slot.map_or(&self.transparent, |slot| {
            &self.texels[slot * self.width..][..self.width]
        })
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn hold(&mut self, image: &CpuImage, y: i64) -> Option<usize> {
        let y = y.clamp(0, i64::from(image.size().height) - 1) as u32;
        if y < image.bounds().y || y >= image.bounds().bottom() {
            return None;
        }
        let slot = y as usize % self.held.len();
        if self.held[slot] != Some(y) {
            let texels = &mut self.texels[slot * self.width..][..self.width];
            image.decode_row_repeated(y, self.first, texels);
            self.held[slot] = Some(y);
            #[cfg(test)]
            {
                self.decoded += 1;
            }
        }
        Some(slot)
    }
}

#[allow(clippy::cast_possible_truncation)]
pub(super) fn texel_offset(offset: f64, extent: u32) -> (i64, f32) {
    let limit = i64::from(extent) + 1;
    let whole = offset.floor();
    ((whole as i64).clamp(-limit, limit), (offset - whole) as f32)
}

pub(super) struct FixedTaps {
    offsets: Vec<[f32; 2]>,
    placed: Option<PlacedTaps>,
    input: usize,
}

struct PlacedTaps {
    taps: Vec<PlacedTap>,
    columns: [i64; 2],
    rows: u64,
}

#[derive(Copy, Clone)]
struct PlacedTap {
    column: i64,
    row: i64,
    across: f32,
    down: f32,
}

impl PlacedTaps {
    fn new(size: RenderSize, offsets: &[[f32; 2]]) -> Self {
        let taps = offsets
            .iter()
            .map(|&[x, y]| {
                let along = |offset: f32, extent: u32| {
                    texel_offset(f64::from(offset) * f64::from(extent), extent)
                };
                let ((column, across), (row, down)) = (along(x, size.width), along(y, size.height));
                PlacedTap {
                    column,
                    row,
                    across,
                    down,
                }
            })
            .collect::<Vec<_>>();
        Self::of(taps)
    }

    fn of(taps: Vec<PlacedTap>) -> Self {
        let range = |of: fn(&PlacedTap) -> i64| {
            let least = taps.iter().map(of).min().unwrap_or(0);
            [least, taps.iter().map(of).max().unwrap_or(0)]
        };
        let [top, bottom] = range(|tap| tap.row);
        Self {
            columns: range(|tap| tap.column),
            rows: top.abs_diff(bottom) + 2,
            taps,
        }
    }
}

impl FixedTaps {
    pub(super) fn new(context: &KernelContext<'_>, offsets: Vec<[f32; 2]>) -> Self {
        Self::of(context, offsets, 0)
    }

    fn of(context: &KernelContext<'_>, offsets: Vec<[f32; 2]>, input: usize) -> Self {
        let image = [context.source_a, context.source_b][input];
        let place = image.size() == context.size;
        #[cfg(test)]
        let place = place && !SAMPLE_TAPS.get();
        Self {
            placed: place.then(|| PlacedTaps::new(context.size, &offsets)),
            offsets,
            input,
        }
    }

    pub(super) fn whole_texels(
        context: &KernelContext<'_>,
        steps: &[[f32; 2]],
        input: usize,
    ) -> Self {
        let [width, height] = context.resolution();
        let mut taps = Self::of(
            context,
            steps.iter().map(|[x, y]| [x / width, y / height]).collect(),
            input,
        );
        if let Some(placed) = &mut taps.placed {
            *placed = PlacedTaps::of(
                steps
                    .iter()
                    .map(|&[x, y]| {
                        let ((column, across), (row, down)) = (
                            texel_offset(x.into(), context.size.width),
                            texel_offset(y.into(), context.size.height),
                        );
                        PlacedTap {
                            column,
                            row,
                            across,
                            down,
                        }
                    })
                    .collect(),
            );
        }
        taps
    }

    pub(super) fn each(
        &self,
        context: &KernelContext<'_>,
        rows: &mut RowWindow,
        samples: &mut [[f32; 4]],
        y: u32,
        x0: u32,
        mut put: impl FnMut(usize, &[[f32; 4]]),
    ) {
        let Some(placed) = &self.placed else {
            for (index, offset) in self.offsets.iter().enumerate() {
                shade_row(context, y, x0, samples, |_, uv| {
                    let uv = [uv[0] + offset[0], uv[1] + offset[1]];
                    context.texels[self.input].sample(uv[0], uv[1])
                });
                put(index, samples);
            }
            return;
        };
        let image = [context.source_a, context.source_b][self.input];
        let [left, right] = placed.columns;
        #[allow(clippy::cast_possible_truncation)]
        let width = samples.len() + left.abs_diff(right) as usize + 1;
        rows.fit(image, i64::from(x0) + left, width, placed.rows);
        for (index, tap) in placed.taps.iter().enumerate() {
            if tap.across == 0.0 && tap.down == 0.0 {
                let row = rows.row(image, i64::from(y) + tap.row);
                #[allow(clippy::cast_possible_truncation)]
                let first = left.abs_diff(tap.column) as usize;
                if let Some(row) = row {
                    put(index, &row[first..first + samples.len()]);
                } else {
                    samples.fill([0.0; 4]);
                    put(index, samples);
                }
                continue;
            }
            match rows.pair(image, i64::from(y) + tap.row) {
                Some(pair) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let first = left.abs_diff(tap.column) as usize;
                    let pair = pair.map(|row| &row[first..=first + samples.len()]);
                    context.instructions.run(BlendTexels {
                        rows: pair,
                        across: tap.across,
                        down: tap.down,
                        out: samples,
                    });
                }
                None => samples.fill([0.0; 4]),
            }
            put(index, samples);
        }
    }
}

struct BlendTexels<'a> {
    rows: [&'a [[f32; 4]]; 2],
    across: f32,
    down: f32,
    out: &'a mut [[f32; 4]],
}

impl Loop for BlendTexels<'_> {
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn run(self) {
        let Self {
            rows, across, down, ..
        } = self;
        let count = self.out.len();
        let [[top, top_next], [bottom, bottom_next]] =
            rows.map(|row| [&row[..count], &row[1..=count]].map(<[[f32; 4]]>::as_flattened));
        let texels = top.iter().zip(top_next).zip(bottom.iter().zip(bottom_next));
        let out = self.out.as_flattened_mut().iter_mut();
        for (out, ((top, top_next), (bottom, bottom_next))) in out.zip(texels) {
            let above = top + (top_next - top) * across;
            let below = bottom + (bottom_next - bottom) * across;
            *out = above + (below - above) * down;
        }
    }
}

pub(super) struct AddWeighted<'a> {
    pub(super) sums: &'a mut [[f32; 4]],
    pub(super) texels: &'a [[f32; 4]],
    pub(super) weight: f32,
}

impl Loop for AddWeighted<'_> {
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn run(self) {
        let sums = self.sums.as_flattened_mut().iter_mut();
        for (sum, texel) in sums.zip(self.texels.as_flattened()) {
            *sum += texel * self.weight;
        }
    }
}

pub(super) struct AddBetween<'a> {
    pub(super) sums: &'a mut [[f32; 4]],
    pub(super) texels: [&'a [[f32; 4]]; 2],
    pub(super) between: f32,
    pub(super) weight: f32,
}

impl Loop for AddBetween<'_> {
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn run(self) {
        let [first, second] = self.texels.map(<[[f32; 4]]>::as_flattened);
        let sums = self.sums.as_flattened_mut().iter_mut();
        for (sum, (first, second)) in sums.zip(first.iter().zip(second)) {
            *sum += (first + (second - first) * self.between) * self.weight;
        }
    }
}

pub(super) struct Divide<'a> {
    pub(super) values: &'a mut [[f32; 4]],
    pub(super) by: f32,
}

impl Loop for Divide<'_> {
    #[inline(always)]
    #[allow(clippy::inline_always)]
    fn run(self) {
        for value in self.values.as_flattened_mut() {
            *value /= self.by;
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static SAMPLE_TAPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::{AddBetween, AddWeighted, BlendTexels, Divide, RowWindow};
    use crate::RenderSize;
    use crate::cpu::half::StoreRow;
    use crate::cpu::image::{CpuImage, PixelBox, Pixels};
    use crate::cpu::instructions::Instructions;

    const WIDTH: u32 = 23;
    const HEIGHT: u32 = 17;

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn pictures() -> Vec<CpuImage> {
        let size = RenderSize::new(WIDTH, HEIGHT).expect("size");
        let boxes = [(0, 0, WIDTH, HEIGHT), (4, 3, 9, 8), (11, 6, 12, 11)];
        let mut pictures = vec![CpuImage::transparent(size)];
        for (x, y, width, height) in boxes {
            let bounds = PixelBox {
                x,
                y,
                width,
                height,
            };
            let count = bounds.pixels() as u32;
            let half = |value: u32| half::f16::from_f32(value as f32 / 400.0).to_bits();
            let bytes = (0..count).map(|i| [i, i + 1, i + 2, i + 3].map(|v| (v % 251) as u8));
            let halves = (0..count).map(|i| [i, i + 1, i + 2, i + 3].map(half));
            pictures.push(CpuImage::new(size, bounds, Pixels::Unorm8(bytes.collect())));
            pictures.push(CpuImage::new(size, bounds, Pixels::Half(halves.collect())));
        }
        pictures
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn expected(image: &CpuImage, first: i64, width: i64, y: i64) -> Vec<[f32; 4]> {
        let y = y.clamp(0, i64::from(HEIGHT) - 1) as u32;
        (first..first + width)
            .map(|x| image.texel(x.clamp(0, i64::from(WIDTH) - 1) as u32, y))
            .collect()
    }

    #[test]
    fn a_row_window_gives_the_rows_of_the_image() {
        let rows = i64::from(HEIGHT);
        let orders = [
            (-3..rows + 3).collect::<Vec<_>>(),
            (-3..rows + 3).rev().collect(),
            (0..60).map(|i| i * 29 % (rows + 6) - 3).collect(),
        ];
        for image in pictures() {
            for (first, width) in [(0, 23_u32), (-40, 100), (5, 7), (-9, 4), (30, 5)] {
                for capacity in [2, 3, 64] {
                    let mut window = RowWindow::default();
                    window.fit_exactly(first, width as usize, capacity);
                    for &y in orders.iter().flatten() {
                        let want = [y, y + 1].map(|y| expected(&image, first, width.into(), y));
                        let transparent = |row: &Vec<[f32; 4]>| {
                            row.as_flattened().iter().all(|value| *value == 0.0)
                        };
                        match window.pair(&image, y) {
                            Some(pair) => assert_eq!(pair, [&want[0][..], &want[1][..]]),
                            None => assert!(want.iter().all(transparent)),
                        }
                        match window.row(&image, y) {
                            Some(row) => assert_eq!(row, want[0]),
                            None => assert!(transparent(&want[0])),
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_row_window_decodes_each_row_once_in_order() {
        for image in pictures() {
            let mut window = RowWindow::default();
            window.fit(&image, 0, 23, 6);
            for y in 0..i64::from(HEIGHT) {
                for tap in 0..5 {
                    window.pair(&image, y + tap - 2);
                }
            }
            assert_eq!(window.decoded, image.bounds().height as usize);
        }
    }

    #[test]
    fn loops_agree_on_signed_zeros_infinities_and_subnormals() {
        let subnormal = f32::from_bits(1);
        let smallest_half = 1.0 / 16_777_216.0;
        let ends = [
            0.0,
            subnormal,
            smallest_half,
            0.25,
            1.0,
            65_520.0,
            f32::MAX,
            f32::INFINITY,
        ];
        let values = ends.iter().flat_map(|end| [*end, -end]).collect::<Vec<_>>();
        let row = |turn: usize| {
            let value = |index: usize| values[(index * turn + index / 7) % values.len()];
            (0..67)
                .map(|x| [0, 1, 2, 3].map(|c| value(x * 4 + c)))
                .collect::<Vec<_>>()
        };
        let (first, second, third) = (row(1), row(3), row(5));
        let draw = |instructions: Instructions| {
            let mut results = Vec::new();
            for factor in [0.0, -0.0, 0.3, 1.0, subnormal] {
                let mut sums = third.clone();
                instructions.run(AddWeighted {
                    sums: &mut sums,
                    texels: &first,
                    weight: factor,
                });
                results.push(sums.clone());
                instructions.run(AddBetween {
                    sums: &mut sums,
                    texels: [&first, &second],
                    between: factor,
                    weight: 0.7,
                });
                results.push(sums.clone());
                instructions.run(Divide {
                    values: &mut sums,
                    by: factor,
                });
                results.push(sums.clone());
                sums.pop();
                instructions.run(BlendTexels {
                    rows: [&first, &second],
                    across: factor,
                    down: 0.4,
                    out: &mut sums,
                });
                results.push(sums);
            }
            let mut stored = vec![[0; 4]; first.len()];
            instructions.run(StoreRow {
                values: &first,
                stored: &mut stored,
            });
            (results.concat(), stored)
        };
        let ((baseline, stored), (detected, detected_stored)) =
            (draw(Instructions::BASELINE), draw(Instructions::detected()));
        assert_eq!(stored, detected_stored);
        let pairs = baseline.as_flattened().iter().zip(detected.as_flattened());
        for (index, (a, b)) in pairs.enumerate() {
            assert!(
                a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()),
                "{index}: {a} {b}"
            );
        }
    }
}
