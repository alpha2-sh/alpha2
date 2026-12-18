//! Clip channel maps (`audio.channel_map`) and audio stream selection (`audio.stream`).

use super::*;

use alpha2_media::Speaker;
use alpha2_model::{ChannelMap, ChannelTerm};

/// Constant planes per source stream, each block starting at sample zero.
struct Streams(Vec<((SourceId, Option<u32>), AudioBlock)>);

impl Streams {
    fn new(streams: &[(Option<u32>, SpeakerLayout, &[f32])]) -> Self {
        Self(
            streams
                .iter()
                .map(|(stream, speakers, values)| {
                    let block = AudioBlock {
                        start_sample: 0,
                        sample_rate: RATE,
                        speakers: *speakers,
                        channels: values
                            .iter()
                            .map(|value| vec![*value; RATE as usize])
                            .collect(),
                    };
                    (
                        (SourceId::new("mics".to_owned()).expect("id"), *stream),
                        block,
                    )
                })
                .collect(),
        )
    }
}

impl AudioBlockProvider for Streams {
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        _start_sample: i64,
        _frames: usize,
    ) -> Option<AudioSpan<'_>> {
        self.0
            .iter()
            .find(|((id, held), _)| id == source && *held == stream)
            .map(|(_, block)| AudioSpan::whole(block))
    }
}

fn quad() -> SpeakerLayout {
    SpeakerLayout::default_for(4).expect("quad")
}

fn lane(stream: Option<u32>, channel_map: Option<ChannelMap>) -> Project {
    let seconds = MediaTime::from_seconds(1).ticks();
    let mut clip = audio_clip("c1", "mics", 0, seconds);
    clip.audio.stream = stream;
    clip.audio.channel_map = channel_map;
    project(vec![track("a1", vec![clip])], vec!["mics"])
}

fn term(channel: u32, gain: f32) -> ChannelTerm {
    ChannelTerm { channel, gain }
}

fn rows(left: &[(u32, f32)], right: &[(u32, f32)]) -> ChannelMap {
    let row = |terms: &[(u32, f32)]| {
        terms
            .iter()
            .map(|&(channel, gain)| term(channel, gain))
            .collect()
    };
    ChannelMap {
        left: row(left),
        right: row(right),
    }
}

fn mixed(project: Project, provider: &Streams) -> (bool, [f32; 2]) {
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let status = renderer
        .render(&snapshot, 0, 64, provider, TransportState::Playing)
        .expect("render");
    (
        status.is_complete(),
        [renderer.channel(0)[32], renderer.channel(1)[32]],
    )
}

fn noise(seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..RATE as usize * 2)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            #[expect(clippy::cast_precision_loss, reason = "24 bits are exact in `f32`")]
            let value = (state >> 8) as f32 / 8_388_608.0 - 1.0;
            value
        })
        .collect()
}

fn four_noises() -> Streams {
    Streams(vec![(
        (SourceId::new("mics".to_owned()).expect("id"), None),
        AudioBlock {
            start_sample: 0,
            sample_rate: RATE,
            speakers: quad(),
            channels: (1..=4).map(noise).collect(),
        },
    )])
}

