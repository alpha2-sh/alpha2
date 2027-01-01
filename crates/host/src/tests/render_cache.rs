use super::*;

/// Each export starts with an empty result cache, since its source keys mean nothing to another.
#[test]
fn a_repeated_frame_is_drawn_once_per_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("result-cache");
    let end_ticks = alpha2_time::TICKS_PER_SECOND;
    let mut project = image_and_tone_project(end_ticks, 48_000);
    project["sources"] = json!([{"id": "image", "locator": "fixture://image", "kind": "image"}]);
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .truncate(1);
    let assets = HashMap::from([(
        "image".to_owned(),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/cross_topology_parity.png"),
    )]);
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut export = |name: &str| {
        host.export(
            crate::tests::request_project(&project),
            &crate::tests::locations(&assets),
            &HashMap::new(),
            Vec::new(),
            0,
            end_ticks,
            RateRequest { num: 30, den: 1 },
            false,
            crate::protocol::ResolvedFormat {
                container: alpha2_media::Container::Mp4,
                video: NativeVideoCodec::Mpeg4Part2,
                audio: NativeAudioCodec::Aac,
                pixels: alpha2_media::PixelLayout::YUV420P,
            },
            None,
            VideoQualityRequest::Level(QualityLevel::VeryHigh),
            AudioQualityRequest::Level(QualityLevel::VeryHigh),
            None,
            directory.join(name),
            &mut |_| Ok(()),
        )
        .expect("export")
    };
    for name in ["first.mp4", "second.mp4"] {
        let cache = export(name)["resultCache"].clone();
        assert_eq!(cache["misses"], json!(1), "{cache}");
        assert_eq!(cache["hits"], json!(29), "{cache}");
        assert!(cache["budgetBytes"].as_u64().is_some_and(|bytes| bytes > 0));
    }
    assert_eq!(
        std::fs::read(directory.join("first.mp4")).expect("first"),
        std::fs::read(directory.join("second.mp4")).expect("second"),
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_still_under_a_constant_effect_or_a_held_caption_is_drawn_once_per_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("result-cache-effects");
    let font = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fonts/Alpha2Fixture.ttf");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let look = |effect: &str, name: &str, value: f64| {
        json!([{"id": "look", "output": "effect", "nodes": [
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "effect", "op": {"type": "effect", "input": "clip", "effect": {
                "id": effect, "version": 1,
                "params": {name: {"mode": "constant", "value": {"type": "float", "value": value}}}}}}]}])
    };
    let mut export = |name: &str, project: &Value| {
        let request = parse_request(
            &json!({
                "protocolVersion": 2,
                "operation": "export",
                "requestId": name,
                "project": project,
                "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/corpus/cross_topology_parity.png")},
                "fonts": [font],
                "startTicks": 0,
                "endTicks": alpha2_time::TICKS_PER_SECOND,
                "frameRate": {"num": 30, "den": 1},
                "includeAudio": false,
                "videoCodec": "mpeg4-part2",
                "output": directory.join(format!("{name}.mp4")),
            })
            .to_string(),
        )
        .expect("request");
        let result = host.handle(request, &mut |_| Ok(())).expect("export");
        let cache = &result["resultCache"];
        (
            [&cache["hits"], &cache["misses"], &cache["ineligible"]].map(Value::as_u64),
            result["performance"]["graphPasses"].as_u64(),
        )
    };
    let still = still_project([0.0, 0.0, 0.0], "auto");
    let mut effect = still.clone();
    effect["compositions"] = look("alpha2.effect.color-controls", "exposure", 0.4);
    effect["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "look"});
    assert_eq!(
        export("effect", &effect),
        ([Some(29), Some(2), Some(0)], Some(2))
    );
    let mut blur = effect.clone();
    blur["compositions"] = look("alpha2.effect.gaussian-blur", "radius", 0.01);
    let (cache, passes) = export("blur", &blur);
    assert_eq!(cache, [Some(29), Some(2), Some(0)]);
    assert!(passes.is_some_and(|passes| passes <= 5), "{passes:?}");
    let mut grain = effect.clone();
    grain["compositions"] = look("alpha2.effect.film-grain", "amount", 0.2);
    assert_eq!(
        export("grain", &grain),
        ([Some(0), Some(60), Some(0)], Some(60))
    );
    let mut title = still;
    title["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({
        "id": "subs", "name": "Subtitles", "kind": "caption", "captions": {"cues": [
            {"timeline_range": {"start": 0, "end": alpha2_time::TICKS_PER_SECOND},
             "text": "Held title"}]}}));
    let (cache, _) = export("title", &title);
    assert_eq!(cache, [Some(29), Some(1), Some(0)]);
    std::fs::remove_dir_all(&directory).ok();
}

/// The cache keys a video frame by the picture it shows, not the requested time, so a 12 fps clip
/// exported at 60 fps is drawn 12 times, not 60.
#[test]
fn a_picture_shown_over_several_output_frames_is_drawn_once() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("result-cache-pictures");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let request = json!({
        "protocolVersion": 2, "requestId": "pictures", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("parity-rgb.mov")},
        "startTicks": 0, "endTicks": alpha2_time::TICKS_PER_SECOND,
        "frameRate": {"num": 60, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "output": directory.join("pictures.mp4"),
    });
    let result = host
        .handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
    let cache = &result["resultCache"];
    let performance = &result["performance"];
    assert_eq!(
        [&cache["hits"], &cache["misses"], &cache["ineligible"]].map(Value::as_u64),
        [Some(48), Some(12), Some(0)],
        "{cache}"
    );
    assert_eq!(performance["graphPasses"], json!(12), "{performance}");
    assert_eq!(performance["sourceUploads"], json!(12), "{performance}");
    assert_eq!(
        performance["physicalSourceReuses"],
        json!(48),
        "{performance}"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn the_synchronous_frame_supply_keys_a_frame_by_its_picture() {
    use alpha2_engine::FrameProvider as _;
    let _gpu = gpu_test_lock();
    let project = Project::from_json(&conform_project(&json!({})).to_string()).expect("project");
    let source = SourceId::new("video").expect("source ID");
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("parity-rgb.mov"))]);
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let size = RenderSize::new(96, 64).expect("size");
    let mut frames = crate::frames::NativeFrames::new(
        size,
        crate::frames::next_cache_scope(),
        &project,
        &crate::tests::locations(&assets),
        std::sync::Arc::default(),
        CancelToken::default(),
    )
    .expect("frames");
    let mut key_at = |ticks: i64| {
        let need = FrameNeed {
            reader: None,
            clip_id: ClipId::new("clip").expect("clip ID"),
            source_id: source.clone(),
            media_time: MediaTime::from_ticks(ticks),
            following: false,
            reduction: 1,
            covers: false,
        };
        frames
            .supply(&renderer, std::slice::from_ref(&need))
            .expect("supplies");
        frames
            .source_key(&source, need.media_time)
            .expect("a keyed frame")
    };
    // 12 fps: a picture every 10,000 ticks, shown at five 60 fps output times.
    let first = key_at(0);
    assert_eq!(key_at(2_000), first, "the first picture again");
    assert_eq!(key_at(8_000), first, "still the first picture");
    let second = key_at(10_000);
    assert_ne!(second, first, "the second picture");
    assert_eq!(key_at(12_000), second);
}

fn export_with_render_cache(
    host: &mut Host,
    project: &Value,
    cache: &Path,
    output: &Path,
    frames: i64,
) -> Value {
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "baked",
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "startTicks": 0,
            "endTicks": frames * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "renderCache": {"directory": cache, "quotaBytes": 1 << 30, "backlog": "wait"},
            "output": output,
        })
        .to_string(),
    )
    .expect("request");
    host.handle(request, &mut |_| Ok(())).expect("export")
}

#[test]
fn baked_frames_replace_rendering_bit_for_bit() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("baked");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    let first = export_with_render_cache(&mut host, &project, &cache, &directory.join("a.mp4"), 6);
    assert_eq!(
        first["renderCache"]["writes"],
        json!(6),
        "{}",
        first["renderCache"]
    );
    assert_eq!(first["renderCache"]["hits"], json!(0));

    let second = export_with_render_cache(&mut host, &project, &cache, &directory.join("b.mp4"), 6);
    assert_eq!(
        second["renderCache"]["hits"],
        json!(6),
        "{}",
        second["renderCache"]
    );
    assert_eq!(second["renderCache"]["writes"], json!(0));
    let bytes = |name: &str| std::fs::read(directory.join(name)).expect("output");
    assert_eq!(bytes("a.mp4"), bytes("b.mp4"));

    let frames = walk(&cache);
    assert_eq!(frames.len(), 6);
    let mut damaged = std::fs::read(&frames[0]).expect("frame");
    let last = damaged.len() - 1;
    damaged[last] ^= 0xff;
    std::fs::write(&frames[0], damaged).expect("damage");
    let third = export_with_render_cache(&mut host, &project, &cache, &directory.join("c.mp4"), 6);
    assert_eq!(
        third["renderCache"]["corrupt"],
        json!(1),
        "{}",
        third["renderCache"]
    );
    assert_eq!(third["renderCache"]["hits"], json!(5));
    assert_eq!(third["renderCache"]["writes"], json!(1));
    assert_eq!(bytes("a.mp4"), bytes("c.mp4"));

    let other = still_project([0.5, 0.0, 0.0], "auto");
    let changed = export_with_render_cache(&mut host, &other, &cache, &directory.join("d.mp4"), 6);
    assert_eq!(changed["renderCache"]["hits"], json!(0));
    let bypassed = still_project([0.0, 0.0, 0.0], "bypass");
    let live = export_with_render_cache(&mut host, &bypassed, &cache, &directory.join("e.mp4"), 6);
    assert_eq!(
        live["renderCache"]["bypassedFrames"],
        json!(6),
        "{}",
        live["renderCache"]
    );
    assert_eq!(live["renderCache"]["hits"], json!(0));
    assert_eq!(live["renderCache"]["writes"], json!(0));
    std::fs::remove_dir_all(&directory).ok();
}

