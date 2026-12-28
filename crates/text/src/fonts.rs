use std::cell::OnceCell;
use std::sync::Arc;

use rustybuzz::ttf_parser;

use crate::font_check::{FileCheck, open_face};
use crate::shaping::is_default_ignorable;
use crate::types::{FontStyle, TextFont, TextRasterError};

#[derive(Clone, Debug)]
pub(crate) struct LoadedFont {
    pub(crate) source: TextFont,
    /// Folded [`font_family`], used to group faces.
    pub(crate) family: Option<String>,
    /// Folded names in every language, matched against requested families.
    pub(crate) aliases: Vec<String>,
    /// OS/2 usWidthClass in [1, 9]; 5, the normal width, without the table.
    pub(crate) width: u16,
    /// OS/2 usWeightClass in [1, 1000]; 400 without the table.
    pub(crate) weight: u16,
    /// The fvar `wght` axis (min, default, max), for a variable face.
    pub(crate) wght: Option<(f32, f32, f32)>,
    /// The fvar `ital` axis (min, default, max), for a variable face.
    pub(crate) ital: Option<(f32, f32, f32)>,
    /// OS/2 `fsSelection` italic bit, or a non-zero `post.italicAngle`.
    pub(crate) italic: bool,
    /// OS/2 `fsSelection` oblique bit.
    pub(crate) oblique: bool,
}

const WGHT: ttf_parser::Tag = ttf_parser::Tag::from_bytes(b"wght");
const ITAL: ttf_parser::Tag = ttf_parser::Tag::from_bytes(b"ital");

impl LoadedFont {
    /// Reads the face's family and weight; outlines are read lazily.
    pub(crate) fn parse(CheckedFont(source): CheckedFont) -> Result<Self, TextRasterError> {
        let face =
            open_face(&source.bytes, source.face_index).map_err(TextRasterError::InvalidFont)?;
        let weight = face.weight().to_number().clamp(1, 1000);
        let width = face.width().to_number();
        let axis = |tag| {
            face.variation_axes()
                .into_iter()
                .find(|axis| axis.tag == tag)
                .map(|axis| (axis.min_value, axis.def_value, axis.max_value))
        };
        let (wght, ital) = (axis(WGHT), axis(ITAL));
        let family = font_family(&source.bytes, source.face_index).map(|name| fold_family(&name));
        let mut aliases = font_family_names(&source.bytes, source.face_index)
            .iter()
            .map(|name| fold_family(name))
            .collect::<Vec<_>>();
        aliases.extend(family.clone());
        aliases.sort();
        aliases.dedup();
        Ok(Self {
            italic: face.is_italic(),
            oblique: face.is_oblique(),
            source,
            family,
            aliases,
            width,
            weight,
            wght,
            ital,
        })
    }

    pub(crate) fn distance_from_normal_width_then_narrower(&self) -> (u16, u16) {
        let normal = ttf_parser::Width::Normal.to_number();
        (self.width.abs_diff(normal), self.width)
    }

    pub(crate) fn ital_reaches_one(&self) -> bool {
        self.ital.is_some_and(|(_, _, max)| max >= 1.0)
    }

    /// Rank of the face for `style`, CSS Fonts 4 section 5.2: lower narrows first.
    pub(crate) fn style_rank(&self, style: FontStyle) -> u8 {
        let italic = self.italic || self.ital_reaches_one();
        let (first, second) = match style {
            FontStyle::Normal => (!self.italic && !self.oblique, self.oblique && !self.italic),
            FontStyle::Italic => (italic, self.oblique),
            FontStyle::Oblique => (self.oblique, italic),
        };
        u8::from(!first) + u8::from(!first && !second)
    }

    /// Weight range: the `wght` axis rounded inward, or the static weight twice.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub(crate) fn weights(&self) -> (u16, u16) {
        self.wght
            .map_or((self.weight, self.weight), |(min, _, max)| {
                let whole = |value: f32| value.clamp(1.0, 1000.0) as u16;
                (whole(min.ceil()), whole(max.floor()).max(whole(min.ceil())))
            })
    }
}

/// Face indices in CSS Fonts 4 (section 5.2) weight matching order for `desired`, ties in input
/// order. A range containing `desired` matches exactly; otherwise its nearest end counts.
pub(crate) fn weight_order(weights: &[(u16, u16)], desired: u16) -> Vec<usize> {
    let key = |&(min, max): &(u16, u16)| -> (u8, u16) {
        if (min..=max).contains(&desired) {
            return (0, 0);
        }
        let weight = if desired < min { min } else { max };
        let (above, distance) = (weight > desired, weight.abs_diff(desired));
        if (400..=500).contains(&desired) {
            match (above, weight <= 500) {
                (true, true) => (1, distance),
                (false, _) => (2, distance),
                (true, false) => (3, distance),
            }
        } else if (desired < 400) != above {
            (1, distance)
        } else {
            (2, distance)
        }
    };
    let mut order = (0..weights.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| key(&weights[index]));
    order
}

