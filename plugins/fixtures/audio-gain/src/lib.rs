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
    skip_leading_samples: u64,
    emit_nothing: bool,
    fail_at: Option<u64>,
    skipped: u64,
    delivered: u64,
}

impl Processor for AudioGain {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, _host: &Host) -> Result<Self, Error> {
        let skip_leading_samples = match context.params.get("skip_leading_samples") {
            Some(value) => value.as_u64().unwrap_or(0),
            None => 0,
        };
        let emit_nothing = match context.params.get("emit_nothing") {
            Some(value) => value.as_bool().unwrap_or(false),
            None => false,
        };
        let fail_at = match context.params.get("fail_at") {
            Some(value) => value.as_u64(),
            None => None,
        };
        let mut numbers = context.clone();
        numbers.params.remove("skip_leading_samples");
        numbers.params.remove("emit_nothing");
        numbers.params.remove("fail_at");
        let [gain] = numbers.number_params("alpha2.test.audio_gain", &[GAIN])?;
        #[expect(clippy::cast_possible_truncation, reason = "gain is in 0.0..=4.0")]
        Ok(Self {
            gain: gain as f32,
            skip_leading_samples,
            emit_nothing,
            fail_at,
            skipped: 0,
            delivered: 0,
        })
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        let delivery = self.delivered;
        self.delivered += 1;
        if self.fail_at == Some(delivery) {
            return Err(Error(format!("audio-gain failed at delivery {delivery}")));
        }
        if self.emit_nothing {
            return Ok(());
        }
        let frames = block.frames as usize;
        let channels = block.channels as usize;
        let skip_remaining = self.skip_leading_samples.saturating_sub(self.skipped);
        let skip_here = usize::try_from(skip_remaining)
            .unwrap_or(frames)
            .min(frames);
        self.skipped = self.skipped.saturating_add(skip_here as u64);
        let keep = frames - skip_here;
        if keep == 0 {
            return Ok(());
        }
        let mut scaled = Vec::with_capacity(keep * channels);
        for ch in 0..channels {
            let plane_start = ch * frames + skip_here;
            for &sample in &block.samples[plane_start..plane_start + keep] {
                scaled.push(sample * self.gain);
            }
        }
        let start_sample = block.start_sample + i64::try_from(skip_here).unwrap_or(0);
        out.audio_block("audio", start_sample, block.rate, block.channels, &scaled);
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
