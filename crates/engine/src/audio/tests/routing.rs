//! Buses, outputs and sends: summing order, alignment across paths, mute and solo on the graph.

use super::*;

use alpha2_model::{AudioBus, AudioSend, BusId, SendTap};

pub(super) fn bus(id: &str) -> AudioBus {
    AudioBus::new(bus_id(id))
}

pub(super) fn bus_id(id: &str) -> BusId {
    BusId::new(id).expect("id")
}

fn all_read(samples: &[f32], value: f32) -> bool {
    samples
        .iter()
        .all(|sample| sample.to_bits() == value.to_bits())
}

pub(super) fn send(to: &str, gain: f32, tap: SendTap) -> AudioSend {
    AudioSend {
        to: bus_id(to),
        gain: Animated::Constant { value: gain },
        tap,
    }
}

pub(super) fn one_second_track(id: &str, source: &str) -> Track {
    track(
        id,
        vec![audio_clip(
            &format!("clip-{id}"),
            source,
            0,
            MediaTime::from_seconds(1).ticks(),
        )],
    )
}

fn unity_compressor(lookahead_ms: f32, sidechain: Option<AudioNodeRef>) -> AudioEffect {
    AudioEffect::Compressor {
        threshold_db: 0.0.into(),
        ratio: 1.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 5.0,
        release_ms: 50.0,
        lookahead_ms,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain,
    }
}

pub(super) fn latency(lookahead_ms: f32) -> AudioEffect {
    unity_compressor(lookahead_ms, None)
}

fn mix_in_blocks(
    snapshot: &EngineProject,
    provider: &dyn AudioBlockProvider,
    (from, to): (usize, usize),
    blocks: &[usize],
) -> Vec<u32> {
    let mut renderer = AudioRenderer::new(snapshot, 2, 4_096).expect("renderer");
    let mut bits = Vec::new();
    let mut position = from;
    for &frames in blocks.iter().cycle() {
        if position >= to {
            break;
        }
        let frames = frames.min(to - position);
        let status = renderer
            .render(
                snapshot,
                i64::try_from(position).expect("small"),
                frames,
                provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete());
        for frame in 0..frames {
            bits.push(renderer.channel(0)[frame].to_bits());
            bits.push(renderer.channel(1)[frame].to_bits());
        }
        position += frames;
    }
    bits
}

fn left(project: Project, provider: &dyn AudioBlockProvider, frames: usize) -> Vec<f32> {
    let snapshot = EngineProject::new(project).expect("valid project");
    render_all(&snapshot, provider, frames, 512)
}

pub(super) fn noise_sources(ids: &[&str]) -> Fixture {
    let mut state = 0x2545_f491_u32;
    Fixture {
        blocks: ids
            .iter()
            .map(|id| {
                #[expect(clippy::cast_precision_loss, reason = "24 bits are exact in `f32`")]
                let plane = (0..RATE as usize)
                    .map(|_| {
                        state ^= state << 13;
                        state ^= state >> 17;
                        state ^= state << 5;
                        (state >> 8) as f32 / (1_u32 << 24) as f32 - 0.5
                    })
                    .collect::<Vec<f32>>();
                (
                    SourceId::new((*id).to_owned()).expect("id"),
                    AudioBlock {
                        start_sample: 0,
                        sample_rate: RATE,
                        speakers: SpeakerLayout::STEREO,
                        channels: vec![plane.iter().map(|sample| sample * 0.5).collect(), plane],
                    },
                )
            })
            .collect(),
    }
}

pub(super) fn routed_project() -> Project {
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let mut voice = one_second_track("voice", "voice");
    voice.audio.output = Some(bus_id("dialogue"));
    voice.audio.sends = vec![send("room", 0.4, SendTap::PostFader)];
    voice.audio.gain = Animated::Constant { value: 0.8 };
    let mut music = one_second_track("music", "music");
    music.audio.output = Some(bus_id("music"));
    music.audio.pan = Animated::Constant { value: 0.4 };
    music.audio.sends = vec![AudioSend {
        gain: keyframed(&[ms(20), ms(120)], &[0.1, 0.9], &Interpolation::Linear),
        ..send("room", 1.0, SendTap::PreFader)
    }];
    let mut direct = one_second_track("direct", "voice");
    direct.audio.gain = Animated::Constant { value: 0.25 };
    let mut project = project(vec![voice, music, direct], vec!["voice", "music"]);
    let mut room = bus("room");
    room.effects = vec![AudioEffect::Reverb {
        room_size: 0.5,
        damping: 0.4,
        mix: 1.0.into(),
    }];
    room.gain = Animated::Constant { value: 0.5 };
    let mut music_bus = bus("music");
    music_bus.effects = vec![latency(7.5)];
    music_bus.gain = keyframed(&[0, ms(150)], &[1.0, 0.5], &Interpolation::Linear);
    let mut dialogue = bus("dialogue");
    dialogue.sends = vec![send("music", 0.2, SendTap::PostFader)];
    project.audio.buses = vec![room, music_bus, dialogue];
    project.audio.effects = vec![latency(2.0)];
    project
}

