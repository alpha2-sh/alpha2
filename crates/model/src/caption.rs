//! Caption tracks: timed text drawn in a track's style, each cue in a named style or its
//! speaker's.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::{
    FontSizeFit, LineClamp, MAX_TEXT_CONTENT_BYTES, Paint, TextAlign, TextAnimator, TextBackground,
    TextShadow, TextStroke, TextStyle, Vec2,
};
use alpha2_time::TimeRange;
use serde::{Deserialize, Serialize};

/// Most named styles one caption track holds.
pub const MAX_CAPTION_STYLES: usize = 32;

/// Most bytes of a caption style's name or a cue's speaker.
pub const MAX_CAPTION_NAME_BYTES: usize = 64;

/// Most bytes of a speaker label's template.
pub const MAX_SPEAKER_LABEL_BYTES: usize = 256;

/// What a caption track shows: its cues, in its style.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Captions {
    /// The style every cue starts from.
    #[serde(default)]
    pub style: TextStyle,
    /// Named changes to `style` for cues that name one or whose speaker has one. At most
    /// [`MAX_CAPTION_STYLES`], names 1 to 64 bytes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub styles: BTreeMap<String, TextStylePatch>,
    /// Cues in the order they start, at most [`crate::MAX_CUES_AT_ONCE`] shown at once. Empty
    /// when `from_words` gives the cues.
    ///
    /// Cues shown together are stacked when their styles have the same `position` and `anchor`.
    /// Each takes the first free row when it starts and keeps it. The first row stands where the
    /// style puts it; a higher one stands past the cues of lower rows it is shown with at any
    /// moment: above them, or below them when `anchor.y` is under 0.5.
    #[serde(default)]
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_CAPTION_FILE_CUES }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_CAPTION_FILE_CUES)))]
    pub cues: Vec<CaptionCue>,
    /// Cues built at evaluation from a `words` data set, instead of `cues`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_words: Option<crate::CaptionsFromWords>,
    /// Text drawn before the text of cues that name a speaker, derived cues included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker_label: Option<SpeakerLabel>,
}

/// Text the engine puts before a cue's text naming its speaker, as CSS `::before` content
/// with `attr()`. It is a run of its own with no class and no time, so no selector counts it,
/// the highlight and timed runs pass it by, and it draws in the cue's style changed by `style`.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SpeakerLabel {
    /// Where the label goes. Default `inline`.
    #[serde(default, skip_serializing_if = "LabelPlacement::is_inline")]
    pub placement: LabelPlacement,
    /// The label, each `{speaker}` replaced by the cue's speaker: 1 to
    /// [`MAX_SPEAKER_LABEL_BYTES`] bytes on one line. Default `"{speaker}: "`; an `inline` label
    /// is spaced from the text by its own characters.
    #[serde(
        default = "speaker_template",
        skip_serializing_if = "is_speaker_template"
    )]
    pub text: String,
    /// Changes to the cue's style for the label's characters, as a run's `style`.
    #[serde(default, skip_serializing_if = "is_plain_run_style")]
    pub style: crate::TextRunStyle,
    /// Which cues are labeled. Default `always`.
    #[serde(default, skip_serializing_if = "LabelWhen::is_always")]
    pub when: LabelWhen,
}

/// Where a [`SpeakerLabel`] goes.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LabelPlacement {
    /// On the cue's first line, before its text.
    #[default]
    Inline,
    /// On a line of its own above the cue's text.
    Line,
}

impl LabelPlacement {
    /// Whether this is `inline`.
    #[must_use]
    pub const fn is_inline(&self) -> bool {
        matches!(self, Self::Inline)
    }
}

/// Which cues a [`SpeakerLabel`] labels; a cue without a speaker never is.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LabelWhen {
    /// Every cue with a speaker.
    #[default]
    Always,
    /// A cue whose speaker differs from the previous cue's, as a script names a speaker only
    /// when the speaker changes.
    Change,
}

impl LabelWhen {
    /// Whether this is `always`.
    #[must_use]
    pub const fn is_always(&self) -> bool {
        matches!(self, Self::Always)
    }
}

fn speaker_template() -> String {
    "{speaker}: ".into()
}

fn is_speaker_template(text: &str) -> bool {
    text == "{speaker}: "
}

