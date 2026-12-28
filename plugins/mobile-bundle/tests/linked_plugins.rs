//! Host-target integration tests for statically linked bundled plugins.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use alpha2_engine::extract::ArtifactKind;
use alpha2_host_plugins::{Isolation, Policy, TARGET, parse_manifest, select, sha256_hex};
use alpha2_mobile_bundle::{
    Alpha2, EngineConfig, ExtractRequest, Plugin, ProcessRequest, RendererMode, SelectedArtifact,
    StaticPluginRegistry,
};
use alpha2_time::TICKS_PER_SECOND;
use serde_json::{Value, json};
use tempfile::TempDir;

const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const AUDIO_RATE: u32 = 48_000;

struct BundledPluginSpec {
    dir: &'static str,
    id: &'static str,
    library: &'static str,
    kind: &'static str,
}

const BUNDLED_PLUGINS: &[BundledPluginSpec] = &[
    BundledPluginSpec {
        dir: "beats",
        id: "alpha2.beats",
        library: "alpha2_plugin_beats",
        kind: "extractor",
    },
    BundledPluginSpec {
        dir: "scenes",
        id: "alpha2.scenes",
        library: "alpha2_plugin_scenes",
        kind: "extractor",
    },
    BundledPluginSpec {
        dir: "silence",
        id: "alpha2.silence",
        library: "alpha2_plugin_silence",
        kind: "extractor",
    },
    BundledPluginSpec {
        dir: "track",
        id: "alpha2.track",
        library: "alpha2_plugin_track",
        kind: "extractor",
    },
    BundledPluginSpec {
        dir: "denoise",
        id: "alpha2.denoise",
        library: "alpha2_plugin_denoise",
        kind: "processor",
    },
    BundledPluginSpec {
        dir: "object",
        id: "alpha2.object",
        library: "alpha2_plugin_object",
        kind: "extractor",
    },
    BundledPluginSpec {
        dir: "matte",
        id: "alpha2.matte",
        library: "alpha2_plugin_matte",
        kind: "processor",
    },
    BundledPluginSpec {
        dir: "faces",
        id: "alpha2.faces",
        library: "alpha2_plugin_faces",
        kind: "extractor",
    },
];

fn first_party_dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../first-party")
        .join(name)
}

fn package_version(plugin_dir: &Path) -> String {
    let cargo_toml = std::fs::read_to_string(plugin_dir.join("Cargo.toml")).expect("Cargo.toml");
    cargo_toml
        .lines()
        .find_map(|line| {
            let value = line.trim().strip_prefix("version = ")?;
            value
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                .map(str::to_owned)
        })
        .expect("package version")
}

fn copy_resources(plugin_dir: &Path, out_dir: &Path) -> Vec<Value> {
    let mut entries = Vec::new();
    let local = plugin_dir.join("resources");
    if local.is_dir() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&local)
            .expect("read resources dir")
            .map(|entry| entry.expect("dir entry").path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        let dst_dir = out_dir.join("resources");
        std::fs::create_dir_all(&dst_dir).expect("create resources dir");
        for path in files {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .expect("utf-8 resource name");
            let bytes = std::fs::read(&path).expect("read resource");
            std::fs::write(dst_dir.join(name), &bytes).expect("write resource");
            entries.push(json!({
                "name": name,
                "url": format!("resources/{name}"),
                "sha256": sha256_hex(&bytes),
                "bytes": bytes.len(),
            }));
        }
    }
    let metadata_path = plugin_dir.join("resources.json");
    if metadata_path.is_file() {
        let listed: Vec<Value> =
            serde_json::from_slice(&std::fs::read(&metadata_path).expect("read resources.json"))
                .expect("parse resources.json");
        for entry in listed {
            let name = entry["name"].as_str().expect("resource name");
            if let Some(target) = entries.iter_mut().find(|item| item["name"] == name) {
                for key in ["lazy", "when"] {
                    if let Some(value) = entry.get(key) {
                        target[key] = value.clone();
                    }
                }
            }
        }
    }
    entries
}

fn pack_staticlib_manifest(
    spec: &BundledPluginSpec,
    root: &Path,
    include_unbacked_wasm: bool,
) -> (PathBuf, String) {
    const PLACEHOLDER: &str = "alpha2-bundle-test:descriptor";
    let plugin_dir = first_party_dir(spec.dir);
    let out_dir = root.join(spec.dir);
    std::fs::create_dir_all(&out_dir).expect("create pack dir");

    let descriptor_text =
        std::fs::read_to_string(plugin_dir.join("descriptor.json")).expect("descriptor.json");
    let resources = copy_resources(&plugin_dir, &out_dir);

    let mut artifacts = vec![json!({
        "target": TARGET,
        "type": "staticlib",
        "url": format!("{TARGET}/lib{}.a", spec.library),
        "sha256": EMPTY_SHA256,
        "bytes": 0,
    })];
    if include_unbacked_wasm {
        artifacts.push(json!({
            "target": "wasm32",
            "type": "wasm",
            "url": format!("{}.wasm", spec.library),
            "sha256": sha256_hex(b"missing-wasm"),
            "bytes": 12,
        }));
    }

    let mut manifest = json!({
        "id": spec.id,
        "version": package_version(&plugin_dir),
        "abi": "alpha2-plugin/1",
        "kind": spec.kind,
        "artifacts": artifacts,
        "descriptor": PLACEHOLDER,
    });
    if !resources.is_empty() {
        manifest["resources"] = json!(resources);
    }

    let text = serde_json::to_string_pretty(&manifest)
        .expect("serialize manifest")
        .replacen(&format!("\"{PLACEHOLDER}\""), descriptor_text.trim(), 1)
        + "\n";
    let manifest_path = out_dir.join("manifest.json");
    std::fs::write(&manifest_path, &text).expect("write manifest");
    let sha256 = sha256_hex(text.as_bytes());
    (manifest_path, sha256)
}