/// Checks that `bytes` hold an OpenType face at `face_index`, as
/// [`crate::TextRasterizer::add_font`] would, so a host can reject a file at import.
///
/// Fonts are untrusted input:
///
/// - A collection may hold 256 faces.
/// - A `glyf` glyph may expand to 1,024 simple glyphs and 131,072 points through its components.
/// - A CFF or CFF2 glyph may run 65,536 charstring operands and operators, subroutines included,
///   and the glyphs of one table 134,217,728.
/// - A color glyph's painting may visit 16,384 paints.
///
/// # Errors
/// Returns [`TextRasterError::InvalidFont`] with the parser's or the budget's reason.
pub fn check_font(bytes: &[u8], face_index: u32) -> Result<(), TextRasterError> {
    FileCheck::new(bytes)
        .and_then(|mut file| file.face(face_index))
        .map(drop)
        .map_err(TextRasterError::InvalidFont)
}

/// A face that passed [`check_font`], so registering it does not check it again.
#[derive(Clone, Debug)]
pub struct CheckedFont(TextFont);

impl CheckedFont {
    /// Checks one face.
    ///
    /// # Errors
    /// As [`check_font`].
    pub fn new(font: TextFont) -> Result<Self, TextRasterError> {
        check_font(&font.bytes, font.face_index)?;
        Ok(Self(font))
    }

    /// The same face under another family name.
    #[must_use]
    pub fn with_family(&self, family: String) -> Self {
        Self(TextFont {
            family,
            bytes: Arc::clone(&self.0.bytes),
            face_index: self.0.face_index,
        })
    }

    /// Whether both are one face of the same shared bytes.
    #[must_use]
    pub fn is_same_face(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0.bytes, &other.0.bytes) && self.0.face_index == other.0.face_index
    }

    /// The checked face.
    #[must_use]
    pub const fn font(&self) -> &TextFont {
        &self.0
    }
}

/// Checks every face of a font file, each table its faces share once, and names them all
/// `family`.
///
/// # Errors
/// The first refused face and [`check_font`]'s error for it.
pub fn check_font_file(
    family: &str,
    bytes: &Arc<[u8]>,
) -> Result<Vec<CheckedFont>, (u32, TextRasterError)> {
    let refused = |face, reason| (face, TextRasterError::InvalidFont(reason));
    let mut file = FileCheck::new(bytes).map_err(|reason| refused(0, reason))?;
    (0..face_count(bytes))
        .map(|face_index| {
            file.face(face_index)
                .map_err(|reason| refused(face_index, reason))?;
            Ok(CheckedFont(TextFont {
                family: family.to_owned(),
                bytes: Arc::clone(bytes),
                face_index,
            }))
        })
        .collect()
}

/// Number of faces in a font collection (`.ttc`, `.otc`), else 1.
#[must_use]
pub fn face_count(bytes: &[u8]) -> u32 {
    ttf_parser::fonts_in_collection(bytes).unwrap_or(1)
}

/// The face's typographic family (name ID 16), else family (name ID 1), preferring US English.
/// `None` for unparsable bytes or no family name.
#[must_use]
pub fn font_family(bytes: &[u8], face_index: u32) -> Option<String> {
    use rustybuzz::ttf_parser::{Language, name_id};
    let face = open_face(bytes, face_index).ok()?;
    let names = face.names();
    [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
        .into_iter()
        .find_map(|id| {
            let decoded = || {
                names
                    .into_iter()
                    .filter(move |name| name.name_id == id)
                    .filter_map(|name| {
                        let text = name.to_string()?;
                        (!text.trim().is_empty()).then_some((name.language(), text))
                    })
            };
            decoded()
                .find(|(language, _)| *language == Language::English_UnitedStates)
                .or_else(|| decoded().next())
                .map(|(_, text)| text)
        })
}

/// Every distinct name ID 16 and 1 family name in every language, in table order. A project may
/// name a family by any of them. Empty for unparsable bytes.
#[must_use]
pub fn font_family_names(bytes: &[u8], face_index: u32) -> Vec<String> {
    use rustybuzz::ttf_parser::name_id;
    let Ok(face) = open_face(bytes, face_index) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for name in face.names() {
        if name.name_id != name_id::TYPOGRAPHIC_FAMILY && name.name_id != name_id::FAMILY {
            continue;
        }
        if let Some(text) = name.to_string().map(|text| text.trim().to_owned())
            && !text.is_empty()
            && !names.contains(&text)
        {
            names.push(text);
        }
    }
    names
}

/// Normalizes a family name for comparison: NFC, then Unicode lowercase.
#[must_use]
pub fn fold_family(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.trim().nfc().collect::<String>().to_lowercase()
}

/// Faces parsed once per request; shaping tables load lazily.
pub(crate) struct Faces<'a> {
    pub(crate) fonts: &'a [LoadedFont],
    pub(crate) parsed: Vec<ttf_parser::Face<'a>>,
    pub(crate) shapers: Vec<OnceCell<rustybuzz::Face<'a>>>,
    /// Has a COLR, CBDT or sbix table.
    pub(crate) color: Vec<bool>,
    pub(crate) of: Vec<(usize, u16, bool)>,
}

