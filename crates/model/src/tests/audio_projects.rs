use super::*;

#[test]
fn audio_properties_round_trip_and_validate() {
    let project = audio_project();
    project.validate().expect("valid audio project");
    let json = serde_json::to_string(&project).expect("serialize project");
    let decoded: Project = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(decoded, project);
}

#[test]
fn documents_without_audio_fields_receive_documented_defaults() {
    let mut value = serde_json::to_value(audio_project()).expect("serialize project");
    value
        .as_object_mut()
        .expect("project object")
        .remove("audio");
    let track = value["timeline"]["tracks"][1]
        .as_object_mut()
        .expect("track object");
    track.remove("audio");
    let clip = value["timeline"]["tracks"][1]["clips"][0]
        .as_object_mut()
        .expect("clip object");
    clip.remove("audio");

    let decoded: Project = serde_json::from_value(value).expect("audio fields are optional");
    assert_eq!(decoded.audio, crate::MasterAudio::default());
    assert_eq!(
        decoded.timeline.tracks[1].audio,
        crate::TrackAudio::default()
    );
    let clip_audio = &decoded.timeline.tracks[1].clips[0].audio;
    assert_eq!(*clip_audio, crate::AudioProperties::default());
    assert!(clip_audio.is_audible());
    assert_eq!(
        decoded.audio.limiter.map(|limiter| limiter.threshold),
        Some(1.0)
    );
}

#[test]
fn validation_rejects_out_of_range_audio_values() {
    let invalid = [
        crate::AudioProperties {
            gain: crate::Animated::Constant { value: -0.5 },
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            gain: crate::Animated::Constant {
                value: crate::MAX_GAIN * 2.0,
            },
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            pan: crate::Animated::Constant { value: 1.5 },
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            gain: crate::Animated::Constant { value: f32::NAN },
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            fade_in: MediaTime(-1),
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            effects: vec![crate::AudioEffect::Compressor {
                threshold_db: -12.0,
                ratio: 0.5,
                attack_ms: 5.0,
                release_ms: 80.0,
                lookahead_ms: 0.0,
            }],
            ..crate::AudioProperties::default()
        },
        crate::AudioProperties {
            effects: vec![crate::AudioEffect::Eq { bands: Vec::new() }],
            ..crate::AudioProperties::default()
        },
    ];
    for audio in invalid {
        let mut project = audio_project();
        project.timeline.tracks[1].clips[0].audio = audio;
        assert_eq!(
            project.validate(),
            Err(crate::ModelError::InvalidAudioProperties {
                clip: project.timeline.tracks[1].clips[0].id.clone()
            })
        );
    }
}

#[test]
fn the_project_bounds_the_audio_effects_it_holds_at_once() {
    let eq = crate::AudioEffect::Eq {
        bands: vec![crate::EqBand {
            kind: crate::EqBandKind::Peaking,
            frequency_hz: 1_000.0,
            q: 1.0,
            gain_db: 3.0,
        }],
    };
    // Every clip is within its own sixteen effects; only the project's total is over.
    let with_clips = |count: usize| {
        let mut project = audio_project();
        let template = project.timeline.tracks[1].clips[0].clone();
        project.timeline.tracks[1].clips = (0..count)
            .map(|index| Clip {
                id: id(ClipId::new, &format!("clip-{index}")),
                audio: crate::AudioProperties {
                    effects: vec![eq.clone(); 16],
                    ..template.audio.clone()
                },
                ..template.clone()
            })
            .collect();
        project
    };
    with_clips(crate::MAX_AUDIO_EFFECTS / 16)
        .validate()
        .expect("as many effects as allowed");
    assert_eq!(
        with_clips(crate::MAX_AUDIO_EFFECTS / 16 + 1).validate(),
        Err(crate::ModelError::TooManyAudioEffects {
            found: crate::MAX_AUDIO_EFFECTS + 16,
            maximum: crate::MAX_AUDIO_EFFECTS,
            at_ticks: 0,
        })
    );

    let compressor = |lookahead_ms| crate::AudioEffect::Compressor {
        threshold_db: -12.0,
        ratio: 4.0,
        attack_ms: 5.0,
        release_ms: 80.0,
        lookahead_ms,
    };
    let mut delayed = with_clips(75);
    for clip in &mut delayed.timeline.tracks[1].clips {
        clip.audio.effects = vec![compressor(100.0); 16];
    }
    delayed.validate().expect("120 s of lookahead is allowed");
    delayed.audio.effects.push(compressor(0.5));
    assert_eq!(
        delayed.validate(),
        Err(crate::ModelError::TooMuchAudioDelay {
            found_ms: 120_001,
            maximum_ms: crate::MAX_AUDIO_DELAY_MS,
            at_ticks: 0,
        })
    );
}

