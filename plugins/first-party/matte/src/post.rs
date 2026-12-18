//! Temporal smoothing and threshold/softness tone mapping from probabilities to full-range luma8.

pub struct PostProcessor {
    temporal_smoothing: f32,
    threshold: f32,
    softness: f32,
    previous: Option<Vec<f32>>,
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
        }
    }

    pub fn reset(&mut self) {
        self.previous = None;
    }

    pub fn process(&mut self, probs: &[f32], luma: &mut [u8]) {
        assert_eq!(probs.len(), luma.len());
        let state = match self.previous.as_mut() {
            Some(prev) if prev.len() == probs.len() => {
                for (prev_p, &cur_p) in prev.iter_mut().zip(probs) {
                    let cur = finite_probability(cur_p);
                    let weight = self.temporal_smoothing
                        * libm::expf(-(cur - *prev_p).abs() * MOTION_DECAY_SCALE);
                    *prev_p = cur * (1.0 - weight) + *prev_p * weight;
                }
                prev.as_slice()
            }
            _ => {
                let initialized: Vec<f32> = probs.iter().map(|&p| finite_probability(p)).collect();
                self.previous = Some(initialized);
                self.previous.as_deref().unwrap_or(&[])
            }
        };

        for (dst, &prob) in luma.iter_mut().zip(state) {
            *dst = tone_map_luma(prob, self.threshold, self.softness);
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

#[must_use]
pub(crate) fn tone_map_luma(prob: f32, threshold: f32, softness: f32) -> u8 {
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
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "mapped is clamped to 0.0..=1.0 and scaled to 0.0..=255.0"
    )]
    {
        libm::roundf(mapped.clamp(0.0, 1.0) * 255.0) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_map_preserves_full_range_and_identity_at_max_softness() {
        assert_eq!(tone_map_luma(0.0, 0.5, 0.5), 0);
        assert_eq!(tone_map_luma(1.0, 0.5, 0.5), 255);
        assert_eq!(tone_map_luma(0.5, 0.5, 0.5), 128);
        assert_eq!(tone_map_luma(0.0, 0.5, 1.0), 0);
        assert_eq!(tone_map_luma(0.25, 0.5, 1.0), 64);
        assert_eq!(tone_map_luma(0.5, 0.5, 1.0), 128);
        assert_eq!(tone_map_luma(0.75, 0.5, 1.0), 191);
        assert_eq!(tone_map_luma(1.0, 0.5, 1.0), 255);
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
        steady.process(&[0.5, 0.1], &mut out);
        assert_eq!(out, [128, 26]);

        steady.process(&[0.55, 0.95], &mut out);
        let steady_prob = steady.previous.as_ref().expect("state")[0];
        let motion_prob = steady.previous.as_ref().expect("state")[1];
        assert!(steady_prob < 0.525, "small jitter smoothed: {steady_prob}");
        assert!(motion_prob > 0.94, "fast motion not ghosted: {motion_prob}");
    }

    #[test]
    fn reset_clears_previous_frame_state() {
        let mut post = PostProcessor::new(0.9, 0.5, 1.0);
        let mut out = [0_u8; 1];
        post.process(&[0.0], &mut out);
        assert_eq!(out[0], 0);
        post.reset();
        post.process(&[0.2], &mut out);
        assert_eq!(out[0], 51);
    }

    #[test]
    fn a_nan_probability_does_not_stay_in_the_temporal_state() {
        let mut post = PostProcessor::new(0.8, 0.5, 0.5);
        let mut out = [0_u8; 1];
        post.process(&[f32::NAN], &mut out);
        post.process(&[1.0], &mut out);
        assert_eq!(out, [255]);
    }

    #[test]
    fn a_non_finite_probability_counts_as_background() {
        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut post = PostProcessor::new(0.8, 0.5, 0.5);
            let mut out = [7_u8; 2];
            post.process(&[value, 0.0], &mut out);
            assert_eq!(out, [0, 0], "{value}");
            post.process(&[1.0, 1.0], &mut out);
            assert_eq!(out, [255, 255], "{value}");
        }
    }
}
