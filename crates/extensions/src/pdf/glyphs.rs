//! Prices the glyph outlines a page shows before hayro-svg 0.9.0, which computes the outline of a
//! glyph again each time the glyph is shown.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hayro_font::{Font, FontCache, FontGlyph, FontQuery, GlyphId, OutlineGlyph};
use hayro_svg::hayro_interpret::InterpreterSettings;
use hayro_svg::hayro_syntax::object::Dict;
use kurbo::PathEl;

use super::content::{Cost, NOTHING, Text, TextMode};
use super::programs::Program;
use super::scan::is_named;
use crate::api::ExtensionError;

pub(super) const MAX_OUTLINE_STEPS: u64 = 1 << 26;

const MAX_CODES_READ: u64 = 1 << 25;

const MAX_DEFINED_BYTES: u64 = 64 * 1024 * 1024;

const DEFINED_ELEMENT_BYTES: u64 = 32;

const TRANSFORMED_NUMBER_BYTES: u64 = 12;

const BUNDLED: Outline = Outline {
    steps: 64,
    text: 1024,
};

#[derive(Clone, Copy, Default)]
struct Outline {
    steps: u64,
    text: u64,
}

impl Outline {
    const fn times(self, count: u64) -> Self {
        Self {
            steps: self.steps.saturating_mul(count),
            text: self.text.saturating_mul(count),
        }
    }

    const fn add(self, other: Self) -> Self {
        Self {
            steps: self.steps.saturating_add(other.steps),
            text: self.text.saturating_add(other.text),
        }
    }
}

struct Loaded<'a> {
    font: Font<'a>,
    is_simple: bool,
    program: Option<Program>,
}

pub(super) struct Outlines<'a> {
    cache: FontCache<'a>,
    settings: InterpreterSettings,
    dicts: Vec<Dict<'a>>,
    loaded: HashMap<usize, Option<Rc<Loaded<'a>>>>,
    known: HashMap<(usize, GlyphId), Outline>,
    defined: HashSet<u128>,
    defined_bytes: u64,
    steps: u64,
    codes: u64,
}

impl<'a> Outlines<'a> {
    pub(super) fn new() -> Self {
        Self {
            cache: FontCache::new(),
            settings: InterpreterSettings {
                font_resolver: Arc::new(|query| {
                    Some(match query {
                        FontQuery::Standard(font) => font.get_font_data(),
                        FontQuery::Fallback(query) => query.pick_standard_font().get_font_data(),
                    })
                }),
                ..InterpreterSettings::default()
            },
            dicts: Vec::new(),
            loaded: HashMap::new(),
            known: HashMap::new(),
            defined: HashSet::new(),
            defined_bytes: 0,
            steps: 0,
            codes: 0,
        }
    }

    pub(super) fn add(&mut self, font: Dict<'a>) -> usize {
        self.dicts.push(font);
        self.dicts.len() - 1
    }

    pub(super) const fn fonts(&self) -> Range<usize> {
        0..self.dicts.len()
    }

    pub(super) fn cost(
        &mut self,
        fonts: impl IntoIterator<Item = usize>,
        text: &Text,
        modes: &[TextMode],
    ) -> Result<Cost, ExtensionError> {
        let computed = modes.iter().map(|mode| mode.outlines_computed()).max();
        let written = modes.iter().map(|mode| mode.outlines_written()).max();
        let (Some(computed @ 1..), Some(written)) = (computed, written) else {
            return Ok(NOTHING);
        };
        let mut most = None::<Outline>;
        for font in fonts {
            let Some(loaded) = self.load(font) else {
                continue;
            };
            let used = self.shown(font, &loaded, text)?;
            let so_far = most.unwrap_or_default();
            most = Some(Outline {
                steps: so_far.steps.max(used.steps),
                text: so_far.text.max(used.text),
            });
        }
        let most = most.unwrap_or_else(|| BUNDLED.times(text.len()));
        Ok(Cost {
            outline_steps: most.steps.saturating_mul(computed),
            outline_text: most.text.saturating_mul(written),
            ..NOTHING
        })
    }