fn write_pcm16_wav(path: &Path, rate: u32, samples: &[i16]) {
    let data = u32::try_from(samples.len() * 2).expect("short wav");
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
    std::fs::write(path, wav).expect("write wav");
}

fn read_float32_wav(path: &Path) -> (u16, u16, u32, Vec<f32>) {
    let bytes = std::fs::read(path).expect("read wav");
    assert!(bytes.len() >= 44);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    let format_tag = u16::from_le_bytes(bytes[20..22].try_into().expect("tag"));
    let channels = u16::from_le_bytes(bytes[22..24].try_into().expect("channels"));
    let rate = u32::from_le_bytes(bytes[24..28].try_into().expect("rate"));
    let data_bytes = u32::from_le_bytes(bytes[40..44].try_into().expect("data")) as usize;
    assert_eq!(bytes.len(), 44 + data_bytes);
    let samples = bytes[44..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&chunk| f32::from_le_bytes(chunk))
        .collect();
    (format_tag, channels, rate, samples)
}

fn click_samples(seconds: usize) -> Vec<i16> {
    let total = seconds * AUDIO_RATE as usize;
    let mut samples = vec![0_i16; total];
    let step = AUDIO_RATE as usize / 2;
    let mut state: u32 = 0x2545_f491;
    let mut start = 0;
    while start + 960 <= total {
        for offset in 0_u16..960 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = i64::from(state >> 16) - 32_768;
            let value = noise * 20_000 / 32_768 * (960 - i64::from(offset)) / 960;
            samples[start + usize::from(offset)] = i16::try_from(value).expect("pcm16");
        }
        start += step;
    }
    samples
}

fn audio_project(end_ticks: i64) -> Value {
    json!({
        "id": "p",
        "name": "P",
        "schema_version": 1,
        "settings": {
            "frame_rate": { "num": 30, "den": 1 },
            "width": 320,
            "height": 180,
            "sample_rate": AUDIO_RATE,
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "audio.wav" }],
        "timeline": {
            "tracks": [{
                "id": "t",
                "kind": "audio",
                "name": "Audio",
                "clips": [{
                    "id": "c",
                    "source_id": "a",
                    "timeline_range": { "start": 0, "end": end_ticks },
                    "source_range": { "start": 0, "end": end_ticks },
                }],
            }],
        },
    })
}

#[test]
fn all_eight_linked_plugins_register_and_load_bundled_as_staticlib() {
    let temp = TempDir::new().expect("temp dir");
    let registry = StaticPluginRegistry::global();
    let native_policy = Policy {
        allow_native: true,
        isolation: Isolation::InProcess,
        ..Policy::default()
    };

    for spec in BUNDLED_PLUGINS {
        assert!(
            registry.contains(spec.id, TARGET),
            "{} must be registered for {TARGET} on first use",
            spec.id
        );

        let (manifest_path, sha256) = pack_staticlib_manifest(spec, temp.path(), false);
        let text = std::fs::read_to_string(&manifest_path).expect("manifest text");
        let parsed = parse_manifest(&text).expect("manifest parses");
        let selected = select(&parsed, &native_policy, TARGET).expect("staticlib selected");
        assert_eq!(selected.kind, ArtifactKind::Staticlib);
        assert_eq!(selected.target, TARGET);

        let plugin = Plugin::load_bundled(
            manifest_path.to_string_lossy().into_owned(),
            sha256,
            None,
            HashMap::new(),
        )
        .unwrap_or_else(|error| panic!("{} failed load_bundled: {error}", spec.id));
        assert_eq!(plugin.id(), spec.id);
        assert_eq!(plugin.kind(), spec.kind);
        assert_eq!(
            plugin.selected_artifact(),
            SelectedArtifact {
                target: TARGET.to_owned(),
                kind: "staticlib".to_owned(),
            }
        );
    }
}