/// `audio_project` with its one-second music clip holding one reverb, repeated `count` times
/// `period` ticks apart from `first`.
fn reverb_clips(count: usize, first: i64, period: i64) -> Project {
    let mut project = audio_project();
    let template = project.timeline.tracks[1].clips[0].clone();
    project.timeline.tracks[1].clips = (0..count)
        .map(|index| {
            let start = first + period * i64::try_from(index).expect("index");
            Clip {
                id: id(ClipId::new, &format!("clip-{index}")),
                timeline_range: TimeRange::new(MediaTime(start), MediaTime(start + 120_000))
                    .expect("range"),
                source_range: TimeRange::new(MediaTime(0), MediaTime(120_000)).expect("range"),
                ..template.clone()
            }
        })
        .collect();
    project
}

#[test]
fn effects_that_never_hold_state_at_once_are_not_summed() {
    // 751 reverbs hold 120 160 ms of delay in all, but three seconds apart only one holds state
    // at a time.
    for count in [751, 2_000] {
        assert_eq!(
            reverb_clips(count, 0, 3 * 120_000).validate(),
            Ok(()),
            "{count} reverbs one after another"
        );
    }
}

#[test]
fn effects_holding_state_at_once_are_bounded_where_they_overlap() {
    let margin = i64::from(crate::AUDIO_EFFECT_STATE_MARGIN_MS) * 120;
    let start = 10 * 120_000;
    assert_eq!(
        reverb_clips(751, start, 0).validate(),
        Err(crate::ModelError::TooMuchAudioDelay {
            found_ms: 120_160,
            maximum_ms: crate::MAX_AUDIO_DELAY_MS,
            at_ticks: start - margin,
        })
    );
    reverb_clips(750, start, 0)
        .validate()
        .expect("750 reverbs at once hold 120 s");

    // A clip ending where the next starts holds state with it, as does one ending within the
    // margin before; one ending earlier does not.
    let pair = |period| reverb_clips(2, start, period).audio_effect_load();
    assert_eq!(pair(120_000).effects, 2);
    assert_eq!(pair(120_000 + margin).effects, 2);
    assert_eq!(pair(120_000 + margin + 1).effects, 1);
    assert_eq!(
        pair(120_000 + margin).effects_at_ticks,
        start + 120_000,
        "the second clip's state begins as the first ends"
    );

    // A clip's effects count from its lookahead, its track's and its own, before the margin.
    let compressor = crate::AudioEffect::Compressor {
        threshold_db: -12.0,
        ratio: 4.0,
        attack_ms: 5.0,
        release_ms: 80.0,
        lookahead_ms: 50.0,
    };
    let mut looking = reverb_clips(2, start, 120_000 + margin + 1);
    assert_eq!(looking.audio_effect_load().effects, 1);
    looking.timeline.tracks[1].audio.effects = vec![compressor.clone()];
    assert_eq!(
        looking.audio_effect_load().effects,
        3,
        "the track's compressor and both reverbs"
    );
    looking.timeline.tracks[1].audio.effects.clear();
    looking.timeline.tracks[1].clips[1]
        .audio
        .effects
        .push(compressor);
    let load = looking.audio_effect_load();
    assert_eq!((load.effects, load.delay_ms()), (3, 160 + 160 + 50));

    let eq = crate::AudioEffect::Eq {
        bands: vec![crate::EqBand {
            kind: crate::EqBandKind::Peaking,
            frequency_hz: 1_000.0,
            q: 1.0,
            gain_db: 3.0,
        }],
    };
    let with_eqs = |period| {
        let mut project = reverb_clips(crate::MAX_AUDIO_EFFECTS / 16 + 1, start, period);
        for clip in &mut project.timeline.tracks[1].clips {
            clip.audio.effects = vec![eq.clone(); 16];
        }
        project
    };
    assert_eq!(
        with_eqs(0).validate(),
        Err(crate::ModelError::TooManyAudioEffects {
            found: crate::MAX_AUDIO_EFFECTS + 16,
            maximum: crate::MAX_AUDIO_EFFECTS,
            at_ticks: start - margin,
        })
    );
    with_eqs(3 * 120_000)
        .validate()
        .expect("sixteen effects at a time");

    let mut early = reverb_clips(1, 0, 0);
    early.audio.effects = vec![eq.clone(); 2];
    let load = early.audio_effect_load();
    assert_eq!((load.effects, load.effects_at_ticks), (3, 0));
}

