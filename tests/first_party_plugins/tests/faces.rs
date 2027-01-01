//! The packed faces plugin's tracks and outlines, as wasm and native, and masks bound to them.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use alpha2_engine::extract::{
    ExtractSession, FrameFrom, Need, SuppliedAudio, SuppliedFrame, Supplier, drive,
};
use alpha2_engine::{EngineProject, FrameProvider, FrameRenderer};
use alpha2_first_party_plugins::{MANIFEST_SHA256, Packed, native_allowed, packed, probed_gpu};
use alpha2_host_plugins::{
    Fetch, Fetched, GpuPolicy, LoadRequest, PluginError, Policy, load, parse_manifest,
};
use alpha2_media::stills::decode_still;
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::{DataSet, DataValues, Project};
use alpha2_render::{CpuImage, CpuRenderer, CpuSource, RenderSize, SourceView};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const WIDTH: u32 = 480;
const HEIGHT: u32 = 360;
const FRAMES: i64 = 24;
const FRAME_TICKS: i64 = 4_000;
const PAN_PIXELS_PER_SAMPLE: i64 = 4;
const GRID_FPS: i64 = 10;
const GRID_TICKS: i64 = 12_000;
const SAMPLES: i64 = 8;
const SLOTS: usize = 8;
const VALUES_PER_SLOT: usize = 14;
const PRESENCE_PER_SLOT: usize = 3;
const OUTLINE_POINTS: usize = 36;
const CANVAS: (u32, u32) = (640, 360);
const BLANK_FROM_FRAME: i64 = 12;
const HELD_TICK: i64 = 2 * GRID_TICKS;
const EMPTY_TICK: i64 = 6 * GRID_TICKS;
const EDGE_DISTANCE: f64 = 1.5;
/// The plugin's last decimal: tract's wasm and native kernels may round a sum differently.
const ROUNDING: f32 = 1e-4 + 1e-6;

struct Panned {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    blank_from: i64,
}

impl Panned {
    fn open(blank_from: i64) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fixtures/photos/four-faces.jpg");
        let still = decode_still(&std::fs::read(path).expect("photo")).expect("decodes");
        Self {
            width: still.info.width as usize,
            height: still.info.height as usize,
            rgba: still.rgba,
            blank_from,
        }
    }

    fn picture(&self, index: i64) -> Vec<u8> {
        let left = index * FRAME_TICKS * PAN_PIXELS_PER_SAMPLE / GRID_TICKS;
        let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
        for y in 0..HEIGHT as usize {
            for x in 0..WIDTH as usize {
                let source = usize::try_from(left).expect("panned right") + x;
                if index < self.blank_from && source < self.width && y < self.height {
                    let at = (y * self.width + source) * 4;
                    rgba.extend_from_slice(&self.rgba[at..at + 4]);
                } else {
                    rgba.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        rgba
    }
}

impl Supplier for Panned {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        let Need::SourceFrame {
            from: FrameFrom::Start(time),
            ..
        } = need
        else {
            return Err("not the source frame shown at a grid time".to_owned());
        };
        let index = time.ticks() / FRAME_TICKS;
        Ok((0..FRAMES).contains(&index).then(|| SuppliedFrame {
            pts: MediaTime(index * FRAME_TICKS),
            shown_from: MediaTime(index * FRAME_TICKS),
            width: WIDTH,
            height: HEIGHT,
            rgba: self.picture(index),
        }))
    }

    fn audio(&mut self, _need: &Need) -> Result<SuppliedAudio, String> {
        Err("no audio".to_owned())
    }
}

fn project(data: &[DataSet], compositions: &Value, clips: &Value) -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": CANVAS.0, "height": CANVAS.1,
                          "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000,
                          "background": { "red": 0.0, "green": 0.0, "blue": 0.0 } },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4",
                          "fingerprint": { "streams": { "video": { "width": WIDTH, "height": HEIGHT } } } }],
            "data": data,
            "compositions": compositions,
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
        })
        .to_string(),
    )
    .expect("project")
}

fn outputs(contours: bool) -> serde_json::Value {
    let mut outputs = json!({ "faces": "faces", "presence": "faces-presence" });
    if contours {
        for slot in 0..SLOTS {
            outputs[format!("oval{slot}")] = json!(format!("faces-oval-{slot}"));
        }
    } else {
        outputs["oval0"] = json!("faces-oval-0");
    }
    outputs
}

fn faces(policy: &Policy, contours: bool) -> Vec<DataSet> {
    faces_of(policy, contours, Panned::open(FRAMES))
}

