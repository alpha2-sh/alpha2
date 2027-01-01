use super::*;

fn extension_corpus(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/corpus/extensions")
        .join(name)
}

/// A 96x64, 10 fps project: an image sequence then a GIF, under an SVG shown throughout.
fn extension_project() -> Value {
    json!({
        "schema_version": 1, "id": "extensions", "name": "Extensions",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "seq", "locator": "sequence://frames", "kind": "video", "provider": {
                "format": "image_sequence",
                "frames": ["f7", "f8", "f9", "f10"],
                "frame_rate": {"num": 10, "den": 1},
                "start_number": 7
            }},
            {"id": "gif", "locator": "asset://gif", "kind": "video", "provider": {"format": "animated_image"}},
            {"id": "logo", "locator": "asset://logo", "kind": "image", "provider": {"format": "svg"}}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [
                {"id": "a", "source_id": "seq",
                 "timeline_range": {"start": 0, "end": 48_000},
                 "source_range": {"start": 0, "end": 48_000}},
                {"id": "b", "source_id": "gif",
                 "timeline_range": {"start": 48_000, "end": 96_000},
                 "source_range": {"start": 0, "end": 48_000}}
            ]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [
                {"id": "c", "source_id": "logo",
                 "timeline_range": {"start": 0, "end": 96_000},
                 "source_range": {"start": 0, "end": 96_000},
                 "visual": {"scale": {"mode": "constant", "value": {"x": 0.25, "y": 0.25}},
                            "position": {"mode": "constant", "value": {"x": 0.125, "y": 0.125}},
                            "anchor": {"x": 0.5, "y": 0.5},
                            "rotation_degrees": {"mode": "constant", "value": 0},
                            "opacity": {"mode": "constant", "value": 1}}}
            ]}
        ]}
    })
}

fn sequence_paths() -> Value {
    json!(
        (7..=10)
            .map(|number| extension_corpus(&format!("sequence_{number:04}.png")))
            .collect::<Vec<_>>()
    )
}

#[test]
#[cfg(feature = "extensions")]
#[allow(clippy::too_many_lines)]
fn extension_sources_export_through_their_providers() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("extensions");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let request = |frames: Value, output: &Path| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "extensions", "operation": "export",
                "project": extension_project(),
                "assets": {
                    "gif": extension_corpus("animation.gif"),
                    "logo": extension_corpus("shapes.svg")
                },
                "frames": {"seq": frames},
                "startTicks": 0, "endTicks": 96_000,
                "frameRate": {"num": 10, "den": 1},
                "videoCodec": "mpeg4-part2",
                "videoQuality": {"bitrate": 4_000_000},
                "output": output
            })
            .to_string(),
        )
        .expect("request")
    };
    let output = directory.join("extensions.mp4");
    let mut events = Vec::new();
    let result = host
        .handle(request(sequence_paths(), &output), &mut |progress| {
            events.push(progress);
            Ok(())
        })
        .expect("export");
    assert_eq!(result["frames"], json!(8), "{result}");
    let first_finalizing = events
        .iter()
        .position(|event| event.phase == crate::protocol::ProgressPhase::Finalizing)
        .expect("a finalizing event");
    assert!(
        events[first_finalizing..]
            .iter()
            .all(|event| event.phase == crate::protocol::ProgressPhase::Finalizing)
    );
    assert_eq!(events.last().map(|event| event.completed), Some(8));
    for source in ["seq", "gif", "logo"] {
        assert_eq!(
            result["media"][source],
            json!({"media": "original"}),
            "{source}"
        );
    }

    // Pixels are compared after an MPEG-4 round trip, so loosely.
    let mut decoder = alpha2_native::NativeDecoder::open(&output).expect("open output");
    let cancel = CancelToken::default();
    let mut frames = Vec::new();
    while frames.len() < 5 {
        match decoder.decode_next(&cancel).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => frames.push(frame),
            alpha2_media::DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    // Windows refuses to delete a file FFmpeg still holds open.
    drop(decoder);
    let luma = |frame: &alpha2_media::DecodedVideoFrame, x: usize, y: usize| {
        let plane = &frame.planes[0];
        f64::from(plane.bytes[y * plane.stride as usize + x])
    };
    // BT.709 limited luma of the background (20, 40, 90) is about 50, of the yellow block about
    // 185. The GIF's transparent background shows the black project background.
    for (frame, x, y, expected) in [
        (0, 80, 48, 50.0),
        (0, 20, 20, 185.0),
        (4, 80, 48, 16.0),
        (4, 20, 20, 185.0),
    ] {
        let got = luma(&frames[frame], x, y);
        assert!(
            (got - expected).abs() < 12.0,
            "frame {frame} ({x}, {y}): luma {got}, expected {expected}"
        );
    }
    let green = luma(&frames[0], 4, 4);
    assert!((green - 124.0).abs() < 12.0, "SVG green luma {green}");

    let mut broken = sequence_paths();
    broken[2] = json!(directory.join("gone.png"));
    let refused = directory.join("refused.mp4");
    let error = host
        .handle(request(broken, &refused), &mut |_| Ok(()))
        .expect_err("a missing sequence frame");
    assert_eq!(error.code, "CONFORM_FAILED");
    let failure = error.failure.clone().expect("a failure report");
    assert_eq!(failure["code"], "INVALID_INPUT");
    assert_eq!(failure["phase"], "prepare");
    assert_eq!(failure["origin"], "native-host");
    assert_eq!(failure["diagnostics"]["request"]["frameRate"]["num"], 10);
    assert!(failure["diagnostics"]["gpu"]["events"].is_array());
    assert!(failure["diagnostics"]["memory"]["gpu"]["textures"]["highWaterBytes"].is_u64());
    // The output path is not recorded before the encoder opens.
    assert!(failure["diagnostics"].get("videoPipeline").is_none());
    let details = error.details.expect("report");
    let seq = details["sources"]
        .as_array()
        .expect("sources")
        .iter()
        .find(|source| source["source_id"] == json!("seq"))
        .expect("seq reported");
    assert_eq!(seq["issues"][0]["kind"], json!("offline"));
    assert!(!refused.exists());

    assert_unrequested(&result["memoryPolicy"]["inFlightBytes"]);
    let mut starved = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "starved", "operation": "export",
            "project": extension_project(),
            "assets": {
                "gif": extension_corpus("animation.gif"),
                "logo": extension_corpus("shapes.svg")
            },
            "frames": {"seq": sequence_paths()},
            "startTicks": 0, "endTicks": 96_000,
            "frameRate": {"num": 10, "den": 1},
            "videoCodec": "mpeg4-part2",
            "memory": {"inFlightBytes": 1024},
            "output": directory.join("starved.mp4")
        })
        .to_string(),
    )
    .expect("request");
    let error = host
        .handle(starved, &mut |_| Ok(()))
        .expect_err("a budget below one frame");
    assert_eq!(error.code, "RESOURCE_LIMIT", "{}", error.message);
    let failure = error.failure.expect("a failure report");
    assert_eq!(failure["code"], "RESOURCE_LIMIT");
    assert_eq!(
        failure["diagnostics"]["memoryPolicy"]["inFlightBytes"]["bytes"],
        1024
    );
    assert!(!directory.join("starved.mp4").exists());
    starved = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "zero", "operation": "export",
            "project": extension_project(), "assets": {}, "startTicks": 0, "endTicks": 1,
            "frameRate": {"num": 10, "den": 1}, "memory": {"decodeQueueBytes": 0},
            "output": directory.join("zero.mp4")
        })
        .to_string(),
    )
    .expect("request");
    let error = host
        .handle(starved, &mut |_| Ok(()))
        .expect_err("a zero budget");
    assert_eq!(error.code, "INVALID_INPUT");
    assert!(
        error.message.contains("memory.decodeQueueBytes"),
        "{}",
        error.message
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
#[cfg(feature = "extensions")]
fn a_lottie_source_conforms_for_the_animation_it_shows() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("lottie-item");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let mut export = |provider: Value, name: &str| {
        let output = directory.join(name);
        let request = parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "lottie-item", "operation": "export",
                "project": {
                    "schema_version": 1, "id": "lottie", "name": "Lottie",
                    "settings": {"width": 64, "height": 48, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                    "sources": [{"id": "anim", "locator": "asset://anim", "kind": "video", "provider": provider}],
                    "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                        {"id": "a", "source_id": "anim",
                         "timeline_range": {"start": 0, "end": 24_000},
                         "source_range": {"start": 0, "end": 24_000}}
                    ]}]}
                },
                "assets": {"anim": extension_corpus("first-refused.lottie")},
                "startTicks": 0, "endTicks": 24_000,
                "frameRate": {"num": 10, "den": 1},
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("request");
        host.handle(request, &mut |_| Ok(())).map(|_| output)
    };
    let error = export(json!({"format": "lottie"}), "first.mp4")
        .expect_err("the package's first animation is refused");
    assert_eq!(error.code, "CONFORM_FAILED", "{}", error.message);
    assert!(
        error.message.contains("anim: unsupported"),
        "{}",
        error.message
    );
    let output = export(
        json!({"format": "lottie", "animation": "moving"}),
        "moving.mp4",
    )
    .expect("the package's second animation exports");
    assert!(output.is_file());
}