#[test]
fn keyframed_gain_requires_ascending_finite_points() {
    let mut project = audio_project();
    project.timeline.tracks[1].clips[0].audio.gain = crate::Animated::Keyframes {
        keyframes: vec![
            crate::Keyframe {
                time: MediaTime(120_000),
                value: 1.0,
                interpolation: crate::Interpolation::Linear,
            },
            crate::Keyframe {
                time: MediaTime(0),
                value: 0.0,
                interpolation: crate::Interpolation::Linear,
            },
        ],
    };
    assert!(project.validate().is_err());

    project.timeline.tracks[1].clips[0].audio.gain = crate::Animated::Keyframes {
        keyframes: vec![
            crate::Keyframe {
                time: MediaTime(0),
                value: 0.0,
                interpolation: crate::Interpolation::Linear,
            },
            crate::Keyframe {
                time: MediaTime(120_000),
                value: 1.0,
                interpolation: crate::Interpolation::Linear,
            },
        ],
    };
    project.validate().expect("ascending keyframes are valid");
}

#[test]
fn ducking_rejects_self_missing_and_cyclic_sidechains() {
    let ducking = |track: &str| crate::Ducking {
        sidechain_track: id(TrackId::new, track),
        threshold: 0.1,
        depth_db: -12.0,
        attack_ms: 5.0,
        release_ms: 120.0,
    };

    let mut project = audio_project();
    project.timeline.tracks[1].audio.ducking = Some(ducking("track-audio"));
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidDuckingSidechain { .. })
    ));

    let mut project = audio_project();
    project.timeline.tracks[1].audio.ducking = Some(ducking("absent-track"));
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidDuckingSidechain { .. })
    ));

    let mut project = audio_project();
    project.timeline.tracks[1].audio.ducking = Some(ducking("track-a"));
    project
        .validate()
        .expect("a visual track may drive a sidechain");

    let mut project = audio_project();
    let second = Track {
        id: id(TrackId::new, "track-voice"),
        name: "Voice".into(),
        kind: TrackKind::Audio,
        clips: Vec::new(),
        transitions: Vec::new(),
        audio: crate::TrackAudio {
            ducking: Some(ducking("track-audio")),
            ..crate::TrackAudio::default()
        },
        captions: None,
    };
    project.timeline.tracks.push(second);
    project.validate().expect("one-way ducking is valid");

    project.timeline.tracks[1].audio.ducking = Some(ducking("track-voice"));
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidDuckingSidechain { .. })
    ));
}

/// Audio tracks `name(index)` for `count` indices, each ducked by track `sidechain(index)`.
fn ducking_tracks(
    count: usize,
    name: impl Fn(usize) -> String,
    sidechain: impl Fn(usize) -> Option<usize>,
) -> Vec<Track> {
    (0..count)
        .map(|index| Track {
            id: id(TrackId::new, &name(index)),
            name: "Duck".into(),
            kind: TrackKind::Audio,
            clips: Vec::new(),
            transitions: Vec::new(),
            audio: crate::TrackAudio {
                ducking: sidechain(index).map(|other| crate::Ducking {
                    sidechain_track: id(TrackId::new, &name(other)),
                    threshold: 0.1,
                    depth_db: -12.0,
                    attack_ms: 5.0,
                    release_ms: 120.0,
                }),
                ..crate::TrackAudio::default()
            },
            captions: None,
        })
        .collect()
}

