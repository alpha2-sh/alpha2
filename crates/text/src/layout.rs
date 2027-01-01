use std::collections::HashMap;
use std::ops::Range;

use alpha2_media::{EmojiPolicy, TextAlign};
use unicode_bidi::ParagraphBidiInfo;

use crate::animated;
use crate::fonts::Faces;
use crate::outline::{Drawing, DrawingKey, drawing_key};
use crate::paint;
use crate::runs;
use crate::shaping::{
    Cluster, SOFT_HYPHEN, ShapedGlyph, clusters, hyphen, segments, shape_paragraph,
};
use crate::types::{
    BoxExtent, TextBackground, TextRasterRequest, advance, box_height, half_leading,
};

/// Where lines of sizes `sizes` (each at least the strut, the request's size) lie, CSS 2.1
/// 10.8.1 with nominal metrics: a line is the inline box of its largest size `S`, `L * S` tall
/// for line height `L`, its em box (0.8 `S` above the baseline, 0.2 below) centred in it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct LineBoxes {
    pub(crate) tops: Vec<f32>,
    pub(crate) ascents: Vec<f32>,
    pub(crate) sizes: Vec<f32>,
    pub(crate) height: f32,
}

impl LineBoxes {
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn of(sizes: &[f32], strut: f32, line_height: f32) -> Self {
        let count = u32::try_from(sizes.len()).unwrap_or(u32::MAX);
        if sizes.iter().all(|size| size.to_bits() == strut.to_bits()) {
            let advance = strut * line_height;
            let leading = half_leading(strut, line_height);
            return Self {
                tops: (0..sizes.len())
                    .map(|index| index as f32 * advance + leading)
                    .collect(),
                ascents: vec![strut * 0.8; sizes.len()],
                sizes: sizes.to_vec(),
                height: box_height(count, advance, strut),
            };
        }
        let mut tops = Vec::with_capacity(sizes.len());
        let mut top = 0.0_f32;
        for &size in sizes {
            tops.push(top + half_leading(size, line_height));
            top += size * line_height;
        }
        Self {
            tops,
            ascents: sizes.iter().map(|size| size * 0.8).collect(),
            sizes: sizes.to_vec(),
            height: mixed_height(sizes, line_height),
        }
    }
}

pub(crate) fn mixed_height(sizes: &[f32], line_height: f32) -> f32 {
    let Some((last, before)) = sizes.split_last() else {
        return 0.0;
    };
    before
        .iter()
        .fold(0.0_f32, |height, size| height + size * line_height)
        + (last * line_height).max(*last)
}

pub(crate) fn line_size(clusters: &[Cluster], strut: f32) -> f32 {
    clusters
        .iter()
        .fold(strut, |largest, cluster| largest.max(cluster.size))
}

pub(crate) fn mixed_line_limit(
    sizes: &[f32],
    line_height: f32,
    max_lines: Option<u32>,
    max_height: f32,
) -> Option<u32> {
    let by_height = (max_height > 0.0).then(|| {
        let fitting = (1..=sizes.len())
            .take_while(|&count| mixed_height(&sizes[..count], line_height) <= max_height)
            .last()
            .unwrap_or(1);
        u32::try_from(fitting).unwrap_or(u32::MAX)
    });
    match (max_lines.map(|lines| lines.max(1)), by_height) {
        (Some(count), Some(height)) => Some(count.min(height)),
        (count, height) => count.or(height),
    }
}

/// Broken and placed lines, in pixels from the layout box's top-left, y down.
pub(crate) struct Layout {
    pub(crate) lines: Vec<LaidLine>,
    /// Logical order, bytes in the normalized text.
    pub(crate) clusters: Vec<ClusterSpan>,
    pub(crate) line_count: u32,
    pub(crate) boxes: LineBoxes,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    /// The wrap width, else the widest line.
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) box_width: u32,
    pub(crate) box_height: u32,
    /// Whether the request's clamp discarded lines.
    pub(crate) truncated: bool,
}

