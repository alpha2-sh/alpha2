//! Packed `alpha2.object` lazy resource fetch, wasm/native parity, and bound mask rendering.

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
use alpha2_model::{DataInterval, DataSet, DataValues, Project};
use alpha2_render::{CpuImage, CpuRenderer, CpuSource, RenderSize, SourceView};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const WIDTH: u32 = 480;
const HEIGHT: u32 = 360;
const FRAMES: i64 = 24;
const FRAME_TICKS: i64 = 4_000;
const GRID_FPS: i64 = 10;
const GRID_TICKS: i64 = 12_000;
const SLOTS: usize = 8;
const POINTS_PER_SLOT: usize = 2;
const SCALARS_PER_SLOT: usize = 3;
const CANVAS: (u32, u32) = (640, 360);
const BLANK_FROM_FRAME: i64 = 12;
const HELD_TICK: i64 = 2 * GRID_TICKS;
const EMPTY_TICK: i64 = 6 * GRID_TICKS;
const EDGE_DISTANCE: f64 = 1.5;
// Tract's wasm and native kernels may round the plugin's fourth decimal differently.
const ROUNDING: f32 = 1e-4 + 1e-6;

struct CountingFetch {
    inner: Packed,
    urls: Vec<String>,
}

impl CountingFetch {
    fn new() -> Self {
        Self {
            inner: Packed("object"),
            urls: Vec::new(),
        }
    }
}

impl Fetch for CountingFetch {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        self.urls.push(url.to_owned());
        self.inner.fetch(url, sha256, bytes)
    }
}

struct Panned {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    frame_w: u32,
    frame_h: u32,
    pan_x: i64,
    pan_y: i64,
    origin_x: i64,
    origin_y: i64,
    blank_from: i64,
}

impl Panned {
    fn open(
        photo: &str,
        frame_size: (u32, u32),
        origin: (i64, i64),
        pan: (i64, i64),
        blank_from: i64,
    ) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fixtures/photos")
            .join(photo);
        let still = decode_still(&std::fs::read(path).expect("photo")).expect("decodes");
        Self {
            width: still.info.width as usize,
            height: still.info.height as usize,
            rgba: still.rgba,
            frame_w: frame_size.0,
            frame_h: frame_size.1,
            pan_x: pan.0,
            pan_y: pan.1,
            origin_x: origin.0,
            origin_y: origin.1,
            blank_from,
        }
    }

    fn picture(&self, index: i64) -> Vec<u8> {
        let left = self.origin_x + index * FRAME_TICKS * self.pan_x / GRID_TICKS;
        let top = self.origin_y + index * FRAME_TICKS * self.pan_y / GRID_TICKS;
        let mut rgba = Vec::with_capacity((self.frame_w * self.frame_h * 4) as usize);
        for y in 0..i64::from(self.frame_h) {
            for x in 0..i64::from(self.frame_w) {
                let sx = left + x;
                let sy = top + y;
                if index < self.blank_from
                    && sx >= 0
                    && sy >= 0
                    && usize::try_from(sx).is_ok_and(|u| u < self.width)
                    && usize::try_from(sy).is_ok_and(|u| u < self.height)
                {
                    let sx = usize::try_from(sx).expect("checked");
                    let sy = usize::try_from(sy).expect("checked");
                    let at = (sy * self.width + sx) * 4;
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
            return Err("expected source frame at grid time".to_owned());
        };
        let index = time.ticks() / FRAME_TICKS;
        Ok((0..FRAMES).contains(&index).then(|| SuppliedFrame {
            pts: MediaTime(index * FRAME_TICKS),
            shown_from: MediaTime(index * FRAME_TICKS),
            width: self.frame_w,
            height: self.frame_h,
            rgba: self.picture(index),
        }))
    }

    fn audio(&mut self, _need: &Need) -> Result<SuppliedAudio, String> {
        Err("no audio".to_owned())
    }
}

fn project(
    data: &[DataSet],
    compositions: &Value,
    clips: &Value,
    source_size: (u32, u32),
) -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": CANVAS.0, "height": CANVAS.1,
                          "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000,
                          "background": { "red": 0.0, "green": 0.0, "blue": 0.0 } },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4",
                          "fingerprint": { "streams": { "video": { "width": source_size.0, "height": source_size.1 } } } }],
            "data": data,
            "compositions": compositions,
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": clips }] }
        })
        .to_string(),
    )
    .expect("project")
}

