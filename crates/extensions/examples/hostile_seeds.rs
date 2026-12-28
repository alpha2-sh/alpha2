//! Writes the hostile test documents of one fuzz target into a directory, as seeds.
//!
//! Usage: `cargo run -p alpha2-extensions --example hostile_seeds -- <target> <dir>`

#[cfg(any(feature = "svg", feature = "exr", feature = "lottie"))]
#[path = "../src/tests/hostile.rs"]
mod hostile;

type Seeds = Vec<(&'static str, Vec<u8>)>;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(target), Some(dir)) = (args.next(), args.next()) else {
        eprintln!("usage: hostile_seeds <target> <dir>");
        std::process::exit(2);
    };
    let seeds = match target.as_str() {
        "extension_svg" => svg_seeds(),
        "extension_exr" => exr_seeds(),
        "extension_pdf" => pdf_seeds(),
        "extension_lottie" => lottie_seeds(),
        _ => Vec::new(),
    };
    if seeds.is_empty() {
        eprintln!("no hostile seeds for {target} with these features");
    }
    std::fs::create_dir_all(&dir)?;
    for (name, bytes) in seeds {
        std::fs::write(std::path::Path::new(&dir).join(name), bytes)?;
    }
    Ok(())
}

#[cfg(feature = "svg")]
fn svg_seeds() -> Seeds {
    use hostile::{
        SvgLink, svg_dashed_copies, svg_dense_zigzag, svg_doubling_masks, svg_entity_attribute,
        svg_entity_elements, svg_mask_chain, svg_nested_entity_elements, svg_nested_images,
        svg_nested_patterns, svg_outline, svg_reference_chain, svg_self_referencing_pattern,
    };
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
        ("dense-zigzag.svg", svg_dense_zigzag(300_000).into()),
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
    seeds
}

#[cfg(not(feature = "svg"))]
fn svg_seeds() -> Seeds {
    Vec::new()
}

#[cfg(feature = "lottie")]
fn lottie_seeds() -> Seeds {
    use hostile::{
        lottie_dense_mask, lottie_dense_path, lottie_huge_ellipse, lottie_image_layers,
        lottie_missing_images, lottie_nested_precompositions, lottie_tiny_gradient,
        lottie_trimmed_path, lottie_unpainted_paths,
    };
    vec![
        ("dense-mask.json", lottie_dense_mask(100_000)),
        ("dense-path.json", lottie_dense_path(500_000, &[])),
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
        ("unpainted-paths.json", lottie_unpainted_paths(10_000, 500)),
    ]
}

#[cfg(not(feature = "lottie"))]
fn lottie_seeds() -> Seeds {
    Vec::new()
}

#[cfg(feature = "pdf")]
fn pdf_seeds() -> Seeds {
    use hostile::{
        PDF_RECTANGLE, j2k_codestream, jbig2_page, pdf_coded_image, pdf_content_bomb, pdf_far_path,
        pdf_forms, pdf_image_draws, pdf_nested_flate_forms, pdf_object_stream,
        pdf_of_object_streams, pdf_self_invoking_form, pdf_type3_glyphs,
    };
    vec![
        ("forms-1000.pdf", pdf_forms(1000, 3, PDF_RECTANGLE)),
        ("forms-46.pdf", pdf_forms(46, 3, PDF_RECTANGLE)),
        ("empty-forms-1000.pdf", pdf_forms(1000, 3, b"")),
        ("self-invoking-form.pdf", pdf_self_invoking_form()),
        ("image-draws.pdf", pdf_image_draws(1000, false, true, 1000)),
        ("type3-glyphs.pdf", pdf_type3_glyphs(1000, 10_000)),
        ("content-bomb.pdf", pdf_content_bomb(250 << 20)),
        ("far-path.pdf", pdf_far_path()),
        ("nested-flate-forms.pdf", pdf_nested_flate_forms(2, 45)),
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
    ]
}

#[cfg(not(feature = "pdf"))]
fn pdf_seeds() -> Seeds {
    Vec::new()
}

#[cfg(feature = "exr")]
fn exr_seeds() -> Seeds {
    use hostile::{ExrChunks, ExrPart, exr_file, exr_wrapping_b44};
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

#[cfg(not(feature = "exr"))]
fn exr_seeds() -> Seeds {
    Vec::new()
}
