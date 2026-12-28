use super::*;

/// A PNG that declares a `width` by `height` RGBA8 image but holds an empty zlib stream.
#[cfg(any(feature = "image-sequence", feature = "lottie", feature = "svg"))]
fn declared_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        png.extend_from_slice(&body);
        png.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &header);
    chunk(b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    chunk(b"IEND", &[]);
    png
}

#[cfg(feature = "image-sequence")]
#[test]
fn a_png_is_sized_from_its_header_before_it_is_decoded() {
    // 1.6 GB of RGBA declared in a hundred bytes.
    let large: Arc<[u8]> = declared_png(20_000, 20_000).into();
    let files = Files {
        files: [
            ("large.png".to_owned(), Arc::clone(&large)),
            ("small.png".to_owned(), bytes("sequence_0007.png")),
        ]
        .into(),
        fonts: Vec::new(),
    };
    let registry = Registry::with_defaults();
    let first = registry.open(
        &sequence(&[Some("large.png")], MissingFrames::Reject),
        None,
        Arc::new(files.clone()),
    );
    assert!(
        matches!(first, Err(ExtensionError::Budget(_))),
        "{:?}",
        first.err()
    );
    let mut later = registry
        .open(
            &sequence(
                &[Some("small.png"), Some("large.png")],
                MissingFrames::Reject,
            ),
            None,
            Arc::new(files.clone()),
        )
        .expect("the first frame opens");
    let frame = later.render(MediaTime::from_ticks(i64::MAX), (0, 0));
    assert!(
        matches!(frame, Err(ExtensionError::Budget(_))),
        "{:?}",
        frame.err()
    );
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_image_asset_larger_than_a_canvas_is_reported_not_decoded() {
    use base64::Engine as _;
    // Allocating 16384 * (2^31 - 1) * 4 bytes aborts the process, so the header must refuse it.
    let png = declared_png(16_384, 0x7fff_ffff);
    let mut json: serde_json::Value =
        serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
    json["assets"] = serde_json::json!([{
        "id": "large",
        "w": 16,
        "h": 16,
        "e": 1,
        "u": "",
        "p": format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        ),
    }]);
    let file: Arc<[u8]> = serde_json::to_vec(&json).expect("json").into();
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::new(NoResources),
        )
        .expect("open");
    assert!(
        source
            .report()
            .diagnostics
            .contains(&Diagnostic::MissingImage {
                href: "an embedded image".into()
            }),
        "{:?}",
        source.report().diagnostics
    );
    source.render(ms(0), (64, 48)).expect("frame");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_image_larger_than_a_canvas_is_reported_and_left_out() {
    use base64::Engine as _;
    let png = declared_png(20_000, 20_000);
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><image width="16" height="16" href="data:image/png;base64,{}"/><image width="16" height="16" href="large.png"/></svg>"#,
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    let files = Files {
        files: [("large.png".to_owned(), Arc::from(png))].into(),
        fonts: Vec::new(),
    };
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Svg,
            Some(svg.into_bytes().into()),
            Arc::new(files.clone()),
        )
        .expect("open");
    assert_eq!(
        source.report().diagnostics,
        vec![
            Diagnostic::MissingImage {
                href: "data:image/png".into()
            },
            Diagnostic::MissingImage {
                href: "large.png".into()
            },
        ]
    );
    let frame = source.render(ms(0), (16, 16)).expect("frame");
    assert!(
        frame
            .pixels
            .rgba8()
            .expect("rgba8")
            .iter()
            .all(|byte| *byte == 0)
    );
}

