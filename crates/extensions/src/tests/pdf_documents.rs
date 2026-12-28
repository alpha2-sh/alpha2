use alpha2_model::Rgba;

use std::fmt::Write as _;
use std::io::Write as _;

use super::hostile::{
    PDF_RECTANGLE, j2k_codestream, jbig2_page, jbig2_segment, pdf_coded_image, pdf_content_bomb,
    pdf_far_path, pdf_forms, pdf_image_draws, pdf_named_forms, pdf_nested_flate_forms,
    pdf_object_stream, pdf_of_object_streams, pdf_of_object_streams_with, pdf_one_page, pdf_page,
    pdf_self_invoking_form, pdf_stream as stream, pdf_type3_glyphs,
};
use super::*;

use hayro_svg::hayro_syntax::Pdf;
use hayro_svg::hayro_syntax::object::{ObjectIdentifier, Stream};

const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);

fn pdf_source(page: u32, background: Rgba) -> ProviderSource {
    ProviderSource::Pdf { page, background }
}

/// A one-page document of `content` with `resources` and `extra` objects numbered from 5.
fn one_page(resources: &str, content: &[u8], extra: &[Vec<u8>]) -> Arc<[u8]> {
    pdf_one_page(resources, content, extra).into()
}

fn open(
    bytes: Arc<[u8]>,
    source: &ProviderSource,
) -> Result<Box<dyn crate::VisualSource>, ExtensionError> {
    Registry::with_defaults().open(source, Some(bytes), Arc::new(NoResources))
}

fn pixel(frame: &crate::VisualFrame, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * frame.width + x) * 4) as usize;
    <[u8; 4]>::try_from(&frame.pixels.rgba8().expect("rgba8")[at..at + 4]).expect("pixel")
}

#[test]
fn a_pdf_is_probed_as_its_pages_at_96_dpi_and_opens_the_page_it_names() {
    let registry = Registry::with_defaults();
    let file = bytes("pages.pdf");
    let (provider, report) = registry.probe(&file).expect("claimed").expect("probe");
    assert_eq!(provider, "pdf");
    assert_eq!(
        (report.format, report.width, report.height),
        (Format::Pdf, 793, 1123),
        "A4 at 96 dpi"
    );
    assert_eq!(report.timing, Timing::Static);
    assert_eq!(
        (report.items.clone(), report.item.clone()),
        (vec!["1".into(), "2".into()], Some("1".into()))
    );

    let mut first = open(Arc::clone(&file), &pdf_source(1, WHITE)).expect("page 1");
    assert_eq!(first.report().diagnostics, Vec::new());
    let frame = first.render(ms(0), (0, 0)).expect("frame");
    assert_eq!((frame.width, frame.height), (793, 1123));
    assert_eq!(
        pixel(&frame, 100, 100),
        [255, 0, 0, 255],
        "the red left half"
    );
    assert_eq!(pixel(&frame, 700, 100), [255, 255, 255, 255], "white paper");

    let second = open(Arc::clone(&file), &pdf_source(2, WHITE)).expect("page 2");
    assert_eq!(
        (
            second.report().width,
            second.report().height,
            second.report().item.clone()
        ),
        (1056, 816, Some("2".into())),
        "Letter turned 90 degrees"
    );
    assert!(matches!(
        open(file, &pdf_source(3, WHITE)),
        Err(ExtensionError::Malformed(reason)) if reason.contains("page 3 of 2")
    ));
}

#[test]
fn bytes_before_the_pdf_header_are_allowed_as_readers_allow_them() {
    let file = bytes("pages.pdf");
    let mut shifted = b"junk before the header\n".repeat(20);
    shifted.extend_from_slice(&file);
    let (provider, _) = Registry::with_defaults()
        .probe(&shifted)
        .expect("claimed")
        .expect("probe");
    assert_eq!(provider, "pdf");
    let mut late = vec![b' '; 1024];
    late.extend_from_slice(&file);
    assert!(Registry::with_defaults().probe(&late).is_none());
}

#[test]
fn the_background_is_painted_under_the_transparent_page() {
    let file = bytes("pages.pdf");
    let paper = |background: Rgba| {
        let mut page = open(Arc::clone(&file), &pdf_source(1, background)).expect("open");
        let frame = page.render(ms(0), (0, 0)).expect("frame");
        (pixel(&frame, 700, 100), pixel(&frame, 100, 100))
    };
    assert_eq!(
        paper(Rgba::new(0.0, 0.0, 0.0, 0.0)),
        ([0, 0, 0, 0], [255, 0, 0, 255])
    );
    assert_eq!(
        paper(Rgba::new(1.0, 1.0, 1.0, 0.5)),
        ([128, 128, 128, 128], [255, 0, 0, 255])
    );
}

#[test]
fn an_owner_password_opens_and_a_user_password_is_refused() {
    let mut owner = open(bytes("owner-password.pdf"), &pdf_source(1, WHITE)).expect("open");
    let frame = owner.render(ms(0), (0, 0)).expect("frame");
    assert_eq!(pixel(&frame, 42, 42), [255, 0, 0, 255]);
    assert!(matches!(
        open(bytes("user-password.pdf"), &pdf_source(1, WHITE)),
        Err(ExtensionError::Unsupported(reason)) if reason.contains("password")
    ));
}

#[test]
fn text_in_a_font_the_pdf_does_not_embed_is_drawn_with_a_standard_font_and_reported() {
    let font = |name: &str| {
        format!(
            "<< /Font << /F1 << /Type /Font /Subtype /TrueType /BaseFont /{name} /FirstChar 65 /LastChar 65 /Widths [600] >> >> >>"
        )
    };
    let drawn = |name: &str| {
        let file = one_page(&font(name), b"BT /F1 20 Tf 5 5 Td (AAA) Tj ET", &[]);
        let mut page = open(file, &pdf_source(1, Rgba::new(0.0, 0.0, 0.0, 0.0))).expect("open");
        let frame = page.render(ms(0), (0, 0)).expect("frame");
        assert!(
            frame
                .pixels
                .rgba8()
                .expect("rgba8")
                .iter()
                .any(|&sample| sample > 0),
            "{name}"
        );
        page.report().diagnostics.clone()
    };
    assert_eq!(
        drawn("ABCDEF+FancySans"),
        vec![Diagnostic::SubstitutedFont {
            families: "FancySans".into()
        }]
    );
    assert_eq!(drawn("Courier"), Vec::new());
}

#[track_caller]
fn refused_saying(file: Vec<u8>, says: &str) {
    match open(file.into(), &pdf_source(1, WHITE)) {
        Err(ExtensionError::Budget(reason)) if reason.contains(says) => {}
        other => panic!("expected `too large: ...{says}...`, got {:?}", other.err()),
    }
}

#[test]
fn a_page_is_held_to_what_its_forms_draw_each_time_they_are_invoked() {
    // 97,336 rectangles open; a million are refused before hayro converts the page.
    open(
        pdf_forms(46, 3, PDF_RECTANGLE).into(),
        &pdf_source(1, WHITE),
    )
    .expect("46^3 draws open");
    refused_saying(
        pdf_forms(100, 3, PDF_RECTANGLE),
        "the page draws more than 262144",
    );
    refused_saying(pdf_self_invoking_form(), "draws itself");
}

#[test]
fn a_page_of_a_billion_form_invocations_is_refused_before_it_is_converted() {
    refused_saying(
        pdf_forms(1000, 3, PDF_RECTANGLE),
        "the page draws more than 262144",
    );
}

