use super::*;
use crate::text_file::decode_user_text;

fn still_request(outputs: &[&Path], overwrite: bool) -> Result<Request, HostError> {
    parse_request(
        &json!({
            "protocolVersion": 2, "operation": "still", "requestId": "spellings",
            "project": conform_project(&json!({})),
            "assets": {"video": corpus("parity-rgb.mov")},
            "stills": outputs
                .iter()
                .enumerate()
                .map(|(index, output)| json!({"time": index * 10_000, "output": output}))
                .collect::<Vec<_>>(),
            "overwrite": overwrite,
        })
        .to_string(),
    )
}

#[test]
fn two_spellings_of_one_still_output_are_refused_before_rendering() {
    let directory = Path::new("/stills");
    // Case, then e-acute composed and decomposed.
    for (first, second) in [("A.png", "a.png"), ("\u{e9}.png", "e\u{301}.png")] {
        let error = still_request(&[&directory.join(first), &directory.join(second)], false)
            .err()
            .unwrap_or_else(|| panic!("{first} and {second} are one output"));
        assert_eq!(error.code, "INVALID_INPUT", "{}", error.message);
        assert!(
            error.message.contains("two stills write one file"),
            "{}",
            error.message
        );
    }
    still_request(&[&directory.join("a.png"), &directory.join("b.png")], false).expect("two files");
}

/// A spelling only the file system resolves (a folder reached through a link) naming a file an
/// earlier still wrote is refused, even when the request overwrites.
#[cfg(unix)]
#[test]
fn a_still_target_that_is_an_earlier_output_is_refused_before_it_is_written() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("still-link");
    let real = directory.join("real");
    std::fs::create_dir(&real).expect("folder");
    let linked = directory.join("linked");
    std::os::unix::fs::symlink(&real, &linked).expect("link");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let first = real.join("frame.png");
    let request = still_request(&[&first, &linked.join("frame.png")], true).expect("request");
    let error = host
        .handle(request, &mut |_| Ok(()))
        .expect_err("the second still is the first's file");
    assert_eq!(error.code, "INVALID_INPUT", "{}", error.message);
    assert!(
        error.message.contains("two stills write one file"),
        "{}",
        error.message
    );
    let written = std::fs::read(&first).expect("the first still");
    assert!(written.starts_with(b"\x89PNG"), "a PNG");
}

#[cfg(unix)]
#[test]
fn a_still_request_that_fails_part_way_names_the_stills_already_in_place() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("still-partial");
    let real = directory.join("real");
    std::fs::create_dir(&real).expect("folder");
    let linked = directory.join("linked");
    std::os::unix::fs::symlink(&real, &linked).expect("link");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let first = real.join("first.png");
    let second = real.join("second.png");
    let request =
        still_request(&[&first, &second, &linked.join("first.png")], false).expect("request");
    let error = host
        .handle(request, &mut |_| Ok(()))
        .expect_err("the third still is the first's file");
    assert!(
        std::fs::read(&second)
            .expect("the second still")
            .starts_with(b"\x89PNG")
    );
    assert!(
        error.message.contains("second.png"),
        "the error names every still already in place: {}",
        error.message
    );
}

