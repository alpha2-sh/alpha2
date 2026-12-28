use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::Arc;

use alpha2_model::{ProviderSource, Rgba};

use super::hostile::{jbig2_page, pdf_one_page, pdf_stream};
use super::ms;
use crate::pdf::arithmetic::{ESTIMATES, State};
use crate::{ExtensionError, NoResources, Registry, VisualSource};

const PIXELS: &str = "images decode to more than";
const BYTES: &str = "streams decode to more than";
const UNKNOWN: &str = "so their sizes are not known";

const SYMBOL_DICTIONARY: u8 = 0;
const TEXT_REGION: u8 = 6;
const PATTERN_DICTIONARY: u8 = 16;
const HALFTONE_REGION: u8 = 22;
const TABLES: u8 = 53;

fn opened(file: Vec<u8>) -> Result<Box<dyn VisualSource>, ExtensionError> {
    let page = ProviderSource::Pdf {
        page: 1,
        background: Rgba::new(1.0, 1.0, 1.0, 1.0),
    };
    Registry::with_defaults().open(&page, Some(file.into()), Arc::new(NoResources))
}

fn refused_saying(file: Vec<u8>, says: &str) {
    match opened(file).map(drop) {
        Err(ExtensionError::Budget(reason)) if reason.contains(says) => {}
        other => panic!("expected `too large: ...{says}...`, got {other:?}"),
    }
}

fn packed(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).expect("compress");
    pdf_stream(entries, &encoder.finish().expect("compressed"))
}

const SIDE: u32 = 48;

fn page_with(globals: &[Vec<u8>], segments: &[Vec<u8>]) -> Vec<u8> {
    let image = packed(
        &format!(
            "/Type /XObject /Subtype /Image /Width {SIDE} /Height {SIDE} /BitsPerComponent 1 \
             /ColorSpace /DeviceGray /Filter [/FlateDecode /JBIG2Decode] \
             /DecodeParms [null << /JBIG2Globals 6 0 R >>]"
        ),
        &[jbig2_page(SIDE), segments.concat()].concat(),
    );
    pdf_one_page(
        "<< /XObject << /Im 5 0 R >> >>",
        b"q 60 0 0 60 0 -30 cm /Im Do Q",
        &[image, packed("/Filter /FlateDecode", &globals.concat())],
    )
}

fn page_of(segments: &[Vec<u8>]) -> Vec<u8> {
    page_with(&[], segments)
}

