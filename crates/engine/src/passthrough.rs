//! Whether an export range is its sources' pictures, untouched.
//!
//! Copying compressed packets is correct only when rendering would reproduce those pictures
//! exactly: opaque clips tiling the range at their own size and speed with nothing else drawn.
//! This checks the project alone; the native host still checks the files (codec, frame grid,
//! keyframes, color tags, bitstream compatibility across joins).
//!
//! The check is conservative: anything that could change a pixel or frame timing refuses, even an
//! identity-valued keyframe track, and the refusal names the cause. Audio never refuses; it is
//! classified for the host to copy or encode.
//!
//! It uses the renderer's own predicates: [`alpha2_model::Timeline::matte_sources`],
//! [`alpha2_model::AudioRouting::liveness`] and [`alpha2_model::AudioProperties::is_audible`].

use alpha2_media::SourceId;
use alpha2_model::{
    Animated, Clip, ClipBlendMode, ClipId, MediaKind, Project, TimeMap, Track, TrackKind, Vec2,
};
use alpha2_time::{MediaTime, TimeRange};

/// What an export range copies: its segments in timeline order, and its audio.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PassthroughPlan {
    /// The clips that tile the range, one after another.
    pub segments: Vec<PassthroughSegment>,
    /// What the export's audio is over the range.
    pub audio: PassthroughAudio,
}

/// One clip's share of a copied range.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PassthroughSegment {
    /// The clip whose source is copied.
    pub clip_id: ClipId,
    /// The source copied.
    pub source_id: SourceId,
    /// The part of the export range this clip shows.
    pub timeline_range: TimeRange,
    /// The source interval shown there.
    pub source_range: TimeRange,
}

impl PassthroughSegment {
    /// The source time shown at timeline time `time`, inside this segment.
    #[must_use]
    pub fn source_time(&self, time: MediaTime) -> MediaTime {
        MediaTime::from_ticks(
            self.source_range.start().ticks()
                + (time.ticks() - self.timeline_range.start().ticks()),
        )
    }
}

/// What an export's audio is over a copied range: copied too, or encoded from the mix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PassthroughAudio {
    /// The export carries no audio.
    Absent,
    /// One copied clip's unprocessed audio is the whole mix, so its packets can be copied.
    Untouched,
    /// A mix the engine renders (several clips, any processing, or silence); the reason says
    /// which.
    Mixed(String),
}

/// Whether `range` of `project` shows its sources untouched.
///
/// `range` is the export's effective range, already on the frame grid.
/// `include_audio` is whether the export carries audio.
///
/// # Errors
/// Names the first thing in the project that rendering would change.
pub fn passthrough_plan(
    project: &Project,
    range: TimeRange,
    include_audio: bool,
) -> Result<PassthroughPlan, String> {
    let clips = tiling_clips(project, range)?;
    let mattes = project.timeline.matte_sources();
    let mut segments = Vec::with_capacity(clips.len());
    for &(_, clip) in &clips {
        let source = project
            .sources
            .iter()
            .find(|source| source.id == clip.source_id)
            .ok_or_else(|| format!("clip {} has no source", clip.id))?;
        shows_source_untouched(clip, source)?;
        if mattes.contains(&clip.id) {
            return Err(format!(
                "clip {} is another clip's matte, which is never drawn itself",
                clip.id
            ));
        }
        let timeline_range = TimeRange::new(
            clip.timeline_range.start().max(range.start()),
            clip.timeline_range.end().min(range.end()),
        )
        .map_err(|error| {
            format!(
                "clip {}'s share of the range is invalid: {error:?}",
                clip.id
            )
        })?;
        let offset = timeline_range.start().ticks() - clip.timeline_range.start().ticks();
        let source_start = clip.source_range.start().ticks().saturating_add(offset);
        let source_range = TimeRange::new(
            MediaTime::from_ticks(source_start),
            MediaTime::from_ticks(
                source_start.saturating_add(timeline_range.duration().map_or(0, MediaTime::ticks)),
            ),
        )
        .map_err(|error| format!("the copied source interval is invalid: {error:?}"))?;
        segments.push(PassthroughSegment {
            clip_id: clip.id.clone(),
            source_id: clip.source_id.clone(),
            timeline_range,
            source_range,
        });
    }
    let audio = if include_audio {
        mix_over(project, range, &clips)
    } else {
        PassthroughAudio::Absent
    };
    Ok(PassthroughPlan { segments, audio })
}

