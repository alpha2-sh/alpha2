use std::collections::HashMap;

use alpha2_model::{
    AnimatedPoint, CaptionCue, Captions, Clip, Generator, StackedCue, TextStyle, Vec2,
};
use alpha2_time::{MediaTime, TimeRange};

use super::join::meets;
use super::{Context, range};
use crate::lower::CaptionBar;

impl Context<'_> {
    pub(super) fn cues_as_texts(
        &mut self,
        captions: &mut Captions,
        over: &[TimeRange],
    ) -> Vec<Vec<Clip>> {
        let meets_one = |range: TimeRange| over.iter().any(|window| meets(range, *window));
        let cues = captions.cues.iter();
        if !cues.clone().any(|cue| meets_one(cue.timeline_range)) {
            return Vec::new();
        }
        let stacked = alpha2_model::stack_cues(captions, &captions.cues);
        let bunches = bunches(&stacked);
        let mut taken = vec![false; stacked.len()];
        for (index, cue) in cues.enumerate() {
            taken[bunches[index]] |= meets_one(cue.timeline_range);
        }
        let shifts = self.shifts(captions, &stacked, |index| taken[bunches[index]]);
        for (index, shift) in shifts.iter().enumerate() {
            taken[bunches[index]] &= shift.is_some();
        }
        let mut lanes = Vec::<Vec<Clip>>::new();
        for (index, cue) in captions.cues.iter().enumerate() {
            let Some(shift) = shifts[index].filter(|_| taken[bunches[index]]) else {
                continue;
            };
            let style = captions.cue_style(cue).into_owned();
            let shift = if grows_up(&style) { -shift } else { shift };
            let source = self.generated_source(Generator::Text {
                text: cue.text.clone(),
                style: Box::new(style),
            });
            let shown = cue.timeline_range;
            let length = shown.end().ticks() - shown.start().ticks();
            let mut clip = Clip::new(self.clip_id(), source, cue.timeline_range, range(0, length));
            clip.visual.position = AnimatedPoint::Constant {
                value: Vec2::new(0.5, 0.5 + shift),
            };
            let ends = |lane: &Vec<Clip>| lane.last().map(|last| last.timeline_range.end());
            let lane = lanes
                .iter()
                .rposition(|lane| ends(lane).is_some_and(|end| end > cue.timeline_range.start()))
                .map_or(0, |below| below + 1);
            if lane == lanes.len() {
                lanes.push(Vec::new());
            }
            lanes[lane].push(clip);
        }
        let mut position = 0;
        captions.cues.retain(|_| {
            position += 1;
            !taken[bunches[position - 1]]
        });
        lanes
    }

    pub(super) fn bar_edges(&self, captions: &Captions, bar: &CaptionBar) -> Option<(f32, f32)> {
        let has_own_bar = |cue: &CaptionCue| {
            captions
                .cue_patch(cue)
                .is_some_and(|patch| patch.background.is_some())
        };
        let on_bar = captions.cues.iter().filter(|cue| !has_own_bar(cue));
        let on_bar = Captions {
            cues: on_bar.cloned().collect(),
            ..captions.clone()
        };
        if on_bar.cues.is_empty() && !captions.cues.is_empty() {
            return None;
        }
        let least = bar.least_height / 2.0;
        let (mut above, mut below) = (least, least);
        let stacked = alpha2_model::stack_cues(&on_bar, &on_bar.cues);
        let shifts = self.shifts(&on_bar, &stacked, |_| true);
        for (index, cue) in on_bar.cues.iter().enumerate() {
            let height = self.text_height(&on_bar, index, &on_bar.cue_style(cue));
            if let (Some(shift), Some(height)) = (shifts[index], height) {
                let half = height / 2.0 + bar.padding;
                above = above.max(shift + half);
                below = below.max(half - shift);
            }
        }
        Some((bar.center - above, bar.center + below))
    }

    fn shifts(
        &self,
        captions: &Captions,
        stacked: &[StackedCue],
        wanted: impl Fn(usize) -> bool,
    ) -> Vec<Option<f32>> {
        let mut heights = HashMap::<usize, Option<f32>>::new();
        let mut sides = |index: usize| {
            let style = captions.cue_style(&captions.cues[index]);
            let height = heights
                .entry(index)
                .or_insert_with(|| self.text_height(captions, index, &style));
            let (above, below) = (style.anchor.y, 1.0 - style.anchor.y);
            let (near, far) = if grows_up(&style) {
                (below, above)
            } else {
                (above, below)
            };
            height.map(|height| (near * height, far * height))
        };
        let mut shifts = vec![None::<f32>; stacked.len()];
        let mut by_row = (0..stacked.len())
            .filter(|index| wanted(*index))
            .collect::<Vec<_>>();
        by_row.sort_by_key(|index| stacked[*index].row);
        for index in by_row {
            let over = &stacked[index].over;
            shifts[index] = if over.is_empty() {
                Some(0.0)
            } else {
                let past = over.iter().try_fold(f32::NEG_INFINITY, |past, lower| {
                    let lower = *lower as usize;
                    Some(past.max(shifts[lower]? + sides(lower)?.1))
                });
                past.and_then(|past| Some(past + sides(index)?.0))
            };
        }
        shifts
    }

    #[expect(clippy::cast_precision_loss, reason = "pixels of a canvas")]
    fn text_height(&self, captions: &Captions, index: usize, style: &TextStyle) -> Option<f32> {
        let size = alpha2_layout::PictureSize::new(self.width, self.height).ok()?;
        let text = alpha2_layout::TextAt::new(&captions.cues[index].text, MediaTime::ZERO);
        let rasterizer = self.measurer.as_ref()?;
        let height = alpha2_layout::text_height(rasterizer, &text, style, size).ok()?;
        Some(height / self.height as f32)
    }
}

fn grows_up(style: &TextStyle) -> bool {
    style.anchor.y >= 0.5
}

fn bunches(stacked: &[StackedCue]) -> Vec<usize> {
    fn first(of: &mut [usize], mut index: usize) -> usize {
        while of[index] != index {
            of[index] = of[of[index]];
            index = of[index];
        }
        index
    }
    let mut of = (0..stacked.len()).collect::<Vec<_>>();
    for (index, cue) in stacked.iter().enumerate() {
        for &lower in &cue.over {
            let (a, b) = (first(&mut of, index), first(&mut of, lower as usize));
            of[a.max(b)] = a.min(b);
        }
    }
    (0..of.len()).map(|index| first(&mut of, index)).collect()
}
