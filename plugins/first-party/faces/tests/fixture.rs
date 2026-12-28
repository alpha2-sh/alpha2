//! The plugin over two public-domain photographs, as stills and as frame sequences made from them.

#![expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    reason = "frame sizes and indices far inside every number type; values compared are copied"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use alpha2_plugin_abi::records::Record;
use alpha2_plugin_abi::{log_level, status};
use alpha2_plugin_sdk::testing::{Instance, fail_gpu_first_inference};
use alpha2_plugin_sdk::{AdapterClass, GpuBackend, GpuHints, GpuPreference};
use serde_json::{Value, json};

const SLOTS: usize = 8;
const POINTS_PER_SLOT: usize = 7;
const SCALARS_PER_SLOT: usize = 3;
const OUTLINE_POINTS: usize = 36;
const FIRST_OUTLINE_OUTPUT: u16 = 2;
const TICKS_PER_SECOND: i64 = 120_000;
const FRAME_TICKS: i64 = TICKS_PER_SECOND / 10;
const RGBA8: u32 = 0;
const LUMA8: u32 = 1;
/// Fractions of the frame; the reference run resamples with `OpenCV` and decodes with libjpeg.
const REFERENCE_TOLERANCE: f32 = 0.01;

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
                if sx >= 0 && sy >= 0 && (sx as usize) < self.width && (sy as usize) < self.height {
                    let from = (sy as usize * self.width + sx as usize) * 4;
                    let to = (y * width + x) * 4;
                    rgba[to..to + 4].copy_from_slice(&self.rgba[from..from + 4]);
                }
            }
        }
        Self {
            width,
            height,
            rgba,
        }
    }

    fn black(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            rgba: [0, 0, 0, 255].repeat(width * height),
        }
    }
}

