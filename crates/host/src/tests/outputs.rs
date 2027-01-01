use super::*;

fn export_request(output: &Path, overwrite: bool) -> Request {
    export_request_from(&corpus("h264-bt709-copy.mp4"), output, overwrite)
}

fn export_request_from(input: &Path, output: &Path, overwrite: bool) -> Request {
    parse_request(&export_json(input, output, overwrite).to_string()).expect("request")
}

fn export_json(input: &Path, output: &Path, overwrite: bool) -> Value {
    let second = alpha2_time::TICKS_PER_SECOND;
    json!({
            "protocolVersion": 2, "operation": "export", "requestId": "overwrite",
            "project": {
                "schema_version": 1, "id": "out", "name": "Out",
                "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "fixture://video", "kind": "video"}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": second},
                    "source_range": {"start": 0, "end": second}
                }]}]}
            },
            "assets": {"video": input},
            "startTicks": 0, "endTicks": second,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": output,
            "overwrite": overwrite
    })
}

#[test]
fn an_export_whose_late_composition_cannot_draw_fails_before_its_first_frame() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("late-composition");
    let output = directory.join("out.mp4");
    // Late enough that no decode lookahead reaches the clip before frame 0 is encoded.
    let second = alpha2_time::TICKS_PER_SECOND;
    let (start, end) = (9 * second, 10 * second);
    let white = json!({"type": "fill", "paint": {"type": "solid",
        "color": {"red": 1, "green": 1, "blue": 1, "alpha": 1}}});
    let request = parse_request(
        &json!({
            "protocolVersion": 2, "operation": "export", "requestId": "late",
            "project": {
                "schema_version": 1, "id": "late", "name": "Late",
                "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "white", "kind": "generated", "generator": white}],
                "compositions": [{"id": "g", "nodes": [{"id": "clip", "op": {"type": "clip"}}]}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                    {"id": "early", "source_id": "white",
                        "timeline_range": {"start": 0, "end": start},
                        "source_range": {"start": 0, "end": start}},
                    {"id": "late", "source_id": "white", "composition": {"id": "g"},
                        "timeline_range": {"start": start, "end": end},
                        "source_range": {"start": 0, "end": end - start}}
                ]}]}
            },
            "assets": {},
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": output
        })
        .to_string(),
    )
    .expect("request");
    let mut completed = 0;
    let error = host
        .handle(request, &mut |progress| {
            completed = completed.max(progress.completed);
            Ok(())
        })
        .expect_err("the composition has no output");
    assert_eq!(error.code, "INCOMPLETE_COMPOSITION", "{error:?}");
    assert_eq!(completed, 0, "no frame was encoded");
    assert_eq!(
        std::fs::read_dir(&directory).expect("directory").count(),
        0,
        "no output or partial file is left"
    );
}

#[test]
fn an_existing_output_is_replaced_only_when_the_request_overwrites() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("overwrite");
    let output = directory.join("out.mp4");
    std::fs::write(&output, b"old").expect("old file");
    let refused = host
        .handle(export_request(&output, false), &mut |_| Ok(()))
        .expect_err("an existing output is refused");
    assert_eq!(refused.code, "IO_ERROR", "{refused:?}");
    assert!(
        refused.message.contains("refusing to overwrite"),
        "{refused:?}"
    );
    assert_eq!(std::fs::read(&output).expect("old"), b"old");

    for _ in 0..2 {
        host.handle(export_request(&output, true), &mut |_| Ok(()))
            .expect("an overwriting export");
        assert_eq!(decoded_luma(&output).len(), 30);
    }
}

#[test]
fn the_result_names_the_file_written_by_its_absolute_path() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("result-output");
    std::fs::create_dir(directory.join("sub")).expect("sub");
    let output = directory.join("sub").join("..").join("out.mp4");
    let result = host
        .handle(export_request(&output, false), &mut |_| Ok(()))
        .expect("export");
    let named = PathBuf::from(result["output"].as_str().expect("output"));
    assert!(
        names_written_file(&named, &directory.join("out.mp4")),
        "{named:?}"
    );
    assert_eq!(result["videoPipeline"], "readback", "{result}");
}

