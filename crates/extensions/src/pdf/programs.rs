//! Counts what skrifa 0.49.0 goes through to outline one glyph of an embedded font program.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;

use hayro_font::{FontData, GlyphId};
use hayro_svg::hayro_syntax::object::{Array, Dict, Stream};
use skrifa::Tag;
use skrifa::font::Kind;
use skrifa::raw::TableProvider as _;
use skrifa::raw::model::Error;
use skrifa::raw::ps::cff::CffFontRef;
use skrifa::raw::ps::cff::index::Index;
use skrifa::raw::ps::charstring::{CharstringContext, CharstringKind, NullSink, evaluate};
use skrifa::raw::ps::type1::Type1Font;
use skrifa::raw::tables::glyf::{Glyf, Glyph};
use skrifa::raw::tables::loca::Loca;
use skrifa::raw::types::Fixed;

use super::scan::is_named;
use super::type1::{self, Charstrings};

const CHARSTRING_BYTES_A_STEP: u64 = 4;

const SEARCHED_BYTES_A_STEP: u64 = 256;

const STEPS_OF_AN_UNCOUNTED_GLYPH: u64 = 1 << 15;

/// read-fonts 0.46.0 stops a charstring after 1,000,000 operations (`MAX_OPERATIONS`).
const STEPS_OF_AN_UNREAD_CHARSTRING: u64 = 1_000_000 / CHARSTRING_BYTES_A_STEP;

const NEVER: u64 = u64::MAX;

const MAX_COMPOSITE_DEPTH: usize = 64;

/// skrifa 0.49.0 draws no composite glyph with more components (`MAX_COMPOSITE_EDGES`).
const MAX_COMPONENTS_OF_A_CYCLE: u64 = 2048;

