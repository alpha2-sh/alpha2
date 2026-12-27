//! Counts the steps the font parser takes to read a CFF or CFF2 glyph, from the raw table.

use std::cell::OnceCell;
use std::ops::Range;

use crate::font_check::{u16_at, u24_at, u32_at};

pub(crate) const MAX_GLYPH_STEPS: u32 = 1 << 16;

pub(crate) const MAX_TABLE_STEPS: u64 = 1 << 27;

const MAX_DICT_BYTES: usize = 1 << 16;

const MAX_FONT_DICTS: u32 = 256;

/// Adobe Technical Note 5177, Appendix B.
const MAX_CALL_DEPTH: u8 = 10;

/// `ttf-parser` blends no glyph over more.
const MAX_REGIONS: usize = 64;

const CHARSET_ENTRIES_READ_PER_STEP: u32 = 64;

#[derive(Clone, Copy, Debug)]
enum Fault {
    Missing,
    Refused(&'static str),
}

const REAL_OFFSET: Fault = Fault::Refused("an offset in the font's outline table is a real number");

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Version {
    One,
    Two,
}

impl Version {
    const fn stack_limit(self) -> usize {
        match self {
            Self::One => 48,
            Self::Two => 513,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Index<'a> {
    count: u32,
    offset_size: usize,
    offsets: &'a [u8],
    data: &'a [u8],
}

impl<'a> Index<'a> {
    fn read_with_end(table: &'a [u8], at: usize, version: Version) -> Option<(Self, usize)> {
        let (count, at) = match version {
            Version::One => (u32::from(u16_at(table, at)?), at + 2),
            Version::Two => (u32_at(table, at)?, at + 4),
        };
        if count == 0 || count == u32::MAX {
            return Some((Self::default(), at));
        }
        let offset_size = usize::from(*table.get(at)?);
        if !(1..=4).contains(&offset_size) {
            return None;
        }
        let at = at + 1;
        let length = usize::try_from(count)
            .ok()?
            .checked_add(1)?
            .checked_mul(offset_size)?;
        let offsets = table.get(at..at.checked_add(length)?)?;
        let at = at + length;
        let mut index = Self {
            count,
            offset_size,
            offsets,
            data: &[],
        };
        let Some(length) = index.offset(count) else {
            return Some((Self::default(), at));
        };
        index.data = table.get(at..at.checked_add(length)?)?;
        Some((index, at + length))
    }

    fn offset(&self, index: u32) -> Option<usize> {
        let at = usize::try_from(index).ok()? * self.offset_size;
        let offset = match self.offset_size {
            1 => u32::from(*self.offsets.get(at)?),
            2 => u32::from(u16_at(self.offsets, at)?),
            3 => u24_at(self.offsets, at)?,
            _ => u32_at(self.offsets, at)?,
        };
        usize::try_from(offset.checked_sub(1)?).ok()
    }

    fn get(&self, index: u32) -> Option<&'a [u8]> {
        if index >= self.count {
            return None;
        }
        self.data.get(self.offset(index)?..self.offset(index + 1)?)
    }

    /// Adobe Technical Note 5176, section 16.
    fn subroutine(&self, number: f32) -> Option<&'a [u8]> {
        let bias = match self.count {
            0..1_240 => 107,
            1_240..33_900 => 1_131,
            _ => 32_768,
        };
        self.get(u32::try_from(integer(number)?.checked_add(bias)?).ok()?)
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn integer(value: f32) -> Option<i32> {
    (value >= i32::MIN as f32 && value < i32::MAX as f32).then_some(value as i32)
}

fn two_byte_number(high: u8, low: u8) -> i32 {
    let (high, low) = (i32::from(high), i32::from(low));
    if high < 251 {
        (high - 247) * 256 + low + 108
    } else {
        -(high - 251) * 256 - low - 108
    }
}

mod dict_operator {
    pub(super) const CHARSET: u16 = 15;
    pub(super) const CHAR_STRINGS: u16 = 17;
    pub(super) const PRIVATE: u16 = 18;
    pub(super) const SUBROUTINES: u16 = 19;
    pub(super) const VARIATION_STORE: u16 = 24;
    pub(super) const ROS: u16 = 0x0c1e;
    pub(super) const FONT_DICTS: u16 = 0x0c24;
    pub(super) const FONT_DICT_SELECT: u16 = 0x0c25;
}

#[derive(Clone, Copy)]
enum Pick {
    First,
    Last,
}

enum Operand {
    Integer(i32),
    Real,
}

struct DictEntry {
    operator: u16,
    operands: Vec<Operand>,
}

struct Dict(Vec<DictEntry>);

impl Dict {
    fn read(data: &[u8]) -> Result<Self, Fault> {
        if data.len() > MAX_DICT_BYTES {
            return Err(Fault::Refused(
                "a dictionary of the font's outline table is longer than 65536 bytes",
            ));
        }
        let mut entries = Vec::new();
        let mut operands = Vec::new();
        let mut at = 0;
        while let Some(&byte) = data.get(at) {
            at += 1;
            let operand = match byte {
                0..=27 | 31 | 255 => {
                    let mut operator = u16::from(byte);
                    if byte == 12 {
                        let Some(&second) = data.get(at) else { break };
                        operator = 0x0c00 | u16::from(second);
                        at += 1;
                    }
                    entries.push(DictEntry {
                        operator,
                        operands: std::mem::take(&mut operands),
                    });
                    continue;
                }
                28 => {
                    let Some(value) = u16_at(data, at) else { break };
                    at += 2;
                    Operand::Integer(i32::from(value.cast_signed()))
                }
                29 => {
                    let Some(value) = u32_at(data, at) else { break };
                    at += 4;
                    Operand::Integer(value.cast_signed())
                }
                30 => {
                    let ends = |digits: &u8| digits >> 4 == 15 || digits & 15 == 15;
                    let Some(length) = data[at..].iter().position(ends) else {
                        break;
                    };
                    at += length + 1;
                    Operand::Real
                }
                32..=246 => Operand::Integer(i32::from(byte) - 139),
                247..=254 => {
                    let Some(&low) = data.get(at) else { break };
                    at += 1;
                    Operand::Integer(two_byte_number(byte, low))
                }
            };
            operands.push(operand);
        }
        Ok(Self(entries))
    }

    fn operands(&self, operator: u16, pick: Pick) -> Option<&[Operand]> {
        let mut found = self.0.iter().filter(|entry| entry.operator == operator);
        let entry = match pick {
            Pick::First => found.next(),
            Pick::Last => found.next_back(),
        };
        entry.map(|entry| entry.operands.as_slice())
    }

    fn offset(&self, operator: u16, pick: Pick) -> Result<Option<usize>, Fault> {
        match self.operands(operator, pick) {
            Some([Operand::Real]) => Err(REAL_OFFSET),
            Some([Operand::Integer(offset)]) => Ok(usize::try_from(*offset).ok()),
            _ => Ok(None),
        }
    }

    fn private_range(&self, pick: Pick) -> Result<Option<Range<usize>>, Fault> {
        match self.operands(dict_operator::PRIVATE, pick) {
            Some([Operand::Real, _] | [_, Operand::Real]) => Err(REAL_OFFSET),
            Some([Operand::Integer(length), Operand::Integer(start)]) => {
                Ok(usize::try_from(*length)
                    .ok()
                    .zip(usize::try_from(*start).ok())
                    .and_then(|(length, start)| Some(start..start.checked_add(length)?)))
            }
            _ => Ok(None),
        }
    }
}

fn local_subroutines(
    table: &[u8],
    private_dict: Range<usize>,
    version: Version,
) -> Result<Option<Index<'_>>, Fault> {
    let start = private_dict.start;
    let dict = Dict::read(table.get(private_dict).ok_or(Fault::Missing)?)?;
    let pick = match version {
        Version::One => Pick::Last,
        Version::Two => Pick::First,
    };
    let Some(offset) = dict.offset(dict_operator::SUBROUTINES, pick)? else {
        return Ok(None);
    };
    let at = start.checked_add(offset).ok_or(Fault::Missing)?;
    let (index, _) = Index::read_with_end(table, at, version).ok_or(Fault::Missing)?;
    Ok(Some(index))
}

struct DictsTwo<'a> {
    top: Dict,
    top_end: usize,
    local: Option<Index<'a>>,
}

fn read_dicts_two(table: &[u8]) -> Result<DictsTwo<'_>, Fault> {
    let version = Version::Two;
    let header = (table.first(), table.get(2), u16_at(table, 3));
    let (Some(2), Some(size), Some(length)) = header else {
        return Err(Fault::Missing);
    };
    let start = usize::from(*size).max(5);
    let top_end = start + usize::from(length);
    let top = Dict::read(table.get(start..top_end).ok_or(Fault::Missing)?)?;
    let Some(at) = top.offset(dict_operator::FONT_DICTS, Pick::Last)? else {
        return Ok(DictsTwo {
            top,
            top_end,
            local: None,
        });
    };
    let (font_dicts, _) = Index::read_with_end(table, at, version).ok_or(Fault::Missing)?;
    if font_dicts.count > MAX_FONT_DICTS {
        return Err(Fault::Refused(
            "the font holds more than 256 font dictionaries",
        ));
    }
    let mut local = None;
    for font_dict in (0..font_dicts.count).map_while(|at| font_dicts.get(at)) {
        if let Some(range) = Dict::read(font_dict)?.private_range(Pick::First)? {
            local = local_subroutines(table, range, version)?;
        }
        if local.is_some() {
            break;
        }
    }
    Ok(DictsTwo {
        top,
        top_end,
        local,
    })
}

