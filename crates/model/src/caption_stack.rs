//! Rows for the cues a caption track shows at once.

use alpha2_time::MediaTime;

use crate::{CaptionCue, Captions, Vec2};

/// Most cues one caption track shows at once.
pub const MAX_CUES_AT_ONCE: usize = 256;

/// Where a cue stands among the cues of its track that are shown with it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StackedCue {
    /// The first row no other cue of its place held when it started; it keeps it to its end. Row
    /// 0 is where the cue's style puts it.
    pub row: usize,
    /// Indexes of the cues in lower rows of its place that are shown with it at any moment. Its
    /// text stands past all of them.
    pub over: Vec<u32>,
}

/// Stacks `cues`, the cues `captions` shows in start order: one [`StackedCue`] for each.
///
/// Cues whose styles have the same `position` and `anchor` share a place and its rows; cues of
/// other places do not know each other.
#[must_use]
pub fn stack_cues(captions: &Captions, cues: &[CaptionCue]) -> Vec<StackedCue> {
    struct Held {
        cue: usize,
        end: MediaTime,
    }
    let mut stacked = vec![StackedCue::default(); cues.len()];
    let mut places = Vec::<([u32; 4], Vec<Option<Held>>)>::new();
    for (index, cue) in cues.iter().enumerate() {
        let key = place_of(captions, cue);
        let at = places
            .iter()
            .position(|(held, _)| *held == key)
            .unwrap_or_else(|| {
                places.push((key, Vec::new()));
                places.len() - 1
            });
        let rows = &mut places[at].1;
        for row in &mut *rows {
            if row
                .as_ref()
                .is_some_and(|held| held.end <= cue.timeline_range.start())
            {
                *row = None;
            }
        }
        while rows.last().is_some_and(Option::is_none) {
            rows.pop();
        }
        let own = rows.iter().position(Option::is_none).unwrap_or(rows.len());
        for (row, held) in rows.iter().enumerate() {
            let Some(held) = held else { continue };
            let (upper, lower) = if row < own {
                (index, held.cue)
            } else {
                (held.cue, index)
            };
            stacked[upper].over.extend(u32::try_from(lower).ok());
        }
        stacked[index].row = own;
        let held = Some(Held {
            cue: index,
            end: cue.timeline_range.end(),
        });
        match rows.get_mut(own) {
            Some(row) => *row = held,
            None => rows.push(held),
        }
    }
    stacked
}

fn place_of(captions: &Captions, cue: &CaptionCue) -> [u32; 4] {
    let patch = captions.cue_patch(cue);
    let position = patch
        .and_then(|patch| patch.position)
        .unwrap_or(captions.style.position);
    let anchor = patch
        .and_then(|patch| patch.anchor)
        .unwrap_or(captions.style.anchor);
    let bits = |Vec2 { x, y }: Vec2| [x + 0.0, y + 0.0].map(f32::to_bits);
    let ([x, y], [across, down]) = (bits(position), bits(anchor));
    [x, y, across, down]
}

/// The earliest start at which more than [`MAX_CUES_AT_ONCE`] of `cues`, sorted by start, are
/// shown.
#[must_use]
pub fn time_of_too_many_at_once(cues: &[CaptionCue]) -> Option<MediaTime> {
    let mut ends = cues
        .iter()
        .map(|cue| cue.timeline_range.end())
        .collect::<Vec<_>>();
    ends.sort_unstable();
    let mut ended = 0;
    cues.iter().enumerate().find_map(|(index, cue)| {
        let start = cue.timeline_range.start();
        while ends.get(ended).is_some_and(|end| *end <= start) {
            ended += 1;
        }
        (index + 1 - ended > MAX_CUES_AT_ONCE).then_some(start)
    })
}

#[cfg(test)]
#[path = "caption_stack_tests.rs"]
mod tests;