fn instance() -> Instance {
    let resources = ["detector.onnx", "landmarks.tflite"]
        .into_iter()
        .map(|name| {
            let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join(name);
            (name.to_owned(), std::fs::read(path).expect("model"))
        })
        .collect::<HashMap<_, _>>();
    // SAFETY: the table is this crate's own static.
    unsafe { Instance::new(alpha2_plugin_faces::alpha2_plugin_v1(), resources) }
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

#[derive(Clone, Debug, PartialEq)]
struct Slot {
    points: [[f32; 2]; POINTS_PER_SLOT],
    present: f32,
    score: f32,
    roll: f32,
    outline: Option<Vec<[f32; 2]>>,
}

impl Slot {
    fn center(&self) -> [f32; 2] {
        self.points[0]
    }
    fn size(&self) -> [f32; 2] {
        self.points[1]
    }
}

type Timeline = Vec<(i64, Vec<Slot>)>;

fn run(frames: &[Picture], params: &Value) -> Timeline {
    run_records(frames, params).1
}

fn run_records(frames: &[Picture], params: &Value) -> (Vec<Record>, Timeline) {
    let (records, timeline, _) = run_records_with_gpu_and_logs(frames, params, None);
    (records, timeline)
}

fn run_records_with_gpu_and_logs(
    frames: &[Picture],
    params: &Value,
    gpu: Option<GpuHints>,
) -> (Vec<Record>, Timeline, Vec<(u32, String)>) {
    let mut plugin = instance();
    plugin.set_gpu(gpu);
    let size = frames
        .iter()
        .map(|f| f.width.max(f.height))
        .max()
        .unwrap_or(0);
    let begun = plugin.begin(&context(frames.len(), size, params));
    assert_eq!(begun, status::OK, "{:?}", plugin.take().failure);
    let mut logs = plugin.take().logs;
    assert_eq!(plugin.pass(0, 0), status::OK);
    for (index, frame) in frames.iter().enumerate() {
        let time = index as i64 * FRAME_TICKS;
        let delivered = plugin.video(
            time,
            frame.width as u32,
            frame.height as u32,
            RGBA8,
            &frame.rgba,
        );
        assert_eq!(delivered, status::OK, "{:?}", plugin.take().failure);
        let received = plugin.take();
        logs.extend(received.logs);
        assert!(received.records.is_empty(), "values wait for the end");
    }
    assert_eq!(plugin.end(), status::OK, "{:?}", plugin.take().failure);
    let received = plugin.take();
    logs.extend(received.logs);
    let records = received.records;
    let mut points: Vec<(i64, Vec<f32>)> = Vec::new();
    let mut scalars: Vec<(i64, Vec<f32>)> = Vec::new();
    let mut outlines: HashMap<(usize, i64), Vec<[f32; 2]>> = HashMap::new();
    for record in records.clone() {
        let Record::Sample {
            output,
            time,
            values,
        } = record
        else {
            panic!("samples only");
        };
        let values: Vec<f32> = values
            .into_iter()
            .map(|v| v.expect("no value is lost"))
            .collect();
        match output {
            0 => points.push((time, values)),
            1 => scalars.push((time, values)),
            outline
                if (FIRST_OUTLINE_OUTPUT..FIRST_OUTLINE_OUTPUT + SLOTS as u16)
                    .contains(&outline) =>
            {
                assert_eq!(values.len(), OUTLINE_POINTS * 2);
                let slot = (outline - FIRST_OUTLINE_OUTPUT) as usize;
                let at = values.chunks(2).map(|p| [p[0], p[1]]).collect();
                assert!(outlines.insert((slot, time), at).is_none(), "one per time");
            }
            other => panic!("output {other}"),
        }
    }
    assert_eq!(points.len(), scalars.len());
    let timeline = points
        .into_iter()
        .zip(scalars)
        .map(|((time, points), (at, scalars))| {
            assert_eq!(time, at, "both outputs share the time grid");
            assert_eq!(points.len(), SLOTS * POINTS_PER_SLOT * 2);
            assert_eq!(scalars.len(), SLOTS * SCALARS_PER_SLOT);
            let slots = (0..SLOTS)
                .map(|slot| {
                    let mut p = [[0.0; 2]; POINTS_PER_SLOT];
                    for (index, point) in p.iter_mut().enumerate() {
                        let at = (slot * POINTS_PER_SLOT + index) * 2;
                        *point = [points[at], points[at + 1]];
                    }
                    let s = &scalars[slot * SCALARS_PER_SLOT..(slot + 1) * SCALARS_PER_SLOT];
                    Slot {
                        points: p,
                        present: s[0],
                        score: s[1],
                        roll: s[2],
                        outline: outlines.remove(&(slot, time)),
                    }
                })
                .collect();
            (time, slots)
        })
        .collect();
    assert!(outlines.is_empty(), "outlines only at the faces' times");
    (records, timeline, logs)
}

fn near(a: [f32; 2], b: [f32; 2], tolerance: f32) -> bool {
    (a[0] - b[0]).abs() <= tolerance && (a[1] - b[1]).abs() <= tolerance
}

fn assert_empty(slot: &Slot) {
    assert_eq!(slot.present, 0.0, "{slot:?}");
    assert_eq!(slot.score, 0.0, "{slot:?}");
    assert_eq!(slot.size(), [0.0, 0.0], "{slot:?}");
}

/// `OpenCV` 5.1's `FaceDetectorYN` on the same files: centre, size, right eye, left eye, nose.
const ONE_FACE: [[f32; 2]; 5] = [
    [0.6147, 0.2743],
    [0.1666, 0.1741],
    [0.5680, 0.2562],
    [0.6455, 0.2545],
    [0.6025, 0.2893],
];
const FOUR_FACES: [[[f32; 2]; 2]; 4] = [
    [[0.2177, 0.1311], [0.0569, 0.0904]],
    [[0.4251, 0.1416], [0.0593, 0.0993]],
    [[0.6213, 0.1369], [0.0524, 0.0873]],
    [[0.8006, 0.1539], [0.0520, 0.0808]],
];

#[test]
fn one_face_in_a_still_is_where_the_reference_detector_finds_it() {
    let timeline = run(&[photo("one-face.jpg")], &json!({}));
    assert_eq!(timeline.len(), 1);
    let (time, slots) = &timeline[0];
    assert_eq!(*time, 0);
    let face = &slots[0];
    assert_eq!(face.present, 1.0);
    assert!(face.score > 0.9, "{face:?}");
    for (index, expected) in ONE_FACE.iter().enumerate() {
        assert!(
            near(face.points[index], *expected, REFERENCE_TOLERANCE),
            "{index}: {face:?}"
        );
    }
    assert!(face.roll.abs() < 5.0, "{face:?}");
    for slot in &slots[1..] {
        assert_empty(slot);
        assert_eq!(slot.center(), [0.5, 0.5]);
    }
}

#[test]
fn four_faces_in_a_still_are_each_in_a_slot_where_the_reference_finds_them() {
    let timeline = run(&[photo("four-faces.jpg")], &json!({}));
    let slots = &timeline[0].1;
    for [center, size] in FOUR_FACES {
        let found: Vec<&Slot> = slots
            .iter()
            .filter(|slot| slot.present == 1.0 && near(slot.center(), center, REFERENCE_TOLERANCE))
            .collect();
        assert_eq!(found.len(), 1, "{center:?}: {slots:?}");
        assert!(
            near(found[0].size(), size, REFERENCE_TOLERANCE),
            "{found:?}"
        );
    }
    assert_eq!(
        slots.iter().filter(|slot| slot.present == 1.0).count(),
        4,
        "{slots:?}"
    );
}

#[test]
fn max_faces_keeps_the_most_certain() {
    let all = run(&[photo("four-faces.jpg")], &json!({}));
    let two = run(&[photo("four-faces.jpg")], &json!({ "max_faces": 2 }));
    let mut scores: Vec<f32> = all[0].1.iter().map(|slot| slot.score).collect();
    scores.sort_by(|a, b| b.total_cmp(a));
    let mut kept: Vec<f32> = two[0].1.iter().map(|slot| slot.score).collect();
    kept.sort_by(|a, b| b.total_cmp(a));
    assert_eq!(kept[..2], scores[..2]);
    assert!(two[0].1[2..].iter().all(|slot| slot.present == 0.0));
}

fn panning(frames: usize, step: isize) -> Vec<Picture> {
    let picture = photo("four-faces.jpg");
    (0..frames)
        .map(|index| picture.window(index as isize * step - 40, 0, 480, 360))
        .collect()
}

#[test]
fn faces_moving_through_frames_keep_their_slots() {
    let timeline = run(&panning(12, 4), &json!({}));
    assert_eq!(timeline.len(), 12);
    let holders = |slots: &[Slot]| -> Vec<usize> {
        let mut present: Vec<(f32, usize)> = slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.present == 1.0)
            .map(|(index, slot)| (slot.center()[0], index))
            .collect();
        present.sort_by(|a, b| a.0.total_cmp(&b.0));
        present.into_iter().map(|(_, index)| index).collect()
    };
    let first = holders(&timeline[0].1);
    assert!(first.len() >= 2, "{first:?}");
    for (time, slots) in &timeline {
        assert_eq!(holders(slots), first, "at {time}");
    }
    let moved = |slot: usize| timeline[0].1[slot].center()[0] - timeline[11].1[slot].center()[0];
    for &slot in &first {
        let shift = 44.0 / 480.0;
        assert!(
            (moved(slot) - shift).abs() < 0.01,
            "slot {slot} moved {}",
            moved(slot)
        );
    }
}