fn hash_of_four_blocks(project: Project, project_channels: usize) -> u64 {
    let provider = four_noises();
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, project_channels, 512).expect("renderer");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for block in 0..4 {
        let status = renderer
            .render(
                &snapshot,
                block * 480,
                480,
                &provider,
                TransportState::Playing,
            )
            .expect("render");
        assert!(status.is_complete());
        for channel in 0..project_channels {
            for sample in renderer.channel(channel) {
                for byte in sample.to_bits().to_le_bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
    }
    hash
}

#[test]
fn a_map_of_one_channel_plays_as_mono_and_of_two_as_a_stereo_pair() {
    let provider = Streams::new(&[(None, quad(), &[0.1, 0.2, 0.3, 0.4])]);
    assert_eq!(
        mixed(lane(None, Some(ChannelMap::mono(2))), &provider),
        (true, [0.3, 0.3])
    );
    assert_eq!(
        mixed(lane(None, Some(ChannelMap::pair(3, 1))), &provider),
        (true, [0.4, 0.2])
    );
    let (complete, folded) = mixed(lane(None, None), &provider);
    assert!(complete);
    // Four channels default to 4.0 (FL, FR, FC, BC): center at -3 dB, back center at -6 dB.
    let left = 0.1 + 0.3 * std::f32::consts::FRAC_1_SQRT_2 + 0.4 * 0.5;
    assert!((folded[0] - left).abs() < 1.0e-6, "{folded:?}");
}

#[test]
fn a_map_that_selects_is_the_selection_it_replaces() {
    let recorded_before_the_map: [(ChannelMap, usize, i64, bool, u64); 12] = [
        (ChannelMap::mono(3), 2, 2, false, 0xf01c_4de3_4154_c6f5),
        (ChannelMap::mono(3), 2, 3, false, 0x567b_f5b5_47c8_bc81),
        (ChannelMap::mono(3), 2, 3, true, 0xb36d_be78_868f_3875),
        (ChannelMap::mono(3), 1, 2, false, 0xcf53_7310_4ea1_7fab),
        (ChannelMap::mono(3), 1, 3, false, 0x7bb0_e980_1805_a1bc),
        (ChannelMap::mono(3), 1, 3, true, 0xcf97_b340_4d1c_c282),
        (ChannelMap::pair(2, 3), 2, 2, false, 0x6d73_2ba2_eaaf_7e93),
        (ChannelMap::pair(2, 3), 2, 3, false, 0x55af_fa70_607a_171f),
        (ChannelMap::pair(2, 3), 2, 3, true, 0x00b5_da74_ff0c_4485),
        (ChannelMap::pair(2, 3), 1, 2, false, 0x10f7_cda5_0f41_72b0),
        (ChannelMap::pair(2, 3), 1, 3, false, 0x0152_8587_ace5_d2e2),
        (ChannelMap::pair(2, 3), 1, 3, true, 0x0bd0_8c53_2316_d6d5),
    ];
    for (map, project_channels, source_half_seconds, preserve_pitch, hash) in
        recorded_before_the_map
    {
        let mut clip = audio_clip("c1", "mics", 0, TICKS_PER_SECOND);
        clip.source_range = TimeRange::new(
            MediaTime(0),
            MediaTime(TICKS_PER_SECOND * source_half_seconds / 2),
        )
        .expect("range");
        clip.audio.preserve_pitch = preserve_pitch;
        clip.audio.channel_map = Some(map.clone());
        let project = project(vec![track("a1", vec![clip])], vec!["mics"]);
        assert_eq!(
            hash_of_four_blocks(project, project_channels),
            hash,
            "{map:?} {project_channels} {source_half_seconds} {preserve_pitch}"
        );
    }
}

#[test]
fn terms_of_one_channel_merge() {
    let halves = rows(&[(1, 0.5), (1, 0.5)], &[(3, 0.25), (3, 0.5), (3, 0.25)]);
    for project_channels in [2, 1] {
        let merged = lane(None, Some(halves.clone()));
        let whole = lane(None, Some(ChannelMap::pair(1, 3)));
        assert_eq!(
            hash_of_four_blocks(merged, project_channels),
            hash_of_four_blocks(whole, project_channels)
        );
    }
}

#[test]
fn a_map_swaps_sums_and_inverts() {
    let provider = Streams::new(&[(None, quad(), &[0.1, 0.2, 0.25, 0.25])]);
    let bits = |map: ChannelMap| {
        let (complete, mixed) = mixed(lane(None, Some(map)), &provider);
        assert!(complete);
        mixed.map(f32::to_bits)
    };
    assert_eq!(
        bits(ChannelMap::pair(1, 0)),
        [0.2_f32, 0.1].map(f32::to_bits)
    );
    let sum = (0.1_f32 + 0.2).to_bits();
    assert_eq!(
        bits(rows(&[(0, 1.0), (1, 1.0)], &[(0, 1.0), (1, 1.0)])),
        [sum, sum]
    );
    assert_eq!(
        bits(rows(&[(0, -1.0)], &[(1, 1.0)])),
        [-0.1_f32, 0.2].map(f32::to_bits)
    );
    let silence = [0.0_f32.to_bits(); 2];
    assert_eq!(
        bits(rows(&[(2, 1.0), (3, -1.0)], &[(3, -1.0), (2, 1.0)])),
        silence
    );
    assert_eq!(
        bits(rows(&[(0, 1.0), (0, -1.0)], &[(1, 0.5), (1, -0.5)])),
        silence
    );
    assert_eq!(
        bits(rows(&[], &[(1, 1.0)])),
        [0.0_f32, 0.2].map(f32::to_bits)
    );
}

#[test]
fn a_map_folds_a_5_1_source_with_its_own_weights() {
    let values = [0.11_f32, 0.23, 0.31, 0.43, 0.53, 0.61];
    let surround = SpeakerLayout::default_for(6).expect("5.1");
    let provider = Streams::new(&[(None, surround, &values)]);
    let left = [(0, 1.0_f32), (2, 0.5), (4, 0.7), (3, 0.1)];
    let right = [(1, 1.0_f32), (2, 0.5), (5, -0.7)];
    let weighted = |terms: &[(u32, f32)]| {
        terms.iter().fold(0.0_f32, |sum, &(channel, gain)| {
            sum + gain * values[channel as usize]
        })
    };
    let snapshot = EngineProject::new(lane(None, Some(rows(&left, &right)))).expect("project");
    let mut stereo = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let status = stereo
        .render(&snapshot, 0, 64, &provider, TransportState::Playing)
        .expect("render");
    assert!(status.is_complete());
    assert_eq!(stereo.channel(0)[32].to_bits(), weighted(&left).to_bits());
    assert_eq!(stereo.channel(1)[32].to_bits(), weighted(&right).to_bits());

    let mut mono = AudioRenderer::new(&snapshot, 1, 512).expect("renderer");
    mono.render(&snapshot, 0, 64, &provider, TransportState::Playing)
        .expect("render");
    let center = 0.5_f32 * 0.5 + 0.5 * 0.5;
    let halved = [
        (0, 1.0_f32 * 0.5),
        (2, center),
        (4, 0.7 * 0.5),
        (3, 0.1 * 0.5),
        (1, 1.0 * 0.5),
        (5, -0.7 * 0.5),
    ];
    assert_eq!(mono.channel(0)[32].to_bits(), weighted(&halved).to_bits());
}

#[test]
fn channels_without_a_speaker_are_mappable() {
    let discrete = SpeakerLayout::new(&[Speaker::Unnamed; 3]).expect("layout");
    let provider = Streams::new(&[(None, discrete, &[0.1, 0.2, 0.3])]);
    assert_eq!(mixed(lane(None, None), &provider), (true, [0.0, 0.0]));
    assert_eq!(
        mixed(lane(None, Some(ChannelMap::mono(1))), &provider),
        (true, [0.2, 0.2])
    );
}

fn render_error(project: Project, provider: &Streams, hold: bool) -> Option<EngineError> {
    let snapshot = EngineProject::new(project).expect("valid project");
    let mut renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    renderer.set_hold_incomplete_blocks(hold);
    renderer
        .render(&snapshot, 0, 512, provider, TransportState::Playing)
        .err()
}

fn missing_channel(channel: u32, channels: usize) -> EngineError {
    EngineError::AudioMisfit {
        clip: "c1".to_owned(),
        misfit: crate::AudioMisfit::MissingChannel { channel, channels },
    }
}

#[test]
fn a_map_naming_a_channel_the_stream_lacks_fails_the_render() {
    let provider = Streams::new(&[(None, quad(), &[0.1, 0.2, 0.3, 0.4])]);
    for (map, channel) in [
        (ChannelMap::mono(4), 4),
        (rows(&[(0, 1.0)], &[(1, 1.0), (4, 0.0)]), 4),
        (rows(&[(5, 1.0), (5, -1.0)], &[(1, 1.0)]), 5),
    ] {
        for hold in [false, true] {
            assert_eq!(
                render_error(lane(None, Some(map.clone())), &provider, hold),
                Some(missing_channel(channel, 4)),
                "{map:?}"
            );
        }
    }
    let error = missing_channel(4, 4);
    assert_eq!(
        (error.code(), error.to_string()),
        (
            crate::ErrorCode::InvalidInput,
            "clip c1: channel 4 does not exist; the audio stream has 4 channels".to_owned()
        )
    );
}

#[test]
fn a_clip_reads_and_needs_the_stream_it_names() {
    let stereo = SpeakerLayout::default_for(2).expect("stereo");
    let provider = Streams::new(&[
        (None, stereo, &[0.5, 0.5]),
        (Some(1), quad(), &[0.1, 0.2, 0.3, 0.4]),
    ]);
    assert_eq!(
        mixed(lane(Some(1), Some(ChannelMap::mono(0))), &provider),
        (true, [0.1, 0.1])
    );
    assert_eq!(
        mixed(lane(None, Some(ChannelMap::mono(1))), &provider),
        (true, [0.5, 0.5])
    );
    assert!(!mixed(lane(Some(2), None), &provider).0);

    let snapshot = EngineProject::new(lane(Some(1), None)).expect("valid project");
    let renderer = AudioRenderer::new(&snapshot, 2, 512).expect("renderer");
    let needs = renderer.audio_needs(&snapshot, 0, 64).expect("needs");
    assert_ne!(needs.len(), 0);
    assert!(needs.iter().all(|need| need.stream == Some(1)));
}

#[test]
fn a_channel_map_has_a_term_and_stays_within_its_bounds() {
    let full: Vec<(u32, f32)> = (0..24).map(|channel| (channel, 1.0)).collect();
    let over: Vec<(u32, f32)> = (0..25).map(|at| (at % 24, 1.0)).collect();
    for refused in [
        rows(&[], &[]),
        rows(&[(24, 1.0)], &[]),
        rows(&[(0, 16.5)], &[(1, 1.0)]),
        rows(&[(0, 1.0)], &[(1, -16.5)]),
        rows(&[(0, f32::NAN)], &[(1, 1.0)]),
        rows(&over, &[(1, 1.0)]),
    ] {
        assert!(
            EngineProject::new(lane(None, Some(refused.clone()))).is_err(),
            "{refused:?}"
        );
    }
    for taken in [
        rows(&[(23, -16.0)], &[]),
        rows(&[], &[(0, 16.0)]),
        rows(&[(0, 1.0), (0, 1.0)], &[(0, 0.0)]),
        rows(&full, &full),
    ] {
        assert!(
            EngineProject::new(lane(Some(3), Some(taken.clone()))).is_ok(),
            "{taken:?}"
        );
    }
}

#[test]
fn a_channel_map_beyond_the_media_is_not_reported_as_a_missing_source() {
    let provider = Streams::new(&[(None, SpeakerLayout::STEREO, &[0.25, 0.5])]);
    assert_eq!(
        render_error(
            lane(None, Some(rows(&[(0, 1.0)], &[(2, 1.0)]))),
            &provider,
            true
        ),
        Some(missing_channel(2, 2))
    );
    assert_eq!(
        mixed(lane(None, Some(rows(&[(0, 1.0)], &[(1, 1.0)]))), &provider),
        (true, [0.25, 0.5])
    );
}

#[test]
fn a_block_whose_speakers_do_not_match_its_planes_fails_the_render() {
    let block = AudioBlock {
        start_sample: 0,
        sample_rate: RATE,
        speakers: SpeakerLayout::STEREO,
        channels: vec![vec![0.5; RATE as usize]],
    };
    let provider = Streams(vec![(
        (SourceId::new("mics".to_owned()).expect("id"), None),
        block,
    )]);
    let error = render_error(lane(None, None), &provider, false).expect("error");
    assert_eq!(
        error.to_string(),
        "clip c1: the audio block names 2 speakers for 1 channels"
    );
}
