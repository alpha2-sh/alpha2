//! Fixture tests for `alpha2.object` in both `track` and `detect` modes.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "frame sizes and indices fit inside every number type"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use alpha2_plugin_abi::records::Record;
use alpha2_plugin_abi::{log_level, status};
use alpha2_plugin_sdk::testing::{Instance, fail_gpu_first_inference};
use alpha2_plugin_sdk::{AdapterClass, GpuBackend, GpuHints, GpuPreference};
use serde_json::{Value, json};

const SLOTS: usize = 8;
const POINTS_PER_SLOT: usize = 2;
const SCALARS_PER_SLOT: usize = 3;
const TICKS_PER_SECOND: i64 = 120_000;
const FRAME_TICKS: i64 = TICKS_PER_SECOND / 10;
const RGBA8: u32 = 0;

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
    fn window(&self, left: isize, top: isize, width: usize, height: usize) -> Self {
        let mut rgba = vec![0; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let (sx, sy) = (left + x as isize, top + y as isize);
                let to = (y * width + x) * 4;
                if sx >= 0 && sy >= 0 && (sx as usize) < self.width && (sy as usize) < self.height {
                    let from = (sy as usize * self.width + sx as usize) * 4;
                    rgba[to..to + 4].copy_from_slice(&self.rgba[from..from + 4]);
                } else {
                    rgba[to + 3] = 255;
                }
            }
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    fn scaled_center_crop(&self, scale: f32, width: usize, height: usize) -> Self {
        let nw = (self.width as f32 * scale).round() as usize;
        let nh = (self.height as f32 * scale).round() as usize;
        let mut resized = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            let py = ((y as f32 + 0.5) / scale - 0.5).clamp(0.0, (self.height - 1) as f32);
            let y0 = py as usize;
            let y1 = (y0 + 1).min(self.height - 1);
            let fy = py - y0 as f32;
            for x in 0..nw {
                let px = ((x as f32 + 0.5) / scale - 0.5).clamp(0.0, (self.width - 1) as f32);
                let x0 = px as usize;
                let x1 = (x0 + 1).min(self.width - 1);
                let fx = px - x0 as f32;
                let out = (y * nw + x) * 4;
                for c in 0..3 {
                    let at =
                        |ix: usize, iy: usize| f32::from(self.rgba[(iy * self.width + ix) * 4 + c]);
                    let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
                    let bot = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
                    resized[out + c] = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
                }
                resized[out + 3] = 255;
            }
        }
        let pic = Self {
            width: nw,
            height: nh,
            rgba: resized,
        };
        let left = (nw as isize - width as isize) / 2;
        let top = (nh as isize - height as isize) / 2;
        pic.window(left, top, width, height)
    }

    fn black(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            rgba: [0, 0, 0, 255].repeat(width * height),
        }
    }
}

fn instance_with(names: &[&str]) -> Instance {
    let resources = names
        .iter()
        .map(|name| {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join(name);
            ((*name).to_owned(), std::fs::read(path).expect("model"))
        })
        .collect::<HashMap<_, _>>();
    // SAFETY: the table is this crate's own static.
    unsafe { Instance::new(alpha2_plugin_object::alpha2_plugin_v1(), resources) }
}

fn context(range_end: i64, passes: &Value, size: usize, params: &Value) -> String {
    json!({
        "range": { "start": 0, "end": range_end },
        "passes": passes,
        "from": "source",
        "video": { "size": size, "format": "rgba8" },
        "frame_rate": null,
        "params": params
    })
    .to_string()
}

