use base64::Engine as _;

use super::*;

fn still(name: &str) -> Vec<u8> {
    bytes(&format!("../{name}")).to_vec()
}

fn encoded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn files(files: &[(&str, Vec<u8>)]) -> Arc<Files> {
    Arc::new(Files {
        files: files
            .iter()
            .map(|(name, bytes)| ((*name).to_owned(), Arc::from(bytes.clone())))
            .collect(),
        fonts: Vec::new(),
    })
}

fn furthest(seen: &[u8], expected: &[u8]) -> u8 {
    assert_eq!(seen.len(), expected.len());
    let pairs = seen.iter().zip(expected);
    pairs.map(|(a, b)| a.abs_diff(*b)).max().expect("pixels")
}

fn tagged_png(orientation: u8) -> Vec<u8> {
    let mut pixels = Vec::new();
    for at in 0..6_u8 {
        pixels.extend([at * 40, 255 - at * 40, at * 20, 255]);
    }
    let mut png = Vec::new();
    let mut info = png::Info::with_size(3, 2);
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    info.exif_metadata = Some(
        [
            &b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0"[..],
            &[orientation, 0, 0, 0, 0, 0, 0],
        ]
        .concat()
        .into(),
    );
    let mut writer = png::Encoder::with_info(&mut png, info)
        .expect("info")
        .write_header()
        .expect("header");
    writer.write_image_data(&pixels).expect("pixels");
    writer.finish().expect("png");
    png
}

#[cfg(feature = "svg")]
mod svg {
    use super::*;

    const CMYK_JPEG_32X16: &str = "\
/9j/7gAOQWRvYmUAZAAAAAAA/9sAQwADAgICAgIDAgICAwMDAwQGBAQEBAQIBgYFBgkICgoJCAkJCgwPDAoLDgsJCQ0R\
DQ4PEBAREAoMEhMSEBMPEBAQ/8AAFAgAEAAgBEMRAE0RAFkRAEsRAP/EABcAAQEBAQAAAAAAAAAAAAAAAAAJCgj/xAAU\
EAEAAAAAAAAAAAAAAAAAAAAA/9oADgRDAE0AWQBLAAA/AKppVJVKpgDKu1UAADKu1UAA0erpJfuXwB//2Q==";

