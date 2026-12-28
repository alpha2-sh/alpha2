//! Follows the graphics state through one content stream the way hayro-interpret 0.9.0 does, and
//! records what the stream draws and in whose colors.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher as _};

use hayro_svg::hayro_syntax::content::ops::TypedInstruction;
use hayro_svg::hayro_syntax::object::{MaybeRef, Number, Object};

use super::scan::Names;

const MAX_SAVED_STATES: usize = 1024;

const TRANSFORMED_NUMBER_BYTES: u64 = 12;

/// What one draw or a content stream's drawing costs the SVG hayro-svg writes.
#[derive(Clone, Copy, Default)]
pub(super) struct Cost {
    pub(super) draws: u64,
    pub(super) pixels: u64,
    pub(super) image_data: u64,
    pub(super) read: u64,
    pub(super) path_text: u64,
    pub(super) strokes: u64,
    pub(super) glyphs_not_only_filled: u64,
    pub(super) outline_steps: u64,
    pub(super) outline_text: u64,
    pub(super) places: u64,
    pub(super) places_in_callers_fill: u64,
    pub(super) places_in_callers_stroke: u64,
}

impl Cost {
    fn each(self, other: Self, of: fn(u64, u64) -> u64) -> Self {
        Self {
            draws: of(self.draws, other.draws),
            pixels: of(self.pixels, other.pixels),
            image_data: of(self.image_data, other.image_data),
            read: of(self.read, other.read),
            path_text: of(self.path_text, other.path_text),
            strokes: of(self.strokes, other.strokes),
            glyphs_not_only_filled: of(self.glyphs_not_only_filled, other.glyphs_not_only_filled),
            outline_steps: of(self.outline_steps, other.outline_steps),
            outline_text: of(self.outline_text, other.outline_text),
            places: of(self.places, other.places),
            places_in_callers_fill: of(self.places_in_callers_fill, other.places_in_callers_fill),
            places_in_callers_stroke: of(
                self.places_in_callers_stroke,
                other.places_in_callers_stroke,
            ),
        }
    }

    pub(super) fn add(self, other: Self) -> Self {
        self.each(other, u64::saturating_add)
    }

    pub(super) fn times(self, count: u64) -> Self {
        let counts = Self {
            draws: count,
            pixels: count,
            image_data: count,
            read: count,
            path_text: count,
            strokes: count,
            glyphs_not_only_filled: count,
            outline_steps: count,
            outline_text: count,
            places: count,
            places_in_callers_fill: count,
            places_in_callers_stroke: count,
        };
        self.each(counts, u64::saturating_mul)
    }

    pub(super) fn max(self, other: Self) -> Self {
        self.each(other, u64::max)
    }

    pub(super) const fn with_colors_of_its_own(self) -> Self {
        Self {
            places: 0,
            places_in_callers_fill: 0,
            places_in_callers_stroke: 0,
            ..self
        }
    }
}

pub(super) const NOTHING: Cost = Cost {
    draws: 0,
    pixels: 0,
    image_data: 0,
    read: 0,
    path_text: 0,
    strokes: 0,
    glyphs_not_only_filled: 0,
    outline_steps: 0,
    outline_text: 0,
    places: 0,
    places_in_callers_fill: 0,
    places_in_callers_stroke: 0,
};

/// What a content stream draws, recorded while it is tokenized.
#[derive(Default)]
pub(super) struct Content {
    /// Its own drawing operators and inline images.
    pub(super) own: Cost,
    pub(super) words: Vec<Vec<u8>>,
    pub(super) invoked: HashMap<(usize, Colors), u64>,
    pub(super) shown: HashMap<(Option<usize>, Colors), u64>,
    pub(super) texts: HashMap<(Option<usize>, Option<TextMode>), Text>,
    pub(super) places_in_patterns: HashMap<usize, u64>,
    pub(super) pattern_settings: HashMap<usize, u64>,
    pub(super) states: HashMap<usize, u64>,
    pub(super) shadings: HashMap<usize, u64>,
    pub(super) is_form: bool,
    pub(super) restores_more_than_it_saves: bool,
    pub(super) leaves_a_changed_state: bool,
    /// `None` where hayro-interpret takes the resources of whatever invokes the stream.
    pub(super) names: Option<Names>,
}

