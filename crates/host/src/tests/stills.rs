use super::*;
use alpha2_engine::{EngineProject, FramesWithText, Player, QualityProfile};

pub(super) fn titled_project() -> Value {
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-parity-complex-project.json"
    ))
    .expect("complex project");
    let style = json!({"font_size": 0.25, "position": {"x": 0.5, "y": 0.8}, "anchor": {"x": 0.5, "y": 0.5}});
    project["sources"]
        .as_array_mut()
        .expect("sources")
        .push(json!({"id": "title", "kind": "generated",
            "generator": {"type": "text", "text": "Still", "style": style}}));
    let span = json!({"start": 0, "end": 180_000});
    project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
        .push(json!({"id": "titles", "name": "Titles", "kind": "video", "clips": [{
            "id": "title-clip", "source_id": "title", "timeline_range": span, "source_range": span
        }]}));
    project
}

pub(super) fn assets() -> HashMap<String, PathBuf> {
    HashMap::from([
        ("video".to_owned(), corpus("h264-bt709-copy.mp4")),
        ("still".to_owned(), corpus("cross_topology_parity.png")),
    ])
}

pub(super) fn font() -> PathBuf {
    corpus("../fonts/Alpha2Fixture.ttf")
}

fn still_request(project: &Value, stills: &[(i64, &Path)], fields: &Value) -> Request {
    let mut request = json!({
        "protocolVersion": 2, "operation": "still", "requestId": "still",
        "project": project,
        "assets": assets(),
        "fonts": [font()],
        "stills": stills
            .iter()
            .map(|(time, output)| json!({"time": time, "output": output}))
            .collect::<Vec<_>>(),
    });
    for (key, value) in fields.as_object().expect("fields") {
        request[key] = value.clone();
    }
    parse_request(&request.to_string()).expect("a still request")
}

pub(super) fn read_png(path: &Path) -> ((u32, u32), Vec<u8>) {
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(path).expect("PNG"),
    ));
    let mut reader = decoder.read_info().expect("PNG header");
    let mut pixels = vec![0; reader.output_buffer_size().expect("PNG size")];
    let info = reader.next_frame(&mut pixels).expect("PNG pixels");
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight)
    );
    pixels.truncate(info.buffer_size());
    ((info.width, info.height), pixels)
}

/// What [`Player::render_at`] draws with sources decoded straight from their files, without the
/// still path's decode pool or loop.
fn reference(host: &Host, project: &Value, time: MediaTime) -> Vec<u8> {
    let project: Project = serde_json::from_value(project.clone()).expect("project");
    let snapshot = EngineProject::new(project.clone()).expect("snapshot");
    let size = alpha2_render::RenderSize::new(project.settings.width, project.settings.height)
        .expect("size");
    let mut state = ExportDecodeState::new(&project, &crate::tests::locations(&assets()))
        .expect("decode state");
    let needs = snapshot
        .frame_needs(time)
        .expect("needs")
        .into_iter()
        .filter(|need| {
            project
                .sources
                .iter()
                .any(|source| source.id == need.source_id && source.kind != MediaKind::Generated)
        })
        .collect();
    let decoded = state
        .decode_job(
            DecodeJob {
                generation: 0,
                index: 0,
                time,
                needs,
                reverse_runs: HashMap::new(),
            },
            &CancelToken::default(),
        )
        .expect("decodes");
    let mut texts = host.texts.lock().expect("texts");
    texts
        .prepare_at(host.renderer.text_upload(), &snapshot, time, size)
        .expect("texts");
    match &host.renderer {
        crate::renderer_backend::RendererBackend::Gpu(renderer) => {
            let mut frames = host.export_gpu_frames(size, &snapshot);
            frames.install(renderer, decoded).expect("installs");
            let frames = FramesWithText::new(&frames, &texts);
            let mut player = Player::new(QualityProfile::export()).expect("player");
            let frame = player
                .render_at(&snapshot, &**renderer, &frames, time)
                .expect("renders");
            renderer
                .read_rgba8(frame.texture.expect("a picture"))
                .expect("reads back")
        }
        crate::renderer_backend::RendererBackend::Cpu(renderer) => {
            let mut frames =
                crate::cpu_frames::NativeCpuFrames::new(size, crate::frames::next_cache_scope());
            frames.reductions = snapshot.source_reductions().clone();
            frames.install(renderer, decoded).expect("installs");
            let frames = FramesWithText::new(&frames, &texts);
            let mut player =
                Player::<std::sync::Arc<alpha2_render::CpuImage>>::new(QualityProfile::export())
                    .expect("player");
            let frame = player
                .render_at(&snapshot, &**renderer, &frames, time)
                .expect("renders");
            frame.texture.expect("a picture").read_rgba8()
        }
    }
}