#[test]
fn a_cancelled_still_request_names_the_stills_already_in_place() {
    alpha2_test_support::in_own_process(|| {
        let _gpu = gpu_test_lock();
        let directory = scratch_directory("still-cancelled");
        let outputs = (0..30)
            .map(|index| directory.join(format!("{index:02}.png")))
            .collect::<Vec<_>>();
        let id = "still-cancelled";
        let request = parse_request(
            &json!({
                "protocolVersion": 2, "operation": "still", "requestId": id,
                "project": conform_project(&json!({})),
                "assets": {"video": corpus("parity-rgb.mov")},
                "stills": outputs
                    .iter()
                    .enumerate()
                    .map(|(index, output)| json!({"time": index * 4_000, "output": output}))
                    .collect::<Vec<_>>(),
            })
            .to_string(),
        )
        .expect("request");
        let mut host = create_host(VideoDecodePolicy::Software).expect("host");
        let first = outputs[0].clone();
        let watcher = std::thread::spawn(move || {
            let started = Instant::now();
            while !first.exists() {
                if started.elapsed() > Duration::from_secs(60) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            crate::termination::terminations().cancel_request(id) == "running"
        });
        let guard = crate::termination::terminations().begin_request(id);
        let error = host
            .handle(request, &mut |_| Ok(()))
            .expect_err("cancelled after the first still");
        drop(guard);
        assert!(watcher.join().expect("watcher"), "the first still appeared");
        assert_eq!(error.code, "CANCELLED", "{}", error.message);
        assert!(
            error.message.contains("already in place") && error.message.contains("00.png"),
            "{}",
            error.message
        );
        assert!(
            !outputs[outputs.len() - 1].exists(),
            "the last still is not written"
        );
    });
}

#[test]
fn a_missing_source_names_its_path() {
    let directory = scratch_directory("missing-source");
    let missing = directory.join("take-07.mov");
    let resolved = resolve(
        &conform_project(&json!({})),
        &[("video", missing.clone())],
        &[],
        alpha2_assets::MediaPurpose::ExportOriginal,
    );
    let wire = serde_json::to_value(&resolved.report).expect("report");
    let issue = &wire["sources"][0]["issues"][0];
    assert_eq!(issue["kind"], "offline", "{wire}");
    assert_eq!(issue["path"], missing.display().to_string(), "{wire}");
    let summary = crate::assets::blocking_summary(&resolved.report);
    assert_eq!(
        summary,
        format!(
            "the project's media is not ready: video: offline ({} not found)",
            missing.display()
        )
    );
}

/// Linux file systems compare names byte for byte, so a decomposed name is not found composed.
#[cfg(target_os = "linux")]
#[test]
fn a_source_spelled_in_another_normalization_is_named() {
    let directory = scratch_directory("normalization");
    let stored = "\u{1112}\u{1161}\u{11ab}.mov";
    std::fs::copy(corpus("parity-rgb.mov"), directory.join(stored)).expect("copy");
    let resolved = resolve(
        &conform_project(&json!({})),
        &[("video", directory.join("\u{d55c}.mov"))],
        &[],
        alpha2_assets::MediaPurpose::ExportOriginal,
    );
    let summary = crate::assets::blocking_summary(&resolved.report);
    assert!(
        summary.ends_with(&format!(
            "not found) (a file named {stored} exists: the names differ in Unicode normalization)"
        )),
        "{summary}"
    );
}

#[test]
fn a_lut_with_a_legacy_title_is_invalid_input_naming_it() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("legacy-lut");
    let lut = directory.join("grade.cube");
    // A TITLE line in cp949 (the Hangul syllable U+D55C), which is not UTF-8.
    let mut cube = b"TITLE \"\xc7\xd1\"\nLUT_3D_SIZE 2\n".to_vec();
    for _ in 0..8 {
        cube.extend_from_slice(b"0 0 0\n");
    }
    std::fs::write(&lut, &cube).expect("LUT");
    let mut project = conform_project(&json!({}));
    project["effect_resources"] =
        json!([{"id": "grade", "kind": "lut3d", "locator": "asset://grade"}]);
    let request = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "lut", "operation": "export",
            "project": project,
            "assets": {"video": corpus("parity-rgb.mov")},
            "effectAssets": {"grade": lut},
            "startTicks": 0, "endTicks": 30_000,
            "frameRate": {"num": 12, "den": 1},
            "videoCodec": "mpeg4-part2",
            "output": directory.join("out.mp4")
        })
        .to_string(),
    )
    .expect("request");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let error = host
        .handle(request, &mut |_| Ok(()))
        .expect_err("the LUT is refused");
    assert_eq!(error.code, "INVALID_INPUT", "{}", error.message);
    assert!(
        error.message.contains(&format!(
            "effect resource grade {} is not UTF-8 text (invalid byte at offset 7)",
            lut.display()
        )),
        "{}",
        error.message
    );
}

#[test]
fn user_text_is_utf8_with_or_without_a_mark_or_utf16_behind_one() {
    let text = "{\"name\": \"\u{d55c}\"}";
    let utf16 = |little: bool| {
        text.encode_utf16()
            .flat_map(|unit| {
                if little {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(decode_user_text(text.as_bytes()).as_deref(), Ok(text));
    let marked = [b"\xef\xbb\xbf".as_slice(), text.as_bytes()].concat();
    assert_eq!(decode_user_text(&marked).as_deref(), Ok(text));
    let little = [b"\xff\xfe".as_slice(), &utf16(true)].concat();
    assert_eq!(decode_user_text(&little).as_deref(), Ok(text));
    let big = [b"\xfe\xff".as_slice(), &utf16(false)].concat();
    assert_eq!(decode_user_text(&big).as_deref(), Ok(text));
    assert_eq!(decode_user_text(b"{\"a\": \"\xc7\xd1\"}"), Err(7));
    assert_eq!(decode_user_text(b"\xff\xfe{\0\""), Err(4));
    assert_eq!(decode_user_text(b"\xff\xfe{\0\x00\xd8"), Err(4));
}
