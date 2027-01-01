use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use super::requests::{SERVE_CHILD, ServeChild};
use super::*;
use alpha2_host_plugins::{TARGET, sha256_hex};
use alpha2_test_support::plugins::Prepacked;

const VIDEO: &str = "h264-bt709-copy.mp4";

/// Builds the fixture plugins for wasm32 and this target once; returns their target directory.
fn built() -> &'static Path {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT.get_or_init(|| {
        let plugins = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let target_dir = plugins.join("target").join("host-fixtures");
        for target in ["wasm32-unknown-unknown", TARGET] {
            let status = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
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
        target_dir
    })
}

#[test]
#[ignore = "the plugin worker a test host starts for a native plugin"]
fn plugin_worker_child() {
    if std::env::var_os(crate::plugin_policy::TEST_WORKER_ENV).is_some() {
        alpha2_host_plugins::worker::main();
    }
}

fn native_file(name: &str) -> String {
    if TARGET.contains("windows") {
        format!("{name}.dll")
    } else if TARGET.contains("apple") {
        format!("lib{name}.dylib")
    } else {
        format!("lib{name}.so")
    }
}

fn fixture_files(name: &str) -> (PathBuf, PathBuf) {
    Prepacked::with_native(&format!("fixtures/{name}"))
        .and_then(|pack| {
            Some((
                pack.artifact("wasm", None)?,
                pack.artifact("cdylib", Some(TARGET))?,
            ))
        })
        .unwrap_or_else(|| {
            let target_dir = built();
            let library = format!("alpha2_plugin_fixture_{}", name.replace('-', "_"));
            (
                target_dir.join(format!("wasm32-unknown-unknown/release/{library}.wasm")),
                target_dir
                    .join(TARGET)
                    .join("release")
                    .join(native_file(&library)),
            )
        })
}

/// Writes fixture `name` into `dir` as a plugin directory with relative URLs, offering wasm,
/// native or both, and returns the manifest's path and SHA-256.
fn plugin_dir(dir: &Path, name: &str, wasm: bool, native: bool) -> (PathBuf, String) {
    plugin_dir_with_kind(dir, name, "extractor", wasm, native)
}

fn plugin_dir_with_kind(
    dir: &Path,
    name: &str,
    kind: &str,
    wasm: bool,
    native: bool,
) -> (PathBuf, String) {
    let (wasm_path, native_path) = fixture_files(name);
    let library = format!("alpha2_plugin_fixture_{}", name.replace('-', "_"));
    let mut artifacts = Vec::new();
    let mut place = |from: PathBuf, url: String, target: &str, kind: &str| {
        let bytes =
            std::fs::read(&from).unwrap_or_else(|error| panic!("{}: {error}", from.display()));
        let to = dir.join(&url);
        std::fs::create_dir_all(to.parent().expect("parent")).expect("dir");
        std::fs::write(&to, &bytes).expect("copy");
        artifacts.push(json!({ "target": target, "type": kind, "url": url,
                               "sha256": sha256_hex(&bytes), "bytes": bytes.len() }));
    };
    if wasm {
        place(wasm_path, format!("{library}.wasm"), "wasm32", "wasm");
    }
    if native {
        let file = native_path
            .file_name()
            .expect("file name")
            .to_string_lossy();
        place(
            native_path.clone(),
            format!("{TARGET}/{file}"),
            TARGET,
            "cdylib",
        );
    }
    let descriptor: Value = serde_json::from_slice(
        &std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../plugins/fixtures/{name}/descriptor.json")),
        )
        .expect("descriptor"),
    )
    .expect("json");
    let mut manifest = json!({ "id": descriptor["id"], "version": "0.1.0", "abi": "alpha2-plugin/1",
                               "kind": kind, "artifacts": artifacts, "descriptor": descriptor });
    let slots = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../plugins/fixtures/{name}/resources.json"));
    if let Ok(slots) = std::fs::read(slots) {
        manifest["resources"] = serde_json::from_slice(&slots).expect("resources");
    }
    let text = serde_json::to_string_pretty(&manifest).expect("json");
    let path = dir.join("manifest.json");
    std::fs::write(&path, &text).expect("manifest");
    (path, sha256_hex(text.as_bytes()))
}

fn project() -> Value {
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": { "width": 320, "height": 180, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
        "sources": [{ "id": "v", "kind": "video", "locator": "v.mp4" }],
        "timeline": { "tracks": [] }
    })
}

fn extract(
    id: &str,
    extractor: &str,
    manifest: &Path,
    sha256: &str,
    plugin: &Value,
    params: &Value,
) -> String {
    let outputs = if extractor == "alpha2.test.digest" {
        json!({ "digest": "digest" })
    } else if extractor == "alpha2.test.supplied" {
        json!({ "files": "files" })
    } else {
        json!({ "track": "track", "levels": "levels", "correction": "correction", "words": "words", "quiet": "quiet" })
    };
    let mut plugin = plugin.clone();
    plugin["manifest"] = json!(manifest);
    plugin["sha256"] = json!(sha256);
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "extract",
        "project": project(),
        "assets": { "v": corpus(VIDEO) },
        "plugin": plugin,
        "request": {
            "extractor": extractor, "version": 1, "params": params,
            "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": 40_000 }, "size": 96 },
            "outputs": outputs
        }
    })
    .to_string()
}

fn answer(serving: &ServeChild, id: &str) -> Value {
    loop {
        let message = serving.message(Duration::from_secs(120));
        if message["requestId"] == id && message.get("ok").is_some() {
            return message;
        }
    }
}

#[test]
fn a_wasm_plugin_records_the_bytes_the_rust_reader_pins() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-digest");
    let (manifest, sha256) = plugin_dir(&dir, "digest", true, true);
    let pinned: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden/extract-recipe.json"),
        )
        .expect("recipe"),
    )
    .expect("json");
    let slack = pinned[VIDEO]["slack"].as_i64().expect("slack");
    let shown = pinned[VIDEO]["frames"]
        .as_array()
        .expect("frames")
        .iter()
        .map(|frame| {
            let time = frame[0].as_i64().expect("time");
            json!([(time - slack).max(0), frame[1]])
        })
        .collect::<Vec<_>>();
    let serve_args = format!("--plugins native --plugin-root {}", dir.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    for (id, plugin) in [
        ("wasm", json!({})),
        ("native", json!({ "allow_native": true })),
    ] {
        serving.write(&extract(
            id,
            "alpha2.test.digest",
            &manifest,
            &sha256,
            &plugin,
            &json!({}),
        ));
        let response = answer(&serving, id);
        assert_eq!(response["ok"], true, "{response}");
        let set = &response["result"]["dataSets"][0];
        let found = set["times"]
            .as_array()
            .expect("times")
            .iter()
            .enumerate()
            .map(|(index, time)| {
                // Each half is a 16-bit value over 65536, exact in f32.
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let half = |at: usize| {
                    (set["values"][at].as_f64().expect("value") * 65_536.0).round() as u64
                };
                json!([
                    time,
                    format!("{:08x}", half(index * 2) << 16 | half(index * 2 + 1))
                ])
            })
            .collect::<Vec<_>>();
        assert_eq!(found, shown, "{id}");
        assert_eq!(set["made_by"]["plugin"]["version"], "0.1.0", "{id}");
        assert!(set["made_from"].is_object(), "{id}");
    }
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn plugins_the_policy_or_the_pins_refuse_end_with_their_codes() {
    let _gpu = gpu_test_lock();
    let native_only = scratch_directory("plugin-native-only");
    let (native_manifest, native_sha) = plugin_dir(&native_only, "digest", false, true);
    let both = scratch_directory("plugin-both");
    let (manifest, sha256) = plugin_dir(&both, "digest", true, true);
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[("ALPHA2_TEST_SERVE_ARGS", "--plugin-root any")],
    );
    let cases = [
        (
            "refused",
            extract(
                "refused",
                "alpha2.test.digest",
                &native_manifest,
                &native_sha,
                &json!({}),
                &json!({}),
            ),
            "PLUGIN_NATIVE_REFUSED",
        ),
        (
            "forced",
            extract(
                "forced",
                "alpha2.test.digest",
                &native_manifest,
                &native_sha,
                &json!({ "allow_native": true, "force_wasm": true }),
                &json!({}),
            ),
            "PLUGIN_NO_ARTIFACT",
        ),
        (
            "pinned",
            extract(
                "pinned",
                "alpha2.test.digest",
                &manifest,
                &"0".repeat(64),
                &json!({}),
                &json!({}),
            ),
            "PLUGIN_HASH_MISMATCH",
        ),
        (
            "missing",
            extract(
                "missing",
                "alpha2.test.digest",
                &both.join("none.json"),
                &sha256,
                &json!({}),
                &json!({}),
            ),
            "PLUGIN_FETCH_FAILED",
        ),
        (
            "wrong",
            extract(
                "wrong",
                "alpha2.test.scripted",
                &manifest,
                &sha256,
                &json!({}),
                &json!({}),
            ),
            "INVALID_REQUEST",
        ),
    ];
    for (id, request, code) in cases {
        serving.write(&request);
        let response = answer(&serving, id);
        assert_eq!(response["error"]["code"], code, "{id}: {response}");
    }
    // A tampered artifact is refused even though the manifest's own hash matches.
    std::fs::write(both.join("alpha2_plugin_fixture_digest.wasm"), b"\0asm").expect("tamper");
    serving.write(&extract(
        "tampered",
        "alpha2.test.digest",
        &manifest,
        &sha256,
        &json!({}),
        &json!({}),
    ));
    assert_eq!(
        answer(&serving, "tampered")["error"]["code"],
        "PLUGIN_HASH_MISMATCH"
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn params_the_schema_forbids_are_refused_before_an_artifact_is_fetched() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-params");
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[("ALPHA2_TEST_SERVE_ARGS", "--plugin-root any")],
    );
    let input = json!({ "from": "source", "source_id": "v",
                        "range": { "start": 0, "end": 40_000 }, "size": 96 });
    for (name, kind, operation, file) in [
        ("scripted", "extractor", "extract", "scripted"),
        ("matte-box", "processor", "processPlugin", "matte_box"),
    ] {
        let root = dir.join(name);
        let (manifest, sha256) = plugin_dir_with_kind(&root, name, kind, true, false);
        std::fs::remove_file(root.join(format!("alpha2_plugin_fixture_{file}.wasm")))
            .expect("artifact");
        for (params, code, message) in [
            (
                json!({ "raport": "b" }),
                "INVALID_INPUT",
                "invalid params: params.raport is not allowed",
            ),
            (json!({}), "PLUGIN_FETCH_FAILED", ""),
        ] {
            let mut request = json!({
                "protocolVersion": 2, "requestId": "r", "operation": operation,
                "project": project(), "assets": { "v": corpus(VIDEO) },
                "plugin": { "manifest": manifest, "sha256": sha256 },
            });
            if operation == "extract" {
                request["request"] = json!({ "extractor": "alpha2.test.scripted", "version": 1,
                    "params": params, "input": input, "outputs": { "words": "w" } });
            } else {
                request["input"] = input.clone();
                request["params"] = params;
                request["outputs"] = json!({ "matte": dir.join("out.mp4") });
            }
            serving.write(&request.to_string());
            let error = &answer(&serving, "r")["error"];
            assert_eq!(error["code"], code, "{name}: {error}");
            assert!(
                error["message"]
                    .as_str()
                    .is_some_and(|text| text.contains(message)),
                "{name}: {error}"
            );
        }
    }
    assert_eq!(serving.finish(), Some(0));
}

/// The SHA-256 of the artifact of `kind` in the manifest at `path`.
fn artifact_sha(path: &Path, kind: &str) -> Value {
    let manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("manifest")).expect("json");
    manifest["artifacts"]
        .as_array()
        .expect("artifacts")
        .iter()
        .find(|artifact| artifact["type"] == kind)
        .expect("artifact")["sha256"]
        .clone()
}

fn digest_request(id: &str, manifest: &Path, sha256: &str, plugin: &Value) -> String {
    extract(
        id,
        "alpha2.test.digest",
        manifest,
        sha256,
        plugin,
        &json!({}),
    )
}

