//! Counts what hayro-jbig2 0.4.0 decodes for an image, whose bitmaps each have a size of their own
//! whatever the size of the page.

use std::ops::Range;

use super::arithmetic::{Decoder, Integers, State, SymbolIds};
use super::scan::{too_many_pixels, too_much_decoded};
use crate::api::ExtensionError;

/// hayro-jbig2 0.4.0 refuses larger bitmaps.
const MAX_SIDE: u32 = 65_535;

/// hayro-jbig2 0.4.0 refuses more symbols in one dictionary or referred to by one segment.
const MAX_SYMBOLS: usize = 1 << 20;

const BYTES_OF_A_BITMAP: u64 = 64;

const WORDS_A_PIXEL: u64 = 16;

const WORDS_A_ROW: u32 = 4;

const PIXELS_A_HEIGHT_CLASS: u64 = 16;

const PIXELS_AN_INSTANCE: u64 = 16;

const PIXELS_A_TABLE_BYTE: u64 = 64;

const BYTES_A_TABLE_BYTE: u64 = 128;

#[derive(Clone, Copy, Default)]
pub(super) struct Decoded {
    pub(super) pixels: u64,
    pub(super) bytes: u64,
}

impl Decoded {
    pub(super) const fn add(self, other: Self) -> Self {
        Self {
            pixels: self.pixels.saturating_add(other.pixels),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }
}

#[derive(Clone, Copy)]
struct Size {
    width: u32,
    height: u32,
}

impl Size {
    fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn bytes(self) -> u64 {
        u64::from(self.width.div_ceil(32)) * u64::from(self.height) * 4 + BYTES_OF_A_BITMAP
    }

    fn words_combined_with(self, region: Self) -> u64 {
        let across = self.width.min(region.width).div_ceil(32) + WORDS_A_ROW;
        u64::from(across) * u64::from(self.height)
    }

    const fn is_decoded(self) -> bool {
        self.width <= MAX_SIDE && self.height <= MAX_SIDE
    }
}

struct Symbols {
    exported: Vec<Size>,
    retained: Option<Contexts>,
}

struct Patterns {
    size: Size,
    count: u32,
}

#[derive(Clone)]
struct Contexts {
    templates: u16,
    states: Vec<State>,
}

#[derive(Default)]
pub(super) struct Counted {
    symbols: Vec<(u32, Symbols)>,
    patterns: Vec<(u32, Patterns)>,
    pub(super) decoded: Decoded,
}

/// Counts the segments of `data`, which can refer to those of `globals`.
///
/// # Errors
/// [`ExtensionError::Budget`] above `most`, and for symbols whose sizes only decoding them in full
/// would tell.
pub(super) fn count(
    data: &[u8],
    globals: Option<&Counted>,
    most: Decoded,
) -> Result<Counted, ExtensionError> {
    let mut counting = Counting {
        globals,
        own: Counted::default(),
        most,
    };
    // hayro-jbig2 0.4.0 decodes the segments in the order of their numbers.
    let mut segments = Segment::all(data);
    segments.sort_by_key(|segment| segment.number);
    for segment in &segments {
        counting.segment(segment)?;
    }
    Ok(counting.own)
}

/// hayro-jbig2 0.4.0 also searches its dictionaries this way, which tells what it finds for a
/// number several of them have.
fn find<T>(numbered: &[(u32, T)], number: u32) -> Option<&T> {
    let found = numbered.binary_search_by_key(&number, |(number, _)| *number);
    found.ok().map(|at| &numbered[at].1)
}

struct Counting<'g> {
    globals: Option<&'g Counted>,
    own: Counted,
    most: Decoded,
}

/// `None` where hayro-jbig2 gives up on the segment.
type Read<T> = Result<Option<T>, ExtensionError>;

macro_rules! some {
    ($read:expr) => {
        match $read {
            Some(value) => value,
            None => return Ok(None),
        }
    };
}