/// The stream of the program hayro-font 0.5.0 loads for a font.
pub(super) fn program_stream<'a>(dict: &Dict<'a>) -> Option<Stream<'a>> {
    const KEYS: [&[u8]; 3] = [b"FontFile2", b"FontFile3", b"FontFile"];
    let descendant = dict
        .get::<Array<'_>>(b"DescendantFonts")
        .filter(|_| is_named(dict, b"Subtype", b"Type0"))
        .and_then(|fonts| fonts.iter::<Dict<'_>>().next());
    let is_type1 = is_named(dict, b"Subtype", b"Type1") || is_named(dict, b"Subtype", b"MMType1");
    let keys = if is_type1 { &KEYS[1..] } else { &KEYS[..] };
    let descriptor = descendant
        .as_ref()
        .unwrap_or(dict)
        .get::<Dict<'_>>(b"FontDescriptor")?;
    keys.iter()
        .find_map(|key| descriptor.get::<Stream<'_>>(*key))
}

#[derive(Clone, Copy, Default)]
pub(super) struct Steps {
    pub(super) counting: u64,
    pub(super) drawn: u64,
}

impl Steps {
    const fn counted_as_drawn(drawn: u64) -> Self {
        Self {
            counting: drawn,
            drawn,
        }
    }
}

pub(super) struct Program {
    font: skrifa::Font,
    charstrings: Charstrings,
    composed: RefCell<HashMap<u32, u64>>,
}

impl Program {
    pub(super) fn of(stream: &Stream<'_>) -> Option<Self> {
        Self::new(stream.decoded_data().ok()?.into_owned())
    }

    fn new(data: Vec<u8>) -> Option<Self> {
        let load = |data: FontData| skrifa::Font::new(data, 0);
        let data = Arc::new(data);
        let mut font = load(Arc::<Vec<u8>>::clone(&data))?;
        if matches!(font.kind(), Kind::Sfnt(..)) && font.num_glyphs() == 0 {
            let table = font
                .tables()
                .data_for_tag(Tag::new(b"CFF "))
                .and_then(|table| load(Arc::new(table.as_bytes().to_vec())));
            font = table.unwrap_or(font);
        }
        let charstrings = match font.kind() {
            Kind::Type1(_) => type1::charstrings(&data),
            _ => Charstrings::default(),
        };
        Some(Self {
            font,
            charstrings,
            composed: RefCell::default(),
        })
    }

    pub(super) fn steps(&self, glyph: GlyphId, most: u64) -> Steps {
        let glyph = skrifa::GlyphId::new(glyph.to_u32());
        if let Kind::Type1(font) = self.font.kind() {
            return self.type1_steps(font, glyph, most);
        }
        Steps::counted_as_drawn(self.table_steps(glyph, most))
    }

    fn table_steps(&self, glyph: skrifa::GlyphId, most: u64) -> u64 {
        let tables = match self.font.kind() {
            Kind::Type1(_) => return STEPS_OF_AN_UNCOUNTED_GLYPH,
            Kind::Cff(cff, _) => return cff_steps(&cff, glyph),
            Kind::Sfnt(tables, _) => tables,
        };
        // Tables PDF 32000-1:2008, 9.9 does not have, whose components are not counted here.
        let has = |tag| tables.data_for_tag(Tag::new(tag)).is_some();
        if has(b"VARC") || has(b"GLYF") {
            return NEVER;
        }
        if let (Ok(loca), Ok(glyf)) = (tables.loca(None), tables.glyf()) {
            let mut composed = self.composed.borrow_mut();
            let mut walk = Components {
                loca,
                glyf,
                runs_instructions: self.font.is_hint_reliant(),
                composed: &mut composed,
                open: Vec::new(),
                visited: 0,
                most,
                is_cyclic: false,
            };
            let steps = walk.steps(glyph);
            return if walk.is_cyclic {
                walk.steps_of_the_cycle()
            } else {
                steps
            };
        }
        self.font
            .outline_glyphs()
            .cff_font()
            .map_or(0, |cff| cff_steps(cff, glyph))
    }

    fn type1_steps(&self, font: &Type1Font, glyph: skrifa::GlyphId, most: u64) -> Steps {
        let mut steps = Steps {
            counting: self.charstrings.bytes_searched() / SEARCHED_BYTES_A_STEP,
            drawn: STEPS_OF_AN_UNCOUNTED_GLYPH,
        };
        let Some(name) = font.glyph_name(glyph) else {
            return steps;
        };
        if name == ".notdef" && self.charstrings.lacks_notdef() {
            steps.drawn = 0;
            return steps;
        }
        let mut longest = None;
        let _ = self.charstrings.visit_what_reads_as(name, |charstring| {
            let drawn = charstring.map_or(STEPS_OF_AN_UNREAD_CHARSTRING, |charstring| {
                charstring_steps(font, charstring)
            });
            longest = longest.max(Some(drawn));
            steps.counting = steps.counting.saturating_add(1 + drawn);
            if steps.counting > most {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        steps.drawn = longest.unwrap_or(STEPS_OF_AN_UNREAD_CHARSTRING);
        steps
    }
}

struct Components<'p> {
    loca: Loca<'p>,
    glyf: Glyf<'p>,
    runs_instructions: bool,
    composed: &'p mut HashMap<u32, u64>,
    open: Vec<skrifa::GlyphId>,
    visited: u64,
    most: u64,
    is_cyclic: bool,
}

impl Components<'_> {
    const fn steps_of_the_cycle(&self) -> u64 {
        self.visited.saturating_mul(MAX_COMPONENTS_OF_A_CYCLE)
    }

    const fn is_over(&self) -> bool {
        self.visited > self.most || self.is_cyclic && self.steps_of_the_cycle() > self.most
    }

    fn steps(&mut self, id: skrifa::GlyphId) -> u64 {
        if let Some(known) = self.composed.get(&id.to_u32()) {
            return *known;
        }
        if self.open.contains(&id) {
            self.is_cyclic = true;
            return 0;
        }
        if self.open.len() > MAX_COMPOSITE_DEPTH {
            return NEVER;
        }
        let Some(glyph) = self
            .loca
            .get(id, &self.glyf)
            .and_then(|found| found.glyph().cloned())
        else {
            return 0;
        };
        let (mut steps, instructions) = match &glyph {
            Glyph::Simple(simple) => (simple.num_points() as u64, simple.instructions()),
            Glyph::Composite(composite) => {
                self.open.push(id);
                let mut steps = 0_u64;
                for (component, _) in composite.component_glyphs_and_flags() {
                    self.visited += 1;
                    if self.is_over() {
                        return NEVER;
                    }
                    steps = steps
                        .saturating_add(1)
                        .saturating_add(self.steps(component));
                }
                self.open.pop();
                (steps, composite.instructions().unwrap_or_default())
            }
        };
        if self.runs_instructions && !instructions.is_empty() {
            steps = steps.saturating_add(STEPS_OF_AN_UNCOUNTED_GLYPH);
        }
        if !self.is_cyclic {
            self.composed.insert(id.to_u32(), steps);
        }
        steps
    }
}

fn cff_steps(cff: &CffFontRef<'_>, glyph: skrifa::GlyphId) -> u64 {
    if cff.version() != 1 {
        return STEPS_OF_AN_UNCOUNTED_GLYPH;
    }
    let subfont = cff
        .subfont_index(glyph)
        .and_then(|index| cff.subfont(index, &[]).ok());
    let charstring = cff.charstrings().get(glyph.to_u32() as usize);
    let (Some(subfont), Some(charstring)) = (subfont, charstring) else {
        return 0;
    };
    let subrs = match subfont.subrs_offset() as usize {
        0 => Some(Index::Empty),
        at => cff
            .data()
            .get(at..)
            .and_then(|data| Index::new(data, false).ok()),
    };
    subrs.map_or(0, |subrs| {
        let context = (cff.data(), cff.charstrings(), cff.global_subrs(), &subrs);
        charstring_steps(&context, charstring)
    })
}

fn charstring_steps(context: &impl CharstringContext, charstring: &[u8]) -> u64 {
    let counted = Counted {
        context,
        bytes: Cell::new(charstring.len() as u64),
    };
    // skrifa 0.49.0 draws what comes before an error.
    let _ = evaluate(&counted, None, charstring, &mut NullSink);
    counted.bytes.get() / CHARSTRING_BYTES_A_STEP
}

struct Counted<'c, C> {
    context: &'c C,
    bytes: Cell<u64>,
}

impl<C> Counted<'_, C> {
    fn count<'d>(&self, charstring: &'d [u8]) -> &'d [u8] {
        self.bytes.set(self.bytes.get() + charstring.len() as u64);
        charstring
    }
}