/// A sparse tebibyte file must be refused from its size and first bytes, not allocated for.
#[test]
#[cfg(feature = "extensions")]
fn a_document_file_past_its_limit_is_refused_before_it_is_read() {
    let directory = scratch_directory("document-limit");
    let lottie = alpha2_model::ProviderSource::Lottie { animation: None };
    for (name, head, spec, what) in [
        ("huge.json", &b"{\"w\":"[..], &lottie, "Lottie file"),
        (
            "huge.lottie",
            &b"PK\x03\x04"[..],
            &lottie,
            "dotLottie package",
        ),
        (
            "huge.svg",
            &b"<svg"[..],
            &alpha2_model::ProviderSource::Svg,
            "SVG document",
        ),
    ] {
        let path = directory.join(name);
        sparse_tebibyte(&path, head);
        let error = alpha2_host_pipeline::providers::read_source(&path.clone().into(), spec)
            .expect_err(name);
        assert!(
            matches!(&error, alpha2_host_pipeline::providers::SourceReadError::Extension(
                alpha2_extensions::ExtensionError::Budget(message)
            )
                if message.contains(what) && message.contains("1099511627776 bytes")),
            "{name}: {error}"
        );
    }
    let path = directory.join("small.svg");
    std::fs::write(&path, b"<svg/>").expect("file");
    assert_eq!(
        alpha2_host_pipeline::providers::read_source(
            &path.clone().into(),
            &alpha2_model::ProviderSource::Svg
        )
        .expect("read")[..],
        *b"<svg/>"
    );
}

#[test]
#[cfg(feature = "extensions")]
fn an_animated_image_or_exr_file_past_256_mib_is_refused_before_it_is_read() {
    const LENGTH: u64 = 1 << 30;
    let directory = scratch_directory("streamed-limit");
    let exr = alpha2_model::ProviderSource::Exr { primaries: None };
    let animated = alpha2_model::ProviderSource::AnimatedImage;
    let mut read = Vec::new();
    for (name, head, spec) in [
        ("huge.gif", &b"GIF89a"[..], &animated),
        ("huge.png", &b"\x89PNG\r\n\x1a\n"[..], &animated),
        ("huge.webp", &b"RIFF\0\0\0\0WEBPVP8X"[..], &animated),
        ("huge.exr", &b"\x76\x2f\x31\x01"[..], &exr),
        ("huge.svg", &b"<svg"[..], &alpha2_model::ProviderSource::Svg),
    ] {
        let path = directory.join(name);
        sparse_tebibyte(&path, head);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("file")
            .set_len(LENGTH)
            .expect("shorter");
        let answer = match alpha2_host_pipeline::providers::read_source(&path.into(), spec) {
            Ok(bytes) => format!("{} bytes in memory", bytes.len()),
            Err(error) => error.to_string(),
        };
        if !answer.contains(&format!("{LENGTH} bytes, more than the")) {
            read.push(format!("{name}: {answer}"));
        }
    }
    std::fs::remove_dir_all(&directory).ok();
    assert!(read.is_empty(), "read whole: {read:?}");
}

#[test]
#[cfg(feature = "extensions")]
fn a_lottie_source_past_its_limit_fails_conform_unread() {
    let directory = scratch_directory("lottie-limit");
    let asset = directory.join("huge.json");
    sparse_tebibyte(&asset, br#"{"v":"5.7.0","w":64,"h":48"#);
    let project = json!({
        "schema_version": 1, "id": "lottie", "name": "Lottie",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [{"id": "anim", "locator": "asset://anim", "kind": "video", "provider": {"format": "lottie"}}],
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
            {"id": "a", "source_id": "anim",
             "timeline_range": {"start": 0, "end": 24_000},
             "source_range": {"start": 0, "end": 24_000}}
        ]}]}
    });
    let resolved = resolve(
        &project,
        &[("anim", asset)],
        &[],
        alpha2_assets::MediaPurpose::ExportOriginal,
    );
    assert!(!resolved.report.ready);
    let alpha2_assets::OriginalState::Unsupported { reason } = &resolved.catalog.assets[0].original
    else {
        panic!("{:?}", resolved.catalog.assets[0].original);
    };
    assert!(
        reason.contains("too large: the Lottie file is 1099511627776 bytes"),
        "{reason}"
    );
}

/// Whether this build reads the format of each of [`extension_project`]'s sources. What the
/// extensions crate was built with decides it, not this crate's `extensions` feature: another
/// package of the same build can turn its providers on.
fn extension_sources_read() -> [(&'static str, bool); 3] {
    let names = alpha2_extensions::Registry::with_defaults().names();
    [
        ("seq", alpha2_extensions::Registry::reads_image_sequences()),
        ("gif", names.contains(&"animated-image")),
        ("logo", names.contains(&"svg")),
    ]
}

#[test]
fn sources_are_refused_exactly_when_the_build_has_no_provider_for_them() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("no-extensions");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let request = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "no-extensions", "operation": "export",
            "project": extension_project(),
            "assets": {
                "gif": extension_corpus("animation.gif"),
                "logo": extension_corpus("shapes.svg")
            },
            "frames": {"seq": sequence_paths()},
            "startTicks": 0, "endTicks": 96_000,
            "frameRate": {"num": 10, "den": 1},
            "videoCodec": "mpeg4-part2",
            "output": directory.join("refused.mp4")
        })
        .to_string(),
    )
    .expect("request");
    let read = extension_sources_read();
    if cfg!(feature = "extensions") {
        assert!(read.iter().all(|(_, read)| *read), "{read:?}");
    }
    let result = host.handle(request, &mut |_| Ok(()));
    if read.iter().all(|(_, read)| *read) {
        result.expect("every source has a provider");
        assert!(directory.join("refused.mp4").exists());
        return;
    }
    let error = result.expect_err("a source no provider reads");
    assert_eq!(error.code, "CONFORM_FAILED", "{}", error.message);
    for (source, read) in read {
        assert_eq!(
            error.message.contains(&format!("{source}: unsupported")),
            !read,
            "{source}: {}",
            error.message
        );
    }
    let details = error.details.expect("the conform report").to_string();
    assert!(
        details.contains("this build has no provider for the source's format"),
        "{details}"
    );
    assert!(!directory.join("refused.mp4").exists());
}

#[test]
#[cfg(feature = "extensions")]
fn exr_sources_export_as_linear_light() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("exr");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let output = directory.join("exr.mp4");
    let project = json!({
        "schema_version": 1, "id": "exr", "name": "OpenEXR",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "seq", "locator": "sequence://exr", "kind": "video", "provider": {
                "format": "image_sequence", "frames": ["f1", "f2"],
                "frame_rate": {"num": 10, "den": 1}, "start_number": 1
            }},
            {"id": "still", "locator": "asset://half", "kind": "image", "provider": {"format": "exr"}}
        ],
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
            {"id": "a", "source_id": "seq",
             "timeline_range": {"start": 0, "end": 24_000},
             "source_range": {"start": 0, "end": 24_000}},
            {"id": "b", "source_id": "still",
             "timeline_range": {"start": 24_000, "end": 36_000},
             "source_range": {"start": 0, "end": 12_000}}
        ]}]}
    });
    let request = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "exr", "operation": "export",
            "project": project,
            "assets": {"still": extension_corpus("half.exr")},
            "frames": {"seq": [extension_corpus("sequence_0001.exr"), extension_corpus("sequence_0002.exr")]},
            "startTicks": 0, "endTicks": 36_000,
            "frameRate": {"num": 10, "den": 1},
            "videoCodec": "mpeg4-part2",
            "videoQuality": {"bitrate": 4_000_000},
            "output": output
        })
        .to_string(),
    )
    .expect("request");
    let result = host.handle(request, &mut |_| Ok(())).expect("export");
    assert_eq!(result["frames"], json!(3), "{result}");

    let mut decoder = alpha2_native::NativeDecoder::open(&output).expect("open output");
    let cancel = CancelToken::default();
    let mut frames = Vec::new();
    while frames.len() < 3 {
        match decoder.decode_next(&cancel).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => frames.push(frame),
            alpha2_media::DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    // Windows refuses to delete a file FFmpeg still holds open.
    drop(decoder);
    let luma = |frame: &alpha2_media::DecodedVideoFrame, x: usize, y: usize| {
        let plane = &frame.planes[0];
        f64::from(plane.bytes[y * plane.stride as usize + x])
    };
    // Linear 0.25 and 0.75 are limited luma 134 and 209. The first cell (2.0, 0.5, -0.25) clips to
    // 178; halfway to the transparent cell a linear-light mix gives 134, an sRGB-code mix 97.
    for (frame, x, y, expected) in [
        (0, 48, 32, 134.0),
        (1, 48, 32, 209.0),
        (2, 12, 20, 178.0),
        (2, 24, 20, 134.0),
    ] {
        let got = luma(&frames[frame], x, y);
        assert!(
            (got - expected).abs() < 6.0,
            "frame {frame} ({x}, {y}): luma {got}, expected {expected}"
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
pub(super) fn sticker_project(scales: &[f64]) -> Project {
    let clips = scales
        .iter()
        .enumerate()
        .map(|(index, scale)| {
            json!({"id": format!("c{index}"), "source_id": "sticker",
                   "timeline_range": {"start": 240_000 * index, "end": 240_000 * (index + 1)},
                   "source_range": {"start": 0, "end": 240_000},
                   "visual": {"scale": {"mode": "constant", "value": {"x": scale, "y": scale}}}})
        })
        .collect::<Vec<_>>();
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "sticker", "name": "Sticker",
            "settings": {"width": 1080, "height": 1920, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "sticker", "locator": "asset://sticker", "kind": "video",
                         "provider": {"format": "lottie"}}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": clips}]}
        })
        .to_string(),
    )
    .expect("project")
}