#[test]
fn the_result_says_how_the_output_was_published() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("publish-method");
    let output = directory.join("out.mp4");
    let result = host
        .handle(export_request(&output, false), &mut |_| Ok(()))
        .expect("export");
    assert_eq!(
        result["publish"],
        json!({"method": "rename-no-replace", "stagedLocally": false, "retries": 0}),
        "{result}"
    );
    let result = host
        .handle(export_request(&output, true), &mut |_| Ok(()))
        .expect("an overwriting export");
    assert_eq!(result["publish"]["method"], "rename-replace", "{result}");
}

#[test]
fn a_file_saved_at_the_output_during_an_export_keeps_the_render_beside_it() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("publish-kept");
    let output = directory.join("out.mp4");
    let error = host
        .handle(export_request(&output, false), &mut |_| {
            if !output.exists() {
                std::fs::write(&output, b"someone else's").expect("save");
            }
            Ok(())
        })
        .expect_err("the publish fails");
    assert_eq!(error.code, "OUTPUT_PUBLISH_FAILED", "{error:?}");
    assert_eq!(std::fs::read(&output).expect("saved"), b"someone else's");
    let kept = PathBuf::from(
        error.details.as_ref().expect("details")["keptPath"]
            .as_str()
            .expect("keptPath"),
    );
    assert!(kept.is_absolute(), "{}", kept.display());
    assert!(
        names_written_file(&kept, &directory.join("out.a2kept.mp4")),
        "{}",
        kept.display()
    );
    assert!(
        error.message.contains("appeared") && error.message.contains("kept at"),
        "{}",
        error.message
    );
    assert_eq!(decoded_luma(&kept).len(), 30, "the kept render is whole");
    let failure = error.failure.expect("a failure report");
    assert_eq!(failure["code"], "OUTPUT_IO_FAILED", "{failure}");
    let names: Vec<_> = std::fs::read_dir(&*directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
}

#[test]
fn a_cancelled_overwrite_leaves_the_old_file_whole() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("overwrite-cancel");
    let output = directory.join("out.mp4");
    let old: Vec<u8> = (0..=255_u8).cycle().take(1 << 16).collect();
    std::fs::write(&output, &old).expect("old file");
    let before = sha256_hex(&output);
    // Progress is reported at most every few frames, so the first report stops it.
    let error = host
        .handle(export_request(&output, true), &mut |_| {
            Err(HostError::new("CANCELLED", "the client stopped the export"))
        })
        .expect_err("cancelled");
    assert!(error.message.contains("the client stopped"), "{error:?}");
    assert_eq!(sha256_hex(&output), before);
    let partials: Vec<_> = std::fs::read_dir(&*directory)
        .expect("directory")
        .map(|entry| entry.expect("entry").file_name())
        .collect();
    assert_eq!(partials.len(), 1, "{partials:?}");
}

