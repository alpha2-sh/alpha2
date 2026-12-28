use alpha2_audio::Gain;

use super::*;

#[derive(Default)]
struct CollectSink {
    samples: Vec<f32>,
    starts: Vec<i64>,
    finished: bool,
}

impl AudioBlockSink for CollectSink {
    fn write_audio(
        &mut self,
        block: &AudioBlock,
        _cancel: &CancelToken,
    ) -> Result<(), EncodeError> {
        self.starts.push(block.start_sample);
        self.samples.extend_from_slice(&block.channels[0]);
        Ok(())
    }
    fn finish_audio(&mut self, _cancel: &CancelToken) -> Result<(), EncodeError> {
        self.finished = true;
        Ok(())
    }
    fn abort_audio(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }
}

#[test]
fn offline_loop_uses_irregular_blocks_and_public_sink() {
    let mut graph = AudioGraph::new(ChannelLayout::Mono, 1);
    graph
        .clip_chain_mut(0)
        .expect("clip chain")
        .push(Gain::new(0.5))
        .expect("one input");
    let input = vec![vec![1.0; 1_001]];
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &input,
        &[32, 127, 511],
        &mut sink,
        &CancelToken::default(),
    )
    .expect("offline render");
    assert!(sink.finished);
    assert_eq!(sink.samples, vec![0.5; 1_001]);
    assert_eq!(sink.starts[0], 0);
}

/// A mono ramp whose every sample differs, so misplaced or reordered samples show.
fn ramp(frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|index| {
            let index = f32::from(u16::try_from(index).expect("short ramp"));
            (index * 0.013).sin() * 0.9
        })
        .collect()
}

fn offline_with_a_filter(block_sizes: &[usize]) -> CollectSink {
    let mut graph = AudioGraph::new(ChannelLayout::Mono, 1);
    let chain = graph.clip_chain_mut(0).expect("clip chain");
    chain.push(Gain::new(0.5)).expect("one input");
    chain
        .push(alpha2_audio::Biquad::new(
            alpha2_audio::BiquadKind::LowPass,
            2_000.0,
            0.7,
            0.0,
        ))
        .expect("one input");
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &[ramp(1_001)],
        block_sizes,
        &mut sink,
        &CancelToken::default(),
    )
    .expect("offline render");
    assert!(sink.finished);
    sink
}

#[test]
fn offline_audio_is_the_same_bits_in_any_block_schedule() {
    let irregular = offline_with_a_filter(&[32, 127, 511]);
    let whole = offline_with_a_filter(&[1_001]);
    assert_eq!(irregular.starts, [0, 32, 159, 670, 702, 829]);
    assert_eq!(whole.starts, [0]);
    assert_eq!(
        irregular
            .samples
            .iter()
            .map(|value| value.to_bits())
            .collect::<Vec<_>>(),
        whole
            .samples
            .iter()
            .map(|value| value.to_bits())
            .collect::<Vec<_>>()
    );
    assert!(whole.samples.iter().any(|value| value.abs() > 0.1));
}

#[test]
fn offline_inputs_must_be_exactly_the_graphs_buses() {
    let plane = || vec![0.25_f32; 64];
    for (name, layout, buses, planes) in [
        (
            "one stereo bus for a two-bus graph",
            ChannelLayout::Stereo,
            2,
            2,
        ),
        (
            "two stereo buses for a one-bus graph",
            ChannelLayout::Stereo,
            1,
            4,
        ),
        ("a stereo bus for a mono graph", ChannelLayout::Mono, 1, 2),
    ] {
        let mut graph = AudioGraph::new(layout, buses);
        let inputs = (0..planes).map(|_| plane()).collect::<Vec<_>>();
        let mut sink = CollectSink::default();
        assert!(
            matches!(
                render_offline(
                    &mut graph,
                    48_000,
                    &inputs,
                    &[64],
                    &mut sink,
                    &CancelToken::default(),
                ),
                Err(OfflineAudioError::InvalidInput)
            ),
            "{name}"
        );
        assert!(!sink.finished, "{name}: nothing is committed");
    }
    let mut graph = AudioGraph::new(ChannelLayout::Stereo, 2);
    let mut sink = CollectSink::default();
    render_offline(
        &mut graph,
        48_000,
        &(0..4).map(|_| plane()).collect::<Vec<_>>(),
        &[64],
        &mut sink,
        &CancelToken::default(),
    )
    .expect("matching buses render");
    assert!(sink.finished);
    assert!(
        sink.samples
            .iter()
            .all(|value| (value - 0.5).abs() < 1.0e-6)
    );
}

#[test]
fn a_device_that_lists_only_its_own_channel_count_is_opened_in_stereo() {
    let f32_at = |channels: u16| HostAudioConfig {
        channels,
        min_sample_rate: 44_100,
        max_sample_rate: 96_000,
        format: HostSampleFormat::F32,
    };
    // WASAPI lists only the mix format's channel count, `CoreAudio` the sum of stream channels.
    assert_eq!(
        negotiate_output_config(&[f32_at(6)], 48_000, false),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(8)], 48_000, false),
        Some(f32_at(8))
    );
    // ALSA lists every count: stereo, then the fewest above it, then mono.
    let every = (1..=8).map(f32_at).collect::<Vec<_>>();
    assert_eq!(
        negotiate_output_config(&every, 48_000, false),
        Some(f32_at(2))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(1), f32_at(8), f32_at(6)], 48_000, false),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(1)], 48_000, false),
        Some(f32_at(1))
    );
    assert_eq!(negotiate_output_config(&[f32_at(0)], 48_000, false), None);
}