fn is_plain_run_style(style: &crate::TextRunStyle) -> bool {
    *style == crate::TextRunStyle::default()
}

impl SpeakerLabel {
    pub(crate) fn is_valid(&self) -> bool {
        !self.text.is_empty()
            && self.text.len() <= MAX_SPEAKER_LABEL_BYTES
            && !self.text.contains('\n')
            && self.style.is_valid()
    }

    /// `cues`, in order, with this label put before the text of each cue it labels, as a run
    /// marked [`crate::TextRun::generated`]. A `line` label ends with a line break.
    pub fn apply(&self, cues: &mut [CaptionCue]) {
        let mut previous: Option<String> = None;
        for cue in cues {
            let speaker = cue.speaker.clone();
            let shows = speaker.as_ref().is_some_and(|speaker| {
                self.when == LabelWhen::Always || previous.as_ref() != Some(speaker)
            });
            if let (true, Some(speaker)) = (shows, &speaker) {
                let label = self.run(speaker);
                let runs =
                    match std::mem::replace(&mut cue.text, crate::TextContent::Runs(Vec::new())) {
                        crate::TextContent::Plain(text) => vec![crate::TextRun {
                            text,
                            ..crate::TextRun::default()
                        }],
                        crate::TextContent::Runs(runs) => runs,
                    };
                cue.text = crate::TextContent::Runs([label].into_iter().chain(runs).collect());
            }
            previous = speaker;
        }
    }

    fn run(&self, speaker: &str) -> crate::TextRun {
        let mut text = self.text.replace("{speaker}", speaker);
        if self.placement == LabelPlacement::Line {
            text.push('\n');
        }
        crate::TextRun {
            text,
            class: Vec::new(),
            time: None,
            style: (!is_plain_run_style(&self.style)).then(|| self.style.clone()),
            generated: true,
        }
    }

    fn labelled(&self, cue: &CaptionCue) -> Option<crate::TextContent> {
        let speaker = cue.speaker.as_deref()?;
        let crate::TextContent::Runs(runs) = &cue.text else {
            return None;
        };
        Some(crate::TextContent::Runs(
            [self.run(speaker)]
                .into_iter()
                .chain(runs.iter().cloned())
                .collect(),
        ))
    }
}

/// Text shown over one timeline interval.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CaptionCue {
    /// When the cue shows. Non-empty and not before zero.
    pub timeline_range: TimeRange,
    /// The text, a string or runs; `\n` starts a line. Non-empty, at most
    /// [`MAX_TEXT_CONTENT_BYTES`] bytes. Run times are from the cue's start and lie within it.
    pub text: crate::TextContent,
    /// Who says it, as the source names them (a WebVTT voice), at most 64 bytes. A track style
    /// of that name applies when the cue names no style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    /// The name of one of the track's `styles`, applied over its style.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
}

impl CaptionCue {
    /// A cue showing `text` over `timeline_range`, with no speaker or style.
    #[must_use]
    pub fn new(timeline_range: TimeRange, text: impl Into<crate::TextContent>) -> Self {
        Self {
            timeline_range,
            text: text.into(),
            speaker: None,
            style: None,
        }
    }
}

