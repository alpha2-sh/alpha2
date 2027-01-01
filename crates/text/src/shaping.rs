use std::cmp::Ordering;
use std::ops::Range;

use alpha2_media::EmojiPolicy;
use rustybuzz::ttf_parser;
use rustybuzz::{Direction, UnicodeBuffer};
use unicode_bidi::ParagraphBidiInfo;
use unicode_linebreak::BreakOpportunity;
use unicode_script::{Script, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

use crate::fonts::Faces;
use crate::runs;
use crate::types::FontStyle;
use crate::unicode_tables;

/// Replaces emoji with a replacement character under [`EmojiPolicy::Replace`], every line or
/// paragraph separator (U+2028 included) with `\n`, and tabs with spaces.
pub(crate) fn normalize(text: &str, policy: EmojiPolicy) -> String {
    normalize_mapped(text, policy, None)
}

/// The paragraphs of `text` as the host lays them out: CR LF, a line or paragraph separator and
/// the other hard breaks end a paragraph, and a tab is a space.
#[must_use]
pub fn paragraphs(text: &str) -> Vec<String> {
    normalize(text, EmojiPolicy::Color)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

/// The byte offsets in `paragraph` before which a line may break: the UAX #14 break
/// opportunities, except between two Hangul characters, so Korean breaks between words.
pub fn break_opportunities(paragraph: &str) -> impl Iterator<Item = usize> + '_ {
    unicode_linebreak::linebreaks(paragraph)
        .filter(|&(at, kind)| {
            kind == BreakOpportunity::Allowed
                && !(paragraph[..at].chars().next_back().is_some_and(is_hangul)
                    && paragraph[at..].chars().next().is_some_and(is_hangul))
        })
        .map(|(at, _)| at)
}

/// [`normalize`], optionally filling `map` with the source byte of each output byte (grapheme
/// start for replaced ones) plus a final entry for `text`'s length.
pub(crate) fn normalize_mapped(
    text: &str,
    policy: EmojiPolicy,
    mut map: Option<&mut Vec<usize>>,
) -> String {
    let mut normalized = String::with_capacity(text.len());
    for (start, grapheme) in text.grapheme_indices(true) {
        let before = normalized.len();
        if policy == EmojiPolicy::Replace && is_emoji(grapheme) {
            normalized.push('\u{fffd}');
        } else if grapheme == "\r\n" {
            normalized.push('\n');
        } else {
            normalized.extend(grapheme.chars().map(|character| match character {
                '\r'
                | '\u{b}'
                | '\u{c}'
                | '\u{1c}'..='\u{1e}'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}' => '\n',
                '\t' => ' ',
                other => other,
            }));
        }
        if let Some(map) = map.as_deref_mut() {
            // A grapheme that changed length maps to its start.
            let written = normalized.len() - before;
            if written == grapheme.len() {
                map.extend(start..start + written);
            } else {
                map.extend(std::iter::repeat_n(start, written));
            }
        }
    }
    if let Some(map) = map {
        map.push(text.len());
    }
    normalized
}

/// Emoji presentation per UTS #51, matching `OffscreenTextRasterizer`: an `Emoji_Presentation`
/// character, or U+FE0F with a pictograph or keycap, unless U+FE0E asks for text.
pub(crate) fn is_emoji(grapheme: &str) -> bool {
    if grapheme.contains('\u{fe0e}') {
        return false;
    }
    let selected = grapheme.contains('\u{fe0f}');
    grapheme.chars().any(|character| {
        in_table(unicode_tables::EMOJI_PRESENTATION, character)
            || (selected
                && (character == '\u{20e3}'
                    || in_table(unicode_tables::EXTENDED_PICTOGRAPHIC, character)))
    })
}

pub(crate) const SOFT_HYPHEN: char = '\u{ad}';

/// Whether `text`'s first non-common script is cursive per CSS Text 3 (no letter spacing).
fn is_cursive(text: &str) -> bool {
    text.chars()
        .map(|character| character.script())
        .find(|script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown))
        .is_some_and(is_cursive_script)
}

const fn is_cursive_script(script: Script) -> bool {
    matches!(
        script,
        Script::Adlam
            | Script::Arabic
            | Script::Hanifi_Rohingya
            | Script::Mandaic
            | Script::Mongolian
            | Script::Nko
            | Script::Phags_Pa
            | Script::Syriac
    )
}

pub(crate) fn is_default_ignorable(character: char) -> bool {
    in_table(unicode_tables::DEFAULT_IGNORABLE, character)
}