#[cfg(feature = "svg")]
#[test]
fn the_images_an_svg_draws_are_held_to_four_canvases_together() {
    use base64::Engine as _;
    // resvg decodes every drawn image on every render, so draws count too.
    let canvas = declared_png(7_680, 4_320);
    let href = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&canvas)
    );
    let image = |id: usize| format!(r#"<image id="i{id}" width="16" height="16" href="{href}"/>"#);
    let svg = |body: String| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="16" height="16">{body}</svg>"#
        )
    };
    let files = Files {
        files: [("canvas.png".to_owned(), Arc::from(canvas.clone()))].into(),
        fonts: Vec::new(),
    };
    let open = |document: String| {
        Registry::with_defaults().open(
            &ProviderSource::Svg,
            Some(document.into_bytes().into()),
            Arc::new(files.clone()),
        )
    };
    let four = svg((0..3).map(image).collect::<String>()
        + r#"<image width="16" height="16" href="canvas.png"/>"#);
    open(four.clone())
        .expect("four canvases open")
        .render(ms(0), (16, 16))
        .expect("four canvases draw");
    for (what, document) in [
        ("a fifth image", svg((0..5).map(image).collect())),
        (
            "a fifth registered image",
            svg((0..4).map(image).collect::<String>()
                + r#"<image width="16" height="16" href="canvas.png"/>"#),
        ),
        (
            "one image drawn five times",
            svg(format!(
                "<defs>{}</defs>{}",
                image(0),
                r##"<use xlink:href="#i0"/>"##.repeat(5)
            )),
        ),
        (
            "images in a pattern five paths fill",
            svg(format!(
                r#"<defs><pattern id="p" width="16" height="16" patternUnits="userSpaceOnUse">{}</pattern></defs>{}"#,
                image(0),
                r#"<rect width="16" height="16" fill="url(#p)"/>"#.repeat(5)
            )),
        ),
    ] {
        let opened = open(document);
        assert!(
            matches!(&opened, Err(ExtensionError::Budget(message)) if message.contains("images decode to")),
            "{what}: {:?}",
            opened.err()
        );
    }
    let probed = Registry::with_defaults()
        .probe(svg((0..5).map(image).collect()).as_bytes())
        .expect("claimed");
    assert!(
        matches!(probed, Err(ExtensionError::Budget(_))),
        "{:?}",
        probed.err()
    );
}

/// A PNG that declares a `width` by `height` RGBA8 image and carries `padding` bytes of text.
#[cfg(feature = "svg")]
fn padded_png(width: u32, height: u32, padding: usize) -> Vec<u8> {
    let mut png = declared_png(width, height);
    let end = png.len() - 12;
    let mut body = b"tEXtpad\0".to_vec();
    body.resize(8 + padding, b'x');
    let mut chunk = u32::try_from(body.len() - 4)
        .expect("small")
        .to_be_bytes()
        .to_vec();
    chunk.extend_from_slice(&body);
    chunk.extend_from_slice(&crc32(&body).to_be_bytes());
    png.splice(end..end, chunk);
    png
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_image_is_charged_for_each_copy_usvg_makes() {
    use base64::Engine as _;
    // 1 MiB of PNG that declares 4x4 pixels, so only its bytes add up.
    let png = padded_png(4, 4, 1 << 20);
    let svg = |copies: usize| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><defs><image id="i" width="4" height="4" href="data:image/png;base64,{}"/></defs>{}</svg>"#,
            base64::engine::general_purpose::STANDARD.encode(&png),
            r##"<use href="#i"/>"##.repeat(copies)
        )
    };
    let open = |document: String| {
        Registry::with_defaults().open(
            &ProviderSource::Svg,
            Some(document.into_bytes().into()),
            Arc::new(NoResources),
        )
    };
    let source = open(svg(10)).expect("ten copies open");
    assert!(
        source.resident_bytes() > 10 << 20,
        "the copies are held: {}",
        source.resident_bytes()
    );
    let refused = open(svg(300));
    assert!(
        matches!(&refused, Err(ExtensionError::Budget(message)) if message.contains("raster images are more than 268435456 bytes")),
        "{:?}",
        refused.err()
    );
    // Decoding 14 GB of `data:` URLs is refused before usvg starts.
    let refused = open(svg(10_000));
    assert!(
        matches!(&refused, Err(ExtensionError::Budget(message)) if message.contains("reading the SVG takes more than")),
        "{:?}",
        refused.err()
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reads_a_registered_image_once_however_often_it_is_drawn() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counting {
        png: Arc<[u8]>,
        asked: AtomicUsize,
    }
    impl ResourceResolver for Counting {
        fn bytes(&self, _: &str) -> Result<Arc<[u8]>, ExtensionError> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            Ok(Arc::clone(&self.png))
        }
    }
    let svg = |side: u32| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">{}</svg>"#,
            format!(r#"<image width="4" height="4" href="logo-{side}.png"/>"#).repeat(10_000)
        )
    };
    let open = |side: u32| {
        let resolver = Arc::new(Counting {
            png: padded_png(side, side, 1 << 20).into(),
            asked: AtomicUsize::new(0),
        });
        let opened = Registry::with_defaults().open(
            &ProviderSource::Svg,
            Some(svg(side).into_bytes().into()),
            Arc::clone(&resolver) as Arc<dyn ResourceResolver>,
        );
        (opened, resolver.asked.load(Ordering::Relaxed))
    };
    let (small, asked) = open(4);
    assert_eq!(asked, 1);
    let held = small.expect("opens").resident_bytes();
    assert!(
        (1 << 20..8 << 20).contains(&held),
        "one copy of the bytes is held, and 10,000 elements: {held}"
    );
    // 10,000 draws of 512 x 512 declare 2.6 billion pixels.
    let (large, asked) = open(512);
    assert_eq!(asked, 1);
    assert!(
        matches!(&large, Err(ExtensionError::Budget(message)) if message.contains("images decode to")),
        "{:?}",
        large.err()
    );
}