/// Answers `requests` in order on a host started with `flags`.
fn run_with_flags(flags: &str, requests: &[(&str, String)]) -> Vec<Value> {
    run_with_flags_in(flags, &[], requests)
}

/// [`run_with_flags`] with more environment.
fn run_with_flags_in(
    flags: &str,
    environment: &[(&str, &str)],
    requests: &[(&str, String)],
) -> Vec<Value> {
    let mut environment = environment.to_vec();
    environment.push(("ALPHA2_TEST_SERVE_ARGS", flags));
    let mut serving = ServeChild::start(SERVE_CHILD, &environment);
    let answers = requests
        .iter()
        .map(|(id, request)| {
            serving.write(request);
            answer(&serving, id)
        })
        .collect();
    assert_eq!(serving.finish(), Some(0));
    answers
}

fn ran_artifact(response: &Value) -> Value {
    assert_eq!(response["ok"], true, "{response}");
    let plugin = &response["result"]["dataSets"][0]["made_by"]["plugin"];
    assert!(
        plugin["manifest_sha256"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64),
        "{plugin}"
    );
    plugin["artifact_sha256"].clone()
}

#[test]
fn the_plugins_flag_decides_whether_plugins_and_native_code_run() {
    let _gpu = gpu_test_lock();
    let both = scratch_directory("plugin-policy-both");
    let (manifest, sha256) = plugin_dir(&both, "digest", true, true);
    let native_only = scratch_directory("plugin-policy-native");
    let (native_manifest, native_sha) = plugin_dir(&native_only, "digest", false, true);
    let native = json!({ "allow_native": true });

    let off = run_with_flags(
        "--plugins off",
        &[(
            "off",
            digest_request("off", &both.join("none.json"), &sha256, &json!({})),
        )],
    );
    assert_eq!(off[0]["error"]["code"], "PLUGIN_REFUSED", "{}", off[0]);

    let default = run_with_flags(
        "--plugin-root any",
        &[
            (
                "native-only",
                digest_request("native-only", &native_manifest, &native_sha, &native),
            ),
            ("both", digest_request("both", &manifest, &sha256, &native)),
        ],
    );
    assert_eq!(default[0]["error"]["code"], "PLUGIN_NATIVE_REFUSED");
    assert!(
        default[0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--plugins native")),
        "{}",
        default[0]
    );
    assert_eq!(ran_artifact(&default[1]), artifact_sha(&manifest, "wasm"));

    let allowed_flags = format!("--plugins native --plugin-root {}", both.display());
    let allowed = run_with_flags_in(
        &allowed_flags,
        &[(
            "ALPHA2_PLUGIN_CACHE",
            both.join("cache").to_str().expect("utf-8"),
        )],
        &[(
            "native",
            digest_request("native", &manifest, &sha256, &native),
        )],
    );
    assert_eq!(ran_artifact(&allowed[0]), artifact_sha(&manifest, "cdylib"));
}

#[test]
fn local_manifests_and_origins_stay_where_the_operator_allows() {
    let _gpu = gpu_test_lock();
    let root = scratch_directory("plugin-policy-root");
    let (manifest, sha256) = plugin_dir(&root, "digest", true, false);
    let outside = scratch_directory("plugin-policy-outside");
    let (outside_manifest, outside_sha) = plugin_dir(&outside, "digest", true, false);
    #[cfg(unix)]
    let link = {
        let link = root.join("link.json");
        std::os::unix::fs::symlink(&outside_manifest, &link).expect("link");
        Some((
            "link",
            digest_request("link", &link, &outside_sha, &json!({})),
        ))
    };
    #[cfg(not(unix))]
    let link = None;
    let requests: Vec<_> = [
        (
            "inside",
            digest_request("inside", &manifest, &sha256, &json!({})),
        ),
        (
            "outside",
            digest_request("outside", &outside_manifest, &outside_sha, &json!({})),
        ),
    ]
    .into_iter()
    .chain(link)
    .collect();
    let rooted = run_with_flags(&format!("--plugin-root {}", root.display()), &requests);
    ran_artifact(&rooted[0]);
    for refused in &rooted[1..] {
        assert_eq!(refused["error"]["code"], "PLUGIN_REFUSED", "{refused}");
    }

    let no_local = run_with_flags(
        "--plugin-root none",
        &[(
            "local",
            digest_request("local", &manifest, &sha256, &json!({})),
        )],
    );
    assert_eq!(no_local[0]["error"]["code"], "PLUGIN_REFUSED");

    let remote = digest_request("remote", &manifest, &sha256, &json!({})).replace(
        &serde_json::to_string(&manifest).expect("json"),
        "\"https://plugins.invalid/manifest.json\"",
    );
    let no_network = run_with_flags("--plugin-origins none", &[("remote", remote.clone())]);
    assert_eq!(
        no_network[0]["error"]["code"], "PLUGIN_REFUSED",
        "{}",
        no_network[0]
    );

    let default_refused = run_with_flags(
        "",
        &[
            (
                "default-local",
                digest_request("default-local", &manifest, &sha256, &json!({})),
            ),
            (
                "default-remote",
                remote.replace("\"remote\"", "\"default-remote\""),
            ),
        ],
    );
    assert_eq!(
        default_refused[0]["error"]["code"], "PLUGIN_REFUSED",
        "{}",
        default_refused[0]
    );
    assert!(
        default_refused[0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--plugin-root")),
        "{}",
        default_refused[0]
    );
    assert_eq!(
        default_refused[1]["error"]["code"], "PLUGIN_REFUSED",
        "{}",
        default_refused[1]
    );
    assert!(
        default_refused[1]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--plugin-origins")),
        "{}",
        default_refused[1]
    );
}

#[test]
fn a_wasm_plugin_past_its_limits_fails_and_the_host_stays_ready() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-limits");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", true, false);
    let serve_args = format!(
        "--plugin-root {} --plugin-call-timeout 300 --plugin-memory-limit 67108864",
        dir.display()
    );
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    for (id, params, code) in [
        ("spin", json!({ "spin_at": 1 }), "PLUGIN_LIMIT"),
        ("hog", json!({ "hog_at": 1 }), "PLUGIN_LIMIT"),
        ("panic", json!({ "panic_at": 1 }), "PLUGIN_TRAPPED"),
        ("fail", json!({ "fail_at": 1 }), "EXTRACTOR_FAILED"),
        (
            "emit",
            json!({ "per_delivery": [[{ "output": "levels", "time": 0, "values": [1e30, 0] }]] }),
            "INVALID_EMIT",
        ),
    ] {
        serving.write(&extract(
            id,
            "alpha2.test.scripted",
            &manifest,
            &sha256,
            &json!({}),
            &params,
        ));
        let response = answer(&serving, id);
        assert_eq!(response["error"]["code"], code, "{id}: {response}");
        assert_eq!(response["hostState"], "ready", "{id}");
    }
    serving.write(&extract(
        "ok",
        "alpha2.test.scripted",
        &manifest,
        &sha256,
        &json!({}),
        &json!({
            "per_delivery": [[{ "output": "levels", "time": 0, "values": [1, 2] }]]
        }),
    ));
    let ok = answer(&serving, "ok");
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["result"]["dataSets"].as_array().map(Vec::len), Some(5));
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_plugin_run_reports_its_stages_and_covered_span() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-progress");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", true, false);
    let serve_args = format!("--plugin-root {}", dir.display());
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    serving.write(&extract(
        "p",
        "alpha2.test.scripted",
        &manifest,
        &sha256,
        &json!({}),
        &json!({}),
    ));
    let mut seen = Vec::new();
    let response = loop {
        let message = serving.message(Duration::from_secs(120));
        if message["requestId"] != "p" {
            continue;
        }
        if message.get("ok").is_some() {
            break message;
        }
        if message["type"] == "progress" {
            assert_eq!(message["phase"], "extract", "{message}");
            seen.push(
                ["stage", "pass", "completed", "total", "covered", "span"]
                    .map(|field| message[field].clone()),
            );
        }
    };
    assert_eq!(response["ok"], true, "{response}");
    let report = |stage: &str, completed: u64, covered: u64| {
        [
            json!(stage),
            json!(0),
            json!(completed),
            Value::Null,
            json!(covered),
            json!(40_000),
        ]
    };
    let mut expected = vec![report("begin", 0, 0), report("pass", 0, 0)];
    expected.extend((0..10).map(|frame| report("pass", frame + 1, frame * 4_000)));
    expected.push(report("end", 10, 40_000));
    assert_eq!(seen, expected);
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_cancel_stops_a_wasm_plugin_call_long_before_its_deadline() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-cancel");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", true, false);
    let serve_args = format!(
        "--plugin-root {} --plugin-call-timeout 300000",
        dir.display()
    );
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    serving.write(&extract(
        "spin",
        "alpha2.test.scripted",
        &manifest,
        &sha256,
        &json!({}),
        &json!({ "spin_at": 1 }),
    ));
    // The first delivery reports progress; the second never returns.
    loop {
        let message = serving.message(Duration::from_secs(120));
        if message["requestId"] == "spin"
            && message["type"] == "progress"
            && message["completed"] == 1
        {
            break;
        }
        assert!(message.get("ok").is_none(), "{message}");
    }
    std::thread::sleep(Duration::from_millis(200));
    let cancelled = Instant::now();
    serving.write(
        &json!({ "protocolVersion": 2, "requestId": "c", "operation": "cancel", "target": "spin" })
            .to_string(),
    );
    let response = answer(&serving, "spin");
    assert_eq!(response["error"]["code"], "CANCELLED", "{response}");
    assert!(
        cancelled.elapsed() < Duration::from_secs(1),
        "{:?}",
        cancelled.elapsed()
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_manifest_naming_a_local_file_outside_its_directory_is_refused_unread() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-outside");
    let (manifest, _) = plugin_dir(&dir, "scripted", true, false);
    let elsewhere = scratch_directory("plugin-outside-secret");
    let secret = elsewhere.join("secret.txt");
    std::fs::write(&secret, "a secret line").expect("secret");
    let mut named: Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).expect("manifest")).expect("json");
    let url = format!("file://{}", secret.to_str().expect("utf-8"));
    named["resources"] = json!([{ "name": "secret", "url": url,
                                  "sha256": sha256_hex(b"a secret line"), "bytes": 13 }]);
    let text = serde_json::to_string_pretty(&named).expect("json");
    std::fs::write(&manifest, &text).expect("manifest");
    let serve_args = format!("--plugin-root {}", dir.display());
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    serving.write(&extract(
        "outside",
        "alpha2.test.scripted",
        &manifest,
        &sha256_hex(text.as_bytes()),
        &json!({}),
        &json!({ "resource": "secret" }),
    ));
    let response = answer(&serving, "outside");
    assert_eq!(
        response["error"]["code"], "PLUGIN_LOAD_FAILED",
        "{response}"
    );
    assert!(
        !response.to_string().contains("a secret line"),
        "{response}"
    );
    assert_eq!(serving.finish(), Some(0));
}

fn scripted_native(id: &str, manifest: &Path, sha256: &str, params: &Value) -> String {
    extract(
        id,
        "alpha2.test.scripted",
        manifest,
        sha256,
        &json!({ "allow_native": true }),
        params,
    )
}