#[test]
#[cfg(feature = "extensions")]
fn a_small_sticker_is_drawn_small() {
    let sticker = 160.0 / 1080.0;
    for (scales, width) in [
        (vec![sticker], 540),
        (vec![0.05], 135),
        (vec![1.0], 1080),
        (vec![sticker, 1.0], 1080),
    ] {
        let media = alpha2_host_pipeline::providers::ProviderMedia::new(
            source_opener(),
            &engine_project(&sticker_project(&scales)),
            alpha2_host_pipeline::providers::ProviderFiles {
                originals: HashMap::from([(
                    "sticker".to_owned(),
                    extension_corpus("moving.json").into(),
                )]),
                ..Default::default()
            },
            (1080, 1920),
            u64::MAX,
        );
        let drawn = media
            .frame(
                &provider_reader("sticker", "c0"),
                MediaTime::ZERO,
                0,
                &CancelToken::default(),
            )
            .expect("a frame");
        assert_eq!(drawn.visible_rect.width, width, "{scales:?}");
    }
}

/// Two frames of a still must share the decoded halves, not each hold a 66 MB (4K) byte copy.
#[test]
#[cfg(all(feature = "extensions", target_endian = "little"))]
fn an_exr_frame_is_handed_over_without_copying_its_halves() {
    let project = Project::from_json(
        &json!({
            "schema_version": 1, "id": "exr", "name": "OpenEXR",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [
                {"id": "still", "locator": "asset://half", "kind": "image", "provider": {"format": "exr"}}
            ],
            "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                {"id": "a", "source_id": "still",
                 "timeline_range": {"start": 0, "end": 24_000},
                 "source_range": {"start": 0, "end": 24_000}}
            ]}]}
        })
        .to_string(),
    )
    .expect("project");
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([("still".to_owned(), extension_corpus("half.exr").into())]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    );
    let still = provider_reader("still", "a");
    let first = media
        .frame(&still, MediaTime::ZERO, 0, &CancelToken::default())
        .expect("frame 0");
    let second = media
        .frame(
            &still,
            MediaTime::from_ticks(12_000),
            1,
            &CancelToken::default(),
        )
        .expect("frame 1");
    assert_eq!(first.pixel_format, PixelFormat::LinearRgbaF16);
    let (plane, again) = (&first.planes[0], &second.planes[0]);
    assert_eq!(
        plane.bytes.len(),
        plane.stride as usize * plane.height as usize
    );
    // Both frames are alive, so equal addresses are one buffer.
    assert_eq!(
        plane.bytes.as_ptr(),
        again.bytes.as_ptr(),
        "each frame copied the still's halves"
    );
    assert_eq!(plane.bytes, again.bytes);
}

#[test]
#[cfg(feature = "extensions")]
fn a_sequence_frame_is_handed_over_premultiplied_without_copying_its_pixels() {
    let project = Project::from_json(&extension_project().to_string()).expect("project");
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            frames: HashMap::from([(
                "seq".to_owned(),
                (7..=10)
                    .map(|number| Some(extension_corpus(&format!("sequence_{number:04}.png"))))
                    .collect(),
            )]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    );
    let seq = provider_reader("seq", "a");
    let first = media
        .frame(&seq, MediaTime::ZERO, 0, &CancelToken::default())
        .expect("frame 0");
    let held = media
        .frame(
            &seq,
            MediaTime::from_ticks(4_000),
            1,
            &CancelToken::default(),
        )
        .expect("frame 1");
    assert_eq!(first.pixel_format, PixelFormat::Rgba8Premultiplied);
    let (plane, again) = (&first.planes[0], &held.planes[0]);
    assert_eq!(
        plane.bytes.len(),
        plane.stride as usize * plane.height as usize
    );
    assert_eq!(
        plane.bytes.as_ptr(),
        again.bytes.as_ptr(),
        "the held picture was copied"
    );
    let reference = std::fs::read(extension_corpus("animation.png.ref.rgba")).expect("reference");
    let mut premultiplied = reference[..plane.bytes.len()].to_vec();
    alpha2_extensions::premultiply(&mut premultiplied);
    assert_eq!(plane.bytes, premultiplied);
}

/// NTFS reserves the clusters of a file extended past its end unless it is marked sparse first.
#[cfg(feature = "extensions")]
fn sparse_tebibyte(path: &Path, head: &[u8]) {
    std::fs::write(path, head).expect("head");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("fsutil")
            .args(["sparse", "setflag"])
            .arg(path)
            .stdout(std::process::Stdio::null())
            .status()
            .expect("fsutil");
        assert!(status.success(), "fsutil sparse setflag: {status}");
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .expect("file")
        .set_len(1 << 40)
        .expect("sparse");
}

#[cfg(all(feature = "extensions", target_os = "linux"))]
fn bytes_this_thread_read() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .expect("thread io")
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .and_then(|value| value.parse().ok())
        .expect("rchar")
}

#[test]
#[cfg(all(feature = "extensions", target_os = "linux"))]
fn a_sequence_frame_file_past_the_image_limit_is_refused_before_it_is_read() {
    const IMAGE_BYTES_LIMIT: u64 = 256 << 20;
    let directory = scratch_directory("sequence-frame-limit");
    let huge = directory.join("huge.png");
    std::fs::write(&huge, b"\x89PNG\r\n\x1a\n").expect("head");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&huge)
        .expect("file")
        .set_len(IMAGE_BYTES_LIMIT + (128 << 20))
        .expect("sparse");
    let project = Project::from_json(&extension_project().to_string()).expect("project");
    let mut frames = vec![Some(huge)];
    frames.extend(
        (8..=10).map(|number| Some(extension_corpus(&format!("sequence_{number:04}.png")))),
    );
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            frames: HashMap::from([("seq".to_owned(), frames)]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    );
    let seq = provider_reader("seq", "a");
    let before = bytes_this_thread_read();
    let error = media
        .frame(&seq, MediaTime::ZERO, 0, &CancelToken::default())
        .expect_err("not a picture");
    let read = bytes_this_thread_read() - before;
    std::fs::remove_dir_all(&directory).ok();
    assert!(
        read <= IMAGE_BYTES_LIMIT + 1,
        "read {read} bytes of a frame file past the limit before: {error}"
    );
}

#[test]
#[cfg(unix)]
fn a_resource_that_is_not_a_regular_file_is_refused_without_opening_it() {
    let directory = scratch_directory("resource-fifo");
    let fifo = directory.join("frame.png");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    let location = alpha2_host_media::remote::SourceLocation::File(fifo);
    let (done, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let read = alpha2_host_pipeline::providers::read_resource(&location, 1 << 20);
        done.send(read.map(|bytes| bytes.len())).ok();
    });
    let read = outcome
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the read returns without a writer");
    std::fs::remove_dir_all(&directory).ok();
    let error = read.expect_err("a pipe is not a resource file");
    assert!(error.to_string().contains("not a regular file"), "{error}");
}

#[test]
#[cfg(all(unix, feature = "extensions"))]
fn a_provider_source_that_is_not_a_regular_file_is_refused_without_opening_it() {
    let directory = scratch_directory("source-fifo");
    let fifo = directory.join("film.gif");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    let (done, outcome) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let read = alpha2_host_pipeline::providers::read_source(
            &fifo.into(),
            &alpha2_model::ProviderSource::AnimatedImage,
        );
        done.send(read.map(|bytes| bytes.len())).ok();
    });
    let read = outcome.recv_timeout(std::time::Duration::from_secs(10));
    std::fs::remove_dir_all(&directory).ok();
    let error = read
        .expect("the read returns without a writer")
        .expect_err("a pipe is not a source file");
    assert!(
        matches!(&error, alpha2_host_pipeline::providers::SourceReadError::Extension(
            alpha2_extensions::ExtensionError::MissingResource(message)
        ) if message.contains("not a regular file")),
        "{error}"
    );
}

#[test]
#[cfg(feature = "extensions")]
fn an_animated_image_of_exactly_256_mib_is_read_whole() {
    const LIMIT: u64 = 256 << 20;
    let directory = scratch_directory("source-limit");
    let path = directory.join("film.gif");
    sparse_tebibyte(&path, b"GIF89a");
    let read = |length: u64| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("file")
            .set_len(length)
            .expect("length");
        alpha2_host_pipeline::providers::read_source(
            &path.clone().into(),
            &alpha2_model::ProviderSource::AnimatedImage,
        )
        .map(|bytes| (bytes.len() as u64, bytes[..6].to_vec()))
    };
    let whole = read(LIMIT);
    let past = read(LIMIT + 1);
    std::fs::remove_dir_all(&directory).ok();
    assert_eq!(whole.expect("read"), (LIMIT, b"GIF89a".to_vec()));
    let error = past.expect_err("one byte past the limit");
    assert!(error.to_string().contains("animated image"), "{error}");
}

