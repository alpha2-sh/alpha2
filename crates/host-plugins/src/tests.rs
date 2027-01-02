use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use alpha2_engine::extract::fixtures::{
    Digest, Scripted, WasmPluginModule, digest_descriptor, video_input,
};
use alpha2_engine::extract::{
    Direction, Emit, ExtractRequest, ExtractSession, FrameFrom, MAX_MEDIA_RECORDS_PER_CALL, Need,
    OutputSpec, SuppliedAudio, SuppliedFrame, Supplier, drive,
};
use alpha2_media::SpeakerLayout;
use alpha2_model::{DataInterval, DataSet, DataWord, Project};
use serde_json::{Value, json};

use alpha2_test_support::plugins::Prepacked;

use super::*;

#[global_allocator]
static ALLOCATOR: alpha2_os::LimitedAllocator = alpha2_os::LimitedAllocator;

pub(super) const MANIFEST_SHA256: &str =
    "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// The fixture plugins built for wasm32 and this target, once per test process.
pub(super) struct Built {
    /// The directory test manifests lie in; their URLs are relative to it.
    pub(super) dir: PathBuf,
    pub(super) wasm: [PathBuf; 6],
    pub(super) native: [PathBuf; 6],
}

const FIXTURES: [&str; 6] = [
    "digest",
    "scripted",
    "supplied",
    "lazy-mode",
    "audio-gain",
    "matte-box",
];

fn native_file(library: &str) -> String {
    if TARGET.contains("windows") {
        format!("{library}.dll")
    } else if TARGET.contains("apple") {
        format!("lib{library}.dylib")
    } else {
        format!("lib{library}.so")
    }
}

pub(super) fn built() -> &'static Built {
    static BUILT: OnceLock<Built> = OnceLock::new();
    BUILT.get_or_init(|| prepacked().unwrap_or_else(build))
}

fn plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn build() -> Built {
    let plugins = plugins_dir();
    let target_dir = plugins.join("target").join("host-core-fixtures");
    for target in ["wasm32-unknown-unknown", TARGET] {
        let status = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
            .args(["build", "--release", "--target", target, "--manifest-path"])
            .arg(plugins.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target_dir)
            .args([
                "-p",
                "alpha2-plugin-fixture-digest",
                "-p",
                "alpha2-plugin-fixture-scripted",
                "-p",
                "alpha2-plugin-fixture-supplied",
                "-p",
                "alpha2-plugin-fixture-lazy-mode",
                "-p",
                "alpha2-plugin-fixture-audio-gain",
                "-p",
                "alpha2-plugin-fixture-matte-box",
            ])
            .env_remove("CARGO_TARGET_DIR")
            .env(
                "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS",
                "-Ctarget-feature=-relaxed-simd",
            )
            .status()
            .expect("cargo runs");
        assert!(
            status.success(),
            "the fixture plugins do not build for {target} ({status})"
        );
    }
    let libraries =
        FIXTURES.map(|name| format!("alpha2_plugin_fixture_{}", name.replace('-', "_")));
    Built {
        dir: target_dir.clone(),
        wasm: libraries.clone().map(|library| {
            target_dir.join(format!("wasm32-unknown-unknown/release/{library}.wasm"))
        }),
        native: libraries.map(|library| {
            target_dir
                .join(TARGET)
                .join("release")
                .join(native_file(&library))
        }),
    }
}

fn prepacked() -> Option<Built> {
    let mut packs = Vec::new();
    for name in FIXTURES {
        let pack = Prepacked::with_native(&format!("fixtures/{name}"))?;
        packs.push((
            pack.artifact("wasm", None)?,
            pack.artifact("cdylib", Some(TARGET))?,
        ));
    }
    let dir = plugins_dir()
        .join("target")
        .join("host-core-fixtures")
        .join("prepacked");
    let copied = |from: &Path, to: PathBuf| {
        let bytes =
            std::fs::read(from).unwrap_or_else(|error| panic!("{}: {error}", from.display()));
        if std::fs::read(&to).ok().as_ref() != Some(&bytes) {
            std::fs::create_dir_all(to.parent().expect("parent")).expect("dir");
            let mut partial = to.clone().into_os_string();
            partial.push(format!(".{}.partial", std::process::id()));
            std::fs::write(&partial, &bytes).expect("copy");
            std::fs::rename(&partial, &to).expect("rename");
        }
        to
    };
    let name = |path: &Path| path.file_name().expect("file name").to_owned();
    Some(Built {
        wasm: std::array::from_fn(|index| copied(&packs[index].0, dir.join(name(&packs[index].0)))),
        native: std::array::from_fn(|index| {
            copied(
                &packs[index].1,
                dir.join(TARGET).join(name(&packs[index].1)),
            )
        }),
        dir,
    })
}

/// Fetches files under the directory test manifests lie in.
pub(super) struct Local;

impl Fetch for Local {
    fn fetch(&mut self, url: &str, _sha256: &str, _bytes: u64) -> Result<Fetched, PluginError> {
        Ok(Fetched {
            path: built().dir.join(url),
        })
    }
}

/// A manifest entry for `path`, which lies under `built().dir`.
pub(super) fn entry(path: &Path) -> Value {
    let bytes = std::fs::read(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let url = path
        .strip_prefix(&built().dir)
        .expect("under the manifest directory")
        .to_string_lossy()
        .replace('\\', "/");
    json!({ "url": url, "sha256": sha256_hex(&bytes), "bytes": bytes.len() })
}

pub(super) fn scratch(name: &str) -> PathBuf {
    let dir = built()
        .dir
        .join("tmp")
        .join(format!("{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    dir
}

pub(super) fn descriptor_of(plugin: usize) -> Value {
    let file = FIXTURES[plugin];
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../plugins/fixtures/{file}/descriptor.json"));
    serde_json::from_slice(&std::fs::read(path).expect("descriptor")).expect("json")
}

/// A manifest for fixture `plugin` (0 digest, 1 scripted, 2 supplied) offering wasm, native or
/// both; the supplied fixture's declares its slots.
pub(super) fn manifest(plugin: usize, wasm: bool, native: bool) -> Value {
    let built = built();
    let mut artifacts = Vec::new();
    if wasm {
        let mut artifact = entry(&built.wasm[plugin]);
        artifact["target"] = json!("wasm32");
        artifact["type"] = json!("wasm");
        artifacts.push(artifact);
    }
    if native {
        let mut artifact = entry(&built.native[plugin]);
        artifact["target"] = json!(TARGET);
        artifact["type"] = json!("cdylib");
        artifacts.push(artifact);
    }
    let descriptor = descriptor_of(plugin);
    let mut manifest = json!({ "id": descriptor["id"], "version": "1.2.3", "abi": "alpha2-plugin/1",
                               "kind": "extractor", "artifacts": artifacts, "descriptor": descriptor });
    if plugin == 2 {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../plugins/fixtures/supplied/resources.json");
        manifest["resources"] =
            serde_json::from_slice(&std::fs::read(path).expect("resources")).expect("json");
    }
    manifest
}

pub(super) fn loaded(
    manifest: &Value,
    params: &Value,
    policy: &Policy,
) -> Result<PluginExtractor, PluginError> {
    let manifest = parse_manifest(&manifest.to_string())?;
    load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params.as_object().cloned().unwrap_or_default(),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut Local,
        &CancelToken::default(),
    )
}

/// Loads `manifest` filling `supplied` under `policy`.
pub(super) fn loaded_with(
    manifest: &Value,
    params: &Value,
    supplied: &BTreeMap<String, PathBuf>,
    policy: &Policy,
) -> Result<PluginExtractor, PluginError> {
    let manifest = parse_manifest(&manifest.to_string())?;
    load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params.as_object().expect("params"),
            supplied,
        },
        policy,
        &mut Local,
        &CancelToken::default(),
    )
}

pub(super) fn native_allowed() -> Policy {
    Policy {
        allow_native: true,
        ..Policy::default()
    }
}

fn project() -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

fn request(descriptor: &Descriptor, params: &Value) -> ExtractRequest {
    serde_json::from_value(json!({
        "extractor": descriptor.id, "version": descriptor.version, "params": params,
        "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": 40_000 }, "size": 4 },
        "outputs": descriptor.outputs.iter().map(|o| (o.name().to_owned(), json!(format!("set-{}", o.name())))).collect::<serde_json::Map<_, _>>()
    }))
    .expect("request")
}

/// A source with a 4x2 frame every 4000 ticks whose bytes depend on the frame and position.
struct Frames;

impl Supplier for Frames {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        let pts = |index: i64| (0..20).contains(&index).then_some(index * 4000);
        let index = match need {
            Need::SourceFrame {
                from: FrameFrom::Start(time),
                ..
            } => time.ticks() / 4000,
            Need::SourceFrame {
                from: FrameFrom::After(at),
                direction: Direction::Forward,
                ..
            } => at.ticks() / 4000 + 1,
            Need::SourceFrame {
                from: FrameFrom::After(at),
                ..
            } => at.ticks() / 4000 - 1,
            _ => return Err("not a source frame".to_owned()),
        };
        Ok(pts(index).map(|pts| SuppliedFrame {
            pts: MediaTime(pts),
            shown_from: MediaTime(pts),
            width: 4,
            height: 2,
            rgba: (0..32_u8)
                .map(|byte| {
                    byte.wrapping_mul(31)
                        .wrapping_add(u8::try_from(index).unwrap_or(0))
                })
                .collect(),
        }))
    }

    fn audio(&mut self, _need: &Need) -> Result<SuppliedAudio, String> {
        Err("no audio".to_owned())
    }
}

pub(super) fn run(
    extractor: &mut dyn Extractor,
    params: &Value,
) -> Result<Vec<DataSet>, alpha2_engine::extract::DriveError> {
    let descriptor = extractor.describe().clone();
    let session = ExtractSession::new(&project(), &descriptor, request(&descriptor, params))
        .expect("session");
    drive(session, extractor, &mut Frames)
}

pub(super) fn script() -> Value {
    json!({
        "per_delivery": [
            [
                { "output": "track", "time": 0, "values": [0.25, 0.5] },
                { "output": "levels", "time": 0, "values": [1.5, -2] },
                { "output": "correction", "time": 0, "values": [0.01, -0.02, 0.0, 1.25] }
            ],
            [{ "output": "track", "time": 4000, "values": [null, null] }],
            [{ "output": "quiet", "start": 0, "end": 8000, "label": "silence", "score": 0.75 }]
        ],
        "at_end": [
            { "output": "words", "start": 100, "end": 200, "text": "caf\u{e9}", "speaker": "a" },
            { "output": "quiet", "start": 12_000, "end": 16_000 }
        ]
    })
}

/// The engine's `scripted` fixture with the plugin's outputs and `script()`.
fn rust_scripted() -> Scripted {
    let descriptor: Descriptor = serde_json::from_value(descriptor_of(1)).expect("descriptor");
    let outputs: Vec<OutputSpec> = descriptor.outputs;
    let sample = |output: &str, time: i64, values: Vec<Option<f32>>| Emit::Sample {
        output: output.to_owned(),
        time: MediaTime(time),
        values,
    };
    let interval = |start: i64, end: i64, label: Option<&str>, score: Option<f32>| Emit::Interval {
        output: "quiet".to_owned(),
        interval: DataInterval {
            start: MediaTime(start),
            end: MediaTime(end),
            label: label.map(str::to_owned),
            score,
        },
    };
    Scripted::new(
        video_input(VideoFormat::Luma8, 960),
        outputs,
        vec![
            vec![
                sample("track", 0, vec![Some(0.25), Some(0.5)]),
                sample("levels", 0, vec![Some(1.5), Some(-2.0)]),
                sample(
                    "correction",
                    0,
                    vec![Some(0.01), Some(-0.02), Some(0.0), Some(1.25)],
                ),
            ],
            vec![sample("track", 4000, vec![None, None])],
            vec![interval(0, 8000, Some("silence"), Some(0.75))],
        ],
        vec![
            Emit::Word {
                output: "words".to_owned(),
                word: DataWord {
                    start: MediaTime(100),
                    end: MediaTime(200),
                    text: "caf\u{e9}".to_owned(),
                    speaker: Some("a".to_owned()),
                },
            },
            interval(12_000, 16_000, None, None),
        ],
    )
}

#[test]
fn the_fixture_plugins_give_the_data_the_rust_fixtures_do() {
    let mut digest = Digest::new(video_input(VideoFormat::Rgba8, 960));
    let expected = run(&mut digest, &json!({})).expect("rust digest");
    assert_eq!(expected[0].id.as_str(), "set-digest");
    for policy in [Policy::default(), native_allowed()] {
        let mut plugin =
            loaded(&manifest(0, true, true), &json!({}), &policy).expect("digest plugin");
        assert_eq!(
            run(&mut plugin, &json!({})).expect("plugin digest"),
            expected,
            "{policy:?}"
        );
        assert_eq!(plugin.made_by().version, "1.2.3");
        assert_eq!(plugin.made_by().manifest_sha256, MANIFEST_SHA256);
    }

    let expected = run(&mut rust_scripted(), &script()).expect("rust scripted");
    assert_eq!(expected.len(), 5);
    for policy in [Policy::default(), native_allowed()] {
        let mut plugin =
            loaded(&manifest(1, true, true), &script(), &policy).expect("scripted plugin");
        assert_eq!(
            run(&mut plugin, &script()).expect("plugin scripted"),
            expected,
            "{policy:?}"
        );
    }
}

#[test]
fn the_policy_picks_the_artifact() {
    let both = parse_manifest(&manifest(0, true, true).to_string()).expect("manifest");
    let kind = |policy: &Policy| select(&both, policy, TARGET).map(|artifact| artifact.kind);
    assert_eq!(kind(&Policy::default()), Ok(ArtifactKind::Wasm));
    assert_eq!(kind(&native_allowed()), Ok(ArtifactKind::Cdylib));
    assert_eq!(
        kind(&Policy {
            force_wasm: true,
            ..native_allowed()
        }),
        Ok(ArtifactKind::Wasm)
    );

    let native_only = manifest(0, false, true);
    let refused = loaded(&native_only, &json!({}), &Policy::default()).expect_err("refused");
    assert_eq!(refused.code, codes::NATIVE_REFUSED, "{refused}");
    assert!(loaded(&native_only, &json!({}), &native_allowed()).is_ok());

    let elsewhere = parse_manifest(
        &manifest(0, false, true)
            .to_string()
            .replace(TARGET, "riscv64gc-unknown-linux-gnu"),
    )
    .expect("manifest");
    let none = select(&elsewhere, &native_allowed(), TARGET).expect_err("no artifact");
    assert_eq!(none.code, codes::NO_ARTIFACT);
    assert!(
        none.message
            .contains("riscv64gc-unknown-linux-gnu (cdylib)"),
        "{none}"
    );
}

#[test]
fn a_file_that_is_not_the_pinned_one_is_refused() {
    let mut wrong = manifest(0, true, false);
    wrong["artifacts"][0]["sha256"] = json!("0".repeat(64));
    assert_eq!(
        loaded(&wrong, &json!({}), &Policy::default())
            .expect_err("refused")
            .code,
        codes::HASH_MISMATCH
    );
    let mut short = manifest(0, true, false);
    short["artifacts"][0]["bytes"] = json!(3);
    let longer = loaded(&short, &json!({}), &Policy::default()).expect_err("refused");
    assert_eq!(longer.code, codes::HASH_MISMATCH);
    assert!(
        longer
            .message
            .ends_with("does not match the length and SHA-256 the manifest pins"),
        "{longer}"
    );
    let mut resourced = manifest(1, true, false);
    let mut resource = entry(&built().wasm[0]);
    resource["name"] = json!("r");
    resource["sha256"] = json!("1".repeat(64));
    resource["bytes"] = json!(1);
    resourced["resources"] = json!([resource]);
    assert_eq!(
        loaded(&resourced, &json!({}), &Policy::default())
            .expect_err("refused")
            .code,
        codes::HASH_MISMATCH
    );
}

