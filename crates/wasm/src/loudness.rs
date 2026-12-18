//! Loudness measurement for the web (ITU-R BS.1770-4 / EBU R128): a standalone meter, report
//! JSON, and normalization planning.

use alpha2_audio::LoudnessMeter;
use wasm_bindgen::prelude::*;

use crate::web::invalid_input;

/// The gain that brings a measured mix (a `loudnessReport` JSON) to `target_lufs` without its
/// true peak passing `ceiling_dbtp` or its sample peak reaching the report's
/// `limiterThreshold`. Returns JSON `{ gainDb, integratedLufs, truePeakDbtp, peakLimited,
/// limiterLimited }`, or `null` for a mix silent below the absolute gate.
///
/// # Errors
/// Rejects a non-finite `target_lufs` or `ceiling_dbtp`, a report that is not a JSON object with
/// `frames`, or one whose `limiterThreshold` is neither a positive number nor `null`.
#[wasm_bindgen(js_name = planLoudnessNormalization)]
pub fn plan_loudness_normalization(
    report_json: &str,
    target_lufs: f64,
    ceiling_dbtp: f64,
) -> Result<String, JsValue> {
    alpha2_engine::loudness::plan_normalization_json(report_json, target_lufs, ceiling_dbtp)
        .map_err(invalid_input)
}

/// Measures planar audio streamed in blocks.
#[wasm_bindgen(js_name = LoudnessMeter)]
pub struct WasmLoudnessMeter {
    meter: LoudnessMeter,
    channels: usize,
}

#[wasm_bindgen(js_class = LoudnessMeter)]
impl WasmLoudnessMeter {
    /// A meter for `channels` channels at `sample_rate`.
    ///
    /// # Errors
    /// Rejects zero channels or a rate outside 8 to 96 kHz.
    #[wasm_bindgen(constructor)]
    pub fn new(sample_rate: u32, channels: usize) -> Result<Self, JsValue> {
        let meter = LoudnessMeter::new(sample_rate, channels).map_err(invalid_input)?;
        Ok(Self { meter, channels })
    }

    /// Adds one block of planar samples, channel after channel, all of one length. NaN or
    /// infinite samples measure as silence.
    ///
    /// # Errors
    /// Rejects a block whose length is not a multiple of the channel count.
    pub fn push(&mut self, planar: &[f32]) -> Result<(), JsValue> {
        if !planar.len().is_multiple_of(self.channels) {
            return Err(invalid_input(
                "a planar block holds the same number of samples per channel",
            ));
        }
        let frames = planar.len() / self.channels;
        if frames == 0 {
            return Ok(());
        }
        let planes = planar.chunks(frames).collect::<Vec<_>>();
        self.meter.push(&planes).map_err(invalid_input)
    }

    /// Everything measured so far, as JSON.
    #[must_use]
    pub fn report(&self) -> String {
        alpha2_engine::loudness::report_json(&self.meter.report())
    }

    /// Momentary (400 ms) loudness in LUFS, or `undefined` before 400 ms.
    #[wasm_bindgen(getter, js_name = momentaryLufs)]
    #[must_use]
    pub fn momentary_lufs(&self) -> Option<f64> {
        self.meter.momentary_lufs()
    }

    /// Short-term (3 s) loudness in LUFS, or `undefined` before 3 s.
    #[wasm_bindgen(getter, js_name = shortTermLufs)]
    #[must_use]
    pub fn short_term_lufs(&self) -> Option<f64> {
        self.meter.short_term_lufs()
    }
}