#[test]
fn a_resource_file_reads_whole_up_to_the_limit_and_is_refused_past_it() {
    let directory = scratch_directory("resource-limit");
    let path = directory.join("frame.bin");
    std::fs::write(&path, vec![7_u8; 1 << 20]).expect("write");
    let location = alpha2_host_media::remote::SourceLocation::File(path);
    let whole = alpha2_host_pipeline::providers::read_resource(&location, 1 << 20);
    let past = alpha2_host_pipeline::providers::read_resource(&location, (1 << 20) - 1);
    std::fs::remove_dir_all(&directory).ok();
    assert_eq!(whole.expect("read").len(), 1 << 20);
    let error = past.expect_err("one byte past the limit");
    assert!(
        matches!(
            error,
            alpha2_host_pipeline::providers::SourceReadError::Extension(
                alpha2_extensions::ExtensionError::Budget(_)
            )
        ),
        "{error}"
    );
}

#[test]
#[cfg(feature = "extensions")]
fn a_sequence_reads_each_frame_file_when_the_export_shows_it() {
    // Reading every frame file at open would make the first frame wait for the whole sequence.
    let directory = scratch_directory("sequence-reads");
    let paths = (7..=10)
        .map(|number| {
            let name = format!("sequence_{number:04}.png");
            let path = directory.join(&name);
            std::fs::copy(extension_corpus(&name), &path).expect("copy frame");
            Some(path)
        })
        .collect::<Vec<_>>();
    let project = Project::from_json(&extension_project().to_string()).expect("project");
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            frames: HashMap::from([("seq".to_owned(), paths.clone())]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    );
    let seq = provider_reader("seq", "seq-clip");
    std::fs::remove_file(paths[3].as_ref().expect("path")).expect("remove");
    let first = media
        .frame(&seq, MediaTime::ZERO, 0, &CancelToken::default())
        .expect("frame 0");
    assert_eq!(
        (first.visible_rect.width, first.visible_rect.height),
        (48, 32)
    );
    media
        .frame(
            &seq,
            MediaTime::from_ticks(24_000),
            2,
            &CancelToken::default(),
        )
        .expect("frame 2");
    let error = media
        .frame(
            &seq,
            MediaTime::from_ticks(36_000),
            3,
            &CancelToken::default(),
        )
        .expect_err("frame 3 is gone");
    assert!(error.message.contains("sequence_0010.png"), "{error}");
    std::fs::remove_dir_all(&directory).ok();
}

/// Caption fonts are read once at export start, so a font file gone later still draws.
#[cfg(feature = "extensions")]
#[test]
fn an_svg_draws_with_the_fonts_its_export_read_at_its_start() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("svg-fonts");
    let font = directory.join("caption.ttf");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    // The label shows only in the last second, long after the first progress event.
    let project = json!({
        "schema_version": 1, "id": "label", "name": "Label",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [{"id": "label", "locator": "asset://label", "kind": "image", "provider": {"format": "svg"}}],
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
            {"id": "a", "source_id": "label",
             "timeline_range": {"start": 960_000, "end": 1_080_000},
             "source_range": {"start": 0, "end": 120_000}}
        ]}]}
    });
    let mut export = |output: &Path, remove_font: bool| {
        std::fs::copy(corpus("../fonts/Alpha2Fixture.ttf"), &font).expect("font");
        let request = parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "svg-fonts", "operation": "export",
                "project": project,
                "assets": {"label": extension_corpus("label.svg")},
                "fonts": [font],
                "startTicks": 0, "endTicks": 1_080_000,
                "frameRate": {"num": 10, "den": 1},
                "includeAudio": false,
                "videoCodec": "mpeg4-part2",
                "videoQuality": {"bitrate": 4_000_000},
                "output": output
            })
            .to_string(),
        )
        .expect("request");
        let result = host
            .handle(request, &mut |_| {
                if remove_font {
                    let _ = std::fs::remove_file(&font);
                }
                Ok(())
            })
            .expect("export");
        assert!(!remove_font || !font.exists());
        result
    };
    let kept = directory.join("kept.mp4");
    let removed = directory.join("removed.mp4");
    export(&kept, false);
    export(&removed, true);
    assert!(
        std::fs::read(&kept).expect("kept") == std::fs::read(&removed).expect("removed"),
        "the label lost its text once the font file was gone"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn provider_diagnostics_are_reported_with_the_export_and_its_failure() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("provider-diagnostics");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let request = |output: &Path| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "provider-diagnostics", "operation": "export",
                "project": {
                    "schema_version": 1, "id": "label", "name": "Label",
                    "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                    "sources": [{"id": "label", "locator": "asset://label", "kind": "image", "provider": {"format": "svg"}}],
                    "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                        {"id": "a", "source_id": "label",
                         "timeline_range": {"start": 0, "end": 480_000},
                         "source_range": {"start": 0, "end": 480_000}}
                    ]}]}
                },
                "assets": {"label": extension_corpus("label.svg")},
                "startTicks": 0, "endTicks": 480_000,
                "frameRate": {"num": 10, "den": 1},
                "includeAudio": false,
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("request")
    };
    let expected = json!([{"source": "label", "kind": "missing_font", "families": "DejaVu Sans"}]);
    let result = host
        .handle(request(&directory.join("a.mp4")), &mut |_| Ok(()))
        .expect("export");
    assert_eq!(result["providerDiagnostics"], expected, "{result}");
    assert_eq!(result["providerDiagnosticsOmitted"], json!(0));
    let failed = host
        .handle(request(&directory.join("b.mp4")), &mut |_| {
            Err(HostError::new("CANCELLED", "the client stopped the export"))
        })
        .expect_err("stopped");
    let failure = failed.failure.as_ref().expect("failure report");
    assert_eq!(
        failure["diagnostics"]["providerDiagnostics"], expected,
        "{failure}"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn a_gif_with_short_delays_does_not_hide_the_missing_image_of_another_source() {
    const FRAMES: u16 = 300;
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("notes-of-one-gif");
    let svg = directory.join("badge.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><image href="art/badge.png" x="0" y="0" width="96" height="64"/></svg>"#,
    )
    .expect("svg");
    let gif = |delay: u8| {
        let mut bytes = b"GIF89a\x40\0\x40\0\x80\0\0\x10\x20\x30\xff\xff\xff".to_vec();
        for frame in 0..FRAMES {
            let [x, _] = (frame % 64).to_le_bytes();
            bytes.extend_from_slice(&[0x21, 0xf9, 4, 4, delay, 0, 0, 0]);
            bytes.extend_from_slice(&[0x2c, x, 0, 0, 0, 1, 0, 1, 0, 0]);
            bytes.extend_from_slice(&[2, 2, 0x44, 1, 0]);
        }
        bytes.push(0x3b);
        let path = directory.join(format!("delay-{delay}.gif"));
        std::fs::write(&path, bytes).expect("gif");
        path
    };
    let clip = |source: &str, start: i64| {
        json!({"id": format!("c-{source}"), "source_id": source,
               "timeline_range": {"start": start, "end": start + 120_000},
               "source_range": {"start": 0, "end": 120_000}})
    };
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for delay in [10, 0] {
        let result = host
            .handle(
                parse_request(
                    &json!({
                        "protocolVersion": 2, "requestId": "notes", "operation": "export",
                        "project": {
                            "schema_version": 1, "id": "notes", "name": "Notes",
                            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                            "sources": [
                                {"id": "gif", "locator": "asset://gif", "kind": "video", "provider": {"format": "animated_image"}},
                                {"id": "badge", "locator": "asset://badge", "kind": "image", "provider": {"format": "svg"}}
                            ],
                            "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video",
                                "clips": [clip("gif", 0), clip("badge", 120_000)]}]}
                        },
                        "assets": {"gif": gif(delay), "badge": svg},
                        "startTicks": 0, "endTicks": 240_000,
                        "frameRate": {"num": 10, "den": 1},
                        "includeAudio": false,
                        "videoCodec": "mpeg4-part2",
                        "output": directory.join(format!("{delay}.mp4"))
                    })
                    .to_string(),
                )
                .expect("request"),
                &mut |_| Ok(()),
            )
            .expect("export");
        let notes = result["providerDiagnostics"].as_array().expect("notes");
        let named = notes.contains(
            &json!({"source": "badge", "kind": "missing_image", "href": "art/badge.png"}),
        );
        assert!(named, "delay {delay}: {notes:?}");
        let normalized = notes
            .iter()
            .filter(|note| note["kind"] == "normalized_delay")
            .count();
        assert_eq!(normalized, usize::from(delay == 0), "delay {delay}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn an_svg_draws_the_image_files_its_resources_give_it() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("provider-resources");
    let svg = directory.join("badge.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><image href="art/badge.png" x="0" y="0" width="96" height="64"/></svg>"#,
    )
    .expect("svg");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let request = |output: &Path, resources: Value| {
        parse_request(
            &json!({
                "protocolVersion": 2, "requestId": "provider-resources", "operation": "export",
                "project": {
                    "schema_version": 1, "id": "badge", "name": "Badge",
                    "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                    "sources": [{"id": "badge", "locator": "asset://badge", "kind": "image", "provider": {"format": "svg"}}],
                    "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                        {"id": "a", "source_id": "badge",
                         "timeline_range": {"start": 0, "end": 120_000},
                         "source_range": {"start": 0, "end": 120_000}}
                    ]}]}
                },
                "assets": {"badge": svg},
                "resources": resources,
                "startTicks": 0, "endTicks": 120_000,
                "frameRate": {"num": 10, "den": 1},
                "includeAudio": false,
                "videoCodec": "mpeg4-part2",
                "output": output
            })
            .to_string(),
        )
        .expect("request")
    };
    let without = directory.join("without.mp4");
    let missing = host
        .handle(request(&without, json!({})), &mut |_| Ok(()))
        .expect("export");
    assert_eq!(
        missing["providerDiagnostics"],
        json!([{"source": "badge", "kind": "missing_image", "href": "art/badge.png"}]),
        "{missing}"
    );
    let with = directory.join("with.mp4");
    let drawn = host
        .handle(
            request(
                &with,
                json!({"badge": {"art/badge.png": corpus("parity-image.png")}}),
            ),
            &mut |_| Ok(()),
        )
        .expect("export");
    assert_eq!(drawn["providerDiagnostics"], json!([]), "{drawn}");
    assert_ne!(
        std::fs::read(&without).expect("without"),
        std::fs::read(&with).expect("with"),
        "the image was not drawn"
    );
    let refused = host
        .handle(
            request(
                &directory.join("refused.mp4"),
                json!({"elsewhere": {"art/badge.png": corpus("parity-image.png")}}),
            ),
            &mut |_| Ok(()),
        )
        .expect_err("a source that reads no resources");
    assert_eq!(refused.code, "INVALID_INPUT", "{}", refused.message);
    assert!(refused.message.contains("elsewhere"), "{}", refused.message);
    std::fs::remove_dir_all(&directory).ok();
}