    fn load(&mut self, font: usize) -> Option<Rc<Loaded<'a>>> {
        if let Some(known) = self.loaded.get(&font) {
            return known.clone();
        }
        let dict = &self.dicts[font];
        let loaded = self
            .cache
            .font(
                dict,
                &self.settings.font_resolver,
                &self.settings.cmap_resolver,
            )
            .map(|font| {
                Rc::new(Loaded {
                    font,
                    is_simple: !is_named(dict, b"Subtype", b"Type0"),
                    program: Program::of(dict),
                })
            });
        self.loaded.insert(font, loaded.clone());
        loaded
    }

    fn shown(
        &mut self,
        font: usize,
        loaded: &Loaded<'a>,
        text: &Text,
    ) -> Result<Outline, ExtensionError> {
        let mut total = Outline::default();
        if loaded.is_simple {
            for (code, times) in text.bytes() {
                let each = self.outline(font, loaded, code)?;
                total = total.add(each.times(times));
            }
            return Ok(total);
        }
        for string in text.strings() {
            let mut at = 0;
            while at < string.len() {
                let (code, length) = loaded.font.read_code(string, at);
                at += length.max(1);
                total = total.add(self.outline(font, loaded, code)?);
            }
        }
        Ok(total)
    }

    fn outline(
        &mut self,
        font: usize,
        loaded: &Loaded<'a>,
        code: u32,
    ) -> Result<Outline, ExtensionError> {
        self.codes += 1;
        if self.codes > MAX_CODES_READ {
            return Err(ExtensionError::Budget(format!(
                "the page's text has more than {MAX_CODES_READ} character codes, counted for each \
                 font it can be shown in"
            )));
        }
        let id = loaded.font.map_code(code);
        if let Some(known) = self.known.get(&(font, id)) {
            return Ok(*known);
        }
        let measured = match loaded.font.glyph(id, code) {
            FontGlyph::Outline(glyph) => self.measure(&glyph, loaded.program.as_ref())?,
            FontGlyph::Type3(_) => Outline::default(),
        };
        self.known.insert((font, id), measured);
        Ok(measured)
    }

    fn measure(
        &mut self,
        glyph: &OutlineGlyph,
        program: Option<&Program>,
    ) -> Result<Outline, ExtensionError> {
        let left = MAX_OUTLINE_STEPS - self.steps;
        let mut steps = match program {
            Some(program) => program.steps(glyph.glyph_id(), left),
            None => 0,
        };
        if steps > left {
            return Err(too_many_steps());
        }
        let (mut elements, mut numbers) = (0, 0);
        for element in glyph.outline().elements() {
            elements += 1;
            numbers += match element {
                PathEl::MoveTo(_) | PathEl::LineTo(_) => 2,
                PathEl::QuadTo(..) => 4,
                PathEl::CurveTo(..) => 6,
                PathEl::ClosePath => 0,
            };
        }
        steps += elements;
        self.steps += steps;
        if self.steps > MAX_OUTLINE_STEPS {
            return Err(too_many_steps());
        }
        if self.defined.insert(glyph.identifier().cache_key()) {
            self.defined_bytes += elements * DEFINED_ELEMENT_BYTES;
            if self.defined_bytes > MAX_DEFINED_BYTES {
                return Err(ExtensionError::Budget(format!(
                    "the outlines of the page's glyphs take more than {MAX_DEFINED_BYTES} bytes"
                )));
            }
        }
        Ok(Outline {
            steps,
            text: elements + numbers * TRANSFORMED_NUMBER_BYTES,
        })
    }
}

pub(super) fn too_many_steps() -> ExtensionError {
    ExtensionError::Budget(format!(
        "the glyphs the page shows take more than {MAX_OUTLINE_STEPS} steps to outline, each \
         counted every time it is shown"
    ))
}
