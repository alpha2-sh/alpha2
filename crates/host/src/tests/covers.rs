use super::*;

const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

fn over_blue(size: (u32, u32), overlay: &str) -> Value {
    let clip = |id: &str| {
        json!([{"id": id, "source_id": id,
                "timeline_range": {"start": 0, "end": 12_000},
                "source_range": {"start": 0, "end": 12_000}}])
    };
    let [red, green, blue] = BLUE;
    json!({
        "schema_version": 1, "id": "covers", "name": "Covers",
        "settings": {"width": size.0, "height": size.1,
                     "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": [
            {"id": "under", "kind": "generated", "generator": {"type": "fill", "paint": {
                "type": "solid", "color": {"red": red, "green": green, "blue": blue, "alpha": 1.0}}}},
            {"id": "overlay", "locator": format!("asset://{overlay}"), "kind": "image"}
        ],
        "timeline": {"tracks": [
            {"id": "v1", "name": "V1", "kind": "video", "clips": clip("under")},
            {"id": "v2", "name": "V2", "kind": "video", "clips": clip("overlay")}
        ]}
    })
}

const SIZE: (u32, u32) = (64, 48);

fn png_of(
    (color, depth): (png::ColorType, png::BitDepth),
    setup: impl FnOnce(&mut png::Encoder<'_, &mut Vec<u8>>),
    pixel: impl Fn(bool) -> Vec<u8>,
) -> Vec<u8> {
    let (width, height) = SIZE;
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    setup(&mut encoder);
    let rows = (0..width * height)
        .flat_map(|index| pixel(index % width < width / 2))
        .collect::<Vec<_>>();
    let mut writer = encoder.write_header().expect("header");
    writer.write_image_data(&rows).expect("rows");
    writer.finish().expect("PNG");
    bytes
}

fn lossless_webp(color: image_webp::ColorType, pixel: impl Fn(bool) -> Vec<u8>) -> Vec<u8> {
    let (width, height) = SIZE;
    let rows = (0..width * height)
        .flat_map(|index| pixel(index % width < width / 2))
        .collect::<Vec<_>>();
    let mut bytes = Vec::new();
    image_webp::WebPEncoder::new(&mut bytes)
        .encode(&rows, width, height, color)
        .expect("WebP");
    bytes
}

fn clear_on_the_left() -> Vec<(&'static str, Vec<u8>)> {
    use png::{BitDepth, ColorType};
    let none = |_: &mut png::Encoder<'_, &mut Vec<u8>>| {};
    vec![
        (
            "rgba8.png",
            png_of((ColorType::Rgba, BitDepth::Eight), none, |clear| {
                vec![255, 0, 0, if clear { 0 } else { 255 }]
            }),
        ),
        (
            "rgba16.png",
            png_of((ColorType::Rgba, BitDepth::Sixteen), none, |clear| {
                let alpha = if clear { 0 } else { 255 };
                vec![255, 255, 0, 0, 0, 0, alpha, alpha]
            }),
        ),
        (
            "gray-alpha.png",
            png_of(
                (ColorType::GrayscaleAlpha, BitDepth::Eight),
                none,
                |clear| vec![200, if clear { 0 } else { 255 }],
            ),
        ),
        (
            "palette-trns.png",
            png_of(
                (ColorType::Indexed, BitDepth::Eight),
                |encoder| {
                    encoder.set_palette(vec![0, 0, 0, 255, 0, 0]);
                    encoder.set_trns(vec![0, 255]);
                },
                |clear| vec![u8::from(!clear)],
            ),
        ),
        (
            "gray-trns.png",
            png_of(
                (ColorType::Grayscale, BitDepth::Eight),
                |encoder| encoder.set_trns(vec![0, 7]),
                |clear| vec![if clear { 7 } else { 200 }],
            ),
        ),
        (
            "lossless.webp",
            lossless_webp(image_webp::ColorType::Rgba8, |clear| {
                vec![255, 0, 0, if clear { 0 } else { 255 }]
            }),
        ),
    ]
}

struct LeftEdge {
    still_rgb: [u8; 3],
    served_rgb: [u8; 3],
    exported_cb: u8,
}

fn drawn(directory: &Path, overlay: &Path, size: (u32, u32)) -> LeftEdge {
    let host = || {
        create_host_with(
            VideoDecodePolicy::Software,
            crate::config::RendererPolicy::Cpu,
        )
        .expect("host")
    };
    let project = over_blue(size, "overlay");
    let request = |fields: Value| {
        let mut request = json!({
            "protocolVersion": 2, "requestId": "covers",
            "project": project, "assets": {"overlay": overlay}
        });
        for (key, value) in fields.as_object().expect("fields") {
            request[key] = value.clone();
        }
        request
    };
    let left_edge = |path: &Path| {
        let ((width, height), pixels) = super::stills::read_png(path);
        assert_eq!((width, height), size);
        let at = (height / 2 * width) as usize * 4;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    };
    let png = directory.join("still.png");
    let still = request(json!({"operation": "still", "overwrite": true,
                               "stills": [{"time": 4_000, "output": png}]}));
    host()
        .handle(
            parse_request(&still.to_string()).expect("a still request"),
            &mut |_| Ok(()),
        )
        .expect("a still");
    let still_rgb = left_edge(&png);

    let served = request(json!({"operation": "still", "stills": [{"time": 4_000}]}));
    let (result, output) = serve_input(
        &mut Serving::started(host()),
        served.to_string().as_bytes(),
        &|_| None,
    );
    result.expect("serve");
    let (answer, attachments) = crate::serve_io::messages_of(&output)
        .into_iter()
        .find(|(header, _)| header["requestId"] == "covers")
        .expect("an answer");
    assert_eq!(answer["ok"], true, "{answer}");
    std::fs::write(&png, &attachments[0].bytes).expect("write");
    let served_rgb = left_edge(&png);

    let movie = directory.join("export.mp4");
    let export = request(json!({
        "operation": "export", "startTicks": 0, "endTicks": 12_000,
        "frameRate": {"num": 30, "den": 1}, "includeAudio": false,
        "videoCodec": "mpeg4-part2", "overwrite": true, "output": movie
    }));
    host()
        .handle(
            parse_request(&export.to_string()).expect("an export request"),
            &mut |_| Ok(()),
        )
        .expect("an export");
    let blue_difference = &decoded_planes(&movie)[0][1];
    LeftEdge {
        still_rgb,
        served_rgb,
        exported_cb: blue_difference[(size.1 / 4 * (size.0 / 2)) as usize],
    }
}

#[test]
fn a_transparent_still_of_the_canvas_shape_shows_what_lies_under_it() {
    let directory = scratch_directory("transparent-stills");
    for (name, bytes) in clear_on_the_left() {
        let overlay = directory.join(name);
        std::fs::write(&overlay, bytes).expect("write");
        let drawn = drawn(&directory, &overlay, SIZE);
        assert_eq!(drawn.still_rgb, [0, 0, 255], "{name}");
        assert_eq!(drawn.served_rgb, [0, 0, 255], "{name}");
        assert!(drawn.exported_cb > 230, "{name}: Cb {}", drawn.exported_cb);
    }
}

#[test]
fn a_lossy_webp_with_alpha_shows_what_lies_under_it() {
    const BLUE_OF_THE_PICTURE_ALONE: u8 = 63;

    let directory = scratch_directory("lossy-webp-over-fill");
    let overlay = corpus("webp-lossy-alpha-37x20.webp");
    let drawn = drawn(&directory, &overlay, (74, 40));
    assert!(
        drawn.still_rgb[2] > BLUE_OF_THE_PICTURE_ALONE,
        "{:?}",
        drawn.still_rgb
    );
    assert_eq!(drawn.served_rgb, drawn.still_rgb);
    assert!(drawn.exported_cb > 116, "Cb {}", drawn.exported_cb);
}

#[test]
fn an_opaque_still_of_the_canvas_shape_hides_what_lies_under_it() {
    let directory = scratch_directory("opaque-stills");
    let rgb = directory.join("rgb.png");
    std::fs::write(
        &rgb,
        png_of(
            (png::ColorType::Rgb, png::BitDepth::Eight),
            |_| {},
            |_| vec![255, 0, 0],
        ),
    )
    .expect("write");
    let without_alpha_hint = directory.join("without-alpha-hint.webp");
    std::fs::write(
        &without_alpha_hint,
        lossless_webp(image_webp::ColorType::Rgb8, |_| vec![255, 0, 0]),
    )
    .expect("write");
    for (overlay, hides) in [
        (rgb, true),
        (corpus("exif-orientation-1.jpg"), true),
        (without_alpha_hint, false),
    ] {
        let mut project = over_blue(SIZE, "overlay");
        project["sources"][0] = json!({"id": "under", "locator": "asset://under", "kind": "video"});
        let resolved = resolve(
            &project,
            &[
                ("under", corpus("h264-bt709-copy.mp4")),
                ("overlay", overlay.clone()),
            ],
            &[],
            alpha2_assets::MediaPurpose::ExportOriginal,
        );
        let mut snapshot = alpha2_engine::EngineProject::new(
            Project::from_json(&project.to_string()).expect("project"),
        )
        .expect("snapshot");
        snapshot.set_opaque_sources(resolved.opaque_sources);
        let needs = snapshot.frame_needs(MediaTime::ZERO).expect("needs");
        let needed = needs
            .iter()
            .map(|need| need.source_id.as_str())
            .collect::<Vec<_>>();
        let expected: &[&str] = if hides {
            &["overlay"]
        } else {
            &["under", "overlay"]
        };
        assert_eq!(needed, expected, "{}", overlay.display());
    }
}

fn with_density(jpeg: &[u8], across: u16, down: u16) -> Vec<u8> {
    let mut segment = b"\xff\xe0\0\x10JFIF\0\x01\x01\0".to_vec();
    segment.extend_from_slice(&across.to_be_bytes());
    segment.extend_from_slice(&down.to_be_bytes());
    segment.extend_from_slice(&[0, 0]);
    let mut bytes = jpeg[..2].to_vec();
    bytes.extend_from_slice(&segment);
    bytes.extend_from_slice(&jpeg[2..]);
    bytes
}

#[test]
fn a_still_is_drawn_in_its_stored_shape_whatever_its_print_resolution() {
    let directory = scratch_directory("still-densities");
    let png = |density: Option<(u32, u32)>| {
        png_of(
            (png::ColorType::Rgb, png::BitDepth::Eight),
            |encoder| {
                encoder.set_pixel_dims(density.map(|(xppu, yppu)| png::PixelDimensions {
                    xppu,
                    yppu,
                    unit: png::Unit::Unspecified,
                }));
            },
            |left| vec![if left { 200 } else { 40 }, 90, 30],
        )
    };
    let jpeg = std::fs::read(corpus("exif-orientation-1.jpg")).expect("JPEG");
    let host = || {
        create_host_with(
            VideoDecodePolicy::Software,
            crate::config::RendererPolicy::Cpu,
        )
        .expect("host")
    };
    let pixels = |name: &str, bytes: &[u8]| {
        let overlay = directory.join(name);
        std::fs::write(&overlay, bytes).expect("write");
        let output = directory.join(format!("{name}.still.png"));
        let request = json!({
            "protocolVersion": 2, "requestId": "density", "operation": "still",
            "project": over_blue(SIZE, "overlay"), "assets": {"overlay": overlay},
            "stills": [{"time": 0, "output": output}]
        });
        host()
            .handle(
                parse_request(&request.to_string()).expect("a still request"),
                &mut |_| Ok(()),
            )
            .expect("a still");
        super::stills::read_png(&output).1
    };
    let plain = pixels("plain.png", &png(None));
    for (across, down) in [(2, 1), (1, 2)] {
        let dense = pixels("dense.png", &png(Some((across, down))));
        assert!(dense == plain, "a PNG of {across}:{down}");
        std::fs::remove_file(directory.join("dense.png.still.png")).expect("remove");
    }
    let plain = pixels("plain.jpg", &jpeg);
    for (across, down) in [(2, 1), (1, 2)] {
        let dense = pixels("dense.jpg", &with_density(&jpeg, across, down));
        assert!(dense == plain, "a JPEG of {across}:{down}");
        std::fs::remove_file(directory.join("dense.jpg.still.png")).expect("remove");
    }
}

const FRAME: i64 = 4_000;

#[derive(Clone, Copy)]
struct Shown {
    from: i64,
    frames: i64,
    time_map: &'static str,
}

const fn forward(from: i64, frames: i64) -> Shown {
    Shown {
        from,
        frames,
        time_map: "forward",
    }
}

fn video_stack((width, height): (u32, u32), frames: i64, layers: &[(&str, Shown)]) -> Value {
    let track = |index: usize, id: &str, shown: Shown| {
        json!({"id": format!("t{index}"), "name": id, "kind": "video", "clips": [{
            "id": format!("c{index}"), "source_id": id,
            "timeline_range": {"start": 0, "end": shown.frames * FRAME},
            "source_range": {"start": shown.from * FRAME,
                             "end": (shown.from + shown.frames) * FRAME},
            "time_map": {"type": shown.time_map}
        }]})
    };
    let [red, green, blue] = BLUE;
    let mut sources = vec![
        json!({"id": "blue", "kind": "generated", "generator": {"type": "fill", "paint": {
        "type": "solid", "color": {"red": red, "green": green, "blue": blue, "alpha": 1.0}}}}),
    ];
    let mut tracks = vec![track(0, "blue", forward(0, frames))];
    for (index, (id, shown)) in layers.iter().enumerate() {
        sources.push(json!({"id": id, "locator": format!("asset://{id}"), "kind": "video"}));
        tracks.push(track(index + 1, id, *shown));
    }
    json!({
        "schema_version": 1, "id": "covers", "name": "Covers",
        "settings": {"width": width, "height": height,
                     "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": sources,
        "timeline": {"tracks": tracks}
    })
}

const READ_BACK: (&str, &str) = ("mpeg4-part2", "auto");

struct Files {
    directory: alpha2_test_support::ScratchDir,
    assets: Vec<(&'static str, PathBuf)>,
    video: (&'static str, &'static str),
}

impl Files {
    fn of(name: &str, sources: &[(&'static str, &str)]) -> Self {
        Self {
            directory: scratch_directory(name),
            assets: sources
                .iter()
                .map(|(id, fixture)| (*id, corpus(fixture)))
                .collect(),
            video: READ_BACK,
        }
    }

    fn named(&self) -> Value {
        self.assets
            .iter()
            .map(|(id, path)| ((*id).to_owned(), json!(path)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    fn doubted_by(&self, host: Host) -> Host {
        for (_, path) in &self.assets {
            host.refuted_covers.note(&path.clone().into());
        }
        host
    }

    fn export(
        &self,
        host: &mut Host,
        project: &Value,
        range: std::ops::Range<i64>,
    ) -> (Value, Vec<u8>) {
        let movie = self.directory.join("out.mp4");
        let request = json!({
            "protocolVersion": 2, "requestId": "covers", "operation": "export",
            "project": project, "assets": self.named(),
            "startTicks": range.start * FRAME, "endTicks": range.end * FRAME,
            "frameRate": {"num": 30, "den": 1}, "includeAudio": false,
            "videoCodec": self.video.0, "inputPolicy": self.video.1, "overwrite": true,
            "output": movie
        });
        let result = host
            .handle(
                parse_request(&request.to_string()).expect("an export request"),
                &mut |_| Ok(()),
            )
            .expect("an export");
        (result, std::fs::read(movie).expect("the export"))
    }

    fn blue_edges(&self, (width, height): (u32, u32)) -> Vec<usize> {
        let middle = (width / 2 * (height / 4)) as usize;
        decoded_planes(&self.directory.join("out.mp4"))
            .iter()
            .enumerate()
            .filter(|(_, planes)| planes[1][middle] > 220)
            .map(|(index, _)| index)
            .collect()
    }
}

fn cpu_host() -> Host {
    create_host_with(
        VideoDecodePolicy::Software,
        crate::config::RendererPolicy::Cpu,
    )
    .expect("host")
}

const SHRINKS_AT: i64 = 30;
const SHRINKING: &str = "vp9-res-change.webm";
const WIDE: (u32, u32) = (192, 128);

fn assert_shrinking_covers_export(
    name: &str,
    video: (&'static str, &'static str),
    host: impl Fn() -> Host,
) {
    let whole = |shown: Shown| 0..shown.frames;
    let backward = Shown {
        time_map: "reverse",
        ..forward(20, 20)
    };
    let cases = [
        ("middle", forward(0, 44), whole(forward(0, 44)), 30..44),
        ("frame 1", forward(SHRINKS_AT - 1, 10), 0..10, 1..10),
        ("the last frame", forward(20, 11), 0..11, 10..11),
        ("reverse", backward, 0..20, 0..10),
        ("a range", forward(0, 44), 25..40, 5..15),
    ];
    for (case, shown, range, blue) in cases {
        let mut files = Files::of(&format!("{name}-{case}"), &[("top", SHRINKING)]);
        files.video = video;
        let project = video_stack(WIDE, shown.frames, &[("top", shown)]);
        let (_, drawn) = files.export(&mut host(), &project, range.clone());
        assert_eq!(
            files.blue_edges(WIDE),
            blue.collect::<Vec<_>>(),
            "{name}, {case}"
        );
        let (_, doubted) = files.export(&mut files.doubted_by(host()), &project, range);
        assert!(drawn == doubted, "{name}, {case}: the exports differ");
    }

    let mut files = Files::of(
        &format!("{name}-two"),
        &[("low", SHRINKING), ("high", SHRINKING)],
    );
    files.video = video;
    let layers = [("low", forward(10, 30)), ("high", forward(20, 24))];
    let project = video_stack(WIDE, 30, &layers);
    let (_, drawn) = files.export(&mut host(), &project, 0..30);
    assert_eq!(
        files.blue_edges(WIDE),
        (20..30).collect::<Vec<_>>(),
        "{name}, two covers"
    );
    let (_, doubted) = files.export(&mut files.doubted_by(host()), &project, 0..30);
    assert!(drawn == doubted, "{name}, two covers: the exports differ");
}

#[test]
fn what_a_shrinking_picture_uncovers_is_drawn_by_the_cpu() {
    assert_shrinking_covers_export("cpu", READ_BACK, cpu_host);
}

#[test]
fn what_a_shrinking_picture_uncovers_is_drawn_by_the_gpu() {
    let _gpu = gpu_test_lock();
    assert_shrinking_covers_export("gpu", READ_BACK, || {
        create_gpu_test_host(VideoDecodePolicy::Software).expect("host")
    });
}

#[test]
fn what_a_shrinking_picture_uncovers_is_drawn_with_hardware_decode() {
    let _gpu = gpu_test_lock();
    assert_shrinking_covers_export("hardware", READ_BACK, || {
        create_gpu_test_host(VideoDecodePolicy::Auto).expect("host")
    });
}

#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwencode"
))]
#[test]
fn what_a_shrinking_picture_uncovers_is_drawn_into_a_gpu_encoder() {
    let _gpu = gpu_test_lock();
    if gpu_output_host(VideoDecodePolicy::Auto).is_none() {
        return;
    }
    assert_shrinking_covers_export("resident", ("h264", "gpu-required"), || {
        create_host(VideoDecodePolicy::Auto).expect("host")
    });
}

#[test]
#[ignore = "run by what_a_shrinking_picture_uncovers_is_drawn_under_every_switch"]
fn shrinking_covers_under_the_switches_of_the_parent() {
    if crate::config::configured_pipeline_enabled() {
        assert_shrinking_covers_export("switched", READ_BACK, cpu_host);
    } else {
        assert_shrinking_covers_export("synchronous", READ_BACK, || {
            create_gpu_test_host(VideoDecodePolicy::Software).expect("host")
        });
    }
    println!("checked");
}

#[test]
#[ignore = "run by what_is_uncovered_past_the_surface_budget_is_decoded_in_software"]
fn uncovered_video_under_the_surface_budget_of_the_parent() {
    let canvas = (256, 144);
    let files = Files::of(
        "surface-budget",
        &[
            ("under", "h264-bt709-copy.mp4"),
            ("top", "h264-bt709-res-change.ts"),
        ],
    );
    let layers = [("under", forward(0, 20)), ("top", forward(49, 20))];
    let project = video_stack(canvas, 20, &layers);
    let host = || create_gpu_test_host(VideoDecodePolicy::Auto).expect("host");
    let (result, drawn) = files.export(&mut host(), &project, 0..20);
    let (_, doubted) = files.export(&mut files.doubted_by(host()), &project, 0..20);
    assert!(drawn == doubted, "the exports differ");
    let performance = &result["performance"];
    if performance["hardwareDecodedFrames"].as_u64() > Some(0) {
        assert_eq!(
            performance["hardwareFallbackReasons"],
            json!({"surfaceBudget": 1})
        );
        assert!(
            performance["softwareDecodedFrames"].as_u64() > Some(0),
            "{performance}"
        );
    }
    println!("checked: {performance}");
}

fn run_child(test: &str, (name, value): (&str, &str)) {
    let child = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .env(name, value)
        .args([
            "--exact",
            &format!("tests::covers::{test}"),
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .expect("child");
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("checked"),
        "{name}={value}: {}\n{stdout}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn what_is_uncovered_past_the_surface_budget_is_decoded_in_software() {
    let _gpu = gpu_test_lock();
    run_child(
        "uncovered_video_under_the_surface_budget_of_the_parent",
        ("ALPHA2_DECODE_SURFACES", "1"),
    );
}

#[test]
fn what_a_shrinking_picture_uncovers_is_drawn_under_every_switch() {
    let _gpu = gpu_test_lock();
    for switch in [
        ("ALPHA2_DECODE_CONCURRENCY", "1"),
        ("ALPHA2_DECODE_CONCURRENCY", "4"),
        ("ALPHA2_EXPORT_PIPELINE", "off"),
    ] {
        run_child("shrinking_covers_under_the_switches_of_the_parent", switch);
    }
}

#[test]
fn a_video_under_a_turning_picture_is_drawn_beside_it() {
    let canvas = (320, 180);
    let files = Files::of(
        "turning",
        &[("under", "vp9-128.webm"), ("top", "vp8-turned.webm")],
    );
    let shown = forward(0, 29);
    let project = video_stack(canvas, 29, &[("under", shown), ("top", shown)]);
    let (_, drawn) = files.export(&mut cpu_host(), &project, 0..29);
    let (_, doubted) = files.export(&mut files.doubted_by(cpu_host()), &project, 0..29);
    assert!(drawn == doubted, "the exports differ");

    let over_fill = video_stack(canvas, 29, &[("top", shown)]);
    files.export(&mut cpu_host(), &over_fill, 0..29);
    assert_eq!(files.blue_edges(canvas), (15..29).collect::<Vec<_>>());
}

#[test]
fn a_still_past_the_change_shows_what_lies_beside_the_picture() {
    let files = Files::of("shrinking-stills", &[("top", SHRINKING)]);
    let project = video_stack(WIDE, 44, &[("top", forward(0, 44))]);
    let stills = |mut host: Host| {
        let times = [SHRINKS_AT + 5, 3, SHRINKS_AT];
        let outputs = times.map(|frame| files.directory.join(format!("{frame}.png")));
        let request = json!({
            "protocolVersion": 2, "requestId": "stills", "operation": "still",
            "project": project, "assets": files.named(), "overwrite": true,
            "stills": times.iter().zip(&outputs)
                .map(|(frame, output)| json!({"time": frame * FRAME, "output": output}))
                .collect::<Vec<_>>()
        });
        host.handle(
            parse_request(&request.to_string()).expect("a still request"),
            &mut |_| Ok(()),
        )
        .expect("stills");
        outputs.map(|output| super::stills::read_png(&output).1)
    };
    let drawn = stills(cpu_host());
    assert_eq!(drawn[0][..4], [0, 0, 255, 255]);
    assert_ne!(drawn[1][..4], [0, 0, 255, 255]);
    assert_eq!(drawn[2][..4], [0, 0, 255, 255]);
    assert!(
        drawn == stills(files.doubted_by(cpu_host())),
        "the stills differ"
    );
}

#[test]
fn a_cover_that_keeps_its_size_is_decoded_alone() {
    let files = Files::of(
        "kept-cover",
        &[("under", SHRINKING), ("top", "vp9-128.webm")],
    );
    let shown = forward(0, 29);
    let project = video_stack(WIDE, 29, &[("under", shown), ("top", shown)]);
    let (result, _) = files.export(&mut cpu_host(), &project, 0..29);
    assert_eq!(result["performance"]["softwareDecodedFrames"], json!(29));
}

#[test]
fn a_host_remembers_the_file_whose_picture_did_not_fill_the_canvas() {
    let files = Files::of(
        "remembered",
        &[("top", SHRINKING), ("kept", "vp9-128.webm")],
    );
    let shown = forward(20, 9);
    let mut host = cpu_host();
    let known = |host: &Host| {
        ["top", "kept"].map(|id| {
            let (_, path) = files.assets.iter().find(|(name, _)| *name == id).expect(id);
            host.refuted_covers.contains(&path.clone().into())
        })
    };
    let unchanged = video_stack(WIDE, 9, &[("kept", shown), ("top", shown)]);
    files.export(&mut host, &unchanged, 0..9);
    assert_eq!(known(&host), [false, false]);

    let shown = forward(20, 24);
    let shrinks = video_stack(WIDE, 24, &[("top", shown)]);
    let (first, drawn) = files.export(&mut host, &shrinks, 0..24);
    assert_eq!(known(&host), [true, false]);
    let (second, again) = files.export(&mut host, &shrinks, 0..24);
    assert!(drawn == again, "the exports differ");
    let decoded = |result: &Value| {
        result["performance"]["softwareDecodedFrames"]
            .as_u64()
            .expect("a count")
    };
    assert!(decoded(&second) < decoded(&first), "{second}");
}
