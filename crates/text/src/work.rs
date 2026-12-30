use crate::types::TextRasterError;

const MAX_TEXT_WORK: u64 = 1 << 29;

pub(crate) const PAINT_COMMAND: u64 = 64;
pub(crate) const PAINT_PIXEL: u64 = 1;
pub(crate) const BITMAP_PIXEL: u64 = 4;
pub(crate) const RESAMPLED_PIXEL: u64 = 4;
pub(crate) const REVEALED_PIXEL: u64 = 4;
pub(crate) const SEGMENT: u64 = 4;
const BAND_PIXEL: u64 = 5;
pub(crate) const EDGE_PIXEL: f32 = 2.0;

#[derive(Default)]
pub(crate) struct Work(u64);

impl Work {
    pub(crate) fn charge(&mut self, steps: u64) -> Result<(), TextRasterError> {
        self.0 = self.0.saturating_add(steps);
        if self.0 > MAX_TEXT_WORK {
            return Err(TextRasterError::TooLarge);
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