fn flat_png(color: [u8; 3]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 96, 64);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("header");
    writer
        .write_image_data(&color.repeat(96 * 64))
        .expect("pixels");
    writer.finish().expect("picture");
    bytes
}

#[cfg(feature = "extensions")]
fn flat_svg(color: &str) -> Vec<u8> {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><rect width="96" height="64" fill="{color}"/></svg>"#
    )
    .into_bytes()
}

#[cfg(feature = "extensions")]
fn constant_lut(level: &str) -> Vec<u8> {
    format!(
        "LUT_3D_SIZE 2\n{}",
        format!("{level} {level} {level}\n").repeat(8)
    )
    .into_bytes()
}

/// An export of half a second whose picture depends on `file`, given as the input `kind` names.
#[cfg(feature = "extensions")]
fn request_reading(kind: &str, file: &Path) -> Value {
    let span = json!({"start": 0, "end": 60_000});
    let clip = json!({"id": "a", "source_id": "s", "timeline_range": span, "source_range": span});
    let mut source = json!({"id": "s", "locator": "asset://s", "kind": "image"});
    let mut request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "replaced",
        "project": {
            "schema_version": 1, "id": "replaced", "name": "Replaced",
            "settings": {"width": 96, "height": 64,
                         "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [clip]}]}
        },
        "assets": {"s": file},
        "startTicks": 0, "endTicks": 60_000,
        "frameRate": {"num": 10, "den": 1},
        "includeAudio": false, "videoCodec": "mpeg4-part2",
    });
    let project = &mut request["project"];
    match kind {
        "picture" => {}
        "video" => source["kind"] = json!("video"),
        "svg" => source["provider"] = json!({"format": "svg"}),
        "frame" => {
            source["kind"] = json!("video");
            source["provider"] = json!({
                "format": "image_sequence", "frames": ["f0", "f1", "f2", "f3", "f4"],
                "frame_rate": {"num": 10, "den": 1}, "start_number": 0
            });
            request["assets"] = json!({});
            request["frames"] = json!({"s": [file, file, file, file, file]});
        }
        "resource" => {
            let badge = file.with_file_name("badge.svg");
            if !badge.exists() {
                std::fs::write(
                    &badge,
                    r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><image href="a.png" width="96" height="64"/></svg>"#,
                )
                .expect("svg");
            }
            source["provider"] = json!({"format": "svg"});
            request["assets"] = json!({"s": badge});
            request["resources"] = json!({"s": {"a.png": file}});
        }
        "lut" => {
            project["effect_resources"] =
                json!([{"id": "grade", "kind": "lut3d", "locator": "asset://grade"}]);
            project["compositions"] = json!([{"id": "look", "output": "graded", "nodes": [
                {"id": "clip", "op": {"type": "clip"}},
                {"id": "graded", "op": {"type": "effect", "input": "clip", "effect": {
                    "id": "alpha2.effect.lut-3d", "version": 1, "resources": {"lut": "grade"}}}}
            ]}]);
            project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "look"});
            request["assets"] = json!({"s": corpus("cross_topology_parity.png")});
            request["effectAssets"] = json!({"grade": file});
        }
        "font" => {
            source = json!({"id": "s", "kind": "generated", "generator": {
                "type": "text", "text": "Still", "style": {"font_size": 0.5,
                    "position": {"x": 0.5, "y": 0.5}, "anchor": {"x": 0.5, "y": 0.5}}}});
            request["assets"] = json!({});
            request["fonts"] = json!([file]);
        }
        kind => unreachable!("{kind}"),
    }
    request["project"]["sources"] = json!([source]);
    request
}

#[cfg(feature = "extensions")]
#[test]
fn a_file_replaced_with_its_length_and_date_kept_is_drawn_anew() {
    let _gpu = gpu_test_lock();
    let fixture = |name: &str| std::fs::read(corpus(name)).expect("fixture");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    for (kind, name, first, second) in [
        (
            "picture",
            "s.png",
            flat_png([200, 0, 0]),
            flat_png([0, 0, 200]),
        ),
        (
            "frame",
            "s.png",
            flat_png([200, 0, 0]),
            flat_png([0, 0, 200]),
        ),
        (
            "resource",
            "s.png",
            flat_png([200, 0, 0]),
            flat_png([0, 0, 200]),
        ),
        ("svg", "s.svg", flat_svg("#c00000"), flat_svg("#0000c0")),
        ("lut", "s.cube", constant_lut("0.2"), constant_lut("0.8")),
        (
            "video",
            "s.mp4",
            fixture("bt601-full.mp4"),
            fixture("cfr-bt709-limited.mp4"),
        ),
        (
            "font",
            "s.ttf",
            fixture("../fonts/Alpha2Fixture.ttf"),
            fixture("../fonts/Alpha2FixtureStylesBold.ttf"),
        ),
    ] {
        let directory = scratch_directory(&format!("replaced-{kind}"));
        let file = directory.join(name);
        let length = first.len().max(second.len());
        let padded = |mut bytes: Vec<u8>| {
            bytes.resize(length, if kind == "svg" { b'\n' } else { 0 });
            bytes
        };
        std::fs::write(&file, padded(first)).expect("first file");
        let mut export = |output: &str, cached: bool| {
            let mut request = request_reading(kind, &file);
            request["output"] = json!(directory.join(output));
            if cached {
                request["renderCache"] =
                    json!({"directory": directory.join("cache"), "backlog": "wait"});
            }
            let request = parse_request(&request.to_string()).expect("request");
            let result = host.handle(request, &mut |_| Ok(())).expect(kind);
            let bytes = std::fs::read(directory.join(output)).expect("output");
            (result["renderCache"]["hits"].as_u64(), bytes)
        };
        let (_, drawn) = export("first.mp4", true);
        let (hits, again) = export("again.mp4", true);
        assert_eq!(hits, Some(5), "{kind}: nothing was replaced");
        assert!(again == drawn, "{kind}: nothing was replaced");

        replace_keeping_the_date(&file, &padded(second));
        let (_, expected) = export("uncached.mp4", false);
        assert!(
            expected != drawn,
            "{kind}: the files show different pictures"
        );
        let (hits, replaced) = export("replaced.mp4", true);
        assert_eq!(hits, Some(0), "{kind}: replaced");
        assert!(replaced == expected, "{kind}: replaced");
    }
}

fn replace_keeping_the_date(file: &Path, bytes: &[u8]) {
    let date = std::fs::metadata(file)
        .and_then(|metadata| metadata.modified())
        .expect("date");
    let next = file.with_extension("next");
    std::fs::write(&next, bytes).expect("other file");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&next)
        .and_then(|next| next.set_modified(date))
        .expect("set the date");
    std::fs::rename(&next, file).expect("replace");
}

#[test]
fn frames_of_a_file_replaced_during_an_export_are_not_kept_for_the_first() {
    let _gpu = gpu_test_lock();
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let second = alpha2_time::TICKS_PER_SECOND;
    for replaced in [false, true] {
        let directory = scratch_directory(&format!("replaced-late-{replaced}"));
        let (early, late) = (directory.join("early.png"), directory.join("late.png"));
        let [first, other] = [[200, 0, 0], [0, 0, 200]].map(|color| {
            let mut picture = flat_png(color);
            picture.resize(512, 0);
            picture
        });
        std::fs::write(&early, flat_png([0, 200, 0])).expect("early picture");
        std::fs::write(&late, &first).expect("late picture");
        let clip = |id: &str, start: i64, end: i64| {
            json!({"id": id, "source_id": id,
                "timeline_range": {"start": start * second, "end": end * second},
                "source_range": {"start": 0, "end": (end - start) * second}})
        };
        let mut export = |output: &str, cached: bool, during: &mut dyn FnMut()| {
            let mut request = json!({
                "protocolVersion": 2, "operation": "export", "requestId": "replaced-late",
                "project": {
                    "schema_version": 1, "id": "replaced", "name": "Replaced",
                    "settings": {"width": 96, "height": 64,
                                 "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                    "sources": [{"id": "early", "locator": "asset://early", "kind": "image"},
                                {"id": "late", "locator": "asset://late", "kind": "image"}],
                    "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video",
                        "clips": [clip("early", 0, 5), clip("late", 5, 6)]}]}
                },
                "assets": {"early": early, "late": late},
                "startTicks": 0, "endTicks": 6 * second,
                "frameRate": {"num": 10, "den": 1},
                "includeAudio": false, "videoCodec": "mpeg4-part2",
                "output": directory.join(output),
            });
            if cached {
                request["renderCache"] =
                    json!({"directory": directory.join("cache"), "backlog": "wait"});
            }
            let request = parse_request(&request.to_string()).expect("request");
            let mut once = Some(during);
            let result = host
                .handle(request, &mut |_| {
                    if let Some(during) = once.take() {
                        during();
                    }
                    Ok(())
                })
                .expect("export");
            let bytes = std::fs::read(directory.join(output)).expect("output");
            (result["renderCache"].clone(), bytes)
        };
        let (_, expected) = export("expected.mp4", false, &mut || ());
        let (report, _) = export("first.mp4", true, &mut || {
            if replaced {
                replace_keeping_the_date(&late, &other);
            }
        });
        if replaced {
            assert!(report["discarded"].as_u64() > Some(0), "{report}");
            replace_keeping_the_date(&late, &first);
        } else {
            assert_eq!(report["writes"], json!(60), "{report}");
            assert_eq!(report["discarded"], json!(0), "{report}");
        }
        let (again, drawn) = export("again.mp4", true, &mut || ());
        assert!(
            drawn == expected,
            "replaced {replaced}: {report}, then {again}"
        );
        let hits = again["hits"].as_u64().expect("hits");
        if replaced {
            assert!(hits <= 50, "a frame of the late picture was kept: {again}");
        } else {
            assert_eq!(hits, 60, "{again}");
        }
    }
}