fn font_dict_of_each_glyph(
    table: &[u8],
    at: usize,
    glyphs: usize,
) -> Result<Vec<Option<u8>>, Fault> {
    let mut selected = vec![None; glyphs];
    match table.get(at) {
        Some(0) => {
            let dicts = table.get(at + 1..).and_then(|dicts| dicts.get(..glyphs));
            for (slot, dict) in selected.iter_mut().zip(dicts.ok_or(Fault::Missing)?) {
                *slot = Some(*dict);
            }
        }
        Some(3) => {
            let ranges = u16_at(table, at + 1).ok_or(Fault::Missing)?;
            if ranges == u16::MAX {
                return Ok(selected);
            }
            for range in (0..usize::from(ranges)).map(|range| at + 3 + 3 * range) {
                let (Some(first), Some(dict), Some(next)) = (
                    u16_at(table, range),
                    table.get(range + 2),
                    u16_at(table, range + 3),
                ) else {
                    break;
                };
                if next < first {
                    return Err(Fault::Refused(
                        "the font dictionary ranges of the font are not sorted by glyph",
                    ));
                }
                let end = usize::from(next).min(glyphs);
                selected[usize::from(first).min(end)..end].fill(Some(*dict));
            }
        }
        _ => return Err(Fault::Missing),
    }
    Ok(selected)
}