#[test]
fn a_still_is_the_engines_frame_at_the_grid_time_that_holds_it() {
    let _gpu = gpu_test_lock();
    let project = titled_project();
    // 24 fps is 5 000 ticks a frame. In the transition, on the badge, on the card, and between two
    // frames.
    let times = [100_000_i64, 40_000, 160_000, 62_499];
    let grid = [100_000_i64, 40_000, 160_000, 60_000];
    for renderer in [
        crate::config::RendererPolicy::Gpu,
        crate::config::RendererPolicy::Cpu,
    ] {
        let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
        let directory = scratch_directory(&format!("stills-{renderer:?}"));
        let paths = (0..times.len())
            .map(|index| directory.join(format!("{index}.png")))
            .collect::<Vec<_>>();
        let asked = times
            .iter()
            .copied()
            .zip(paths.iter().map(PathBuf::as_path));
        let result = host
            .handle(
                still_request(&project, &asked.collect::<Vec<_>>(), &json!({})),
                &mut |_| Ok(()),
            )
            .expect("stills");
        let answers = result["stills"].as_array().expect("stills");
        assert_eq!(answers.len(), times.len());
        assert_eq!(
            result["renderer"],
            json!(format!("{renderer:?}").to_lowercase())
        );
        for (index, answer) in answers.iter().enumerate() {
            assert_eq!(answer["frameTime"], grid[index], "{answer}");
            assert_eq!(
                answer["publish"],
                json!({"method": "rename-no-replace", "stagedLocally": false, "retries": 0}),
                "{answer}"
            );
            assert_eq!(
                (answer["width"].clone(), answer["height"].clone()),
                (json!(96), json!(64))
            );
            let named = PathBuf::from(answer["output"].as_str().expect("output"));
            assert!(names_written_file(&named, &paths[index]), "{named:?}");
            let (size, pixels) = read_png(&paths[index]);
            assert_eq!(size, (96, 64));
            assert!(
                pixels.chunks(4).all(|pixel| pixel[3] == 255),
                "every frame is opaque"
            );
            let expected = reference(&host, &project, MediaTime::from_ticks(grid[index]));
            assert!(
                pixels == expected,
                "{renderer:?}: the still at {} differs from the engine's frame",
                grid[index]
            );
        }

        let reversed = directory.join("reversed");
        std::fs::create_dir(&reversed).expect("directory");
        let again = (0..times.len())
            .rev()
            .map(|index| (times[index], reversed.join(format!("{index}.png"))))
            .collect::<Vec<_>>();
        host.handle(
            still_request(
                &project,
                &again
                    .iter()
                    .map(|(time, path)| (*time, path.as_path()))
                    .collect::<Vec<_>>(),
                &json!({}),
            ),
            &mut |_| Ok(()),
        )
        .expect("stills in reverse");
        for (index, path) in paths.iter().enumerate() {
            assert_eq!(
                std::fs::read(path).expect("in order"),
                std::fs::read(reversed.join(format!("{index}.png"))).expect("reversed"),
                "{renderer:?}: still {index}"
            );
        }
    }
}