#[derive(Default)]
pub(super) struct Text {
    shown: Vec<u8>,
    ends: Vec<usize>,
}

impl Text {
    fn add(&mut self, string: &[u8]) {
        self.shown.extend_from_slice(string);
        self.ends.push(self.shown.len());
    }

    pub(super) const fn len(&self) -> u64 {
        self.shown.len() as u64
    }

    pub(super) fn strings(&self) -> impl Iterator<Item = &[u8]> {
        let starts = std::iter::once(0).chain(self.ends.iter().copied());
        starts
            .zip(&self.ends)
            .map(|(start, end)| &self.shown[start..*end])
    }

    pub(super) fn bytes(&self) -> Vec<(u32, u64)> {
        let mut counts = [0_u64; 256];
        for byte in &self.shown {
            counts[usize::from(*byte)] += 1;
        }
        (0..).zip(counts).filter(|(_, count)| *count > 0).collect()
    }
}

/// A text rendering mode (PDF 32000-1:2008, 9.3.6).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct TextMode(u8);

impl TextMode {
    fn new(mode: i64) -> Self {
        Self(
            u8::try_from(mode)
                .ok()
                .filter(|mode| *mode < 8)
                .unwrap_or(0),
        )
    }

    const fn strokes(self) -> bool {
        matches!(self.0, 1 | 2 | 5 | 6)
    }

    /// The times hayro-interpret and hayro-svg compute the outline of each glyph shown.
    pub(super) const fn outlines_computed(self) -> u64 {
        match self.0 {
            3 => 0,
            2 | 4 | 5 => 2,
            6 => 3,
            _ => 1,
        }
    }