#[test]
fn a_ducking_cycle_is_reported_on_its_first_track_however_it_is_reached() {
    let name = |index: usize| format!("track-{index}");
    let invalid_track = |project: &Project| match project.validate() {
        Err(crate::ModelError::InvalidDuckingSidechain { track, .. }) => track.to_string(),
        other => panic!("expected an invalid sidechain, got {other:?}"),
    };
    let mut project = project();
    // 0 -> 1 -> 2 -> 3 -> 2: the tracks before the cycle lead into it but are not on it.
    project.timeline.tracks = ducking_tracks(4, name, |index| Some([1, 2, 3, 2][index]));
    assert_eq!(invalid_track(&project), "track-2");
    // 0 -> 3 -> 0 and 1 -> 2 -> 1: the first track on a cycle, in document order.
    project.timeline.tracks = ducking_tracks(4, name, |index| Some([3, 2, 1, 0][index]));
    assert_eq!(invalid_track(&project), "track-0");
    // 0 -> 1 -> 2, 2 -> 2: a track ducked by itself, at the end of a chain.
    project.timeline.tracks = ducking_tracks(3, name, |index| Some((index + 1).min(2)));
    assert_eq!(invalid_track(&project), "track-2");
    // 0 -> 1 -> 2 -> (missing): the missing sidechain is reported on its own track.
    project.timeline.tracks = ducking_tracks(3, name, |index| Some(index + 1));
    assert_eq!(invalid_track(&project), "track-2");
    // 0 -> 1 -> 2 -> 3, 3 ducked by nothing: a chain is valid.
    project.timeline.tracks = ducking_tracks(4, name, |index| (index < 3).then_some(index + 1));
    project.validate().expect("a ducking chain is valid");
}

#[test]
fn validating_a_ducking_chain_takes_work_in_proportion_to_its_tracks() {
    // Long IDs differing only at the end, so each comparison reads the whole length.
    let name = |index: usize| format!("{}{index:010}", "t".repeat(1_000));
    let with_tracks = |count: usize| {
        let mut project = project();
        project.timeline.tracks = ducking_tracks(count, name, |index| {
            (index + 1 < count).then_some(index + 1)
        });
        project
    };
    alpha2_scaling_support::assert_linear_shared(
        "validating a ducking chain",
        crate::MAX_TRACKS / alpha2_scaling_support::GROWTH,
        with_tracks,
        |project| project.validate().expect("a ducking chain is valid"),
    );
}

#[test]
fn audio_tracks_may_overlay_while_visual_tracks_still_need_transitions() {
    let mut project = audio_project();
    let mut second = project.timeline.tracks[1].clips[0].clone();
    second.id = id(ClipId::new, "clip-music-2");
    second.timeline_range =
        TimeRange::new(MediaTime(120_000), MediaTime(360_000)).expect("ordered range");
    project.timeline.tracks[1].clips.push(second);
    project
        .validate()
        .expect("overlapping audio clips are a defined mix");

    let mut visual = project.clone();
    let mut second = visual.timeline.tracks[0].clips[0].clone();
    second.id = id(ClipId::new, "clip-a2");
    second.timeline_range =
        TimeRange::new(MediaTime(60_000), MediaTime(180_000)).expect("ordered range");
    visual.timeline.tracks[0].clips.push(second);
    assert!(matches!(
        visual.validate(),
        Err(crate::ModelError::OverlappingClips { .. })
    ));
}

#[test]
fn a_video_source_declares_whether_it_carries_audio() {
    let mut project = audio_project();
    assert!(!project.sources[0].is_audible(), "video without a stream");
    assert!(project.sources[1].is_audible(), "an audio source always is");

    project.sources[0].has_audio = true;
    assert!(project.sources[0].is_audible());
    project.validate().expect("declaring audio is always valid");

    let mut value = serde_json::to_value(&project).expect("serialize project");
    value["sources"][0]
        .as_object_mut()
        .expect("source object")
        .remove("has_audio");
    let decoded: Project = serde_json::from_value(value).expect("has_audio is optional");
    assert!(!decoded.sources[0].has_audio);
}

fn bus(name: &str) -> crate::AudioBus {
    crate::AudioBus::new(bus_id(name))
}

fn send(to: &str) -> crate::AudioSend {
    crate::AudioSend {
        to: bus_id(to),
        gain: crate::Animated::Constant { value: 0.5 },
        tap: crate::SendTap::PostFader,
    }
}

fn bus_id(name: &str) -> crate::BusId {
    id(crate::BusId::new, name)
}

