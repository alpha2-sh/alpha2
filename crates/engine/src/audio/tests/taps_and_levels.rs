//! Taps and levels: a track's or bus's signal in line with the mix, and what each node measures.

use super::routing::{bus, bus_id, latency, noise_sources, one_second_track, routed_project, send};
use super::*;

use crate::{AudioTap, MAX_AUDIO_TAPS, NodeLevels, TapPoint};
use alpha2_model::SendTap;

const FRAMES: usize = 4_800;

fn tap(node: AudioNodeRef, point: TapPoint) -> AudioTap {
    AudioTap { node, point }
}

fn of_track(id: &str) -> AudioNodeRef {
    AudioNodeRef::Track(TrackId::new(id.to_owned()).expect("id"))
}

fn of_bus(id: &str) -> AudioNodeRef {
    AudioNodeRef::Bus(bus_id(id))
}

struct Played {
    mix: [Vec<f32>; 2],
    taps: Vec<[Vec<f32>; 2]>,
    levels: Vec<Vec<NodeLevels>>,
}

fn play(
    project: Project,
    provider: &dyn AudioBlockProvider,
    taps: &[AudioTap],
    levels: bool,
) -> Played {
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, 512, taps).expect("renderer");
    renderer.set_levels(levels);
    let mut played = Played {
        mix: [Vec::new(), Vec::new()],
        taps: vec![[Vec::new(), Vec::new()]; taps.len()],
        levels: Vec::new(),
    };
    for start in (0..FRAMES).step_by(500) {
        let frames = 500.min(FRAMES - start);
        let status = renderer
            .render(
                &snapshot,
                i64::try_from(start).expect("small"),
                frames,
                provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete());
        for channel in 0..2 {
            played.mix[channel].extend_from_slice(&renderer.channel(channel)[..frames]);
            for (index, tap) in played.taps.iter_mut().enumerate() {
                tap[channel].extend_from_slice(&renderer.tap_channel(index, channel)[..frames]);
            }
        }
        played.levels.push(renderer.levels().to_vec());
    }
    played
}

fn bits(planes: &[Vec<f32>; 2]) -> Vec<u32> {
    planes
        .iter()
        .flatten()
        .map(|sample| sample.to_bits())
        .collect()
}

fn sources() -> Fixture {
    noise_sources(&["voice", "music"])
}

#[test]
fn taps_do_not_change_the_mix() {
    let plain = play(routed_project(), &sources(), &[], false);
    let tapped = play(
        routed_project(),
        &sources(),
        &[
            tap(of_track("voice"), TapPoint::PostFader),
            tap(of_track("music"), TapPoint::PreFader),
            tap(of_bus("music"), TapPoint::PostFader),
            tap(of_bus("room"), TapPoint::PreFader),
            tap(of_bus("dialogue"), TapPoint::PostFader),
        ],
        true,
    );
    assert!(plain.mix[0].iter().any(|&sample| sample != 0.0));
    assert_eq!(bits(&tapped.mix), bits(&plain.mix));
    assert!(
        tapped
            .taps
            .iter()
            .all(|tap| tap[0].iter().any(|&sample| sample != 0.0)),
        "every tap sounds"
    );
}

#[test]
fn a_post_fader_tap_of_the_only_track_is_the_mix_before_the_master() {
    let mut only = one_second_track("voice", "voice");
    only.audio.gain = keyframed(
        &[0, TICKS_PER_SECOND / 20],
        &[0.25, 1.5],
        &Interpolation::Linear,
    );
    only.audio.pan = Animated::Constant { value: -0.3 };
    only.audio.effects = vec![latency(3.0)];
    let played = play(
        project(vec![only], vec!["voice"]),
        &sources(),
        &[tap(of_track("voice"), TapPoint::PostFader)],
        false,
    );
    assert!(played.mix[1].iter().any(|&sample| sample != 0.0));
    assert_eq!(bits(&played.taps[0]), bits(&played.mix));
}