#[test]
fn a_native_plugin_that_crashes_or_hangs_fails_its_request_and_the_host_serves_on() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-isolated-faults");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let serve_args = format!(
        "--plugins native --plugin-root {} --plugin-call-timeout 3000",
        dir.display()
    );
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    for (id, params, code, detail) in [
        ("segv", json!({ "segv_at": 1 }), "PLUGIN_TRAPPED", None),
        ("abort", json!({ "abort_at": 1 }), "PLUGIN_TRAPPED", None),
        ("hang", json!({ "sleep_at": 1 }), "PLUGIN_LIMIT", None),
        ("panic", json!({ "panic_at": 1 }), "PLUGIN_TRAPPED", None),
        (
            "print",
            json!({ "print_at": 0, "fail_at": 1 }),
            "EXTRACTOR_FAILED",
            None,
        ),
        (
            "exit",
            json!({ "segv_at": 0 }),
            "PLUGIN_TRAPPED",
            Some(cfg!(unix)),
        ),
    ] {
        serving.write(&scripted_native(id, &manifest, &sha256, &params));
        let response = answer(&serving, id);
        assert_eq!(response["error"]["code"], code, "{id}: {response}");
        assert_eq!(response["hostState"], "ready", "{id}: {response}");
        if detail == Some(true) {
            assert_eq!(response["error"]["details"]["signal"], 11, "{response}");
        }
    }
    serving.write(&scripted_native(
        "ok",
        &manifest,
        &sha256,
        &json!({ "per_delivery": [[{ "output": "levels", "time": 0, "values": [1, 2] }]] }),
    ));
    let ok = answer(&serving, "ok");
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_cancel_stops_a_hung_native_call_in_its_worker() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-isolated-cancel");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let serve_args = format!("--plugins native --plugin-root {}", dir.display());
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    serving.write(&scripted_native(
        "hang",
        &manifest,
        &sha256,
        &json!({ "sleep_at": 1 }),
    ));
    loop {
        let message = serving.message(Duration::from_secs(120));
        if message["requestId"] == "hang"
            && message["type"] == "progress"
            && message["completed"] == 1
        {
            break;
        }
        assert!(message.get("ok").is_none(), "{message}");
    }
    std::thread::sleep(Duration::from_millis(200));
    let cancelled = Instant::now();
    serving.write(
        &json!({ "protocolVersion": 2, "requestId": "c", "operation": "cancel", "target": "hang" })
            .to_string(),
    );
    let response = answer(&serving, "hang");
    assert_eq!(response["error"]["code"], "CANCELLED", "{response}");
    assert!(
        cancelled.elapsed() < Duration::from_secs(2),
        "{:?}",
        cancelled.elapsed()
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_native_call_in_its_worker_outlasts_the_request_stall_limit() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-isolated-stall");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let serve_args = format!(
        "--plugins native --plugin-root {} --plugin-call-timeout 3000",
        dir.display()
    );
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "1000"),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    let started = Instant::now();
    serving.write(&scripted_native(
        "hang",
        &manifest,
        &sha256,
        &json!({ "sleep_at": 1 }),
    ));
    let response = answer(&serving, "hang");
    assert_eq!(response["error"]["code"], "PLUGIN_LIMIT", "{response}");
    assert_eq!(response["hostState"], "ready", "{response}");
    assert!(
        started.elapsed() >= Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    serving.write(&scripted_native(
        "ok",
        &manifest,
        &sha256,
        &json!({ "per_delivery": [[{ "output": "levels", "time": 0, "values": [1, 2] }]] }),
    ));
    let ok = answer(&serving, "ok");
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_native_plugin_in_process_still_runs_when_the_operator_asks() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-in-process");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let serve_args = format!(
        "--plugins native --plugin-root {} --plugin-isolation in-process",
        dir.display()
    );
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", &serve_args)]);
    for (id, params, code) in [
        ("panic", json!({ "panic_at": 1 }), Some("PLUGIN_TRAPPED")),
        ("fail", json!({ "fail_at": 1 }), Some("EXTRACTOR_FAILED")),
        (
            "ok",
            json!({ "per_delivery": [[{ "output": "levels", "time": 0, "values": [1, 2] }]] }),
            None,
        ),
    ] {
        serving.write(&scripted_native(id, &manifest, &sha256, &params));
        let response = answer(&serving, id);
        match code {
            Some(code) => assert_eq!(response["error"]["code"], code, "{id}: {response}"),
            None => assert_eq!(response["ok"], true, "{id}: {response}"),
        }
    }
    assert_eq!(serving.finish(), Some(0));
}

fn assert_read_the_supplied_files(answer: &Value) {
    assert_eq!(answer["ok"], true, "{answer}");
    let set = &answer["result"]["dataSets"][0];
    assert_eq!(
        set["words"]
            .as_array()
            .expect("words")
            .iter()
            .map(|word| word["text"].as_str().expect("text"))
            .collect::<Vec<_>>(),
        ["model 3 010277", "extra/a.txt 5 616c706861"],
        "{answer}"
    );
    assert_eq!(
        set["made_by"]["plugin"]["supplied"],
        json!([
            { "name": "extra/a.txt", "sha256": sha256_hex(b"alpha"), "bytes": 5 },
            { "name": "model", "sha256": sha256_hex(b"\x01\x02w"), "bytes": 3 }
        ]),
        "{answer}"
    );
}

#[test]
fn a_request_fills_resource_slots_only_where_the_operator_allows() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-supplied");
    let (manifest, sha256) = plugin_dir(&dir, "supplied", true, true);
    let models = dir.join("models");
    std::fs::create_dir_all(models.join("extra")).expect("dir");
    std::fs::write(models.join("model.bin"), b"\x01\x02w").expect("model");
    std::fs::write(models.join("extra/a.txt"), b"alpha").expect("file");
    let models = std::fs::canonicalize(&models).expect("canonical");
    let request = |id: &str, plugin: Value, read: &[&str]| {
        extract(
            id,
            "alpha2.test.supplied",
            &manifest,
            &sha256,
            &plugin,
            &json!({ "read": read }),
        )
    };
    let filled = json!({ "model": models.join("model.bin"), "extra": models.join("extra") });
    let answers = run_with_flags(
        &format!("--plugin-root {}", dir.display()),
        &[(
            "default",
            request("default", json!({ "supplied": filled }), &["model"]),
        )],
    );
    assert_eq!(
        answers[0]["error"]["code"], "PLUGIN_REFUSED",
        "{}",
        answers[0]
    );
    assert!(
        answers[0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("--plugin-resource-root")),
        "{}",
        answers[0]
    );
    let flags = format!(
        "--plugins native --plugin-root {} --plugin-resource-root {}",
        dir.display(),
        models.display()
    );
    let both = ["model", "extra/a.txt"];
    let answers = run_with_flags(
        &flags,
        &[
            (
                "wasm",
                request("wasm", json!({ "supplied": filled }), &both),
            ),
            (
                "native",
                request(
                    "native",
                    json!({ "supplied": filled, "allow_native": true }),
                    &both,
                ),
            ),
            ("missing", request("missing", json!({}), &[])),
            (
                "relative",
                request(
                    "relative",
                    json!({ "supplied": { "model": "model.bin" } }),
                    &[],
                ),
            ),
            (
                "outside",
                request("outside", json!({ "supplied": { "model": manifest } }), &[]),
            ),
        ],
    );
    for answer in &answers[..2] {
        assert_read_the_supplied_files(answer);
    }
    assert_eq!(
        answers[2]["error"]["code"], "PLUGIN_RESOURCE_INVALID",
        "{}",
        answers[2]
    );
    assert_eq!(
        answers[2]["error"]["details"],
        json!({ "slot": "model", "reason": "missing" }),
        "{}",
        answers[2]
    );
    assert_eq!(
        answers[3]["error"]["code"], "INVALID_REQUEST",
        "{}",
        answers[3]
    );
    assert_eq!(
        answers[4]["error"]["code"], "PLUGIN_REFUSED",
        "{}",
        answers[4]
    );
}

#[test]
fn capabilities_report_what_the_operator_allows_plugins() {
    let _gpu = gpu_test_lock();
    let capabilities = r#"{"protocolVersion":2,"requestId":"caps","operation":"capabilities"}"#;
    let reported = |flags: &str| {
        let answers = run_with_flags(flags, &[("caps", capabilities.to_owned())]);
        answers[0]["result"]["plugins"].clone()
    };
    let assert_gpu_shape = |gpu: &Value| {
        assert!(gpu["allowed"].is_boolean(), "{gpu}");
        assert!(
            matches!(
                gpu["adapterClass"].as_str(),
                Some("discrete" | "apple_unified" | "integrated" | "mobile" | "none")
            ),
            "{gpu}"
        );
        assert!(
            matches!(
                gpu["backend"].as_str(),
                Some("vulkan" | "metal" | "dx12" | "none")
            ),
            "{gpu}"
        );
    };

    let disabled = json!({
        "allowed": false,
        "adapterClass": "none",
        "backend": "none",
    });

    let default = reported("");
    assert_eq!(default["mode"], "wasm");
    assert_eq!(default["slots"], false);
    assert_eq!(default["isolation"], "process");
    assert_eq!(default["gpu"], disabled);

    let root = scratch_directory("plugin-capabilities");
    let native = reported(&format!(
        "--plugins native --plugin-isolation in-process --plugin-resource-root {}",
        root.display()
    ));
    assert_eq!(native["mode"], "native");
    assert_eq!(native["slots"], true);
    assert_eq!(native["isolation"], "in-process");
    assert_gpu_shape(&native["gpu"]);

    let off = reported("--plugins off --plugin-resource-root any");
    assert_eq!(off["mode"], "off");
    assert_eq!(off["slots"], false);
    assert_eq!(off["isolation"], "process");
    assert_eq!(off["gpu"], disabled);

    let gpu_off = reported("--plugin-gpu off");
    assert_eq!(gpu_off["gpu"], disabled);

    let native_gpu_off = reported("--plugins native --plugin-gpu off");
    assert_eq!(native_gpu_off["mode"], "native");
    assert_eq!(native_gpu_off["gpu"], disabled);
}

#[test]
fn a_native_plugin_in_a_worker_digests_the_timeline_frames_a_wasm_one_does() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-timeline");
    let (manifest, sha256) = plugin_dir(&dir, "digest", true, true);
    let serve_args = format!("--plugins native --plugin-root {}", dir.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    let mut digests = Vec::new();
    for (id, plugin) in [
        ("wasm", json!({})),
        ("native", json!({ "allow_native": true })),
    ] {
        let mut request: Value = serde_json::from_str(&extract(
            id,
            "alpha2.test.digest",
            &manifest,
            &sha256,
            &plugin,
            &json!({}),
        ))
        .expect("request");
        request["project"]["timeline"] = json!({ "tracks": [{ "id": "t", "name": "V", "kind": "video", "clips": [{
            "id": "clip", "source_id": "v",
            "timeline_range": { "start": 0, "end": 40_000 },
            "source_range": { "start": 0, "end": 40_000 }
        }]}]});
        request["request"]["input"] =
            json!({ "from": "timeline", "range": { "start": 0, "end": 40_000 }, "size": 96 });
        serving.write(&request.to_string());
        let response = answer(&serving, id);
        assert_eq!(response["ok"], true, "{response}");
        digests.push(response["result"]["dataSets"][0]["values"].clone());
    }
    assert!(
        digests[0]
            .as_array()
            .is_some_and(|values| !values.is_empty()),
        "{digests:?}"
    );
    assert_eq!(digests[0], digests[1]);
    assert_eq!(serving.finish(), Some(0));
}

fn answer_with_progress(serving: &ServeChild, id: &str) -> (Value, Vec<Value>) {
    let mut progress = Vec::new();
    loop {
        let message = serving.message(Duration::from_secs(120));
        if message["requestId"] != id {
            continue;
        }
        if message["type"] == "progress" {
            progress.push(message);
            continue;
        }
        if message.get("ok").is_some() {
            return (message, progress);
        }
    }
}

fn decoded_wav(path: &Path) -> alpha2_media::AudioBlock {
    use alpha2_media::{CancelToken, DecodeEvent, Decoder};
    use alpha2_native::NativeAudioDecoder;

    let mut decoder = NativeAudioDecoder::open_stream(path, 48_000, None).expect("open out wav");
    let cancel = CancelToken::default();
    let mut joined: Option<alpha2_media::AudioBlock> = None;
    loop {
        match decoder.decode_next(&cancel).expect("decode") {
            DecodeEvent::Audio(block) => {
                if let Some(joined) = &mut joined {
                    assert_eq!(joined.speakers, block.speakers);
                    for (plane, more) in joined.channels.iter_mut().zip(block.channels) {
                        plane.extend(more);
                    }
                } else {
                    joined = Some(block);
                }
            }
            DecodeEvent::EndOfStream => return joined.expect("sound"),
            DecodeEvent::Video(_) | DecodeEvent::Retry => {}
        }
    }
}

fn decode_stereo_wav_channels(path: &Path) -> (Vec<f32>, Vec<f32>) {
    let [left, right] = decoded_wav(path).channels.try_into().expect("two channels");
    (left, right)
}