/// The provider budget sees the images an SVG source holds, not only its last raster.
#[cfg(feature = "extensions")]
#[test]
fn svg_sources_holding_images_are_closed_for_the_budget_once_off_screen() {
    let directory = scratch_directory("svg-image-budget");
    // A 4x4 PNG header padded to 1 MiB with a text chunk.
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x04\0\0\0\x04\x08\x06\0\0\0".to_vec();
    png.extend_from_slice(&[0xa9, 0xf1, 0x9e, 0x7e]);
    png.extend_from_slice(&u32::to_be_bytes(1 << 20));
    png.extend_from_slice(b"tEXt");
    png.resize(png.len() + (1 << 20), b'x');
    png.extend_from_slice(&[0; 4]);
    png.extend_from_slice(b"\0\0\0\0IEND\xaeB`\x82");
    let photo = directory.join("photo.png");
    std::fs::write(&photo, &png).expect("photo");
    let mut files = alpha2_host_pipeline::providers::ProviderFiles::default();
    for source in ["a", "b"] {
        let path = directory.join(format!("{source}.svg"));
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><image width="96" height="64" href="photo.png"/></svg>"#,
        )
        .expect("svg");
        files.originals.insert(source.to_owned(), path.into());
        files.resources.insert(
            source.to_owned(),
            HashMap::from([("photo.png".to_owned(), photo.clone().into())]),
        );
    }
    let clip = |id: &str, source: &str| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": 0, "end": 360_000},
               "source_range": {"start": 0, "end": 360_000}})
    };
    let project = Project::from_json(
        &json!({
            "schema_version": 1, "id": "images", "name": "Images",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [
                {"id": "a", "locator": "asset://a", "kind": "image", "provider": {"format": "svg"}},
                {"id": "b", "locator": "asset://b", "kind": "image", "provider": {"format": "svg"}}
            ],
            "timeline": {"tracks": [
                {"id": "v1", "name": "V1", "kind": "video", "clips": [clip("ca", "a")]},
                {"id": "v2", "name": "V2", "kind": "video", "clips": [clip("cb", "b")]}
            ]}
        })
        .to_string(),
    )
    .expect("project");
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        files,
        (96, 64),
        3 << 19,
    );
    media
        .frame(
            &provider_reader("a", "ca"),
            MediaTime::ZERO,
            0,
            &CancelToken::default(),
        )
        .expect("a");
    assert!(
        media.resident_bytes() > 1 << 20,
        "{}",
        media.resident_bytes()
    );
    media
        .frame(
            &provider_reader("b", "cb"),
            MediaTime::ZERO,
            5,
            &CancelToken::default(),
        )
        .expect("b");
    assert_eq!(media.open_sources(), 1, "a was last shown at frame 0");
    assert!(
        media.resident_bytes() < 3 << 19,
        "{}",
        media.resident_bytes()
    );
}

#[cfg(feature = "extensions")]
fn provider_reader(source: &str, clip: &str) -> crate::decode::DecodeCursorKey {
    (
        SourceId::new(source).expect("source ID"),
        ClipId::new(clip).expect("clip ID"),
        None,
    )
}

#[cfg(feature = "extensions")]
fn write_paced_apng(path: &Path, side: u32, frames: u32) {
    let file = std::fs::File::create(path).expect("animation file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), side, side);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_animated(frames, 0).expect("animated");
    encoder.set_frame_delay(1, 10).expect("delay");
    let mut writer = encoder.write_header().expect("header");
    for frame in 0..frames {
        let value = u8::try_from(frame % 256).expect("byte");
        let pixels = [value, value, value, 255].repeat((side * side) as usize);
        writer.write_image_data(&pixels).expect("frame");
    }
    writer.finish().expect("animation");
}

#[cfg(feature = "extensions")]
fn two_reader_project() -> Project {
    let clip = |id: &str, source: &str, offset: i64| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": 0, "end": 360_000},
               "source_range": {"start": offset, "end": offset + 360_000}})
    };
    Project::from_json(
        &json!({
            "schema_version": 1, "id": "readers", "name": "Readers",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [
                {"id": "anim", "locator": "asset://anim", "kind": "video", "provider": {"format": "animated_image"}},
                {"id": "logo", "locator": "asset://logo", "kind": "image", "provider": {"format": "svg"}}
            ],
            "timeline": {"tracks": [
                {"id": "v1", "name": "V1", "kind": "video", "clips": [clip("a", "anim", 0)]},
                {"id": "v2", "name": "V2", "kind": "video", "clips": [clip("b", "anim", 360_000)]},
                {"id": "v3", "name": "V3", "kind": "video", "clips": [clip("l", "logo", 0)]}
            ]}
        })
        .to_string(),
    )
    .expect("project")
}