#[test]
fn a_slot_freed_by_a_face_that_left_holds_the_next_face() {
    let one = photo("one-face.jpg").window(0, 0, 640, 512);
    let four = photo("four-faces.jpg");
    let mut frames = vec![one; 5];
    frames.extend(vec![Picture::black(640, 512); 12]);
    frames.extend(vec![four; 5]);
    let timeline = run(&frames, &json!({}));
    assert_eq!(timeline.len(), frames.len());
    assert_eq!(timeline[0].1[0].present, 1.0);
    assert!(timeline[0].1[1..].iter().all(|slot| slot.present == 0.0));
    for (index, (_, slots)) in timeline.iter().enumerate().take(17).skip(5) {
        for slot in slots {
            assert_empty(slot);
        }
        let nearest = if index - 4 <= 17 - index { 4 } else { 17 };
        assert!(
            near(slots[0].center(), timeline[nearest].1[0].center(), 1e-6),
            "{index}"
        );
    }
    let last = &timeline[frames.len() - 1].1;
    let held: Vec<usize> = (0..SLOTS)
        .filter(|&slot| last[slot].present == 1.0)
        .collect();
    assert_eq!(held, vec![0, 1, 2, 3]);
    assert!(
        near(timeline[5].1[1].center(), last[1].center(), 1e-6),
        "an empty slot waits at its next face"
    );
}

