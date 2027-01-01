//! Packs `alpha2.matte` and verifies lazy resource fetching, Native-vs-WASM parity, and full-range
//! luma matte rendering through `CpuRenderer`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use alpha2_engine::extract::{FrameFrom, MaskFormat, Need, SuppliedAudio, SuppliedFrame, Supplier};
use alpha2_engine::process::{
    MediaSink, OutputSummary, ProcessRequest, ProcessSession, drive as drive_processor,
};
use alpha2_engine::{EngineProject, FrameProvider, FrameRenderer};
use alpha2_first_party_plugins::{
    MANIFEST_SHA256, Packed, isolated_warm, native_allowed, packed, probed_gpu,
};
use alpha2_host_plugins::{
    Fetch, Fetched, GpuPolicy, LoadRequest, PluginError, Policy, WorkerPool, load_processor,
    parse_manifest,
};
use alpha2_media::stills::decode_still;
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::Project;
use alpha2_render::{CpuImage, CpuRenderer, CpuSource, RenderSize, SourceView};
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const WIDTH: u32 = 410;
const HEIGHT: u32 = 512;
const FRAMES: i64 = 6;
const FRAME_TICKS: i64 = 4_000;
const PAN_STEP_PX: usize = 6;

struct CountingFetch {
    inner: Packed,
    urls: Vec<String>,
}

impl CountingFetch {
    fn new(name: &'static str) -> Self {
        Self {
            inner: Packed(name),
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

struct PannedPortrait {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

impl PannedPortrait {
    fn open() -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fixtures/photos/one-face.jpg");
        let still = decode_still(&std::fs::read(path).expect("portrait fixture")).expect("decodes");
        Self {
            width: still.info.width as usize,
            height: still.info.height as usize,
            rgba: still.rgba,
        }
    }

    fn picture(&self, index: i64) -> Vec<u8> {
        let left = usize::try_from(index).expect("nonnegative index") * PAN_STEP_PX;
        let mut rgba = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
        for y in 0..HEIGHT as usize {
            for x in 0..WIDTH as usize {
                let sx = (left + x).min(self.width - 1);
                let sy = y.min(self.height - 1);
                let at = (sy * self.width + sx) * 4;
                rgba.extend_from_slice(&self.rgba[at..at + 4]);
            }
        }
        rgba
    }
}

impl Supplier for PannedPortrait {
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
            width: WIDTH,
            height: HEIGHT,
            rgba: self.picture(index),
        }))
    }

    fn audio(&mut self, _need: &Need) -> Result<SuppliedAudio, String> {
        Err("no audio".to_owned())
    }
}

struct MatteOutput {
    time: MediaTime,
    width: u32,
    height: u32,
    luma: Vec<u8>,
}

#[derive(Default)]
struct CollectMatteSink {
    frames: Vec<MatteOutput>,
}

impl MediaSink for CollectMatteSink {
    fn audio_block(
        &mut self,
        _output: &str,
        _start_sample: i64,
        _frames: u32,
        _rate: u32,
        _speakers: &alpha2_media::SpeakerLayout,
        _samples: &[f32],
    ) -> Result<(), String> {
        Err("unexpected audio block".to_owned())
    }

    fn mask_frame(
        &mut self,
        output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        format: MaskFormat,
        data: &[u8],
    ) -> Result<(), String> {
        assert_eq!(output, "matte");
        assert_eq!(format, MaskFormat::Luma8);
        self.frames.push(MatteOutput {
            time,
            width,
            height,
            luma: data.to_vec(),
        });
        Ok(())
    }
}

fn source_project() -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1,
            "id": "matte-source",
            "name": "Matte Source",
            "settings": {
                "width": WIDTH,
                "height": HEIGHT,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000
            },
            "sources": [{
                "id": "v",
                "kind": "video",
                "locator": "v.mp4",
                "fingerprint": { "streams": { "video": { "width": WIDTH, "height": HEIGHT } } }
            }],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("source project")
}