/// An animation's decoder sits on its next frame, so a reader behind it that shared it would
/// restart from the first frame. An SVG draws any time as cheaply, so its readers share one.
#[cfg(feature = "extensions")]
#[test]
fn readers_of_one_animated_image_keep_their_own_positions() {
    let directory = scratch_directory("animation-readers");
    let path = directory.join("long.png");
    write_paced_apng(&path, 8, 60);
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&two_reader_project()),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([
                ("anim".to_owned(), path.into()),
                ("logo".to_owned(), extension_corpus("shapes.svg").into()),
            ]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    );
    let at = |index: u64| MediaTime::from_ticks(i64::try_from(index).expect("index") * 12_000);
    for frame in 0..30_u64 {
        for (clip, index) in [("a", frame), ("b", frame + 30)] {
            let shown = media
                .frame(
                    &provider_reader("anim", clip),
                    at(index),
                    frame,
                    &CancelToken::default(),
                )
                .expect("frame");
            assert_eq!(
                shown.planes[0].bytes[0],
                u8::try_from(index).expect("byte"),
                "clip {clip} at frame {frame}"
            );
        }
    }
    assert_eq!(media.open_sources(), 2, "one animation per reader");
    for clip in ["l", "m"] {
        media
            .frame(
                &provider_reader("logo", clip),
                MediaTime::ZERO,
                30,
                &CancelToken::default(),
            )
            .expect("logo");
    }
    assert_eq!(media.open_sources(), 3, "one SVG for its readers");
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn readers_of_one_animated_image_share_its_decode_and_kept_frames() {
    const READERS: u64 = 8;
    const FRAMES: u32 = 60;
    let directory = scratch_directory("animation-shared");
    let path = directory.join("long.png");
    write_paced_apng(&path, 32, FRAMES);
    let files = || alpha2_host_pipeline::providers::ProviderFiles {
        originals: HashMap::from([
            ("anim".to_owned(), path.clone().into()),
            ("logo".to_owned(), extension_corpus("shapes.svg").into()),
        ]),
        ..Default::default()
    };
    let media_within = |budget| {
        alpha2_host_pipeline::providers::ProviderMedia::new(
            source_opener(),
            &engine_project(&two_reader_project()),
            files(),
            (96, 64),
            budget,
        )
    };
    let decoded = std::rc::Rc::new(std::cell::Cell::new(0_u64));
    let counter = std::rc::Rc::clone(&decoded);
    let _watch = alpha2_extensions::watch_progress(move || counter.set(counter.get() + 1));
    let at = |index: u64| MediaTime::from_ticks(i64::try_from(index).expect("index") * 12_000);
    let reader = |index: u64| provider_reader("anim", &format!("r{index}"));
    let shown = |media: &alpha2_host_pipeline::providers::ProviderMedia,
                 reader_index: u64,
                 index: u64,
                 frame| {
        let shown = media
            .frame(
                &reader(reader_index),
                at(index),
                frame,
                &CancelToken::default(),
            )
            .expect("frame");
        assert_eq!(
            shown.planes[0].bytes[0],
            u8::try_from(index).expect("byte"),
            "reader {reader_index} at frame {frame}"
        );
    };

    let one = media_within(u64::MAX);
    shown(&one, 0, 0, 0);
    let one_reader = one.resident_bytes();
    assert_eq!(
        decoded.get(),
        u64::from(FRAMES),
        "the first reader checks the file once"
    );

    decoded.set(0);
    let media = media_within(u64::MAX);
    for index in 0..READERS {
        shown(&media, index, index * 5, 0);
    }
    assert_eq!(
        decoded.get(),
        u64::from(FRAMES),
        "{READERS} readers decoded {} frames of a {FRAMES}-frame file",
        decoded.get()
    );
    assert_eq!(
        media.open_sources(),
        usize::try_from(READERS).expect("readers")
    );
    assert_eq!(
        media.resident_bytes(),
        one_reader,
        "what {READERS} readers hold, every frame they show kept"
    );
    for frame in 1..10 {
        for index in 0..READERS {
            shown(&media, index, index * 5 + frame, frame);
        }
    }
    assert_eq!(decoded.get(), u64::from(FRAMES));

    let tight = media_within(1);
    for index in 0..READERS {
        shown(&tight, index, index, index);
    }
    assert_eq!(tight.open_sources(), 2);
    assert_eq!(tight.resident_bytes(), one_reader);
    assert_eq!(tight.peak_bytes(), one_reader);
    for index in 0..4 {
        shown(&tight, index, index, 20);
    }
    shown(&tight, 4, 4, 30);
    assert_eq!(tight.open_sources(), 1);
    assert_eq!(tight.resident_bytes(), one_reader);
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn readers_opening_at_once_decode_an_animated_image_once() {
    const FRAMES: u32 = 12;
    let directory = scratch_directory("animation-opening");
    let path = directory.join("long.png");
    write_paced_apng(&path, 8, FRAMES);
    let media = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&two_reader_project()),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([
                ("anim".to_owned(), path.into()),
                ("logo".to_owned(), extension_corpus("shapes.svg").into()),
            ]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    ));
    let decoded = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (entered, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let first = {
        let media = Arc::clone(&media);
        let decoded = Arc::clone(&decoded);
        std::thread::spawn(move || {
            let hold = std::sync::Mutex::new(Some((entered, released)));
            let _watch = alpha2_extensions::watch_progress(move || {
                decoded.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if let Some((entered, released)) = hold
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    entered.send(()).ok();
                    released.recv().ok();
                }
            });
            media.frame(
                &provider_reader("anim", "a"),
                MediaTime::ZERO,
                0,
                &CancelToken::default(),
            )
        })
    };
    entered_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the first reader started decoding");
    let (started, started_rx) = std::sync::mpsc::channel();
    let second = {
        let media = Arc::clone(&media);
        let decoded = Arc::clone(&decoded);
        std::thread::spawn(move || {
            let _watch = alpha2_extensions::watch_progress(move || {
                decoded.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            });
            started.send(()).ok();
            media.frame(
                &provider_reader("anim", "b"),
                MediaTime::from_ticks(12_000),
                0,
                &CancelToken::default(),
            )
        })
    };
    // Unfinished means the second reader already waits at its open, however late its thread began.
    started_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the second reader started");
    std::thread::sleep(Duration::from_millis(200));
    let waited = !second.is_finished();
    release.send(()).ok();
    let first = first.join().expect("first").expect("first frame");
    let second = second.join().expect("second").expect("second frame");
    assert!(
        waited,
        "the second reader did not wait for the first's open"
    );
    assert_eq!(first.planes[0].bytes[0], 0);
    assert_eq!(second.planes[0].bytes[0], 1);
    assert_eq!(
        decoded.load(std::sync::atomic::Ordering::Relaxed),
        FRAMES,
        "two readers opening at once decoded the file once"
    );
    assert_eq!(media.open_sources(), 2);
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn different_provider_sources_are_drawn_at_once() {
    let directory = scratch_directory("provider-locks");
    let path = directory.join("long.png");
    write_paced_apng(&path, 8, 4);
    let media = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&two_reader_project()),
        alpha2_host_pipeline::providers::ProviderFiles {
            originals: HashMap::from([
                ("anim".to_owned(), path.into()),
                ("logo".to_owned(), extension_corpus("shapes.svg").into()),
            ]),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    ));
    let (entered, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let animation = {
        let media = Arc::clone(&media);
        std::thread::spawn(move || {
            let hold = std::sync::Mutex::new(Some((entered, released)));
            let _watch = alpha2_extensions::watch_progress(move || {
                if let Some((entered, released)) = hold
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    entered.send(()).ok();
                    released.recv().ok();
                }
            });
            media.frame(
                &provider_reader("anim", "a"),
                MediaTime::ZERO,
                0,
                &CancelToken::default(),
            )
        })
    };
    entered_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the animation started decoding");
    let logo = {
        let media = Arc::clone(&media);
        std::thread::spawn(move || {
            media.frame(
                &provider_reader("logo", "l"),
                MediaTime::ZERO,
                0,
                &CancelToken::default(),
            )
        })
    };
    let started = Instant::now();
    while !logo.is_finished() && started.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let drawn_meanwhile = logo.is_finished();
    release.send(()).ok();
    animation
        .join()
        .expect("animation")
        .expect("animation frame");
    logo.join().expect("logo").expect("logo frame");
    assert!(drawn_meanwhile, "the SVG waited for the animation's render");
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
fn provider_succession_project() -> Value {
    let clip = |id: &str, source: &str, start: i64, x: f64| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": start, "end": start + 24_000},
               "source_range": {"start": 0, "end": 24_000},
               "visual": {"scale": {"mode": "constant", "value": {"x": 0.5, "y": 0.5}},
                          "position": {"mode": "constant", "value": {"x": x, "y": 0.5}},
                          "anchor": {"x": 0.5, "y": 0.5},
                          "rotation_degrees": {"mode": "constant", "value": 0},
                          "opacity": {"mode": "constant", "value": 1}}})
    };
    json!({
        "schema_version": 1, "id": "succession", "name": "Succession",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "gif", "locator": "asset://gif", "kind": "video", "provider": {"format": "animated_image"}},
            {"id": "gif2", "locator": "asset://gif2", "kind": "video", "provider": {"format": "animated_image"}},
            {"id": "logo", "locator": "asset://logo", "kind": "image", "provider": {"format": "svg"}}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [
                clip("a", "gif", 0, 0.5),
                clip("b", "gif2", 24_000, 0.5),
                clip("c", "gif", 48_000, 0.25),
                clip("e", "logo", 72_000, 0.5)
            ]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [
                clip("z", "logo", 0, 0.75),
                clip("d", "gif2", 48_000, 0.75)
            ]}
        ]}
    })
}

#[test]
#[cfg(feature = "extensions")]
fn the_provider_sources_an_export_keeps_open_hold_at_most_their_budget() {
    let project = Project::from_json(&provider_succession_project().to_string()).expect("project");
    let files = || alpha2_host_pipeline::providers::ProviderFiles {
        originals: HashMap::from([
            ("gif".to_owned(), extension_corpus("animation.gif").into()),
            ("gif2".to_owned(), extension_corpus("animation.gif").into()),
            ("logo".to_owned(), extension_corpus("shapes.svg").into()),
        ]),
        ..Default::default()
    };
    let source = |id: &str| provider_reader(id, &format!("{id}-clip"));
    let at = |ms: i64| MediaTime::from_ticks(ms * 120);
    let unbounded = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        files(),
        (96, 64),
        u64::MAX,
    );
    unbounded
        .frame(&source("gif"), at(0), 0, &CancelToken::default())
        .expect("gif");
    let one_gif = unbounded.resident_bytes();
    assert!(one_gif > 0);
    unbounded
        .frame(&source("logo"), at(0), 0, &CancelToken::default())
        .expect("logo");
    let logo = unbounded.resident_bytes() - one_gif;
    assert!(logo > 0 && logo < one_gif);
    let media = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        files(),
        (96, 64),
        one_gif,
    );
    let reference = alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        files(),
        (96, 64),
        u64::MAX,
    );
    // (output frame, the sources it shows at a source time, what stays open after it)
    let frames: [(u64, &[&str], i64, u64); 9] = [
        (0, &["gif"], 0, one_gif),
        (1, &["gif"], 100, one_gif),
        (2, &["gif2"], 0, 2 * one_gif),
        (3, &["gif2"], 100, one_gif),
        // Both GIFs in one frame stay open past the budget: the frame's least working set.
        (4, &["gif", "gif2"], 150, 2 * one_gif),
        (5, &["gif"], 50, 2 * one_gif),
        (6, &["gif"], 100, one_gif),
        (7, &["logo"], 0, one_gif + logo),
        (8, &["logo"], 0, logo),
    ];
    for (frame, shown, time, open) in frames {
        for id in shown {
            let got = media
                .frame(&source(id), at(time), frame, &CancelToken::default())
                .expect("frame");
            let expected = reference
                .frame(&source(id), at(time), frame, &CancelToken::default())
                .expect("reference");
            assert_eq!(
                got.planes[0].bytes, expected.planes[0].bytes,
                "{id} at frame {frame}"
            );
        }
        assert_eq!(media.resident_bytes(), open, "after frame {frame}");
    }
    assert_eq!(media.reopens(), 1);
    assert_eq!(media.peak_bytes(), 2 * one_gif);
    assert_eq!(media.open_sources(), 1);
    assert_eq!(reference.open_sources(), 3);
}

