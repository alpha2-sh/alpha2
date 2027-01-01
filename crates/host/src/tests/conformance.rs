//! `ALPHA2_UPDATE_GOLDENS=1` rewrites the pinned hashes.

use std::time::Duration;

use super::requests::{SERVE_CHILD, ServeChild};
use super::*;
use alpha2_engine::extract::fixtures::{digest_values, fnv1a};
use alpha2_test_support::extract::{data_hash, pack_plugin};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn table_path() -> PathBuf {
    root().join("tests/cases/surface-conformance.json")
}

fn assets(case: &Value) -> Value {
    let paths = case["assets"]
        .as_object()
        .expect("assets")
        .iter()
        .map(|(id, path)| (id.clone(), json!(root().join(path.as_str().expect("path")))))
        .collect::<serde_json::Map<_, _>>();
    Value::Object(paths)
}

/// Answers each step of `id` as the digest fixture does, until the response.
fn digest_client(serving: &mut ServeChild, id: &str) -> Value {
    loop {
        let (message, attachments) = serving.message_with_attachments(Duration::from_secs(300));
        if message["requestId"] != id || message["type"] == "progress" {
            continue;
        }
        if message["type"] != "extract.step" {
            return message;
        }
        let delivered = match message["step"].as_str() {
            Some("video") => Some(&message["time"]),
            Some("audio") => Some(&message["start"]),
            _ => None,
        };
        let emits = delivered.map_or_else(
            || json!([]),
            |time| {
                let [hi, lo] = digest_values(fnv1a(attachments.iter().copied()));
                json!([{ "output": "digest", "time": time, "values": [hi, lo] }])
            },
        );
        serving.write(
            &json!({ "protocolVersion": 2, "operation": "extract.ack", "requestId": id,
                                "seq": message["seq"], "emits": emits })
            .to_string(),
        );
    }
}

/// The source digest run in process over the host-core reader.
fn in_process(table: &Value, case: &Value) -> Value {
    let project = Project::from_json(
        &table["projects"][case["project"].as_str().expect("project")].to_string(),
    )
    .expect("project");
    let request: alpha2_engine::extract::ExtractRequest =
        serde_json::from_value(case["request"].clone()).expect("request");
    let descriptor: alpha2_engine::extract::Descriptor =
        serde_json::from_value(case["extractor"]["client"].clone()).expect("descriptor");
    let mut extractor = alpha2_engine::extract::fixtures::Digest::new(descriptor.input);
    let renderer = alpha2_render::CpuRenderer::new(1);
    let source_id = case["request"]["input"]["source_id"]
        .as_str()
        .expect("source_id");
    let path = assets(case)[source_id].as_str().expect("path").to_owned();
    let (video, audio) = if case["extractor"]["client"]["input"]["media"] == "audio" {
        let rate = request
            .input
            .sample_rate
            .unwrap_or(project.settings.sample_rate);
        let decoder = alpha2_native::NativeAudioDecoder::open_stream(
            PathBuf::from(path),
            rate,
            request.input.stream,
        )
        .expect("decoder");
        let reader = alpha2_host_pipeline::extract::AudioReader::new(
            decoder,
            SourceId::new(source_id).expect("id"),
            rate,
            alpha2_media::CancelToken::default(),
        );
        (None, Some(reader))
    } else {
        let reader = crate::extract_request::source_video_reader(
            &project,
            &SourceId::new(source_id).expect("id"),
            PathBuf::from(path),
            &request.input,
            &alpha2_media::CancelToken::default(),
        )
        .expect("reader");
        (Some(reader), None)
    };
    let mut supplier = alpha2_host_pipeline::extract::ReaderSupplier::new(&renderer, video, audio);
    let sets = alpha2_host_pipeline::extract::run(
        &project,
        request,
        &mut extractor,
        &mut supplier,
        None,
        &mut |_| Ok(()),
    )
    .expect("run");
    serde_json::to_value(sets).expect("json")
}