#[test]
fn a_track_routed_through_a_bus_with_unity_settings_is_the_direct_mix() {
    let direct = || {
        let mut voice = one_second_track("voice", "voice");
        voice.audio.effects = vec![latency(5.0)];
        voice.audio.gain = Animated::Constant { value: 0.7 };
        voice.audio.pan = Animated::Constant { value: -0.6 };
        let mut music = one_second_track("music", "music");
        music.audio.gain = Animated::Constant { value: 0.3 };
        let mut project = project(vec![voice, music], vec!["voice", "music"]);
        project.audio.effects = vec![latency(2.0)];
        project.audio.limiter = Some(Limiter {
            threshold: 0.4,
            release_ms: 30.0,
        });
        project
    };
    let mut routed = direct();
    routed.audio.buses = vec![bus("group")];
    routed.timeline.tracks[0].audio.output = Some(bus_id("group"));
    let sources = noise_sources(&["voice", "music"]);
    let mix = |project: Project| {
        let snapshot = EngineProject::new(project).expect("valid project");
        mix_in_blocks(&snapshot, &sources, (0, 6_000), &[512])
    };
    let direct = mix(direct());
    assert!(direct.iter().any(|&bits| bits != 0), "the mix sounds");
    assert!(mix(routed) == direct, "through the bus against direct");
}

#[test]
fn a_bus_sums_its_inputs_in_the_stated_order() {
    let levels = [0.539_542_73_f32, 0.149_900_4, 0.431_438_86, 0.091_823_645];
    let terms = [levels[0], levels[0] * 0.5, levels[1], levels[3], levels[2]];
    let sum_of = |order: &[usize]| order.iter().fold(0.0_f32, |sum, &term| sum + terms[term]);
    let stated = sum_of(&[0, 1, 2, 3, 4]);
    let mut others = 0;
    for first in 0..5 {
        for second in (0..5).filter(|&second| second != first) {
            for third in (0..5).filter(|third| ![first, second].contains(third)) {
                for fourth in (0..5).filter(|fourth| ![first, second, third].contains(fourth)) {
                    let fifth = 10 - first - second - third - fourth;
                    let order = [first, second, third, fourth, fifth];
                    let same_sum_by_commuting = order == [1, 0, 2, 3, 4];
                    if order == [0, 1, 2, 3, 4] || same_sum_by_commuting {
                        continue;
                    }
                    others += 1;
                    assert_ne!(
                        sum_of(&order).to_bits(),
                        stated.to_bits(),
                        "the terms must tell the order {order:?} from the stated one"
                    );
                }
            }
        }
    }
    assert_eq!(others, 118);

    let routed_to = |id: &str, bus: &str| {
        let mut track = one_second_track(id, id);
        track.audio.output = Some(bus_id(bus));
        track
    };
    let mut sent_too = routed_to("a", "sum");
    sent_too.audio.sends = vec![send("sum", 0.5, SendTap::PostFader)];
    let mut project = project(
        vec![
            sent_too,
            routed_to("c", "declared-last"),
            routed_to("b", "sum"),
            routed_to("d", "declared-first"),
        ],
        vec!["a", "b", "c", "d"],
    );
    let into_sum = |id: &str| {
        let mut bus = bus(id);
        bus.output = Some(bus_id("sum"));
        bus
    };
    project.audio.buses = vec![
        into_sum("declared-first"),
        bus("sum"),
        into_sum("declared-last"),
    ];
    let sources = Fixture::new(
        ["a", "b", "c", "d"]
            .into_iter()
            .zip(levels)
            .map(|(id, level)| (id, level, 2))
            .collect(),
    );
    let mixed = left(project, &sources, 512);
    assert!(
        mixed
            .iter()
            .all(|sample| sample.to_bits() == stated.to_bits()),
        "track a's output, its send, track b, then the buses as declared: {} against {stated}",
        mixed[0]
    );
}

fn heard_through_its_send_only(fader: f32, send_to_wet: AudioSend) -> Project {
    let mut dry = bus("dry");
    dry.muted = true;
    let mut source = one_second_track("source", "tone");
    source.audio.gain = Animated::Constant { value: fader };
    source.audio.output = Some(bus_id("dry"));
    source.audio.sends = vec![send_to_wet];
    let mut project = project(vec![source], vec!["tone"]);
    project.audio.buses = vec![dry, bus("wet")];
    project
}

#[test]
fn a_post_fader_send_follows_the_fader_and_a_pre_fader_send_does_not() {
    let tone = Fixture::new(vec![("tone", 0.5, 2)]);
    for (fader, tap, heard) in [
        (0.5, SendTap::PostFader, 0.5 * 0.5 * 0.5),
        (0.0, SendTap::PostFader, 0.0),
        (0.5, SendTap::PreFader, 0.5 * 0.5),
        (0.0, SendTap::PreFader, 0.5 * 0.5),
    ] {
        let mixed = left(
            heard_through_its_send_only(fader, send("wet", 0.5, tap)),
            &tone,
            512,
        );
        assert!(
            all_read(&mixed, heard),
            "fader {fader}, {tap:?}: {} against {heard}",
            mixed[0]
        );
    }
}

