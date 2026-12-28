use super::*;

const RATE: u32 = 48_000;

/// Grain `k`'s source position at `speed`, mapped from its centre.
fn at_speed(stretch: &Stretch, speed: f64) -> impl Fn(i64) -> i64 + use<> {
    let hop = stretch.hop();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    move |grain| (((grain + 1) * hop) as f64 * speed).floor() as i64 - hop
}

fn tone(frequency: f64, seconds: f64) -> Vec<f32> {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = (f64::from(RATE) * seconds) as usize;
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    (0..count)
        .map(|index| {
            (0.5 * libm::sin(std::f64::consts::TAU * frequency * index as f64 / f64::from(RATE)))
                as f32
        })
        .collect()
}

fn sample_at(source: &[f32], index: i64) -> f32 {
    usize::try_from(index)
        .ok()
        .and_then(|index| source.get(index).copied())
        .unwrap_or(0.0)
}

fn read(
    reader: &mut StretchReader,
    source: &[f32],
    position: impl Fn(i64) -> i64,
    first: i64,
    length: usize,
) -> Vec<f32> {
    let copy = |from: i64, out: &mut [f32]| {
        for (at, out) in (from..).zip(out) {
            *out = sample_at(source, at);
        }
    };
    let mut output = vec![0.0; length];
    let mut outputs = [output.as_mut_slice()];
    reader.render(
        first,
        &mut outputs,
        position,
        |_, from, out| copy(from, out),
        |_, from, out| copy(from, out),
    );
    output
}

/// `length` output samples from `first` of `source` at `speed`, in one read.
fn stretched(source: &[f32], speed: f64, first: i64, length: usize) -> Vec<f32> {
    let mut reader = StretchReader::new(RATE, 1);
    let position = at_speed(reader.stretch(), speed);
    read(&mut reader, source, position, first, length)
}

mod plain {
    use super::*;

    fn finite_at(source: &[f32], index: i64) -> f32 {
        let value = sample_at(source, index);
        if value.is_finite() { value } else { 0.0 }
    }

    pub(super) fn offsets(
        stretch: &Stretch,
        segment: i64,
        position: impl Fn(i64) -> i64,
        source: &[f32],
    ) -> Vec<i64> {
        let (first, last) = Stretch::chain(segment);
        let mut read = position(first);
        let mut offsets = Vec::new();
        for grain in first + 1..=last {
            let offset = search(stretch, read + stretch.hop, position(grain), source);
            read = position(grain) + offset;
            offsets.push(offset);
        }
        offsets.split_off(usize::try_from(STRETCH_WARMUP_GRAINS - 1).expect("small"))
    }

    fn search(stretch: &Stretch, reference: i64, at: i64, source: &[f32]) -> i64 {
        let samples = |index: i64| finite_at(source, index);
        let boxes = |index: i64| {
            let sum =
                ((samples(index) + samples(index + 1)) + samples(index + 2)) + samples(index + 3);
            if sum.is_finite() { sum } else { 0.0 }
        };
        let length = stretch.window();
        let coarse = stretch.tolerance / 4;
        let step = best(-coarse, coarse, |step| {
            correlation(boxes, reference, at + 4 * step, length / 4, 4)
        });
        let low = (4 * step - 4).max(-stretch.tolerance);
        let high = (4 * step + 4).min(stretch.tolerance);
        best(low, high, |offset| {
            correlation(samples, reference, at + offset, length, 1)
        })
    }

    fn best(low: i64, high: i64, score: impl Fn(i64) -> f64) -> i64 {
        let mut nearest_first: Vec<i64> = (low..=high).collect();
        nearest_first.sort_by_key(|&value| (value.abs(), value));
        let mut best = (0, f64::NEG_INFINITY);
        for value in nearest_first {
            let score = score(value);
            if score > best.1 {
                best = (value, score);
            }
        }
        best.0
    }

    fn correlation(
        signal: impl Fn(i64) -> f32,
        reference: i64,
        at: i64,
        count: i64,
        stride: i64,
    ) -> f64 {
        let (mut dot, mut energy) = (0.0_f64, 0.0_f64);
        for index in 0..count {
            let x = f64::from(signal(reference + index * stride));
            let y = f64::from(signal(at + index * stride));
            dot += x * y;
            energy += y * y;
        }
        if energy > 0.0 {
            dot / energy.sqrt()
        } else {
            0.0
        }
    }