impl Counting<'_> {
    fn add(&mut self, pixels: u64, bytes: u64) -> Result<(), ExtensionError> {
        self.own.decoded = self.own.decoded.add(Decoded { pixels, bytes });
        if self.own.decoded.pixels > self.most.pixels {
            return Err(too_many_pixels());
        }
        if self.own.decoded.bytes > self.most.bytes {
            return Err(too_much_decoded());
        }
        Ok(())
    }

    fn add_bitmap(&mut self, size: Size) -> Result<(), ExtensionError> {
        self.add(size.pixels(), size.bytes())
    }

    fn segment(&mut self, segment: &Segment<'_>) -> Result<(), ExtensionError> {
        // ITU-T T.88 7.3.
        match segment.kind {
            0 => {
                if let Some(symbols) = self.symbol_dictionary(segment)? {
                    self.own.symbols.push((segment.number, symbols));
                }
            }
            4 | 6 | 7 => self.text_region(segment)?,
            16 => {
                if let Some(patterns) = self.pattern_dictionary(segment.data)? {
                    self.own.patterns.push((segment.number, patterns));
                }
            }
            20 | 22 | 23 => self.halftone_region(segment)?,
            36 | 38 | 39 | 40 | 42 | 43 => {
                if let Some(region) = size_at(segment.data, 0) {
                    self.add_bitmap(region)?;
                }
            }
            53 => {
                let bytes = segment.data.len() as u64;
                self.add(bytes * PIXELS_A_TABLE_BYTE, bytes * BYTES_A_TABLE_BYTE)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn symbols_of(&self, number: u32) -> Option<&Symbols> {
        let globals = || find(&self.globals?.symbols, number);
        find(&self.own.symbols, number).or_else(globals)
    }

    fn referred_symbols(&mut self, segment: &Segment<'_>) -> Read<Vec<Size>> {
        let mut symbols = Vec::new();
        for number in &segment.refers_to {
            let exported = |dictionary: &Symbols| dictionary.exported.len();
            let count = self.symbols_of(*number).map_or(0, exported);
            self.add(count as u64, 0)?;
            if symbols.len() + count > MAX_SYMBOLS {
                return Ok(None);
            }
            if let Some(dictionary) = self.symbols_of(*number) {
                symbols.extend_from_slice(&dictionary.exported);
            }
        }
        Ok(Some(symbols))
    }

    /// ITU-T T.88 7.4.3.
    fn text_region(&mut self, segment: &Segment<'_>) -> Result<(), ExtensionError> {
        const FLAGS: usize = 17;
        const HUFFMAN: u16 = 1;
        const REFINES: u16 = 1 << 1;
        // hayro-jbig2 0.4.0 refuses a region that says it has more.
        const MOST_INSTANCES_A_BYTE: u64 = 32;
        let (Some(symbols), Some(region), Some(flags)) = (
            self.referred_symbols(segment)?,
            size_at(segment.data, 0),
            u16_at(segment.data, FLAGS),
        ) else {
            return Ok(());
        };
        if flags & REFINES != 0 {
            return Err(sizes_unknown());
        }
        self.add_bitmap(region)?;
        let is_huffman = flags & HUFFMAN != 0;
        let count = FLAGS + if is_huffman { 4 } else { 2 };
        let instances = u32_at(segment.data, count).map_or(0, u64::from);
        if instances > segment.data.len() as u64 * MOST_INSTANCES_A_BYTE {
            return Ok(());
        }
        let combined: Vec<u64> = symbols
            .iter()
            .map(|symbol| {
                let words = symbol.words_combined_with(region);
                PIXELS_AN_INSTANCE + words.div_ceil(WORDS_A_PIXEL)
            })
            .collect();
        if is_huffman {
            let widest = combined.iter().max().unwrap_or(&PIXELS_AN_INSTANCE);
            return self.add(instances.saturating_mul(*widest), 0);
        }
        let coded = segment.data.get(count + 4..).unwrap_or_default();
        self.arithmetic_instances(coded, instances, flags, &combined)?;
        Ok(())
    }

    /// ITU-T T.88 6.4.5 with SBHUFF = 0 and SBREFINE = 0.
    fn arithmetic_instances(
        &mut self,
        coded: &[u8],
        instances: u64,
        flags: u16,
        combined: &[u64],
    ) -> Read<()> {
        let strip_rows = 1 << (flags >> 2 & 3);
        let mut decoder = Decoder::new(coded);
        let [mut strips, mut firsts, mut gaps, mut rows] = [(); 4].map(|()| Integers::new());
        let mut ids = SymbolIds::new(combined.len());
        some!(strips.next(&mut decoder));
        let mut placed = 0;
        while placed < instances {
            some!(strips.next(&mut decoder));
            some!(firsts.next(&mut decoder));
            loop {
                if strip_rows > 1 {
                    some!(rows.next(&mut decoder));
                }
                let id = ids.next(&mut decoder);
                self.add(combined.get(id).map_or(PIXELS_AN_INSTANCE, |cost| *cost), 0)?;
                placed += 1;
                if gaps.next(&mut decoder).is_none() || placed == instances {
                    break;
                }
            }
        }
        Ok(Some(()))
    }

    /// ITU-T T.88 7.4.5.
    fn halftone_region(&mut self, segment: &Segment<'_>) -> Result<(), ExtensionError> {
        const GRID: usize = 18;
        const BYTES_A_CELL: u64 = 4;
        let Some(region) = size_at(segment.data, 0) else {
            return Ok(());
        };
        self.add_bitmap(region)?;
        let cells = size_at(segment.data, GRID).map_or(0, Size::pixels);
        self.add(cells, cells.saturating_mul(BYTES_A_CELL))?;
        let patterns = segment.refers_to.first().and_then(|number| {
            let globals = || find(&self.globals?.patterns, *number);
            find(&self.own.patterns, *number).or_else(globals)
        });
        let Some(patterns) = patterns else {
            return Ok(());
        };
        let planes = (patterns.count - 1).bit_width();
        let words = patterns.size.words_combined_with(region);
        self.add(cells.saturating_mul(planes.into()), 0)?;
        self.add(cells.saturating_mul(words) / WORDS_A_PIXEL, 0)
    }

    /// ITU-T T.88 7.4.4.
    fn pattern_dictionary(&mut self, data: &[u8]) -> Read<Patterns> {
        // hayro-jbig2 0.4.0 keeps small patterns shifted by every offset into a word as well.
        const LARGEST_SHIFTED: u32 = 32;
        const BYTES_A_SHIFTED_ROW: u64 = 32 * 8;
        let &[_, width, height, ..] = data else {
            return Ok(None);
        };
        let pattern = Size {
            width: width.into(),
            height: height.into(),
        };
        let count = some!(u32_at(data, 3).and_then(|largest| largest.checked_add(1)));
        let collective = Size {
            width: some!(count.checked_mul(pattern.width)),
            height: pattern.height,
        };
        if pattern.pixels() == 0 || !collective.is_decoded() {
            return Ok(None);
        }
        self.add_bitmap(collective)?;
        let mut each = pattern.bytes();
        if pattern.width.max(pattern.height) <= LARGEST_SHIFTED {
            each += u64::from(pattern.height) * BYTES_A_SHIFTED_ROW;
        }
        self.add(0, each * u64::from(count))?;
        Ok(Some(Patterns {
            size: pattern,
            count,
        }))
    }

    /// ITU-T T.88 7.4.2.
    fn symbol_dictionary(&mut self, segment: &Segment<'_>) -> Read<Symbols> {
        const HUFFMAN: u16 = 1;
        const REFINES: u16 = 1 << 1;
        const OWN_TABLES: u16 = 1 << 6 | 1 << 7;
        const CONTEXTS_USED: u16 = 1 << 8;
        const CONTEXTS_RETAINED: u16 = 1 << 9;
        const REFINEMENT_CONTEXTS: u64 = 1 << 13;
        let mut symbols = some!(self.referred_symbols(segment)?);
        let flags = some!(u16_at(segment.data, 0));
        let is_huffman = flags & HUFFMAN != 0;
        let (heights, widths) = (flags >> 2 & 3, flags >> 4 & 3);
        if flags & REFINES != 0
            || is_huffman && (heights == 3 || widths == 3 || flags & OWN_TABLES != 0)
        {
            return Err(sizes_unknown());
        }
        let templates = flags >> 10 & 7;
        let template = templates & 3;
        let adaptive = match template {
            _ if is_huffman => 0,
            0 => 4,
            _ => 1,
        };
        let counts = 2 + 2 * adaptive;
        let exported = some!(u32_at(segment.data, counts)) as usize;
        let new = some!(u32_at(segment.data, counts + 4)) as usize;
        if new > MAX_SYMBOLS || exported > MAX_SYMBOLS {
            return Ok(None);
        }
        let coded = &segment.data[counts + 8..];
        let total = symbols.len() + new;
        let mut contexts = if flags & CONTEXTS_USED == 0 {
            Contexts {
                templates,
                states: vec![State::default(); 1 << CONTEXT_PIXELS[usize::from(template)]],
            }
        } else {
            let mut newest_first = segment.refers_to.iter().rev();
            let retained = newest_first
                .find_map(|number| self.symbols_of(*number))
                .and_then(|symbols| symbols.retained.as_ref())
                .filter(|retained| retained.templates == templates);
            some!(retained).clone()
        };
        self.add(contexts.states.len() as u64 / WORDS_A_PIXEL, 0)?;
        let runs = if is_huffman {
            let tables = (
                *some!(HEIGHTS.get(usize::from(heights))),
                *some!(WIDTHS.get(usize::from(widths))),
            );
            let mut bits = Bits { data: coded, at: 0 };
            some!(self.huffman_symbols(&mut bits, tables, total, &mut symbols)?);
            self.runs(total, || bits.next(&LENGTHS).and_then(Value::number))?
        } else {
            let bitmaps = some!(Bitmaps::new(template, &segment.data[2..counts]));
            let mut decoder = Decoder::new(coded);
            some!(self.arithmetic_symbols(
                &mut decoder,
                &mut contexts.states,
                bitmaps,
                total,
                &mut symbols
            )?);
            let mut lengths = Integers::new();
            self.runs(total, || lengths.next(&mut decoder))?
        };
        let kept: Vec<Size> = some!(runs)
            .into_iter()
            .flat_map(|run| symbols[run].iter().copied())
            .collect();
        for size in &kept {
            self.add(0, size.bytes())?;
        }
        if kept.len() != exported {
            return Ok(None);
        }
        let retained = (flags & CONTEXTS_RETAINED != 0).then_some(contexts);
        if let Some(contexts) = &retained {
            let kept = size_of_val(contexts.states.as_slice()) as u64;
            self.add(0, kept + REFINEMENT_CONTEXTS)?;
        }
        Ok(Some(Symbols {
            exported: kept,
            retained,
        }))
    }

    /// ITU-T T.88 6.5.5 with SDHUFF = 0 and SDREFAGG = 0.
    fn arithmetic_symbols(
        &mut self,
        decoder: &mut Decoder<'_>,
        states: &mut [State],
        mut bitmaps: Bitmaps,
        total: usize,
        symbols: &mut Vec<Size>,
    ) -> Read<()> {
        let (mut heights, mut widths) = (Integers::new(), Integers::new());
        let mut height = 0_u32;
        while symbols.len() < total {
            self.add(PIXELS_A_HEIGHT_CLASS, 0)?;
            height = some!(
                heights
                    .next(decoder)
                    .and_then(|by| height.checked_add_signed(by))
            );
            let (mut width, mut across) = (0_u32, 0_u32);
            while let Some(by) = widths.next(decoder) {
                width = some!(width.checked_add_signed(by));
                across = some!(across.checked_add(width));
                let size = Size { width, height };
                if symbols.len() == total || !size.is_decoded() {
                    return Ok(None);
                }
                self.add_bitmap(size)?;
                self.add(bitmaps.bytes_cleared_for(size) / (4 * WORDS_A_PIXEL), 0)?;
                bitmaps.decode(size, decoder, states);
                symbols.push(size);
            }
        }
        Ok(Some(()))
    }

    /// ITU-T T.88 6.5.5 with SDHUFF = 1 and SDREFAGG = 0.
    fn huffman_symbols(
        &mut self,
        bits: &mut Bits<'_>,
        (heights, widths): (&[Line], &[Line]),
        total: usize,
        symbols: &mut Vec<Size>,
    ) -> Read<()> {
        let mut height = 0_u32;
        while symbols.len() < total {
            let by = some!(bits.next(heights).and_then(Value::number));
            height = some!(height.checked_add_signed(by));
            let first = symbols.len();
            let (mut width, mut across) = (0_u32, 0_u32);
            while let Value::Number(by) = some!(bits.next(widths)) {
                width = some!(width.checked_add_signed(by));
                across = some!(across.checked_add(width));
                if symbols.len() == total {
                    return Ok(None);
                }
                symbols.push(Size { width, height });
            }
            let coded = some!(bits.next(&LENGTHS).and_then(Value::number)).cast_unsigned();
            let collective = Size {
                width: across,
                height,
            };
            if collective.pixels() > u64::from(MAX_SIDE).pow(2) {
                return Ok(None);
            }
            self.add_bitmap(collective)?;
            self.add(u64::from(height), 0)?;
            let coded = match coded {
                0 => u64::from(across.div_ceil(8)) * u64::from(height),
                coded => coded.into(),
            };
            some!(bits.skip_bytes(coded));
            for size in &symbols[first..] {
                if !size.is_decoded() {
                    return Ok(None);
                }
                self.add(0, size.bytes())?;
            }
        }
        Ok(Some(()))
    }

    /// The symbols a dictionary exports (ITU-T T.88 6.5.10).
    fn runs(
        &mut self,
        total: usize,
        mut next: impl FnMut() -> Option<i32>,
    ) -> Read<Vec<Range<usize>>> {
        let mut exported = Vec::new();
        let mut at = 0;
        let mut is_exported = false;
        while at < total {
            self.add(1, 0)?;
            let length = some!(next().and_then(|length| usize::try_from(length).ok()));
            let end = some!(at.checked_add(length).filter(|end| *end <= total));
            if is_exported {
                exported.push(at..end);
            }
            is_exported = !is_exported;
            at = end;
        }
        Ok(Some(exported))
    }
}

fn sizes_unknown() -> ExtensionError {
    ExtensionError::Budget(
        "a JBIG2 image of the page refines or combines symbols, or codes them with Huffman tables \
         of its own, so their sizes are not known before they are decoded"
            .into(),
    )
}

/// The pixels each template of ITU-T T.88 6.2.5.3 makes a context of.
const CONTEXT_PIXELS: [usize; 4] = [16, 13, 10, 10];

const LARGEST_OFFSET: usize = 128;

const LONGEST_RUN: usize = 5;

const LEFT_OF_ROW: usize = LARGEST_OFFSET + LONGEST_RUN;

struct Run {
    rows_up: usize,
    last: usize,
    shift: u32,
}

struct Bitmaps {
    runs: Vec<Run>,
    kept_bits: usize,
    kept_rows: usize,
    pixels: Vec<u8>,
}

impl Bitmaps {
    fn new(template: u16, adaptive: &[u8]) -> Option<Self> {
        // ITU-T T.88 Figures 3 to 6: the rows above, the first and the last pixel.
        let fixed: &[(u8, i8, i8)] = match template {
            0 => &[(2, -1, 1), (1, -2, 2), (0, -4, -1)],
            1 => &[(2, -1, 2), (1, -2, 2), (0, -3, -1)],
            2 => &[(2, -1, 1), (1, -2, 1), (0, -2, -1)],
            _ => &[(1, -3, 1), (0, -4, -1)],
        };
        let mut pixels = fixed.to_vec();
        for &[across, down] in adaptive.as_chunks().0 {
            let (across, down) = (across.cast_signed(), down.cast_signed());
            if down > 0 || down == 0 && across >= 0 {
                return None;
            }
            pixels.push((down.unsigned_abs(), across, across));
        }
        let mut bits = 0;
        let mut starts = 0;
        let mut runs = Vec::new();
        for (rows_up, first, last) in pixels {
            starts |= 1 << bits;
            runs.push(Run {
                rows_up: rows_up.into(),
                last: LARGEST_OFFSET.checked_add_signed(last.into())?,
                shift: bits,
            });
            bits += u32::from(first.abs_diff(last)) + 1;
        }
        Some(Self {
            kept_bits: ((1 << bits) - 1) & !starts,
            kept_rows: 1 + runs.iter().map(|run| run.rows_up).max()?,
            runs,
            pixels: Vec::new(),
        })
    }

    const fn stride(width: u32) -> usize {
        LEFT_OF_ROW + width as usize + LARGEST_OFFSET
    }

    fn bytes_cleared_for(&self, size: Size) -> u64 {
        let rows = self.kept_rows as u64 + u64::from(size.height);
        rows * Self::stride(size.width) as u64
    }

    /// The generic region decoding procedure of ITU-T T.88 6.2.5 without typical prediction.
    fn decode(&mut self, size: Size, decoder: &mut Decoder<'_>, states: &mut [State]) {
        if size.pixels() == 0 {
            return;
        }
        let stride = Self::stride(size.width);
        self.pixels.clear();
        self.pixels.resize(self.kept_rows * stride, 0);
        for y in 0..size.height as usize {
            let start = |rows_up: usize| (y + self.kept_rows - rows_up) % self.kept_rows * stride;
            let runs = self.runs.iter();
            let reads: Vec<(usize, u32)> = runs
                .map(|run| (start(run.rows_up) + run.last, run.shift))
                .collect();
            let row = start(0);
            self.pixels[row..row + stride].fill(0);
            let mut context = 0;
            for x in 0..LONGEST_RUN + size.width as usize {
                context = context << 1 & self.kept_bits;
                for (at, shift) in &reads {
                    context |= usize::from(self.pixels[at + x]) << shift;
                }
                if x >= LONGEST_RUN {
                    let bit = decoder.bit(&mut states[context]);
                    self.pixels[row + LARGEST_OFFSET + x] = u8::from(bit != 0);
                }
            }
        }
    }
}

enum Line {
    From(i32, u32),
    Below(i32),
    OutOfBand,
}

enum Value {
    Number(i32),
    OutOfBand,
}

impl Value {
    const fn number(self) -> Option<i32> {
        match self {
            Self::Number(value) => Some(value),
            Self::OutOfBand => None,
        }
    }
}

use Line::{Below, From, OutOfBand};

// ITU-T T.88 Tables B.1 to B.5. Line n has n ones for its code, and all but the last a zero.
const LENGTHS: [Line; 4] = [From(0, 4), From(16, 8), From(272, 16), From(65_808, 32)];
const WIDTHS: [&[Line]; 2] = [
    &[
        From(0, 0),
        From(1, 0),
        From(2, 0),
        From(3, 3),
        From(11, 6),
        From(75, 32),
        OutOfBand,
    ],
    &[
        From(0, 0),
        From(1, 0),
        From(2, 0),
        From(3, 3),
        From(11, 6),
        OutOfBand,
        From(75, 32),
        From(-256, 8),
        Below(-257),
    ],
];
const HEIGHTS: [&[Line]; 2] = [
    &[
        From(1, 0),
        From(2, 0),
        From(3, 0),
        From(4, 3),
        From(12, 6),
        From(76, 32),
    ],
    &[
        From(1, 0),
        From(2, 0),
        From(3, 0),
        From(4, 3),
        From(12, 6),
        From(76, 32),
        From(-255, 8),
        Below(-256),
    ],
];

struct Bits<'d> {
    data: &'d [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self.data.get(self.at / 8)?;
            value = value << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value)
    }

    fn next(&mut self, table: &[Line]) -> Option<Value> {
        let mut ones = 0;
        while ones + 1 < table.len() && self.read(1)? == 1 {
            ones += 1;
        }
        Some(match table[ones] {
            From(value, bits) => Value::Number(value.wrapping_add_unsigned(self.read(bits)?)),
            Below(value) => Value::Number(value.wrapping_sub_unsigned(self.read(32)?)),
            OutOfBand => Value::OutOfBand,
        })
    }

    fn skip_bytes(&mut self, count: u64) -> Option<()> {
        let start = self.at.div_ceil(8);
        let end = start.checked_add(usize::try_from(count).ok()?)?;
        self.at = 8 * end;
        (end <= self.data.len()).then_some(())
    }
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..)?
        .first_chunk()
        .map(|bytes| u16::from_be_bytes(*bytes))
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..)?
        .first_chunk()
        .map(|bytes| u32::from_be_bytes(*bytes))
}