    fn cmyk_jpeg() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode(CMYK_JPEG_32X16)
            .expect("base64")
    }

    fn opened(body: &str, resources: Arc<Files>) -> Box<dyn crate::VisualSource> {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {body}</svg>"#);
        Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(svg.into_bytes().into()),
                resources,
            )
            .expect("opens")
    }

    fn drawn(body: &str, resources: Arc<Files>) -> Vec<u8> {
        let mut source = opened(body, resources);
        assert_eq!(source.report().diagnostics, []);
        let frame = source.render(ms(0), (0, 0)).expect("draws");
        frame.pixels.rgba8().expect("rgba8").to_vec()
    }

    #[test]
    fn a_cmyk_jpeg_in_an_svg_has_the_colors_of_the_same_still() {
        let jpeg = cmyk_jpeg();
        let expected = alpha2_media::stills::decode_still(&jpeg).expect("decodes");
        let data = format!("data:image/jpeg;base64,{}", encoded(&jpeg));
        for href in [data.as_str(), "scan.jpg"] {
            let body =
                format!(r#"width="32" height="16"><image width="32" height="16" href="{href}"/>"#);
            let seen = drawn(&body, files(&[("scan.jpg", jpeg.clone())]));
            assert!(furthest(&seen, &expected.rgba) <= 3, "{href:.20}");
        }
    }

    #[test]
    fn a_turned_picture_in_an_svg_stands_upright() {
        let upright = alpha2_media::stills::decode_still(&still("exif-orientation-1.jpg"));
        let upright = upright.expect("decodes").rgba;
        for orientation in 1..=8 {
            let jpeg = still(&format!("exif-orientation-{orientation}.jpg"));
            let data = format!("data:image/jpeg;base64,{}", encoded(&jpeg));
            for href in [data.as_str(), "photo.jpg"] {
                let body = format!(
                    r#"width="64" height="48"><image width="64" height="48" href="{href}"/>"#
                );
                let seen = drawn(&body, files(&[("photo.jpg", jpeg.clone())]));
                let off = furthest(&seen, &upright);
                assert!(off <= 24, "{orientation} {href:.20} is {off} levels off");
            }
        }
        let body = r#"width="2" height="3"><image width="2" height="3" href="p.png"/>"#;
        let seen = drawn(body, files(&[("p.png", tagged_png(6))]));
        let reds: Vec<u8> = seen
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[0])
            .collect();
        assert_eq!(reds, [120, 0, 160, 40, 200, 80]);
    }

    #[test]
    fn a_picture_an_svg_cannot_read_is_reported() {
        let mut cut = cmyk_jpeg();
        cut.truncate(60);
        let body = format!(
            r#"width="9" height="9"><image width="9" height="9" href="cut.jpg"/><image width="9" height="9" href="data:image/jpeg;base64,{}"/>"#,
            encoded(&cut)
        );
        let source = opened(&body, files(&[("cut.jpg", cut)]));
        let hrefs: Vec<&str> = source
            .report()
            .diagnostics
            .iter()
            .map(|found| match found {
                Diagnostic::UnreadableImage { href, .. } => href.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(hrefs, ["cut.jpg", "data:image/jpeg"]);
    }

    #[test]
    fn a_picture_written_anew_counts_towards_the_images_of_the_source() {
        let elements = r#"<image width="9" height="9" href="p.png"/>"#.repeat(50);
        let body = format!(r#"width="9" height="9">{elements}"#);
        let one = opened(
            r#"width="9" height="9"><image width="9" height="9" href="p.png"/>"#,
            files(&[("p.png", tagged_png(3))]),
        );
        let many = opened(&body, files(&[("p.png", tagged_png(3))]));
        let shapes = many.resident_bytes() - one.resident_bytes();
        assert!(
            shapes < 50 * 4_096,
            "the copies share one picture: {shapes}"
        );
    }
}

#[cfg(feature = "lottie")]
mod lottie {
    use super::*;

    fn opened(
        picture: &str,
        size: (u32, u32),
        resources: Arc<Files>,
    ) -> Box<dyn crate::VisualSource> {
        let json = serde_json::json!({
            "v": "5.7.0", "fr": 30, "ip": 0, "op": 30, "w": size.0, "h": size.1,
            "assets": [{"id": "p", "w": size.0, "h": size.1, "e": 1, "u": "", "p": picture}],
            "layers": [{
                "ty": 2, "refId": "p", "ip": 0, "op": 30, "st": 0, "ks": {
                    "o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [0, 0]},
                    "a": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]},
                },
            }],
        });
        Registry::with_defaults()
            .open(
                &ProviderSource::Lottie { animation: None },
                Some(serde_json::to_vec(&json).expect("json").into()),
                resources,
            )
            .expect("opens")
    }

    #[test]
    fn a_lottie_draws_its_jpeg_and_webp_pictures_upright() {
        for (name, mime, like) in [
            ("exif-orientation-1.jpg", "jpeg", "exif-orientation-1.jpg"),
            ("exif-orientation-6.jpg", "jpeg", "exif-orientation-1.jpg"),
            ("exif-orientation-7.jpg", "jpeg", "exif-orientation-1.jpg"),
            (
                "webp-lossy-alpha-37x20.webp",
                "webp",
                "webp-lossy-alpha-37x20.webp",
            ),
        ] {
            let picture = still(name);
            let expected = alpha2_media::stills::decode_still(&still(like)).expect("decodes");
            let size = (expected.info.width, expected.info.height);
            let data = format!("data:image/{mime};base64,{}", encoded(&picture));
            for reference in [data.as_str(), "picture"] {
                let resources = files(&[("picture", picture.clone())]);
                let mut source = opened(reference, size, resources);
                assert_eq!(source.report().diagnostics, [], "{name}");
                let frame = source.render(ms(0), (0, 0)).expect("draws");
                let seen = frame.pixels.rgba8().expect("rgba8").to_vec();
                let mut expected = expected.rgba.clone();
                crate::api::premultiply(&mut expected);
                let off = furthest(&seen, &expected);
                assert!(off <= 24, "{name} is {off} levels off");
            }
        }
    }

    #[test]
    fn a_turned_png_in_a_lottie_stands_upright() {
        let mut source = opened("p", (2, 3), files(&[("p", tagged_png(6))]));
        let frame = source.render(ms(0), (0, 0)).expect("draws");
        let seen = frame.pixels.rgba8().expect("rgba8").to_vec();
        let reds: Vec<u8> = seen
            .as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| pixel[0])
            .collect();
        assert_eq!(reds, [120, 0, 160, 40, 200, 80]);
    }

    #[test]
    fn a_picture_a_lottie_cannot_read_is_reported_apart_from_a_missing_one() {
        let broken = [
            still("exif-orientation-1.jpg")[..60].to_vec(),
            still("webp-lossy-alpha-37x20.webp")[..40].to_vec(),
            b"GIF89a".to_vec(),
            tagged_png(1)[..60].to_vec(),
        ];
        for picture in broken {
            let source = opened("p", (4, 4), files(&[("p", picture)]));
            let found = &source.report().diagnostics;
            assert!(
                matches!(&found[..], [Diagnostic::UnreadableImage { href, .. }] if href == "p"),
                "{found:?}"
            );
        }
        let source = opened("gone.png", (4, 4), files(&[]));
        assert_eq!(
            source.report().diagnostics,
            [Diagnostic::MissingImage {
                href: "gone.png".into()
            }]
        );
    }
}