fn write_stereo_test_wav(path: &Path) {
    use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, SpeakerLayout};
    use alpha2_native::NativeWavEncodeSink;

    let cancel = CancelToken::default();
    let speakers = SpeakerLayout::default_for(2).expect("stereo");
    let mut sink = NativeWavEncodeSink::create_with_speakers(path, 48_000, speakers).expect("wav");
    let block = AudioBlock {
        start_sample: 0,
        sample_rate: 48_000,
        speakers,
        channels: vec![vec![0.8_f32; 4800], vec![-0.4_f32; 4800]],
    };
    sink.write_audio(&block, &cancel).expect("write");
    sink.finish_audio(&cancel).expect("finish");
}

#[test]
fn a_derived_wav_names_the_speakers_of_its_source() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-speakers");
    let plugin_root = dir.join("plugin");
    let (manifest, sha256) =
        plugin_dir_with_kind(&plugin_root, "audio-gain", "processor", true, false);
    let source = corpus("audio-quad.wav");
    let derived = dir.join("derived.wav");
    let serve_args = format!("--plugin-root {}", plugin_root.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    let request = json!({
        "protocolVersion": 2, "requestId": "quad", "operation": "processPlugin",
        "project": {
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 64,
                "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "quad.wav", "has_audio": true }],
            "timeline": { "tracks": [] }
        },
        "assets": { "a": source },
        "plugin": { "manifest": manifest, "sha256": sha256 },
        "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": 12_000 } },
        "params": { "gain": 0.25 },
        "outputs": { "audio": derived }
    });
    serving.write(&request.to_string());
    let (answer, _) = answer_with_progress(&serving, "quad");
    assert_eq!(answer["ok"], true, "{answer}");
    let (source, derived) = (decoded_wav(&source), decoded_wav(&derived));
    assert_ne!(
        Some(source.speakers),
        alpha2_media::SpeakerLayout::default_for(4)
    );
    assert_eq!(derived.speakers, source.speakers);
    assert_eq!(derived.frames(), 4_800);
    for (channel, (derived, source)) in derived.channels.iter().zip(&source.channels).enumerate() {
        for (at, (derived, source)) in derived.iter().zip(source).enumerate() {
            assert!(
                (derived - source * 0.25).abs() < 1e-6,
                "channel {channel}, sample {at}: {derived} of {source}"
            );
        }
    }
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn process_plugin_audio_gain_writes_verified_float_wav() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-audio-gain");
    let plugin_root = dir.join("plugin");
    let (manifest, sha256) =
        plugin_dir_with_kind(&plugin_root, "audio-gain", "processor", true, true);

    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let serve_args = format!("--plugins native --plugin-root {}", plugin_root.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );

    let project = json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "input.wav", "has_audio": true }],
        "timeline": { "tracks": [] }
    });

    for (id, allow_native) in [("wasm", false), ("native", true)] {
        let out_wav = dir.join(format!("out-{id}.wav"));
        let request = json!({
            "protocolVersion": 2,
            "requestId": id,
            "operation": "processPlugin",
            "project": project,
            "assets": { "a": input_wav },
            "plugin": {
                "manifest": manifest,
                "sha256": sha256,
                "allow_native": allow_native
            },
            "input": {
                "from": "source",
                "source_id": "a",
                "range": { "start": 0, "end": 12_000 }
            },
            "params": { "gain": 0.25 },
            "outputs": { "audio": out_wav }
        });
        serving.write(&request.to_string());
        let (response, progress) = answer_with_progress(&serving, id);
        assert_eq!(response["ok"], true, "{response}");
        assert!(
            progress.iter().any(|event| event["phase"] == "process"),
            "{progress:?}"
        );
        let entry = &response["result"]["outputs"]["audio"];
        assert_eq!(entry["kind"], "audio");
        assert_eq!(entry["sampleRate"], 48_000);
        assert_eq!(entry["channels"], 2);
        assert_eq!(entry["frames"], 4800);
        let bytes = std::fs::read(&out_wav).expect("output wav");
        assert_eq!(entry["bytes"], bytes.len() as u64);
        assert_eq!(entry["sha256"], sha256_hex(&bytes));
        assert_eq!(
            response["result"]["madeBy"]["processor"],
            "alpha2.test.audio_gain"
        );
        assert_eq!(response["result"]["madeBy"]["version"], 1);
        assert_eq!(response["result"]["madeBy"]["input"], request["input"]);
        assert_eq!(
            response["result"]["madeBy"]["input_fingerprint"]["duration_ticks"],
            12_000
        );
        assert_eq!(
            response["result"]["madeBy"]["plugin"]["manifest_sha256"],
            sha256
        );
        assert!(
            response["result"]["madeBy"]["plugin"]["artifact_sha256"]
                .as_str()
                .is_some_and(|hex| hex.len() == 64)
        );
        assert!(
            response["result"]["madeBy"]["plugin"]
                .get("manifestSha256")
                .is_none()
        );

        let (left, right) = decode_stereo_wav_channels(&out_wav);
        assert_eq!(left.len(), 4800, "{id}");
        assert_eq!(right.len(), 4800, "{id}");
        assert!((left[100] - 0.2).abs() < 1e-5, "{id}: {}", left[100]);
        assert!((right[100] + 0.1).abs() < 1e-5, "{id}: {}", right[100]);
    }
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_processed_sound_is_as_long_as_its_source() {
    use alpha2_media::{AudioBlock, AudioBlockSink, CancelToken, SpeakerLayout};

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-sample-count");
    let plugin_root = dir.join("plugin");
    let (manifest, sha256) =
        plugin_dir_with_kind(&plugin_root, "audio-gain", "processor", true, false);
    let serve_args = format!("--plugin-root {}", plugin_root.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    for (rate, samples, frames_at_48_khz) in [
        (48_000, 4_801, 4_801),
        (48_000, 4_803, 4_803),
        (44_100, 4_411, 4_801),
        (44_100, 4_412, 4_802),
        (11_025, 1_001, 4_358),
    ] {
        let id = format!("{samples}-at-{rate}");
        let (input, output) = (
            dir.join(format!("{id}.wav")),
            dir.join(format!("{id}-out.wav")),
        );
        let cancel = CancelToken::default();
        let mut sink = alpha2_native::NativeWavEncodeSink::create_with_speakers(
            &input,
            rate,
            SpeakerLayout::MONO,
        )
        .expect("wav");
        sink.write_audio(
            &AudioBlock {
                start_sample: 0,
                sample_rate: rate,
                speakers: SpeakerLayout::MONO,
                channels: vec![vec![0.5_f32; samples]],
            },
            &cancel,
        )
        .expect("write");
        sink.finish_audio(&cancel).expect("finish");

        let mut project = json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 64, "height": 64,
                "frame_rate": { "num": 30, "den": 1 }, "sample_rate": rate },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.wav", "has_audio": true }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "audio", "clips": [{
                "id": "c", "source_id": "a",
                "timeline_range": { "start": 0, "end": 4_000 },
                "source_range": { "start": 0, "end": 4_000 } }] }] }
        });
        serving.write(
            &json!({ "protocolVersion": 2, "requestId": format!("{id}-conform"),
                     "operation": "conform", "project": project, "assets": { "a": input } })
            .to_string(),
        );
        let (conformed, _) = answer_with_progress(&serving, &format!("{id}-conform"));
        let fingerprint = &conformed["result"]["catalog"]["assets"][0]["original"]["fingerprint"];
        assert!(fingerprint["duration_ticks"].is_i64(), "{conformed}");
        project["sources"][0]["fingerprint"] = fingerprint.clone();
        serving.write(
            &json!({
                "protocolVersion": 2, "requestId": id, "operation": "processPlugin",
                "project": project, "assets": { "a": input },
                "plugin": { "manifest": manifest, "sha256": sha256 },
                "input": { "from": "source", "source_id": "a",
                    "range": { "start": 0, "end": fingerprint["duration_ticks"] } },
                "params": { "gain": 1.0 },
                "outputs": { "audio": output }
            })
            .to_string(),
        );
        let (answer, _) = answer_with_progress(&serving, &id);
        assert_eq!(answer["ok"], true, "{answer}");
        let written = decoded_wav(&output);
        assert_eq!(written.frames(), frames_at_48_khz, "{id}");
        assert!(
            rate != 48_000
                || written.channels[0]
                    .iter()
                    .all(|sample| (sample - 0.5).abs() < 1e-6),
            "{id}"
        );
    }
    assert_eq!(serving.finish(), Some(0));
}

#[derive(Debug)]
struct MatteTestYuvPlanes {
    frame: alpha2_media::DecodedVideoFrame,
    format: alpha2_media::YuvFormat,
    size: alpha2_render::RenderSize,
}

impl alpha2_render::YuvPlanes for MatteTestYuvPlanes {
    fn frame(&self) -> alpha2_render::YuvFrame<'_> {
        crate::frames::yuv_source(&self.frame, self.format, self.size)
    }
}

struct MatteOneCpuFrame(alpha2_render::CpuSource);

impl alpha2_engine::FrameProvider for MatteOneCpuFrame {
    fn texture_for(
        &self,
        _source_id: &alpha2_media::SourceId,
        _time: alpha2_time::MediaTime,
    ) -> Option<alpha2_render::SourceView<'_>> {
        Some(alpha2_render::SourceView::cpu(&self.0))
    }
}

