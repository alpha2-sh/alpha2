#![expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "test signals from small indices"
)]

use alpha2_time::{MediaTime, TICKS_PER_SECOND};

use crate::*;

const RATE: u32 = 48_000;

fn context(sample_position: i64) -> ProcessCtx {
    ProcessCtx {
        position: MediaTime(sample_position * TICKS_PER_SECOND / i64::from(RATE)),
        sample_position,
        sample_rate: RATE,
        transport: TransportState::Playing,
    }
}

struct Lane {
    lanes: [ControlLane; 1],
    values: Vec<f32>,
}

impl Lane {
    fn over(
        node: usize,
        samples: std::ops::Range<i64>,
        params: usize,
        value: impl Fn(i64, usize) -> f32,
    ) -> Self {
        let first_point = samples.start.div_euclid(CONTROL_INTERVAL);
        let last_point = (samples.end - 1).div_euclid(CONTROL_INTERVAL) + 1;
        let values = (first_point..=last_point)
            .flat_map(|point| (0..params).map(move |param| (point, param)))
            .map(|(point, param)| value(point, param))
            .collect::<Vec<_>>();
        Self {
            lanes: [ControlLane {
                node,
                first_point,
                points: usize::try_from(last_point - first_point + 1).expect("ascending"),
                offset: 0,
            }],
            values,
        }
    }

    fn controls(&self) -> Controls<'_> {
        Controls {
            lanes: &self.lanes,
            values: &self.values,
        }
    }
}

fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut state = seed;
    (0..frames)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f32::from(u16::try_from(state >> 16).expect("16 bits")) / 65_536.0 - 0.5
        })
        .collect()
}

fn assert_same_bits(actual: &[f32], expected: &[f32], what: &str) {
    assert_eq!(actual.len(), expected.len(), "{what}");
    if let Some(index) = actual
        .iter()
        .zip(expected)
        .position(|(actual, expected)| actual.to_bits() != expected.to_bits())
    {
        panic!(
            "{what}: sample {index} is {}, not {}",
            actual[index], expected[index]
        );
    }
}

struct Run<'a> {
    program: &'a [Vec<f32>; 2],
    key: Option<&'a [Vec<f32>; 2]>,
    blocks: &'a [usize],
    first_sample: i64,
}

impl Run<'_> {
    fn through(
        &self,
        chain: &mut ProcessorChain,
        lane: impl Fn(std::ops::Range<i64>) -> Option<Lane>,
    ) -> [Vec<f32>; 2] {
        let frames = self.program[0].len();
        let mut output = [vec![0.0; frames], vec![0.0; frames]];
        let mut start = 0;
        let mut sizes = self.blocks.iter().cycle();
        while start < frames {
            let end = (start + sizes.next().expect("a block size")).min(frames);
            let at = self.first_sample + i64::try_from(start).expect("small");
            let until = self.first_sample + i64::try_from(end).expect("small");
            let lane = lane(at..until);
            let controls = lane.as_ref().map(Lane::controls).unwrap_or_default();
            let keys = self
                .key
                .map(|key| [[&key[0][start..end], &key[1][start..end]]]);
            let (left, right) = output.split_at_mut(1);
            chain.process_controlled(
                &context(at),
                &[&self.program[0][start..end], &self.program[1][start..end]],
                keys.as_ref().map_or(&[], |keys| &keys[..]),
                &controls,
                &mut [&mut left[0][start..end], &mut right[0][start..end]],
            );
            start = end;
        }
        output
    }
}

fn chain_of(processor: impl Processor + 'static) -> ProcessorChain {
    let mut chain = ProcessorChain::new(ChannelLayout::Stereo);
    if processor.inputs_per_output() == 2 {
        chain.push_keyed(processor).expect("a keyed processor");
    } else {
        chain.push(processor).expect("one input per output");
    }
    chain.prepare(RATE, 256);
    chain
}

