//! Hostile documents for the provider tests and the fuzz seeds. Self-contained, because
//! `examples/hostile_seeds.rs` includes this file by path.

pub(crate) type Seeds = Vec<(&'static str, Vec<u8>)>;

/// Documents just past, and some just below, the limits of the provider the fuzz `target` runs.
pub(crate) fn seeds(target: &str) -> Seeds {
    match target {
        #[cfg(feature = "svg")]
        "extension_svg" => svg_seeds(),
        #[cfg(feature = "animated-image")]
        "extension_animated" => animated_seeds(),
        #[cfg(feature = "exr")]
        "extension_exr" => exr_seeds(),
        #[cfg(feature = "pdf")]
        "extension_pdf" => pdf_seeds(),
        #[cfg(feature = "lottie")]
        "extension_lottie" => lottie_seeds(),
        _ => Vec::new(),
    }
}

#[cfg(feature = "svg")]
fn svg_seeds() -> Seeds {
    let rings = SvgLink::ALL.map(|link| {
        let name = match link {
            SvgLink::Fill => "ring-fill.svg",
            SvgLink::Stroke => "ring-stroke.svg",
            SvgLink::StyleSheet => "ring-style-sheet.svg",
            SvgLink::StyleAttribute => "ring-style-attribute.svg",
            SvgLink::Mask => "ring-mask.svg",
            SvgLink::ClipPath => "ring-clip-path.svg",
            SvgLink::FeImage => "ring-feimage.svg",
        };
        (name, svg_reference_chain(link, 3, true).into_bytes())
    });
    let mut seeds = vec![
        (
            "mask-chain.svg",
            svg_reference_chain(SvgLink::Mask, 400, false).into(),
        ),
        (
            "quoted-mask-chain.svg",
            svg_mask_chain(5000, |mask| format!(r#"mask="url(' #m{mask}')""#)).into(),
        ),
        ("nested-patterns.svg", svg_nested_patterns(20).into()),
        (
            "self-referencing-pattern.svg",
            svg_self_referencing_pattern(100).into(),
        ),
        ("doubling-masks.svg", svg_doubling_masks(22).into()),
        ("dashed-copies.svg", svg_dashed_copies(100, 100).into()),
        ("dense-zigzag.svg", svg_dense_zigzag(70_000).into()),
        ("outline.svg", svg_outline(50_000).into()),
        (
            "entity-attribute.svg",
            svg_entity_attribute(100_000, 255, 100).into(),
        ),
        (
            "entity-elements.svg",
            svg_entity_elements(1000, 10_000).into(),
        ),
        (
            "nested-entity-elements.svg",
            svg_nested_entity_elements(100, 255, 400).into(),
        ),
        (
            "nested-images.svg",
            svg_nested_images(&svg_entity_elements(1000, 10_000), 2).into(),
        ),
    ];
    seeds.extend(rings);
    seeds.extend(svg_copy_seeds());
    seeds
}

/// Documents small in text whose copies or pairs are many.
#[cfg(feature = "svg")]
fn svg_copy_seeds() -> Seeds {
    vec![
        ("links-back-1000.svg", svg_links_back(1000, 1000).into()),
        (
            "links-back-10000.svg",
            svg_links_back(10_000, 10_000).into(),
        ),
        ("filter-results-100.svg", svg_filter_results(100).into()),
        (
            "filter-results-20000.svg",
            svg_filter_results(20_000).into(),
        ),
        (
            "pattern-copies-100.svg",
            svg_pattern_copies(100, 100).into(),
        ),
        (
            "pattern-copies-3000.svg",
            svg_pattern_copies(3000, 3000).into(),
        ),
        (
            "context-paints-100.svg",
            svg_context_paints(100, 100).into(),
        ),
        (
            "context-paints-3000.svg",
            svg_context_paints(3000, 3000).into(),
        ),
        (
            "inherited-dashes-100.svg",
            svg_inherited_dashes(100, 100).into(),
        ),
        (
            "inherited-dashes-20000.svg",
            svg_inherited_dashes(20_000, 20_000).into(),
        ),
        (
            "inherited-filters-10.svg",
            svg_inherited_filters(10, 10).into(),
        ),
        (
            "inherited-filters-3000.svg",
            svg_inherited_filters(3000, 3000).into(),
        ),
        (
            "copied-characters-1000.svg",
            svg_copied_characters(1000).into(),
        ),
        (
            "copied-characters-100000.svg",
            svg_copied_characters(100_000).into(),
        ),
        ("rule-copies-100.svg", svg_rule_copies(100, 100).into()),
        (
            "rule-copies-10000.svg",
            svg_rule_copies(10_000, 10_000).into(),
        ),
    ]
}

#[cfg(feature = "lottie")]
fn lottie_seeds() -> Seeds {
    vec![
        ("dense-mask.json", lottie_dense_mask(50_000)),
        ("dense-path.json", lottie_dense_path(50_000, &[])),
        (
            "dense-repeated.json",
            lottie_dense_path(10_000, &[1000, 49]),
        ),
        ("huge-ellipse.json", lottie_huge_ellipse(1e40)),
        ("image-layers.json", lottie_image_layers(190, 500)),
        ("missing-images.json", lottie_missing_images(32)),
        ("nested.json", lottie_nested_precompositions(32)),
        (
            "tiny-gradient.json",
            lottie_tiny_gradient(10_000, &[1000, 49]),
        ),
        (
            "trimmed-path.json",
            lottie_trimmed_path(1000, &[1000, 10], 1),
        ),
        (
            "trim-at-a-last-keyframe.json",
            lottie_trim_at_a_last_keyframe(1000),
        ),
        (
            "trimmed-endless-line.json",
            lottie_trimmed_line([-1e308, 1e308]),
        ),
        ("unpainted-paths.json", lottie_unpainted_paths(10_000, 500)),
        ("scenes-10.json", lottie_root(&lottie_scenes(10, 30), &[])),
        ("scenes-1.json", lottie_root(&lottie_scenes(1, 300), &[])),
        ("listing-1024.lottie", lottie_package_listing(1024)),
        ("listing-1025.lottie", lottie_package_listing(1025)),
    ]
}

#[cfg(feature = "pdf")]
fn pdf_seeds() -> Seeds {
    let mut seeds = vec![
        ("forms-1000.pdf", pdf_forms(1000, 3, PDF_RECTANGLE)),
        ("forms-46.pdf", pdf_forms(46, 3, PDF_RECTANGLE)),
        ("empty-forms-1000.pdf", pdf_forms(1000, 3, b"")),
        ("self-invoking-form.pdf", pdf_self_invoking_form()),
        ("image-draws.pdf", pdf_image_draws(900, false, true, 1000)),
        ("type3-glyphs.pdf", pdf_type3_glyphs(1000, 10_000)),
        ("content-bomb.pdf", pdf_content_bomb(40 << 20)),
        ("far-path.pdf", pdf_far_path()),
        ("nested-flate-forms.pdf", pdf_nested_flate_forms(2, 45)),
        (
            "forms-named-as-page-keys.pdf",
            pdf_named_forms(|_| "Parent".to_owned(), 2, 18, PDF_RECTANGLE),
        ),
        ("mask-2000.pdf", pdf_masked_image(2000)),
        ("mask-3000000000.pdf", pdf_masked_image(3_000_000_000)),
        ("contents-20.pdf", pdf_repeated_contents(20)),
        ("contents-40.pdf", pdf_repeated_contents(40)),
        ("stamps-20.pdf", pdf_shared_appearance(20)),
        ("stamps-300.pdf", pdf_shared_appearance(300)),
        ("path-fills.pdf", pdf_painted_path(1000, "f", 20)),
        ("path-strokes.pdf", pdf_painted_path(100_000, "S", 5000)),
        ("path-clips.pdf", pdf_painted_path(100_000, "W n", 60)),
        ("jbig2-globals-1k.pdf", pdf_jbig2_globals(1 << 10)),
        ("jbig2-globals-bomb.pdf", pdf_jbig2_globals(257 << 20)),
        ("table-1024.pdf", pdf_table_entries(1 << 10)),
        ("table-4194304.pdf", pdf_table_entries(1 << 22)),
        ("resources-100.pdf", pdf_shared_resources(20, 100)),
        ("resources-20000.pdf", pdf_shared_resources(2000, 20_000)),
        ("pages-256.pdf", pdf_doubling_pages(8)),
        ("pages-doubling.pdf", pdf_doubling_pages(60)),
        ("glyphs-filled.pdf", pdf_embedded_glyphs(0, 100)),
        ("glyphs-stroked.pdf", pdf_embedded_glyphs(1, 100_000)),
        ("nested-tiles.pdf", pdf_nested_tiles(250)),
        ("jbig2-references.pdf", pdf_jbig2_references(100_000)),
        (
            "jpx-palette.pdf",
            pdf_coded_image(
                "/Height 1 /BitsPerComponent 8 /Filter /JPXDecode",
                &jp2_with_palette(4000, 64),
                1,
            ),
        ),
        (
            "object-stream.pdf",
            pdf_of_object_streams(
                &[pdf_object_stream(&[
                    (10, b"<< /Type /Catalog /Pages 11 0 R >>"),
                    (11, b"<< /Type /Pages /Kids [12 0 R] /Count 1 >>"),
                    (12, b"<< /Type /Page /MediaBox [0 0 60 30] >>"),
                ])],
                &[(10, 1, 0), (11, 1, 1), (12, 1, 2)],
            ),
        ),
        (
            "jpx-60000.pdf",
            pdf_coded_image(
                "/Height 1 /BitsPerComponent 8 /Filter /JPXDecode",
                &j2k_codestream(60_000),
                1,
            ),
        ),
        (
            "jbig2-65535.pdf",
            pdf_coded_image(
                "/Height 1 /BitsPerComponent 1 /Filter /JBIG2Decode",
                &jbig2_page(65_535),
                1,
            ),
        ),
        (
            "ccitt-columns.pdf",
            pdf_coded_image(
                "/Height 30000 /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 1000000 >>",
                &[0, 0x10, 1, 0, 0x10, 1],
                1,
            ),
        ),
    ];
    seeds.extend(pdf_font_seeds());
    seeds
}

#[cfg(feature = "pdf")]
fn pdf_font_seeds() -> Seeds {
    vec![
        ("nested-charstrings.pdf", pdf_nested_charstrings(20_000)),
        ("repeated-charstring.pdf", pdf_repeated_charstring(100_000)),
        (
            "hidden-charstring.pdf",
            pdf_hidden_charstring(20_000, ["", ""], "A % comment\n"),
        ),
        (
            "uncounted-charstring.pdf",
            pdf_hidden_charstring(2000, ["% eexec eexec eexec eexec\n", ""], "A"),
        ),
        (
            "shared-font-program.pdf",
            pdf_shared_font_streams(400, 20 << 20, 0),
        ),
        (
            "shared-character-map.pdf",
            pdf_shared_font_streams(2000, 0, 2 << 20),
        ),
        (
            "endless-metrics.pdf",
            pdf_font_with_metrics("/W [0 4294967295 5]"),
        ),
        ("text-in-any-font.pdf", pdf_text_in_any_font(16 << 20, 4000)),
        ("cyclic-glyphs.pdf", pdf_cyclic_glyphs(400, 4)),
    ]
}

#[cfg(feature = "exr")]
fn exr_seeds() -> Seeds {
    let tile = |extra, chunks| ExrPart {
        width: 3840,
        height: 2160,
        extra,
        tiled: true,
        chunks,
    };
    let lines = ExrPart {
        width: 64,
        height: 32,
        extra: 40,
        tiled: false,
        chunks: ExrChunks::Zeros,
    };
    vec![
        ("tile-400.exr", exr_file(&[tile(400, ExrChunks::Empty)])),
        ("tile-4000.exr", exr_file(&[tile(4000, ExrChunks::Empty)])),
        (
            "tile-400-claim.exr",
            exr_file(&[tile(400, ExrChunks::Claim(2_000_000_000))]),
        ),
        ("lines-40.exr", exr_file(&[lines])),
        ("parts.exr", exr_file(&[lines, tile(400, ExrChunks::Empty)])),
        ("wrapping-b44.exr", exr_wrapping_b44()),
    ]
}

/// An SVG whose body repeats one entity of `per_entity` empty groups `references` times.
#[cfg(feature = "svg")]
pub(crate) fn svg_entity_elements(per_entity: usize, references: usize) -> String {
    format!(
        concat!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE svg [\n<!ENTITY b \"{}\">\n]>\n",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">{}</svg>\n"
        ),
        "<g/>".repeat(per_entity),
        "&b;".repeat(references)
    )
}

/// An SVG whose body repeats `&a;` `top` times, where `a` is `mid` references to an entity of
/// `per_entity` empty groups. The parser takes at most 255 references per top-level reference.
#[cfg(feature = "svg")]
pub(crate) fn svg_nested_entity_elements(per_entity: usize, mid: usize, top: usize) -> String {
    format!(
        concat!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE svg [\n<!ENTITY b \"{}\">\n<!ENTITY a \"{}\">\n]>\n",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">{}</svg>\n"
        ),
        "<g/>".repeat(per_entity),
        "&b;".repeat(mid),
        "&a;".repeat(top)
    )
}

/// An SVG with one attribute of `top` references to an entity of `mid` references to an entity
/// of `text` bytes.
#[cfg(feature = "svg")]
pub(crate) fn svg_entity_attribute(text: usize, mid: usize, top: usize) -> String {
    format!(
        concat!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE svg [\n<!ENTITY b \"{}\">\n<!ENTITY a \"{}\">\n]>\n",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\">",
            "<desc id=\"{}\"/></svg>\n"
        ),
        "x".repeat(text),
        "&b;".repeat(mid),
        "&a;".repeat(top)
    )
}

/// A 1920 x 1080 SVG that draws a 200,000-pixel line dashed every half pixel, `copies` times
/// through one group of `use` copies of `inner` copies.
#[cfg(feature = "svg")]
pub(crate) fn svg_dashed_copies(inner: usize, outer: usize) -> String {
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080"><defs>"#,
            r#"<path id="l" d="M -200000 5 H 1" stroke="red" stroke-dasharray="0.25"/>"#,
            r#"<g id="g">{}</g></defs>{}</svg>"#
        ),
        r##"<use href="#l"/>"##.repeat(inner),
        r##"<use href="#g"/>"##.repeat(outer)
    )
}

/// A 1920 x 1080 SVG of one filled zig-zag of `segments` segments inside a 1 x 1 box.
#[cfg(feature = "svg")]
pub(crate) fn svg_dense_zigzag(segments: usize) -> String {
    use std::fmt::Write as _;
    let mut path = String::from("M 100 100");
    for at in 0..segments {
        let x = 100.0 + f64::from(u32::try_from(at * 7919 % 1000).expect("small")) / 1000.0;
        let y = 100.0 + f64::from(u8::from(at % 2 == 1));
        let _ = write!(path, " L {x:.3} {y}");
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080"><path d="{path} Z" fill="red" fill-opacity=".5"/></svg>"#
    )
}

/// A 1920 x 1080 SVG of one filled polygon of `segments` vertices around the canvas.
#[cfg(feature = "svg")]
pub(crate) fn svg_outline(segments: usize) -> String {
    use std::fmt::Write as _;
    let mut path = String::new();
    for at in 0..segments {
        let turn = f64::from(u32::try_from(at).expect("small"))
            / f64::from(u32::try_from(segments).expect("small"))
            * std::f64::consts::TAU;
        let radius = 500.0 + 20.0 * f64::from(u8::from(at % 2 == 1));
        let command = if at == 0 { "M" } else { "L" };
        let _ = write!(
            path,
            "{command} {:.3} {:.3} ",
            960.0 + radius * turn.cos(),
            540.0 + radius * turn.sin()
        );
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080"><path d="{path}Z" fill="red" fill-opacity=".5"/></svg>"#
    )
}

/// An SVG that draws `inner` as `count` separate `data:` SVG images.
#[cfg(feature = "svg")]
pub(crate) fn svg_nested_images(inner: &str, count: usize) -> String {
    use base64::Engine as _;
    let image = format!(
        r#"<image width="8" height="8" href="data:image/svg+xml;base64,{}"/>"#,
        base64::engine::general_purpose::STANDARD.encode(inner)
    );
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">{}</svg>"#,
        image.repeat(count)
    )
}