    pub(super) fn joined(
        stretch: &Stretch,
        segment: i64,
        (before, own): (i64, &[i64]),
        position: impl Fn(i64) -> i64,
        source: &[f32],
    ) -> Vec<i64> {
        let first = segment * STRETCH_SEGMENT_GRAINS;
        let last = first + STRETCH_SEGMENT_GRAINS - 1;
        let mut read = position(first - 1) + before;
        let (mut from, mut start) = (0, first);
        let mut joined = Vec::new();
        for (grain, &own) in (first..=last).zip(own) {
            let at = position(grain);
            let rounded = 2 * from * (last - grain) + (last - start);
            let mut shift = rounded.div_euclid(2 * (last - start));
            let too_far = 2 * (own + shift).abs() > 3 * stretch.tolerance;
            let looks = (grain - first) % REALIGN_GRAINS == 0 && shift != 0;
            if grain == first || too_far || looks {
                let near = shift_near(stretch, read + stretch.hop, at, own, source);
                if grain == first || too_far || 2 * near.abs() <= shift.abs() {
                    (from, start, shift) = (near, grain, near);
                }
            }
            read = at + own + shift;
            joined.push(own + shift);
        }
        joined
    }

    fn shift_near(stretch: &Stretch, reference: i64, at: i64, own: i64, source: &[f32]) -> i64 {
        let samples = |index: i64| finite_at(source, index);
        let boxes = |index: i64| {
            let sum =
                ((samples(index) + samples(index + 1)) + samples(index + 2)) + samples(index + 3);
            if sum.is_finite() { sum } else { 0.0 }
        };
        let length = stretch.window();
        let coarse: Vec<(i64, f64)> = (-(stretch.tolerance / 4)..=stretch.tolerance / 4)
            .map(|step| {
                (
                    4 * step,
                    correlation(boxes, reference, at + 4 * step, length / 4, 4),
                )
            })
            .collect();
        let largest = coarse.iter().map(|(_, score)| *score).fold(0.0, f64::max);
        let Some((center, _)) = coarse
            .into_iter()
            .filter(|(_, score)| *score > 0.0 && *score >= JOIN_SCORE_SHARE * largest)
            .min_by_key(|(at, _)| ((at - own).abs(), *at))
        else {
            return 0;
        };
        let low = (center - 4).max(-stretch.tolerance);
        let high = (center + 4).min(stretch.tolerance);
        best(low - own, high - own, |shift| {
            correlation(samples, reference, at + own + shift, length, 1)
        })
    }

    pub(super) fn overlap_add(
        stretch: &Stretch,
        first: i64,
        output: &mut [f32],
        position: impl Fn(i64) -> i64,
        offset: impl Fn(i64) -> i64,
        source: &[f32],
    ) {
        for (at, output) in (first..).zip(output) {
            let (low, high) = stretch.grains(at, at + 1);
            for grain in low..=high {
                let inside = at - grain * stretch.hop;
                let weight = stretch.window[usize::try_from(inside).expect("inside")];
                *output += weight * finite_at(source, position(grain) + offset(grain) + inside);
            }
        }
    }
}

/// Rising zero crossings per second over `samples`, by linear interpolation.
fn frequency(samples: &[f32]) -> f64 {
    let mut crossings = Vec::new();
    for (index, pair) in samples.windows(2).enumerate() {
        if pair[0] < 0.0 && pair[1] >= 0.0 {
            #[allow(clippy::cast_precision_loss)]
            crossings.push(index as f64 + f64::from(-pair[0] / (pair[1] - pair[0])));
        }
    }
    let (first, last) = (crossings[0], crossings[crossings.len() - 1]);
    #[allow(clippy::cast_precision_loss)]
    let cycles = (crossings.len() - 1) as f64;
    cycles * f64::from(RATE) / (last - first)
}

