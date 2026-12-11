//! Runs `alpha2.matte` on the repository's portrait fixture photos.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "fixture frame sizes and indices fit comfortably inside every target numeric type"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use alpha2_plugin_abi::records::{Record, mask_format};
use alpha2_plugin_abi::{status, video_format};
use alpha2_plugin_sdk::testing::Instance;
use serde_json::{Value, json};

const FRAME_TICKS: i64 = 4_000;

#[derive(Clone)]
struct Picture {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

fn photo(name: &str) -> Picture {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/photos")
        .join(name);
    let bytes = std::fs::read(&path).expect("fixture photo");
    let options = zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_core::bytestream::ZCursor::new(&bytes[..]),
        options,
    );
    let rgb = decoder.decode().expect("jpeg");
    let (width, height) = decoder.dimensions().expect("size");
    let rgba = rgb
        .chunks(3)
        .flat_map(|p| [p[0], p[1], p[2], 255])
        .collect();
    Picture {
        width,
        height,
        rgba,
    }
}

impl Picture {
    fn crop(&self, left: usize, top: usize, width: usize, height: usize) -> Self {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let at = ((top + y) * self.width + (left + x)) * 4;
                rgba.extend_from_slice(&self.rgba[at..at + 4]);
            }
        }
        Self {
            width,
            height,
            rgba,
        }
    }
}

fn model_bytes(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("resources")
        .join(name);
    std::fs::read(path).expect("model resource")
}

fn instance(names: &[&str]) -> Instance {
    let resources: HashMap<String, Vec<u8>> = names
        .iter()
        .map(|&name| (name.to_owned(), model_bytes(name)))
        .collect();
    // SAFETY: this crate's own static function table.
    unsafe { Instance::new(alpha2_plugin_matte::alpha2_plugin_v1(), resources) }
}

fn context(frames: usize, size: usize, params: &Value) -> String {
    json!({
        "range": { "start": 0, "end": (frames as i64).max(1) * FRAME_TICKS },
        "passes": [{ "start": 0, "direction": "forward" }],
        "from": "source",
        "video": { "size": size, "format": "rgba8" },
        "frame_rate": null,
        "params": params
    })
    .to_string()
}

struct MatteFrame {
    time: i64,
    width: u32,
    height: u32,
    luma: Vec<u8>,
}

fn run(frames: &[Picture], params: &Value, resources: &[&str]) -> Vec<MatteFrame> {
    let mut plugin = instance(resources);
    let size = frames
        .iter()
        .map(|f| f.width.max(f.height))
        .max()
        .unwrap_or(0);
    assert_eq!(
        plugin.begin(&context(frames.len(), size, params)),
        status::OK,
        "{:?}",
        plugin.take().failure
    );
    assert_eq!(plugin.pass(0, 0), status::OK);

    let mut out = Vec::with_capacity(frames.len());
    for (index, frame) in frames.iter().enumerate() {
        let time = index as i64 * FRAME_TICKS;
        assert_eq!(
            plugin.video(
                time,
                frame.width as u32,
                frame.height as u32,
                video_format::RGBA8,
                &frame.rgba,
            ),
            status::OK,
            "{:?}",
            plugin.take().failure
        );
        for record in plugin.take().records {
            let Record::MaskFrame {
                output,
                time: rec_time,
                width,
                height,
                format,
                data,
            } = record
            else {
                panic!("expected MaskFrame record");
            };
            assert_eq!(output, 0);
            assert_eq!(format, mask_format::LUMA8);
            out.push(MatteFrame {
                time: rec_time,
                width,
                height,
                luma: data,
            });
        }
    }
    assert_eq!(plugin.end(), status::OK, "{:?}", plugin.take().failure);
    assert_eq!(plugin.take().records, Vec::new());
    out
}

fn sample(frame: &MatteFrame, u: f32, v: f32) -> u8 {
    let x = ((u * frame.width as f32) as usize).min(frame.width as usize - 1);
    let y = ((v * frame.height as f32) as usize).min(frame.height as usize - 1);
    frame.luma[y * frame.width as usize + x]
}