fn faces_of(policy: &Policy, contours: bool, footage: Panned) -> Vec<DataSet> {
    faces_with_params(policy, contours, &json!({ "contours": contours }), footage)
}

fn faces_with_params(
    policy: &Policy,
    contours: bool,
    params: &serde_json::Value,
    mut footage: Panned,
) -> Vec<DataSet> {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("faces").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest");
    let mut plugin = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params.as_object().expect("params"),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut Packed("faces"),
        &CancelToken::default(),
    )
    .expect("plugin loads");
    let request = serde_json::from_value(json!({
        "extractor": "alpha2.faces", "version": 1, "params": params,
        "input": {
            "from": "source", "source_id": "v", "size": WIDTH,
            "frame_rate": { "num": GRID_FPS, "den": 1 },
            "range": { "start": 0, "end": FRAMES * FRAME_TICKS },
            "passes": [{ "start": 0, "direction": "forward" }]
        },
        "outputs": outputs(contours)
    }))
    .expect("request");
    let session = ExtractSession::new(
        &project(&[], &json!([]), &json!([])),
        &manifest.descriptor,
        request,
    )
    .expect("session");
    let mut sets = drive(session, &mut plugin, &mut footage).expect("run");
    sets.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    sets
}

fn set<'a>(sets: &'a [DataSet], id: &str) -> &'a DataSet {
    sets.iter()
        .find(|set| set.id.as_str() == id)
        .unwrap_or_else(|| panic!("no data set {id}"))
}

fn encloses(outline: &[f32], point: [f32; 2]) -> bool {
    let corners: Vec<[f32; 2]> = outline.chunks(2).map(|p| [p[0], p[1]]).collect();
    let mut inside = false;
    for (index, a) in corners.iter().enumerate() {
        let b = corners[(index + 1) % corners.len()];
        if (a[1] > point[1]) != (b[1] > point[1])
            && point[0] < a[0] + (point[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
        {
            inside = !inside;
        }
    }
    inside
}

fn samples(set: &DataSet) -> (Vec<i64>, Vec<f32>) {
    let (DataValues::Points(samples) | DataValues::Scalars(samples)) = &set.values else {
        panic!("sampled data");
    };
    (
        samples.times.iter().map(|time| time.ticks()).collect(),
        samples
            .values
            .iter()
            .map(|value| value.expect("no value is lost"))
            .collect(),
    )
}

#[test]
fn the_faces_plugin_follows_and_traces_the_same_faces_alike_as_wasm_and_native() {
    let [wasm, native] = [
        Policy::default(),
        Policy {
            allow_native: true,
            ..Policy::default()
        },
    ]
    .map(|policy| faces(&policy, true));
    assert_eq!(wasm.len(), 2 + SLOTS);
    for (from_wasm, from_native) in wasm.iter().zip(&native) {
        assert_eq!(from_wasm.id, from_native.id);
        let (times, values) = samples(from_wasm);
        let (native_times, native_values) = samples(from_native);
        assert_eq!(times, native_times);
        assert_eq!(values.len(), native_values.len());
        for (index, (a, b)) in values.iter().zip(&native_values).enumerate() {
            assert!(
                (a - b).abs() <= ROUNDING,
                "{} value {index}: wasm {a}, native {b}",
                from_wasm.id.as_str()
            );
        }
    }
    let (times, presence) = samples(set(&wasm, "faces-presence"));
    assert_eq!(
        times,
        (0..SAMPLES)
            .map(|index| index * GRID_TICKS)
            .collect::<Vec<_>>()
    );
    let held = |sample: &[f32]| -> Vec<usize> {
        (0..SLOTS)
            .filter(|&slot| sample[slot * PRESENCE_PER_SLOT] > 0.5)
            .collect()
    };
    let first = held(&presence[..SLOTS * PRESENCE_PER_SLOT]);
    assert_eq!(first.len(), 3, "{presence:?}");
    for sample in presence.chunks(SLOTS * PRESENCE_PER_SLOT) {
        assert_eq!(held(sample), first);
    }
    let (_, points) = samples(set(&wasm, "faces"));
    for &slot in &first {
        let (outline_times, outlines) = samples(set(&wasm, &format!("faces-oval-{slot}")));
        assert_eq!(outline_times, times);
        for (frame, outline) in outlines.chunks(OUTLINE_POINTS * 2).enumerate() {
            let at = (frame * SLOTS + slot) * VALUES_PER_SLOT;
            let center = [points[at], points[at + 1]];
            assert!(encloses(outline, center), "slot {slot} at frame {frame}");
        }
    }
}

#[test]
fn without_contours_the_outline_sets_are_empty_and_the_faces_are_the_same() {
    let traced = faces(&Policy::default(), true);
    let plain = faces(&Policy::default(), false);
    assert_eq!(plain.len(), 3);
    for id in ["faces", "faces-presence"] {
        assert_eq!(set(&plain, id).values, set(&traced, id).values, "{id}");
    }
    let (times, values) = samples(set(&plain, "faces-oval-0"));
    assert!(times.is_empty() && values.is_empty());
}

struct CountingFetch {
    inner: Packed,
    urls: Vec<String>,
}

impl Fetch for CountingFetch {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        self.urls.push(url.to_owned());
        self.inner.fetch(url, sha256, bytes)
    }
}

#[test]
fn the_landmark_model_is_fetched_only_for_contours() {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("faces").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest");
    let landmarks = manifest
        .resources
        .iter()
        .find(|resource| resource.name == "landmarks.tflite")
        .and_then(|resource| resource.pinned())
        .expect("a pinned landmarks.tflite");
    assert!(landmarks.lazy);
    assert_eq!(
        serde_json::to_value(&landmarks.when).expect("when"),
        json!({ "contours": [true] })
    );
    for (params, fetched) in [
        (json!({}), false),
        (json!({ "contours": false }), false),
        (json!({ "contours": true }), true),
    ] {
        let mut fetch = CountingFetch {
            inner: Packed("faces"),
            urls: Vec::new(),
        };
        load(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: params.as_object().expect("params"),
                supplied: &BTreeMap::new(),
            },
            &Policy::default(),
            &mut fetch,
            &CancelToken::default(),
        )
        .expect("plugin loads");
        let landmarks = fetch
            .urls
            .iter()
            .any(|url| url.ends_with("landmarks.tflite"));
        let detector = fetch.urls.iter().any(|url| url.ends_with("detector.onnx"));
        assert_eq!(landmarks, fetched, "{params}: {:?}", fetch.urls);
        assert!(detector, "{params}: {:?}", fetch.urls);
    }
}