/// Adobe Technical Note 5176, Appendix B, standard encoding.
const fn standard_string(code: u8) -> u8 {
    match code {
        32..=126 => code - 31,
        161..=175 => code - 65,
        177..=180 => code - 66,
        182..=189 => code - 67,
        191 => 123,
        193..=200 => code - 69,
        202 | 203 => code - 70,
        205..=208 => code - 71,
        225 => 138,
        227 => 139,
        232..=235 => code - 92,
        241 => 144,
        245 => 145,
        248..=251 => code - 102,
        _ => 0,
    }
}

fn glyphs_of_standard_strings(table: &[u8], at: usize, glyphs: u32) -> [Option<u32>; 150] {
    let mut found = [None; 150];
    found[0] = Some(0);
    let mut name = |first: u16, count: u32, glyph: u32| {
        for (string, glyph) in (u32::from(first)..150).zip(glyph..glyph + count) {
            if let Ok(string) = usize::try_from(string) {
                found[string].get_or_insert(glyph);
            }
        }
    };
    let left_bytes = match table.get(at) {
        Some(1) => 1,
        Some(2) => 2,
        _ => 0,
    };
    let mut at = at + 1;
    let mut glyph = 1;
    while glyph < glyphs {
        let left = match left_bytes {
            0 => Some(0),
            1 => table.get(at + 2).copied().map(u32::from),
            _ => u16_at(table, at + 2).map(u32::from),
        };
        let (Some(first), Some(left)) = (u16_at(table, at), left) else {
            break;
        };
        name(first, left + 1, glyph);
        glyph += left + 1;
        at += 2 + left_bytes;
    }
    found
}