fn with_bad_checksums(mut pdf: Vec<u8>) -> Vec<u8> {
    let mut from = 0;
    while let Some(filter) = find(&pdf[from..], b"/FlateDecode").map(|at| from + at) {
        let end = filter + find(&pdf[filter..], b"\nendstream").expect("the stream ends");
        pdf[end - 1] ^= 0xff;
        from = end;
    }
    pdf
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[test]
fn a_page_whose_form_stream_does_not_inflate_to_its_end_is_refused() {
    let file = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/corpus/hostile/extension_pdf/form-stream-invalid-distance.pdf"),
    )
    .expect("the hostile page");
    match open(file.into(), &pdf_source(1, WHITE)) {
        Err(ExtensionError::Malformed(reason)) if reason.contains("damaged") => {}
        other => panic!("expected a damaged stream, got {:?}", other.err()),
    }
}

#[test]
fn a_form_whose_checksum_is_wrong_still_counts_what_it_invokes() {
    refused_saying(
        with_bad_checksums(pdf_forms(100, 3, PDF_RECTANGLE)),
        "the page draws more than 262144",
    );
}

#[test]
fn every_form_invocation_counts_even_of_a_form_that_draws_nothing() {
    open(pdf_forms(46, 3, b"").into(), &pdf_source(1, WHITE)).expect("46^3 invocations open");
    refused_saying(pdf_forms(1000, 3, b""), "the page draws more than 262144");
}

#[test]
fn a_page_is_held_to_the_pixels_and_data_its_image_draws_write() {
    // A flat 4 MP image drawn 10 times opens; 100 times it decodes 400 MP.
    open(
        pdf_image_draws(2000, true, false, 10).into(),
        &pdf_source(1, WHITE),
    )
    .expect("ten draws open");
    refused_saying(
        pdf_image_draws(2000, true, false, 100),
        "image draws decode more than",
    );
    refused_saying(
        pdf_image_draws(1000, false, true, 1000),
        "image draws decode more than",
    );
}

#[test]
fn a_page_is_held_to_what_its_type3_glyphs_draw() {
    open(pdf_type3_glyphs(10, 100).into(), &pdf_source(1, WHITE)).expect("small text opens");
    refused_saying(
        pdf_type3_glyphs(1000, 10_000),
        "the page draws more than 262144",
    );
}

#[test]
fn a_page_is_held_to_what_its_content_streams_decode_to_together() {
    refused_saying(
        pdf_content_bomb(250 << 20),
        "content streams decode to more than 33554432",
    );
}

#[test]
fn an_image_is_sized_from_its_own_coded_data() {
    // One pixel by the dictionary; 3.6 and 4.3 billion by their codecs.
    let jpx = |side, draws| {
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter /JPXDecode",
            &j2k_codestream(side),
            draws,
        )
    };
    refused_saying(jpx(60_000, 1), "decode to more than");
    refused_saying(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 1 /Filter /JBIG2Decode",
            &jbig2_page(65_535),
            1,
        ),
        "decode to more than",
    );
    refused_saying(
        pdf_coded_image(
            "/Height 30000 /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 1000000 >>",
            &[0, 0x10, 1, 0, 0x10, 1],
            1,
        ),
        "decode to more than",
    );
    refused_saying(
        pdf_coded_image(
            "/Height 0 /BitsPerComponent 1 /Filter /CCITTFaxDecode /DecodeParms << /K -1 >>",
            &[0, 0x10, 1, 0, 0x10, 1],
            1,
        ),
        "row count is not given",
    );
    // A 4000 x 4000 codestream counts as 16 MP: ten draws are past four canvases.
    open(jpx(4000, 1).into(), &pdf_source(1, WHITE)).expect("one draw opens");
    refused_saying(jpx(4000, 10), "image draws decode more than");
    let inline = pdf_one_page(
        "<< >>",
        b"q 60 0 0 30 0 0 cm BI /W 1 /H 30000 /CS /G /BPC 1 /F /CCF /DP << /K -1 /Columns 1000000 >> ID \x00\x10\x01 EI Q",
        &[],
    );
    refused_saying(inline, "decode to more than");
}

#[test]
fn an_image_whose_codestream_does_not_parse_is_reported_unreadable() {
    let truncated = j2k_codestream(16)[..20].to_vec();
    let source = open(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter /JPXDecode",
            &truncated,
            1,
        )
        .into(),
        &pdf_source(1, WHITE),
    )
    .expect("open");
    assert!(
        source
            .report()
            .diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic, Diagnostic::UnreadableImage { .. })),
        "{:?}",
        source.report().diagnostics
    );
}

#[test]
fn a_probe_refuses_a_first_page_that_opening_refuses() {
    let file = pdf_far_path();
    let probed = Registry::with_defaults().probe(&file).expect("claimed");
    let opened = open(file.into(), &pdf_source(1, WHITE));
    match (probed, opened) {
        (Err(ExtensionError::Budget(probed)), Err(ExtensionError::Budget(opened))) => {
            assert_eq!(probed, opened);
        }
        (probed, opened) => panic!("probe {:?}, open {:?}", probed.err(), opened.err()),
    }
}

#[test]
fn a_page_reports_the_images_it_holds() {
    // An incompressible 256 x 256 RGB image stays about 196 kB as PNG.
    let mut state = 0x2545_f491_u32;
    let noise: Vec<u8> = (0..256 * 256 * 3)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        })
        .collect();
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 256 /Height 256 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        &noise,
    );
    let file = one_page(
        "<< /XObject << /Im1 5 0 R >> >>",
        b"q 60 0 0 30 0 0 cm /Im1 Do Q",
        &[image],
    );
    let source = open(file, &pdf_source(1, WHITE)).expect("open");
    assert!(
        source.resident_bytes() > 190_000,
        "{}",
        source.resident_bytes()
    );
}

#[test]
fn a_page_whose_images_or_streams_decode_too_large_is_refused_before_it_is_drawn() {
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 30000 /Height 30000 /ColorSpace /DeviceGray /BitsPerComponent 8",
        b"\x00",
    );
    let file = one_page(
        "<< /XObject << /Im1 5 0 R >> >>",
        b"q 60 0 0 30 0 0 cm /Im1 Do Q",
        &[image],
    );
    assert!(matches!(
        open(file, &pdf_source(1, WHITE)),
        Err(ExtensionError::Budget(reason)) if reason.contains("pixels")
    ));

    let inline = one_page(
        "<< >>",
        b"q 60 0 0 30 0 0 cm BI /W 30000 /H 30000 /CS /G /BPC 8 ID \x00 EI Q",
        &[],
    );
    assert!(matches!(
        open(inline, &pdf_source(1, WHITE)),
        Err(ExtensionError::Budget(reason)) if reason.contains("pixels")
    ));

    // 260 MiB of spaces, a valid content stream, in about 260 KB of Flate.
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let spaces = vec![b' '; 1 << 20];
    for _ in 0..260 {
        encoder.write_all(&spaces).expect("compress");
    }
    let bomb = stream(
        "/Filter /FlateDecode",
        &encoder.finish().expect("compressed"),
    );
    let file = one_page(
        "<< /XObject << /Fm1 5 0 R >> >>",
        b"/Fm1 Do",
        &[[
            b"<< /Type /XObject /Subtype /Form /BBox [0 0 60 30] /Filter /FlateDecode ".as_slice(),
            &bomb[3..],
        ]
        .concat()],
    );
    assert!(matches!(
        open(file, &pdf_source(1, WHITE)),
        Err(ExtensionError::Budget(reason)) if reason.contains("decode to more than")
    ));
}

#[test]
fn malformed_and_empty_documents_are_refused() {
    assert!(matches!(
        open(
            Arc::from(&b"%PDF-1.4\nnot a document"[..]),
            &pdf_source(1, WHITE)
        ),
        Err(ExtensionError::Malformed(_))
    ));
    assert!(matches!(
        open(Arc::from(&b"<svg/>"[..]), &pdf_source(1, WHITE)),
        Err(ExtensionError::Mismatch(_))
    ));
}