#[test]
fn a_still_session_gives_the_same_pixels_in_any_order() {
    let _gpu = gpu_test_lock();
    let project = titled_project();
    let text = project.to_string();
    let frames = [0_i64, 5, 2, 9, 2].map(|frame| MediaTime::from_ticks(frame * 5_000));
    for renderer in [
        crate::config::RendererPolicy::Gpu,
        crate::config::RendererPolicy::Cpu,
    ] {
        let directory = scratch_directory(&format!("still-session-{renderer:?}"));
        let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
        let mut alone = |time: MediaTime| {
            let path = directory.join(format!("{}.png", time.ticks()));
            host.handle(
                still_request(
                    &project,
                    &[(time.ticks(), &path)],
                    &json!({"overwrite": true}),
                ),
                &mut |_| Ok(()),
            )
            .expect("a still");
            read_png(&path).1
        };
        let expected = frames.map(&mut alone);

        let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
        let (paths, _) = host
            .extract_media(
                &crate::tests::request_project(&text),
                &assets()
                    .into_iter()
                    .map(|(id, path)| (id, path.into()))
                    .collect(),
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
                &[font()],
                crate::protocol::ExportMedia::default(),
                None,
                alpha2_host_protocol::requests::RemoteContentHash::default(),
            )
            .expect("media");
        let mut session = crate::still_session::StillSession::open(
            &mut host,
            crate::still_session::StillInputs {
                project: crate::tests::request_project(&text),
                assets: &paths,
                effect_assets: &HashMap::new(),
                effects: Vec::new(),
                alpha: false,
            },
            &crate::still_session::StillTimes::Listed(&frames),
        )
        .expect("a session");
        for (index, (time, expected)) in frames.iter().zip(&expected).enumerate() {
            let still = session.frame(&host, *time).expect("a frame");
            assert_eq!((still.time, still.width, still.height), (*time, 96, 64));
            assert!(
                still.rgba == *expected,
                "{renderer:?}: picture {index} of the session differs from a still of its own"
            );
        }
        session.finish().expect("closes");
        host.end_extract();
    }
}

#[test]
fn a_still_renders_at_the_size_it_asks_for() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("stills-size");
    let output = directory.join("odd.png");
    let result = host
        .handle(
            still_request(
                &titled_project(),
                &[(40_000, &output)],
                &json!({"size": {"width": 47, "height": 31}}),
            ),
            &mut |_| Ok(()),
        )
        .expect("a still");
    assert_eq!(result["stills"][0]["width"], 47);
    let ((width, height), _) = read_png(&output);
    assert_eq!((width, height), (47, 31));
}

#[test]
fn a_still_and_an_export_read_the_project_once() {
    use crate::request_project::{INDEXED, READS};
    let mut host = create_host_with(
        VideoDecodePolicy::Software,
        crate::config::RendererPolicy::Cpu,
    )
    .expect("host");
    let directory = scratch_directory("request-project");
    let mut asked = titled_project();
    let still = |host: &mut Host, project: &Value, name: &str, fields: &Value| {
        let output = directory.join(name);
        let request = still_request(project, &[(40_000, &output)], fields);
        READS.set(0);
        INDEXED.set(0);
        host.handle(request, &mut |_| Ok(())).expect("a still");
        assert_eq!((READS.get(), INDEXED.get()), (1, 1), "{name}");
        std::fs::read(&output).expect("a picture")
    };
    let resized = still(
        &mut host,
        &asked,
        "resized.png",
        &json!({"size": {"width": 48, "height": 32}}),
    );
    asked["settings"]["width"] = json!(48);
    asked["settings"]["height"] = json!(32);
    assert_eq!(resized, still(&mut host, &asked, "asked.png", &json!({})));

    let largest = alpha2_model::MAX_CANVAS_DIMENSION;
    let mut refused = |project: &Value, fields: &Value| {
        let request = still_request(project, &[(0, &directory.join("refused.png"))], fields);
        let error = host.handle(request, &mut |_| Ok(())).expect_err("refused");
        (error.code, error.message)
    };
    let by_size = refused(
        &asked,
        &json!({"size": {"width": largest, "height": largest}}),
    );
    asked["settings"]["width"] = json!(largest);
    asked["settings"]["height"] = json!(largest);
    assert_eq!(by_size, refused(&asked, &json!({})));

    let request = parse_request(
        &json!({
            "protocolVersion": 2, "requestId": "export", "operation": "export",
            "project": titled_project(), "assets": assets(), "fonts": [font()],
            "startTicks": 0, "endTicks": 12_000, "frameRate": {"num": 30, "den": 1},
            "includeAudio": true, "videoCodec": "mpeg4-part2",
            "stems": [{"node": {"track": "titles"}, "output": directory.join("stem.wav")}],
            "output": directory.join("export.mp4")
        })
        .to_string(),
    )
    .expect("an export request");
    READS.set(0);
    INDEXED.set(0);
    host.handle(request, &mut |_| Ok(())).expect("an export");
    assert_eq!((READS.get(), INDEXED.get()), (1, 1), "the export");
}