fn blanked_faces(policy: &Policy) -> Vec<DataSet> {
    faces_of(policy, true, Panned::open(BLANK_FROM_FRAME))
}

fn sample_at(set: &DataSet, tick: i64) -> Vec<f32> {
    let (times, values) = samples(set);
    let index = times
        .iter()
        .position(|&time| time == tick)
        .unwrap_or_else(|| panic!("{} has no sample at {tick}", set.id.as_str()));
    let width = values.len() / times.len();
    values[index * width..(index + 1) * width].to_vec()
}

fn present(sets: &[DataSet], slot: usize, tick: i64) -> bool {
    sample_at(set(sets, "faces-presence"), tick)[slot * PRESENCE_PER_SLOT] > 0.5
}

fn face_box(sets: &[DataSet], slot: usize, tick: i64) -> ([f64; 2], [f64; 2]) {
    let values = sample_at(set(sets, "faces"), tick);
    let at = slot * VALUES_PER_SLOT;
    let value = |offset: usize| f64::from(values[at + offset]);
    ([value(0), value(1)], [value(2), value(3)])
}

fn on_layer([u, v]: [f64; 2]) -> [f64; 2] {
    let left = f64::from(CANVAS.0 - WIDTH) / 2.0;
    [(left + u * f64::from(WIDTH)) / f64::from(CANVAS.0), v]
}

fn zoomed_through_masks(data: &[DataSet], masks: &Value, zoom: Zoom) -> EngineProject {
    let end = FRAMES * FRAME_TICKS;
    let compositions = json!([{ "id": "masked", "output": "mask", "nodes": [
        { "id": "clip", "op": { "type": "clip" } },
        { "id": "mask", "op": { "type": "shape_mask", "input": "clip", "masks": masks } }] }]);
    let clips = json!([{ "id": "c", "source_id": "v", "composition": { "id": "masked" },
        "timeline_range": { "start": 0, "end": end }, "source_range": { "start": 0, "end": end },
        "visual": {
            "anchor": { "x": zoom.pivot[0], "y": zoom.pivot[1] },
            "position": { "mode": "constant", "value": { "x": zoom.pivot[0], "y": zoom.pivot[1] } },
            "scale": { "mode": "constant", "value": { "x": zoom.scale, "y": zoom.scale } } } }]);
    EngineProject::new(project(data, &compositions, &clips)).expect("indexed")
}