#[test]
fn linked_extractor_runs_via_staticlib_not_wasm() {
    let temp = TempDir::new().expect("temp dir");
    let engine = Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        ..EngineConfig::default()
    });

    let beats_spec = BUNDLED_PLUGINS
        .iter()
        .find(|spec| spec.id == "alpha2.beats")
        .expect("beats spec");
    let (beats_manifest, beats_sha) = pack_staticlib_manifest(beats_spec, temp.path(), true);
    let beats = Plugin::load_bundled(
        beats_manifest.to_string_lossy().into_owned(),
        beats_sha,
        None,
        HashMap::new(),
    )
    .expect("beats loads");
    assert_eq!(beats.selected_artifact().kind, "staticlib");
    assert_eq!(beats.selected_artifact().target, TARGET);

    let clicks_wav = temp.path().join("clicks.wav");
    write_pcm16_wav(&clicks_wav, AUDIO_RATE, &click_samples(2));
    let beats_end = 2 * TICKS_PER_SECOND;
    let beats_request = json!({
        "version": 1,
        "extractor": "alpha2.beats",
        "input": { "from": "timeline", "range": { "start": 0, "end": beats_end } },
        "outputs": { "beats": "beats", "onsets": "onsets", "envelope": "envelope" },
        "params": {},
    });
    let extract_handle = engine
        .extract_plugin(
            ExtractRequest {
                project_json: audio_project(beats_end).to_string(),
                request_json: beats_request.to_string(),
                assets: HashMap::from([(
                    "a".to_owned(),
                    clicks_wav.to_string_lossy().into_owned(),
                )]),
                frames: HashMap::new(),
                resources: HashMap::new(),
                made_from_json: None,
                effects_json: None,
                effect_assets: HashMap::new(),
            },
            beats,
            None,
        )
        .expect("extract starts");
    let (extract_tx, extract_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = extract_tx.send(pollster::block_on(extract_handle.outcome()));
    });
    let sets_json = extract_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("extract settled")
        .expect("extract succeeded");
    let sets: Value = serde_json::from_str(&sets_json).expect("sets json");
    let sets = sets.as_array().expect("sets array");
    assert_eq!(sets.len(), 3);
    for set in sets {
        assert_eq!(
            set["made_by"]["plugin"]["artifact_sha256"].as_str(),
            Some(EMPTY_SHA256)
        );
    }
}

#[test]
fn linked_processor_runs_via_staticlib_not_wasm() {
    let temp = TempDir::new().expect("temp dir");
    let engine = Alpha2::new(EngineConfig {
        renderer: RendererMode::Cpu,
        ..EngineConfig::default()
    });

    let denoise_spec = BUNDLED_PLUGINS
        .iter()
        .find(|spec| spec.id == "alpha2.denoise")
        .expect("denoise spec");
    let (denoise_manifest, denoise_sha) = pack_staticlib_manifest(denoise_spec, temp.path(), true);
    let denoise = Plugin::load_bundled(
        denoise_manifest.to_string_lossy().into_owned(),
        denoise_sha.clone(),
        None,
        HashMap::new(),
    )
    .expect("denoise loads");
    assert_eq!(denoise.selected_artifact().kind, "staticlib");
    assert_eq!(denoise.selected_artifact().target, TARGET);

    let input_wav = temp.path().join("noisy.wav");
    let noisy: Vec<i16> = (0..4_800)
        .map(|i| if i % 2 == 0 { 8_000 } else { -8_000 })
        .collect();
    write_pcm16_wav(&input_wav, AUDIO_RATE, &noisy);
    let output_wav = temp.path().join("denoised.wav");
    let denoise_end = TICKS_PER_SECOND / 10;
    let process_handle = engine
        .process_plugin(
            ProcessRequest {
                project_json: audio_project(denoise_end).to_string(),
                request_json: json!({
                    "input": { "from": "timeline", "range": { "start": 0, "end": denoise_end } },
                    "params": { "quality": "fast" },
                })
                .to_string(),
                assets: HashMap::from([("a".to_owned(), input_wav.to_string_lossy().into_owned())]),
                outputs: HashMap::from([(
                    "audio".to_owned(),
                    output_wav.to_string_lossy().into_owned(),
                )]),
                frames: HashMap::new(),
                resources: HashMap::new(),
                made_from_json: None,
                effects_json: None,
                effect_assets: HashMap::new(),
                overwrite: false,
            },
            denoise,
            None,
        )
        .expect("process starts");
    let (process_tx, process_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = process_tx.send(pollster::block_on(process_handle.outcome()));
    });
    let process_json = process_rx
        .recv_timeout(Duration::from_secs(60))
        .expect("process settled")
        .expect("process succeeded");
    let result: Value = serde_json::from_str(&process_json).expect("process json");
    assert_eq!(result["madeBy"]["processor"], "alpha2.denoise");
    assert_eq!(result["madeBy"]["plugin"]["manifest_sha256"], denoise_sha);
    assert_eq!(
        result["madeBy"]["plugin"]["artifact_sha256"].as_str(),
        Some(EMPTY_SHA256)
    );
    let audio = &result["outputs"]["audio"];
    assert_eq!(audio["kind"], "audio");
    assert_eq!(audio["sampleRate"], AUDIO_RATE);
    assert_eq!(audio["frames"], 4_800);

    let (tag, channels, rate, samples) = read_float32_wav(&output_wav);
    assert_eq!(tag, 3);
    assert_eq!(rate, AUDIO_RATE);
    assert_eq!(samples.len(), 4_800 * usize::from(channels));
}