fn hex(data: &[u8]) -> Vec<u8> {
    let mut text: Vec<u8> = data
        .iter()
        .flat_map(|byte| format!("{byte:02x}").into_bytes())
        .collect();
    text.push(b'>');
    text
}

#[test]
fn an_image_codec_after_another_filter_is_sized_from_its_own_coded_data() {
    refused_saying(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter /JPXDecode",
            &j2k_codestream(12_000),
            1,
        ),
        "decode to more than",
    );
    refused_saying(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter [/ASCIIHexDecode /JPXDecode]",
            &hex(&j2k_codestream(12_000)),
            1,
        ),
        "decode to more than",
    );
    refused_saying(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter [/Crypt /JPXDecode]",
            &j2k_codestream(12_000),
            1,
        ),
        "decode to more than",
    );
    refused_saying(
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 1 /Filter [/ASCIIHexDecode /JBIG2Decode]",
            &hex(&jbig2_page(12_000)),
            1,
        ),
        "decode to more than",
    );
}

#[test]
fn a_ccitt_image_is_sized_from_the_parameters_hayro_decodes_it_with() {
    let ccitt = |entries: &str| {
        pdf_coded_image(
            &format!("/BitsPerComponent 1 {entries}"),
            &[0, 0x10, 1, 0, 0x10, 1],
            1,
        )
    };
    refused_saying(
        ccitt("/Height 30000 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 10000 >>"),
        "decode to more than",
    );
    // hayro reads `DP` before `DecodeParms` for a single filter.
    refused_saying(
        ccitt(
            "/Height 30000 /Filter /CCITTFaxDecode /DecodeParms << /K -1 /Columns 1 >> /DP << /K -1 /Columns 10000 >>",
        ),
        "decode to more than",
    );
    // hayro ignores a dictionary for a filter array and decodes 1728 columns.
    refused_saying(
        ccitt("/Height 100000 /Filter [/CCITTFaxDecode] /DecodeParms << /K -1 /Columns 1 >>"),
        "decode to more than",
    );
    // hayro takes the entry at the filter's place in the array, unknown filters included.
    refused_saying(
        ccitt(
            "/Height 30000 /Filter [/Foo /CCITTFaxDecode] /DecodeParms [<< /Columns 1 >> << /K -1 /Columns 10000 >>]",
        ),
        "decode to more than",
    );
}

fn lzw_runs(cycles: usize, codes: usize, early_change: bool) -> (Vec<u8>, usize) {
    let width = |entries: usize| match entries + 258 + usize::from(early_change) {
        ..512 => 9,
        512..1024 => 10,
        1024..2048 => 11,
        _ => 12,
    };
    let (mut out, mut bits, mut held) = (Vec::new(), 0_u64, 0_u32);
    let mut put = |code: usize, width: u32| {
        bits = (bits << width) | code as u64;
        held += width;
        while held >= 8 {
            held -= 8;
            out.push(u8::try_from((bits >> held) & 0xff).expect("byte"));
        }
    };
    let mut decoded = 0;
    let mut current = 9;
    for _ in 0..cycles {
        put(256, current);
        put(usize::from(b'a'), 9);
        decoded += 1;
        for at in 1..codes {
            put(258 + at - 1, width(at - 1));
            decoded += at + 1;
        }
        current = width(codes - 1);
    }
    put(257, current);
    put(0, 7);
    (out, decoded)
}

#[test]
fn an_lzw_stream_is_decoded_with_the_early_change_hayro_reads() {
    let image = |entries: &str, early_change: bool| {
        let (coded, decoded) = lzw_runs(42, 3800, early_change);
        assert!(decoded as u64 > 256 << 20, "{decoded}");
        pdf_coded_image(
            &format!("/Height 1 /BitsPerComponent 8 {entries}"),
            &coded,
            1,
        )
    };
    refused_saying(image("/Filter /LZWDecode", true), "decode to more than");
    refused_saying(
        image(
            "/Filter /LZWDecode /DecodeParms << /EarlyChange 0 >>",
            false,
        ),
        "decode to more than",
    );
    refused_saying(
        image(
            "/Filter [/LZWDecode] /DecodeParms [<< /EarlyChange 0 >>]",
            false,
        ),
        "decode to more than",
    );
    refused_saying(
        image("/Filter /LZWDecode /DP << /EarlyChange 0 >>", false),
        "decode to more than",
    );
}

fn jpeg_after(before: &[u8], width: u16, height: u16) -> Vec<u8> {
    let mut jpeg = vec![0xff, 0xd8];
    jpeg.extend(before);
    jpeg.extend([0xff, 0xc0, 0x00, 0x0b, 0x08]);
    jpeg.extend(height.to_be_bytes());
    jpeg.extend(width.to_be_bytes());
    jpeg.extend([1, 1, 0x11, 0]);
    jpeg.extend([0xff, 0xda, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
    jpeg
}

/// A JPEG that zune-jpeg reads at `side` x `side`, and whose frame header hayro-syntax takes for
/// a 1 x 1 one, so it does not cut the size to what the page declares: zune-jpeg skips the bytes
/// after a TEM marker, and hayro-syntax reads them.
fn jpeg_of_two_sizes(side: u16) -> Vec<u8> {
    let hidden = &jpeg_after(&[], 1, 1)[2..15];
    let segment = [&[0xff, 0x01, 0x00, 0x0f], hidden].concat();
    jpeg_after(&segment, side, side)
}

fn flate(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("compressed")
}

#[test]
fn an_inline_image_and_a_soft_mask_are_sized_from_their_decoded_codec_bytes() {
    let mut content = b"q 60 0 0 30 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 /F [/Fl /DCT] ID ".to_vec();
    content.extend(flate(&jpeg_of_two_sizes(60_000)));
    content.extend(b" EI Q");
    refused_saying(pdf_one_page("<< >>", &content, &[]), "decode to more than");

    let image = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 6 0 R",
        b"\x00",
    );
    let mask = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]",
        &flate(&jpeg_of_two_sizes(60_000)),
    );
    refused_saying(
        pdf_one_page(
            "<< /XObject << /Im 5 0 R >> >>",
            b"q 60 0 0 30 0 0 cm /Im Do Q",
            &[image, mask],
        ),
        "decode to more than",
    );
}

#[test]
fn what_filters_decode_before_an_image_codec_counts_for_every_image() {
    let zeros = flate(&vec![0; 10 << 20]);
    let images: Vec<Vec<u8>> = (0..30)
        .map(|_| {
            stream(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]",
                &zeros,
            )
        })
        .collect();
    let names = (0..30).fold(String::new(), |mut names, at| {
        let _ = write!(names, "/Im{at} {} 0 R ", at + 5);
        names
    });
    refused_saying(
        pdf_one_page(&format!("<< /XObject << {names}>> >>"), b"", &images),
        "streams decode to more than",
    );
    let few = pdf_one_page(
        "<< /XObject << /Im0 5 0 R /Im1 6 0 R >> >>",
        b"",
        &images[..2],
    );
    open(few.into(), &pdf_source(1, WHITE)).expect("two open");
}

#[test]
fn an_image_codec_followed_by_another_filter_is_refused() {
    let file = pdf_coded_image(
        "/Height 1 /BitsPerComponent 8 /Filter [/DCTDecode /ASCIIHexDecode]",
        &jpeg_after(&[], 1, 1),
        1,
    );
    assert!(matches!(
        open(file.into(), &pdf_source(1, WHITE)),
        Err(ExtensionError::Unsupported(reason)) if reason.contains("followed by another filter")
    ));
}