#[test]
fn an_artifact_describing_another_extractor_is_refused() {
    let mut changed = manifest(0, true, true);
    changed["descriptor"]["input"]["max_size"] = json!(480);
    for policy in [Policy::default(), native_allowed()] {
        let refused = loaded(&changed, &json!({}), &policy).expect_err("refused");
        assert_eq!(refused.code, codes::DESCRIPTOR_MISMATCH, "{refused}");
    }
}

#[test]
fn resources_reach_the_plugin() {
    let dir = scratch("resource");
    let file = dir.join("greeting.txt");
    std::fs::write(&file, "hello").expect("resource");
    let mut with = manifest(1, true, true);
    let mut resource = entry(&file);
    resource["name"] = json!("greeting");
    with["resources"] = json!([resource]);
    for policy in [Policy::default(), native_allowed()] {
        let params = json!({ "resource": "greeting" });
        let mut plugin = loaded(&with, &params, &policy).expect("plugin");
        let sets = run(&mut plugin, &params).expect("run");
        let words = sets
            .iter()
            .find(|set| set.id.as_str() == "set-words")
            .expect("words");
        assert!(format!("{words:?}").contains("\"hello\""), "{words:?}");
        let mut plugin = loaded(&with, &json!({ "resource": "missing" }), &policy).expect("plugin");
        let failed = run(&mut plugin, &json!({ "resource": "missing" })).expect_err("fails");
        assert!(
            failed.to_string().contains("no resource named missing"),
            "{failed}"
        );
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
fn a_resource_changed_after_its_check_is_refused_at_use() {
    let dir = scratch("resource-changed");
    let file = dir.join("greeting.txt");
    std::fs::write(&file, "hello").expect("resource");
    let mut with = manifest(1, true, true);
    let mut resource = entry(&file);
    resource["name"] = json!("greeting");
    with["resources"] = json!([resource]);
    let params = json!({ "resource": "greeting" });
    for policy in [Policy::default(), native_allowed()] {
        std::fs::write(&file, "hello").expect("resource");
        let mut before = loaded(&with, &params, &policy).expect("plugin");
        run(&mut before, &params).expect("run");
        let mut plugin = loaded(&with, &params, &policy).expect("plugin");
        std::fs::write(&file, "jello").expect("change");
        run(&mut plugin, &params).expect_err("the changed bytes reached the plugin");
        std::fs::write(&file, "changed").expect("change");
        let refused = loaded(&with, &params, &policy).expect_err("the change is seen");
        assert_eq!(refused.code, codes::HASH_MISMATCH, "{refused}");
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

fn failure_code(params: &Value, policy: &Policy) -> (Option<&'static str>, String) {
    let mut plugin = loaded(&manifest(1, true, true), params, policy).expect("plugin");
    match run(&mut plugin, params) {
        Err(alpha2_engine::extract::DriveError::Extractor(error)) => (error.code, error.message),
        other => panic!("expected an extractor failure, got {other:?}"),
    }
}

#[test]
fn failures_traps_and_limits_are_typed() {
    let small = Policy {
        memory_bytes: 64 << 20,
        call_deadline: Duration::from_millis(300),
        ..Policy::default()
    };
    let (code, message) = failure_code(&json!({ "fail_at": 1 }), &small);
    assert_eq!(
        (code, message.as_str()),
        (None, "scripted failure at delivery 1")
    );
    assert_eq!(
        failure_code(&json!({ "panic_at": 1 }), &small).0,
        Some(codes::TRAPPED)
    );
    assert_eq!(
        failure_code(&json!({ "panic_at": 1 }), &native_allowed()).0,
        Some(codes::TRAPPED)
    );
    let memory_small = Policy {
        memory_bytes: 64 << 20,
        ..Policy::default()
    };
    let (code, message) = failure_code(&json!({ "hog_at": 1 }), &memory_small);
    assert_eq!(code, Some(codes::LIMIT), "{message}");
    assert!(message.contains("memory"), "{message}");
    let (code, message) = failure_code(&json!({ "spin_at": 1 }), &small);
    assert_eq!(code, Some(codes::LIMIT), "{message}");
    assert!(message.contains("longer than 300 ms"), "{message}");
    // An emit to an output the descriptor lacks is the plugin's failure, not a bad record.
    let (code, message) = failure_code(
        &json!({ "per_delivery": [[{ "output": "nope", "time": 0, "values": [1] }]] }),
        &small,
    );
    assert_eq!(code, None);
    assert!(message.contains("no output named nope"), "{message}");
    // A value the session refuses ends the run as an invalid emit.
    let mut plugin = loaded(&manifest(1, true, false), &json!({}), &small).expect("plugin");
    let params =
        json!({ "per_delivery": [[{ "output": "levels", "time": 0, "values": [1e30, 0] }]] });
    let mut plugin_with = loaded(&manifest(1, true, false), &params, &small).expect("plugin");
    assert!(run(&mut plugin, &json!({})).is_ok());
    assert!(matches!(
        run(&mut plugin_with, &params),
        Err(alpha2_engine::extract::DriveError::Session(_))
    ));
}

#[cfg(unix)]
#[test]
fn an_artifact_or_a_resource_that_is_a_pipe_is_refused_at_once() {
    let pipe = scratch("pipes").join("pipe");
    let _ = std::fs::remove_file(&pipe);
    let made = Command::new("mkfifo").arg(&pipe).status();
    assert!(made.is_ok_and(|status| status.success()));
    let url = pipe
        .strip_prefix(&built().dir)
        .expect("under the manifest directory")
        .to_str()
        .expect("utf-8")
        .to_owned();
    let mut artifact = manifest(0, true, false);
    artifact["artifacts"][0]["url"] = json!(url);
    let mut resource = manifest(0, true, false);
    resource["resources"] =
        json!([{ "name": "model", "url": url, "sha256": "0".repeat(64), "bytes": 1 }]);
    let load = |manifest: &Value| loaded(manifest, &json!({}), &Policy::default());
    for piped in [&artifact, &resource] {
        let error = load(piped).expect_err("refused");
        assert_eq!(error.code, codes::FETCH_FAILED, "{error:?}");
        assert!(error.message.contains("not a regular file"), "{error:?}");
    }
    load(&manifest(0, true, false)).expect("regular files");
}

#[test]
fn modules_that_break_the_rules_are_refused() {
    const HEADER: [u8; 8] = [0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    // One function `() -> v128`: `v128.const 0`, `i32x4.relaxed_trunc_f32x4_s`.
    let mut relaxed = HEADER.to_vec();
    relaxed.extend_from_slice(&[
        0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7b, 0x03, 0x02, 0x01, 0x00,
    ]);
    relaxed.extend_from_slice(&[0x0a, 0x19, 0x01, 0x17, 0x00, 0xfd, 0x0c]);
    relaxed.extend_from_slice(&[0; 16]);
    relaxed.extend_from_slice(&[0xfd, 0x81, 0x02, 0x0b]);
    assert_eq!(
        wasm::check_module(&relaxed).expect_err("relaxed").code,
        codes::UNSUPPORTED_FEATURE
    );
    // A shared memory needs threads.
    let mut shared = HEADER.to_vec();
    shared.extend_from_slice(&[0x05, 0x04, 0x01, 0x03, 0x01, 0x01]);
    assert_eq!(
        wasm::check_module(&shared).expect_err("shared").code,
        codes::UNSUPPORTED_FEATURE
    );
    // An import from outside `alpha2`.
    let mut wasi = HEADER.to_vec();
    wasi.extend_from_slice(&[0x01, 0x04, 0x01, 0x60, 0x00, 0x00, 0x02, 0x10, 0x01, 0x04]);
    wasi.extend_from_slice(b"wasi");
    wasi.extend_from_slice(&[0x07]);
    wasi.extend_from_slice(b"fd_read");
    wasi.extend_from_slice(&[0x00, 0x00]);
    assert_eq!(
        wasm::check_module(&wasi).expect_err("wasi").code,
        codes::UNSUPPORTED_FEATURE
    );
    assert_eq!(
        wasm::check_module(b"nope").expect_err("garbage").code,
        codes::LOAD_FAILED
    );
    assert!(wasm::check_module(&std::fs::read(&built().wasm[0]).expect("wasm")).is_ok());
}

#[test]
fn manifests_of_other_abis_are_refused_by_code() {
    let mut later = manifest(0, true, false);
    later["abi"] = json!("alpha2-plugin/2");
    assert_eq!(
        parse_manifest(&later.to_string()).expect_err("abi").code,
        codes::ABI_UNSUPPORTED
    );
    assert_eq!(
        parse_manifest("{}").expect_err("invalid").code,
        codes::LOAD_FAILED
    );
    assert_eq!(PLUGIN_CODES.len(), 12);
    let digest: Descriptor = serde_json::from_value(descriptor_of(0)).expect("descriptor");
    assert_eq!(
        digest,
        digest_descriptor(video_input(VideoFormat::Rgba8, 960))
    );
}

#[test]
fn a_manifest_naming_a_file_outside_its_directory_is_refused() {
    let file = scratch("outside").join("secret.txt");
    std::fs::write(&file, "secret").expect("file");
    let absolute = file.to_string_lossy().into_owned();
    for url in [
        format!("file://{absolute}"),
        absolute,
        "../secret.txt".to_owned(),
    ] {
        let mut named = manifest(1, true, false);
        named["resources"] =
            json!([{ "name": "r", "url": url, "sha256": sha256_hex(b"secret"), "bytes": 6 }]);
        let refused = parse_manifest(&named.to_string()).expect_err("refused");
        assert_eq!(refused.code, codes::LOAD_FAILED, "{url}: {refused}");
    }
    std::fs::remove_dir_all(file.parent().expect("dir")).expect("cleanup");
}

#[test]
fn a_mismatch_describes_a_downloaded_file_by_name_alone() {
    let pinned = sha256_hex(b"pinned");
    for bytes in [&b"pinnex"[..], b"pinned!"] {
        let actual = sha256_hex(bytes);
        let mismatch =
            verify(bytes, &pinned, 6, "https://example.com/a.wasm").expect_err("mismatch");
        assert_eq!(mismatch.code, codes::HASH_MISMATCH);
        assert_eq!(
            mismatch.message,
            "https://example.com/a.wasm does not match the length and SHA-256 the manifest pins"
        );
        assert!(!mismatch.message.contains(&actual), "{}", mismatch.message);
        assert!(
            !mismatch.message.contains("7 bytes"),
            "{}",
            mismatch.message
        );
    }
    assert!(verify(b"pinned", &pinned, 6, "a.wasm").is_ok());
}

/// A wasm section: its id, then its body's length and the body.
fn section(id: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![id];
    leb128(body.len() as u64, &mut out);
    out.extend_from_slice(body);
    out
}

fn leb128(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = u8::try_from(value & 0x7f).expect("seven bits");
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A module of `sections` after the header.
fn module(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00];
    for section in sections {
        out.extend_from_slice(section);
    }
    out
}

fn abi_module(pass: &[u8], end: &[u8]) -> Vec<u8> {
    WasmPluginModule::default()
        .with_body("alpha2_pass", pass)
        .with_body("alpha2_end", end)
        .bytes()
}

fn with_memory(memory: &[u8]) -> Vec<u8> {
    WasmPluginModule {
        memory: memory.to_vec(),
        ..WasmPluginModule::default()
    }
    .bytes()
}

fn instantiated(module: &[u8], memory_bytes: u64) -> Result<wasm::WasmTransport, PluginError> {
    let policy = Policy {
        memory_bytes,
        ..Policy::default()
    };
    wasm::WasmTransport::new(
        "test",
        module,
        &sha256_hex(module),
        resources::ResourceReader::new(resources::ResourceSet::default(), CancelToken::default()),
        Vec::new(),
        &policy,
        CancelToken::default(),
    )
}

#[test]
fn a_second_memory_and_a_64_bit_memory_are_unsupported() {
    // (memory 1) (memory 1)
    let two = module(&[section(5, &[0x02, 0x00, 0x01, 0x00, 0x01])]);
    // (memory i64 1)
    let wide = module(&[section(5, &[0x01, 0x04, 0x01])]);
    for refused in [two, wide] {
        let error = wasm::check_module(&refused).expect_err("refused");
        assert_eq!(error.code, codes::UNSUPPORTED_FEATURE, "{error}");
        assert!(error.message.contains("plugins may not use"), "{error}");
    }
}

#[test]
fn the_check_and_wasmtime_accept_the_same_features() {
    for case in alpha2_engine::extract::fixtures::wasm_feature_modules() {
        if case.allowed {
            assert!(wasm::check_module(&case.bytes).is_ok(), "{}", case.feature);
            assert!(
                instantiated(&case.bytes, 64 << 20).is_ok(),
                "{}",
                case.feature
            );
        } else {
            let error = wasm::check_module(&case.bytes).expect_err(case.feature);
            assert_eq!(error.code, codes::UNSUPPORTED_FEATURE, "{}", case.feature);
        }
    }
}

#[test]
fn all_tables_together_are_bounded() {
    // 64 times (table 1048576 funcref)
    let mut tables = vec![64];
    for _ in 0..64 {
        tables.extend_from_slice(&[0x70, 0x00, 0x80, 0x80, 0x40]);
    }
    let module = WasmPluginModule {
        tables,
        ..WasmPluginModule::default()
    };
    let error = instantiated(&module.bytes(), 64 << 20)
        .err()
        .expect("refused");
    assert_eq!(error.code, codes::LIMIT, "{error}");
    assert!(error.message.contains("table elements"), "{error}");
}

#[test]
fn a_memory_whose_minimum_is_past_the_cap_is_a_limit() {
    // (memory 1025), one page past 64 MiB.
    let error = instantiated(&with_memory(&[0x01, 0x00, 0x81, 0x08]), 64 << 20)
        .err()
        .expect("refused");
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            codes::LIMIT,
            "the plugin needed more than 67108864 bytes of memory"
        )
    );
}

#[test]
fn a_trap_after_a_refused_grow_in_an_earlier_call_is_a_trap() {
    // pass: (drop (memory.grow (i32.const 2048))) (i32.const 0); end: (unreachable)
    let mut transport = instantiated(
        &abi_module(&[0x41, 0x80, 0x10, 0x40, 0x00, 0x1a, 0x41, 0x00], &[0x00]),
        64 << 20,
    )
    .expect("loads");
    assert!(transport.pass(0, 0).is_ok());
    let error = transport.end().expect_err("traps");
    assert_eq!(error.code, Some(codes::TRAPPED), "{}", error.message);
}

#[test]
fn a_cap_past_2_gib_is_taken_as_2_gib() {
    // (memory 32769), one page past 2 GiB.
    let error = instantiated(&with_memory(&[0x01, 0x00, 0x81, 0x80, 0x02]), u64::MAX)
        .err()
        .expect("refused");
    assert_eq!(error.code, codes::LIMIT, "{error}");
    assert!(error.message.contains("2147483648 bytes"), "{error}");
}

#[test]
fn an_emit_flood_ends_at_the_data_limit_of_its_output() {
    let policy = Policy {
        call_deadline: Duration::from_secs(60),
        ..Policy::default()
    };
    for flood in [
        json!({ "calls": 200_001 }),
        json!({ "calls": 0, "ignore_refusal": true }),
    ] {
        let params = json!({ "flood": flood });
        let mut plugin = loaded(&manifest(1, true, false), &params, &policy).expect("plugin");
        let started = std::time::Instant::now();
        let Err(alpha2_engine::extract::DriveError::Extractor(error)) = run(&mut plugin, &params)
        else {
            panic!("{flood}: the flood is refused");
        };
        assert_eq!(
            error.code,
            Some("INVALID_EMIT"),
            "{flood}: {}",
            error.message
        );
        assert!(
            error
                .message
                .contains("more than 200000 items to output quiet"),
            "{}",
            error.message
        );
        assert!(started.elapsed() < policy.call_deadline, "{flood}");
    }
}

#[test]
fn a_batch_past_a_cap_is_refused_whole_and_so_is_every_later_one() {
    let caps = [OutputCap {
        name: "quiet".to_owned(),
        items: 2,
        kind: OutputKind::Interval,
    }];
    let interval = |output: u16| Record::Interval {
        output,
        start: 0,
        end: 1,
        label: None,
        score: None,
    };
    let batch = |records: &[Record]| {
        let mut bytes = Vec::new();
        for record in records {
            alpha2_plugin_abi::records::encode(record, &mut bytes);
        }
        bytes
    };
    let mut collected = Collected::default();
    assert_eq!(collected.emit(&batch(&[interval(0)]), &caps), status::OK);
    assert_eq!(
        collected.emit(&batch(&[interval(0), interval(0)]), &caps),
        status::FAILED
    );
    assert_eq!(collected.records.len(), 1);
    assert_eq!(collected.emit(&batch(&[]), &caps), status::FAILED);
    let refused = collected.outcome(status::OK).expect_err("refused");
    assert_eq!(refused.code, Some("INVALID_EMIT"));
    assert!(
        refused
            .message
            .contains("more than 2 items to output quiet"),
        "{}",
        refused.message
    );
    // A new call starts with nothing counted.
    assert_eq!(
        collected.emit(&batch(&[interval(0), interval(0)]), &caps),
        status::OK
    );
    assert_eq!(collected.outcome(status::OK).expect("taken").len(), 2);
    assert_eq!(
        collected.emit(&batch(&[interval(1)]), &caps),
        status::FAILED
    );
    let word_caps = [OutputCap {
        name: "words".to_owned(),
        items: 2,
        kind: OutputKind::Word,
    }];
    let long = batch(&[Record::Word {
        output: 0,
        start: 0,
        end: 1,
        text: "a".repeat(MAX_DATA_LABEL_BYTES + 1),
        speaker: None,
    }]);
    let mut fresh = Collected::default();
    assert_eq!(fresh.emit(&long, &word_caps), status::FAILED);
    assert!(
        fresh
            .refusal
            .as_deref()
            .is_some_and(|reason| reason.contains("longer"))
    );
}

#[test]
fn collected_refuses_incompatible_record_kind_and_enforces_call_byte_budget() {
    let data_caps = [OutputCap {
        name: "quiet".to_owned(),
        items: 100,
        kind: OutputKind::Interval,
    }];
    let mut mask_batch = Vec::new();
    alpha2_plugin_abi::records::encode(
        &Record::MaskFrame {
            output: 0,
            time: 0,
            width: 2048,
            height: 2048,
            format: mask_format::LUMA8,
            data: vec![0; DEFAULT_MAX_MASK_PIXELS],
        },
        &mut mask_batch,
    );
    let mut wrong_kind = Collected::default();
    assert_eq!(wrong_kind.emit(&mask_batch, &data_caps), status::FAILED);
    assert_eq!(wrong_kind.bytes, 0);
    assert_eq!(wrong_kind.records.len(), 0);
    let err = wrong_kind.outcome(status::OK).expect_err("refused");
    assert_eq!(err.code, Some("INVALID_EMIT"));
    assert!(
        err.message.contains("incompatible record"),
        "{}",
        err.message
    );

    let matte_caps = [OutputCap {
        name: "matte".to_owned(),
        items: MAX_MEDIA_RECORDS_PER_CALL,
        kind: OutputKind::VideoMatte,
    }];
    let budget = 3 * (DEFAULT_MAX_MASK_PIXELS + 20) + 100;
    let mut bounded = Collected::default();
    for _ in 0..3 {
        assert_eq!(
            bounded.emit_with_budget(&mask_batch, &matte_caps, budget),
            status::OK
        );
    }
    assert_eq!(bounded.records.len(), 3);
    assert!(bounded.bytes <= budget);
    assert_eq!(
        bounded.emit_with_budget(&mask_batch, &matte_caps, budget),
        status::FAILED
    );
    assert_eq!(bounded.records.len(), 3);
    assert!(bounded.bytes <= budget);
    let over = bounded.outcome(status::OK).expect_err("over budget");
    assert_eq!(over.code, Some("INVALID_EMIT"));
    assert!(
        over.message.contains("bytes in one call"),
        "{}",
        over.message
    );
}

#[test]
#[allow(unsafe_code)]
fn a_native_table_shorter_than_its_abi_or_with_a_null_entry_is_refused() {
    use alpha2_plugin_abi::{NATIVE_ENTRY, PluginV1};
    use std::ffi::c_void;
    use std::mem::{offset_of, size_of};

    // SAFETY: the fixture library's initializers are the SDK's.
    let library = unsafe { libloading::Library::new(&built().native[0]) }.expect("loads");
    // SAFETY: the SDK exports the entry with this type; it returns the static table.
    let table = unsafe {
        library
            .get::<unsafe extern "C" fn() -> *const PluginV1>(NATIVE_ENTRY)
            .expect("entry")()
    };
    // SAFETY: the fixture's table lives while the library is loaded.
    let full = unsafe { native::checked(table) }.expect("a complete table");
    let mut short = full;
    short.size -= u32::try_from(size_of::<*const c_void>()).expect("small");
    // SAFETY: a whole table whose size field states one entry less.
    let refused = unsafe { native::checked(&raw const short) }.expect_err("short");
    assert_eq!(refused.code, codes::LOAD_FAILED, "{refused}");
    assert!(refused.message.contains("bytes"), "{refused}");

    let mut slots = [std::ptr::null::<c_void>(); size_of::<PluginV1>() / size_of::<usize>()];
    // SAFETY: both are `size_of::<PluginV1>()` bytes, and the array is pointer-aligned.
    unsafe { std::ptr::copy_nonoverlapping(&raw const full, slots.as_mut_ptr().cast(), 1) };
    slots[offset_of!(PluginV1, audio) / size_of::<usize>()] = std::ptr::null();
    // SAFETY: the copy of a whole table with one entry null.
    let refused = unsafe { native::checked(slots.as_ptr().cast()) }.expect_err("null entry");
    assert_eq!(refused.code, codes::LOAD_FAILED, "{refused}");
    assert!(refused.message.contains("null entry"), "{refused}");
}

/// Fetches from `built().dir` and counts the native libraries it is asked to prepare.
#[derive(Default)]
struct Counting {
    prepared: usize,
}

impl Fetch for Counting {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        Local.fetch(url, sha256, bytes)
    }

    fn prepare_native(
        &mut self,
        verified: &Path,
        _bytes: &[u8],
        _sha256: &str,
    ) -> Result<PathBuf, PluginError> {
        self.prepared += 1;
        Ok(verified.to_path_buf())
    }
}

#[test]
fn a_native_library_is_prepared_once_and_outlives_threads_it_left_running() {
    let manifest = parse_manifest(&manifest(1, false, true).to_string()).expect("manifest");
    let mut fetch = Counting::default();
    let params = json!({ "park_thread": true }).as_object().cloned();
    let mut first = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params.clone().unwrap_or_default(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("first load");
    run(&mut first, &json!({ "park_thread": true })).expect("first run");
    drop(first);
    let after_first = fetch.prepared;
    // Another test of this process may have loaded the library first.
    assert!(after_first <= 1, "{after_first}");
    let mut second = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params.unwrap_or_default(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("second load");
    run(&mut second, &json!({})).expect("second run");
    drop(second);
    assert_eq!(fetch.prepared, after_first);
    // The parked thread keeps running the library's code.
    std::thread::sleep(std::time::Duration::from_millis(50));
}

/// Fetches every file from one path.
struct Bare(PathBuf);
impl Fetch for Bare {
    fn fetch(&mut self, _: &str, _: &str, _: u64) -> Result<Fetched, PluginError> {
        Ok(Fetched {
            path: self.0.clone(),
        })
    }
}

/// Loads the native digest fixture named by its bare file name, from the working directory, as a
/// child process started by the test below.
#[test]
#[ignore = "run as a child of a_native_library_named_without_a_directory_loads_the_checked_file"]
fn load_a_native_library_by_bare_name() {
    let Some(file) = std::env::var_os("ALPHA2_TEST_BARE_LIBRARY") else {
        return;
    };
    let mut entry = json!({ "target": TARGET, "type": "cdylib", "url": "lib" });
    let bytes = std::fs::read(&file).expect("library");
    entry["sha256"] = json!(sha256_hex(&bytes));
    entry["bytes"] = json!(bytes.len());
    let descriptor = descriptor_of(0);
    let manifest = json!({ "id": descriptor["id"], "version": "1.2.3", "abi": "alpha2-plugin/1",
                           "kind": "extractor", "artifacts": [entry], "descriptor": descriptor });
    let manifest = parse_manifest(&manifest.to_string()).expect("manifest");
    let mut plugin = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut Bare(PathBuf::from(file)),
        &CancelToken::default(),
    )
    .expect("the checked library loads");
    run(&mut plugin, &json!({})).expect("run");
}

#[cfg(target_os = "linux")]
#[test]
fn a_native_library_named_without_a_directory_loads_the_checked_file() {
    let dir = scratch("bare-native");
    let decoys = scratch("bare-native-decoy");
    let name = built().native[0].file_name().expect("name").to_owned();
    std::fs::copy(&built().native[0], dir.join(&name)).expect("library");
    // A library of the same name on the search path, which a bare name would reach first.
    std::fs::copy(&built().native[1], decoys.join(&name)).expect("decoy");
    let search = std::env::var_os("LD_LIBRARY_PATH").unwrap_or_default();
    let mut paths = vec![decoys.clone()];
    paths.extend(std::env::split_paths(&search));
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::load_a_native_library_by_bare_name",
            "--ignored",
            "--nocapture",
        ])
        .current_dir(&dir)
        .env("ALPHA2_TEST_BARE_LIBRARY", &name)
        .env(
            "LD_LIBRARY_PATH",
            std::env::join_paths(paths).expect("paths"),
        )
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{}\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
    std::fs::remove_dir_all(&decoys).expect("cleanup");
}

#[test]
fn a_cancel_stops_a_wasm_call_before_its_deadline_and_the_deadline_is_wall_clock() {
    let manifest = manifest(1, true, false);
    let cancel = CancelToken::default();
    let params = json!({ "spin_at": 1 });
    let policy = Policy {
        call_deadline: std::time::Duration::from_secs(10),
        ..Policy::default()
    };
    let mut plugin = load(
        LoadRequest {
            manifest: &parse_manifest(&manifest.to_string()).expect("manifest"),
            manifest_sha256: MANIFEST_SHA256,
            params: &params.as_object().cloned().unwrap_or_default(),
            supplied: &BTreeMap::new(),
        },
        &policy,
        &mut Local,
        &cancel,
    )
    .expect("loads");
    let started = std::time::Instant::now();
    let failed = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(200));
            cancel.cancel();
        });
        run(&mut plugin, &params).expect_err("cancelled")
    });
    assert!(
        matches!(&failed, alpha2_engine::extract::DriveError::Extractor(error)
            if error.code == Some(CANCELLED)),
        "{failed:?}"
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    let refused = load(
        LoadRequest {
            manifest: &parse_manifest(&manifest.to_string()).expect("manifest"),
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &Policy::default(),
        &mut Local,
        &cancel,
    )
    .expect_err("cancelled before a file is read");
    assert_eq!(refused.code, CANCELLED);
}

/// Runs the scripted fixture as wasm and as a native library with `params`.
fn run_both(params: &Value) -> Vec<Result<Vec<DataSet>, alpha2_engine::extract::DriveError>> {
    [Policy::default(), native_allowed()]
        .iter()
        .map(|policy| {
            let manifest = manifest(1, true, true);
            let mut plugin = loaded(&manifest, params, policy).expect("loads");
            run(&mut plugin, params)
        })
        .collect()
}

/// Logs 100,000 lines through both transports, as a child of the tests below.
#[test]
#[ignore = "run as a child of the plugin log tests"]
fn log_a_hundred_thousand_lines_through_both_transports() {
    if std::env::var_os("ALPHA2_TEST_PLUGIN_LOG").is_none() {
        return;
    }
    // The parent closes or drains standard error before this ends.
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).expect("read standard input");
    let params = json!({ "log": { "text": "a plugin line", "lines": 100_000 } });
    for outcome in run_both(&params) {
        outcome.expect("the run ends");
    }
}