fn bus_node(name: &str) -> crate::AudioNodeRef {
    crate::AudioNodeRef::Bus(bus_id(name))
}

fn lookahead_compressor(lookahead_ms: f32) -> crate::AudioEffect {
    crate::AudioEffect::Compressor {
        threshold_db: -12.0,
        ratio: 4.0,
        attack_ms: 5.0,
        release_ms: 80.0,
        lookahead_ms,
    }
}

#[test]
fn buses_are_ordered_after_the_buses_that_feed_them() {
    use crate::AudioNode::{Bus, Track};
    let mut project = audio_project();
    project.audio.buses = vec![bus("c"), bus("a"), bus("b"), bus("d"), bus("e")];
    project.audio.buses[1].output = Some(bus_id("c"));
    project.audio.buses[3].sends = vec![send("a")];
    project.validate().expect("an acyclic routing");
    let routing = project.audio_routing().expect("routing");
    assert_eq!(
        routing.order,
        [Track(0), Track(1), Bus(2), Bus(3), Bus(1), Bus(0), Bus(4)],
        "tracks first; c waits for a and a for d, b and e stand alone"
    );
}

#[test]
fn a_bus_routing_cycle_is_refused_and_names_the_first_bus_on_it() {
    let cycle = |project: &Project| match project.validate() {
        Err(crate::ModelError::AudioRoutingCycle { node }) => node,
        other => panic!("expected a routing cycle, got {other:?}"),
    };
    let mut project = audio_project();
    project.audio.buses = vec![bus("a"), bus("b")];
    project.audio.buses[0].output = Some(bus_id("b"));
    project.audio.buses[1].output = Some(bus_id("a"));
    assert_eq!(cycle(&project), bus_node("a"));

    project.audio.buses[1].output = None;
    project.validate().expect("a feeds b and b the master");
    project.audio.buses[1].sends = vec![send("a")];
    assert_eq!(cycle(&project), bus_node("a"), "a cycle through a send");

    let mut project = audio_project();
    project.audio.buses = vec![bus("first"), bus("x"), bus("y"), bus("last")];
    project.audio.buses[0].output = Some(bus_id("x"));
    project.audio.buses[1].output = Some(bus_id("y"));
    project.audio.buses[2].output = Some(bus_id("x"));
    project.audio.buses[2].sends = vec![send("last")];
    project.timeline.tracks[1].audio.output = Some(bus_id("first"));
    assert_eq!(
        cycle(&project),
        bus_node("x"),
        "first feeds the cycle and last is fed by it; neither is on it"
    );
    assert_eq!(
        cycle(&project).to_string(),
        "bus x",
        "the error names the bus"
    );
}

#[test]
fn an_unknown_bus_is_refused() {
    let track = crate::AudioNodeRef::Track(id(TrackId::new, "track-audio"));
    let unknown = |from: &crate::AudioNodeRef| {
        Err(crate::ModelError::UnknownAudioBus {
            from: from.clone(),
            bus: bus_id("absent"),
        })
    };

    let mut project = audio_project();
    project.audio.buses = vec![bus("a")];
    project.timeline.tracks[1].audio.output = Some(bus_id("absent"));
    assert_eq!(project.validate(), unknown(&track), "a track output");

    project.timeline.tracks[1].audio.output = Some(bus_id("a"));
    project.timeline.tracks[1].audio.sends = vec![send("a"), send("absent")];
    assert_eq!(project.validate(), unknown(&track), "a track send");

    project.timeline.tracks[1].audio.sends.pop();
    project.validate().expect("every name resolves");
    project.audio.buses[0].output = Some(bus_id("absent"));
    assert_eq!(project.validate(), unknown(&bus_node("a")), "a bus output");

    project.audio.buses[0].output = None;
    project.audio.buses[0].sends = vec![send("absent")];
    assert_eq!(project.validate(), unknown(&bus_node("a")), "a bus send");
}

#[test]
fn a_bus_cannot_send_or_output_to_itself() {
    let on_cycle = Err(crate::ModelError::AudioRoutingCycle {
        node: bus_node("b"),
    });
    let mut project = audio_project();
    project.audio.buses = vec![bus("a"), bus("b")];
    project.audio.buses[1].output = Some(bus_id("b"));
    assert_eq!(project.validate(), on_cycle);
    project.audio.buses[1].output = Some(bus_id("a"));
    project.audio.buses[1].sends = vec![send("b")];
    assert_eq!(project.validate(), on_cycle);
}