#[test]
fn a_send_gain_is_evaluated_like_a_fader() {
    let step = 1_000;
    let stepped = || AudioSend {
        gain: keyframed(
            &[0, sample_ticks_floor(step, RATE)],
            &[1.0, 0.25],
            &Interpolation::Hold,
        ),
        ..send("wet", 1.0, SendTap::PostFader)
    };
    let step = usize::try_from(step).expect("small");
    let tone = Fixture::new(vec![("tone", 0.5, 2)]);

    let mixed = left(heard_through_its_send_only(1.0, stepped()), &tone, 2_048);
    assert!(all_read(&mixed[..step], 0.5), "before the step");
    assert!(
        all_read(&mixed[step..], 0.125),
        "the step lands on sample {step}: {:?}",
        &mixed[step - 2..step + 2]
    );

    let mut waiting = heard_through_its_send_only(1.0, stepped());
    let mut ahead = bus("ahead");
    ahead.effects = vec![latency(10.0)];
    waiting.audio.buses.push(ahead);
    waiting.timeline.tracks[0]
        .audio
        .sends
        .push(send("ahead", 0.0, SendTap::PreFader));
    let mixed = left(waiting, &tone, 2_048);
    assert!(
        all_read(&mixed[..step], 0.5) && all_read(&mixed[step..], 0.125),
        "the step of a send that waits 480 samples lands on sample {step}: {:?}",
        &mixed[step - 2..step + 2]
    );
}

#[test]
fn a_moving_fader_reaches_every_reader_on_its_own_sample() {
    let step = 1_000;
    let tone = Fixture::new(vec![("tone", 0.5, 2)]);
    for lookahead_ms in [0.0, 10.0] {
        let mut source = one_second_track("source", "tone");
        source.audio.gain = keyframed(
            &[0, sample_ticks_floor(step, RATE)],
            &[1.0, 0.5],
            &Interpolation::Hold,
        );
        source.audio.sends = vec![
            send("wet", 0.5, SendTap::PostFader),
            send("ahead", 1.0, SendTap::PreFader),
        ];
        let mut project = project(vec![source], vec!["tone"]);
        let mut ahead = bus("ahead");
        ahead.effects = vec![latency(lookahead_ms)];
        project.audio.buses = vec![bus("wet"), ahead];
        let mixed = left(project, &tone, 2_048);
        let step = usize::try_from(step).expect("small");
        let heard = |fader: f32| 0.5 * fader + 0.5 * fader * 0.5 + 0.5;
        for (index, &sample) in mixed.iter().enumerate() {
            let fader = if index < step { 1.0 } else { 0.5 };
            assert!(
                (sample - heard(fader)).abs() < 1.0e-6,
                "{lookahead_ms} ms beside it: sample {index} reads {sample}, the output and the \
                 post-fader send at fader {fader} give {}",
                heard(fader)
            );
        }
    }
}

fn three_paths(first_ms: f32, second_ms: f32) -> Project {
    let mut source = one_second_track("source", "tone");
    source.audio.sends = vec![
        send("first", 0.5, SendTap::PostFader),
        send("second", 0.25, SendTap::PreFader),
    ];
    let mut project = project(vec![source], vec!["tone"]);
    let mut first = bus("first");
    first.effects = vec![latency(first_ms)];
    first.output = Some(bus_id("second"));
    let mut second = bus("second");
    second.effects = vec![latency(second_ms)];
    project.audio.buses = vec![second, first];
    project
}

#[test]
fn an_impulse_arrives_on_its_sample_on_every_path() {
    let snapshot = EngineProject::new(three_paths(10.0, 2.5)).expect("valid project");
    let at = 3_000;
    let mixed = render_all(&snapshot, &impulse_at(at, RATE as usize), 8_192, 512);
    for (index, &sample) in mixed.iter().enumerate() {
        if index == at {
            assert!(
                (sample - (0.5 + 0.125 + 0.25)).abs() < 1.0e-6,
                "the output, the pre-fader send and the post-fader send through both buses: \
                 {sample}"
            );
        } else {
            assert!(sample == 0.0, "{sample} at {index}");
        }
    }
}

#[test]
fn lookahead_on_a_send_path_delays_the_direct_path_by_exactly_the_difference() {
    for (lookahead_ms, samples) in [(1.0, 48), (10.0, 480), (37.5, 1_800)] {
        let snapshot = EngineProject::new(three_paths(lookahead_ms, 0.0)).expect("valid project");
        let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
        let delays: Vec<usize> = renderer.edges.iter().map(|edge| edge.waits).collect();
        assert_eq!(
            delays,
            [samples, 0, 0, samples, 0],
            "{lookahead_ms} ms: of the edges into `second`, `first` and the master, the track's \
             pre-fader send and its output wait"
        );
        assert_eq!(
            renderer.required_lookahead_samples() as usize,
            samples,
            "{lookahead_ms} ms"
        );
        let at = 2_000;
        let mixed = render_all(&snapshot, &impulse_at(at, RATE as usize), 4_096, 512);
        assert!(
            mixed
                .iter()
                .enumerate()
                .all(|(index, &sample)| (sample != 0.0) == (index == at)),
            "{lookahead_ms} ms"
        );
    }
}

#[test]
fn the_mix_does_not_depend_on_the_block_schedule() {
    let snapshot = EngineProject::new(routed_project()).expect("valid project");
    let sources = noise_sources(&["voice", "music"]);
    let span = (0, 9_000);
    let whole = mix_in_blocks(&snapshot, &sources, span, &[4_096]);
    assert!(whole.iter().any(|&bits| bits != 0), "the mix sounds");
    for blocks in [
        &[1][..],
        &[63],
        &[64],
        &[1_024],
        &[517, 1, 32, 4_096, 31, 333],
    ] {
        assert!(
            mix_in_blocks(&snapshot, &sources, span, blocks) == whole,
            "blocks of {blocks:?}"
        );
    }
}