/// Changes to a [`TextStyle`]. Each field set replaces the base's whole value (lists are not
/// merged); a field left out keeps the base's.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TextStylePatch {
    /// The family; `null` draws from the fallback order alone.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<String>"))]
    pub font_family: Option<Option<String>>,
    /// See [`TextStyle::font_size`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// See [`TextStyle::fill`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<crate::Styled<Paint>>,
    /// See [`TextStyle::line_height`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    /// See [`TextStyle::letter_spacing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f32>,
    /// See [`TextStyle::font_weight`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    /// See [`TextStyle::font_synthesis_weight`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_synthesis_weight: Option<crate::FontSynthesis>,
    /// See [`TextStyle::embolden`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embolden: Option<f32>,
    /// See [`TextStyle::font_style`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<crate::FontStyle>,
    /// See [`TextStyle::underline`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// See [`TextStyle::line_through`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_through: Option<bool>,
    /// See [`TextStyle::align`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub align: Option<TextAlign>,
    /// See [`TextStyle::max_width`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<f32>,
    /// See [`TextStyle::max_height`]; `null` removes the base's.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<f32>"))]
    pub max_height: Option<Option<f32>>,
    /// See [`TextStyle::font_size_fit`]; `null` removes the base's.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<FontSizeFit>"))]
    pub font_size_fit: Option<Option<FontSizeFit>>,
    /// See [`TextStyle::line_clamp`]; `null` removes the base's.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<LineClamp>"))]
    pub line_clamp: Option<Option<LineClamp>>,
    /// See [`TextStyle::position`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<Vec2>,
    /// See [`TextStyle::anchor`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Vec2>,
    /// See [`TextStyle::strokes`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::bounded::option_seq::<_, _, { crate::MAX_TEXT_STROKES }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_STROKES)))]
    pub strokes: Option<Vec<TextStroke>>,
    /// See [`TextStyle::shadows`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::bounded::option_seq::<_, _, { crate::MAX_TEXT_SHADOWS }>")]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_SHADOWS)))]
    pub shadows: Option<Vec<TextShadow>>,
    /// The box behind each line; `null` removes the base's.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<TextBackground>"))]
    pub background: Option<Option<TextBackground>>,
    /// The box over the timed run being said; `null` removes the base's.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    #[cfg_attr(feature = "schema", schemars(with = "Option<crate::TextHighlight>"))]
    pub highlight: Option<Option<crate::TextHighlight>>,
    /// See [`TextStyle::animators`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(
        deserialize_with = "crate::bounded::option_seq::<_, _, { crate::MAX_TEXT_ANIMATORS }>"
    )]
    #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_TEXT_ANIMATORS)))]
    pub animators: Option<Vec<TextAnimator>>,
    /// See [`TextStyle::animator_grouping`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animator_grouping: Option<crate::AnimatorGrouping>,
    /// See [`TextStyle::animator_pivot`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animator_pivot: Option<crate::Vec2>,
}

impl TextStylePatch {
    /// `base` with every field this patch sets replaced.
    #[must_use]
    pub fn apply(&self, base: &TextStyle) -> TextStyle {
        let mut style = base.clone();
        if let Some(family) = &self.font_family {
            style.font_family.clone_from(family);
        }
        if let Some(size) = self.font_size {
            style.font_size = size;
        }
        if let Some(fill) = &self.fill {
            style.fill = fill.clone();
        }
        if let Some(height) = self.line_height {
            style.line_height = height;
        }
        if let Some(spacing) = self.letter_spacing {
            style.letter_spacing = spacing;
        }
        if let Some(weight) = self.font_weight {
            style.font_weight = weight;
        }
        if let Some(synthesis) = self.font_synthesis_weight {
            style.font_synthesis_weight = synthesis;
        }
        if let Some(embolden) = self.embolden {
            style.embolden = embolden;
        }
        if let Some(font_style) = self.font_style {
            style.font_style = font_style;
        }
        if let Some(underline) = self.underline {
            style.underline = underline;
        }
        if let Some(line_through) = self.line_through {
            style.line_through = line_through;
        }
        if let Some(align) = self.align {
            style.align = align;
        }
        if let Some(width) = self.max_width {
            style.max_width = width;
        }
        if let Some(height) = self.max_height {
            style.max_height = height;
        }
        if let Some(fit) = self.font_size_fit {
            style.font_size_fit = fit;
        }
        if let Some(clamp) = &self.line_clamp {
            style.line_clamp.clone_from(clamp);
        }
        if let Some(position) = self.position {
            style.position = position;
        }
        if let Some(anchor) = self.anchor {
            style.anchor = anchor;
        }
        if let Some(strokes) = &self.strokes {
            style.strokes.clone_from(strokes);
        }
        if let Some(shadows) = &self.shadows {
            style.shadows.clone_from(shadows);
        }
        if let Some(background) = &self.background {
            style.background.clone_from(background);
        }
        if let Some(highlight) = &self.highlight {
            style.highlight.clone_from(highlight);
        }
        if let Some(animators) = &self.animators {
            style.animators.clone_from(animators);
        }
        if let Some(grouping) = self.animator_grouping {
            style.animator_grouping = grouping;
        }
        if let Some(pivot) = self.animator_pivot {
            style.animator_pivot = pivot;
        }
        style
    }
}

/// Largest caption font size, as a fraction of the frame's shorter side.
pub const MAX_CAPTION_FONT_SIZE: f32 = 0.25;

