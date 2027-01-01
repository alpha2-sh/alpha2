//! The first-party wasm plugins over a minute of timeline against the desktop's data in
//! `tests/golden/plugin-run-<name>.json`, which `ALPHA2_UPDATE_GOLDENS=1` on a desktop rewrites.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use alpha2_test_support::{Capability, ScratchDir, scratch_dir, skip};
use alpha2_time::TICKS_PER_SECOND;
use serde_json::{Value, json};

use crate::extract_cases::{settled, tests_dir};
use crate::{Alpha2, EngineConfig, ExtractRequest, Plugin, RendererMode};

const MINUTE: i64 = 60 * TICKS_PER_SECOND;
const PLUGINS_DIR: &str = "ALPHA2_PLUGINS_DIR";
const RUN_SECONDS: u64 = 1_800;
const AUDIO_RATE: u32 = 48_000;
const BEATS_HOP_TICKS: i64 = 512 * TICKS_PER_SECOND / 22_050 + 1;
const SILENCE_BLOCK_TICKS: i64 = 512 * TICKS_PER_SECOND / 16_000;
const MOST_DIFFERENCES_SHOWN: usize = 20;

#[derive(Clone, Copy)]
struct Tolerance {
    ticks: i64,
    score: f64,
    value: f64,
}

const BEATS: Tolerance = Tolerance {
    ticks: BEATS_HOP_TICKS,
    score: 1e-3,
    value: 1e-4,
};
const SILENCE: Tolerance = Tolerance {
    ticks: SILENCE_BLOCK_TICKS,
    score: 1e-3,
    value: 0.0,
};
const SCENES: Tolerance = Tolerance {
    ticks: 0,
    score: 1e-3,
    value: 0.0,
};
const TRACK: Tolerance = Tolerance {
    ticks: 0,
    score: 0.0,
    value: 1e-4,
};

fn at(seconds: f64) -> i64 {
    #[expect(clippy::cast_possible_truncation, reason = "seconds within a minute")]
    let ticks = (seconds * 120_000.0).round() as i64;
    ticks
}

struct Packed {
    manifest: PathBuf,
    sha256: String,
    _made_here: Option<ScratchDir>,
}

fn packed(name: &str) -> Option<Packed> {
    if let Some(dir) = std::env::var_os(PLUGINS_DIR) {
        let manifest = Path::new(&dir)
            .join("first-party")
            .join(name)
            .join("manifest.json");
        return match std::fs::read(&manifest) {
            Ok(bytes) => Some(Packed {
                sha256: alpha2_host_plugins::sha256_hex(&bytes),
                manifest,
                _made_here: None,
            }),
            Err(error) => {
                skip!(Capability::PackedPlugins, "{}: {error}", manifest.display());
                None
            }
        };
    }
    if cfg!(any(target_os = "android", target_os = "ios")) {
        skip!(Capability::PackedPlugins, "{PLUGINS_DIR} is not set");
        return None;
    }
    let dir = scratch_dir(&format!("mobile-plugin-run-{name}"));
    let (manifest, sha256) = alpha2_test_support::extract::pack_plugin(
        &tests_dir().join(".."),
        &dir,
        &format!("plugins/first-party/{name}"),
    );
    Some(Packed {
        manifest,
        sha256,
        _made_here: Some(dir),
    })
}

fn run(
    name: &str,
    project: &Value,
    assets: HashMap<String, String>,
    request: &Value,
) -> Option<Value> {
    let packed = packed(name)?;
    let plugin = Plugin::load(
        packed.manifest.to_string_lossy().into_owned(),
        packed.sha256,
        HashMap::new(),
    )
    .expect("the plugin loads");
    let engine = Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        ..EngineConfig::default()
    });
    let started = Instant::now();
    let handle = Arc::clone(&engine)
        .extract_plugin(
            ExtractRequest {
                project_json: project.to_string(),
                request_json: request.to_string(),
                assets,
                made_from_json: None,
                effects_json: None,
                effect_assets: HashMap::new(),
                frames: HashMap::new(),
                resources: HashMap::new(),
            },
            plugin,
            None,
        )
        .expect("the run starts");
    let sets = settled(handle, RUN_SECONDS);
    println!(
        "{name}: {:.2} s for a minute of timeline",
        started.elapsed().as_secs_f64()
    );
    Some(serde_json::from_str(&sets.expect("the run ends with data")).expect("json"))
}

fn without_provenance(sets: &Value) -> Value {
    let mut sets = sets.clone();
    for set in sets.as_array_mut().expect("data sets") {
        set.as_object_mut().expect("a data set").remove("made_by");
    }
    sets
}

