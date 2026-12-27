//! Exact area coverage of lines and curves, byte for byte that of `ab_glyph_rasterizer` 0.1.10
//! (see `THIRD_PARTY_NOTICES.md`), read back over a window instead of the whole picture.

use std::ops::Range;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Window {
    pub(crate) left: usize,
    pub(crate) top: usize,
    pub(crate) right: usize,
    pub(crate) bottom: usize,
}

impl Window {
    pub(crate) const fn whole(width: usize, height: usize) -> Self {
        Self {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        }
    }

    pub(crate) const fn width(self) -> usize {
        self.right.saturating_sub(self.left)
    }

    pub(crate) const fn area(self) -> usize {
        self.width() * self.bottom.saturating_sub(self.top)
    }

    pub(crate) fn rows(self) -> impl Iterator<Item = (usize, Range<usize>)> {
        let rows = if self.width() == 0 {
            0..0
        } else {
            self.top..self.bottom
        };
        rows.map(move |y| (y, self.left..self.right))
    }

    pub(crate) fn grown(self, by: usize, canvas: Self) -> Self {
        Self {
            left: self.left.saturating_sub(by),
            top: self.top.saturating_sub(by),
            right: self.right.saturating_add(by),
            bottom: self.bottom.saturating_add(by),
        }
        .within(canvas)
    }

    pub(crate) fn within(self, other: Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub(crate) fn joined(self, other: Self) -> Self {
        if self.area() == 0 {
            return other;
        }
        if other.area() == 0 {
            return self;
        }
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

pub(crate) struct CoverageRaster {
    width: usize,
    height: usize,
    cells: Vec<f32>,
}

const CELLS_PAST_AN_EDGE: usize = 2;

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]
impl CoverageRaster {
    pub(crate) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            cells: vec![0.0; width * height + 4],
        }
    }

    fn add(&mut self, cell: isize, area: f32) -> bool {
        let held = usize::try_from(cell)
            .ok()
            .and_then(|cell| self.cells.get_mut(cell));
        held.map(|held| *held += area).is_some()
    }

    pub(crate) fn line(&mut self, from: [f32; 2], to: [f32; 2]) {
        if (from[1] - to[1]).abs() <= f32::EPSILON {
            return;
        }
        let (direction, from, to) = if from[1] < to[1] {
            (1.0, from, to)
        } else {
            (-1.0, to, from)
        };
        let slope = (to[0] - from[0]) / (to[1] - from[1]);
        let mut x = from[0];
        if from[1] < 0.0 {
            x -= from[1] * slope;
        }
        for y in from[1] as usize..self.height.min(to[1].ceil() as usize) {
            let covered = ((y + 1) as f32).min(to[1]) - (y as f32).max(from[1]);
            let next = x + slope * covered;
            if self.add_edge_in_row(y, direction * covered, x, next) {
                x = next;
            }
        }
    }