enum Local<'a> {
    Shared(Option<Index<'a>>),
    PerDict {
        selected: Vec<Option<u8>>,
        dicts: Vec<Option<Index<'a>>>,
    },
}

#[derive(Clone, Copy)]
enum Charset {
    IsoAdobe,
    Expert,
    At(usize),
}

struct Table<'a> {
    data: &'a [u8],
    version: Version,
    glyphs: Index<'a>,
    global: Index<'a>,
    local: Local<'a>,
    charset: Charset,
    named: OnceCell<[Option<u32>; 150]>,
    variations: Option<&'a [u8]>,
}

impl<'a> Table<'a> {
    fn read(data: &'a [u8], version: Version) -> Result<Self, Fault> {
        match version {
            Version::One => Self::read_one(data),
            Version::Two => Self::read_two(data),
        }
    }

    fn read_one(data: &'a [u8]) -> Result<Self, Fault> {
        let version = Version::One;
        let index = |at: usize| Index::read_with_end(data, at, version).ok_or(Fault::Missing);
        let (Some(1), Some(size)) = (data.first(), data.get(2)) else {
            return Err(Fault::Missing);
        };
        let (_, at) = index(usize::from(*size).max(4))?;
        let (tops, at) = index(at)?;
        let (_, at) = index(at)?;
        let (global, _) = index(at)?;
        let dict = Dict::read(tops.get(0).ok_or(Fault::Missing)?)?;
        let offset = |operator: u16| dict.offset(operator, Pick::Last);
        let required = |operator: u16| offset(operator)?.ok_or(Fault::Missing);
        let (glyphs, _) = index(required(dict_operator::CHAR_STRINGS)?)?;
        let is_cid = dict.operands(dict_operator::ROS, Pick::Last).is_some();
        let local = if is_cid {
            let (dicts, _) = index(required(dict_operator::FONT_DICTS)?)?;
            let select = required(dict_operator::FONT_DICT_SELECT)?;
            let count = usize::try_from(glyphs.count).map_err(|_| Fault::Missing)?;
            Local::PerDict {
                selected: font_dict_of_each_glyph(data, select, count)?,
                dicts: (0..dicts.count.min(256))
                    .map(|at| {
                        let dict = dicts.get(at).ok_or(Fault::Missing)?;
                        let range = Dict::read(dict)?.private_range(Pick::First)?;
                        local_subroutines(data, range.ok_or(Fault::Missing)?, version)
                    })
                    .map(|found| match found {
                        Err(Fault::Missing) => Ok(None),
                        found => found,
                    })
                    .collect::<Result<_, _>>()?,
            }
        } else {
            Local::Shared(match dict.private_range(Pick::Last)? {
                Some(range) => local_subroutines(data, range, version)?,
                None => None,
            })
        };
        Ok(Self {
            data,
            version,
            glyphs,
            global,
            local,
            charset: match offset(dict_operator::CHARSET)? {
                None | Some(0) => Charset::IsoAdobe,
                Some(1 | 2) => Charset::Expert,
                Some(at) => Charset::At(at),
            },
            named: OnceCell::new(),
            variations: None,
        })
    }

