//! Audio projects shared by the mixer benchmark and the allocation budget tests.

use alpha2_media::{AudioBlock, AudioBlockProvider, AudioSpan, SourceId};
use alpha2_model::{
    Animated, AudioBus, AudioEffect, AudioNodeRef, AudioSend, BusId, Clip, ClipId, EqBand,
    EqBandKind, Extrapolation, Interpolation, Keyframe, LoopMode, MasterAudio, MediaKind,
    MediaSource, Project, ProjectId, ProjectSettings, SendTap, TimeKeyframe, TimeMap, Timeline,
    Track, TrackId, TrackKind, ValueBezier,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};

/// Seconds of timeline every clip spans.
pub const SECONDS: i64 = 4;

/// A 440 Hz sine source.
pub struct Sine {
    block: AudioBlock,
}

impl Sine {
    /// A sine one second longer than every clip.
    pub fn new(rate: u32) -> Self {
        Self::lasting(rate, SECONDS + 1)
    }

    /// A sine lasting `seconds`.
    pub fn lasting(rate: u32, seconds: i64) -> Self {
        let frames = rate as usize * usize::try_from(seconds).expect("small");
        let plane = (0..frames)
            .map(|index| {
                #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
                let phase = std::f64::consts::TAU * 440.0 * index as f64 / f64::from(rate);
                #[allow(clippy::cast_possible_truncation)]
                let sample = (libm::sin(phase) * 0.1) as f32;
                sample
            })
            .collect::<Vec<_>>();
        Self {
            block: AudioBlock {
                start_sample: 0,
                sample_rate: rate,
                speakers: alpha2_media::SpeakerLayout::STEREO,
                channels: vec![plane.clone(), plane],
            },
        }
    }
}

impl AudioBlockProvider for Sine {
    fn block(
        &self,
        _source: &SourceId,
        _stream: Option<u32>,
        _start_sample: i64,
        _frames: usize,
    ) -> Option<AudioSpan<'_>> {
        Some(AudioSpan::whole(&self.block))
    }
}

/// Plays every clip at 1.25x plus `extra_ticks` of source. With zero extra ticks the fractional
/// positions repeat every four samples; any extra makes every fraction new.
pub fn retimed(mut project: Project, extra_ticks: i64) -> Project {
    let source = TimeRange::new(
        MediaTime::ZERO,
        MediaTime::from_ticks((SECONDS + 1) * TICKS_PER_SECOND + extra_ticks),
    )
    .expect("range");
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            clip.source_range = source;
        }
    }
    project
}

#[derive(Clone, Copy, Debug)]
pub enum Remap {
    Bent,
    Weighted,
    BentKept,
    ForwardKept,
    Looped,
    RepeatingLine,
}

pub fn remapped(mut project: Project, remap: Remap) -> Project {
    let length = SECONDS * TICKS_PER_SECOND;
    let tenth = TICKS_PER_SECOND / 10;
    let range =
        |ticks: i64| TimeRange::new(MediaTime::ZERO, MediaTime::from_ticks(ticks)).expect("range");
    let key = |time: i64, source_time: i64, interpolation: Interpolation| TimeKeyframe {
        time: MediaTime::from_ticks(time),
        source_time: MediaTime::from_ticks(source_time),
        interpolation,
    };
    let curve = |first: Interpolation, (time, source_time): (i64, i64), after: Extrapolation| {
        TimeMap::Curve {
            keyframes: vec![
                key(0, 0, first),
                key(time, source_time, Interpolation::Linear),
            ],
            before: Extrapolation::Hold,
            after,
        }
    };
    #[allow(clippy::cast_precision_loss)]
    let (leave, arrive) = (length as f32 * 0.25, length as f32 * -1.75 / 3.0);
    let ramp = (length, length * 5 / 4);
    let (time_map, source, preserve_pitch) = match remap {
        Remap::Bent | Remap::BentKept => (
            curve(
                Interpolation::ValueBezier(ValueBezier::unweighted(leave, arrive)),
                ramp,
                Extrapolation::Hold,
            ),
            range(ramp.1 + tenth),
            matches!(remap, Remap::BentKept),
        ),
        Remap::Weighted => (
            curve(
                Interpolation::ValueBezier(ValueBezier::weighted(0.3, leave, 0.6, arrive)),
                ramp,
                Extrapolation::Hold,
            ),
            range(ramp.1 + tenth),
            false,
        ),
        Remap::ForwardKept => (TimeMap::Forward, range(ramp.1), true),
        Remap::Looped => (
            TimeMap::Loop {
                mode: LoopMode::Repeat,
            },
            range(tenth),
            false,
        ),
        Remap::RepeatingLine => (
            curve(Interpolation::Linear, (tenth, tenth), Extrapolation::Repeat),
            range(tenth),
            false,
        ),
    };
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            clip.source_range = source;
            clip.time_map = time_map.clone();
            clip.audio.preserve_pitch = preserve_pitch;
        }
    }
    project
}

