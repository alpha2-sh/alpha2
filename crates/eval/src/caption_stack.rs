//! A caption track's cues with their styles and rows.

use std::collections::BTreeMap;
use std::sync::Arc;

use alpha2_model::{CaptionCue, Captions, StackedCue, TextStyle, stack_cues};
use alpha2_time::MediaTime;

/// The cues one caption track shows, in start order, each with its style and its row among the
/// cues shown with it.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptionStack {
    cues: Arc<[CaptionCue]>,
    style: TextStyle,
    named_styles: BTreeMap<String, TextStyle>,
    stacked: Vec<StackedCue>,
    latest_ends: Vec<MediaTime>,
}

impl CaptionStack {
    pub(crate) fn new(captions: &Captions, cues: Arc<[CaptionCue]>) -> Self {
        let latest_ends = cues
            .iter()
            .scan(MediaTime(i64::MIN), |latest, cue| {
                *latest = (*latest).max(cue.timeline_range.end());
                Some(*latest)
            })
            .collect();
        Self {
            style: captions.style.clone(),
            named_styles: captions
                .styles
                .iter()
                .map(|(name, patch)| (name.clone(), patch.apply(&captions.style)))
                .collect(),
            stacked: stack_cues(captions, &cues),
            latest_ends,
            cues,
        }
    }

    /// The cues, in start order.
    #[must_use]
    pub const fn cues(&self) -> &Arc<[CaptionCue]> {
        &self.cues
    }

    /// The row of each cue of [`Self::cues`] and the lower cues it stands past.
    #[must_use]
    pub fn stacked(&self) -> &[StackedCue] {
        &self.stacked
    }

    /// The track's style with `cue`'s (or else its speaker's) named style patch applied.
    #[must_use]
    pub fn style_of(&self, cue: &CaptionCue) -> &TextStyle {
        cue.style
            .as_deref()
            .or(cue.speaker.as_deref())
            .and_then(|name| self.named_styles.get(name))
            .unwrap_or(&self.style)
    }

    pub(crate) fn shown_at(&self, time: MediaTime) -> Vec<usize> {
        let started = self
            .cues
            .partition_point(|cue| cue.timeline_range.start() <= time);
        let mut shown = (0..started)
            .rev()
            .take_while(|&index| self.latest_ends[index] > time)
            .filter(|&index| self.cues[index].timeline_range.contains(time))
            .collect::<Vec<_>>();
        shown.reverse();
        shown
    }
}