fn in_table(table: &[(u32, u32)], character: char) -> bool {
    let code = u32::from(character);
    table
        .binary_search_by(|&(first, last)| {
            if last < code {
                Ordering::Less
            } else if first > code {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

/// Whether `character` hangs at a line end, past the wrap width: white space other than the
/// no-break spaces and the visible Ogham space mark.
#[must_use]
pub fn hangs(character: char) -> bool {
    character.is_whitespace()
        && !matches!(character, '\u{a0}' | '\u{2007}' | '\u{202f}' | '\u{1680}')
}

fn is_hangul(character: char) -> bool {
    matches!(
        character,
        '\u{1100}'..='\u{11ff}'
            | '\u{3130}'..='\u{318f}'
            | '\u{a960}'..='\u{a97f}'
            | '\u{ac00}'..='\u{d7a3}'
            | '\u{d7b0}'..='\u{d7ff}'
    )
}

/// A run with one direction, script and font.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Run {
    pub(crate) range: Range<usize>,
    pub(crate) font: usize,
    pub(crate) script: Option<Script>,
    pub(crate) rtl: bool,
    pub(crate) segment: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShapeSegment {
    pub(crate) range: Range<usize>,
    pub(crate) look: u16,
}

pub(crate) fn segments(
    paragraph: &str,
    shaping: &runs::Shaping,
    look_of: impl Fn(usize) -> u16,
) -> Vec<ShapeSegment> {
    let mut segments = Vec::<ShapeSegment>::new();
    for (start, grapheme) in paragraph.grapheme_indices(true) {
        let look = look_of(start);
        let end = start + grapheme.len();
        match segments.last_mut() {
            Some(segment)
                if shaping.looks[usize::from(segment.look)]
                    .shapes_like(&shaping.looks[usize::from(look)]) =>
            {
                segment.range.end = end;
            }
            _ => segments.push(ShapeSegment {
                range: start..end,
                look,
            }),
        }
    }
    segments
}

struct SegmentOrders<'o> {
    order: &'o [usize],
    color_first: Vec<usize>,
    text_first: Vec<usize>,
}

impl<'o> SegmentOrders<'o> {
    fn of(faces: &Faces<'_>, order: &'o [usize]) -> Self {
        let (color, text): (Vec<usize>, Vec<usize>) =
            order.iter().partition(|&&font| faces.color[font]);
        Self {
            order,
            color_first: color.iter().chain(&text).copied().collect(),
            text_first: text.iter().chain(&color).copied().collect(),
        }
    }
}

/// Splits a paragraph into runs.
///
/// Each grapheme takes the first font in its segment's order that covers it, as CSS font matching
/// does, and one that draws nothing (a joiner, a soft hyphen) the previous font of its segment.
/// Uncovered graphemes take their base character's font, else the previous font. Emoji prefer
/// color fonts under [`EmojiPolicy::Color`] and text fonts otherwise (as does U+FE0E). Common-only
/// graphemes (spaces, digits, punctuation) take the neighbouring script.
pub(crate) fn itemize(
    faces: &Faces<'_>,
    paragraph: &str,
    bidi: &ParagraphBidiInfo<'_>,
    segments: &[ShapeSegment],
    orders: &[Vec<usize>],
    policy: EmojiPolicy,
) -> Vec<Run> {
    let prepared = segments
        .iter()
        .map(|segment| SegmentOrders::of(faces, &orders[usize::from(segment.look)]))
        .collect::<Vec<_>>();
    let mut graphemes = Vec::<(usize, usize, Option<Script>, bool, usize)>::new();
    let mut current = None;
    let mut segment = 0;
    for (start, grapheme) in paragraph.grapheme_indices(true) {
        while segment + 1 < segments.len() && start >= segments[segment].range.end {
            segment += 1;
            current = None;
        }
        let orders = &prepared[segment];
        let first = orders.order.first().copied().unwrap_or(0);
        let script = grapheme
            .chars()
            .map(|character| character.script())
            .find(|script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown));
        let wants_color = if grapheme.contains('\u{fe0e}') {
            Some(false)
        } else if is_emoji(grapheme) {
            Some(policy == EmojiPolicy::Color)
        } else {
            None
        };
        let order = match wants_color {
            Some(true) => orders.color_first.as_slice(),
            Some(false) => orders.text_first.as_slice(),
            None => orders.order,
        };
        let stays = current.filter(|_| grapheme.chars().all(is_default_ignorable));
        let font = stays
            .or_else(|| {
                order
                    .iter()
                    .copied()
                    .find(|&font| faces.covers(font, grapheme))
            })
            .or_else(|| {
                let base = grapheme
                    .chars()
                    .find(|&character| !is_default_ignorable(character))?;
                order.iter().copied().find(|&font| faces.has(font, base))
            })
            .or(current)
            .unwrap_or(first);
        current = Some(font);
        graphemes.push((start, font, script, bidi.levels[start].is_rtl(), segment));
    }
    let leading = graphemes.iter().find_map(|grapheme| grapheme.2);
    let mut before = leading;
    for grapheme in &mut graphemes {
        match grapheme.2 {
            Some(script) => before = Some(script),
            None => grapheme.2 = before,
        }
    }
    let mut runs = Vec::<Run>::new();
    for (index, &(start, font, script, rtl, segment)) in graphemes.iter().enumerate() {
        let end = graphemes
            .get(index + 1)
            .map_or(paragraph.len(), |next| next.0);
        match runs.last_mut() {
            Some(run)
                if run.font == font
                    && run.script == script
                    && run.rtl == rtl
                    && run.segment == segment =>
            {
                run.range.end = end;
            }
            _ => runs.push(Run {
                range: start..end,
                font,
                script,
                rtl,
                segment,
            }),
        }
    }
    runs
}

fn shaping_script(script: Script) -> Option<rustybuzz::Script> {
    let code: [u8; 4] = script.short_name().as_bytes().try_into().ok()?;
    rustybuzz::Script::from_iso15924_tag(ttf_parser::Tag::from_bytes(&code))
}

/// Shapes each run with surrounding text as context, returning glyphs in logical order.
pub(crate) fn shape_paragraph(
    faces: &Faces<'_>,
    paragraph: &str,
    bidi: &ParagraphBidiInfo<'_>,
    shaping: &runs::Shaping,
    segments: &[ShapeSegment],
    policy: EmojiPolicy,
) -> Vec<ShapedGlyph> {
    let mut glyphs = Vec::new();
    for run in itemize(faces, paragraph, bidi, segments, &shaping.orders, policy) {
        let look = segments[run.segment].look;
        shape_run(faces, paragraph, &run, shaping, look, &mut glyphs);
    }
    glyphs
}

pub(crate) fn hyphen(faces: &Faces<'_>, shaping: &runs::Shaping, look: u16) -> Vec<ShapedGlyph> {
    let mut glyphs = Vec::new();
    let found = shaping.orders[usize::from(look)].iter().find_map(|&font| {
        ["\u{2010}", "-"]
            .into_iter()
            .find(|hyphen| faces.covers(font, hyphen))
            .map(|hyphen| (font, hyphen))
    });
    if let Some((font, text)) = found {
        let run = Run {
            range: 0..text.len(),
            font,
            script: None,
            rtl: false,
            segment: 0,
        };
        shape_run(faces, text, &run, shaping, look, &mut glyphs);
    }
    glyphs
}

fn shape_run(
    faces: &Faces<'_>,
    paragraph: &str,
    run: &Run,
    shaping: &runs::Shaping,
    look: u16,
    glyphs: &mut Vec<ShapedGlyph>,
) {
    let look = &shaping.looks[usize::from(look)];
    let font_size = look.size;
    // CSS Text 3: letter spacing disables optional ligatures only.
    let features = if look.spacing == 0.0 && !shaping.separate_characters {
        Vec::new()
    } else {
        [b"liga", b"clig", b"dlig", b"hlig"]
            .map(|tag| rustybuzz::Feature::new(ttf_parser::Tag::from_bytes(tag), 0, ..))
            .to_vec()
    };
    let shear = look.style != FontStyle::Normal && !faces.slanted(run.font);
    let bold = look.synthesize_bold && look.weight >= 600 && faces.light(run.font);
    let face = faces.shaper(run.font);
    let units = faces.units_per_em(run.font);
    let mut buffer = UnicodeBuffer::new();
    let joins = run.script.is_some_and(is_cursive_script);
    for (at, character) in paragraph[run.range.clone()].char_indices() {
        // HarfBuzz ligates over U+00AD, not over U+200C.
        let shaped = if character == SOFT_HYPHEN && !joins {
            '\u{200c}'
        } else {
            character
        };
        buffer.add(
            shaped,
            u32::try_from(at).expect("text is at most 2^32 bytes"),
        );
    }
    buffer.set_pre_context(&paragraph[..run.range.start]);
    buffer.set_post_context(&paragraph[run.range.end..]);
    buffer.set_direction(if run.rtl {
        Direction::RightToLeft
    } else {
        Direction::LeftToRight
    });
    match run.script.and_then(shaping_script) {
        Some(script) => buffer.set_script(script),
        None => buffer.guess_segment_properties(),
    }
    let shaped = rustybuzz::shape(face, &features, buffer);
    let first = glyphs.len();
    for (info, position) in shaped.glyph_infos().iter().zip(shaped.glyph_positions()) {
        #[allow(clippy::cast_precision_loss)]
        glyphs.push(ShapedGlyph {
            font: run.font,
            // AAT `morx` substitutions may name a missing glyph; draw it as `.notdef`.
            glyph_index: u16::try_from(info.glyph_id)
                .ok()
                .filter(|&glyph| glyph < face.number_of_glyphs())
                .unwrap_or(0),
            cluster: run.range.start + usize::try_from(info.cluster).unwrap_or(0),
            advance: position.x_advance as f32 * font_size / units,
            x_offset: position.x_offset as f32 * font_size / units,
            y_offset: position.y_offset as f32 * font_size / units,
            size: font_size,
            shear,
            bold,
        });
    }
    // RTL runs come back in visual order; line breaking needs logical order.
    if run.rtl {
        glyphs[first..].reverse();
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct ShapedGlyph {
    pub(crate) font: usize,
    pub(crate) glyph_index: u16,
    /// Byte offset in the paragraph.
    pub(crate) cluster: usize,
    pub(crate) advance: f32,
    /// Shaper offset from the pen position in pixels, y up.
    pub(crate) x_offset: f32,
    pub(crate) y_offset: f32,
    pub(crate) size: f32,
    pub(crate) shear: bool,
    pub(crate) bold: bool,
}

/// Glyphs a line never splits.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Cluster {
    pub(crate) glyphs: Range<usize>,
    /// Byte offset in the paragraph.
    pub(crate) start: usize,
    /// Advance including letter spacing.
    pub(crate) width: f32,
    /// Letter spacing included in `width`.
    pub(crate) spacing: f32,
    /// Only hanging spaces.
    pub(crate) hangs: bool,
    /// UAX #14 allows a break before it.
    pub(crate) break_before: bool,
    pub(crate) hyphen_advance: f32,
    pub(crate) size: f32,
    pub(crate) look: u16,
}

/// Groups glyphs into clusters with UAX #14 break opportunities, tailored so Korean breaks
/// between words rather than between Hangul characters. Cursive clusters get no letter spacing.
pub(crate) fn clusters(
    glyphs: &[ShapedGlyph],
    paragraph: &str,
    shaping: &runs::Shaping,
    look_of: impl Fn(usize) -> u16,
) -> Vec<Cluster> {
    let mut opportunities = break_opportunities(paragraph).peekable();
    let mut clusters = Vec::<Cluster>::new();
    for (index, glyph) in glyphs.iter().enumerate() {
        match clusters.last_mut() {
            Some(cluster) if cluster.start == glyph.cluster => {
                cluster.glyphs.end = index + 1;
                cluster.width += glyph.advance;
            }
            _ => clusters.push(Cluster {
                glyphs: index..index + 1,
                start: glyph.cluster,
                width: glyph.advance,
                spacing: 0.0,
                hangs: false,
                break_before: false,
                hyphen_advance: 0.0,
                size: glyph.size,
                look: look_of(glyph.cluster),
            }),
        }
    }
    for index in 0..clusters.len() {
        let start = clusters[index].start;
        let end = clusters
            .get(index + 1)
            .map(|next| next.start)
            .filter(|&end| end > start)
            .unwrap_or_else(|| {
                paragraph[start..]
                    .chars()
                    .next()
                    .map_or(start, |character| start + character.len_utf8())
            });
        clusters[index].hangs = paragraph[start..end].chars().all(hangs);
        let letter_spacing = shaping.looks[usize::from(clusters[index].look)].spacing;
        if letter_spacing != 0.0
            && !paragraph[start..end].starts_with(SOFT_HYPHEN)
            && !is_cursive(&paragraph[start..end])
        {
            clusters[index].spacing = letter_spacing;
            clusters[index].width += letter_spacing;
        }
        let mut found = false;
        while let Some(&at) = opportunities.peek() {
            if at > start {
                break;
            }
            opportunities.next();
            found = true;
        }
        clusters[index].break_before = index > 0 && found;
    }
    clusters
}