struct White(CpuSource);

impl FrameProvider for White {
    fn texture_for(&self, _: &SourceId, _: MediaTime) -> Option<SourceView<'_>> {
        Some(SourceView::cpu(&self.0))
    }
}

fn presented_white() -> White {
    let size = RenderSize::new(CANVAS.0, CANVAS.1).expect("size");
    let left = (CANVAS.0 - WIDTH) / 2;
    let rgba: Vec<u8> = (0..CANVAS.1)
        .flat_map(|_| {
            (0..CANVAS.0).flat_map(move |x| {
                if (left..left + WIDTH).contains(&x) {
                    [255; 4]
                } else {
                    [0; 4]
                }
            })
        })
        .collect();
    White(CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size, &rgba).expect("picture"),
    )))
}

#[derive(Clone, Copy)]
struct Zoom {
    scale: f32,
    pivot: [f64; 2],
}

impl Zoom {
    fn about(scale: f32, picture_point: [f64; 2]) -> Self {
        Self {
            scale,
            pivot: on_layer(picture_point),
        }
    }

    fn canvas_of(self, picture_point: [f64; 2]) -> [f64; 2] {
        let layer = on_layer(picture_point);
        let scale = f64::from(self.scale);
        [
            (self.pivot[0] + (layer[0] - self.pivot[0]) * scale) * f64::from(CANVAS.0),
            (self.pivot[1] + (layer[1] - self.pivot[1]) * scale) * f64::from(CANVAS.1),
        ]
    }
}

struct Drawn {
    rgba: Vec<u8>,
    zoom: Zoom,
}

impl Drawn {
    fn of(project: &EngineProject, tick: i64, zoom: Zoom) -> Self {
        let frame = project.evaluate(MediaTime(tick)).expect("frame");
        let canvas = RenderSize::new(CANVAS.0, CANVAS.1).expect("size");
        let rgba = CpuRenderer::new(2)
            .render_frame(canvas, &frame, &presented_white())
            .expect("frame renders")
            .texture
            .expect("complete")
            .read_rgba8();
        Self { rgba, zoom }
    }

    fn canvas_of(&self, picture_point: [f64; 2]) -> [f64; 2] {
        self.zoom.canvas_of(picture_point)
    }

    fn red_at(&self, [x, y]: [f64; 2]) -> u8 {
        assert!(
            (0.0..f64::from(CANVAS.0)).contains(&x) && (0.0..f64::from(CANVAS.1)).contains(&y),
            "({x}, {y}) is on the canvas"
        );
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "checked on the canvas above"
        )]
        let at = (y.floor() as usize * CANVAS.0 as usize + x.floor() as usize) * 4;
        self.rgba[at]
    }

    fn covered_pixels_outside(&self, [left, top]: [f64; 2], [right, bottom]: [f64; 2]) -> usize {
        let mut covered = 0;
        for y in 0..CANVAS.1 {
            for x in 0..CANVAS.0 {
                let (x0, y0) = (f64::from(x), f64::from(y));
                let apart = x0 + 1.0 <= left || x0 >= right || y0 + 1.0 <= top || y0 >= bottom;
                let at = ((y * CANVAS.0 + x) * 4) as usize;
                if apart && self.rgba[at..at + 3] != [0, 0, 0] {
                    covered += 1;
                }
            }
        }
        covered
    }

    fn is_empty(&self) -> bool {
        self.rgba.chunks(4).all(|pixel| pixel[..3] == [0, 0, 0])
    }
}

