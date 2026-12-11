//! `alpha2.denoise`: unified 48 kHz audio noise reduction processor plugin.
//!
//! Dispatches `quality: "high"` to `DeepFilterNet3` ONNX in `tract-onnx` and `quality: "fast"` to
//! `nnnoiseless` (`RNNoise`) with zero external model fetch.

mod df;
mod erb;
mod fast;
mod stft;

use alpha2_plugin_sdk::{Audio, Context, Direction, Emitter, Error, Host, NumberParam, Processor};

const PLUGIN_ID: &str = "alpha2.denoise";
const KNOWN_PARAMS: [&str; 4] = [
    "quality",
    "strength",
    "attenuation_limit_db",
    "vad_grace_ms",
];

const STRENGTH: NumberParam = NumberParam {
    key: "strength",
    default: 1.0,
    min: 0.0,
    max: 1.0,
};

const ATTENUATION_LIMIT_DB: NumberParam = NumberParam {
    key: "attenuation_limit_db",
    default: 100.0,
    min: 6.0,
    max: 100.0,
};

const VAD_GRACE_MS: NumberParam = NumberParam {
    key: "vad_grace_ms",
    default: 0.0,
    min: 0.0,
    max: 500.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quality {
    High,
    Fast,
}

fn parse_quality(context: &Context) -> Result<Quality, Error> {
    match context.params.get("quality") {
        None => Ok(Quality::High),
        Some(value) => match value.as_str() {
            Some("high") => Ok(Quality::High),
            Some("fast") => Ok(Quality::Fast),
            _ => Err(Error(
                "params.quality must be \"high\" or \"fast\"".to_owned(),
            )),
        },
    }
}

enum Backend {
    High(Box<df::HighDenoiser>),
    Fast(Box<fast::FastDenoiser>),
}

/// The unified 48 kHz audio noise reduction processor.
pub struct Denoise {
    backend: Backend,
}

impl Processor for Denoise {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        if let Some(key) = context
            .params
            .keys()
            .find(|key| !KNOWN_PARAMS.contains(&key.as_str()))
        {
            return Err(Error(format!("params.{key} is not a param of {PLUGIN_ID}")));
        }

        let quality = parse_quality(context)?;
        #[expect(clippy::cast_possible_truncation, reason = "strength is in 0.0..=1.0")]
        let strength = STRENGTH.value(context.params.get(STRENGTH.key))? as f32;

        let backend = match quality {
            Quality::High => {
                if context.params.contains_key(VAD_GRACE_MS.key) {
                    return Err(Error(
                        "params.vad_grace_ms is only valid when params.quality is \"fast\""
                            .to_owned(),
                    ));
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "attenuation_limit_db is in 6.0..=100.0"
                )]
                let attenuation_limit_db = ATTENUATION_LIMIT_DB
                    .value(context.params.get(ATTENUATION_LIMIT_DB.key))?
                    as f32;
                Backend::High(Box::new(df::HighDenoiser::new(
                    host,
                    strength,
                    attenuation_limit_db,
                )?))
            }
            Quality::Fast => {
                if context.params.contains_key(ATTENUATION_LIMIT_DB.key) {
                    return Err(Error(
                        "params.attenuation_limit_db is only valid when params.quality is \"high\""
                            .to_owned(),
                    ));
                }
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "vad_grace_ms is in 0.0..=500.0"
                )]
                let vad_grace_ms = VAD_GRACE_MS.value(context.params.get(VAD_GRACE_MS.key))? as f32;
                Backend::Fast(Box::new(fast::FastDenoiser::new(strength, vad_grace_ms)))
            }
        };

        Ok(Self { backend })
    }

    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        match &mut self.backend {
            Backend::High(high) => high.reset(),
            Backend::Fast(fast) => fast.reset(),
        }
        Ok(())
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        match &mut self.backend {
            Backend::High(high) => high.push_block(block, out),
            Backend::Fast(fast) => fast.push_block(block, out),
        }
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        match &mut self.backend {
            Backend::High(high) => high.finish(out),
            Backend::Fast(fast) => {
                fast.finish(out);
                Ok(())
            }
        }
    }
}