/// How one link of an SVG reference chain names the next.
#[cfg(feature = "svg")]
#[derive(Clone, Copy, Debug)]
pub(crate) enum SvgLink {
    /// A pattern whose content fills with the next.
    Fill,
    /// A pattern whose content strokes with the next.
    Stroke,
    /// A pattern whose content a style sheet rule fills with the next.
    StyleSheet,
    /// A pattern whose content a `style` attribute fills with the next.
    StyleAttribute,
    Mask,
    ClipPath,
    /// A filter whose `feImage` draws an element filtered by the next.
    FeImage,
}

#[cfg(feature = "svg")]
impl SvgLink {
    pub(crate) const ALL: [Self; 7] = [
        Self::Fill,
        Self::Stroke,
        Self::StyleSheet,
        Self::StyleAttribute,
        Self::Mask,
        Self::ClipPath,
        Self::FeImage,
    ];
}

/// An SVG whose drawn rectangle starts a chain of `links` references of one kind. With `ring`, the
/// last link names the first; otherwise the last one's content names nothing.
#[cfg(feature = "svg")]
pub(crate) fn svg_reference_chain(link: SvgLink, links: usize, ring: bool) -> String {
    use std::fmt::Write as _;
    let next = |at: usize| {
        if at + 1 < links {
            Some(at + 1)
        } else {
            ring.then_some(0)
        }
    };
    let property = match link {
        SvgLink::Fill | SvgLink::StyleSheet | SvgLink::StyleAttribute => "fill",
        SvgLink::Stroke => "stroke",
        SvgLink::Mask => "mask",
        SvgLink::ClipPath => "clip-path",
        SvgLink::FeImage => "filter",
    };
    let mut body = String::new();
    let mut sheet = String::new();
    for at in 0..links {
        let named = next(at).map_or_else(String::new, |next| match link {
            SvgLink::StyleSheet => {
                let _ = write!(sheet, "#e{at}{{fill:url(#r{next})}}");
                String::new()
            }
            SvgLink::StyleAttribute => format!(r#" style="fill:url(#r{next})""#),
            SvgLink::FeImage => String::new(),
            _ => format!(r#" {property}="url(#r{next})""#),
        });
        let content = format!(r#"<rect id="e{at}" width="1" height="1"{named}/>"#);
        let _ = match link {
            SvgLink::Fill | SvgLink::Stroke | SvgLink::StyleSheet | SvgLink::StyleAttribute => {
                write!(
                    body,
                    r#"<pattern id="r{at}" width="1" height="1">{content}</pattern>"#
                )
            }
            SvgLink::Mask => write!(body, r#"<mask id="r{at}">{content}</mask>"#),
            SvgLink::ClipPath => write!(body, r#"<clipPath id="r{at}">{content}</clipPath>"#),
            SvgLink::FeImage => {
                let image = next(at).map_or_else(String::new, |next| {
                    format!(r##"<feImage href="#f{next}"/>"##)
                });
                write!(
                    body,
                    r#"<filter id="r{at}">{image}<feFlood/></filter><rect id="f{at}" width="1" height="1" filter="url(#r{at})"/>"#
                )
            }
        };
    }
    if !sheet.is_empty() {
        body.insert_str(0, &format!("<style>{sheet}</style>"));
    }
    let first = match link {
        // The first filtered element is drawn where it stands.
        SvgLink::FeImage => String::new(),
        _ => format!(r#"<rect width="5" height="5" {property}="url(#r0)"/>"#),
    };
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">{body}{first}</svg>"#)
}

/// An SVG drawing a rectangle masked by `levels` masks of two rectangles, each masked by the next.
#[cfg(feature = "svg")]
pub(crate) fn svg_doubling_masks(levels: usize) -> String {
    use std::fmt::Write as _;
    let mut body =
        String::from(r##"<mask id="m0"><rect width="1" height="1" fill="#fff"/></mask>"##);
    for level in 1..=levels {
        let previous = level - 1;
        let _ = write!(
            body,
            r#"<mask id="m{level}"><rect width="1" height="1" mask="url(#m{previous})"/><rect x="1" width="1" height="1" mask="url(#m{previous})"/></mask>"#
        );
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">{body}<rect width="10" height="10" mask="url(#m{levels})"/></svg>"#
    )
}

#[cfg(feature = "svg")]
pub(crate) fn svg_self_referencing_pattern(groups: usize) -> String {
    format!(
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs>"#,
            r#"<pattern id="p" width="1" height="1" patternUnits="userSpaceOnUse">{}</pattern>"#,
            r#"</defs><rect width="100" height="100" fill="url(#p)"/></svg>"#
        ),
        r#"<g fill="url(#p)"/>"#.repeat(groups)
    )
}

#[cfg(feature = "svg")]
pub(crate) fn svg_nested_patterns(levels: usize) -> String {
    use std::fmt::Write as _;
    let mut defs = String::new();
    for level in 0..levels {
        let next = level + 1;
        let _ = write!(
            defs,
            r#"<pattern id="p{level}" width="1" height="1"><rect width="1" height="1" fill="url(#p{next})"/><rect width="1" height="1" fill="url(#p{next})"/></pattern>"#
        );
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><defs>{defs}<pattern id="p{levels}" width="1" height="1"><rect width="1" height="1" fill="red"/></pattern></defs><rect width="100" height="100" fill="url(#p0)"/></svg>"#
    )
}

#[cfg(feature = "svg")]
pub(crate) fn svg_mask_chain(levels: usize, reference: impl Fn(usize) -> String) -> String {
    use std::fmt::Write as _;
    let mut body =
        String::from(r##"<mask id="m0"><rect width="9" height="9" fill="#fff"/></mask>"##);
    for level in 1..=levels {
        let _ = write!(
            body,
            r##"<mask id="m{level}"><rect width="9" height="9" fill="#fff" {}/></mask>"##,
            reference(level - 1)
        );
    }
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:z="urn:z" width="10" height="10">{body}<rect width="9" height="9" {}/></svg>"#,
        reference(levels)
    )
}

/// What the chunks of an [`ExrPart`] hold.
#[cfg(feature = "exr")]
#[derive(Clone, Copy)]
pub(crate) enum ExrChunks {
    /// A 9-byte zlib stream each, so the file is little more than its header.
    Empty,
    /// A valid zlib stream of a whole block of zeros each.
    Zeros,
    /// Empty, but the first chunk claims this many bytes of data.
    Claim(i32),
}

/// One ZIP-compressed part of an OpenEXR file: B, G and R half channels and `extra` float
/// channels, in scan lines or a single tile.
#[cfg(feature = "exr")]
#[derive(Clone, Copy)]
pub(crate) struct ExrPart {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) extra: usize,
    pub(crate) tiled: bool,
    pub(crate) chunks: ExrChunks,
}

/// An OpenEXR file of `parts`; more than one makes a multi-part file.
#[cfg(feature = "exr")]
pub(crate) fn exr_file(parts: &[ExrPart]) -> Vec<u8> {
    let multipart = parts.len() > 1;
    let single_tiled = !multipart && parts[0].tiled;
    let mut out = 20_000_630_u32.to_le_bytes().to_vec();
    let flags = 2 | if single_tiled { 0x200 } else { 0 } | if multipart { 0x1000 } else { 0 };
    out.extend_from_slice(&u32::to_le_bytes(flags));
    let mut blocks = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        exr_header(&mut out, part, multipart.then_some(index));
        // ZIP holds 16 scan lines per block.
        let rows = if part.tiled {
            part.height
        } else {
            part.height.min(16)
        };
        let mut y = 0;
        while y < part.height {
            blocks.push((index, y, rows.min(part.height - y)));
            y += rows;
        }
    }
    if multipart {
        out.push(0);
    }
    let table = out.len();
    out.resize(table + 8 * blocks.len(), 0);
    for (number, (index, y, rows)) in blocks.into_iter().enumerate() {
        let part = &parts[index];
        let offset = u64::try_from(out.len()).expect("offset");
        out[table + 8 * number..table + 8 * number + 8].copy_from_slice(&offset.to_le_bytes());
        let bytes_per_pixel = 6 + 4 * part.extra;
        let data = match part.chunks {
            ExrChunks::Zeros => zlib_zeros(rows as usize * part.width as usize * bytes_per_pixel),
            ExrChunks::Empty | ExrChunks::Claim(_) => vec![0x78, 0x9c, 0x63, 0, 0, 0, 1, 0, 1],
        };
        let declared = match part.chunks {
            ExrChunks::Claim(claim) if y == 0 => claim,
            _ => i32::try_from(data.len()).expect("chunk size"),
        };
        if multipart {
            out.extend_from_slice(&i32::try_from(index).expect("part").to_le_bytes());
        }
        if part.tiled {
            out.extend_from_slice(&[0; 16]);
        } else {
            out.extend_from_slice(&i32::try_from(y).expect("row").to_le_bytes());
        }
        out.extend_from_slice(&declared.to_le_bytes());
        out.extend_from_slice(&data);
    }
    out
}

/// Writes the header of `part`, with the name and type a multi-part file's part `index` needs.
#[cfg(feature = "exr")]
fn exr_header(out: &mut Vec<u8>, part: &ExrPart, index: Option<usize>) {
    let mut attribute = |name: &str, kind: &str, value: &[u8]| {
        out.extend_from_slice(&[name.as_bytes(), b"\0", kind.as_bytes(), b"\0"].concat());
        out.extend_from_slice(&u32::try_from(value.len()).expect("size").to_le_bytes());
        out.extend_from_slice(value);
    };
    let channel = |name: &str, pixel_type: u32| {
        let mut bytes = [name.as_bytes(), b"\0"].concat();
        for word in [pixel_type, 0, 1, 1] {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes
    };
    let mut list = ["B", "G", "R"].map(|name| channel(name, 1)).concat();
    for at in 0..part.extra {
        list.extend(channel(&format!("c{at:06}"), 2));
    }
    list.push(0);
    let side = |value: u32| i32::try_from(value).expect("side") - 1;
    let window = [0, 0, side(part.width), side(part.height)]
        .map(i32::to_le_bytes)
        .concat();
    attribute("channels", "chlist", &list);
    attribute("compression", "compression", &[3]);
    attribute("dataWindow", "box2i", &window);
    attribute("displayWindow", "box2i", &window);
    attribute("lineOrder", "lineOrder", &[0]);
    if let Some(index) = index {
        attribute("name", "string", format!("part{index}").as_bytes());
    }
    attribute("pixelAspectRatio", "float", &1.0_f32.to_le_bytes());
    attribute("screenWindowCenter", "v2f", &[0; 8]);
    attribute("screenWindowWidth", "float", &1.0_f32.to_le_bytes());
    if part.tiled {
        let mut tiles = [part.width, part.height].map(u32::to_le_bytes).concat();
        tiles.push(0);
        attribute("tiles", "tiledesc", &tiles);
    }
    if index.is_some() {
        let kind = if part.tiled {
            "tiledimage"
        } else {
            "scanlineimage"
        };
        attribute("type", "string", kind.as_bytes());
    }
    out.push(0);
}

/// A zlib stream of `length` zero bytes: one literal, then fixed-Huffman copies of 258 bytes.
#[cfg(feature = "exr")]
fn zlib_zeros(length: usize) -> Vec<u8> {
    struct Bits {
        bytes: Vec<u8>,
        used: u32,
    }
    impl Bits {
        fn push(&mut self, bit: u32) {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if bit != 0 {
                *self.bytes.last_mut().expect("byte") |= 1 << (self.used % 8);
            }
            self.used += 1;
        }
        // Huffman codes go most significant bit first.
        fn code(&mut self, code: u32, length: u32) {
            for at in (0..length).rev() {
                self.push((code >> at) & 1);
            }
        }
    }
    let mut bits = Bits {
        bytes: vec![0x78, 0x01],
        used: 16,
    };
    // Final block, fixed Huffman codes.
    bits.push(1);
    bits.push(1);
    bits.push(0);
    let literal = |bits: &mut Bits| bits.code(0x30, 8);
    let mut left = length;
    if left > 0 {
        literal(&mut bits);
        left -= 1;
    }
    while left >= 258 {
        // Length 258 is symbol 285; distance 1 is code 0.
        bits.code(0xc5, 8);
        bits.code(0, 5);
        left -= 258;
    }
    for _ in 0..left {
        literal(&mut bits);
    }
    bits.code(0, 7);
    let sum = u32::try_from(length % 65_521).expect("adler");
    bits.bytes
        .extend_from_slice(&((sum << 16) | 1).to_be_bytes());
    bits.bytes
}

/// A one-page document of `content` with `resources` and `extra` objects numbered from 5.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_one_page(resources: &str, content: &[u8], extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objects = vec![pdf_stream("", content)];
    objects.extend_from_slice(extra);
    pdf_page(&format!("/Resources {resources} /Contents 4 0 R"), &objects)
}

/// A one-page document with `entries` in the page dictionary and `extra` objects numbered from 4.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_page(entries: &str, extra: &[Vec<u8>]) -> Vec<u8> {
    let mut objects = vec![
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 60 30] {entries} >>").into_bytes(),
    ];
    objects.extend_from_slice(extra);
    pdf_document(&objects)
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_document(objects: &[Vec<u8>]) -> Vec<u8> {
    use std::io::Write as _;
    let catalog = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    let objects: Vec<&Vec<u8>> = std::iter::once(&catalog).chain(objects).collect();
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        writeln!(out, "{} 0 obj", index + 1).expect("write");
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    write!(out, "xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).expect("write");
    for offset in offsets {
        writeln!(out, "{offset:010} 00000 n ").expect("write");
    }
    write!(
        out,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    )
    .expect("write");
    out
}

/// A document of `objects` numbered from 1, whose cross-reference stream also lists `held`: the
/// number of an object, its object stream, and its place in it. The catalog is object 10.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_of_object_streams(objects: &[Vec<u8>], held: &[(u32, u32, u16)]) -> Vec<u8> {
    pdf_of_object_streams_with("", objects, held)
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_of_object_streams_with(
    trailer: &str,
    objects: &[Vec<u8>],
    held: &[(u32, u32, u16)],
) -> Vec<u8> {
    use std::io::Write as _;
    let table = u32::try_from(objects.len() + 1).expect("small");
    let mut out = b"%PDF-1.5\n".to_vec();
    let mut rows = std::collections::BTreeMap::new();
    for (number, object) in (1_u32..).zip(objects) {
        rows.insert(number, (1, u32::try_from(out.len()).expect("small"), 0));
        writeln!(out, "{number} 0 obj").expect("write");
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    for (number, stream, index) in held {
        rows.insert(*number, (2, *stream, *index));
    }
    let start = out.len();
    rows.insert(table, (1, u32::try_from(start).expect("small"), 0));
    let mut index = Vec::new();
    let mut data = Vec::new();
    for (number, (kind, field, last)) in rows {
        write!(index, "{number} 1 ").expect("write");
        data.push(kind);
        data.extend_from_slice(&u32::to_be_bytes(field));
        data.extend_from_slice(&u16::to_be_bytes(last));
    }
    writeln!(out, "{table} 0 obj").expect("write");
    out.extend_from_slice(&pdf_stream(
        &format!(
            "/Type /XRef /Size 100 /W [1 4 2] /Index [{}] {trailer} /Root 10 0 R",
            String::from_utf8_lossy(&index)
        ),
        &data,
    ));
    write!(out, "\nendobj\nstartxref\n{start}\n%%EOF\n").expect("write");
    out
}

/// An object stream of `members`, the number and the text of each.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_object_stream(members: &[(u32, &[u8])]) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut header = String::new();
    let mut content = Vec::new();
    for (number, member) in members {
        write!(header, "{number} {} ", content.len()).expect("write");
        content.extend_from_slice(member);
        content.push(b'\n');
    }
    pdf_stream(
        &format!(
            "/Type /ObjStm /N {} /First {} /Filter /FlateDecode",
            members.len(),
            header.len()
        ),
        &pdf_flate(&[header.as_bytes(), &content].concat()),
    )
}

/// A stream object of `data` with the dictionary `entries`.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {entries} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

#[cfg(feature = "pdf")]
fn pdf_flate(data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("compressed")
}

#[cfg(feature = "pdf")]
pub(crate) const PDF_RECTANGLE: &[u8] = b"0 0 1 1 re f";

/// A page that invokes a form `fan` times, each form the next one `fan` times, `levels` forms
/// deep; the last has the content `leaf`.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_forms(fan: usize, levels: usize, leaf: &[u8]) -> Vec<u8> {
    pdf_named_forms(|level| format!("F{level}"), fan, levels, leaf)
}

/// [`pdf_forms`] with the names `name` gives the form of each level.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_named_forms(
    name: impl Fn(usize) -> String,
    fan: usize,
    levels: usize,
    leaf: &[u8],
) -> Vec<u8> {
    let invoke = |form: usize| format!("/{} Do\n", name(form)).repeat(fan).into_bytes();
    let forms: Vec<Vec<u8>> = (1..=levels)
        .map(|level| {
            let (resources, content) = if level < levels {
                (
                    format!("<< /XObject << /{} {} 0 R >> >>", name(level + 1), level + 5),
                    invoke(level + 1),
                )
            } else {
                ("<< >>".to_owned(), leaf.to_vec())
            };
            pdf_stream(
                &format!(
                    "/Type /XObject /Subtype /Form /BBox [0 0 60 30] /Resources {resources} /Filter /FlateDecode"
                ),
                &pdf_flate(&content),
            )
        })
        .collect();
    pdf_one_page(
        &format!("<< /XObject << /{} 5 0 R >> >>", name(1)),
        &invoke(1),
        &forms,
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_nested_flate_forms(levels: usize, invocations: usize) -> Vec<u8> {
    pdf_forms(invocations, levels, &vec![b' '; 1 << 20])
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_nested_tiles(levels: usize) -> Vec<u8> {
    let resources = |object: usize| format!("<< /Pattern << /P {object} 0 R >> >>");
    let paint = b"/Pattern cs /P scn 0 0 1 1 re f";
    let tile = "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /XStep 60 /YStep 30 \
                /BBox [0 0 60 30]";
    let tiles: Vec<Vec<u8>> = (1..=levels)
        .map(|level| {
            let content = if level < levels {
                &paint[..]
            } else {
                PDF_RECTANGLE
            };
            pdf_stream(
                &format!("{tile} /Resources {}", resources(level + 5)),
                content,
            )
        })
        .collect();
    pdf_one_page(&resources(5), paint, &tiles)
}

/// A page whose form invokes itself.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_self_invoking_form() -> Vec<u8> {
    let form = pdf_stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30] /Resources << /XObject << /F1 5 0 R >> >>",
        b"0 0 1 1 re f /F1 Do /F1 Do",
    );
    pdf_one_page("<< /XObject << /F1 5 0 R >> >>", b"/F1 Do", &[form])
}

/// A page that draws one `side` by `side` image `draws` times, gray or RGB, of noise or flat.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_image_draws(side: usize, rgb: bool, noise: bool, draws: usize) -> Vec<u8> {
    let channels = if rgb { 3 } else { 1 };
    let mut state = 0x2545_f491_u32;
    let samples: Vec<u8> = (0..side * side * channels)
        .map(|_| {
            if !noise {
                return 0x80;
            }
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect();
    let space = if rgb { "/DeviceRGB" } else { "/DeviceGray" };
    let image = pdf_stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {side} /Height {side} /ColorSpace {space} /BitsPerComponent 8 /Filter /FlateDecode"
        ),
        &pdf_flate(&samples),
    );
    pdf_one_page(
        "<< /XObject << /Im 5 0 R >> >>",
        &b"q 60 0 0 30 0 0 cm /Im Do Q\n".repeat(draws),
        &[image],
    )
}

/// A page that shows `shown` glyphs of a Type 3 font whose glyph fills `fills` rectangles.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_type3_glyphs(fills: usize, shown: usize) -> Vec<u8> {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>".to_vec();
    let glyph = pdf_stream(
        "",
        &[b"1 0 d0 ".as_slice(), &b"0 0 1 1 re f ".repeat(fills)].concat(),
    );
    let text = [b"BT /T 1 Tf (".as_slice(), &b"a".repeat(shown), b") Tj ET"].concat();
    pdf_one_page("<< /Font << /T 5 0 R >> >>", &text, &[font, glyph])
}

/// A page whose form inflates to `bytes` of stroked lines.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_content_bomb(bytes: usize) -> Vec<u8> {
    let line = b"0 0 m 1 1 l S\n";
    let content = line.repeat(bytes / line.len());
    let form = pdf_stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30] /Filter /FlateDecode",
        &pdf_flate(&content),
    );
    pdf_one_page("<< /XObject << /F1 5 0 R >> >>", b"/F1 Do", &[form])
}

