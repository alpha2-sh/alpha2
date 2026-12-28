//! `alpha2.silence`: non-speech interval extractor plugin backed by Silero VAD (`vad.onnx`).
//!
//! Runs Silero VAD in `tract` over 512-sample 16 kHz mono blocks and emits scored silence
//! intervals. Params: `threshold` (0.5), `min_silence_ms` (200).

use alpha2_plugin_sdk::{
    Audio, Context, Direction, Emitter, Error, Extractor, Host, NumberParam, TICKS_PER_SECOND,
};
use tract_onnx::prelude::*;

/// The model's rate.
const RATE: i64 = 16_000;
/// Samples per block, as the descriptor asks.
const BLOCK: usize = 512;
/// Samples of the previous block the model reads before each block.
const CONTEXT: usize = 64;
/// Samples per millisecond at the model's rate.
const SAMPLES_PER_MS: f64 = 16.0;
/// The hysteresis below `threshold` at which speech ends.
const RELEASE: f32 = 0.15;
/// The probability below which speech always ends, as Silero's `get_speech_timestamps` floors it.
const RELEASE_FLOOR: f32 = 0.01;
/// The probability from which a block before speech counts as its start: the model rises over a
/// block or two after a word begins.
const RISE: f32 = 0.1;
const RISE_BLOCKS: usize = 2;

type Model = std::sync::Arc<TypedRunnableModel>;

fn load(bytes: &[u8]) -> TractResult<Model> {
    tract_onnx::onnx()
        .model_for_read(&mut &*bytes)?
        .with_input_fact(0, f32::fact([1, CONTEXT + BLOCK]).into())?
        .with_input_fact(1, f32::fact([2, 1, 128]).into())?
        .into_optimized()?
        .into_runnable()
}

/// The extractor.
pub struct Silence {
    model: Model,
    state: Tensor,
    context: [f32; CONTEXT],
    /// Each delivered block's first sample and its probability of speech.
    blocks: Vec<(i64, f32)>,
    threshold: f32,
    /// The shortest silence kept, in samples.
    shortest: i64,
    /// The range in samples, both ends rounded up as the session rounds them.
    range: (i64, i64),
    /// The range's start in ticks.
    range_start: i64,
    /// The range's end in ticks.
    range_end: i64,
}

const PARAMS: [NumberParam; 2] = [
    NumberParam {
        key: "threshold",
        default: 0.5,
        min: 0.05,
        max: 0.95,
    },
    NumberParam {
        key: "min_silence_ms",
        default: 200.0,
        min: 0.0,
        max: 60_000.0,
    },
];

/// The first sample at or after `ticks`.
fn to_sample_ceil(ticks: i64) -> i64 {
    (ticks * RATE).div_euclid(TICKS_PER_SECOND)
        + i64::from((ticks * RATE).rem_euclid(TICKS_PER_SECOND) != 0)
}

fn to_ticks(sample: i64) -> i64 {
    sample * TICKS_PER_SECOND / RATE
}

impl Silence {
    fn fresh_state() -> Tensor {
        Tensor::zero::<f32>(&[2, 1, 128]).unwrap_or_else(|_| tensor0(0.0_f32))
    }

    /// The probability of speech in `samples`, one block, after the previous block's context.
    fn probability(&mut self, samples: &[f32]) -> Result<f32, Error> {
        let mut input = Vec::with_capacity(CONTEXT + BLOCK);
        input.extend_from_slice(&self.context);
        input.extend_from_slice(samples);
        input.resize(CONTEXT + BLOCK, 0.0);
        let input = Tensor::from_shape(&[1, CONTEXT + BLOCK], &input)
            .map_err(|error| Error(error.to_string()))?;
        let state = std::mem::replace(&mut self.state, Self::fresh_state());
        let mut outputs = self
            .model
            .run(tvec!(input.into_tvalue(), state.into_tvalue()))
            .map_err(|error| Error(format!("the model failed: {error}")))?;
        let next = outputs.pop().ok_or("the model gave no state")?;
        let probability = outputs.pop().ok_or("the model gave no probability")?;
        self.state = next.into_tensor();
        // A block shorter than the context, the last of a range, shifts into it.
        if let Some(tail) = samples.len().checked_sub(CONTEXT) {
            self.context.copy_from_slice(&samples[tail..]);
        } else {
            self.context.rotate_left(samples.len());
            self.context[CONTEXT - samples.len()..].copy_from_slice(samples);
        }
        let value = probability
            .to_plain_array_view::<f32>()
            .ok()
            .and_then(|values| values.iter().next().copied())
            .ok_or("the probability is not a float")?;
        Ok(value)
    }
}