#[test]
fn a_jpeg_is_sized_as_hayro_decodes_it() {
    let page = |jpeg: &[u8], draws| {
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 8 /Filter [/FlateDecode /DCTDecode]",
            &flate(jpeg),
            draws,
        )
    };
    open(
        page(&jpeg_of_two_sizes(4000), 1).into(),
        &pdf_source(1, WHITE),
    )
    .expect("one draw opens");
    refused_saying(
        page(&jpeg_of_two_sizes(4000), 10),
        "image draws decode more than",
    );
    // hayro writes the declared 1 x 1 into a header that codes more.
    open(
        page(&jpeg_after(&[], 60_000, 60_000), 10).into(),
        &pdf_source(1, WHITE),
    )
    .expect("a JPEG cut to one pixel opens");
}

const TOO_MANY_DRAWS: &str = "the page draws more than 262144";

#[test]
fn a_form_named_like_a_page_key_is_counted_per_invocation() {
    for name in [
        "F1", "A", "B", "P", "AA", "Dest", "Parent", "Metadata", "Thumb",
    ] {
        refused_saying(
            pdf_named_forms(|_| name.to_owned(), 2, 18, PDF_RECTANGLE),
            TOO_MANY_DRAWS,
        );
    }
}

#[test]
fn a_resource_dictionary_that_says_type_page_is_walked() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30]",
        &b"0 0 1 1 re f ".repeat(3000),
    );
    for entry in ["", "/Type /Page"] {
        refused_saying(
            pdf_one_page(
                &format!("<< /XObject << {entry} /F1 5 0 R >> >>"),
                &b"/F1 Do ".repeat(100),
                std::slice::from_ref(&form),
            ),
            TOO_MANY_DRAWS,
        );
    }
}

#[test]
fn a_content_stream_that_is_also_a_color_space_entry_is_counted() {
    let content = b"0 0 1 1 re f ".repeat(300_000);
    for resources in ["<< >>", "<< /ColorSpace << /X 4 0 R >> >>"] {
        refused_saying(pdf_one_page(resources, &content, &[]), TOO_MANY_DRAWS);
    }
}

#[test]
fn a_soft_mask_group_without_a_subtype_is_counted() {
    for subtype in ["/Subtype /Form", ""] {
        let group = stream(
            &format!(
                "/Type /XObject {subtype} /Group << /S /Transparency /CS /DeviceGray >> /BBox [0 0 60 30]"
            ),
            &b"0 0 1 1 re f ".repeat(300_000),
        );
        refused_saying(
            pdf_one_page(
                "<< /ExtGState << /G0 << /SMask << /S /Luminosity /G 5 0 R >> >> >> >>",
                b"/G0 gs 0 0 60 30 re f",
                &[group],
            ),
            TOO_MANY_DRAWS,
        );
    }
}

#[test]
fn a_pattern_without_a_pattern_type_is_counted() {
    for kind in ["/PatternType 1", ""] {
        let pattern = stream(
            &format!(
                "{kind} /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << >>"
            ),
            &b"0 0 1 1 re f ".repeat(300_000),
        );
        refused_saying(
            pdf_one_page(
                "<< /Pattern << /P1 5 0 R >> >>",
                b"/Pattern cs /P1 scn 0 0 60 30 re f",
                &[pattern],
            ),
            TOO_MANY_DRAWS,
        );
    }
}

#[test]
fn a_type3_font_set_by_a_graphics_state_is_counted() {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>".to_vec();
    let glyph = stream(
        "",
        &[b"1 0 d0 ".as_slice(), &b"0 0 1 1 re f ".repeat(1000)].concat(),
    );
    let text = [b"BT /G0 gs (".as_slice(), &b"a".repeat(1000), b") Tj ET"].concat();
    refused_saying(
        pdf_one_page(
            "<< /ExtGState << /G0 << /Font [5 0 R 1] >> >> >>",
            &text,
            &[font, glyph],
        ),
        TOO_MANY_DRAWS,
    );
}

#[test]
fn text_after_a_form_that_restores_its_callers_state_counts_as_any_glyph() {
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 6 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>".to_vec();
    let glyph = stream(
        "",
        &[b"1 0 d0 ".as_slice(), &b"0 0 1 1 re f ".repeat(1000)].concat(),
    );
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30] /Resources << >>",
        b"Q Q",
    );
    let text = [
        b"/T 1 Tf q /H 1 Tf /F1 Do BT (".as_slice(),
        &b"a".repeat(1000),
        b") Tj ET",
    ]
    .concat();
    refused_saying(
        pdf_one_page(
            "<< /Font << /T 5 0 R /H << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> /XObject << /F1 7 0 R >> >>",
            &text,
            &[font, glyph, form],
        ),
        TOO_MANY_DRAWS,
    );
}

#[test]
fn a_content_stream_counts_each_time_the_page_lists_it() {
    let listed = |megabytes: usize, times: usize| {
        pdf_page(
            &format!("/Contents [{}]", "4 0 R ".repeat(times)),
            &[stream("", &vec![b' '; megabytes << 20])],
        )
    };
    open(listed(1, 20).into(), &pdf_source(1, WHITE)).expect("20 MiB open");
    for page in [listed(40, 1), listed(1, 40)] {
        refused_saying(page, "content streams decode to more than 33554432");
    }
}

#[test]
fn an_appearance_shared_by_annotations_counts_for_each() {
    let page = |annotations: usize| {
        let appearance = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 60 30]",
            &b"0 0 1 1 re f ".repeat(1000),
        );
        let annotation = b"<< /Type /Annot /Subtype /Stamp /Rect [0 0 60 30] /AP << /N 4 0 R >> >>";
        pdf_page(
            &format!("/Annots [{}]", "5 0 R ".repeat(annotations)),
            &[appearance, annotation.to_vec()],
        )
    };
    open(page(20).into(), &pdf_source(1, WHITE)).expect("20 stamps open");
    refused_saying(page(300), TOO_MANY_DRAWS);
}

#[test]
fn an_operator_split_over_two_content_streams_is_counted() {
    let form = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 60 30]",
        &b"0 0 1 1 re f ".repeat(300_000),
    );
    refused_saying(
        pdf_page(
            "/Resources << /XObject << /F1 6 0 R >> >> /Contents [4 0 R 5 0 R]",
            &[stream("", b"/F1"), stream("", b"Do"), form],
        ),
        TOO_MANY_DRAWS,
    );
}

#[test]
fn a_page_of_several_streams_with_a_dangling_name_and_optional_content_opens() {
    let page = pdf_page(
        "/Resources << /XObject << /Gone 90 0 R >> /Properties << /Layer 7 0 R >> >> /Contents [4 0 R 5 0 R 6 0 R]",
        &[
            stream("", b"/OC /Layer BDC 1 0 0 rg 0 0"),
            stream("", b"60 30 re f"),
            stream("", b"/Gone Do EMC"),
            b"<< /Type /OCG /Name (Layer) >>".to_vec(),
        ],
    );
    let frame = open(page.into(), &pdf_source(1, WHITE))
        .expect("opens")
        .render(MediaTime::ZERO, (0, 0))
        .expect("renders");
    assert_eq!(pixel(&frame, 10, 10), [255, 0, 0, 255]);
}

fn page_of_masked_images(key: &str, mask: &[u8], draws: usize) -> Vec<u8> {
    let image = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray \
             /BitsPerComponent 8 /{key} 6 0 R"
        ),
        b"\x00",
    );
    page_of_image_draws(&[image, mask.to_vec()], draws)
}

fn page_of_image_draws(objects: &[Vec<u8>], draws: usize) -> Vec<u8> {
    pdf_one_page(
        "<< /XObject << /Im 5 0 R >> >>",
        &b"q 60 0 0 30 0 0 cm /Im Do Q\n".repeat(draws),
        objects,
    )
}

fn bilevel_mask(entries: &str, side: u64, data: &[u8]) -> Vec<u8> {
    stream(
        &format!(
            "{entries} /ImageMask true /Width {side} /Height {side} /BitsPerComponent 1 \
             /Filter /FlateDecode"
        ),
        &flate(data),
    )
}

