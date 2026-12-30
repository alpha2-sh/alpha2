const SLACK: u64 = 64 << 10;
const SMALLEST_BOUND: u64 = 1 << 20;

pub(crate) fn max_input_size(
    (width, height): (u32, u32),
    ten_bit: bool,
    configuration: usize,
    largest_packet: Option<u32>,
) -> i32 {
    let bytes_a_sample = 1 + u64::from(ten_bit);
    let picture = (u64::from(width) * u64::from(height)).saturating_mul(3 * bytes_a_sample) / 2;
    let stated = largest_packet
        .filter(|largest| *largest > 0)
        .map(|largest| {
            (u64::from(largest) + SLACK)
                .saturating_add(u64::try_from(configuration).unwrap_or(u64::MAX))
                .min(picture.max(SMALLEST_BOUND))
        });
    // The level limits of H.264 and HEVC keep a conforming picture under half its raw size (a
    // minimum compression ratio of 2).
    let size = stated.unwrap_or((picture / 2).max(SMALLEST_BOUND));
    i32::try_from(size).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR_K: (u32, u32) = (3840, 2160);

    #[test]
    fn a_stated_largest_packet_gives_the_size() {
        let size = max_input_size(FOUR_K, false, 40, Some(100_000));
        assert_eq!(size, 100_000 + 40 + 65_536);
        assert_eq!(max_input_size(FOUR_K, true, 40, Some(100_000)), size);
    }

    #[test]
    fn an_unknown_largest_packet_asks_for_half_a_picture() {
        for largest in [None, Some(0)] {
            assert_eq!(max_input_size(FOUR_K, false, 40, largest), 6_220_800);
            assert_eq!(max_input_size(FOUR_K, true, 40, largest), 12_441_600);
            assert_eq!(max_input_size((64, 48), false, 40, largest), 1 << 20);
        }
    }

    #[test]
    fn an_index_that_states_more_than_a_raw_picture_does_not_size_the_buffers() {
        assert_eq!(
            max_input_size(FOUR_K, false, 40, Some(u32::MAX)),
            12_441_600
        );
        assert_eq!(
            max_input_size((64, 48), false, usize::MAX, Some(u32::MAX)),
            1 << 20
        );
        assert_eq!(
            max_input_size((u32::MAX, u32::MAX), true, 0, Some(u32::MAX)),
            i32::MAX
        );
    }
}
