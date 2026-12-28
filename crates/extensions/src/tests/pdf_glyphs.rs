use std::fmt::Write as _;
use std::sync::Arc;

use alpha2_model::{ProviderSource, Rgba};

use super::hostile::pdf_one_page;
use crate::{ExtensionError, NoResources, Registry};

const STEPS: &str = "steps to outline";
const OUTLINES: &str = "the outlines of the page's glyphs take more than";
const MARKUP: &str = "bytes of paths, stroked glyphs, and dashes";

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

fn descriptor(file: &str) -> Vec<u8> {
    format!(
        "<< /Type /FontDescriptor /FontName /A /Flags 4 /FontBBox [0 0 1000 1000] /ItalicAngle 0 \
         /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 /{file} 7 0 R >>"
    )
    .into_bytes()
}

fn composite(kind: &str, file: &str, stream: &str, font: &[u8]) -> Vec<Vec<u8>> {
    vec![
        b"<< /Type /Font /Subtype /Type0 /BaseFont /A /Encoding /Identity-H \
          /DescendantFonts [8 0 R] >>"
            .to_vec(),
        descriptor(file),
        packed(stream, font),
        format!(
            "<< /Type /Font /Subtype /{kind} /BaseFont /A /CIDSystemInfo << /Registry (Adobe) \
             /Ordering (Identity) /Supplement 0 >> /DW 1 /FontDescriptor 6 0 R >>"
        )
        .into_bytes(),
    ]
}

fn truetype(font: &[u8]) -> Vec<Vec<u8>> {
    composite("CIDFontType2", "FontFile2", "", font)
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

fn sfnt(glyphs: &[Vec<u8>], family: &str) -> Vec<u8> {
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

fn glyph_header(contours: i16) -> Vec<u8> {
    [contours, 0, 0, 1000, 1000]
        .iter()
        .flat_map(|word| word.to_be_bytes())
        .collect()
}

fn zigzag(points: u16) -> Vec<u8> {
    let mut glyph = glyph_header(1);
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
    let mut glyph = glyph_header(1);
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

fn composed_of(count: usize, component: u16) -> Vec<u8> {
    const ARGS_ARE_XY: u16 = 0x02;
    const MORE_COMPONENTS: u16 = 0x20;
    let mut glyph = glyph_header(-1);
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

fn large_glyph() -> Vec<Vec<u8>> {
    truetype(&sfnt(&[Vec::new(), zigzag(30_000)], "A"))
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
    glyphs.resize(500, composed_of(1, 1));
    refused_saying(
        shows(&truetype(&sfnt(&glyphs, "A")), &text(0, 2..500)),
        OUTLINES,
    );
}

#[test]
fn components_without_an_outline_count() {
    let glyphs = [Vec::new(), composed_of(2000, 2), composed_of(300_000, 0)];
    refused_saying(shows(&truetype(&sfnt(&glyphs, "A")), &text(0, [1])), STEPS);
}

#[test]
fn a_glyph_that_is_its_own_component_is_left_out() {
    let small = [Vec::new(), composed_of(2, 2), composed_of(2, 1)];
    opened(shows(&truetype(&sfnt(&small, "A")), &text(0, [1; 100]))).expect("draws nothing");
}

#[test]
fn glyphs_drawn_by_their_instructions_count_for_what_those_may_run() {
    const FAMILY_WHOSE_INSTRUCTIONS_ALWAYS_RUN: &str = "cpop";
    let body = [0xb0, 1, 0x21].repeat(10_000);
    let back = -i16::try_from(body.len() + 3).expect("small");
    let instructions = [&body[..], &[0xb8], &back.to_be_bytes(), &[0x1c]].concat();
    let font = |family| truetype(&sfnt(&[Vec::new(), triangle(&instructions)], family));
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

fn encrypted(plain: &[u8], mut key: u16) -> Vec<u8> {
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

fn type1(glyph: &str) -> Vec<Vec<u8>> {
    const CALLS: usize = 30;
    const RETURN: u8 = 11;
    let hstem = [139, 139, 1];
    let mut subrs = vec![[&hstem.repeat(1000)[..], &[RETURN]].concat()];
    for called in 0..3 {
        let call = [139 + called, 10];
        subrs.push([&call.repeat(CALLS)[..], &[RETURN]].concat());
    }
    let mut private = b"dup /Private 8 dict dup begin /lenIV 4 def /Subrs 4 array\n".to_vec();
    let mut write = |before: String, code: &[u8], after: &[u8]| {
        let code = encrypted(code, 4330);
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
    write(format!("/{glyph}"), &runs, b" ND\nend end\n");
    let mut font = b"%!PS-AdobeFont-1.0: A\n/FontName /A def /FontMatrix [0.001 0 0 0.001 0 0] \
                     readonly def /Encoding StandardEncoding def\ncurrentfile eexec\n"
        .to_vec();
    font.extend(encrypted(&private, 55665));
    vec![
        b"<< /Type /Font /Subtype /Type1 /BaseFont /A /FirstChar 65 /LastChar 65 /Widths [100] \
          /FontDescriptor 6 0 R >>"
            .to_vec(),
        descriptor("FontFile"),
        packed("", &font),
    ]
}

#[test]
fn a_type_1_charstring_counts_with_the_subroutines_it_calls() {
    let shown = |count: usize| format!("BT /F 12 Tf 1 1 Td ({}) Tj ET", "A".repeat(count));
    opened(shows(&type1("A"), shown(1).as_bytes())).expect("one glyph");
    refused_saying(shows(&type1("A"), shown(1000).as_bytes()), STEPS);
    opened(shows(&type1("B"), shown(1000).as_bytes())).expect("the costly glyph is not shown");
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
    let font = truetype(&font_file("Alpha2Fixture.ttf"));
    for mode in 0..8 {
        let glyphs = (0..10_000).map(|index| 1 + index % 60);
        opened(shows(&font, &text(mode, glyphs))).expect("ordinary text");
    }
}