fn size_at(data: &[u8], at: usize) -> Option<Size> {
    Some(Size {
        width: u32_at(data, at)?,
        height: u32_at(data, at + 4)?,
    })
}

struct Segment<'d> {
    number: u32,
    kind: u8,
    refers_to: Vec<u32>,
    data: &'d [u8],
}

impl<'d> Segment<'d> {
    fn all(data: &'d [u8]) -> Vec<Self> {
        const END_OF_FILE: u8 = 51;
        let mut segments = Vec::new();
        let mut rest = data;
        while let Some((segment, after)) = Self::first_of(rest) {
            let is_last = segment.kind == END_OF_FILE;
            segments.push(segment);
            if is_last {
                break;
            }
            rest = after;
        }
        segments
    }

    /// The segment `data` starts with, and what follows it (ITU-T T.88 7.2).
    fn first_of(data: &'d [u8]) -> Option<(Self, &'d [u8])> {
        let (number, rest) = data.split_first_chunk::<4>()?;
        let number = u32::from_be_bytes(*number);
        let (&[flags], rest) = rest.split_first_chunk::<1>()?;
        let (referred, rest) = match *rest.first()? >> 5 {
            count @ 0..=4 => (usize::from(count), &rest[1..]),
            7 => {
                let (count, rest) = rest.split_first_chunk::<4>()?;
                let count = (u32::from_be_bytes(*count) & 0x1fff_ffff) as usize;
                (count, rest.get((count + 1).div_ceil(8)..)?)
            }
            _ => return None,
        };
        let number_bytes = match number {
            0..=256 => 1,
            257..=65536 => 2,
            _ => 4,
        };
        let (numbers, rest) = rest.split_at_checked(referred.checked_mul(number_bytes)?)?;
        let page_bytes = if flags & 0x40 == 0 { 1 } else { 4 };
        let (length, rest) = rest.get(page_bytes..)?.split_first_chunk::<4>()?;
        let length = match u32::from_be_bytes(*length) {
            u32::MAX => unknown_length(rest)?,
            length => length as usize,
        };
        let refers_to = numbers
            .chunks_exact(number_bytes)
            .map(|bytes| {
                bytes
                    .iter()
                    .fold(0, |sum, byte| sum << 8 | u32::from(*byte))
            })
            .collect::<Vec<u32>>();
        if refers_to.iter().any(|referred| *referred >= number) {
            return None;
        }
        let segment = Self {
            number,
            kind: flags & 0x3f,
            refers_to,
            data: rest.get(..length)?,
        };
        Some((segment, &rest[length..]))
    }
}

/// ITU-T T.88 7.2.7: a generic region of unknown length ends at a marker of its coding and a row
/// count of four bytes.
fn unknown_length(data: &[u8]) -> Option<usize> {
    let flags = *data.get(17)?;
    let (from, marker) = match (flags & 1, flags >> 1 & 3, flags & 0x10) {
        (1, _, _) => (18, [0, 0]),
        (_, 0, 0) => (18 + 8, [0xff, 0xac]),
        (_, 0, _) => (18 + 24, [0xff, 0xac]),
        _ => (18 + 2, [0xff, 0xac]),
    };
    data.get(from..)?
        .windows(6)
        .position(|window| window.starts_with(&marker))
        .map(|at| from + at + 6)
}