fn run_object(
    policy: &Policy,
    params: &Value,
    passes: &Value,
    mut footage: Panned,
) -> (Vec<DataSet>, Vec<String>) {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("object").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest");
    let mut fetch = CountingFetch::new();
    let mut plugin = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params.as_object().expect("params"),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("plugin loads");
    let size = footage.frame_w.max(footage.frame_h);
    let source_size = (footage.frame_w, footage.frame_h);
    let request = serde_json::from_value(json!({
        "extractor": "alpha2.object", "version": 1, "params": params,
        "input": {
            "from": "source", "source_id": "v", "size": size,
            "frame_rate": { "num": GRID_FPS, "den": 1 },
            "range": { "start": 0, "end": FRAMES * FRAME_TICKS },
            "passes": passes
        },
        "outputs": {
            "objects": "objects",
            "presence": "objects-presence",
            "appearances": "objects-appearances"
        }
    }))
    .expect("request");
    let session = ExtractSession::new(
        &project(&[], &json!([]), &json!([]), source_size),
        &manifest.descriptor,
        request,
    )
    .expect("session");
    let mut sets = drive(session, &mut plugin, &mut footage).expect("run");
    sets.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
    (sets, fetch.urls)
}

fn set<'a>(sets: &'a [DataSet], id: &str) -> &'a DataSet {
    sets.iter()
        .find(|set| set.id.as_str() == id)
        .unwrap_or_else(|| panic!("no data set {id}"))
}

fn raw_samples(set: &DataSet) -> (Vec<i64>, Vec<Option<f32>>) {
    let (DataValues::Points(samples) | DataValues::Scalars(samples)) = &set.values else {
        panic!("expected sampled data");
    };
    (
        samples.times.iter().map(|time| time.ticks()).collect(),
        samples.values.clone(),
    )
}

fn intervals(set: &DataSet) -> &[DataInterval] {
    let DataValues::Intervals(items) = &set.values else {
        panic!("expected intervals");
    };
    items
}

fn assert_sets_parity(wasm: &[DataSet], native: &[DataSet]) {
    assert_eq!(wasm.len(), native.len());
    for (a, b) in wasm.iter().zip(native) {
        assert_eq!(a.id, b.id);
        match (&a.values, &b.values) {
            (DataValues::Points(_), DataValues::Points(_))
            | (DataValues::Scalars(_), DataValues::Scalars(_)) => {
                let (t_a, v_a) = raw_samples(a);
                let (t_b, v_b) = raw_samples(b);
                assert_eq!(t_a, t_b, "{}", a.id.as_str());
                assert_eq!(v_a.len(), v_b.len(), "{}", a.id.as_str());
                for (index, (x, y)) in v_a.iter().zip(&v_b).enumerate() {
                    match (x, y) {
                        (None, None) => {}
                        (Some(x), Some(y)) => assert!(
                            (x - y).abs() <= ROUNDING,
                            "{} value {index}: wasm {x}, native {y}",
                            a.id.as_str()
                        ),
                        _ => panic!("{} value {index}: wasm {x:?}, native {y:?}", a.id.as_str()),
                    }
                }
            }
            (DataValues::Intervals(i_a), DataValues::Intervals(i_b)) => {
                assert_eq!(i_a.len(), i_b.len(), "appearances count");
                for (x, y) in i_a.iter().zip(i_b) {
                    assert_eq!(x.start, y.start);
                    assert_eq!(x.end, y.end);
                    assert_eq!(x.label, y.label);
                    match (x.score, y.score) {
                        (None, None) => {}
                        (Some(sx), Some(sy)) => {
                            assert!((sx - sy).abs() <= ROUNDING, "score {sx} vs {sy}");
                        }
                        _ => panic!("score mismatch {:?} vs {:?}", x.score, y.score),
                    }
                }
            }
            _ => panic!("mismatched dataset kinds for {}", a.id.as_str()),
        }
    }
}