#[cfg(feature = "lottie")]
#[test]
fn a_lottie_animation_reads_a_shared_image_asset_once_and_stops_at_the_pixel_budget() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counting {
        png: Arc<[u8]>,
        asked: AtomicUsize,
    }
    impl ResourceResolver for Counting {
        fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
            self.asked.fetch_add(1, Ordering::Relaxed);
            if locator.starts_with("large") {
                return Ok(declared_png(7_680, 4_320).into());
            }
            Ok(Arc::clone(&self.png))
        }
    }
    let animation = |names: &dyn Fn(usize) -> String, count: usize| -> Arc<[u8]> {
        let mut json: serde_json::Value =
            serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
        json["assets"] = (0..count)
            .map(|index| {
                serde_json::json!({"id": format!("a{index}"), "w": 16, "h": 16, "e": 0, "u": "", "p": names(index)})
            })
            .collect();
        serde_json::to_vec(&json).expect("json").into()
    };
    // A real 512 x 512 picture: 1 MiB decoded.
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 512, 512);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&vec![200; 512 * 512 * 4])
            .expect("pixels");
    }
    let open = |file: Arc<[u8]>| {
        let resolver = Arc::new(Counting {
            png: png.clone().into(),
            asked: AtomicUsize::new(0),
        });
        let opened = Registry::with_defaults().open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::clone(&resolver) as Arc<dyn ResourceResolver>,
        );
        (opened, resolver.asked.load(Ordering::Relaxed))
    };
    let (shared, asked) = open(animation(&|_| "photo.png".to_owned(), 1000));
    assert_eq!(asked, 1);
    let held = shared.expect("opens").resident_bytes();
    assert!(held < 2 << 20, "one decoded picture is held: {held}");
    // The fifth distinct canvas passes four canvases; the rest are never read.
    let (refused, asked) = open(animation(&|index| format!("large-{index}.png"), 10));
    assert!(
        matches!(&refused, Err(ExtensionError::Budget(message)) if message.contains("images decode to")),
        "{:?}",
        refused.err()
    );
    assert_eq!(asked, 5);
}

#[cfg(feature = "lottie")]
#[test]
fn the_image_assets_a_lottie_animation_holds_are_held_to_four_canvases_together() {
    use base64::Engine as _;
    let animation = |count: usize| -> Arc<[u8]> {
        let mut json: serde_json::Value =
            serde_json::from_slice(&bytes("moving.json")).expect("moving.json");
        // Distinct pictures: assets of one picture share it and count once.
        json["assets"] = (0..count)
            .map(|index| {
                let canvas = declared_png(7_680, 4_320 - u32::try_from(index).expect("small"));
                serde_json::json!({
                    "id": format!("canvas{index}"), "w": 16, "h": 16, "e": 1, "u": "",
                    "p": format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(&canvas)
                    ),
                })
            })
            .collect();
        serde_json::to_vec(&json).expect("json").into()
    };
    let open = |file: Arc<[u8]>| {
        Registry::with_defaults().open(
            &ProviderSource::Lottie { animation: None },
            Some(file),
            Arc::new(NoResources),
        )
    };
    // These declare a size but hold no picture, so they are reported missing once decoded.
    let mut four = open(animation(4)).expect("four canvases open");
    four.render(ms(0), (64, 48)).expect("frame");
    let five = open(animation(5));
    assert!(
        matches!(&five, Err(ExtensionError::Budget(message)) if message.contains("images decode to")),
        "{:?}",
        five.err()
    );
}

