use super::*;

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
        negotiate_output_config(&[f32_at(6)], 48_000),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(8)], 48_000),
        Some(f32_at(8))
    );
    // ALSA lists every count: stereo, then the fewest above it, then mono.
    let every = (1..=8).map(f32_at).collect::<Vec<_>>();
    assert_eq!(negotiate_output_config(&every, 48_000), Some(f32_at(2)));
    assert_eq!(
        negotiate_output_config(&[f32_at(1), f32_at(8), f32_at(6)], 48_000),
        Some(f32_at(6))
    );
    assert_eq!(
        negotiate_output_config(&[f32_at(1)], 48_000),
        Some(f32_at(1))
    );
    assert_eq!(negotiate_output_config(&[f32_at(0)], 48_000), None);
}

#[cfg(feature = "cpal-host")]
#[derive(Default)]
struct Counting {
    renders: Vec<(i64, usize, usize)>,
}

#[cfg(feature = "cpal-host")]
impl RealtimeAudioSource for Counting {
    fn render(&mut self, ctx: &alpha2_audio::ProcessCtx, output: &mut [&mut [f32]]) {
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
    assert_eq!(negotiate_output_config(&configs, 48_000), Some(configs[2]));
    assert_eq!(negotiate_output_config(&configs, 192_000), None);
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