/// Runs the logging child; `keep_stderr` reads its standard error, else it is closed first.
#[cfg(unix)]
fn logging_child(keep_stderr: bool) -> (std::process::ExitStatus, String, Vec<u8>) {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::log_a_hundred_thousand_lines_through_both_transports",
            "--ignored",
            "--nocapture",
        ])
        .env("ALPHA2_TEST_PLUGIN_LOG", "1")
        // The fixture build writes nothing to standard error then.
        .env("CARGO_TERM_QUIET", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("child");
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if keep_stderr && let Some(mut stderr) = stderr {
            stderr.read_to_end(&mut bytes).expect("stderr");
        }
        bytes
    });
    if !keep_stderr {
        // The reader dropped its end; wait until it has.
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("child");
    let stderr = reader.join().expect("reader");
    (
        output.status,
        String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr,
    )
}

#[cfg(unix)]
#[test]
fn a_plugin_logging_to_a_closed_standard_error_neither_panics_nor_aborts() {
    let (status, stdout, _) = logging_child(false);
    assert!(
        status.success() && stdout.contains("1 passed"),
        "{status}\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn a_run_writes_at_most_its_log_budget_and_one_notice() {
    let (status, stdout, stderr) = logging_child(true);
    assert!(status.success(), "{status}\n{stdout}");
    let text = String::from_utf8_lossy(&stderr);
    let notices = text.matches("further lines are dropped").count();
    assert_eq!(notices, 2, "one notice per transport");
    // Two runs, each at most the budget plus its line prefixes and one notice.
    let lines = text.lines().count();
    let budget = 2 * (LOG_BUDGET_BYTES + 100) + lines * "plugin: \n".len();
    assert!(
        stderr.len() <= budget,
        "{} bytes, {lines} lines",
        stderr.len()
    );
}

#[test]
fn a_long_fail_message_arrives_cut_to_its_bound() {
    let message = format!(
        "{}\u{e9}{}",
        "x".repeat(MAX_FAIL_BYTES - 1),
        "y".repeat(1 << 20)
    );
    let params = json!({ "fail_at": 1, "fail_message": message });
    for outcome in run_both(&params) {
        match outcome {
            Err(alpha2_engine::extract::DriveError::Extractor(error)) => {
                // The two-byte character the bound splits is dropped whole.
                assert_eq!(error.message, "x".repeat(MAX_FAIL_BYTES - 1));
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn bounded_text_cuts_at_a_character_boundary() {
    assert_eq!(bounded_text("ab\u{e9}".as_bytes(), 3), "ab");
    assert_eq!(bounded_text("ab\u{e9}".as_bytes(), 4), "ab\u{e9}");
    assert_eq!(bounded_text(b"a\xffb", 8), "a\u{fffd}b");
    let mut budget = LogBudget::default();
    let line = vec![b'z'; MAX_LOG_BYTES * 2];
    assert_eq!(
        budget.line(&line).map(|line| line.len()),
        Some(MAX_LOG_BYTES)
    );
}

#[test]
fn a_log_line_holds_no_escape_sequence_and_no_line_break() {
    let logged = "a\u{1b}[31m\u{9b}31m\u{7}\nalpha2-host: a line the host never wrote";
    let line = LogBudget::default()
        .line(logged.as_bytes())
        .expect("within the budget");
    assert!(!line.contains(char::is_control), "{line:?}");
    assert_eq!(
        LogBudget::default()
            .line("caf\u{e9} 3 %".as_bytes())
            .as_deref(),
        Some("caf\u{e9} 3 %")
    );
}

struct Signed;

impl Fetch for Signed {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        let path = url
            .strip_prefix("https://ci:S3cretToken@repo.example/")
            .and_then(|rest| rest.strip_suffix("?sig=S3cretToken"))
            .expect("the manifest's URL");
        Local.fetch(path, sha256, bytes)
    }
}

#[test]
fn a_refusal_names_an_artifact_without_the_login_and_query_of_its_url() {
    let refusal = |scheme: &str| {
        let mut changed = manifest(1, true, false);
        let path = changed["artifacts"][0]["url"]
            .as_str()
            .expect("url")
            .to_owned();
        changed["artifacts"][0]["url"] = json!(format!(
            "{scheme}://ci:S3cretToken@repo.example/{path}?sig=S3cretToken"
        ));
        changed["descriptor"]["input"]["max_size"] = json!(480);
        let manifest = parse_manifest(&changed.to_string())?;
        load(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: &serde_json::Map::new(),
                supplied: &BTreeMap::new(),
            },
            &Policy::default(),
            &mut Signed,
            &CancelToken::default(),
        )
    };
    let mismatch = refusal("https").expect_err("another descriptor");
    assert_eq!(mismatch.code, codes::DESCRIPTOR_MISMATCH, "{mismatch}");
    let scheme = refusal("http").expect_err("not https");
    assert_eq!(scheme.code, codes::LOAD_FAILED, "{scheme}");
    let shown = [mismatch.message, scheme.message]
        .into_iter()
        .filter(|message| message.contains("S3cretToken"))
        .collect::<Vec<_>>();
    assert!(shown.is_empty(), "{shown:#?}");
}

/// The words the supplied fixture emits for `params`, and what its data records.
pub(super) fn supplied_words(
    policy: &Policy,
    supplied: &BTreeMap<String, PathBuf>,
    params: &Value,
) -> Result<(Vec<String>, MadeByPlugin), PluginError> {
    let mut plugin = loaded_with(&manifest(2, true, true), params, supplied, policy)?;
    let sets = run(&mut plugin, params).map_err(|error| PluginError {
        code: match &error {
            alpha2_engine::extract::DriveError::Extractor(error) => {
                error.code.unwrap_or("EXTRACTOR_FAILED")
            }
            _ => "INTERNAL",
        },
        message: error.to_string(),
        details: match error {
            alpha2_engine::extract::DriveError::Extractor(error) => error.details,
            _ => None,
        },
    })?;
    let words = match &sets[0].values {
        alpha2_model::DataValues::Words(words) => {
            words.iter().map(|word| word.text.clone()).collect()
        }
        other => panic!("{other:?}"),
    };
    Ok((words, plugin.made_by()))
}

pub(super) fn supplied_policy(native: bool) -> Policy {
    Policy {
        allow_native: native,
        resource_root: ResourceRoot::Any,
        ..Policy::default()
    }
}

#[test]
fn supplied_files_reach_both_transports_and_their_hashes_reach_the_data() {
    let dir = scratch("supplied-both");
    let model = dir.join("model.bin");
    std::fs::write(&model, b"\x01\x02\x03weights").expect("model");
    std::fs::create_dir_all(dir.join("extra/sub")).expect("dir");
    std::fs::write(dir.join("extra/sub/a.txt"), b"alpha").expect("file");
    std::fs::write(dir.join("extra/.hidden"), b"x").expect("file");
    let supplied = BTreeMap::from([
        ("model".to_owned(), model.clone()),
        ("extra".to_owned(), dir.join("extra")),
    ]);
    let params =
        json!({ "read": ["model", "extra/sub/a.txt", "extra/.hidden", "vocab"], "context": true });
    for native in [false, true] {
        let (words, made_by) =
            supplied_words(&supplied_policy(native), &supplied, &params).expect("runs");
        assert_eq!(
            words,
            [
                "model 10 0102037765696768",
                "extra/sub/a.txt 5 616c706861",
                "extra/.hidden none",
                "vocab none",
                r#"context {"extra":{"files":[{"bytes":5,"name":"extra/sub/a.txt"}]},"model":{"files":[{"bytes":10,"name":"model"}]}}"#,
            ],
            "native {native}"
        );
        assert_eq!(made_by.manifest_sha256, MANIFEST_SHA256);
        assert_eq!(
            made_by
                .supplied
                .iter()
                .map(|file| (file.name.as_str(), file.sha256.as_str(), file.bytes))
                .collect::<Vec<_>>(),
            [
                ("extra/sub/a.txt", sha256_hex(b"alpha").as_str(), 5),
                ("model", sha256_hex(b"\x01\x02\x03weights").as_str(), 10),
            ],
            "native {native}"
        );
    }
}

#[test]
fn a_native_plugin_gets_paths_and_a_wasm_one_none() {
    let dir = scratch("supplied-paths");
    let model = dir.join("model.bin");
    std::fs::write(&model, b"w").expect("model");
    std::fs::create_dir_all(dir.join("extra/onnx")).expect("dir");
    std::fs::write(dir.join("extra/onnx/a"), b"a").expect("file");
    std::fs::write(dir.join("extra/b"), b"b").expect("file");
    let supplied = BTreeMap::from([
        ("model".to_owned(), model.clone()),
        ("extra".to_owned(), dir.join("extra")),
    ]);
    let params = json!({ "paths": ["model", "extra/onnx", "vocab"] });
    let canonical = |path: &Path| resources::canonical(path).expect("canonical");
    let (words, made_by) =
        supplied_words(&supplied_policy(true), &supplied, &params).expect("native");
    assert_eq!(
        words,
        [
            format!("path model {}", canonical(&model).display()),
            format!(
                "path extra/onnx {}",
                canonical(&dir.join("extra")).join("onnx").display()
            ),
            "path vocab none".to_owned(),
        ]
    );
    assert_eq!(
        made_by
            .supplied
            .iter()
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>(),
        ["extra/onnx/a", "model"]
    );
    let (words, made_by) =
        supplied_words(&supplied_policy(false), &supplied, &params).expect("wasm");
    assert_eq!(
        words,
        ["path model none", "path extra/onnx none", "path vocab none"]
    );
    assert_eq!(made_by.supplied, Vec::new());
}

#[test]
fn slots_are_resolved_before_the_artifact_is_fetched_and_refused_with_details() {
    struct Refusing;
    impl Fetch for Refusing {
        fn fetch(&mut self, url: &str, _: &str, _: u64) -> Result<Fetched, PluginError> {
            panic!("fetched {url} before the slots were resolved")
        }
    }
    let manifest = parse_manifest(&manifest(2, true, true).to_string()).expect("manifest");
    let refused = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &supplied_policy(false),
        &mut Refusing,
        &CancelToken::default(),
    )
    .expect_err("a required slot is empty");
    assert_eq!(refused.code, codes::RESOURCE_INVALID);
    assert_eq!(
        refused.details,
        json!({ "slot": "model", "reason": "missing" })
            .as_object()
            .cloned()
    );
    let model = scratch("supplied-refused").join("model.bin");
    std::fs::write(&model, b"w").expect("model");
    let refused = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::from([("model".to_owned(), model)]),
        },
        &Policy::default(),
        &mut Refusing,
        &CancelToken::default(),
    )
    .expect_err("the default policy takes no supplied files");
    assert_eq!(refused.code, codes::REFUSED);
}

