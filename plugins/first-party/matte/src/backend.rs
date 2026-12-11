//! Backend trait for foreground matte inference models.

use alpha2_plugin_sdk::Error;

/// A matte inference backend mapping an RGBA8 frame to foreground probabilities in `[0.0, 1.0]`.
pub trait MatteBackend {
    /// Output matte dimensions `(width, height)` in pixels.
    fn output_size(&self) -> (u32, u32);

    /// Infers foreground probabilities in `[0.0, 1.0]` for tightly packed `rgba` into `out`.
    ///
    /// # Errors
    /// Returns an error if input/output slice sizes do not match or inference fails.
    fn infer(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
        out: &mut [f32],
    ) -> Result<(), Error>;

    /// Takes any queued fallback warning message from preparation or inference.
    fn take_warning(&mut self) -> Option<String> {
        None
    }
}