#[test]
fn a_seek_gives_what_continuous_playback_gives() {
    let mut delayed = routed_project();
    delayed.audio.buses[0].effects = vec![latency(12.0)];
    let snapshot = EngineProject::new(delayed).expect("valid project");
    let sources = noise_sources(&["voice", "music"]);
    let continuous = mix_in_blocks(&snapshot, &sources, (0, 12_000), &[512]);
    for start in [1, 300, 4_000, 9_011] {
        let seeked = mix_in_blocks(&snapshot, &sources, (start, 12_000), &[512]);
        assert!(
            seeked == continuous[start * 2..],
            "a seek to {start} with lookahead and delays alone"
        );
    }

    let snapshot = EngineProject::new(routed_project()).expect("valid project");
    let whole = render_all(&snapshot, &sources, 30_000, 512);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let start = 29_000;
    renderer
        .render(&snapshot, start, 512, &sources, TransportState::Playing)
        .expect("render");
    let start = usize::try_from(start).expect("small");
    for (index, (seeked, continuous)) in renderer.channel(0)[..512]
        .iter()
        .zip(&whole[start..])
        .enumerate()
    {
        assert!(
            (seeked - continuous).abs() < 1.0e-6,
            "sample {index} in the reverb return's tail: {seeked} against {continuous}"
        );
    }
}

#[test]
fn a_muted_bus_is_silent_on_every_edge() {
    let tone = Fixture::new(vec![("tone", 0.5, 2)]);
    let mut source = one_second_track("source", "tone");
    source.audio.output = Some(bus_id("muted"));
    let mut project = project(vec![source], vec!["tone"]);
    let mut muted = bus("muted");
    muted.sends = vec![
        send("return", 1.0, SendTap::PostFader),
        send("return", 1.0, SendTap::PreFader),
    ];
    project.audio.buses = vec![muted, bus("return")];
    let heard = left(project.clone(), &tone, 512);
    assert!(all_read(&heard, 0.5 * 3.0), "the output and both sends");
    project.audio.buses[0].muted = true;
    let silent = left(project, &tone, 512);
    assert!(silent.iter().all(|&sample| sample == 0.0));
}

fn two_tracks_and_a_return() -> Project {
    let mut first = one_second_track("first", "first");
    first.audio.sends = vec![send("return", 0.5, SendTap::PostFader)];
    let mut second = one_second_track("second", "second");
    second.audio.sends = vec![send("return", 0.5, SendTap::PostFader)];
    let mut project = project(vec![first, second], vec!["first", "second"]);
    project.audio.buses = vec![bus("return")];
    project
}

fn two_levels() -> Fixture {
    Fixture::new(vec![("first", 0.25, 2), ("second", 0.0625, 2)])
}

#[test]
fn soloing_a_track_hears_it_through_its_output_and_its_sends() {
    let whole = left(two_tracks_and_a_return(), &two_levels(), 512);
    assert!(all_read(&whole, (0.25 + 0.0625) * 1.5), "nothing soloed");
    let mut soloed = two_tracks_and_a_return();
    soloed.timeline.tracks[0].audio.solo = true;
    let soloed = left(soloed, &two_levels(), 512);
    assert!(all_read(&soloed, 0.25 * 1.5), "{}", soloed[0]);
}

#[test]
fn soloing_a_bus_hears_only_what_flows_through_it() {
    let mut soloed = two_tracks_and_a_return();
    soloed.timeline.tracks[1].audio.sends.clear();
    soloed.audio.buses[0].solo = true;
    let soloed = left(soloed, &two_levels(), 512);
    assert!(
        all_read(&soloed, 0.25 * 0.5),
        "the first track's send alone, not its output: {}",
        soloed[0]
    );
}

#[test]
fn a_bus_between_two_solos_passes_all_it_receives() {
    let mut soloed = one_second_track("soloed", "first");
    soloed.audio.solo = true;
    soloed.audio.output = Some(bus_id("between"));
    let mut beside = one_second_track("beside", "second");
    beside.audio.output = Some(bus_id("between"));
    let outside = one_second_track("outside", "first");
    let mut project = project(vec![soloed, beside, outside], vec!["first", "second"]);
    let mut between = bus("between");
    between.output = Some(bus_id("last"));
    let mut last = bus("last");
    last.solo = true;
    project.audio.buses = vec![between, last];
    let mixed = left(project, &two_levels(), 512);
    assert!(
        all_read(&mixed, 0.25 + 0.0625),
        "the soloed track and the one beside it, without the one outside: {}",
        mixed[0]
    );
}

#[test]
fn an_unheard_bus_is_not_processed_and_its_tracks_are_not_read() {
    let mut source = one_second_track("source", "tone");
    source.audio.output = Some(bus_id("unheard"));
    source.audio.effects = vec![latency(5.0)];
    let mut project = project(vec![source], vec!["tone"]);
    let mut unheard = bus("unheard");
    unheard.effects = vec![latency(5.0)];
    unheard.muted = true;
    project.audio.buses = vec![unheard];
    let snapshot = EngineProject::new(project).expect("valid project");
    let tone = Fixture::new(vec![("tone", 0.5, 2)]);
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    assert_eq!(renderer.audio_needs(&snapshot, 0, 512), Ok(Vec::new()));
    renderer
        .render(&snapshot, 0, 512, &tone, TransportState::Playing)
        .expect("render");
    assert_eq!(renderer.samples_read, 0);
    assert!(
        renderer
            .nodes
            .iter()
            .all(|node| !node.processed && !node.live)
    );
    assert!(
        renderer.channel(0)[..512]
            .iter()
            .all(|&sample| sample == 0.0)
    );
}