/// Why a caption track's cue or style is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CaptionIssue {
    /// The track's style, a style name, a speaker, a cue's range, text or run times, or the
    /// cues' order.
    Invalid,
    TooManyAtOnce {
        at: alpha2_time::MediaTime,
    },
    /// Cue `cue` names a style the track does not have.
    UnknownStyle {
        cue: usize,
        name: String,
    },
    /// Cue `cue`'s style, its patch applied, or a run's style over it is out of range.
    CueStyle {
        cue: usize,
    },
}

impl Captions {
    /// The patch cue `cue` takes: the style it names, else its speaker's if the track has one,
    /// else none.
    #[must_use]
    pub fn cue_patch(&self, cue: &CaptionCue) -> Option<&TextStylePatch> {
        self.patch_of(cue.style.as_deref(), cue.speaker.as_deref())
    }

    fn patch_of(&self, style: Option<&str>, speaker: Option<&str>) -> Option<&TextStylePatch> {
        self.styles.get(style.or(speaker)?)
    }

    /// The style cue `cue` draws in: the track's, with its patch applied.
    #[must_use]
    pub fn cue_style(&self, cue: &CaptionCue) -> Cow<'_, TextStyle> {
        match self.cue_patch(cue) {
            Some(patch) => Cow::Owned(patch.apply(&self.style)),
            None => Cow::Borrowed(&self.style),
        }
    }

    pub(crate) fn for_each_font_family(
        &self,
        words: Option<&[crate::DataWord]>,
        found: &mut impl FnMut(&str),
    ) {
        let mut draw = |style: Option<&str>, speaker: Option<&str>, text: &crate::TextContent| {
            let base = match self
                .patch_of(style, speaker)
                .and_then(|patch| patch.font_family.as_ref())
            {
                Some(family) => family.as_deref(),
                None => self.style.font_family.as_deref(),
            };
            let label = speaker
                .and(self.speaker_label.as_ref())
                .and_then(|label| label.style.font_family.as_ref()?.as_deref());
            text.font_families(base).chain(label).for_each(&mut *found);
        };
        for cue in &self.cues {
            draw(cue.style.as_deref(), cue.speaker.as_deref(), &cue.text);
        }
        let speakers: std::collections::BTreeSet<Option<&str>> = words
            .unwrap_or_default()
            .iter()
            .map(|word| word.speaker.as_deref())
            .collect();
        let spoken = crate::TextContent::from("-");
        for speaker in speakers {
            draw(None, speaker, &spoken);
        }
    }

    pub(crate) fn validate(&self) -> Result<(), CaptionIssue> {
        let name = |name: &str| !name.is_empty() && name.len() <= MAX_CAPTION_NAME_BYTES;
        let valid = (self.from_words.is_none() || self.cues.is_empty())
            && self.style.is_valid(MAX_CAPTION_FONT_SIZE)
            && self
                .speaker_label
                .as_ref()
                .is_none_or(SpeakerLabel::is_valid)
            && self.styles.len() <= MAX_CAPTION_STYLES
            && self.styles.keys().all(|key| name(key))
            && self.cues.iter().all(|cue| {
                !cue.timeline_range.is_empty()
                    && cue.timeline_range.start().ticks() >= 0
                    && cue.text.is_valid(MAX_TEXT_CONTENT_BYTES)
                    && cue.speaker.as_deref().is_none_or(name)
                    && run_times_lie_in(cue)
            })
            && self
                .cues
                .windows(2)
                .all(|pair| pair[0].timeline_range.start() <= pair[1].timeline_range.start());
        if !valid {
            return Err(CaptionIssue::Invalid);
        }
        if let Some(at) = crate::caption_stack::time_of_too_many_at_once(&self.cues) {
            return Err(CaptionIssue::TooManyAtOnce { at });
        }
        for (index, cue) in self.cues.iter().enumerate() {
            if let Some(style) = &cue.style
                && !self.styles.contains_key(style)
            {
                return Err(CaptionIssue::UnknownStyle {
                    cue: index,
                    name: style.clone(),
                });
            }
            let style = self.cue_style(cue);
            let labelled = self
                .speaker_label
                .as_ref()
                .and_then(|label| label.labelled(cue));
            if (self.cue_patch(cue).is_some() && !style.is_valid(MAX_CAPTION_FONT_SIZE))
                || labelled
                    .as_ref()
                    .unwrap_or(&cue.text)
                    .invalid_run_style(crate::text_animation::FontSelection::of(&style))
                    .is_some()
            {
                return Err(CaptionIssue::CueStyle { cue: index });
            }
        }
        Ok(())
    }
}