fn cache_over(directory: &Path, file: &Path) -> (crate::render_cache::RenderCache, Vec<String>) {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest, Snapshot, StampedFiles};
    let mut files = StampedFiles::default();
    files.add(file);
    let cache = RenderCache::open(
        &RenderCacheRequest {
            directory: directory.to_path_buf(),
            quota_bytes: 1 << 30,
            backlog: Backlog::Wait,
        },
        Snapshot {
            identity: [8; 32],
            files,
        },
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let keys = (0..6)
        .map(|index| cache.key(MediaTime::from_ticks(index * 4_000), rate))
        .collect();
    (cache, keys)
}

#[test]
fn frames_are_stored_only_while_their_files_are_the_ones_the_export_began_with() {
    let directory = scratch_directory("cache-proof");
    let (file, frames) = (directory.join("input"), directory.join("cache"));
    std::fs::write(&file, b"first").expect("input");
    let (mut cache, keys) = cache_over(&frames, &file);
    for (seed, key) in (0..).zip(&keys[..2]) {
        cache.write(key.clone(), noise_frame(seed, 64, 64), false);
    }
    cache.settle();
    let stored = walk(&frames);
    assert_eq!(stored.len(), 2);
    for (seed, key) in (2..).zip(&keys[2..4]) {
        cache.write(key.clone(), noise_frame(seed, 64, 64), false);
    }
    replace_keeping_the_date(&file, b"other");
    cache.settle();
    assert_eq!(every_file(&frames), stored, "the second batch is deleted");
    assert!(!cache.accepts());
    cache.write(keys[5].clone(), noise_frame(5, 64, 64), false);
    let report = cache.finish();
    assert_eq!(report["writes"], json!(2), "{report}");
    assert_eq!(report["discarded"], json!(4), "{report}");
    assert_eq!(every_file(&frames), stored);
}

#[test]
fn a_stopped_export_keeps_the_frames_it_handed_over() {
    let directory = scratch_directory("cache-stopped");
    let (file, frames) = (directory.join("input"), directory.join("cache"));
    std::fs::write(&file, b"input").expect("input");
    let (mut cache, keys) = cache_over(&frames, &file);
    for (seed, key) in (0..).zip(&keys) {
        cache.write(key.clone(), noise_frame(seed, 64, 64), false);
    }
    drop(cache);
    let (mut retry, _) = cache_over(&frames, &file);
    assert!(keys.iter().all(|key| retry.read(key).is_some()));
    let report = retry.finish();
    assert_eq!(report["hits"], json!(6), "{report}");
}

#[test]
fn a_cache_stuck_while_it_looks_at_the_exports_files_is_left() {
    let directory = scratch_directory("cache-proof-stuck");
    let (file, frames) = (directory.join("input"), directory.join("cache"));
    std::fs::write(&file, b"input").expect("input");
    let (first_walk, frame, last_proof) = (1, 1, 1);
    crate::render_cache::INJECT_WRITER_STALL.with(|stall| {
        stall.set(Some((
            crate::heartbeat::InjectedStall::AfterOperations(first_walk + frame + last_proof),
            Duration::from_millis(300),
        )));
    });
    let (mut cache, keys) = cache_over(&frames, &file);
    cache.write(keys[0].clone(), noise_frame(0, 64, 64), false);
    let report = within(Duration::from_secs(60), "the stuck cache", || {
        cache.finish()
    });
    assert_eq!(report["abandoned"], json!(true), "{report}");
    assert_eq!(report["writes"], json!(0), "{report}");
    let left = every_file(&frames);
    assert!(
        left.len() == 1 && left[0].extension().is_some_and(|kind| kind == "tmp"),
        "{left:?}"
    );
}

#[test]
fn the_missing_fonts_of_cached_frames_are_named() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cache-missing-fonts");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let second = alpha2_time::TICKS_PER_SECOND;
    let font = corpus("../fonts/Alpha2Fixture.ttf");
    let supplied = alpha2_text::font_family(&std::fs::read(&font).expect("font"), 0)
        .expect("the fixture names its family");
    let span = |start: i64, end: i64| json!({"start": start * second, "end": end * second});
    let text =
        |id: &str, generator: Value| json!({"id": id, "kind": "generated", "generator": generator});
    let style = |family: &str| {
        json!({"font_family": family, "font_size": 0.2,
            "position": {"x": 0.5, "y": 0.5}, "anchor": {"x": 0.5, "y": 0.5}})
    };
    let clip = |id: &str, start: i64, end: i64| {
        json!({"id": id, "source_id": id, "timeline_range": span(start, end),
            "source_range": span(0, end - start)})
    };
    let project = |families: [&str; 5]| {
        let [caption, title, run, node, late] = families;
        json!({
            "schema_version": 1, "id": "fonts", "name": "Fonts",
            "settings": {"width": 96, "height": 64,
                         "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [
                text("title", json!({"type": "text", "style": style(title), "text": [
                    {"text": "one"}, {"text": "two", "style": {"font_family": run}}]})),
                text("card", json!({"type": "layout", "root": {"children": [
                    {"font_family": node, "text": {"mode": "constant", "value": "node"}}]}})),
                text("late", json!({"type": "text", "style": style(late), "text": "late"})),
            ],
            "timeline": {"tracks": [
                {"id": "v", "name": "V", "kind": "video", "clips": [clip("title", 0, 1), clip("late", 1, 2)]},
                {"id": "w", "name": "W", "kind": "video", "clips": [clip("card", 0, 1)]},
                {"id": "subs", "name": "Subtitles", "kind": "caption", "captions": {"style": style(caption), "cues": [
                    {"timeline_range": span(0, 1), "text": "cue"}]}},
            ]}
        })
    };
    for (families, missing) in [
        (
            [
                "Cue Sans",
                "Title Sans",
                "Run Sans",
                "Node Sans",
                "Late Sans",
            ],
            json!(["Cue Sans", "Node Sans", "Run Sans", "Title Sans"]),
        ),
        ([supplied.as_str(); 5], json!([])),
    ] {
        for hits in [0, 10] {
            let request = json!({
                "protocolVersion": 2, "operation": "export", "requestId": "fonts",
                "project": project(families), "assets": {}, "fonts": [font],
                "startTicks": 0, "endTicks": second, "frameRate": {"num": 10, "den": 1},
                "includeAudio": false, "videoCodec": "mpeg4-part2",
                "renderCache": {"directory": directory.join("cache"), "backlog": "wait"},
                "output": directory.join("out.mp4"), "overwrite": true,
            });
            let request = parse_request(&request.to_string()).expect("request");
            let result = host.handle(request, &mut |_| Ok(())).expect("export");
            assert_eq!(result["renderCache"]["hits"], json!(hits), "{missing}");
            assert_eq!(result["unmatchedFontFamilies"], missing, "{hits} hits");
        }
    }
}

#[test]
fn a_frame_dump_has_cached_frames_in_the_order_of_the_video() {
    let directory = scratch_directory("cache-frame-dump");
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "tests::render_cache::frame_dump_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("ALPHA2_EXPORT_FRAMES_Y4M", directory.join("frames.y4m"))
        .output()
        .expect("child");
    alpha2_test_support::assert_child_ran(&output, "frame_dump_child");
}

#[test]
#[ignore = "run by a_frame_dump_has_cached_frames_in_the_order_of_the_video"]
fn frame_dump_child() {
    let dump = PathBuf::from(std::env::var_os("ALPHA2_EXPORT_FRAMES_Y4M").expect("a dump"));
    let directory = dump.parent().expect("directory");
    let mut host = create_host_with(
        VideoDecodePolicy::Software,
        crate::config::RendererPolicy::Cpu,
    )
    .expect("host");
    let frames = 45_i64;
    let frame_ticks = 4_000;
    let names = (0..frames).map(|index| format!("gray{index}"));
    let sources = names.clone().zip(1_u8..).map(|(id, level)| {
        let level = f64::from(level) / 50.0;
        json!({"id": id, "kind": "generated", "generator": {"type": "fill", "paint": {
            "type": "solid", "color": {"red": level, "green": level, "blue": level, "alpha": 1}}}})
    });
    let clips = names.zip(0_i64..).map(|(id, index)| {
        json!({"id": id, "source_id": id,
            "timeline_range": {"start": index * frame_ticks, "end": (index + 1) * frame_ticks},
            "source_range": {"start": 0, "end": frame_ticks}})
    });
    let project = json!({
        "schema_version": 1, "id": "grays", "name": "Grays",
        "settings": {"width": 32, "height": 32,
                     "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": sources.collect::<Vec<_>>(),
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video",
                                 "clips": clips.collect::<Vec<_>>()}]}
    });
    let mut dumped = |from: i64, until: i64, cached: bool| {
        let mut request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "dump",
            "project": project, "assets": {},
            "startTicks": from * frame_ticks, "endTicks": until * frame_ticks,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false, "videoCodec": "mpeg4-part2",
            "output": directory.join("out.mp4"), "overwrite": true,
        });
        if cached {
            request["renderCache"] =
                json!({"directory": directory.join("cache"), "backlog": "wait"});
        }
        let request = parse_request(&request.to_string()).expect("request");
        let result = host.handle(request, &mut |_| Ok(())).expect("export");
        let hits = result["renderCache"]["hits"].as_u64();
        (hits, std::fs::read(&dump).expect("the dump"))
    };
    let (_, plain) = dumped(0, frames, false);
    assert_eq!(dumped(10, 20, true).0, Some(0));
    let (hits, mixed) = dumped(0, frames, true);
    assert_eq!(hits, Some(10));
    let lumas = |bytes: &[u8]| {
        let picture = b"FRAME\n".len() + 32 * 32 * 3 / 2;
        let pictures = bytes.len() - bytes.len() % picture;
        let first = bytes.len() - pictures + b"FRAME\n".len();
        bytes[first..]
            .iter()
            .step_by(picture)
            .copied()
            .collect::<Vec<_>>()
    };
    let wanted = lumas(&plain);
    assert_eq!(wanted.len(), 45);
    assert!(wanted.is_sorted_by(|a, b| a < b), "{wanted:?}");
    assert_eq!(lumas(&mixed), wanted);
    assert!(mixed == plain, "the dumps differ beyond their order");
}