#[test]
fn audio_needs_name_what_a_routed_mix_reads() {
    let mut grouped = one_second_track("grouped", "voice");
    grouped.audio.output = Some(bus_id("group"));
    let direct = one_second_track("direct", "music");
    let mut project = project(vec![grouped, direct], vec!["voice", "music"]);
    let mut group = bus("group");
    group.effects = vec![latency(10.0)];
    project.audio.buses = vec![group];
    project.audio.effects = vec![latency(2.0)];
    let snapshot = EngineProject::new(project).expect("valid project");
    let samples = |needs: Vec<AudioNeed>| {
        let mut needs = needs
            .into_iter()
            .map(|need| {
                (
                    need.source_id.as_str().to_owned(),
                    sample_floor(need.source_range.start().ticks(), RATE),
                    sample_at_or_after(need.source_range.end().ticks(), RATE),
                )
            })
            .collect::<Vec<_>>();
        needs.sort();
        needs
    };
    let window = |(id, from, to): &(String, i64, i64)| {
        let plane = vec![0.25; usize::try_from(to - from).expect("window")];
        (
            SourceId::new(id.clone()).expect("id"),
            AudioBlock {
                start_sample: *from,
                sample_rate: RATE,
                speakers: SpeakerLayout::STEREO,
                channels: vec![plane.clone(), plane],
            },
        )
    };

    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let seek = samples(renderer.audio_needs(&snapshot, 4_800, 512).expect("needs"));
    assert_eq!(seek.len(), 2);
    let exactly = Windows(seek.iter().map(window).collect());
    let status = renderer
        .render(&snapshot, 4_800, 512, &exactly, TransportState::Playing)
        .expect("render");
    assert!(status.is_complete(), "{:?}", status.missing_sources);

    let next = samples(renderer.audio_needs(&snapshot, 5_312, 512).expect("needs"));
    assert_eq!(
        next,
        [
            ("music".to_owned(), 5_312 + 96, 5_312 + 96 + 512),
            ("voice".to_owned(), 5_312 + 576, 5_312 + 576 + 512),
        ],
        "the direct track leads by the master's 2 ms, the grouped one by its bus's 10 ms more"
    );

    let too_short = Windows(
        seek.iter()
            .map(|(id, from, to)| window(&(id.clone(), *from, *to - 2)))
            .collect(),
    );
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let status = renderer
        .render(&snapshot, 4_800, 512, &too_short, TransportState::Playing)
        .expect("render");
    assert_eq!(status.missing_sources.len(), 2);
}

struct Windows(Vec<(SourceId, AudioBlock)>);

impl AudioBlockProvider for Windows {
    fn block(
        &self,
        source: &SourceId,
        _stream: Option<u32>,
        _start_sample: i64,
        _frames: usize,
    ) -> Option<AudioSpan<'_>> {
        self.0
            .iter()
            .find(|(id, _)| id == source)
            .map(|(_, block)| AudioSpan {
                block,
                starts_source: false,
                ends_source: false,
            })
    }
}

#[test]
fn the_reported_lookahead_is_the_longest_read_lead() {
    let lookahead_of = |project: Project| {
        let snapshot = EngineProject::new(project).expect("valid project");
        AudioRenderer::new(&snapshot, 2, 512)
            .expect("renderer")
            .required_lookahead_samples()
    };
    let mut project = three_paths(10.0, 2.5);
    project.timeline.tracks[0].audio.effects = vec![latency(1.0)];
    project.timeline.tracks[0].clips[0].audio.effects = vec![latency(0.5)];
    project.audio.effects = vec![latency(4.0)];
    assert_eq!(
        lookahead_of(project.clone()),
        24 + 48 + 480 + 120 + 192,
        "the clip's chain, the track's, both buses of its longer path and the master"
    );
    project.audio.buses[0].muted = true;
    assert_eq!(
        lookahead_of(project),
        24 + 48 + 480 + 120 + 192,
        "a mute moves no lead"
    );
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from((self.0 >> 33) % u64::try_from(bound).expect("bound")).expect("small")
    }

    fn chance(&mut self, one_in: usize) -> bool {
        self.below(one_in) == 0
    }
}