fn differences(
    (key, at): (&str, &str),
    found: &Value,
    desktop: &Value,
    tolerance: Tolerance,
    out: &mut Vec<String>,
) {
    match (found, desktop) {
        (Value::Array(found), Value::Array(desktop)) if found.len() == desktop.len() => {
            for (index, (found, desktop)) in found.iter().zip(desktop).enumerate() {
                differences(
                    (key, &format!("{at}[{index}]")),
                    found,
                    desktop,
                    tolerance,
                    out,
                );
            }
        }
        (Value::Array(found), Value::Array(desktop)) => out.push(format!(
            "{at}: {} items, desktop {}",
            found.len(),
            desktop.len()
        )),
        (Value::Object(found), Value::Object(desktop)) => {
            for name in found.keys().chain(desktop.keys()).collect::<BTreeSet<_>>() {
                differences(
                    (name, &format!("{at}.{name}")),
                    found.get(name).unwrap_or(&Value::Null),
                    desktop.get(name).unwrap_or(&Value::Null),
                    tolerance,
                    out,
                );
            }
        }
        (Value::Number(found_number), Value::Number(desktop_number)) => {
            #[expect(clippy::cast_precision_loss, reason = "ticks within a minute")]
            let limit = match key {
                "start" | "end" => tolerance.ticks as f64,
                "score" => tolerance.score,
                "values" => tolerance.value,
                _ => 0.0,
            };
            let gap = (found_number.as_f64().expect("a number")
                - desktop_number.as_f64().expect("a number"))
            .abs();
            if gap > limit {
                out.push(format!("{at}: {found}, desktop {desktop}"));
            }
        }
        _ if found == desktop => {}
        _ => out.push(format!("{at}: {found}, desktop {desktop}")),
    }
}

fn check(name: &str, sets: &Value, tolerance: Tolerance) {
    let found = without_provenance(sets);
    let file = format!("golden/plugin-run-{name}.json");
    let update =
        std::env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1"));
    if update && !cfg!(any(target_os = "android", target_os = "ios")) {
        let mut text = serde_json::to_string_pretty(&found).expect("json");
        text.push('\n');
        std::fs::write(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests")
                .join(&file),
            text,
        )
        .expect("the golden");
        return;
    }
    let desktop: Value = serde_json::from_slice(
        &std::fs::read(tests_dir().join(&file)).expect("the desktop's data"),
    )
    .expect("json");
    let mut out = Vec::new();
    differences(("", name), &found, &desktop, tolerance, &mut out);
    assert!(
        out.is_empty(),
        "{} differences from the desktop's data, the first: {:#?}",
        out.len(),
        &out[..out.len().min(MOST_DIFFERENCES_SHOWN)]
    );
}

fn project(sources: Value, tracks: Value) -> Value {
    json!({
        "id": "p", "name": "P", "schema_version": 1,
        "settings": { "frame_rate": { "num": 30, "den": 1 }, "width": 320, "height": 180,
                      "sample_rate": AUDIO_RATE },
        "sources": sources,
        "timeline": { "tracks": tracks },
    })
}

fn clip(id: &str, source: &str, (start, end): (f64, f64)) -> Value {
    let (start, end) = (at(start), at(end));
    json!({ "id": id, "source_id": source,
            "timeline_range": { "start": start, "end": end },
            "source_range": { "start": 0, "end": end - start } })
}

fn fill(id: &str, [red, green, blue]: [f64; 3]) -> Value {
    json!({ "id": id, "kind": "generated", "locator": "",
            "generator": { "type": "fill", "paint": { "type": "solid",
                "color": { "red": red, "green": green, "blue": blue, "alpha": 1.0 } } } })
}

fn request(
    (extractor, version): (&str, u32),
    input: Value,
    outputs: Value,
    params: Value,
) -> Value {
    json!({ "version": version, "extractor": extractor, "input": input, "outputs": outputs,
            "params": params })
}

fn timeline_video(size: u32) -> Value {
    json!({ "from": "timeline", "range": { "start": 0, "end": MINUTE },
            "frame_rate": { "num": 10, "den": 1 }, "size": size })
}

fn timeline_audio() -> Value {
    json!({ "from": "timeline", "range": { "start": 0, "end": MINUTE } })
}

fn write_wav(path: &Path, rate: u32, samples: &[i16]) {
    let data = u32::try_from(samples.len() * 2).expect("short");
    let mut wav = Vec::with_capacity(44 + samples.len() * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + data).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data.to_le_bytes());
    for sample in samples {
        wav.extend(sample.to_le_bytes());
    }
    std::fs::write(path, wav).expect("the WAV file");
}

fn click_track() -> Vec<i16> {
    const BEATS_PER_MINUTE: i64 = 112;
    const CLICK: i64 = 1_440;
    let length = 60 * i64::from(AUDIO_RATE);
    let mut samples = vec![0_i16; usize::try_from(length).expect("small")];
    let mut state: u32 = 0x2545_f491;
    let mut beat = 0;
    loop {
        let first = beat * length / BEATS_PER_MINUTE;
        if first + CLICK > length {
            break;
        }
        let peak = if beat % 4 == 0 { 24_000 } else { 12_000 };
        for offset in 0..CLICK {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = i64::from(state >> 16) - 32_768;
            let value = noise * peak / 32_768 * (CLICK - offset) / CLICK;
            samples[usize::try_from(first + offset).expect("inside")] =
                i16::try_from(value).expect("within 16 bits");
        }
        beat += 1;
    }
    samples
}

