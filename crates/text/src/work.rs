use crate::types::TextRasterError;

pub(crate) const PAINT_COMMAND: u64 = 64;
pub(crate) const PAINT_PIXEL: u64 = 1;
pub(crate) const BITMAP_PIXEL: u64 = 4;
pub(crate) const RESAMPLED_PIXEL: u64 = 4;
pub(crate) const REVEALED_PIXEL: u64 = 4;
pub(crate) const SEGMENT: u64 = 4;
const BAND_PIXEL: u64 = 5;
pub(crate) const EDGE_PIXEL: f32 = 2.0;

const FULL_HD: u64 = 1920 * 1080;

pub(crate) struct Budget {
    pub(crate) steps: u64,
    pub(crate) tile_bytes: u64,
}

impl Budget {
    pub(crate) fn of_picture(pixels: u64) -> Self {
        let grown = |base: u64, most: u64| base * pixels.clamp(FULL_HD, most * FULL_HD) / FULL_HD;
        Self {
            steps: grown(1 << 29, 4),
            tile_bytes: grown(256 << 20, 2),
        }
    }
}

pub(crate) struct Work {
    steps: u64,
    allowed: u64,
}

impl Work {
    const COUNTED_PAST_THE_ALLOWED: u64 = 4;

    pub(crate) fn within(budget: &Budget) -> Self {
        Self {
            steps: 0,
            allowed: budget.steps,
        }
    }

    pub(crate) fn charge(&mut self, steps: u64) -> Result<(), TextRasterError> {
        self.steps = self.steps.saturating_add(steps);
        self.refuse_past(self.allowed * Self::COUNTED_PAST_THE_ALLOWED)
    }

    pub(crate) fn check(&self) -> Result<(), TextRasterError> {
        self.refuse_past(self.allowed)
    }

    fn refuse_past(&self, steps: u64) -> Result<(), TextRasterError> {
        if self.steps > steps {
            return Err(TextRasterError::TooManySteps {
                needed: self.steps,
                allowed: self.allowed,
            });
        }
        Ok(())
    }

    pub(crate) fn charge_bands(
        &mut self,
        pixels: u64,
        strokes: usize,
    ) -> Result<(), TextRasterError> {
        self.charge(
            pixels
                .saturating_mul(BAND_PIXEL)
                .saturating_mul(strokes as u64),
        )
    }
}