#[test]
fn a_tap_lines_up_with_the_mix_whatever_the_node_leads_by() {
    let mut track = one_second_track("voice", "voice");
    track.audio.output = Some(bus_id("group"));
    track.audio.effects = vec![latency(4.0)];
    let mut group = bus("group");
    group.effects = vec![latency(6.0)];
    let mut routed = project(vec![track], vec!["voice"]);
    routed.audio.buses = vec![group];
    routed.audio.effects = vec![latency(10.0)];
    let snapshot = EngineProject::new(routed).expect("valid project");
    let taps = [
        tap(of_track("voice"), TapPoint::PreFader),
        tap(of_bus("group"), TapPoint::PostFader),
    ];
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, 512, &taps).expect("renderer");
    assert_eq!(renderer.required_lookahead_samples(), 480 + 288 + 192);
    let impulse = impulse_at(300, RATE as usize);
    renderer
        .render(&snapshot, 0, 512, &impulse, TransportState::Playing)
        .expect("render");
    let peak_at = |plane: &[f32]| {
        plane[..512]
            .iter()
            .position(|&sample| sample != 0.0)
            .filter(|&at| plane[at + 1..512].iter().all(|&sample| sample == 0.0))
    };
    assert_eq!(peak_at(renderer.channel(0)), Some(300), "the mix");
    assert_eq!(
        peak_at(renderer.tap_channel(0, 0)),
        Some(300),
        "the track's tap"
    );
    assert_eq!(
        peak_at(renderer.tap_channel(1, 0)),
        Some(300),
        "the bus's tap"
    );
}

#[test]
fn a_pre_fader_tap_ignores_the_fader() {
    let with_fader = |gain: f32, pan: f32| {
        let mut track = one_second_track("voice", "voice");
        track.audio.gain = Animated::Constant { value: gain };
        track.audio.pan = Animated::Constant { value: pan };
        play(
            project(vec![track], vec!["voice"]),
            &sources(),
            &[
                tap(of_track("voice"), TapPoint::PreFader),
                tap(of_track("voice"), TapPoint::PostFader),
            ],
            false,
        )
    };
    let unity = with_fader(1.0, 0.0);
    let turned_down = with_fader(0.125, 0.75);
    assert_eq!(bits(&turned_down.taps[0]), bits(&unity.taps[0]));
    assert_eq!(
        bits(&unity.taps[1]),
        bits(&unity.taps[0]),
        "at unity both read alike"
    );
    assert_ne!(bits(&turned_down.taps[1]), bits(&unity.taps[1]));
    assert_eq!(bits(&turned_down.taps[1]), bits(&turned_down.mix));
}

#[test]
fn a_muted_node_taps_silence_and_an_unheard_node_is_still_tapped() {
    let mut voice = one_second_track("voice", "voice");
    voice.audio.output = Some(bus_id("dialogue"));
    let mut music = one_second_track("music", "music");
    music.audio.solo = true;
    let mut muted = one_second_track("muted", "music");
    muted.audio.muted = true;
    let mut routed = project(vec![voice, music, muted], vec!["voice", "music"]);
    routed.audio.buses = vec![bus("dialogue")];
    let taps = [
        tap(of_track("voice"), TapPoint::PostFader),
        tap(of_bus("dialogue"), TapPoint::PostFader),
        tap(of_track("muted"), TapPoint::PreFader),
        tap(of_track("music"), TapPoint::PostFader),
    ];
    let played = play(routed.clone(), &sources(), &taps, false);
    assert_eq!(
        bits(&played.mix),
        bits(&played.taps[3]),
        "only the soloed track is heard"
    );
    assert!(played.taps[0][0].iter().any(|&sample| sample != 0.0));
    assert_eq!(
        bits(&played.taps[1]),
        bits(&played.taps[0]),
        "the unheard bus still sums the unheard track"
    );
    assert!(
        played.taps[2]
            .iter()
            .flatten()
            .all(|sample| sample.to_bits() == 0),
        "a muted track taps silence"
    );
}

#[test]
fn stems_of_every_top_level_node_sum_to_the_master_input() {
    let mut routed = routed_project();
    routed.audio.effects.clear();
    let taps = [
        tap(of_track("direct"), TapPoint::PostFader),
        tap(of_bus("room"), TapPoint::PostFader),
        tap(of_bus("music"), TapPoint::PostFader),
        tap(of_bus("dialogue"), TapPoint::PostFader),
    ];
    let played = play(routed, &sources(), &taps, false);
    for channel in 0..2 {
        let summed: Vec<f32> = (0..FRAMES)
            .map(|frame| {
                played
                    .taps
                    .iter()
                    .fold(0.0_f32, |sum, stem| sum + stem[channel][frame])
            })
            .collect();
        let differs = summed
            .iter()
            .zip(&played.mix[channel])
            .position(|(summed, mixed)| summed.to_bits() != mixed.to_bits());
        assert_eq!(
            differs, None,
            "channel {channel}: the first sample that differs"
        );
    }
}