/// Sweeps every clip's gain and pan with `interpolation`: once over the clip, or again every
/// `period` ticks.
pub fn automated(
    mut project: Project,
    interpolation: &Interpolation,
    period: Option<i64>,
) -> Project {
    let sweep = |from: f32, to: f32| Animated::Keyframes {
        keyframes: vec![
            Keyframe {
                time: MediaTime::ZERO,
                value: from,
                interpolation: interpolation.clone(),
            },
            Keyframe {
                time: MediaTime::from_ticks(period.unwrap_or(SECONDS * TICKS_PER_SECOND)),
                value: to,
                interpolation: Interpolation::Hold,
            },
        ],
        before: Extrapolation::Hold,
        after: if period.is_some() {
            Extrapolation::Repeat
        } else {
            Extrapolation::Hold
        },
    };
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            clip.audio.gain = sweep(0.25, 1.0);
            clip.audio.pan = sweep(-0.5, 0.5);
        }
    }
    project
}

/// Gives every clip one peaking band, constant or swept in frequency and gain over the project.
pub fn banded(mut project: Project, swept: bool) -> Project {
    let over_the_project = |from: f32, to: f32| {
        if !swept {
            return Animated::Constant { value: from };
        }
        Animated::keyed(vec![
            Keyframe {
                time: MediaTime::ZERO,
                value: from,
                interpolation: Interpolation::Linear,
            },
            Keyframe {
                time: MediaTime::from_ticks(SECONDS * TICKS_PER_SECOND),
                value: to,
                interpolation: Interpolation::Hold,
            },
        ])
    };
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            clip.audio.effects = vec![AudioEffect::Eq {
                bands: vec![EqBand {
                    kind: EqBandKind::Peaking,
                    frequency_hz: over_the_project(300.0, 3_000.0),
                    q: 2.0.into(),
                    gain_db: over_the_project(6.0, -6.0),
                }],
            }];
        }
    }
    project
}

/// Staggers the clips so only `active` sound at a time and the other buses stay idle.
pub fn staggered(mut project: Project, active: usize) -> Project {
    let tracks = project.timeline.tracks.len();
    let slots = i64::try_from(tracks.div_ceil(active)).expect("small");
    let slot = SECONDS * TICKS_PER_SECOND / slots;
    for (index, track) in project.timeline.tracks.iter_mut().enumerate() {
        let start = i64::try_from(index / active).expect("small") * slot;
        let span = TimeRange::new(
            MediaTime::from_ticks(start),
            MediaTime::from_ticks(start + slot),
        )
        .expect("range");
        for clip in &mut track.clips {
            clip.timeline_range = span;
            clip.source_range = span;
        }
    }
    project
}

/// Sets every clip to `seconds` of timeline and source.
pub fn lengthened(mut project: Project, seconds: i64) -> Project {
    let span = TimeRange::new(
        MediaTime::ZERO,
        MediaTime::from_ticks(seconds * TICKS_PER_SECOND),
    )
    .expect("range");
    for track in &mut project.timeline.tracks {
        for clip in &mut track.clips {
            clip.timeline_range = span;
            clip.source_range = span;
        }
    }
    project
}

/// Tracks every routed benchmark mixes.
pub const ROUTED_TRACKS: usize = 32;

