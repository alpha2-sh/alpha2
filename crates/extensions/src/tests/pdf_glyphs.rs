use std::fmt::Write as _;
use std::sync::Arc;

use alpha2_model::{ProviderSource, Rgba};

use super::hostile::{
    glyf_composed_of, glyf_header, pdf_font_descriptor, pdf_font_with_metrics,
    pdf_hidden_charstring, pdf_one_page, pdf_repeated_charstring, pdf_shared_font_streams,
    pdf_truetype_font, pdf_type1_font, sfnt_font,
};
use crate::{ExtensionError, NoResources, Registry};

const STEPS: &str = "steps to outline";
const OUTLINES: &str = "the outlines of the page's glyphs take more than";
const MARKUP: &str = "bytes of paths, stroked glyphs, and dashes";

const DECODED: &str = "streams decode to more than";

const FONT: &str = "<< /Font << /F 5 0 R >> >>";

fn opened(file: Vec<u8>) -> Result<(), ExtensionError> {
    let page = ProviderSource::Pdf {
        page: 1,
        background: Rgba::new(1.0, 1.0, 1.0, 1.0),
    };
    Registry::with_defaults()
        .open(&page, Some(file.into()), Arc::new(NoResources))
        .map(drop)
}

fn refused_saying(file: Vec<u8>, says: &str) {
    match opened(file) {
        Err(ExtensionError::Budget(reason)) if reason.contains(says) => {}
        other => panic!("expected `too large: ...{says}...`, got {other:?}"),
    }
}

fn font_file(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../tests/fonts/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("a tracked font")
}

fn packed(entries: &str, data: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("compress");
    let data = encoder.finish().expect("compressed");
    let mut object = format!(
        "<< {entries} /Filter /FlateDecode /Length {} >>\nstream\n",
        data.len()
    )
    .into_bytes();
    object.extend_from_slice(&data);
    object.extend_from_slice(b"\nendstream");
    object
}

fn composite(kind: &str, file: &str, stream: &str, font: &[u8]) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Font /Subtype /Type0 /BaseFont /A /Encoding /Identity-H \
          /DescendantFonts [8 0 R] >>"
            .to_vec(),
        pdf_font_descriptor(file),
        packed(stream, font),
        format!(
            "<< /Type /Font /Subtype /{kind} /BaseFont /A /CIDSystemInfo << /Registry (Adobe) \
             /Ordering (Identity) /Supplement 0 >> /DW 1 /FontDescriptor 6 0 R >>"
        )
        .into_bytes(),
    ]
}

fn text(mode: u8, glyphs: impl IntoIterator<Item = u16>) -> Vec<u8> {
    let mut codes = String::new();
    for glyph in glyphs {
        write!(codes, "{glyph:04x}").expect("write");
    }
    format!("BT {mode} Tr /F 12 Tf 1 1 Td <{codes}> Tj ET").into_bytes()
}

fn shows(font: &[Vec<u8>], content: &[u8]) -> Vec<u8> {
    pdf_one_page(FONT, content, font)
}

fn zigzag(points: u16) -> Vec<u8> {
    let mut glyph = glyf_header(1);
    glyph.extend_from_slice(&(points - 1).to_be_bytes());
    glyph.extend_from_slice(&[0, 0]);
    for point in 0..points {
        let left = if point % 2 == 1 { 0x10 } else { 0 };
        let down = if point / 2 % 2 == 1 { 0x20 } else { 0 };
        glyph.push(0x07 | left | down);
    }
    glyph.extend((0..points).map(|point| if point % 2 == 1 { 101 } else { 100 }));
    glyph.extend(std::iter::repeat_n(90, usize::from(points)));
    glyph
}

fn triangle(instructions: &[u8]) -> Vec<u8> {
    let mut glyph = glyf_header(1);
    glyph.extend_from_slice(&2_u16.to_be_bytes());
    glyph.extend_from_slice(
        &u16::try_from(instructions.len())
            .expect("small")
            .to_be_bytes(),
    );
    glyph.extend_from_slice(instructions);
    glyph.extend_from_slice(&[1; 3]);
    for delta in [0_i16, 900, -400, 0, 0, 900] {
        glyph.extend_from_slice(&delta.to_be_bytes());
    }
    glyph
}

fn large_glyph() -> Vec<Vec<u8>> {
    pdf_truetype_font(&sfnt_font(&[Vec::new(), zigzag(30_000)], "A"))
}

#[test]
fn a_glyph_of_many_points_counts_each_time_it_is_stroked_or_clips() {
    let font = large_glyph();
    for mode in [0, 3, 4, 7] {
        opened(shows(&font, &text(mode, [1]))).expect("one glyph");
    }
    for mode in [1, 2, 5, 6] {
        refused_saying(shows(&font, &text(mode, [1; 200])), MARKUP);
    }
    for mode in 0..8 {
        let file = shows(&font, &text(mode, [1; 3000]));
        if mode == 3 {
            opened(file).expect("invisible glyphs are not outlined");
        } else {
            refused_saying(file, STEPS);
        }
    }
}

#[test]
fn the_outlines_of_all_glyphs_shown_count_together() {
    let mut glyphs = vec![Vec::new(), zigzag(30_000)];
    glyphs.resize(500, glyf_composed_of(1, 1));
    refused_saying(
        shows(
            &pdf_truetype_font(&sfnt_font(&glyphs, "A")),
            &text(0, 2..500),
        ),
        OUTLINES,
    );
}