/// A lossless 16 x 16 gray JPEG 2000 codestream whose SIZ marker declares `side` x `side` in one
/// tile, so its data is too short for the size it declares.
#[cfg(feature = "pdf")]
pub(crate) fn j2k_codestream(side: u32) -> Vec<u8> {
    let mut codestream = vec![
        0xff, 0x4f, 0xff, 0x51, 0x00, 0x29, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00,
        0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00,
        0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x07, 0x01, 0x01,
        0xff, 0x52, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x04, 0x04, 0x00, 0x01, 0xff,
        0x5c, 0x00, 0x04, 0x40, 0x40, 0xff, 0x90, 0x00, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0f,
        0x00, 0x01, 0xff, 0x93, 0x80, 0xff, 0xd9,
    ];
    // SOC, the SIZ marker and length, capabilities, then image and tile sizes.
    for at in [8, 24] {
        codestream[at..at + 4].copy_from_slice(&side.to_be_bytes());
        codestream[at + 4..at + 8].copy_from_slice(&side.to_be_bytes());
    }
    codestream
}

/// An embedded JBIG2 stream of one page information segment of `side` x `side`.
#[cfg(feature = "pdf")]
pub(crate) fn jbig2_page(side: u32) -> Vec<u8> {
    let mut info = Vec::new();
    for word in [side, side, 0, 0] {
        info.extend_from_slice(&word.to_be_bytes());
    }
    info.extend_from_slice(&[0, 0, 0]);
    jbig2_segment(0, 48, &info)
}