#[test]
fn a_face_missed_for_a_few_samples_keeps_its_box() {
    let one = photo("one-face.jpg").window(0, 0, 640, 512);
    for missed in [1, 3] {
        let mut frames = vec![one.clone(); 5];
        frames.extend(vec![Picture::black(640, 512); missed]);
        frames.extend(vec![one.clone(); 5]);
        let timeline = run(&frames, &json!({}));
        let seen = &timeline[4].1[0];
        for (_, slots) in &timeline[5..5 + missed] {
            let held = &slots[0];
            assert_eq!(held.present, 1.0);
            assert_eq!(held.score, 0.0);
            for (point, seen) in held.points.iter().zip(&seen.points) {
                assert!(near(*point, *seen, 1e-3), "{point:?} {seen:?}");
            }
        }
        assert!(timeline[5 + missed].1[0].score > 0.0);
    }
}

#[test]
fn the_same_frames_give_the_same_values() {
    let frames = panning(4, 6);
    assert_eq!(
        run(&frames, &json!({ "smoothing": 0.8 })),
        run(&frames, &json!({ "smoothing": 0.8 }))
    );
}

#[test]
fn values_have_four_decimals() {
    for (_, slots) in run(&panning(3, 5), &json!({})) {
        for slot in slots {
            let values = slot
                .points
                .iter()
                .flatten()
                .chain([&slot.score, &slot.roll]);
            for &value in values {
                let scaled = f64::from(value) * 1e4;
                assert!((scaled - scaled.round()).abs() < 1e-2, "{value}");
            }
        }
    }
}

#[test]
fn params_outside_the_schema_fail_begin_naming_the_param() {
    for (params, named) in [
        (json!({ "max_faces": 2.5 }), "params.max_faces"),
        (json!({ "max_faces": 9 }), "params.max_faces"),
        (json!({ "min_score": 0.1 }), "params.min_score"),
        (json!({ "smoothing": "high" }), "params.smoothing"),
        (json!({ "faces": 2 }), "params.faces"),
        (json!({ "contours": "yes" }), "params.contours"),
        (
            json!({ "contours": true, "smoothing": 2 }),
            "params.smoothing",
        ),
    ] {
        let mut plugin = instance();
        assert_eq!(
            plugin.begin(&context(1, 640, &params)),
            status::FAILED,
            "{params}"
        );
        let failure = plugin.take().failure.expect("a message");
        assert!(failure.contains(named), "{failure}");
    }
}

#[test]
fn a_luma_frame_fails_the_run() {
    let mut plugin = instance();
    assert_eq!(plugin.begin(&context(1, 4, &json!({}))), status::OK);
    assert_eq!(plugin.pass(0, 0), status::OK);
    assert_eq!(plugin.video(0, 4, 4, LUMA8, &[0; 16]), status::FAILED);
}

