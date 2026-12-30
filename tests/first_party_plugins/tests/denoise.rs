//! The packed denoise plugin reduces noise in 48 kHz speech across Native and WASM runtimes,
//! fetching `DeepFilterNet3` weights lazily only when `quality` is `"high"`.

use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;
use std::path::Path;

use alpha2_engine::extract::{
    MaskFormat, Need, PluginKind, PluginManifest, SuppliedAudio, SuppliedFrame, Supplier,
};
use alpha2_engine::process::{
    MediaSink, OutputSummary, ProcessDriveError, ProcessRequest, ProcessSession, drive,
};
use alpha2_first_party_plugins::{
    MANIFEST_SHA256, Packed, isolated, native_allowed, packed, run_as_worker as run_worker,
};
use alpha2_host_plugins::{
    Fetch, Fetched, LoadRequest, PluginError, Policy, load_processor, parse_manifest,
};
use alpha2_media::CancelToken;
use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

const RATE: i64 = 48_000;

#[test]
#[ignore = "the plugin worker the isolation tests start"]
fn run_as_worker() {
    run_worker();
}

fn ticks(sample: i64) -> i64 {
    assert_eq!(
        sample % 2,
        0,
        "sample count must map to exact 120 kHz ticks"
    );
    sample * 120_000 / RATE
}

fn packed_manifest() -> PluginManifest {
    parse_manifest(
        &std::fs::read_to_string(packed("denoise").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest")
}

struct RecordingFetch {
    inner: Packed,
    fetched: Vec<String>,
}

impl RecordingFetch {
    fn new() -> Self {
        Self {
            inner: Packed("denoise"),
            fetched: Vec::new(),
        }
    }
}

impl Fetch for RecordingFetch {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        self.fetched.push(url.to_owned());
        self.inner.fetch(url, sha256, bytes)
    }
}

struct AudioSupplier<'a> {
    channels: u32,
    planes: &'a [Vec<f32>],
}

impl Supplier for AudioSupplier<'_> {
    fn frame(&mut self, _need: &Need) -> Result<Option<SuppliedFrame>, String> {
        Err("no video".to_owned())
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        let Need::SourceAudio {
            start_sample,
            frames,
            ..
        } = need
        else {
            return Err("not source audio".to_owned());
        };
        let frames_usize = usize::try_from(*frames).expect("frames");
        let mut samples = Vec::with_capacity(frames_usize * self.channels as usize);
        for plane in self.planes {
            for offset in 0..i64::from(*frames) {
                let value = usize::try_from(start_sample + offset)
                    .ok()
                    .and_then(|idx| plane.get(idx))
                    .copied()
                    .unwrap_or(0.0);
                samples.push(value);
            }
        }
        Ok(SuppliedAudio {
            speakers: alpha2_media::SpeakerLayout::default_for(self.channels as usize)
                .expect("a layout"),
            samples,
        })
    }
}

#[derive(Debug, Default)]
struct CollectAudioSink {
    channels: Option<u32>,
    rate: Option<u32>,
    planes: Vec<Vec<f32>>,
    total_frames: u64,
}

impl MediaSink for CollectAudioSink {
    fn audio_block(
        &mut self,
        output: &str,
        _start_sample: i64,
        frames: u32,
        rate: u32,
        speakers: &alpha2_media::SpeakerLayout,
        samples: &[f32],
    ) -> Result<(), String> {
        let channels = u32::try_from(speakers.channels()).expect("count");
        if output != "audio" {
            return Err(format!("unexpected output {output}"));
        }
        if self.planes.is_empty() {
            self.channels = Some(channels);
            self.rate = Some(rate);
            self.planes = vec![Vec::new(); channels as usize];
        }
        let frames_usize = frames as usize;
        for ch in 0..channels as usize {
            self.planes[ch].extend_from_slice(&samples[ch * frames_usize..(ch + 1) * frames_usize]);
        }
        self.total_frames += u64::from(frames);
        Ok(())
    }

    fn mask_frame(
        &mut self,
        _output: &str,
        _time: MediaTime,
        _width: u32,
        _height: u32,
        _format: MaskFormat,
        _data: &[u8],
    ) -> Result<(), String> {
        Err("unexpected mask frame".to_owned())
    }
}

fn project(duration: i64) -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": {
                "width": 640, "height": 360,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000
            },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.wav" }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "audio", "clips": [{
                "id": "au", "source_id": "a",
                "timeline_range": { "start": 0, "end": duration },
                "source_range": { "start": 0, "end": duration }
            }] }] }
        })
        .to_string(),
    )
    .expect("project")
}

fn denoise_request(end_ticks: i64, params: &Value) -> ProcessRequest {
    serde_json::from_value(json!({
        "processor": "alpha2.denoise",
        "version": 1,
        "params": params,
        "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": end_ticks } },
        "outputs": BTreeSet::from(["audio".to_owned()])
    }))
    .expect("request")
}