impl Layout {
    pub(crate) fn line_boxes(&self, align: TextAlign) -> Vec<(f32, f32, f32, f32)> {
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.width > 0.0)
            .map(|(index, line)| {
                (
                    self.line_offset(line, align),
                    line.width,
                    self.line_top(index),
                    self.line_size(index),
                )
            })
            .collect()
    }

    /// Every line's box, or the one block box, for `background`'s extent, where the static
    /// layout places the lines.
    pub(crate) fn background_boxes(
        &self,
        align: TextAlign,
        background: Option<&TextBackground>,
    ) -> Vec<(f32, f32, f32, f32)> {
        match background.map(|background| background.extent) {
            Some(BoxExtent::Block) => self.block_box().into_iter().collect(),
            _ => self.line_boxes(align),
        }
    }

    /// The box over the whole layout box: the wrap width by every line's box.
    pub(crate) fn block_box(&self) -> Option<(f32, f32, f32, f32)> {
        let last = self.lines.len().checked_sub(1)?;
        let top = self.line_top(0);
        Some((
            0.0,
            self.width,
            top,
            self.line_top(last) + self.line_size(last) - top,
        ))
    }

    /// Each cluster's advance where the static layout places it.
    pub(crate) fn static_extents(&self, align: TextAlign) -> Vec<Option<(f32, f32)>> {
        let mut extents = vec![None; self.clusters.len()];
        for index in 0..self.lines.len() {
            for (cluster, extent) in self.cluster_extents(index, align) {
                extents[cluster] = Some(extent);
            }
        }
        extents
    }

    pub(crate) fn cluster_extents(
        &self,
        index: usize,
        align: TextAlign,
    ) -> HashMap<usize, (f32, f32)> {
        let line = &self.lines[index];
        let offset = self.line_offset(line, align);
        let mut extents = HashMap::<usize, (f32, f32)>::new();
        for glyph in &line.glyphs {
            let left = glyph.x + offset;
            let extent = extents.entry(glyph.cluster).or_insert((left, left));
            *extent = (extent.0.min(left), extent.1.max(left + glyph.advance));
        }
        extents
    }

    pub(crate) fn paint(
        &self,
        faces: &Faces<'_>,
        shaping: &runs::Shaping,
        align: TextAlign,
    ) -> paint::LinePaint {
        let mut paint = paint::LinePaint::default();
        for index in 0..self.lines.len() {
            let extents = self.cluster_extents(index, align);
            paint.add_line(
                faces,
                shaping,
                self,
                index,
                (
                    |cluster| extents[&cluster],
                    |cluster| extents.get(&cluster).copied(),
                ),
                |_| animated::IDENTITY_AFFINE,
            );
        }
        paint
    }

    /// Start and End follow the paragraph's direction.
    pub(crate) fn line_offset(&self, line: &LaidLine, align: TextAlign) -> f32 {
        match (align, line.rtl) {
            (TextAlign::Center, _) => (self.width - line.width) * 0.5,
            (TextAlign::Start, false) | (TextAlign::End, true) => 0.0,
            (TextAlign::End, false) | (TextAlign::Start, true) => self.width - line.width,
        }
    }

    pub(crate) fn line_top(&self, index: usize) -> f32 {
        self.boxes.tops[index]
    }

    pub(crate) fn baseline(&self, index: usize) -> f32 {
        self.boxes.tops[index] + self.boxes.ascents[index]
    }

    pub(crate) fn line_size(&self, index: usize) -> f32 {
        self.boxes.sizes[index]
    }

    /// Calls `place` with each glyph's drawing (cached in `drawings`), origin and pixels per
    /// font unit.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn each_glyph(
        &self,
        faces: &Faces<'_>,
        shaping: &runs::Shaping,
        request: &TextRasterRequest,
        drawings: &mut HashMap<DrawingKey, Drawing>,
        mut place: impl FnMut(&Drawing, [f32; 2], f32, &PositionedGlyph),
    ) {
        for (index, line) in self.lines.iter().enumerate() {
            let offset = self.line_offset(line, request.align);
            let baseline = self.baseline(index);
            for glyph in &line.glyphs {
                let key = drawing_key(shaping, glyph);
                let drawing = drawings
                    .entry(key)
                    .or_insert_with(|| Drawing::of(faces, key, request.emoji_policy));
                let scale = glyph.size / faces.units_per_em(glyph.font);
                let origin = [glyph.x + glyph.x_offset + offset, baseline - glyph.y_offset];
                place(drawing, origin, scale, glyph);
            }
        }
    }
}

pub(crate) fn include(bounds: &mut Option<[f32; 4]>, [left, top, right, bottom]: [f32; 4]) {
    let held = bounds.get_or_insert([left, top, right, bottom]);
    *held = [
        held[0].min(left),
        held[1].min(top),
        held[2].max(right),
        held[3].max(bottom),
    ];
}

pub(crate) fn grown([left, top, right, bottom]: [f32; 4], by: f32) -> [f32; 4] {
    [left - by, top - by, right + by, bottom + by]
}

pub(crate) fn grown_by([left, top, right, bottom]: [f32; 4], [x, y]: [f32; 2]) -> [f32; 4] {
    [left - x, top - y, right + x, bottom + y]
}