/// Whether every run time of `cue` lies within the cue's duration.
fn run_times_lie_in(cue: &CaptionCue) -> bool {
    let duration = cue
        .timeline_range
        .duration()
        .map_or(0, alpha2_time::MediaTime::ticks);
    cue.text.runs().iter().all(|run| {
        run.time
            .is_none_or(|time| time.start.ticks() >= 0 && time.end.ticks() <= duration)
    })
}

/// A field that is absent (no change), `null` (clear) or a value, read as `Option<Option<T>>`
/// with `null` kept apart from absent.
#[allow(clippy::option_option, clippy::ref_option)]
pub(crate) mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        value: &Option<Option<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub(crate) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

/// What joins word `left` to word `right` in a cue: nothing between two characters of scripts
/// written without word spaces, else one space.
fn word_separator(left: &str, right: &str) -> &'static str {
    match (left.chars().next_back(), right.chars().next()) {
        (Some(last), Some(first)) if unspaced(last) && unspaced(first) => "",
        _ => " ",
    }
}

/// Whether `character` is of line breaking class ID, CJ or SA (UAX #14), as far as scripts
/// written without spaces between words go. Hangul is spaced and not included.
fn unspaced(character: char) -> bool {
    matches!(
        u32::from(character),
        0x0E00..=0x0EFF // Thai, Lao
            | 0x1000..=0x109F // Myanmar
            | 0x1780..=0x17FF // Khmer
            | 0x19E0..=0x19FF // Khmer symbols
            | 0x2E80..=0x2FDF // CJK and Kangxi radicals
            | 0x3000..=0x303F // CJK symbols and punctuation
            | 0x3040..=0x30FF // Hiragana, Katakana
            | 0x3100..=0x312F // Bopomofo
            | 0x31F0..=0x31FF // Katakana phonetic extensions
            | 0x3400..=0x4DBF // CJK extension A
            | 0x4E00..=0x9FFF // CJK unified ideographs
            | 0xA9E0..=0xA9FF // Myanmar extended B
            | 0xAA60..=0xAA7F // Myanmar extended A
            | 0xF900..=0xFAFF // CJK compatibility ideographs
            | 0xFF00..=0xFFEF // Halfwidth and fullwidth forms
            | 0x20000..=0x3FFFF // CJK extensions B and later
    )
}

/// The longest gap between two words of one cue, in ticks (0.6 s).
pub const WORD_PAUSE_TICKS: i64 = 72_000;

/// Most cues a caption track derives from words, as many as one subtitle file holds.
pub const MAX_DERIVED_CUES: usize = crate::MAX_CAPTION_FILE_CUES;

/// Most words the caption tracks of one project map to the timeline together. Tracks that ask for
/// the same words, track, line length and speaker label count once.
pub const MAX_PROJECT_DERIVED_WORDS: usize = 2 * crate::MAX_DATA_WORDS;

/// Groups start-ordered `words` into ordered [`CaptionCue`]s with one timed run per word, each
/// ending as [`end_cues_where_the_next_starts`] says.
///
/// Breaks cues at `max_chars`, sentence boundaries, pauses over [`WORD_PAUSE_TICKS`], speaker
/// changes, or before exceeding [`MAX_TEXT_CONTENT_BYTES`] or [`crate::MAX_TEXT_RUNS`]. Joins
/// words with spaces except between UAX #14 `ID`, `CJ`, and `SA` script characters.
#[must_use]
pub fn group_words(words: &[crate::DataWord], max_chars: u32) -> Vec<CaptionCue> {
    let mut cues = words_in_cues(words, max_chars);
    end_cues_where_the_next_starts(&mut cues);
    cues
}