#[test]
fn a_lane_of_equal_values_is_no_lane() {
    type Chain = fn() -> ProcessorChain;
    let program = [noise(3_000, 1), noise(3_000, 2)];
    let key = [noise(3_000, 3), noise(3_000, 4)];
    let cases: [(&str, Chain, &[f32], bool); 5] = [
        (
            "a peaking band",
            || chain_of(Biquad::new(BiquadKind::Peaking, 900.0, 2.0, 9.0)),
            &[900.0, 2.0, 9.0],
            false,
        ),
        (
            "a compressor",
            || {
                chain_of(Compressor::new(
                    CompressorSettings::new(-30.0, 4.0, 2.0, 40.0).lookahead(3.0),
                ))
            },
            &[-30.0, 4.0, 0.0, 0.0],
            false,
        ),
        (
            "a keyed compressor",
            || {
                chain_of(
                    Compressor::new(CompressorSettings::new(-30.0, 4.0, 2.0, 40.0).lookahead(3.0))
                        .keyed(),
                )
            },
            &[-30.0, 4.0, 0.0, 0.0],
            true,
        ),
        (
            "a ducker",
            || chain_of(Ducker::new(0.05, -18.0, 2.0, 30.0)),
            &[0.05, -18.0],
            true,
        ),
        (
            "a reverb",
            || chain_of(SchroederReverb::new(0.6, 0.4, 0.3)),
            &[0.3],
            false,
        ),
    ];
    for (name, chain, values, keyed) in cases {
        let run = Run {
            program: &program,
            key: keyed.then_some(&key),
            blocks: &[97, 1, 256, 31],
            first_sample: 5,
        };
        let plain = run.through(&mut chain(), |_| None);
        let retuned = run.through(&mut chain(), |samples| {
            Some(Lane::over(0, samples, values.len(), |_, param| {
                values[param]
            }))
        });
        assert!(
            plain[0].iter().any(|&sample| sample != 0.0),
            "{name} sounds"
        );
        for channel in 0..2 {
            assert_same_bits(&retuned[channel], &plain[channel], name);
        }
    }
}

#[derive(Default)]
struct WritesItsSetting {
    from: f32,
    to: f32,
    phase: usize,
}

impl Processor for WritesItsSetting {
    fn prepare(&mut self, _sample_rate: u32, _max_block: usize) {}

    fn process(&mut self, _ctx: &ProcessCtx, inputs: &[&[f32]], outputs: &mut [&mut [f32]]) {
        for (input, output) in inputs.iter().zip(outputs.iter_mut()) {
            for (frame, output) in output[..input.len()].iter_mut().enumerate() {
                let progress = (self.phase + frame) as f32 / CONTROL_INTERVAL as f32;
                *output = self.from + (self.to - self.from) * progress;
            }
        }
    }

    fn control_params(&self) -> usize {
        2
    }

    fn control(&mut self, span: &ControlSpan<'_>) {
        for values in [span.from, span.to] {
            assert_eq!(values.len(), 2, "every parameter at once");
            assert_eq!(
                values[1].to_bits(),
                (-values[0]).to_bits(),
                "the values of one point"
            );
        }
        assert!(span.phase < 32, "a piece starts inside its interval");
        (self.from, self.to, self.phase) = (span.from[0], span.to[0], span.phase);
    }

    fn reset(&mut self) {}

    fn save_state(&self) -> StateBlob {
        StateBlob::default()
    }

    fn load_state(&mut self, _state: &StateBlob) -> Result<(), StateError> {
        Ok(())
    }
}

fn point_number(point: i64, param: usize) -> f32 {
    let number = point as f32;
    if param == 0 { number } else { -number }
}

fn point_of(sample: i64) -> u32 {
    (sample as f32 / CONTROL_INTERVAL as f32).to_bits()
}

#[test]
fn pieces_are_cut_on_the_control_grid() {
    let silence = [vec![0.0; 9_000], vec![0.0; 9_000]];
    for first_sample in [0_i64, 1, 31, 32, -33] {
        for block in [1_usize, 31, 32, 33, 4_096] {
            let mut chain = ProcessorChain::new(ChannelLayout::Stereo);
            chain
                .push(WritesItsSetting::default())
                .expect("one input per output");
            chain.prepare(RATE, 4_096);
            let run = Run {
                program: &silence,
                key: None,
                blocks: &[block],
                first_sample,
            };
            let written = run.through(&mut chain, |samples| {
                Some(Lane::over(0, samples, 2, point_number))
            });
            for (offset, &setting) in written[1].iter().enumerate() {
                let sample = first_sample + i64::try_from(offset).expect("small");
                assert_eq!(
                    setting.to_bits(),
                    point_of(sample),
                    "sample {sample} in blocks of {block} from {first_sample}"
                );
            }
        }
    }
}