fn outline_encloses(outline: &[[f32; 2]], point: [f32; 2]) -> bool {
    let mut inside = false;
    for (index, a) in outline.iter().enumerate() {
        let b = outline[(index + 1) % outline.len()];
        if (a[1] > point[1]) != (b[1] > point[1])
            && point[0] < a[0] + (point[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            inside = !inside;
        }
    }
    inside
}

fn clockwise_area_on_the_picture(outline: &[[f32; 2]], aspect: f32) -> f32 {
    let mut twice = 0.0;
    for (index, a) in outline.iter().enumerate() {
        let b = outline[(index + 1) % outline.len()];
        twice += (a[0] * b[1] - b[0] * a[1]) * aspect;
    }
    0.5 * twice
}

#[test]
fn without_contours_no_outline_is_emitted_and_with_them_the_other_values_are_the_same() {
    let frames = panning(4, 6);
    let (off, plain) = run_records(&frames, &json!({}));
    let (explicit_off, _) = run_records(&frames, &json!({ "contours": false }));
    let (on, traced) = run_records(&frames, &json!({ "contours": true }));
    assert_eq!(off, explicit_off);
    let faces_and_presence: Vec<Record> = on
        .into_iter()
        .filter(|record| matches!(record, Record::Sample { output: 0 | 1, .. }))
        .collect();
    assert_eq!(faces_and_presence, off);
    for (_, slots) in &plain {
        assert!(slots.iter().all(|slot| slot.outline.is_none()));
    }
    for (_, slots) in &traced {
        assert!(slots.iter().all(|slot| slot.outline.is_some()));
    }
}

#[test]
fn each_face_outline_goes_round_the_face_clockwise_near_its_box() {
    for name in ["one-face.jpg", "four-faces.jpg"] {
        let picture = photo(name);
        let aspect = picture.width as f32 / picture.height as f32;
        let timeline = run(&[picture], &json!({ "contours": true }));
        let slots = &timeline[0].1;
        for slot in slots.iter().filter(|slot| slot.present == 1.0) {
            let outline = slot.outline.as_ref().expect("an outline");
            for inner in &slot.points[2..] {
                assert!(outline_encloses(outline, *inner), "{name}: {slot:?}");
            }
            let (center, size) = (slot.center(), slot.size());
            for point in outline {
                for axis in 0..2 {
                    assert!(
                        (point[axis] - center[axis]).abs() <= size[axis],
                        "{name}: {point:?} far outside the box of {slot:?}"
                    );
                }
            }
            let area = clockwise_area_on_the_picture(outline, aspect);
            let box_area = size[0] * size[1] * aspect;
            assert!(
                area > 0.4 * box_area && area < 1.6 * box_area,
                "{name}: area {area}, box {box_area}"
            );
            assert!(
                outline[0][1] < slot.points[2][1] && outline[18][1] > slot.points[6][1],
                "{name}: starts above the eyes and passes below the mouth"
            );
        }
        for slot in slots.iter().filter(|slot| slot.present == 0.0) {
            let outline = slot.outline.as_ref().expect("an outline");
            assert!(outline.iter().all(|&point| point == slot.center()));
        }
    }
}

#[test]
fn an_empty_slot_outline_sits_at_its_centre_between_faces() {
    let one = photo("one-face.jpg").window(0, 0, 640, 512);
    let mut frames = vec![one.clone(); 3];
    frames.extend(vec![Picture::black(640, 512); 12]);
    frames.extend(vec![one; 3]);
    let timeline = run(&frames, &json!({ "contours": true }));
    for (index, (_, slots)) in timeline.iter().enumerate() {
        let slot = &slots[0];
        let outline = slot.outline.as_ref().expect("an outline");
        if (3..15).contains(&index) {
            assert_eq!(slot.present, 0.0);
            assert!(
                outline.iter().all(|&point| point == slot.center()),
                "{index}"
            );
        } else {
            assert_eq!(slot.present, 1.0);
            assert!(outline_encloses(outline, slot.center()), "{index}");
        }
    }
}

#[test]
fn an_outline_is_held_between_two_detections() {
    let one = photo("one-face.jpg").window(0, 0, 640, 512);
    let mut frames = vec![one.clone(); 3];
    frames.extend(vec![Picture::black(640, 512); 3]);
    frames.extend(vec![one; 3]);
    let timeline = run(&frames, &json!({ "contours": true }));
    let seen = timeline[2].1[0].outline.clone().expect("an outline");
    for (index, (_, slots)) in timeline.iter().enumerate() {
        let outline = slots[0].outline.as_ref().expect("an outline");
        for (point, seen) in outline.iter().zip(&seen) {
            assert!(near(*point, *seen, 1e-3), "{index}: {point:?} {seen:?}");
        }
    }
}

#[test]
fn first_inference_gpu_failure_falls_back_to_cpu_under_auto_and_fails_under_gpu() {
    let picture = photo("one-face.jpg");
    let seq = vec![picture.clone(), picture];
    let cpu = run(&seq, &json!({ "contours": false, "device": "cpu" }));
    let gpu_hints = Some(GpuHints {
        allowed: true,
        preference: GpuPreference::Auto,
        adapter_class: AdapterClass::Discrete,
        backend: GpuBackend::Vulkan,
    });

    let _fault = fail_gpu_first_inference("simulated first-inference driver error");
    let (_, auto_timeline, logs) = run_records_with_gpu_and_logs(
        &seq,
        &json!({ "contours": false, "device": "auto" }),
        gpu_hints,
    );
    assert_eq!(auto_timeline, cpu);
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

    let mut forced = instance();
    forced.set_gpu(gpu_hints);
    assert_eq!(
        forced.begin(&context(
            1,
            seq[0].width.max(seq[0].height),
            &json!({ "contours": false, "device": "gpu" }),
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
fn gpu_matches_cpu_for_detector_and_face_mesh_contours() {
    let Some(_) = alpha2_plugin_gpu_test_support::hardware_gpu(
        env!("CARGO_PKG_NAME"),
        "gpu_matches_cpu_for_detector_and_face_mesh_contours",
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
        for contours in [false, true] {
            let (_, cpu, _) = run_records_with_gpu_and_logs(
                std::slice::from_ref(&picture),
                &json!({ "contours": contours, "device": "cpu" }),
                None,
            );
            let (_, gpu, _) = run_records_with_gpu_and_logs(
                std::slice::from_ref(&picture),
                &json!({ "contours": contours, "device": "gpu" }),
                gpu_hints,
            );
            assert_eq!(cpu.len(), 1);
            assert_eq!(gpu.len(), 1);
            let cpu_slots = &cpu[0].1;
            let gpu_slots = &gpu[0].1;
            let cpu_count = cpu_slots.iter().filter(|s| s.present == 1.0).count();
            let gpu_count = gpu_slots.iter().filter(|s| s.present == 1.0).count();
            assert_eq!(cpu_count, gpu_count, "{name} contours={contours}");
            assert!(cpu_count >= 1, "{name}");
            for (slot_idx, (c, g)) in cpu_slots.iter().zip(gpu_slots).enumerate() {
                assert_eq!(c.present, g.present, "{name} slot {slot_idx}");
                if c.present == 0.0 {
                    continue;
                }
                assert!(
                    (c.score - g.score).abs() <= 0.01,
                    "{name} slot {slot_idx}: score {} vs {}",
                    c.score,
                    g.score
                );
                assert!(
                    (c.roll - g.roll).abs() <= 1.0,
                    "{name} slot {slot_idx}: roll {} vs {}",
                    c.roll,
                    g.roll
                );
                for (pt_idx, (&cp, &gp)) in c.points.iter().zip(&g.points).enumerate() {
                    assert!(
                        near(cp, gp, 0.005),
                        "{name} slot {slot_idx} pt {pt_idx}: {cp:?} vs {gp:?}"
                    );
                }
                if contours {
                    let co = c.outline.as_ref().expect("cpu outline");
                    let go = g.outline.as_ref().expect("gpu outline");
                    assert_eq!(co.len(), go.len());
                    for (ov_idx, (&cp, &gp)) in co.iter().zip(go).enumerate() {
                        assert!(
                            near(cp, gp, 0.005),
                            "{name} slot {slot_idx} outline {ov_idx}: {cp:?} vs {gp:?}"
                        );
                    }
                }
            }
        }
    }
    let (_, auto_timeline, auto_logs) = run_records_with_gpu_and_logs(
        &[photo("one-face.jpg")],
        &json!({ "contours": true, "device": "auto" }),
        gpu_hints,
    );
    assert_eq!(auto_timeline[0].1[0].present, 1.0);
    assert!(
        auto_logs.iter().all(|(level, _)| *level != log_level::WARN),
        "auto leg fell back to CPU: {auto_logs:?}"
    );
}