/// Byte range (paragraph-relative during layout, then text-relative) and line of a cluster.
#[derive(Clone, Debug)]
pub(crate) struct ClusterSpan {
    pub(crate) bytes: Range<usize>,
    pub(crate) line: usize,
    pub(crate) look: u16,
    /// The ellipsis of a cut line, with an empty range where the text was cut.
    pub(crate) ellipsis: bool,
}

pub(crate) struct LaidLine {
    /// Glyphs left to right, pens from the line's start.
    pub(crate) glyphs: Vec<PositionedGlyph>,
    /// Excludes hanging trailing spaces.
    pub(crate) width: f32,
    pub(crate) rtl: bool,
    /// Has glyphs, even if none with ink.
    pub(crate) has_glyphs: bool,
    pub(crate) size: f32,
}

/// A paragraph shaped and grouped into clusters, its lines not yet placed.
pub(crate) struct ShapedParagraph<'a> {
    pub(crate) text: &'a str,
    pub(crate) bidi: ParagraphBidiInfo<'a>,
    pub(crate) glyphs: Vec<ShapedGlyph>,
    pub(crate) clusters: Vec<Cluster>,
    hyphens: HashMap<u16, Vec<ShapedGlyph>>,
}

impl<'a> ShapedParagraph<'a> {
    /// Shapes `text` at `level`, else at the level its first strong character gives.
    pub(crate) fn new(
        faces: &Faces<'_>,
        text: &'a str,
        level: Option<unicode_bidi::Level>,
        shaping: &runs::Shaping,
        start: Option<usize>,
        policy: EmojiPolicy,
    ) -> Self {
        let look_of = |byte: usize| start.map_or(0, |start| shaping.at(start + byte));
        let bidi = ParagraphBidiInfo::new(text, level);
        let segments = segments(text, shaping, look_of);
        let glyphs = shape_paragraph(faces, text, &bidi, shaping, &segments, policy);
        let mut clusters = clusters(&glyphs, text, shaping, look_of);
        let mut hyphens = HashMap::new();
        for index in 0..clusters.len() {
            let end = clusters
                .get(index + 1)
                .map_or(text.len(), |next| next.start);
            let cluster = &mut clusters[index];
            // HarfBuzz gives the character no glyph of its own in a font without a space.
            if text
                .get(cluster.start..end)
                .is_some_and(|text| text.ends_with(SOFT_HYPHEN))
            {
                let look = cluster.look;
                let glyphs: &Vec<ShapedGlyph> = hyphens
                    .entry(look)
                    .or_insert_with(|| hyphen(faces, shaping, look));
                cluster.hyphen_advance = glyphs.iter().map(|glyph| glyph.advance).sum();
            }
        }
        Self {
            text,
            bidi,
            glyphs,
            clusters,
            hyphens,
        }
    }

    /// Places the clusters of `range` as line `line` in visual order. Their spans go to `spans`,
    /// where this paragraph's clusters are numbered from `cluster_base`.
    pub(crate) fn place(
        &self,
        range: Range<usize>,
        (cluster_base, line): (usize, usize),
        spans: &mut Vec<ClusterSpan>,
    ) -> LaidLine {
        self.push_spans(range.clone(), cluster_base, line, spans);
        let hyphen = if hyphen_width(&self.clusters, &range) > 0.0 {
            &self.hyphens[&self.clusters[range.end - 1].look]
        } else {
            [].as_slice()
        };
        self.position(range, cluster_base, hyphen)
    }

    /// [`Self::place`] for the last line a clamp keeps, shortened so `mark` fits after it within
    /// `max_width` (non-positive for any width) and ending with `mark` as one more cluster.
    pub(crate) fn place_cut(
        &self,
        range: Range<usize>,
        mark: &ShapedParagraph<'_>,
        max_width: f32,
        (cluster_base, line): (usize, usize),
        spans: &mut Vec<ClusterSpan>,
    ) -> LaidLine {
        let mark_width = advance(&mark.clusters);
        let mut end = self.cut_end(range.clone(), mark_width, max_width);
        // Spaces before the cut go with the text after it.
        while end > range.start && self.clusters[end - 1].hangs {
            end -= 1;
        }
        self.push_spans(range.start..end, cluster_base, line, spans);
        let at = self
            .clusters
            .get(end)
            .map_or(self.text.len(), |next| next.start);
        spans.push(ClusterSpan {
            bytes: at..at,
            line,
            look: 0,
            ellipsis: true,
        });
        let mut laid = self.position(range.start..end, cluster_base, &[]);
        // The letter spacing of the last kept cluster, which no longer ends the line.
        let gap = self.clusters[range.start..end]
            .last()
            .map_or(0.0, |cluster| cluster.spacing);
        let mut glyphs = mark.position(0..mark.clusters.len(), 0, &[]).glyphs;
        let shift = if laid.rtl { 0.0 } else { laid.width + gap };
        for glyph in &mut glyphs {
            glyph.cluster = cluster_base + end;
            glyph.x += shift;
        }
        if laid.rtl {
            for glyph in &mut laid.glyphs {
                glyph.x += mark_width + gap;
            }
            glyphs.append(&mut laid.glyphs);
            laid.glyphs = glyphs;
        } else {
            laid.glyphs.append(&mut glyphs);
        }
        laid.width += mark_width + gap;
        laid.has_glyphs = true;
        laid
    }

