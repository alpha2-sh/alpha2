//! The packed transcribe plugin, in process and in a worker; needs the models
//! `ALPHA2_TEST_WHISPER_MODEL` and `ALPHA2_TEST_WHISPER_MODEL_MULTILINGUAL` name, and fails instead
//! of skipping without them when `ALPHA2_TEST_WHISPER_REQUIRED` is set.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use alpha2_engine::extract::{
    ExtractRequest, ExtractSession, Need, PluginManifest, SuppliedAudio, SuppliedFrame, Supplier,
    WASM_TARGET, drive,
};
use alpha2_first_party_plugins::{
    MANIFEST_SHA256, Packed, isolated, isolated_warm, native_allowed, packed, probed_gpu,
};
use alpha2_host_plugins::{
    GpuPolicy, LoadRequest, Policy, ResourceRoot, TARGET, WorkerPool, codes, load, parse_manifest,
    sha256_hex,
};
use alpha2_media::CancelToken;
use alpha2_model::{DataSet, DataValues, DataWord, Project, SuppliedFile, group_words};
use serde_json::{Value, json};

const RATE: i64 = 16_000;
const GAPS_MS: [i64; 7] = [500, 300, 450, 600, 900, 1500, 700];
const SPOKEN: &str = "so too it is better to recapture an army and hence to fight and conquer in \
    all your battles is to prevent the junction of the enemy's forces policy of all is to besiege \
    walled the preparation of mantlets movable shelters will launch his men to the assault like \
    swarming ants";
const NEAR_TICKS: i64 = 18_000;

static ONE_MODEL_AT_A_TIME: Mutex<()> = Mutex::new(());

fn ticks(sample: i64) -> i64 {
    sample * 120_000 / RATE
}

fn model_from(variable: &str) -> Option<PathBuf> {
    let path = std::env::var_os(variable).map(PathBuf::from);
    if path.is_none() {
        assert!(
            std::env::var_os("ALPHA2_TEST_WHISPER_REQUIRED").is_none(),
            "ALPHA2_TEST_WHISPER_REQUIRED is set but {variable} is not"
        );
        eprintln!("{variable} is not set; skipped");
    }
    path
}

fn packed_manifest() -> PluginManifest {
    parse_manifest(
        &std::fs::read_to_string(packed("transcribe").join("manifest.json")).expect("manifest"),
    )
    .expect("manifest")
}

fn wav(path: &Path) -> Vec<f32> {
    std::fs::read(path).expect("wav")[44..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0)
        .collect()
}

fn fixture() -> (Vec<f32>, Vec<(i64, i64)>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/first-party/silence/tests/fixtures");
    let meta: Value =
        serde_json::from_slice(&std::fs::read(dir.join("speech.json")).expect("json"))
            .expect("json");
    let speech = wav(&dir.join("speech.wav"));
    let phrases = meta["phrases"].as_array().expect("phrases");
    let length = |samples: &Vec<f32>| i64::try_from(samples.len()).expect("small");
    let mut samples = Vec::new();
    let mut spans = Vec::new();
    for (index, gap) in GAPS_MS.iter().enumerate() {
        samples.resize(
            samples.len() + usize::try_from(gap * RATE / 1000).expect("gap"),
            0.0,
        );
        if let Some(phrase) = phrases.get(index) {
            let at =
                |key: &str| usize::try_from(phrase[key].as_u64().expect("bound")).expect("small");
            let start = ticks(length(&samples));
            samples.extend_from_slice(&speech[at("start")..at("end")]);
            spans.push((start, ticks(length(&samples))));
        }
    }
    (samples, spans)
}

struct Audio<'a>(&'a [f32]);

impl Supplier for Audio<'_> {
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
        let samples = (0..i64::from(*frames))
            .map(|offset| {
                usize::try_from(start_sample + offset)
                    .ok()
                    .and_then(|at| self.0.get(at))
                    .copied()
                    .unwrap_or(0.0)
            })
            .collect();
        Ok(SuppliedAudio {
            speakers: alpha2_media::SpeakerLayout::MONO,
            samples,
        })
    }
}