#[test]
fn duplicate_bus_ids_are_refused() {
    let mut project = audio_project();
    project.audio.buses = vec![bus("a"), bus("b"), bus("a")];
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::DuplicateAudioBus { bus: bus_id("a") })
    );
}

#[test]
fn count_limits_hold() {
    let buses = |count: usize| {
        let mut project = audio_project();
        project.audio.buses = (0..count)
            .map(|index| bus(&format!("bus-{index}")))
            .collect();
        project
    };
    buses(crate::MAX_AUDIO_BUSES)
        .validate()
        .expect("as many buses as allowed");
    assert_eq!(
        buses(crate::MAX_AUDIO_BUSES + 1).validate(),
        Err(crate::ModelError::TooManyAudioBuses {
            found: crate::MAX_AUDIO_BUSES + 1,
            maximum: crate::MAX_AUDIO_BUSES,
        })
    );
    let json = serde_json::to_string(&buses(crate::MAX_AUDIO_BUSES + 1)).expect("serialize");
    assert!(
        matches!(
            Project::from_json(&json),
            Err(crate::ProjectLoadError::Json(_))
        ),
        "the parser stops at the limit"
    );

    let mut project = buses(2);
    project.timeline.tracks[1].audio.sends = vec![send("bus-0"); crate::MAX_AUDIO_SENDS];
    project.audio.buses[0].sends = vec![send("bus-1"); crate::MAX_AUDIO_SENDS];
    project.validate().expect("as many sends as allowed");
    project.timeline.tracks[1].audio.sends.push(send("bus-0"));
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::InvalidTrackAudio {
            track: id(TrackId::new, "track-audio")
        })
    );
    project.timeline.tracks[1].audio.sends.pop();
    project.audio.buses[0].sends.push(send("bus-1"));
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::InvalidAudioBus {
            bus: bus_id("bus-0")
        })
    );
}

#[test]
fn a_bus_validates_its_gain_pan_and_effects() {
    let invalid: [fn(&mut crate::AudioBus); 4] = [
        |bus| bus.gain = crate::Animated::Constant { value: -0.5 },
        |bus| {
            bus.gain = crate::Animated::Constant {
                value: crate::MAX_GAIN * 2.0,
            };
        },
        |bus| bus.pan = crate::Animated::Constant { value: 1.5 },
        |bus| bus.effects = vec![crate::AudioEffect::Eq { bands: Vec::new() }],
    ];
    for change in invalid {
        let mut project = audio_project();
        project.audio.buses = vec![bus("a"), bus("b")];
        change(&mut project.audio.buses[1]);
        assert_eq!(
            project.validate(),
            Err(crate::ModelError::InvalidAudioBus { bus: bus_id("b") })
        );
    }

    let mut project = audio_project();
    project.audio.buses = vec![bus("a"), bus("b")];
    project.audio.buses[0].sends = vec![crate::AudioSend {
        gain: crate::Animated::Constant { value: -1.0 },
        ..send("b")
    }];
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::InvalidAudioSend {
            from: bus_node("a"),
            to: bus_id("b"),
        })
    );
    project.audio.buses[0].sends.clear();
    project.timeline.tracks[1].audio.sends = vec![crate::AudioSend {
        gain: crate::Animated::Constant { value: f32::NAN },
        ..send("b")
    }];
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::InvalidAudioSend {
            from: crate::AudioNodeRef::Track(id(TrackId::new, "track-audio")),
            to: bus_id("b"),
        })
    );
}