#[derive(Clone, Debug, PartialEq)]
struct Slot {
    center: [f32; 2],
    size: [f32; 2],
    present: f32,
    score: f32,
    class_id: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
struct Appearance {
    start: i64,
    end: i64,
    label: Option<String>,
    score: Option<f32>,
}

struct RunOutput {
    timeline: Vec<(i64, Vec<Slot>)>,
    appearances: Vec<Appearance>,
}

fn decode_records(records: Vec<Record>) -> RunOutput {
    let mut points: Vec<(i64, Vec<Option<f32>>)> = Vec::new();
    let mut scalars: Vec<(i64, Vec<Option<f32>>)> = Vec::new();
    let mut appearances = Vec::new();
    for record in records {
        match record {
            Record::Sample {
                output: 0,
                time,
                values,
            } => points.push((time, values)),
            Record::Sample {
                output: 1,
                time,
                values,
            } => scalars.push((time, values)),
            Record::Interval {
                output: 2,
                start,
                end,
                label,
                score,
            } => appearances.push(Appearance {
                start,
                end,
                label,
                score,
            }),
            other => panic!("unexpected record {other:?}"),
        }
    }
    assert_eq!(points.len(), scalars.len());
    let timeline = points
        .into_iter()
        .zip(scalars)
        .map(|((time, p), (at, s))| {
            assert_eq!(time, at);
            assert_eq!(p.len(), SLOTS * POINTS_PER_SLOT * 2);
            assert_eq!(s.len(), SLOTS * SCALARS_PER_SLOT);
            let slots = (0..SLOTS)
                .map(|slot| {
                    let pi = slot * POINTS_PER_SLOT * 2;
                    let si = slot * SCALARS_PER_SLOT;
                    Slot {
                        center: [p[pi].expect("cx"), p[pi + 1].expect("cy")],
                        size: [p[pi + 2].expect("w"), p[pi + 3].expect("h")],
                        present: s[si].expect("present"),
                        score: s[si + 1].expect("score"),
                        class_id: s[si + 2],
                    }
                })
                .collect();
            (time, slots)
        })
        .collect();
    RunOutput {
        timeline,
        appearances,
    }
}

fn run_single_pass(resources: &[&str], frames: &[Picture], params: &Value) -> RunOutput {
    run_single_pass_with_gpu_and_logs(resources, frames, params, None).0
}

fn run_single_pass_with_gpu_and_logs(
    resources: &[&str],
    frames: &[Picture],
    params: &Value,
    gpu: Option<GpuHints>,
) -> (RunOutput, Vec<(u32, String)>) {
    let mut plugin = instance_with(resources);
    plugin.set_gpu(gpu);
    let size = frames
        .iter()
        .map(|f| f.width.max(f.height))
        .max()
        .unwrap_or(0);
    let range_end = (frames.len() as i64).max(1) * FRAME_TICKS;
    let passes = json!([{ "start": 0, "direction": "forward" }]);
    assert_eq!(
        plugin.begin(&context(range_end, &passes, size, params)),
        status::OK,
        "{:?}",
        plugin.take().failure
    );
    let mut logs = plugin.take().logs;
    assert_eq!(plugin.pass(0, 0), status::OK);
    for (index, frame) in frames.iter().enumerate() {
        let time = index as i64 * FRAME_TICKS;
        assert_eq!(
            plugin.video(
                time,
                frame.width as u32,
                frame.height as u32,
                RGBA8,
                &frame.rgba
            ),
            status::OK,
            "{:?}",
            plugin.take().failure
        );
        let received = plugin.take();
        logs.extend(received.logs);
        assert!(received.records.is_empty(), "records wait for end");
    }
    assert_eq!(plugin.end(), status::OK, "{:?}", plugin.take().failure);
    let received = plugin.take();
    logs.extend(received.logs);
    (decode_records(received.records), logs)
}

fn assert_empty(slot: &Slot) {
    assert_eq!(slot.present, 0.0, "{slot:?}");
    assert_eq!(slot.score, 0.0, "{slot:?}");
    assert_eq!(slot.size, [0.0, 0.0], "{slot:?}");
    assert_eq!(slot.class_id, None, "{slot:?}");
}

// OpenCV `TrackerVit` (`cv2.dnn` with RGB ImageNet normalization) on `one-face.jpg` (x, y, w, h).
const OPENCV_PAN_BOXES: [[f32; 4]; 8] = [
    [181.0, 75.0, 145.0, 165.0],
    [199.0, 67.0, 125.0, 181.0],
    [209.0, 69.0, 123.0, 183.0],
    [217.0, 74.0, 124.0, 182.0],
    [224.0, 78.0, 125.0, 183.0],
    [231.0, 82.0, 126.0, 183.0],
    [240.0, 86.0, 125.0, 183.0],
    [248.0, 91.0, 122.0, 182.0],
];

const OPENCV_SCALE_BOXES: [[f32; 4]; 6] = [
    [181.0, 35.0, 145.0, 165.0],
    [190.0, 18.0, 131.0, 185.0],
    [191.0, 13.0, 131.0, 190.0],
    [190.0, 8.0, 135.0, 193.0],
    [191.0, 5.0, 140.0, 195.0],
    [191.0, 0.0, 144.0, 198.0],
];

const OPENCV_SHIFT_BOXES: [[f32; 4]; 2] =
    [[245.0, 115.0, 145.0, 165.0], [296.0, 131.0, 128.0, 183.0]];

fn assert_matches_opencv(frames: &[Picture], reference: &[[f32; 4]], label: &str) {
    let w = frames[0].width as f32;
    let h = frames[0].height as f32;
    let init = reference[0];
    let params = json!({
        "mode": "track",
        "smoothing": 0.0,
        "region": {
            "x": init[0] / w,
            "y": init[1] / h,
            "width": init[2] / w,
            "height": init[3] / h,
        }
    });
    let output = run_single_pass(&["tracker.onnx"], frames, &params);
    assert_eq!(output.timeline.len(), frames.len(), "{label}");
    for (index, ((_, slots), ref_box)) in output.timeline.iter().zip(reference).enumerate() {
        let obj0 = &slots[0];
        assert_eq!(obj0.present, 1.0, "{label} frame {index}");
        assert_eq!(obj0.class_id, None, "{label} frame {index}");
        for slot in &slots[1..] {
            assert_empty(slot);
        }
        let got_center = [obj0.center[0] * w, obj0.center[1] * h];
        let got_size = [obj0.size[0] * w, obj0.size[1] * h];
        let ref_center = [ref_box[0] + 0.5 * ref_box[2], ref_box[1] + 0.5 * ref_box[3]];
        assert!(
            (got_center[0] - ref_center[0]).abs() <= 2.0
                && (got_center[1] - ref_center[1]).abs() <= 2.0,
            "{label} frame {index}: center ({:.2}, {:.2}) vs OpenCV ({:.2}, {:.2})",
            got_center[0],
            got_center[1],
            ref_center[0],
            ref_center[1]
        );
        assert!(
            (got_size[0] - ref_box[2]).abs() <= 2.0 && (got_size[1] - ref_box[3]).abs() <= 2.0,
            "{label} frame {index}: size ({:.2}, {:.2}) vs OpenCV ({:.2}, {:.2})",
            got_size[0],
            got_size[1],
            ref_box[2],
            ref_box[3]
        );
    }
    assert_eq!(output.appearances.len(), 1, "{label}");
    assert_eq!(output.appearances[0].label.as_deref(), Some("obj0"));
}

#[test]
fn track_mode_matches_opencv_vittrack_on_pan_scale_and_shift_sequences() {
    let img = photo("one-face.jpg");

    let pan: Vec<Picture> = (0..8)
        .map(|step| img.window(64 - step * 8, 40 - step * 4, 384, 480))
        .collect();
    assert_matches_opencv(&pan, &OPENCV_PAN_BOXES, "pan");

    let scaled: Vec<Picture> = (0..6)
        .map(|step| img.scaled_center_crop(1.0 + 0.03 * step as f32, 384, 480))
        .collect();
    assert_matches_opencv(&scaled, &OPENCV_SCALE_BOXES, "scale");

    let shifted = vec![img.clone(), img.window(-40, -30, img.width, img.height)];
    assert_matches_opencv(&shifted, &OPENCV_SHIFT_BOXES, "shift");
}

#[test]
fn track_mode_recovers_after_ten_frame_black_occlusion() {
    let img = photo("one-face.jpg");
    let (w, h) = (384, 480);
    let mut frames = Vec::new();
    for step in 0..4 {
        frames.push(img.window(64 - step * 6, 40, w, h));
    }
    for _ in 0..10 {
        frames.push(Picture::black(w, h));
    }
    for step in 4..8 {
        frames.push(img.window(64 - step * 6, 40, w, h));
    }
    let params = json!({
        "mode": "track",
        "confidence": 0.45,
        "smoothing": 0.4,
        "region": {
            "x": 181.0 / w as f64,
            "y": 75.0 / h as f64,
            "width": 145.0 / w as f64,
            "height": 165.0 / h as f64,
        }
    });
    let output = run_single_pass(&["tracker.onnx"], &frames, &params);
    assert_eq!(output.timeline.len(), 18);
    for idx in 0..4 {
        assert_eq!(output.timeline[idx].1[0].present, 1.0, "before {idx}");
    }
    let last_before_center = output.timeline[3].1[0].center;
    let first_after_center = output.timeline[14].1[0].center;
    for idx in 4..14 {
        let slot = &output.timeline[idx].1[0];
        assert_eq!(slot.present, 0.0, "occluded {idx}");
        assert_eq!(slot.size, [0.0, 0.0], "occluded {idx}");
        assert_eq!(slot.class_id, None);
        let expected_center = if idx <= 8 {
            last_before_center
        } else {
            first_after_center
        };
        assert_eq!(slot.center, expected_center, "held center at {idx}");
    }
    for idx in 14..18 {
        let slot = &output.timeline[idx].1[0];
        assert_eq!(slot.present, 1.0, "re-acquired {idx}");
        assert!(
            slot.size[0] > 0.2 && slot.size[1] > 0.2,
            "re-acquired {idx}"
        );
    }
    assert_eq!(output.appearances.len(), 2);
    assert_eq!(output.appearances[0].label.as_deref(), Some("obj0"));
    assert_eq!(output.appearances[1].label.as_deref(), Some("obj0"));
}

#[test]
fn track_mode_merges_forward_and_backward_passes_deduplicating_start_frame() {
    let img = photo("one-face.jpg");
    let (w, h) = (384, 480);
    let frames: Vec<Picture> = (0..9)
        .map(|step| img.window(64 - step * 6, 40, w, h))
        .collect();
    let pick = 4usize;
    let pick_x = 181 + pick as i32 * 6;
    let params = json!({
        "mode": "track",
        "smoothing": 0.4,
        "region": {
            "x": f64::from(pick_x) / w as f64,
            "y": 75.0 / h as f64,
            "width": 145.0 / w as f64,
            "height": 165.0 / h as f64,
        }
    });
    let mut plugin = instance_with(&["tracker.onnx"]);
    let range_end = frames.len() as i64 * FRAME_TICKS;
    let pick_tick = pick as i64 * FRAME_TICKS;
    let passes = json!([
        { "start": pick_tick, "direction": "forward" },
        { "start": pick_tick, "direction": "backward" }
    ]);
    assert_eq!(
        plugin.begin(&context(range_end, &passes, h, &params)),
        status::OK,
        "{:?}",
        plugin.take().failure
    );
    assert_eq!(plugin.pass(0, 0), status::OK);
    for (idx, frame) in frames.iter().enumerate().skip(pick) {
        assert_eq!(
            plugin.video(
                idx as i64 * FRAME_TICKS,
                w as u32,
                h as u32,
                RGBA8,
                &frame.rgba
            ),
            status::OK
        );
    }
    assert_eq!(plugin.pass(1, 1), status::OK);
    for idx in (0..=pick).rev() {
        assert_eq!(
            plugin.video(
                idx as i64 * FRAME_TICKS,
                w as u32,
                h as u32,
                RGBA8,
                &frames[idx].rgba
            ),
            status::OK
        );
    }
    assert_eq!(plugin.end(), status::OK, "{:?}", plugin.take().failure);
    let output = decode_records(plugin.take().records);
    let times: Vec<i64> = output.timeline.iter().map(|(t, _)| *t).collect();
    assert_eq!(
        times,
        (0..9_i64).map(|i| i * FRAME_TICKS).collect::<Vec<_>>()
    );
    for (idx, (_, slots)) in output.timeline.iter().enumerate() {
        assert_eq!(slots[0].present, 1.0, "frame {idx}");
        let expected_cx = (181.0 + idx as f32 * 6.0 + 72.5) / w as f32;
        assert!(
            (slots[0].center[0] - expected_cx).abs() < 0.08,
            "frame {idx}: got {} expected ~{expected_cx}",
            slots[0].center[0]
        );
    }
    assert_eq!(output.appearances.len(), 1);
    assert_eq!(output.appearances[0].start, 0);
    assert_eq!(output.appearances[0].end, range_end);
}

#[test]
fn track_mode_refuses_missing_region_and_detect_only_params() {
    let valid_region = json!({ "x": 0.2, "y": 0.2, "width": 0.3, "height": 0.3 });
    let passes = json!([{ "start": 0, "direction": "forward" }]);
    let bad_cases = [
        json!({ "mode": "track" }),
        json!({ "mode": "track", "region": { "x": 0.9, "y": 0.2, "width": 0.2, "height": 0.2 } }),
        json!({ "mode": "track", "region": { "x": 0.2, "y": 0.2, "width": 0.01, "height": 0.2 } }),
        json!({ "mode": "track", "region": valid_region, "max_objects": 4 }),
        json!({ "mode": "track", "region": valid_region, "classes": ["person"] }),
    ];
    for params in bad_cases {
        let mut plugin = instance_with(&["tracker.onnx"]);
        let status = plugin.begin(&context(FRAME_TICKS, &passes, 320, &params));
        assert_eq!(status, status::FAILED, "expected failure for {params}");
        assert!(plugin.take().failure.is_some());
    }
}

#[test]
fn detect_mode_tracks_one_and_four_people_in_fixed_slots() {
    let one = photo("one-face.jpg");
    let one_seq: Vec<Picture> = (0..6)
        .map(|step| one.window(step * 4, 0, 480, 640))
        .collect();
    let one_out = run_single_pass(&["detector.onnx"], &one_seq, &json!({ "mode": "detect" }));
    assert_eq!(one_out.timeline.len(), 6);
    for (_, slots) in &one_out.timeline {
        assert_eq!(slots[0].present, 1.0);
        assert_eq!(slots[0].class_id, Some(0.0));
        assert!(slots[0].score >= 0.7);
        for slot in &slots[1..] {
            assert_empty(slot);
        }
    }
    assert_eq!(one_out.appearances.len(), 1);
    assert_eq!(one_out.appearances[0].label.as_deref(), Some("obj0:person"));

    let four = photo("four-faces.jpg");
    let four_seq: Vec<Picture> = (0..6)
        .map(|step| four.window(step * 4, 0, four.width - 24, four.height))
        .collect();
    let four_out = run_single_pass(
        &["detector.onnx"],
        &four_seq,
        &json!({ "mode": "detect", "classes": ["person"] }),
    );
    assert_eq!(four_out.timeline.len(), 6);
    let active_at_start: Vec<usize> = (0..SLOTS)
        .filter(|&s| four_out.timeline[0].1[s].present > 0.5)
        .collect();
    assert_eq!(active_at_start, vec![0, 1, 2, 3]);
    for (frame_idx, (_, slots)) in four_out.timeline.iter().enumerate() {
        let active: Vec<usize> = (0..SLOTS).filter(|&s| slots[s].present > 0.5).collect();
        assert_eq!(active, active_at_start, "stable slots at frame {frame_idx}");
        for &slot in &active {
            assert_eq!(slots[slot].class_id, Some(0.0));
        }
        for slot in &slots[4..SLOTS] {
            assert_empty(slot);
        }
    }
    let labels: Vec<&str> = four_out
        .appearances
        .iter()
        .filter_map(|a| a.label.as_deref())
        .collect();
    assert_eq!(
        labels,
        vec!["obj0:person", "obj1:person", "obj2:person", "obj3:person"]
    );
}

#[test]
fn detect_mode_filters_classes_caps_max_objects_and_refuses_bad_params() {
    let one = photo("one-face.jpg");
    let filtered = run_single_pass(
        &["detector.onnx"],
        &[one.clone(), one.clone()],
        &json!({ "mode": "detect", "classes": ["car"] }),
    );
    for (_, slots) in &filtered.timeline {
        for slot in slots {
            assert_empty(slot);
        }
    }
    assert_eq!(filtered.appearances, Vec::new());

    let four = photo("four-faces.jpg");
    let capped = run_single_pass(
        &["detector.onnx"],
        &[four.clone(), four.clone()],
        &json!({ "mode": "detect", "classes": ["person"], "max_objects": 2 }),
    );
    for (_, slots) in &capped.timeline {
        let present = slots.iter().filter(|s| s.present > 0.5).count();
        assert_eq!(present, 2);
    }

    let passes = json!([{ "start": 0, "direction": "forward" }]);
    let bad_cases = [
        json!({ "mode": "detect", "classes": ["unicorn"] }),
        json!({ "mode": "detect", "region": { "x": 0.2, "y": 0.2, "width": 0.3, "height": 0.3 } }),
        json!({ "mode": "detect", "max_objects": 0 }),
        json!({ "mode": "detect", "max_objects": 9 }),
        json!({ "mode": "unknown" }),
    ];
    for params in bad_cases {
        let mut plugin = instance_with(&["detector.onnx"]);
        let status = plugin.begin(&context(FRAME_TICKS, &passes, 320, &params));
        assert_eq!(status, status::FAILED, "expected failure for {params}");
        assert!(plugin.take().failure.is_some());
    }
}

#[test]
fn detect_mode_holds_nearest_center_and_clears_class_id_when_absent() {
    let one = photo("one-face.jpg");
    let frames = vec![
        one.clone(),
        one.clone(),
        Picture::black(one.width, one.height),
        Picture::black(one.width, one.height),
    ];
    let out = run_single_pass(&["detector.onnx"], &frames, &json!({ "mode": "detect" }));
    assert_eq!(out.timeline[1].1[0].present, 1.0);
    assert_eq!(out.timeline[1].1[0].class_id, Some(0.0));
    let held_center = out.timeline[1].1[0].center;
    for idx in 2..4 {
        let slot = &out.timeline[idx].1[0];
        assert_eq!(slot.present, 0.0);
        assert_eq!(slot.size, [0.0, 0.0]);
        assert_eq!(slot.class_id, None);
        assert_eq!(slot.center, held_center);
    }
}

#[test]
fn detect_mode_first_inference_gpu_failure_falls_back_to_cpu_under_auto_and_fails_under_gpu() {
    let picture = photo("one-face.jpg");
    let seq = vec![picture.clone(), picture];
    let cpu = run_single_pass(
        &["detector.onnx"],
        &seq,
        &json!({ "mode": "detect", "device": "cpu" }),
    );
    let gpu_hints = Some(GpuHints {
        allowed: true,
        preference: GpuPreference::Auto,
        adapter_class: AdapterClass::Discrete,
        backend: GpuBackend::Vulkan,
    });

    let _fault = fail_gpu_first_inference("simulated first-inference driver error");
    let (auto_out, logs) = run_single_pass_with_gpu_and_logs(
        &["detector.onnx"],
        &seq,
        &json!({ "mode": "detect", "device": "auto" }),
        gpu_hints,
    );
    assert_eq!(auto_out.timeline, cpu.timeline);
    assert_eq!(auto_out.appearances, cpu.appearances);
    let warnings: Vec<&str> = logs
        .iter()
        .filter(|(level, _)| *level == log_level::WARN)
        .map(|(_, message)| message.as_str())
        .collect();
    assert_eq!(warnings.len(), 1, "{logs:?}");
    assert!(
        warnings[0].contains("GPU inference failed") && warnings[0].contains("falling back to CPU"),
        "{warnings:?}"
    );

    let mut forced = instance_with(&["detector.onnx"]);
    forced.set_gpu(gpu_hints);
    let passes = json!([{ "start": 0, "direction": "forward" }]);
    assert_eq!(
        forced.begin(&context(
            FRAME_TICKS,
            &passes,
            seq[0].width.max(seq[0].height),
            &json!({ "mode": "detect", "device": "gpu" }),
        )),
        status::OK,
        "{:?}",
        forced.take().failure
    );
    assert_eq!(forced.pass(0, 0), status::OK);
    assert_eq!(
        forced.video(
            0,
            seq[0].width as u32,
            seq[0].height as u32,
            RGBA8,
            &seq[0].rgba,
        ),
        status::FAILED
    );
    let failure = forced.take().failure.expect("failure message");
    assert!(
        failure.contains("simulated first-inference driver error"),
        "{failure}"
    );
}

#[cfg(feature = "gpu")]
#[test]
fn detect_mode_gpu_matches_cpu_within_tight_tolerance() {
    let Some(_) = alpha2_plugin_gpu_test_support::hardware_gpu(
        env!("CARGO_PKG_NAME"),
        "detect_mode_gpu_matches_cpu_within_tight_tolerance",
    ) else {
        return;
    };
    let gpu_hints = Some(GpuHints {
        allowed: true,
        preference: GpuPreference::Auto,
        adapter_class: AdapterClass::Discrete,
        backend: GpuBackend::Vulkan,
    });
    for name in ["one-face.jpg", "four-faces.jpg"] {
        let picture = photo(name);
        let (cpu, _) = run_single_pass_with_gpu_and_logs(
            &["detector.onnx"],
            std::slice::from_ref(&picture),
            &json!({ "mode": "detect", "device": "cpu" }),
            None,
        );
        let (gpu, _) = run_single_pass_with_gpu_and_logs(
            &["detector.onnx"],
            std::slice::from_ref(&picture),
            &json!({ "mode": "detect", "device": "gpu" }),
            gpu_hints,
        );
        assert_eq!(cpu.timeline.len(), 1);
        assert_eq!(gpu.timeline.len(), 1);
        let cpu_slots = &cpu.timeline[0].1;
        let gpu_slots = &gpu.timeline[0].1;
        let cpu_active = cpu_slots.iter().filter(|s| s.present > 0.5).count();
        let gpu_active = gpu_slots.iter().filter(|s| s.present > 0.5).count();
        assert_eq!(cpu_active, gpu_active, "{name}");
        assert!(cpu_active >= 1, "{name}");
        for (slot_idx, (c, g)) in cpu_slots.iter().zip(gpu_slots).enumerate() {
            assert_eq!(c.present, g.present, "{name} slot {slot_idx}");
            assert_eq!(c.class_id, g.class_id, "{name} slot {slot_idx}");
            if c.present < 0.5 {
                continue;
            }
            assert!(
                (c.score - g.score).abs() <= 0.01,
                "{name} slot {slot_idx}: score {} vs {}",
                c.score,
                g.score
            );
            for axis in 0..2 {
                assert!(
                    (c.center[axis] - g.center[axis]).abs() <= 0.005,
                    "{name} slot {slot_idx}: center {:?} vs {:?}",
                    c.center,
                    g.center
                );
                assert!(
                    (c.size[axis] - g.size[axis]).abs() <= 0.005,
                    "{name} slot {slot_idx}: size {:?} vs {:?}",
                    c.size,
                    g.size
                );
            }
        }
        let cpu_labels: Vec<_> = cpu.appearances.iter().map(|a| &a.label).collect();
        let gpu_labels: Vec<_> = gpu.appearances.iter().map(|a| &a.label).collect();
        assert_eq!(cpu_labels, gpu_labels, "{name}");
    }
    let (auto_out, auto_logs) = run_single_pass_with_gpu_and_logs(
        &["detector.onnx"],
        &[photo("one-face.jpg")],
        &json!({ "mode": "detect", "device": "auto" }),
        gpu_hints,
    );
    assert_eq!(auto_out.timeline[0].1[0].present, 1.0);
    assert!(
        auto_logs.iter().all(|(level, _)| *level != log_level::WARN),
        "auto leg fell back to CPU: {auto_logs:?}"
    );
}