fn foreground_fraction(frame: &MatteFrame) -> f32 {
    let count = frame.luma.iter().filter(|&&v| v >= 128).count();
    count as f32 / frame.luma.len() as f32
}

#[test]
fn portrait_fixtures_segment_foreground_and_background_in_fast_and_balanced_modes() {
    let cases = [
        ("one-face.jpg", (0.60_f32, 0.55_f32)),
        ("four-faces.jpg", (0.42_f32, 0.50_f32)),
    ];
    let presets = [
        ("fast", "person_landscape.tflite", (256_u32, 144_u32)),
        ("balanced", "person_square.tflite", (256_u32, 256_u32)),
    ];

    for (name, (fg_u, fg_v)) in cases {
        let picture = photo(name);
        for (quality, only_resource, expected_size) in presets {
            let frames = run(
                std::slice::from_ref(&picture),
                &json!({ "quality": quality }),
                &[only_resource],
            );
            assert_eq!(frames.len(), 1);
            let matte = &frames[0];
            assert_eq!(matte.time, 0);
            assert_eq!((matte.width, matte.height), expected_size);

            let fg = sample(matte, fg_u, fg_v);
            assert!(
                fg >= 200,
                "{name} ({quality}): foreground center expected >= 200, got {fg}"
            );

            for (cu, cv) in [(0.02, 0.02), (0.98, 0.02)] {
                let bg = sample(matte, cu, cv);
                assert!(
                    bg <= 30,
                    "{name} ({quality}): background corner ({cu}, {cv}) expected <= 30, got {bg}"
                );
            }

            let area = foreground_fraction(matte);
            assert!(
                (0.25..=0.55).contains(&area),
                "{name} ({quality}): foreground area {area:.3} outside 0.25..=0.55"
            );
        }
    }
}

#[test]
fn auto_quality_picks_landscape_for_widescreen_and_square_for_portrait() {
    let resources = ["person_square.tflite", "person_landscape.tflite"];
    let portrait = photo("one-face.jpg");
    let portrait_frames = run(&[portrait], &json!({ "quality": "auto" }), &resources);
    assert_eq!(
        (portrait_frames[0].width, portrait_frames[0].height),
        (256, 256)
    );

    let wide = photo("four-faces.jpg").crop(0, 0, 512, 288);
    let wide_frames = run(&[wide], &json!({ "quality": "auto" }), &resources);
    assert_eq!((wide_frames[0].width, wide_frames[0].height), (256, 144));
}

#[test]
fn luma8_input_frame_fails_video_step() {
    let mut plugin = instance(&["person_landscape.tflite"]);
    assert_eq!(
        plugin.begin(&context(1, 16, &json!({ "quality": "fast" }))),
        status::OK
    );
    assert_eq!(plugin.pass(0, 0), status::OK);
    assert_eq!(
        plugin.video(0, 4, 4, video_format::LUMA8, &[0; 16]),
        status::FAILED
    );
}

#[test]
fn missing_required_model_fails_begin() {
    for (quality, wrong_resource) in [
        ("fast", "person_square.tflite"),
        ("balanced", "person_landscape.tflite"),
        ("auto", "person_square.tflite"),
    ] {
        let mut plugin = instance(&[wrong_resource]);
        assert_eq!(
            plugin.begin(&context(1, 256, &json!({ "quality": quality }))),
            status::FAILED,
            "{quality}"
        );
    }
}

#[test]
fn repeated_runs_on_identical_sequence_are_deterministic() {
    let picture = photo("one-face.jpg");
    let seq = vec![
        picture.crop(0, 0, 480, 600),
        picture.crop(12, 0, 480, 600),
        picture.crop(24, 0, 480, 600),
    ];
    let first = run(
        &seq,
        &json!({ "quality": "fast", "temporal_smoothing": 0.4 }),
        &["person_landscape.tflite"],
    );
    let second = run(
        &seq,
        &json!({ "quality": "fast", "temporal_smoothing": 0.4 }),
        &["person_landscape.tflite"],
    );
    assert_eq!(first.len(), second.len());
    for (a, b) in first.iter().zip(&second) {
        assert_eq!((a.time, a.width, a.height), (b.time, b.width, b.height));
        assert_eq!(a.luma, b.luma);
    }
}