#[test]
fn bus_effects_count_toward_the_effect_budget_throughout() {
    let eq = crate::AudioEffect::Eq {
        bands: vec![crate::EqBand {
            kind: crate::EqBandKind::Peaking,
            frequency_hz: 1_000.0,
            q: 1.0,
            gain_db: 3.0,
        }],
    };
    let with_bus_effects = |each: usize| {
        let mut project = project();
        project.audio.buses = (0..crate::MAX_AUDIO_BUSES)
            .map(|index| crate::AudioBus {
                effects: vec![eq.clone(); each],
                ..bus(&format!("bus-{index}"))
            })
            .collect();
        project
    };
    let load = with_bus_effects(crate::MAX_CHAIN_EFFECTS).audio_effect_load();
    assert_eq!(
        (load.effects, load.effects_at_ticks),
        (crate::MAX_AUDIO_BUSES * crate::MAX_CHAIN_EFFECTS, 0)
    );

    let mut delayed = with_bus_effects(0);
    for bus in &mut delayed.audio.buses {
        bus.effects = vec![
            crate::AudioEffect::Reverb {
                room_size: 0.5,
                damping: 0.5,
                mix: 1.0,
            };
            12
        ];
    }
    assert_eq!(
        delayed.validate(),
        Err(crate::ModelError::TooMuchAudioDelay {
            found_ms: 64 * 12 * 160,
            maximum_ms: crate::MAX_AUDIO_DELAY_MS,
            at_ticks: 0,
        })
    );
}

#[test]
fn an_edge_that_waits_for_a_longer_path_counts_its_delay() {
    let mut project = audio_project();
    project.timeline.tracks[1].clips[0].audio.effects.clear();
    project.audio.buses = vec![crate::AudioBus {
        effects: vec![lookahead_compressor(100.0)],
        ..bus("squeezed")
    }];
    let direct = project.audio_effect_load();
    assert_eq!((direct.effects, direct.delay_ms()), (1, 100));

    project.timeline.tracks[1].audio.sends = vec![send("squeezed")];
    let sent = project.audio_effect_load();
    assert_eq!(
        (sent.effects, sent.delay_ms()),
        (1, 200),
        "the track reads 100 ms early for the bus, so its direct output waits 100 ms"
    );

    project.audio.effects = vec![lookahead_compressor(100.0)];
    let mastered = project.audio_effect_load();
    assert_eq!(
        (mastered.effects, mastered.delay_ms()),
        (2, 300),
        "a master lookahead adds its own delay and moves no edge"
    );

    project.timeline.tracks[1].audio.sends.clear();
    project.timeline.tracks[1].audio.output = Some(bus_id("squeezed"));
    assert_eq!(
        project.audio_effect_load().delay_ms(),
        200,
        "routed through the bus alone, no edge waits"
    );
}

#[test]
fn a_clip_counts_from_the_lookahead_of_the_buses_after_it() {
    let margin = i64::from(crate::AUDIO_EFFECT_STATE_MARGIN_MS) * 120;
    let start = 10 * 120_000;
    let mut project = reverb_clips(1, start, 0);
    project.audio.effects = vec![lookahead_compressor(20.0)];
    project.timeline.tracks[1].audio.effects = vec![lookahead_compressor(30.0)];
    let direct = project.audio_effect_load();
    assert_eq!(direct.effects_at_ticks, start - margin - 30 * 120);

    project.audio.buses = vec![crate::AudioBus {
        effects: vec![lookahead_compressor(50.0)],
        ..bus("group")
    }];
    project.timeline.tracks[1].audio.output = Some(bus_id("group"));
    let grouped = project.audio_effect_load();
    assert_eq!(grouped.effects_at_ticks, start - margin - (30 + 50) * 120);
}

#[test]
fn a_project_without_buses_has_the_load_it_had() {
    let margin = i64::from(crate::AUDIO_EFFECT_STATE_MARGIN_MS) * 120;
    let start = 10 * 120_000;
    let mut project = reverb_clips(3, start, 60_000);
    project.audio.effects = vec![lookahead_compressor(20.0), lookahead_compressor(0.25)];
    project.timeline.tracks[0].audio.effects = vec![lookahead_compressor(40.0)];
    project.timeline.tracks[1].audio.effects = vec![lookahead_compressor(30.0)];
    project.timeline.tracks[1].clips[2]
        .audio
        .effects
        .push(lookahead_compressor(10.0));
    assert_eq!(
        project.audio_effect_load(),
        crate::AudioEffectLoad {
            effects: 4 + 4,
            effects_at_ticks: start + 2 * 60_000 - margin - (30 + 10) * 120,
            delay_ticks: (20 + 40 + 30 + 3 * 160 + 10) * 120 + 30,
            delay_at_ticks: start + 2 * 60_000 - margin - (30 + 10) * 120,
        }
    );
}

