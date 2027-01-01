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