impl<C: CharstringContext> CharstringContext for Counted<'_, C> {
    fn kind(&self) -> CharstringKind {
        self.context.kind()
    }

    fn seac_components(&self, base_code: i32, accent_code: i32) -> Result<[&[u8]; 2], Error> {
        let components = self.context.seac_components(base_code, accent_code)?;
        Ok(components.map(|component| self.count(component)))
    }

    fn global_subr(&self, index: i32) -> Result<&[u8], Error> {
        self.context.global_subr(index).map(|subr| self.count(subr))
    }

    fn subr(&self, index: i32) -> Result<&[u8], Error> {
        self.context.subr(index).map(|subr| self.count(subr))
    }

    fn weight_vector(&self) -> &[Fixed] {
        self.context.weight_vector()
    }

    fn build_char_len(&self) -> usize {
        self.context.build_char_len()
    }
}

#[cfg(test)]
mod tests {
    use super::{GlyphId, NEVER, Program};
    use crate::tests::hostile::{glyf_cycle, sfnt_font};

    #[test]
    fn a_cycle_of_composite_glyphs_is_left_once_it_costs_too_much() {
        const FAR_MORE_THAN_CAN_BE_VISITED: u64 = 1 << 34;
        let font = sfnt_font(&glyf_cycle(400, 6), "A");
        let program = Program::new(font).expect("a font");
        let steps = program.steps(GlyphId::new(1), FAR_MORE_THAN_CAN_BE_VISITED);
        assert!(steps.drawn > FAR_MORE_THAN_CAN_BE_VISITED && steps.drawn < NEVER);
    }
}
