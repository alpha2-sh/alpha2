//! Temporal smoothing, resampling and threshold/softness tone mapping from probabilities to
//! sRGB-encoded coverage in luma8.

pub struct PostProcessor {
    temporal_smoothing: f32,
    threshold: f32,
    softness: f32,
    previous: Option<Vec<f32>>,
    least_coverage: [f32; 255],
}

const MOTION_DECAY_SCALE: f32 = 6.0;

impl PostProcessor {
    #[must_use]
    pub fn new(temporal_smoothing: f32, threshold: f32, softness: f32) -> Self {
        Self {
            temporal_smoothing,
            threshold,
            softness,
            previous: None,
            least_coverage: std::array::from_fn(least_encoded_above),
        }
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn smooth(&mut self, probs: &[f32]) -> &[f32] {
        match self.previous.as_mut() {
            Some(prev) if prev.len() == probs.len() => {
                for (prev_p, &cur_p) in prev.iter_mut().zip(probs) {
                    let cur = finite_probability(cur_p);
                    let weight = self.temporal_smoothing
                        * libm::expf(-(cur - *prev_p).abs() * MOTION_DECAY_SCALE);
                    *prev_p = cur * (1.0 - weight) + *prev_p * weight;
                }
            }
            _ => self.previous = Some(probs.iter().map(|&p| finite_probability(p)).collect()),
        }
        self.previous.as_deref().unwrap_or(&[])
    }

    pub fn tone_map(&self, probs: &[f32], luma: &mut [u8]) {
        assert_eq!(probs.len(), luma.len());
        for (dst, &prob) in luma.iter_mut().zip(probs) {
            *dst = self.code(coverage(prob, self.threshold, self.softness));
        }
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the table has as many entries as the highest code"
    )]
    fn code(&self, coverage: f32) -> u8 {
        if coverage <= 0.0 {
            0
        } else if coverage >= 1.0 {
            255
        } else {
            self.least_coverage
                .partition_point(|&least| least <= coverage) as u8
        }
    }
}

#[expect(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sides are at most a few thousand pixels"
)]
pub fn resample(
    src: &[f32],
    src_w: usize,
    src_h: usize,
    dst: &mut [f32],
    dst_w: usize,
    dst_h: usize,
) {
    assert_eq!(src.len(), src_w * src_h);
    assert_eq!(dst.len(), dst_w * dst_h);
    let max_x = (src_w - 1) as f32;
    let max_y = (src_h - 1) as f32;
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;
    for (y, row) in dst.chunks_exact_mut(dst_w).enumerate() {
        let sy = ((y as f32 + 0.5) * scale_y - 0.5).clamp(0.0, max_y);
        let y0 = libm::floorf(sy) as usize;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f32;
        let (top, bottom) = (&src[y0 * src_w..][..src_w], &src[y1 * src_w..][..src_w]);
        for (x, out) in row.iter_mut().enumerate() {
            let sx = ((x as f32 + 0.5) * scale_x - 0.5).clamp(0.0, max_x);
            let x0 = libm::floorf(sx) as usize;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f32;
            let upper = top[x0] + (top[x1] - top[x0]) * fx;
            let lower = bottom[x0] + (bottom[x1] - bottom[x0]) * fx;
            *out = upper + (lower - upper) * fy;
        }
    }
}

