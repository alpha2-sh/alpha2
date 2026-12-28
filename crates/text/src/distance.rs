//! Bands of a given width around ink, from the weighted distance to it (Felzenszwalb and
//! Huttenlocher, "Distance Transforms of Sampled Functions").

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixels of a raster of at most `MAX_TEXT_BOX` on a side"
)]

use crate::coverage::Window;
use crate::raster::disc_extent;

pub(crate) const DISTANCE_BYTES: u64 = 4;

const STEPS_PER_SQUARE_PIXEL: f64 = 256.0;

pub(crate) fn bands(coverage: &[u8], width: u32, radii: &[f32]) -> Vec<Vec<u8>> {
    let width = width as usize;
    let canvas = Window::whole(width, coverage.len() / width.max(1));
    let ink = ink_window(coverage, canvas);
    let mut squares = Vec::new();
    radii
        .iter()
        .map(|&radius| {
            let mut band = vec![0_u8; coverage.len()];
            if let Some(ink) = ink {
                let within = ink.grown(disc_extent(radius) as usize, canvas);
                draw_band(
                    coverage,
                    width,
                    (ink, within),
                    radius,
                    &mut squares,
                    &mut band,
                );
            }
            band
        })
        .collect()
}

/// `255 * clamp(r + 1 - D, 0, 1)` for the least `D` over all ink pixels, where `D` is `w` in a
/// pixel of coverage `1 - w` and `D^2 = d^2 + w * max(2r + 1 - w, w)` at a distance `d` from it.
/// That is `(d + w)^2` in the middle of the band's edge, where `d + w = r + 1/2`, and a sum of
/// squares, whose least over all pixels is separable.
fn draw_band(
    coverage: &[u8],
    width: usize,
    (ink, within): (Window, Window),
    radius: f32,
    squares: &mut Vec<f32>,
    band: &mut [u8],
) {
    let columns = within.width();
    squares.clear();
    squares.resize(within.area(), f32::INFINITY);
    let around = 2.0 * f64::from(radius) + 1.0;
    let added: [f64; 256] = std::array::from_fn(|value| {
        let missing = 1.0 - value as f64 / 255.0;
        let square = missing * (around - missing).max(missing);
        (square * STEPS_PER_SQUARE_PIXEL).round() / STEPS_PER_SQUARE_PIXEL
    });
    let outside = (radius + 1.0) * (radius + 1.0);
    let mut envelope = LowerEnvelope::default();
    let rows = within.bottom - within.top;
    for x in ink.left..ink.right {
        let of_row = |y: usize| coverage[(within.top + y) * width + x];
        envelope.clear();
        let mut above = 0;
        let mut value = of_row(ink.top - within.top);
        for y in ink.top - within.top..ink.bottom - within.top {
            let below = if y + 1 < rows { of_row(y + 1) } else { 0 };
            let inside = [above, value, below] == [u8::MAX; 3];
            if value > 0 && !inside {
                envelope.add(y as i32, added[usize::from(value)], rows as i32);
            }
            (above, value) = (value, below);
        }
        let column = x - within.left;
        envelope.read(rows, |y, square| {
            if square < outside {
                squares[y * columns + column] = square;
            }
        });
        for y in ink.top - within.top..ink.bottom - within.top {
            if of_row(y) == u8::MAX {
                squares[y * columns + column] = 0.0;
            }
        }
    }
    let covered = radius * radius;
    for (y, squares) in squares.chunks_exact(columns).enumerate() {
        envelope.clear();
        for (x, &square) in squares.iter().enumerate() {
            if square < f32::INFINITY {
                envelope.add(x as i32, f64::from(square), columns as i32);
            }
        }
        let row = (within.top + y) * width + within.left..;
        let (band, ink) = (&mut band[row.clone()][..columns], &coverage[row][..columns]);
        envelope.read(columns, |x, square| {
            band[x] = if square <= covered {
                u8::MAX
            } else if square < outside {
                let own = (radius + f32::from(ink[x]) / 255.0) * f32::from(ink[x].min(1));
                let around = radius + 1.0 - square.sqrt();
                (around.max(own).min(1.0) * 255.0 + 0.5) as u8
            } else {
                0
            };
        });
    }
}

fn ink_window(coverage: &[u8], canvas: Window) -> Option<Window> {
    let mut ink: Option<Window> = None;
    for (top, row) in coverage.chunks_exact(canvas.right.max(1)).enumerate() {
        let Some(left) = row.iter().position(|&value| value > 0) else {
            continue;
        };
        let right = row.iter().rposition(|&value| value > 0).unwrap_or(left) + 1;
        let row = Window {
            left,
            top,
            right,
            bottom: top + 1,
        };
        ink = Some(ink.map_or(row, |ink| ink.joined(row)));
    }
    ink
}

#[derive(Default)]
struct LowerEnvelope(Vec<Parabola>);

#[derive(Copy, Clone)]
struct Parabola {
    from: i32,
    at: i32,
    added: f64,
}

impl LowerEnvelope {
    fn clear(&mut self) {
        self.0.clear();
    }

    fn add(&mut self, at: i32, added: f64, until: i32) {
        let mut from = 0;
        while let Some(last) = self.0.last() {
            let apart = f64::from(at - last.at);
            let across = added - last.added + apart * f64::from(at + last.at);
            if across >= f64::from(last.from) * 2.0 * apart {
                from = (across / (2.0 * apart)) as i32 + 1;
                break;
            }
            self.0.pop();
        }
        if from < until {
            self.0.push(Parabola { from, at, added });
        }
    }

    fn read(&self, until: usize, mut read: impl FnMut(usize, f32)) {
        for (index, parabola) in self.0.iter().enumerate() {
            let next = self.0.get(index + 1).map_or(until as i32, |next| next.from);
            for x in parabola.from..next {
                let apart = f64::from(x - parabola.at);
                read(x as usize, (apart * apart + parabola.added) as f32);
            }
        }
    }
}