    fn read_two(data: &'a [u8]) -> Result<Self, Fault> {
        let version = Version::Two;
        let index = |at: usize| Index::read_with_end(data, at, version).ok_or(Fault::Missing);
        let DictsTwo {
            top: dict,
            top_end,
            local,
        } = read_dicts_two(data)?;
        let glyphs = dict.offset(dict_operator::CHAR_STRINGS, Pick::Last)?;
        let variations = match dict.offset(dict_operator::VARIATION_STORE, Pick::Last)? {
            Some(at) => Some(data.get(at + 2..).ok_or(Fault::Missing)?),
            None => None,
        };
        Ok(Self {
            data,
            version,
            glyphs: index(glyphs.ok_or(Fault::Missing)?)?.0,
            global: index(top_end)?.0,
            local: Local::Shared(local),
            charset: Charset::Expert,
            named: OnceCell::new(),
            variations,
        })
    }

    fn local(&self, glyph: u32) -> Option<Index<'a>> {
        match &self.local {
            Local::Shared(index) => *index,
            Local::PerDict { selected, dicts } => {
                let dict = (*selected.get(usize::try_from(glyph).ok()?)?)?;
                *dicts.get(usize::from(dict))?
            }
        }
    }

    fn region_count(&self, set: u16) -> Option<usize> {
        let store = self.variations?;
        if set >= u16_at(store, 6)? {
            return None;
        }
        let at = usize::try_from(u32_at(store, 8 + 4 * usize::from(set))?).ok()?;
        let count = usize::from(u16_at(store, at.checked_add(4)?)?);
        store.get(at + 6..)?.get(..2 * count)?;
        (count <= MAX_REGIONS).then_some(count)
    }

    fn standard_glyph(&self, code: f32) -> Option<u32> {
        let code = u8::try_from(integer(code)?).ok()?;
        let string = standard_string(code);
        match self.charset {
            Charset::IsoAdobe => (code <= 228).then_some(u32::from(string)),
            Charset::Expert => None,
            Charset::At(at) => {
                let named = || glyphs_of_standard_strings(self.data, at, self.glyphs.count);
                self.named.get_or_init(named)[usize::from(string)]
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    #[cfg_attr(
        target_os = "android",
        allow(
            clippy::missing_const_for_thread_local,
            reason = "clippy misreads the emulated-TLS expansion on Android"
        )
    )]
    pub(crate) static GLYPHS_COUNTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

enum Stop {
    GlyphIsInvalid,
    Refused(&'static str),
}

const VARIES_WITH_AXES: f32 = f32::NAN;

const VARYING_CALL: Stop =
    Stop::Refused("a glyph's outline calls a subroutine whose number varies with the font's axes");

#[expect(
    clippy::struct_excessive_bools,
    reason = "each is an event the charstring format tells apart"
)]
struct Counter<'t, 'a> {
    table: &'t Table<'a>,
    stack: [f32; Version::Two.stack_limit()],
    length: usize,
    steps: u32,
    local: Option<Index<'a>>,
    stems: usize,
    regions: usize,
    has_width: bool,
    has_move: bool,
    has_end: bool,
    has_accent: bool,
    has_regions: bool,
    has_blend: bool,
}

impl<'t, 'a> Counter<'t, 'a> {
    fn new(table: &'t Table<'a>) -> Self {
        Self {
            table,
            stack: [0.0; Version::Two.stack_limit()],
            length: 0,
            steps: 0,
            local: None,
            stems: 0,
            regions: 0,
            has_width: false,
            has_move: false,
            has_end: false,
            has_accent: false,
            has_regions: false,
            has_blend: false,
        }
    }