#[test]
fn levels_are_the_peak_and_rms_of_the_block() {
    let mut routed = routed_project();
    routed.audio.effects.clear();
    routed.audio.buses[1].effects.clear();
    let nodes = ["voice", "music", "direct"].map(of_track);
    let buses = ["room", "music", "dialogue"].map(of_bus);
    let taps: Vec<AudioTap> = nodes
        .iter()
        .chain(&buses)
        .map(|node| tap(node.clone(), TapPoint::PostFader))
        .collect();
    let snapshot = EngineProject::new(routed).expect("valid project");
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, 512, &taps).expect("renderer");
    renderer.set_levels(true);
    assert!(
        renderer.levels().is_empty(),
        "nothing is measured before a block"
    );
    let provider = sources();
    let frames = 480;
    let last_block = 5 * 480;
    for start in (0..=last_block).step_by(frames) {
        renderer
            .render(&snapshot, start, frames, &provider, TransportState::Playing)
            .expect("render");
    }
    let levels = renderer.levels().to_vec();
    assert_eq!(
        levels
            .iter()
            .map(|levels| levels.node.clone())
            .collect::<Vec<_>>(),
        nodes
            .iter()
            .chain(&buses)
            .cloned()
            .map(Some)
            .chain([None])
            .collect::<Vec<_>>(),
        "tracks, then buses, then the master"
    );
    let expected = |plane: &[f32]| {
        let mut peak = 0.0_f32;
        let mut sums = [0.0_f32; 16];
        for (index, sample) in plane[..frames].iter().enumerate() {
            peak = peak.max(sample.abs());
            sums[index % 16] += sample * sample;
        }
        for width in [8, 4, 2, 1] {
            for lane in 0..width {
                sums[lane] = sums[2 * lane] + sums[2 * lane + 1];
            }
        }
        #[expect(clippy::cast_precision_loss, reason = "a block length")]
        let rms = libm::sqrtf(sums[0] / frames as f32);
        (peak.to_bits(), rms.to_bits())
    };
    for (index, node) in levels[..taps.len()].iter().enumerate() {
        assert_eq!(
            node.start_sample, last_block,
            "nothing in this project is read ahead"
        );
        for channel in 0..2 {
            assert_eq!(
                (node.peak[channel].to_bits(), node.rms[channel].to_bits()),
                expected(renderer.tap_channel(index, channel)),
                "{:?}, channel {channel}",
                node.node
            );
        }
        assert!(node.peak[0] > 0.0, "{:?} sounds", node.node);
    }
    let master = levels.last().expect("the master");
    for channel in 0..2 {
        assert_eq!(
            (
                master.peak[channel].to_bits(),
                master.rms[channel].to_bits()
            ),
            expected(renderer.channel(channel)),
            "the master, channel {channel}"
        );
    }
    assert!(master.peak[0] > 0.0);
    assert_eq!(
        levels.iter().map(|levels| levels.frames).max(),
        Some(frames)
    );
}

#[test]
fn levels_say_which_samples_they_measured() {
    let mut track = one_second_track("voice", "voice");
    track.audio.output = Some(bus_id("group"));
    let mut group = bus("group");
    group.effects = vec![latency(6.0)];
    let mut routed = project(vec![track], vec!["voice"]);
    routed.audio.buses = vec![group];
    routed.audio.effects = vec![latency(10.0)];
    let snapshot = EngineProject::new(routed).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer.set_levels(true);
    let impulse = impulse_at(2_000, RATE as usize);
    let mut heard = Vec::new();
    for start in (0..3_000_i64).step_by(250) {
        renderer
            .render(&snapshot, start, 250, &impulse, TransportState::Playing)
            .expect("render");
        let starts: Vec<i64> = renderer
            .levels()
            .iter()
            .map(|levels| levels.start_sample - start)
            .collect();
        assert_eq!(
            starts,
            [480 + 288, 480, 0],
            "the track, the bus, the master"
        );
        for levels in renderer.levels() {
            if levels.peak[0] > 0.0 {
                heard.push((levels.node.clone(), levels.start_sample));
            }
        }
    }
    let block_holding_the_impulse = |lead: i64| (2_000 - lead).div_euclid(250) * 250 + lead;
    assert_eq!(
        heard,
        [
            (Some(of_track("voice")), block_holding_the_impulse(768)),
            (Some(of_bus("group")), block_holding_the_impulse(480)),
            (None, 2_000),
        ],
        "each node measures the impulse in the block of its own samples"
    );
}