#[test]
fn an_output_that_is_an_input_is_refused_with_or_without_overwrite() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("output-is-input");
    let source = directory.join("source.mp4");
    std::fs::copy(corpus("h264-bt709-copy.mp4"), &source).expect("source");
    let linked = directory.join("linked.mp4");
    std::fs::hard_link(&source, &linked).expect("hard link");
    let bytes = sha256_hex(&source);
    for overwrite in [false, true] {
        let Request::Export(mut request) = export_request(&linked, overwrite) else {
            unreachable!("an export");
        };
        request.assets = HashMap::from([("video".to_owned(), source.clone().into())]);
        let error = host
            .handle(Request::Export(request), &mut |_| Ok(()))
            .expect_err("the output is the asset");
        assert_eq!(error.code, "INVALID_REQUEST", "{error:?}");
        assert!(error.message.contains(r#"the asset "video""#), "{error:?}");
        assert_eq!(sha256_hex(&source), bytes);
    }
    let copy = directory.join("copy.mp4");
    std::fs::copy(&source, &copy).expect("copy");
    let Request::Export(mut request) = export_request(&copy, true) else {
        unreachable!("an export");
    };
    request.assets = HashMap::from([("video".to_owned(), source.clone().into())]);
    host.handle(Request::Export(request), &mut |_| Ok(()))
        .expect("a copy of an input may be replaced");
}

const RESERVED_TAGS: [&str; 3] = ["a2partial", "a2probe1", "a2probe2"];

#[test]
fn an_input_at_a_name_the_output_uses_for_itself_is_refused_and_kept() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("output-deletes-input");
    let output = directory.join("out.mp4");
    let fixture = corpus("h264-bt709-copy.mp4");
    let mut refused_and_kept = |label: &str, input: &Path, edit: &dyn Fn(&mut Value)| {
        let mut request = export_json(&fixture, &output, true);
        edit(&mut request);
        let before = sha256_hex(input);
        let error = host
            .handle(
                parse_request(&request.to_string()).expect("request"),
                &mut |_| Ok(()),
            )
            .expect_err(label);
        assert_eq!(error.code, "INVALID_REQUEST", "{label}: {error:?}");
        assert!(error.message.contains(label), "{label}: {error:?}");
        assert!(input.exists(), "{label} was deleted");
        assert_eq!(sha256_hex(input), before, "{label}");
        assert!(!output.exists(), "{label}");
    };
    for tag in RESERVED_TAGS {
        let reserved = directory.join(format!("out.{tag}.mp4"));
        std::fs::copy(&fixture, &reserved).expect("input");
        let asset = |path: &Path| {
            let path = path.to_owned();
            move |request: &mut Value| request["assets"]["video"] = json!(path)
        };
        refused_and_kept(r#"the asset "video""#, &reserved, &asset(&reserved));
        let hard = directory.join(format!("hard-{tag}.mp4"));
        std::fs::hard_link(&reserved, &hard).expect("hard link");
        refused_and_kept(r#"the asset "video""#, &reserved, &asset(&hard));
        #[cfg(unix)]
        {
            let linked = directory.join(format!("linked-{tag}.mp4"));
            std::os::unix::fs::symlink(&reserved, &linked).expect("symbolic link");
            refused_and_kept(r#"the asset "video""#, &reserved, &asset(&linked));
        }
        refused_and_kept("the font ", &reserved, &|request| {
            request["fonts"] = json!([reserved]);
        });
        refused_and_kept(r#"the effect asset "lut""#, &reserved, &|request| {
            request["effectAssets"] = json!({ "lut": reserved });
        });
        refused_and_kept(r#"a frame of "sequence""#, &reserved, &|request| {
            request["frames"] = json!({ "sequence": [null, reserved] });
        });
        let stem = directory.join(format!("stem.{tag}.wav"));
        std::fs::copy(&fixture, &stem).expect("input");
        refused_and_kept(r#"the asset "video""#, &stem, &|request| {
            request["assets"]["video"] = json!(stem);
            request["includeAudio"] = json!(true);
            request["stems"] = json!([
                {"node": {"track": "v"}, "output": directory.join("stem.wav")}
            ]);
        });
        refused_and_kept(r#"the asset "video""#, &reserved, &|request| {
            request["assets"]["video"] = json!(reserved);
            request["includeAudio"] = json!(true);
            request["includeVideo"] = json!(false);
            request
                .as_object_mut()
                .expect("fields")
                .remove("videoCodec");
        });
    }
}

#[test]
fn an_input_at_a_kept_name_is_read_and_a_stale_partial_is_replaced() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("output-beside-kept");
    let kept = directory.join("out.a2kept.mp4");
    std::fs::copy(corpus("h264-bt709-copy.mp4"), &kept).expect("input");
    let stale = directory.join("out.a2partial.mp4");
    std::fs::write(&stale, b"left by a killed export").expect("stale partial");
    let before = sha256_hex(&kept);
    let output = directory.join("out.mp4");
    host.handle(export_request_from(&kept, &output, false), &mut |_| Ok(()))
        .expect("export");
    assert_eq!(decoded_luma(&output).len(), 30);
    assert_eq!(sha256_hex(&kept), before);
    assert!(!stale.exists());
}