fn matte_comp_project_json() -> serde_json::Value {
    json!({
        "schema_version": 1,
        "id": "matte-comp",
        "name": "Matte Comp",
        "settings": {
            "width": 256,
            "height": 256,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [
            { "id": "matte_src", "kind": "video", "locator": "matte.mp4" },
            {
                "id": "red_src",
                "kind": "generated",
                "generator": {
                    "type": "fill",
                    "paint": {
                        "type": "solid",
                        "color": { "red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0 }
                    }
                }
            }
        ],
        "timeline": {
            "tracks": [
                {
                    "id": "t_matte",
                    "name": "Matte",
                    "kind": "video",
                    "clips": [{
                        "id": "matte_clip",
                        "source_id": "matte_src",
                        "timeline_range": { "start": 0, "end": 12_000 },
                        "source_range": { "start": 0, "end": 12_000 }
                    }]
                },
                {
                    "id": "t_fg",
                    "name": "FG",
                    "kind": "video",
                    "clips": [{
                        "id": "red_clip",
                        "source_id": "red_src",
                        "timeline_range": { "start": 0, "end": 12_000 },
                        "source_range": { "start": 0, "end": 12_000 },
                        "matte": { "source": "matte_clip", "mode": "luma" }
                    }]
                }
            ]
        }
    })
}

fn render_matte_comp_cpu(
    comp_project: &serde_json::Value,
    decoded_frame: alpha2_media::DecodedVideoFrame,
) -> Vec<u8> {
    let parsed = alpha2_model::Project::from_json(&comp_project.to_string()).expect("comp project");
    let engine_project = alpha2_engine::EngineProject::new(parsed).expect("engine project");
    let mut evaluated = engine_project
        .evaluate(alpha2_time::MediaTime(0))
        .expect("evaluate");
    evaluated.background = None;
    let cpu_renderer = alpha2_render::CpuRenderer::new(1);
    let size = alpha2_render::RenderSize::new(256, 256).expect("size");
    let alpha2_media::PixelFormat::Yuv(yuv_format) = decoded_frame.pixel_format else {
        panic!("expected YUV decoded matte frame");
    };
    let (cpu_source, _) = cpu_renderer
        .present_yuv(
            std::sync::Arc::new(MatteTestYuvPlanes {
                frame: decoded_frame,
                format: yuv_format,
                size,
            }),
            alpha2_render::SourcePresentation {
                visible_rect: alpha2_media::Rect {
                    x: 0,
                    y: 0,
                    width: 256,
                    height: 256,
                },
                sample_aspect_ratio: (1, 1),
                orientation: alpha2_media::Orientation::UPRIGHT,
                output_size: size,
                canvas: size,
                chroma_siting: alpha2_media::ChromaLocation::Center,
            },
            alpha2_engine::color_policy(&engine_project.project().settings.color),
        )
        .expect("present cpu yuv");
    let rendered = alpha2_engine::FrameRenderer::render_frame(
        &cpu_renderer,
        size,
        &evaluated,
        &MatteOneCpuFrame(cpu_source),
    )
    .expect("cpu render matte");
    rendered.texture.expect("complete frame").read_rgba8()
}

fn assert_matte_rgba_samples(label: &str, rgba: &[u8]) {
    let px = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * 256 + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    };
    let black = px(16, 16);
    let white = px(128, 112);
    let gray = px(128, 176);
    assert_eq!(
        black[3], 0,
        "{label}: black region alpha must be 0, got {black:?}"
    );
    assert_eq!(
        white,
        [255, 0, 0, 255],
        "{label}: white region must be opaque red, got {white:?}"
    );
    assert!(
        gray[3].abs_diff(55) <= 3,
        "{label}: mid-gray strip alpha expected ~55 (+/- 3), got {gray:?}"
    );
}

fn decode_png_rgba(path: &Path) -> Vec<u8> {
    let png_bytes = std::fs::read(path).expect("still png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(png_bytes))
        .read_info()
        .expect("png header");
    let mut rgba = vec![0_u8; reader.output_buffer_size().expect("buf")];
    let info = reader.next_frame(&mut rgba).expect("png pixels");
    rgba.truncate(info.buffer_size());
    rgba
}

#[test]
fn process_plugin_matte_counts_from_the_range_start() {
    use alpha2_media::{CancelToken, DecodeEvent, Decoder};
    use alpha2_native::NativeDecoder;

    let dir = scratch_directory("process-matte-range-start");
    let plugin_root = dir.join("plugin");
    let (manifest, sha256) =
        plugin_dir_with_kind(&plugin_root, "matte-box", "processor", true, true);
    let serve_args = format!("--plugins native --plugin-root {}", plugin_root.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );
    for (start, expected) in [(0, [0, 4000, 8000]), (2000, [0, 2000, 6000])] {
        let id = format!("matte-from-{start}");
        let matte_mp4 = dir.join(format!("{id}.mp4"));
        let request = json!({
            "protocolVersion": 2,
            "requestId": id,
            "operation": "processPlugin",
            "project": project(),
            "assets": { "v": corpus(VIDEO) },
            "plugin": { "manifest": manifest, "sha256": sha256, "allow_native": true },
            "input": {
                "from": "source",
                "source_id": "v",
                "range": { "start": start, "end": 12_000 },
                "size": 128
            },
            "params": {},
            "outputs": { "matte": matte_mp4 }
        });
        serving.write(&request.to_string());
        let response = answer(&serving, &id);
        assert_eq!(response["ok"], true, "{response}");
        let mut decoder = NativeDecoder::open(&matte_mp4).expect("open matte mp4");
        let mut times = Vec::new();
        loop {
            match decoder
                .decode_next(&CancelToken::default())
                .expect("decode matte")
            {
                DecodeEvent::Video(frame) => times.push(frame.pts.ticks()),
                DecodeEvent::EndOfStream => break,
                DecodeEvent::Audio(_) | DecodeEvent::Retry => {}
            }
        }
        assert_eq!(times, expected, "from {start}");
    }
}

#[test]
fn process_plugin_matte_box_round_trips_full_range_through_luma_matte_cpu_and_gpu() {
    use alpha2_media::{CancelToken, ColorRange, DecodeEvent, Decoder};
    use alpha2_native::NativeDecoder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-matte-box");
    let plugin_root = dir.join("plugin");
    let (manifest, sha256) =
        plugin_dir_with_kind(&plugin_root, "matte-box", "processor", true, true);
    let serve_args = format!("--plugins native --plugin-root {}", plugin_root.display());
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );

    let matte_mp4 = dir.join("matte.mp4");
    let request = json!({
        "protocolVersion": 2,
        "requestId": "matte-1",
        "operation": "processPlugin",
        "project": project(),
        "assets": { "v": corpus(VIDEO) },
        "plugin": {
            "manifest": manifest,
            "sha256": sha256,
            "allow_native": true
        },
        "input": {
            "from": "source",
            "source_id": "v",
            "range": { "start": 0, "end": 12_000 },
            "size": 128
        },
        "params": {},
        "outputs": { "matte": matte_mp4 }
    });
    serving.write(&request.to_string());
    let (response, progress) = answer_with_progress(&serving, "matte-1");
    assert_eq!(response["ok"], true, "{response}");
    assert!(
        progress.iter().any(|event| event["phase"] == "process"),
        "{progress:?}"
    );
    let entry = &response["result"]["outputs"]["matte"];
    assert_eq!(entry["kind"], "video_matte");
    assert_eq!(entry["codec"], "vp9");
    assert_eq!(entry["width"], 256);
    assert_eq!(entry["height"], 256);
    let mp4_bytes = std::fs::read(&matte_mp4).expect("matte mp4");
    assert_eq!(entry["bytes"], mp4_bytes.len() as u64);
    assert_eq!(entry["sha256"], sha256_hex(&mp4_bytes));
    assert_eq!(
        response["result"]["madeBy"]["processor"],
        "alpha2.test.matte_box"
    );

    let cancel = CancelToken::default();
    let mut decoder = NativeDecoder::open(&matte_mp4).expect("open matte mp4");
    let decoded_frame = loop {
        match decoder.decode_next(&cancel).expect("decode matte") {
            DecodeEvent::Video(frame) => break frame,
            DecodeEvent::EndOfStream => panic!("matte mp4 had no video frames"),
            DecodeEvent::Audio(_) | DecodeEvent::Retry => {}
        }
    };
    assert_eq!(decoded_frame.color.expect("color").range, ColorRange::Full);
    let y_plane = &decoded_frame.planes[0];
    let stride = y_plane.stride as usize;
    assert_eq!(y_plane.bytes[16 * stride + 16], 0);
    assert_eq!(y_plane.bytes[112 * stride + 128], 255);
    assert!(
        y_plane.bytes[176 * stride + 128].abs_diff(128) <= 3,
        "mid-gray luma decoded as {}",
        y_plane.bytes[176 * stride + 128]
    );

    let comp_project = matte_comp_project_json();
    let cpu_rgba = render_matte_comp_cpu(&comp_project, decoded_frame);
    assert_matte_rgba_samples("cpu", &cpu_rgba);

    let still_path = dir.join("still.png");
    let still_req = json!({
        "protocolVersion": 2,
        "requestId": "matte-still",
        "operation": "still",
        "project": comp_project,
        "assets": { "matte_src": matte_mp4 },
        "alpha": true,
        "stills": [{ "time": 0, "output": still_path }]
    });
    serving.write(&still_req.to_string());
    let still_response = answer(&serving, "matte-still");
    assert_eq!(still_response["ok"], true, "{still_response}");
    assert_matte_rgba_samples("gpu", &decode_png_rgba(&still_path));

    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn warm_workers_extract_and_process_plugin_run_repeatedly_with_on_and_off() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-warm-workers-e2e");
    let extract_root = dir.join("extract-plugin");
    let (extract_manifest, extract_sha) = plugin_dir(&extract_root, "digest", false, true);
    let process_root = dir.join("process-plugin");
    let (process_manifest, process_sha) =
        plugin_dir_with_kind(&process_root, "audio-gain", "processor", false, true);
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let audio_project = json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "input.wav", "has_audio": true }],
        "timeline": { "tracks": [] }
    });

    for mode in ["on", "off"] {
        let serve_args = format!(
            "--plugins native --plugin-root {} --plugin-warm-workers {mode}",
            dir.display()
        );
        let cache = dir.join(format!("cache-{mode}"));
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_PLUGIN_CACHE", cache.to_str().expect("utf-8")),
                ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
            ],
        );

        let mut extract_values = Vec::new();
        for run in 0..2 {
            let id = format!("extract-{mode}-{run}");
            serving.write(&extract(
                &id,
                "alpha2.test.digest",
                &extract_manifest,
                &extract_sha,
                &json!({ "allow_native": true }),
                &json!({}),
            ));
            let response = answer(&serving, &id);
            assert_eq!(response["ok"], true, "{mode} run {run}: {response}");
            extract_values.push(response["result"]["dataSets"][0]["values"].clone());
        }
        assert_eq!(extract_values[0], extract_values[1]);

        let mut output_shas = Vec::new();
        for run in 0..2 {
            let id = format!("process-{mode}-{run}");
            let out_wav = dir.join(format!("out-{mode}-{run}.wav"));
            let request = json!({
                "protocolVersion": 2,
                "requestId": id,
                "operation": "processPlugin",
                "project": audio_project,
                "assets": { "a": input_wav },
                "plugin": {
                    "manifest": process_manifest,
                    "sha256": process_sha,
                    "allow_native": true
                },
                "input": {
                    "from": "source",
                    "source_id": "a",
                    "range": { "start": 0, "end": 12_000 }
                },
                "params": { "gain": 0.25 },
                "outputs": { "audio": out_wav }
            });
            serving.write(&request.to_string());
            let (response, _) = answer_with_progress(&serving, &id);
            assert_eq!(response["ok"], true, "{mode} process run {run}: {response}");
            output_shas.push(response["result"]["outputs"]["audio"]["sha256"].clone());
        }
        assert_eq!(output_shas[0], output_shas[1]);
        assert_eq!(serving.finish(), Some(0));
    }
}

fn test_cpu_host() -> crate::host::Host {
    crate::host::Host::new_cpu(
        alpha2_render::CpuRenderer::new(1),
        std::collections::HashSet::new(),
        "test".to_owned(),
    )
}

fn parse_extract_request(text: &str) -> crate::extract_request::ExtractHostRequest {
    match crate::protocol::parse_request(text).expect("extract request") {
        crate::protocol::Request::Extract(request) => *request,
        _ => panic!("expected extract request"),
    }
}

fn parse_process_request(text: &str) -> alpha2_host_protocol::requests::ProcessPluginHostRequest {
    match crate::protocol::parse_request(text).expect("process request") {
        crate::protocol::Request::ProcessPlugin(request) => *request,
        _ => panic!("expected processPlugin request"),
    }
}

fn leaked_native_options(warm_workers: bool) -> crate::extract_request::ExtractOptions {
    use crate::plugin_policy::{PluginIsolation, PluginMode, PluginPolicy, Root};
    let policy: &'static PluginPolicy = Box::leak(Box::new(PluginPolicy {
        mode: PluginMode::Native,
        root: Root::Any,
        isolation: PluginIsolation::Process,
        warm_workers,
        ..PluginPolicy::DEFAULT
    }));
    crate::extract_request::ExtractOptions {
        plugins: policy,
        ..crate::extract_request::ExtractOptions::DEFAULT
    }
}

#[test]
fn warm_worker_pool_reuses_and_shuts_down_cleanly() {
    use crate::serve_io::Responder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-warm-worker-pool");
    let digest_root = dir.join("digest");
    let (digest_manifest, digest_sha) = plugin_dir(&digest_root, "digest", false, true);
    let gain_root = dir.join("audio-gain");
    let (gain_manifest, gain_sha) =
        plugin_dir_with_kind(&gain_root, "audio-gain", "processor", false, true);
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let out = Responder::new(Box::new(std::io::sink()));
    let warm_options = leaked_native_options(true);
    let mut host = test_cpu_host();
    assert_eq!(host.plugin_worker_pool().idle_count(), 0);

    for run in 0..2 {
        let req = parse_extract_request(&extract(
            &format!("warm-{run}"),
            "alpha2.test.digest",
            &digest_manifest,
            &digest_sha,
            &json!({ "allow_native": true }),
            &json!({}),
        ));
        let res = crate::extract_request::handle(&mut host, req, &out, warm_options);
        assert!(res.is_ok(), "warm extract run {run}: {res:?}");
        assert_eq!(host.plugin_worker_pool().idle_count(), 1);
    }

    let audio_project = json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "input.wav", "has_audio": true }],
        "timeline": { "tracks": [] }
    });
    for run in 0..2 {
        let out_wav = dir.join(format!("pool-out-{run}.wav"));
        let req = parse_process_request(
            &json!({
                "protocolVersion": 2,
                "requestId": format!("proc-{run}"),
                "operation": "processPlugin",
                "project": audio_project,
                "assets": { "a": input_wav },
                "plugin": {
                    "manifest": gain_manifest,
                    "sha256": gain_sha,
                    "allow_native": true
                },
                "input": {
                    "from": "source",
                    "source_id": "a",
                    "range": { "start": 0, "end": 12_000 }
                },
                "params": { "gain": 0.5 },
                "outputs": { "audio": out_wav }
            })
            .to_string(),
        );
        let res = crate::process_request::handle(&mut host, req, &out, warm_options);
        assert!(res.is_ok(), "warm process run {run}: {res:?}");
        assert_eq!(host.plugin_worker_pool().idle_count(), 2);
    }

    host.shutdown_plugin_workers();
    assert_eq!(host.plugin_worker_pool().idle_count(), 0);
}

