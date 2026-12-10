//! The first-party wasm plugins over a minute of timeline against the desktop's data in
//! `tests/golden/plugin-run-<name>.json`, which `ALPHA2_UPDATE_GOLDENS=1` on a desktop rewrites.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use alpha2_test_support::{Capability, skip};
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
    made_here: Option<PathBuf>,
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
                made_here: None,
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
    let dir = std::env::temp_dir().join(format!(
        "alpha2-mobile-plugin-run-{name}-{}",
        std::process::id()
    ));
    let (manifest, sha256) = alpha2_test_support::extract::pack_plugin(
        &tests_dir().join(".."),
        &dir,
        &format!("plugins/first-party/{name}"),
    );
    Some(Packed {
        manifest,
        sha256,
        made_here: Some(dir),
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
            },
            plugin,
        )
        .expect("the run starts");
    let sets = settled(handle, RUN_SECONDS);
    println!(
        "{name}: {:.2} s for a minute of timeline",
        started.elapsed().as_secs_f64()
    );
    if let Some(dir) = packed.made_here {
        let _ = std::fs::remove_dir_all(dir);
    }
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

fn request(extractor: &str, input: Value, outputs: Value, params: Value) -> Value {
    json!({ "version": 1, "extractor": extractor, "input": input, "outputs": outputs,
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
    let wav = std::env::temp_dir().join(format!(
        "alpha2-plugin-run-clicks-{}.wav",
        std::process::id()
    ));
    write_wav(&wav, AUDIO_RATE, &click_track());
    let project = project(
        json!([{ "id": "a", "kind": "audio", "locator": "clicks.wav" }]),
        json!([{ "id": "t", "kind": "audio", "name": "Clicks",
                 "clips": [clip("c", "a", (0.0, 60.0))] }]),
    );
    let assets = HashMap::from([("a".to_owned(), wav.to_string_lossy().into_owned())]);
    let request = request(
        "alpha2.beats",
        timeline_audio(),
        json!({ "beats": "beats", "onsets": "onsets", "envelope": "envelope" }),
        json!({}),
    );
    let sets = run("beats", &project, assets, &request);
    let _ = std::fs::remove_file(&wav);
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
        "alpha2.silence",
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
        "alpha2.scenes",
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
        "alpha2.track",
        timeline_video(320),
        json!({ "center": "center", "motion": "motion" }),
        json!({ "region": { "x": 0.23, "y": 0.29, "width": 0.24, "height": 0.32 } }),
    );
    let Some(sets) = run("track", &project, bars_asset(), &request) else {
        return;
    };
    check("track", &sets, TRACK);
}