#[test]
fn a_still_without_an_output_comes_back_as_an_attachment() {
    let _gpu = gpu_test_lock();
    let host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("stills-attached");
    let written = directory.join("written.png");
    let request = json!({
        "protocolVersion": 2, "operation": "still", "requestId": "attached",
        "project": titled_project(),
        "assets": assets(),
        "fonts": [font()],
        "size": {"width": 64, "height": 36},
        "stills": [{"time": 80_000}, {"time": 40_000, "output": written}, {"time": 40_000}],
    });
    let (served, output) = serve_input(
        &mut Serving::started(host),
        request.to_string().as_bytes(),
        &|_| None,
    );
    served.expect("serve");
    let (answer, attachments) = crate::serve_io::messages_of(&output)
        .into_iter()
        .find(|(header, _)| header["requestId"] == "attached")
        .expect("an answer");
    assert_eq!(answer["ok"], true, "{answer}");
    let stills = &answer["result"]["stills"];
    assert_eq!(stills[0]["output"], Value::Null, "{answer}");
    assert_eq!(stills[0]["attachment"], 0, "{answer}");
    assert_eq!(stills[1]["attachment"], Value::Null, "{answer}");
    assert_eq!(stills[2]["attachment"], 1, "{answer}");
    assert_eq!(answer["attachments"][0]["type"], "image/png", "{answer}");
    assert_eq!(attachments.len(), 2);
    assert_eq!(
        attachments[1].bytes,
        std::fs::read(&written).expect("the written still"),
        "a still is the same PNG in a file and in an attachment"
    );
    let first = directory.join("first.png");
    std::fs::write(&first, &attachments[0].bytes).expect("write");
    assert_eq!(read_png(&first).0, (64, 36));
}