#[test]
#[ignore = "a minute of CPU timeline; run in release with --ignored"]
fn the_beats_plugin_over_a_minute_of_clicks_gives_the_desktop_data() {
    let dir = scratch_dir("plugin-run-clicks");
    let wav = dir.join("clicks.wav");
    write_wav(&wav, AUDIO_RATE, &click_track());
    let project = project(
        json!([{ "id": "a", "kind": "audio", "locator": "clicks.wav" }]),
        json!([{ "id": "t", "kind": "audio", "name": "Clicks",
                 "clips": [clip("c", "a", (0.0, 60.0))] }]),
    );
    let assets = HashMap::from([("a".to_owned(), wav.to_string_lossy().into_owned())]);
    let request = request(
        ("alpha2.beats", 1),
        timeline_audio(),
        json!({ "beats": "beats", "onsets": "onsets", "envelope": "envelope" }),
        json!({}),
    );
    let sets = run("beats", &project, assets, &request);
    let Some(sets) = sets else { return };
    check("beats", &sets, BEATS);
}

#[test]
#[ignore = "a minute of CPU timeline; run in release with --ignored"]
fn the_silence_plugin_over_a_minute_of_speech_gives_the_desktop_data() {
    let speech = tests_dir().join("../plugins/first-party/silence/tests/fixtures/speech.wav");
    let project = project(
        json!([{ "id": "a", "kind": "audio", "locator": "speech.wav" }]),
        json!([{ "id": "t", "kind": "audio", "name": "Speech", "clips": [
            clip("s1", "a", (0.0, 12.96)), clip("s2", "a", (15.0, 27.96)),
            clip("s3", "a", (30.0, 42.96)), clip("s4", "a", (45.0, 57.96)),
        ] }]),
    );
    let assets = HashMap::from([("a".to_owned(), speech.to_string_lossy().into_owned())]);
    let request = request(
        ("alpha2.silence", 1),
        timeline_audio(),
        json!({ "silence": "silence" }),
        json!({}),
    );
    let Some(sets) = run("silence", &project, assets, &request) else {
        return;
    };
    check("silence", &sets, SILENCE);
}

fn centred_rectangle(side: f64, color: &str) -> Value {
    json!({ "type": "group", "items": [
        { "type": "rectangle", "center": { "mode": "constant", "value": { "x": 0.5, "y": 0.5 } },
          "size": { "mode": "constant", "value": { "x": side, "y": side } } },
        { "type": "fill", "paint": { "mode": "constant",
                                     "value": { "type": "solid", "color": color } } },
    ] })
}

fn linear_key(seconds: f64, x: f64, y: f64) -> Value {
    json!({ "time": at(seconds), "value": { "x": x, "y": y },
            "interpolation": { "type": "linear" } })
}

fn bars() -> Value {
    json!({ "id": "bars", "kind": "image", "locator": "bars.png" })
}

fn bars_asset() -> HashMap<String, String> {
    let path = tests_dir().join("corpus/h264-bt709-hflip-autorotate.png");
    HashMap::from([("bars".to_owned(), path.to_string_lossy().into_owned())])
}

#[test]
#[ignore = "a minute of CPU timeline; run in release with --ignored"]
fn the_scenes_plugin_over_a_minute_of_shots_gives_the_desktop_data() {
    let mut zoomed = clip("bars-zoomed", "bars", (22.0, 30.0));
    zoomed["visual"] = json!({ "scale": { "mode": "constant", "value": { "x": 2.0, "y": 2.0 } } });
    let mut panned = clip("bars-panned", "bars", (54.0, 60.0));
    panned["visual"] = json!({ "position": { "mode": "keyframes", "keyframes": [
        linear_key(0.0, 0.4, 0.5), linear_key(6.0, 0.6, 0.5),
    ] } });
    let project = project(
        json!([
            fill("blue", [0.1, 0.3, 0.8]), fill("black", [0.0, 0.0, 0.0]),
            fill("orange", [0.9, 0.5, 0.1]), fill("purple", [0.5, 0.2, 0.6]),
            { "id": "box", "kind": "generated", "locator": "", "generator": { "type": "shapes",
              "items": [centred_rectangle(0.3, "#ffcc00"), centred_rectangle(1.0, "#208030")] } },
            bars(),
        ]),
        json!([{ "id": "t", "kind": "video", "name": "Shots", "clips": [
            clip("blue-1", "blue", (0.0, 6.0)), clip("bars-1", "bars", (6.0, 13.0)),
            clip("black-1", "black", (13.0, 15.0)), clip("orange", "orange", (15.0, 22.0)),
            zoomed, clip("black-2", "black", (30.0, 31.5)), clip("box", "box", (31.5, 40.0)),
            clip("purple", "purple", (40.0, 48.0)), clip("blue-2", "blue", (48.0, 54.0)), panned,
        ] }]),
    );
    let request = request(
        ("alpha2.scenes", 1),
        timeline_video(160),
        json!({ "cuts": "cuts", "black": "black" }),
        json!({}),
    );
    let Some(sets) = run("scenes", &project, bars_asset(), &request) else {
        return;
    };
    check("scenes", &sets, SCENES);
}