#[cfg(feature = "cpal-host")]
#[derive(Default)]
struct Counting {
    renders: Vec<(i64, usize, usize)>,
}

#[cfg(feature = "cpal-host")]
impl RealtimeAudioSource for Counting {
    fn render(&mut self, ctx: &ProcessCtx, output: &mut [&mut [f32]]) {
        self.renders
            .push((ctx.sample_position, output.len(), output[0].len()));
        for (channel, plane) in output.iter_mut().enumerate() {
            for (offset, sample) in plane.iter_mut().enumerate() {
                let position = ctx.sample_position + i64::try_from(offset).expect("offset");
                *sample = f32::from(u16::try_from(position).expect("position"))
                    + f32::from(u8::try_from(channel).expect("channel")) * 0.5;
            }
        }
    }
}

#[test]
#[cfg(feature = "cpal-host")]
fn a_device_buffer_larger_than_the_callback_limit_is_rendered_in_pieces() {
    let mut source = Counting::default();
    let mut planar = [vec![0.0; 512], vec![0.0; 512]];
    let mut position = 0;
    // An ALSA or PipeWire period of 1 024 frames, then a WASAPI buffer's free space.
    for frames in [1_024, 700] {
        let mut data = vec![-1.0; frames * 2];
        assert!(fill_device_buffer(
            &mut source,
            &mut planar,
            &mut data,
            2,
            48_000,
            &mut position,
        ));
        let start = usize::try_from(position).expect("position") - frames;
        for (frame, pair) in data.as_chunks::<2>().0.iter().enumerate() {
            let expected = f32::from(u16::try_from(start + frame).expect("frame"));
            assert_eq!(pair.as_slice(), [expected, expected + 0.5]);
        }
    }
    assert_eq!(position, 1_724);
    assert_eq!(
        source.renders,
        [(0, 2, 512), (512, 2, 512), (1_024, 2, 512), (1_536, 2, 188)]
    );
}

#[test]
#[cfg(feature = "cpal-host")]
fn stereo_fills_a_wider_devices_first_two_channels_and_mono_a_mono_device() {
    let mut source = Counting::default();
    let mut planar = [vec![0.0; 4], vec![0.0; 4]];
    let mut position = 0;
    let mut data = vec![-1.0; 6 * 6];
    assert!(fill_device_buffer(
        &mut source,
        &mut planar,
        &mut data,
        6,
        48_000,
        &mut position
    ));
    for (frame, speakers) in data.as_chunks::<6>().0.iter().enumerate() {
        let expected = f32::from(u8::try_from(frame).expect("frame"));
        assert_eq!(
            speakers.as_slice(),
            [expected, expected + 0.5, 0.0, 0.0, 0.0, 0.0]
        );
    }
    let mut mono = vec![-1.0; 3];
    assert!(fill_device_buffer(
        &mut source,
        &mut planar,
        &mut mono,
        1,
        48_000,
        &mut position
    ));
    assert_eq!(mono, [6.0, 7.0, 8.0]);
    assert_eq!(source.renders, [(0, 2, 4), (4, 2, 2), (6, 1, 3)]);
    // A buffer that is not whole frames plays as silence and does not move the clock.
    let mut torn = vec![-1.0; 5];
    assert!(!fill_device_buffer(
        &mut source,
        &mut planar,
        &mut torn,
        2,
        48_000,
        &mut position
    ));
    assert_eq!(torn, [0.0; 5]);
    assert_eq!(position, 9);
}

#[test]
fn output_negotiation_is_deterministic_without_an_audio_device() {
    let configs = [
        HostAudioConfig {
            channels: 6,
            min_sample_rate: 48_000,
            max_sample_rate: 48_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 1,
            min_sample_rate: 44_100,
            max_sample_rate: 96_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 2,
            min_sample_rate: 48_000,
            max_sample_rate: 48_000,
            format: HostSampleFormat::F32,
        },
        HostAudioConfig {
            channels: 2,
            min_sample_rate: 44_100,
            max_sample_rate: 96_000,
            format: HostSampleFormat::I16,
        },
    ];
    assert_eq!(
        negotiate_output_config(&configs, 48_000, false),
        Some(configs[2])
    );
    assert_eq!(negotiate_output_config(&configs, 192_000, false), None);
}

#[test]
fn a_loudness_target_out_of_range_names_its_field() {
    assert!(
        LoudnessTarget::new(1.0, -1.0)
            .expect_err("loud")
            .starts_with("loudness.targetLufs")
    );
    assert!(
        LoudnessTarget::new(-14.0, -21.0)
            .expect_err("low ceiling")
            .starts_with("loudness.truePeakCeilingDbtp")
    );
}

#[test]
fn a_project_finds_an_output_whatever_the_rate_of_the_route_when_the_system_converts() {
    let route = |rate| {
        [1, 2].map(|channels| HostAudioConfig {
            channels,
            min_sample_rate: rate,
            max_sample_rate: rate,
            format: HostSampleFormat::F32,
        })
    };
    for route_rate in [48_000, 44_100, 24_000, 16_000] {
        let offered = route(route_rate);
        for project_rate in [44_100, 48_000, 96_000] {
            let found = |converts| negotiate_output_config(&offered, project_rate, converts);
            let same = route_rate == project_rate;
            assert_eq!(
                found(true),
                Some(offered[1]),
                "{project_rate} on {route_rate}"
            );
            assert_eq!(found(false), same.then_some(offered[1]));
        }
    }
}