#[test]
fn a_read_failure_ends_the_call_whatever_the_plugin_returns() {
    let dir = scratch("supplied-latched");
    let model = dir.join("model.bin");
    std::fs::write(&model, b"w").expect("model");
    std::fs::create_dir_all(dir.join("extra")).expect("dir");
    std::fs::write(dir.join("extra/big"), b"123456").expect("file");
    let mut capped = manifest(2, true, true);
    capped["resources"][1]["supplied"]["max_bytes"] = json!(4);
    let supplied = BTreeMap::from([
        ("model".to_owned(), model),
        ("extra".to_owned(), dir.join("extra")),
    ]);
    let params = json!({ "read": ["extra/big"] });
    for native in [false, true] {
        let mut plugin =
            loaded_with(&capped, &params, &supplied, &supplied_policy(native)).expect("loads");
        let error = run(&mut plugin, &params).expect_err("the read fails");
        let alpha2_engine::extract::DriveError::Extractor(error) = error else {
            panic!("{error:?}")
        };
        assert_eq!(error.code, Some(codes::RESOURCE_INVALID), "native {native}");
        assert_eq!(
            error.details,
            json!({ "slot": "extra", "reason": "too_large" })
                .as_object()
                .cloned()
        );
    }
}

fn sleb128(mut value: i64, out: &mut Vec<u8>) {
    loop {
        let byte = u8::try_from(value & 0x7f).expect("seven bits");
        value >>= 7;
        let done = (value == 0 && (byte & 0x40) == 0) || (value == -1 && (byte & 0x40) != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn hostcall_module(describe: &[u8], pass: &[u8]) -> Vec<u8> {
    WasmPluginModule::default()
        .with_host_functions()
        .with_body("alpha2_describe", describe)
        .with_body("alpha2_pass", pass)
        .bytes()
}

#[test]
fn wasm_huge_len_hostcalls_and_describe_fail_cleanly_without_allocating() {
    const HUGE_LEN: i64 = 100 << 20;

    let mut emit_body = vec![0x41, 0x00, 0x41];
    sleb128(HUGE_LEN, &mut emit_body);
    emit_body.extend_from_slice(&[0x10, 0x00]);
    let mut emit_transport =
        instantiated(&hostcall_module(&[0x42, 0x00], &emit_body), 64 << 20).expect("loads");
    let emit_err = emit_transport.pass(0, 0).expect_err("refused");
    assert_eq!(emit_err.code, Some("INVALID_EMIT"), "{emit_err:?}");
    assert!(
        emit_err.message.contains("outside the module's memory"),
        "{emit_err:?}"
    );

    let mut size_body = vec![0x41, 0x00, 0x41];
    sleb128(HUGE_LEN, &mut size_body);
    size_body.extend_from_slice(&[0x10, 0x01, 0x42, 0x7f, 0x52]);
    let mut size_transport =
        instantiated(&hostcall_module(&[0x42, 0x00], &size_body), 64 << 20).expect("loads");
    assert_eq!(size_transport.pass(0, 0).expect("returns -1"), Vec::new());

    let mut read_body = vec![0x41, 0x00, 0x41];
    sleb128(HUGE_LEN, &mut read_body);
    read_body.extend_from_slice(&[0x41, 0x00, 0x41, 0x10, 0x10, 0x02, 0x41, 0x01, 0x47]);
    let read_bytes = hostcall_module(&[0x42, 0x00], &read_body);
    let mut empty_read = instantiated(&read_bytes, 64 << 20).expect("loads");
    assert_eq!(empty_read.pass(0, 0).expect("returns 1"), Vec::new());

    let dir = scratch("wasm-huge-read");
    let file = dir.join("r.bin");
    std::fs::write(&file, b"ok").expect("write");
    let mut set = resources::ResourceSet::default();
    set.add_pinned(
        "r",
        resources::PinnedFile {
            path: file,
            sha256: sha256_hex(b"ok"),
            bytes: 2,
        },
    );
    let reader = resources::ResourceReader::new(set, CancelToken::default());
    assert_eq!(reader.max_name_len(), 1);
    let mut populated_read = wasm::WasmTransport::new(
        "test",
        &read_bytes,
        &sha256_hex(&read_bytes),
        reader,
        Vec::new(),
        &Policy {
            memory_bytes: 64 << 20,
            ..Policy::default()
        },
        CancelToken::default(),
    )
    .expect("loads");
    assert_eq!(populated_read.pass(0, 0).expect("returns 1"), Vec::new());
    std::fs::remove_dir_all(&dir).expect("cleanup");

    let mut describe_body = vec![0x42];
    sleb128(((100_u64 << 20) << 32).cast_signed(), &mut describe_body);
    let mut describe_transport =
        instantiated(&hostcall_module(&describe_body, &[0x41, 0x00]), 64 << 20).expect("loads");
    let describe_err = describe_transport.describe().expect_err("oversized");
    assert_eq!(describe_err.code, codes::LOAD_FAILED, "{describe_err:?}");
}

#[test]
fn a_wasm_describe_that_traps_or_runs_too_long_fails_as_trapped_or_limit() {
    let mut trapping =
        instantiated(&hostcall_module(&[0x00], &[0x41, 0x00]), 64 << 20).expect("loads");
    let trapped = trapping.describe().expect_err("traps");
    let looping = hostcall_module(&[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x00], &[0x41, 0x00]);
    let mut spinning = wasm::WasmTransport::new(
        "test",
        &looping,
        &sha256_hex(&looping),
        resources::ResourceReader::new(resources::ResourceSet::default(), CancelToken::default()),
        Vec::new(),
        &Policy {
            memory_bytes: 64 << 20,
            call_deadline: Duration::from_millis(300),
            ..Policy::default()
        },
        CancelToken::default(),
    )
    .expect("loads");
    let spun = spinning.describe().expect_err("runs past the deadline");
    assert_eq!(
        (trapped.code, spun.code),
        (codes::TRAPPED, codes::LIMIT),
        "{trapped:?} {spun:?}"
    );
}

#[test]
#[ignore = "run as a child of the_epoch_stands_still_between_calls"]
fn count_epoch_ticks_in_and_between_calls() {
    let looping = hostcall_module(&[0x03, 0x40, 0x0c, 0x00, 0x0b, 0x00], &[0x41, 0x00]);
    let mut transport = wasm::WasmTransport::new(
        "test",
        &looping,
        &sha256_hex(&looping),
        resources::ResourceReader::new(resources::ResourceSet::default(), CancelToken::default()),
        Vec::new(),
        &Policy {
            call_deadline: Duration::from_millis(300),
            ..Policy::default()
        },
        CancelToken::default(),
    )
    .expect("loads");
    let before = wasm::test_hooks::ticks();
    transport.describe().expect_err("runs past the deadline");
    let after = wasm::test_hooks::ticks();
    assert!(after > before, "the epoch advances during a call");
    std::thread::sleep(Duration::from_millis(500));
    let idle = wasm::test_hooks::ticks() - after;
    assert!(idle <= 1, "{idle} ticks without a call");
}

#[test]
fn the_epoch_stands_still_between_calls() {
    let child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::count_epoch_ticks_in_and_between_calls",
            "--ignored",
        ])
        .output()
        .expect("child");
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

#[test]
fn a_wasm_describe_that_traps_after_a_refused_grow_fails_as_limit() {
    let mut body = vec![0x41];
    sleb128(2_000, &mut body);
    body.extend_from_slice(&[0x40, 0x00, 0x1a, 0x00]);
    let mut growing = instantiated(&hostcall_module(&body, &[0x00]), 64 << 20).expect("loads");
    let refused = growing.describe().expect_err("traps");
    assert_eq!(refused.code, codes::LIMIT, "{refused:?}");
    assert!(refused.message.contains("bytes of memory"), "{refused:?}");
    let next = growing.pass(0, 0).expect_err("the next call traps");
    assert_eq!(next.code, Some(codes::TRAPPED), "{next:?}");
}

#[test]
fn a_wasm_describe_outside_its_memory_is_still_a_descriptor_mismatch() {
    let mut body = vec![0x42];
    sleb128((16_i64 << 32) | 0x1_0000, &mut body);
    let mut outside =
        instantiated(&hostcall_module(&body, &[0x41, 0x00]), 64 << 20).expect("loads");
    let refused = outside.describe().expect_err("outside memory");
    assert_eq!(refused.code, codes::DESCRIPTOR_MISMATCH, "{refused:?}");
    let mut empty =
        instantiated(&hostcall_module(&[0x42, 0x00], &[0x41, 0x00]), 64 << 20).expect("loads");
    assert_eq!(empty.describe().expect("an empty descriptor"), "");
}

fn module_that_pushes(value: i64) -> Vec<u8> {
    let mut pass = vec![0x41];
    sleb128(value, &mut pass);
    pass.extend_from_slice(&[0x1a, 0x41, 0x00]);
    abi_module(&pass, &[0x41, 0x00])
}

#[test]
fn a_cancel_during_a_compile_answers_at_once_and_the_module_is_kept() {
    let module = module_that_pushes(7_001);
    let sha256 = sha256_hex(&module);
    let release = wasm::test_hooks::hold_next_compile_until_dropped(&sha256);
    let cancel = CancelToken::default();
    let refused = std::thread::scope(|scope| {
        let load = scope.spawn(|| {
            wasm::WasmTransport::new(
                "test",
                &module,
                &sha256,
                resources::ResourceReader::new(
                    resources::ResourceSet::default(),
                    CancelToken::default(),
                ),
                Vec::new(),
                &Policy::default(),
                cancel.clone(),
            )
            .err()
        });
        while wasm::test_hooks::compiles(&sha256) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        cancel.cancel();
        load.join().expect("join")
    });
    assert_eq!(refused.expect("cancelled").code, CANCELLED);
    drop(release);
    instantiated(&module, 64 << 20).expect("the compile went on");
    assert_eq!(wasm::test_hooks::compiles(&sha256), 1);
}

fn load_as_a_new_process(module: &[u8], cache: &Path) {
    load_unless_cancelled(module, cache, CancelToken::default()).expect("loads");
}

fn load_unless_cancelled(
    module: &[u8],
    cache: &Path,
    cancel: CancelToken,
) -> Result<(), PluginError> {
    let sha256 = sha256_hex(module);
    wasm::test_hooks::forget(&sha256);
    wasm::WasmTransport::new(
        "test",
        module,
        &sha256,
        resources::ResourceReader::new(resources::ResourceSet::default(), CancelToken::default()),
        Vec::new(),
        &Policy {
            module_cache: Some(cache.to_owned()),
            ..Policy::default()
        },
        cancel,
    )
    .map(drop)
}

fn wait_for_the_stored_module(file: &module_cache::ModuleFile) {
    let engine = wasm::engine().expect("engine");
    while file.load(engine).is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_module_compiled_by_another_process_is_loaded_from_disk() {
    let module = module_that_pushes(7_003);
    let sha256 = sha256_hex(&module);
    let cache = scratch("module-cache").join("compiled");
    let file = module_cache::ModuleFile::new(&cache, wasm::engine().expect("engine"), &sha256);
    load_as_a_new_process(&module, &cache);
    wait_for_the_stored_module(&file);
    load_as_a_new_process(&module, &cache);
    assert_eq!(wasm::test_hooks::compiles(&sha256), 1);
}

#[test]
fn a_process_that_waits_before_it_exits_has_stored_what_it_compiled() {
    let module = module_that_pushes(7_060);
    let cache = scratch("module-cache-exit").join("compiled");
    let engine = wasm::engine().expect("engine");
    let file = module_cache::ModuleFile::new(&cache, engine, &sha256_hex(&module));
    load_as_a_new_process(&module, &cache);
    finish_storing_modules(Duration::from_mins(1));
    assert!(file.load(engine).is_some());
}

#[test]
fn a_panic_while_a_stored_module_loads_compiles_it_instead() {
    let module = module_that_pushes(7_050);
    let sha256 = sha256_hex(&module);
    let cache = scratch("module-cache-panic").join("compiled");
    wasm::test_hooks::panic_in_loads_of(&sha256);
    let cancel = CancelToken::default();
    let late = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        late.cancel();
    });
    load_unless_cancelled(&module, &cache, cancel).expect("loads");
    assert_eq!(wasm::test_hooks::compiles(&sha256), 1);
}

#[test]
fn a_damaged_or_foreign_cache_file_is_compiled_over() {
    let module = module_that_pushes(7_004);
    let sha256 = sha256_hex(&module);
    let cache = scratch("module-cache-damaged").join("compiled");
    let engine = wasm::engine().expect("engine");
    let file = module_cache::ModuleFile::new(&cache, engine, &sha256);
    load_as_a_new_process(&module, &cache);
    wait_for_the_stored_module(&file);
    let good = std::fs::read(file.path()).expect("stored");

    let truncated = good[..good.len() - 1].to_vec();
    let mut changed = good.clone();
    *changed.last_mut().expect("bytes") ^= 1;
    let mut other_tag = good.clone();
    other_tag[0] ^= 1;
    let foreign = {
        let other = wasmtime::Engine::default();
        let payload = wasmtime::Module::new(&other, &module)
            .and_then(|module| module.serialize())
            .expect("serialized");
        let digest = <sha2::Sha256 as sha2::Digest>::digest(&payload);
        [&good[..16], digest.as_slice(), &payload].concat()
    };
    for (compiles, unusable) in [Vec::new(), truncated, changed, other_tag, foreign]
        .into_iter()
        .enumerate()
    {
        std::fs::write(file.path(), unusable).expect("write");
        assert!(file.load(engine).is_none());
        load_as_a_new_process(&module, &cache);
        wait_for_the_stored_module(&file);
        assert_eq!(wasm::test_hooks::compiles(&sha256), compiles + 2);
    }
}

#[cfg(unix)]
#[test]
fn a_cache_directory_others_can_write_is_not_read() {
    use std::os::unix::fs::PermissionsExt;
    let module = module_that_pushes(7_005);
    let sha256 = sha256_hex(&module);
    let cache = scratch("module-cache-shared").join("compiled");
    let file = module_cache::ModuleFile::new(&cache, wasm::engine().expect("engine"), &sha256);
    load_as_a_new_process(&module, &cache);
    wait_for_the_stored_module(&file);
    std::fs::set_permissions(&cache, std::fs::Permissions::from_mode(0o777)).expect("chmod");
    load_as_a_new_process(&module, &cache);
    assert_eq!(wasm::test_hooks::compiles(&sha256), 2);
}

#[test]
fn two_runs_of_one_module_compile_it_once() {
    let module = module_that_pushes(7_002);
    let sha256 = sha256_hex(&module);
    let release = wasm::test_hooks::hold_next_compile_until_dropped(&sha256);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| instantiated(&module, 64 << 20).expect("loads"));
        }
        std::thread::sleep(Duration::from_millis(50));
        drop(release);
    });
    assert_eq!(wasm::test_hooks::compiles(&sha256), 1);
}

