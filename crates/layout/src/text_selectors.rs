//! Unit orders of Range selectors, the periodic weights of Wave selectors and the value noise of
//! Wiggly selectors.

use alpha2_eval::SampledSelector;
use alpha2_model::{RangeOrder, TextWaveform};

/// One round of the PCG-RXS-M-XS 32-bit output function, as the built-in shaders hash.
pub(crate) const fn pcg(value: u32) -> u32 {
    let state = value.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

pub(crate) fn ranks(order: RangeOrder, count: u32, seed: u32) -> (Vec<u32>, u32) {
    let last = count.saturating_sub(1);
    match order {
        RangeOrder::Forward => ((0..count).collect(), count),
        RangeOrder::Reverse => ((0..count).map(|index| last - index).collect(), count),
        RangeOrder::FromCenter => (
            (0..count)
                .map(|index| (2 * i64::from(index) - i64::from(last)).unsigned_abs() / 2)
                .map(|rank| u32::try_from(rank).unwrap_or(u32::MAX))
                .collect(),
            count.div_ceil(2),
        ),
        RangeOrder::FromEdges => (
            (0..count).map(|index| index.min(last - index)).collect(),
            count.div_ceil(2),
        ),
        RangeOrder::Random => (permutation(count, seed), count),
    }
}

/// A Fisher-Yates shuffle of `0..count` drawn from PCG hashes of `seed`.
fn permutation(count: u32, seed: u32) -> Vec<u32> {
    let mut places: Vec<u32> = (0..count).collect();
    let seed = pcg(seed);
    for last in (1..count).rev() {
        let draw = u64::from(pcg(last ^ seed));
        let pick = (draw * u64::from(last + 1)) >> 32;
        places.swap(last as usize, usize::try_from(pick).unwrap_or(0));
    }
    places
}

pub(crate) fn unit_weights(selector: &SampledSelector, units: &[Option<u32>]) -> Vec<f32> {
    let weight = |unit: u32| match selector {
        SampledSelector::Nth {
            step,
            offset,
            amount,
            ..
        } => {
            if unit.checked_rem(*step) == Some(*offset) {
                *amount
            } else {
                0.0
            }
        }
        SampledSelector::Wave {
            waveform,
            wavelength,
            phase,
            min,
            max,
            ..
        } => wave(*waveform, unit, *wavelength, *phase, *min, *max),
        SampledSelector::Wiggly {
            min_amount,
            max_amount,
            correlation,
            spatial_phase,
            wiggle,
            seed,
            ..
        } => {
            let across =
                f64::from(unit) * (1.0 - f64::from(*correlation)) + f64::from(*spatial_phase);
            let noise = value_noise(across, *wiggle, *seed);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a selection between the amounts"
            )]
            let weight = (f64::from(*min_amount)
                + (f64::from(*max_amount) - f64::from(*min_amount)) * noise)
                as f32;
            weight
        }
        SampledSelector::Range { .. }
        | SampledSelector::Timing { .. }
        | SampledSelector::Class { .. } => 0.0,
    };
    units.iter().map(|unit| unit.map_or(0.0, weight)).collect()
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a selection between `min` and `max`"
)]
fn wave(waveform: TextWaveform, unit: u32, wavelength: f32, phase: f32, min: f32, max: f32) -> f32 {
    let cycles = f64::from(unit) / f64::from(wavelength) - f64::from(phase);
    let within = cycles - cycles.floor();
    let height = match waveform {
        TextWaveform::Sine => (1.0 - libm::cos(std::f64::consts::TAU * within)) * 0.5,
        TextWaveform::Triangle => 1.0 - (2.0 * within - 1.0).abs(),
        TextWaveform::Square => {
            if within < 0.5 {
                0.0
            } else {
                1.0
            }
        }
        TextWaveform::Sawtooth => within,
    };
    (f64::from(min) + (f64::from(max) - f64::from(min)) * height) as f32
}

/// Value noise in `[0, 1)`: PCG-hashed values on the integer lattice, mixed by smoothstep.
pub(crate) fn value_noise(across: f64, along: f64, seed: u32) -> f64 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "lattice indices hash modulo 2^32"
    )]
    let cell = |at: f64| (at.floor() as i64 as u32, at - at.floor());
    let ease = |t: f64| t * t * (3.0 - 2.0 * t);
    let (column, x) = cell(across);
    let (row, y) = cell(along);
    let value =
        |column: u32, row: u32| f64::from(pcg(seed ^ pcg(column ^ pcg(row))) >> 8) / 16_777_216.0;
    let (x, y) = (ease(x), ease(y));
    let mix = |row: u32| {
        let left = value(column, row);
        left + (value(column.wrapping_add(1), row) - left) * x
    };
    let near = mix(row);
    near + (mix(row.wrapping_add(1)) - near) * y
}

#[cfg(test)]
#[path = "text_selectors_tests.rs"]
mod tests;