#[test]
fn an_input_named_as_a_staging_file_of_the_temporary_folder_is_refused() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("staging-input");
    let name = format!("alpha2-stage-input-{}.mp4", std::process::id());
    let staged = std::env::temp_dir().join(&name);
    std::fs::copy(corpus("h264-bt709-copy.mp4"), &staged).expect("input");
    let refused = host.handle(
        export_request_from(&staged, &directory.join("out.mp4"), false),
        &mut |_| Ok(()),
    );
    std::fs::remove_file(&staged).expect("the input is still there");
    let error = refused.expect_err("the next staged export would delete the input");
    assert_eq!(error.code, "INVALID_REQUEST", "{error:?}");
    assert!(error.message.contains("rename the input"), "{error:?}");
    let elsewhere = directory.join(&name);
    std::fs::copy(corpus("h264-bt709-copy.mp4"), &elsewhere).expect("input");
    host.handle(
        export_request_from(&elsewhere, &directory.join("out.mp4"), false),
        &mut |_| Ok(()),
    )
    .expect("only the temporary folder is cleaned up");
}

#[test]
fn two_overwriting_exports_to_one_path_do_not_both_write_it() {
    let _gpu = gpu_test_lock();
    let mut first = create_host(VideoDecodePolicy::Software).expect("host");
    let mut second = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("overwrite-in-use");
    let output = directory.join("out.mp4");
    std::fs::write(&output, b"old").expect("old file");
    let mut refused = None;
    first
        .handle(export_request(&output, true), &mut |_| {
            if refused.is_none() {
                refused = Some(
                    second
                        .handle(export_request(&output, true), &mut |_| Ok(()))
                        .expect_err("the output's partial is held"),
                );
            }
            Ok(())
        })
        .expect("the first export");
    let refused = refused.expect("the second export ran");
    assert_eq!(refused.code, "OUTPUT_IN_USE", "{refused:?}");
    assert_eq!(decoded_luma(&output).len(), 30);
}

const HANGUL_SCENE: &str = "\u{c7a5}\u{ba74}";

#[test]
fn an_export_reads_and_writes_paths_in_hangul_with_an_emoji() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("non-ascii-paths");
    let sources = directory.join("\u{c601}\u{c0c1}\u{1f600}");
    let results = directory.join("\u{acb0}\u{acfc}\u{1f600}");
    std::fs::create_dir(&sources).expect("source folder");
    std::fs::create_dir(&results).expect("output folder");
    let input = sources.join(format!("{HANGUL_SCENE}.mov"));
    std::fs::copy(corpus("h264-long-gop.mp4"), &input).expect("input");
    let output = results.join(format!("{HANGUL_SCENE}.mp4"));
    let result = host
        .handle(export_request_from(&input, &output, false), &mut |_| Ok(()))
        .expect("export");
    let named = PathBuf::from(result["output"].as_str().expect("output"));
    assert!(names_written_file(&named, &output), "{named:?}");
    assert_eq!(decoded_luma(&output).len(), 30);
}

/// 81 Hangul syllables are 247 bytes with `.mp4`, under the 255-byte limit; the partial file
/// name must not push it over.
#[test]
fn an_output_named_by_81_hangul_syllables_is_written() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("long-name");
    let output = directory.join(format!("{}.mp4", "\u{d55c}".repeat(81)));
    let result = host
        .handle(export_request(&output, false), &mut |_| Ok(()))
        .expect("export");
    let named = PathBuf::from(result["output"].as_str().expect("output"));
    assert!(names_written_file(&named, &output), "{named:?}");
    assert_eq!(decoded_luma(&output).len(), 30);
}

/// APFS looks names up either way, so a decomposed (NFD) file is found by its composed name.
#[cfg(target_os = "macos")]
#[test]
fn an_input_stored_decomposed_is_read_by_its_composed_name() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("nfd-input");
    let decomposed = directory.join("\u{1112}\u{1161}\u{11ab}.mov");
    std::fs::copy(corpus("h264-long-gop.mp4"), &decomposed).expect("input");
    let composed = directory.join("\u{d55c}.mov");
    let output = directory.join("out.mp4");
    host.handle(export_request_from(&composed, &output, false), &mut |_| {
        Ok(())
    })
    .expect("export");
    assert_eq!(decoded_luma(&output).len(), 30);
}