fn random_routing(random: &mut Lcg) -> (Project, Vec<bool>) {
    let track_count = 1 + random.below(6);
    let bus_count = random.below(6);
    let mut feeds_only_later: Vec<usize> = (0..bus_count).collect();
    for index in (1..bus_count).rev() {
        feeds_only_later.swap(index, random.below(index + 1));
    }
    let order = feeds_only_later;
    let name = |bus: usize| format!("bus-{bus}");
    let track_ref = |track: usize| track_key(&format!("track-{track}"));
    #[expect(clippy::cast_precision_loss, reason = "a small whole number")]
    let half_ms = |random: &mut Lcg, most: usize| random.below(most + 1) as f32 * 0.5;
    let effects = |random: &mut Lcg, keys: &[AudioNodeRef]| {
        let mut effects = Vec::new();
        if random.chance(2) {
            effects.push(latency(0.5 + half_ms(random, 7)));
        }
        if !keys.is_empty() && random.chance(3) {
            let key = keys[random.below(keys.len())].clone();
            effects.push(unity_compressor(half_ms(random, 4), Some(key)));
            if random.chance(2) {
                effects.push(latency(0.5 + half_ms(random, 3)));
            }
        }
        effects
    };
    let taps = [SendTap::PostFader, SendTap::PreFader];
    let route = |random: &mut Lcg, later: &[usize]| {
        let pick = |random: &mut Lcg| name(later[random.below(later.len())]);
        if later.is_empty() {
            return (None, Vec::new());
        }
        let output = random.chance(2).then(|| pick(random));
        let sends = (0..random.below(3))
            .map(|_| send(&pick(random), 1.0, taps[random.below(2)]))
            .collect();
        (output.map(|bus| BusId::new(bus).expect("id")), sends)
    };
    let every_track: Vec<AudioNodeRef> = (0..track_count).map(track_ref).collect();
    let mut buses: Vec<AudioBus> = (0..bus_count).map(|index| bus(&name(index))).collect();
    for (position, &index) in order.iter().enumerate() {
        let (output, sends) = route(random, &order[position + 1..]);
        let earlier = order[..position].iter().map(|&bus| bus_key(&name(bus)));
        let keys: Vec<AudioNodeRef> = every_track.iter().cloned().chain(earlier).collect();
        let bus = &mut buses[index];
        bus.output = output;
        bus.sends = sends;
        bus.effects = effects(random, &keys);
        bus.muted = random.chance(8);
        bus.solo = random.chance(10);
    }
    let tracks = (0..track_count)
        .map(|index| {
            let mut track = one_second_track(&format!("track-{index}"), &format!("s{index}"));
            let (output, sends) = route(random, &order);
            track.audio.output = output;
            track.audio.sends = sends;
            track.audio.effects = effects(random, &every_track[..index]);
            track.audio.muted = random.chance(8);
            track.audio.solo = random.chance(10);
            track
        })
        .collect::<Vec<_>>();
    let sources: Vec<String> = (0..tracks.len()).map(|index| format!("s{index}")).collect();
    let mut project = project(tracks, sources.iter().map(String::as_str).collect());
    project.settings.sample_rate = RATE_LOW;
    let every_node: Vec<AudioNodeRef> = every_track
        .iter()
        .cloned()
        .chain((0..bus_count).map(|bus| bus_key(&name(bus))))
        .collect();
    project.audio.buses = buses;
    project.audio.effects = effects(random, &every_node);
    let heard = project
        .audio_routing()
        .expect("an acyclic routing")
        .liveness(&project)
        .tracks;
    (project, heard)
}

const SWEEP_FRAMES: usize = 1_536;

fn impulse(track: usize) -> usize {
    400 + 97 * track
}

