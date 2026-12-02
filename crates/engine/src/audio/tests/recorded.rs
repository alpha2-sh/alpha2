//! Mixes of projects without buses, pinned to the samples the mixer gave before it routed.

use super::*;

const SECONDS: i64 = 2;

fn noise(seed: u32, channels: usize) -> AudioBlock {
    let mut state = seed;
    #[expect(clippy::cast_precision_loss, reason = "24 bits are exact in `f32`")]
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 8) as f32 / (1_u32 << 24) as f32 - 0.5
    };
    let frames = RATE as usize * usize::try_from(SECONDS).expect("seconds");
    AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::default_for(channels).expect("layout"),
        channels: (0..channels)
            .map(|_| (0..frames).map(|_| next()).collect())
            .collect(),
    }
}

fn sources() -> Fixture {
    Fixture {
        blocks: [
            ("music", 0x9e37_79b9, 2),
            ("voice", 0x51ed_270b, 1),
            ("room", 0x2545_f491, 2),
        ]
        .into_iter()
        .map(|(id, seed, channels)| (SourceId::new(id).expect("id"), noise(seed, channels)))
        .collect(),
    }
}

fn eq() -> AudioEffect {
    AudioEffect::Eq {
        bands: vec![
            alpha2_model::EqBand {
                kind: alpha2_model::EqBandKind::HighPass,
                frequency_hz: 120.0.into(),
                q: 0.7.into(),
                gain_db: 0.0.into(),
            },
            alpha2_model::EqBand {
                kind: alpha2_model::EqBandKind::Peaking,
                frequency_hz: 2_500.0.into(),
                q: 1.4.into(),
                gain_db: 4.5.into(),
            },
        ],
    }
}

fn compressor(lookahead_ms: f32) -> AudioEffect {
    AudioEffect::Compressor {
        threshold_db: (-20.0).into(),
        ratio: 3.0.into(),
        knee_db: 0.0.into(),
        makeup_db: 0.0.into(),
        attack_ms: 4.0,
        release_ms: 60.0,
        lookahead_ms,
        detector: alpha2_model::Detector::Peak,
        detector_filter: None,
        sidechain: None,
    }
}

fn reverb() -> AudioEffect {
    AudioEffect::Reverb {
        room_size: 0.4,
        damping: 0.5,
        mix: 0.3.into(),
    }
}

fn processed() -> Project {
    let end = MediaTime::from_seconds(SECONDS).ticks();
    let ms = |value: i64| value * TICKS_PER_SECOND / 1_000;
    let mut music = track("music", vec![audio_clip("m1", "music", 0, end)]);
    music.audio.effects = vec![eq(), compressor(5.0)];
    music.audio.gain = keyframed(
        &[0, ms(700), ms(1_400)],
        &[0.9, 0.4],
        &Interpolation::Linear,
    );
    music.audio.pan = Animated::Constant { value: -0.3 };
    let mut voice = track(
        "voice",
        vec![
            audio_clip("v1", "voice", ms(100), ms(900)),
            audio_clip("v2", "voice", ms(850), ms(1_700)),
        ],
    );
    voice.clips[0].audio.fade_in = MediaTime(ms(40));
    voice.clips[0].audio.fade_out = MediaTime(ms(50));
    voice.clips[1].audio.effects = vec![compressor(2.5), reverb()];
    voice.clips[1].audio.pan = keyframed(&[ms(850), ms(1_700)], &[-1.0, 1.0], &Interpolation::Hold);
    voice.audio.effects = vec![reverb()];
    voice.audio.gain = Animated::Constant { value: 0.8 };
    let mut room = track("room", vec![audio_clip("r1", "room", ms(300), ms(1_900))]);
    room.audio.pan = keyframed(
        &[ms(300), ms(1_900)],
        &[0.75, -0.75],
        &Interpolation::Linear,
    );
    room.clips[0].audio.gain = Animated::Constant { value: 0.35 };
    let mut project = project(vec![music, voice, room], vec!["music", "voice", "room"]);
    project.audio.effects = vec![compressor(3.0)];
    project.audio.gain = keyframed(&[0, ms(1_000)], &[1.0, 0.7], &Interpolation::Linear);
    project.audio.limiter = Some(Limiter {
        threshold: 0.6,
        release_ms: 40.0,
    });
    project
}

fn hash_of_uneven_blocks_and_a_seek_back(project: Project) -> u64 {
    let snapshot = EngineProject::new(project).expect("valid project");
    let provider = sources();
    let mut renderer = AudioRenderer::new(&snapshot, 2, 1_024).expect("renderer");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |renderer: &mut AudioRenderer, from: usize, to: usize| {
        let mut position = from;
        for frames in [1_024, 64, 333, 1, 777].into_iter().cycle() {
            if position >= to {
                break;
            }
            let frames = frames.min(to - position);
            let status = renderer
                .render(
                    &snapshot,
                    i64::try_from(position).expect("small"),
                    frames,
                    &provider,
                    TransportState::Playing,
                )
                .expect("render");
            assert!(status.is_complete());
            for channel in 0..2 {
                for sample in &renderer.channel(channel)[..frames] {
                    for byte in sample.to_bits().to_le_bytes() {
                        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                    }
                }
            }
            position += frames;
        }
    };
    let rate = RATE as usize;
    mix(&mut renderer, 0, rate * 3 / 2);
    mix(&mut renderer, rate * 4 / 5, rate);
    hash
}

fn assert_recorded(recorded: &[(&str, u64)], fixtures: Vec<(&str, Project)>) {
    let mixed: Vec<(&str, u64)> = fixtures
        .into_iter()
        .map(|(name, project)| (name, hash_of_uneven_blocks_and_a_seek_back(project)))
        .collect();
    assert_eq!(
        mixed
            .iter()
            .map(|(name, hash)| format!("{name} {hash:016x}"))
            .collect::<Vec<_>>(),
        recorded
            .iter()
            .map(|(name, hash)| format!("{name} {hash:016x}"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_project_without_buses_mixes_the_bits_it_mixed() {
    let mut muted = processed();
    muted.timeline.tracks[1].audio.muted = true;
    let mut soloed = processed();
    soloed.timeline.tracks[0].audio.solo = true;
    soloed.timeline.tracks[2].audio.solo = true;
    soloed.timeline.tracks[2].audio.muted = true;
    assert_recorded(
        &[
            ("processed", 0xb58e_1492_77b2_ebe5),
            ("muted", 0xa474_39db_be3b_430a),
            ("soloed", 0xdf5a_761b_9b9b_352e),
        ],
        vec![
            ("processed", processed()),
            ("muted", muted),
            ("soloed", soloed),
        ],
    );
}

#[test]
fn ducking_as_an_effect_is_the_bits_of_the_track_stage() {
    assert_recorded(
        &[
            ("ducked", 0xa0fa_42aa_6896_2e6d),
            ("ducked twice", 0x8ae1_5e0e_a42a_8b74),
            ("ducked and soloed", 0xb852_cc2b_15ae_bd69),
        ],
        vec![
            ("ducked", ducked(&[(0, "voice")])),
            ("ducked twice", ducked(&[(0, "voice"), (2, "voice")])),
            ("ducked and soloed", {
                let mut project = ducked(&[(0, "voice")]);
                project.timeline.tracks[0].audio.solo = true;
                project
            }),
        ],
    );
}

fn ducked(ducks: &[(usize, &str)]) -> Project {
    let mut project = processed();
    for &(track, key) in ducks {
        duck(&mut project, track, key);
    }
    project
}