#[test]
#[ignore = "a minute of CPU timeline; run in release with --ignored"]
fn the_track_plugin_over_a_minute_of_a_moving_picture_gives_the_desktop_data() {
    let mut moving = clip("bars", "bars", (0.0, 60.0));
    moving["visual"] = json!({
        "scale": { "mode": "constant", "value": { "x": 0.4, "y": 0.4 } },
        "position": { "mode": "keyframes", "keyframes": [
            linear_key(0.0, 0.35, 0.45), linear_key(20.0, 0.65, 0.5),
            linear_key(40.0, 0.5, 0.6), linear_key(60.0, 0.4, 0.4),
        ] },
    });
    let project = project(
        json!([fill("ground", [0.45, 0.45, 0.45]), bars()]),
        json!([
            { "id": "t-ground", "kind": "video", "name": "Ground",
              "clips": [clip("g", "ground", (0.0, 60.0))] },
            { "id": "t-bars", "kind": "video", "name": "Bars", "clips": [moving] },
        ]),
    );
    let request = request(
        ("alpha2.track", 2),
        timeline_video(320),
        json!({ "center": "center", "correction": "correction" }),
        json!({ "region": { "x": 0.23, "y": 0.29, "width": 0.24, "height": 0.32 } }),
    );
    let Some(sets) = run("track", &project, bars_asset(), &request) else {
        return;
    };
    check("track", &sets, TRACK);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod derived_media_fixture_tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use alpha2_container::{ContainerReader, Mp4Reader, TrackKind};
    use alpha2_host_media::probe::sha256;
    use alpha2_media::CancelToken;

    use super::*;
    use crate::platform::{ExportJob, Platform};
    use crate::process::tests::{RecordingState, RecordingVideoEncoders};
    use crate::process::{MATTE_COLOR, ProcessHandle};
    use crate::run_progress::{RunProgress, RunProgressEvent};
    use crate::{Alpha2Error, ExportOutcome, ProcessRequest, ProgressFailure};

    fn fixture_dir(name: &str) -> ScratchDir {
        scratch_dir(&format!("mobile-fixture-{name}"))
    }

    fn settled_process(handle: Arc<ProcessHandle>, seconds: u64) -> Result<String, Alpha2Error> {
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(pollster::block_on(handle.outcome()));
        });
        wait.recv_timeout(Duration::from_secs(seconds))
            .expect("the process settled in time")
    }

    fn read_float_wav(path: &Path) -> (u16, u16, u32, Vec<f32>) {
        let bytes = std::fs::read(path).expect("wav");
        assert!(bytes.len() >= 44);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        let format_tag = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        let rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let data_bytes = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        assert_eq!(bytes.len(), 44 + data_bytes);
        let samples = bytes[44..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&chunk| f32::from_le_bytes(chunk))
            .collect();
        (format_tag, channels, rate, samples)
    }

    #[derive(Default)]
    struct RecordingProgress {
        events: Mutex<Vec<RunProgressEvent>>,
        fail_after: Option<usize>,
    }

    impl RunProgress for RecordingProgress {
        fn on_progress(&self, event: RunProgressEvent) -> Result<(), ProgressFailure> {
            let mut events = self
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            events.push(event);
            if self.fail_after.is_some_and(|limit| events.len() >= limit) {
                return Err(ProgressFailure::Failed {
                    reason: "listener aborted".into(),
                });
            }
            Ok(())
        }
    }

    struct MockVideoEncoderPlatform {
        encoders: Arc<RecordingVideoEncoders>,
    }

    impl Platform for MockVideoEncoderPlatform {
        fn media_capabilities(&self) -> Value {
            json!({ "containers": ["mp4"], "videoEncoders": ["h264"], "audioEncoders": [] })
        }

        fn open_check(
            &self,
            _path: &Path,
            _kind: alpha2_model::MediaKind,
        ) -> Result<Option<String>, String> {
            Ok(None)
        }

        fn export(&self, _job: ExportJob) -> Result<ExportOutcome, Alpha2Error> {
            Err(Alpha2Error::Unsupported {
                reason: "mock platform".into(),
            })
        }

        fn video_encoders(&self) -> Option<Arc<dyn alpha2_host_media::encode::VideoEncoders>> {
            Some(Arc::clone(&self.encoders) as Arc<dyn alpha2_host_media::encode::VideoEncoders>)
        }
    }

    fn copy_dir(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).expect("mkdir");
        for entry in std::fs::read_dir(src).expect("read_dir") {
            let entry = entry.expect("entry");
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if from.is_dir() {
                copy_dir(&from, &to);
            } else {
                std::fs::copy(&from, &to).expect("copy");
            }
        }
    }

    fn assert_two_frames_reported(progress: &RecordingProgress) {
        let events = progress.events.lock().expect("lock");
        let stages = events
            .iter()
            .map(|event| (event.stage.as_str(), event.completed, event.covered))
            .collect::<Vec<_>>();
        assert_eq!(
            stages,
            [
                ("begin", 0, 0),
                ("pass", 0, 0),
                ("pass", 1, 0),
                ("pass", 2, 4_000),
                ("end", 2, 8_000)
            ]
        );
    }

    #[test]
    fn lazy_mode_bundled_fetches_only_matched_lazy_resource() {
        let dir = fixture_dir("lazy-mode");
        let pack_dir = dir.join("pack");
        let (packed_manifest, sha256) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &pack_dir,
            "plugins/fixtures/lazy-mode",
        );
        let bundle_dir = dir.join("bundle");
        copy_dir(packed_manifest.parent().expect("pack parent"), &bundle_dir);
        let manifest = bundle_dir.join("manifest.json");
        let first_resource = bundle_dir.join("resources/mode_a.bin");
        let second_resource = bundle_dir.join("resources/mode_b.bin");
        let first_bytes = std::fs::read(&first_resource).expect("mode_a");
        let second_bytes = std::fs::read(&second_resource).expect("mode_b");
        std::fs::remove_file(&second_resource).expect("remove mode_b");

        let plugin_wasm = Plugin::load(
            manifest.to_string_lossy().into_owned(),
            sha256.clone(),
            HashMap::new(),
        )
        .expect("Plugin::load succeeds without unmatched lazy resource");
        let plugin_bundled = Plugin::load_bundled(
            manifest.to_string_lossy().into_owned(),
            sha256,
            None,
            HashMap::new(),
        )
        .expect("Plugin::load_bundled succeeds without unmatched lazy resource");
        assert_eq!(plugin_wasm.kind(), "extractor");
        assert_eq!(plugin_bundled.kind(), "extractor");

        let proj = project(
            json!([fill("blue", [0.1, 0.2, 0.8])]),
            json!([{ "id": "t", "kind": "video", "name": "V",
                     "clips": [clip("c", "blue", (0.0, 0.2))] }]),
        );
        let engine = Alpha2::new(EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        });
        let run_mode = |plugin: Arc<Plugin>, params: Value| {
            let req = request(
                ("alpha2.test.lazy_mode", 1),
                json!({
                    "from": "timeline",
                    "range": { "start": 0, "end": 8000 },
                    "frame_rate": { "num": 30, "den": 1 },
                    "size": 32,
                }),
                json!({ "selected": "selected" }),
                params,
            );
            let progress = Arc::new(RecordingProgress::default());
            let handle = Arc::clone(&engine)
                .extract_plugin(
                    ExtractRequest {
                        project_json: proj.to_string(),
                        request_json: req.to_string(),
                        assets: HashMap::new(),
                        made_from_json: None,
                        effects_json: None,
                        effect_assets: HashMap::new(),
                        frames: HashMap::new(),
                        resources: HashMap::new(),
                    },
                    plugin,
                    Some(Arc::clone(&progress) as Arc<dyn RunProgress>),
                )
                .expect("started");
            let sets = settled(handle, 120);
            if sets.is_ok() {
                assert_two_frames_reported(&progress);
            }
            sets
        };

        let sets_a: Value = serde_json::from_str(
            &run_mode(Arc::clone(&plugin_wasm), json!({ "mode": "a" })).expect("mode a"),
        )
        .expect("json");
        assert_eq!(sets_a[0]["words"][0]["text"], "a:lazy-mode-payload-a");

        let sets_default: Value = serde_json::from_str(
            &run_mode(Arc::clone(&plugin_bundled), json!({})).expect("default mode"),
        )
        .expect("json");
        assert_eq!(sets_default[0]["words"][0]["text"], "a:lazy-mode-payload-a");

        let missing_b = run_mode(Arc::clone(&plugin_wasm), json!({ "mode": "b" }))
            .expect_err("missing mode_b must fail when mode b requested");
        assert_eq!(missing_b.code(), alpha2_host_plugins::codes::FETCH_FAILED);

        std::fs::write(&second_resource, &second_bytes).expect("restore mode_b");
        std::fs::remove_file(&first_resource).expect("remove mode_a");
        let sets_b: Value = serde_json::from_str(
            &run_mode(plugin_bundled, json!({ "mode": "b" })).expect("mode b"),
        )
        .expect("json");
        assert_eq!(sets_b[0]["words"][0]["text"], "b:lazy-mode-payload-b");

        let _ = std::fs::write(&first_resource, &first_bytes);
    }

    fn audio_gain_request(proj: &Value, input_wav: &Path, output_wav: &Path) -> ProcessRequest {
        ProcessRequest {
            project_json: proj.to_string(),
            request_json: json!({
                "input": {
                    "from": "timeline",
                    "range": { "start": 0, "end": 12_000 },
                },
                "params": { "gain": 0.5 },
            })
            .to_string(),
            assets: HashMap::from([("a".to_owned(), input_wav.to_string_lossy().into_owned())]),
            outputs: HashMap::from([(
                "audio".to_owned(),
                output_wav.to_string_lossy().into_owned(),
            )]),
            made_from_json: None,
            effects_json: None,
            effect_assets: HashMap::new(),
            frames: HashMap::new(),
            resources: HashMap::new(),
            overwrite: false,
        }
    }

    fn verify_audio_gain_output(result: &Value, output_wav: &Path, manifest_sha: &str) {
        let audio = &result["outputs"]["audio"];
        assert_eq!(audio["kind"], "audio");
        assert_eq!(audio["sampleRate"], AUDIO_RATE);
        let channels = u16::try_from(audio["channels"].as_u64().expect("channels")).expect("u16");
        let frames = audio["frames"].as_u64().expect("frames");
        assert_eq!(frames, 4_800);
        let bytes = audio["bytes"].as_u64().expect("bytes");
        assert_eq!(bytes, 44 + frames * u64::from(channels) * 4);
        assert_eq!(
            audio["sha256"].as_str(),
            Some(
                sha256(output_wav, &CancelToken::default())
                    .expect("sha")
                    .as_str()
            )
        );
        assert_eq!(result["madeBy"]["processor"], "alpha2.test.audio_gain");
        assert_eq!(result["madeBy"]["plugin"]["manifest_sha256"], manifest_sha);
        assert_eq!(
            result["madeBy"]["plugin"]["artifact_sha256"]
                .as_str()
                .map(str::len),
            Some(64)
        );

        let (tag, wav_channels, wav_rate, wav_samples) = read_float_wav(output_wav);
        assert_eq!(tag, 3);
        assert_eq!(wav_channels, channels);
        assert_eq!(wav_rate, AUDIO_RATE);
        assert_eq!(
            wav_samples.len(),
            usize::try_from(frames).expect("frames") * usize::from(channels)
        );
        assert!(
            (wav_samples[0].abs() - 0.25_f32).abs() < 0.02,
            "first sample {}, expected ~0.25",
            wav_samples[0]
        );
    }

    #[test]
    fn a_processor_result_names_its_input_and_the_fingerprint_of_its_source() {
        let dir = fixture_dir("process-made-by");
        let (manifest, manifest_sha) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &dir.join("pack"),
            "plugins/fixtures/audio-gain",
        );
        let plugin = Plugin::load(
            manifest.to_string_lossy().into_owned(),
            manifest_sha,
            HashMap::new(),
        )
        .expect("processor loads");
        let input_wav = dir.join("input.wav");
        write_wav(&input_wav, AUDIO_RATE, &[16_384; 4_800]);
        let proj = project(
            json!([{ "id": "a", "kind": "audio", "locator": "input.wav" }]),
            json!([{ "id": "t", "kind": "audio", "name": "Audio",
                     "clips": [clip("c", "a", (0.0, 0.1))] }]),
        );
        let engine = Alpha2::new(EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        });
        let fingerprint = json!({ "byte_length": 9_644, "duration_ticks": 12_000 });
        for (input, expected) in [
            (
                json!({ "from": "source", "source_id": "a",
                        "range": { "start": 0, "end": 12_000 },
                        "passes": [{ "start": 0, "direction": "forward" }] }),
                &fingerprint,
            ),
            (
                json!({ "from": "timeline", "range": { "start": 0, "end": 12_000 } }),
                &Value::Null,
            ),
        ] {
            let output_wav = dir.join(format!("{}.wav", input["from"].as_str().expect("from")));
            let handle = Arc::clone(&engine)
                .process_plugin(
                    ProcessRequest {
                        request_json: json!({ "input": input, "params": { "gain": 0.5 } })
                            .to_string(),
                        made_from_json: Some(fingerprint.to_string()),
                        ..audio_gain_request(&proj, &input_wav, &output_wav)
                    },
                    Arc::clone(&plugin),
                    None,
                )
                .expect("process starts");
            let result: Value =
                serde_json::from_str(&settled_process(handle, 120).expect("process finishes"))
                    .expect("json");
            assert_eq!(result["madeBy"]["input"], input);
            assert_eq!(&result["madeBy"]["input_fingerprint"], expected);
        }
    }

    #[test]
    fn audio_gain_processor_writes_verified_float32_wav() {
        let dir = fixture_dir("audio-gain");
        let pack_dir = dir.join("pack");
        let (manifest, manifest_sha) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &pack_dir,
            "plugins/fixtures/audio-gain",
        );
        let plugin = Plugin::load(
            manifest.to_string_lossy().into_owned(),
            manifest_sha.clone(),
            HashMap::new(),
        )
        .expect("processor loads");
        assert_eq!(plugin.kind(), "processor");

        let input_wav = dir.join("input.wav");
        let samples_in: Vec<i16> = (0..4_800)
            .map(|i| if i % 2 == 0 { 16_384 } else { -16_384 })
            .collect();
        write_wav(&input_wav, AUDIO_RATE, &samples_in);

        let proj = project(
            json!([{ "id": "a", "kind": "audio", "locator": "input.wav" }]),
            json!([{ "id": "t", "kind": "audio", "name": "Audio",
                     "clips": [clip("c", "a", (0.0, 0.1))] }]),
        );
        let output_wav = dir.join("denoised.wav");
        let engine = Alpha2::new(EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        });
        let progress = Arc::new(RecordingProgress::default());
        let handle = Arc::clone(&engine)
            .process_plugin(
                audio_gain_request(&proj, &input_wav, &output_wav),
                Arc::clone(&plugin),
                Some(Arc::clone(&progress) as Arc<dyn RunProgress>),
            )
            .expect("process starts");
        let result: Value =
            serde_json::from_str(&settled_process(handle, 120).expect("process finishes"))
                .expect("json");
        verify_audio_gain_output(&result, &output_wav, &manifest_sha);

        let stages: Vec<String> = progress
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|event| event.stage.clone())
            .collect();
        assert_eq!(stages.first().map(String::as_str), Some("begin"));
        assert!(stages.iter().any(|stage| stage == "pass"));
        assert_eq!(stages.last().map(String::as_str), Some("end"));

        let aborted_wav = dir.join("aborted.wav");
        let failing_progress = Arc::new(RecordingProgress {
            events: Mutex::new(Vec::new()),
            fail_after: Some(2),
        });
        let handle = Arc::clone(&engine)
            .process_plugin(
                audio_gain_request(&proj, &input_wav, &aborted_wav),
                Arc::clone(&plugin),
                Some(failing_progress),
            )
            .expect("process starts");
        let err = settled_process(handle, 120).expect_err("progress failure stops run");
        assert_eq!(err.code(), "PROGRESS_CALLBACK_FAILED");
        assert!(!aborted_wav.exists());

        verify_overwrite_and_collision(
            &engine,
            &plugin,
            &proj,
            &input_wav,
            &output_wav,
            &manifest_sha,
        );
    }

    fn verify_overwrite_and_collision(
        engine: &Arc<Alpha2>,
        plugin: &Arc<Plugin>,
        proj: &Value,
        input_wav: &Path,
        output_wav: &Path,
        manifest_sha: &str,
    ) {
        let collision = Arc::clone(engine)
            .process_plugin(
                ProcessRequest {
                    overwrite: true,
                    ..audio_gain_request(proj, input_wav, input_wav)
                },
                Arc::clone(plugin),
                None,
            )
            .err()
            .expect("output matching input must be refused");
        assert_eq!(collision.code(), "INVALID_INPUT");

        let no_overwrite_handle = Arc::clone(engine)
            .process_plugin(
                audio_gain_request(proj, input_wav, output_wav),
                Arc::clone(plugin),
                None,
            )
            .expect("starts before sink claims existing target");
        let no_overwrite = settled_process(no_overwrite_handle, 120)
            .expect_err("existing output without overwrite must fail");
        assert_eq!(no_overwrite.code(), "IO_ERROR");

        let overwrite_handle = Arc::clone(engine)
            .process_plugin(
                ProcessRequest {
                    overwrite: true,
                    ..audio_gain_request(proj, input_wav, output_wav)
                },
                Arc::clone(plugin),
                None,
            )
            .expect("overwrite starts");
        let replaced: Value = serde_json::from_str(
            &settled_process(overwrite_handle, 120).expect("overwrite finishes"),
        )
        .expect("json");
        verify_audio_gain_output(&replaced, output_wav, manifest_sha);
    }

    fn verify_matte_mp4(path: &Path, state: &Mutex<RecordingState>) {
        let recorded = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(recorded.configs.len(), 1);
        assert_eq!(recorded.configs[0].color, MATTE_COLOR);
        assert_eq!(recorded.configs[0].keyframe_interval, 15);
        assert_eq!(recorded.frames.len(), 3);
        for frame in &recorded.frames {
            assert_eq!(frame.y[16 * 256 + 16], 0);
            assert_eq!(frame.y[112 * 256 + 128], 255);
            assert_eq!(frame.y[176 * 256 + 128], 128);
            assert!(frame.u.iter().all(|&byte| byte == 128));
            assert!(frame.v.iter().all(|&byte| byte == 128));
        }

        let mut reader = Mp4Reader::open(path).expect("parse mp4");
        let track = reader
            .tracks()
            .iter()
            .find(|track| track.kind == TrackKind::Video)
            .expect("video track");
        let track_id = track.id;
        assert_eq!(
            track.video.as_ref().expect("video").color,
            Some(MATTE_COLOR)
        );
        let mut packets = 0_u64;
        while reader.next_packet(track_id).expect("packet").is_some() {
            packets += 1;
        }
        assert_eq!(packets, 3);
    }

    #[test]
    fn matte_box_processor_delivers_full_range_masks_and_writes_full_range_mp4() {
        let dir = fixture_dir("matte-box");
        let pack_dir = dir.join("pack");
        let (manifest, manifest_sha) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &pack_dir,
            "plugins/fixtures/matte-box",
        );
        let plugin = Plugin::load(
            manifest.to_string_lossy().into_owned(),
            manifest_sha.clone(),
            HashMap::new(),
        )
        .expect("matte processor loads");
        assert_eq!(plugin.kind(), "processor");

        let proj = project(
            json!([fill("red", [1.0, 0.0, 0.0])]),
            json!([{ "id": "t", "kind": "video", "name": "V",
                     "clips": [clip("c", "red", (0.0, 0.2))] }]),
        );
        let matte_mp4 = dir.join("matte.mp4");
        let make_request = |path: &Path| ProcessRequest {
            project_json: proj.to_string(),
            request_json: json!({
                "input": {
                    "from": "timeline",
                    "range": { "start": 0, "end": 12_000 },
                    "frame_rate": { "num": 30, "den": 1 },
                    "size": 128,
                },
                "params": {},
            })
            .to_string(),
            assets: HashMap::new(),
            outputs: HashMap::from([("matte".to_owned(), path.to_string_lossy().into_owned())]),
            made_from_json: None,
            effects_json: None,
            effect_assets: HashMap::new(),
            frames: HashMap::new(),
            resources: HashMap::new(),
            overwrite: false,
        };

        #[cfg(not(any(target_os = "android", target_vendor = "apple")))]
        {
            let unsupported_mp4 = dir.join("unsupported.mp4");
            let plain_engine = Alpha2::new(EngineConfig {
                renderer: RendererMode::Cpu,
                ..EngineConfig::default()
            });
            let handle = plain_engine
                .process_plugin(make_request(&unsupported_mp4), Arc::clone(&plugin), None)
                .expect("starts");
            let err = settled_process(handle, 120).expect_err("no video encoders on Linux");
            assert!(matches!(err, Alpha2Error::Unsupported { .. }), "{err:?}");
            assert!(!unsupported_mp4.exists());
        }

        let (encoders, state): (RecordingVideoEncoders, Arc<Mutex<RecordingState>>) =
            RecordingVideoEncoders::new();
        let platform = Arc::new(MockVideoEncoderPlatform {
            encoders: Arc::new(encoders),
        });
        let engine = Alpha2::with_platform(
            EngineConfig {
                renderer: RendererMode::Cpu,
                ..EngineConfig::default()
            },
            platform,
        );
        let handle = engine
            .process_plugin(make_request(&matte_mp4), plugin, None)
            .expect("starts");
        let result: Value =
            serde_json::from_str(&settled_process(handle, 120).expect("finishes")).expect("json");
        let matte = &result["outputs"]["matte"];
        assert_eq!(matte["kind"], "video_matte");
        assert_eq!(matte["codec"], "h264");
        assert_eq!(matte["width"], 256);
        assert_eq!(matte["height"], 256);
        assert_eq!(matte["frames"], 3);
        assert_eq!(
            matte["sha256"].as_str(),
            Some(
                sha256(&matte_mp4, &CancelToken::default())
                    .expect("sha")
                    .as_str()
            )
        );
        assert_eq!(result["madeBy"]["processor"], "alpha2.test.matte_box");
        assert_eq!(result["madeBy"]["plugin"]["manifest_sha256"], manifest_sha);

        verify_matte_mp4(&matte_mp4, &state);
    }

    #[test]
    fn a_processor_over_the_timeline_draws_an_image_sequence_source() {
        let dir = fixture_dir("matte-sequence");
        let pack_dir = dir.join("pack");
        let (manifest, manifest_sha) = alpha2_test_support::extract::pack_plugin(
            &tests_dir().join(".."),
            &pack_dir,
            "plugins/fixtures/matte-box",
        );
        let plugin = Plugin::load(
            manifest.to_string_lossy().into_owned(),
            manifest_sha,
            HashMap::new(),
        )
        .expect("matte processor loads");
        let proj = project(
            json!([{ "id": "seq", "locator": "sequence://frames", "kind": "video", "provider": {
                "format": "image_sequence", "frames": ["f1", "f2"],
                "frame_rate": { "num": 10, "den": 1 } } }]),
            json!([{ "id": "t", "kind": "video", "name": "V",
                     "clips": [clip("c", "seq", (0.0, 0.2))] }]),
        );
        let frame = |name: &str| {
            tests_dir()
                .join("corpus/extensions")
                .join(name)
                .to_string_lossy()
                .into_owned()
        };
        let matte_mp4 = dir.join("matte.mp4");
        let request = |frames: HashMap<String, Vec<String>>| ProcessRequest {
            project_json: proj.to_string(),
            request_json: json!({
                "input": {
                    "from": "timeline",
                    "range": { "start": 0, "end": 12_000 },
                    "frame_rate": { "num": 30, "den": 1 },
                    "size": 128,
                },
                "params": {},
            })
            .to_string(),
            outputs: HashMap::from([(
                "matte".to_owned(),
                matte_mp4.to_string_lossy().into_owned(),
            )]),
            frames,
            overwrite: true,
            ..ProcessRequest::default()
        };
        let (encoders, _state) = RecordingVideoEncoders::new();
        let engine = Alpha2::with_platform(
            EngineConfig {
                renderer: RendererMode::Cpu,
                ..EngineConfig::default()
            },
            Arc::new(MockVideoEncoderPlatform {
                encoders: Arc::new(encoders),
            }),
        );

        let without = Arc::clone(&engine)
            .process_plugin(request(HashMap::new()), Arc::clone(&plugin), None)
            .and_then(|handle| settled_process(handle, 120));
        assert!(without.is_err(), "{without:?}");

        let frames = HashMap::from([(
            "seq".to_owned(),
            vec![frame("sequence_0007.png"), frame("sequence_0008.png")],
        )]);
        let handle = engine
            .process_plugin(request(frames), plugin, None)
            .expect("starts");
        let result: Value =
            serde_json::from_str(&settled_process(handle, 120).expect("finishes")).expect("json");
        assert_eq!(result["outputs"]["matte"]["frames"], 3);
    }
}
