//! The arithmetic decoder of JBIG2 (ITU-T T.88 Annexes A and E), to follow a symbol dictionary to
//! the sizes it codes between its bitmaps.

#[derive(Clone, Copy, Default)]
pub(crate) struct State {
    pub(crate) row: u8,
    pub(crate) likely: u8,
}

pub(crate) struct Estimate {
    pub(crate) width: u16,
    pub(crate) after_likely: u8,
    pub(crate) after_unlikely: u8,
    pub(crate) switches: bool,
}

const fn row(width: u16, after_likely: u8, after_unlikely: u8, switches: bool) -> Estimate {
    Estimate {
        width,
        after_likely,
        after_unlikely,
        switches,
    }
}

/// ITU-T T.88 Table E.1.
pub(crate) const ESTIMATES: [Estimate; 47] = [
    row(0x5601, 1, 1, true),
    row(0x3401, 2, 6, false),
    row(0x1801, 3, 9, false),
    row(0x0ac1, 4, 12, false),
    row(0x0521, 5, 29, false),
    row(0x0221, 38, 33, false),
    row(0x5601, 7, 6, true),
    row(0x5401, 8, 14, false),
    row(0x4801, 9, 14, false),
    row(0x3801, 10, 14, false),
    row(0x3001, 11, 17, false),
    row(0x2401, 12, 18, false),
    row(0x1c01, 13, 20, false),
    row(0x1601, 29, 21, false),
    row(0x5601, 15, 14, true),
    row(0x5401, 16, 14, false),
    row(0x5101, 17, 15, false),
    row(0x4801, 18, 16, false),
    row(0x3801, 19, 17, false),
    row(0x3401, 20, 18, false),
    row(0x3001, 21, 19, false),
    row(0x2801, 22, 19, false),
    row(0x2401, 23, 20, false),
    row(0x2201, 24, 21, false),
    row(0x1c01, 25, 22, false),
    row(0x1801, 26, 23, false),
    row(0x1601, 27, 24, false),
    row(0x1401, 28, 25, false),
    row(0x1201, 29, 26, false),
    row(0x1101, 30, 27, false),
    row(0x0ac1, 31, 28, false),
    row(0x09c1, 32, 29, false),
    row(0x08a1, 33, 30, false),
    row(0x0521, 34, 31, false),
    row(0x0441, 35, 32, false),
    row(0x02a1, 36, 33, false),
    row(0x0221, 37, 34, false),
    row(0x0141, 38, 35, false),
    row(0x0111, 39, 36, false),
    row(0x0085, 40, 37, false),
    row(0x0049, 41, 38, false),
    row(0x0025, 42, 39, false),
    row(0x0015, 43, 40, false),
    row(0x0009, 44, 41, false),
    row(0x0005, 45, 42, false),
    row(0x0001, 45, 43, false),
    row(0x5601, 46, 46, false),
];

pub(super) struct Decoder<'d> {
    data: &'d [u8],
    at: usize,
    code: u32,
    interval: u32,
    bits: u32,
}

impl<'d> Decoder<'d> {
    /// ITU-T T.88 Figure E.20.
    pub(super) fn new(data: &'d [u8]) -> Self {
        let mut decoder = Self {
            data,
            at: 0,
            code: 0,
            interval: 0x8000,
            bits: 0,
        };
        decoder.code = decoder.byte(0) << 16;
        decoder.read_byte();
        decoder.code <<= 7;
        decoder.bits -= 7;
        decoder
    }

    /// hayro-jbig2 0.4.0 reads 0xff past the end.
    fn byte(&self, ahead: usize) -> u32 {
        u32::from(self.data.get(self.at + ahead).copied().unwrap_or(0xff))
    }

    /// ITU-T T.88 Figure E.19.
    fn read_byte(&mut self) {
        let next = self.byte(1);
        if self.byte(0) != 0xff {
            self.at += 1;
            self.code = self.code.wrapping_add(next << 8);
            self.bits = 8;
        } else if next > 0x8f {
            self.code = self.code.wrapping_add(0xff00);
            self.bits = 8;
        } else {
            self.at += 1;
            self.code = self.code.wrapping_add(next << 9);
            self.bits = 7;
        }
    }

    /// ITU-T T.88 Figures E.14 to E.18.
    pub(super) fn bit(&mut self, state: &mut State) -> u32 {
        let estimate = &ESTIMATES[usize::from(state.row)];
        let width = u32::from(estimate.width);
        self.interval -= width;
        let is_lower = self.code >> 16 < width;
        if !is_lower {
            self.code -= width << 16;
            if self.interval & 0x8000 != 0 {
                return u32::from(state.likely);
            }
        }
        let is_likely = (self.interval < width) == is_lower;
        if is_lower {
            self.interval = width;
        }
        let bit = if is_likely {
            state.row = estimate.after_likely;
            state.likely
        } else {
            let bit = 1 - state.likely;
            if estimate.switches {
                state.likely = bit;
            }
            state.row = estimate.after_unlikely;
            bit
        };
        while self.interval & 0x8000 == 0 {
            if self.bits == 0 {
                self.read_byte();
            }
            self.interval <<= 1;
            self.code <<= 1;
            self.bits -= 1;
        }
        u32::from(bit)
    }
}

/// The integer decoding procedure of ITU-T T.88 Annex A.2.
pub(super) struct Integers {
    states: Vec<State>,
}

impl Integers {
    pub(super) fn new() -> Self {
        Self {
            states: vec![State::default(); 512],
        }
    }

    /// `None` for the out-of-band value of ITU-T T.88 Annex A.
    pub(super) fn next(&mut self, decoder: &mut Decoder<'_>) -> Option<i32> {
        const RANGES: [(u32, u32); 6] = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];
        let mut before = 1;
        let is_negative = self.bit(decoder, &mut before) == 1;
        let mut range = 0;
        while range + 1 < RANGES.len() && self.bit(decoder, &mut before) == 1 {
            range += 1;
        }
        let (bits, offset) = RANGES[range];
        let mut value = 0_u32;
        for _ in 0..bits {
            value = value << 1 | self.bit(decoder, &mut before);
        }
        let value = value.wrapping_add(offset).cast_signed();
        match (is_negative, value) {
            (false, value) => Some(value),
            (true, 0) => None,
            (true, value) => Some(value.wrapping_neg()),
        }
    }

    fn bit(&mut self, decoder: &mut Decoder<'_>, before: &mut usize) -> u32 {
        let bit = decoder.bit(&mut self.states[*before]);
        let shifted = *before << 1 | bit as usize;
        *before = if *before < 256 {
            shifted
        } else {
            shifted & 511 | 256
        };
        bit
    }
}

/// The IAID decoding procedure of ITU-T T.88 Annex A.3.
pub(super) struct SymbolIds {
    bits: u32,
    states: Vec<State>,
}

impl SymbolIds {
    pub(super) fn new(symbols: usize) -> Self {
        let bits = symbols.saturating_sub(1).bit_width();
        Self {
            bits,
            states: vec![State::default(); 1 << bits],
        }
    }

    pub(super) fn next(&mut self, decoder: &mut Decoder<'_>) -> usize {
        let mut before = 1;
        for _ in 0..self.bits {
            before = before << 1 | decoder.bit(&mut self.states[before]) as usize;
        }
        before - (1 << self.bits)
    }
}