#[test]
fn components_without_an_outline_count() {
    let glyphs = [
        Vec::new(),
        glyf_composed_of(2000, 2),
        glyf_composed_of(300_000, 0),
    ];
    refused_saying(
        shows(&pdf_truetype_font(&sfnt_font(&glyphs, "A")), &text(0, [1])),
        STEPS,
    );
}

#[test]
fn a_glyph_that_is_its_own_component_is_left_out() {
    let small = [Vec::new(), glyf_composed_of(2, 2), glyf_composed_of(2, 1)];
    opened(shows(
        &pdf_truetype_font(&sfnt_font(&small, "A")),
        &text(0, [1; 100]),
    ))
    .expect("draws nothing");
}

#[test]
fn glyphs_drawn_by_their_instructions_count_for_what_those_may_run() {
    const FAMILY_WHOSE_INSTRUCTIONS_ALWAYS_RUN: &str = "cpop";
    let body = [0xb0, 1, 0x21].repeat(10_000);
    let back = -i16::try_from(body.len() + 3).expect("small");
    let instructions = [&body[..], &[0xb8], &back.to_be_bytes(), &[0x1c]].concat();
    let font =
        |family| pdf_truetype_font(&sfnt_font(&[Vec::new(), triangle(&instructions)], family));
    let shown = text(0, [1; 3000]);
    opened(shows(&font("A"), &shown)).expect("the instructions do not run");
    refused_saying(
        shows(&font(FAMILY_WHOSE_INSTRUCTIONS_ALWAYS_RUN), &shown),
        STEPS,
    );
}

#[test]
fn a_charstring_counts_with_the_subroutines_it_calls() {
    let font = composite(
        "CIDFontType0",
        "FontFile3",
        "/Subtype /OpenType",
        &font_file("Alpha2HostileCharstring.otf"),
    );
    opened(shows(&font, &text(0, [1]))).expect("one glyph");
    refused_saying(shows(&font, &text(0, [1; 1000])), STEPS);
}

#[test]
fn a_type_1_charstring_counts_with_the_subroutines_it_calls() {
    let shown = |count: usize| format!("BT /F 12 Tf 1 1 Td ({}) Tj ET", "A".repeat(count));
    opened(shows(&pdf_type1_font("A", 1, b""), shown(1).as_bytes())).expect("one glyph");
    refused_saying(
        shows(&pdf_type1_font("A", 1, b""), shown(1000).as_bytes()),
        STEPS,
    );
    opened(shows(&pdf_type1_font("B", 1, b""), shown(1000).as_bytes()))
        .expect("the costly glyph is not shown");
}

#[test]
fn every_charstring_of_a_type_1_name_counts() {
    opened(pdf_repeated_charstring(3)).expect("one glyph");
    refused_saying(pdf_repeated_charstring(100_000), STEPS);
}

#[test]
fn a_type_1_charstring_counts_however_its_font_writes_it() {
    let long_comment = format!("A % {}\n", "x".repeat(5000));
    for (headers, glyph) in [
        (["", ""], "A"),
        (["", ""], "A % comment\n"),
        (["", ""], "A << >>\0"),
        (["", ""], &long_comment),
        (["", "% /lenIV 9 \n"], "A"),
        (["% eexec\n", ""], "A"),
        (["% eexec eexec eexec eexec\n", ""], "A"),
    ] {
        opened(pdf_hidden_charstring(1, headers, glyph)).expect("one glyph");
        refused_saying(pdf_hidden_charstring(1000, headers, glyph), STEPS);
    }
}

#[test]
fn a_character_map_counts_for_each_font_that_names_it() {
    const LENGTH: usize = 64 << 10;
    opened(pdf_shared_font_streams(20, 0, LENGTH)).expect("twenty fonts");
    refused_saying(pdf_shared_font_streams(1100, 0, LENGTH), DECODED);
}

#[test]
fn glyph_metrics_count_for_every_glyph_they_cover() {
    for metrics in [
        "/W [0 65535 5]",
        "/W [0 [5 5 5] 9 20 7]",
        "/W2 [0 65535 5 5 5]",
    ] {
        opened(pdf_font_with_metrics(metrics)).expect("ordinary metrics");
    }
    for metrics in ["/W [0 4294967295 5]", "/W2 [0 4294967295 5 5 5]"] {
        refused_saying(pdf_font_with_metrics(metrics), DECODED);
    }
}

#[test]
fn a_form_shows_its_text_in_the_font_and_mode_of_its_caller() {
    let font = large_glyph();
    let shown = String::from_utf8(text(0, [1; 200])).expect("ascii");
    let shown = shown.replace("0 Tr /F 12 Tf", "");
    let file = |mode: u8| {
        let mut objects = font.clone();
        objects.push(packed(
            "/Type /XObject /Subtype /Form /BBox [0 0 60 30]",
            shown.as_bytes(),
        ));
        pdf_one_page(
            "<< /Font << /F 5 0 R >> /XObject << /X 9 0 R >> >>",
            format!("{mode} Tr /F 12 Tf /X Do").as_bytes(),
            &objects,
        )
    };
    opened(file(3)).expect("invisible");
    refused_saying(file(1), MARKUP);
}

#[test]
fn a_dense_page_of_ordinary_text_opens_in_every_mode() {
    let font = pdf_truetype_font(&font_file("Alpha2Fixture.ttf"));
    for mode in 0..8 {
        let glyphs = (0..10_000).map(|index| 1 + index % 60);
        opened(shows(&font, &text(mode, glyphs))).expect("ordinary text");
    }
}