fn project(duration: i64) -> Project {
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 640, "height": 360, "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "a", "kind": "audio", "locator": "a.wav" }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "audio", "clips": [{
                "id": "au", "source_id": "a",
                "timeline_range": { "start": 0, "end": duration }, "source_range": { "start": 0, "end": duration } }] }] }
        })
        .to_string(),
    )
    .expect("project")
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn accuracy(heard: &[&str], spoken: &[&str]) -> f64 {
    let heard: Vec<String> = heard.iter().map(|word| normalized(word)).collect();
    let spoken: Vec<String> = spoken.iter().map(|word| normalized(word)).collect();
    let mut row: Vec<usize> = (0..=spoken.len()).collect();
    for word in &heard {
        let mut diagonal = row[0];
        row[0] += 1;
        for (at, expected) in spoken.iter().enumerate() {
            let substituted = diagonal + usize::from(word != expected);
            diagonal = row[at + 1];
            row[at + 1] = substituted.min(row[at] + 1).min(row[at + 1] + 1);
        }
    }
    let errors = u32::try_from(row[spoken.len()]).expect("small");
    let words = u32::try_from(spoken.len()).expect("small");
    1.0 - f64::from(errors) / f64::from(words)
}

fn transcribe(
    model: &Path,
    samples: &[f32],
    policy: &Policy,
) -> (Vec<DataWord>, Vec<SuppliedFile>) {
    transcribe_on("auto", model, samples, policy)
}

fn transcribe_on(
    device: &str,
    model: &Path,
    samples: &[f32],
    policy: &Policy,
) -> (Vec<DataWord>, Vec<SuppliedFile>) {
    let _alone = ONE_MODEL_AT_A_TIME
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let params = json!({ "device": device });
    let manifest = packed_manifest();
    let supplied = BTreeMap::from([("model".to_owned(), model.to_owned())]);
    let mut plugin = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: params.as_object().expect("object"),
            supplied: &supplied,
        },
        policy,
        &mut Packed("transcribe"),
        &CancelToken::default(),
    )
    .expect("plugin loads");
    let duration = ticks(i64::try_from(samples.len()).expect("small"));
    let request: ExtractRequest = serde_json::from_value(json!({
        "extractor": "alpha2.transcribe", "version": 1, "params": params,
        "input": { "from": "source", "source_id": "a", "range": { "start": 0, "end": duration } },
        "outputs": { "words": "transcript" }
    }))
    .expect("request");
    let session =
        ExtractSession::new(&project(duration), &manifest.descriptor, request).expect("session");
    let started = Instant::now();
    let run = drive(session, &mut plugin, &mut Audio(samples));
    let took = started.elapsed().as_secs_f64();
    eprintln!("device {device}: {took:.2} s");
    let set: DataSet = run.expect("run").remove(0);
    let DataValues::Words(words) = set.values else {
        panic!("words");
    };
    (words, plugin.made_by().supplied)
}

#[test]
#[ignore = "the plugin worker the isolation tests start"]
fn run_as_worker() {
    alpha2_first_party_plugins::run_as_worker();
}

#[test]
fn the_transcribe_plugin_writes_the_fixture_s_words_near_their_phrases() {
    let Some(model) = model_from("ALPHA2_TEST_WHISPER_MODEL") else {
        return;
    };
    let (samples, spans) = fixture();
    let model_bytes = std::fs::read(&model).expect("model");
    let in_process = Policy {
        resource_root: ResourceRoot::Any,
        ..native_allowed()
    };
    let in_a_worker = Policy {
        resource_root: ResourceRoot::Any,
        ..isolated()
    };
    let (words, read) = transcribe(&model, &samples, &in_process);
    let heard: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
    let accuracy = accuracy(&heard, &SPOKEN.split(' ').collect::<Vec<_>>());
    eprintln!("word accuracy {accuracy:.3}: {heard:?}");
    assert!(accuracy >= 0.9, "{accuracy}");
    for word in &words {
        let (start, end) = (word.start.ticks(), word.end.ticks());
        assert!(
            spans
                .iter()
                .any(|(from, to)| from - NEAR_TICKS <= start && end <= to + NEAR_TICKS),
            "{word:?} lies in no phrase of {spans:?}"
        );
        assert_eq!(word.speaker, None);
    }
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].name, "model");
    assert_eq!(
        read[0].bytes,
        u64::try_from(model_bytes.len()).expect("small")
    );
    assert_eq!(read[0].sha256, sha256_hex(&model_bytes));
    let (isolated_words, isolated_read) = transcribe(&model, &samples, &in_a_worker);
    assert_eq!(isolated_words, words);
    assert_eq!(isolated_read, read);
}