#[cfg(feature = "animated-image")]
#[test]
fn an_animation_is_sized_and_budgeted_from_its_headers_before_anything_is_decoded() {
    let registry = Registry::with_defaults();
    let probe = |file: &[u8]| {
        registry
            .probe(file)
            .expect("claimed")
            .map(|(_, report)| report)
    };
    let mut webp = b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x02\0\0\0\xff\xff\xff\xff\xff\xffANIM\x06\0\0\0\0\0\0\0\0\0".to_vec();
    let size = u32::try_from(webp.len() - 8).expect("small");
    webp[4..8].copy_from_slice(&size.to_le_bytes());
    assert!(matches!(probe(&webp), Err(ExtensionError::Budget(_))));
    assert!(matches!(
        probe(&super::hostile::declared_gif(65_535, 65_535, 2, (1, 1))),
        Err(ExtensionError::Budget(_))
    ));
    // 129 whole frames of a 4096x4096 canvas are more than one pass may decode.
    assert!(matches!(
        probe(&super::hostile::declared_gif(
            4_096,
            4_096,
            129,
            (4_096, 4_096)
        )),
        Err(ExtensionError::Budget(_))
    ));
    assert_eq!(
        probe(&super::hostile::declared_gif(
            4_096,
            4_096,
            128,
            (4_096, 4_096)
        ))
        .expect("exactly 2^31 pixels")
        .timing
        .frame_count(),
        128
    );
    assert!(matches!(
        probe(&super::hostile::declared_gif(
            16,
            16,
            crate::MAX_ANIMATION_FRAMES + 1,
            (1, 1)
        )),
        Err(ExtensionError::Budget(_))
    ));

    // Each frame costs its own pixels, not the canvas.
    let canvas = |width, height| {
        move |frames: usize| -> Arc<[u8]> {
            super::hostile::declared_gif(width, height, frames, (1, 1)).into()
        }
    };
    let report = probe(&canvas(7_680, 4_320)(crate::MAX_ANIMATION_FRAMES)).expect("probe");
    assert_eq!(report.timing.frame_count(), crate::MAX_ANIMATION_FRAMES);
    let animation = canvas(1_920, 1_080);
    alpha2_scaling_support::assert_growth_below_shared(
        "an animation of 1x1 frames",
        crate::MAX_ANIMATION_FRAMES / alpha2_scaling_support::GROWTH,
        4,
        animation,
        |file| {
            probe(file).expect("probe");
            let mut source = registry
                .open(
                    &ProviderSource::AnimatedImage,
                    Some(Arc::clone(file)),
                    Arc::new(NoResources),
                )
                .expect("open");
            for at in [i64::MAX / 2, 0, 1_000] {
                source
                    .render(MediaTime::from_ticks(at), (0, 0))
                    .expect("frame");
            }
            source
        },
    );
}

#[cfg(feature = "animated-image")]
#[test]
fn a_webp_frame_is_the_rectangle_its_header_declares_within_the_canvas() {
    let registry = Registry::with_defaults();
    // animation.webp's second frame: a 28x20 lossless picture at (2, 2).
    let with_frame = |patch: &dyn Fn(&mut [u8])| -> Arc<[u8]> {
        let mut file = bytes("animation.webp").to_vec();
        assert_eq!(&file[110..114], b"ANMF");
        patch(&mut file[118..134]);
        file.into()
    };
    let size = |width: u8, height: u8| {
        move |header: &mut [u8]| {
            header[6] = width - 1;
            header[9] = height - 1;
        }
    };
    for (width, height) in [(29, 20), (27, 20), (28, 21)] {
        let file = with_frame(&size(width, height));
        assert!(registry.probe(&file).expect("claimed").is_ok());
        let opened = registry.open(
            &ProviderSource::AnimatedImage,
            Some(file),
            Arc::new(NoResources),
        );
        assert!(
            matches!(opened, Err(ExtensionError::Malformed(_))),
            "{width}x{height}: {:?}",
            opened.err()
        );
    }
    // At x = 22 the frame ends at 50, past the 48-pixel canvas.
    let outside = with_frame(&|header: &mut [u8]| header[0] = 11);
    assert!(matches!(
        registry.probe(&outside).expect("claimed"),
        Err(ExtensionError::Malformed(_))
    ));
}

#[cfg(feature = "svg")]
fn svg_of_rasters(format: &str, raster: &[u8], copies: usize) -> String {
    use base64::Engine as _;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">{}</svg>"#,
        format!(
            r#"<image href="data:image/{format};base64,{}" width="10" height="10"/>"#,
            base64::engine::general_purpose::STANDARD.encode(raster)
        )
        .repeat(copies)
    )
}