    fn steps(&mut self, glyph: u32) -> Result<u32, &'static str> {
        #[cfg(test)]
        GLYPHS_COUNTED.set(GLYPHS_COUNTED.get() + 1);
        self.length = 0;
        self.steps = 0;
        self.local = self.table.local(glyph);
        self.stems = 0;
        self.has_width = false;
        self.has_move = false;
        self.has_end = false;
        self.has_accent = false;
        self.has_regions = false;
        self.has_blend = false;
        self.regions = match self.table.version {
            Version::One => 0,
            Version::Two => match self.table.region_count(0) {
                Some(regions) => regions,
                None => return Ok(0),
            },
        };
        match self.table.glyphs.get(glyph).map(|code| self.run(code, 0)) {
            Some(Err(Stop::Refused(refused))) => Err(refused),
            Some(Ok(()) | Err(Stop::GlyphIsInvalid)) | None => Ok(self.steps),
        }
    }

    fn charge(&mut self, steps: u32) -> Result<(), Stop> {
        self.steps += steps;
        if self.steps > MAX_GLYPH_STEPS {
            return Err(Stop::Refused(
                "a glyph's outline expands to more than 65536 steps",
            ));
        }
        Ok(())
    }

    fn push(&mut self, value: f32) -> Result<(), Stop> {
        if self.length == self.table.version.stack_limit() {
            return Err(Stop::GlyphIsInvalid);
        }
        self.stack[self.length] = value;
        self.length += 1;
        Ok(())
    }

    fn pop(&mut self) -> Result<f32, Stop> {
        self.length = self.length.checked_sub(1).ok_or(Stop::GlyphIsInvalid)?;
        Ok(self.stack[self.length])
    }

    fn draw(&mut self, accepts: impl Fn(usize) -> bool) -> Result<(), Stop> {
        if !self.has_move || !accepts(self.length) {
            return Err(Stop::GlyphIsInvalid);
        }
        self.length = 0;
        Ok(())
    }

    fn move_to(&mut self, operands: usize) -> Result<(), Stop> {
        if self.table.version == Version::One && self.length == operands + 1 {
            self.has_width = true;
        } else if self.length != operands {
            return Err(Stop::GlyphIsInvalid);
        }
        self.has_move = true;
        self.length = 0;
        Ok(())
    }

    fn stem_hints(&mut self) {
        self.has_width |= self.length % 2 == 1;
        self.stems += self.length / 2;
        self.length = 0;
    }

    fn call(&mut self, subroutines: Option<Index<'a>>, depth: u8) -> Result<(), Stop> {
        if self.length == 0 || depth == MAX_CALL_DEPTH {
            return Err(Stop::GlyphIsInvalid);
        }
        let subroutines = subroutines.ok_or(Stop::GlyphIsInvalid)?;
        let number = self.pop()?;
        if number.is_nan() {
            return Err(VARYING_CALL);
        }
        let code = subroutines.subroutine(number).ok_or(Stop::GlyphIsInvalid)?;
        self.run(code, depth + 1)
    }

    fn end_char(&mut self, depth: u8) -> Result<(), Stop> {
        if self.length == 4 || (self.length == 5 && !self.has_width) {
            self.charge(1 + self.table.glyphs.count / CHARSET_ENTRIES_READ_PER_STEP)?;
            let accent = self.pop()?;
            let base = self.pop()?;
            let accent = self
                .table
                .standard_glyph(accent)
                .ok_or(Stop::GlyphIsInvalid)?;
            let base = self
                .table
                .standard_glyph(base)
                .ok_or(Stop::GlyphIsInvalid)?;
            self.length -= 2;
            if !self.has_width && self.length > 0 {
                self.has_width = true;
                self.length -= 1;
            }
            self.has_accent = true;
            if depth == MAX_CALL_DEPTH {
                return Err(Stop::GlyphIsInvalid);
            }
            for glyph in [base, accent] {
                let code = self.table.glyphs.get(glyph).ok_or(Stop::GlyphIsInvalid)?;
                self.run(code, depth + 1)?;
            }
        } else if self.length == 1 && !self.has_width {
            self.has_width = true;
            self.length = 0;
        }
        Ok(())
    }

    fn blend(&mut self) -> Result<(), Stop> {
        self.has_blend = true;
        if self.length == 0 {
            // `ttf-parser` reads the count from an empty stack and panics.
            return Err(Stop::Refused("a glyph's outline blends without operands"));
        }
        let count = self.pop()?;
        if count.is_nan() {
            return Err(VARYING_CALL);
        }
        let count = integer(count)
            .and_then(|count| u16::try_from(count).ok())
            .ok_or(Stop::GlyphIsInvalid)?;
        let count = usize::from(count);
        let start = self
            .length
            .checked_sub(count * (self.regions + 1))
            .ok_or(Stop::GlyphIsInvalid)?;
        if self.regions > 0 {
            self.stack[start..start + count].fill(VARIES_WITH_AXES);
        }
        self.length = start + count;
        Ok(())
    }

    fn run(&mut self, code: &[u8], depth: u8) -> Result<(), Stop> {
        let one = self.table.version == Version::One;
        let mut at = 0;
        while let Some(&operator) = code.get(at) {
            at += 1;
            self.charge(1)?;
            match operator {
                32..=246 => self.push(f32::from(operator) - 139.0)?,
                247..=254 => {
                    let low = *code.get(at).ok_or(Stop::GlyphIsInvalid)?;
                    at += 1;
                    #[allow(clippy::cast_precision_loss)]
                    self.push(two_byte_number(operator, low) as f32)?;
                }
                28 => {
                    let value = u16_at(code, at).ok_or(Stop::GlyphIsInvalid)?;
                    at += 2;
                    self.push(f32::from(value.cast_signed()))?;
                }
                255 => {
                    let value = u32_at(code, at).ok_or(Stop::GlyphIsInvalid)?;
                    at += 4;
                    #[allow(clippy::cast_precision_loss)]
                    self.push(value.cast_signed() as f32 / 65_536.0)?;
                }
                1 | 3 | 18 | 23 => self.stem_hints(),
                19 | 20 => {
                    self.stem_hints();
                    at = at.saturating_add(self.stems.div_ceil(8));
                }
                4 | 22 => self.move_to(1)?,
                21 => self.move_to(2)?,
                5 => self.draw(|count| count % 2 == 0)?,
                6 | 7 => self.draw(|count| count > 0)?,
                8 => self.draw(|count| count % 6 == 0)?,
                24 => self.draw(|count| count >= 8 && count % 6 == 2)?,
                25 => self.draw(|count| count >= 8 && count % 2 == 0)?,
                26 | 27 => self.draw(|count| count % 4 <= 1)?,
                30 | 31 => self.draw(|count| count >= 4 && count % 4 <= 1)?,
                12 => {
                    let flex = *code.get(at).ok_or(Stop::GlyphIsInvalid)?;
                    at += 1;
                    let operands = match flex {
                        34 => 7,
                        35 => 13,
                        36 => 9,
                        37 => 11,
                        _ => return Err(Stop::GlyphIsInvalid),
                    };
                    self.draw(|count| count == operands)?;
                }
                10 | 29 => {
                    let subroutines = if operator == 10 {
                        self.local
                    } else {
                        Some(self.table.global)
                    };
                    self.call(subroutines, depth)?;
                    if self.has_end && !self.has_accent {
                        return if at < code.len() {
                            Err(Stop::GlyphIsInvalid)
                        } else {
                            Ok(())
                        };
                    }
                }
                11 if one => return Ok(()),
                14 if one => {
                    self.end_char(depth)?;
                    self.has_end = true;
                    return if at < code.len() {
                        Err(Stop::GlyphIsInvalid)
                    } else {
                        Ok(())
                    };
                }
                15 if !one => {
                    if self.has_blend || self.has_regions || self.length != 1 {
                        return Err(Stop::GlyphIsInvalid);
                    }
                    let set = integer(self.pop()?).and_then(|set| u16::try_from(set).ok());
                    self.regions = set
                        .and_then(|set| self.table.region_count(set))
                        .ok_or(Stop::GlyphIsInvalid)?;
                    self.has_regions = true;
                }
                16 if !one => self.blend()?,
                0 | 2 | 9 | 11 | 13..=17 => return Err(Stop::GlyphIsInvalid),
            }
        }
        Ok(())
    }
}