#[test]
fn an_explicit_mask_is_charged_for_every_draw_like_a_soft_mask() {
    let mask = bilevel_mask("/Type /XObject /Subtype /Image", 2000, &vec![0; 250 * 2000]);
    for key in ["SMask", "Mask"] {
        open(
            page_of_masked_images(key, &mask, 1).into(),
            &pdf_source(1, WHITE),
        )
        .expect("one draw opens");
        refused_saying(
            page_of_masked_images(key, &mask, 40),
            "image draws decode more than",
        );
    }
    let matte = bilevel_mask("/Matte [0]", 2000, &vec![0; 250 * 2000]);
    refused_saying(
        page_of_masked_images("SMask", &matte, 20),
        "image draws decode more than",
    );
}

#[test]
fn an_explicit_mask_without_a_subtype_is_sized_as_an_image() {
    for entries in ["/Type /XObject /Subtype /Image", ""] {
        let mask = bilevel_mask(entries, 50_000, b"\0");
        refused_saying(
            page_of_masked_images("Mask", &mask, 1),
            "decode to more than",
        );
    }
}

#[test]
fn a_mask_of_nine_exapixels_is_refused_without_reserving_it() {
    let mask = bilevel_mask("", 3_000_000_000, b"\0");
    refused_saying(
        page_of_masked_images("Mask", &mask, 1),
        "images decode to more than",
    );
}

#[test]
fn jbig2_globals_count_against_the_page() {
    let page = |globals: usize| {
        let image = stream(
            "/Type /XObject /Subtype /Image /Width 8 /Height 8 /BitsPerComponent 1 \
             /ColorSpace /DeviceGray /Filter /JBIG2Decode \
             /DecodeParms << /JBIG2Globals 6 0 R >>",
            &jbig2_page(8),
        );
        let globals = stream("/Filter /FlateDecode", &flate(&vec![0; globals]));
        page_of_image_draws(&[image, globals], 1)
    };
    open(page(1 << 10).into(), &pdf_source(1, WHITE)).expect("1 KB of globals opens");
    refused_saying(page(300 << 20), "streams decode to more than 268435456");
}

#[test]
fn a_jbig2_image_is_charged_for_the_regions_larger_than_its_page() {
    let page = |kind: u8, side: u32, grid: u32, unknown_length: bool| {
        let mut region = Vec::new();
        for word in [side, side, 0, 0] {
            region.extend_from_slice(&word.to_be_bytes());
        }
        if grid > 0 {
            region.extend_from_slice(&[0, 1]);
            region.extend_from_slice(&[grid.to_be_bytes(), grid.to_be_bytes()].concat());
            region.extend_from_slice(&[0; 12]);
        } else {
            // T.88 7.4.6: MMR coding, which ends at once.
            region.extend_from_slice(&[0, 1, 0, 0x10, 1, 0, 0x10, 1]);
        }
        let mut coded = jbig2_page(8);
        coded.extend(jbig2_segment(1, 48 + 14, b"note"));
        let mut segment = jbig2_segment(2, kind, &region);
        if unknown_length {
            segment[7..11].copy_from_slice(&[0xff; 4]);
            segment.extend_from_slice(&[0; 6]);
        }
        coded.extend(segment);
        coded.extend(jbig2_segment(3, 49, &[]));
        pdf_coded_image(
            "/Height 1 /BitsPerComponent 1 /Filter /JBIG2Decode",
            &coded,
            1,
        )
    };
    let (generic, intermediate, halftone) = (38, 36, 22);
    open(page(generic, 8, 0, false).into(), &pdf_source(1, WHITE)).expect("a region opens");
    for hostile in [
        page(generic, 65_535, 0, false),
        page(generic, 65_535, 0, true),
        page(intermediate, 65_535, 0, false),
        page(halftone, 8, 65_535, false),
    ] {
        refused_saying(hostile, "images decode to more than");
    }
}