#[test]
fn four_threads_compile_distinct_wasm_modules_concurrently() {
    let modules: Vec<Vec<u8>> = (0..4_i64).map(module_that_pushes).collect();
    let shared_module = module_that_pushes(99);
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for bytes in &modules {
            let shared_module = &shared_module;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                let mut distinct = instantiated(bytes, 64 << 20).expect("distinct compiles");
                assert_eq!(distinct.pass(0, 0).expect("runs"), Vec::new());
                barrier.wait();
                let mut raced = instantiated(shared_module, 64 << 20).expect("shared compiles");
                assert_eq!(raced.pass(0, 0).expect("runs"), Vec::new());
            });
        }
    });
}

#[expect(
    unsafe_code,
    reason = "invokes C-ABI HostV1 callbacks from worker threads"
)]
fn dispatch_concurrent_host_callbacks(
    host: &alpha2_plugin_abi::HostV1,
    batch: &[u8],
    entries: &[(String, Vec<u8>)],
) {
    use std::sync::Barrier;

    struct SyncHost(*const alpha2_plugin_abi::HostV1);
    // SAFETY: `HostV1` points to a heap-boxed `Mutex<State>` that outlives the scoped threads.
    unsafe impl Send for SyncHost {}
    // SAFETY: `HostV1` callbacks synchronize access to `State` through its `Mutex`.
    unsafe impl Sync for SyncHost {}

    let host = SyncHost(host);
    let start = Barrier::new(4);
    let loaded_all = Barrier::new(4);
    std::thread::scope(|scope| {
        for tid in 0..4_usize {
            let host = &host;
            let start = &start;
            let loaded_all = &loaded_all;
            scope.spawn(move || {
                let message = format!("worker-{tid}");
                let mut pinned_slices = Vec::new();
                start.wait();
                for step in 0..50_usize {
                    // SAFETY: `host.0` points to the live `HostV1` table owned by the instance.
                    let table = unsafe { &*host.0 };
                    // SAFETY: `message` is valid for reads of `message.len()` bytes.
                    unsafe { (table.log)(table.context, 0, message.as_ptr(), message.len()) };
                    // SAFETY: `batch` is valid for reads of `batch.len()` bytes.
                    let status =
                        unsafe { (table.emit)(table.context, batch.as_ptr(), batch.len()) };
                    assert_eq!(status, status::OK);
                    if step < entries.len() {
                        let (name, expected) = &entries[(step + tid * 6) % entries.len()];
                        let mut len = 0_usize;
                        // SAFETY: `name` is valid for reads and `len` is writable.
                        let ptr = unsafe {
                            (table.resource)(table.context, name.as_ptr(), name.len(), &raw mut len)
                        };
                        assert!(!ptr.is_null());
                        assert_eq!(len, expected.len());
                        pinned_slices.push((ptr, len, expected.as_slice()));
                    }
                }
                loaded_all.wait();
                for (ptr, len, expected) in pinned_slices {
                    // SAFETY: cached `Box<[u8]>` outlives the instance and stays address-stable.
                    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
                    assert_eq!(bytes, expected);
                }
            });
        }
    });
}

#[test]
fn native_host_callbacks_are_safe_across_concurrent_threads() {
    use std::sync::{Arc, Mutex, PoisonError};

    struct CountingForward(Arc<Mutex<(usize, usize)>>);
    impl native::Forward for CountingForward {
        fn records(&mut self, _batch: &[u8]) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).0 += 1;
        }
        fn refused(&mut self, _reason: &str) {}
        fn log(&mut self, _level: u32, _message: &[u8]) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).1 += 1;
        }
    }

    let dir = scratch("native-concurrent");
    let mut entries = Vec::new();
    let mut set = resources::ResourceSet::default();
    for idx in 0..24_usize {
        let name = format!("res-{idx:02}");
        let body = format!("payload-{idx:02}-{}", "x".repeat(idx + 8)).into_bytes();
        let path = dir.join(&name);
        std::fs::write(&path, &body).expect("write");
        set.add_pinned(
            &name,
            resources::PinnedFile {
                path,
                sha256: sha256_hex(&body),
                bytes: body.len() as u64,
            },
        );
        entries.push((name, body));
    }

    let mut batch = Vec::new();
    alpha2_plugin_abi::records::encode(
        &Record::Interval {
            output: 0,
            start: 0,
            end: 1,
            label: None,
            score: None,
        },
        &mut batch,
    );

    let lib_path = &built().native[0];
    let lib_sha = sha256_hex(&std::fs::read(lib_path).expect("native lib"));
    let caps = vec![OutputCap {
        name: "quiet".to_owned(),
        items: 1000,
        kind: OutputKind::Interval,
    }];

    for use_forward in [false, true] {
        let counts = Arc::new(Mutex::new((0_usize, 0_usize)));
        let forward: Option<Box<dyn native::Forward>> =
            use_forward.then(|| Box::new(CountingForward(Arc::clone(&counts))) as _);
        let instance = native::NativeInstance::new(
            &lib_sha,
            || Ok(lib_path.clone()),
            resources::ResourceReader::new(set.clone(), CancelToken::default()),
            caps.clone(),
            forward,
        )
        .expect("native instance");
        dispatch_concurrent_host_callbacks(instance.host_table(), &batch, &entries);
        if use_forward {
            assert_eq!(
                *counts.lock().unwrap_or_else(PoisonError::into_inner),
                (200, 200)
            );
        } else {
            assert_eq!(
                instance
                    .state()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .collected
                    .records
                    .len(),
                200
            );
        }
    }
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[test]
#[ignore = "helper child for process reaping test"]
fn sleep_for_reap_test() {
    use std::io::Write as _;
    if let Some(pid_file) = std::env::var_os("ALPHA2_TEST_REAP_BAD_HELLO") {
        std::fs::write(pid_file, std::process::id().to_string()).expect("pid");
        let mut out = alpha2_os::claim_stdout().expect("stdout");
        out.write_all(&wire::MAGIC).expect("magic");
        let hello = json!({ "wire": wire::WIRE_VERSION + 1, "host_core": "0.0.0" });
        wire::write_frame(
            &mut out,
            wire::child::HELLO,
            &[hello.to_string().as_bytes()],
        )
        .expect("hello");
        std::thread::sleep(Duration::from_secs(30));
    } else if let Some(pid_file) = std::env::var_os("ALPHA2_TEST_REAP_HELPER") {
        std::fs::write(pid_file, std::process::id().to_string()).expect("pid");
        std::thread::sleep(Duration::from_secs(30));
    }
}

#[cfg(unix)]
#[expect(unsafe_code, reason = "checks whether a child PID is reaped")]
fn is_reaped(pid: u32) -> bool {
    let pid = i32::try_from(pid).expect("pid");
    // SAFETY: `kill(pid, 0)` checks process table existence without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn is_reaped(_pid: u32) -> bool {
    true
}

