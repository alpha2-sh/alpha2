use super::*;
use alpha2_assets::{ConformIssue, MediaPurpose};

fn cut_recordings(directory: &Path) -> [PathBuf; 2] {
    let cut = |name: &str, change: fn(&mut Vec<u8>)| {
        let mut data = std::fs::read(corpus(name)).expect("file");
        change(&mut data);
        let path = directory.join(name);
        std::fs::write(&path, data).expect("write");
        path
    };
    [
        cut("h264-pcm-index-first.mov", |data| {
            data.truncate(data.len() * 2 / 3);
        }),
        cut("h264-pcm-index-first.mkv", |data| {
            let segment = data
                .windows(4)
                .position(|bytes| bytes == [0x18, 0x53, 0x80, 0x67])
                .expect("a segment");
            data[segment + 4..segment + 12]
                .copy_from_slice(&[1, 255, 255, 255, 255, 255, 255, 255]);
            data.truncate(109_916);
        }),
    ]
}

fn held(path: &Path) -> i64 {
    let facts = alpha2_native::file_facts(path, false, &CancelToken::default()).expect("facts");
    assert!(facts.cut_short);
    facts.end.expect("an end").ticks()
}

fn project_reading(start: i64, end: i64, time_map: &str) -> Value {
    let span = json!({"start": 0, "end": end - start});
    json!({
        "schema_version": 1, "id": "cut", "name": "Cut",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
        "sources": [
            {"id": "media", "locator": "fixture://media", "kind": "video"},
            {"id": "tone", "locator": "fixture://tone", "kind": "audio"}
        ],
        "timeline": {"tracks": [
            {"id": "v", "name": "V", "kind": "video", "clips": [{
                "id": "picture", "source_id": "media", "timeline_range": span,
                "source_range": {"start": start, "end": end}, "time_map": {"type": time_map}
            }]},
            {"id": "a", "name": "A", "kind": "audio", "clips": [{
                "id": "sound", "source_id": "tone", "timeline_range": span,
                "source_range": {"start": start, "end": end}, "time_map": {"type": time_map}
            }]}
        ]}
    })
}

fn exported(host: &mut Host, input: &Path, project: &Value, frames: i64) -> Result<(), HostError> {
    let directory = scratch_directory("cut-exports");
    let output = directory.join("out.mp4");
    let request = json!({
        "protocolVersion": 2, "requestId": "cut", "operation": "export",
        "project": project, "assets": {"media": input, "tone": input},
        "startTicks": 0, "endTicks": frames * 4_000,
        "frameRate": {"num": 30, "den": 1},
        "videoCodec": "mpeg4-part2", "output": output
    });
    host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    )
    .map(|_| ())
}

#[test]
fn a_clip_in_the_whole_part_of_a_cut_file_exports_and_one_past_it_fails() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cut-files");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for input in cut_recordings(&directory) {
        let end = held(&input);
        let frames = end / 4_000;
        for time_map in ["forward", "reverse"] {
            let whole = project_reading(0, end, time_map);
            exported(&mut host, &input, &whole, frames)
                .unwrap_or_else(|error| panic!("{} {time_map}: {error:?}", input.display()));
        }
        let past = project_reading(0, end + 60_000, "forward");
        let refused =
            exported(&mut host, &input, &past, frames + 15).expect_err("nothing is there");
        assert_eq!(refused.code, "MEDIA_DAMAGED", "{}", refused.message);
        assert!(
            refused.message.contains("end of file"),
            "{}",
            refused.message
        );
    }
}

#[test]
fn a_cut_file_conforms_with_a_warning() {
    let directory = scratch_directory("cut-conform");
    let [cut, _] = cut_recordings(&directory);
    for (input, warned) in [(cut, true), (corpus("h264-pcm-index-first.mov"), false)] {
        let resolved = resolve(
            &conform_project(&json!({})),
            &[("video", input)],
            &[],
            MediaPurpose::ExportOriginal,
        );
        assert!(resolved.report.ready);
        let found = resolved.report.sources[0]
            .issues
            .iter()
            .filter(|entry| entry.issue == ConformIssue::CutShort)
            .map(|entry| entry.blocking)
            .collect::<Vec<_>>();
        assert_eq!(found, vec![false; usize::from(warned)]);
    }
}

#[test]
fn an_extractor_reads_a_cut_file_to_its_end() {
    let directory = scratch_directory("cut-extract");
    for input in cut_recordings(&directory) {
        let found = super::extract::in_process_of(
            input.to_str().expect("utf-8"),
            &json!({
                "from": "source", "source_id": "v",
                "range": {"start": 0, "end": held(&input)}, "size": 64
            }),
        );
        assert!(!found.is_empty(), "{}", input.display());
    }
}