#[test]
fn a_processor_names_the_source_it_could_not_read_by_its_whole_url() {
    use super::remote_media::{
        a_minute_refusing_the_middle_of_the_second_id, assert_refusal_names, listing,
    };

    let dir = scratch_directory("process-two-queries");
    let (manifest, sha256) =
        plugin_dir_with_kind(&dir.join("plugin"), "audio-gain", "processor", false, true);
    let server = a_minute_refusing_the_middle_of_the_second_id();
    let _policy = listing(&[&server], crate::media_policy::PrivateAddresses::Allow);
    let source =
        |id: &str| json!({"id": id, "kind": "audio", "locator": "tone.wav", "has_audio": true});
    let request = parse_process_request(
        &json!({
            "protocolVersion": 2, "requestId": "two-queries", "operation": "processPlugin",
            "project": {
                "schema_version": 1, "id": "p", "name": "P",
                "settings": {"width": 64, "height": 64,
                    "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
                "sources": [source("alpha"), source("beta")],
                "timeline": {"tracks": []}
            },
            "assets": {"alpha": server.url("/tone.wav?id=1"), "beta": server.url("/tone.wav?id=2")},
            "plugin": {"manifest": manifest, "sha256": sha256, "allow_native": true},
            "input": {"from": "source", "source_id": "beta",
                "range": {"start": 0, "end": 60 * alpha2_time::TICKS_PER_SECOND}},
            "params": {"gain": 0.5},
            "outputs": {"audio": dir.join("out.wav")}
        })
        .to_string(),
    );
    let mut host = test_cpu_host();
    let error = crate::process_request::handle(
        &mut host,
        request,
        &crate::serve_io::Responder::new(Box::new(std::io::sink())),
        leaked_native_options(false),
    )
    .expect_err("a refused source");
    host.shutdown_plugin_workers();
    assert_refusal_names(&error, "beta", "processPlugin");
}

#[test]
fn warm_worker_pool_discards_on_invalid_emit_and_when_disabled() {
    use crate::serve_io::Responder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-warm-worker-discard");
    let digest_root = dir.join("digest");
    let (digest_manifest, digest_sha) = plugin_dir(&digest_root, "digest", false, true);
    let scripted_root = dir.join("scripted");
    let (scripted_manifest, scripted_sha) = plugin_dir(&scripted_root, "scripted", false, true);
    let out = Responder::new(Box::new(std::io::sink()));

    let mut invalid_host = test_cpu_host();
    let invalid_req = parse_extract_request(&extract(
        "invalid-end",
        "alpha2.test.scripted",
        &scripted_manifest,
        &scripted_sha,
        &json!({ "allow_native": true }),
        &json!({ "at_end": [{ "output": "levels", "time": 0, "values": [1e30, 0] }] }),
    ));
    let invalid_err = crate::extract_request::handle(
        &mut invalid_host,
        invalid_req,
        &out,
        leaked_native_options(true),
    )
    .expect_err("invalid emit at end");
    assert_eq!(invalid_err.code, "INVALID_EMIT");
    assert_eq!(invalid_host.plugin_worker_pool().idle_count(), 0);
    invalid_host.shutdown_plugin_workers();

    let mut cold_host = test_cpu_host();
    let cold_req = parse_extract_request(&extract(
        "cold",
        "alpha2.test.digest",
        &digest_manifest,
        &digest_sha,
        &json!({ "allow_native": true }),
        &json!({}),
    ));
    assert!(
        crate::extract_request::handle(
            &mut cold_host,
            cold_req,
            &out,
            leaked_native_options(false)
        )
        .is_ok()
    );
    assert_eq!(cold_host.plugin_worker_pool().idle_count(), 0);
    cold_host.shutdown_plugin_workers();
}

#[cfg(unix)]
fn process_alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn process_alive(pid: &str) -> bool {
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output()
        .is_ok_and(|output| {
            let text = String::from_utf8_lossy(&output.stdout);
            text.contains(&format!(",\"{pid}\","))
        })
}

fn process_gone_within(pid: &str, wait: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < wait {
        if !process_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn warm_worker_with_blocking_destroy_delivers_result_and_host_keeps_serving() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-warm-destroy-hang");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let report = dir.join("worker-report.txt");
    let serve_args = format!(
        "--plugins native --plugin-root {} --plugin-call-timeout 20000 --plugin-warm-workers on",
        dir.display()
    );
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "6000"),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );

    let started = Instant::now();
    serving.write(&scripted_native(
        "blocking-destroy",
        &manifest,
        &sha256,
        &json!({
            "report": report,
            "sleep_at_destroy": true,
            "at_end": [{ "output": "levels", "time": 0, "values": [3, 4] }],
        }),
    ));
    let response = answer(&serving, "blocking-destroy");
    let elapsed = started.elapsed();
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["hostState"], "ready", "{response}");
    let levels = response["result"]["dataSets"]
        .as_array()
        .expect("dataSets")
        .iter()
        .find(|set| set["id"] == "levels")
        .expect("levels dataSet");
    assert_eq!(levels["values"], json!([3.0, 4.0]), "{response}");
    assert!(
        elapsed < Duration::from_secs(15),
        "request took {elapsed:?}, not the reset's grace but the call timeout"
    );

    let worker_pid = std::fs::read_to_string(&report)
        .expect("worker report")
        .lines()
        .next()
        .expect("worker pid")
        .trim()
        .to_owned();
    assert!(
        process_gone_within(&worker_pid, Duration::from_secs(5)),
        "worker {worker_pid} should exit after reset grace"
    );

    serving.write(&scripted_native(
        "after-blocking-destroy",
        &manifest,
        &sha256,
        &json!({ "at_end": [{ "output": "levels", "time": 0, "values": [5, 6] }] }),
    ));
    let follow_up = answer(&serving, "after-blocking-destroy");
    assert_eq!(follow_up["ok"], true, "{follow_up}");
    assert_eq!(follow_up["hostState"], "ready", "{follow_up}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn idle_pooled_worker_exits_when_host_retires_at_once() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-warm-retire-exit");
    let (manifest, sha256) = plugin_dir(&dir, "scripted", false, true);
    let report = dir.join("worker-report.txt");
    let serve_args = format!(
        "--plugins native --plugin-root {} --plugin-warm-workers on",
        dir.display()
    );
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "1000"),
            ("ALPHA2_TEST_REQUEST_STALL_AT", "encoder open"),
            ("ALPHA2_TEST_TERMINATION_GRACE_MS", "1000"),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
        ],
    );

    serving.write(&scripted_native(
        "warm-park",
        &manifest,
        &sha256,
        &json!({
            "report": report,
            "at_end": [{ "output": "levels", "time": 0, "values": [1, 2] }],
        }),
    ));
    let parked = answer(&serving, "warm-park");
    assert_eq!(parked["ok"], true, "{parked}");
    let worker_pid = std::fs::read_to_string(&report)
        .expect("worker report")
        .lines()
        .next()
        .expect("worker pid")
        .trim()
        .to_owned();
    assert!(
        process_alive(&worker_pid),
        "pooled worker {worker_pid} should be alive while parked"
    );

    let tone_path = dir.join("tone.wav");
    let samples = vec![0.0_f32; 48_000];
    write_float_wav(&tone_path, 48_000, &samples);
    let end = alpha2_time::TICKS_PER_SECOND;
    let export_req = json!({
        "protocolVersion": 2,
        "operation": "export",
        "requestId": "stall-export",
        "project": image_and_tone_project(end, 48_000),
        "assets": {
            "image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png"),
            "tone": tone_path,
        },
        "startTicks": 0,
        "endTicks": end,
        "frameRate": { "num": 30, "den": 1 },
        "videoCodec": "mpeg4-part2",
        "output": dir.join("out.mp4"),
    });
    serving.write(&export_req.to_string());
    let stalled = answer(&serving, "stall-export");
    assert_eq!(stalled["error"]["code"], "ENCODE_STALLED", "{stalled}");
    assert_eq!(stalled["hostState"], "draining", "{stalled}");
    assert_eq!(serving.finish(), Some(1));

    assert!(
        process_gone_within(&worker_pid, Duration::from_secs(5)),
        "pooled worker {worker_pid} survived immediate retire exit"
    );
}