/// A segment of ITU-T T.88 7.2 on page 1 that refers to no other.
#[cfg(feature = "pdf")]
pub(crate) fn jbig2_segment(number: u8, kind: u8, data: &[u8]) -> Vec<u8> {
    let mut segment = vec![0, 0, 0, number, kind, 0, 1];
    segment.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
    segment.extend_from_slice(data);
    segment
}

/// A page that draws a one-pixel image of `data` `draws` times; `entries` name its filter.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_coded_image(entries: &str, data: &[u8], draws: usize) -> Vec<u8> {
    let image = pdf_stream(
        &format!("/Type /XObject /Subtype /Image /Width 1 {entries} /ColorSpace /DeviceGray"),
        data,
    );
    pdf_one_page(
        "<< /XObject << /Im 5 0 R >> >>",
        &b"q 60 0 0 30 0 0 cm /Im Do Q\n".repeat(draws),
        &[image],
    )
}

/// A one-pixel-wide OpenEXR file of B44 blocks whose deltas wrap below zero.
#[cfg(feature = "exr")]
pub(crate) fn exr_wrapping_b44() -> Vec<u8> {
    vec![
        0x76, 0x2f, 0x31, 0x01, 0x02, 0x00, 0x00, 0x00, 0x63, 0x68, 0x61, 0x6e, 0x6e, 0x65, 0x6c,
        0x73, 0x00, 0x63, 0x68, 0x6c, 0x69, 0x73, 0x74, 0x00, 0x37, 0x00, 0x00, 0x00, 0x42, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
        0x00, 0x47, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x00, 0x00, 0x00, 0x52, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x63, 0x6f, 0x6d, 0x70, 0x72, 0x65, 0x73,
        0x73, 0x69, 0x6f, 0x6e, 0x00, 0x63, 0x6f, 0x6d, 0x70, 0x72, 0x65, 0x73, 0x73, 0x69, 0x6f,
        0x6e, 0x00, 0x01, 0x00, 0x00, 0x00, 0x07, 0x64, 0x61, 0x74, 0x61, 0x57, 0x69, 0x6e, 0x64,
        0x6f, 0x77, 0x00, 0x62, 0x6f, 0x78, 0x32, 0x69, 0x00, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x2e, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x64,
        0x69, 0x73, 0x70, 0x6c, 0x61, 0x79, 0x57, 0x69, 0x6e, 0x64, 0x6f, 0x77, 0x00, 0x62, 0x6f,
        0x78, 0x32, 0x69, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x03, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x6c, 0x69, 0x6e, 0x65, 0x4f, 0x72,
        0x64, 0x65, 0x72, 0x00, 0x6c, 0x69, 0x6e, 0x65, 0x4f, 0x72, 0x64, 0x65, 0x72, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x70, 0x69, 0x78, 0x65, 0x6c, 0x41, 0x73, 0x70, 0x65, 0x63, 0x74,
        0x52, 0x61, 0x74, 0x69, 0x6f, 0x00, 0x66, 0x6c, 0x6f, 0x61, 0x74, 0x00, 0x04, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x80, 0x3f, 0x73, 0x63, 0x72, 0x65, 0x65, 0x6e, 0x57, 0x69, 0x6e, 0x64,
        0x6f, 0x77, 0x43, 0x65, 0x6e, 0x74, 0x65, 0x72, 0x00, 0x76, 0x34, 0x66, 0x00, 0x08, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x73, 0x63, 0x72, 0x65, 0x65,
        0x6e, 0x57, 0x69, 0x6e, 0x64, 0x6f, 0x77, 0x57, 0x69, 0x64, 0x74, 0x68, 0x00, 0x66, 0x6c,
        0x6f, 0x61, 0x74, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x3f, 0x00, 0x49, 0x01,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5d, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
        0x00, 0x00, 0x00, 0x0e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x40, 0x00, 0x34, 0x00, 0x38,
        0x00, 0x3c, 0x00, 0x38, 0x02, 0x00, 0x00, 0x38, 0x00, 0x38, 0x00, 0x3c, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x3c,
    ]
}

/// A damaged PDF whose first page draws a path far past its canvas once converted.
#[cfg(feature = "pdf")]
pub(crate) fn pdf_far_path() -> Vec<u8> {
    vec![
        0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0x31, 0x20, 0x30, 0x20, 0x6f, 0x62,
        0x6a, 0x0a, 0x3c, 0x3c, 0x20, 0x2f, 0x54, 0x79, 0x70, 0x65, 0x20, 0x2f, 0x43, 0x61, 0x74,
        0x61, 0x6c, 0x6f, 0x67, 0x20, 0x2f, 0x50, 0x61, 0x67, 0x65, 0x73, 0x20, 0x32, 0x20, 0x30,
        0x20, 0x52, 0x20, 0x3e, 0x3e, 0x0a, 0x65, 0x6e, 0x64, 0x6f, 0x62, 0x6a, 0x0a, 0x32, 0x20,
        0x30, 0x20, 0x6f, 0x62, 0x6a, 0x0a, 0x3c, 0x3c, 0x20, 0x2f, 0x54, 0x30, 0x20, 0x52, 0x5d,
        0x20, 0x2f, 0x43, 0x6f, 0x75, 0x6e, 0x74, 0x20, 0x32, 0x20, 0x3e, 0x3e, 0x0a, 0x65, 0x6e,
        0x64, 0x6f, 0x62, 0x6a, 0x0a, 0x33, 0x20, 0x30, 0x20, 0x6f, 0x62, 0x6a, 0x0a, 0x3c, 0x3c,
        0x20, 0x2f, 0x54, 0x79, 0x70, 0x65, 0x20, 0x2f, 0x50, 0x61, 0x67, 0x65, 0x20, 0x2f, 0x4d,
        0x65, 0x64, 0x69, 0x61, 0x72, 0x65, 0x6e, 0x74, 0x20, 0x32, 0x20, 0x30, 0x20, 0x52, 0x20,
        0x2f, 0x43, 0x6f, 0x6e, 0x74, 0x65, 0x6e, 0x74, 0x73, 0x20, 0x34, 0x20, 0x30, 0x20, 0x52,
        0x20, 0x3e, 0x3e, 0x0a, 0x65, 0x6e, 0x64, 0x6f, 0x62, 0x6a, 0x0a, 0x34, 0x20, 0x30, 0x20,
        0x6f, 0x62, 0x6a, 0x0a, 0x3c, 0x3c, 0x20, 0x2f, 0x4c, 0x65, 0x6e, 0x67, 0x74, 0x68, 0x20,
        0x37, 0x31, 0x20, 0x3e, 0x3e, 0x0a, 0x73, 0x74, 0x32, 0x65, 0x61, 0x6d, 0x0a, 0x31, 0x20,
        0x30, 0x20, 0x30, 0x20, 0x72, 0x67, 0x20, 0x30, 0x20, 0x30, 0x20, 0x32, 0x39, 0x37, 0x2e,
        0x35, 0x20, 0x38, 0x34, 0x32, 0x20, 0x72, 0x65, 0x20, 0x66, 0x20, 0x30, 0x20, 0x62, 0x6a,
        0x0a, 0x34, 0x20, 0x30, 0x20, 0x6f, 0x62, 0x6a, 0x0a, 0x3c, 0x3c, 0x20, 0x2f, 0x4c, 0x65,
        0x6e, 0x67, 0x74, 0x68, 0x20, 0x37, 0x31, 0x20, 0x3e, 0x3e, 0x0a, 0x73, 0x74, 0x72, 0x65,
        0x61, 0x6d, 0x0a, 0x31, 0x20, 0x30, 0x20, 0x30, 0x20, 0x72, 0x67, 0x20, 0x30, 0x20, 0x30,
        0x20, 0x32, 0x39, 0x37, 0x2e, 0x35, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37,
        0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37,
        0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37,
        0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x00, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37, 0x37,
        0x37, 0x37, 0x37, 0x20, 0x38, 0x34, 0x32, 0x20, 0x72, 0x65, 0x20, 0x66, 0x20, 0x30, 0x20,
        0x30, 0x20, 0x30, 0x20, 0x72, 0x67, 0x20, 0x42, 0x54, 0x20, 0x2f, 0x46, 0x31, 0x20, 0x34,
        0x38, 0x20, 0x54, 0x66, 0x20, 0x33, 0x32, 0x30, 0x20, 0xbc, 0xff, 0xff, 0xff, 0x34, 0x30,
        0x30, 0x20, 0x54, 0x64, 0x20, 0x28, 0x41, 0x2c, 0x29, 0x20, 0x54, 0x6a, 0x20, 0x45, 0x54,
        0x0a, 0x65, 0x6e, 0x64, 0x73, 0x74, 0x72, 0x65, 0x61, 0x6d, 0x0a, 0x65, 0x6e, 0x64, 0x6f,
        0x62, 0x6a, 0x0a, 0x35, 0x20, 0x30, 0x20, 0x6f, 0x62, 0x6a, 0x0a, 0x3c, 0x3c, 0x20, 0x2f,
        0x54, 0x79, 0x70, 0x65, 0x20, 0x2f, 0x50, 0x61, 0x67, 0x65, 0x20, 0x2f, 0x4d, 0x65, 0x64,
        0x69, 0x61, 0x42, 0x6f, 0x78, 0x20, 0x5b, 0x30, 0x20, 0x30, 0x20, 0x74, 0x65, 0x6e, 0x74,
        0x73, 0x20, 0x36, 0x20, 0x30, 0x20, 0x52, 0x20, 0x3e, 0x3e, 0x0a, 0x65, 0x6e, 0x30, 0x30,
        0x30, 0x20, 0x6e, 0x20, 0x0a, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x35, 0x0a,
    ]
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_root(layers: &[serde_json::Value], assets: &[serde_json::Value]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "v": "5.7.4", "fr": 30, "ip": 0, "op": 30, "w": 1920, "h": 1080, "nm": "hostile",
        "ddd": 0, "assets": assets, "layers": layers,
    }))
    .expect("json")
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_transform() -> serde_json::Value {
    serde_json::json!({
        "o": {"a": 0, "k": 100}, "r": {"a": 0, "k": 0}, "p": {"a": 0, "k": [0, 0, 0]},
        "a": {"a": 0, "k": [0, 0, 0]}, "s": {"a": 0, "k": [100, 100, 100]},
    })
}