#[test]
fn a_lane_is_read_at_the_position_of_the_audio_its_node_receives() {
    let silence = [vec![0.0; 2_000], vec![0.0; 2_000]];
    let mut chain = ProcessorChain::new(ChannelLayout::Stereo);
    chain
        .push(Compressor::new(
            CompressorSettings::new(0.0, 4.0, 5.0, 80.0).lookahead(10.0),
        ))
        .expect("one input per output");
    chain
        .push(WritesItsSetting::default())
        .expect("one input per output");
    chain.prepare(RATE, 512);
    let latency = i64::from(chain.latency_samples());
    assert_eq!(latency, 480);
    let run = Run {
        program: &silence,
        key: None,
        blocks: &[512, 7],
        first_sample: 1_000,
    };
    let written = run.through(&mut chain, |samples| {
        let received = samples.start - latency..samples.end - latency;
        Some(Lane::over(1, received, 2, point_number))
    });
    for (offset, &setting) in written[0].iter().enumerate() {
        let received = 1_000 + i64::try_from(offset).expect("small") - latency;
        assert_eq!(
            setting.to_bits(),
            point_of(received),
            "the sample received at {received}"
        );
    }
}

#[test]
fn a_block_in_place_is_cut_on_the_same_grid() {
    let mut chain = ProcessorChain::new(ChannelLayout::Stereo);
    chain
        .push(WritesItsSetting::default())
        .expect("one input per output");
    chain.prepare_nodes(RATE, 300);
    let mut buffer = [vec![0.0; 300], vec![0.0; 300]];
    let mut spare = [vec![0.0; 300], vec![0.0; 300]];
    let lane = Lane::over(0, 70..370, 2, point_number);
    chain.process_in_place_controlled(&context(70), &lane.controls(), &mut buffer, &mut spare, 300);
    for (offset, &setting) in buffer[0].iter().enumerate() {
        let sample = 70 + i64::try_from(offset).expect("small");
        assert_eq!(setting.to_bits(), point_of(sample), "sample {sample}");
    }
}

#[test]
fn a_sample_outside_its_lane_takes_the_nearest_point() {
    let silence = [vec![0.0; 320], vec![0.0; 320]];
    let mut chain = ProcessorChain::new(ChannelLayout::Stereo);
    chain
        .push(WritesItsSetting::default())
        .expect("one input per output");
    chain.prepare(RATE, 320);
    let run = Run {
        program: &silence,
        key: None,
        blocks: &[320],
        first_sample: 0,
    };
    let written = run.through(&mut chain, |_| {
        Some(Lane::over(0, 96..160, 2, point_number))
    });
    let settings: Vec<u32> = [0, 100, 130, 200, 319]
        .into_iter()
        .map(|sample: usize| written[0][sample].to_bits())
        .collect();
    assert_eq!(
        settings,
        [3.0_f32, 3.125, 4.0625, 5.0, 5.0].map(f32::to_bits),
        "before the first point, between points, and held at and after the last"
    );
}

#[test]
fn retuning_keeps_signal_history() {
    let tone: Vec<f32> = (0..4_800_u16)
        .map(|index| {
            let phase = core::f64::consts::TAU * 1_000.0 * f64::from(index) / f64::from(RATE);
            (0.5 * libm::sin(phase)) as f32
        })
        .collect();
    let program = [tone.clone(), tone];
    let step_at = 2_400_i64;
    let band = |gain_db: f32| Biquad::new(BiquadKind::Peaking, 1_000.0, 4.0, gain_db);
    let run = Run {
        program: &program,
        key: None,
        blocks: &[256],
        first_sample: 0,
    };
    let steady = run.through(&mut chain_of(band(6.0)), |_| None);
    let stepped = run.through(&mut chain_of(band(6.0)), |samples| {
        Some(Lane::over(0, samples, 3, |point, param| {
            let gain_db = if point * CONTROL_INTERVAL < step_at {
                6.0
            } else {
                6.01
            };
            [1_000.0, 4.0, gain_db][param]
        }))
    });
    let step = usize::try_from(step_at - CONTROL_INTERVAL).expect("positive");
    assert_same_bits(
        &stepped[0][..step],
        &steady[0][..step],
        "before the interval that ends at the step",
    );
    let largest_change = stepped[0][step..]
        .iter()
        .zip(&steady[0][step..])
        .map(|(stepped, steady)| (stepped - steady).abs())
        .fold(0.0_f32, f32::max);
    let peak = steady[0].iter().fold(0.0_f32, |peak, x| peak.max(x.abs()));
    let step_ratio = libm::exp10f(0.01 / 20.0) - 1.0;
    assert!(largest_change > 0.0, "the step is heard");
    assert!(
        largest_change <= peak * step_ratio * 1.5,
        "a 0.01 dB step moved a sample by {largest_change} of a peak of {peak}"
    );
}

