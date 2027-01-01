#[cfg(feature = "svg")]
use super::hostile::{
    SvgLink, svg_doubling_masks, svg_filter_results, svg_links_back, svg_mask_chain,
    svg_nested_images, svg_nested_patterns, svg_reference_chain, svg_self_referencing_pattern,
};
use super::*;

#[cfg(feature = "svg")]
#[test]
fn svg_is_rasterized_at_the_size_it_is_shown() {
    let registry = Registry::with_defaults();
    let file = bytes("shapes.svg");
    let (provider, report) = registry.probe(&file).expect("claimed").expect("probe");
    assert_eq!(provider, "svg");
    assert_eq!(
        (report.format, report.width, report.height),
        (Format::Svg, 64, 32)
    );
    assert_eq!(report.timing, Timing::Static);
    let mut source = registry
        .open(&ProviderSource::Svg, Some(file), Arc::new(NoResources))
        .expect("open");
    let frame = source.render(ms(0), (256, 256)).expect("frame");
    assert_eq!((frame.width, frame.height), (256, 128));
    let pixel = |x: usize, y: usize| {
        let at = (y * 256 + x) * 4;
        <[u8; 4]>::try_from(&frame.pixels.rgba8().expect("rgba8")[at..at + 4]).expect("pixel")
    };
    assert_eq!(
        pixel(40, 64),
        [0x20, 0xa0, 0x40, 255],
        "the opaque left half"
    );
    let [red, _, blue, alpha] = pixel(130, 10);
    assert!(
        red > 200 && blue < 60 && alpha == 255,
        "the gradient starts red"
    );
    let [red, _, blue, _] = pixel(252, 10);
    assert!(red < 60 && blue > 200, "and ends blue");
    // The circle's centre: half-transparent white, premultiplied.
    assert_eq!(pixel(192, 80), [128, 128, 128, 128]);
    assert_eq!(pixel(160, 124), [0, 0, 0, 0], "outside every shape");
    assert_eq!(source.render(ms(9_000), (256, 256)).expect("frame"), frame);
}

#[cfg(feature = "svg")]
#[test]
fn svg_text_draws_with_registered_fonts_only() {
    let svg: Arc<[u8]> = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text x="2" y="16" font-family="DejaVu Sans" font-size="16">Ag</text></svg>"#
        .as_slice()
        .into();
    let registry = Registry::with_defaults();
    let without = registry
        .open(
            &ProviderSource::Svg,
            Some(Arc::clone(&svg)),
            Arc::new(NoResources),
        )
        .expect("open");
    assert_eq!(
        without.report().diagnostics,
        vec![Diagnostic::MissingFont {
            families: "DejaVu Sans".into()
        }]
    );
    let font: Arc<[u8]> = std::fs::read(corpus("../../fonts/Alpha2Fixture.ttf"))
        .expect("font")
        .into();
    let files = Files {
        files: HashMap::new(),
        fonts: vec![font],
    };
    let mut with = registry
        .open(&ProviderSource::Svg, Some(svg), Arc::new(files.clone()))
        .expect("open");
    assert_eq!(with.report().diagnostics, [] as [Diagnostic; 0]);
    let frame = with.render(ms(0), (0, 0)).expect("frame");
    assert!(
        frame
            .pixels
            .rgba8()
            .expect("rgba8")
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] > 0),
        "the text is drawn"
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_draws_its_embedded_and_registered_images_and_reports_a_missing_one() {
    use base64::Engine as _;
    let png = {
        let mut file = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut file, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("header");
            writer
                .write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255])
                .expect("data");
        }
        file
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="48" height="16">
<image x="0" y="0" width="16" height="16" preserveAspectRatio="none" href="data:image/png;base64,{}"/>
<image x="16" y="0" width="16" height="16" preserveAspectRatio="none" xlink:href="red-blue.png"/>
<image x="32" y="0" width="16" height="16" href="gone.png"/></svg>"#,
        base64::engine::general_purpose::STANDARD.encode(&png)
    );
    let files = Files {
        files: [("red-blue.png".to_owned(), Arc::from(png))].into(),
        fonts: Vec::new(),
    };
    let mut source = Registry::with_defaults()
        .open(
            &ProviderSource::Svg,
            Some(svg.into_bytes().into()),
            Arc::new(files),
        )
        .expect("open");
    assert_eq!(
        source.report().diagnostics,
        [Diagnostic::MissingImage {
            href: "gone.png".into()
        }]
    );
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    // Each picture stretched over its 16x16 box: red on the left, blue on the right.
    for left in [0, 16] {
        assert_eq!(pixel(&frame, left + 2, 8), [255, 0, 0, 255], "at {left}");
        assert_eq!(pixel(&frame, left + 13, 8), [0, 0, 255, 255], "at {left}");
    }
    assert_eq!(
        pixel(&frame, 40, 8),
        [0, 0, 0, 0],
        "the missing one is left out"
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_is_known_whatever_comes_before_its_root() {
    // Adobe Illustrator writes an internal subset of entities, so the first `>` is inside it.
    let illustrator = r##"<?xml version="1.0" encoding="utf-8"?>
<!-- Generator: Adobe Illustrator 24.0.0, SVG Export Plug-In . SVG Version: 6.00 Build 0)  -->
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd" [
	<!ENTITY ns_extend "http://ns.adobe.com/Extensibility/1.0/">
	<!ENTITY ns_ai "http://ns.adobe.com/AdobeIllustrator/10.0/">
	<!ENTITY ns_graphs "http://ns.adobe.com/Graphs/1.0/">
	<!ENTITY ns_vars "http://ns.adobe.com/Variables/1.0/">
	<!-- a comment that says <svg> and ] isn't the end -->
	<?pi a > inside?>
	<!ENTITY st0 "fill:#FF0000;">
]>
<svg version="1.1" xmlns:x="&ns_extend;" xmlns:i="&ns_ai;" xmlns:graph="&ns_graphs;" xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" x="0px" y="0px" width="8px" height="8px" viewBox="0 0 8 8">
<switch>
	<foreignObject requiredExtensions="&ns_ai;" x="0" y="0" width="1" height="1"><i:aipgfRef xlink:href="#adobe_illustrator_pgf"></i:aipgfRef></foreignObject>
	<g i:extraneous="self"><rect style="&st0;" width="8" height="8"/></g>
</switch>
</svg>
"##;
    let long_comment = format!(
        "<?xml version=\"1.0\"?>\n<!-- {} -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"red\"/></svg>",
        "x".repeat(8_192)
    );
    let quoted = "\u{feff}<!DOCTYPE svg SYSTEM \"a>b.dtd\"><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"><rect width=\"8\" height=\"8\" fill=\"red\"/></svg>";
    let registry = Registry::with_defaults();
    for (what, file) in [
        ("an Illustrator export", illustrator.to_owned()),
        ("a prolog past 4 KB", long_comment),
        ("a doctype whose literal holds >", quoted.to_owned()),
    ] {
        let file: Arc<[u8]> = file.into_bytes().into();
        let (provider, report) = registry
            .probe(&file)
            .unwrap_or_else(|| panic!("{what}: not claimed"))
            .unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(
            (provider, report.width, report.height),
            ("svg", 8, 8),
            "{what}"
        );
        let frame = registry
            .open(&ProviderSource::Svg, Some(file), Arc::new(NoResources))
            .unwrap_or_else(|error| panic!("{what}: {error}"))
            .render(MediaTime::ZERO, (0, 0))
            .expect("frame");
        assert_eq!(pixel(&frame, 4, 4), [255, 0, 0, 255], "{what}");
    }
    for (what, file) in [
        ("HTML", "<!DOCTYPE html><html><svg></svg></html>"),
        (
            "an unclosed doctype",
            "<!DOCTYPE svg [ <!ENTITY a \">\"> <svg>",
        ),
        ("an unclosed comment", "<!-- <svg>"),
        ("another root", "<?xml version=\"1.0\"?><svgx/>"),
    ] {
        assert!(registry.probe(file.as_bytes()).is_none(), "{what}");
    }
}