fn wait_until_reaped(pid: u32, wait: Duration) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < wait {
        if is_reaped(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    is_reaped(pid)
}

const HELPER_START_DEADLINE: Duration = Duration::from_secs(10);

#[test]
fn process_transport_teardown_and_reaper_error_leave_zero_zombies() {
    let dir = scratch("reap-helper");
    let started = dir.join("pid");
    let mut cmd = Command::new(std::env::current_exe().expect("test binary"));
    cmd.args([
        "--exact",
        "tests::sleep_for_reap_test",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("ALPHA2_TEST_REAP_HELPER", &started)
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    alpha2_os::own_process_tree(&mut cmd);
    let mut child = cmd.spawn().expect("helper child");
    let pid = child.id();
    let deadline = std::time::Instant::now() + HELPER_START_DEADLINE;
    while !started.exists() {
        let exited = child.try_wait().expect("helper status");
        if exited.is_some() || std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the helper child never started ({exited:?})");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    process::spawn_reaper(child, None, false, |_| {
        Err(std::io::Error::other("simulated thread exhaustion"))
    });
    assert!(
        is_reaped(pid),
        "child {pid} was not reaped inline on reaper spawn failure"
    );

    let worker_cmd = WorkerCommand {
        program: std::env::current_exe().expect("test binary"),
        args: [
            "--exact",
            "process_tests::run_as_worker",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(Into::into)
        .to_vec(),
        envs: vec![("ALPHA2_TEST_PLUGIN_WORKER".into(), "1".into())],
        frames: FramePath::Shared,
    };
    let transport = process::ProcessTransport::spawn(
        &worker_cmd,
        &CancelToken::default(),
        Duration::from_secs(10),
    )
    .expect("worker spawns");
    let worker_pid = transport.pid().expect("worker pid");
    drop(transport);
    assert!(
        wait_until_reaped(worker_pid, Duration::from_secs(5)),
        "worker {worker_pid} remained alive or zombie after drop"
    );

    std::fs::remove_dir_all(&dir).expect("cleanup");

    let dir = scratch("reap-bad-hello");
    let pid_file = dir.join("pid");
    let bad_cmd = WorkerCommand {
        program: std::env::current_exe().expect("test binary"),
        args: [
            "--exact",
            "tests::sleep_for_reap_test",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]
        .map(Into::into)
        .to_vec(),
        envs: vec![(
            "ALPHA2_TEST_REAP_BAD_HELLO".into(),
            pid_file.clone().into_os_string(),
        )],
        frames: FramePath::Shared,
    };
    let err = process::ProcessTransport::spawn(
        &bad_cmd,
        &CancelToken::default(),
        Duration::from_secs(10),
    )
    .err()
    .expect("bad hello fails");
    assert_eq!(err.code, codes::LOAD_FAILED, "{err:?}");
    let bad_pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("pid file")
        .trim()
        .parse()
        .expect("pid");
    assert!(
        wait_until_reaped(bad_pid, Duration::from_secs(5)),
        "failed worker {bad_pid} remained alive or zombie"
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
}

#[expect(
    unsafe_code,
    reason = "defines a minimal in-process C-ABI PluginV1 table for staticlib unit tests"
)]
mod static_fixture {
    use std::ffi::c_void;

    use alpha2_plugin_abi::records::{Record, encode};
    use alpha2_plugin_abi::{ABI_MAJOR, HostV1, PluginV1, status};

    pub(super) const DESCRIPTOR: &str = r#"{
        "id": "alpha2.test.static",
        "version": 1,
        "input": { "media": "video", "from": ["source"], "format": "rgba8", "max_size": 960 },
        "params_schema": { "type": "object" },
        "outputs": [
            { "name": "levels", "kind": "scalars", "interpolation": "linear", "channels": ["count"] },
            { "name": "notes", "kind": "words" }
        ]
    }"#;

    struct Instance {
        host: HostV1,
        frames: u32,
        resource_note: Option<String>,
    }

    unsafe extern "C" fn describe(len: *mut usize) -> *const u8 {
        if !len.is_null() {
            // SAFETY: host passes a writable length pointer.
            unsafe { len.write(DESCRIPTOR.len()) };
        }
        DESCRIPTOR.as_ptr()
    }

    unsafe extern "C" fn create(host: *const HostV1) -> *mut c_void {
        if host.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: host passes a valid `HostV1` table that outlives this instance.
        let host = unsafe { *host };
        Box::into_raw(Box::new(Instance {
            host,
            frames: 0,
            resource_note: None,
        }))
        .cast()
    }

    unsafe extern "C" fn destroy(instance: *mut c_void) {
        if !instance.is_null() {
            // SAFETY: `instance` came from `create` and is destroyed once.
            unsafe { drop(Box::from_raw(instance.cast::<Instance>())) };
        }
    }

    unsafe extern "C" fn begin(instance: *mut c_void, _context: *const u8, _len: usize) -> i32 {
        // SAFETY: `instance` is a live `Instance` created by `create`.
        let state = unsafe { &mut *instance.cast::<Instance>() };
        let name = b"greeting";
        let mut len = 0;
        // SAFETY: `state.host` is valid until `destroy` and `len` is writable.
        let ptr = unsafe {
            (state.host.resource)(state.host.context, name.as_ptr(), name.len(), &raw mut len)
        };
        if !ptr.is_null() {
            // SAFETY: host keeps returned resource bytes alive until `destroy`.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            state.resource_note = Some(String::from_utf8_lossy(bytes).into_owned());
        }
        status::OK
    }

    unsafe extern "C" fn pass(_instance: *mut c_void, _pass: u32, _direction: u32) -> i32 {
        status::OK
    }

    unsafe extern "C" fn video(
        instance: *mut c_void,
        time: i64,
        _width: u32,
        _height: u32,
        _format: u32,
        _data: *const u8,
        _len: usize,
    ) -> i32 {
        // SAFETY: `instance` is a live `Instance` created by `create`.
        let state = unsafe { &mut *instance.cast::<Instance>() };
        state.frames += 1;
        let mut batch = Vec::new();
        encode(
            &Record::Sample {
                output: 0,
                time,
                values: vec![Some(f32::from(u16::try_from(state.frames).unwrap_or(0)))],
            },
            &mut batch,
        );
        // SAFETY: `state.host` is valid until `destroy` and `batch` is borrowed for the call.
        unsafe { (state.host.emit)(state.host.context, batch.as_ptr(), batch.len()) }
    }

    unsafe extern "C" fn audio(
        _instance: *mut c_void,
        _start: i64,
        _start_sample: i64,
        _frames: u32,
        _rate: u32,
        _channels: u32,
        _samples: *const f32,
        _count: usize,
    ) -> i32 {
        status::OK
    }

    unsafe extern "C" fn end(instance: *mut c_void) -> i32 {
        // SAFETY: `instance` is a live `Instance` created by `create`.
        let state = unsafe { &mut *instance.cast::<Instance>() };
        let Some(text) = state.resource_note.take() else {
            return status::OK;
        };
        let mut batch = Vec::new();
        encode(
            &Record::Word {
                output: 1,
                start: 0,
                end: 4_000,
                text,
                speaker: None,
            },
            &mut batch,
        );
        // SAFETY: `state.host` is valid until `destroy` and `batch` is borrowed for the call.
        unsafe { (state.host.emit)(state.host.context, batch.as_ptr(), batch.len()) }
    }

    pub(super) unsafe extern "C" fn null_create(_host: *const HostV1) -> *mut c_void {
        std::ptr::null_mut()
    }

    pub(super) fn table() -> PluginV1 {
        PluginV1 {
            abi: ABI_MAJOR,
            size: u32::try_from(size_of::<PluginV1>()).expect("PluginV1 fits u32"),
            describe,
            create,
            destroy,
            begin,
            pass,
            video,
            audio,
            end,
        }
    }
}

struct RegisteredStatic {
    id: String,
    target: String,
}

impl RegisteredStatic {
    fn new(id: &str, target: &str, table: PluginV1) -> Self {
        StaticPluginRegistry::global().register(id, target, table);
        Self {
            id: id.to_owned(),
            target: target.to_owned(),
        }
    }
}

impl Drop for RegisteredStatic {
    fn drop(&mut self) {
        let _ = StaticPluginRegistry::global().unregister(&self.id, &self.target);
    }
}

fn static_manifest(id: &str, target: &str, include_wasm: bool) -> Value {
    let mut descriptor: Value = serde_json::from_str(static_fixture::DESCRIPTOR).expect("json");
    descriptor["id"] = json!(id);
    let mut artifacts = Vec::new();
    if include_wasm {
        let mut wasm = entry(&built().wasm[0]);
        wasm["target"] = json!("wasm32");
        wasm["type"] = json!("wasm");
        artifacts.push(wasm);
    }
    artifacts.push(json!({
        "target": target,
        "type": "staticlib",
        "url": format!("{target}/libalpha2_plugin_static.a"),
        "sha256": sha256_hex(b""),
        "bytes": 0,
    }));
    json!({
        "id": id,
        "version": "1.0.0",
        "abi": "alpha2-plugin/1",
        "kind": "extractor",
        "artifacts": artifacts,
        "descriptor": descriptor,
    })
}

#[test]
fn static_plugin_registry_tracks_entries_by_id_and_target() {
    let registry = StaticPluginRegistry::new();
    let table = static_fixture::table();
    assert!(!registry.contains("alpha2.demo", "aarch64-apple-ios"));
    assert!(registry.get("alpha2.demo", "aarch64-apple-ios").is_none());

    registry.register("alpha2.demo", "aarch64-apple-ios", table);
    assert!(registry.contains("alpha2.demo", "aarch64-apple-ios"));
    assert!(!registry.contains("alpha2.demo", "aarch64-apple-ios-sim"));
    assert_eq!(
        registry
            .get("alpha2.demo", "aarch64-apple-ios")
            .expect("registered")
            .abi,
        alpha2_plugin_abi::ABI_MAJOR
    );

    assert!(
        registry
            .unregister("alpha2.demo", "aarch64-apple-ios")
            .is_some()
    );
    assert!(!registry.contains("alpha2.demo", "aarch64-apple-ios"));
}

#[test]
fn native_instance_from_table_validates_table_header_and_create() {
    let empty_reader = || {
        resources::ResourceReader::new(resources::ResourceSet::default(), CancelToken::default())
    };
    let mut wrong_abi = static_fixture::table();
    wrong_abi.abi = alpha2_plugin_abi::ABI_MAJOR + 1;
    let err = native::NativeInstance::from_table(wrong_abi, empty_reader(), Vec::new(), None)
        .err()
        .expect("wrong abi");
    assert_eq!(err.code, codes::ABI_UNSUPPORTED);

    let mut short = static_fixture::table();
    short.size = 8;
    let err = native::NativeInstance::from_table(short, empty_reader(), Vec::new(), None)
        .err()
        .expect("short size");
    assert_eq!(err.code, codes::LOAD_FAILED);

    let mut failing = static_fixture::table();
    failing.create = static_fixture::null_create;
    let err = native::NativeInstance::from_table(failing, empty_reader(), Vec::new(), None)
        .err()
        .expect("null create");
    assert_eq!(err.code, codes::LOAD_FAILED);
}

#[test]
fn staticlib_selection_respects_registration_allow_native_and_force_wasm() {
    const ID: &str = "alpha2.test.static.select";
    const IOS: &str = "aarch64-apple-ios";
    let both = parse_manifest(&static_manifest(ID, IOS, true).to_string()).expect("manifest");
    let static_only =
        parse_manifest(&static_manifest(ID, IOS, false).to_string()).expect("manifest");

    assert_eq!(
        select(&both, &native_allowed(), IOS)
            .expect("unregistered falls back to wasm")
            .kind,
        ArtifactKind::Wasm
    );
    assert_eq!(
        select(&static_only, &native_allowed(), IOS)
            .expect_err("unregistered static only")
            .code,
        codes::NO_ARTIFACT
    );

    let _guard = RegisteredStatic::new(ID, IOS, static_fixture::table());
    assert_eq!(
        select(&both, &Policy::default(), IOS)
            .expect("native disallowed picks wasm")
            .kind,
        ArtifactKind::Wasm
    );
    assert_eq!(
        select(&static_only, &Policy::default(), IOS)
            .expect_err("native disallowed refuses static only")
            .code,
        codes::NATIVE_REFUSED
    );
    assert_eq!(
        select(&both, &native_allowed(), IOS)
            .expect("native allowed picks staticlib")
            .kind,
        ArtifactKind::Staticlib
    );
    assert_eq!(
        select(
            &both,
            &Policy {
                force_wasm: true,
                ..native_allowed()
            },
            IOS
        )
        .expect("force wasm picks wasm")
        .kind,
        ArtifactKind::Wasm
    );
    assert_eq!(
        select(
            &static_only,
            &Policy {
                force_wasm: true,
                ..native_allowed()
            },
            IOS
        )
        .expect_err("force wasm without wasm")
        .code,
        codes::NO_ARTIFACT
    );
}

#[test]
fn staticlib_loads_from_registry_checks_descriptor_and_resources_without_fetching_artifact() {
    struct ResourceOnlyFetch {
        dir: PathBuf,
        artifact_url: String,
    }

    impl Fetch for ResourceOnlyFetch {
        fn fetch(&mut self, url: &str, _sha256: &str, _bytes: u64) -> Result<Fetched, PluginError> {
            assert_ne!(
                url, self.artifact_url,
                "staticlib artifact must not be fetched from disk"
            );
            Ok(Fetched {
                path: self.dir.join(url),
            })
        }
    }

    let _guard = RegisteredStatic::new("alpha2.test.static", TARGET, static_fixture::table());
    let dir = scratch("staticlib-load");
    let greeting = dir.join("greeting.txt");
    std::fs::write(&greeting, b"hello static").expect("greeting");

    let mut manifest_json = static_manifest("alpha2.test.static", TARGET, false);
    manifest_json["resources"] = json!([{
        "name": "greeting",
        "url": "greeting.txt",
        "sha256": sha256_hex(b"hello static"),
        "bytes": 12,
    }]);
    let parsed = parse_manifest(&manifest_json.to_string()).expect("manifest");
    let artifact_url = format!("{TARGET}/libalpha2_plugin_static.a");
    let mut fetch = ResourceOnlyFetch {
        dir: dir.clone(),
        artifact_url: artifact_url.clone(),
    };
    let mut plugin = load(
        LoadRequest {
            manifest: &parsed,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut fetch,
        &CancelToken::default(),
    )
    .expect("loads from static registry");
    assert!(!plugin.calls_are_bounded());
    assert_eq!(plugin.made_by().version, "1.0.0");
    assert_eq!(plugin.made_by().artifact_sha256, sha256_hex(b""));

    let sets = run(&mut plugin, &json!({})).expect("runs static plugin");
    let words = sets
        .iter()
        .find(|set| set.id.as_str() == "set-notes")
        .expect("notes");
    assert!(format!("{words:?}").contains("hello static"), "{words:?}");

    let mut bad_resource = manifest_json.clone();
    bad_resource["resources"][0]["sha256"] = json!("0".repeat(64));
    let bad_resource = parse_manifest(&bad_resource.to_string()).expect("manifest");
    let err = load(
        LoadRequest {
            manifest: &bad_resource,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut ResourceOnlyFetch {
            dir: dir.clone(),
            artifact_url: artifact_url.clone(),
        },
        &CancelToken::default(),
    )
    .expect_err("hash mismatch");
    assert_eq!(err.code, codes::HASH_MISMATCH);

    let mut bad_descriptor = manifest_json;
    bad_descriptor["descriptor"]["input"]["max_size"] = json!(320);
    let bad_descriptor = parse_manifest(&bad_descriptor.to_string()).expect("manifest");
    let err = load(
        LoadRequest {
            manifest: &bad_descriptor,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &native_allowed(),
        &mut ResourceOnlyFetch {
            dir: dir.clone(),
            artifact_url,
        },
        &CancelToken::default(),
    )
    .expect_err("descriptor mismatch");
    assert_eq!(err.code, codes::DESCRIPTOR_MISMATCH);

    std::fs::remove_dir_all(&dir).expect("cleanup");
}

struct MediaEmitTransport(Vec<Record>);

impl Transport for MediaEmitTransport {
    fn describe(&mut self) -> Result<String, PluginError> {
        Ok(String::new())
    }
    fn begin(&mut self, _: &[u8]) -> Call {
        Ok(Vec::new())
    }
    fn pass(&mut self, _: u32, _: u32) -> Call {
        Ok(Vec::new())
    }
    fn video(&mut self, _: i64, _: u32, _: u32, _: u32, _: &[u8]) -> Call {
        Ok(Vec::new())
    }
    fn audio(&mut self, _: &AudioInput) -> Call {
        Ok(Vec::new())
    }
    fn end(&mut self) -> Call {
        Ok(std::mem::take(&mut self.0))
    }
    fn supplied(&self) -> Vec<SuppliedFile> {
        Vec::new()
    }
}

#[test]
fn extractor_loader_refuses_processor_manifest_and_media_records() {
    struct NoFetch;
    impl Fetch for NoFetch {
        fn fetch(&mut self, _: &str, _: &str, _: u64) -> Result<Fetched, PluginError> {
            Err(PluginError::new(codes::FETCH_FAILED, "unused"))
        }
    }

    let hash = "0".repeat(64);
    let manifest = parse_manifest(
        &json!({
            "id": "com.example.matte",
            "version": "1.0.0",
            "abi": "alpha2-plugin/1",
            "kind": "processor",
            "artifacts": [
                { "target": "wasm32", "type": "wasm", "url": "p.wasm", "sha256": hash, "bytes": 4 }
            ],
            "descriptor": {
                "id": "com.example.matte",
                "version": 1,
                "input": { "media": "video", "from": ["source"], "format": "rgba8", "max_size": 256 },
                "outputs": [{ "name": "matte", "kind": "video_matte", "format": "luma8" }]
            }
        })
        .to_string(),
    )
    .expect("processor manifest");
    let mut fetch = NoFetch;
    let err = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: &hash,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &Policy::default(),
        &mut fetch,
        &CancelToken::default(),
    )
    .expect_err("processor refused by extractor loader");
    assert_eq!(err.code, codes::LOAD_FAILED);

    let made_by = MadeByPlugin {
        version: "1.0.0".to_owned(),
        artifact_sha256: hash.clone(),
        manifest_sha256: hash,
        supplied: Vec::new(),
    };
    for record in [
        Record::AudioBlock {
            output: 0,
            start_sample: 0,
            frames: 1,
            rate: 48_000,
            channels: 1,
            samples: vec![0.0],
        },
        Record::MaskFrame {
            output: 0,
            time: 0,
            width: 1,
            height: 1,
            format: alpha2_plugin_abi::records::mask_format::LUMA8,
            data: vec![255],
        },
    ] {
        let mut extractor = PluginExtractor(LoadedPlugin {
            descriptor: serde_json::from_value(descriptor_of(1)).expect("descriptor"),
            params: serde_json::Map::new(),
            slots_context: json!({}),
            gpu_policy: GpuPolicy::Off,
            gpu: GpuProbe::unavailable(),
            plugin: made_by.clone(),
            transport: Box::new(MediaEmitTransport(vec![record])),
            native: false,
            isolated: false,
        });
        let mut out = Emitter::default();
        let err = extractor.end(&mut out).expect_err("media record refused");
        assert_eq!(err.code, Some("INVALID_EMIT"));
    }
}

struct CountingFetch {
    root: PathBuf,
    fetched: Vec<String>,
}

impl CountingFetch {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            fetched: Vec::new(),
        }
    }
}

impl Fetch for CountingFetch {
    fn fetch(&mut self, url: &str, _sha256: &str, _bytes: u64) -> Result<Fetched, PluginError> {
        self.fetched.push(url.to_owned());
        Ok(Fetched {
            path: self.root.join(url),
        })
    }
}

fn fixture_manifest_with_kind(plugin: usize, kind: &str, wasm: bool, native: bool) -> Value {
    let built = built();
    let mut artifacts = Vec::new();
    if wasm {
        let mut artifact = entry(&built.wasm[plugin]);
        artifact["target"] = json!("wasm32");
        artifact["type"] = json!("wasm");
        artifacts.push(artifact);
    }
    if native {
        let mut artifact = entry(&built.native[plugin]);
        artifact["target"] = json!(TARGET);
        artifact["type"] = json!("cdylib");
        artifacts.push(artifact);
    }
    let descriptor = descriptor_of(plugin);
    json!({
        "id": descriptor["id"],
        "version": "1.0.0",
        "abi": "alpha2-plugin/1",
        "kind": kind,
        "artifacts": artifacts,
        "descriptor": descriptor,
    })
}

fn lazy_mode_manifest(dir: &Path, wasm: bool, native: bool) -> PluginManifest {
    let mut value = fixture_manifest_with_kind(3, "extractor", wasm, native);
    let mut resources = Vec::new();
    for (file, mode) in [("mode_a.bin", "a"), ("mode_b.bin", "b")] {
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../plugins/fixtures/lazy-mode/resources/{file}"));
        let bytes = std::fs::read(&src).expect("resource");
        let dst = dir.join(file);
        std::fs::write(&dst, &bytes).expect("write resource");
        let url = dst
            .strip_prefix(&built().dir)
            .expect("under built dir")
            .to_string_lossy()
            .replace('\\', "/");
        resources.push(json!({
            "name": file,
            "url": url,
            "sha256": sha256_hex(&bytes),
            "bytes": bytes.len(),
            "lazy": true,
            "when": { "mode": [mode] },
        }));
    }
    value["resources"] = json!(resources);
    parse_manifest(&value.to_string()).expect("lazy-mode manifest")
}

struct TimelineTestSupplier;

impl Supplier for TimelineTestSupplier {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        let Need::TimelineFrame { time, .. } = need else {
            return Err("timeline video only".into());
        };
        Ok(Some(SuppliedFrame {
            pts: *time,
            shown_from: *time,
            width: 32,
            height: 32,
            rgba: vec![200; 32 * 32 * 4],
        }))
    }
    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        let Need::TimelineAudio { frames, .. } = need else {
            return Err("timeline audio only".into());
        };
        let n = *frames as usize;
        let mut samples = vec![0.8_f32; n];
        samples.extend(std::iter::repeat_n(-0.4_f32, n));
        Ok(SuppliedAudio {
            speakers: SpeakerLayout::STEREO,
            samples,
        })
    }
}