alpha2_plugin_sdk::export_processor!(Denoise);

#[cfg(test)]
mod tests {
    use rustfft::num_complex::Complex;

    use super::*;

    #[test]
    fn descriptor_matches_param_defaults_and_bounds() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Denoise as Processor>::DESCRIPTOR).expect("descriptor");
        assert_eq!(descriptor["id"], PLUGIN_ID);
        let props = &descriptor["params_schema"]["properties"];
        assert_eq!(props["quality"]["default"], "high");
        for param in [STRENGTH, ATTENUATION_LIMIT_DB, VAD_GRACE_MS] {
            let schema = &props[param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
    }

    #[test]
    fn stft_istft_round_trip_error_below_1e_6() {
        let plan = stft::StftPlan::new();
        let mut analyzer = stft::StftAnalyzer::new(&plan);
        let mut synth = stft::StftSynthesizer::new(&plan);

        let total_hops = 32;
        let len = total_hops * stft::HOP_SIZE;
        let input: Vec<f32> = (0..len)
            .map(|i| {
                #[expect(clippy::cast_precision_loss, reason = "i < 16000")]
                let t = i as f32 / 48_000.0;
                0.5 * libm::sinf(2.0 * std::f32::consts::PI * 440.0 * t)
                    + 0.3 * libm::cosf(2.0 * std::f32::consts::PI * 2_317.0 * t)
                    + 0.1 * libm::sinf(2.0 * std::f32::consts::PI * 9_123.0 * t)
            })
            .collect();

        let mut output = Vec::with_capacity(len);
        let mut spec = [Complex::new(0.0, 0.0); stft::N_FREQS];
        let mut hop_out = [0.0_f32; stft::HOP_SIZE];

        for hop_idx in 0..=total_hops {
            let mut hop_in = [0.0_f32; stft::HOP_SIZE];
            if hop_idx < total_hops {
                hop_in.copy_from_slice(
                    &input[hop_idx * stft::HOP_SIZE..(hop_idx + 1) * stft::HOP_SIZE],
                );
            }
            analyzer.analyze(&plan, &hop_in, &mut spec);
            synth.synthesize(&plan, &spec, &mut hop_out);
            if hop_idx > 0 {
                output.extend_from_slice(&hop_out);
            }
        }

        assert_eq!(output.len(), input.len());
        let max_err = input
            .iter()
            .zip(&output)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_err < 1e-6, "STFT round-trip max_err={max_err}");
    }

    #[test]
    fn erb_filterbank_forms_exact_partition_of_unity() {
        let widths = erb::erb_widths();
        assert_eq!(widths.len(), erb::NB_ERB);
        assert!(widths.iter().all(|&w| w >= erb::MIN_NB_ERB_FREQS));
        assert_eq!(widths.iter().sum::<usize>(), stft::N_FREQS);

        let map = erb::bin_to_erb(&widths);
        let mut counts = [0_usize; erb::NB_ERB];
        for &band in &map {
            assert!(band < erb::NB_ERB);
            counts[band] += 1;
        }
        assert_eq!(counts, widths);

        let mut inv_col_sums = [0.0_f32; stft::N_FREQS];
        let mut offset = 0;
        for &width in &widths {
            #[expect(clippy::cast_precision_loss, reason = "width <= 481")]
            let fwd_row_sum = (0..width).map(|_| 1.0_f32 / width as f32).sum::<f32>();
            assert!((fwd_row_sum - 1.0).abs() < 1e-6);
            for slot in &mut inv_col_sums[offset..offset + width] {
                *slot += 1.0;
            }
            offset += width;
        }
        assert!(inv_col_sums.iter().all(|&s| (s - 1.0).abs() < 1e-6));
    }
}