#[test]
fn a_stretched_tone_keeps_its_pitch() {
    for frequency_hz in [440.0, 3_000.0] {
        let source = tone(frequency_hz, 4.5);
        for speed in [0.5, 0.8, 1.25, 2.0] {
            // One second from half a second in, inside the source at every speed.
            let output = stretched(&source, speed, 24_000, 48_000);
            let measured = frequency(&output);
            let error = (measured - frequency_hz).abs() / frequency_hz;
            assert!(
                error < 0.003,
                "{frequency_hz} Hz at {speed}x measured {measured} Hz"
            );
        }
    }
}

#[test]
fn output_length_is_the_timeline_length() {
    // One second of output reads one second of grain positions at any speed.
    let source = tone(440.0, 3.0);
    for speed in [0.5, 2.0] {
        let output = stretched(&source, speed, 0, 48_000);
        assert_eq!(output.len(), 48_000);
        let tail = &output[40_000..];
        assert!(tail.iter().any(|sample| sample.abs() > 0.1), "{speed}x");
    }
}

#[test]
fn a_click_lands_where_the_map_puts_it() {
    let stretch = Stretch::new(RATE);
    for speed in [0.5, 0.8, 1.25, 2.0] {
        let mut source = vec![0.0; 192_000];
        let click = 60_000_u32;
        source[click as usize] = 1.0;
        let output = stretched(&source, speed, 0, 150_000);
        // Slowed down, overlapping grains copy the click symmetrically, so their centroid is where
        // it lands.
        let (mut weight, mut moment) = (0.0_f64, 0.0_f64);
        for (index, sample) in output.iter().enumerate() {
            let energy = f64::from(*sample) * f64::from(*sample);
            weight += energy;
            #[allow(clippy::cast_precision_loss)]
            {
                moment += energy * index as f64;
            }
        }
        let centroid = moment / weight;
        let expected = f64::from(click) / speed;
        #[allow(clippy::cast_precision_loss)]
        let tolerance = (stretch.tolerance() + 2) as f64;
        assert!(
            (centroid - expected).abs() <= tolerance,
            "{speed}x: at {centroid}, expected {expected}"
        );
    }
}

struct Lcg(u64);

impl Lcg {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % bound
    }
}

#[test]
fn blocks_and_seeks_give_the_same_samples() {
    // A chirp so every grain's search has something to find.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let source: Vec<f32> = (0..200_000_i32)
        .map(|index| {
            let t = f64::from(index) / f64::from(RATE);
            (0.4 * libm::sin(std::f64::consts::TAU * (200.0 * t + 300.0 * t * t))) as f32
        })
        .collect();
    for speed in [0.75, 1.5] {
        let straight = stretched(&source, speed, 0, 120_000);
        let mut reader = StretchReader::new(RATE, 1);
        let position = at_speed(reader.stretch(), speed);
        let mut random = Lcg(7);
        let mut at = 0_u64;
        for _ in 0..200 {
            if random.below(5) == 0 {
                at = random.below(110_000);
            }
            let length = 1 + random.below(4_000);
            let length = length.min(120_000 - at);
            if length == 0 {
                at = 0;
                continue;
            }
            let first = i64::try_from(at).expect("small");
            let length = usize::try_from(length).expect("small");
            let output = read(&mut reader, &source, &position, first, length);
            let from = usize::try_from(at).expect("small");
            for (index, (got, want)) in output.iter().zip(&straight[from..]).enumerate() {
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "{speed}x sample {}",
                    from + index
                );
            }
            at += u64::try_from(output.len()).expect("small");
        }
    }
}

#[test]
fn a_span_over_many_segments_is_searched_one_segment_at_a_time() {
    let source = tone(330.0, 12.0);
    let length = 5 * 64 * 960 + 500;
    for speed in [0.75, 1.5] {
        for first in [0, 700, 64 * 960 - 300, 3 * 64 * 960 + 1] {
            let end = first + i64::try_from(length).expect("small");
            let mut reader = StretchReader::new(RATE, 1);
            let position = at_speed(reader.stretch(), speed);
            let (low, high) = reader.stretch().grains(first, end);
            let mut searched = Vec::new();
            for _ in 0..20 {
                let Some(segment) = reader.segment_to_search(first, end) else {
                    break;
                };
                searched.push(segment);
                reader.search_segment(segment, &position, |_, from, out| {
                    for (at, out) in (from..).zip(out) {
                        *out = sample_at(&source, at);
                    }
                });
            }
            let used: Vec<_> = (Stretch::segment(low) - 1..=Stretch::segment(high)).collect();
            assert_eq!(searched, used, "{speed}x from {first}");
            let output = read(&mut reader, &source, &position, first, length);
            assert_eq!(
                output,
                stretched(&source, speed, first, length),
                "{speed}x from {first}"
            );
        }
    }
}