#[test]
fn object_lazy_fetches_only_the_active_mode_model_and_matches_across_wasm_and_native() {
    let detect_params = json!({ "mode": "detect", "classes": ["person"] });
    let forward = json!([{ "start": 0, "direction": "forward" }]);
    let [(detect_wasm, detect_urls_w), (detect_native, detect_urls_n)] =
        [Policy::default(), native_allowed()].map(|policy| {
            run_object(
                &policy,
                &detect_params,
                &forward,
                Panned::open("four-faces.jpg", (WIDTH, HEIGHT), (0, 0), (4, 0), FRAMES),
            )
        });
    for urls in [&detect_urls_w, &detect_urls_n] {
        assert!(
            urls.iter().any(|u| u.ends_with("detector.onnx")),
            "detect mode must fetch detector.onnx: {urls:?}"
        );
        assert!(
            urls.iter().all(|u| !u.ends_with("tracker.onnx")),
            "detect mode must not fetch tracker.onnx: {urls:?}"
        );
    }
    assert_sets_parity(&detect_wasm, &detect_native);
    let detect_intervals = intervals(set(&detect_wasm, "objects-appearances"));
    assert!(detect_intervals.len() >= 3, "{detect_intervals:?}");
    assert!(
        detect_intervals
            .iter()
            .all(|iv| iv.label.as_deref().is_some_and(|l| l.ends_with(":person")))
    );

    let track_w = 384u32;
    let track_h = 480u32;
    let pick_tick = 4 * GRID_TICKS;
    let track_params = json!({
        "mode": "track",
        "smoothing": 0.4,
        "region": {
            "x": (181.0 + 4.0 * 6.0) / f64::from(track_w),
            "y": 75.0 / f64::from(track_h),
            "width": 145.0 / f64::from(track_w),
            "height": 165.0 / f64::from(track_h),
        }
    });
    let two_pass = json!([
        { "start": pick_tick, "direction": "forward" },
        { "start": pick_tick, "direction": "backward" }
    ]);
    let [(track_wasm, track_urls_w), (track_native, track_urls_n)] =
        [Policy::default(), native_allowed()].map(|policy| {
            run_object(
                &policy,
                &track_params,
                &two_pass,
                Panned::open(
                    "one-face.jpg",
                    (track_w, track_h),
                    (64, 40),
                    (-6, 0),
                    FRAMES,
                ),
            )
        });
    for urls in [&track_urls_w, &track_urls_n] {
        assert!(
            urls.iter().any(|u| u.ends_with("tracker.onnx")),
            "track mode must fetch tracker.onnx: {urls:?}"
        );
        assert!(
            urls.iter().all(|u| !u.ends_with("detector.onnx")),
            "track mode must not fetch detector.onnx: {urls:?}"
        );
    }
    assert_sets_parity(&track_wasm, &track_native);
    let (_, presence) = raw_samples(set(&track_wasm, "objects-presence"));
    for frame in presence.chunks(SLOTS * SCALARS_PER_SLOT) {
        assert_eq!(frame[0], Some(1.0));
        assert_eq!(frame[2], None, "track mode class_id must be null");
        for slot in 1..SLOTS {
            assert_eq!(frame[slot * SCALARS_PER_SLOT], Some(0.0));
            assert_eq!(frame[slot * SCALARS_PER_SLOT + 2], None);
        }
    }
    let track_intervals = intervals(set(&track_wasm, "objects-appearances"));
    assert_eq!(track_intervals.len(), 1);
    assert_eq!(track_intervals[0].label.as_deref(), Some("obj0"));
}

fn sample_at(set: &DataSet, tick: i64) -> Vec<Option<f32>> {
    let (times, values) = raw_samples(set);
    let index = times
        .iter()
        .position(|&time| time == tick)
        .unwrap_or_else(|| panic!("{} has no sample at {tick}", set.id.as_str()));
    let width = values.len() / times.len();
    values[index * width..(index + 1) * width].to_vec()
}

fn present(sets: &[DataSet], slot: usize, tick: i64) -> bool {
    sample_at(set(sets, "objects-presence"), tick)[slot * SCALARS_PER_SLOT].is_some_and(|v| v > 0.5)
}