#[cfg(feature = "svg")]
fn fixture_font() -> Arc<[u8]> {
    std::fs::read(corpus("../../fonts/Alpha2Fixture.ttf"))
        .expect("font")
        .into()
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reports_the_fonts_its_drawn_text_misses_and_only_those() {
    // Missing fonts are reported only for text the tree actually draws.
    let files = Files {
        files: HashMap::new(),
        fonts: vec![fixture_font()],
    };
    let registry = Registry::with_defaults();
    let report = |svg: &str| {
        registry
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(svg.as_bytes())),
                Arc::new(files.clone()),
            )
            .expect("open")
            .report()
            .diagnostics
            .clone()
    };
    let wrap = |body: &str| {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="40" height="20">{body}</svg>"#
        )
    };
    let text = |family: &str, body: &str| {
        format!(r#"<text x="2" y="16" font-family="{family}" font-size="16">{body}</text>"#)
    };
    for (what, body) in [
        (
            "a clip path's text",
            format!(
                r#"<clipPath id="c">{}</clipPath><rect width="40" height="20" clip-path="url(#c)"/>"#,
                text("DejaVu Sans", "Ag")
            ),
        ),
        (
            "a mask's text",
            format!(
                r#"<mask id="m">{}</mask><rect width="40" height="20" mask="url(#m)"/>"#,
                text("DejaVu Sans", "Ag")
            ),
        ),
        (
            "unused text",
            format!("<defs>{}</defs>", text("Nope", "Ag")),
        ),
        (
            "hidden text",
            format!(r#"<g display="none">{}</g>"#, text("Nope", "Ag")),
        ),
        ("a comment", format!("<!-- {} -->", text("Nope", "Ag"))),
    ] {
        assert_eq!(report(&wrap(&body)), Vec::new(), "{what}");
    }
    let used_twice = format!(
        r##"<defs>{}</defs><use xlink:href="#t"/><use href="#t"/>{}"##,
        text("DejaVu Sans", "A").replace("<text", r#"<text id="t""#),
        text("Nope", "B")
    );
    assert_eq!(
        report(&wrap(&used_twice)),
        vec![Diagnostic::MissingFont {
            families: "Nope".into()
        }],
        "the text no font draws, beside one drawn twice"
    );
    let mixed = format!("{}{}", text("DejaVu Sans", "A"), text("Nope, Neither", "B"));
    assert_eq!(
        report(&wrap(&mixed)),
        vec![Diagnostic::MissingFont {
            families: "Nope, Neither".into()
        }]
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_shares_its_fonts_and_loads_them_only_for_text() {
    // Opening must not copy every registered font, text or not.
    let font = fixture_font();
    let files = Files {
        files: HashMap::new(),
        fonts: vec![Arc::clone(&font)],
    };
    let registry = Registry::with_defaults();
    let open = |svg: &[u8]| {
        registry
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(svg)),
                Arc::new(files.clone()),
            )
            .expect("open")
    };
    let held = || Arc::strong_count(&font);
    let before = held();
    let shapes = open(br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4"/></svg>"#);
    assert_eq!(held(), before, "a document without text loads no font");
    let titled = open(br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text x="2" y="16" font-family="DejaVu Sans" font-size="16">Ag</text></svg>"#);
    assert_eq!(
        held(),
        before + 1,
        "the source's tree holds the registered font itself"
    );
    drop((shapes, titled));
    assert_eq!(held(), before);
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_draws_a_registered_image_however_its_href_is_written_and_reports_one_it_cannot_draw() {
    // Hrefs resolve after entity expansion; undrawable images are reported.
    let mut red = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut red, 2, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("header");
        writer
            .write_image_data(&[255, 0, 0, 255].repeat(4))
            .expect("data");
    }
    let red: Arc<[u8]> = red.into();
    let green: Arc<[u8]> = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2" fill="#00ff00"/></svg>"##
        .as_slice()
        .into();
    let files = Files {
        files: [
            ("red.png".to_owned(), Arc::clone(&red)),
            ("a&b.png".to_owned(), red),
            ("badge.svg".to_owned(), green),
            ("picture.bmp".to_owned(), Arc::from(&b"BM\0\0\0\0"[..])),
        ]
        .into_iter()
        .collect(),
        fonts: Vec::new(),
    };
    let registry = Registry::with_defaults();
    let draw = |image: &str| {
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8">{image}</svg>"#
        );
        let mut source = registry
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(svg.as_bytes())),
                Arc::new(files.clone()),
            )
            .expect("open");
        let frame = source.render(MediaTime::ZERO, (0, 0)).expect("frame");
        (pixel(&frame, 4, 4), source.report().diagnostics.clone())
    };
    let red_pixel = [255, 0, 0, 255];
    for (what, image) in [
        ("plain", r#"<image href="red.png" width="8" height="8"/>"#),
        (
            "xlink",
            r#"<image xlink:href="red.png" width="8" height="8"/>"#,
        ),
        (
            "spaced",
            r#"<image href = "red.png" width="8" height="8"/>"#,
        ),
        (
            "an entity",
            r#"<image href="a&amp;b.png" width="8" height="8"/>"#,
        ),
    ] {
        assert_eq!(draw(image), (red_pixel, Vec::new()), "{what}");
    }
    assert_eq!(
        draw(r#"<image href="badge.svg" width="8" height="8"/>"#),
        ([0, 255, 0, 255], Vec::new()),
        "a registered SVG"
    );
    assert_eq!(
        draw(r#"<image href="picture.bmp" width="8" height="8"/>"#),
        (
            [0, 0, 0, 0],
            vec![Diagnostic::UnreadableImage {
                href: "picture.bmp".into(),
                reason: "not a PNG, JPEG, GIF, WebP, or SVG image".into()
            }]
        ),
        "a format an SVG image is not drawn from"
    );
    assert_eq!(
        draw(r#"<image href="absent.png" width="8" height="8"/>"#),
        (
            [0, 0, 0, 0],
            vec![Diagnostic::MissingImage {
                href: "absent.png".into()
            }]
        )
    );
}

/// Opens and renders an SVG on a 1 MiB stack, as in the browser module.
#[cfg(feature = "svg")]
fn svg_drawn(document: &str, fit: (u32, u32)) -> Result<(u32, u32), ExtensionError> {
    let document: Arc<[u8]> = Arc::from(document.as_bytes());
    let stack = if cfg!(debug_assertions) {
        16 << 20
    } else {
        1 << 20
    };
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let registry = Registry::with_defaults();
            let probed = registry.probe(&document).expect("claimed").map(drop);
            let opened = registry.open(&ProviderSource::Svg, Some(document), Arc::new(NoResources));
            assert_eq!(
                probed.as_ref().err().map(ToString::to_string),
                opened.as_ref().err().map(ToString::to_string),
                "probe and open agree"
            );
            let frame = opened?.render(ms(0), fit)?;
            Ok((frame.width, frame.height))
        })
        .expect("thread")
        .join()
        .expect("no panic")
}

#[cfg(feature = "svg")]
fn svg_document(width: u32, height: u32, body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{width}" height="{height}">{body}</svg>"#
    )
}

#[cfg(feature = "svg")]
fn refused_as(result: Result<(u32, u32), ExtensionError>, says: &str) {
    match result {
        Err(ExtensionError::Budget(message)) if message.contains(says) => {}
        other => panic!("expected `too large: ...{says}...`, got {other:?}"),
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_filter_that_costs_more_than_a_render_may_is_refused_before_it_is_drawn() {
    // Each is a few hundred bytes that would take seconds to hours to filter.
    let filtered = |primitives: &str, region: &str| {
        svg_document(
            1920,
            1080,
            &format!(
                r#"<filter id="f" {region}>{primitives}</filter><rect width="1920" height="1080" fill="red" filter="url(#f)"/>"#
            ),
        )
    };
    let whole = r#"x="0" y="0" width="1" height="1""#;
    for (what, document, says) in [
        (
            "a morphology of radius 400 (hours)",
            filtered(r#"<feMorphology operator="dilate" radius="400"/>"#, whole),
            r#"256 times its canvas, counted as at least 1920x1080 (the most at feMorphology in filter "f")"#,
        ),
        (
            "a morphology of radius 30 (9 s)",
            filtered(r#"<feMorphology radius="30"/>"#, whole),
            "feMorphology",
        ),
        (
            "a 50x50 convolution (16 s)",
            filtered(
                &format!(
                    r#"<feConvolveMatrix order="50" kernelMatrix="{}"/>"#,
                    vec!["1"; 2500].join(" ")
                ),
                whole,
            ),
            "feConvolveMatrix",
        ),
        (
            "a turbulence of 1,000 octaves (75 s)",
            filtered(
                r#"<feTurbulence baseFrequency="0.05" numOctaves="1000"/>"#,
                whole,
            ),
            "feTurbulence",
        ),
        (
            "200 floods (1.6 GB held)",
            filtered(&r#"<feFlood flood-color="blue"/>"#.repeat(200), whole),
            "feFlood",
        ),
        (
            "one flood over 21 canvases a side (3.7 GB)",
            filtered(
                r#"<feFlood flood-color="blue"/>"#,
                r#"x="-10" y="-10" width="21" height="21""#,
            ),
            "pixels of layers and filter results at once (the most at feFlood",
        ),
    ] {
        let started = std::time::Instant::now();
        let drawn = svg_drawn(&document, (1920, 1080));
        assert!(
            started.elapsed().as_secs_f64() < 5.0,
            "{what}: refused before it is drawn"
        );
        refused_as(drawn, says);
    }
    // Realistic filters still draw.
    for primitives in [
        r#"<feDropShadow dx="4" dy="4" stdDeviation="3"/>"#,
        r#"<feMorphology radius="2"/><feGaussianBlur stdDeviation="5"/>"#,
    ] {
        assert_eq!(
            svg_drawn(&filtered(primitives, ""), (1920, 1080)).expect("drawn"),
            (1920, 1080)
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_drawn_larger_than_its_own_size_is_checked_again_at_that_size() {
    // Filter radius scales with the drawn size, so cost is checked per size.
    let document = svg_document(
        192,
        108,
        r#"<filter id="f" x="0" y="0" width="1" height="1"><feMorphology radius="5"/></filter><rect width="192" height="108" filter="url(#f)"/>"#,
    );
    assert_eq!(svg_drawn(&document, (192, 108)).expect("drawn"), (192, 108));
    refused_as(
        svg_drawn(&document, (1920, 1080)),
        "drawing the SVG at 1920x1080 costs more than 256 times its canvas",
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_that_paints_more_than_a_render_may_is_refused() {
    // 100,000 translucent canvas-sized rectangles.
    let rect = r#"<rect width="1920" height="1080" fill="red" fill-opacity=".5"/>"#;
    assert_eq!(
        svg_drawn(&svg_document(1920, 1080, &rect.repeat(200)), (0, 0)).expect("drawn"),
        (1920, 1080)
    );
    for (what, body) in [
        ("300 fills", rect.repeat(300)),
        (
            "100 layers",
            format!(r#"<g opacity=".9">{rect}</g>"#).repeat(100),
        ),
        (
            "100 masks",
            format!(
                r#"<mask id="m"><rect width="1920" height="1080" fill="white"/></mask>{}"#,
                format!(r#"<g mask="url(#m)">{rect}</g>"#).repeat(100)
            ),
        ),
        (
            "a pattern filling 200 rectangles",
            format!(
                r#"<pattern id="p" width="1920" height="1080" patternUnits="userSpaceOnUse">{rect}</pattern>{}"#,
                r#"<rect width="1920" height="1080" fill="url(#p)"/>"#.repeat(200)
            ),
        ),
    ] {
        refused_as(
            svg_drawn(&svg_document(1920, 1080, &body), (0, 0)),
            "costs more than 256 times its canvas",
        );
        let _ = what;
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_that_reaches_farther_past_its_canvas_than_tiny_skia_draws_is_refused() {
    // Paths, strokes, and images past 262,144 pixels, and layers past 2^30, are refused before
    // tiny-skia can panic.
    refused_as(
        svg_drawn(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M 10 6 L 6 13 L 14 14 L 1 -1e9 z"/></svg>"#,
            (0, 0),
        ),
        "places a path more than 262144 pixels past",
    );
    let curves = "M 202114 57 C 283 1000000 199 0 -1000000 -1000000 C 1895 -170805 220 197 285 -1000000 Z \
                  M 764816 49 Q 1000000 1000000 -709189 0 C 207 -760503 172 282 342759 -1000000";
    for (what, body, says) in [
        (
            "curves",
            format!(r#"<path fill-rule="evenodd" d="{curves}"/>"#),
            "places a path more than 262144 pixels past",
        ),
        (
            "a stroke",
            r#"<path d="M 10 10 L 20 20" stroke="red" stroke-width="2000000"/>"#.to_owned(),
            "places a path",
        ),
        (
            "a filter region",
            r#"<filter id="f" filterUnits="userSpaceOnUse" x="-2e9" y="0" width="4e9" height="10"><feFlood/></filter><rect width="10" height="10" filter="url(#f)"/>"#.to_owned(),
            "1073741824 pixels past",
        ),
        (
            "a layer",
            r#"<g opacity=".5"><rect x="-2e9" width="4e9" height="10"/></g>"#.to_owned(),
            "places a group more than 1073741824 pixels past",
        ),
        (
            // resvg offsets the image in `i32` whole pixels.
            "an offset",
            r#"<filter id="f"><feOffset dx="1e10"/></filter><rect width="10" height="10" filter="url(#f)"/>"#.to_owned(),
            "places feOffset more than 1073741824 pixels past",
        ),
        (
            "a mask's region, filled as a path",
            r#"<mask id="m" maskUnits="userSpaceOnUse" x="-3e6" y="0" width="5e6" height="9"><rect width="9" height="9" fill="white"/></mask><rect width="9" height="9" mask="url(#m)"/>"#.to_owned(),
            "places mask \"m\" more than 262144 pixels past",
        ),
    ] {
        refused_as(svg_drawn(&svg_document(326, 298, &body), (0, 0)), says);
        let _ = what;
    }
    let near = svg_document(
        64,
        64,
        r#"<path fill-rule="evenodd" d="M 200000 10 C 283 -200000 199 0 -200000 64 Z"/>"#,
    );
    assert_eq!(svg_drawn(&near, (0, 0)).expect("drawn"), (64, 64));
    // Far segments wholly beside the canvas, or axis-aligned, are still drawn.
    let strip = svg_document(
        64,
        64,
        r#"<path d="M 1 1 h 9 v 9 h -9 Z M 2000000 1 h 9 v 9 h -9 Z M -9000000 50 h 9 v 9 h -9 Z"/><rect x="-5000000" width="10000000" height="9"/>"#,
    );
    assert_eq!(svg_drawn(&strip, (0, 0)).expect("drawn"), (64, 64));
    // Reach is counted at the requested size.
    let small = svg_document(16, 16, r#"<path d="M 0 0 L 20000 8 L 0 16 Z"/>"#);
    assert_eq!(svg_drawn(&small, (0, 0)).expect("drawn"), (16, 16));
    refused_as(svg_drawn(&small, (256, 256)), "262144 pixels past");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_whose_arcs_or_markers_convert_past_a_budget_is_refused_before_it_is_read() {
    // A huge arc radius makes usvg's cubic list quadratic.
    let icon = svg_document(
        22,
        22,
        r#"<path d="M 16.5 14 A 2.4999914 2.4999914 0 0 0 14 16.5 A 2.4999914 2.4999914 0 0 0 14.416016 17.81e30 L 15.148438 17.144531 Z"/>"#,
    );
    refused_as(svg_drawn(&icon, (0, 0)), "paths' arcs");
    // 100 rectangles at 20,000 vertices are two million elements, past usvg's own limit.
    let markers = |vertices: usize| {
        svg_document(
            64,
            64,
            &format!(
                r#"<marker id="m" markerWidth="5" markerHeight="5">{}</marker><path d="M 0 0 {}" stroke="red" marker-mid="url(#m)"/>"#,
                r#"<rect width="1" height="1"/>"#.repeat(100),
                "L 9 9 L 0 0 ".repeat(vertices / 2)
            ),
        )
    };
    refused_as(
        svg_drawn(&markers(20_000), (0, 0)),
        "more than 1000000 elements",
    );
    assert_eq!(svg_drawn(&markers(10), (0, 0)).expect("drawn"), (64, 64));
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_nested_deeper_than_its_parsers_stack_is_refused_before_it_is_parsed() {
    // Depth is refused from the text first, `use` copies and entities included.
    let nested = |levels: usize| {
        svg_document(
            64,
            64,
            &format!(
                r#"{}<rect width="8" height="8"/>{}"#,
                r#"<g opacity=".99">"#.repeat(levels),
                "</g>".repeat(levels)
            ),
        )
    };
    // The root and 254 groups put the rectangle 256 deep.
    assert_eq!(svg_drawn(&nested(254), (0, 0)).expect("drawn"), (64, 64));
    refused_as(svg_drawn(&nested(255), (0, 0)), "nest more than 256 deep");
    refused_as(
        svg_drawn(&nested(100_000), (0, 0)),
        "nest more than 256 deep",
    );
    let mut entities = String::from(r#"<!ENTITY d0 "<rect width='8' height='8'/>">"#);
    entities.extend((1..=4).map(|level| {
        format!(
            r#"<!ENTITY d{level} "{}&d{};{}">"#,
            "<g>".repeat(90),
            level - 1,
            "</g>".repeat(90)
        )
    }));
    refused_as(
        svg_drawn(
            &format!(
                r"<!DOCTYPE svg [{entities}]>{}",
                svg_document(64, 64, "&d4;")
            ),
            (0, 0),
        ),
        "nest more than 256 deep",
    );
    let mut copies = String::from(r#"<defs><g id="u0"><rect width="8" height="8"/></g>"#);
    copies.extend((1..=4).map(|level| {
        format!(
            r##"<g id="u{level}">{}<use href="#u{}"/>{}</g>"##,
            "<g>".repeat(90),
            level - 1,
            "</g>".repeat(90)
        )
    }));
    copies.push_str(r##"</defs><use href="#u4"/>"##);
    refused_as(
        svg_drawn(&svg_document(64, 64, &copies), (0, 0)),
        "nest more than 256 deep with its `use` copies and references in place",
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_whose_entities_expand_past_the_node_limit_is_refused_while_it_is_parsed() {
    use super::hostile::svg_entity_elements;
    assert_eq!(
        svg_drawn(&svg_entity_elements(1000, 10), (0, 0)).expect("drawn"),
        (10, 10)
    );
    // Five million elements in 20 MB of expanded text.
    refused_as(
        svg_drawn(&svg_entity_elements(1000, 5_000), (0, 0)),
        "the SVG parses to more than 4000000 nodes",
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_whose_entities_expand_past_its_text_budget_is_refused_before_it_is_parsed() {
    use super::hostile::{svg_entity_attribute, svg_entity_elements, svg_nested_entity_elements};
    // Ten million elements, flat and through a nested entity, are 40 MB of text expanded.
    for document in [
        svg_entity_elements(1000, 10_000),
        svg_nested_entity_elements(100, 255, 400),
    ] {
        refused_as(svg_drawn(&document, (0, 0)), "bytes of text together");
    }
    // One attribute of 25.6 MB expanded still opens; 51 MB and 2.6 GB do not.
    assert_eq!(
        svg_drawn(&svg_entity_attribute(1000, 255, 100), (0, 0)).expect("drawn"),
        (10, 10)
    );
    for (text, top) in [(1000, 200), (100_000, 100)] {
        refused_as(
            svg_drawn(&svg_entity_attribute(text, 255, top), (0, 0)),
            "bytes of text together, entities expanded",
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_naming_its_namespaces_by_entity_draws_as_it_would_without_them() {
    let body = r##"<rect width="6" height="4" fill="#20a040"/><circle cx="6" cy="4" r="3" fill="#ff8000"/>"##;
    let plain = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="12" height="8">{body}</svg>"#
    );
    let named = format!(
        concat!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" ",
            "\"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\" [\n",
            "<!ENTITY ns_svg \"http://www.w3.org/2000/svg\">\n",
            "<!ENTITY ns_xlink \"http://www.w3.org/1999/xlink\">\n]>\n",
            "<svg xmlns=\"&ns_svg;\" xmlns:xlink=\"&ns_xlink;\" width=\"12\" height=\"8\">{}</svg>"
        ),
        body
    );
    let draw = |text: &str| {
        Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(text.as_bytes())),
                Arc::new(NoResources),
            )
            .expect("open")
            .render(ms(0), (0, 0))
            .expect("frame")
    };
    let frame = draw(&named);
    assert_eq!((frame.width, frame.height), (12, 8));
    assert_eq!(frame, draw(&plain));
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_of_two_hundred_thousand_entity_declarations_is_scanned_in_linear_time() {
    use std::fmt::Write as _;
    let mut declarations = String::new();
    for at in 0..200_000 {
        let _ = write!(declarations, r#"<!ENTITY e{at} "{at}">"#);
    }
    let document = format!(
        r#"<!DOCTYPE svg [{declarations}]><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><desc>&e199999;</desc></svg>"#
    );
    assert_eq!(svg_drawn(&document, (0, 0)).expect("drawn"), (10, 10));
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_stops_reading_its_nested_images_after_one_is_refused() {
    use super::hostile::{svg_entity_elements, svg_nested_images};
    refused_as(
        svg_drawn(
            &svg_nested_images(&svg_entity_elements(1000, 5_000), 50),
            (0, 0),
        ),
        "the SVG parses to more than 4000000 nodes",
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_that_takes_too_long_to_read_is_refused_before_usvg_converts_it() {
    // Deep trees and descendant combinators make usvg backtrack through ancestors.
    let deep = |rule: &str, levels: usize, elements: usize| {
        svg_document(
            64,
            64,
            &format!(
                "<style>{rule}</style>{}{}{}",
                "<g>".repeat(levels),
                r#"<rect width="1" height="1"/>"#.repeat(elements),
                "</g>".repeat(levels)
            ),
        )
    };
    for (what, document) in [
        (
            "backtracking selectors",
            deep("x g g g g g rect{fill:red}", 100, 10),
        ),
        ("many elements deep down", deep("", 250, 180_000)),
    ] {
        let started = std::time::Instant::now();
        refused_as(
            svg_drawn(&document, (0, 0)),
            "reading the SVG takes more than",
        );
        // About a second natively, optimized.
        assert!(
            cfg!(debug_assertions) || started.elapsed().as_secs_f64() < 5.0,
            "{what}"
        );
    }
    assert_eq!(
        svg_drawn(&deep("g rect{fill:red} .a{fill:blue}", 20, 1_000), (0, 0)).expect("drawn"),
        (64, 64)
    );
}

#[cfg(feature = "svg")]
#[test]
fn the_svg_images_an_svg_draws_are_read_within_its_text_budget() {
    use base64::Engine as _;
    use std::io::Write as _;
    // Nested and gzipped SVG text counts against one document limit, each time it is drawn.
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    packed
        .write_all(svg_document(8, 8, &" ".repeat(40 << 20)).as_bytes())
        .expect("packed");
    let packed = packed.finish().expect("packed");
    let image = |data: &[u8], kind: &str| {
        format!(
            r#"<image width="8" height="8" href="data:{kind};base64,{}"/>"#,
            base64::engine::general_purpose::STANDARD.encode(data)
        )
    };
    refused_as(
        svg_drawn(
            &svg_document(8, 8, &image(&packed, "image/svg+xml")),
            (0, 0),
        ),
        "bytes of text together",
    );
    let inner = svg_document(8, 8, &format!("<!-- {} -->", "x".repeat(1 << 20)));
    let drawn = |times: usize| {
        svg_drawn(
            &svg_document(
                8,
                8,
                &format!(
                    r"<defs>{}</defs>{}",
                    image(inner.as_bytes(), "image/svg+xml").replace("<image", r#"<image id="i""#),
                    r##"<use href="#i"/>"##.repeat(times)
                ),
            ),
            (0, 0),
        )
    };
    assert_eq!(drawn(4).expect("drawn"), (8, 8));
    refused_as(drawn(40), "bytes of text together");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_is_charged_for_the_dashes_and_edges_it_draws() {
    use super::hostile::{svg_dashed_copies, svg_dense_zigzag, svg_outline};
    // tiny-skia dashes the whole 400,000-dash line before clipping, 17 ms a copy.
    for copies in [1, 10] {
        assert_eq!(
            svg_drawn(&svg_dashed_copies(copies, 1), (0, 0)).expect("drawn"),
            (1920, 1080)
        );
    }
    refused_as(
        svg_drawn(&svg_dashed_copies(100, 100), (0, 0)),
        "drawing the SVG at 1920x1080 costs more than",
    );
    // Edges that overlap in one row are sorted against each other in every row they share.
    assert_eq!(
        svg_drawn(&svg_dense_zigzag(10_000), (0, 0)).expect("drawn"),
        (1920, 1080)
    );
    assert_eq!(
        svg_drawn(&svg_outline(50_000), (0, 0)).expect("drawn"),
        (1920, 1080)
    );
    refused_as(
        svg_drawn(&svg_dense_zigzag(300_000), (0, 0)),
        "drawing the SVG at 1920x1080 costs more than",
    );
}

#[cfg(feature = "svg")]
#[test]
fn dashes_cost_what_the_same_bars_cost_as_a_filled_path() {
    use super::hostile::{svg_dashed_copies, svg_dashed_line};
    let too_costly = "drawing the SVG at 1920x1080 costs more than 256 times its canvas";
    let bars = "h.5v1080h-.5zm1 0".repeat(1920);
    refused_as(
        svg_drawn(
            &svg_document(1920, 1080, &format!(r#"<path fill="red" d="M0 0{bars}"/>"#)),
            (0, 0),
        ),
        too_costly,
    );
    let thousand = vec!["0.001"; 1000].join(" ");
    for (width, dashes) in [
        (1080, "0.5 0.5"),
        (1080, "0.001 0.001"),
        (100, "0.01 0.01"),
        (10, "0.001 0.001"),
        (1080, thousand.as_str()),
    ] {
        refused_as(
            svg_drawn(&svg_dashed_line(width, dashes), (0, 0)),
            too_costly,
        );
    }
    let lines = |count: usize, style: &str| {
        let lines = (0..count)
            .map(|line| format!(r#"<path d="M 0 {} H 1920"/>"#, 5 * line + 2))
            .collect::<Vec<_>>()
            .concat();
        svg_document(
            1920,
            1080,
            &format!(r#"<g stroke="red" {style}>{lines}</g>"#),
        )
    };
    refused_as(
        svg_drawn(
            &lines(50, &format!(r#"stroke-dasharray="{thousand}""#)),
            (0, 0),
        ),
        too_costly,
    );
    let circles = r#"<circle cx="960" cy="540" r="400" fill="none" stroke="red" stroke-width="40" stroke-dasharray="2"/>"#;
    for accepted in [
        svg_dashed_line(4, "2 2"),
        svg_dashed_line(1080, "4 4"),
        svg_dashed_copies(10, 1),
        lines(
            200,
            r#"stroke-width="2" stroke-linecap="round" stroke-dasharray="0 4""#,
        ),
        lines(200, r#"stroke-dasharray="1""#),
        svg_document(
            1920,
            1080,
            r#"<path d="M 960 0 V 1080" stroke="red" stroke-width="1900" stroke-dasharray="1"/>"#,
        ),
        svg_document(1920, 1080, &circles.repeat(8)),
    ] {
        assert_eq!(svg_drawn(&accepted, (0, 0)).expect("drawn"), (1920, 1080));
    }
}

#[cfg(feature = "svg")]
#[test]
fn a_filter_primitive_costs_more_than_its_pixels() {
    use super::hostile::svg_small_noises;
    let too_costly = "drawing the SVG at 1920x1080 costs more than 256 times its canvas";
    for shapes in [100, 3900] {
        refused_as(
            svg_drawn(&svg_small_noises(1000, shapes), (0, 0)),
            too_costly,
        );
    }
    let floods = svg_small_noises(1000, 3900)
        .replace(r#"<feTurbulence baseFrequency=".05"/>"#, "<feFlood/>");
    refused_as(svg_drawn(&floods, (0, 0)), too_costly);
    for accepted in [
        svg_small_noises(10, 100),
        svg_document(
            1920,
            1080,
            r#"<filter id="n" x="0" y="0" width="1" height="1"><feTurbulence baseFrequency=".05" numOctaves="4"/></filter><rect width="1920" height="1080" filter="url(#n)"/>"#,
        ),
    ] {
        assert_eq!(svg_drawn(&accepted, (0, 0)).expect("drawn"), (1920, 1080));
    }
}

#[cfg(feature = "svg")]
#[test]
fn a_filter_length_past_what_resvg_holds_is_refused() {
    let filtered = |primitive: &str| {
        svg_document(
            4000,
            100,
            &format!(
                r#"<filter id="f" x="0" y="0" width="1" height="1">{primitive}</filter><rect width="4000" height="100" filter="url(#f)"/>"#
            ),
        )
    };
    for (primitive, says) in [
        (
            r#"<feGaussianBlur stdDeviation="2e6"/>"#,
            r#"feGaussianBlur in filter "f" more than 16384 pixels"#,
        ),
        (
            r#"<feGaussianBlur stdDeviation="0 16385"/>"#,
            "feGaussianBlur",
        ),
        (r#"<feDropShadow stdDeviation="1e9"/>"#, "feDropShadow"),
        (r#"<feMorphology radius="1e9"/>"#, "feMorphology"),
        (r#"<feMorphology radius="1e30 1"/>"#, "feMorphology"),
        (
            r#"<feTurbulence baseFrequency="1e7" numOctaves="3"/>"#,
            "feTurbulence in filter",
        ),
        (
            r#"<feTurbulence baseFrequency="1e9" stitchTiles="stitch"/>"#,
            "feTurbulence in filter",
        ),
    ] {
        refused_as(svg_drawn(&filtered(primitive), (0, 0)), says);
    }
    refused_as(
        svg_drawn(
            &svg_document(
                64,
                64,
                r#"<rect width="9" height="9" style="filter:blur(1e9px)"/>"#,
            ),
            (0, 0),
        ),
        "more than 16384 pixels",
    );
    for primitive in [
        r#"<feGaussianBlur stdDeviation="16384"/>"#,
        r#"<feTurbulence baseFrequency="0.9" numOctaves="10"/>"#,
    ] {
        assert_eq!(
            svg_drawn(&filtered(primitive), (0, 0)).expect("drawn"),
            (4000, 100)
        );
    }
    let small = svg_document(
        40,
        40,
        r#"<filter id="f"><feGaussianBlur stdDeviation="9000"/></filter><rect width="9" height="9" filter="url(#f)"/>"#,
    );
    assert_eq!(svg_drawn(&small, (0, 0)).expect("drawn"), (40, 40));
    refused_as(svg_drawn(&small, (80, 80)), "more than 16384 pixels");
}

#[cfg(feature = "svg")]
#[test]
fn a_region_too_large_to_multiply_is_refused_before_usvg_reads_it() {
    for (what, body) in [
        (
            "a mask",
            r#"<mask id="m" width="1e38" height="1e38"><path d="M0 0h9v9z"/></mask><rect width="64" height="64" mask="url(#m)"/>"#,
        ),
        (
            "a pattern",
            r#"<pattern id="m" width="1e38" height="1e38"><path d="M0 0h9v9z"/></pattern><rect width="64" height="64" fill="url(#m)"/>"#,
        ),
        (
            "a filter",
            r#"<filter id="m" width="1e38" height="1e38"><feFlood/></filter><rect width="64" height="64" filter="url(#m)"/>"#,
        ),
        (
            "a masked rectangle",
            r#"<mask id="m"><path d="M0 0h9v9z"/></mask><rect width="3.4e38" height="9" mask="url(#m)"/>"#,
        ),
    ] {
        let drawn = svg_drawn(&svg_document(64, 64, body), (0, 0));
        assert!(
            matches!(&drawn, Err(ExtensionError::Budget(says)) if says.contains("1e15")),
            "{what}: {drawn:?}"
        );
    }
    let large = svg_document(64, 64, r#"<rect y="70" width="1e15" height="9"/>"#);
    refused_as(svg_drawn(&large, (0, 0)), "places");
    let noise = svg_document(
        64,
        64,
        r#"<linearGradient id="g" gradientTransform="matrix(2,-1.6e-32,0,2,0,0)"><stop/><stop offset="1"/></linearGradient><rect width="9" height="9" fill="url(#g)"/>"#,
    );
    svg_drawn(&noise, (0, 0)).expect("a matrix with rounding noise opens");
}

#[cfg(feature = "svg")]
#[test]
fn a_region_that_rounds_to_nothing_far_from_the_start_is_refused() {
    let patterned = |x: &str| {
        svg_document(
            64,
            64,
            &format!(
                r#"<pattern id="p" width=".25" height=".25"><circle r="2"/></pattern><rect x="{x}" width="200" height="9" fill="url(#p)"/>"#
            ),
        )
    };
    refused_as(
        svg_drawn(&patterned("2147483648"), (0, 0)),
        "`rect` more than 16777216 from 0",
    );
    svg_drawn(&patterned("200000"), (0, 0)).expect("drawn");
}

#[cfg(feature = "svg")]
#[test]
fn a_stroke_too_wide_or_a_curve_too_large_to_be_stroked_is_refused_before_usvg_reads_it() {
    let too_slow = "its widest strokes on curves";
    for body in [
        r#"<circle r="1e9" stroke="red" stroke-width="2147483648"/>"#.to_owned(),
        r#"<path d="M1 2C3 4 5 6 7 1e9" stroke="red" style="stroke-width:1e8"/>"#.to_owned(),
        r#"<style>path { stroke: red; stroke-width: 20000in }</style><path d="M1 2a3 4 5 0 0 7 8"/>"#
            .to_owned(),
        r#"<ellipse rx="1e7" ry="9" stroke="red" stroke-width="1e6"/>"#.repeat(99),
        r#"<path d="M1 2q9 9 1e7 9t9 9" stroke="red" stroke-width="1e6"/>"#.repeat(199),
    ] {
        refused_as(svg_drawn(&svg_document(64, 64, &body), (0, 0)), too_slow);
    }
    let dots = r#"<circle cx="9000000" cy="9000000" r="2000" stroke="red" stroke-width="1000"/>"#;
    for body in [
        r#"<line x2="9" stroke="red" stroke-width="1e5"/>"#.to_owned(),
        r#"<circle cy="9" r="9" stroke="red" stroke-width="1e5"/>"#.to_owned(),
        format!(r#"<g transform="scale(.000006)">{}</g>"#, dots.repeat(1000)),
    ] {
        svg_drawn(&svg_document(64, 64, &body), (0, 0)).expect("drawn");
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_whose_style_rules_cost_more_than_half_the_reading_budget_to_match_is_refused() {
    // usvg matches the rules again after the metered pass, so each pass gets half the budget.
    let document = svg_document(
        1920,
        1080,
        &format!(
            "<style>x g g g rect{{fill:red}}</style>{}{}{}",
            "<g>".repeat(100),
            r#"<rect width="1" height="1"/>"#.repeat(10),
            "</g>".repeat(100)
        ),
    );
    refused_as(
        svg_drawn(&document, (0, 0)),
        "reading the SVG takes more than",
    );
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_text_is_charged_for_its_layout_with_or_without_a_font() {
    let text = |chars: usize| {
        let words: String = (0..chars)
            .map(|at| if at % 6 == 5 { ' ' } else { 'a' })
            .collect();
        svg_document(
            1920,
            1080,
            &format!(
                r#"<text x="2" y="16" font-family="DejaVu Sans" font-size="16">{words}</text>"#
            ),
        )
    };
    let font: Arc<[u8]> = std::fs::read(corpus("../../fonts/Alpha2Fixture.ttf"))
        .expect("font")
        .into();
    let open = |document: &str, fonts: Vec<Arc<[u8]>>| {
        Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(document.as_bytes())),
                Arc::new(Files {
                    files: HashMap::new(),
                    fonts,
                }),
            )
            .map(|mut source| source.render(ms(0), (0, 0)).map(drop))
    };
    let paragraph = text(2000);
    assert!(matches!(
        open(&paragraph, vec![Arc::clone(&font)]),
        Ok(Ok(()))
    ));
    assert_eq!(svg_drawn(&paragraph, (0, 0)).expect("drawn"), (1920, 1080));
    // 200 kB lays out in about 10 s and 2 MiB in about 20 minutes.
    for chars in [200_000, 2 << 20] {
        let document = text(chars);
        refused_as(svg_drawn(&document, (0, 0)), "SVG");
        assert!(
            matches!(
                open(&document, vec![Arc::clone(&font)]),
                Err(ExtensionError::Budget(_))
            ),
            "{chars} characters with a font"
        );
    }
}

#[cfg(feature = "svg")]
fn refused_as_ring(result: Result<(u32, u32), ExtensionError>, what: &str) {
    match result {
        Err(ExtensionError::Malformed(message)) if message.contains("refers to itself") => {}
        other => panic!("{what}: expected a refused ring, got {other:?}"),
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reference_ring_that_usvg_would_cut_is_refused_too() {
    for link in SvgLink::ALL {
        for links in [1, 2] {
            refused_as_ring(
                svg_drawn(&svg_reference_chain(link, links, true), (0, 0)),
                &format!("{link:?} x {links}"),
            );
        }
    }
    // A clip path's content takes no paint, so usvg draws this; it is a ring all the same.
    let mixed = svg_document(
        10,
        10,
        r#"<pattern id="p" width="1" height="1"><rect width="1" height="1" mask="url(#m)"/></pattern><mask id="m"><rect width="1" height="1" clip-path="url(#c)"/></mask><clipPath id="c"><rect width="1" height="1" fill="url(#p)"/></clipPath><rect width="5" height="5" fill="url(#p)"/>"#,
    );
    refused_as_ring(svg_drawn(&mixed, (0, 0)), "pattern, mask, clip path");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reference_ring_is_refused_before_it_overflows_the_stack() {
    for link in SvgLink::ALL {
        for links in [3, 4] {
            refused_as_ring(
                svg_drawn(&svg_reference_chain(link, links, true), (0, 0)),
                &format!("{link:?} x {links}"),
            );
        }
    }
    // The pattern's content inherits the fill that names it.
    let inherited = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" fill="url(#p)"><pattern id="p" width="1" height="1"><rect width="1" height="1"/></pattern><rect width="5" height="5"/></svg>"#;
    refused_as_ring(svg_drawn(inherited, (0, 0)), "inherited fill");
    let crossed = svg_document(
        10,
        10,
        r#"<mask id="m"><rect width="1" height="1" fill="url(#p)"/></mask><pattern id="p" width="1" height="1"><rect width="1" height="1" mask="url(#m)"/></pattern><rect width="5" height="5" fill="url(#p)"/>"#,
    );
    refused_as_ring(svg_drawn(&crossed, (0, 0)), "pattern and mask");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_gradient_or_pattern_template_ring_is_refused_before_it_loops() {
    for element in ["linearGradient", "radialGradient", "pattern"] {
        let document = svg_document(
            10,
            10,
            &format!(
                r##"<{element} id="a" href="#b"/><{element} id="b" xlink:href="#c"/><{element} id="c" href="#b"/><rect width="5" height="5" fill="url(#a)"/>"##
            ),
        );
        refused_as_ring(svg_drawn(&document, (0, 0)), element);
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reference_chain_nests_four_levels_a_link() {
    use crate::svg::{MAX_NESTING, REFERENCE_LEVELS};
    // The svg element is level 0 and the drawn rectangle 1; each link adds the referenced
    // element and its rectangle.
    let longest = (MAX_NESTING - 2) / (REFERENCE_LEVELS + 1);
    for link in [SvgLink::Fill, SvgLink::Mask, SvgLink::ClipPath] {
        assert_eq!(
            svg_drawn(&svg_reference_chain(link, longest, false), (0, 0)).expect("drawn"),
            (10, 10),
            "{link:?} x {longest}"
        );
        refused_as(
            svg_drawn(&svg_reference_chain(link, longest + 1, false), (0, 0)),
            "nest more than 256 deep",
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_whose_masks_double_per_level_is_refused_at_open() {
    // 4096 masked rectangles still convert and draw.
    assert_eq!(
        svg_drawn(&svg_doubling_masks(12), (0, 0)).expect("drawn"),
        (10, 10)
    );
    for levels in [20, 40] {
        let started = std::time::Instant::now();
        refused_as(svg_drawn(&svg_doubling_masks(levels), (0, 0)), "SVG");
        assert!(started.elapsed().as_secs_f64() < 5.0, "{levels} levels");
    }
}

#[cfg(all(feature = "latex", feature = "pdf"))]
#[test]
fn generated_svg_paints_its_background_under_and_opacity_over() {
    use crate::VisualSource as _;
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><rect width="1" height="1" fill="#ff0000"/></svg>"##;
    let mut source = crate::svg::open_document(svg, &NoResources)
        .expect("open")
        .with_background(alpha2_model::Rgba::new(1.0, 1.0, 1.0, 0.5))
        .with_opacity(0.5);
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    // Half-white paper under opaque red, then all halved: red 255 and white 128 become 128 and 64.
    assert_eq!(
        frame.pixels.rgba8().expect("rgba8"),
        [128, 0, 0, 128, 64, 64, 64, 64]
    );
}

#[cfg(feature = "latex")]
#[test]
fn generated_svg_can_widen_to_ink_past_its_own_size() {
    use crate::VisualSource as _;
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect x="-1.5" y="0" width="7" height="1" fill="#fff"/></svg>"##;
    let mut source = crate::svg::open_document(svg, &NoResources)
        .expect("open")
        .including_ink()
        .expect("widened");
    assert_eq!((source.report().width, source.report().height), (8, 2));
    let frame = source.render(ms(0), (0, 0)).expect("frame");
    let row = &frame.pixels.rgba8().expect("rgba8")[..8 * 4];
    let alphas = row.chunks(4).map(|pixel| pixel[3]).collect::<Vec<_>>();
    assert_eq!(alphas, [128, 255, 255, 255, 255, 255, 255, 128]);
}

#[cfg(feature = "svg")]
fn svg_opened(document: &str) -> Result<(u32, u32), ExtensionError> {
    let source = Registry::with_defaults().open(
        &ProviderSource::Svg,
        Some(Arc::from(document.as_bytes())),
        Arc::new(NoResources),
    )?;
    Ok((source.report().width, source.report().height))
}

#[cfg(feature = "svg")]
#[test]
fn a_filter_nested_in_a_layer_left_of_the_canvas_is_counted_where_resvg_draws_it() {
    let filtered = |x: i32, body: &str| {
        svg_document(
            1920,
            1080,
            &format!(
                r#"<filter id="f" filterUnits="userSpaceOnUse" x="{x}" y="0" width="3800" height="1080"><feMorphology operator="dilate" radius="400"/></filter>{}"#,
                body.replace(
                    "{blue}",
                    &format!(
                        r#"<rect x="{x}" width="3800" height="1080" fill="blue" filter="url(#f)"/>"#
                    )
                )
            ),
        )
    };
    // resvg draws the nested layer here, inside the root window.
    refused_as(svg_opened(&filtered(-3840, "{blue}")), "feMorphology");
    // The parent layer starts at -3840, so resvg draws the child 3840 pixels further right.
    refused_as(
        svg_opened(&filtered(
            -7680,
            r#"<g opacity="0.5"><rect width="1920" height="1080" fill="red"/>{blue}</g>"#,
        )),
        "feMorphology",
    );
}

#[cfg(feature = "svg")]
const MORPHOLOGY_FILTER: &str = r#"<filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="1920" height="1080"><feMorphology operator="dilate" radius="400"/></filter>"#;

#[cfg(feature = "svg")]
#[test]
fn a_pattern_in_a_layer_nested_left_of_the_canvas_is_counted_in_its_own_tile() {
    let document = svg_document(
        1920,
        1080,
        &format!(
            r#"{MORPHOLOGY_FILTER}<pattern id="p" patternUnits="userSpaceOnUse" width="1920" height="1080"><rect width="1920" height="1080" fill="blue" filter="url(#f)"/></pattern><g opacity="0.5"><rect width="1920" height="1080" fill="red"/><g opacity="0.5"><rect x="-7680" width="3800" height="1080" fill="url(#p)"/></g></g>"#
        ),
    );
    refused_as(svg_opened(&document), "feMorphology");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_image_in_a_layer_left_of_the_canvas_is_counted_around_its_own_canvas() {
    use base64::Engine as _;
    let inner = r#"<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080"><filter id="f" filterUnits="userSpaceOnUse" x="-3840" y="0" width="3800" height="1080"><feMorphology operator="dilate" radius="400"/></filter><rect x="-3840" width="3800" height="1080" fill="blue" filter="url(#f)"/></svg>"#;
    let document = svg_document(
        1920,
        1080,
        &format!(
            r#"<g opacity="0.5"><rect width="1920" height="1080" fill="red"/><image x="-3840" width="1920" height="1080" href="data:image/svg+xml;base64,{}"/></g>"#,
            base64::engine::general_purpose::STANDARD.encode(inner)
        ),
    );
    refused_as(svg_opened(&document), "feMorphology");
}

#[cfg(feature = "svg")]
#[test]
fn a_filter_nested_in_a_layer_inside_the_canvas_still_opens() {
    let document = svg_document(
        1920,
        1080,
        r#"<filter id="f"><feGaussianBlur stdDeviation="4"/></filter><g opacity="0.5"><rect width="1920" height="1080" fill="red"/><g opacity="0.5"><rect x="100" width="800" height="600" fill="blue" filter="url(#f)"/></g></g>"#,
    );
    assert_eq!(svg_opened(&document).expect("opens"), (1920, 1080));
}

#[cfg(feature = "svg")]
#[test]
fn a_gradient_of_many_stops_is_refused_or_drawn_about_as_fast_as_two_stops() {
    use std::fmt::Write as _;
    let gradient = |stops: usize| {
        let mut body = String::from(r#"<linearGradient id="g">"#);
        for at in 0..stops {
            let _ = write!(
                body,
                r#"<stop offset="{:.6}" stop-color="{}"/>"#,
                at as f64 / (stops - 1) as f64,
                if at % 2 == 0 { "red" } else { "blue" }
            );
        }
        body.push_str(r#"</linearGradient><rect width="1920" height="1080" fill="url(#g)"/>"#);
        svg_document(1920, 1080, &body)
    };
    let timed = |document: &str| {
        let start = std::time::Instant::now();
        let drawn = svg_drawn(document, (0, 0));
        (drawn, start.elapsed())
    };
    let (two, two_took) = timed(&gradient(2));
    two.expect("two stops draw");
    let (many, many_took) = timed(&gradient(20_000));
    if matches!(many, Err(ExtensionError::Budget(_))) {
        return;
    }
    many.expect("many stops draw");
    assert!(
        many_took < two_took * 10,
        "20,000 stops took {many_took:?} against {two_took:?} for 2"
    );
}

#[cfg(feature = "svg")]
#[test]
fn a_hundred_canvas_fills_of_a_twelve_stop_gradient_open() {
    use std::fmt::Write as _;
    let mut body = String::from(r#"<linearGradient id="g">"#);
    for at in 0..12 {
        let _ = write!(
            body,
            r#"<stop offset="{}" stop-color="red"/>"#,
            f64::from(at) / 11.0
        );
    }
    body.push_str("</linearGradient>");
    body.push_str(&r#"<rect width="1920" height="1080" fill="url(#g)"/>"#.repeat(100));
    assert!(svg_opened(&svg_document(1920, 1080, &body)).is_ok());
}

#[cfg(feature = "svg")]
#[test]
fn a_chain_of_masks_is_held_to_the_nesting_limit_in_every_spelling() {
    let nested = "nest more than 256 deep";
    let plain = |m: usize| format!(r#"mask="url(#m{m})""#);
    refused_as(svg_drawn(&svg_mask_chain(300, plain), (0, 0)), nested);
    let quoted = svg_drawn(
        &svg_mask_chain(300, |m| format!(r#"mask="url(' #m{m}')""#)),
        (0, 0),
    );
    let decoy = svg_drawn(
        &svg_mask_chain(300, |m| format!(r#"z:mask="none" mask="url(#m{m})""#)),
        (0, 0),
    );
    refused_as(quoted, nested);
    refused_as(decoy, nested);
}

#[cfg(feature = "svg")]
#[test]
fn a_long_chain_of_masks_does_not_overflow_the_stack() {
    refused_as(
        svg_drawn(
            &svg_mask_chain(5000, |m| format!(r#"mask="url(' #m{m}')""#)),
            (0, 0),
        ),
        "nest more than 256 deep",
    );
}

#[cfg(feature = "svg")]
#[test]
fn a_deep_chain_of_patterns_is_refused() {
    assert_eq!(
        svg_opened(&svg_nested_patterns(14)).expect("opens"),
        (100, 100)
    );
    for levels in [18, 20] {
        refused_as(
            svg_opened(&svg_nested_patterns(levels)),
            "the SVG converts to",
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn a_pattern_that_refers_to_itself_from_a_group_is_refused() {
    refused_as_ring(svg_opened(&svg_self_referencing_pattern(1)), "one group");
    refused_as_ring(
        svg_opened(&svg_self_referencing_pattern(20_000)),
        "20,000 groups",
    );
    let through = |inner: &str, outside: &str| {
        svg_opened(&svg_document(
            10,
            10,
            &format!(
                r#"<pattern id="p" width="1" height="1">{inner}</pattern><g id="x">{outside}</g><mask id="m"><g mask="url(#x)"/></mask>"#
            ),
        ))
    };
    refused_as_ring(
        through(r##"<use href="#x"/>"##, r#"<g fill="url(#p)"/>"#),
        "a group that is copied",
    );
    refused_as_ring(
        through(r#"<g fill="url(#x)"/>"#, r#"<g fill="url(#p)"/>"#),
        "a group that names another",
    );
    refused_as_ring(through("", r#"<g mask="url(#m)"/>"#), "a mask");
    refused_as_ring(
        svg_opened(&svg_document(
            10,
            10,
            r#"<g id="x"><pattern id="p" width="1" height="1"><g fill="url(#x)"/></pattern><g fill="url(#p)"/></g>"#,
        )),
        "a group around the pattern",
    );
    through("", r#"<path id="x" fill="url(#x)" d="M0 0h1"/>"#).expect("a path is no pattern");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_is_charged_for_each_pair_of_a_gradient_and_its_use() {
    let gradients = |count: usize| {
        let body = (0..count).fold(String::new(), |body, at| {
            body + &format!(
                r#"<linearGradient id="g{at}"><stop/><stop offset="1"/></linearGradient><rect width="1" height="1" fill="url(#g{at})"/>"#
            )
        });
        svg_opened(&svg_document(10, 10, &body))
    };
    assert!(gradients(20_000).is_ok());
    refused_as(gradients(100_000), "reading the SVG takes more than");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_is_charged_for_what_usvg_searches_for_references_back() {
    let named = |links, elements| svg_opened(&svg_links_back(links, elements));
    assert!(named(1_000, 1_000).is_ok());
    refused_as(named(10_000, 10_000), "reading the SVG takes more than");
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_filter_is_charged_for_each_pair_of_an_input_and_a_result() {
    let filter = |primitives| svg_opened(&svg_filter_results(primitives));
    assert!(filter(100).is_ok());
    refused_as(filter(20_000), "reading the SVG takes more than");
}

#[cfg(feature = "svg")]
#[test]
#[ignore = "timing: run alone in release"]
fn a_filter_of_ten_thousand_results_is_checked_in_time() {
    let results = (0..10_000).fold(String::new(), |body, at| {
        body + &format!(r#"<feOffset in="{:050}" result="{at:050}"/>"#, 0)
    });
    let text = svg_document(
        1,
        1,
        &format!(
            r#"<filter id="f">{results}</filter><rect width="1" height="1" filter="url(#f)"/>"#
        ),
    );
    let started = std::time::Instant::now();
    let _ = svg_opened(&text);
    let took = started.elapsed();
    assert!(took.as_secs_f64() < 0.1, "{took:?}");
}

#[cfg(feature = "svg")]
fn svg_of_paths(paths: usize) -> Arc<[u8]> {
    let path = r#"<path d="M0 0 l1 0 l0 1 l1 0 l0 1 l1 0 l0 1 l1 0" fill="red"/>"#;
    Arc::from(svg_document(100, 100, &path.repeat(paths)).as_bytes())
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_reports_more_for_more_paths() {
    let held = |paths: usize| {
        Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(svg_of_paths(paths)),
                Arc::new(NoResources),
            )
            .expect("opens")
            .resident_bytes()
    };
    assert!(held(1) < 100_000);
    assert!(held(100_000) >= 30_000_000);
}

#[cfg(all(feature = "svg", target_os = "linux"))]
#[test]
#[ignore = "measures the process: run alone in release"]
fn an_svg_reports_the_tree_it_holds() {
    let resident_kib = || {
        let status = std::fs::read_to_string("/proc/self/status").expect("status");
        let line = status.lines().find(|line| line.starts_with("VmRSS:"));
        let kib = line.and_then(|line| line.split_whitespace().nth(1));
        kib.and_then(|kib| kib.parse::<usize>().ok()).expect("kib")
    };
    let file = svg_of_paths(100_000);
    let before = resident_kib();
    let mut source = Registry::with_defaults()
        .open(&ProviderSource::Svg, Some(file), Arc::new(NoResources))
        .expect("opens");
    source.render(ms(0), (100, 100)).expect("draws");
    let grew = resident_kib().saturating_sub(before);
    let reported = source.resident_bytes() / 1024;
    assert!(
        reported * 2 > grew && reported < 2 * grew + 10_000,
        "{reported} KiB reported, {grew} KiB held"
    );
}

#[cfg(feature = "svg")]
#[test]
fn a_tref_is_charged_for_the_characters_it_copies() {
    let copied = |chars: usize, text: &str| {
        svg_document(
            100,
            20,
            &format!(
                r#"<defs><g id="t">{}<title>b</title></g></defs>{text}"#,
                "a".repeat(chars)
            ),
        )
    };
    let copy = r##"<text y="10" font-family="DejaVu Sans"><tref xlink:href="#t"/></text>"##;
    refused_as(
        svg_opened(&copied(100_000, copy)),
        "reading the SVG takes more than",
    );
    svg_opened(&copied(100_000, r##"<g><tref xlink:href="#t"/></g>"##))
        .expect("usvg leaves a tref outside a text out");
    let font: Arc<[u8]> = std::fs::read(corpus("../../fonts/Alpha2Fixture.ttf"))
        .expect("font")
        .into();
    let drawn = |document: &str| {
        let resolver = Files {
            files: HashMap::new(),
            fonts: vec![Arc::clone(&font)],
        };
        let mut source = Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(Arc::from(document.as_bytes())),
                Arc::new(resolver),
            )
            .expect("opens");
        let frame = source.render(ms(0), (0, 0)).expect("draws");
        frame.pixels.rgba8().expect("rgba8").to_vec()
    };
    let copy = drawn(&copied(1_000, copy));
    assert!(copy.iter().any(|&channel| channel > 0));
    let text = format!(
        r#"<text y="10" font-family="DejaVu Sans">{}b</text>"#,
        "a".repeat(1_000)
    );
    assert_eq!(copy, drawn(&copied(0, &text)));
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_without_text_asks_for_no_fonts() {
    struct Counting(std::sync::atomic::AtomicUsize);

    impl ResourceResolver for Counting {
        fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
            Err(ExtensionError::MissingResource(locator.to_owned()))
        }

        fn fonts(&self) -> Vec<Arc<[u8]>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Vec::new()
        }
    }

    let asked = |body: &str| {
        let resolver = Arc::new(Counting(std::sync::atomic::AtomicUsize::new(0)));
        let document = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">{body}</svg>"#
        );
        Registry::with_defaults()
            .open(
                &ProviderSource::Svg,
                Some(document.into_bytes().into()),
                Arc::clone(&resolver) as crate::SharedResolver,
            )
            .expect("open");
        resolver.0.load(std::sync::atomic::Ordering::Relaxed)
    };
    assert_eq!(asked(r#"<rect width="9" height="9"/>"#), 0);
    let text = r#"<text y="9" font-family="Nope">A</text>"#;
    assert_eq!(asked(&format!("{text}{text}")), 1);
}

#[cfg(feature = "svg")]
fn svg_source(document: &str) -> Box<dyn crate::VisualSource> {
    Registry::with_defaults()
        .open(
            &ProviderSource::Svg,
            Some(document.as_bytes().into()),
            Arc::new(NoResources),
        )
        .expect("opens")
}

#[cfg(feature = "svg")]
fn svg_unread(body: &str) -> Vec<(String, String, usize)> {
    unread_in(&svg_document(40, 40, body))
}

#[cfg(feature = "svg")]
fn unread_in(document: &str) -> Vec<(String, String, usize)> {
    svg_source(document)
        .report()
        .diagnostics
        .iter()
        .map(|diagnostic| match diagnostic {
            Diagnostic::UnsupportedFeature {
                feature,
                path,
                count,
            } => (feature.clone(), path.clone(), *count),
            other => panic!("{other:?}"),
        })
        .collect()
}

#[cfg(feature = "svg")]
#[test]
fn a_value_of_an_svg_that_is_passed_over_is_reported_with_its_place() {
    for (body, feature, path, count) in [
        (
            r#"<style>:root{--k:#0ff} .v{fill:var(--k,#f0f)}</style><g/><g><rect class="v"/><rect class="v"/></g>"#,
            "CSS variables",
            "/svg/g[2]/rect[1]",
            2,
        ),
        (
            r#"<rect fill="oklch(0.7 0.2 150)"/><rect style="fill:lab(50% 0 0)"/>"#,
            "lab, lch, oklab and oklch colors",
            "/svg/rect[1]",
            2,
        ),
        (
            r#"<linearGradient><stop/><stop stop-color="color(display-p3 1 0 0)"/></linearGradient>"#,
            "color() and color-mix() colors",
            "/svg/linearGradient[1]/stop[2]",
            1,
        ),
        (
            r#"<path d="M0 0" stroke="url(other.svg#paint)"/>"#,
            "paints of another document",
            "/svg/path[1]",
            1,
        ),
        (
            r#"<use href="other.svg#part"/>"#,
            "parts of another document",
            "/svg/use[1]",
            1,
        ),
        (
            r#"<rect style="transform:rotate(calc(1turn / 8))"/>"#,
            "CSS units and functions in transform",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<rect style="rotate:45deg"/>"#,
            "CSS transform properties other than transform",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<rect style="width:calc(5px + 5px)"/>"#,
            "geometry in CSS",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<rect style="clip-path:circle(50px at 100px 100px)"/><rect clip-path="inset(20px)"/>"#,
            "CSS shapes in clip-path",
            "/svg/rect[1]",
            2,
        ),
        (
            r#"<rect style="mask:linear-gradient(red, blue)"/>"#,
            "CSS pictures in mask",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<rect style="stroke-width:calc(5px + 5px)"/>"#,
            "calc() and functions like it",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<text font-size="2rem"> </text>"#,
            "lengths in units past CSS 2",
            "/svg/text[1]",
            1,
        ),
        (
            r#"<rect vector-effect="non-scaling-stroke"/>"#,
            "vector-effect",
            "/svg/rect[1]",
            1,
        ),
        (
            r#"<rect style="animation:spin 1s"/>"#,
            "CSS animations",
            "/svg/rect[1]",
            1,
        ),
    ] {
        assert_eq!(
            svg_unread(body),
            [(feature.to_owned(), path.to_owned(), count)],
            "{body}"
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_element_or_rule_of_an_svg_that_is_passed_over_is_reported_with_its_place() {
    for (body, feature, path, count) in [
        (
            r"<circle><set/><animate><g/></animate></circle>",
            "animation elements",
            "/svg/circle[1]/set[1]",
            2,
        ),
        (
            r#"<foreignObject><p xmlns="http://www.w3.org/1999/xhtml">a</p></foreignObject>"#,
            "foreignObject elements",
            "/svg/foreignObject[1]",
            1,
        ),
        (
            r"<style>rect:nth-child(2), g, rect:not(.k) { stroke: red }</style>",
            "CSS selectors past CSS 2",
            "/svg/style[1]",
            2,
        ),
        (
            r"<style/><style>@media screen { rect { fill: red } }</style>",
            "@media rules",
            "/svg/style[2]",
            1,
        ),
        (
            r#"<style>@import url("a.css");</style>"#,
            "@import rules",
            "/svg/style[1]",
            1,
        ),
        (
            r#"<text style="font:12px/1.5 Arial;fill:red"> </text>"#,
            "styles after one the CSS reader stops at",
            "/svg/text[1]",
            2,
        ),
        (
            r#"<g style="--a:1;fill:red;stroke:red"/>"#,
            "styles after one the CSS reader stops at",
            "/svg/g[1]",
            2,
        ),
    ] {
        assert_eq!(
            svg_unread(body),
            [(feature.to_owned(), path.to_owned(), count)],
            "{body}"
        );
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_the_reader_reads_as_written_reports_nothing() {
    for body in [
        r#"<title>t</title><desc>d</desc><metadata><r xmlns="urn:r"/></metadata><script>s</script><view/>"#,
        r#"<switch><foreignObject requiredExtensions="http://ns.adobe.com/AdobeIllustrator/10.0/"/><g/></switch>"#,
        r#"<style>@charset "utf-8"; @namespace "a"; @font-face { font-family: a } @keyframes k { to { fill: red } }</style>"#,
        r"<style>@media (prefers-color-scheme: dark) { rect { fill: #fff } } @media print { rect { fill: #000 } }</style>",
        r#"<style>:root { --unused: 1 } .a:hover, .a:focus-visible { fill: red } rect:first-child, g > .b + [c="d"] { fill: #0a0 !important }</style><rect class="a"/>"#,
        r"<style>/* no */ .unused { fill: oklch(1 0 0) } svg { width: 100%; height: auto; background: none }</style><rect/>",
        r#"<rect style="fill:#f00;stroke:none;fill-opacity:1;-inkscape-stroke:none;enable-background:new 0 0 9 9;font-family:'A B', serif;line-height:125%;"/>"#,
        r#"<rect fill="rgb(100%,50%,0%)" stroke="hsla(120,100%,25%,.5)" style="color:currentColor;mix-blend-mode:screen;opacity:50%"/>"#,
        r#"<rect fill="url(#none) red" stroke="context-stroke" filter="url(#none) blur(2)" clip-path="url(#c)" mask="none"/>"#,
        r#"<rect style="transform:translate(5,5) rotate(20);transform-origin:90px 90px;transform-box:view-box"/>"#,
        r#"<rect style="fill:oklch(1 0 0);fill:red" fill="lab(1 1 1)"/><rect fill="" transform="rotate(10deg)"/>"#,
        r#"<text style="font:italic bold 12px Arial;letter-spacing:normal" font-size="larger"> </text>"#,
        r#"<z:foreignObject xmlns:z="urn:z"/><rect x="1" width="2" rx="auto" stroke-dasharray="1 2%"/>"#,
    ] {
        assert_eq!(svg_unread(body), [], "{body}");
    }
}

#[cfg(feature = "svg")]
#[test]
fn the_features_of_svg_images_are_counted_with_their_places_in_them() {
    let inner = svg_document(9, 9, r#"<g/><g><rect fill="lch(1 1 1)"/></g>"#);
    assert_eq!(
        unread_in(&svg_nested_images(&inner, 3)),
        [(
            "lab, lch, oklab and oklch colors".to_owned(),
            "/svg/g[2]/rect[1]".to_owned(),
            3
        )]
    );
}