pub(crate) fn check(table: &[u8], version: Version, budget: &mut u64) -> Result<(), String> {
    let limit = MAX_TABLE_STEPS.min(*budget);
    let steps = passed::steps(table, version, || count(table, version, limit))?;
    *budget = budget.checked_sub(steps).ok_or_else(|| too_many(limit))?;
    Ok(())
}

fn too_many(limit: u64) -> String {
    format!("the outlines of the font expand to more than {limit} steps")
}

fn count(table: &[u8], version: Version, limit: u64) -> Result<u64, String> {
    let table = Table::read(table, version).map_err(|fault| match fault {
        Fault::Missing => "the outline table of the font cannot be read",
        Fault::Refused(refused) => refused,
    })?;
    let mut counter = Counter::new(&table);
    let mut total = 0;
    for glyph in 0..table.glyphs.count.min(1 << 16) {
        total += u64::from(counter.steps(glyph)?);
        if total > limit {
            return Err(too_many(limit));
        }
    }
    Ok(total)
}

#[cfg(not(target_family = "wasm"))]
mod passed {
    use std::collections::VecDeque;
    use std::sync::{Mutex, PoisonError};

    use sha2::{Digest, Sha256};

    use super::Version;

    const MIN_BYTES: usize = 1 << 20;
    const MAX_TABLES: usize = 256;

