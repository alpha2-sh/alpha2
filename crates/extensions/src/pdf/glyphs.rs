//! Prices the glyph outlines a page shows before hayro-svg 0.9.0, which computes the outline of a
//! glyph again each time the glyph is shown.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use hayro_font::{Font, FontCache, FontGlyph, FontQuery, GlyphId, OutlineGlyph};
use hayro_svg::hayro_interpret::InterpreterSettings;
use hayro_svg::hayro_syntax::object::{Dict, ObjectIdentifier, Stream};
use kurbo::PathEl;

use super::content::{Cost, NOTHING, Text, TextMode};
use super::programs::{Program, Steps, program_stream};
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
    program: Option<Rc<Program>>,
}

pub(super) struct Outlines<'a> {
    cache: FontCache<'a>,
    settings: InterpreterSettings,
    dicts: Vec<Dict<'a>>,
    loaded: HashMap<usize, Option<Rc<Loaded<'a>>>>,
    programs: HashMap<ObjectIdentifier, Option<Rc<Program>>>,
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
            programs: HashMap::new(),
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
        let mut bytes = None;
        for font in fonts {
            self.count_code()?;
            let Some(loaded) = self.load(font) else {
                continue;
            };
            let used = if loaded.is_simple {
                let bytes = bytes.get_or_insert_with(|| text.bytes());
                self.bytes_shown(font, &loaded, bytes)?
            } else {
                self.codes_shown(font, &loaded, text)?
            };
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
        let dict = self.dicts[font].clone();
        let loaded = self
            .cache
            .font(
                &dict,
                &self.settings.font_resolver,
                &self.settings.cmap_resolver,
            )
            .map(|font| {
                Rc::new(Loaded {
                    font,
                    is_simple: !is_named(&dict, b"Subtype", b"Type0"),
                    program: program_stream(&dict).and_then(|stream| self.program(&stream)),
                })
            });
        self.loaded.insert(font, loaded.clone());
        loaded
    }

    fn program(&mut self, stream: &Stream<'_>) -> Option<Rc<Program>> {
        let load = || Program::of(stream).map(Rc::new);
        match stream.dict().obj_id() {
            Some(id) => self.programs.entry(id).or_insert_with(load).clone(),
            None => load(),
        }
    }

    fn bytes_shown(
        &mut self,
        font: usize,
        loaded: &Loaded<'a>,
        bytes: &[(u32, u64)],
    ) -> Result<Outline, ExtensionError> {
        let mut total = Outline::default();
        for (code, times) in bytes {
            let each = self.outline(font, loaded, *code)?;
            total = total.add(each.times(*times));
        }
        Ok(total)
    }

    fn codes_shown(
        &mut self,
        font: usize,
        loaded: &Loaded<'a>,
        text: &Text,
    ) -> Result<Outline, ExtensionError> {
        let mut total = Outline::default();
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

    fn count_code(&mut self) -> Result<(), ExtensionError> {
        self.codes += 1;
        if self.codes > MAX_CODES_READ {
            return Err(ExtensionError::Budget(format!(
                "the page's text has more than {MAX_CODES_READ} character codes, counted for each \
                 font it can be shown in"
            )));
        }
        Ok(())
    }

    fn outline(
        &mut self,
        font: usize,
        loaded: &Loaded<'a>,
        code: u32,
    ) -> Result<Outline, ExtensionError> {
        self.count_code()?;
        let id = loaded.font.map_code(code);
        if let Some(known) = self.known.get(&(font, id)) {
            return Ok(*known);
        }
        let measured = match loaded.font.glyph(id, code) {
            FontGlyph::Outline(glyph) => self.measure(&glyph, loaded.program.as_deref())?,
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
        let steps = program.map_or_else(Steps::default, |program| {
            program.steps(glyph.glyph_id(), left)
        });
        if steps.counting.max(steps.drawn) > left {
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
        self.steps += steps.counting + elements;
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
            steps: steps.drawn + elements,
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
