//! Caption cues built from a `words` data set.

use alpha2_model::{
    CaptionCue, Captions, DataAnchor, DataValues, DataWord, MAX_DATA_WORDS, MAX_DERIVED_CUES,
    ModelError, Project, TimeMap, TrackId, end_cues_where_the_next_starts, group_words,
};
use alpha2_time::MediaTime;
use std::collections::BTreeMap;

/// Returns the ordered, disjoint cues for a caption track (explicit cues or words grouped from
/// `from_words` in timeline time).
///
/// Source-anchored words map through each forward, loop, or curve clip on the target track,
/// clipped per clip and monotonic time stretch so cues never span cuts.
///
/// # Errors
/// Returns [`ModelError::TooManyDerivedCues`] if mapped words exceed
/// [`alpha2_model::MAX_DATA_WORDS`] or grouped cues exceed [`MAX_DERIVED_CUES`].
pub fn caption_cues(
    project: &Project,
    track: &TrackId,
    captions: &Captions,
) -> Result<Vec<CaptionCue>, ModelError> {
    let too_many = || ModelError::TooManyDerivedCues {
        track: track.clone(),
    };
    let Some(from) = &captions.from_words else {
        return Ok(captions.cues.clone());
    };
    let Some(set) = project.data.iter().find(|set| set.id == from.data) else {
        return Ok(Vec::new());
    };
    let DataValues::Words(words) = &set.values else {
        return Ok(Vec::new());
    };
    let source = match &set.anchor {
        DataAnchor::Timeline => {
            let cues = group_words(words, from.max_chars);
            return if cues.len() > MAX_DERIVED_CUES {
                Err(too_many())
            } else {
                Ok(cues)
            };
        }
        DataAnchor::Source { source_id } => source_id,
    };
    let Some(words_track) = project
        .timeline
        .tracks
        .iter()
        .find(|candidate| Some(&candidate.id) == from.track.as_ref())
    else {
        return Ok(Vec::new());
    };
    let mut clips = words_track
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
    clips.sort_by_key(|clip| clip.timeline_range.start());
    let rate = project.settings.frame_rate;
    let mut cues: Vec<CaptionCue> = Vec::new();
    let mut mapped_words = 0_usize;
    for clip in clips {
        let Some(times) =
            crate::ClipTimes::new(clip.timeline_range, clip.source_range, &clip.time_map, rate)
        else {
            continue;
        };
        let mut passes: BTreeMap<usize, Vec<DataWord>> = BTreeMap::new();
        for word in words {
            let middle =
                MediaTime(word.start.ticks() + (word.end.ticks() - word.start.ticks()) / 2);
            if !clip.source_range.contains(middle) {
                continue;
            }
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
            cues.extend(group_words(&held, from.max_chars));
            if cues.len() > MAX_DERIVED_CUES {
                return Err(too_many());
            }
        }
    }
    cues.sort_by_key(|cue| cue.timeline_range.start());
    end_cues_where_the_next_starts(&mut cues);
    Ok(cues)
}