#[test]
fn a_gpu_in_a_warm_worker_hears_what_its_cpu_heard() {
    let Some(model) = model_from("ALPHA2_TEST_WHISPER_MODEL") else {
        return;
    };
    let gpu = probed_gpu();
    if !gpu.allowed {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareGpu,
            "no hardware GPU available"
        );
        return;
    }
    let (samples, _) = fixture();
    let pool = WorkerPool::new();
    let policy = Policy {
        resource_root: ResourceRoot::Any,
        ..isolated_warm(&pool, gpu, GpuPolicy::Auto)
    };
    let texts = |device: &str| -> Vec<String> {
        let (words, _) = transcribe_on(device, &model, &samples, &policy);
        assert_eq!(pool.idle_count(), 1);
        words.into_iter().map(|word| word.text).collect()
    };
    let (cpu, first, warm) = (texts("cpu"), texts("auto"), texts("auto"));
    assert_eq!(warm, first);
    let [first_words, cpu_words] =
        [&first, &cpu].map(|words| words.iter().map(String::as_str).collect::<Vec<_>>());
    let alike = accuracy(&first_words, &cpu_words);
    assert!(alike >= 0.95, "{alike}: {first:?}, on the CPU {cpu:?}");
    pool.shutdown();
}

#[test]
fn unspaced_words_make_cues_without_spaces() {
    let Some(model) = model_from("ALPHA2_TEST_WHISPER_MODEL_MULTILINGUAL") else {
        return;
    };
    let speech = wav(&Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/first-party/transcribe/tests/fixtures/japanese.wav"));
    let in_process = Policy {
        resource_root: ResourceRoot::Any,
        ..native_allowed()
    };
    let (words, _) = transcribe(&model, &speech, &in_process);
    let spoken: String = words.iter().map(|word| word.text.as_str()).collect();
    for most in [12, 24] {
        let cues = group_words(&words, most);
        let texts: Vec<_> = cues.iter().map(|cue| cue.text.text()).collect();
        assert!(texts.len() > 1, "{texts:?}");
        assert_eq!(texts.concat(), spoken, "{texts:?}");
        assert!(
            texts
                .iter()
                .all(|text| text.chars().count() <= most as usize),
            "{texts:?}"
        );
    }
}

#[test]
fn the_packed_manifest_offers_native_artifacts_only_which_need_native_code_allowed() {
    let manifest = packed_manifest();
    assert!(
        manifest
            .artifacts
            .iter()
            .all(|artifact| artifact.target != WASM_TARGET),
        "{:?}",
        manifest.artifacts
    );
    assert!(
        manifest
            .artifacts
            .iter()
            .any(|artifact| artifact.target == TARGET),
        "{:?}",
        manifest.artifacts
    );
    let refused = load(
        LoadRequest {
            manifest: &manifest,
            manifest_sha256: MANIFEST_SHA256,
            params: &serde_json::Map::new(),
            supplied: &BTreeMap::new(),
        },
        &Policy::default(),
        &mut Packed("transcribe"),
        &CancelToken::default(),
    )
    .expect_err("refused");
    assert_eq!(refused.code, codes::NATIVE_REFUSED, "{refused}");
    let about = manifest.about.as_ref().expect("about");
    assert_eq!(about.name, "Transcribe");
    assert_eq!(manifest.descriptor.outputs[0].label(), Some("Words"));
}

#[test]
fn the_packed_notices_carry_the_licence_of_the_whisper_cpp_sources() {
    let text = std::fs::read_to_string(packed("transcribe").join("THIRD_PARTY_NOTICES.txt"))
        .expect("notices");
    let at = text.find("\nwhisper-rs-sys ").expect("whisper-rs-sys");
    for crate_name in ["unicode-linebreak", "unicode-segmentation"] {
        assert!(text.contains(&format!("\n{crate_name} ")), "{crate_name}");
    }
    let licence = text[at..]
        .find("--- whisper.cpp/LICENSE")
        .expect("its licence")
        + at;
    assert!(text[licence..].contains("The ggml authors"), "{text}");
}