    #[expect(
        clippy::manual_midpoint,
        reason = "`f32::midpoint` rounds once, the reference twice"
    )]
    fn add_edge_in_row(&mut self, y: usize, area: f32, x: f32, next: f32) -> bool {
        let row = (y * self.width) as isize;
        let (left, right) = if x < next { (x, next) } else { (next, x) };
        let (first, last) = (floor(left), ceil(right));
        let first_cell = row + first as isize;
        if first_cell < 0 {
            return false;
        }
        if last <= first + 1 {
            let past = 0.5 * (x + next) - first as f32;
            return self.add(first_cell, area - area * past)
                && self.add(first_cell + 1, area * past);
        }
        let share = (right - left).recip();
        let start = left - first as f32;
        let before = 0.5 * share * (1.0 - start) * (1.0 - start);
        let end = right - last as f32 + 1.0;
        let after = 0.5 * share * end * end;
        if !self.add(first_cell, area * before) {
            return false;
        }
        if last == first + 2 {
            if !self.add(first_cell + 1, area * (1.0 - before - after)) {
                return false;
            }
        } else {
            let second = share * (1.5 - start);
            if !self.add(first_cell + 1, area * (second - before)) {
                return false;
            }
            let from = usize::try_from(first_cell + 2).unwrap_or(usize::MAX);
            let to = usize::try_from(row + last as isize - 1).unwrap_or(0);
            let end = to.min(self.cells.len());
            if let Some(cells) = self.cells.get_mut(from..end) {
                for cell in cells {
                    *cell += area * share;
                }
            }
            let held = second + (last - first - 3) as f32 * share;
            if !self.add(row + last as isize - 1, area * (1.0 - held - after)) {
                return false;
            }
        }
        self.add(row + last as isize, area * after)
    }

    pub(crate) fn quad(&mut self, from: [f32; 2], control: [f32; 2], to: [f32; 2]) {
        let bend: [f32; 2] =
            std::array::from_fn(|axis| from[axis] - 2.0 * control[axis] + to[axis]);
        let bend = bend[0] * bend[0] + bend[1] * bend[1];
        if bend < 0.333 {
            self.line(from, to);
            return;
        }
        let lines = 1 + (3.0 * bend).sqrt().sqrt().floor() as usize;
        let step = (lines as f32).recip();
        let (mut pen, mut at) = (from, 0.0);
        for _ in 1..lines {
            at += step;
            let next = lerp(at, lerp(at, from, control), lerp(at, control, to));
            self.line(pen, next);
            pen = next;
        }
        self.line(pen, to);
    }

    pub(crate) fn cubic(&mut self, points: [[f32; 2]; 4]) {
        self.split_cubic(points, 0);
    }

    fn split_cubic(&mut self, [from, first, second, to]: [[f32; 2]; 4], depth: u8) {
        let long = distance(from, first) + distance(first, second) + distance(second, to);
        let short = distance(from, to);
        if depth >= 16 || long * long - short * short <= 0.35 * 0.35 {
            self.line(from, to);
            return;
        }
        let near = lerp(0.5, from, first);
        let middle = lerp(0.5, first, second);
        let far = lerp(0.5, second, to);
        let (left, right) = (lerp(0.5, near, middle), lerp(0.5, middle, far));
        let half = lerp(0.5, left, right);
        self.split_cubic([from, near, left, half], depth + 1);
        self.split_cubic([half, right, far, to], depth + 1);
    }

    pub(crate) fn read(&self, mut pixel: impl FnMut(usize, f32)) {
        let mut sum = 0.0;
        for (index, cell) in self.cells[..self.width * self.height].iter().enumerate() {
            sum += cell;
            pixel(index, sum.abs());
        }
    }

    pub(crate) fn drain(&mut self, window: Window, mut pixel: impl FnMut(usize, f32)) {
        if window.area() == 0 {
            return;
        }
        let width = self.width;
        let before = CELLS_PAST_AN_EDGE.min(window.left);
        let after = (window.right + CELLS_PAST_AN_EDGE).min(width);
        let around = [
            0..before,
            (window.left.max(1) - 1).max(before)..window.left,
            window.right..after,
            (width - 1).max(after)..width,
        ];
        let mut sum = 0.0;
        for y in window.top.max(1) - 1..(window.bottom + CELLS_PAST_AN_EDGE).min(self.height) {
            let row = &mut self.cells[y * width..(y + 1) * width];
            take(row, &around[0], &mut sum);
            take(row, &around[1], &mut sum);
            let inside = (window.top..window.bottom).contains(&y);
            for (column, cell) in row[window.left..window.right].iter_mut().enumerate() {
                sum += std::mem::take(cell);
                if inside {
                    pixel(y * width + window.left + column, sum.abs());
                }
            }
            take(row, &around[2], &mut sum);
            take(row, &around[3], &mut sum);
        }
        self.cells[width * self.height..].fill(0.0);
    }
}

fn take(row: &mut [f32], columns: &Range<usize>, sum: &mut f32) {
    for cell in row.get_mut(columns.clone()).into_iter().flatten() {
        *sum += std::mem::take(cell);
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn floor(value: f32) -> i32 {
    let whole = value as i32;
    whole - i32::from(whole as f32 > value)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn ceil(value: f32) -> i32 {
    let whole = value as i32;
    whole + i32::from((whole as f32) < value)
}

fn lerp(at: f32, from: [f32; 2], to: [f32; 2]) -> [f32; 2] {
    std::array::from_fn(|axis| from[axis] + at * (to[axis] - from[axis]))
}

fn distance(from: [f32; 2], to: [f32; 2]) -> f32 {
    let [x, y] = [to[0] - from[0], to[1] - from[1]];
    (x * x + y * y).sqrt()
}
