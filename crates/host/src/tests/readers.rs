use super::requests::{SERVE_CHILD, ServeChild};
use super::*;
use crate::reader_policy::TEST_PROGRAM_ENV;

fn svg(directory: &Path, name: &str, fault: &str) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(
        &path,
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48"><!-- A2FAULT {fault} --><rect width="40" height="30" fill="red"/></svg>"#
        ),
    )
    .expect("svg");
    path
}

fn project() -> Value {
    json!({
        "schema_version": 1, "id": "readers", "name": "Readers",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [{"id": "logo", "locator": "asset://logo", "kind": "image", "provider": {"format": "svg"}}],
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
            {"id": "a", "source_id": "logo",
             "timeline_range": {"start": 0, "end": 48_000},
             "source_range": {"start": 0, "end": 48_000}}
        ]}]}
    })
}

fn export(id: &str, logo: &Path) -> String {
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "export",
        "project": project(),
        "assets": {"logo": logo},
        "startTicks": 0, "endTicks": 48_000,
        "frameRate": {"num": 10, "den": 1},
        "videoCodec": "mpeg4-part2",
        "output": logo.with_file_name(format!("{id}.mp4")),
        "overwrite": true,
    })
    .to_string()
}

fn still(id: &str, logo: &Path) -> String {
    json!({
        "protocolVersion": 2, "requestId": id, "operation": "still",
        "project": project(),
        "assets": {"logo": logo},
        "stills": [{"time": 0, "output": logo.with_file_name(format!("{id}.png"))}],
        "overwrite": true,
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

fn serve(arguments: &str) -> ServeChild {
    ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_SERVE_ARGS", arguments)])
}

const SMALL_MEMORY: u64 = 96 << 20;

#[test]
fn a_source_that_ends_its_reader_fails_its_request_and_the_host_serves_on() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-faults");
    let mut serving = serve(&format!("--reader-memory-limit {SMALL_MEMORY}"));
    let mut hasty = serve("--reader-call-timeout 500");
    let sound = svg(&directory, "sound.svg", "never");
    for step in ["open", "render"] {
        for (fault, code, ended) in [
            ("overflow", "INVALID_INPUT", "crashed"),
            ("abort", "INVALID_INPUT", "crashed"),
            ("exit", "INVALID_INPUT", "crashed"),
            ("allocate", "RESOURCE_LIMIT", "memory-limit"),
            ("loop", "RESOURCE_LIMIT", "time-limit"),
        ] {
            let host = if fault == "loop" {
                &mut hasty
            } else {
                &mut serving
            };
            let file = svg(
                &directory,
                &format!("{step}-{fault}.svg"),
                &format!("{step} {fault}"),
            );
            for (id, request) in [
                (
                    format!("export-{step}-{fault}"),
                    export as fn(&str, &Path) -> String,
                ),
                (format!("still-{step}-{fault}"), still),
            ] {
                host.write(&request(&id, &file));
                let answered = answer(host, &id);
                let error = &answered["error"];
                assert_eq!(error["code"], code, "{answered}");
                assert_eq!(error["details"]["reader"]["ended"], ended, "{answered}");
                let message = error["message"].as_str().expect("a message");
                assert!(message.contains("extension source logo"), "{answered}");
                assert_eq!(answered["hostState"], "ready", "{answered}");
            }
            let id = format!("sound-{step}-{fault}");
            host.write(&export(&id, &sound));
            let answered = answer(host, &id);
            assert_eq!(answered["ok"], true, "{answered}");
        }
    }
    assert_eq!(serving.finish(), Some(0));
    assert_eq!(hasty.finish(), Some(0));
}

#[test]
fn a_request_beside_a_crashing_source_finishes() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-beside");
    let mut serving = serve("--max-running 2");
    serving.write(&export(
        "slow",
        &svg(&directory, "slow.svg", "render sleep 1500"),
    ));
    serving.write(&export(
        "crash",
        &svg(&directory, "crash.svg", "render abort"),
    ));
    let mut answers = std::collections::BTreeMap::new();
    while answers.len() < 2 {
        let message = serving.message(Duration::from_secs(120));
        if message.get("ok").is_some() {
            answers.insert(message["requestId"].to_string(), message);
        }
    }
    assert_eq!(answers["\"slow\""]["ok"], true, "{answers:?}");
    assert_eq!(answers["\"crash\""]["error"]["code"], "INVALID_INPUT");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_slow_reader_outlasts_the_request_stall_limit() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-slow");
    let mut serving = ServeChild::start(SERVE_CHILD, &[("ALPHA2_TEST_REQUEST_STALL_MS", "1500")]);
    for (step, request) in [
        ("open", export as fn(&str, &Path) -> String),
        ("render", export),
        ("open", still),
        ("render", still),
    ] {
        serving.write(&request(
            step,
            &svg(&directory, "slow.svg", &format!("{step} sleep 5000")),
        ));
        let answered = answer(&serving, step);
        assert_eq!(answered["ok"], true, "{step}: {answered}");
        assert_eq!(answered["hostState"], "ready", "{answered}");
    }
    assert_eq!(serving.finish(), Some(0));
}

#[test]
#[cfg(feature = "extensions")]
fn a_file_of_a_document_that_stops_answering_is_a_decode_stall() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-hanging-file");
    let logo = directory.join("logo.svg");
    std::fs::write(
        &logo,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48"><image href="picture.png" width="64" height="48"/></svg>"#,
    )
    .expect("svg");
    let picture = corpus("cross_topology_parity.png");
    let copy = directory.join("picture.png");
    std::fs::copy(picture, &copy).expect("picture");
    for (name, thread, request) in [
        (
            "logo.svg",
            "alpha2-decode",
            export as fn(&str, &Path) -> String,
        ),
        ("picture.png", "alpha2-decode", export),
        ("picture.png", "", still),
    ] {
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_GPU_TIMEOUT_MS", "2000"),
                ("ALPHA2_TEST_READ_HANGS", name),
                ("ALPHA2_TEST_READ_HANGS_ON", thread),
                ("ALPHA2_TEST_REQUEST_STALL_MS", "6000"),
                ("ALPHA2_TEST_TERMINATION_GRACE_MS", "1000"),
            ],
        );
        let mut request: Value = serde_json::from_str(&request("hangs", &logo)).expect("a request");
        request["resources"] = json!({"logo": {"picture.png": copy}});
        serving.write(&request.to_string());
        let answered = answer(&serving, "hangs");
        assert_eq!(
            answered["error"]["code"], "DECODE_STALLED",
            "{name}: {answered}"
        );
        assert_eq!(answered["hostState"], "draining", "{name}: {answered}");
        assert_eq!(serving.finish(), Some(1), "{name}");
    }
}