    /// The times an outline is written for each glyph shown, not once for each glyph of the font.
    pub(super) const fn outlines_written(self) -> u64 {
        match self.0 {
            0 | 3 => 0,
            5 | 6 => 2,
            _ => 1,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) enum Color {
    #[default]
    Callers,
    Plain,
    Pattern(usize),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct Colors {
    pub(super) fill: Color,
    pub(super) stroke: Color,
}

/// A color as the caches of hayro-svg tell tiling patterns apart.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Side {
    color: Color,
    operands: u64,
    setting: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Graphics {
    font: Option<usize>,
    fill: Side,
    stroke: Side,
    transform: u64,
    opacity: u64,
    /// `None` while it is whatever the caller of a form has set.
    text_mode: Option<TextMode>,
}

impl Graphics {
    fn of_a_page() -> Self {
        let plain = Side {
            color: Color::Plain,
            ..Side::default()
        };
        Self {
            fill: plain,
            stroke: plain,
            text_mode: Some(TextMode::default()),
            ..Self::default()
        }
    }

    const fn colors(&self) -> Colors {
        Colors {
            fill: self.fill.color,
            stroke: self.stroke.color,
        }
    }
}

fn hashed(value: impl Hash) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[derive(Default)]
pub(super) struct Recorder {
    content: Content,
    places_of_words: HashMap<Vec<u8>, usize>,
    now: Graphics,
    saved: Vec<Graphics>,
    pub(super) lost_a_state: bool,
    pub(super) strokes_text: bool,
    pub(super) text_modes: HashSet<TextMode>,
    painted: HashSet<(u64, u64)>,
    path_text: u64,
    path_numbers: u64,
    clips: bool,
}

impl Recorder {
    pub(super) fn new(is_page: bool) -> Self {
        let mut recorder = Self::default();
        if is_page {
            recorder.now = Graphics::of_a_page();
            recorder.saved.push(recorder.now);
        }
        recorder
    }

    fn word(&mut self, name: &[u8]) -> usize {
        if let Some(place) = self.places_of_words.get(name) {
            return *place;
        }
        let place = self.content.words.len();
        self.content.words.push(name.to_vec());
        self.places_of_words.insert(name.to_vec(), place);
        place
    }

    fn save(&mut self) {
        if self.saved.len() < MAX_SAVED_STATES {
            self.saved.push(self.now);
        } else {
            self.lost_a_state = true;
        }
    }

    fn restore(&mut self) {
        match self.saved.pop() {
            Some(saved) => self.now = saved,
            None => self.content.restores_more_than_it_saves = true,
        }
    }

    fn numbers(&mut self, numbers: &[Number]) {
        self.path_numbers += numbers.len() as u64;
        self.path_text += 1 + numbers
            .iter()
            .map(|number| 1 + number_text(number.as_f64()))
            .sum::<u64>();
    }

    fn end_path(&mut self) {
        if std::mem::take(&mut self.clips) {
            let text = self.path_numbers * TRANSFORMED_NUMBER_BYTES;
            self.add_path_text(text);
        }
        self.path_text = 0;
        self.path_numbers = 0;
    }

    fn add_path_text(&mut self, text: u64) {
        let own = &mut self.content.own;
        own.path_text = own.path_text.saturating_add(text);
    }

    fn paint(&mut self, fill: bool, stroke: bool) {
        for (used, side, is_stroke) in [
            (fill, self.now.fill, false),
            (stroke, self.now.stroke, true),
        ] {
            if used {
                self.content.own.draws += 1;
                self.content.own.strokes += u64::from(is_stroke);
                self.add_path_text(self.path_text);
                self.paint_place(side, is_stroke);
            }
        }
        self.end_path();
    }

    fn paint_place(&mut self, side: Side, is_stroke: bool) {
        const ANY: u64 = 0;
        const CALLERS_FILL: u64 = 1;
        const CALLERS_STROKE: u64 = 2;
        let place = self.now.transform;
        if self.painted.insert((ANY, place)) {
            self.content.own.places += 1;
        }
        match side.color {
            Color::Plain => {}
            Color::Callers => {
                let (key, places) = if is_stroke {
                    (
                        CALLERS_STROKE,
                        &mut self.content.own.places_in_callers_stroke,
                    )
                } else {
                    (CALLERS_FILL, &mut self.content.own.places_in_callers_fill)
                };
                if self.painted.insert((key, place)) {
                    *places += 1;
                }
            }
            Color::Pattern(name) => {
                let setting = hashed((side.setting, self.now.opacity));
                if self.painted.insert((setting, place)) {
                    *self.content.places_in_patterns.entry(name).or_default() += 1;
                }
            }
        }
    }

    fn transform(&mut self, matrix: [Number; 6]) {
        let matrix = matrix.map(|number| number.as_f64().to_bits());
        self.now.transform = hashed((self.now.transform, matrix));
    }

    fn side(&mut self, is_stroke: bool) -> &mut Side {
        if is_stroke {
            &mut self.now.stroke
        } else {
            &mut self.now.fill
        }
    }

    fn set_color(&mut self, is_stroke: bool, operands: &[Number]) {
        *self.side(is_stroke) = Side {
            color: Color::Plain,
            operands: operands_hash(operands),
            setting: 0,
        };
    }

    fn set_space(&mut self, is_stroke: bool, space: &[u8]) {
        let side = self.side(is_stroke);
        side.operands = hashed(space);
        if matches!(space, b"DeviceGray" | b"DeviceRGB" | b"DeviceCMYK") {
            side.color = Color::Plain;
        }
    }

    fn set_pattern(&mut self, is_stroke: bool, operands: &[Number], name: Option<&[u8]>) {
        let Some(name) = name else {
            self.set_color(is_stroke, operands);
            return;
        };
        let place = self.word(name);
        *self.content.pattern_settings.entry(place).or_default() += 1;
        let operands = operands_hash(operands);
        self.side(is_stroke).operands = operands;
        let setting = hashed((place, self.now.fill.operands, self.now.stroke.operands));
        *self.side(is_stroke) = Side {
            color: Color::Pattern(place),
            operands,
            setting,
        };
    }

    fn set_state(&mut self, name: &[u8]) {
        let place = self.word(name);
        *self.content.states.entry(place).or_default() += 1;
        self.now.opacity = hashed((self.now.opacity, place));
    }

    fn show(&mut self, string: &[u8]) {
        if string.is_empty() {
            return;
        }
        self.content
            .texts
            .entry((self.now.font, self.now.text_mode))
            .or_default()
            .add(string);
        let bytes = string.len() as u64;
        let shown = self
            .content
            .shown
            .entry((self.now.font, self.now.colors()))
            .or_default();
        *shown = shown.saturating_add(bytes);
        if self.now.text_mode.is_none_or(TextMode::strokes) {
            self.content.own.glyphs_not_only_filled += bytes;
        }
    }

    pub(super) fn inline_image(&mut self, mut draw: Cost) {
        if std::mem::take(&mut draw.places_in_callers_fill) > 0 {
            draw.places = 0;
            self.paint_place(self.now.fill, false);
        }
        self.content.own = self.content.own.add(draw);
    }

    pub(super) fn follow(&mut self, operation: &TypedInstruction<'_, '_>) {
        match operation {
            TypedInstruction::ClipNonZero(_) | TypedInstruction::ClipEvenOdd(_) => {
                self.content.own.draws += 1;
                self.clips = true;
            }
            TypedInstruction::Shading(shading) => {
                self.content.own.draws += 1;
                let name = self.word(shading.0.as_ref());
                *self.content.shadings.entry(name).or_default() += 1;
            }
            TypedInstruction::XObject(invoked) => {
                self.content.own.draws += 1;
                let name = self.word(invoked.0.as_ref());
                let colors = self.now.colors();
                *self.content.invoked.entry((name, colors)).or_default() += 1;
            }
            TypedInstruction::Transform(by) => {
                self.transform([by.0, by.1, by.2, by.3, by.4, by.5]);
            }
            TypedInstruction::SetGraphicsState(state) => self.set_state(state.0.as_ref()),
            TypedInstruction::SaveState(_) => self.save(),
            TypedInstruction::RestoreState(_) => self.restore(),
            TypedInstruction::TextFont(set) => self.now.font = Some(self.word(set.0.as_ref())),
            TypedInstruction::TextRenderingMode(mode) => {
                let mode = TextMode::new(mode.0.as_i64());
                self.strokes_text |= mode.strokes();
                self.text_modes.insert(mode);
                self.now.text_mode = Some(mode);
            }
            TypedInstruction::ShowText(show) => self.show(show.0.as_bytes()),
            TypedInstruction::NextLineAndShowText(show) => self.show(show.0.as_bytes()),
            TypedInstruction::ShowTextWithParameters(show) => self.show(show.2.as_bytes()),
            TypedInstruction::ShowTexts(texts) => {
                for item in texts.0.raw_iter() {
                    if let MaybeRef::NotRef(Object::String(text)) = item {
                        self.show(text.as_bytes());
                    }
                }
            }
            operation => {
                self.follow_path(operation);
                self.follow_color(operation);
            }
        }
    }

    fn follow_path(&mut self, operation: &TypedInstruction<'_, '_>) {
        match operation {
            TypedInstruction::MoveTo(to) => self.numbers(&[to.0, to.1]),
            TypedInstruction::LineTo(to) => self.numbers(&[to.0, to.1]),
            TypedInstruction::CubicTo(to) => {
                self.numbers(&[to.0, to.1, to.2, to.3, to.4, to.5]);
            }
            TypedInstruction::CubicStartTo(to) => {
                self.numbers(&[to.0, to.1, to.0, to.1, to.2, to.3]);
            }
            TypedInstruction::CubicEndTo(to) => {
                self.numbers(&[to.0, to.1, to.2, to.3, to.2, to.3]);
            }
            TypedInstruction::RectPath(of) => {
                self.numbers(&[of.0, of.1, of.2, of.1, of.2, of.3, of.0, of.3]);
            }
            TypedInstruction::StrokePath(_) | TypedInstruction::CloseAndStrokePath(_) => {
                self.paint(false, true);
            }
            TypedInstruction::FillPathNonZero(_)
            | TypedInstruction::FillPathNonZeroCompatibility(_)
            | TypedInstruction::FillPathEvenOdd(_) => self.paint(true, false),
            TypedInstruction::FillAndStrokeNonZero(_)
            | TypedInstruction::FillAndStrokeEvenOdd(_)
            | TypedInstruction::CloseFillAndStrokeNonZero(_)
            | TypedInstruction::CloseFillAndStrokeEvenOdd(_) => self.paint(true, true),
            TypedInstruction::EndPath(_) => self.end_path(),
            _ => {}
        }
    }

    fn follow_color(&mut self, operation: &TypedInstruction<'_, '_>) {
        const FILL: bool = false;
        const STROKE: bool = true;
        match operation {
            TypedInstruction::NonStrokeColorNamed(color) => {
                self.set_pattern(FILL, &color.0, color.1.map(AsRef::as_ref));
            }
            TypedInstruction::StrokeColorNamed(color) => {
                self.set_pattern(STROKE, &color.0, color.1.map(AsRef::as_ref));
            }
            TypedInstruction::NonStrokeColor(color) => self.set_color(FILL, &color.0),
            TypedInstruction::StrokeColor(color) => self.set_color(STROKE, &color.0),
            TypedInstruction::NonStrokeColorDeviceGray(color) => self.set_color(FILL, &[color.0]),
            TypedInstruction::StrokeColorDeviceGray(color) => self.set_color(STROKE, &[color.0]),
            TypedInstruction::NonStrokeColorDeviceRgb(color) => {
                self.set_color(FILL, &[color.0, color.1, color.2]);
            }
            TypedInstruction::StrokeColorDeviceRgb(color) => {
                self.set_color(STROKE, &[color.0, color.1, color.2]);
            }
            TypedInstruction::NonStrokeColorCmyk(color) => {
                self.set_color(FILL, &[color.0, color.1, color.2, color.3]);
            }
            TypedInstruction::StrokeColorCmyk(color) => {
                self.set_color(STROKE, &[color.0, color.1, color.2, color.3]);
            }
            TypedInstruction::ColorSpaceNonStroke(space) => self.set_space(FILL, space.0.as_ref()),
            TypedInstruction::ColorSpaceStroke(space) => self.set_space(STROKE, space.0.as_ref()),
            _ => {}
        }
    }

    pub(super) fn finish(mut self, is_page: bool) -> Content {
        let bottom = self.saved.first().unwrap_or(&self.now);
        self.content.leaves_a_changed_state = is_page
            && Graphics {
                transform: 0,
                opacity: 0,
                ..*bottom
            } != Graphics::of_a_page();
        self.content
    }
}

fn operands_hash(operands: &[Number]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    for operand in operands {
        operand.as_f64().to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn number_text(number: f64) -> u64 {
    const SIGNIFICANT_DIGITS: u64 = 9;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "hayro-svg 0.9.0 writes the numbers of a path as f32"
    )]
    let written = number as f32;
    let size = written.abs();
    let sign = u64::from(written < 0.0);
    let mut whole = 1;
    let mut power = 10.0_f64;
    while f64::from(size) * (1.0 + 1e-7) >= power && whole < 40 {
        whole += 1;
        power *= 10.0;
    }
    if size.fract() == 0.0 {
        return sign + whole;
    }
    let mut scale = 1.0_f64;
    for decimals in 1..=5 {
        scale *= 10.0;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::float_cmp,
            reason = "asks whether this many decimals read back as the same f32"
        )]
        let exact = ((f64::from(size) * scale).round() / scale) as f32 == size;
        if exact {
            return sign + whole + 1 + decimals;
        }
    }
    let mut zeros = 0;
    let mut leading = size;
    while leading < 0.1 && zeros < 45 {
        leading *= 10.0;
        zeros += 1;
    }
    sign + whole + 1 + zeros + SIGNIFICANT_DIGITS
}

#[cfg(test)]
mod tests {
    use super::number_text;

    #[test]
    fn the_text_of_a_number_is_counted_as_it_is_written() {
        for number in [
            0.0, 1.0, -7.0, 10.0, 99.0, 100.0, 612.0, 0.5, -0.25, 1.25, 0.1, 12.345, 3.33333,
            595.28,
        ] {
            #[expect(clippy::cast_possible_truncation, reason = "the writer writes f32")]
            let written = (number as f32).to_string();
            assert_eq!(number_text(number), written.len() as u64, "{written}");
        }
        for number in [
            1e30,
            -1e38,
            1e39,
            1e-20,
            1e-44,
            0.333_333_333,
            123_456.789,
            f64::NAN,
        ] {
            #[expect(clippy::cast_possible_truncation, reason = "the writer writes f32")]
            let written = (number as f32).to_string();
            let counted = number_text(number);
            assert!(
                (written.len() as u64..=60).contains(&counted),
                "{written}: {counted}"
            );
        }
    }
}