/// A JP2 file (ITU-T T.800 Annex I) with a palette box and `components` in its SIZ marker.
fn jp2_with_palette(side: u32, components: u16) -> Vec<u8> {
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

#[test]
fn a_jpeg_2000_palette_is_charged_for_every_plane() {
    let page = |components| {
        let image = stream(
            "/Type /XObject /Subtype /Image /Width 1000 /Height 1000 /BitsPerComponent 8 \
             /ColorSpace /DeviceRGB /Filter /JPXDecode",
            &jp2_with_palette(1000, components),
        );
        page_of_image_draws(&[image], 1)
    };
    open(page(3).into(), &pdf_source(1, WHITE)).expect("3 planes open");
    refused_saying(page(400), "streams decode to more than 268435456");
}

#[test]
fn an_image_of_many_components_is_charged_for_each() {
    let page = |names: usize| {
        let space = format!(
            "[/DeviceN [{}] /DeviceGray << /FunctionType 4 /Domain [{}] /Range [0 1] >>]",
            "/A ".repeat(names),
            "0 1 ".repeat(names),
        );
        let inline = "q 60 0 0 30 0 0 cm BI /W 5000 /H 3000 /BPC 1 /CS /Wide ID \0 EI Q";
        pdf_one_page(
            &format!("<< /ColorSpace << /Wide {space} >> >>"),
            inline.as_bytes(),
            &[],
        )
    };
    open(page(4).into(), &pdf_source(1, WHITE)).expect("4 components open");
    refused_saying(page(32), "streams decode to more than 268435456");
}

fn scan(
    width: usize,
    height: usize,
    bits: usize,
    space: &str,
    filter: &str,
    data: &[u8],
) -> Vec<u8> {
    let image = stream(
        &format!(
            "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
             /BitsPerComponent {bits} /ColorSpace /{space} {filter}"
        ),
        data,
    );
    page_of_image_draws(&[image], 1)
}

fn flate_scan(width: usize, height: usize, bits: usize, space: &str) -> Vec<u8> {
    let components = if space == "DeviceRGB" { 3 } else { 1 };
    let row = (width * bits * components).div_ceil(8);
    let data = flate(&vec![0; row * height]);
    scan(width, height, bits, space, "/Filter /FlateDecode", &data)
}

#[test]
fn a_600_dpi_scan_opens_and_is_drawn() {
    let letter = (5100, 6600);
    let a4 = (4961, 7016);
    for (page, (width, height), bits, space) in [
        ("bilevel letter", letter, 1, "DeviceGray"),
        ("bilevel A4", a4, 1, "DeviceGray"),
        ("color letter", letter, 8, "DeviceRGB"),
        ("color A4", a4, 8, "DeviceRGB"),
    ] {
        let mut source = open(
            flate_scan(width, height, bits, space).into(),
            &pdf_source(1, WHITE),
        )
        .unwrap_or_else(|error| panic!("{page}: {error}"));
        assert_eq!(source.report().diagnostics, [], "{page}");
        let frame = source.render(MediaTime::ZERO, (0, 0)).expect("frame");
        assert_eq!(pixel(&frame, 40, 20), [0, 0, 0, 255], "{page}");
    }
    refused_saying(
        flate_scan(9921, 14033, 1, "DeviceGray"),
        "images decode to more than",
    );
}

/// One page of a black rectangle whose page tree is in object stream 2, with `kids` in it, and
/// `extra` objects numbered from 3.
fn page_in_an_object_stream(kids: &str, extra: &[Vec<u8>], held: &[(u32, u32, u16)]) -> Vec<u8> {
    let mut objects = vec![
        stream("", b"0 0 60 30 re f"),
        pdf_object_stream(&[
            (10, b"<< /Type /Catalog /Pages 11 0 R >>"),
            (11, format!("<< /Type /Pages {kids} /Count 1 >>").as_bytes()),
            (
                12,
                b"<< /Type /Page /MediaBox [0 0 60 30] /Contents 1 0 R >>",
            ),
        ]),
    ];
    objects.extend_from_slice(extra);
    let mut listed = vec![(10, 2, 0), (11, 2, 1), (12, 2, 2)];
    listed.extend_from_slice(held);
    pdf_of_object_streams(&objects, &listed)
}

const ONE_KID: &str = "/Kids [12 0 R]";
const TABLES_TOO_LARGE: &str = "object tables decode to more than 268435456 bytes";

fn zeros(mebibytes: usize) -> Vec<u8> {
    flate(&vec![0; mebibytes << 20])
}

#[test]
fn a_document_of_object_streams_opens_in_every_revision() {
    let revision = page_in_an_object_stream(ONE_KID, &[], &[]);
    let integer = b"9".to_vec();
    let mut by_reference = pdf_object_stream(&[(20, b"null")]);
    let at = find(&by_reference, b"/Length").expect("length");
    let end = at + find(&by_reference[at..], b">>").expect("end");
    let length = String::from_utf8(by_reference[at + 7..end].to_vec()).expect("digits");
    by_reference.splice(at..end, *b"/Length 4 0 R ");
    let lengths = [length.trim().as_bytes().to_vec(), integer];
    for file in [
        revision.clone(),
        revision.repeat(20),
        page_in_an_object_stream(ONE_KID, &[by_reference, lengths[0].clone()], &[(20, 3, 0)]),
        page_in_an_object_stream(ONE_KID, &[lengths[1].clone()], &[]),
        page_in_an_object_stream("/Kids 3 0 R", &[b"[12 0 R]".to_vec()], &[]),
    ] {
        let frame = open(file.into(), &pdf_source(1, WHITE))
            .expect("opens")
            .render(MediaTime::ZERO, (0, 0))
            .expect("frame");
        assert_eq!(pixel(&frame, 40, 20), [0, 0, 0, 255]);
    }
}

#[test]
fn a_cross_reference_stream_is_measured_before_it_is_read() {
    let table = |entries: usize| {
        let table = stream(
            &format!("/Type /XRef /Size {entries} /W [0 1 0] /Root 10 0 R /Filter /FlateDecode"),
            &flate(&vec![0; entries]),
        );
        page_in_an_object_stream(ONE_KID, &[table], &[])
    };
    open(table(1 << 10).into(), &pdf_source(1, WHITE)).expect("a small table opens");
    refused_saying(table(1 << 22), "tables hold more than 2097152 entries");
    refused_saying(table(300 << 20), TABLES_TOO_LARGE);

    let rows = "0000000009 00000 n \n".repeat((1 << 21) + 1);
    let mut classic = b"%PDF-1.4\nxref\n0 2097153\n".to_vec();
    classic.extend_from_slice(rows.as_bytes());
    classic.extend_from_slice(b"trailer\n<< /Root 1 0 R >>\nstartxref\n9\n%%EOF\n");
    refused_saying(classic, "tables hold more than 2097152 entries");
}

#[test]
fn an_object_stream_is_measured_before_it_is_read() {
    let typed = stream(
        "/Type /ObjStm /N 1 /First 4 /Filter /FlateDecode",
        &zeros(300),
    );
    let named_only = stream("/Filter /FlateDecode", &zeros(300));
    let escaped = stream("/T#79pe /Obj#53tm /Filter /FlateDecode", &zeros(300));
    let current = page_in_an_object_stream(ONE_KID, &[], &[]);
    let mut earlier_revision =
        page_in_an_object_stream(ONE_KID, std::slice::from_ref(&typed), &[(20, 3, 0)]);
    earlier_revision.extend_from_slice(&current);
    let mut no_table =
        page_in_an_object_stream(ONE_KID, std::slice::from_ref(&typed), &[(20, 3, 0)]);
    let at = find(&no_table, b"startxref").expect("startxref");
    no_table.truncate(at);
    let mut after_a_word = b"word ".to_vec();
    after_a_word.extend_from_slice(&typed);
    for file in [
        page_in_an_object_stream(ONE_KID, &[typed], &[(20, 3, 0)]),
        page_in_an_object_stream(ONE_KID, std::slice::from_ref(&named_only), &[(20, 3, 0)]),
        page_in_an_object_stream(ONE_KID, &[escaped], &[]),
        page_in_an_object_stream(ONE_KID, &[after_a_word], &[]),
        earlier_revision,
        no_table,
    ] {
        refused_saying(file, TABLES_TOO_LARGE);
    }
    open(
        page_in_an_object_stream(ONE_KID, &[named_only], &[]).into(),
        &pdf_source(1, WHITE),
    )
    .expect("a stream no table names as an object stream is not read as one");
}

#[test]
fn an_object_stream_whose_size_is_behind_a_reference_is_measured_or_refused() {
    let bomb = zeros(300);
    let by_reference = |entries: &str, data: &[u8]| {
        let mut object = format!("<< /Type /ObjStm {entries} >>\nstream\n").into_bytes();
        object.extend_from_slice(data);
        object.extend_from_slice(b"\nendstream");
        object
    };
    let filter = by_reference(&format!("/Length {} /Filter 4 0 R", bomb.len()), &bomb);
    refused_saying(
        page_in_an_object_stream(ONE_KID, &[filter, b"/FlateDecode".to_vec()], &[]),
        "/Filter by reference",
    );

    // A stored block of deflate holds the word a stream without a length ends at.
    let mut split = vec![0x78, 0x01, 0x00, 9, 0, 0xf6, 0xff];
    split.extend_from_slice(b"endstream");
    split.extend_from_slice(&bomb[2..]);
    let length = split.len().to_string().into_bytes();
    let split = by_reference("/Length 4 0 R /Filter /FlateDecode", &split);
    refused_saying(
        page_in_an_object_stream(ONE_KID, &[split.clone(), length], &[]),
        TABLES_TOO_LARGE,
    );
    refused_saying(
        page_in_an_object_stream(ONE_KID, &[split], &[]),
        "its size is not known",
    );
}

#[test]
fn a_page_tree_is_measured_before_its_pages_are_built() {
    let many = "<<>>".repeat((1 << 18) + 1);
    let references = "12 0 R".repeat((1 << 18) + 1);
    let array = format!("[{many}]").into_bytes();
    let held_array = pdf_object_stream(&[(20, &array)]);
    for file in [
        page_in_an_object_stream(&format!("/Kids [{many}]"), &[], &[]),
        page_in_an_object_stream(&format!("/K#69ds % one\n[{references}]"), &[], &[]),
        page_in_an_object_stream("/Kids 3 0 R", &[array], &[]),
        page_in_an_object_stream("/Kids 20 0 R", &[held_array], &[(20, 3, 0)]),
        pdf_page(&format!("/Kids [{many}]"), &[]),
    ] {
        refused_saying(file, "page trees list more than 262144 pages");
    }
    let contents = "<</Contents 0>>".repeat((1 << 20) + 1);
    refused_saying(
        page_in_an_object_stream(ONE_KID, &[format!("[{contents}]").into_bytes()], &[]),
        "dictionaries of the PDF hold contents",
    );
}

#[test]
fn objects_that_overlap_are_refused_before_they_are_read_again_and_again() {
    for repeated in [
        "<<",
        "1 0 obj <<",
        "1 0 obj (",
        "1 0 obj [",
        "<< /Type /ObjStm >> stream\n",
    ] {
        let start = std::time::Instant::now();
        let mut file = b"%PDF-1.4\nstream\n".to_vec();
        file.extend_from_slice(repeated.repeat(300_000).as_bytes());
        assert!(open(file.into(), &pdf_source(1, WHITE)).is_err());
        assert!(
            start.elapsed() < std::time::Duration::from_secs(20),
            "{repeated}: {:?}",
            start.elapsed()
        );
    }
}

const DECODES_TOO_MUCH: &str = "drawing the page decodes more than 268435456 bytes";
const WRITES_TOO_MUCH: &str = "drawing the page writes more than 67108864 bytes";

const FORM: &str = "/Type /XObject /Subtype /Form /BBox [0 0 60 30]";
const TILE: &str = "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << >>";

fn joined(count: usize, text: impl FnMut(usize) -> String) -> String {
    (0..count).map(text).collect()
}

#[test]
fn a_form_counts_what_it_decodes_for_every_invocation() {
    let form = |length: usize| {
        stream(
            &format!("{FORM} /Filter /FlateDecode"),
            &flate(&vec![b' '; length]),
        )
    };
    let page = |length: usize, times: usize| {
        pdf_one_page(
            "<< /XObject << /F1 5 0 R >> >>",
            &b"/F1 Do\n".repeat(times),
            &[form(length)],
        )
    };
    open(page(10 << 10, 200).into(), &pdf_source(1, WHITE)).expect("200 forms of 10 KiB open");
    refused_saying(page(1 << 20, 2000), DECODES_TOO_MUCH);
    refused_saying(pdf_nested_flate_forms(2, 45), DECODES_TOO_MUCH);
}

#[test]
fn everything_a_draw_decodes_or_parses_counts_for_every_draw() {
    let mebibyte = flate(&vec![0; 1 << 20]);
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Filter /FlateDecode",
        &mebibyte,
    );
    refused_saying(page_of_image_draws(&[image], 2000), DECODES_TOO_MUCH);

    let names = joined(40_000, |name| format!("/N{name} 0 "));
    let form = stream(
        &format!("{FORM} /Resources << /XObject << {names} >> >>"),
        b" ",
    );
    refused_saying(page_of_image_draws(&[form], 2000), DECODES_TOO_MUCH);

    let function = stream(
        "/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [1048576] /BitsPerSample 8 /Filter /FlateDecode",
        &mebibyte,
    );
    let shading = "/ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 60 0] /Function 5 0 R";
    for (resources, uses) in [
        (format!("/Shading << /S << {shading} >> >>"), "/S sh "),
        (
            format!("/Pattern << /S << /PatternType 2 /Shading << {shading} >> >> >>"),
            "/Pattern cs /S scn ",
        ),
        ("/ExtGState << /S << /TR 5 0 R >> >>".to_owned(), "/S gs "),
    ] {
        let page = |times: usize| {
            pdf_one_page(
                &format!("<< {resources} >>"),
                uses.repeat(times).as_bytes(),
                std::slice::from_ref(&function),
            )
        };
        open(page(2).into(), &pdf_source(1, WHITE)).expect("two uses open");
        refused_saying(page(300), DECODES_TOO_MUCH);
    }
}