fn finite_probability(prob: f32) -> f32 {
    if prob.is_finite() {
        prob.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn coverage(prob: f32, threshold: f32, softness: f32) -> f32 {
    let p = prob.clamp(0.0, 1.0);
    let mapped = if softness <= 0.0 {
        if p >= threshold { 1.0 } else { 0.0 }
    } else {
        let lo_span = softness * threshold;
        let hi_span = softness * (1.0 - threshold);
        let lo = threshold - lo_span;
        let hi = threshold + hi_span;
        if p <= lo {
            0.0
        } else if p >= hi {
            1.0
        } else if p < threshold {
            0.5 * (p - lo) / lo_span
        } else {
            0.5 + 0.5 * (p - threshold) / hi_span
        }
    };
    mapped.clamp(0.0, 1.0)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the encoded value is within 0.0..=1.0 and scaled to 0.0..=255.0"
)]
fn encoded(coverage: f32) -> u8 {
    libm::roundf(srgb_oetf(coverage) * 255.0) as u8
}

fn least_encoded_above(code: usize) -> f32 {
    let (mut low, mut high) = (0, 1.0_f32.to_bits());
    while low < high {
        let middle = low + (high - low) / 2;
        if usize::from(encoded(f32::from_bits(middle))) > code {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    f32::from_bits(low)
}

/// The sRGB transfer function (IEC 61966-2-1), which a `luma` matte decodes.
fn srgb_oetf(linear: f32) -> f32 {
    if linear <= 0.003_130_8 {
        linear * 12.92
    } else {
        1.055 * libm::powf(linear, 1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone_map_luma(prob: f32, threshold: f32, softness: f32) -> u8 {
        let mut luma = [0];
        PostProcessor::new(0.0, threshold, softness).tone_map(&[prob], &mut luma);
        luma[0]
    }

    #[test]
    fn the_table_gives_the_code_of_the_transfer_function() {
        const SPREAD: u32 = 100_000;
        let post = PostProcessor::new(0.0, 0.5, 1.0);
        let spread = (0..=SPREAD).map(|step| {
            #[expect(clippy::cast_precision_loss, reason = "steps far inside an f32")]
            let share = step as f32 / SPREAD as f32;
            share
        });
        let around = post
            .least_coverage
            .iter()
            .flat_map(|least| [least.next_down(), *least, least.next_up()])
            .filter(|coverage| *coverage <= 1.0);
        for coverage in spread.chain(around) {
            assert_eq!(post.code(coverage), encoded(coverage), "{coverage}");
        }
        assert_eq!(post.code(0.0), 0);
        assert_eq!(post.code(1.0), 255);
    }

    fn process(post: &mut PostProcessor, probs: &[f32], luma: &mut [u8]) {
        let smoothed = post.smooth(probs).to_vec();
        post.tone_map(&smoothed, luma);
    }

    fn luma_matte_coverage(code: u8) -> f32 {
        let value = f32::from(code) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            libm::powf((value + 0.055) / 1.055, 2.4)
        }
    }

    #[test]
    fn tone_map_preserves_full_range_and_coverage_at_max_softness() {
        assert_eq!(tone_map_luma(0.0, 0.5, 0.5), 0);
        assert_eq!(tone_map_luma(1.0, 0.5, 0.5), 255);
        assert_eq!(tone_map_luma(0.5, 0.5, 0.5), 188);
        assert_eq!(tone_map_luma(0.0, 0.5, 1.0), 0);
        assert_eq!(tone_map_luma(0.25, 0.5, 1.0), 137);
        assert_eq!(tone_map_luma(0.5, 0.5, 1.0), 188);
        assert_eq!(tone_map_luma(0.75, 0.5, 1.0), 225);
        assert_eq!(tone_map_luma(1.0, 0.5, 1.0), 255);
    }

    #[test]
    fn smooth_probabilities_become_equal_coverage_through_a_luma_clip_matte() {
        for prob in [0.25_f32, 0.5, 0.75] {
            let coverage = luma_matte_coverage(tone_map_luma(prob, 0.5, 1.0));
            assert!(
                (coverage - prob).abs() <= 0.01,
                "probability {prob} gives luma matte coverage {coverage}"
            );
        }
    }

    #[test]
    fn tone_map_zero_softness_is_a_crisp_step() {
        assert_eq!(tone_map_luma(0.499, 0.5, 0.0), 0);
        assert_eq!(tone_map_luma(0.5, 0.5, 0.0), 255);
        assert_eq!(tone_map_luma(0.69, 0.7, 0.0), 0);
        assert_eq!(tone_map_luma(0.7, 0.7, 0.0), 255);
    }

    #[test]
    fn adaptive_ema_smooths_small_jitter_and_tracks_fast_motion() {
        let mut steady = PostProcessor::new(0.8, 0.5, 1.0);
        let mut out = [0_u8; 2];
        process(&mut steady, &[0.5, 0.1], &mut out);
        assert_eq!(out, [188, 89]);

        process(&mut steady, &[0.55, 0.95], &mut out);
        let steady_prob = steady.previous.as_ref().expect("state")[0];
        let motion_prob = steady.previous.as_ref().expect("state")[1];
        assert!(steady_prob < 0.525, "small jitter smoothed: {steady_prob}");
        assert!(motion_prob > 0.94, "fast motion not ghosted: {motion_prob}");
    }

    #[test]
    fn reset_clears_previous_frame_state() {
        let mut post = PostProcessor::new(0.9, 0.5, 1.0);
        let mut out = [0_u8; 1];
        process(&mut post, &[0.0], &mut out);
        assert_eq!(out[0], 0);
        post.reset();
        process(&mut post, &[0.2], &mut out);
        assert_eq!(out[0], 124);
    }

    #[test]
    fn resampling_to_the_same_size_copies() {
        let src = [0.0, 0.25, 0.5, 0.75, 1.0, 0.125];
        let mut dst = [0.0; 6];
        resample(&src, 3, 2, &mut dst, 3, 2);
        assert_eq!(dst, src);
    }

    #[test]
    fn resampling_up_interpolates_between_pixel_centers() {
        let mut dst = [0.0; 4];
        resample(&[0.0, 1.0], 2, 1, &mut dst, 4, 1);
        assert_eq!(dst, [0.0, 0.25, 0.75, 1.0]);
        let mut tall = [0.0; 6];
        resample(&[0.5], 1, 1, &mut tall, 2, 3);
        assert_eq!(tall, [0.5; 6]);
    }

    #[test]
    fn a_nan_probability_does_not_stay_in_the_temporal_state() {
        let mut post = PostProcessor::new(0.8, 0.5, 0.5);
        let mut out = [0_u8; 1];
        process(&mut post, &[f32::NAN], &mut out);
        process(&mut post, &[1.0], &mut out);
        assert_eq!(out, [255]);
    }

    #[test]
    fn a_non_finite_probability_counts_as_background() {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut post = PostProcessor::new(0.8, 0.5, 0.5);
            let mut out = [7_u8; 2];
            process(&mut post, &[value, 0.0], &mut out);
            assert_eq!(out, [0, 0], "{value}");
            process(&mut post, &[1.0, 1.0], &mut out);
            assert_eq!(out, [255, 255], "{value}");
        }
    }
}