#[derive(Default)]
struct CollectMediaSink {
    audio: Vec<f32>,
    masks: Vec<(MediaTime, u32, u32, Vec<u8>)>,
}

impl alpha2_engine::process::MediaSink for CollectMediaSink {
    fn audio_block(
        &mut self,
        _output: &str,
        _start_sample: i64,
        _frames: u32,
        _rate: u32,
        _speakers: &SpeakerLayout,
        samples: &[f32],
    ) -> Result<(), String> {
        self.audio.extend_from_slice(samples);
        Ok(())
    }

    fn mask_frame(
        &mut self,
        _output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        _format: alpha2_engine::extract::MaskFormat,
        data: &[u8],
    ) -> Result<(), String> {
        self.masks.push((time, width, height, data.to_vec()));
        Ok(())
    }
}

fn minimal_timeline_project() -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1,
            "id": "p",
            "name": "P",
            "settings": {
                "width": 64,
                "height": 64,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48_000
            },
            "sources": [],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project")
}

fn check_lazy_mode_case(
    label: &str,
    manifest: &PluginManifest,
    project: &Project,
    policy: &Policy,
    (params_json, expected_file, forbidden_file, expected_text): (&Value, &str, &str, &str),
) {
    let params = params_json.as_object().cloned().expect("object");
    let mut fetch = CountingFetch::new(built().dir.clone());
    let mut plugin = load(
        LoadRequest {
            manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params,
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut fetch,
        &CancelToken::default(),
    )
    .unwrap_or_else(|error| panic!("{label} load failed: {error}"));
    assert!(
        fetch.fetched.iter().any(|url| url.ends_with(expected_file)),
        "{label}: expected fetch of {expected_file}, got {:?}",
        fetch.fetched
    );
    assert!(
        !fetch
            .fetched
            .iter()
            .any(|url| url.ends_with(forbidden_file)),
        "{label}: must not fetch {forbidden_file}, got {:?}",
        fetch.fetched
    );
    let request: ExtractRequest = serde_json::from_value(json!({
        "extractor": "alpha2.test.lazy_mode",
        "version": 1,
        "params": params_json,
        "input": { "from": "timeline", "range": { "start": 0, "end": 4000 } },
        "outputs": { "selected": "out" }
    }))
    .expect("request");
    let session = ExtractSession::new(project, &manifest.descriptor, request).expect("s");
    let sets = drive(session, &mut plugin, &mut TimelineTestSupplier).expect("drive");
    let alpha2_model::DataValues::Words(words) = &sets[0].values else {
        panic!("expected words");
    };
    assert_eq!(words.len(), 1, "{label}");
    assert_eq!(words[0].text, expected_text, "{label}");
}

#[test]
fn lazy_mode_fetches_only_matched_resource_and_hides_unmatched() {
    let dir = scratch("lazy-mode");
    let manifest = lazy_mode_manifest(&dir, true, true);
    let project = minimal_timeline_project();
    let cases = [
        (
            json!({}),
            "mode_a.bin",
            "mode_b.bin",
            "a:lazy-mode-payload-a",
        ),
        (
            json!({ "mode": "a" }),
            "mode_a.bin",
            "mode_b.bin",
            "a:lazy-mode-payload-a",
        ),
        (
            json!({ "mode": "b" }),
            "mode_b.bin",
            "mode_a.bin",
            "b:lazy-mode-payload-b",
        ),
    ];
    for (label, policy) in [
        ("wasm", Policy::default()),
        ("native", native_allowed()),
        ("isolated", super::process_tests::isolated()),
    ] {
        for (params_json, expected_file, forbidden_file, expected_text) in &cases {
            check_lazy_mode_case(
                label,
                &manifest,
                &project,
                &policy,
                (params_json, expected_file, forbidden_file, expected_text),
            );
        }
        let unmatched_params = json!({ "mode": "none" })
            .as_object()
            .cloned()
            .expect("object");
        let mut fetch = CountingFetch::new(built().dir.clone());
        let _plugin = load(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: &unmatched_params,
                supplied: &BTreeMap::new(),
            },
            &policy,
            &mut fetch,
            &CancelToken::default(),
        )
        .expect("loads without fetching unmatched lazy resources");
        assert!(
            !fetch
                .fetched
                .iter()
                .any(|url| url.ends_with("mode_a.bin") || url.ends_with("mode_b.bin")),
            "{label}: expected 0 lazy fetches for unmatched mode, got {:?}",
            fetch.fetched
        );
    }
}

fn check_audio_gain_runtime(
    label: &str,
    manifest: &PluginManifest,
    project: &Project,
    policy: &Policy,
) {
    use alpha2_engine::process::{
        OutputSummary, ProcessRequest, ProcessSession, drive as drive_processor,
    };
    use std::collections::BTreeSet;

    let gain_params = json!({ "gain": 0.25 }).as_object().cloned().expect("obj");
    let mut audio_proc = load_processor(
        LoadRequest {
            manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &gain_params,
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut Local,
        &CancelToken::default(),
    )
    .unwrap_or_else(|error| panic!("{label} audio-gain load: {error}"));
    let audio_req = ProcessRequest {
        processor: "alpha2.test.audio_gain".into(),
        version: 1,
        params: gain_params,
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4800 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["audio".to_owned()]),
    };
    let audio_session =
        ProcessSession::new(project, &manifest.descriptor, audio_req).expect("session");
    let mut audio_sink = CollectMediaSink::default();
    let audio_summary = drive_processor(
        audio_session,
        &mut audio_proc,
        &mut TimelineTestSupplier,
        &mut audio_sink,
    )
    .unwrap_or_else(|error| panic!("{label} audio-gain drive: {error}"));
    assert_eq!(
        audio_summary.get("audio"),
        Some(&OutputSummary::Audio {
            sample_rate: 48_000,
            channels: 2,
            frames: 1920,
            range_start_sample: 0,
        }),
        "{label}"
    );
    assert_eq!(audio_sink.audio.len(), 1920 * 2, "{label}");
    assert!((audio_sink.audio[0] - 0.2).abs() < 1e-6, "{label}");
}

