use crate::ActiveAudioClip;
use crate::joins::KeyedSpan;
use alpha2_model::{Animated, AudioEffect, AudioProperties, Clip, ClipId, Keyframe, TimeMap};
use alpha2_time::{MediaTime, TimeRange};

const ROUNDED_CUTS_TICKS: i128 = 32;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SoundRun {
    parts: Vec<SoundPart>,
    reads: Vec<SoundRead>,
    chains: Vec<SoundChain>,
}

#[derive(Clone, Debug, PartialEq)]
struct SoundPart {
    clip: ClipId,
    timeline_range: TimeRange,
    read: usize,
    chain: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct SoundRead {
    first_clip: ClipId,
    timeline_range: TimeRange,
    source_range: TimeRange,
    time_map: TimeMap,
}

#[derive(Clone, Debug, PartialEq)]
struct SoundChain {
    first: usize,
    end: usize,
    effects: Vec<AudioEffect>,
}

/// A clip among the joined clips of its track whose sound it continues or that continue its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JoinedSound<'a> {
    run: &'a SoundRun,
    at: usize,
}

impl<'a> JoinedSound<'a> {
    pub(crate) const fn new(run: &'a SoundRun, at: usize) -> Self {
        Self { run, at }
    }

    fn part(self) -> &'a SoundPart {
        &self.run.parts[self.at]
    }

    fn chain(self) -> &'a SoundChain {
        &self.run.chains[self.part().chain]
    }

    /// The clip before whose effects run on into this one, if its effects do.
    #[must_use]
    pub fn effects_go_on_from(self) -> Option<&'a ClipId> {
        (self.chain().first < self.at).then(|| &self.run.parts[self.at - 1].clip)
    }

    /// The clip after that this clip's effects run on into, if they do.
    #[must_use]
    pub fn effects_go_on_into(self) -> Option<&'a ClipId> {
        (self.at + 1 < self.chain().end).then(|| &self.run.parts[self.at + 1].clip)
    }

    /// The first of the clips whose effects run as one chain with this clip's.
    #[must_use]
    pub fn first_of_effects(self) -> &'a ClipId {
        &self.run.parts[self.chain().first].clip
    }

    /// The effects of that chain, with the keyframes of all its clips.
    #[must_use]
    pub fn effects(self) -> &'a [AudioEffect] {
        &self.chain().effects
    }

    /// The end of the last clip of that chain.
    #[must_use]
    pub fn effects_end(self) -> MediaTime {
        self.run.parts[self.chain().end - 1].timeline_range.end()
    }

    pub(crate) fn read(self) -> (TimeRange, TimeRange, &'a TimeMap) {
        let read = &self.run.reads[self.part().read];
        (read.timeline_range, read.source_range, &read.time_map)
    }

    pub(crate) fn clips_read_from_here_on(
        self,
        clip: ActiveAudioClip<'a>,
    ) -> impl Iterator<Item = ActiveAudioClip<'a>> + use<'a> {
        self.run.reads[self.part().read..]
            .iter()
            .map(move |read| ActiveAudioClip {
                clip_id: &read.first_clip,
                timeline_range: read.timeline_range,
                source_range: read.source_range,
                time_map: &read.time_map,
                joined: None,
                ..clip
            })
    }
}

impl SoundRun {
    pub(crate) fn clips(&self) -> impl Iterator<Item = &ClipId> {
        self.parts.iter().map(|part| &part.clip)
    }

    pub(crate) fn of_joined(clips: &[&Clip]) -> Vec<Self> {
        clips
            .chunk_by(|earlier, later| reads_alike(&earlier.audio, &later.audio))
            .filter(|clips| clips.len() > 1)
            .map(Self::new)
            .collect()
    }

