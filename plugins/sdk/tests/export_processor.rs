//! Integration test for `export_processor!` and processor media emissions.

#![cfg(feature = "testing")]

use std::collections::HashMap;

use alpha2_plugin_abi::records::{Record, mask_format};
use alpha2_plugin_abi::{status, video_format};
use alpha2_plugin_sdk::testing::Instance;
use alpha2_plugin_sdk::{Audio, Context, Emitter, Error, Frame, Host, Processor};
use serde_json::json;

const PROCESSOR_DESCRIPTOR: &str = r#"{
    "id": "com.example.media-processor",
    "version": 1,
    "input": { "media": "video", "from": ["source"], "format": "rgba8", "max_size": 256 },
    "outputs": [
        { "name": "audio", "kind": "audio", "format": "f32", "sample_rate": 48000, "channels": "source" },
        { "name": "matte", "kind": "video_matte", "format": "luma8", "max_size": 256 }
    ]
}"#;

const MINIMAL_CONTEXT: &str = r#"{
    "range": { "start": 0, "end": 120000 },
    "passes": [{ "start": 0, "direction": "forward" }],
    "from": "source"
}"#;

struct MediaProcessor {
    gain: f32,
    weight: u8,
}

impl Processor for MediaProcessor {
    const DESCRIPTOR: &'static str = PROCESSOR_DESCRIPTOR;

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        let gain = if context.params.get("gain") == Some(&json!(0.5)) {
            0.5
        } else {
            1.0
        };
        let weight = host
            .resource("model.bin")
            .and_then(|bytes| bytes.first().copied())
            .ok_or_else(|| Error::from("missing model.bin"))?;
        Ok(Self { gain, weight })
    }

    fn audio(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        let scaled: Vec<f32> = block.samples.iter().map(|s| s * self.gain).collect();
        out.audio_block(
            "audio",
            block.start_sample,
            block.rate,
            block.channels,
            &scaled,
        );
        Ok(())
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        let luma = vec![self.weight; (frame.width * frame.height) as usize];
        out.mask_frame("matte", frame.time, frame.width, frame.height, &luma);
        Ok(())
    }
}

mod exported_processor {
    use super::MediaProcessor;
    alpha2_plugin_sdk::export_processor!(MediaProcessor);
}

#[test]
fn processor_emits_audio_blocks_and_mask_frames_with_per_run_resources() {
    let table = exported_processor::plugin_table();
    #[cfg(not(any(feature = "staticlib-only", target_os = "ios")))]
    assert_eq!(
        exported_processor::alpha2_plugin_v1(),
        std::ptr::from_ref(table)
    );
    // SAFETY: `table` came from `export_processor!`.
    let mut missing = unsafe { Instance::new(table, HashMap::new()) };
    assert_eq!(missing.describe(), PROCESSOR_DESCRIPTOR);
    assert_eq!(missing.begin(MINIMAL_CONTEXT), status::FAILED);
    assert_eq!(missing.take().failure.as_deref(), Some("missing model.bin"));

    // SAFETY: `table` came from `export_processor!`.
    let mut instance = unsafe { Instance::new(table, HashMap::new()) };
    let ctx = json!({
        "range": { "start": 0, "end": 120_000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "params": { "gain": 0.5 }
    })
    .to_string();
    assert_eq!(
        instance.begin_with_resources(
            &ctx,
            HashMap::from([("model.bin".to_owned(), vec![200_u8])]),
        ),
        status::OK
    );
    assert_eq!(
        instance.audio(0, 480, 2, 48_000, 2, &[1.0, -1.0, 0.5, -0.5]),
        status::OK
    );
    assert_eq!(
        instance.video(4_000, 2, 2, video_format::RGBA8, &[0; 16]),
        status::OK
    );
    assert_eq!(instance.end(), status::OK);

    let received = instance.take();
    assert_eq!(received.failure, None);
    assert_eq!(received.refused, 0);
    assert_eq!(
        received.audio_blocks().cloned().collect::<Vec<_>>(),
        vec![Record::AudioBlock {
            output: 0,
            start_sample: 480,
            frames: 2,
            rate: 48_000,
            channels: 2,
            samples: vec![0.5, -0.5, 0.25, -0.25],
        }]
    );
    assert_eq!(
        received.mask_frames().cloned().collect::<Vec<_>>(),
        vec![Record::MaskFrame {
            output: 1,
            time: 4_000,
            width: 2,
            height: 2,
            format: mask_format::LUMA8,
            data: vec![200; 4],
        }]
    );
}