impl<'a> Faces<'a> {
    /// Variable faces are set to `weight`, clamped to their axis.
    pub(crate) fn new(fonts: &'a [LoadedFont], weight: u16) -> Result<Self, TextRasterError> {
        let mut faces = Self {
            fonts,
            parsed: Vec::with_capacity(fonts.len()),
            shapers: Vec::with_capacity(fonts.len()),
            color: Vec::with_capacity(fonts.len()),
            of: Vec::with_capacity(fonts.len()),
        };
        for font in 0..fonts.len() {
            faces.push(font, weight, false)?;
        }
        Ok(faces)
    }

    pub(crate) fn push(
        &mut self,
        font: usize,
        weight: u16,
        italic: bool,
    ) -> Result<usize, TextRasterError> {
        let loaded = &self.fonts[font];
        let mut face = ttf_parser::Face::parse(&loaded.source.bytes, loaded.source.face_index)
            .ok()
            .filter(|face| face.units_per_em() > 0)
            .ok_or_else(|| TextRasterError::InvalidFont(loaded.source.family.clone()))?;
        if let Some((min, _, max)) = loaded.wght {
            face.set_variation(WGHT, f32::from(weight).clamp(min, max));
        }
        if italic && let Some((min, _, max)) = loaded.ital {
            face.set_variation(ITAL, 1.0_f32.clamp(min, max));
        }
        let tables = face.tables();
        self.color
            .push(tables.colr.is_some() || tables.cbdt.is_some() || tables.sbix.is_some());
        self.of
            .push((font, if loaded.wght.is_some() { weight } else { 0 }, italic));
        self.parsed.push(face);
        self.shapers.push(OnceCell::new());
        Ok(self.parsed.len() - 1)
    }

    pub(crate) fn instance(
        &mut self,
        font: usize,
        weight: u16,
        italic: bool,
    ) -> Result<usize, TextRasterError> {
        let loaded = &self.fonts[font];
        let italic = italic && loaded.ital_reaches_one();
        let weight = if loaded.wght.is_some() { weight } else { 0 };
        let (_, base_weight, _) = self.of[font];
        if weight == base_weight && !italic {
            return Ok(font);
        }
        if let Some(found) = self
            .of
            .iter()
            .position(|held| *held == (font, weight, italic))
        {
            return Ok(found);
        }
        self.push(font, weight.max(1), italic)
    }

    pub(crate) fn light(&self, face: usize) -> bool {
        self.fonts[self.of[face].0].weights().1 < 600
    }

    pub(crate) fn slanted(&self, face: usize) -> bool {
        let (font, _, italic) = self.of[face];
        italic || self.fonts[font].italic || self.fonts[font].oblique
    }

    pub(crate) fn shaper(&self, font: usize) -> &rustybuzz::Face<'a> {
        self.shapers[font].get_or_init(|| rustybuzz::Face::from_face(self.parsed[font].clone()))
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn units_per_em(&self, font: usize) -> f32 {
        f32::from(self.parsed[font].units_per_em())
    }

    pub(crate) fn has(&self, font: usize, character: char) -> bool {
        self.parsed[font]
            .glyph_index(character)
            .is_some_and(|glyph| glyph.0 != 0)
    }

    /// Whether the font has every visible character of `grapheme`.
    pub(crate) fn covers(&self, font: usize, grapheme: &str) -> bool {
        grapheme
            .chars()
            .filter(|&character| !is_default_ignorable(character))
            .all(|character| self.has(font, character))
    }
}