impl Extractor for Silence {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        if context
            .passes
            .iter()
            .any(|pass| pass.direction == Direction::Backward)
        {
            return Err("alpha2.silence reads forward passes".into());
        }
        let bytes = host
            .resource("vad.onnx")
            .ok_or("no resource named vad.onnx")?;
        let model =
            load(&bytes).map_err(|error| Error(format!("vad.onnx does not load: {error}")))?;
        let [threshold, min_silence_ms] = context.number_params("alpha2.silence", &PARAMS)?;
        #[allow(clippy::cast_possible_truncation)]
        let threshold = threshold as f32;
        #[allow(clippy::cast_possible_truncation)]
        let shortest = (min_silence_ms * SAMPLES_PER_MS) as i64;
        Ok(Self {
            model,
            state: Self::fresh_state(),
            context: [0.0; CONTEXT],
            blocks: Vec::new(),
            threshold,
            shortest,
            range: (
                to_sample_ceil(context.range.start),
                to_sample_ceil(context.range.end),
            ),
            range_start: context.range.start,
            range_end: context.range.end,
        })
    }

    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        self.state = Self::fresh_state();
        self.context = [0.0; CONTEXT];
        Ok(())
    }

    fn audio(&mut self, block: &Audio<'_>, _out: &mut Emitter) -> Result<(), Error> {
        let frames = usize::try_from(block.frames)
            .unwrap_or(0)
            .min(block.samples.len());
        let probability = self.probability(&block.samples[..frames])?;
        self.blocks.push((block.start_sample, probability));
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        for silence in self.silences() {
            out.interval(
                "silence",
                silence.start,
                silence.end,
                None,
                Some(silence.score),
            );
        }
        Ok(())
    }
}

struct Found {
    start: i64,
    end: i64,
    score: f32,
}

impl Silence {
    fn silences(&mut self) -> Vec<Found> {
        let mut found = Vec::new();
        self.blocks.sort_by_key(|(start, _)| *start);
        self.blocks.dedup_by_key(|(start, _)| *start);
        let speech = speech(&self.blocks, self.threshold);
        let (first, last) = self.range;
        let block = i64::try_from(BLOCK).unwrap_or(i64::MAX);
        let heard_from_first = self
            .blocks
            .first()
            .is_some_and(|(start, _)| *start <= first);
        let mut index = 0;
        while index < self.blocks.len() {
            if speech[index] {
                index += 1;
                continue;
            }
            let run_end = (index..self.blocks.len())
                .find(|&at| speech[at])
                .unwrap_or(self.blocks.len());
            // Blocks that already fell below the threshold before the run belong to it; blocks
            // already rising into the next speech do not.
            let mut from = index;
            while from > 0 && self.blocks[from - 1].1 < self.threshold {
                from -= 1;
            }
            let mut to = run_end;
            while run_end < self.blocks.len()
                && to > from + 1
                && run_end - to < RISE_BLOCKS
                && self.blocks[to - 1].1 >= RISE
            {
                to -= 1;
            }
            let leading = from == 0 && heard_from_first;
            let start = if leading { first } else { self.blocks[from].0 };
            let end = if run_end == self.blocks.len() {
                last
            } else {
                self.blocks[to].0
            };
            let (start, end) = (
                start.max(first),
                end.min(last).min(self.blocks[to - 1].0 + block).max(start),
            );
            let end = if run_end == self.blocks.len() {
                last
            } else {
                end
            };
            #[allow(clippy::cast_precision_loss)]
            let score = 1.0
                - self.blocks[from..to]
                    .iter()
                    .map(|(_, probability)| probability)
                    .sum::<f32>()
                    / (to - from) as f32;
            if end - start >= self.shortest.max(1) {
                let start = if leading {
                    self.range_start
                } else {
                    to_ticks(start).max(self.range_start)
                };
                let end = to_ticks(end).min(self.range_end);
                if end > start {
                    found.push(Found { start, end, score });
                }
            }
            index = run_end;
        }
        found
    }
}