#[derive(Debug)]
struct DenoiseRun {
    sink: CollectAudioSink,
    summary: BTreeMap<String, OutputSummary>,
    fetched: Vec<String>,
}

fn run_denoise(
    planes: &[Vec<f32>],
    params: &Value,
    policy: &Policy,
) -> Result<DenoiseRun, ProcessDriveError> {
    let manifest = packed_manifest();
    let mut fetch = RecordingFetch::new();
    let mut processor = load_processor(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params.as_object().cloned().unwrap_or_default(),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("processor loads");

    let len = i64::try_from(planes[0].len()).expect("len");
    let end_ticks = ticks(len);
    let session = ProcessSession::new(
        &project(end_ticks),
        &manifest.descriptor,
        denoise_request(end_ticks, params),
    )
    .expect("session");
    let mut supplier = AudioSupplier {
        channels: u32::try_from(planes.len()).expect("channels"),
        planes,
    };
    let mut sink = CollectAudioSink::default();
    let summary = drive(session, &mut processor, &mut supplier, &mut sink)?;
    Ok(DenoiseRun {
        sink,
        summary,
        fetched: fetch.fetched,
    })
}

fn is_onnx_url(url: &str) -> bool {
    Path::new(url)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
}

fn load_noisy_speech_48k(total_samples: usize) -> (Vec<f32>, Vec<f32>, (usize, usize)) {
    let wav = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/first-party/silence/tests/fixtures/speech.wav"),
    )
    .expect("speech.wav");
    let pcm16: Vec<f32> = wav[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
        .collect();

    let speech_48k: Vec<f32> = (0..pcm16.len() * 3)
        .map(|n| {
            let idx = n / 3;
            let frac = f32::from(u8::try_from(n % 3).expect("mod 3")) / 3.0;
            let a = pcm16[idx];
            let b = pcm16.get(idx + 1).copied().unwrap_or(a);
            a + (b - a) * frac
        })
        .collect();

    let mut clean = vec![0.0_f32; total_samples];
    let speech_start = 12_000;
    let speech_end = 72_000.min(total_samples);
    let speech_len = speech_end - speech_start;
    clean[speech_start..speech_end].copy_from_slice(&speech_48k[..speech_len]);
    let silence = (76_000, 112_000.min(total_samples));
    if total_samples > 120_000 {
        let s2_start = 120_000;
        let s2_len = (total_samples - s2_start).min(speech_48k.len() - speech_len);
        clean[s2_start..s2_start + s2_len]
            .copy_from_slice(&speech_48k[speech_len..speech_len + s2_len]);
    }

    let mut state = 0x1234_5678_9ABC_DEF0_u64;
    let noisy: Vec<f32> = clean
        .iter()
        .map(|&s| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u1 = (f64::from(u32::try_from(state >> 40).expect("24-bit")) + 0.5)
                / f64::from(1_u32 << 24);
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let u2 = (f64::from(u32::try_from(state >> 40).expect("24-bit")) + 0.5)
                / f64::from(1_u32 << 24);
            let n = (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos() * 0.025;
            #[expect(clippy::cast_possible_truncation, reason = "sample clamped to [-1, 1]")]
            {
                (f64::from(s) + n).clamp(-1.0, 1.0) as f32
            }
        })
        .collect();

    (clean, noisy, silence)
}

fn rms(slice: &[f32]) -> f64 {
    let energy: f64 = slice.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
    (energy / f64::from(u32::try_from(slice.len()).expect("len"))).sqrt()
}

fn waveform_diff(a: &[f32], b: &[f32]) -> (f64, f64) {
    assert_eq!(a.len(), b.len());
    let mut max_err = 0.0_f64;
    let mut sq_sum = 0.0_f64;
    for (&x, &y) in a.iter().zip(b) {
        let d = (f64::from(x) - f64::from(y)).abs();
        if d > max_err {
            max_err = d;
        }
        sq_sum += d * d;
    }
    let rms_err = (sq_sum / f64::from(u32::try_from(a.len()).expect("len"))).sqrt();
    (max_err, rms_err)
}

#[test]
fn packed_manifest_declares_processor_lazy_models_and_licenses() {
    let manifest = packed_manifest();
    assert_eq!(manifest.kind, PluginKind::Processor);
    let about = manifest.about.expect("about");
    assert_eq!(about.name, "Denoise");
    assert_eq!(about.license.as_deref(), Some("MIT"));
    assert_eq!(
        manifest.descriptor.outputs[0].label(),
        Some("Denoised audio")
    );

    let onnx_names: BTreeSet<&str> = ["enc.onnx", "erb_dec.onnx", "df_dec.onnx"].into();
    let mut found = BTreeSet::new();
    for resource in &manifest.resources {
        let pinned = resource.pinned().expect("pinned");
        assert!(pinned.lazy, "{} must be lazy", resource.name);
        assert!(
            pinned.when.contains_key("quality"),
            "{} must predicate on quality",
            resource.name
        );
        found.insert(resource.name.as_str());
    }
    assert_eq!(found, onnx_names);

    let model_dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/first-party/denoise/model");
    for license_file in ["LICENSE-MIT", "LICENSE-APACHE"] {
        let src = std::fs::read_to_string(model_dir.join(license_file)).expect("src license");
        let dst =
            std::fs::read_to_string(packed("denoise").join("licenses/model").join(license_file))
                .expect("packed license");
        assert_eq!(dst, src);
    }
}

#[test]
fn fast_mode_fetches_zero_onnx_models_and_matches_between_wasm_and_native() {
    let sample_count = 480 * 240 + 36;
    let (_, noisy, (sil_start, sil_end)) = load_noisy_speech_48k(sample_count);
    let params = json!({ "quality": "fast", "strength": 1.0 });

    let wasm_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &Policy::default()).expect("wasm run");
    assert!(
        wasm_run.fetched.iter().all(|url| !is_onnx_url(url)),
        "fast mode must fetch 0 ONNX files, got {:?}",
        wasm_run.fetched
    );
    assert_eq!(
        wasm_run.summary.get("audio"),
        Some(&OutputSummary::Audio {
            sample_rate: 48_000,
            channels: 1,
            frames: sample_count as u64,
            range_start_sample: 0,
        })
    );
    assert_eq!(wasm_run.sink.planes[0].len(), sample_count);

    let native_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &native_allowed()).expect("native run");
    assert!(
        native_run.fetched.iter().all(|url| !is_onnx_url(url)),
        "native fast mode must fetch 0 ONNX files, got {:?}",
        native_run.fetched
    );

    let worker_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &isolated()).expect("isolated run");
    assert_eq!(worker_run.sink.planes[0], native_run.sink.planes[0]);

    let (max_err, rms_err) = waveform_diff(&wasm_run.sink.planes[0], &native_run.sink.planes[0]);
    assert!(
        max_err < 1e-3 && rms_err < 1e-4,
        "fast mode WASM vs Native diverged: max_err={max_err}, rms_err={rms_err}"
    );

    let in_noise = rms(&noisy[sil_start..sil_end]);
    let out_noise = rms(&wasm_run.sink.planes[0][sil_start..sil_end]);
    let drop_db = 20.0 * (in_noise / out_noise.max(1e-9)).log10();
    assert!(
        drop_db >= 12.0,
        "fast WASM noise drop {drop_db:.2} dB < 12 dB"
    );
}