    fn new(clips: &[&Clip]) -> Self {
        let mut reads: Vec<OpenRead> = Vec::new();
        let mut chains: Vec<SoundChain> = Vec::new();
        let mut parts = Vec::with_capacity(clips.len());
        for (at, clip) in clips.iter().enumerate() {
            if !reads.last_mut().is_some_and(|read| read.take(clip)) {
                reads.push(OpenRead::of(clip));
            }
            let chain = chains.last_mut();
            let joined = chain.and_then(|chain| {
                let (before, shown) = (clips[at - 1], from_start_to_end(clips[chain.first], clip)?);
                let shown = TimeRange::new(shown.start(), before.timeline_range.end()).ok()?;
                let effects = effects_going_on((before, &chain.effects, shown), clip)?;
                chain.end = at + 1;
                chain.effects = effects;
                Some(())
            });
            if joined.is_none() {
                chains.push(SoundChain {
                    first: at,
                    end: at + 1,
                    effects: clip.audio.effects.clone(),
                });
            }
            parts.push(SoundPart {
                clip: clip.id.clone(),
                timeline_range: clip.timeline_range,
                read: reads.len() - 1,
                chain: chains.len() - 1,
            });
        }
        Self {
            parts,
            reads: reads.into_iter().map(|open| open.read).collect(),
            chains,
        }
    }
}

fn reads_alike(earlier: &AudioProperties, later: &AudioProperties) -> bool {
    earlier.stream == later.stream
        && earlier.channel_map == later.channel_map
        && earlier.preserve_pitch == later.preserve_pitch
        && earlier.pitch_cents.to_bits() == later.pitch_cents.to_bits()
}

fn from_start_to_end(first: &Clip, last: &Clip) -> Option<TimeRange> {
    TimeRange::new(first.timeline_range.start(), last.timeline_range.end()).ok()
}

struct OpenRead {
    read: SoundRead,
    slopes: Slopes,
}

impl OpenRead {
    fn of(clip: &Clip) -> Self {
        let read = SoundRead {
            first_clip: clip.id.clone(),
            timeline_range: clip.timeline_range,
            source_range: clip.source_range,
            time_map: clip.time_map.clone(),
        };
        let mut slopes = Slopes::any();
        slopes.pass_by(run_over(read.timeline_range), run_over(read.source_range));
        Self { read, slopes }
    }

    fn take(&mut self, clip: &Clip) -> bool {
        self.joined_with(clip)
            .map(|(read, slopes)| *self = Self { read, slopes })
            .is_some()
    }

    fn joined_with(&self, clip: &Clip) -> Option<(SoundRead, Slopes)> {
        let (first, next) = (self.read.source_range, clip.source_range);
        let timeline_range =
            TimeRange::new(self.read.timeline_range.start(), clip.timeline_range.end()).ok()?;
        let mut slopes = self.slopes;
        let (source_range, time_map) = match (&self.read.time_map, &clip.time_map) {
            (TimeMap::Forward, TimeMap::Forward) => (
                TimeRange::new(first.start(), next.end()).ok()?,
                TimeMap::Forward,
            ),
            (TimeMap::Reverse, TimeMap::Reverse) => (
                TimeRange::new(next.start(), first.end()).ok()?,
                TimeMap::Reverse,
            ),
            (TimeMap::Curve { .. }, TimeMap::Curve { .. }) => (
                first,
                joined_curve((&self.read.time_map, self.read.timeline_range), clip)?,
            ),
            (earlier, later) if earlier == later => (first, earlier.clone()),
            _ => return None,
        };
        if matches!(time_map, TimeMap::Forward | TimeMap::Reverse) {
            let (time, source) = (run_over(timeline_range), run_over(source_range));
            if !slopes.allow(time, source) {
                return None;
            }
            slopes.pass_by(time, source);
        }
        let read = SoundRead {
            first_clip: self.read.first_clip.clone(),
            timeline_range,
            source_range,
            time_map,
        };
        Some((read, slopes))
    }
}

fn run_over(range: TimeRange) -> i128 {
    i128::from(range.end().ticks()) - i128::from(range.start().ticks())
}

#[derive(Clone, Copy)]
struct Slopes {
    least: Option<(i128, i128)>,
    most: Option<(i128, i128)>,
}