#[test]
fn a_refused_still_writes_no_file() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("stills-refused");
    let output = directory.join("refused.png");
    let still = directory.join("still.png");
    std::fs::copy(corpus("cross_topology_parity.png"), &still).expect("still");
    let refused = |host: &mut Host, request: Value| {
        let mut line = json!({
            "protocolVersion": 2, "operation": "still", "requestId": "still",
            "project": titled_project(),
            "assets": assets(),
            "fonts": [font()],
            "stills": [{"time": 0, "output": output}],
        });
        for (key, value) in request.as_object().expect("fields") {
            line[key] = value.clone();
        }
        let error = match parse_request(&line.to_string()) {
            Ok(request) => host.handle(request, &mut |_| Ok(())).expect_err("refused"),
            Err(error) => error,
        };
        let left = std::fs::read_dir(&*directory)
            .expect("directory")
            .map(|entry| entry.expect("entry").file_name())
            .filter(|name| name != "still.png")
            .collect::<Vec<_>>();
        assert!(left.is_empty(), "{error:?} left {left:?}");
        error
    };
    let error = refused(&mut host, json!({"size": {"width": 0, "height": 31}}));
    assert_eq!(error.code, "INVALID_INPUT", "{error:?}");
    let error = refused(
        &mut host,
        json!({"stills": [{"time": -1, "output": output}]}),
    );
    assert_eq!(error.code, "INVALID_INPUT", "{error:?}");
    let mut assets = assets();
    assets.insert("still".to_owned(), still.clone());
    let error = refused(
        &mut host,
        json!({"assets": assets, "stills": [{"time": 0, "output": still}], "overwrite": true}),
    );
    assert_eq!(error.code, "INVALID_REQUEST", "{error:?}");
    assert!(error.message.contains(r#"the asset "still""#), "{error:?}");
    let mut project = titled_project();
    project["timeline"]["tracks"][0]["clips"][0]["source_id"] = json!("still");
    let error = refused(&mut host, json!({"project": project, "assets": {}}));
    assert!(
        ["MISSING_INPUT", "CONFORM_FAILED"].contains(&error.code),
        "{error:?}"
    );
}

#[test]
fn a_still_replaces_a_file_only_when_asked() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("stills-overwrite");
    let output = directory.join("frame.png");
    std::fs::write(&output, b"old").expect("old");
    let error = host
        .handle(
            still_request(&titled_project(), &[(0, &output)], &json!({})),
            &mut |_| Ok(()),
        )
        .expect_err("refused");
    assert_eq!(error.code, "IO_ERROR", "{error:?}");
    assert_eq!(std::fs::read(&output).expect("old"), b"old");
    host.handle(
        still_request(
            &titled_project(),
            &[(0, &output)],
            &json!({"overwrite": true}),
        ),
        &mut |_| Ok(()),
    )
    .expect("replaced");
    assert_eq!(read_png(&output).0, (96, 64));
}

#[test]
fn a_still_lists_an_unmatched_font_family() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("stills-unmatched-font");
    let named = |family: &str| {
        let mut project = titled_project();
        let sources = project["sources"].as_array_mut().expect("sources");
        let title = sources.last_mut().expect("the title");
        title["generator"]["style"]["font_family"] = json!(family);
        project
    };
    let output = directory.join("missing.png");
    let result = host
        .handle(
            still_request(&named("Missing Sans"), &[(40_000, &output)], &json!({})),
            &mut |_| Ok(()),
        )
        .expect("a still");
    assert_eq!(result["unmatchedFontFamilies"], json!(["Missing Sans"]));
    let fixture = alpha2_text::font_family(&std::fs::read(font()).expect("font"), 0)
        .expect("the fixture names its family");
    let matched = directory.join("matched.png");
    let result = host
        .handle(
            still_request(
                &named(&fixture.to_uppercase()),
                &[(40_000, &matched)],
                &json!({}),
            ),
            &mut |_| Ok(()),
        )
        .expect("a still");
    assert_eq!(result["unmatchedFontFamilies"], json!([]));
}

#[test]
fn a_still_of_a_damaged_picture_names_the_picture() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let scratch = scratch_directory("damaged-still");
    let mut bytes = std::fs::read(corpus("cross_topology_parity.png")).expect("fixture");
    let samples = bytes
        .windows(4)
        .position(|kind| kind == b"IDAT")
        .expect("IDAT")
        + 4;
    let end = bytes.len() - 16;
    bytes[samples..end].fill(0xff);
    let damaged = scratch.join("damaged.png");
    std::fs::write(&damaged, bytes).expect("write");
    for _ in 0..30 {
        let request = still_request(
            &titled_project(),
            &[(150_000, &scratch.join("out.png"))],
            &json!({"assets": {"video": corpus("h264-bt709-copy.mp4"), "still": damaged}}),
        );
        let error = host
            .handle(request, &mut |_| Ok(()))
            .expect_err("the picture cannot be decoded");
        assert!(
            error.message.starts_with("decoding source still "),
            "{error:?}"
        );
    }
}