#[test]
fn host_plugin_gpu_probe_is_skipped_when_disallowed_or_wasm_and_cached_on_native() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use alpha2_host_plugins::{AdapterClass, GpuBackend, GpuEnvironment, GpuPolicy, GpuProbe};

    use crate::plugin_policy::{PluginIsolation, PluginMode, PluginPolicy, Root};
    use crate::serve_io::Responder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("plugin-lazy-gpu-probe");
    let (manifest, sha256) = plugin_dir(&dir, "digest", true, true);
    let out = Responder::new(Box::new(std::io::sink()));

    let make_host = || {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let probe = GpuProbe::lazy(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            GpuEnvironment::from_parts(true, AdapterClass::Discrete, GpuBackend::Vulkan)
        });
        let host = crate::host::Host::new_cpu_with_gpu_probe(
            alpha2_render::CpuRenderer::new(1),
            std::collections::HashSet::new(),
            "test".to_owned(),
            probe,
        );
        (calls, host)
    };
    let options_for = |mode, gpu| {
        let leaked: &'static PluginPolicy = Box::leak(Box::new(PluginPolicy {
            mode,
            root: Root::Any,
            isolation: PluginIsolation::Process,
            gpu,
            warm_workers: false,
            ..PluginPolicy::DEFAULT
        }));
        crate::extract_request::ExtractOptions {
            plugins: leaked,
            ..crate::extract_request::ExtractOptions::DEFAULT
        }
    };
    let run_digest = |host: &mut crate::host::Host,
                      id: &str,
                      allow_native: bool,
                      options: crate::extract_request::ExtractOptions| {
        let req = parse_extract_request(&extract(
            id,
            "alpha2.test.digest",
            &manifest,
            &sha256,
            &json!({ "allow_native": allow_native }),
            &json!({}),
        ));
        crate::extract_request::handle(host, req, &out, options)
    };

    let (off_calls, mut off_host) = make_host();
    let off_err = run_digest(
        &mut off_host,
        "off",
        true,
        options_for(PluginMode::Off, GpuPolicy::Auto),
    )
    .expect_err("off");
    assert_eq!(off_err.code, "PLUGIN_REFUSED");
    assert_eq!(off_calls.load(Ordering::SeqCst), 0);

    let (gpu_off_calls, mut gpu_off_host) = make_host();
    run_digest(
        &mut gpu_off_host,
        "gpu-off",
        true,
        options_for(PluginMode::Native, GpuPolicy::Off),
    )
    .expect("native run with gpu off");
    assert_eq!(gpu_off_calls.load(Ordering::SeqCst), 0);

    let (native_calls, mut native_host) = make_host();
    let native_auto = options_for(PluginMode::Native, GpuPolicy::Auto);
    run_digest(&mut native_host, "wasm-under-native", false, native_auto)
        .expect("wasm run under native mode");
    assert_eq!(native_calls.load(Ordering::SeqCst), 0);

    run_digest(&mut native_host, "native-auto-1", true, native_auto)
        .expect("first native run with auto");
    assert_eq!(native_calls.load(Ordering::SeqCst), 1);

    run_digest(&mut native_host, "native-auto-2", true, native_auto)
        .expect("second native run with cached probe");
    assert_eq!(native_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn process_plugin_refuses_input_collision_and_honors_overwrite() {
    use crate::serve_io::Responder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-output-rules");
    let gain_root = dir.join("audio-gain");
    let (gain_manifest, gain_sha) =
        plugin_dir_with_kind(&gain_root, "audio-gain", "processor", false, true);
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);
    let original_input = std::fs::read(&input_wav).expect("input bytes");

    let supplied_file = dir.join("supplied.bin");
    std::fs::write(&supplied_file, b"supplied-sentinel").expect("supplied file");

    let build_req = |output: &Path, overwrite: Option<bool>, supplied: Value| {
        let mut req = json!({
            "protocolVersion": 2,
            "requestId": "proc-rules",
            "operation": "processPlugin",
            "project": audio_only_project_json(),
            "assets": { "a": input_wav },
            "plugin": {
                "manifest": gain_manifest,
                "sha256": gain_sha,
                "allow_native": true,
                "supplied": supplied
            },
            "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": 12_000 } },
            "params": { "gain": 0.5 },
            "outputs": { "audio": output }
        });
        if let Some(flag) = overwrite {
            req["overwrite"] = json!(flag);
        }
        parse_process_request(&req.to_string())
    };

    let out = Responder::new(Box::new(std::io::sink()));
    let options = leaked_native_options(false);
    let mut host = test_cpu_host();

    let asset_err = crate::process_request::handle(
        &mut host,
        build_req(&input_wav, Some(true), json!({})),
        &out,
        options,
    )
    .expect_err("output equal to asset must fail");
    assert_eq!(asset_err.code, "INVALID_REQUEST", "{asset_err:?}");
    assert_eq!(std::fs::read(&input_wav).expect("input"), original_input);

    let supplied_err = crate::process_request::handle(
        &mut host,
        build_req(
            &supplied_file,
            Some(true),
            json!({ "model": supplied_file }),
        ),
        &out,
        options,
    )
    .expect_err("output equal to supplied file must fail");
    assert_eq!(supplied_err.code, "INVALID_REQUEST", "{supplied_err:?}");
    assert_eq!(
        std::fs::read(&supplied_file).expect("supplied"),
        b"supplied-sentinel"
    );

    let existing_out = dir.join("existing.wav");
    std::fs::write(&existing_out, b"keep-me").expect("existing");
    let no_overwrite = crate::process_request::handle(
        &mut host,
        build_req(&existing_out, None, json!({})),
        &out,
        options,
    )
    .expect_err("existing output without overwrite must fail");
    assert_eq!(no_overwrite.code, "IO_ERROR", "{no_overwrite:?}");
    assert!(
        no_overwrite.message.contains("refusing to overwrite"),
        "{no_overwrite:?}"
    );
    assert_eq!(std::fs::read(&existing_out).expect("existing"), b"keep-me");

    let replaced = crate::process_request::handle(
        &mut host,
        build_req(&existing_out, Some(true), json!({})),
        &out,
        options,
    )
    .expect("overwrite true replaces existing output");
    assert_eq!(replaced["outputs"]["audio"]["kind"], "audio");
    let replaced_bytes = std::fs::read(&existing_out).expect("replaced");
    assert_ne!(replaced_bytes, b"keep-me");
    assert!(replaced_bytes.starts_with(b"RIFF"));

    host.shutdown_plugin_workers();
}

#[test]
fn process_plugin_refuses_an_output_whose_working_files_are_an_input() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-deletes-input");
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);
    let mut host = test_cpu_host();
    for reserved in ["a2partial", "a2probe1", "a2probe2"] {
        let supplied = dir.join(format!("derived.{reserved}.wav"));
        std::fs::write(&supplied, b"supplied-sentinel").expect("supplied file");
        let request = parse_process_request(
            &json!({
                "protocolVersion": 2,
                "requestId": "proc-deletes-input",
                "operation": "processPlugin",
                "project": audio_only_project_json(),
                "assets": { "a": input_wav },
                "plugin": {
                    "manifest": dir.join("never-read.json"),
                    "sha256": "00",
                    "supplied": { "model": supplied }
                },
                "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": 12_000 } },
                "params": {},
                "outputs": { "audio": dir.join("derived.wav") }
            })
            .to_string(),
        );
        let error = crate::process_request::handle(
            &mut host,
            request,
            &crate::serve_io::Responder::new(Box::new(std::io::sink())),
            leaked_native_options(false),
        )
        .expect_err("writing the output would delete the supplied file");
        assert_eq!(error.code, "INVALID_REQUEST", "{error:?}");
        assert!(
            error.message.contains(r#"the supplied resource "model""#),
            "{error:?}"
        );
        assert_eq!(
            std::fs::read(&supplied).expect("supplied"),
            b"supplied-sentinel"
        );
    }
}

#[test]
fn process_plugin_fails_empty_audio_output_and_pads_leading_silence_from_range_start() {
    use crate::serve_io::Responder;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder};
    use alpha2_native::NativeAudioDecoder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-empty-and-origin");
    let gain_root = dir.join("audio-gain");
    let (gain_manifest, gain_sha) =
        plugin_dir_with_kind(&gain_root, "audio-gain", "processor", false, true);
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let audio_project = json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "input.wav", "has_audio": true }],
        "timeline": { "tracks": [] }
    });

    let out = Responder::new(Box::new(std::io::sink()));
    let options = leaked_native_options(false);
    let mut host = test_cpu_host();

    let empty_out = dir.join("empty.wav");
    let empty_req = parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": "proc-empty-audio",
            "operation": "processPlugin",
            "project": audio_project,
            "assets": { "a": input_wav },
            "plugin": {
                "manifest": gain_manifest,
                "sha256": gain_sha,
                "allow_native": true
            },
            "input": {
                "from": "source",
                "source_id": "a",
                "range": { "start": 0, "end": 12_000 }
            },
            "params": { "gain": 0.5, "emit_nothing": true },
            "outputs": { "audio": empty_out }
        })
        .to_string(),
    );
    let empty_err = crate::process_request::handle(&mut host, empty_req, &out, options)
        .expect_err("empty audio output must fail");
    assert_eq!(empty_err.code, "EXTRACTOR_FAILED", "{empty_err:?}");
    assert!(!empty_out.exists(), "empty audio must write nothing");

    let padded_out = dir.join("padded.wav");
    let padded_req = parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": "proc-padded-audio",
            "operation": "processPlugin",
            "project": audio_project,
            "assets": { "a": input_wav },
            "plugin": {
                "manifest": gain_manifest,
                "sha256": gain_sha,
                "allow_native": true
            },
            "input": {
                "from": "source",
                "source_id": "a",
                "range": { "start": 2_400, "end": 12_000 }
            },
            "params": { "gain": 0.5, "skip_leading_samples": 480 },
            "outputs": { "audio": padded_out }
        })
        .to_string(),
    );
    let result = crate::process_request::handle(&mut host, padded_req, &out, options)
        .expect("padded audio run");
    assert_eq!(result["outputs"]["audio"]["frames"], json!(3840));

    let cancel = CancelToken::default();
    let mut decoder = NativeAudioDecoder::open(&padded_out, 48_000).expect("open padded wav");
    let mut left = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("decode") {
            DecodeEvent::Audio(block) => left.extend_from_slice(&block.channels[0]),
            DecodeEvent::EndOfStream => break,
            DecodeEvent::Video(_) | DecodeEvent::Retry => {}
        }
    }
    assert_eq!(left.len(), 3840);
    assert!(left[..480].iter().all(|&s| s == 0.0));
    assert!(left[480..].iter().any(|&s| s.abs() > 1e-4));

    host.shutdown_plugin_workers();
}

struct CancelOnPassProgress {
    request_id: String,
    buffer: Vec<u8>,
    seen_pass: usize,
    cancel_after_passes: usize,
}

impl CancelOnPassProgress {
    fn new(request_id: &str, cancel_after_passes: usize) -> Self {
        Self {
            request_id: request_id.to_owned(),
            buffer: Vec::new(),
            seen_pass: 0,
            cancel_after_passes,
        }
    }
}

impl std::io::Write for CancelOnPassProgress {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let text = String::from_utf8_lossy(&self.buffer);
        if text.contains("\"stage\":\"pass\"") {
            self.seen_pass += 1;
            if self.seen_pass >= self.cancel_after_passes {
                crate::termination::terminations().cancel_request(&self.request_id);
            }
        }
        self.buffer.clear();
        Ok(())
    }
}

fn has_partial_files(dir: &Path) -> bool {
    std::fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(Result::ok)
        .any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.contains("a2partial"))
        })
}

fn ffprobe_video_codec(path: &Path) -> Option<String> {
    let output = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn audio_only_project_json() -> Value {
    json!({
        "schema_version": 1,
        "id": "p",
        "name": "P",
        "settings": {
            "width": 64,
            "height": 64,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48_000
        },
        "sources": [{ "id": "a", "kind": "audio", "locator": "input.wav", "has_audio": true }],
        "timeline": { "tracks": [] }
    })
}

#[test]
fn process_plugin_handle_round_trips_matte_and_audio_with_codec_and_model_made_by() {
    use crate::serve_io::Responder;
    use alpha2_media::{CancelToken, ColorRange, DecodeEvent, Decoder};
    use alpha2_model::MadeByPlugin;
    use alpha2_native::NativeDecoder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-handle-ok");
    let (matte_manifest, matte_sha) = plugin_dir_with_kind(
        &dir.join("matte-box"),
        "matte-box",
        "processor",
        false,
        true,
    );
    let (gain_manifest, gain_sha) = plugin_dir_with_kind(
        &dir.join("audio-gain"),
        "audio-gain",
        "processor",
        false,
        true,
    );
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let options = leaked_native_options(false);
    let mut host = test_cpu_host();
    let sink_out = Responder::new(Box::new(std::io::sink()));

    let matte_dir = dir.join("matte-ok");
    std::fs::create_dir_all(&matte_dir).expect("matte-ok dir");
    let matte_mp4 = matte_dir.join("matte.mp4");
    let matte_req = parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": "handle-matte-ok",
            "operation": "processPlugin",
            "project": project(),
            "assets": { "v": corpus(VIDEO) },
            "plugin": { "manifest": matte_manifest, "sha256": matte_sha, "allow_native": true },
            "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": 12_000 }, "size": 128 },
            "params": {},
            "outputs": { "matte": matte_mp4 }
        })
        .to_string(),
    );
    let matte_answer = crate::process_request::handle(&mut host, matte_req, &sink_out, options)
        .expect("matte-box handle ok");
    let reported_codec = matte_answer["outputs"]["matte"]["codec"]
        .as_str()
        .expect("codec string");
    assert!(matches!(reported_codec, "vp9" | "h264" | "av1"));
    let parsed_plugin: MadeByPlugin =
        serde_json::from_value(matte_answer["madeBy"]["plugin"].clone())
            .expect("madeBy.plugin matches model MadeByPlugin");
    assert_eq!(parsed_plugin.manifest_sha256, matte_sha);
    assert_eq!(parsed_plugin.artifact_sha256.len(), 64);
    if let Some(probed) = ffprobe_video_codec(&matte_mp4) {
        assert_eq!(probed, reported_codec, "ffprobe codec must match reported");
    }

    let cancel = CancelToken::default();
    let mut reader = NativeDecoder::open(&matte_mp4).expect("decode matte");
    let frame = loop {
        match reader.decode_next(&cancel).expect("frame") {
            DecodeEvent::Video(frame) => break frame,
            DecodeEvent::EndOfStream => panic!("no matte frames"),
            DecodeEvent::Audio(_) | DecodeEvent::Retry => {}
        }
    };
    assert_eq!(frame.color.expect("color").range, ColorRange::Full);
    let y = &frame.planes[0];
    assert_eq!(y.bytes[16 * y.stride as usize + 16], 0);
    assert_eq!(y.bytes[112 * y.stride as usize + 128], 255);
    assert!(!has_partial_files(&matte_dir));

    let audio_dir = dir.join("audio-ok");
    std::fs::create_dir_all(&audio_dir).expect("audio-ok dir");
    let audio_wav = audio_dir.join("out.wav");
    let audio_req = parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": "handle-audio-ok",
            "operation": "processPlugin",
            "project": audio_only_project_json(),
            "assets": { "a": input_wav },
            "plugin": { "manifest": gain_manifest, "sha256": gain_sha, "allow_native": true },
            "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": 12_000 } },
            "params": { "gain": 0.25 },
            "outputs": { "audio": audio_wav }
        })
        .to_string(),
    );
    let audio_answer = crate::process_request::handle(&mut host, audio_req, &sink_out, options)
        .expect("audio-gain handle ok");
    let audio_plugin: MadeByPlugin =
        serde_json::from_value(audio_answer["madeBy"]["plugin"].clone())
            .expect("audio madeBy.plugin matches model MadeByPlugin");
    assert_eq!(audio_plugin.manifest_sha256, gain_sha);
    let (left, right) = decode_stereo_wav_channels(&audio_wav);
    assert_eq!(left.len(), 4800);
    assert!((left[100] - 0.2).abs() < 1e-5);
    assert!((right[100] + 0.1).abs() < 1e-5);
    assert!(!has_partial_files(&audio_dir));

    host.shutdown_plugin_workers();
}