#[cfg(feature = "lottie")]
fn lottie_repeater(copies: u32) -> serde_json::Value {
    serde_json::json!({
        "ty": "rp", "c": {"a": 0, "k": copies}, "o": {"a": 0, "k": 0}, "m": 1,
        "tr": {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]},
               "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0},
               "so": {"a": 0, "k": 100}, "eo": {"a": 0, "k": 100}},
    })
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_zigzag(vertices: usize) -> serde_json::Value {
    let points: Vec<[usize; 2]> = (0..vertices).map(|at| [at % 2, (at / 2) % 2]).collect();
    let zero = vec![[0, 0]; vertices];
    serde_json::json!({"a": 0, "k": {"c": true, "v": points, "i": zero, "o": zero}})
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_group(mut items: Vec<serde_json::Value>) -> Vec<u8> {
    items.push(serde_json::json!({
        "ty": "tr", "p": {"a": 0, "k": [10, 10]}, "a": {"a": 0, "k": [0, 0]},
        "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100},
    }));
    let layer = serde_json::json!({
        "ddd": 0, "ind": 1, "ty": 4, "nm": "group", "sr": 1, "ks": lottie_transform(), "ao": 0,
        "shapes": [{"ty": "gr", "nm": "g", "it": items}], "ip": 0, "op": 30, "st": 0, "bm": 0,
    });
    lottie_root(&[layer], &[])
}

/// A Lottie animation of one filled path of `vertices` vertices in a 1 x 1 box, under repeaters
/// of the given copies.
#[cfg(feature = "lottie")]
pub(crate) fn lottie_dense_path(vertices: usize, repeaters: &[u32]) -> Vec<u8> {
    let mut items = vec![
        serde_json::json!({"ty": "sh", "ks": lottie_zigzag(vertices)}),
        serde_json::json!({"ty": "fl", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100}, "r": 1}),
    ];
    items.extend(repeaters.iter().copied().map(lottie_repeater));
    lottie_group(items)
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_tiny_gradient(stops: u32, repeaters: &[u32]) -> Vec<u8> {
    let values: Vec<f64> = (0..stops)
        .flat_map(|at| {
            let red = f64::from(at % 2);
            [f64::from(at) / f64::from(stops - 1), red, 0.0, 1.0 - red]
        })
        .collect();
    let mut items = vec![
        serde_json::json!({"ty": "rc", "d": 1, "p": {"a": 0, "k": [0, 0]},
                           "s": {"a": 0, "k": [0.01, 0.01]}, "r": {"a": 0, "k": 0}}),
        serde_json::json!({"ty": "gf", "o": {"a": 0, "k": 100}, "r": 1, "t": 1,
                           "s": {"a": 0, "k": [0, 0]}, "e": {"a": 0, "k": [0.01, 0]},
                           "g": {"p": stops, "k": {"a": 0, "k": values}}}),
    ];
    items.extend(repeaters.iter().copied().map(lottie_repeater));
    lottie_group(items)
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_trimmed_path(vertices: usize, repeaters: &[u32], trims: usize) -> Vec<u8> {
    let mut items = vec![serde_json::json!({"ty": "sh", "ks": lottie_zigzag(vertices)})];
    items.extend(repeaters.iter().copied().map(lottie_repeater));
    items.extend(std::iter::repeat_n(lottie_half_trim(), trims));
    lottie_group(items)
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_trim_at_a_last_keyframe(vertices: usize) -> Vec<u8> {
    let shape = lottie_zigzag(vertices)["k"].clone();
    lottie_group(vec![
        serde_json::json!({"ty": "sh", "ks": {"a": 1, "k": [
            {"t": -30, "s": [shape], "i": {"x": 1, "y": 1}, "o": {"x": 0, "y": 0}},
            {"t": 0, "s": [shape]},
        ]}}),
        lottie_half_trim(),
        lottie_red_fill(),
    ])
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_trimmed_line(apart: [f64; 2]) -> Vec<u8> {
    let zero = [[0, 0]; 2];
    let line =
        serde_json::json!({"c": false, "v": [[apart[0], 0], [apart[1], 1]], "i": zero, "o": zero});
    lottie_group(vec![
        serde_json::json!({"ty": "sh", "ks": {"a": 1, "k": [{"t": 0, "s": [line], "h": 1}]}}),
        lottie_half_trim(),
    ])
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_half_trim() -> serde_json::Value {
    serde_json::json!({"ty": "tm", "s": {"a": 0, "k": 0}, "e": {"a": 0, "k": 50},
                       "o": {"a": 0, "k": 0}, "m": 1})
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_red_fill() -> serde_json::Value {
    serde_json::json!({"ty": "fl", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100}, "r": 1})
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_unpainted_paths(vertices: usize, instances: usize) -> Vec<u8> {
    let layers: Vec<_> = (1..=instances)
        .map(|index| {
            serde_json::json!({"ddd": 0, "ind": index, "ty": 0, "nm": "i", "refId": "path",
                               "w": 100, "h": 100, "sr": 1, "ks": lottie_transform(), "ip": 0, "op": 30, "st": 0})
        })
        .collect();
    let path = serde_json::json!({
        "ddd": 0, "ind": 1, "ty": 4, "nm": "path", "sr": 1, "ks": lottie_transform(), "ao": 0,
        "shapes": [{"ty": "sh", "ks": lottie_zigzag(vertices)}], "ip": 0, "op": 30, "st": 0, "bm": 0,
    });
    lottie_root(
        &layers,
        &[serde_json::json!({"id": "path", "layers": [path]})],
    )
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_dense_mask(vertices: usize) -> Vec<u8> {
    let layer = serde_json::json!({
        "ddd": 0, "ind": 1, "ty": 4, "nm": "masked", "sr": 1, "ks": lottie_transform(), "ao": 0,
        "hasMask": true, "masksProperties": [{
            "mode": "a", "inv": false, "o": {"a": 0, "k": 100}, "x": {"a": 0, "k": 0},
            "pt": lottie_zigzag(vertices),
        }],
        "shapes": [
            {"ty": "rc", "d": 1, "p": {"a": 0, "k": [50, 50]}, "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}},
            {"ty": "fl", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100}, "r": 1},
        ],
        "ip": 0, "op": 30, "st": 0, "bm": 0,
    });
    lottie_root(&[layer], &[])
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_huge_ellipse(size: f64) -> Vec<u8> {
    lottie_group(vec![serde_json::json!({
        "ty": "el", "d": 1, "p": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [size, size]},
    })])
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_missing_images(count: usize) -> Vec<u8> {
    let named = |index: usize| format!("image_{index}");
    let assets: Vec<_> = (0..count)
        .map(|index| {
            serde_json::json!({"id": named(index), "w": 10, "h": 10, "e": 0, "u": "images/",
                               "p": format!("{}.png", named(index))})
        })
        .collect();
    let layers: Vec<_> = (0..count)
        .map(|index| {
            serde_json::json!({"ddd": 0, "ind": index + 1, "ty": 2, "refId": named(index),
                               "sr": 1, "ks": lottie_transform(), "ip": 0, "op": 30, "st": 0})
        })
        .collect();
    lottie_root(&layers, &assets)
}

/// A Lottie animation of `comps` precomposition layers, each of `per_comp` image layers showing
/// a 1 x 1 PNG.
#[cfg(feature = "lottie")]
pub(crate) fn lottie_image_layers(per_comp: usize, comps: usize) -> Vec<u8> {
    use base64::Engine as _;
    // A 1 x 1 RGBA PNG.
    let png = [
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    let picture = serde_json::json!({
        "id": "picture", "w": 1, "h": 1, "e": 1, "u": "",
        "p": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)),
    });
    let image = |index: usize| {
        serde_json::json!({"ddd": 0, "ind": index, "ty": 2, "nm": "i", "refId": "picture",
                           "sr": 1, "ks": lottie_transform(), "ip": 0, "op": 30, "st": 0})
    };
    let comp =
        serde_json::json!({"id": "c", "layers": (1..=per_comp).map(image).collect::<Vec<_>>()});
    let layers: Vec<serde_json::Value> = (1..=comps)
        .map(|index| {
            serde_json::json!({"ddd": 0, "ind": index, "ty": 0, "nm": "c", "refId": "c", "sr": 1,
                               "ks": lottie_transform(), "w": 1920, "h": 1080, "ip": 0, "op": 30, "st": 0})
        })
        .collect();
    lottie_root(&layers, &[picture, comp])
}

/// A Lottie animation of `levels` precompositions nested in one another, each clipped to its
/// size, the innermost filling a rectangle.
#[cfg(feature = "lottie")]
pub(crate) fn lottie_nested_precompositions(levels: usize) -> Vec<u8> {
    let shape = serde_json::json!({
        "ddd": 0, "ind": 1, "ty": 4, "nm": "s", "sr": 1, "ks": lottie_transform(), "ao": 0,
        "shapes": [{"ty": "gr", "nm": "g", "it": [
            {"ty": "rc", "d": 1, "p": {"a": 0, "k": [960, 540]}, "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}},
            {"ty": "fl", "c": {"a": 0, "k": [1, 0, 0, 1]}, "o": {"a": 0, "k": 100}, "r": 1},
            {"ty": "tr", "p": {"a": 0, "k": [0, 0]}, "a": {"a": 0, "k": [0, 0]}, "s": {"a": 0, "k": [100, 100]}, "r": {"a": 0, "k": 0}, "o": {"a": 0, "k": 100}},
        ]}],
        "ip": 0, "op": 30, "st": 0, "bm": 0,
    });
    let reference = |id: String| {
        serde_json::json!({"ddd": 0, "ind": 1, "ty": 0, "nm": "c", "refId": id, "sr": 1,
                           "ks": lottie_transform(), "w": 1920, "h": 1080, "ip": 0, "op": 30, "st": 0})
    };
    let mut assets = vec![serde_json::json!({"id": "c0", "layers": [shape]})];
    for level in 1..levels {
        assets.push(serde_json::json!({"id": format!("c{level}"), "layers": [reference(format!("c{}", level - 1))]}));
    }
    lottie_root(
        &[reference(format!("c{}", levels.saturating_sub(1)))],
        &assets,
    )
}

/// A pattern of `links` groups filled from a group that holds `elements`.
#[cfg(feature = "svg")]
pub(crate) fn svg_links_back(links: usize, elements: usize) -> String {
    svg_ten_wide(&format!(
        r#"<pattern id="p" width="1" height="1">{}</pattern><g id="x">{}</g>"#,
        r#"<g fill="url(#x)"/>"#.repeat(links),
        "<g/>".repeat(elements)
    ))
}

/// A filter of `primitives` that all read the first one's result.
#[cfg(feature = "svg")]
pub(crate) fn svg_filter_results(primitives: usize) -> String {
    let results = joined(primitives, |at| {
        format!(r#"<feOffset in="r0" result="r{at}"/>"#)
    });
    svg_ten_wide(&format!(
        r#"<filter id="f">{results}</filter><rect width="1" height="1" filter="url(#f)"/>"#
    ))
}

#[cfg(any(feature = "svg", feature = "pdf"))]
fn joined(count: usize, text: impl FnMut(usize) -> String) -> String {
    (0..count).map(text).collect()
}

#[cfg(feature = "svg")]
fn svg_ten_wide(body: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">{body}</svg>"#
    )
}

/// `uses` shapes painted with a pattern of `shapes`, each with a copy of its own.
#[cfg(feature = "svg")]
fn svg_pattern_copies(shapes: usize, uses: usize) -> String {
    let shape = r#"<rect width="1" height="1"/>"#;
    svg_ten_wide(&format!(
        r#"<pattern id="p" width="1" height="1">{}</pattern>{}"#,
        shape.repeat(shapes),
        r#"<rect width="1" height="1" fill="url(#p)"/>"#.repeat(uses)
    ))
}

/// `uses` copies of a shape that takes a pattern of `shapes` from each `use`.
#[cfg(feature = "svg")]
fn svg_context_paints(shapes: usize, uses: usize) -> String {
    svg_ten_wide(&format!(
        r#"<pattern id="p" patternUnits="userSpaceOnUse" width="1" height="1">{}</pattern><defs><rect id="r" width="1" height="1" fill="context-fill"/></defs>{}"#,
        r#"<rect width="1" height="1"/>"#.repeat(shapes),
        r##"<use href="#r" fill="url(#p)"/>"##.repeat(uses)
    ))
}

/// `paths` that inherit a list of `dashes`.
#[cfg(feature = "svg")]
fn svg_inherited_dashes(dashes: usize, paths: usize) -> String {
    svg_ten_wide(&format!(
        r#"<g stroke="red" stroke-dasharray="{}">{}</g>"#,
        "1 ".repeat(dashes),
        r#"<path d="M0 0h1"/>"#.repeat(paths)
    ))
}

/// `filters` that inherit the `primitives` of one.
#[cfg(feature = "svg")]
fn svg_inherited_filters(primitives: usize, filters: usize) -> String {
    let filters = joined(filters, |at| {
        format!(
            r##"<filter id="f{at}" href="#t"/><rect width="1" height="1" filter="url(#f{at})"/>"##
        )
    });
    svg_ten_wide(&format!(
        r#"<filter id="t">{}</filter>{filters}"#,
        "<feFlood/>".repeat(primitives)
    ))
}

/// A text that copies `chars` characters by reference.
#[cfg(feature = "svg")]
fn svg_copied_characters(chars: usize) -> String {
    svg_ten_wide(&format!(
        r##"<defs><g id="t">{}<title>b</title></g></defs><text y="10"><tref xlink:href="#t"/></text>"##,
        "a".repeat(chars)
    ))
}

/// One style rule of `selectors`, each with its own copy of `declarations`.
#[cfg(feature = "svg")]
fn svg_rule_copies(selectors: usize, declarations: usize) -> String {
    svg_ten_wide(&format!(
        "<style>{}a{{{}}}</style>",
        "a,".repeat(selectors),
        "fill:red;".repeat(declarations)
    ))
}

/// A JP2 file (ITU-T T.800 Annex I) with a palette box and `components` in its SIZ marker.
#[cfg(feature = "pdf")]
pub(crate) fn jp2_with_palette(side: u32, components: u16) -> Vec<u8> {
    let box_of = |tag: &[u8; 4], data: &[u8]| {
        let mut b = u32::try_from(8 + data.len())
            .expect("small")
            .to_be_bytes()
            .to_vec();
        b.extend_from_slice(tag);
        b.extend_from_slice(data);
        b
    };
    let mut siz = (38 + 3 * u32::from(components)).to_be_bytes()[2..].to_vec();
    siz.extend_from_slice(&[0, 0]);
    for value in [side, side, 0, 0, side, side, 0, 0] {
        siz.extend_from_slice(&value.to_be_bytes());
    }
    siz.extend_from_slice(&components.to_be_bytes());
    for _ in 0..components {
        siz.extend_from_slice(&[7, 1, 1]);
    }
    let mut codestream = vec![0xff, 0x4f, 0xff, 0x51];
    codestream.extend_from_slice(&siz);
    codestream.extend_from_slice(&[0xff, 0x52, 0x00, 0x0c, 0, 0, 0, 1, 0, 0, 4, 4, 0, 1]);
    codestream.extend_from_slice(&[0xff, 0x5c, 0x00, 0x04, 0x40, 0x40]);
    codestream.extend_from_slice(&[0xff, 0x90, 0x00, 0x0a, 0, 0, 0, 0, 0, 0x0f, 0, 1]);
    codestream.extend_from_slice(&[0xff, 0x93, 0xff, 0xd9]);
    let mut file = box_of(b"jP  ", &[0x0d, 0x0a, 0x87, 0x0a]);
    file.extend(box_of(b"ftyp", b"jp2 \x00\x00\x00\x00jp2 "));
    let mut ihdr = side.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&side.to_be_bytes());
    ihdr.extend_from_slice(&components.to_be_bytes());
    ihdr.extend_from_slice(&[7, 0, 0, 0]);
    let colr = {
        let mut c = vec![1, 0, 0];
        c.extend_from_slice(&16_u32.to_be_bytes());
        c
    };
    let pclr = vec![0, 1, 1, 7, 0];
    let mut jp2h = box_of(b"ihdr", &ihdr);
    jp2h.extend(box_of(b"colr", &colr));
    jp2h.extend(box_of(b"pclr", &pclr));
    file.extend(box_of(b"jp2h", &jp2h));
    file.extend(box_of(b"jp2c", &codestream));
    file
}

/// A page that draws an image whose mask of one bit a pixel is `side` wide and high.
#[cfg(feature = "pdf")]
fn pdf_masked_image(side: u64) -> Vec<u8> {
    let image = pdf_stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
        b"\0",
    );
    let mask = pdf_stream(
        &format!(
            "/ImageMask true /Width {side} /Height {side} /BitsPerComponent 1 /Filter /FlateDecode"
        ),
        &pdf_flate(b"\0"),
    );
    let draw = b"q 60 0 0 30 0 0 cm /Im Do Q";
    pdf_one_page("<< /XObject << /Im 5 0 R >> >>", draw, &[image, mask])
}

/// A page that lists one content stream of 1 MiB `times`.
#[cfg(feature = "pdf")]
fn pdf_repeated_contents(times: usize) -> Vec<u8> {
    let spaces = pdf_stream("/Filter /FlateDecode", &pdf_flate(&vec![b' '; 1 << 20]));
    pdf_page(
        &format!("/Contents [{}]", "4 0 R ".repeat(times)),
        &[spaces],
    )
}

/// A page of `stamps` that share an appearance of 1,000 rectangles.
#[cfg(feature = "pdf")]
fn pdf_shared_appearance(stamps: usize) -> Vec<u8> {
    let appearance = pdf_stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30]",
        &b"0 0 1 1 re f ".repeat(1000),
    );
    let stamp = b"<< /Type /Annot /Subtype /Stamp /Rect [0 0 60 30] /AP << /N 4 0 R >> >>";
    pdf_page(
        &format!("/Annots [{}]", "5 0 R ".repeat(stamps)),
        &[appearance, stamp.to_vec()],
    )
}

/// A page that invokes a form with a path of `points` painted by `paint` `times`.
#[cfg(feature = "pdf")]
fn pdf_painted_path(points: usize, paint: &str, times: usize) -> Vec<u8> {
    let path = "0 0 m ".to_owned() + &"11 12 l 9 8 l ".repeat(points / 2) + paint;
    let form = pdf_stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30] /Filter /FlateDecode",
        &pdf_flate(path.as_bytes()),
    );
    pdf_one_page(
        "<< /XObject << /F1 5 0 R >> >>",
        &b"/F1 Do ".repeat(times),
        &[form],
    )
}

/// A page whose image names a stream of JBIG2 globals that decodes to `bytes`.
#[cfg(feature = "pdf")]
fn pdf_jbig2_globals(bytes: usize) -> Vec<u8> {
    let image = pdf_stream(
        "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 /ColorSpace /DeviceGray /Filter /JBIG2Decode /DecodeParms << /JBIG2Globals 6 0 R >>",
        &jbig2_page(8),
    );
    let globals = pdf_stream("/Filter /FlateDecode", &pdf_flate(&vec![0; bytes]));
    let draw = b"q 60 0 0 30 0 0 cm /Im Do Q";
    pdf_one_page("<< /XObject << /Im 5 0 R >> >>", draw, &[image, globals])
}

/// A document of object streams with a cross-reference stream of `entries` beside its own.
#[cfg(feature = "pdf")]
fn pdf_table_entries(entries: usize) -> Vec<u8> {
    let table = pdf_stream(
        &format!("/Type /XRef /Size {entries} /W [0 1 0] /Root 10 0 R /Filter /FlateDecode"),
        &pdf_flate(&vec![0; entries]),
    );
    pdf_of_object_streams(
        &[
            pdf_object_stream(&[
                (10, b"<< /Type /Catalog /Pages 11 0 R >>"),
                (11, b"<< /Type /Pages /Kids [12 0 R] /Count 1 >>"),
                (12, b"<< /Type /Page /MediaBox [0 0 60 30] >>"),
            ]),
            table,
        ],
        &[(10, 1, 0), (11, 1, 1), (12, 1, 2)],
    )
}

/// A document of `pages` that share a resource dictionary of `names`.
#[cfg(feature = "pdf")]
fn pdf_shared_resources(pages: usize, names: usize) -> Vec<u8> {
    let kids = joined(pages, |page| format!("{} 0 R ", page + 4));
    let names = joined(names, |name| format!("/N{name} 3 0 R "));
    let mut objects = vec![
        format!("<< /Type /Pages /MediaBox [0 0 60 30] /Kids [{kids}] /Count {pages} >>")
            .into_bytes(),
        format!("<< /Font << {names} >> >>").into_bytes(),
    ];
    let page = b"<< /Type /Page /Parent 2 0 R /Resources 3 0 R >>".to_vec();
    objects.extend(std::iter::repeat_n(page, pages));
    pdf_document(&objects)
}

/// A page tree whose nodes each list the next one twice, `levels` deep.
#[cfg(feature = "pdf")]
fn pdf_doubling_pages(levels: usize) -> Vec<u8> {
    let mut objects = vec![b"<< /Type /Pages /Kids 3 0 R >>".to_vec()];
    objects.extend((4..levels + 4).map(|next| {
        let node = format!("<< /Type /Pages /Kids {next} 0 R >> ");
        format!("[{node}{node}]").into_bytes()
    }));
    objects.push(b"[<< /Type /Page /MediaBox [0 0 60 30] >>]".to_vec());
    pdf_document(&objects)
}

/// A page that shows a glyph of an embedded TrueType font `shown` times in text mode `mode`.
#[cfg(feature = "pdf")]
fn pdf_embedded_glyphs(mode: u8, shown: usize) -> Vec<u8> {
    let file = include_bytes!("../../../../tests/fonts/Alpha2Fixture.ttf");
    let font = [
        b"<< /Type /Font /Subtype /Type0 /BaseFont /A /Encoding /Identity-H /DescendantFonts [8 0 R] >>".to_vec(),
        b"<< /Type /FontDescriptor /FontName /A /Flags 4 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /FontFile2 7 0 R >>".to_vec(),
        pdf_stream("/Filter /FlateDecode", &pdf_flate(file)),
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /A /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1 /FontDescriptor 6 0 R >>".to_vec(),
    ];
    pdf_one_page(
        "<< /Font << /F 5 0 R >> >>",
        format!(
            "BT {mode} Tr /F 12 Tf 1 1 Td <{}> Tj ET",
            "0005".repeat(shown)
        )
        .as_bytes(),
        &font,
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_font_descriptor(file: &str) -> Vec<u8> {
    format!(
        "<< /Type /FontDescriptor /FontName /A /Flags 4 /FontBBox [0 0 1000 1000] /ItalicAngle 0 \
         /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /{file} 7 0 R >>"
    )
    .into_bytes()
}

#[cfg(feature = "pdf")]
pub(crate) fn sfnt_font(glyphs: &[Vec<u8>], family: &str) -> Vec<u8> {
    let mut glyf = Vec::new();
    let mut loca = 0_u32.to_be_bytes().to_vec();
    for glyph in glyphs {
        glyf.extend_from_slice(glyph);
        glyf.resize(glyf.len().next_multiple_of(4), 0);
        loca.extend_from_slice(&u32::try_from(glyf.len()).expect("small").to_be_bytes());
    }
    let count = u16::try_from(glyphs.len()).expect("small");
    let words = |words: &[u16]| -> Vec<u8> { words.iter().flat_map(|w| w.to_be_bytes()).collect() };
    let mut head = words(&[1, 0, 1, 0, 0, 0, 0x5f0f, 0x3cf5, 0, 1000]);
    head.extend_from_slice(&[0; 16]);
    head.extend_from_slice(&words(&[0, 0, 1000, 1000, 0, 8, 2, 1, 0]));
    let mut hhea = words(&[1, 0, 800, 0, 0, 1000]);
    hhea.extend_from_slice(&[0; 22]);
    hhea.extend_from_slice(&words(&[1]));
    let mut hmtx = words(&[1000, 0]);
    hmtx.extend_from_slice(&words(&vec![0; glyphs.len() - 1]));
    let mut name = words(&[0, 1, 18, 1, 0, 0, 1]);
    name.extend_from_slice(&words(&[u16::try_from(family.len()).expect("small"), 0]));
    name.extend_from_slice(family.as_bytes());
    let maxp = words(&[
        1, 0, count, 100, 4, 100, 4, 2, 16, 64, 16, 0, 256, 65535, 2048, 8,
    ]);
    let tables = [
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
        (b"name", name),
    ];
    let mut font = words(&[1, 0, 7, 64, 2, 48]);
    let mut body = Vec::new();
    let start = 12 + 16 * tables.len();
    for (tag, table) in tables {
        font.extend_from_slice(tag);
        for word in [0, start + body.len(), table.len()] {
            font.extend_from_slice(&u32::try_from(word).expect("small").to_be_bytes());
        }
        body.extend_from_slice(&table);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    font.extend_from_slice(&body);
    font
}

#[cfg(feature = "pdf")]
pub(crate) fn glyf_header(contours: i16) -> Vec<u8> {
    [contours, 0, 0, 1000, 1000]
        .iter()
        .flat_map(|word| word.to_be_bytes())
        .collect()
}

#[cfg(feature = "pdf")]
pub(crate) fn glyf_composed_of(count: usize, component: u16) -> Vec<u8> {
    const ARGS_ARE_XY: u16 = 0x02;
    const MORE_COMPONENTS: u16 = 0x20;
    let mut glyph = glyf_header(-1);
    for index in 0..count {
        let more = if index + 1 < count {
            MORE_COMPONENTS
        } else {
            0
        };
        glyph.extend_from_slice(&(ARGS_ARE_XY | more).to_be_bytes());
        glyph.extend_from_slice(&component.to_be_bytes());
        glyph.extend_from_slice(&[0, 0]);
    }
    glyph
}

#[cfg(feature = "pdf")]
pub(crate) fn type1_encrypted(plain: &[u8], mut key: u16) -> Vec<u8> {
    [0; 4]
        .iter()
        .chain(plain)
        .map(|byte| {
            let cipher = byte ^ (key >> 8).to_le_bytes()[0];
            key = key
                .wrapping_add(u16::from(cipher))
                .wrapping_mul(52845)
                .wrapping_add(22719);
            cipher
        })
        .collect()
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_type1_font(glyph: &str, copies: usize, after: &[u8]) -> Vec<Vec<u8>> {
    pdf_type1_font_with(["", ""], glyph, copies, after)
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_type1_font_with(
    [header, private_header]: [&str; 2],
    glyph: &str,
    copies: usize,
    after: &[u8],
) -> Vec<Vec<u8>> {
    const CALLS: usize = 30;
    const RETURN: u8 = 11;
    let hstem = [139, 139, 1];
    let mut subrs = vec![[&hstem.repeat(1000)[..], &[RETURN]].concat()];
    for called in 0..3 {
        let call = [139 + called, 10];
        subrs.push([&call.repeat(CALLS)[..], &[RETURN]].concat());
    }
    let mut private = private_header.as_bytes().to_vec();
    private.extend(b"dup /Private 8 dict dup begin /lenIV 4 def /Subrs 4 array\n");
    let mut write = |before: String, code: &[u8], after: &[u8]| {
        let code = type1_encrypted(code, 4330);
        private.extend_from_slice(format!("{before} {} RD ", code.len()).as_bytes());
        private.extend_from_slice(&code);
        private.extend_from_slice(after);
    };
    for (index, subr) in subrs.iter().enumerate() {
        write(format!("dup {index}"), subr, b" NP\n");
    }
    let width = [139, 239, 13];
    let runs = [&width[..], &[142, 10, 14]].concat();
    write(
        "ND 2 index /CharStrings 2 dict dup begin\n/.notdef".into(),
        &[&width[..], &[14]].concat(),
        b" ND\n",
    );
    for _ in 0..copies {
        write(format!("/{glyph}"), &runs, b" ND\n");
    }
    private.extend_from_slice(b"end end\n");
    private.extend_from_slice(after);
    let mut font = format!(
        "%!PS-AdobeFont-1.0: A\n{header}/FontName /A def /FontMatrix [0.001 0 0 0.001 0 0] \
         readonly def /Encoding StandardEncoding def\ncurrentfile eexec\n"
    )
    .into_bytes();
    font.extend(type1_encrypted(&private, 55665));
    vec![
        b"<< /Type /Font /Subtype /Type1 /BaseFont /A /FirstChar 65 /LastChar 65 /Widths [100] \
          /FontDescriptor 6 0 R >>"
            .to_vec(),
        pdf_font_descriptor("FontFile"),
        pdf_stream("/Filter /FlateDecode", &pdf_flate(&font)),
    ]
}

/// ITU-T T.88 7.2.
#[cfg(feature = "pdf")]
pub(crate) fn jbig2_numbered_segment(
    number: u8,
    kind: u8,
    refers_to: &[u8],
    data: &[u8],
) -> Vec<u8> {
    let count = u32::try_from(refers_to.len()).expect("small");
    let mut segment = vec![0, 0, 0, number, kind];
    segment.extend((0xe000_0000 | count).to_be_bytes());
    segment.extend(vec![0; (refers_to.len() + 1).div_ceil(8)]);
    segment.extend(refers_to);
    segment.push(1);
    segment.extend(u32::try_from(data.len()).expect("small").to_be_bytes());
    segment.extend(data);
    segment
}

#[cfg(feature = "pdf")]
pub(crate) fn jbig2_dictionary(flags: u16, exported: u32, new: u32, coded: &[u8]) -> Vec<u8> {
    let mut data = flags.to_be_bytes().to_vec();
    if flags & 1 == 0 {
        data.extend([3, 0xff, 0xfd, 0xff, 2, 0xfe, 0xfe, 0xfe]);
    }
    data.extend(exported.to_be_bytes());
    data.extend(new.to_be_bytes());
    data.extend(coded);
    data
}

/// The Huffman codes of ITU-T T.88 Annex B, written as text.
#[cfg(feature = "pdf")]
#[derive(Default)]
struct HuffmanBits(String);

#[cfg(feature = "pdf")]
impl HuffmanBits {
    fn put(&mut self, code: &str, value: u32, bits: usize) {
        self.0.push_str(code);
        if bits > 0 {
            use std::fmt::Write as _;
            write!(self.0, "{value:0bits$b}").expect("write");
        }
    }

    /// Table B.1.
    fn put_length(&mut self, value: u32) {
        match value {
            0..16 => self.put("0", value, 4),
            16..272 => self.put("10", value - 16, 8),
            272..65_808 => self.put("110", value - 272, 16),
            _ => self.put("111", value - 65_808, 32),
        }
    }

    fn put_bytes(&mut self, bytes: &[u8]) {
        self.align();
        for byte in bytes {
            self.put("", (*byte).into(), 8);
        }
    }

    fn align(&mut self) {
        while !self.0.len().is_multiple_of(8) {
            self.0.push('0');
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        let bytes = self.0.as_bytes().chunks(8);
        bytes
            .map(|bits| bits.iter().fold(0, |byte, bit| byte << 1 | (bit - b'0')))
            .collect()
    }
}

#[cfg(feature = "pdf")]
pub(crate) fn jbig2_huffman_dictionary(width: u32, height: u32) -> Vec<u8> {
    let mut bits = HuffmanBits::default();
    // Table B.4.
    if height < 76 {
        bits.put("11110", height - 12, 6);
    } else {
        bits.put("11111", height - 76, 32);
    }
    // Table B.2.
    if width < 75 {
        bits.put("11110", width - 11, 6);
    } else {
        bits.put("111110", width - 75, 32);
    }
    bits.put("111111", 0, 0);
    // ITU-T T.6 codes a row like the one above it with a one.
    let rows = vec![0xff; height.div_ceil(8) as usize];
    bits.put_length(u32::try_from(rows.len()).expect("small"));
    bits.put_bytes(&rows);
    bits.put_length(0);
    bits.put_length(1);
    jbig2_dictionary(1, 1, 1, &bits.finish())
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_hidden_charstring(shown: usize, headers: [&str; 2], glyph: &str) -> Vec<u8> {
    let decoy = b"/A 1 RD \x0e ND\n";
    pdf_one_page(
        "<< /Font << /F 5 0 R >> >>",
        format!("BT /F 12 Tf 1 1 Td ({}) Tj ET", "A".repeat(shown)).as_bytes(),
        &pdf_type1_font_with(headers, glyph, 1, decoy),
    )
}

#[cfg(feature = "pdf")]
fn pdf_nested_charstrings(entries: usize) -> Vec<u8> {
    let mut lengths = Vec::new();
    let mut held = 0;
    for _ in 0..entries {
        lengths.push(held);
        held += format!("/x {held} y ").len();
    }
    let nested = joined(entries, |at| format!("/x {} y ", lengths[entries - 1 - at]));
    pdf_one_page(
        "<< /Font << /F 5 0 R >> >>",
        b"BT /F 12 Tf 1 1 Td (A) Tj ET",
        &pdf_type1_font("B", 1, nested.as_bytes()),
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_repeated_charstring(copies: usize) -> Vec<u8> {
    pdf_one_page(
        "<< /Font << /F 5 0 R >> >>",
        b"BT /F 12 Tf 1 1 Td (A) Tj ET",
        &pdf_type1_font("A", copies, b""),
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_shared_font_streams(fonts: usize, program: usize, map: usize) -> Vec<u8> {
    let mut file = include_bytes!("../../../../tests/fonts/Alpha2Fixture.ttf").to_vec();
    file.resize(program.max(file.len()), 0);
    let line = "1 beginbfchar <0041> <0041> endbfchar\n";
    let map = line.repeat(map / line.len());
    let mut objects = vec![
        pdf_stream("/Filter /FlateDecode", &pdf_flate(map.as_bytes())),
        pdf_font_descriptor("FontFile2"),
        pdf_stream("/Filter /FlateDecode", &pdf_flate(&file)),
    ];
    objects.extend((0..fonts).map(|font| {
        format!(
            "<< /Type /Font /Subtype /TrueType /BaseFont /A{font} /FontDescriptor 6 0 R \
             /ToUnicode 5 0 R >>"
        )
        .into_bytes()
    }));
    let named = joined(fonts, |font| format!("/F{font} {} 0 R ", font + 8));
    let shown = joined(fonts, |font| format!("/F{font} 12 Tf (A) Tj "));
    pdf_one_page(
        &format!("<< /Font << {named} >> >>"),
        format!("BT {shown} ET").as_bytes(),
        &objects,
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_font_with_metrics(metrics: &str) -> Vec<u8> {
    let mut font = pdf_truetype_font(include_bytes!("../../../../tests/fonts/Alpha2Fixture.ttf"));
    let descendant = font.last_mut().expect("a font");
    descendant.truncate(descendant.len() - b">>".len());
    descendant.extend_from_slice(format!("{metrics} >>").as_bytes());
    pdf_one_page(
        "<< /Font << /F 5 0 R >> >>",
        b"BT /F 12 Tf 1 1 Td <0005> Tj ET",
        &font,
    )
}

#[cfg(feature = "pdf")]
fn pdf_text_in_any_font(shown: usize, fonts: usize) -> Vec<u8> {
    let text = [
        b"/X Do BT /F0 12 Tf (".as_slice(),
        &vec![b'A'; shown],
        b") Tj ET",
    ]
    .concat();
    let mut objects = vec![
        pdf_stream("/Filter /FlateDecode", &pdf_flate(&text)),
        pdf_stream("/Type /XObject /Subtype /Form /BBox [0 0 60 30]", b"Q Q"),
    ];
    objects.extend(
        (0..fonts).map(|_| b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec()),
    );
    let named = joined(fonts, |font| format!("/F{font} {} 0 R ", font + 6));
    pdf_page(
        &format!("/Resources << /XObject << /X 5 0 R >> /Font << {named} >> >> /Contents 4 0 R"),
        &objects,
    )
}

#[cfg(feature = "pdf")]
fn pdf_cyclic_glyphs(fan: usize, levels: u16) -> Vec<u8> {
    let mut objects = pdf_truetype_font(&sfnt_font(&glyf_cycle(fan, levels), "A"));
    objects.insert(0, pdf_stream("", b"BT /F 12 Tf 1 1 Td <0001> Tj ET"));
    pdf_page(
        "/Resources << /Font << /F 5 0 R >> >> /Contents 4 0 R",
        &objects,
    )
}

#[cfg(feature = "pdf")]
pub(crate) fn glyf_cycle(fan: usize, levels: u16) -> Vec<Vec<u8>> {
    let next = (1..=levels).map(|level| glyf_composed_of(fan, level % levels + 1));
    std::iter::once(Vec::new()).chain(next).collect()
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_truetype_font(font: &[u8]) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Font /Subtype /Type0 /BaseFont /A /Encoding /Identity-H \
          /DescendantFonts [8 0 R] >>"
            .to_vec(),
        pdf_font_descriptor("FontFile2"),
        pdf_stream("/Filter /FlateDecode", &pdf_flate(font)),
        b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /A /CIDSystemInfo << /Registry (Adobe) \
          /Ordering (Identity) /Supplement 0 >> /DW 1 /FontDescriptor 6 0 R >>"
            .to_vec(),
    ]
}

#[cfg(feature = "pdf")]
pub(crate) fn pdf_jbig2_references(segments: usize) -> Vec<u8> {
    const SYMBOL_DICTIONARY: u8 = 0;
    const DOUBLINGS: u8 = 19;
    let every_symbol = |count: u32| {
        let mut runs = HuffmanBits::default();
        runs.put_length(0);
        runs.put_length(count);
        jbig2_dictionary(1, count, 0, &runs.finish())
    };
    let one = jbig2_huffman_dictionary(11, 12);
    let mut data = jbig2_page(48);
    data.extend(jbig2_numbered_segment(1, SYMBOL_DICTIONARY, &[], &one));
    for number in 2..=DOUBLINGS + 1 {
        let from = [number - 1; 2];
        let every = every_symbol(1 << (number - 1));
        data.extend(jbig2_numbered_segment(
            number,
            SYMBOL_DICTIONARY,
            &from,
            &every,
        ));
    }
    let refers = [DOUBLINGS + 1; 3];
    let last = jbig2_numbered_segment(DOUBLINGS + 2, SYMBOL_DICTIONARY, &refers, &one);
    data.extend(last.repeat(segments));
    let image = pdf_stream(
        "/Type /XObject /Subtype /Image /Width 48 /Height 48 /BitsPerComponent 1 \
         /ColorSpace /DeviceGray /Filter [/FlateDecode /JBIG2Decode]",
        &pdf_flate(&data),
    );
    pdf_one_page(
        "<< /XObject << /Im 5 0 R >> >>",
        b"q 60 0 0 30 0 0 cm /Im Do Q",
        &[image],
    )
}

/// A GIF whose `frames` each declare a `frame`-sized rectangle but hold one pixel.
#[cfg(feature = "animated-image")]
pub(crate) fn declared_gif(width: u16, height: u16, frames: usize, frame: (u16, u16)) -> Vec<u8> {
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&width.to_le_bytes());
    gif.extend_from_slice(&height.to_le_bytes());
    // A global table of two colors: black and white.
    gif.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
    for _ in 0..frames {
        gif.extend_from_slice(&[0x21, 0xf9, 0x04, 0x00, 10, 0, 0, 0]);
        gif.push(0x2c);
        gif.extend_from_slice(&[0, 0, 0, 0]);
        gif.extend_from_slice(&frame.0.to_le_bytes());
        gif.extend_from_slice(&frame.1.to_le_bytes());
        // Clear, color 0, end: one pixel in 3-bit codes.
        gif.extend_from_slice(&[0x00, 0x02, 0x02, 0x44, 0x01, 0x00]);
    }
    gif.push(0x3b);
    gif
}

#[cfg(feature = "animated-image")]
fn animated_seeds() -> Seeds {
    let webp = |frames: usize| {
        let animation = include_bytes!("../../../../tests/corpus/extensions/animation.webp");
        let frame = [&b"ANMF\x10\0\0\0"[..], &[0; 16]].concat();
        [&animation[..], &frame.repeat(frames)].concat()
    };
    let empty_chunks = [webp(0), b"XXXX\0\0\0\0".repeat(100_000)].concat();
    vec![
        ("frames-10000.gif", declared_gif(1, 1, 10_000, (1, 1))),
        ("frames-10001.gif", declared_gif(1, 1, 10_001, (1, 1))),
        (
            "large-frames-64.gif",
            declared_gif(7680, 4320, 64, (7680, 4320)),
        ),
        (
            "large-frames-65.gif",
            declared_gif(7680, 4320, 65, (7680, 4320)),
        ),
        (
            "frame-past-screen.gif",
            declared_gif(1, 1, 2, (16_000, 16_000)),
        ),
        ("wide-screen.gif", declared_gif(u16::MAX, 1, 1, (1, 1))),
        ("frames-10003.webp", webp(10_000)),
        ("empty-chunks.webp", empty_chunks),
    ]
}

#[cfg(feature = "lottie")]
pub(crate) fn zip_of(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write as _;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, contents) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .expect("entry");
        writer.write_all(contents).expect("write");
    }
    writer.finish().expect("finish").into_inner()
}

/// A dotLottie package whose manifest lists `listed` animations and that holds the last one.
#[cfg(feature = "lottie")]
pub(crate) fn lottie_package_listing(listed: usize) -> Vec<u8> {
    let animations: Vec<_> = (0..listed)
        .map(|index| serde_json::json!({"id": format!("{index:07}")}))
        .collect();
    let manifest = serde_json::json!({"version": "1.0.0", "animations": animations});
    let last = format!("animations/{:07}.json", listed - 1);
    zip_of(&[
        (
            "manifest.json",
            serde_json::to_vec(&manifest).expect("json"),
        ),
        (last.as_str(), lottie_root(&[], &[])),
    ])
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_solid(frames: &serde_json::Value) -> serde_json::Value {
    let mut layer = serde_json::json!({
        "ddd": 0, "ty": 1, "nm": "solid", "sr": 1, "sw": 1920, "sh": 1080, "sc": "#ff0000",
        "ks": lottie_transform(), "st": 0, "bm": 0,
        "ip": frames[0], "op": frames[1],
    });
    if let Some(matte) = frames.get(2) {
        layer[matte.as_str().expect("key")] = serde_json::json!(1);
    }
    layer
}

#[cfg(feature = "lottie")]
pub(crate) fn lottie_scenes(scenes: usize, solids: usize) -> Vec<serde_json::Value> {
    let length = 30 / scenes;
    (0..scenes)
        .flat_map(|scene| {
            let frames = serde_json::json!([scene * length, (scene + 1) * length]);
            std::iter::repeat_n(lottie_solid(&frames), solids)
        })
        .collect()
}