/// Whether each block is speech: it starts at `threshold` and ends below `threshold - 0.15`, or
/// below 0.01 for thresholds under 0.16.
fn speech(blocks: &[(i64, f32)], threshold: f32) -> Vec<bool> {
    let release = (threshold - RELEASE).max(RELEASE_FLOOR);
    let mut speaking = false;
    blocks
        .iter()
        .map(|&(_, probability)| {
            if probability >= threshold {
                speaking = true;
            } else if probability < release {
                speaking = false;
            }
            speaking
        })
        .collect()
}

alpha2_plugin_sdk::export_extractor!(Silence);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_declares_the_defaults_and_bounds_the_plugin_uses() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Silence as Extractor>::DESCRIPTOR).expect("descriptor");
        for param in PARAMS {
            let schema = &descriptor["params_schema"]["properties"][param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
    }

    fn blocks(probabilities: &[f32]) -> Vec<(i64, f32)> {
        (0_i64..).zip(probabilities.iter().copied()).collect()
    }

    #[test]
    fn speech_at_the_default_threshold_ends_fifteen_hundredths_below_it() {
        let probabilities = [0.1, 0.6, 0.4, 0.36, 0.34, 0.5, 0.2, 0.0];
        assert_eq!(
            speech(&blocks(&probabilities), 0.5),
            [false, true, true, true, false, true, false, false]
        );
    }

    #[test]
    fn speech_at_a_low_threshold_ends_near_zero() {
        let probabilities = [0.0, 0.06, 0.02, 0.009, 0.05, 0.005];
        assert_eq!(
            speech(&blocks(&probabilities), 0.05),
            [false, true, true, false, true, false]
        );
    }

    const SPEECH: f32 = 0.99;

    fn silences_in(probabilities: &[f32], threshold: f32) -> Vec<(i64, i64)> {
        let block = i64::try_from(BLOCK).expect("block");
        let blocks: Vec<(i64, f32)> = (0_i64..)
            .map(|index| index * block)
            .zip(probabilities.iter().copied())
            .collect();
        let end = i64::try_from(blocks.len()).expect("blocks") * block;
        let mut plugin = Silence {
            model: load(include_bytes!("../resources/vad.onnx")).expect("model"),
            state: Silence::fresh_state(),
            context: [0.0; CONTEXT],
            blocks,
            threshold,
            shortest: 200 * 16,
            range: (0, end),
            range_start: 0,
            range_end: to_ticks(end),
        };
        plugin
            .silences()
            .iter()
            .map(|silence| (silence.start, silence.end))
            .collect()
    }

    fn ticks_of_block(block: i64) -> i64 {
        to_ticks(block * i64::try_from(BLOCK).expect("block"))
    }

    fn pause_of(probability: f32, speech_after: usize) -> Vec<f32> {
        let mut all = vec![SPEECH; 5];
        all.extend([probability; 100]);
        all.extend(vec![SPEECH; speech_after]);
        all
    }

    #[test]
    fn a_long_pause_the_model_is_unsure_through_is_a_silence() {
        let from = ticks_of_block(5);
        assert_eq!(
            silences_in(&pause_of(0.05, 5), 0.5),
            [(from, ticks_of_block(105))]
        );
        assert_eq!(
            silences_in(&pause_of(0.2, 0), 0.5),
            [(from, ticks_of_block(105))]
        );
        for (probability, threshold) in [(0.2, 0.5), (0.34, 0.5), (0.5, 0.95)] {
            assert_eq!(
                silences_in(&pause_of(probability, 5), threshold),
                [(from, ticks_of_block(103))],
                "{probability} at {threshold}"
            );
        }
    }

    #[test]
    fn a_pause_ends_before_the_rise_into_speech() {
        let mut probabilities = vec![SPEECH; 5];
        probabilities.extend([0.01; 20]);
        probabilities.extend([0.15, 0.25, 0.3]);
        probabilities.extend([SPEECH; 5]);
        assert_eq!(
            silences_in(&probabilities, 0.5),
            [(ticks_of_block(5), ticks_of_block(26))]
        );
    }
}