fn run_matte(policy: &Policy, params: &Value) -> (Vec<String>, Vec<MatteOutput>) {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("matte").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest parses");
    let params_map = params.as_object().expect("params object");
    let mut fetch = CountingFetch::new("matte");
    let mut processor = load_processor(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params_map,
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("matte processor loads");

    let request = ProcessRequest {
        processor: "alpha2.matte".into(),
        version: 1,
        params: params_map.clone(),
        input: serde_json::from_value(json!({
            "from": "source",
            "source_id": "v",
            "size": 512,
            "frame_rate": { "num": 30, "den": 1 },
            "range": { "start": 0, "end": FRAMES * FRAME_TICKS },
            "passes": [{ "start": 0, "direction": "forward" }]
        }))
        .expect("process input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };

    let session = ProcessSession::new(&source_project(), &manifest.descriptor, request)
        .expect("process session");
    let mut supplier = PannedPortrait::open();
    let mut sink = CollectMatteSink::default();
    let summary = drive_processor(session, &mut processor, &mut supplier, &mut sink)
        .expect("matte drive succeeds");

    let expected_size = (WIDTH, HEIGHT);
    assert_eq!(
        summary.get("matte"),
        Some(&OutputSummary::VideoMatte {
            width: expected_size.0,
            height: expected_size.1,
            frames: u64::try_from(FRAMES).expect("positive"),
        })
    );

    (fetch.urls, sink.frames)
}

#[test]
fn lazy_fetch_only_requests_the_model_needed_for_the_selected_quality() {
    let manifest = parse_manifest(
        &std::fs::read_to_string(packed("matte").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest parses");

    for (quality, expected, forbidden) in [
        (
            "fast",
            &["resources/person_landscape.tflite"][..],
            &["resources/person_square.tflite"][..],
        ),
        (
            "balanced",
            &["resources/person_square.tflite"][..],
            &["resources/person_landscape.tflite"][..],
        ),
        (
            "auto",
            &[
                "resources/person_square.tflite",
                "resources/person_landscape.tflite",
            ][..],
            &[][..],
        ),
    ] {
        let params = json!({ "quality": quality });
        let mut fetch = CountingFetch::new("matte");
        let _plugin = load_processor(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: params.as_object().expect("object"),
                supplied: &BTreeMap::new(),
            },
            &Policy::default(),
            &mut fetch,
            &CancelToken::default(),
        )
        .expect("loads");
        for url in expected {
            assert!(
                fetch.urls.iter().any(|seen| seen == url),
                "quality={quality}: expected fetch of {url}, got {:?}",
                fetch.urls
            );
        }
        for url in forbidden {
            assert!(
                !fetch.urls.iter().any(|seen| seen == url),
                "quality={quality}: unexpected fetch of {url}, got {:?}",
                fetch.urls
            );
        }
    }
}

#[test]
fn a_portrait_matte_has_the_aspect_of_its_source() {
    let mut sizes = Vec::new();
    for quality in ["fast", "balanced", "auto"] {
        let (_, frames) = run_matte(&native_allowed(), &json!({ "quality": quality }));
        sizes.push((quality, frames[0].width, frames[0].height));
    }
    let off_aspect = sizes
        .iter()
        .filter(|(_, width, height)| {
            let height_at_source_aspect = f64::from(*width) * f64::from(HEIGHT) / f64::from(WIDTH);
            (f64::from(*height) - height_at_source_aspect).abs() > 2.0
        })
        .collect::<Vec<_>>();
    assert!(
        off_aspect.is_empty(),
        "mattes not shaped like the {WIDTH}x{HEIGHT} source: {off_aspect:?}"
    );
}

#[test]
fn native_and_wasm_produce_matching_mattes_for_fast_and_balanced() {
    for quality in ["fast", "balanced"] {
        let params = json!({ "quality": quality });
        let (_, wasm) = run_matte(&Policy::default(), &params);
        let (_, native) = run_matte(&native_allowed(), &params);
        assert_eq!(wasm.len(), native.len());
        assert_eq!(wasm.len(), usize::try_from(FRAMES).expect("frames"));

        for (frame_idx, (w, n)) in wasm.iter().zip(&native).enumerate() {
            assert_eq!((w.time, w.width, w.height), (n.time, n.width, n.height));
            assert_eq!(w.luma.len(), n.luma.len());
            let total_diff: u64 = w
                .luma
                .iter()
                .zip(&n.luma)
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum();
            #[expect(
                clippy::cast_precision_loss,
                reason = "frame pixel counts fit well below 2^53"
            )]
            let mean_diff = total_diff as f64 / w.luma.len() as f64;
            assert!(
                mean_diff < 1.0,
                "quality={quality} frame={frame_idx}: mean pixel diff {mean_diff:.4} >= 1.0"
            );
        }
    }
}

struct SingleSource {
    id: &'static str,
    source: CpuSource,
}

impl FrameProvider for SingleSource {
    fn texture_for(&self, source_id: &SourceId, _time: MediaTime) -> Option<SourceView<'_>> {
        (source_id.as_str() == self.id).then(|| SourceView::cpu(&self.source))
    }
}

fn luma_to_cpu_source(width: u32, height: u32, luma: &[u8]) -> CpuSource {
    let rgba: Vec<u8> = luma.iter().flat_map(|&y| [y, y, y, 255]).collect();
    let size = RenderSize::new(width, height).expect("size");
    CpuSource::image(Arc::new(
        CpuImage::from_premultiplied_rgba8(size, &rgba).expect("image"),
    ))
}

fn render_matte_project(
    width: u32,
    height: u32,
    sources: &Value,
    tracks: &Value,
    provider: &SingleSource,
    clear_background: bool,
) -> Vec<u8> {
    let project = Project::from_json(
        &json!({
            "schema_version": 1,
            "id": "matte-comp",
            "name": "Matte Composite",
            "settings": {
                "width": width,
                "height": height,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000
            },
            "sources": sources,
            "timeline": { "tracks": tracks }
        })
        .to_string(),
    )
    .expect("matte project");
    let engine = EngineProject::new(project).expect("engine project");
    let mut evaluated = engine.evaluate(MediaTime(0)).expect("evaluated");
    if clear_background {
        evaluated.background = None;
    }
    let size = RenderSize::new(width, height).expect("size");
    CpuRenderer::new(1)
        .render_frame(size, &evaluated, provider)
        .expect("renders")
        .texture
        .expect("complete")
        .read_rgba8()
}

fn solid_source(id: &str, r: f64, g: f64, b: f64) -> Value {
    json!({
        "id": id,
        "kind": "generated",
        "generator": {
            "type": "fill",
            "paint": {
                "type": "solid",
                "color": { "red": r, "green": g, "blue": b, "alpha": 1.0 }
            }
        }
    })
}

fn matte_track() -> Value {
    json!({
        "id": "t_matte",
        "name": "Matte",
        "kind": "video",
        "clips": [{
            "id": "matte_clip",
            "source_id": "matte_src",
            "timeline_range": { "start": 0, "end": 4_000 },
            "source_range": { "start": 0, "end": 4_000 }
        }]
    })
}

#[test]
fn emitted_matte_composites_over_solid_background_with_full_range_accuracy() {
    let (_, frames) = run_matte(&native_allowed(), &json!({ "quality": "balanced" }));
    let matte = &frames[0];
    assert_eq!((matte.width, matte.height), (WIDTH, HEIGHT));

    let stride = WIDTH as usize;
    let (bg_x, bg_y) = (4_usize, 4_usize);
    let (fg_x, fg_y) = (247_usize, 280_usize);
    assert_eq!(matte.luma[bg_y * stride + bg_x], 0);
    assert_eq!(matte.luma[fg_y * stride + fg_x], 255);

    let provider = SingleSource {
        id: "matte_src",
        source: luma_to_cpu_source(matte.width, matte.height, &matte.luma),
    };

    let comp_rgba = render_matte_project(
        matte.width,
        matte.height,
        &json!([
            { "id": "matte_src", "kind": "video", "locator": "matte.mp4" },
            solid_source("bg_red", 1.0, 0.0, 0.0),
            solid_source("fg_green", 0.0, 1.0, 0.0)
        ]),
        &json!([
            matte_track(),
            {
                "id": "t_bg",
                "name": "BG",
                "kind": "video",
                "clips": [{
                    "id": "bg_clip",
                    "source_id": "bg_red",
                    "timeline_range": { "start": 0, "end": 4_000 },
                    "source_range": { "start": 0, "end": 4_000 }
                }]
            },
            {
                "id": "t_fg",
                "name": "FG",
                "kind": "video",
                "clips": [{
                    "id": "fg_clip",
                    "source_id": "fg_green",
                    "timeline_range": { "start": 0, "end": 4_000 },
                    "source_range": { "start": 0, "end": 4_000 },
                    "matte": { "source": "matte_clip", "mode": "luma" }
                }]
            }
        ]),
        &provider,
        false,
    );

    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * matte.width as usize + x) * 4;
        [
            comp_rgba[i],
            comp_rgba[i + 1],
            comp_rgba[i + 2],
            comp_rgba[i + 3],
        ]
    };
    assert_eq!(pixel(bg_x, bg_y), [255, 0, 0, 255]);
    assert_eq!(pixel(fg_x, fg_y), [0, 255, 0, 255]);

    let alpha_rgba = render_matte_project(
        matte.width,
        matte.height,
        &json!([
            { "id": "matte_src", "kind": "video", "locator": "matte.mp4" },
            solid_source("fg_white", 1.0, 1.0, 1.0)
        ]),
        &json!([
            matte_track(),
            {
                "id": "t_fg",
                "name": "FG",
                "kind": "video",
                "clips": [{
                    "id": "fg_clip",
                    "source_id": "fg_white",
                    "timeline_range": { "start": 0, "end": 4_000 },
                    "source_range": { "start": 0, "end": 4_000 },
                    "matte": { "source": "matte_clip", "mode": "luma" }
                }]
            }
        ]),
        &provider,
        true,
    );

    let alpha_at =
        |x: usize, y: usize| -> u8 { alpha_rgba[(y * matte.width as usize + x) * 4 + 3] };
    assert_eq!(alpha_at(bg_x, bg_y), 0);
    assert_eq!(alpha_at(fg_x, fg_y), 255);
}