#[test]
fn retuning_to_the_values_in_effect_changes_nothing() {
    let input = noise(128, 9);
    let mut retuned = Biquad::new(BiquadKind::Peaking, 900.0, 2.0, 9.0);
    let mut plain = retuned.clone();
    retuned.prepare(RATE, 64);
    plain.prepare(RATE, 64);
    let mut heard = [vec![0.0; 128], vec![0.0; 128]];
    for (block, range) in [0..64, 64..128].into_iter().enumerate() {
        let own = [900.0, 2.0, 9.0];
        retuned.control(&ControlSpan {
            from: &own,
            to: &own,
            phase: 7,
        });
        retuned.control(&ControlSpan {
            from: &own[..2],
            to: &[20.0, 1.0],
            phase: 0,
        });
        let ctx = context(i64::try_from(block * 64).expect("small"));
        retuned.process(
            &ctx,
            &[&input[range.clone()]],
            &mut [&mut heard[0][range.clone()]],
        );
        plain.process(&ctx, &[&input[range.clone()]], &mut [&mut heard[1][range]]);
    }
    assert_same_bits(&heard[0], &heard[1], "a band retuned to its own values");
    assert_eq!(retuned.save_state(), plain.save_state());
}

#[test]
fn a_retuned_processor_clamps_as_its_constructor_does() {
    let input = [noise(256, 5), noise(256, 6)];
    let run = Run {
        program: &input,
        key: None,
        blocks: &[256],
        first_sample: 0,
    };
    let built = run.through(
        &mut chain_of(Compressor::new(CompressorSettings::new(
            -200.0, 1_000.0, 2.0, 40.0,
        ))),
        |_| None,
    );
    let retuned = run.through(
        &mut chain_of(Compressor::new(CompressorSettings::new(
            -30.0, 4.0, 2.0, 40.0,
        ))),
        |samples| {
            Some(Lane::over(0, samples, 4, |_, param| {
                [-200.0, 1_000.0, -5.0, 0.0][param]
            }))
        },
    );
    assert_same_bits(&retuned[0], &built[0], "a compressor past its ranges");
    let wet = run.through(&mut chain_of(SchroederReverb::new(0.6, 0.4, 1.0)), |_| None);
    let past_wet = run.through(
        &mut chain_of(SchroederReverb::new(0.6, 0.4, 0.0)),
        |samples| Some(Lane::over(0, samples, 1, |_, _| 7.0)),
    );
    assert_same_bits(&past_wet[1], &wet[1], "a reverb mixed past wet");
}

#[test]
fn a_retuned_processor_moves_in_a_straight_line_between_points() {
    let level = [vec![0.5_f32; 96], vec![0.5; 96]];
    let run = Run {
        program: &level,
        key: None,
        blocks: &[5, 64, 3],
        first_sample: 32,
    };
    let fading_to_wet = run.through(
        &mut chain_of(SchroederReverb::new(0.6, 0.4, 0.0)),
        |samples| {
            Some(Lane::over(
                0,
                samples,
                1,
                |point, _| {
                    if point < 2 { 0.0 } else { 1.0 }
                },
            ))
        },
    );
    let expected: Vec<f32> = (0..96_u8)
        .map(|frame| match frame {
            0..32 => 0.5 * (1.0 - f32::from(frame) / 32.0),
            _ => 0.0,
        })
        .collect();
    assert_same_bits(
        &fading_to_wet[0],
        &expected,
        "a dry level fading to an all-wet reverb that is still silent",
    );
}
