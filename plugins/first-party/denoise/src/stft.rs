//! 960-point / 480-hop Vorbis-windowed STFT and iSTFT matching `DeepFilterNet3`.

use std::f64::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

pub const FFT_SIZE: usize = 960;
pub const HOP_SIZE: usize = 480;
pub const N_FREQS: usize = FFT_SIZE / 2 + 1;
const WNORM: f32 = 1.0 / 960.0;

pub struct StftPlan {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    window: [f32; FFT_SIZE],
}

impl StftPlan {
    pub fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(FFT_SIZE);
        let inverse = planner.plan_fft_inverse(FFT_SIZE);
        let window = vorbis_window();
        Self {
            forward,
            inverse,
            window,
        }
    }

    pub fn forward_scratch_len(&self) -> usize {
        self.forward.get_inplace_scratch_len()
    }

    pub fn inverse_scratch_len(&self) -> usize {
        self.inverse.get_inplace_scratch_len()
    }
}

// DeepFilterNet3 Vorbis analysis/synthesis window: sin(pi/2 * sin^2(pi * (n + 0.5) / N)).
pub fn vorbis_window() -> [f32; FFT_SIZE] {
    let mut window = [0.0_f32; FFT_SIZE];
    #[expect(clippy::cast_precision_loss, reason = "FFT_SIZE / 2 is 480")]
    let half = (FFT_SIZE / 2) as f64;
    for (i, w) in window.iter_mut().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "i < 960")]
        let s = libm::sin(0.5 * PI * (i as f64 + 0.5) / half);
        #[expect(clippy::cast_possible_truncation, reason = "window value in [0, 1]")]
        {
            *w = libm::sin(0.5 * PI * s * s) as f32;
        }
    }
    window
}

pub struct StftAnalyzer {
    analysis_mem: [f32; HOP_SIZE],
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl StftAnalyzer {
    pub fn new(plan: &StftPlan) -> Self {
        Self {
            analysis_mem: [0.0; HOP_SIZE],
            buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            scratch: vec![Complex::new(0.0, 0.0); plan.forward_scratch_len()],
        }
    }

    pub fn analyze(
        &mut self,
        plan: &StftPlan,
        input: &[f32; HOP_SIZE],
        out: &mut [Complex<f32>; N_FREQS],
    ) {
        for (i, (&mem, &sample)) in self.analysis_mem.iter().zip(input.iter()).enumerate() {
            self.buf[i] = Complex::new(mem * plan.window[i], 0.0);
            self.buf[HOP_SIZE + i] = Complex::new(sample * plan.window[HOP_SIZE + i], 0.0);
        }
        self.analysis_mem.copy_from_slice(input);
        plan.forward
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        for (dst, &src) in out.iter_mut().zip(self.buf.iter().take(N_FREQS)) {
            *dst = Complex::new(src.re * WNORM, src.im * WNORM);
        }
    }
}

pub struct StftSynthesizer {
    synthesis_mem: [f32; HOP_SIZE],
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl StftSynthesizer {
    pub fn new(plan: &StftPlan) -> Self {
        Self {
            synthesis_mem: [0.0; HOP_SIZE],
            buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            scratch: vec![Complex::new(0.0, 0.0); plan.inverse_scratch_len()],
        }
    }

    pub fn synthesize(
        &mut self,
        plan: &StftPlan,
        spec: &[Complex<f32>; N_FREQS],
        out: &mut [f32; HOP_SIZE],
    ) {
        self.buf[0] = Complex::new(spec[0].re, 0.0);
        self.buf[HOP_SIZE] = Complex::new(spec[HOP_SIZE].re, 0.0);
        for (k, &bin) in spec.iter().enumerate().take(HOP_SIZE).skip(1) {
            self.buf[k] = bin;
            self.buf[FFT_SIZE - k] = bin.conj();
        }
        plan.inverse
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        for (i, (dst, mem)) in out
            .iter_mut()
            .zip(self.synthesis_mem.iter_mut())
            .enumerate()
        {
            *dst = self.buf[i].re * plan.window[i] + *mem;
            *mem = self.buf[HOP_SIZE + i].re * plan.window[HOP_SIZE + i];
        }
    }
}