fn mix_over(project: &Project, range: TimeRange, tiling: &[(&Track, &Clip)]) -> PassthroughAudio {
    let heard = heard_clips(project, range);
    let copied = |clip: &Clip| tiling.iter().any(|(_, tiled)| tiled.id == clip.id);
    if heard.is_empty() {
        return PassthroughAudio::Mixed(
            "nothing in the range is heard, so the mix is silence".to_owned(),
        );
    }
    if let Some((track, clip)) = heard.iter().find(|(_, clip)| !copied(clip)) {
        return PassthroughAudio::Mixed(format!(
            "clip {} on track {} is heard in the range too",
            clip.id, track.id
        ));
    }
    match (&heard[..], tiling) {
        ([(track, clip)], [_]) => heard_untouched(project, track, clip)
            .map_or_else(PassthroughAudio::Mixed, |()| PassthroughAudio::Untouched),
        _ => PassthroughAudio::Mixed("the range's audio joins more than one clip".to_owned()),
    }
}

/// Clips whose sound reaches the mix over `range`, including earlier clips on buses whose
/// effects can ring past the clip's end.
fn heard_clips(project: &Project, range: TimeRange) -> Vec<(&Track, &Clip)> {
    let heard = project
        .audio_routing()
        .map(|routing| routing.liveness(project).tracks)
        .unwrap_or_default();
    let audible_source = |clip: &Clip| {
        project
            .sources
            .iter()
            .any(|source| source.id == clip.source_id && source.is_audible())
    };
    project
        .timeline
        .tracks
        .iter()
        .zip(heard)
        .filter(|&(_, heard)| heard)
        .flat_map(|(track, _)| track.clips.iter().map(move |clip| (track, clip)))
        .filter(|(track, clip)| {
            let rings = !track.audio.effects.is_empty() || is_routed(track);
            let reaches = clip.timeline_range.start() < range.end()
                && (range.start() < clip.timeline_range.end() || rings);
            reaches && clip.audio.is_audible() && audible_source(clip)
        })
        .collect()
}

fn is_routed(track: &Track) -> bool {
    track.audio.output.is_some() || !track.audio.sends.is_empty()
}

/// The visual clips that tile `range`, in timeline order, with their tracks.
fn tiling_clips(project: &Project, range: TimeRange) -> Result<Vec<(&Track, &Clip)>, String> {
    let overlaps = |other: TimeRange| other.start() < range.end() && range.start() < other.end();
    let mut visual = Vec::new();
    for track in &project.timeline.tracks {
        match track.kind {
            TrackKind::Caption => {
                // Cues built from words are not resolved here, so a track with words may show text.
                if track.captions.as_ref().is_some_and(|captions| {
                    captions.from_words.is_some()
                        || captions.cues.iter().any(|cue| overlaps(cue.timeline_range))
                }) {
                    return Err(format!(
                        "caption track {} shows text in the range",
                        track.id
                    ));
                }
            }
            TrackKind::Video => {
                visual.extend(
                    track
                        .clips
                        .iter()
                        .filter(|clip| overlaps(clip.timeline_range))
                        .map(|clip| (track, clip)),
                );
            }
            TrackKind::Audio => {}
            _ => {
                return Err(format!(
                    "track {} is of a kind this check does not know",
                    track.id
                ));
            }
        }
    }
    visual.sort_by_key(|(_, clip)| clip.timeline_range.start());
    let first = visual
        .first()
        .ok_or_else(|| "no visual clip is in the range".to_owned())?;
    if first.1.timeline_range.start() > range.start() {
        return Err(format!(
            "clip {} starts after the range does, so the background would show",
            first.1.id
        ));
    }
    for pair in visual.windows(2) {
        let (before, after) = (pair[0].1, pair[1].1);
        if after.timeline_range.start() < before.timeline_range.end() {
            return Err(format!(
                "clips {} and {} are both visible at once, so the frame is a composite",
                before.id, after.id
            ));
        }
        if after.timeline_range.start() > before.timeline_range.end() {
            return Err(format!(
                "the background shows between clips {} and {}",
                before.id, after.id
            ));
        }
    }
    let last = visual.last().map_or(first.1, |(_, clip)| clip);
    if last.timeline_range.end() < range.end() {
        return Err(format!(
            "clip {} ends before the range does, so the background would show",
            last.id
        ));
    }
    for &(track, clip) in &visual {
        if track.transitions.iter().any(|transition| {
            (transition.from_clip == clip.id || transition.to_clip == clip.id)
                && overlaps(transition.timeline_range)
        }) {
            return Err(format!("clip {} is in a transition in the range", clip.id));
        }
    }
    Ok(visual)
}