#[test]
fn a_long_path_counts_for_every_paint() {
    let page = |points: usize, paint: &str, times: usize| {
        let path = "0 0 m ".to_owned() + &"11 12 l 9 8 l ".repeat(points / 2);
        pdf_one_page(
            "<< /XObject << /F1 5 0 R >> >>",
            &b"/F1 Do ".repeat(times),
            &[stream(FORM, (path + paint).as_bytes())],
        )
    };
    open(page(1000, "f", 20).into(), &pdf_source(1, WHITE)).expect("20 long paths open");
    refused_saying(page(100_000, "S", 5000), WRITES_TOO_MUCH);
    refused_saying(page(100_000, "B", 60), WRITES_TOO_MUCH);
    refused_saying(page(100_000, "W n", 60), WRITES_TOO_MUCH);
}

#[test]
fn a_long_dash_array_counts_for_every_stroke() {
    let dash = "[".to_owned() + &"3 ".repeat(2000) + "]";
    let page = |set: &str, content: &str| {
        let form = stream(FORM, &b"0 0 m 9 9 l S ".repeat(100));
        pdf_one_page(
            &format!("<< /XObject << /F1 5 0 R >> /ExtGState << /D << /D [{dash} 0] >> >> >>"),
            format!("{set} {content}").as_bytes(),
            &[form],
        )
    };
    open(page("[3 2] 0 d", "/F1 Do ").into(), &pdf_source(1, WHITE)).expect("a short dash opens");
    for set in [format!("{dash} 0 d"), "/D gs".to_owned()] {
        refused_saying(page(&set, &"/F1 Do ".repeat(100)), WRITES_TOO_MUCH);
        let text = format!("1 Tr BT /H 9 Tf ({}) Tj ET", "a".repeat(10_000));
        refused_saying(page(&set, &text), WRITES_TOO_MUCH);
    }
}

#[test]
fn a_tiling_pattern_counts_for_each_transform() {
    let moved = joined(100, |x| format!("q 1 0 0 1 {x} 0 cm 0 0 9 9 re f Q "));
    let font = b"<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [1 0 0 1 0 0] /CharProcs << /a 8 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1] >>".to_vec();
    let letters = "a".repeat(100);
    let page = |tile_draws: usize, content: &str| {
        pdf_one_page(
            "<< /Pattern << /P 5 0 R /Q 5 0 R >> /XObject << /F 6 0 R /I 9 0 R >> /Font << /T 7 0 R >> >>",
            format!("/Pattern cs /P scn {content}").as_bytes(),
            &[
                stream(TILE, &b"/E Do ".repeat(tile_draws)),
                stream(FORM, moved.as_bytes()),
                font.clone(),
                stream("", b"1 0 0 0 1 1 d1 0 g 0 0 1 1 re f"),
                stream(
                    "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 1 /ImageMask true",
                    &[0],
                ),
            ],
        )
    };
    let stencils = joined(100, |x| format!("q 1 0 0 1 {x} 0 cm /I Do Q "));
    let in_turns = joined(100, |x| format!("{x} 0 0 RG /Q scn 0 0 9 9 re f "));
    for content in [
        moved.as_str(),
        "/F Do",
        "/F Do 0 g",
        &format!("BT ({letters}) Tj ET"),
        &format!("BT /T 9 Tf ({letters}) Tj ET"),
        &stencils,
        &in_turns,
    ] {
        open(page(1, content).into(), &pdf_source(1, WHITE)).expect("a small tile opens");
        refused_saying(page(3000, content), TOO_MANY_DRAWS);
    }
    for content in [
        "0 0 9 9 re f ".repeat(100),
        "/P scn 0 0 9 9 re f ".repeat(100),
        "q 1 0 0 1 3 0 cm 0 0 9 9 re f Q ".repeat(100),
        format!("0 g {moved}"),
        format!("/DeviceGray cs {moved}"),
        "0 g /F Do".to_owned(),
        "q 0 g /F Do Q 0 0 9 9 re f".to_owned(),
    ] {
        open(page(3000, &content).into(), &pdf_source(1, WHITE)).expect("one tile opens");
    }
}

#[test]
fn a_pattern_a_form_restores_counts_for_every_place() {
    let moved = joined(100, |x| format!("q 1 0 0 1 {x} 0 cm 0 0 9 9 re f Q "));
    let page = |form: &str| {
        pdf_one_page(
            "<< /Pattern << /P 5 0 R >> /XObject << /F 6 0 R >> >>",
            format!("/Pattern cs /P scn q 0 g /F Do {moved}").as_bytes(),
            &[
                stream(TILE, &b"/E Do ".repeat(3000)),
                stream(FORM, form.as_bytes()),
            ],
        )
    };
    open(page("").into(), &pdf_source(1, WHITE)).expect("gray rectangles open");
    refused_saying(page("Q Q Q"), TOO_MANY_DRAWS);
}

#[test]
fn a_page_with_one_q_too_many_is_not_priced_as_if_a_form_had_restored() {
    let moved = joined(100, |x| format!("q 1 0 0 1 {x} 0 cm 0 0 9 9 re f Q "));
    let page = pdf_one_page(
        "<< /Pattern << /P 5 0 R >> >>",
        format!("q /Pattern cs /P scn 0 0 9 9 re f Q Q Q {moved}").as_bytes(),
        &[stream(TILE, &b"/E Do ".repeat(3000))],
    );
    open(page.into(), &pdf_source(1, WHITE)).expect("opens");
}