#[test]
fn segment_boundaries_do_not_click() {
    // Near segment boundaries the largest step stays within 1.5 times the largest inside segments.
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let source: Vec<f32> = (0..400_000_i32)
        .map(|index| {
            let t = f64::from(index) / f64::from(RATE);
            (0.5 * libm::sin(std::f64::consts::TAU * (150.0 * t + 60.0 * t * t))) as f32
        })
        .collect();
    let stretch = Stretch::new(RATE);
    let segment = STRETCH_SEGMENT_GRAINS * stretch.hop();
    for speed in [0.75, 1.25, 2.0] {
        let output = stretched(&source, speed, 0, 180_000);
        let (mut near, mut inside) = (0.0_f32, 0.0_f32);
        for (index, pair) in output.windows(2).enumerate().skip(4_000) {
            let step = (pair[1] - pair[0]).abs();
            let sample = i64::try_from(index).expect("small");
            let from_boundary =
                (sample - (sample + segment / 2).div_euclid(segment) * segment).abs();
            if from_boundary <= stretch.hop() {
                near = near.max(step);
            } else {
                inside = inside.max(step);
            }
        }
        assert!(
            near <= 1.5 * inside,
            "{speed}x: {near} near, {inside} inside"
        );
    }
}

#[test]
fn silence_in_silence_out() {
    let output = stretched(&vec![0.0; 96_000], 1.5, 0, 48_000);
    assert!(output.iter().all(|&sample| sample.to_bits() == 0));
}

#[test]
fn nan_samples_are_dropped() {
    let mut source = tone(440.0, 2.0);
    for index in (1_000..60_000).step_by(997) {
        source[index] = f32::NAN;
    }
    source[30_000] = f32::INFINITY;
    let output = stretched(&source, 1.25, 0, 48_000);
    assert!(output.iter().all(|sample| sample.is_finite()));
}

#[test]
fn neighbouring_windows_sum_to_one() {
    let stretch = Stretch::new(RATE);
    let hop = usize::try_from(stretch.hop()).expect("small");
    for index in 0..hop {
        let sum = stretch.window[index] + stretch.window[index + hop];
        assert!((sum - 1.0).abs() < 1e-6, "{index}: {sum}");
    }
}

#[test]
fn a_windowed_read_gives_the_bits_of_the_plain_one() {
    let mut random = Lcg(11);
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let source: Vec<f32> = (0..1_600_000_u32)
        .map(|index| {
            let t = f64::from(index) / f64::from(RATE);
            let noise = random.below(2_001) as f64 / 1_000.0 - 1.0;
            let pitch = 220.0 * (1.0 + (t * 0.5).floor() * 0.5);
            let note = libm::sin(std::f64::consts::TAU * pitch * t);
            match index {
                20_000..=30_000 => 0.0,
                10_000 | 10_777 | 300_000 => f32::NAN,
                50_000 => f32::INFINITY,
                70_000..=70_003 => f32::MAX,
                _ => (0.3 * note + 0.05 * noise) as f32,
            }
        })
        .collect();
    for (rate, speed) in [
        (48_000, 1.25),
        (48_000, 40.0),
        (44_100, 0.25),
        (22_050, 2.0),
        (11_025, 0.75),
        (8_000, 7.0),
    ] {
        let mut reader = StretchReader::new(rate, 1);
        let position = at_speed(reader.stretch(), speed);
        let mut searched = std::collections::HashMap::new();
        let mut joined = std::collections::HashMap::new();
        let mut at = 0_i64;
        for _ in 0..6 {
            if random.below(3) == 0 {
                at = i64::try_from(random.below(60_000)).expect("small");
            }
            let length = usize::try_from(1 + random.below(5_000)).expect("small");
            let got = read(&mut reader, &source, &position, at, length);
            let stretch = reader.stretch();
            for segment in &reader.segments {
                let index = segment.index;
                let said = format!("{rate} Hz {speed}x: segment {index}");
                let want = searched
                    .entry(index)
                    .or_insert_with(|| plain::offsets(stretch, index, &position, &source));
                assert_eq!(segment.offsets, want[..segment.offsets.len()], "{said}");
                if segment.joined.is_empty() {
                    continue;
                }
                let own = want.clone();
                let before = searched
                    .entry(index - 1)
                    .or_insert_with(|| plain::offsets(stretch, index - 1, &position, &source));
                let ends = (*before.last().expect("offsets"), own.as_slice());
                let want = joined
                    .entry(index)
                    .or_insert_with(|| plain::joined(stretch, index, ends, &position, &source));
                assert_eq!(segment.joined, want[..segment.joined.len()], "{said}");
            }
            let offset = |grain: i64| reader.offset(grain);
            let mut want = vec![0.0; length];
            plain::overlap_add(stretch, at, &mut want, &position, offset, &source);
            for (index, (got, want)) in got.iter().zip(&want).enumerate() {
                assert_eq!(
                    got.to_bits(),
                    want.to_bits(),
                    "{rate} Hz {speed}x: {at} + {index}"
                );
            }
            at += i64::try_from(length).expect("small");
        }
    }
}