/// The cues of [`group_words`], each to the end of its last word, so they may overlap.
#[must_use]
pub fn words_in_cues(words: &[crate::DataWord], max_chars: u32) -> Vec<CaptionCue> {
    // Each cue being built: its start, end, speaker, words with their times, and its length in
    // characters and in bytes.
    type Words = (
        i64,
        i64,
        Option<String>,
        Vec<(String, i64, i64)>,
        usize,
        usize,
    );
    let mut groups: Vec<Words> = Vec::new();
    let mut current: Option<Words> = None;
    for word in words {
        let (start, end) = (word.start.ticks(), word.end.ticks());
        let text = word.text.trim().to_owned();
        if text.is_empty() {
            continue;
        }
        let characters = text.chars().count();
        if let Some((_, cue_end, speaker, held, held_length, held_bytes)) = &mut current {
            let last = held.last().map_or("", |(word, ..)| word.as_str());
            let separator = word_separator(last, &text).len();
            let length = *held_length + separator + characters;
            let bytes = *held_bytes + separator + text.len();
            let sentence_end = last.ends_with([
                '.', '?', '!', '\u{3002}', '\u{ff01}', '\u{ff0e}', '\u{ff1f}',
            ]);
            if length <= max_chars as usize
                && bytes <= MAX_TEXT_CONTENT_BYTES
                && held.len() < crate::MAX_TEXT_RUNS
                && start - *cue_end <= WORD_PAUSE_TICKS
                && !sentence_end
                && *speaker == word.speaker
            {
                held.push((text, start, end));
                *cue_end = (*cue_end).max(end);
                *held_length = length;
                *held_bytes = bytes;
                continue;
            }
            groups.extend(current.take());
        }
        let bytes = text.len();
        current = Some((
            start,
            end,
            word.speaker.clone(),
            vec![(text, start, end)],
            characters,
            bytes,
        ));
    }
    groups.extend(current);
    groups
        .into_iter()
        .filter_map(|(start, end, speaker, held, _, _)| {
            let separators = held
                .windows(2)
                .map(|pair| word_separator(&pair[0].0, &pair[1].0))
                .chain([""])
                .collect::<Vec<_>>();
            let runs = held
                .into_iter()
                .zip(separators)
                .map(|((mut text, from, to), separator)| {
                    text.push_str(separator);
                    crate::TextRun {
                        text,
                        class: Vec::new(),
                        time: Some(crate::RunTime {
                            start: alpha2_time::MediaTime(from - start),
                            end: alpha2_time::MediaTime(to - start),
                        }),
                        style: None,
                        generated: false,
                    }
                })
                .collect();
            let range =
                TimeRange::new(alpha2_time::MediaTime(start), alpha2_time::MediaTime(end)).ok()?;
            Some(CaptionCue {
                speaker,
                ..CaptionCue::new(range, crate::TextContent::Runs(runs))
            })
        })
        .collect()
}

/// Ends each cue of `cues`, sorted by start, at the first later start by which the middle of every
/// timed run of it has passed, or at its own end. So cues follow one another, except where
/// people talk at once or a cut blends two clips: there they are shown together.
pub fn end_cues_where_the_next_starts(cues: &mut [CaptionCue]) {
    let starts = cues
        .iter()
        .map(|cue| cue.timeline_range.start())
        .collect::<Vec<_>>();
    for cue in cues {
        let (start, end) = (cue.timeline_range.start(), cue.timeline_range.end());
        let latest_middle = cue
            .text
            .runs()
            .iter()
            .filter_map(|run| run.time)
            .map(|time| {
                let (from, to) = (time.start.ticks(), time.end.ticks());
                alpha2_time::MediaTime(start.ticks() + from + (to - from) / 2)
            })
            .max()
            .unwrap_or(start);
        let next = starts.partition_point(|later| *later < latest_middle || *later <= start);
        if let Some(next) = starts.get(next).filter(|next| **next < end)
            && let Ok(range) = TimeRange::new(start, *next)
        {
            cue.timeline_range = range;
            clip_runs(cue);
        }
    }
}

/// Clamps a cue's run times to its range after the range was shortened. A run that would start
/// at or after the end gets no time.
pub fn clip_runs(cue: &mut CaptionCue) {
    let duration = cue
        .timeline_range
        .duration()
        .map_or(0, alpha2_time::MediaTime::ticks);
    if let crate::TextContent::Runs(runs) = &mut cue.text {
        for run in runs {
            run.time = run.time.and_then(|time| {
                let end = time.end.ticks().min(duration);
                (time.start.ticks() < end).then_some(crate::RunTime {
                    start: time.start,
                    end: alpha2_time::MediaTime(end),
                })
            });
        }
    }
}