#[test]
#[cfg(feature = "extensions")]
fn an_export_closes_provider_sources_past_its_budget_and_writes_the_same_file() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("provider-budget");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let mut export = |memory: Value, output: &Path| {
        host.handle(
            parse_request(
                &json!({
                    "protocolVersion": 2, "requestId": "provider-budget", "operation": "export",
                    "project": provider_succession_project(),
                    "assets": {
                        "gif": extension_corpus("animation.gif"),
                        "gif2": extension_corpus("animation.gif"),
                        "logo": extension_corpus("shapes.svg")
                    },
                    "startTicks": 0, "endTicks": 96_000,
                    "frameRate": {"num": 10, "den": 1},
                    "videoCodec": "mpeg4-part2",
                    "videoQuality": {"bitrate": 4_000_000},
                    "memory": memory,
                    "output": output
                })
                .to_string(),
            )
            .expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export")
    };
    let open = directory.join("open.mp4");
    let kept = export(json!({}), &open);
    assert_unrequested(&kept["memoryPolicy"]["providerSourceBytes"]);
    assert_eq!(kept["performance"]["providerSourceReopens"], 0, "{kept}");
    let held = kept["performance"]["peakProviderSourceBytes"]
        .as_u64()
        .expect("peak");
    // An animation is opened per clip, so a later clip opens it anew.
    let closed = directory.join("closed.mp4");
    let bounded = export(json!({"providerSourceBytes": 1}), &closed);
    assert_eq!(
        bounded["memoryPolicy"]["providerSourceBytes"],
        json!({"bytes": 1, "source": "request"})
    );
    assert!(
        bounded["performance"]["providerSourceReopens"]
            .as_u64()
            .expect("reopens")
            >= 1,
        "{bounded}"
    );
    let peak = bounded["performance"]["peakProviderSourceBytes"]
        .as_u64()
        .expect("peak");
    assert!(peak <= held, "bounded {peak}, unbounded {held}");
    assert_eq!(
        std::fs::read(&open).expect("open"),
        std::fs::read(&closed).expect("closed"),
        "closing and opening sources again changed the output"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
#[cfg(feature = "extensions")]
fn conform_refuses_a_sequence_whose_files_miss_a_frame_the_project_lists() {
    use alpha2_assets::MediaPurpose;
    let project = Project::from_json(&extension_project().to_string()).expect("project");
    let resolve = |frames: Vec<Option<PathBuf>>| {
        let originals = HashMap::from([
            ("gif".to_owned(), extension_corpus("animation.gif").into()),
            ("logo".to_owned(), extension_corpus("shapes.svg").into()),
        ]);
        let proxies = HashMap::new();
        let frames = HashMap::from([("seq".to_owned(), frames)]);
        let media = crate::assets::RequestMedia {
            originals: &originals,
            proxies: &proxies,
            frames: &frames,
            remote: None,
        };
        crate::assets::resolve_media(
            &project,
            &media,
            &media,
            MediaPurpose::ExportOriginal,
            &crate::assets::HardwareVideoDecode::None,
        )
        .expect("local media")
    };
    let all = (7..=10)
        .map(|number| Some(extension_corpus(&format!("sequence_{number:04}.png"))))
        .collect::<Vec<_>>();
    assert!(resolve(all.clone()).report.ready);
    let mut holed = all;
    holed[1] = None;
    let refused = resolve(holed);
    assert!(!refused.report.ready, "a listed frame without a file");
    let summary = crate::assets::blocking_summary(&refused.report);
    assert!(summary.contains("seq"), "{summary}");
}

#[cfg(feature = "extensions")]
#[test]
fn a_latex_source_needs_no_file_and_a_formula_that_does_not_typeset_fails_conform() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("latex");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let project = |latex: &str| {
        json!({
            "schema_version": 1, "id": "formula", "name": "Formula",
            "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
            "sources": [{"id": "formula", "locator": "", "kind": "image", "provider": {
                "format": "latex", "latex": latex, "font_size": 48, "color": "#ff0000"
            }}],
            "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
                {"id": "a", "source_id": "formula",
                 "timeline_range": {"start": 0, "end": 120_000},
                 "source_range": {"start": 0, "end": 120_000}}
            ]}]}
        })
    };
    let output = directory.join("formula.png");
    let still = |latex: &str| {
        parse_request(
            &json!({
                "protocolVersion": 2, "operation": "still", "requestId": "latex",
                "project": project(latex), "assets": {},
                "stills": [{"time": 0, "output": output}]
            })
            .to_string(),
        )
        .expect("request")
    };
    let result = host
        .handle(still(r"\blacksquare"), &mut |_| Ok(()))
        .expect("still");
    assert_eq!(
        result["media"]["formula"],
        json!({"media": "original"}),
        "{result}"
    );
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&output).expect("PNG"),
    ));
    let mut reader = decoder.read_info().expect("PNG header");
    let mut pixels = vec![0; reader.output_buffer_size().expect("PNG size")];
    let info = reader.next_frame(&mut pixels).expect("PNG pixels");
    let channels = info.color_type.samples();
    // The square fits the canvas, centred, over the black background.
    let at = (32 * info.width as usize + 48) * channels;
    assert!(
        pixels[at] > 200 && pixels[at + 1] < 40,
        "{:?}",
        &pixels[at..at + 3]
    );

    let error = host
        .handle(still(r"\frac{1}"), &mut |_| Ok(()))
        .expect_err("a formula that does not typeset");
    assert_eq!(error.code, "CONFORM_FAILED", "{}", error.message);
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
fn hold_reads_until_all_start(
    directory: &Path,
    all: usize,
    within: Duration,
) -> Arc<Mutex<Vec<bool>>> {
    let started = Arc::new((Mutex::new(0_usize), Condvar::new()));
    let together = Arc::new(Mutex::new(Vec::new()));
    let (directory, seen) = (directory.to_path_buf(), Arc::clone(&together));
    *alpha2_host_pipeline::providers::hooks::BEFORE_READ
        .lock()
        .expect("hook") = Some(Arc::new(move |path: &Path| {
        if !path.starts_with(&directory) {
            return;
        }
        let (count, changed) = &*started;
        let mut count = count.lock().expect("count");
        *count += 1;
        changed.notify_all();
        let (count, waited) = changed
            .wait_timeout_while(count, within, |count| *count < all)
            .expect("count");
        drop(count);
        seen.lock().expect("seen").push(!waited.timed_out());
    }));
    together
}

#[cfg(feature = "extensions")]
#[test]
fn a_provider_only_shard_decodes_beside_the_decoder_shard() {
    const BOTH_OPEN_WITHIN: Duration = Duration::from_secs(30);
    let directory = scratch_directory("provider-shards");
    let sources = ["one", "two"];
    let frames = sources
        .iter()
        .map(|source| {
            let path = directory.join(format!("{source}.png"));
            std::fs::copy(extension_corpus("sequence_0007.png"), &path).expect("frame");
            path
        })
        .collect::<Vec<_>>();
    let sequence = |id: &str| {
        json!({"id": id, "locator": format!("sequence://{id}"), "kind": "video", "provider": {
            "format": "image_sequence", "frames": ["f1"], "frame_rate": {"num": 10, "den": 1}}})
    };
    let clip = |id: &str, source: &str| {
        json!({"id": id, "source_id": source,
               "timeline_range": {"start": 0, "end": 12_000},
               "source_range": {"start": 0, "end": 12_000}})
    };
    let project: Project = serde_json::from_value(json!({
        "schema_version": 1, "id": "provider-shards", "name": "Provider shards",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [sequence("one"), sequence("two")],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": [clip("a", "one")]},
            {"id": "v2", "name": "V2", "kind": "video", "clips": [clip("b", "two")]}
        ]}
    }))
    .expect("project");
    let providers = Arc::new(alpha2_host_pipeline::providers::ProviderMedia::new(
        source_opener(),
        &engine_project(&project),
        alpha2_host_pipeline::providers::ProviderFiles {
            frames: sources
                .iter()
                .zip(&frames)
                .map(|(source, frame)| ((*source).to_owned(), vec![Some(frame.clone())]))
                .collect(),
            ..Default::default()
        },
        (96, 64),
        u64::MAX,
    ));
    let together = hold_reads_until_all_start(&directory, 2, BOTH_OPEN_WITHIN);
    let config = crate::decode::DecodeWorkerConfig {
        decoder_shards: 1,
        ..decode_worker_config(providers, 2)
    };
    let worker = crate::decode::DecodeWorker::spawn(
        &project,
        &HashMap::new(),
        &config,
        CancelToken::default(),
        PipelineFailure::default(),
    )
    .expect("decode worker");
    let need = |clip: &str, source: &str| FrameNeed {
        reader: None,
        clip_id: ClipId::new(clip).expect("clip ID"),
        source_id: SourceId::new(source).expect("source ID"),
        media_time: MediaTime::ZERO,
        following: false,
        reduction: 1,
        covers: false,
    };
    worker
        .send(DecodeJob {
            generation: 0,
            index: 0,
            time: MediaTime::ZERO,
            needs: vec![need("a", "one"), need("b", "two")],
            reverse_runs: HashMap::new(),
        })
        .expect("the pool takes the job");
    let decoded = worker
        .result_timeout(BOTH_OPEN_WITHIN * 3)
        .expect("decoded")
        .expect("a frame set");
    assert_eq!(decoded.frames.len(), 2);
    *alpha2_host_pipeline::providers::hooks::BEFORE_READ
        .lock()
        .expect("hook") = None;
    assert_eq!(
        *together.lock().expect("together"),
        [true, true],
        "one shard read both sequences in turn"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
const FOUR_SEQUENCES: [&str; 4] = ["s1", "s2", "s3", "s4"];

#[cfg(feature = "extensions")]
fn four_sequences_project() -> Value {
    json!({
        "schema_version": 1, "id": "sequences", "name": "Sequences",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": FOUR_SEQUENCES.iter().map(|id| json!({
            "id": id, "locator": format!("sequence://{id}"), "kind": "video", "provider": {
                "format": "image_sequence", "frames": ["f7", "f8", "f9", "f10"],
                "frame_rate": {"num": 10, "den": 1}, "start_number": 7}
        })).collect::<Vec<_>>(),
        "timeline": {"tracks": FOUR_SEQUENCES.iter().map(|id| json!({
            "id": format!("t-{id}"), "name": id, "kind": "video", "clips": [{
                "id": format!("c-{id}"), "source_id": id,
                "timeline_range": {"start": 0, "end": 48_000},
                "source_range": {"start": 0, "end": 48_000}}]
        })).collect::<Vec<_>>()}
    })
}