/// ITU-T T.88 7.2.
fn segment(number: u8, kind: u8, refers_to: &[u8], data: &[u8]) -> Vec<u8> {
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

/// The arithmetic encoder of ITU-T T.88 Annex E.
struct Encoder {
    interval: u32,
    code: u32,
    bits: u32,
    out: Vec<u8>,
}

impl Encoder {
    fn new() -> Self {
        Self {
            interval: 0x8000,
            code: 0,
            bits: 12,
            out: vec![0],
        }
    }

    fn byte_out(&mut self) {
        let last = self.out.last_mut().expect("a byte");
        if *last != 0xff && self.code >= 1 << 27 {
            *last += 1;
            self.code &= (1 << 27) - 1;
        }
        self.bits = if *last == 0xff { 7 } else { 8 };
        let below = 27 - self.bits;
        self.out
            .push(u8::try_from(self.code >> below).expect("a byte"));
        self.code &= (1 << below) - 1;
    }

    fn bit(&mut self, state: &mut State, bit: u8) {
        let estimate = &ESTIMATES[usize::from(state.row)];
        let width = u32::from(estimate.width);
        self.interval -= width;
        let is_likely = bit == state.likely;
        if is_likely && self.interval & 0x8000 != 0 {
            self.code += width;
            return;
        }
        if is_likely == (self.interval < width) {
            self.interval = width;
        } else {
            self.code += width;
        }
        if is_likely {
            state.row = estimate.after_likely;
        } else {
            state.likely ^= u8::from(estimate.switches);
            state.row = estimate.after_unlikely;
        }
        while self.interval & 0x8000 == 0 {
            self.interval <<= 1;
            self.code <<= 1;
            self.bits -= 1;
            if self.bits == 0 {
                self.byte_out();
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let end = self.code + self.interval;
        self.code |= 0xffff;
        if self.code >= end {
            self.code -= 0x8000;
        }
        for _ in 0..2 {
            self.code <<= self.bits;
            self.byte_out();
        }
        self.out.extend([0xff, 0xac]);
        self.out.split_off(1)
    }
}

struct Integers(Vec<State>);

impl Integers {
    fn new() -> Self {
        Self(vec![State::default(); 512])
    }

    /// ITU-T T.88 Annex A.2, with `None` for the out-of-band value.
    fn put(&mut self, encoder: &mut Encoder, value: Option<i32>) {
        let mut before = 1;
        let mut bit = |bit: u32| {
            encoder.bit(&mut self.0[before], u8::from(bit != 0));
            before = before << 1 | usize::from(bit != 0);
            if before >= 512 {
                before = before & 511 | 256;
            }
        };
        bit(u32::from(value.is_none_or(|value| value < 0)));
        let size = value.unwrap_or(0).unsigned_abs();
        let ranges = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];
        let last = ranges.len() - 1;
        let range = ranges.iter().rposition(|(_, from)| size >= *from);
        let range = range.expect("the first range starts at 0");
        for _ in 0..range {
            bit(1);
        }
        if range < last {
            bit(0);
        }
        let (bits, from) = ranges[range];
        for at in (0..bits).rev() {
            bit((size - from) >> at & 1);
        }
    }

    /// ITU-T T.88 Annex A.3.
    fn put_symbol(&mut self, encoder: &mut Encoder, bits: u32, symbol: u32) {
        let mut before = 1;
        for at in (0..bits).rev() {
            let bit = symbol >> at & 1;
            encoder.bit(&mut self.0[before], u8::from(bit != 0));
            before = before << 1 | usize::from(bit != 0);
        }
    }
}

fn dictionary_data(flags: u16, exported: u32, new: u32, coded: &[u8]) -> Vec<u8> {
    let mut data = flags.to_be_bytes().to_vec();
    if flags & 1 == 0 {
        data.extend([3, 0xff, 0xfd, 0xff, 2, 0xfe, 0xfe, 0xfe]);
    }
    data.extend(exported.to_be_bytes());
    data.extend(new.to_be_bytes());
    data.extend(coded);
    data
}

/// The generic region coding of ITU-T T.88 6.2.5 with template 0.
fn put_bitmap(encoder: &mut Encoder, states: &mut [State], rows: &[&str]) {
    let black = |across: usize, by: i32, row: Option<usize>| {
        let across = usize::try_from(i32::try_from(across).expect("small") + by).ok();
        let row = row.and_then(|row| rows.get(row));
        row.zip(across)
            .is_some_and(|(row, across)| row.as_bytes().get(across) == Some(&b'#'))
    };
    for (down, row) in rows.iter().enumerate() {
        for across in 0..row.len() {
            let mut context = 0;
            for (up, reach) in [(2, -2..=2), (1, -3..=3), (0, -4..=-1)] {
                for by in reach {
                    let is_black = black(across, by, down.checked_sub(up));
                    context = context << 1 | usize::from(is_black);
                }
            }
            encoder.bit(&mut states[context], u8::from(black(across, 0, Some(down))));
        }
    }
}

const BAR: [&str; 8] = ["##..##"; 8];
const BLOCK: [&str; 8] = ["#########"; 8];

fn dictionary(sizes: &[(i32, i32)]) -> Vec<u8> {
    let mut encoder = Encoder::new();
    let (mut heights, mut widths) = (Integers::new(), Integers::new());
    let mut states = vec![State::default(); 1 << 16];
    heights.put(&mut encoder, Some(8));
    widths.put(&mut encoder, Some(6));
    put_bitmap(&mut encoder, &mut states, &BAR);
    widths.put(&mut encoder, Some(3));
    put_bitmap(&mut encoder, &mut states, &BLOCK);
    widths.put(&mut encoder, None);
    let mut height = 8;
    for (width, next) in sizes {
        heights.put(&mut encoder, Some(next - height));
        height = *next;
        widths.put(&mut encoder, Some(*width));
        if i64::from(*width) * i64::from(height) < 1 << 20 {
            let row = ".".repeat(usize::try_from(*width).expect("small"));
            let rows = vec![row.as_str(); usize::try_from(height).expect("small")];
            put_bitmap(&mut encoder, &mut states, &rows);
        }
        widths.put(&mut encoder, None);
    }
    let count = 2 + i32::try_from(sizes.len()).expect("small");
    let mut runs = Integers::new();
    runs.put(&mut encoder, Some(0));
    runs.put(&mut encoder, Some(count));
    let count = count.cast_unsigned();
    dictionary_data(0, count, count, &encoder.finish())
}

/// ITU-T T.88 7.4.3.
fn text(symbol_bits: u32, symbols: &[u32], gap: i32, instances: u32) -> Vec<u8> {
    const TOP_LEFT: u16 = 1 << 4;
    let mut encoder = Encoder::new();
    let [mut strips, mut firsts, mut gaps] = [(); 3].map(|()| Integers::new());
    let mut ids = Integers(vec![State::default(); 2 << symbol_bits]);
    strips.put(&mut encoder, Some(0));
    strips.put(&mut encoder, Some(8));
    for (at, symbol) in symbols.iter().enumerate() {
        if at == 0 {
            firsts.put(&mut encoder, Some(8));
        } else {
            gaps.put(&mut encoder, Some(gap));
        }
        ids.put_symbol(&mut encoder, symbol_bits, *symbol);
    }
    gaps.put(&mut encoder, None);
    let mut data = Vec::new();
    for word in [SIDE, SIDE, 0, 0] {
        data.extend(word.to_be_bytes());
    }
    data.push(0);
    data.extend(TOP_LEFT.to_be_bytes());
    data.extend(instances.to_be_bytes());
    data.extend(encoder.finish());
    data
}

/// The Huffman codes of ITU-T T.88 Annex B, written as text.
#[derive(Default)]
struct Bits(String);

impl Bits {
    fn put(&mut self, code: &str, value: u32, bits: usize) {
        self.0.push_str(code);
        if bits > 0 {
            write!(self.0, "{value:0bits$b}").expect("write");
        }
    }

    /// Table B.1.
    fn put_length(&mut self, value: u32) {
        match value {
            0..16 => self.put("0", value, 4),
            16..272 => self.put("10", value - 16, 8),
            _ => self.put("110", value - 272, 16),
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

fn huffman_dictionary(width: u32, height: u32) -> Vec<u8> {
    let mut bits = Bits::default();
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
    dictionary_data(1, 1, 1, &bits.finish())
}

fn huge_dictionary() -> Vec<u8> {
    dictionary(&[(20, 30), (60_000, 60_000)])
}

fn doubled_dictionaries() -> Vec<Vec<u8>> {
    let every_symbol = |count: i32| {
        let mut encoder = Encoder::new();
        let mut runs = Integers::new();
        runs.put(&mut encoder, Some(0));
        runs.put(&mut encoder, Some(count));
        dictionary_data(0, count.cast_unsigned(), 0, &encoder.finish())
    };
    let mut segments = vec![segment(
        1,
        SYMBOL_DICTIONARY,
        &[],
        &dictionary(&[(1000, 1000)]),
    )];
    for number in 2..18 {
        let from = [number - 1, number - 1];
        let data = every_symbol(3 << (number - 1));
        segments.push(segment(number, SYMBOL_DICTIONARY, &from, &data));
    }
    segments
}

fn padded(mut data: Vec<u8>, length: usize) -> Vec<u8> {
    data.resize(length, 0);
    data
}

fn many_instances(is_dictionary_last: bool) -> Vec<Vec<u8>> {
    let mut segments = vec![
        segment(
            1,
            SYMBOL_DICTIONARY,
            &[],
            &dictionary(&[(48, 1000), (48, 1000)]),
        ),
        segment(
            2,
            TEXT_REGION,
            &[1],
            &padded(text(2, &[2; 1000], -47, 5_000_000), 160_000),
        ),
    ];
    if is_dictionary_last {
        segments.reverse();
    }
    segments
}

fn empty_classes() -> Vec<u8> {
    let mut encoder = Encoder::new();
    let (mut heights, mut widths) = (Integers::new(), Integers::new());
    for _ in 0..4000 {
        heights.put(&mut encoder, Some(0));
        widths.put(&mut encoder, None);
    }
    dictionary_data(0, 1, 1, &encoder.finish())
}

fn halftone(grid: u32, largest: u32) -> Vec<Vec<u8>> {
    let mut patterns = vec![0, 1, 1];
    patterns.extend(largest.to_be_bytes());
    patterns.extend([0xff, 0xac]);
    let mut region = Vec::new();
    for word in [SIDE, SIDE, 0, 0] {
        region.extend(word.to_be_bytes());
    }
    region.extend([0, 0]);
    for word in [grid, grid, 0, 0, 0] {
        region.extend(word.to_be_bytes());
    }
    vec![
        segment(1, PATTERN_DICTIONARY, &[], &patterns),
        segment(2, HALFTONE_REGION, &[1], &region),
    ]
}

#[test]
fn text_of_a_symbol_dictionary_is_drawn() {
    let dictionary = segment(1, SYMBOL_DICTIONARY, &[], &dictionary(&[(20, 30)]));
    let text = segment(2, TEXT_REGION, &[1], &text(2, &[0, 1], 9, 2));
    for file in [
        page_of(&[dictionary.clone(), text.clone()]),
        page_with(&[dictionary], &[text]),
    ] {
        let mut page = opened(file).expect("open");
        let frame = page.render(ms(0), (48, 24)).expect("frame");
        let pixels = frame.pixels.rgba8().expect("rgba8");
        let row: String = pixels[(12 * frame.width * 4) as usize..]
            .chunks(4)
            .take(32)
            .map(|pixel| if pixel[0] < 128 { '#' } else { '.' })
            .collect();
        assert_eq!(row, "........##..##........#########.");
    }
}

fn tables(lines: u32) -> Vec<u8> {
    const LONGEST_CODES: u8 = 7 << 1;
    let mut data = vec![LONGEST_CODES];
    data.extend(0_i32.to_be_bytes());
    data.extend((2 * lines).to_be_bytes());
    data.extend(vec![0xff; lines as usize * 9 / 8 + 8]);
    data
}

fn one_dictionary(data: &[u8]) -> Vec<u8> {
    page_of(&[segment(1, SYMBOL_DICTIONARY, &[], data)])
}

#[test]
fn ordinary_dictionaries_open() {
    let huffman = huffman_dictionary(60, 40);
    for file in [
        one_dictionary(&huffman),
        page_of(&halftone(24, 16)),
        page_of(&[segment(1, TABLES, &[], &tables(64))]),
    ] {
        let mut page = opened(file).expect("open");
        page.render(ms(0), (48, 24)).expect("frame");
        assert_eq!(page.report().diagnostics, Vec::new());
    }
}

#[test]
fn a_huge_symbol_after_ordinary_ones_is_refused() {
    refused_saying(one_dictionary(&huge_dictionary()), PIXELS);
    refused_saying(one_dictionary(&huffman_dictionary(60_000, 60_000)), PIXELS);
    let globals = [segment(1, SYMBOL_DICTIONARY, &[], &huge_dictionary())];
    refused_saying(page_with(&globals, &[]), PIXELS);
}

#[test]
fn dictionaries_that_double_the_symbols_they_refer_to_are_refused() {
    refused_saying(page_of(&doubled_dictionaries()), BYTES);
}

#[test]
fn drawing_a_tall_symbol_many_times_is_refused_in_any_order_of_the_segments() {
    refused_saying(page_of(&many_instances(false)), PIXELS);
    refused_saying(page_of(&many_instances(true)), PIXELS);
}

#[test]
fn a_dictionary_of_nothing_but_empty_height_classes_is_refused() {
    refused_saying(one_dictionary(&empty_classes()), PIXELS);
}

#[test]
fn a_halftone_is_charged_for_each_of_its_bit_planes() {
    refused_saying(page_of(&halftone(4000, 60_000)), PIXELS);
}

#[test]
fn a_huffman_table_of_millions_of_lines_is_refused() {
    refused_saying(
        page_of(&[segment(1, TABLES, &[], &tables(4_000_000))]),
        PIXELS,
    );
}

#[test]
fn symbols_whose_sizes_are_not_known_before_they_are_decoded_are_refused() {
    const REFINED: u16 = 1 << 1;
    const OWN_HEIGHTS: u16 = 3 << 2 | 1;
    const REFINED_TEXT: usize = 18;
    for flags in [REFINED, OWN_HEIGHTS] {
        refused_saying(
            one_dictionary(&dictionary_data(flags, 1, 1, &[0; 32])),
            UNKNOWN,
        );
    }
    let mut text = text(2, &[0], 9, 1);
    text[REFINED_TEXT] |= 1 << 1;
    let dictionary = segment(1, SYMBOL_DICTIONARY, &[], &dictionary(&[]));
    refused_saying(
        page_of(&[dictionary, segment(2, TEXT_REGION, &[1], &text)]),
        UNKNOWN,
    );
}
