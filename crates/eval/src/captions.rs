//! Caption cues built from a `words` data set.

use crate::joined_span::joined_spans;
use alpha2_model::{
    CaptionCue, Captions, CaptionsFromWords, DataAnchor, DataValues, DataWord, MAX_DATA_WORDS,
    MAX_DERIVED_CUES, MAX_PROJECT_DERIVED_WORDS, ModelError, Project, SpeakerLabel, TimeMap,
    TrackId, end_cues_where_the_next_starts, group_words, time_of_too_many_at_once, words_in_cues,
};
use alpha2_time::{MediaTime, TimeRange};
use std::collections::BTreeMap;
use std::sync::Arc;

type Asked<'a> = (&'a CaptionsFromWords, Option<&'a SpeakerLabel>);

#[derive(Default)]
pub(crate) struct SharedCues<'a> {
    derived: Vec<(Asked<'a>, Arc<[CaptionCue]>)>,
    mapped_words: usize,
}

impl<'a> SharedCues<'a> {
    pub(crate) fn of_track(
        &mut self,
        project: &Project,
        track: &TrackId,
        captions: &'a Captions,
    ) -> Result<Arc<[CaptionCue]>, ModelError> {
        let label = captions.speaker_label.as_ref();
        let Some(from) = &captions.from_words else {
            return Ok(labeled(captions.cues.clone(), label));
        };
        let asked = (from, label);
        if let Some((_, cues)) = self.derived.iter().find(|(held, _)| *held == asked) {
            return Ok(Arc::clone(cues));
        }
        let (cues, words) = derived_cues(project, track, from)?;
        self.mapped_words += words;
        if self.mapped_words > MAX_PROJECT_DERIVED_WORDS {
            return Err(ModelError::TooManyDerivedCues {
                track: track.clone(),
            });
        }
        let cues = labeled(cues, label);
        self.derived.push((asked, Arc::clone(&cues)));
        Ok(cues)
    }
}

fn labeled(mut cues: Vec<CaptionCue>, label: Option<&SpeakerLabel>) -> Arc<[CaptionCue]> {
    if let Some(label) = label {
        label.apply(&mut cues);
    }
    cues.into()
}

pub(crate) struct WordsByMiddle<'a> {
    words: &'a [DataWord],
    latest_middle: Vec<MediaTime>,
}

impl<'a> WordsByMiddle<'a> {
    pub(crate) fn new(words: &'a [DataWord]) -> Self {
        let latest_middle = words
            .iter()
            .scan(MediaTime(i64::MIN), |latest, word| {
                *latest = (*latest).max(middle(word));
                Some(*latest)
            })
            .collect();
        Self {
            words,
            latest_middle,
        }
    }

    pub(crate) fn inside(&self, range: TimeRange) -> impl Iterator<Item = &'a DataWord> {
        let from = self
            .latest_middle
            .partition_point(|latest| *latest < range.start());
        let to = self.words.partition_point(|word| word.start < range.end());
        self.words
            .get(from..to)
            .unwrap_or_default()
            .iter()
            .filter(move |word| range.contains(middle(word)))
    }
}

fn middle(word: &DataWord) -> MediaTime {
    MediaTime(word.start.ticks() + (word.end.ticks() - word.start.ticks()) / 2)
}

/// Returns the cues of a caption track by start: its own, or words grouped from `from_words` in
/// timeline time. Cues may overlap.
///
/// Source-anchored words map through each forward, loop, or curve clip on the target track,
/// clipped per clip and monotonic time stretch so cues never span cuts. Clips that continue each
/// other, as the parts of a cut that removes nothing do, count as one.
///
/// # Errors
/// Returns [`ModelError::TooManyDerivedCues`] if mapped words exceed
/// [`alpha2_model::MAX_DATA_WORDS`] or grouped cues exceed [`MAX_DERIVED_CUES`], and
/// [`ModelError::TooManyCuesAtOnce`] if more than [`alpha2_model::MAX_CUES_AT_ONCE`] of them are
/// shown together.
pub fn caption_cues(
    project: &Project,
    track: &TrackId,
    captions: &Captions,
) -> Result<Vec<CaptionCue>, ModelError> {
    match &captions.from_words {
        Some(from) => derived_cues(project, track, from).map(|(cues, _)| cues),
        None => Ok(captions.cues.clone()),
    }
}

fn derived_cues(
    project: &Project,
    track: &TrackId,
    from: &CaptionsFromWords,
) -> Result<(Vec<CaptionCue>, usize), ModelError> {
    let too_many = || ModelError::TooManyDerivedCues {
        track: track.clone(),
    };
    let Some(set) = project.data.iter().find(|set| set.id == from.data) else {
        return Ok((Vec::new(), 0));
    };
    let DataValues::Words(words) = &set.values else {
        return Ok((Vec::new(), 0));
    };
    let source = match &set.anchor {
        DataAnchor::Timeline => {
            let cues = group_words(words, from.max_chars);
            if cues.len() > MAX_DERIVED_CUES {
                return Err(too_many());
            }
            return Ok((shown_together(track, cues)?, words.len()));
        }
        DataAnchor::Source { source_id } => source_id,
    };
    let Some(words_track) = project
        .timeline
        .tracks
        .iter()
        .find(|candidate| Some(&candidate.id) == from.track.as_ref())
    else {
        return Ok((Vec::new(), 0));
    };
    let clips = words_track
        .clips
        .iter()
        .filter(|clip| {
            &clip.source_id == source
                && matches!(
                    clip.time_map,
                    TimeMap::Forward | TimeMap::Loop { .. } | TimeMap::Curve { .. }
                )
        })
        .collect::<Vec<_>>();
    let mut spans = joined_spans(&clips);
    spans.sort_by_key(|span| span.timeline_range.start());
    let rate = project.settings.frame_rate;
    let mut cues: Vec<CaptionCue> = Vec::new();
    let mut mapped_words = 0_usize;
    let spoken = WordsByMiddle::new(words);
    for span in spans {
        let Some(times) =
            crate::ClipTimes::new(span.timeline_range, span.source_range, &span.time_map, rate)
        else {
            continue;
        };
        let mut passes: BTreeMap<usize, Vec<DataWord>> = BTreeMap::new();
        for word in spoken.inside(span.source_range) {
            let Some(ranges) = times.timeline_ranges(word.start, word.end) else {
                continue;
            };
            mapped_words += ranges.len();
            if mapped_words > MAX_DATA_WORDS {
                return Err(too_many());
            }
            for range in ranges {
                let pass = times
                    .stretches()
                    .partition_point(|stretch| stretch.to <= range.start().ticks());
                passes.entry(pass).or_default().push(DataWord {
                    start: range.start(),
                    end: range.end(),
                    ..word.clone()
                });
            }
        }
        for mut held in passes.into_values() {
            held.sort_by_key(|word| (word.start, word.end));
            cues.extend(words_in_cues(&held, from.max_chars));
            if cues.len() > MAX_DERIVED_CUES {
                return Err(too_many());
            }
        }
    }
    cues.sort_by_key(|cue| cue.timeline_range.start());
    end_cues_where_the_next_starts(&mut cues);
    Ok((shown_together(track, cues)?, mapped_words))
}

fn shown_together(track: &TrackId, cues: Vec<CaptionCue>) -> Result<Vec<CaptionCue>, ModelError> {
    match time_of_too_many_at_once(&cues) {
        Some(at) => Err(ModelError::TooManyCuesAtOnce {
            track: track.clone(),
            at_ticks: at.ticks(),
        }),
        None => Ok(cues),
    }
}