impl Slopes {
    const fn any() -> Self {
        Self {
            least: None,
            most: None,
        }
    }

    fn allow(self, time: i128, source: i128) -> bool {
        self.least
            .is_none_or(|(rise, over)| rise * time <= source * over)
            && self
                .most
                .is_none_or(|(rise, over)| source * over <= rise * time)
    }

    fn pass_by(&mut self, time: i128, source: i128) {
        let (least, most) = (
            (source - ROUNDED_CUTS_TICKS, time),
            (source + ROUNDED_CUTS_TICKS, time),
        );
        if self
            .least
            .is_none_or(|(rise, over)| rise * least.1 < least.0 * over)
        {
            self.least = Some(least);
        }
        if self
            .most
            .is_none_or(|(rise, over)| most.0 * over < rise * most.1)
        {
            self.most = Some(most);
        }
    }
}

fn joined_curve((earlier, shown): (&TimeMap, TimeRange), later: &Clip) -> Option<TimeMap> {
    let earlier = KeyedSpan::of_curve(earlier, shown)?;
    let later = KeyedSpan::of_curve(&later.time_map, later.timeline_range)?;
    Some(TimeMap::Curve {
        keyframes: earlier.joined_keys(&later)?,
        before: earlier.ends.0,
        after: earlier.ends.1,
    })
}

fn effects_going_on(
    (before, effects, shown): (&Clip, &[AudioEffect], TimeRange),
    clip: &Clip,
) -> Option<Vec<AudioEffect>> {
    let (earlier, later) = (&before.audio, &clip.audio);
    let sounds_through = !later.effects.is_empty()
        && earlier.is_audible()
        && later.is_audible()
        && earlier.fade_out.ticks() <= 0
        && later.fade_in.ticks() <= 0
        && effects.len() == later.effects.len();
    if !sounds_through {
        return None;
    }
    effects
        .iter()
        .zip(&later.effects)
        .map(|(earlier, later)| joined_effect((earlier, shown), (later, clip.timeline_range)))
        .collect()
}

fn joined_effect(
    (earlier, shown): (&AudioEffect, TimeRange),
    (later, next_shown): (&AudioEffect, TimeRange),
) -> Option<AudioEffect> {
    if earlier == later {
        return Some(earlier.clone());
    }
    let mut values = Vec::new();
    later.for_each_param(&mut |param| values.push(param.value));
    let mut joined = earlier.clone();
    let mut values = values.into_iter();
    let mut agree = true;
    joined.for_each_param_mut(&mut |param| {
        let value = values
            .next()
            .and_then(|later| joined_animation((param.value, shown), (later, next_shown)));
        match value {
            Some(value) => *param.value = value,
            None => agree = false,
        }
    });
    if !agree || values.next().is_some() {
        return None;
    }
    let mut next = later.clone();
    let mut given = Vec::new();
    joined.for_each_param(&mut |param| given.push(param.value.clone()));
    let mut given = given.into_iter();
    next.for_each_param_mut(&mut |param| {
        if let Some(value) = given.next() {
            *param.value = value;
        }
    });
    (next == joined).then_some(joined)
}

fn joined_animation<'a>(
    (earlier, shown): (&'a Animated<f32>, TimeRange),
    (later, next_shown): (&'a Animated<f32>, TimeRange),
) -> Option<Animated<f32>> {
    if earlier == later {
        return Some(earlier.clone());
    }
    let span = |animation: &'a Animated<f32>, shown| -> Option<KeyedSpan<'a, Keyframe<f32>>> {
        let Animated::Keyframes {
            keyframes,
            before,
            after,
        } = animation
        else {
            return None;
        };
        Some(KeyedSpan {
            keys: keyframes,
            ends: (*before, *after),
            shown,
        })
    };
    let (earlier, later) = (span(earlier, shown)?, span(later, next_shown)?);
    Some(Animated::Keyframes {
        keyframes: earlier.joined_keys(&later)?,
        before: earlier.ends.0,
        after: earlier.ends.1,
    })
}