fn slideshow_request(
    shows: &[(&str, &str)],
    pictures: &[(&str, &str)],
    render_cache: Option<&Path>,
    output: &Path,
) -> Value {
    let frame = 4_000_i64;
    let clips = shows
        .iter()
        .enumerate()
        .map(|(slot, (source, cache))| {
            let start = i64::try_from(slot).expect("slot") * 2 * frame;
            json!({
                "id": format!("clip-{slot}"), "source_id": source, "cache": cache,
                "timeline_range": {"start": start, "end": start + 2 * frame},
                "source_range": {"start": 0, "end": 2 * frame}
            })
        })
        .collect::<Vec<_>>();
    let sources = pictures
        .iter()
        .map(|(id, _)| json!({"id": id, "locator": format!("fixture://{id}"), "kind": "image"}))
        .collect::<Vec<_>>();
    let assets = pictures
        .iter()
        .map(|(id, picture)| {
            (
                (*id).to_owned(),
                json!(
                    Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("../../tests")
                        .join(picture)
                ),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let mut request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "slideshow",
        "project": {
            "schema_version": 1, "id": "slideshow", "name": "Slideshow",
            "settings": {"width": 64, "height": 48,
                         "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
            "sources": sources,
            "timeline": {"tracks": [
                {"id": "video", "name": "Video", "kind": "video", "clips": clips}
            ]}
        },
        "assets": assets,
        "startTicks": 0,
        "endTicks": i64::try_from(shows.len()).expect("shows") * 2 * frame,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false, "videoCodec": "mpeg4-part2",
        "output": output,
    });
    if let Some(cache) = render_cache {
        request["renderCache"] =
            json!({"directory": cache, "quotaBytes": 1 << 30, "backlog": "wait"});
    }
    request
}

#[test]
fn an_export_holds_only_the_stills_its_frame_shows() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("slideshow");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let pictures = [
        ("a", "golden/blend_modes.png"),
        ("b", "golden/chroma_key.png"),
        ("c", "golden/film_grain.png"),
        ("d", "corpus/cross_topology_parity.png"),
        ("e", "golden/blend_modes.png"),
    ];
    let mut export = |shows: &[(&str, &str)], name: &str| {
        let request = slideshow_request(shows, &pictures, None, &directory.join(name));
        let request = parse_request(&request.to_string()).expect("request");
        host.handle(request, &mut |_| Ok(())).expect("export")
    };
    let auto = "auto";
    let returning = export(
        &[
            ("a", auto),
            ("b", auto),
            ("c", auto),
            ("a", auto),
            ("d", auto),
        ],
        "returning.mp4",
    );
    assert_eq!(
        returning["performance"]["peakResidentStills"],
        json!(1),
        "{}",
        returning["performance"]
    );
    export(
        &[
            ("a", auto),
            ("b", auto),
            ("c", auto),
            ("e", auto),
            ("d", auto),
        ],
        "fresh.mp4",
    );
    let bytes = |name: &str| std::fs::read(directory.join(name)).expect("output");
    assert!(
        bytes("returning.mp4") == bytes("fresh.mp4"),
        "a still that comes back draws its own picture"
    );

    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwencode"
    ))]
    // A Windows device may encode HEVC or AV1 and not this export's H.264.
    if host
        .gpu_output_capability()
        .is_ok_and(|capability| capability.codec == NativeVideoCodec::H264)
    {
        let shows = [
            ("a", auto),
            ("b", auto),
            ("c", auto),
            ("a", auto),
            ("d", auto),
        ];
        let mut request = slideshow_request(&shows, &pictures, None, &directory.join("gpu.mp4"));
        request["project"]["settings"]["width"] = json!(640);
        request["project"]["settings"]["height"] = json!(360);
        request["videoCodec"] = json!("h264");
        let request = parse_request(&request.to_string()).expect("request");
        let gpu = host.handle(request, &mut |_| Ok(())).expect("export");
        assert_eq!(gpu["videoPipeline"], json!("gpu-resident"), "{gpu}");
        assert_eq!(
            gpu["performance"]["peakResidentStills"],
            json!(1),
            "{}",
            gpu["performance"]
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_copy_and_a_gpu_resident_export_report_the_render_cache_unavailable() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("render-cache-unavailable");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let second = alpha2_time::TICKS_PER_SECOND;
    let render_cache = json!({"directory": cache, "quotaBytes": 1 << 30, "backlog": "wait"});
    let copy = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "copy-cache", "operation": "export",
            "project": {
                "schema_version": 1, "id": "copy", "name": "Copy",
                "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "fixture://video", "kind": "video", "has_audio": true}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": 2 * second},
                    "source_range": {"start": 0, "end": 2 * second}
                }]}]},
                "audio": {"limiter": null}
            },
            "assets": {"video": corpus("h264-bt709-copy.mp4")},
            "startTicks": 0, "endTicks": 2 * second,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": true,
            "videoCodec": "h264",
            "strategy": "require-copy",
            "renderCache": render_cache,
            "output": directory.join("copy.mp4"),
        })
        .to_string(),
    )
    .expect("request");
    let copied = host.handle(copy, &mut |_| Ok(())).expect("copy");
    assert_eq!(copied["videoPipeline"], json!("packet-copy"), "{copied}");
    assert_eq!(
        copied["renderCache"],
        json!({"status": "unavailable", "reason": "a copy renders nothing to bake"}),
        "{copied}"
    );

    #[cfg(all(any(target_os = "linux", target_os = "macos"), feature = "hwencode"))]
    {
        let mut host = create_gpu_test_host(VideoDecodePolicy::Auto).expect("host");
        match host.gpu_output_capability() {
            Ok(_) => {
                let shows = [("a", "auto"), ("a", "auto")];
                let mut request = slideshow_request(
                    &shows,
                    &[("a", "golden/blend_modes.png")],
                    Some(&cache),
                    &directory.join("gpu.mp4"),
                );
                request["project"]["settings"]["width"] = json!(640);
                request["project"]["settings"]["height"] = json!(360);
                request["videoCodec"] = json!("h264");
                let request = parse_request(&request.to_string()).expect("request");
                let gpu = host.handle(request, &mut |_| Ok(())).expect("export");
                assert_eq!(gpu["videoPipeline"], json!("gpu-resident"), "{gpu}");
                assert_eq!(
                    gpu["renderCache"],
                    json!({
                        "status": "unavailable",
                        "reason": "the GPU-resident path does not read frames back"
                    }),
                    "{gpu}"
                );
            }
            Err(reason) => eprintln!("note: only the copy is checked: {reason}"),
        }
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// An upload's staging lives until a submission, and a run of cached frames submits nothing, so
/// cached frames must upload no source.
#[test]
fn a_frame_the_render_cache_holds_uploads_no_source() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cached-uploads");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let mut export_video = |name: &str| {
        let request = parse_request(
            &json!({
                "protocolVersion": 2, "operation": "export", "requestId": "cached",
                "project": project,
                "assets": {"video-source": corpus("h264-long-gop.mp4")},
                "startTicks": 0, "endTicks": 120_000,
                "frameRate": {"num": 30, "den": 1},
                "includeAudio": false, "videoCodec": "mpeg4-part2",
                "renderCache": {"directory": cache, "quotaBytes": 1 << 30, "backlog": "wait"},
                "output": directory.join(name),
            })
            .to_string(),
        )
        .expect("request");
        host.handle(request, &mut |_| Ok(())).expect("export")
    };
    let first = export_video("first.mp4");
    assert_eq!(first["renderCache"]["writes"], json!(30));
    assert!(first["performance"]["sourceUploadBytes"].as_u64() > Some(0));
    let second = export_video("second.mp4");
    assert_eq!(
        second["renderCache"]["hits"],
        json!(30),
        "{}",
        second["renderCache"]
    );
    assert_eq!(
        second["performance"]["sourceUploadBytes"],
        json!(0),
        "{}",
        second["performance"]
    );

    let pictures = [("a", "golden/blend_modes.png")];
    let shows = [("a", "auto"), ("a", "auto"), ("a", "bypass")];
    let mut export_still = |name: &str| {
        let request = slideshow_request(&shows, &pictures, Some(&cache), &directory.join(name));
        let request = parse_request(&request.to_string()).expect("request");
        host.handle(request, &mut |_| Ok(())).expect("export")
    };
    let rendered = export_still("still-first.mp4");
    assert_eq!(rendered["renderCache"]["writes"], json!(4));
    let taken = export_still("still-second.mp4");
    assert_eq!(
        taken["renderCache"]["hits"],
        json!(4),
        "{}",
        taken["renderCache"]
    );
    let bytes = |name: &str| std::fs::read(directory.join(name)).expect("output");
    assert!(
        bytes("still-first.mp4") == bytes("still-second.mp4"),
        "a still that waited through cached frames draws the same picture"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn the_render_cache_evicts_old_unpinned_frames_first() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("evict");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let pinned = still_project([0.0, 0.0, 0.0], "pin");
    export_with_render_cache(&mut host, &pinned, &cache, &directory.join("a.mp4"), 3);
    let unpinned = still_project([0.2, 0.0, 0.0], "auto");
    export_with_render_cache(&mut host, &unpinned, &cache, &directory.join("b.mp4"), 3);
    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
    for frame in walk(&cache) {
        std::fs::File::options()
            .write(true)
            .open(&frame)
            .and_then(|file| file.set_modified(hour_ago))
            .expect("age");
    }
    let frame_bytes = std::fs::metadata(&walk(&cache)[0]).expect("frame").len();
    let request = parse_request(
        &json!({
            "protocolVersion": 2, "operation": "export", "requestId": "quota",
            "project": still_project([0.4, 0.0, 0.0], "auto"),
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "startTicks": 0, "endTicks": 12_000, "frameRate": {"num": 30, "den": 1},
            "includeAudio": false, "videoCodec": "mpeg4-part2",
            "renderCache": {
                "directory": cache, "quotaBytes": frame_bytes * 6 + frame_bytes / 2,
                "backlog": "wait",
            },
            "output": directory.join("c.mp4"),
        })
        .to_string(),
    )
    .expect("request");
    let result = host.handle(request, &mut |_| Ok(())).expect("export");
    assert_eq!(
        result["renderCache"]["evictions"],
        json!(3),
        "{}",
        result["renderCache"]
    );
    let left = walk(&cache);
    assert_eq!(left.len(), 6);
    assert_eq!(
        left.iter()
            .filter(|path| path.to_string_lossy().ends_with(".pinned.frame"))
            .count(),
        3,
        "the pinned frames outlived the unpinned ones"
    );
    std::fs::remove_dir_all(&directory).ok();
}