#[test]
fn the_routing_edges_come_in_summing_order() {
    use crate::AudioEdgeKind::{Output, Send};
    use crate::AudioNode::{Bus, Track};
    use crate::AudioSink::Master;
    let mut project = audio_project();
    project.audio.buses = vec![bus("late"), bus("early")];
    project.audio.buses[1].output = Some(bus_id("late"));
    project.audio.buses[1].sends = vec![send("late")];
    project.audio.buses[0].sends = Vec::new();
    project.timeline.tracks[0].audio.sends = vec![send("late"), send("early")];
    project.timeline.tracks[1].audio.output = Some(bus_id("late"));
    project.timeline.tracks[1].audio.sends = vec![send("early"), send("late"), send("early")];
    let routing = project.audio_routing().expect("routing");
    let edges = routing
        .edges
        .iter()
        .map(|edge| (edge.to, edge.from, edge.kind))
        .collect::<Vec<_>>();
    let (late, early) = (crate::AudioSink::Bus(0), crate::AudioSink::Bus(1));
    assert_eq!(
        edges,
        [
            (late, Track(0), Send(0)),
            (late, Track(1), Output),
            (late, Track(1), Send(1)),
            (late, Bus(1), Output),
            (late, Bus(1), Send(0)),
            (early, Track(0), Send(1)),
            (early, Track(1), Send(0)),
            (early, Track(1), Send(2)),
            (Master, Track(0), Output),
            (Master, Bus(0), Output),
        ]
    );
    assert_eq!(routing.order, [Track(0), Track(1), Bus(1), Bus(0)]);
}

#[test]
fn mute_and_solo_decide_which_edges_are_live() {
    use crate::AudioNode::{self as Node, Track};
    use crate::AudioSink as Sink;
    let live = |project: &Project| {
        let routing = project.audio_routing().expect("routing");
        let liveness = routing.liveness(project);
        (liveness.edges, liveness.tracks, liveness.buses)
    };
    let mut project = audio_project();
    project.audio.buses = vec![bus("group"), bus("return")];
    project.audio.buses[0].sends = vec![send("return")];
    project.timeline.tracks[0].audio.output = Some(bus_id("group"));
    project.timeline.tracks[0].audio.sends = vec![send("return")];
    project.timeline.tracks[1].audio.sends = vec![send("group")];
    assert_eq!(
        project
            .audio_routing()
            .expect("routing")
            .edges
            .iter()
            .map(|edge| (edge.from, edge.to))
            .collect::<Vec<_>>(),
        [
            (Track(0), Sink::Bus(0)),
            (Track(1), Sink::Bus(0)),
            (Track(0), Sink::Bus(1)),
            (Node::Bus(0), Sink::Bus(1)),
            (Track(1), Sink::Master),
            (Node::Bus(0), Sink::Master),
            (Node::Bus(1), Sink::Master),
        ]
    );
    assert_eq!(
        live(&project),
        (vec![true; 7], vec![true, true], vec![true, true])
    );

    let mut muted = project.clone();
    muted.audio.buses[0].muted = true;
    assert_eq!(
        live(&muted),
        (
            vec![false, false, true, false, true, false, true],
            vec![true, true],
            vec![false, true]
        ),
        "a muted bus feeds nothing, and nothing is live into it"
    );

    let mut soloed_track = project.clone();
    soloed_track.timeline.tracks[0].audio.solo = true;
    assert_eq!(
        live(&soloed_track),
        (
            vec![true, false, true, true, false, true, true],
            vec![true, false],
            vec![true, true]
        ),
        "a soloed track is heard through its output, its sends and what they feed"
    );

    let mut soloed_bus = project.clone();
    soloed_bus.audio.buses[1].solo = true;
    assert_eq!(
        live(&soloed_bus),
        (
            vec![true, true, true, true, false, false, true],
            vec![true, true],
            vec![true, true]
        ),
        "a soloed bus hears what flows into it, and only through it"
    );

    let mut muted_solo = soloed_track;
    muted_solo.timeline.tracks[0].audio.muted = true;
    assert_eq!(
        live(&muted_solo),
        (
            vec![false, false, false, true, false, true, true],
            vec![false, false],
            vec![true, true]
        ),
        "a muted solo feeds nothing and still silences the other track"
    );
}