#[cfg(feature = "svg")]
#[track_caller]
fn decodes_too_many_pixels(document: String) {
    let opened = Registry::with_defaults().open(
        &ProviderSource::Svg,
        Some(document.into_bytes().into()),
        Arc::new(NoResources),
    );
    assert!(
        matches!(&opened, Err(ExtensionError::Budget(says)) if says.contains("pixels one source may")),
        "{:?}",
        opened.err()
    );
}

#[cfg(feature = "svg")]
#[test]
fn a_gif_is_budgeted_by_the_size_its_decoder_reads() {
    let gif = |declared: u16| {
        let side = 3000_u16;
        let mut file = Vec::new();
        let mut encoder =
            gif::Encoder::new(&mut file, side, side, &[0, 0, 0, 255, 255, 255]).expect("encoder");
        encoder
            .write_frame(&gif::Frame {
                width: side,
                height: side,
                buffer: vec![0; usize::from(side) * usize::from(side)].into(),
                ..gif::Frame::default()
            })
            .expect("frame");
        drop(encoder);
        // GIF89a 18: the logical screen size, which the frame does not have to fit in.
        file[6..8].copy_from_slice(&declared.to_le_bytes());
        file[8..10].copy_from_slice(&declared.to_le_bytes());
        file
    };
    for declared in [3000, 1] {
        decodes_too_many_pixels(svg_of_rasters("gif", &gif(declared), 40));
    }
}

#[cfg(feature = "svg")]
fn webp_with_a_larger_picture(side: u16) -> Vec<u8> {
    let mut picture = vec![0, 0, 0, 0x9d, 0x01, 0x2a];
    picture.extend_from_slice(&side.to_le_bytes());
    picture.extend_from_slice(&side.to_le_bytes());
    picture.extend_from_slice(&[0; 16]);
    let mut body = b"WEBPVP8X\x0a\0\0\0".to_vec();
    body.extend_from_slice(&[0; 10]);
    body.extend_from_slice(b"VP8 ");
    body.extend_from_slice(&u32::try_from(picture.len()).expect("small").to_le_bytes());
    body.extend_from_slice(&picture);
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&u32::try_from(body.len()).expect("small").to_le_bytes());
    file.extend_from_slice(&body);
    file
}

#[cfg(feature = "svg")]
#[test]
fn a_webp_is_budgeted_by_the_picture_it_holds() {
    decodes_too_many_pixels(svg_of_rasters(
        "webp",
        &webp_with_a_larger_picture(3000),
        40,
    ));
}

#[cfg(feature = "svg")]
#[test]
fn a_page_scanned_at_600_dpi_is_drawn_inside_an_svg() {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 5100, 6600);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    let mut writer = encoder.write_header().expect("header");
    writer
        .write_image_data(&vec![0; 5100_usize.div_ceil(8) * 6600])
        .expect("pixels");
    writer.finish().expect("png");
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Svg,
            Some(svg_of_rasters("png", &png, 1).into_bytes().into()),
            Arc::new(NoResources),
        )
        .expect("opens");
    assert_eq!(source.report().diagnostics, []);
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    let pixels = frame.pixels.rgba8().expect("rgba8");
    assert_eq!(pixels[4 * (5 * 100 + 5)..][..4], [0, 0, 0, 255]);
}

#[cfg(feature = "svg")]
#[test]
fn decoding_the_rasters_of_an_svg_counts_towards_its_drawing() {
    let mut heavy = webp_with_a_larger_picture(4000);
    let end = heavy.len();
    heavy.resize(end + (6 << 20), 0x55);
    let chunk = u32::try_from(heavy.len() - 38).expect("small");
    heavy[34..38].copy_from_slice(&chunk.to_le_bytes());
    let open = |copies| {
        Registry::with_defaults().open(
            &ProviderSource::Svg,
            Some(svg_of_rasters("webp", &heavy, copies).into_bytes().into()),
            Arc::new(NoResources),
        )
    };
    open(1).expect("one opens");
    let refused = open(3);
    assert!(
        matches!(&refused, Err(ExtensionError::Budget(says)) if says.contains("times its canvas") && says.contains("image")),
        "{:?}",
        refused.err()
    );
}