#[test]
#[ignore = "spawned by isolated_warm() to act as a plugin worker"]
fn run_as_worker() {
    alpha2_first_party_plugins::run_as_worker();
}

#[test]
fn native_gpu_matches_cpu_and_reuses_warm_worker() {
    let gpu = probed_gpu();
    if !gpu.allowed {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareGpu,
            "no hardware GPU available"
        );
        return;
    }
    let pool = WorkerPool::new();
    let policy = isolated_warm(&pool, gpu, GpuPolicy::Auto);
    let (_, cpu) = run_matte(&policy, &json!({ "quality": "balanced", "device": "cpu" }));
    assert_eq!(pool.idle_count(), 1);
    let (_, gpu_first) = run_matte(&policy, &json!({ "quality": "balanced", "device": "gpu" }));
    assert_eq!(pool.idle_count(), 1);
    let (_, gpu_second) = run_matte(&policy, &json!({ "quality": "balanced", "device": "gpu" }));
    assert_eq!(pool.idle_count(), 1);

    assert_eq!(cpu.len(), gpu_first.len());
    assert_eq!(gpu_first.len(), gpu_second.len());
    for (idx, ((c, g1), g2)) in cpu.iter().zip(&gpu_first).zip(&gpu_second).enumerate() {
        assert_eq!((c.time, c.width, c.height), (g1.time, g1.width, g1.height));
        let sum_diff: u32 = c
            .luma
            .iter()
            .zip(&g1.luma)
            .map(|(&a, &b)| u32::from(a.abs_diff(b)))
            .sum();
        let pixel_count = u32::try_from(c.luma.len()).expect("pixel count fits u32");
        let mean_diff = f64::from(sum_diff) / f64::from(pixel_count);
        assert!(
            mean_diff < 1.5,
            "frame {idx}: GPU vs CPU mean luma diff {mean_diff:.3} exceeded 1.5"
        );
        assert_eq!(g1.luma, g2.luma, "frame {idx}: warm GPU replay diverged");
    }
    pool.shutdown();
    assert_eq!(pool.idle_count(), 0);
}