#[test]
fn an_ellipse_bound_to_a_found_face_through_the_clip_node_meets_the_face_box() {
    let read = |channel: &str, measure: &str| {
        json!({ "mode": "data", "data": "faces", "channel": channel,
                "via": { "node": "clip" }, "space": "picture", "measure": measure })
    };
    let masks = json!([{ "shape": { "type": "ellipse", "center": read("face0.center", "position"),
                                    "size": read("face0.size", "extent") } }]);
    for policy in [Policy::default(), native_allowed()] {
        let sets = blanked_faces(&policy);
        assert!(present(&sets, 0, HELD_TICK) && !present(&sets, 0, EMPTY_TICK));
        let ([center_u, center_v], [width, height]) = face_box(&sets, 0, HELD_TICK);
        for scale in [0.5_f32, 2.0] {
            let zoom = Zoom::about(scale, [center_u, center_v]);
            let project = zoomed_through_masks(&sets, &masks, zoom);
            let drawn = Drawn::of(&project, HELD_TICK, zoom);
            for (edge, inward) in [
                ([center_u - width / 2.0, center_v], [1.0, 0.0]),
                ([center_u + width / 2.0, center_v], [-1.0, 0.0]),
                ([center_u, center_v - height / 2.0], [0.0, 1.0]),
                ([center_u, center_v + height / 2.0], [0.0, -1.0]),
            ] {
                let [x, y] = drawn.canvas_of(edge);
                let apart = EDGE_DISTANCE * f64::from(scale.max(1.0));
                let step = |sign: f64| [x + sign * apart * inward[0], y + sign * apart * inward[1]];
                assert!(
                    drawn.red_at(step(1.0)) > 200,
                    "scale {scale}: inside the edge at ({x}, {y})"
                );
                assert!(
                    drawn.red_at(step(-1.0)) < 55,
                    "scale {scale}: outside the edge at ({x}, {y})"
                );
            }
            assert!(
                Drawn::of(&project, EMPTY_TICK, zoom).is_empty(),
                "scale {scale}"
            );
        }
    }
}

#[test]
fn a_mask_path_on_a_found_outline_covers_its_face_and_nothing_while_the_slot_is_empty() {
    let channels: Vec<String> = (0..OUTLINE_POINTS)
        .map(|point| format!("v{point:02}"))
        .collect();
    for policy in [Policy::default(), native_allowed()] {
        let sets = blanked_faces(&policy);
        let slot = (0..SLOTS)
            .find(|&slot| present(&sets, slot, HELD_TICK))
            .expect("a slot holds a face");
        assert!(!present(&sets, slot, EMPTY_TICK));
        let masks = json!([{ "shape": { "type": "path", "path": {
            "mode": "data", "data": format!("faces-oval-{slot}"), "channels": channels,
            "closed": true, "space": "picture", "via": { "node": "clip" } } } }]);
        let ([center_u, center_v], [width, height]) = face_box(&sets, slot, HELD_TICK);
        let inflated = |sign: f64| {
            [
                center_u + sign * 0.75 * width,
                center_v + sign * 0.75 * height,
            ]
        };
        for scale in [1.0_f32, 0.5, 2.0] {
            let zoom = Zoom::about(scale, [center_u, center_v]);
            let project = zoomed_through_masks(&sets, &masks, zoom);
            let drawn = Drawn::of(&project, HELD_TICK, zoom);
            assert!(
                drawn.red_at(drawn.canvas_of([center_u, center_v])) > 250,
                "scale {scale}: the face centre is covered"
            );
            let outside = drawn.covered_pixels_outside(
                drawn.canvas_of(inflated(-1.0)),
                drawn.canvas_of(inflated(1.0)),
            );
            assert_eq!(
                outside, 0,
                "scale {scale}: pixels covered outside the box x1.5"
            );
            assert!(
                Drawn::of(&project, EMPTY_TICK, zoom).is_empty(),
                "scale {scale}"
            );
        }
    }
}

#[test]
fn the_faces_plugin_matches_cpu_on_native_gpu_with_contours() {
    let gpu = probed_gpu();
    if !gpu.allowed {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareGpu,
            "no hardware GPU available"
        );
        return;
    }
    let policy = Policy {
        gpu: gpu.into(),
        gpu_policy: GpuPolicy::Auto,
        ..native_allowed()
    };
    let cpu = faces_with_params(
        &policy,
        true,
        &json!({ "contours": true, "device": "cpu" }),
        Panned::open(FRAMES),
    );
    let gpu_sets = faces_with_params(
        &policy,
        true,
        &json!({ "contours": true, "device": "gpu" }),
        Panned::open(FRAMES),
    );
    assert_eq!(cpu.len(), gpu_sets.len());
    for (a, b) in cpu.iter().zip(&gpu_sets) {
        assert_eq!(a.id, b.id);
        let (t_a, v_a) = samples(a);
        let (t_b, v_b) = samples(b);
        assert_eq!(t_a, t_b, "{}", a.id.as_str());
        assert_eq!(v_a.len(), v_b.len(), "{}", a.id.as_str());
        let is_presence = a.id.as_str() == "faces-presence";
        for (index, (x, y)) in v_a.iter().zip(&v_b).enumerate() {
            let tol = if is_presence && index % PRESENCE_PER_SLOT == 2 {
                1.0
            } else {
                0.01
            };
            assert!(
                (x - y).abs() <= tol,
                "{} value {index}: cpu {x}, gpu {y} (tol {tol})",
                a.id.as_str()
            );
        }
    }
}