/// The security handler of `owner-password.pdf`: RC4 with an empty user password. RC4 is its own
/// inverse, so what hayro-syntax decrypts of the plain bytes is the ciphertext.
const ENCRYPTED: &str = "/Encrypt 5 0 R /ID [<00112233445566778899aabbccddeeff>]";

fn encryption_dictionary() -> Vec<u8> {
    let file = std::fs::read(corpus("owner-password.pdf")).expect("corpus");
    let at = find(&file, b"5 0 obj\n").expect("object 5") + b"5 0 obj\n".len();
    let end = find(&file[at..], b"\nendobj").expect("end");
    file[at..at + end].to_vec()
}

fn ciphertext(number: usize, object: &[u8]) -> Vec<u8> {
    let mut objects = vec![b"null".to_vec(); number.max(7)];
    objects[4] = encryption_dictionary();
    objects[5] = b"<< /Type /Catalog /Pages 7 0 R >>".to_vec();
    objects[6] = b"<< /Type /Pages /Kids [<< /Type /Page >>] /Count 1 >>".to_vec();
    objects[number - 1] = object.to_vec();
    let mut file = b"%PDF-1.4\n".to_vec();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (index, object) in objects.iter().enumerate() {
        writeln!(table, "{:010} 00000 n ", file.len()).expect("write");
        file.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        file.extend_from_slice(object);
        file.extend_from_slice(b"\nendobj\n");
    }
    let start = file.len();
    file.extend_from_slice(
        format!("{table}trailer\n<< /Root 6 0 R {ENCRYPTED} >>\nstartxref\n{start}\n%%EOF\n")
            .as_bytes(),
    );
    let pdf = Pdf::new(file).expect("an RC4 document");
    let id = ObjectIdentifier::new(u32::try_from(number).expect("small"), 0);
    let stream = pdf.xref().get::<Stream<'_>>(id).expect("the stream");
    let data = stream.raw_data();
    let at = find(object, b"stream\n").expect("stream") + b"stream\n".len();
    let after = at + data.len();
    assert_eq!(&object[after..], b"\nendstream");
    assert_ne!(data, &object[at..after], "is encrypted");
    [&object[..at], &data, &object[after..]].concat()
}

fn encrypted_page(kids: &str, extra: &[u8], held: &[(u32, u32, u16)]) -> Vec<u8> {
    encrypted_page_with(kids, extra, held, &[])
}

fn encrypted_page_with(
    kids: &str,
    extra: &[u8],
    held: &[(u32, u32, u16)],
    from_16: &[Vec<u8>],
) -> Vec<u8> {
    let tree = pdf_object_stream(&[
        (10, b"<< /Type /Catalog /Pages 11 0 R >>"),
        (11, format!("<< /Type /Pages {kids} /Count 1 >>").as_bytes()),
        (
            12,
            b"<< /Type /Page /MediaBox [0 0 60 30] /Contents 1 0 R >>",
        ),
    ]);
    let mut listed = vec![(10, 2, 0), (11, 2, 1), (12, 2, 2)];
    listed.extend_from_slice(held);
    let mut objects = vec![
        ciphertext(1, &stream("", b"0 0 60 30 re f")),
        ciphertext(2, &tree),
        extra.to_vec(),
        b"null".to_vec(),
        encryption_dictionary(),
    ];
    objects.resize(15, b"null".to_vec());
    objects.extend_from_slice(from_16);
    let table_ending_like_the_encryption = objects.len().next_multiple_of(10) + 5;
    objects.resize(table_ending_like_the_encryption - 1, b"null".to_vec());
    pdf_of_object_streams_with(ENCRYPTED, &objects, &listed)
}

#[test]
fn an_encrypted_object_stream_is_measured_before_it_is_read() {
    let small = ciphertext(3, &pdf_object_stream(&[(20, b"null")]));
    for file in [
        encrypted_page(ONE_KID, &small, &[(20, 3, 0)]),
        encrypted_page(ONE_KID, &small, &[]).repeat(20),
    ] {
        let frame = open(file.into(), &pdf_source(1, WHITE))
            .expect("opens")
            .render(MediaTime::ZERO, (0, 0))
            .expect("frame");
        assert_eq!(pixel(&frame, 40, 20), [0, 0, 0, 255]);
    }

    let filter = "/Filter /FlateDecode";
    let typed = ciphertext(
        3,
        &stream(
            &format!("/Type /ObjStm /N 1 /First 4 {filter}"),
            &zeros(300),
        ),
    );
    let named_only = ciphertext(3, &stream(filter, &zeros(300)));
    let mut earlier = encrypted_page(ONE_KID, &typed, &[]);
    earlier.extend_from_slice(&encrypted_page(ONE_KID, &small, &[]));
    for file in [
        encrypted_page(ONE_KID, &typed, &[]),
        encrypted_page(ONE_KID, &named_only, &[(20, 3, 0)]),
        earlier,
    ] {
        refused_saying(file, TABLES_TOO_LARGE);
    }
    open(
        encrypted_page(ONE_KID, &named_only, &[]).into(),
        &pdf_source(1, WHITE),
    )
    .expect("a stream no table names as an object stream is not read as one");
}

#[test]
fn an_object_stream_encrypted_under_a_part_of_its_number_is_measured() {
    let bomb = ciphertext(3, &stream("/Filter /FlateDecode", &zeros(300)));
    let mut file = encrypted_page(ONE_KID, &bomb, &[(20, 3, 0)]);
    let at = find(&file, b"\n3 0 obj").expect("object 3");
    file[at] = b'1';
    refused_saying(file, TABLES_TOO_LARGE);
}

#[test]
fn a_stream_whose_number_ends_like_an_object_streams_is_not_read_as_one() {
    let mut noise = 1_u32;
    let noise: Vec<u8> = std::iter::repeat_with(|| {
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        noise.to_be_bytes()[0]
    })
    .take(300 << 10)
    .collect();
    let mut from_16 = vec![b"null".to_vec(); 6];
    from_16.push(ciphertext(
        22,
        &stream("/Filter /FlateDecode", &flate(&noise)),
    ));
    let file = encrypted_page_with(ONE_KID, b"null", &[], &from_16);
    open(file.into(), &pdf_source(1, WHITE)).expect("object 22 is no object stream");
}

#[test]
fn an_encrypted_page_tree_is_measured_before_its_pages_are_built() {
    let kids = format!("/Kids [{}]", "<<>>".repeat((1 << 18) + 1));
    refused_saying(
        encrypted_page(&kids, b"null", &[]),
        "page trees list more than 262144 pages",
    );
}

#[test]
fn an_encrypted_object_stream_whose_key_cannot_be_known_is_refused() {
    let small = ciphertext(3, &pdf_object_stream(&[(20, b"null")]));
    let file = encrypted_page(ONE_KID, &small, &[]);
    let text = |from: &str, to: &str| {
        let mut file = file.clone();
        let at = find(&file, from.as_bytes()).expect("found");
        file.splice(at..at + from.len(), to.bytes());
        file
    };
    for (from, to) in [
        ("/Encrypt 5 0 R", "/Encrypt 6 0 R"),
        ("/ID [<00112233445566778899aabbccddeeff>]", "/ID 4 0 R"),
        ("/V 1", "/V 4 0 R"),
    ] {
        refused_saying(text(from, to), "cannot be decrypted before");
    }
    let ways: String = (0..9)
        .map(|way| format!("trailer << /Root 10 0 R /Encrypt 5 0 R /ID [({way})] >>\n"))
        .collect::<Vec<_>>()
        .concat();
    refused_saying(
        text("startxref", &(ways + "startxref")),
        "in more than 8 ways",
    );
}