#[test]
fn high_mode_fetches_all_onnx_models_and_matches_between_wasm_and_native() {
    let sample_count = 480 * 520 + 36;
    let (_, noisy, (sil_start, sil_end)) = load_noisy_speech_48k(sample_count);
    let params = json!({ "quality": "high", "strength": 1.0 });

    let wasm_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &Policy::default()).expect("wasm run");
    let onnx_fetched: BTreeSet<&str> = wasm_run
        .fetched
        .iter()
        .filter(|url| is_onnx_url(url))
        .map(String::as_str)
        .collect();
    assert_eq!(
        onnx_fetched,
        BTreeSet::from([
            "resources/enc.onnx",
            "resources/erb_dec.onnx",
            "resources/df_dec.onnx"
        ])
    );
    assert_eq!(
        wasm_run.summary.get("audio"),
        Some(&OutputSummary::Audio {
            sample_rate: 48_000,
            channels: 1,
            frames: sample_count as u64,
            range_start_sample: 0,
        })
    );
    assert_eq!(wasm_run.sink.planes[0].len(), sample_count);

    let native_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &native_allowed()).expect("native run");
    let worker_run =
        run_denoise(std::slice::from_ref(&noisy), &params, &isolated()).expect("isolated run");
    assert_eq!(worker_run.sink.planes[0], native_run.sink.planes[0]);

    let (max_err, rms_err) = waveform_diff(&wasm_run.sink.planes[0], &native_run.sink.planes[0]);
    assert!(
        max_err < 1e-3 && rms_err < 1e-4,
        "high mode WASM vs Native diverged: max_err={max_err}, rms_err={rms_err}"
    );

    let in_noise = rms(&noisy[sil_start..sil_end]);
    let out_noise = rms(&wasm_run.sink.planes[0][sil_start..sil_end]);
    let drop_db = 20.0 * (in_noise / out_noise.max(1e-9)).log10();
    assert!(
        drop_db >= 15.0,
        "high WASM noise drop {drop_db:.2} dB < 15 dB"
    );
}

#[test]
fn mismatched_mode_params_fail_cleanly_through_session() {
    let samples = vec![0.0_f32; 960];
    let failed = run_denoise(
        std::slice::from_ref(&samples),
        &json!({ "quality": "fast", "attenuation_limit_db": 20 }),
        &Policy::default(),
    )
    .expect_err("refused");
    let ProcessDriveError::Processor(error) = failed else {
        panic!("expected processor error, got {failed:?}");
    };
    assert!(
        error.message.contains("attenuation_limit_db"),
        "{}",
        error.message
    );
}