#[test]
fn every_extract_case_hashes_as_pinned_on_every_path() {
    let _gpu = gpu_test_lock();
    let dir = scratch_directory("conformance");
    let mut table: Value =
        serde_json::from_slice(&std::fs::read(table_path()).expect("the table")).expect("json");
    // Pack before the host starts, because a cold plugin build outlasts its idle timeout.
    let mut plugins = HashMap::new();
    for case in table["extract"].as_array().expect("extract cases") {
        if let Some(plugin) = case["extractor"]["plugin"].as_str() {
            plugins
                .entry(plugin.to_owned())
                .or_insert_with(|| pack_plugin(&root(), &dir, plugin));
        }
    }
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            ("ALPHA2_RENDERER", "cpu"),
            (
                "ALPHA2_PLUGIN_CACHE",
                dir.join("cache").to_str().expect("utf-8"),
            ),
            ("ALPHA2_TEST_SERVE_ARGS", "--plugin-root any"),
        ],
    );
    let mut stale = Vec::new();
    let snapshot = table.clone();
    for case in table["extract"].as_array_mut().expect("extract cases") {
        let name = case["name"].as_str().expect("name").to_owned();
        let mut line = json!({ "protocolVersion": 2, "requestId": name, "operation": "extract",
                               "project": snapshot["projects"][case["project"].as_str().expect("project")],
                               "assets": assets(case), "request": case["request"] });
        if let Some(plugin) = case["extractor"]["plugin"].as_str() {
            let (manifest, sha256) = &plugins[plugin];
            line["plugin"] = json!({ "manifest": manifest, "sha256": sha256 });
            serving.write(&line.to_string());
        } else {
            line["descriptor"] = case["extractor"]["client"].clone();
            serving.write(&line.to_string());
        }
        let answer = digest_client(&mut serving, &name);
        if let Some(refused) = case["refused"].as_str() {
            assert_eq!(
                answer["error"]["code"], "INVALID_REQUEST",
                "{name}: {answer}"
            );
            let message = answer["error"]["message"].as_str().unwrap_or_default();
            assert!(message.contains(refused), "{name}: {answer}");
            continue;
        }
        assert_eq!(answer["ok"], true, "{name}: {answer}");
        let found = data_hash(&answer["result"]["dataSets"]);
        if case["request"]["input"]["from"] == "source" && case["extractor"]["client"].is_object() {
            assert_eq!(
                data_hash(&in_process(&snapshot, case)),
                found,
                "{name} in process"
            );
        }
        if case["sha256"] != found.as_str() {
            stale.push(name);
            case["sha256"] = json!(found);
        }
    }
    assert_eq!(serving.finish(), Some(0));
    if env::var_os("ALPHA2_UPDATE_GOLDENS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        let mut text = serde_json::to_string_pretty(&table).expect("json");
        text.push('\n');
        std::fs::write(table_path(), text).expect("write the table");
        return;
    }
    assert!(
        stale.is_empty(),
        "stale extract cases {stale:?}; rerun with ALPHA2_UPDATE_GOLDENS=1"
    );
}

#[test]
fn a_backward_pass_over_a_part_of_a_source_reads_the_frames_of_a_forward_one() {
    let _gpu = gpu_test_lock();
    let table: Value =
        serde_json::from_slice(&std::fs::read(table_path()).expect("the table")).expect("json");
    let case = table["extract"]
        .as_array()
        .expect("extract cases")
        .iter()
        .find(|case| case["name"] == "digest-source-h264-bt709-copy")
        .expect("the case");
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_RENDERER", "cpu")]);
    let mut samples = |id: &str, passes: Value| {
        let mut request = case["request"].clone();
        request["input"]["range"] = json!({ "start": 0, "end": 20_000 });
        request["input"]["passes"] = passes;
        serving.write(
            &json!({ "protocolVersion": 2, "requestId": id, "operation": "extract",
                     "project": table["projects"][case["project"].as_str().expect("project")],
                     "assets": assets(case), "descriptor": case["extractor"]["client"],
                     "request": request })
            .to_string(),
        );
        let answer = digest_client(&mut serving, id);
        assert_eq!(answer["ok"], true, "{id}: {answer}");
        let sets: Vec<alpha2_model::DataSet> =
            serde_json::from_value(answer["result"]["dataSets"].clone()).expect("data sets");
        let alpha2_model::DataValues::Scalars(found) = sets[0].values.clone() else {
            panic!("scalars: {answer}")
        };
        found
    };
    let forward = samples("forward", json!([{ "start": 0, "direction": "forward" }]));
    let backward = samples(
        "backward",
        json!([{ "start": 19_999, "direction": "backward" }]),
    );
    assert_eq!(forward.times.len(), 5);
    assert_eq!(backward, forward);
    assert_eq!(serving.finish(), Some(0));
}
