use std::any::Any;

use super::{KernelContext, shade_row};
use crate::RenderSize;
use crate::cpu::half;
use crate::cpu::image::{CpuImage, Pixels};

const WINDOW_BYTES: usize = 4 << 20;

#[derive(Default)]
pub(crate) struct KernelScratch {
    pub(super) constants: Constants,
    pub(super) rows: RowWindow,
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
        let size = image.size();
        let y = y.clamp(0, i64::from(size.height) - 1) as u32;
        let row = Row::of(image, y);
        if matches!(row, Row::Empty) {
            return None;
        }
        let slot = y as usize % self.held.len();
        if self.held[slot] != Some(y) {
            let texels = &mut self.texels[slot * self.width..][..self.width];
            row.decode_repeated(self.first, size.width, texels);
            self.held[slot] = Some(y);
            #[cfg(test)]
            {
                self.decoded += 1;
            }
        }
        Some(slot)
    }
}

#[derive(Copy, Clone)]
pub(super) enum Row<'a> {
    Empty,
    Half(u32, &'a [[u16; 4]]),
    Unorm8(u32, &'a [[u8; 4]]),
}

impl<'a> Row<'a> {
    pub(super) fn of(image: &'a CpuImage, y: u32) -> Self {
        let bounds = image.bounds();
        if y < bounds.y || y >= bounds.bottom() {
            return Self::Empty;
        }
        let width = bounds.width as usize;
        let start = (y - bounds.y) as usize * width;
        match image.pixels() {
            Pixels::Half(pixels) => Self::Half(bounds.x, &pixels[start..start + width]),
            Pixels::Unorm8(pixels) => Self::Unorm8(bounds.x, &pixels[start..start + width]),
        }
    }

    /// Texels of columns `column..column + out.len()`, transparent outside the content.
    pub(super) fn decode(self, column: u32, out: &mut [[f32; 4]]) {
        out.fill([0.0; 4]);
        let (first, length) = match self {
            Self::Empty => return,
            Self::Half(first, pixels) => (first, pixels.len()),
            Self::Unorm8(first, pixels) => (first, pixels.len()),
        };
        let from = first.max(column) as usize;
        let to = (first as usize + length).min(column as usize + out.len());
        if from >= to {
            return;
        }
        let out = &mut out[from - column as usize..to - column as usize];
        let start = from - first as usize;
        match self {
            Self::Empty => {}
            Self::Half(_, pixels) => {
                // `half` uses F16C where available; the conversion is exact either way.
                use ::half::slice::{HalfBitsSliceExt as _, HalfFloatSliceExt as _};
                let pixels: &[::half::f16] = pixels[start..start + out.len()]
                    .as_flattened()
                    .reinterpret_cast();
                pixels.convert_to_f32_slice(out.as_flattened_mut());
            }
            Self::Unorm8(_, pixels) => {
                for (out, pixel) in out.iter_mut().zip(&pixels[start..]) {
                    *out = pixel.map(half::unorm8_value);
                }
            }
        }
    }
    /// As [`Self::decode`] from any column, repeating the edge texels of a picture `width` wide.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )]
    pub(super) fn decode_repeated(self, column: i64, width: u32, out: &mut [[f32; 4]]) {
        let length = out.len() as i64;
        let left = (-column).clamp(0, length);
        let right = (i64::from(width) - column).clamp(left, length);
        let (left, right) = (left as usize, right as usize);
        self.decode(column.max(0) as u32, &mut out[left..right]);
        let edge = |x: u32| {
            let mut texel = [[0.0; 4]];
            self.decode(x, &mut texel);
            texel[0]
        };
        if left > 0 {
            out[..left].fill(edge(0));
        }
        if right < out.len() {
            out[right..].fill(edge(width - 1));
        }
    }
}

/// `offset` texels from the centre: whole texels before it and the next texel's weight. Offsets
/// clamp at `extent + 1`, which reads the same edge.
#[allow(clippy::cast_possible_truncation)]
pub(super) fn texel_offset(offset: f64, extent: u32) -> (i64, f32) {
    let limit = i64::from(extent) + 1;
    let whole = offset.floor();
    ((whole as i64).clamp(-limit, limit), (offset - whole) as f32)
}

pub(super) struct FixedTaps {
    offsets: Vec<[f32; 2]>,
    placed: Option<PlacedTaps>,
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
        let place = context.source_a.size() == context.size;
        #[cfg(test)]
        let place = place && !SAMPLE_TAPS.get();
        Self {
            placed: place.then(|| PlacedTaps::new(context.size, &offsets)),
            offsets,
        }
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
                    context.sample_src([uv[0] + offset[0], uv[1] + offset[1]])
                });
                put(index, samples);
            }
            return;
        };
        let [left, right] = placed.columns;
        #[allow(clippy::cast_possible_truncation)]
        let width = samples.len() + left.abs_diff(right) as usize + 1;
        rows.fit(context.source_a, i64::from(x0) + left, width, placed.rows);
        for (index, tap) in placed.taps.iter().enumerate() {
            match rows.pair(context.source_a, i64::from(y) + tap.row) {
                Some(pair) => {
                    #[allow(clippy::cast_possible_truncation)]
                    let first = left.abs_diff(tap.column) as usize;
                    let pair = pair.map(|row| &row[first..=first + samples.len()]);
                    blend_texels(pair, [tap.across, tap.down], samples);
                }
                None => samples.fill([0.0; 4]),
            }
            put(index, samples);
        }
    }
}

fn blend_texels([above, below]: [&[[f32; 4]]; 2], [across, down]: [f32; 2], out: &mut [[f32; 4]]) {
    let pairs = above.windows(2).zip(below.windows(2));
    for (out, (above, below)) in out.iter_mut().zip(pairs) {
        for channel in 0..4 {
            let top = above[0][channel] + (above[1][channel] - above[0][channel]) * across;
            let bottom = below[0][channel] + (below[1][channel] - below[0][channel]) * across;
            out[channel] = top + (bottom - top) * down;
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static SAMPLE_TAPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::RowWindow;
    use crate::RenderSize;
    use crate::cpu::image::{CpuImage, PixelBox, Pixels};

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
}