    struct Passed {
        digest: [u8; 32],
        version: Version,
        steps: u64,
    }

    static PASSED: Mutex<VecDeque<Passed>> = Mutex::new(VecDeque::new());

    pub(super) fn steps(
        table: &[u8],
        version: Version,
        count: impl FnOnce() -> Result<u64, String>,
    ) -> Result<u64, String> {
        if table.len() < MIN_BYTES {
            return count();
        }
        let digest: [u8; 32] = Sha256::digest(table).into();
        let lock = || PASSED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(passed) = lock()
            .iter()
            .find(|passed| passed.digest == digest && passed.version == version)
        {
            return Ok(passed.steps);
        }
        let steps = count()?;
        let mut passed = lock();
        if passed.len() == MAX_TABLES {
            passed.pop_front();
        }
        passed.push_back(Passed {
            digest,
            version,
            steps,
        });
        Ok(steps)
    }
}

#[cfg(target_family = "wasm")]
mod passed {
    pub(super) fn steps(
        _: &[u8],
        _: super::Version,
        count: impl FnOnce() -> Result<u64, String>,
    ) -> Result<u64, String> {
        count()
    }
}

/// `ttf-parser` reads the DICTs of a CFF2 table each time it opens the face.
pub(crate) fn check_dicts(table: &[u8]) -> Result<(), String> {
    match read_dicts_two(table) {
        Err(Fault::Refused(refused)) => Err(refused.into()),
        Err(Fault::Missing) | Ok(_) => Ok(()),
    }
}

#[cfg(test)]
pub(crate) fn glyph_steps(table: &[u8], version: Version, glyph: u16) -> Option<u32> {
    let table = Table::read(table, version).ok()?;
    Counter::new(&table).steps(glyph.into()).ok()
}