/// [`ROUTED_TRACKS`] unity tracks with a reverb, a keyed lookahead compressor and a ducker: on
/// buses the tracks output and send to and keyed by buses, or without `buses` on the master and
/// two tracks keyed by tracks, nothing routed.
pub fn routed(rate: u32, buses: bool) -> Project {
    let reverb = AudioEffect::Reverb {
        room_size: 0.6,
        damping: 0.4,
        mix: (if buses { 1.0 } else { 0.2 }).into(),
    };
    let compressor = |key: AudioNodeRef| AudioEffect::Compressor {
        threshold_db: (-30.0).into(),
        ratio: 4.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 80.0,
        lookahead_ms: 5.0,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: Some(key),
    };
    let ducker = |key: AudioNodeRef| AudioEffect::Ducker {
        sidechain: key,
        threshold: 0.05.into(),
        depth_db: (-12.0).into(),
        attack_ms: 10.0,
        release_ms: 200.0,
    };
    let mut project = project(ROUTED_TRACKS, rate, false);
    if !buses {
        let track = |index: usize| AudioNodeRef::Track(project.timeline.tracks[index].id.clone());
        let on_tracks = [compressor(track(2)), ducker(track(3))];
        project.audio.effects.push(reverb);
        for (track, effect) in project.timeline.tracks.iter_mut().zip(on_tracks) {
            track.audio.effects.push(effect);
        }
        return project;
    }
    let id = |name: &str| BusId::new(name).expect("ID");
    let send = |to: &str, gain: f32, tap: SendTap| AudioSend {
        to: id(to),
        gain: Animated::Constant { value: gain },
        tap,
    };
    for (index, track) in project.timeline.tracks.iter_mut().enumerate() {
        track.audio.output = Some(id(&format!("group-{}", index % 4)));
        track.audio.sends = vec![
            send("room", 0.25, SendTap::PostFader),
            send("parallel", 0.5, SendTap::PreFader),
        ];
    }
    let mut buses: Vec<AudioBus> = (0..4)
        .map(|index| {
            let mut group = AudioBus::new(id(&format!("group-{index}")));
            group.output = (index < 2).then(|| id("submix"));
            group
        })
        .collect();
    buses[0]
        .effects
        .push(ducker(AudioNodeRef::Bus(id("group-1"))));
    let mut room = AudioBus::new(id("room"));
    room.effects.push(reverb);
    room.sends = vec![send("wide", 0.5, SendTap::PostFader)];
    let mut parallel = AudioBus::new(id("parallel"));
    parallel
        .effects
        .push(compressor(AudioNodeRef::Bus(id("group-2"))));
    buses.extend([
        AudioBus::new(id("wide")),
        room,
        parallel,
        AudioBus::new(id("submix")),
    ]);
    project.audio.buses = buses;
    project
}

/// `clips` unity clips, one per track; `effects` adds a clip EQ, a track compressor and a master
/// reverb.
pub fn project(clips: usize, rate: u32, effects: bool) -> Project {
    let span = TimeRange::new(
        MediaTime::ZERO,
        MediaTime::from_ticks(SECONDS * TICKS_PER_SECOND),
    )
    .expect("range");
    let source = SourceId::new("tone").expect("ID");
    let tracks = (0..clips)
        .map(|index| {
            let mut track = Track::new(
                TrackId::new(format!("track-{index}")).expect("ID"),
                format!("Track {index}"),
                TrackKind::Audio,
            );
            let mut clip = Clip::new(
                ClipId::new(format!("clip-{index}")).expect("ID"),
                source.clone(),
                span,
                span,
            );
            if effects {
                clip.audio.effects.push(AudioEffect::Eq {
                    bands: vec![EqBand {
                        kind: EqBandKind::Peaking,
                        frequency_hz: 1_000.0.into(),
                        q: 0.7.into(),
                        gain_db: 3.0.into(),
                    }],
                });
                // Below the -20 dBFS sine, so the compressor works on every sample.
                track.audio.effects.push(AudioEffect::Compressor {
                    threshold_db: (-30.0).into(),
                    ratio: 4.0.into(),
                    knee_db: 0.0.into(),
                    makeup_db: 0.0.into(),
                    attack_ms: 5.0,
                    release_ms: 80.0,
                    lookahead_ms: 0.0,
                    detector: alpha2_model::Detector::Peak,
                    detector_filter: None,
                    sidechain: None,
                });
            }
            track.clips.push(clip);
            track
        })
        .collect();
    let mut audio = MasterAudio::default();
    if effects {
        audio.effects.push(AudioEffect::Reverb {
            room_size: 0.6,
            damping: 0.4,
            mix: 0.2.into(),
        });
    }
    Project {
        data: Vec::new(),
        schema_version: alpha2_model::CURRENT_SCHEMA_VERSION,
        id: ProjectId::new("audio-mix").expect("ID"),
        name: "audio mix benchmark".into(),
        settings: ProjectSettings::new(16, 16, FrameRate::new(30, 1).expect("rate"), rate)
            .expect("settings"),
        sources: vec![MediaSource::new(
            source,
            "benchmark://tone",
            MediaKind::Audio,
        )],
        effect_resources: Vec::new(),
        compositions: Vec::new(),
        timeline: Timeline { tracks },
        audio,
    }
}
