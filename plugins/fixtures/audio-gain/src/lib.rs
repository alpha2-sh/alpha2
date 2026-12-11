//! Test audio processor scaling 48 kHz `f32` audio by `params.gain` (default `0.5`).

use alpha2_plugin_sdk::{Audio, Context, Emitter, Error, Host, NumberParam, Processor};

const GAIN: NumberParam = NumberParam {
    key: "gain",
    default: 0.5,
    min: 0.0,
    max: 4.0,
};

/// The audio-gain test processor.
pub struct AudioGain {
    gain: f32,
}

impl Processor for AudioGain {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, _host: &Host) -> Result<Self, Error> {
        let [gain] = context.number_params("alpha2.test.audio_gain", &[GAIN])?;
        #[expect(clippy::cast_possible_truncation, reason = "gain is in 0.0..=4.0")]
        Ok(Self { gain: gain as f32 })
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        let scaled: Vec<f32> = block
            .samples
            .iter()
            .map(|&sample| sample * self.gain)
            .collect();
        out.audio_block(
            "audio",
            block.start_sample,
            block.rate,
            block.channels,
            &scaled,
        );
        Ok(())
    }
}

alpha2_plugin_sdk::export_processor!(AudioGain);

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use alpha2_plugin_abi::records::Record;
    use alpha2_plugin_abi::status;
    use alpha2_plugin_sdk::testing::Instance;

    use super::*;

    const CONTEXT: &str = r#"{
        "range": { "start": 0, "end": 120000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "timeline",
        "video": null,
        "audio": { "rate": 48000, "channels": "source", "block_frames": 1024 },
        "frame_rate": null,
        "params": { "gain": 0.25 }
    }"#;

    #[test]
    fn scales_planar_audio_by_gain() {
        // SAFETY: the plugin's own entry returns its static table.
        let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
        assert_eq!(plugin.begin(CONTEXT), status::OK);
        assert_eq!(plugin.pass(0, 0), status::OK);
        assert_eq!(
            plugin.audio(0, 0, 2, 48_000, 2, &[1.0, -0.5, 0.5, -1.0]),
            status::OK
        );
        assert_eq!(plugin.end(), status::OK);
        assert_eq!(
            plugin.take().records,
            vec![Record::AudioBlock {
                output: 0,
                start_sample: 0,
                frames: 2,
                rate: 48_000,
                channels: 2,
                samples: vec![0.25, -0.125, 0.125, -0.25],
            }]
        );
    }
}