fn every_file(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files = entries
        .flatten()
        .flat_map(|entry| {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                every_file(&entry.path())
            } else {
                vec![entry.path()]
            }
        })
        .collect::<Vec<_>>();
    files.sort();
    files
}

fn walk(cache: &Path) -> Vec<PathBuf> {
    let mut files = every_file(cache);
    files.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "frame")
    });
    files
}

#[test]
fn the_render_cache_quota_holds_while_frames_are_written() {
    use crate::render_cache::{Backlog, BakedFrame, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-quota");
    // Noise does not compress, so each frame costs about its raw size.
    let frame = |seed: u8| {
        let mut state = u32::from(seed) + 1;
        let mut noise = |length: usize| {
            (0..length)
                .map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    state.to_le_bytes()[2]
                })
                .collect::<Vec<_>>()
        };
        BakedFrame {
            y: noise(64 * 64),
            u: noise(32 * 32),
            v: noise(32 * 32),
        }
    };
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 20_000,
        backlog: Backlog::Wait,
    };
    let mut cache = RenderCache::open(
        &request,
        [1; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    for index in 0..6_u8 {
        let key = cache.key(MediaTime::from_ticks(i64::from(index) * 4_000), rate);
        cache.write(key, frame(index), false);
    }
    let report = cache.finish();
    assert_eq!(report["writes"], json!(3), "{report}");
    assert_eq!(report["quotaSkips"], json!(3), "{report}");
    let stored: u64 = walk(&directory)
        .iter()
        .map(|path| std::fs::metadata(path).expect("frame").len())
        .sum();
    assert!(stored <= 20_000, "{stored} bytes stored");

    let hour_ago = std::time::SystemTime::now() - Duration::from_secs(3_600);
    for path in walk(&directory) {
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(hour_ago))
            .expect("age");
    }
    let mut later = RenderCache::open(
        &request,
        [2; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let key = later.key(MediaTime::from_ticks(0), rate);
    later.write(key, frame(9), false);
    let report = later.finish();
    assert_eq!(report["writes"], json!(1), "{report}");
    assert!(report["evictions"].as_u64().unwrap_or(0) >= 1, "{report}");
    std::fs::remove_dir_all(&directory).ok();
}

fn h264_frames(width: u32, height: u32) -> crate::render_cache::FrameFormat {
    crate::render_cache::FrameFormat {
        width,
        height,
        encoding: alpha2_media::YuvEncoding::export(alpha2_media::VideoCodec::H264),
    }
}

fn noise_frame(seed: u32, width: usize, height: usize) -> crate::render_cache::BakedFrame {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let mut noise = |length: usize| {
        (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                state.to_le_bytes()[2]
            })
            .collect::<Vec<_>>()
    };
    crate::render_cache::BakedFrame {
        y: noise(width * height),
        u: noise(width.div_ceil(2) * height.div_ceil(2)),
        v: noise(width.div_ceil(2) * height.div_ceil(2)),
    }
}

fn age(path: &Path, seconds: u64) {
    std::fs::File::options()
        .write(true)
        .open(path)
        .and_then(|file| {
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(seconds))
        })
        .expect("age");
}

fn stored_bytes(cache: &Path) -> u64 {
    walk(cache)
        .iter()
        .map(|path| std::fs::metadata(path).expect("frame").len())
        .sum()
}

/// User files under the cache directory, named like frames in directories the cache did not name,
/// or behind a symbolic link, are never counted or deleted.
#[test]
fn the_render_cache_deletes_only_what_it_wrote() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-foreign");
    let cache = directory.join("cache");
    let outside = directory.join("outside");
    let snapshot = "a".repeat(64);
    let frame_name = format!("ab{}.frame", "c".repeat(62));
    let foreign = [
        cache.join("v1/footage/clip.mov"),
        cache.join("v2/footage/clip.mov"),
        cache.join("v2/ab/clip.mov"),
        cache.join(format!("v2/{snapshot}/ab/notes.txt")),
        cache.join(format!("v2/{snapshot}/footage/{frame_name}")),
        cache.join(format!("v2/{snapshot}/ab/{frame_name}.bak")),
        outside.join(&frame_name),
        outside.join("clip.mov"),
    ];
    for path in &foreign {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, vec![7_u8; 50_000]).expect("foreign file");
        age(path, 3_600);
    }
    // Joined a component at a time: `mklink` reads a `/` inside a path as a switch.
    for link in [
        cache.join("v1").join("ab"),
        cache.join("v2").join(&snapshot).join("cd"),
        cache.join("v2").join("b".repeat(64)),
    ] {
        std::fs::create_dir_all(link.parent().expect("parent")).expect("folder");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        // A junction needs no privilege on Windows, unlike a symbolic link.
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()
                .expect("mklink");
            assert!(made.status.success(), "{made:?}");
        }
    }
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = RenderCacheRequest {
        directory: cache.clone(),
        quota_bytes: 20_000,
        backlog: Backlog::Wait,
    };
    let mut writer = RenderCache::open(
        &request,
        [1; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    for index in 0..3_u32 {
        let key = writer.key(MediaTime::from_ticks(i64::from(index) * 4_000), rate);
        writer.write(key, noise_frame(index, 64, 64), false);
        writer.settle();
    }
    let report = writer.finish();
    let missing = foreign
        .iter()
        .filter(|path| !path.is_file())
        .collect::<Vec<_>>();
    assert!(
        missing.is_empty(),
        "the cache deleted {missing:?}: {report}"
    );
    assert_eq!(report["writes"], json!(3), "{report}");
    assert_eq!(report["evictions"], json!(0), "{report}");
    std::fs::remove_dir_all(&directory).ok();
}

/// H.264 sites chroma left and AV1/VP9 at the center, so the packing format is part of the key;
/// codecs that pack alike share it.
#[test]
fn a_render_cache_key_covers_the_size_and_encoding_of_its_frames() {
    use crate::render_cache::{Backlog, FrameFormat, RenderCache, RenderCacheRequest};
    use alpha2_media::{
        ChromaLocation, ColorMatrix, ColorPrimaries, ColorRange, TransferFunction, VideoCodec,
        YuvEncoding,
    };
    let directory = scratch_directory("cache-format-keys");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 20,
        backlog: Backlog::Wait,
    };
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let h264 = h264_frames(64, 64);
    let with = |change: &dyn Fn(&mut YuvEncoding)| {
        let mut format = h264;
        change(&mut format.encoding);
        format
    };
    let key = |format: FrameFormat| {
        let cache =
            RenderCache::open(&request, [9; 32], format, &CancelToken::default()).expect("cache");
        let key = cache.key(MediaTime::from_ticks(0), rate);
        assert_eq!(cache.finish()["status"], json!("used"));
        key
    };
    let av1 = FrameFormat {
        encoding: YuvEncoding::export(VideoCodec::Av1),
        ..h264
    };
    let vp9 = FrameFormat {
        encoding: YuvEncoding::export(VideoCodec::Vp9),
        ..h264
    };
    let distinct = [
        ("h264", h264),
        ("av1", av1),
        ("wider", h264_frames(66, 64)),
        ("taller", h264_frames(64, 66)),
        (
            "full range",
            with(&|encoding| encoding.color.range = ColorRange::Full),
        ),
        (
            "bt601 matrix",
            with(&|encoding| encoding.color.matrix = ColorMatrix::Bt601),
        ),
        (
            "bt2020 primaries",
            with(&|encoding| encoding.color.primaries = ColorPrimaries::Bt2020),
        ),
        (
            "srgb transfer",
            with(&|encoding| encoding.color.transfer = TransferFunction::Srgb),
        ),
        (
            "top-left chroma",
            with(&|encoding| encoding.chroma = ChromaLocation::TopLeft),
        ),
    ]
    .map(|(name, format)| (name, key(format)));
    for (index, (name, key)) in distinct.iter().enumerate() {
        for (other, other_key) in &distinct[index + 1..] {
            assert_ne!(key, other_key, "{name} and {other} share a key");
        }
    }
    assert_eq!(key(vp9), key(av1), "AV1 and VP9 pack alike");
    assert_eq!(key(h264), distinct[0].1, "a key is stable");
}

