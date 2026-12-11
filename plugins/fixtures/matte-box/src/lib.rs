//! Test video processor emitting a `256x256` full-range `luma8` matte on `"matte"`: pure black
//! (`0`) outside, pure white (`255`) in the center box (`x: 64..192, y: 64..160`), and mid-gray
//! (`128`) in the strip below (`x: 64..192, y: 160..192`).

use alpha2_plugin_sdk::{Context, Emitter, Error, Frame, Host, Processor};

const WIDTH: u32 = 256;
const HEIGHT: u32 = 256;

/// Builds the deterministic `256x256` `luma8` test matte pattern.
#[must_use]
pub fn matte_pattern() -> Vec<u8> {
    let width = WIDTH as usize;
    let height = HEIGHT as usize;
    let mut luma = vec![0_u8; width * height];
    for y in 64..160 {
        for x in 64..192 {
            luma[y * width + x] = 255;
        }
    }
    for y in 160..192 {
        for x in 64..192 {
            luma[y * width + x] = 128;
        }
    }
    luma
}

/// The matte-box test processor.
pub struct MatteBox {
    pattern: Vec<u8>,
}

impl Processor for MatteBox {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, _host: &Host) -> Result<Self, Error> {
        if let Some(unknown) = context.params.keys().next() {
            return Err(Error(format!("unknown param {unknown}")));
        }
        Ok(Self {
            pattern: matte_pattern(),
        })
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        out.mask_frame("matte", frame.time, WIDTH, HEIGHT, &self.pattern);
        Ok(())
    }
}

alpha2_plugin_sdk::export_processor!(MatteBox);

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use alpha2_plugin_abi::records::{Record, mask_format};
    use alpha2_plugin_abi::{status, video_format};
    use alpha2_plugin_sdk::testing::Instance;

    use super::*;

    const CONTEXT: &str = r#"{
        "range": { "start": 0, "end": 8000 },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "timeline",
        "video": { "size": 256, "format": "rgba8" },
        "audio": null,
        "frame_rate": { "num": 30, "den": 1 },
        "params": {}
    }"#;

    #[test]
    fn emits_full_range_box_and_gray_strip() {
        // SAFETY: the plugin's own entry returns its static table.
        let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
        assert_eq!(plugin.begin(CONTEXT), status::OK);
        assert_eq!(plugin.pass(0, 0), status::OK);
        let rgba = vec![0_u8; 4 * 4 * 4];
        assert_eq!(
            plugin.video(4000, 4, 4, video_format::RGBA8, &rgba),
            status::OK
        );
        assert_eq!(plugin.end(), status::OK);
        let records = plugin.take().records;
        assert_eq!(records.len(), 1);
        let Record::MaskFrame {
            output,
            time,
            width,
            height,
            format,
            data,
        } = &records[0]
        else {
            panic!("expected MaskFrame");
        };
        assert_eq!(
            (*output, *time, *width, *height, *format),
            (0, 4000, 256, 256, mask_format::LUMA8)
        );
        assert_eq!(data[16 * 256 + 16], 0);
        assert_eq!(data[112 * 256 + 128], 255);
        assert_eq!(data[176 * 256 + 128], 128);
    }
}