fn check_matte_box_runtime(
    label: &str,
    manifest: &PluginManifest,
    project: &Project,
    policy: &Policy,
) {
    use alpha2_engine::process::{
        OutputSummary, ProcessRequest, ProcessSession, drive as drive_processor,
    };
    use std::collections::BTreeSet;

    let mut matte_proc = load_processor(
        LoadRequest {
            manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        policy,
        &mut Local,
        &CancelToken::default(),
    )
    .unwrap_or_else(|error| panic!("{label} matte-box load: {error}"));
    let matte_req = ProcessRequest {
        processor: "alpha2.test.matte_box".into(),
        version: 1,
        params: serde_json::Map::new(),
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 8000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let matte_session =
        ProcessSession::new(project, &manifest.descriptor, matte_req).expect("session");
    let mut matte_sink = CollectMediaSink::default();
    let matte_summary = drive_processor(
        matte_session,
        &mut matte_proc,
        &mut TimelineTestSupplier,
        &mut matte_sink,
    )
    .unwrap_or_else(|error| panic!("{label} matte-box drive: {error}"));
    assert_eq!(
        matte_summary.get("matte"),
        Some(&OutputSummary::VideoMatte {
            width: 256,
            height: 256,
            frames: 2,
        }),
        "{label}"
    );
    assert_eq!(matte_sink.masks.len(), 2, "{label}");
    for (_, w, h, data) in &matte_sink.masks {
        assert_eq!((*w, *h), (256, 256), "{label}");
        assert_eq!(data[16 * 256 + 16], 0, "{label}");
        assert_eq!(data[112 * 256 + 128], 255, "{label}");
        assert_eq!(data[176 * 256 + 128], 128, "{label}");
    }
}

#[test]
fn processors_run_across_wasm_in_process_and_isolated_worker() {
    let project = minimal_timeline_project();
    let audio_manifest =
        parse_manifest(&fixture_manifest_with_kind(4, "processor", true, true).to_string())
            .expect("audio-gain manifest");
    let matte_manifest =
        parse_manifest(&fixture_manifest_with_kind(5, "processor", true, true).to_string())
            .expect("matte-box manifest");
    let extractor_manifest =
        parse_manifest(&manifest(0, true, false).to_string()).expect("digest manifest");

    let wrong_kind_err = load(
        LoadRequest {
            manifest: &audio_manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &Policy::default(),
        &mut Local,
        &CancelToken::default(),
    )
    .expect_err("load must reject processor");
    assert_eq!(wrong_kind_err.code, codes::LOAD_FAILED);

    let wrong_proc_err = load_processor(
        LoadRequest {
            manifest: &extractor_manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &Policy::default(),
        &mut Local,
        &CancelToken::default(),
    )
    .expect_err("load_processor must reject extractor");
    assert_eq!(wrong_proc_err.code, codes::LOAD_FAILED);

    for (label, policy) in [
        ("wasm", Policy::default()),
        ("native", native_allowed()),
        ("isolated", super::process_tests::isolated()),
    ] {
        check_audio_gain_runtime(label, &audio_manifest, &project, &policy);
        check_matte_box_runtime(label, &matte_manifest, &project, &policy);
    }
}

#[test]
fn wasm_mask_flood_stops_at_call_byte_budget_and_wrong_kind_fails_at_once() {
    use alpha2_engine::process::{
        ProcessDriveError, ProcessRequest, ProcessSession, drive as drive_processor,
    };
    use std::collections::BTreeSet;

    let policy = Policy {
        call_deadline: Duration::from_secs(60),
        ..Policy::default()
    };

    let wrong_params = json!({ "flood": { "calls": 1, "kind": "mask" } });
    let mut scripted = loaded(&manifest(1, true, false), &wrong_params, &policy).expect("scripted");
    let Err(alpha2_engine::extract::DriveError::Extractor(error)) =
        run(&mut scripted, &wrong_params)
    else {
        panic!("mask to data output must be refused");
    };
    assert_eq!(error.code, Some("INVALID_EMIT"), "{}", error.message);
    assert!(
        error.message.contains("incompatible record"),
        "{}",
        error.message
    );

    let project = minimal_timeline_project();
    let matte_manifest =
        parse_manifest(&fixture_manifest_with_kind(5, "processor", true, false).to_string())
            .expect("matte-box manifest");
    let flood_params = json!({
        "width": 2048,
        "height": 2048,
        "flood_calls": 100
    })
    .as_object()
    .cloned()
    .expect("obj");
    let mut proc = load_processor(
        LoadRequest {
            manifest: &matte_manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &flood_params,
            supplied: &BTreeMap::new(),
        },
        &policy,
        &mut Local,
        &CancelToken::default(),
    )
    .expect("matte-box loads");
    let req = ProcessRequest {
        processor: "alpha2.test.matte_box".into(),
        version: 1,
        params: flood_params,
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let session = ProcessSession::new(&project, &matte_manifest.descriptor, req).expect("session");
    let mut sink = CollectMediaSink::default();
    let Err(ProcessDriveError::Processor(error)) =
        drive_processor(session, &mut proc, &mut TimelineTestSupplier, &mut sink)
    else {
        panic!("mask flood past call budget must fail");
    };
    assert_eq!(error.code, Some("INVALID_EMIT"), "{}", error.message);
    assert!(
        error.message.contains("bytes in one call"),
        "{}",
        error.message
    );
    assert_eq!(sink.masks.len(), 0);
}

#[test]
fn max_size_mask_frame_passes_through_isolated_native_worker() {
    use alpha2_engine::process::{
        OutputSummary, ProcessRequest, ProcessSession, drive as drive_processor,
    };
    use std::collections::BTreeSet;

    let project = minimal_timeline_project();
    let matte_manifest =
        parse_manifest(&fixture_manifest_with_kind(5, "processor", false, true).to_string())
            .expect("matte-box manifest");
    let params = json!({ "width": 2048, "height": 2048 })
        .as_object()
        .cloned()
        .expect("obj");
    let mut proc = load_processor(
        LoadRequest {
            manifest: &matte_manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &params,
            supplied: &BTreeMap::new(),
        },
        &super::process_tests::isolated(),
        &mut Local,
        &CancelToken::default(),
    )
    .expect("matte-box loads in worker");
    let req = ProcessRequest {
        processor: "alpha2.test.matte_box".into(),
        version: 1,
        params,
        input: serde_json::from_value(json!({
            "from": "timeline",
            "range": { "start": 0, "end": 4000 }
        }))
        .expect("input"),
        outputs: BTreeSet::from(["matte".to_owned()]),
    };
    let session = ProcessSession::new(&project, &matte_manifest.descriptor, req).expect("session");
    let mut sink = CollectMediaSink::default();
    let summary =
        drive_processor(session, &mut proc, &mut TimelineTestSupplier, &mut sink).expect("drive");
    assert_eq!(
        summary.get("matte"),
        Some(&OutputSummary::VideoMatte {
            width: 2048,
            height: 2048,
            frames: 1,
        })
    );
    assert_eq!(sink.masks.len(), 1);
    assert_eq!(sink.masks[0].3.len(), DEFAULT_MAX_MASK_PIXELS);
}

#[test]
fn gpu_environment_resolves_hints_for_all_policies() {
    let unavailable = GpuEnvironment::unavailable();
    assert_eq!(unavailable, GpuEnvironment::default());
    assert_eq!(
        GpuEnvironment::from_parts(false, AdapterClass::Discrete, GpuBackend::Vulkan),
        unavailable
    );
    for policy in [GpuPolicy::Auto, GpuPolicy::Off, GpuPolicy::Force] {
        assert_eq!(unavailable.hints(policy), GpuHints::disabled());
    }

    let discrete = GpuEnvironment::from_parts(true, AdapterClass::Discrete, GpuBackend::Vulkan);
    assert_eq!(
        discrete.hints(GpuPolicy::Auto),
        GpuHints {
            allowed: true,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }
    );
    assert_eq!(discrete.hints(GpuPolicy::Off), GpuHints::disabled());
    assert_eq!(
        discrete.hints(GpuPolicy::Force),
        GpuHints {
            allowed: true,
            preference: GpuPreference::Gpu,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }
    );
}

#[test]
fn wasm_plugin_always_receives_disabled_gpu_hints() {
    struct CaptureBegin(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

    impl Transport for CaptureBegin {
        fn describe(&mut self) -> Result<String, PluginError> {
            Ok(String::new())
        }
        fn begin(&mut self, context: &[u8]) -> Call {
            self.0.lock().expect("lock").push(context.to_vec());
            Ok(Vec::new())
        }
        fn pass(&mut self, _: u32, _: u32) -> Call {
            Ok(Vec::new())
        }
        fn video(&mut self, _: i64, _: u32, _: u32, _: u32, _: &[u8]) -> Call {
            Ok(Vec::new())
        }
        fn audio(&mut self, _: &AudioInput) -> Call {
            Ok(Vec::new())
        }
        fn end(&mut self) -> Call {
            Ok(Vec::new())
        }
        fn supplied(&self) -> Vec<SuppliedFile> {
            Vec::new()
        }
    }

    let probe_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let probe_calls_clone = std::sync::Arc::clone(&probe_calls);
    let policy = Policy {
        gpu: GpuProbe::lazy(move || {
            probe_calls_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            GpuEnvironment::from_parts(true, AdapterClass::Discrete, GpuBackend::Vulkan)
        }),
        gpu_policy: GpuPolicy::Force,
        ..Policy::default()
    };
    let mut plugin = loaded(&manifest(0, true, false), &json!({}), &policy).expect("loads wasm");
    assert_eq!(probe_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    plugin.0.transport = Box::new(CaptureBegin(std::sync::Arc::clone(&captured)));

    let mut ctx = RunContext {
        params: serde_json::Map::new(),
        range: alpha2_time::TimeRange::new(MediaTime(0), MediaTime(4_000)).expect("range"),
        passes: vec![alpha2_engine::extract::Pass {
            start: MediaTime(0),
            direction: Direction::Forward,
        }],
        from: alpha2_engine::extract::InputFrom::Source,
        video: Some((64, VideoFormat::Rgba8)),
        audio: None,
        frame_rate: None,
        gpu: None,
    };
    plugin.begin(&ctx).expect("begin with default context");

    ctx.gpu = Some(GpuHints {
        allowed: true,
        preference: GpuPreference::Gpu,
        adapter_class: AdapterClass::Discrete,
        backend: GpuBackend::Vulkan,
    });
    plugin.begin(&ctx).expect("begin with explicit context gpu");

    let recorded = captured.lock().expect("lock");
    assert_eq!(recorded.len(), 2);
    for raw in recorded.iter() {
        let parsed: Value = serde_json::from_slice(raw).expect("begin json");
        let received: GpuHints = serde_json::from_value(parsed["gpu"].clone()).expect("gpu field");
        assert_eq!(parsed["isolated"], json!(false));
        assert_eq!(received, GpuHints::disabled());
    }
    assert_eq!(probe_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[expect(unsafe_code, reason = "C-ABI static test fixture capturing begin JSON")]
mod gpu_capture_fixture {
    use std::ffi::c_void;
    use std::mem::size_of;

    use alpha2_plugin_abi::records::{Record, encode};
    use alpha2_plugin_abi::{ABI_MAJOR, HostV1, PluginV1, status};

    pub(super) const DESCRIPTOR: &str = r#"{
        "id": "alpha2.test.gpu_capture",
        "version": 1,
        "input": { "media": "video", "from": ["source"], "format": "rgba8", "max_size": 960 },
        "params_schema": { "type": "object" },
        "outputs": [
            { "name": "gpu", "kind": "words" }
        ]
    }"#;

    struct Instance {
        host: HostV1,
        begin_json: Option<String>,
    }

    unsafe extern "C" fn describe(len: *mut usize) -> *const u8 {
        if !len.is_null() {
            // SAFETY: caller passes a writable length pointer.
            unsafe { len.write(DESCRIPTOR.len()) };
        }
        DESCRIPTOR.as_ptr()
    }

    unsafe extern "C" fn create(host: *const HostV1) -> *mut c_void {
        if host.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: host passes a valid `HostV1` table that outlives this instance.
        let host = unsafe { *host };
        Box::into_raw(Box::new(Instance {
            host,
            begin_json: None,
        }))
        .cast()
    }

    unsafe extern "C" fn destroy(instance: *mut c_void) {
        if !instance.is_null() {
            // SAFETY: `instance` came from `create` and is destroyed once.
            unsafe { drop(Box::from_raw(instance.cast::<Instance>())) };
        }
    }

    unsafe extern "C" fn begin(instance: *mut c_void, context: *const u8, len: usize) -> i32 {
        // SAFETY: `instance` is a live `Instance` created by `create`.
        let state = unsafe { &mut *instance.cast::<Instance>() };
        if !context.is_null() && len > 0 {
            // SAFETY: host passes valid `context` bytes borrowed for the call.
            let bytes = unsafe { std::slice::from_raw_parts(context, len) };
            let parsed: serde_json::Value =
                serde_json::from_slice(bytes).unwrap_or(serde_json::Value::Null);
            state.begin_json = Some(parsed["gpu"].to_string());
        }
        status::OK
    }

    unsafe extern "C" fn pass(_: *mut c_void, _: u32, _: u32) -> i32 {
        status::OK
    }

    unsafe extern "C" fn video(
        _: *mut c_void,
        _: i64,
        _: u32,
        _: u32,
        _: u32,
        _: *const u8,
        _: usize,
    ) -> i32 {
        status::OK
    }

    unsafe extern "C" fn audio(
        _: *mut c_void,
        _: i64,
        _: i64,
        _: u32,
        _: u32,
        _: u32,
        _: *const f32,
        _: usize,
    ) -> i32 {
        status::OK
    }

    unsafe extern "C" fn end(instance: *mut c_void) -> i32 {
        // SAFETY: `instance` is a live `Instance` created by `create`.
        let state = unsafe { &mut *instance.cast::<Instance>() };
        let Some(text) = state.begin_json.take() else {
            return status::OK;
        };
        let mut batch = Vec::new();
        encode(
            &Record::Word {
                output: 0,
                start: 0,
                end: 4_000,
                text,
                speaker: None,
            },
            &mut batch,
        );
        // SAFETY: `state.host` is valid until `destroy` and `batch` is borrowed for the call.
        unsafe { (state.host.emit)(state.host.context, batch.as_ptr(), batch.len()) }
    }

    pub(super) fn table() -> PluginV1 {
        PluginV1 {
            abi: ABI_MAJOR,
            size: u32::try_from(size_of::<PluginV1>()).expect("PluginV1 fits u32"),
            describe,
            create,
            destroy,
            begin,
            pass,
            video,
            audio,
            end,
        }
    }
}

#[test]
fn in_process_native_plugin_receives_resolved_gpu_hints() {
    let id = "alpha2.test.gpu_capture";
    let _guard = RegisteredStatic::new(id, TARGET, gpu_capture_fixture::table());
    let descriptor: Value = serde_json::from_str(gpu_capture_fixture::DESCRIPTOR).expect("json");
    let manifest_json = json!({
        "id": id,
        "version": "1.0.0",
        "abi": "alpha2-plugin/1",
        "kind": "extractor",
        "artifacts": [{
            "target": TARGET,
            "type": "staticlib",
            "url": "libgpu_capture.a",
            "sha256": MANIFEST_SHA256,
            "bytes": 0,
        }],
        "descriptor": descriptor,
    });
    let apple = GpuEnvironment::from_parts(true, AdapterClass::AppleUnified, GpuBackend::Metal);
    let unavailable = GpuEnvironment::unavailable();

    for (env, gpu_policy) in [
        (apple, GpuPolicy::Auto),
        (apple, GpuPolicy::Off),
        (apple, GpuPolicy::Force),
        (unavailable, GpuPolicy::Force),
    ] {
        let policy = Policy {
            gpu: env.into(),
            gpu_policy,
            ..native_allowed()
        };
        let mut plugin = loaded(&manifest_json, &json!({}), &policy).expect("loads static");
        let sets = run(&mut plugin, &json!({})).expect("runs static");
        let alpha2_model::DataValues::Words(words) = &sets[0].values else {
            panic!("expected words");
        };
        assert_eq!(words.len(), 1);
        let received: GpuHints = serde_json::from_str(&words[0].text).expect("gpu hints");
        assert_eq!(received, env.hints(gpu_policy));
    }
}

#[test]
fn lazy_gpu_probe_runs_only_for_native_begin_when_policy_enables_gpu() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let make_counting_probe = || {
        let count = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&count);
        let probe = GpuProbe::lazy(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            GpuEnvironment::from_parts(true, AdapterClass::Discrete, GpuBackend::Vulkan)
        });
        (count, probe)
    };

    let (wasm_count, wasm_probe) = make_counting_probe();
    let wasm_under_native = Policy {
        gpu: wasm_probe,
        gpu_policy: GpuPolicy::Auto,
        ..native_allowed()
    };
    let mut wasm_plugin =
        loaded(&manifest(0, true, false), &json!({}), &wasm_under_native).expect("loads wasm");
    run(&mut wasm_plugin, &json!({})).expect("runs wasm");
    assert_eq!(wasm_count.load(Ordering::SeqCst), 0);

    let (off_count, off_probe) = make_counting_probe();
    let native_off = Policy {
        gpu: off_probe,
        gpu_policy: GpuPolicy::Off,
        ..native_allowed()
    };
    let mut off_plugin =
        loaded(&manifest(0, false, true), &json!({}), &native_off).expect("loads native");
    run(&mut off_plugin, &json!({})).expect("runs native with gpu off");
    assert_eq!(off_count.load(Ordering::SeqCst), 0);

    let (auto_count, auto_probe) = make_counting_probe();
    let native_auto = Policy {
        gpu: auto_probe,
        gpu_policy: GpuPolicy::Auto,
        ..native_allowed()
    };
    let mut auto_plugin =
        loaded(&manifest(0, false, true), &json!({}), &native_auto).expect("loads native");
    assert_eq!(auto_count.load(Ordering::SeqCst), 0);
    run(&mut auto_plugin, &json!({})).expect("runs native with auto");
    assert_eq!(auto_count.load(Ordering::SeqCst), 1);

    let mut second_plugin =
        loaded(&manifest(0, false, true), &json!({}), &native_auto).expect("loads second native");
    run(&mut second_plugin, &json!({})).expect("runs second native with cached probe");
    assert_eq!(auto_count.load(Ordering::SeqCst), 1);
}

#[test]
fn warm_worker_reuses_processor_worker_across_runs() {
    use alpha2_engine::process::{ProcessRequest, ProcessSession, drive as drive_processor};
    use std::collections::BTreeSet;

    let project = minimal_timeline_project();
    let audio_manifest =
        parse_manifest(&fixture_manifest_with_kind(4, "processor", false, true).to_string())
            .expect("audio-gain manifest");
    let pool = WorkerPool::new();
    let policy = Policy {
        warm_workers: true,
        worker_pool: Some(pool.clone()),
        ..super::process_tests::isolated()
    };

    let run_once = |gain: f64| {
        let params = json!({ "gain": gain }).as_object().cloned().expect("obj");
        let mut proc_plugin = load_processor(
            LoadRequest {
                manifest: &audio_manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: &params,
                supplied: &BTreeMap::new(),
            },
            &policy,
            &mut Local,
            &CancelToken::default(),
        )
        .expect("load processor");
        let pid = proc_plugin.worker_pid().expect("worker pid");
        let req = ProcessRequest {
            processor: "alpha2.test.audio_gain".into(),
            version: 1,
            params,
            input: serde_json::from_value(json!({
                "from": "timeline",
                "range": { "start": 0, "end": 4800 }
            }))
            .expect("input"),
            outputs: BTreeSet::from(["audio".to_owned()]),
        };
        let session =
            ProcessSession::new(&project, &audio_manifest.descriptor, req).expect("session");
        let mut sink = CollectMediaSink::default();
        drive_processor(
            session,
            &mut proc_plugin,
            &mut TimelineTestSupplier,
            &mut sink,
        )
        .expect("drive");
        drop(proc_plugin);
        (pid, sink.audio[0])
    };

    let (pid1, sample1) = run_once(0.25);
    assert_eq!(pool.idle_count(), 1);
    assert!((sample1 - 0.2).abs() < 1e-6);

    let (pid2, sample2) = run_once(0.5);
    assert_eq!(pid2, pid1);
    assert_eq!(pool.idle_count(), 1);
    assert!((sample2 - 0.4).abs() < 1e-6);

    pool.shutdown();
    assert_eq!(pool.idle_count(), 0);
}

struct TwelveChannelSource;

impl Supplier for TwelveChannelSource {
    fn frame(&mut self, _need: &Need) -> Result<Option<SuppliedFrame>, String> {
        Err("source audio only".into())
    }
    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        let Need::SourceAudio { frames, .. } = need else {
            return Err("source audio only".into());
        };
        Ok(SuppliedAudio {
            speakers: SpeakerLayout::default_for(12).expect("a layout"),
            samples: vec![0.5; 12 * *frames as usize],
        })
    }
}

#[test]
fn source_channel_processor_runs_over_a_twelve_channel_source() {
    use alpha2_engine::process::{
        OutputSummary, ProcessRequest, ProcessSession, drive as drive_processor,
    };
    use std::collections::BTreeSet;

    let project = Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 64, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.wav" }],
            "timeline": { "tracks": [] }
        })
        .to_string(),
    )
    .expect("project");
    let manifest =
        parse_manifest(&fixture_manifest_with_kind(4, "processor", true, true).to_string())
            .expect("audio-gain manifest");
    let mut failures = Vec::new();
    for (label, policy) in [
        ("wasm", Policy::default()),
        ("native", native_allowed()),
        ("isolated", super::process_tests::isolated()),
    ] {
        let params = json!({ "gain": 0.5 }).as_object().cloned().expect("obj");
        let mut processor = load_processor(
            LoadRequest {
                manifest: &manifest,
                manifest_sha256: MANIFEST_SHA256,
                params: &params,
                supplied: &BTreeMap::new(),
            },
            &policy,
            &mut Local,
            &CancelToken::default(),
        )
        .unwrap_or_else(|error| panic!("{label} load: {error}"));
        let request = ProcessRequest {
            processor: "alpha2.test.audio_gain".into(),
            version: 1,
            params,
            input: serde_json::from_value(json!({
                "from": "source",
                "source_id": "a",
                "range": { "start": 0, "end": 4800 }
            }))
            .expect("input"),
            outputs: BTreeSet::from(["audio".to_owned()]),
        };
        let session =
            ProcessSession::new(&project, &manifest.descriptor, request).expect("session");
        let mut sink = CollectMediaSink::default();
        match drive_processor(session, &mut processor, &mut TwelveChannelSource, &mut sink) {
            Ok(summary) => {
                assert_eq!(
                    summary.get("audio"),
                    Some(&OutputSummary::Audio {
                        sample_rate: 48_000,
                        channels: 12,
                        frames: 1920,
                        range_start_sample: 0,
                    }),
                    "{label}"
                );
                assert_eq!(sink.audio.len(), 1920 * 12, "{label}");
            }
            Err(error) => failures.push(format!("{label}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