#[test]
fn a_render_cache_frame_baked_for_one_encoding_is_not_taken_for_another() {
    use crate::render_cache::{Backlog, FrameFormat, RenderCache, RenderCacheRequest};
    use alpha2_media::{VideoCodec, YuvEncoding};
    let directory = scratch_directory("cache-format-reuse");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 20,
        backlog: Backlog::Wait,
    };
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let time = MediaTime::from_ticks(0);
    let h264 = h264_frames(64, 64);
    let av1 = FrameFormat {
        encoding: YuvEncoding::export(VideoCodec::Av1),
        ..h264
    };
    let mut baking =
        RenderCache::open(&request, [9; 32], h264, &CancelToken::default()).expect("cache");
    let h264_key = baking.key(time, rate);
    baking.write(h264_key.clone(), noise_frame(1, 64, 64), false);
    assert_eq!(baking.finish()["writes"], json!(1));
    let h264_frame = walk(&directory).pop().expect("the H.264 frame");

    let mut other =
        RenderCache::open(&request, [9; 32], av1, &CancelToken::default()).expect("cache");
    let av1_key = other.key(time, rate);
    assert_ne!(av1_key, h264_key);
    assert!(other.read(&av1_key).is_none(), "AV1 took an H.264 frame");
    assert!(other.read(&h264_key).is_none(), "AV1 took an H.264 frame");
    // The H.264 frame's file under the AV1 key: only its header tells them apart.
    let av1_snapshot = std::fs::read_dir(directory.join("v2"))
        .expect("snapshots")
        .map(|entry| entry.expect("snapshot").path())
        .find(|snapshot| !h264_frame.starts_with(snapshot))
        .expect("the AV1 snapshot");
    let forged = av1_snapshot
        .join(&av1_key[..2])
        .join(format!("{av1_key}.frame"));
    std::fs::create_dir_all(forged.parent().expect("shard")).expect("shard");
    std::fs::copy(&h264_frame, &forged).expect("copy");
    assert!(other.read(&av1_key).is_none(), "AV1 took an H.264 frame");
    assert!(!forged.exists(), "the mismatched frame was kept");
    let report = other.finish();
    assert_eq!(report["hits"], json!(0), "{report}");
    assert_eq!(report["corrupt"], json!(1), "{report}");

    let mut again =
        RenderCache::open(&request, [9; 32], h264, &CancelToken::default()).expect("cache");
    let frame = again.read(&h264_key).expect("the H.264 frame");
    assert_eq!(frame.y, noise_frame(1, 64, 64).y);
    assert_eq!(again.finish()["hits"], json!(1));
}