#[test]
fn a_block_missing_a_source_reports_no_levels() {
    let routed = routed_project();
    let snapshot = EngineProject::new(routed).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer.set_levels(true);
    let incomplete = sources().without("music");
    let status = renderer
        .render(&snapshot, 0, 256, &incomplete, TransportState::Playing)
        .expect("render");
    assert!(!status.is_complete());
    assert_eq!(renderer.levels().len(), 0);
    renderer
        .render(&snapshot, 0, 256, &sources(), TransportState::Playing)
        .expect("render");
    assert_eq!(renderer.levels().len(), 7);
    renderer.set_levels(false);
    assert_eq!(renderer.levels().len(), 0);
}

#[test]
fn setting_taps_resets_the_renderer() {
    let snapshot = EngineProject::new(routed_project()).expect("valid project");
    let provider = sources();
    let taps = [tap(of_bus("room"), TapPoint::PostFader)];
    let block = |renderer: &mut AudioRenderer, start: i64| {
        renderer
            .render(&snapshot, start, 512, &provider, TransportState::Playing)
            .expect("render");
        (
            bits(&[
                renderer.channel(0)[..512].to_vec(),
                renderer.channel(1)[..512].to_vec(),
            ]),
            renderer.tap_channel(0, 0).to_vec(),
        )
    };
    let mut fresh = AudioRenderer::with_taps(&snapshot, 2, 512, &taps).expect("renderer");
    fresh.set_continuity(AudioContinuity::ContinueSmallGaps);
    let expected = block(&mut fresh, 9_000);

    let mut played = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    played.set_continuity(AudioContinuity::ContinueSmallGaps);
    played.set_levels(true);
    block(&mut played, 8_000);
    played.set_taps(&snapshot, &taps).expect("taps");
    assert_eq!(played.taps(), 1);
    assert_eq!(played.continuity(), AudioContinuity::ContinueSmallGaps);
    let after = block(&mut played, 9_000);
    assert_eq!(after.0, expected.0, "the mix a fresh renderer gives");
    assert!(after.1.iter().any(|&sample| sample != 0.0));
    assert_eq!(
        after
            .1
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>(),
        expected
            .1
            .iter()
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>()
    );
    assert_eq!(played.levels().len(), 7, "levels stay on");
}

#[test]
fn more_taps_than_the_limit_or_an_unknown_node_is_refused() {
    let snapshot = EngineProject::new(routed_project()).expect("valid project");
    let voice = tap(of_track("voice"), TapPoint::PostFader);
    let most = vec![voice.clone(); MAX_AUDIO_TAPS];
    let mut renderer = AudioRenderer::with_taps(&snapshot, 2, 512, &most).expect("renderer");
    assert_eq!(renderer.taps(), MAX_AUDIO_TAPS);
    let too_many = vec![voice; MAX_AUDIO_TAPS + 1];
    for refused in [
        too_many.as_slice(),
        &[tap(of_track("absent"), TapPoint::PreFader)],
        &[tap(of_bus("voice"), TapPoint::PostFader)],
    ] {
        assert!(matches!(
            renderer.set_taps(&snapshot, refused),
            Err(EngineError::InvalidAudioConfiguration)
        ));
        assert!(matches!(
            AudioRenderer::with_taps(&snapshot, 2, 512, refused),
            Err(EngineError::InvalidAudioConfiguration)
        ));
        assert_eq!(renderer.taps(), MAX_AUDIO_TAPS, "a refusal changes nothing");
    }
    assert_eq!(renderer.tap_channel(MAX_AUDIO_TAPS, 0).len(), 0);
    assert_eq!(renderer.tap_channel(0, 2).len(), 0);
}

#[test]
fn a_tap_of_a_node_with_a_moving_fader_and_a_send_reads_what_its_output_carries() {
    let mut voice = one_second_track("voice", "voice");
    voice.audio.gain = keyframed(
        &[0, TICKS_PER_SECOND / 10],
        &[1.0, 0.25],
        &Interpolation::Linear,
    );
    voice.audio.sends = vec![send("room", 0.5, SendTap::PostFader)];
    let mut routed = project(vec![voice], vec!["voice"]);
    routed.audio.buses = vec![bus("room")];
    let played = play(
        routed,
        &sources(),
        &[
            tap(of_track("voice"), TapPoint::PostFader),
            tap(of_bus("room"), TapPoint::PostFader),
        ],
        false,
    );
    for channel in 0..2 {
        let summed: Vec<u32> = played.taps[0][channel]
            .iter()
            .zip(&played.taps[1][channel])
            .map(|(voice, room)| (voice + room).to_bits())
            .collect();
        assert_eq!(
            summed,
            played.mix[channel]
                .iter()
                .map(|sample| sample.to_bits())
                .collect::<Vec<_>>(),
            "channel {channel}"
        );
    }
}
