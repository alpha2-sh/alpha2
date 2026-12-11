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
    width: u32,
    height: u32,
    pattern: Vec<u8>,
    flood_calls: u64,
    fail_at: Option<u64>,
    emit_nothing: bool,
    delivered: u64,
}

#[cfg(target_arch = "wasm32")]
fn flood_masks(
    time: i64,
    width: u32,
    height: u32,
    pattern: &[u8],
    calls: u64,
) -> Result<(), Error> {
    use alpha2_plugin_sdk::abi::records::{Record, encode, mask_format};

    #[link(wasm_import_module = "alpha2")]
    unsafe extern "C" {
        fn emit(ptr: *const u8, len: usize) -> i32;
    }
    let mut record = Vec::new();
    encode(
        &Record::MaskFrame {
            output: 0,
            time,
            width,
            height,
            format: mask_format::LUMA8,
            data: pattern.to_vec(),
        },
        &mut record,
    );
    for _ in 0..calls {
        // SAFETY: the encoded record stays alive for the host call.
        let status = unsafe { emit(record.as_ptr(), record.len()) };
        if status != alpha2_plugin_sdk::abi::status::OK {
            return Err("the host refused an emit".into());
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn flood_masks(
    _time: i64,
    _width: u32,
    _height: u32,
    _pattern: &[u8],
    _calls: u64,
) -> Result<(), Error> {
    Err("flood_calls runs only as wasm".into())
}

impl Processor for MatteBox {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, _host: &Host) -> Result<Self, Error> {
        const KNOWN: [&str; 5] = ["width", "height", "flood_calls", "fail_at", "emit_nothing"];
        if let Some(unknown) = context
            .params
            .keys()
            .find(|key| !KNOWN.contains(&key.as_str()))
        {
            return Err(Error(format!("unknown param {unknown}")));
        }
        let dim = |key: &str, default: u32| -> Result<u32, Error> {
            match context.params.get(key) {
                None => Ok(default),
                Some(value) => value
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| (1..=2048).contains(&n))
                    .ok_or_else(|| Error(format!("invalid param {key}"))),
            }
        };
        let width = dim("width", WIDTH)?;
        let height = dim("height", HEIGHT)?;
        let flood_calls = match context.params.get("flood_calls") {
            Some(value) => value.as_u64().unwrap_or(0),
            None => 0,
        };
        let fail_at = match context.params.get("fail_at") {
            Some(value) => value.as_u64(),
            None => None,
        };
        let emit_nothing = match context.params.get("emit_nothing") {
            Some(value) => value.as_bool().unwrap_or(false),
            None => false,
        };
        let pattern = if width == WIDTH && height == HEIGHT {
            matte_pattern()
        } else {
            vec![128_u8; (width as usize) * (height as usize)]
        };
        Ok(Self {
            width,
            height,
            pattern,
            flood_calls,
            fail_at,
            emit_nothing,
            delivered: 0,
        })
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        let delivery = self.delivered;
        self.delivered += 1;
        if self.fail_at == Some(delivery) {
            return Err(Error(format!("matte-box failed at delivery {delivery}")));
        }
        if self.flood_calls > 0 && delivery == 0 {
            return flood_masks(
                frame.time,
                self.width,
                self.height,
                &self.pattern,
                self.flood_calls,
            );
        }
        if self.emit_nothing {
            return Ok(());
        }
        out.mask_frame("matte", frame.time, self.width, self.height, &self.pattern);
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