fn assert_handle_cancelled(
    host: &mut crate::host::Host,
    req_id: &str,
    request: alpha2_host_protocol::requests::ProcessPluginHostRequest,
    options: crate::extract_request::ExtractOptions,
) {
    use crate::serve_io::Responder;

    let guard = crate::termination::terminations().begin_request(req_id);
    let cancel_out = Responder::new(Box::new(CancelOnPassProgress::new(req_id, 2)));
    let err = crate::process_request::handle(host, request, &cancel_out, options)
        .expect_err("cancelled request");
    drop(guard);
    assert_eq!(err.code, "CANCELLED", "{err:?}");
}

fn build_handle_matte_req(
    id: &str,
    manifest: &Path,
    sha: &str,
    end: i64,
    params: &Value,
    output: &Path,
) -> alpha2_host_protocol::requests::ProcessPluginHostRequest {
    parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": id,
            "operation": "processPlugin",
            "project": project(),
            "assets": { "v": corpus(VIDEO) },
            "plugin": { "manifest": manifest, "sha256": sha, "allow_native": true },
            "input": { "from": "source", "source_id": "v", "range": { "start": 0, "end": end }, "size": 128 },
            "params": params,
            "outputs": { "matte": output }
        })
        .to_string(),
    )
}

fn build_handle_audio_req(
    id: &str,
    input_wav: &Path,
    manifest: &Path,
    sha: &str,
    end: i64,
    params: &Value,
    output: &Path,
) -> alpha2_host_protocol::requests::ProcessPluginHostRequest {
    parse_process_request(
        &json!({
            "protocolVersion": 2,
            "requestId": id,
            "operation": "processPlugin",
            "project": audio_only_project_json(),
            "assets": { "a": input_wav },
            "plugin": { "manifest": manifest, "sha256": sha, "allow_native": true },
            "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": end } },
            "params": params,
            "outputs": { "audio": output }
        })
        .to_string(),
    )
}

#[test]
fn process_plugin_handle_cleans_up_on_plugin_failure_and_cancel() {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::plugins::process_plugin_handle_cleans_up_on_plugin_failure_and_cancel_alone",
            "--ignored",
            "--test-threads=1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "run by process_plugin_handle_cleans_up_on_plugin_failure_and_cancel in a process of its own"]
fn process_plugin_handle_cleans_up_on_plugin_failure_and_cancel_alone() {
    use crate::serve_io::Responder;

    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-handle-fail-cancel");
    let (matte_manifest, matte_sha) = plugin_dir_with_kind(
        &dir.join("matte-box"),
        "matte-box",
        "processor",
        false,
        true,
    );
    let (gain_manifest, gain_sha) = plugin_dir_with_kind(
        &dir.join("audio-gain"),
        "audio-gain",
        "processor",
        false,
        true,
    );
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);

    let options = leaked_native_options(false);
    let mut host = test_cpu_host();
    let sink_out = Responder::new(Box::new(std::io::sink()));

    let fail_dir = dir.join("fail");
    let cancel_dir = dir.join("cancel");
    std::fs::create_dir_all(&fail_dir).expect("fail dir");
    std::fs::create_dir_all(&cancel_dir).expect("cancel dir");

    let fail_matte = fail_dir.join("matte.mp4");
    let matte_err = crate::process_request::handle(
        &mut host,
        build_handle_matte_req(
            "handle-matte-fail",
            &matte_manifest,
            &matte_sha,
            12_000,
            &json!({ "fail_at": 1 }),
            &fail_matte,
        ),
        &sink_out,
        options,
    )
    .expect_err("matte failure");
    assert_eq!(matte_err.code, "EXTRACTOR_FAILED", "{matte_err:?}");

    let fail_audio = fail_dir.join("audio.wav");
    let audio_err = crate::process_request::handle(
        &mut host,
        build_handle_audio_req(
            "handle-audio-fail",
            &input_wav,
            &gain_manifest,
            &gain_sha,
            12_000,
            &json!({ "gain": 0.5, "fail_at": 1 }),
            &fail_audio,
        ),
        &sink_out,
        options,
    )
    .expect_err("audio failure");
    assert_eq!(audio_err.code, "EXTRACTOR_FAILED", "{audio_err:?}");
    assert!(!fail_matte.exists() && !fail_audio.exists() && !has_partial_files(&fail_dir));

    let cancel_matte = cancel_dir.join("matte.mp4");
    assert_handle_cancelled(
        &mut host,
        "handle-matte-cancel",
        build_handle_matte_req(
            "handle-matte-cancel",
            &matte_manifest,
            &matte_sha,
            24_000,
            &json!({}),
            &cancel_matte,
        ),
        options,
    );

    let cancel_audio = cancel_dir.join("audio.wav");
    assert_handle_cancelled(
        &mut host,
        "handle-audio-cancel",
        build_handle_audio_req(
            "handle-audio-cancel",
            &input_wav,
            &gain_manifest,
            &gain_sha,
            24_000,
            &json!({ "gain": 0.5 }),
            &cancel_audio,
        ),
        options,
    );
    assert!(!cancel_matte.exists() && !cancel_audio.exists() && !has_partial_files(&cancel_dir));

    host.shutdown_plugin_workers();
}

#[test]
fn process_plugin_refuses_an_existing_output_before_the_processor_runs() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-existing-early");
    let (manifest, sha) = plugin_dir_with_kind(
        &dir.join("audio-gain"),
        "audio-gain",
        "processor",
        false,
        true,
    );
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);
    let existing = dir.join("existing.wav");
    std::fs::write(&existing, b"keep-me").expect("existing");
    let captured = crate::serve_io::Captured::default();
    let mut host = test_cpu_host();
    let refused = crate::process_request::handle(
        &mut host,
        build_handle_audio_req(
            "existing-early",
            &input_wav,
            &manifest,
            &sha,
            12_000,
            &json!({ "gain": 0.5 }),
            &existing,
        ),
        &captured.responder(),
        leaked_native_options(false),
    )
    .expect_err("an existing output without overwrite");
    host.shutdown_plugin_workers();
    let progress = crate::serve_io::messages_of(&captured.bytes())
        .into_iter()
        .map(|(header, _)| header)
        .filter(|message| message["type"] == "progress")
        .collect::<Vec<_>>();
    assert!(
        refused.message.contains("refusing to overwrite"),
        "{refused:?}"
    );
    assert_eq!(std::fs::read(&existing).expect("existing"), b"keep-me");
    assert!(
        progress.is_empty(),
        "the processor ran before the refusal: {progress:?}"
    );
}

fn process_progress(captured: &crate::serve_io::Captured) -> Vec<Value> {
    crate::serve_io::messages_of(&captured.bytes())
        .into_iter()
        .map(|(header, _)| header)
        .filter(|message| message["type"] == "progress")
        .collect()
}

#[test]
fn process_plugin_claims_its_outputs_before_the_plugin_loads() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("process-claim-early");
    let (manifest, sha) = plugin_dir_with_kind(
        &dir.join("audio-gain"),
        "audio-gain",
        "processor",
        false,
        true,
    );
    let input_wav = dir.join("input.wav");
    write_stereo_test_wav(&input_wav);
    let options = leaked_native_options(false);
    let mut host = test_cpu_host();
    let run = |host: &mut Host, id: &str, sha: &str, output: &Path| {
        let captured = crate::serve_io::Captured::default();
        let result = crate::process_request::handle(
            host,
            build_handle_audio_req(
                id,
                &input_wav,
                &manifest,
                sha,
                12_000,
                &json!({ "gain": 0.5 }),
                output,
            ),
            &captured.responder(),
            options,
        );
        (result, process_progress(&captured))
    };

    let unloaded = dir.join("unloaded");
    std::fs::create_dir_all(&unloaded).expect("folder");
    let (refused, _) = run(
        &mut host,
        "bad-hash",
        &"0".repeat(64),
        &unloaded.join("out.wav"),
    );
    refused.expect_err("a plugin whose hash does not match");
    assert!(!has_partial_files(&unloaded), "the claim is gone");
    assert!(!unloaded.join("out.wav").exists());

    let held = dir.join("held.wav");
    let claim = alpha2_native::PartialOutput::claim(
        &alpha2_native::OutputTarget {
            path: held.clone(),
            existing: alpha2_native::ExistingOutput::Refuse,
        },
        alpha2_native::SeekNeed::Required,
    )
    .expect("another run holds the output");
    let (busy, progress) = run(&mut host, "busy", &sha, &held);
    drop(claim);
    let busy = busy.expect_err("the output is in use");
    assert_eq!(busy.code, "OUTPUT_IN_USE", "{busy:?}");
    assert!(progress.is_empty(), "the processor ran: {progress:?}");

    let (missing, progress) = run(
        &mut host,
        "missing",
        &sha,
        &dir.join("absent").join("out.wav"),
    );
    missing.expect_err("the output folder does not exist");
    assert!(progress.is_empty(), "the processor ran: {progress:?}");
    host.shutdown_plugin_workers();
}

#[test]
fn a_manifest_that_arrives_slowly_does_not_retire_the_host() {
    use super::https_server::{HttpsServer, TestRequest, TestResponse};
    use super::requests::{SERVE_CHILD, ServeChild};
    let directory = scratch_directory("slow-manifest");
    let body = br#"{"not": "a manifest of ours"}"#.to_vec();
    let pinned = sha256_hex(&body);
    let server = HttpsServer::start_paced(
        move |_: &TestRequest| {
            let mut response = TestResponse::status(200);
            response.body.clone_from(&body);
            response
        },
        (15, Duration::from_millis(400)),
    );
    let root = directory.join("root.der");
    std::fs::write(&root, server.root()).expect("root");
    let serve_args = format!(
        "--plugins wasm --plugin-origins {} --plugin-private-addresses allow",
        server.origin()
    );
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_TEST_REQUEST_STALL_MS", "4000"),
            ("ALPHA2_TEST_SERVE_ARGS", &serve_args),
            ("ALPHA2_TEST_TRUST_ROOT", root.to_str().expect("utf-8")),
            ("ALPHA2_RENDERER", "cpu"),
        ],
    );
    assert_eq!(serving.message(Duration::from_secs(30))["state"], "ready");
    serving.write(
        &json!({
            "protocolVersion": 2, "requestId": "slow", "operation": "extract",
            "project": project(), "assets": {"v": directory.join("v.mp4")},
            "plugin": {"manifest": server.url("/p/manifest.json"), "sha256": pinned},
            "request": {
                "extractor": "alpha2.test.digest", "version": 1,
                "input": {"from": "source", "source_id": "v", "range": {"start": 0, "end": 4000}},
                "outputs": {"digest": "d"},
            },
        })
        .to_string(),
    );
    let answer = loop {
        let message = serving.message(Duration::from_secs(60));
        if message["requestId"] == "slow" {
            break message;
        }
    };
    assert_eq!(answer["error"]["code"], "PLUGIN_LOAD_FAILED", "{answer}");
    assert_eq!(answer["hostState"], "ready", "{answer}");
    assert_eq!(serving.finish(), Some(0));
}