/// Whether `clip` shows `source`'s pictures at their own size and speed with nothing applied.
fn shows_source_untouched(clip: &Clip, source: &alpha2_model::MediaSource) -> Result<(), String> {
    if source.kind != MediaKind::Video || source.provider.is_some() {
        return Err(format!(
            "clip {} shows a {} source, not a decoded video file",
            clip.id,
            media_kind(source.kind)
        ));
    }
    // A render honours a declared color over stream tags; a copy keeps the stream's tags.
    if source
        .color_metadata
        .is_some_and(|declared| declared != alpha2_media::ColorMetadata::EXPORT)
    {
        return Err(format!(
            "clip {}'s source declares a color other than the output's, which a render converts",
            clip.id
        ));
    }
    if clip.composition.is_some() {
        return Err(format!(
            "clip {} is shown through a composition graph",
            clip.id
        ));
    }
    if !clip.masks.is_empty() || clip.matte.is_some() {
        return Err(format!("clip {} is masked or matted", clip.id));
    }
    if clip.blend_mode != ClipBlendMode::Normal {
        return Err(format!(
            "clip {} blends with a mode other than normal",
            clip.id
        ));
    }
    let visual_identity = matches!(
        clip.visual.position,
        alpha2_model::AnimatedPoint::Constant { value } if value == Vec2::new(0.5, 0.5)
    ) && clip.visual.anchor == Vec2::new(0.5, 0.5)
        && constant(&clip.visual.scale) == Some(Vec2::new(1.0, 1.0))
        && constant(&clip.visual.rotation_degrees) == Some(0.0)
        && constant(&clip.visual.opacity) == Some(1.0)
        && clip.visual.correction.is_none();
    if !visual_identity {
        return Err(format!(
            "clip {} is moved, scaled, rotated, faded or corrected; only a constant identity transform is copied",
            clip.id
        ));
    }
    if clip.time_map != TimeMap::Forward
        || clip.source_range.duration() != clip.timeline_range.duration()
    {
        return Err(format!(
            "clip {} is retimed, reversed, frozen, or looped",
            clip.id
        ));
    }
    if !clip.frame_interpolation.is_hold() {
        return Err(format!(
            "clip {} mixes frames, which a render draws and a copy does not",
            clip.id
        ));
    }
    Ok(())
}

/// Whether the mix is `clip`'s audio alone with no processing on the way to the output. `clip`
/// is the only one heard.
fn heard_untouched(project: &Project, track: &Track, clip: &Clip) -> Result<(), String> {
    let clip_audio = &clip.audio;
    if constant(&clip_audio.gain) != Some(1.0)
        || constant(&clip_audio.pan) != Some(0.0)
        || clip_audio.fade_in.ticks() != 0
        || clip_audio.fade_out.ticks() != 0
        || !clip_audio.effects.is_empty()
    {
        return Err(format!("clip {}'s audio is processed", clip.id));
    }
    if clip_audio.stream.is_some() || clip_audio.channel_map.is_some() {
        return Err(format!(
            "clip {} plays a chosen audio stream or a channel map, not the file's default audio",
            clip.id
        ));
    }
    if constant(&track.audio.gain) != Some(1.0)
        || constant(&track.audio.pan) != Some(0.0)
        || !track.audio.effects.is_empty()
    {
        return Err(format!("track {}'s audio bus processes the clip", track.id));
    }
    if is_routed(track) {
        return Err(format!("track {} routes the clip through a bus", track.id));
    }
    let master = &project.audio;
    if constant(&master.gain) != Some(1.0) || !master.effects.is_empty() || master.limiter.is_some()
    {
        return Err("the master bus processes the mix (gain, effects, or its limiter)".to_owned());
    }
    Ok(())
}

fn constant<T: Copy>(animated: &Animated<T>) -> Option<T> {
    match animated {
        Animated::Constant { value } => Some(*value),
        Animated::Keyframes { .. } | Animated::Split { .. } | Animated::Data(_) => None,
    }
}

const fn media_kind(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Audio => "audio",
        MediaKind::Image => "image",
        MediaKind::Generated => "generated",
        MediaKind::Composition => "composition",
        MediaKind::Adjustment => "adjustment",
    }
}

#[cfg(test)]
#[path = "passthrough_tests.rs"]
mod tests;