fn impulses(tracks: usize) -> Fixture {
    Fixture {
        blocks: (0..tracks)
            .map(|track| {
                let mut plane = vec![0.0; SWEEP_FRAMES + 512];
                plane[impulse(track)] = 0.25;
                (
                    SourceId::new(format!("s{track}")).expect("id"),
                    AudioBlock {
                        start_sample: 0,
                        sample_rate: RATE_LOW,
                        speakers: SpeakerLayout::MONO,
                        channels: vec![plane],
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn random_routings_mix_the_same_in_any_block_schedule() {
    let mut random = Lcg(0x5eed_0fab_0500);
    for graph in 0..200 {
        let (project, heard) = random_routing(&mut random);
        let tracks = project.timeline.tracks.len();
        let snapshot = EngineProject::new(project).expect("valid project");
        let sources = impulses(tracks);
        let whole = mix_in_blocks(&snapshot, &sources, (0, SWEEP_FRAMES), &[SWEEP_FRAMES]);
        let uneven = mix_in_blocks(&snapshot, &sources, (0, SWEEP_FRAMES), &[97, 1, 256, 33]);
        assert!(uneven == whole, "graph {graph} in uneven blocks");
        let seek = 380 + random.below(700);
        let seeked = mix_in_blocks(&snapshot, &sources, (seek, SWEEP_FRAMES), &[211]);
        assert!(
            seeked == whole[seek * 2..],
            "graph {graph} after a seek to {seek}"
        );
        for (index, frame) in whole.as_chunks::<2>().0.iter().enumerate() {
            let sample = f32::from_bits(frame[0]);
            assert!(sample.is_finite(), "graph {graph} sample {index}");
            let sounding = (0..tracks).find(|&track| impulse(track) == index);
            match sounding {
                Some(track) => assert_eq!(
                    sample != 0.0,
                    heard[track],
                    "graph {graph}: track {track}'s impulse reads {sample}"
                ),
                None => assert!(sample == 0.0, "graph {graph}: {sample} at {index}"),
            }
        }
    }
}

const KEY_ONSET: usize = 2_000;

fn track_key(id: &str) -> AudioNodeRef {
    AudioNodeRef::Track(TrackId::new(id.to_owned()).expect("id"))
}

fn bus_key(id: &str) -> AudioNodeRef {
    AudioNodeRef::Bus(bus_id(id))
}

fn sensitive_ducker(key: AudioNodeRef) -> AudioEffect {
    AudioEffect::Ducker {
        sidechain: key,
        threshold: 1.0e-4.into(),
        depth_db: (-18.0).into(),
        attack_ms: 2.0,
        release_ms: 40.0,
    }
}

fn keyed_compressor(key: AudioNodeRef) -> AudioEffect {
    AudioEffect::Compressor {
        threshold_db: (-60.0).into(),
        ratio: 4.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 2.0,
        release_ms: 40.0,
        lookahead_ms: 0.0,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: Some(key),
    }
}

fn voice_plane() -> Vec<f32> {
    let mut plane = vec![0.0; RATE as usize];
    plane[KEY_ONSET..KEY_ONSET + 6_000].fill(0.9);
    plane
}

fn music_and_voice() -> Fixture {
    let stereo = |id: &str, plane: Vec<f32>| {
        (
            SourceId::new(id.to_owned()).expect("id"),
            AudioBlock {
                start_sample: 0,
                sample_rate: RATE,
                speakers: SpeakerLayout::STEREO,
                channels: vec![plane.clone(), plane],
            },
        )
    };
    Fixture {
        blocks: vec![
            stereo("music", vec![0.25; RATE as usize]),
            stereo("voice", voice_plane()),
        ],
    }
}

fn ducked_by(program: &[f32], key: &[f32]) -> Vec<f32> {
    let AudioEffect::Ducker {
        threshold: Animated::Constant { value: threshold },
        depth_db: Animated::Constant { value: depth_db },
        attack_ms,
        release_ms,
        ..
    } = sensitive_ducker(track_key("voice"))
    else {
        unreachable!("a ducker with constant settings")
    };
    let mut ducker = alpha2_audio::Ducker::new(threshold, depth_db, attack_ms, release_ms);
    ducker.prepare(RATE, program.len());
    let mut output = vec![0.0; program.len()];
    ducker.process(
        &ProcessCtx {
            position: MediaTime::ZERO,
            sample_position: 0,
            sample_rate: RATE,
            transport: TransportState::Playing,
        },
        &[program, key],
        &mut [&mut output],
    );
    output
}

fn music_level() -> Vec<f32> {
    vec![0.25; MIXED]
}

fn assert_same_bits(mixed: &[f32], expected: &[f32], what: &str) {
    let differs = mixed
        .iter()
        .zip(expected)
        .position(|(mixed, expected)| mixed.to_bits() != expected.to_bits());
    assert_eq!(differs, None, "{what}");
}

fn music_and_silent_voice_tracks() -> (Track, Track) {
    let music = one_second_track("music", "music");
    let mut voice = one_second_track("voice", "voice");
    voice.audio.gain = Animated::Constant { value: 0.0 };
    (music, voice)
}

const MIXED: usize = 12_000;

#[test]
fn a_bus_keys_a_ducker() {
    let (mut music, mut voice) = music_and_silent_voice_tracks();
    music.audio.output = Some(bus_id("music"));
    voice.audio.gain = Animated::Constant { value: 1.0 };
    voice.audio.output = Some(bus_id("dialogue"));
    let mut project = project(vec![music, voice], vec!["music", "voice"]);
    let mut dialogue = bus("dialogue");
    dialogue.gain = Animated::Constant { value: 0.0 };
    let mut music_bus = bus("music");
    music_bus.effects = vec![sensitive_ducker(bus_key("dialogue"))];
    project.audio.buses = vec![music_bus, dialogue];
    let mixed = left(project, &music_and_voice(), MIXED);
    let expected = ducked_by(&music_level(), &voice_plane()[..MIXED]);
    assert!(all_read(&mixed[..KEY_ONSET], 0.25), "before the key sounds");
    assert!(
        mixed[KEY_ONSET] < 0.25,
        "ducked from the key's first sample"
    );
    assert_same_bits(&mixed, &expected, "the music bus under the dialogue bus");
}

#[test]
fn a_key_is_read_before_the_fader_and_after_the_effects() {
    let keyed_by_voice = |ducker: AudioEffect, voice_effects: Vec<AudioEffect>| {
        let (mut music, mut voice) = music_and_silent_voice_tracks();
        music.audio.effects = vec![ducker];
        voice.audio.effects = voice_effects;
        left(
            project(vec![music, voice], vec!["music", "voice"]),
            &music_and_voice(),
            MIXED,
        )
    };
    assert_same_bits(
        &keyed_by_voice(sensitive_ducker(track_key("voice")), Vec::new()),
        &ducked_by(&music_level(), &voice_plane()[..MIXED]),
        "a key whose fader is at zero",
    );

    let releasing_fast = || AudioEffect::Ducker {
        sidechain: track_key("voice"),
        threshold: 0.05.into(),
        depth_db: (-18.0).into(),
        attack_ms: 2.0,
        release_ms: 2.0,
    };
    let high_pass = AudioEffect::Eq {
        bands: vec![alpha2_model::EqBand {
            kind: alpha2_model::EqBandKind::HighPass,
            frequency_hz: 2_000.0.into(),
            q: 0.7.into(),
            gain_db: 0.0.into(),
        }],
    };
    let late = KEY_ONSET + 4_000;
    let steady = keyed_by_voice(releasing_fast(), Vec::new());
    assert!(steady[late] < 0.1, "{} under the steady key", steady[late]);
    let high_passed = keyed_by_voice(releasing_fast(), vec![high_pass]);
    assert!(
        (high_passed[late] - 0.25).abs() < 1.0e-3,
        "{} once the key's own filter has removed its steady level",
        high_passed[late]
    );
}

#[test]
fn a_muted_key_does_not_duck_and_a_solo_elsewhere_still_does() {
    let mix = |change: fn(&mut Project)| {
        let (mut music, voice) = music_and_silent_voice_tracks();
        music.audio.effects = vec![sensitive_ducker(track_key("voice"))];
        let mut project = project(vec![music, voice], vec!["music", "voice"]);
        change(&mut project);
        left(project, &music_and_voice(), MIXED)
    };
    let ducked = mix(|_| {});
    assert!(ducked[KEY_ONSET + 1_000] < 0.1);
    let muted = mix(|project| project.timeline.tracks[1].audio.muted = true);
    assert!(all_read(&muted, 0.25), "a muted key is silent");
    let soloed = mix(|project| project.timeline.tracks[0].audio.solo = true);
    assert_same_bits(&soloed, &ducked, "the soloed music still follows its key");
}

#[test]
fn a_key_into_the_middle_of_a_chain_is_aligned_with_the_program_there() {
    for after_ms in [0.0, 10.0, 3.5] {
        let (mut music, voice) = music_and_silent_voice_tracks();
        music.audio.output = Some(bus_id("music"));
        let mut project = project(vec![music, voice], vec!["music", "voice"]);
        let mut music_bus = bus("music");
        music_bus.effects = vec![
            latency(2.0),
            keyed_compressor(track_key("voice")),
            latency(after_ms),
        ];
        project.audio.buses = vec![music_bus];
        let mixed = left(project, &music_and_voice(), MIXED);
        let first_reduced = mixed
            .iter()
            .position(|sample| sample.to_bits() != 0.25_f32.to_bits());
        assert_eq!(
            first_reduced,
            Some(KEY_ONSET),
            "with {after_ms} ms of lookahead after the keyed compressor"
        );
    }
}

#[test]
fn a_master_effect_takes_a_key() {
    let (music, voice) = music_and_silent_voice_tracks();
    let mut project = project(vec![music, voice], vec!["music", "voice"]);
    project.audio.effects = vec![latency(5.0), sensitive_ducker(track_key("voice"))];
    let mixed = left(project, &music_and_voice(), MIXED);
    assert_same_bits(
        &mixed,
        &ducked_by(&music_level(), &voice_plane()[..MIXED]),
        "the master ducked under the voice track",
    );
}

#[test]
fn a_ducked_key_is_read_after_its_own_ducker() {
    let narration = {
        let mut plane = vec![0.0; RATE as usize];
        plane[KEY_ONSET + 2_000..KEY_ONSET + 4_000].fill(0.7);
        plane
    };
    let mut sources = music_and_voice();
    sources.blocks.push((
        SourceId::new("narration").expect("id"),
        AudioBlock {
            start_sample: 0,
            sample_rate: RATE,
            speakers: SpeakerLayout::STEREO,
            channels: vec![narration.clone(), narration.clone()],
        },
    ));
    let (mut music, mut voice) = music_and_silent_voice_tracks();
    music.audio.effects = vec![sensitive_ducker(track_key("voice"))];
    voice.audio.effects = vec![sensitive_ducker(track_key("narration"))];
    let mut silent_narration = one_second_track("narration", "narration");
    silent_narration.audio.gain = Animated::Constant { value: 0.0 };
    let mixed = left(
        project(
            vec![music, voice, silent_narration],
            vec!["music", "voice", "narration"],
        ),
        &sources,
        MIXED,
    );
    let ducked_voice = ducked_by(&voice_plane()[..MIXED], &narration[..MIXED]);
    assert_same_bits(
        &mixed,
        &ducked_by(&music_level(), &ducked_voice),
        "the music under the voice as the narration leaves it",
    );
}

#[test]
fn a_mono_render_of_a_centred_routed_mix_is_its_left_channel() {
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let (mut music, mut voice) = music_and_silent_voice_tracks();
    voice.audio.gain = Animated::Constant { value: 0.5 };
    voice.audio.output = Some(bus_id("dialogue"));
    music.audio.output = Some(bus_id("music"));
    music.audio.gain = keyframed(&[0, ms(100)], &[1.0, 0.5], &Interpolation::Linear);
    music.audio.sends = vec![
        send("room", 0.5, SendTap::PostFader),
        send("ahead", 0.25, SendTap::PreFader),
    ];
    let mut project = project(vec![music, voice], vec!["music", "voice"]);
    let mut music_bus = bus("music");
    music_bus.effects = vec![sensitive_ducker(bus_key("dialogue"))];
    music_bus.sends = vec![send("room", 0.5, SendTap::PostFader)];
    music_bus.gain = keyframed(&[0, ms(80)], &[0.5, 1.0], &Interpolation::Linear);
    let mut ahead = bus("ahead");
    ahead.effects = vec![latency(5.0)];
    project.audio.buses = vec![music_bus, bus("dialogue"), bus("room"), ahead];
    project.audio.effects = vec![keyed_compressor(track_key("voice"))];
    let snapshot = EngineProject::new(project).expect("valid project");
    let sources = music_and_voice();
    let render = |channels: usize| {
        let mut renderer = AudioRenderer::new(&snapshot, channels, 512).expect("renderer");
        let mut left = Vec::new();
        for start in (0..MIXED).step_by(500) {
            let frames = 500.min(MIXED - start);
            let status = renderer
                .render(
                    &snapshot,
                    i64::try_from(start).expect("small"),
                    frames,
                    &sources,
                    TransportState::Playing,
                )
                .expect("render");
            assert!(status.is_complete());
            left.extend_from_slice(&renderer.channel(0)[..frames]);
        }
        left
    };
    let stereo = render(2);
    assert!(stereo.iter().any(|&sample| sample != 0.0), "the mix sounds");
    assert_same_bits(&render(1), &stereo, "mono against the stereo left channel");
}