#[cfg(feature = "extensions")]
fn ringed_sticker(directory: &Path) -> PathBuf {
    let mut sticker: Value =
        serde_json::from_slice(&std::fs::read(corpus("extensions/moving.json")).expect("Lottie"))
            .expect("Lottie");
    let still = |value: Value| json!({"a": 0, "k": value});
    let rings = sticker["layers"][0]["shapes"][0]["it"]
        .as_array_mut()
        .expect("shapes");
    for (at, side) in [7, 14, 22].into_iter().enumerate() {
        rings.insert(
            2 + 2 * at,
            json!({"ty": "el", "d": 1, "s": still(json!([side, side])), "p": still(json!([0, 0]))}),
        );
        rings.insert(
            3 + 2 * at,
            json!({"ty": "st", "c": still(json!([1, 1, 0.2, 1])), "o": still(json!(100)),
                   "w": still(json!(1.5)), "lc": 1, "lj": 1}),
        );
    }
    let path = directory.join("sticker.json");
    std::fs::write(&path, sticker.to_string()).expect("write");
    path
}

#[test]
#[cfg(feature = "extensions")]
fn a_small_raster_looks_like_the_full_one() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("sticker-rasters");
    let assets = json!({"sticker": ringed_sticker(&directory)});
    for renderer in [
        crate::config::RendererPolicy::Gpu,
        crate::config::RendererPolicy::Cpu,
    ] {
        let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
        for scale in [160.0 / 1080.0, 0.23, 0.33, 0.47] {
            let mut still = |name: &str, scales: &[f64]| {
                let output = directory.join(format!("{renderer:?}-{scale}-{name}.png"));
                let project = serde_json::to_value(super::providers::sticker_project(scales))
                    .expect("project");
                host.handle(
                    still_request(
                        &project,
                        &[(96_000, &output)],
                        &json!({"assets": assets, "fonts": []}),
                    ),
                    &mut |_| Ok(()),
                )
                .expect("still");
                read_png(&output).1
            };
            let small = still("small", &[scale]);
            let full = still("full", &[scale, 1.0]);
            let light = |code: u8| {
                let code = f64::from(code) / 255.0;
                ((code + 0.055) / 1.055).powf(2.4).max(code / 12.92)
            };
            let worst = small
                .iter()
                .zip(&full)
                .map(|(small, full)| (light(*small) - light(*full)).abs())
                .fold(0.0, f64::max);
            assert!(
                full.iter().any(|value| *value > 200),
                "the sticker is drawn"
            );
            assert!(worst <= 0.22, "{renderer:?} at {scale}: {worst}");
        }
    }
}

#[cfg(feature = "extensions")]
#[test]
fn a_still_says_what_its_sources_could_not_draw() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("still-provider-notes");
    let svg = directory.join("badge.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="64"><image href="art/badge.png" x="0" y="0" width="96" height="64"/></svg>"#,
    )
    .expect("svg");
    let project = json!({
        "schema_version": 1, "id": "badge", "name": "Badge",
        "settings": {"width": 96, "height": 64, "frame_rate": {"num": 10, "den": 1}, "sample_rate": 48_000},
        "sources": [{"id": "badge", "locator": "asset://badge", "kind": "image", "provider": {"format": "svg"}}],
        "timeline": {"tracks": [{"id": "v1", "name": "V1", "kind": "video", "clips": [
            {"id": "a", "source_id": "badge",
             "timeline_range": {"start": 0, "end": 120_000},
             "source_range": {"start": 0, "end": 120_000}}
        ]}]}
    });
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    for (name, resources, expected) in [
        (
            "without.png",
            json!({}),
            json!([{"source": "badge", "kind": "missing_image", "href": "art/badge.png"}]),
        ),
        (
            "with.png",
            json!({"badge": {"art/badge.png": corpus("parity-image.png")}}),
            json!([]),
        ),
    ] {
        let output = directory.join(name);
        let result = host
            .handle(
                still_request(
                    &project,
                    &[(0, &output)],
                    &json!({"assets": {"badge": &svg}, "resources": resources}),
                ),
                &mut |_| Ok(()),
            )
            .expect("still");
        assert_eq!(result["providerDiagnostics"], expected, "{name}: {result}");
        assert_eq!(result["providerDiagnosticsOmitted"], json!(0), "{name}");
    }
    std::fs::remove_dir_all(&directory).ok();
}
