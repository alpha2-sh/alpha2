//! What usvg 0.47 spends on stroking curves to learn their bounds.

use std::str::FromStr as _;

use svgtypes::{FontShorthand, Length, LengthListParser, LengthUnit};

const WIDE_CURVE_STEPS: u64 = 800_000;

/// tiny-skia 0.12 halves a stroked curve to within a quarter of a unit, too fine for `f32` past this.
pub(super) const WIDE: f64 = 2_097_152.0;

/// tiny-skia strokes wide curves as fast as others below this width.
const THIN: f64 = 100.0;

/// tiny-skia can take seconds to stroke any curve past this width.
const MAX_WIDTH: f64 = 1_048_576.0;

#[derive(Clone, Copy, Default)]
pub(super) struct Strokes {
    widest: f64,
    widest_relative: f64,
    font_size: f64,
    largest: f64,
}

impl Strokes {
    pub(super) fn take(&mut self, name: &str, value: &str) {
        match name {
            "stroke-width" => {
                if let Ok(width) = Length::from_str(value.trim()) {
                    let pixels = pixels(width);
                    let share = if is_relative(width) {
                        &mut self.widest_relative
                    } else {
                        &mut self.widest
                    };
                    *share = share.max(pixels);
                }
            }
            "font-size" => self.take_font_size(value),
            "font" => {
                if let Ok(font) = FontShorthand::from_str(value) {
                    self.take_font_size(font.font_size);
                }
            }
            "height" | "viewBox" | "width" => {
                let sides = LengthListParser::from(value).flatten().map(pixels);
                self.largest = sides.fold(self.largest, f64::max);
            }
            _ => {}
        }
    }

    fn take_font_size(&mut self, value: &str) {
        if let Ok(size) = Length::from_str(value.trim()) {
            self.font_size = self.font_size.max(pixels(size));
        }
    }

    pub(super) fn glyph_curve_steps(self) -> u64 {
        self.curve_steps(u64::from(self.font_size > WIDE), 1)
    }

    pub(super) fn curve_steps(self, wide: u64, curves: u64) -> u64 {
        let width = self
            .widest
            .max(self.widest_relative * self.largest.max(self.font_size).max(16.0));
        if width > MAX_WIDTH && curves > 0 {
            u64::MAX
        } else if width > THIN {
            wide.saturating_mul(WIDE_CURVE_STEPS)
        } else {
            0
        }
    }
}

fn is_relative(length: Length) -> bool {
    matches!(
        length.unit,
        LengthUnit::Em | LengthUnit::Ex | LengthUnit::Percent
    )
}

pub(super) fn pixels(length: Length) -> f64 {
    let unit = match length.unit {
        LengthUnit::None | LengthUnit::Px | LengthUnit::Em | LengthUnit::Ex => 1.0,
        LengthUnit::In => 96.0,
        LengthUnit::Cm => 96.0 / 2.54,
        LengthUnit::Mm => 9.6 / 2.54,
        LengthUnit::Pt => 4.0 / 3.0,
        LengthUnit::Pc => 16.0,
        LengthUnit::Percent => 0.01,
    };
    length.number * unit
}