#[test]
fn a_cancel_ends_the_reader_of_its_request() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-cancel");
    let mut serving = serve("");
    serving.write(&export("hang", &svg(&directory, "hang.svg", "render loop")));
    std::thread::sleep(Duration::from_millis(1500));
    serving.write(
        &json!({ "protocolVersion": 2, "requestId": "c", "operation": "cancel", "target": "hang" })
            .to_string(),
    );
    let answered = answer(&serving, "hang");
    assert_eq!(answered["error"]["code"], "CANCELLED", "{answered}");
    assert_eq!(answered["hostState"], "ready", "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[cfg(target_os = "linux")]
struct ProcessStat {
    alive: bool,
    parent: u32,
    processor_ticks: u64,
}

#[cfg(target_os = "linux")]
fn stat_of(pid: u32) -> Option<ProcessStat> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (_, after_name) = stat.rsplit_once(") ")?;
    let fields = after_name.split(' ').collect::<Vec<_>>();
    let ticks = |at: usize| fields.get(at)?.parse::<u64>().ok();
    Some(ProcessStat {
        alive: fields.first() != Some(&"Z"),
        parent: fields.get(1)?.parse().ok()?,
        processor_ticks: ticks(11)? + ticks(12)?,
    })
}

#[cfg(target_os = "linux")]
fn children_of(pid: u32) -> std::collections::BTreeMap<u32, u64> {
    std::fs::read_dir("/proc")
        .expect("the processes")
        .filter_map(|entry| {
            let child = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = stat_of(child)?;
            (stat.alive && stat.parent == pid).then_some((child, stat.processor_ticks))
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn wait_for_a_busy_child(pid: u32, before: &std::collections::BTreeMap<u32, u64>) {
    const ONE_SECOND: u64 = 100;
    let asked = Instant::now();
    while !children_of(pid)
        .iter()
        .any(|(child, ticks)| ticks - before.get(child).unwrap_or(&0) >= ONE_SECOND)
    {
        assert!(
            asked.elapsed() < Duration::from_secs(60),
            "no reader of {pid} is busy"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn end_within(pids: &[u32], limit: Duration) -> bool {
    let asked = Instant::now();
    loop {
        let alive = pids
            .iter()
            .any(|&pid| stat_of(pid).is_some_and(|stat| stat.alive));
        if !alive || asked.elapsed() > limit {
            return !alive;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn readers_end_with_their_host() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-orphans");
    for killed in [true, false] {
        let mut serving = serve("");
        serving.write(&export("sound", &svg(&directory, "sound.svg", "never")));
        let answered = answer(&serving, "sound");
        assert_eq!(answered["ok"], true, "{answered}");
        if killed {
            let before = children_of(serving.pid());
            serving.write(&export("hang", &svg(&directory, "hang.svg", "render loop")));
            wait_for_a_busy_child(serving.pid(), &before);
        }
        let readers = children_of(serving.pid()).into_keys().collect::<Vec<_>>();
        assert_ne!(readers, [] as [u32; 0]);
        if killed {
            serving.kill();
        } else {
            assert_eq!(serving.finish(), Some(0));
        }
        assert!(end_within(&readers, Duration::from_secs(20)), "{readers:?}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn a_host_of_one_request_keeps_no_reader() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-one");
    let mut serving = serve("--max-requests 1");
    serving.write(&export("one", &svg(&directory, "sound.svg", "never")));
    let answered = answer(&serving, "one");
    assert_eq!(answered["ok"], true, "{answered}");
    let readers = children_of(serving.pid()).into_keys().collect::<Vec<_>>();
    assert!(end_within(&readers, Duration::from_secs(5)), "{readers:?}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_reader_that_cannot_start_fails_the_request_without_a_fallback() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-missing");
    let mut serving = ServeChild::start(SERVE_CHILD, &[(TEST_PROGRAM_ENV, "no-such-program")]);
    serving.write(&export("one", &svg(&directory, "sound.svg", "never")));
    let answered = answer(&serving, "one");
    assert_eq!(answered["error"]["code"], "INTERNAL", "{answered}");
    assert_eq!(
        answered["error"]["details"]["reader"],
        json!({"ended": "not-started"}),
        "{answered}"
    );
    assert_eq!(answered["hostState"], "ready", "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn documents_are_read_here_when_the_operator_asks() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-in-process");
    let mut serving = ServeChild::start(
        SERVE_CHILD,
        &[
            (TEST_PROGRAM_ENV, "no-such-program"),
            ("ALPHA2_TEST_SERVE_ARGS", "--reader-isolation in-process"),
        ],
    );
    serving.write(&export("one", &svg(&directory, "sound.svg", "never")));
    let answered = answer(&serving, "one");
    assert_eq!(answered["ok"], true, "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
#[cfg(feature = "extensions")]
fn conform_reports_a_source_that_ends_its_reader_as_unsupported_and_goes_on() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-conform");
    let mut serving = serve("");
    let clip = |id: &str, at: i64| {
        json!({"id": format!("clip-{id}"), "source_id": id,
               "timeline_range": {"start": at, "end": at + 48_000},
               "source_range": {"start": 0, "end": 48_000}})
    };
    let logo = |id: &str| json!({"id": id, "locator": format!("asset://{id}"), "kind": "image", "provider": {"format": "svg"}});
    let mut project = project();
    project["sources"] = json!([logo("a"), logo("b"), logo("c")]);
    project["timeline"]["tracks"][0]["clips"] =
        json!([clip("a", 0), clip("b", 48_000), clip("c", 96_000)]);
    serving.write(
        &json!({
            "protocolVersion": 2, "requestId": "conform", "operation": "conform",
            "project": project,
            "assets": {
                "a": svg(&directory, "a.svg", "never"),
                "b": svg(&directory, "b.svg", "probe abort"),
                "c": svg(&directory, "c.svg", "never"),
            },
        })
        .to_string(),
    );
    let answered = answer(&serving, "conform");
    assert_eq!(answered["ok"], true, "{answered}");
    let issues = |id: &str| {
        answered["result"]["report"]["sources"]
            .as_array()
            .expect("sources")
            .iter()
            .find(|source| source["source_id"] == id)
            .expect("the source")["issues"]
            .clone()
    };
    assert_eq!(issues("a"), json!([]), "{answered}");
    assert_eq!(issues("c"), json!([]), "{answered}");
    assert_eq!(issues("b")[0]["kind"], "unsupported", "{answered}");
    let reason = issues("b")[0]["reason"].to_string();
    assert!(reason.contains("the process that reads it"), "{reason}");
    assert_eq!(answered["hostState"], "ready", "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_reader_that_cannot_start_fails_a_conform() {
    let directory = scratch_directory("readers-conform-missing");
    let mut serving = ServeChild::start(SERVE_CHILD, &[(TEST_PROGRAM_ENV, "no-such-program")]);
    serving.write(
        &json!({
            "protocolVersion": 2, "requestId": "one", "operation": "conform",
            "project": project(),
            "assets": {"logo": svg(&directory, "sound.svg", "never")},
        })
        .to_string(),
    );
    let answered = answer(&serving, "one");
    assert_eq!(answered["error"]["code"], "INTERNAL", "{answered}");
    assert_eq!(
        answered["error"]["details"]["reader"]["ended"], "not-started",
        "{answered}"
    );
    assert_eq!(answered["hostState"], "ready", "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_font_that_ends_its_reader_fails_its_request_and_the_host_serves_on() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("readers-fonts");
    let mut serving = serve(&format!("--reader-memory-limit {SMALL_MEMORY}"));
    let logo = svg(&directory, "sound.svg", "never");
    let request = |id: &str, operation: &str, font: &Path| {
        let mut request: Value = match operation {
            "export" => serde_json::from_str(&export(id, &logo)).expect("a request"),
            "still" => serde_json::from_str(&still(id, &logo)).expect("a request"),
            "compose" => json!({
                "protocolVersion": 2, "requestId": id, "operation": "compose",
                "action": "compile", "spec": {},
            }),
            _ => json!({
                "protocolVersion": 2, "requestId": id, "operation": "diagnose",
                "document": "spec", "text": "{}",
            }),
        };
        request["fonts"] = json!([font]);
        request.to_string()
    };
    for (fault, code, ended) in [
        ("overflow", "INVALID_INPUT", "crashed"),
        ("allocate", "RESOURCE_LIMIT", "memory-limit"),
    ] {
        let font = directory.join(format!("{fault}.ttf"));
        std::fs::write(&font, format!("A2FAULT font {fault} ")).expect("font");
        for operation in ["export", "still", "compose", "diagnose"] {
            let id = format!("{operation}-{fault}");
            serving.write(&request(&id, operation, &font));
            let answered = answer(&serving, &id);
            let error = &answered["error"];
            assert_eq!(error["code"], code, "{answered}");
            assert_eq!(error["details"]["reader"]["ended"], ended, "{answered}");
            let message = error["message"].as_str().expect("a message");
            assert!(message.contains(&format!("{fault}.ttf")), "{answered}");
            assert_eq!(answered["hostState"], "ready", "{answered}");
        }
    }
    let sound = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fonts/Alpha2Fixture.ttf");
    serving.write(&request("sound", "export", &sound));
    let answered = answer(&serving, "sound");
    assert_eq!(answered["ok"], true, "{answered}");
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn capabilities_name_the_reader_policy() {
    let _gpu = gpu_test_lock();
    let mut serving = serve("--reader-memory-limit 100000000 --reader-call-timeout 250");
    serving.write(r#"{"protocolVersion":2,"requestId":"caps","operation":"capabilities"}"#);
    let answered = answer(&serving, "caps");
    assert_eq!(
        answered["result"]["readers"],
        json!({"isolation": "process", "memoryLimitBytes": 100_000_000, "callTimeoutMs": 250})
    );
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn an_export_through_readers_is_byte_identical() {
    const SHOWN: i64 = 24_000;
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/extensions");
    let sources = [
        (
            "shapes",
            "image",
            json!({"format": "svg"}),
            Some("shapes.svg"),
        ),
        (
            "label",
            "image",
            json!({"format": "svg"}),
            Some("label.svg"),
        ),
        (
            "page",
            "image",
            json!({"format": "pdf", "page": 2}),
            Some("pages.pdf"),
        ),
        (
            "moving",
            "video",
            json!({"format": "lottie"}),
            Some("moving.json"),
        ),
        (
            "formula",
            "image",
            json!({"format": "latex", "latex": "x^2", "font_size": 24, "color": "#ff0000"}),
            None,
        ),
    ];
    let mut project = project();
    let mut clips = Vec::new();
    let mut declared = Vec::new();
    let mut assets = serde_json::Map::new();
    let mut end = 0;
    for (id, kind, provider, file) in sources {
        let start = end;
        end += SHOWN;
        clips.push(json!({
            "id": format!("clip-{id}"), "source_id": id,
            "timeline_range": {"start": start, "end": end},
            "source_range": {"start": 0, "end": SHOWN},
        }));
        let locator = file.map_or_else(String::new, |_| format!("asset://{id}"));
        declared.push(json!({"id": id, "locator": locator, "kind": kind, "provider": provider}));
        if let Some(file) = file {
            assets.insert(id.to_owned(), json!(corpus.join(file)));
        }
    }
    project["sources"] = json!(declared);
    project["timeline"]["tracks"] = json!([
        {"id": "v1", "name": "V1", "kind": "video", "clips": clips},
        {"id": "subs", "name": "Subtitles", "kind": "caption", "captions": {"cues": [
            {"timeline_range": {"start": 0, "end": end}, "text": "Ag"},
        ]}},
    ]);
    let directory = scratch_directory("readers-identical");
    let exported = |isolation: &str| {
        let output = directory.join(format!("{isolation}.mp4"));
        let mut serving = ServeChild::start(
            SERVE_CHILD,
            &[
                ("ALPHA2_RENDERER", "cpu"),
                (
                    "ALPHA2_TEST_SERVE_ARGS",
                    &format!("--reader-isolation {isolation}"),
                ),
            ],
        );
        serving.write(
            &json!({
                "protocolVersion": 2, "requestId": isolation, "operation": "export",
                "project": project, "assets": assets,
                "fonts": [corpus.join("../../fonts/Alpha2Fixture.ttf")],
                "startTicks": 0, "endTicks": end,
                "frameRate": {"num": 10, "den": 1},
                "videoCodec": "mpeg4-part2",
                "output": output,
            })
            .to_string(),
        );
        let answered = answer(&serving, isolation);
        assert_eq!(answered["ok"], true, "{answered}");
        assert_eq!(serving.finish(), Some(0));
        std::fs::read(output).expect("the export")
    };
    let elsewhere = exported("process");
    let here = exported("in-process");
    assert_eq!(elsewhere.len(), here.len());
    assert!(elsewhere == here, "the exports differ");
}

#[test]
fn a_cancel_ends_the_reader_of_a_conform() {
    let directory = scratch_directory("readers-conform-cancel");
    let mut serving = serve("");
    serving.write(
        &json!({
            "protocolVersion": 2, "requestId": "hang", "operation": "conform",
            "project": project(),
            "assets": {"logo": svg(&directory, "hang.svg", "probe loop")},
        })
        .to_string(),
    );
    std::thread::sleep(Duration::from_millis(1500));
    serving.write(
        &json!({ "protocolVersion": 2, "requestId": "c", "operation": "cancel", "target": "hang" })
            .to_string(),
    );
    let answered = answer(&serving, "hang");
    assert_eq!(answered["error"]["code"], "CANCELLED", "{answered}");
    assert_eq!(answered["hostState"], "ready", "{answered}");
    assert_eq!(serving.finish(), Some(0));
}