    /// Where a line holding `range` is cut so `mark_width` more fits in `max_width`: the last
    /// soft wrap opportunity (or the paragraph's end) at which it fits, else the last cluster
    /// boundary, else the line's start.
    pub(crate) fn cut_end(&self, range: Range<usize>, mark_width: f32, max_width: f32) -> usize {
        if max_width <= 0.0 {
            return range.end;
        }
        let fits = |end: usize| {
            let kept = &self.clusters[range.start..end];
            let width = kept
                .iter()
                .rposition(|cluster| !cluster.hangs)
                .map_or(0.0, |last| {
                    kept[..=last]
                        .iter()
                        .fold(0.0, |width, cluster| width + cluster.width)
                });
            width + mark_width <= max_width
        };
        let soft = |end: usize| end == self.clusters.len() || self.clusters[end].break_before;
        let ends = || (range.start + 1..=range.end).rev();
        ends()
            .find(|&end| soft(end) && fits(end))
            .or_else(|| ends().find(|&end| fits(end)))
            .unwrap_or(range.start)
    }

    pub(crate) fn push_spans(
        &self,
        range: Range<usize>,
        cluster_base: usize,
        line: usize,
        spans: &mut Vec<ClusterSpan>,
    ) {
        debug_assert_eq!(spans.len(), cluster_base + range.start);
        for index in range {
            let end = self
                .clusters
                .get(index + 1)
                .map_or(self.text.len(), |next| next.start);
            spans.push(ClusterSpan {
                bytes: self.clusters[index].start..end.max(self.clusters[index].start),
                line,
                look: self.clusters[index].look,
                ellipsis: false,
            });
        }
    }

    /// The clusters of `range` in visual order, pens from the line's start. Trailing spaces
    /// hang: no width, nothing drawn.
    pub(crate) fn position(
        &self,
        range: Range<usize>,
        cluster_base: usize,
        hyphen: &[ShapedGlyph],
    ) -> LaidLine {
        let clusters = &self.clusters;
        let glyphs = &self.glyphs;
        let has_glyphs = !range.is_empty();
        let mut end = range.end;
        while end > range.start && clusters[end - 1].hangs {
            end -= 1;
        }
        let mut line = LaidLine {
            glyphs: Vec::new(),
            width: 0.0,
            rtl: self.bidi.paragraph_level.is_rtl(),
            has_glyphs,
            size: 0.0,
        };
        if end == range.start {
            return line;
        }
        let bytes = clusters[range.start].start
            ..clusters
                .get(range.end)
                .map_or(self.text.len(), |next| next.start);
        // UAX #9 gives a soft hyphen that ends the line the paragraph's level, not its word's.
        let soft_hyphen = (!hyphen.is_empty()).then(|| bytes.end - SOFT_HYPHEN.len_utf8());
        let level_from = |byte: usize| {
            let before = || self.text[..byte].char_indices().next_back();
            (soft_hyphen == Some(byte))
                .then(before)
                .flatten()
                .map_or(byte, |(before, _)| before)
        };
        let levels = self.bidi.reordered_levels(bytes);
        let own = (range.start..end).flat_map(|index| {
            glyphs[clusters[index].glyphs.clone()]
                .iter()
                .map(move |glyph| (glyph, index, glyph.cluster))
        });
        let hyphen = hyphen
            .iter()
            .filter_map(|glyph| Some((glyph, end - 1, soft_hyphen?)));
        let logical = own
            .chain(hyphen)
            .map(|(glyph, index, byte)| (glyph, index, levels[level_from(byte)].number()))
            .collect::<Vec<_>>();
        // Letter spacing goes between visual neighbours, never after the line's last cluster.
        let mut x = 0.0_f32;
        let mut previous: Option<usize> = None;
        for index in visual_order(0..logical.len(), |index| logical[index].2) {
            let (glyph, cluster, _) = logical[index];
            if let Some(before) = previous.filter(|&before| before != cluster) {
                x += clusters[before].spacing;
            }
            previous = Some(cluster);
            line.glyphs.push(PositionedGlyph {
                font: glyph.font,
                glyph_index: glyph.glyph_index,
                cluster: cluster_base + cluster,
                advance: glyph.advance,
                x,
                x_offset: glyph.x_offset,
                y_offset: glyph.y_offset,
                size: glyph.size,
                shear: glyph.shear,
                bold: glyph.bold,
                look: clusters[cluster].look,
            });
            x += glyph.advance;
        }
        line.width = x;
        line
    }
}

