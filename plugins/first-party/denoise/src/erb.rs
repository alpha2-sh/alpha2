//! ERB filterbank and exponential moving feature normalization matching `DeepFilterNet3`.

use rustfft::num_complex::Complex;

use crate::stft::{FFT_SIZE, N_FREQS};

pub const SAMPLE_RATE: usize = 48_000;
pub const NB_ERB: usize = 32;
pub const MIN_NB_ERB_FREQS: usize = 2;
pub const NB_DF: usize = 96;
// DeepFilterNet3 calc_norm_alpha(48000, 480, 1.0) rounded to 3 decimal places.
pub const NORM_ALPHA: f32 = 0.99;
const MEAN_NORM_MIN: f32 = -60.0;
const MEAN_NORM_MAX: f32 = -90.0;
const UNIT_NORM_MIN: f32 = 0.001;
const UNIT_NORM_MAX: f32 = 0.0001;

fn freq2erb(freq_hz: f32) -> f32 {
    9.265 * libm::log1pf(freq_hz / (24.7 * 9.265))
}

fn erb2freq(n_erb: f32) -> f32 {
    24.7 * 9.265 * (libm::expf(n_erb / 9.265) - 1.0)
}

pub fn erb_widths() -> [usize; NB_ERB] {
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample rate and FFT_SIZE fit f32"
    )]
    let nyq_freq = (SAMPLE_RATE / 2) as f32;
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample rate and FFT_SIZE fit f32"
    )]
    let freq_width = SAMPLE_RATE as f32 / FFT_SIZE as f32;
    let erb_low = freq2erb(0.0);
    let erb_high = freq2erb(nyq_freq);
    #[expect(clippy::cast_precision_loss, reason = "NB_ERB is 32")]
    let step = (erb_high - erb_low) / NB_ERB as f32;
    let min_freqs = i32::try_from(MIN_NB_ERB_FREQS).unwrap_or(2);

    let mut widths = [0_usize; NB_ERB];
    let mut prev_freq: i32 = 0;
    let mut freq_over: i32 = 0;

    for (band, width) in widths.iter_mut().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "band < 32")]
        let f = erb2freq(erb_low + (band + 1) as f32 * step);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "f / freq_width is in 0..=480"
        )]
        let fb = libm::roundf(f / freq_width) as i32;
        let mut nb_freqs = fb - prev_freq - freq_over;
        if nb_freqs < min_freqs {
            freq_over = min_freqs - nb_freqs;
            nb_freqs = min_freqs;
        } else {
            freq_over = 0;
        }
        *width = usize::try_from(nb_freqs).unwrap_or(MIN_NB_ERB_FREQS);
        prev_freq = fb;
    }

    widths[NB_ERB - 1] += 1;
    let sum: usize = widths.iter().sum();
    if let Some(excess) = sum.checked_sub(N_FREQS) {
        widths[NB_ERB - 1] -= excess;
    }
    debug_assert_eq!(widths.iter().sum::<usize>(), N_FREQS);
    widths
}

pub fn bin_to_erb(widths: &[usize; NB_ERB]) -> [usize; N_FREQS] {
    let mut map = [0_usize; N_FREQS];
    let mut offset = 0;
    for (band, &width) in widths.iter().enumerate() {
        for slot in &mut map[offset..offset + width] {
            *slot = band;
        }
        offset += width;
    }
    debug_assert_eq!(offset, N_FREQS);
    map
}

pub struct FeatureNormalizer {
    mean_state: [f32; NB_ERB],
    unit_state: [f32; NB_DF],
}

impl FeatureNormalizer {
    pub fn new() -> Self {
        let mut mean_state = [0.0_f32; NB_ERB];
        #[expect(clippy::cast_precision_loss, reason = "NB_ERB is 32")]
        let mean_step = (MEAN_NORM_MAX - MEAN_NORM_MIN) / (NB_ERB - 1) as f32;
        for (i, slot) in mean_state.iter_mut().enumerate() {
            #[expect(clippy::cast_precision_loss, reason = "i < 32")]
            {
                *slot = MEAN_NORM_MIN + i as f32 * mean_step;
            }
        }

        let mut unit_state = [0.0_f32; NB_DF];
        #[expect(clippy::cast_precision_loss, reason = "NB_DF is 96")]
        let unit_step = (UNIT_NORM_MAX - UNIT_NORM_MIN) / (NB_DF - 1) as f32;
        for (i, slot) in unit_state.iter_mut().enumerate() {
            #[expect(clippy::cast_precision_loss, reason = "i < 96")]
            {
                *slot = UNIT_NORM_MIN + i as f32 * unit_step;
            }
        }

        Self {
            mean_state,
            unit_state,
        }
    }

    pub fn extract(
        &mut self,
        widths: &[usize; NB_ERB],
        spec: &[Complex<f32>; N_FREQS],
        feat_erb: &mut [f32; NB_ERB],
        feat_spec_re: &mut [f32; NB_DF],
        feat_spec_im: &mut [f32; NB_DF],
    ) {
        let one_minus_alpha = 1.0 - NORM_ALPHA;
        let mut offset = 0;
        for (b, &width) in widths.iter().enumerate() {
            let mut sum = 0.0_f32;
            for c in &spec[offset..offset + width] {
                sum += c.re * c.re + c.im * c.im;
            }
            #[expect(clippy::cast_precision_loss, reason = "width <= 481")]
            let mean_pow = sum / width as f32;
            let db = libm::log10f(mean_pow + 1e-10) * 10.0;
            self.mean_state[b] = db * one_minus_alpha + self.mean_state[b] * NORM_ALPHA;
            feat_erb[b] = (db - self.mean_state[b]) / 40.0;
            offset += width;
        }

        for f in 0..NB_DF {
            let c = spec[f];
            let mag = libm::hypotf(c.re, c.im);
            self.unit_state[f] = mag * one_minus_alpha + self.unit_state[f] * NORM_ALPHA;
            let inv_sqrt = 1.0 / libm::sqrtf(self.unit_state[f]);
            feat_spec_re[f] = c.re * inv_sqrt;
            feat_spec_im[f] = c.im * inv_sqrt;
        }
    }
}