fn lowest_level_db(samples: &[f32], window: usize) -> f64 {
    samples
        .windows(window)
        .step_by(16)
        .map(|part| {
            let energy: f64 = part.iter().map(|value| f64::from(value * value)).sum();
            #[allow(clippy::cast_precision_loss)]
            let mean = energy / window as f64;
            10.0 * libm::log10(mean + 1e-12)
        })
        .fold(f64::MAX, f64::min)
}

fn partials(frequency_hz: f64, count: u32) -> Vec<f32> {
    let seconds = 11.0;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let mut sum = vec![0.0_f32; (f64::from(RATE) * seconds) as usize];
    for partial in 1..=count {
        let part = tone(frequency_hz * f64::from(partial), seconds);
        for (sum, sample) in sum.iter_mut().zip(part) {
            #[allow(clippy::cast_possible_truncation)]
            {
                *sum += (0.4 / f64::from(partial)) as f32 * sample;
            }
        }
    }
    sum
}

#[test]
fn a_held_tone_keeps_its_level_where_segments_join() {
    let hop = 960;
    let segment = 64 * hop;
    for (frequency_hz, count, window) in [(440.0, 1, 240), (659.26, 1, 240), (110.0, 8, 960)] {
        let source = partials(frequency_hz, count);
        let steady = lowest_level_db(&source[segment..2 * segment], window);
        for speed in [0.8, 1.25, 1.5, 2.0] {
            let output = stretched(&source, speed, 0, 4 * segment);
            let level =
                |from: usize, to: usize| lowest_level_db(&output[from..to], window) - steady;
            let inside = level(segment + 2 * hop, 2 * segment - 2 * hop);
            assert!(inside > -0.5, "{frequency_hz} Hz at {speed}x: {inside} dB");
            for join in 1..=3 {
                let level = level(join * segment - hop / 2, join * segment + hop * 3 / 2);
                assert!(level > -1.0, "{frequency_hz} Hz at {speed}x: {level} dB");
            }
        }
    }
}

#[test]
fn a_held_tone_keeps_its_pitch_where_segments_join() {
    let hop = 960;
    let segment = 64 * hop;
    for (frequency_hz, count) in [(110.0, 8), (164.81, 4), (440.0, 1)] {
        let source = partials(frequency_hz, count);
        for speed in [0.8, 1.25, 1.5, 2.0] {
            let output = stretched(&source, speed, 0, 4 * segment);
            for (index, part) in output.windows(5 * hop).step_by(hop).enumerate().skip(1) {
                let cents = 1_200.0 * libm::log2(frequency(part) / frequency_hz);
                assert!(
                    cents.abs() < 10.0,
                    "{frequency_hz} Hz at {speed}x: {cents} cents off from grain {index}"
                );
            }
        }
    }
}