/// Reorders logical-order glyphs visually per UAX #9 rule L2.
fn visual_order(range: Range<usize>, level: impl Fn(usize) -> u8) -> Vec<usize> {
    let mut order = range.collect::<Vec<_>>();
    let levels = order.iter().map(|&index| level(index)).collect::<Vec<_>>();
    let highest = levels.iter().copied().max().unwrap_or(0);
    let Some(lowest_odd) = levels.iter().copied().filter(|level| level % 2 == 1).min() else {
        return order;
    };
    let mut current = levels;
    for at_least in (lowest_odd..=highest).rev() {
        let mut start = 0;
        while start < order.len() {
            if current[start] < at_least {
                start += 1;
                continue;
            }
            let end = (start..order.len())
                .find(|&index| current[index] < at_least)
                .unwrap_or(order.len());
            order[start..end].reverse();
            current[start..end].reverse();
            start = end;
        }
    }
    order
}

fn hyphen_width(clusters: &[Cluster], range: &Range<usize>) -> f32 {
    if range.end < clusters.len() && range.len() > 1 {
        clusters[range.end - 1].hyphen_advance
    } else {
        0.0
    }
}

pub(crate) fn line_width(clusters: &[Cluster], range: &Range<usize>) -> f32 {
    advance(&clusters[range.clone()]) + hyphen_width(clusters, range)
}

/// Breaks clusters into lines no wider than `max_width` (non-positive does not wrap) at the
/// last fitting opportunity, else between clusters. Hanging spaces never overflow a line.
pub(crate) fn break_lines(clusters: &[Cluster], max_width: f32) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut x = 0.0_f32;
    // Latest break opportunity and the pen position there.
    let mut opportunity: Option<(usize, f32)> = None;
    let past_carried_soft_hyphen = |start: usize, index: usize| {
        index > start + usize::from(clusters[start].hyphen_advance > 0.0)
    };
    let before_soft_hyphen = |start: usize, index: usize| {
        if clusters[index - 1].hyphen_advance > 0.0 && index - 1 > start {
            index - 1
        } else {
            index
        }
    };
    for (index, cluster) in clusters.iter().enumerate() {
        if cluster.break_before && past_carried_soft_hyphen(start, index) {
            let hyphen = clusters[index - 1].hyphen_advance;
            if hyphen == 0.0 || x + hyphen <= max_width {
                opportunity = Some((index, x));
            }
        }
        let fits = |x: f32| x + cluster.width - cluster.spacing <= max_width;
        if max_width > 0.0 && !cluster.hangs && past_carried_soft_hyphen(start, index) && !fits(x) {
            let (end, width) = opportunity.unwrap_or_else(|| (before_soft_hyphen(start, index), x));
            lines.push(start..end);
            start = end;
            x -= width;
            opportunity = None;
            // The carried-over text is still too wide, so break again before this cluster.
            if past_carried_soft_hyphen(start, index) && !fits(x) {
                let end = before_soft_hyphen(start, index);
                lines.push(start..end);
                start = end;
                x = 0.0;
            }
        }
        x += cluster.width;
    }
    lines.push(start..clusters.len());
    lines
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct PositionedGlyph {
    pub(crate) font: usize,
    pub(crate) glyph_index: u16,
    /// Cluster index in logical order.
    pub(crate) cluster: usize,
    /// Excludes letter spacing.
    pub(crate) advance: f32,
    /// Pen position from the line's start.
    pub(crate) x: f32,
    /// Shaper offset from the pen position in pixels, y up.
    pub(crate) x_offset: f32,
    pub(crate) y_offset: f32,
    pub(crate) size: f32,
    pub(crate) shear: bool,
    pub(crate) bold: bool,
    pub(crate) look: u16,
}