/// Busy-skipped frames are re-rendered and offered to a full writer, which must not delete a frame
/// the retry is about to read.
#[test]
fn a_retry_into_a_full_cache_takes_every_frame_the_first_attempt_baked() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-retry");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let time = |index: u32| MediaTime::from_ticks(i64::from(index) * 4_000);
    let request = |quota_bytes| RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes,
        backlog: Backlog::Wait,
    };
    let mut first = RenderCache::open(
        &request(1 << 30),
        [2; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    for index in (0..10_u32).step_by(2) {
        let key = first.key(time(index), rate);
        first.write(key, noise_frame(index, 64, 64), false);
        first.settle();
    }
    let first = first.finish();
    assert_eq!(first["writes"], json!(5), "{first}");
    let baked = stored_bytes(&directory);
    for path in walk(&directory) {
        age(&path, 600);
    }
    let mut retry = RenderCache::open(
        &request(baked + baked / 10),
        [2; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let mut hits = 0;
    for index in 0..10_u32 {
        let key = retry.key(time(index), rate);
        if retry.read(&key).is_some() {
            hits += 1;
        } else {
            retry.write(key, noise_frame(index, 64, 64), false);
            retry.settle();
        }
    }
    let report = retry.finish();
    assert_eq!(hits, 5, "{report}");
    assert_eq!(report["evictions"], json!(0), "{report}");
    std::fs::remove_dir_all(&directory).ok();
}

/// FAT stores even seconds and a network share uses the server's clock, so a frame can look older
/// than the export that wrote it.
#[test]
fn an_export_never_deletes_its_own_frames_whatever_their_modification_time() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-coarse");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 9_000,
        backlog: Backlog::Wait,
    };
    let mut cache = RenderCache::open(
        &request,
        [3; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let key = cache.key(MediaTime::from_ticks(0), rate);
    cache.write(key, noise_frame(0, 64, 64), false);
    cache.settle();
    let written = walk(&directory);
    assert_eq!(written.len(), 1);
    age(&written[0], 3);
    let key = cache.key(MediaTime::from_ticks(4_000), rate);
    cache.write(key, noise_frame(1, 64, 64), false);
    cache.settle();
    let report = cache.finish();
    assert!(
        written[0].is_file(),
        "the export deleted its own frame: {report}"
    );
    assert_eq!(report["evictions"], json!(0), "{report}");
    assert_eq!(report["quotaSkips"], json!(1), "{report}");
    std::fs::remove_dir_all(&directory).ok();
}

/// Each export walks the directory again as it writes, so it counts and evicts the other's frames.
#[test]
fn concurrent_exports_into_one_cache_leave_it_within_its_quota() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-concurrent");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let quota_bytes = 60_000;
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes,
        backlog: Backlog::Wait,
    };
    let mut one = RenderCache::open(
        &request,
        [4; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let mut two = RenderCache::open(
        &request,
        [5; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    for index in 0..20_u32 {
        let time = MediaTime::from_ticks(i64::from(index) * 4_000);
        for (cache, seed) in [(&mut one, index), (&mut two, index + 100)] {
            let key = cache.key(time, rate);
            cache.write(key, noise_frame(seed, 64, 64), false);
            cache.settle();
        }
        assert!(
            stored_bytes(&directory) <= quota_bytes + 2 * (quota_bytes / 16 + 7_000),
            "frame {index}: {} bytes stored",
            stored_bytes(&directory)
        );
    }
    let (one, two) = (one.finish(), two.finish());
    let stored = stored_bytes(&directory);
    assert!(stored <= quota_bytes, "{stored} bytes stored: {one} {two}");
    std::fs::remove_dir_all(&directory).ok();
}

/// Under `wait` the writer holds at most [`BACKLOG_FRAMES`] frames, the one being stored included.
///
/// [`BACKLOG_FRAMES`]: crate::render_cache::BACKLOG_FRAMES
#[test]
fn a_waiting_export_hands_the_writer_at_most_its_backlog() {
    use crate::render_cache::{BACKLOG_FRAMES, Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-wait");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: Backlog::Wait,
    };
    // Large noise frames are slow enough to compress that the export catches up with the writer.
    let frames = (0..6_u32)
        .map(|seed| noise_frame(seed, 1024, 1024))
        .collect::<Vec<_>>();
    let mut cache = RenderCache::open(
        &request,
        [6; 32],
        h264_frames(1024, 1024),
        &CancelToken::default(),
    )
    .expect("cache");
    let mut most = 0;
    for (index, frame) in (0_i64..).zip(frames) {
        let key = cache.key(MediaTime::from_ticks(index * 4_000), rate);
        cache.write(key, frame, false);
        most = most.max(cache.held());
    }
    let report = cache.finish();
    assert_eq!(report["writes"], json!(6), "{report}");
    assert!(
        most <= BACKLOG_FRAMES,
        "the writer held {most} frames: {report}"
    );
    std::fs::remove_dir_all(&directory).ok();
}

/// Once the quota is full nothing more is handed to the writer, so no frame is compressed only to
/// be dropped.
#[test]
fn the_render_cache_writer_never_holds_up_a_skipping_export() {
    use crate::render_cache::{Backlog, BakedFrame, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-backlog");
    let frame = || BakedFrame {
        y: vec![7; 256 * 256],
        u: vec![8; 128 * 128],
        v: vec![9; 128 * 128],
    };
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = |quota_bytes, backlog| RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes,
        backlog,
    };
    let mut cache = RenderCache::open(
        &request(1 << 30, Backlog::Skip),
        [3; 32],
        h264_frames(256, 256),
        &CancelToken::default(),
    )
    .expect("cache");
    for index in 0..40_i64 {
        if cache.accepts() {
            let key = cache.key(MediaTime::from_ticks(index * 4_000), rate);
            cache.write(key, frame(), false);
        }
    }
    let report = cache.finish();
    let (writes, busy, errors) = (
        report["writes"].as_u64().expect("writes"),
        report["busySkips"].as_u64().expect("busySkips"),
        report["writeErrors"].as_u64().expect("writeErrors"),
    );
    assert!(writes >= 1, "{report}");
    // A failed write drops only its own frame.
    assert_eq!(writes + busy + errors, 40, "{report}");
    assert_eq!(report["backlog"], json!("skip"));

    let mut full = RenderCache::open(
        &request(10, Backlog::Wait),
        [4; 32],
        h264_frames(256, 256),
        &CancelToken::default(),
    )
    .expect("cache");
    let key = full.key(MediaTime::from_ticks(0), rate);
    full.write(key, frame(), false);
    full.settle();
    assert!(!full.accepts());
    assert!(!full.accepts());
    let report = full.finish();
    assert_eq!(report["writes"], json!(0), "{report}");
    assert_eq!(report["quotaSkips"], json!(3), "{report}");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_render_cache_that_cannot_be_opened_never_fails_the_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cache-unopenable");
    let blocker = directory.join("not-a-directory");
    std::fs::write(&blocker, b"a file where the cache would go").expect("blocker");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    let result = export_with_render_cache(
        &mut host,
        &project,
        &blocker.join("cache"),
        &directory.join("a.mp4"),
        3,
    );
    let report = &result["renderCache"];
    assert_eq!(report["status"], json!("unavailable"), "{report}");
    assert!(
        report["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("cannot be created")),
        "{report}"
    );
    assert_eq!(result["videoPipeline"], json!("readback"), "{result}");
    assert!(directory.join("a.mp4").is_file());
    std::fs::remove_dir_all(&directory).ok();
}

/// Hashing nothing would give every build with an unreadable executable the same key.
#[test]
fn an_unreadable_executable_leaves_the_render_cache_unused() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("unreadable-binary");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    crate::host::INJECT_UNREADABLE_BINARY.with(|inject| inject.set(true));
    let result = export_with_render_cache(&mut host, &project, &cache, &directory.join("a.mp4"), 3);
    crate::host::INJECT_UNREADABLE_BINARY.with(|inject| inject.set(false));
    let report = &result["renderCache"];
    assert_eq!(report["status"], json!("unavailable"), "{report}");
    assert!(
        report["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("executable")),
        "{report}"
    );
    assert!(
        walk(&cache).is_empty(),
        "frames were baked under no build's identity"
    );
    assert!(directory.join("a.mp4").is_file());
    std::fs::remove_dir_all(&directory).ok();
}

/// The writer blocks forever at its first stored frame and is watched with a short limit.
fn export_with_a_stuck_cache_writer(
    host: &mut Host,
    project: &Value,
    cache: &Path,
    output: &Path,
    backlog: &str,
) -> Value {
    crate::render_cache::INJECT_WRITER_STALL.with(|stall| {
        stall.set(Some((
            crate::heartbeat::InjectedStall::AfterOperations(1),
            Duration::from_millis(300),
        )));
    });
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "stuck-cache",
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "startTicks": 0,
            "endTicks": 12 * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "renderCache": {"directory": cache, "quotaBytes": 1 << 30, "backlog": backlog},
            "output": output,
        })
        .to_string(),
    )
    .expect("request");
    within(
        Duration::from_secs(60),
        "the export with a stuck cache",
        || {
            host.handle(request, &mut |_| Ok(()))
                .expect("a stuck cache never fails the export")
        },
    )
}

#[test]
fn a_render_cache_writer_stuck_in_its_filesystem_is_left_and_the_export_succeeds() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("stuck-cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    for backlog in ["skip", "wait"] {
        let cache = directory.join(format!("cache-{backlog}"));
        let output = directory.join(format!("{backlog}.mp4"));
        let result =
            export_with_a_stuck_cache_writer(&mut host, &project, &cache, &output, backlog);
        let report = &result["renderCache"];
        assert_eq!(report["status"], json!("used"), "{backlog}: {report}");
        assert_eq!(report["abandoned"], json!(true), "{backlog}: {report}");
        assert_eq!(report["writes"], json!(0), "{backlog}: {report}");
        assert_eq!(result["frames"], json!(12), "{backlog}: {result}");
        assert!(output.is_file(), "{backlog}: the output was published");

        // The directory is off for the rest of the process.
        let again = export_with_render_cache(
            &mut host,
            &project,
            &cache,
            &directory.join(format!("{backlog}-again.mp4")),
            12,
        );
        let report = &again["renderCache"];
        assert_eq!(
            report["status"],
            json!("unavailable"),
            "{backlog}: {report}"
        );
        assert!(
            report["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("off for the rest of this process")),
            "{backlog}: {report}"
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_cancelled_export_stops_waiting_for_a_stuck_render_cache_writer() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cancelled-cache");
    let request = crate::render_cache::RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: crate::render_cache::Backlog::Wait,
    };
    crate::render_cache::INJECT_WRITER_STALL.with(|stall| {
        stall.set(Some((
            crate::heartbeat::InjectedStall::AfterOperations(1),
            Duration::from_secs(2),
        )));
    });
    let cancel = CancelToken::default();
    let mut cache =
        crate::render_cache::RenderCache::open(&request, [8; 32], h264_frames(64, 64), &cancel)
            .expect("cache");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let started = Instant::now();
    within(Duration::from_secs(60), "a cancelled cache", || {
        for index in 0..2_u32 {
            let key = cache.key(MediaTime::from_ticks(i64::from(index) * 4_000), rate);
            cache.write(key, noise_frame(index, 64, 64), false);
        }
        cancel.cancel();
        let key = cache.key(MediaTime::from_ticks(8_000), rate);
        cache.write(key, noise_frame(2, 64, 64), false);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the cancelled write waited {:?}",
            started.elapsed()
        );
        drop(cache);
    });
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "dropping took {:?}",
        started.elapsed()
    );
    std::fs::remove_dir_all(&directory).ok();
}

fn frames_read_under(directory: &Path) -> Vec<(PathBuf, Option<String>)> {
    crate::render_cache::FRAMES_READ
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|(path, _)| path.starts_with(directory))
        .cloned()
        .collect()
}

#[test]
fn a_baked_frame_is_read_and_checked_off_the_exports_own_thread() {
    // Reading, inflating and checksumming inline costs 7 to 15 ms per 1080p frame.
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("cache-read-thread");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    let first = export_with_render_cache(&mut host, &project, &cache, &directory.join("a.mp4"), 6);
    assert_eq!(first["renderCache"]["writes"], json!(6), "{first}");
    let second = export_with_render_cache(&mut host, &project, &cache, &directory.join("b.mp4"), 6);
    assert_eq!(second["renderCache"]["hits"], json!(6), "{second}");
    let read = frames_read_under(&cache);
    assert_eq!(read.len(), 6, "{read:?}");
    let export_thread = std::thread::current().name().map(str::to_owned);
    for (path, thread) in &read {
        assert_ne!(
            thread,
            &export_thread,
            "{} was read on the export's thread",
            path.display()
        );
        assert_eq!(
            thread.as_deref(),
            Some("alpha2-render-cache-read"),
            "{} was read on {thread:?}",
            path.display()
        );
    }
    assert_eq!(
        std::fs::read(directory.join("a.mp4")).expect("a"),
        std::fs::read(directory.join("b.mp4")).expect("b"),
        "the frames taken encode to the same file"
    );
}

#[test]
fn the_render_cache_reads_ahead_in_order_and_within_its_bound() {
    use crate::render_cache::{Backlog, READ_AHEAD_FRAMES, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-read-ahead");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let time = |index: u32| MediaTime::from_ticks(i64::from(index) * 4_000);
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: Backlog::Wait,
    };
    let mut writer = RenderCache::open(
        &request,
        [5; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    // Every frame the readers may hold, one past them, and two more.
    let count = u32::try_from(READ_AHEAD_FRAMES).expect("small") + 3;
    let ahead = READ_AHEAD_FRAMES;
    let keys = (0..count)
        .map(|index| writer.key(time(index), rate))
        .collect::<Vec<_>>();
    for (index, key) in (0_u32..).zip(&keys) {
        writer.write(key.clone(), noise_frame(index, 64, 64), false);
        writer.settle();
    }
    assert_eq!(writer.finish()["writes"], json!(count));
    let last = keys.last().expect("frames");
    let torn = walk(&directory)
        .into_iter()
        .find(|path| path.to_string_lossy().contains(last.as_str()))
        .expect("the last frame");
    let bytes = std::fs::read(&torn).expect("frame");
    std::fs::write(&torn, &bytes[..bytes.len() / 2]).expect("tear");

    let mut cache = RenderCache::open(
        &request,
        [5; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    for key in &keys {
        cache.request(key);
    }
    assert_eq!(
        cache.asked(),
        ahead,
        "the readers hold at most their read-ahead"
    );
    let first = cache.read(&keys[0]).expect("frame 0");
    assert_eq!(first.y, noise_frame(0, 64, 64).y);
    assert_eq!(cache.asked(), ahead - 1);
    let past = cache
        .read(&keys[ahead])
        .expect("the frame past the read-ahead");
    assert_eq!(past.y, noise_frame(count - 3, 64, 64).y);
    assert_eq!(cache.asked(), 0);
    let second = cache.read(&keys[1]).expect("frame 1");
    assert_eq!(second.y, noise_frame(1, 64, 64).y);
    cache.request(&keys[ahead + 1]);
    cache.request(last);
    let report = cache.finish();
    assert_eq!(report["hits"], json!(3), "{report}");
    assert_eq!(report["corrupt"], json!(1), "{report}");
    assert_eq!(report["abandoned"], json!(false), "{report}");
    assert!(!torn.exists(), "the torn frame was deleted");
}

#[test]
fn a_render_cache_reader_stuck_in_its_filesystem_is_left_and_the_export_renders() {
    // A hard-mounted share can block a filesystem call forever, so the export thread makes none.
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("stuck-cache-reader");
    let cache = directory.join("cache");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let project = still_project([0.0, 0.0, 0.0], "auto");
    let baked = export_with_render_cache(&mut host, &project, &cache, &directory.join("a.mp4"), 12);
    assert_eq!(baked["renderCache"]["writes"], json!(12), "{baked}");
    crate::render_cache::INJECT_READER_STALL.with(|stall| {
        stall.set(Some((
            crate::heartbeat::InjectedStall::AfterOperations(1),
            Duration::from_millis(300),
        )));
    });
    let started = Instant::now();
    let result = within(
        Duration::from_secs(60),
        "the export with a stuck reader",
        || export_with_render_cache(&mut host, &project, &cache, &directory.join("b.mp4"), 12),
    );
    let report = &result["renderCache"];
    assert_eq!(report["status"], json!("used"), "{report}");
    assert_eq!(report["abandoned"], json!(true), "{report}");
    assert!(
        report["hits"].as_u64().is_some_and(|hits| hits < 12),
        "{report}"
    );
    assert_eq!(result["frames"], json!(12), "{result}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "the export took {:?}",
        started.elapsed()
    );
    assert_eq!(
        std::fs::read(directory.join("a.mp4")).expect("a"),
        std::fs::read(directory.join("b.mp4")).expect("b"),
        "the frames rendered instead encode to the same file"
    );
    let again = export_with_render_cache(&mut host, &project, &cache, &directory.join("c.mp4"), 12);
    assert_eq!(
        again["renderCache"]["status"],
        json!("unavailable"),
        "{again}"
    );
}

#[test]
fn a_render_cache_directory_that_cannot_be_made_in_time_is_abandoned() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("stuck-cache-open");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: Backlog::Skip,
    };
    crate::render_cache::INJECT_READER_STALL.with(|stall| {
        stall.set(Some((
            crate::heartbeat::InjectedStall::AfterOperations(0),
            Duration::from_millis(300),
        )));
    });
    let started = Instant::now();
    let opened = within(Duration::from_secs(60), "a stuck open", || {
        RenderCache::open(
            &request,
            [6; 32],
            h264_frames(64, 64),
            &CancelToken::default(),
        )
    });
    let Err(reason) = opened else {
        panic!("a directory that was never made was opened");
    };
    assert!(
        reason.contains("off for the rest of this process"),
        "{reason}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the open took {:?}",
        started.elapsed()
    );
    let Err(reason) = RenderCache::open(
        &request,
        [6; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    ) else {
        panic!("an abandoned directory was opened again");
    };
    assert!(reason.contains("earlier export"), "{reason}");
}

/// DXC and FXC compile one pipeline to different bytes.
#[test]
fn the_cache_key_changes_with_the_shader_compiler() {
    let key = |compiler: &str| {
        let mut identity = crate::render_cache::SnapshotIdentity::default();
        crate::host::add_adapter_identity(
            &mut identity,
            &crate::renderer_backend::AdapterIdentity {
                name: "NVIDIA GeForce MX450".to_owned(),
                backend: "Dx12".to_owned(),
                driver: "32.0.16.1742".to_owned(),
                driver_info: String::new(),
                shader_compiler: compiler.to_owned(),
            },
        );
        identity.finish()
    };
    assert_ne!(
        key("FXC"),
        key(r"DXC 1.9.2609.1 (C:\alpha2\dxcompiler.dll)")
    );
    assert_eq!(key("FXC"), key("FXC"));
}

/// Frames `0..count` of 64x64, written one at a time, with a directory in the way of each frame
/// `blocked` names, so its rename fails. Returns the files on disk (`F` or `-`) and the report.
fn bake_with_blocked_frames(label: &str, count: u8, blocked: &[u8]) -> (String, Value) {
    use crate::render_cache::{Backlog, BakedFrame, RenderCache, RenderCacheRequest};
    let directory = scratch_directory(label);
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let frame = |index: u8| BakedFrame {
        y: vec![index; 64 * 64],
        u: vec![index.wrapping_add(1); 32 * 32],
        v: vec![index.wrapping_add(2); 32 * 32],
    };
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: Backlog::Wait,
    };
    let mut cache = RenderCache::open(
        &request,
        [7; 32],
        h264_frames(64, 64),
        &CancelToken::default(),
    )
    .expect("cache");
    let keys: Vec<String> = (0..i64::from(count))
        .map(|index| cache.key(MediaTime::from_ticks(index * 4_000), rate))
        .collect();
    cache.write(keys[0].clone(), frame(0), false);
    cache.settle();
    let snapshot = std::fs::read_dir(directory.join("v2"))
        .expect("snapshots")
        .map(|entry| entry.expect("snapshot").path())
        .next()
        .expect("the snapshot directory");
    let path_of = |key: &str| snapshot.join(&key[..2]).join(format!("{key}.frame"));
    for &index in blocked {
        std::fs::create_dir_all(path_of(&keys[usize::from(index)]).join("in-the-way"))
            .expect("obstacle");
    }
    for index in 1..count {
        if cache.accepts() {
            cache.write(keys[usize::from(index)].clone(), frame(index), false);
            cache.settle();
        }
    }
    let report = cache.finish();
    let stored = keys
        .iter()
        .map(|key| if path_of(key).is_file() { 'F' } else { '-' })
        .collect();
    std::fs::remove_dir_all(&directory).ok();
    (stored, report)
}

#[test]
fn one_failed_frame_write_drops_that_frame_and_baking_goes_on() {
    let (stored, report) = bake_with_blocked_frames("cache-one-error", 10, &[3]);
    assert_eq!(stored, "FFF-FFFFFF", "{report}");
    assert_eq!(report["writes"], json!(9), "{report}");
    assert_eq!(report["writeErrors"], json!(1), "{report}");
}

#[test]
fn failed_frame_writes_in_a_row_stop_the_baking() {
    let most = crate::render_cache::MAX_CONSECUTIVE_WRITE_FAILURES;
    let blocked: Vec<u8> = (1..=u8::try_from(most).expect("small")).collect();
    let count = u8::try_from(most).expect("small") + 3;
    let (stored, report) = bake_with_blocked_frames("cache-errors-in-a-row", count, &blocked);
    assert_eq!(
        stored,
        format!("F{}--", "-".repeat(blocked.len())),
        "{report}"
    );
    assert_eq!(report["writeErrors"], json!(most), "{report}");
}

/// A raw deflate stream of `length` zero bytes: a fixed-Huffman block of one literal and then
/// copies of 258 bytes at distance 1, about 13 bits per copy.
fn deflated_zeros(length: u64) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut bits, mut count) = (0_u64, 0_u32);
    let mut put = |value: u64, width: u32| {
        bits |= value << count;
        count += width;
        while count >= 8 {
            out.push((bits & 0xff) as u8);
            bits >>= 8;
            count -= 8;
        }
    };
    // Final block, fixed codes; Huffman codes go most significant bit first, so they are reversed.
    put(1, 1);
    put(1, 2);
    put(0x0c, 8); // literal 0
    let mut left = length.saturating_sub(1);
    while left >= 258 {
        put(0xa3, 8); // length code 285 (258 bytes)
        put(0, 5); // distance code 0 (distance 1)
        left -= 258;
    }
    for _ in 0..left {
        put(0x0c, 8);
    }
    put(0, 7); // end of block
    put(0, 7);
    out
}

#[test]
fn a_frame_file_that_inflates_past_its_planes_is_deleted_without_inflating_it() {
    use crate::render_cache::{Backlog, RenderCache, RenderCacheRequest};
    let directory = scratch_directory("cache-inflation");
    let rate = alpha2_time::FrameRate::new(30, 1).expect("rate");
    let request = RenderCacheRequest {
        directory: directory.to_path_buf(),
        quota_bytes: 1 << 30,
        backlog: Backlog::Wait,
    };
    let planes = 64 * 64 * 3 / 2;
    let header_bytes = 64;
    let bodies = [
        ("64 times the planes", deflated_zeros(64 * planes)),
        ("1 GiB", deflated_zeros(1 << 30)),
        (
            "longer than any frame",
            vec![0; 2 * usize::try_from(planes).expect("small")],
        ),
    ];
    for (what, body) in bodies {
        let mut cache = RenderCache::open(
            &request,
            [8; 32],
            h264_frames(64, 64),
            &CancelToken::default(),
        )
        .expect("cache");
        let key = cache.key(MediaTime::from_ticks(0), rate);
        cache.write(key.clone(), noise_frame(3, 64, 64), false);
        cache.settle();
        let path = walk(&directory).pop().expect("the frame");
        let mut forged = std::fs::read(&path).expect("frame")[..header_bytes].to_vec();
        forged.extend_from_slice(&body);
        std::fs::write(&path, &forged).expect("forge");
        let started = Instant::now();
        assert!(
            cache.read(&key).is_none(),
            "{what}: the forged frame was taken"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{what}: {:?}",
            started.elapsed()
        );
        assert!(!path.exists(), "{what}: the forged frame was kept");
        let report = cache.finish();
        assert_eq!(report["corrupt"], json!(1), "{what}: {report}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn an_idle_host_holds_no_result_cache_entries_or_pooled_frames_after_an_export() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("result-cache-idle");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let device = std::sync::Arc::clone(host.device());
    let request = json!({
        "protocolVersion": 2, "requestId": "idle", "operation": "export",
        "project": conform_project(&json!({})),
        "assets": {"video": corpus("parity-rgb.mov")},
        "startTicks": 0, "endTicks": alpha2_time::TICKS_PER_SECOND,
        "frameRate": {"num": 30, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "output": directory.join("idle.mp4"),
    });
    let result = host
        .handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
    assert!(
        device.renderer.result_cache_stats().bytes > 0,
        "the request still holds its entries: {}",
        result["resultCache"]
    );
    drop(host);
    assert_eq!(device.renderer.result_cache_stats().bytes, 0);
    assert_eq!(
        device.renderer.release_idle_memory(),
        0,
        "pools were released"
    );
    std::fs::remove_dir_all(&directory).ok();
}
