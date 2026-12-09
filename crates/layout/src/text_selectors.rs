//! Unit orders of Range selectors, by integer arithmetic only.

use alpha2_model::RangeOrder;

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

#[cfg(test)]
#[path = "text_selectors_tests.rs"]
mod tests;