#[cfg(feature = "extensions")]
fn export_four_sequences(host: &mut Host, directory: &Path, name: &str, memory: &Value) -> Value {
    let request = json!({
        "protocolVersion": 2, "requestId": name, "operation": "export",
        "project": four_sequences_project(), "assets": {},
        "frames": FOUR_SEQUENCES.iter().map(|id| ((*id).to_owned(), sequence_paths()))
            .collect::<serde_json::Map<_, _>>(),
        "startTicks": 0, "endTicks": 48_000,
        "frameRate": {"num": 10, "den": 1},
        "videoCodec": "mpeg4-part2",
        "memory": memory,
        "output": directory.join(format!("{name}.mp4"))
    });
    host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    )
    .expect("export")
}

#[cfg(feature = "extensions")]
#[test]
fn overlapping_sequences_decode_on_shards_without_decoder_sessions() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("overlapping-sequences");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut export =
        |name: &str, memory: Value| export_four_sequences(&mut host, &directory, name, &memory);
    let shards = 4.min(alpha2_native::decode_concurrency_ceiling(true));
    let result = export("roomy", json!({}));
    let performance = &result["performance"];
    assert_eq!(performance["decodeConcurrency"], shards, "{performance}");
    assert_eq!(performance["decodeReadPeak"], 4);
    assert_eq!(performance["decoderSessionPeak"], 1);
    let result = export("one-session", json!({"decoderSessionBytes": 1}));
    let performance = &result["performance"];
    assert_eq!(performance["decoderSessions"], 1, "{performance}");
    assert_eq!(performance["decodeConcurrency"], shards);
    assert_eq!(
        std::fs::read(directory.join("roomy.mp4")).expect("roomy"),
        std::fs::read(directory.join("one-session.mp4")).expect("one session"),
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
const SEQUENCE_FRAME_BYTES: u64 = 48 * 32 * 4;

#[cfg(feature = "extensions")]
#[test]
fn sequences_shown_together_keep_their_share_of_the_provider_budget() {
    use alpha2_host_pipeline::providers::{ProviderFiles, ProviderMedia};
    let project = Project::from_json(&four_sequences_project().to_string()).expect("project");
    let media = |budget: u64| {
        let frames = FOUR_SEQUENCES
            .iter()
            .map(|id| {
                let paths = (7..=10)
                    .map(|number| Some(extension_corpus(&format!("sequence_{number:04}.png"))))
                    .collect();
                ((*id).to_owned(), paths)
            })
            .collect();
        ProviderMedia::new(
            source_opener(),
            &engine_project(&project),
            ProviderFiles {
                frames,
                ..Default::default()
            },
            (96, 64),
            budget,
        )
    };
    let at = |frame: u64| MediaTime::from_ticks(i64::try_from(frame).expect("frame") * 12_000);
    let reader = |id: &str| provider_reader(id, &format!("c-{id}"));
    let peak_after_playing = |media: &ProviderMedia, ids: &[&str]| {
        for frame in 0..4 {
            for id in ids {
                media
                    .frame(&reader(id), at(frame), frame, &CancelToken::default())
                    .expect("frame");
            }
        }
        media.peak_bytes() / SEQUENCE_FRAME_BYTES
    };
    let budget = 8 * SEQUENCE_FRAME_BYTES;

    let unshared = media(budget);
    assert_eq!(peak_after_playing(&unshared, &FOUR_SEQUENCES), 16);
    let shared = media(budget);
    shared.share_budget(4);
    assert_eq!(peak_after_playing(&shared, &FOUR_SEQUENCES), 8);

    let alone = media(budget);
    alone.share_budget(1);
    assert_eq!(peak_after_playing(&alone, &["s1"]), 4);

    let tight = media(1);
    tight.share_budget(4);
    assert_eq!(peak_after_playing(&tight, &FOUR_SEQUENCES), 4);
    let held = tight
        .frame(&reader("s1"), at(3), 4, &CancelToken::default())
        .expect("held");
    let again = tight
        .frame(&reader("s1"), at(3), 5, &CancelToken::default())
        .expect("held again");
    assert_eq!(
        held.planes[0].bytes.as_ptr(),
        again.planes[0].bytes.as_ptr(),
        "the frame last shown was decoded again"
    );
}

#[cfg(feature = "extensions")]
#[test]
fn an_export_fits_the_sequences_it_shows_together_in_the_provider_budget() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("sequence-budget");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let roomy = export_four_sequences(&mut host, &directory, "roomy", &json!({}));
    assert_eq!(
        roomy["performance"]["peakProviderSourceBytes"],
        16 * SEQUENCE_FRAME_BYTES,
        "{}",
        roomy["performance"]
    );
    let budget = 8 * SEQUENCE_FRAME_BYTES;
    let tight = export_four_sequences(
        &mut host,
        &directory,
        "tight",
        &json!({"providerSourceBytes": budget}),
    );
    assert_eq!(
        tight["performance"]["peakProviderSourceBytes"], budget,
        "{}",
        tight["performance"]
    );
    assert_eq!(
        std::fs::read(directory.join("roomy.mp4")).expect("roomy"),
        std::fs::read(directory.join("tight.mp4")).expect("tight"),
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[cfg(feature = "extensions")]
#[test]
fn an_export_fits_the_animated_images_it_shows_together_in_the_provider_budget() {
    const SIDE: u32 = 128;
    const FRAMES: u32 = 64;
    const SHOWN: u64 = 4;
    const FRAME_BYTES: u64 = SIDE as u64 * SIDE as u64 * 4;
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("animation-budget");
    let asset = directory.join("flat.png");
    let mut encoder = png::Encoder::new(std::fs::File::create(&asset).expect("file"), SIDE, SIDE);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_animated(FRAMES, 0).expect("animated");
    encoder.set_frame_delay(1, 10).expect("delay");
    let mut writer = encoder.write_header().expect("header");
    for frame in 0..FRAMES {
        let shade = u8::try_from(frame * 4).expect("shade");
        writer
            .write_image_data(&[shade, 255 - shade, 128, 255].repeat((SIDE * SIDE) as usize))
            .expect("frame");
    }
    writer.finish().expect("animation");
    let file_bytes = std::fs::metadata(&asset).expect("size").len();
    let ids = (0..SHOWN).map(|id| format!("a{id}")).collect::<Vec<_>>();
    let end = i64::from(FRAMES) * 12_000;
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let mut export = |name: &str, memory: &Value| {
        let request = json!({
            "protocolVersion": 2, "requestId": name, "operation": "export",
            "project": {
                "schema_version": 1, "id": "animations", "name": "Animations",
                "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
                "sources": ids.iter().map(|id| json!({
                    "id": id, "locator": format!("asset://{id}"), "kind": "video",
                    "provider": {"format": "animated_image"}
                })).collect::<Vec<_>>(),
                "timeline": {"tracks": ids.iter().map(|id| json!({
                    "id": format!("t-{id}"), "name": id, "kind": "video", "clips": [{
                        "id": format!("c-{id}"), "source_id": id,
                        "timeline_range": {"start": 0, "end": end},
                        "source_range": {"start": 0, "end": end}}]
                })).collect::<Vec<_>>()}
            },
            "assets": ids.iter().map(|id| (id.clone(), json!(asset))).collect::<serde_json::Map<_, _>>(),
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 10, "den": 1},
            "videoCodec": "mpeg4-part2",
            "memory": memory,
            "output": directory.join(format!("{name}.mp4"))
        });
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export")
    };
    let budget = 4 * SHOWN * FRAME_BYTES;
    let peak = |result: &Value| {
        result["performance"]["peakProviderSourceBytes"]
            .as_u64()
            .expect("peak")
    };
    let roomy = peak(&export("roomy", &json!({})));
    let tight = peak(&export("tight", &json!({"providerSourceBytes": budget})));
    assert_eq!(
        std::fs::read(directory.join("roomy.mp4")).expect("roomy"),
        std::fs::read(directory.join("tight.mp4")).expect("tight"),
    );
    std::fs::remove_dir_all(&directory).ok();
    let files_and_decoders = SHOWN * (file_bytes + FRAME_BYTES);
    assert!(tight < roomy, "{tight} bytes held, {roomy} by default");
    let allowed = budget + files_and_decoders;
    assert!(
        tight <= allowed,
        "{tight} bytes held, {} times the budget of {budget}",
        tight / budget
    );
}