fn object_box(sets: &[DataSet], slot: usize, tick: i64) -> ([f64; 2], [f64; 2]) {
    let values = sample_at(set(sets, "objects"), tick);
    let at = slot * POINTS_PER_SLOT * 2;
    let val = |offset: usize| f64::from(values[at + offset].expect("point"));
    ([val(0), val(1)], [val(2), val(3)])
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
    EngineProject::new(project(data, &compositions, &clips, (WIDTH, HEIGHT))).expect("indexed")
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

    fn is_empty(&self) -> bool {
        self.rgba.chunks(4).all(|pixel| pixel[..3] == [0, 0, 0])
    }
}

#[test]
fn a_mask_bound_to_an_object_slot_tracks_its_box_and_collapses_when_absent() {
    let read = |channel: &str, measure: &str| {
        json!({ "mode": "data", "data": "objects", "channel": channel,
                "via": { "node": "clip" }, "space": "picture", "measure": measure })
    };
    let masks = json!([{ "shape": { "type": "ellipse", "center": read("obj0.center", "position"),
                                    "size": read("obj0.size", "extent") } }]);
    let forward = json!([{ "start": 0, "direction": "forward" }]);
    let track_params = json!({
        "mode": "track",
        "region": {
            "x": 225.0 / f64::from(WIDTH),
            "y": 95.0 / f64::from(HEIGHT),
            "width": 145.0 / f64::from(WIDTH),
            "height": 165.0 / f64::from(HEIGHT)
        }
    });
    for policy in [Policy::default(), native_allowed()] {
        let (sets, _) = run_object(
            &policy,
            &track_params,
            &forward,
            Panned::open(
                "one-face.jpg",
                (WIDTH, HEIGHT),
                (20, 20),
                (-4, 0),
                BLANK_FROM_FRAME,
            ),
        );
        assert!(present(&sets, 0, HELD_TICK) && !present(&sets, 0, EMPTY_TICK));
        let ([center_u, center_v], [width, height]) = object_box(&sets, 0, HELD_TICK);
        for scale in [0.5_f32, 1.5] {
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
fn object_detect_native_gpu_matches_cpu() {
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
    let forward = json!([{ "start": 0, "direction": "forward" }]);
    let (cpu, _) = run_object(
        &policy,
        &json!({ "mode": "detect", "classes": ["person"], "device": "cpu" }),
        &forward,
        Panned::open("four-faces.jpg", (WIDTH, HEIGHT), (0, 0), (4, 0), FRAMES),
    );
    let (gpu_sets, _) = run_object(
        &policy,
        &json!({ "mode": "detect", "classes": ["person"], "device": "gpu" }),
        &forward,
        Panned::open("four-faces.jpg", (WIDTH, HEIGHT), (0, 0), (4, 0), FRAMES),
    );
    assert_eq!(cpu.len(), gpu_sets.len());
    for (a, b) in cpu.iter().zip(&gpu_sets) {
        assert_eq!(a.id, b.id);
        match (&a.values, &b.values) {
            (DataValues::Points(_), DataValues::Points(_))
            | (DataValues::Scalars(_), DataValues::Scalars(_)) => {
                let (t_a, v_a) = raw_samples(a);
                let (t_b, v_b) = raw_samples(b);
                assert_eq!(t_a, t_b, "{}", a.id.as_str());
                assert_eq!(v_a.len(), v_b.len(), "{}", a.id.as_str());
                for (index, (x, y)) in v_a.iter().zip(&v_b).enumerate() {
                    match (x, y) {
                        (None, None) => {}
                        (Some(x), Some(y)) => assert!(
                            (x - y).abs() <= 0.01,
                            "{} value {index}: cpu {x}, gpu {y}",
                            a.id.as_str()
                        ),
                        _ => panic!("{} value {index}: cpu {x:?}, gpu {y:?}", a.id.as_str()),
                    }
                }
            }
            (DataValues::Intervals(i_a), DataValues::Intervals(i_b)) => {
                assert_eq!(i_a.len(), i_b.len(), "appearances count");
                for (x, y) in i_a.iter().zip(i_b) {
                    assert_eq!((x.start, x.end, &x.label), (y.start, y.end, &y.label));
                    if let (Some(sx), Some(sy)) = (x.score, y.score) {
                        assert!((sx - sy).abs() <= 0.01, "score {sx} vs {sy}");
                    }
                }
            }
            _ => panic!("mismatched dataset kinds for {}", a.id.as_str()),
        }
    }
}
