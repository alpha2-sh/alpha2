//! High-quality 48 kHz audio denoiser backed by `DeepFilterNet3` ONNX in `tract-onnx`.

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::Arc;

use alpha2_plugin_sdk::{Audio, Emitter, Error, Host};
use rustfft::num_complex::Complex;
use tract_onnx::prelude::*;

use crate::erb::{FeatureNormalizer, NB_DF, NB_ERB, bin_to_erb, erb_widths};
use crate::stft::{HOP_SIZE, N_FREQS, StftAnalyzer, StftPlan, StftSynthesizer};

pub const CHUNK_FRAMES: usize = 500;
pub const WARMUP_FRAMES: usize = 50;
pub const STRIDE_FRAMES: usize = CHUNK_FRAMES - 2 * WARMUP_FRAMES;
const CONV_LOOKAHEAD: usize = 2;
const DF_ORDER: usize = 5;
const DF_LOOKAHEAD: usize = 2;
const ENC_HIDDEN: usize = 512;
const CONV_CH: usize = 64;
const MAX_EMIT_FRAMES: usize = 4_096;
#[cfg(not(target_arch = "wasm32"))]
const MAX_THREADS: usize = 4;

type Model = Arc<TypedRunnableModel>;

struct DfModels {
    enc: Model,
    erb_dec: Model,
    df_dec: Model,
}

impl DfModels {
    fn load(host: &Host) -> Result<Self, Error> {
        let enc_bytes = host
            .resource("enc.onnx")
            .ok_or("no resource named enc.onnx")?;
        let erb_bytes = host
            .resource("erb_dec.onnx")
            .ok_or("no resource named erb_dec.onnx")?;
        let df_bytes = host
            .resource("df_dec.onnx")
            .ok_or("no resource named df_dec.onnx")?;

        let enc = load_encoder(&enc_bytes)
            .map_err(|error| Error(format!("enc.onnx does not load: {error}")))?;
        let erb_dec = load_erb_decoder(&erb_bytes)
            .map_err(|error| Error(format!("erb_dec.onnx does not load: {error}")))?;
        let df_dec = load_df_decoder(&df_bytes)
            .map_err(|error| Error(format!("df_dec.onnx does not load: {error}")))?;

        Ok(Self {
            enc,
            erb_dec,
            df_dec,
        })
    }
}

fn load_encoder(bytes: &[u8]) -> TractResult<Model> {
    tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut &*bytes)?
        .with_input_fact(0, f32::fact([1, 1, CHUNK_FRAMES, NB_ERB]).into())?
        .with_input_fact(1, f32::fact([1, 2, CHUNK_FRAMES, NB_DF]).into())?
        .into_optimized()?
        .into_runnable()
}

fn load_erb_decoder(bytes: &[u8]) -> TractResult<Model> {
    tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut &*bytes)?
        .with_input_fact(0, f32::fact([1, CHUNK_FRAMES, ENC_HIDDEN]).into())?
        .with_input_fact(1, f32::fact([1, CONV_CH, CHUNK_FRAMES, NB_ERB / 4]).into())?
        .with_input_fact(2, f32::fact([1, CONV_CH, CHUNK_FRAMES, NB_ERB / 4]).into())?
        .with_input_fact(3, f32::fact([1, CONV_CH, CHUNK_FRAMES, NB_ERB / 2]).into())?
        .with_input_fact(4, f32::fact([1, CONV_CH, CHUNK_FRAMES, NB_ERB]).into())?
        .into_optimized()?
        .into_runnable()
}

fn load_df_decoder(bytes: &[u8]) -> TractResult<Model> {
    tract_onnx::onnx()
        .with_ignore_output_shapes(true)
        .model_for_read(&mut &*bytes)?
        .with_input_fact(0, f32::fact([1, CHUNK_FRAMES, ENC_HIDDEN]).into())?
        .with_input_fact(1, f32::fact([1, CONV_CH, CHUNK_FRAMES, NB_DF]).into())?
        .into_optimized()?
        .into_runnable()
}

struct AnalyzedFrame {
    spec: [Complex<f32>; N_FREQS],
    feat_erb: [f32; NB_ERB],
    feat_spec_re: [f32; NB_DF],
    feat_spec_im: [f32; NB_DF],
}

struct ChannelState {
    analyzer: StftAnalyzer,
    normalizer: FeatureNormalizer,
    in_buf: Vec<f32>,
    dry_queue: VecDeque<f32>,
    frames: VecDeque<AnalyzedFrame>,
    seam_tail: Option<[f32; HOP_SIZE]>,
    out_buf: Vec<f32>,
}

impl ChannelState {
    fn new(plan: &StftPlan) -> Self {
        Self {
            analyzer: StftAnalyzer::new(plan),
            normalizer: FeatureNormalizer::new(),
            in_buf: Vec::with_capacity(HOP_SIZE * 2),
            dry_queue: VecDeque::with_capacity(CHUNK_FRAMES * HOP_SIZE),
            frames: VecDeque::with_capacity(CHUNK_FRAMES + 4),
            seam_tail: None,
            out_buf: Vec::with_capacity(STRIDE_FRAMES * HOP_SIZE),
        }
    }

    fn push_hop(&mut self, plan: &StftPlan, widths: &[usize; NB_ERB], hop: &[f32; HOP_SIZE]) {
        let mut spec = [Complex::new(0.0, 0.0); N_FREQS];
        self.analyzer.analyze(plan, hop, &mut spec);
        let mut feat_erb = [0.0_f32; NB_ERB];
        let mut feat_spec_re = [0.0_f32; NB_DF];
        let mut feat_spec_im = [0.0_f32; NB_DF];
        self.normalizer.extract(
            widths,
            &spec,
            &mut feat_erb,
            &mut feat_spec_re,
            &mut feat_spec_im,
        );
        self.frames.push_back(AnalyzedFrame {
            spec,
            feat_erb,
            feat_spec_re,
            feat_spec_im,
        });
    }

    fn push_wet_hop(&mut self, hop: &[f32; HOP_SIZE], strength: f32) {
        let count = HOP_SIZE.min(self.dry_queue.len());
        let dry_mix = 1.0 - strength;
        for &w in &hop[..count] {
            let dry = self.dry_queue.pop_front().unwrap_or(0.0);
            let blended = if w.is_finite() {
                dry * dry_mix + w * strength
            } else {
                dry
            };
            self.out_buf.push(blended);
        }
    }
}

struct Enhancer {
    models: DfModels,
    plan: StftPlan,
    widths: [usize; NB_ERB],
    bin_erb: [usize; N_FREQS],
    xfade_weights: [f32; HOP_SIZE],
    strength: f32,
    atten_lim: Option<f32>,
}

pub struct HighDenoiser {
    enhancer: Enhancer,
    channels: Vec<ChannelState>,
    rate: u32,
    first_start_sample: Option<i64>,
    emitted_frames: u64,
    total_input_frames: u64,
}

impl HighDenoiser {
    pub fn new(host: &Host, strength: f32, attenuation_limit_db: f32) -> Result<Self, Error> {
        let models = DfModels::load(host)?;
        let plan = StftPlan::new();
        let widths = erb_widths();
        let bin_erb = bin_to_erb(&widths);
        let xfade_weights = cosine_xfade_weights();
        let atten_lim = if attenuation_limit_db >= 100.0 {
            None
        } else {
            Some(libm::powf(10.0, -attenuation_limit_db / 20.0))
        };
        Ok(Self {
            enhancer: Enhancer {
                models,
                plan,
                widths,
                bin_erb,
                xfade_weights,
                strength,
                atten_lim,
            },
            channels: Vec::new(),
            rate: 48_000,
            first_start_sample: None,
            emitted_frames: 0,
            total_input_frames: 0,
        })
    }

    pub fn reset(&mut self) {
        self.channels.clear();
        self.first_start_sample = None;
        self.emitted_frames = 0;
        self.total_input_frames = 0;
    }

    pub fn push_block(&mut self, block: &Audio<'_>, out: &mut Emitter) -> Result<(), Error> {
        let frames = usize::try_from(block.frames)
            .map_err(|_| Error("audio block frame count overflows usize".to_owned()))?;
        let ch_count = usize::try_from(block.channels)
            .map_err(|_| Error("audio block channel count overflows usize".to_owned()))?;
        if ch_count == 0 {
            return Err(Error("audio block has zero channels".to_owned()));
        }
        let expected = frames
            .checked_mul(ch_count)
            .ok_or_else(|| Error("audio block size overflow".to_owned()))?;
        if block.samples.len() < expected {
            return Err(Error(
                "audio block shorter than frames * channels".to_owned(),
            ));
        }
        if frames == 0 {
            return Ok(());
        }
        if self.first_start_sample.is_none() {
            self.first_start_sample = Some(block.start_sample);
            self.rate = block.rate;
        }
        self.total_input_frames = self
            .total_input_frames
            .saturating_add(u64::from(block.frames));

        if self.enhancer.strength == 0.0 {
            self.emit_passthrough(
                block.start_sample,
                block.rate,
                block.channels,
                frames,
                block.samples,
                out,
            );
            return Ok(());
        }

        if self.channels.is_empty() {
            self.channels = (0..ch_count)
                .map(|_| ChannelState::new(&self.enhancer.plan))
                .collect();
        } else if self.channels.len() != ch_count {
            return Err(Error("audio channel count changed mid-stream".to_owned()));
        }

        for (ch, state) in self.channels.iter_mut().enumerate() {
            let plane = &block.samples[ch * frames..(ch + 1) * frames];
            state.in_buf.extend_from_slice(plane);
            state.dry_queue.extend(plane.iter().copied());
            let mut offset = 0;
            while state.in_buf.len() - offset >= HOP_SIZE {
                let mut hop = [0.0_f32; HOP_SIZE];
                hop.copy_from_slice(&state.in_buf[offset..offset + HOP_SIZE]);
                state.push_hop(&self.enhancer.plan, &self.enhancer.widths, &hop);
                offset += HOP_SIZE;
            }
            if offset > 0 {
                state.in_buf.drain(..offset);
            }
        }

        while self
            .channels
            .first()
            .is_some_and(|ch| ch.frames.len() >= CHUNK_FRAMES)
        {
            self.enhancer.enhance(&mut self.channels, false)?;
            self.flush_ready(out);
        }

        Ok(())
    }

    pub fn finish(&mut self, out: &mut Emitter) -> Result<(), Error> {
        if self.total_input_frames == 0 || self.enhancer.strength == 0.0 {
            return Ok(());
        }

        for state in &mut self.channels {
            if !state.in_buf.is_empty() {
                let mut hop = [0.0_f32; HOP_SIZE];
                let take = state.in_buf.len().min(HOP_SIZE);
                hop[..take].copy_from_slice(&state.in_buf[..take]);
                state.in_buf.clear();
                state.push_hop(&self.enhancer.plan, &self.enhancer.widths, &hop);
            }
            state.push_hop(
                &self.enhancer.plan,
                &self.enhancer.widths,
                &[0.0_f32; HOP_SIZE],
            );
        }

        while self
            .channels
            .first()
            .is_some_and(|ch| ch.frames.len() > CHUNK_FRAMES)
        {
            self.enhancer.enhance(&mut self.channels, false)?;
            self.flush_ready(out);
        }

        self.enhancer.enhance(&mut self.channels, true)?;
        self.flush_ready(out);
        debug_assert_eq!(self.emitted_frames, self.total_input_frames);
        Ok(())
    }

    fn emit_passthrough(
        &mut self,
        start_sample: i64,
        rate: u32,
        channels: u32,
        frames: usize,
        samples: &[f32],
        out: &mut Emitter,
    ) {
        let ch_count = channels as usize;
        let mut offset = 0;
        let mut planar = Vec::new();
        while offset < frames {
            let chunk = (frames - offset).min(MAX_EMIT_FRAMES);
            planar.clear();
            planar.reserve(chunk * ch_count);
            for ch in 0..ch_count {
                let plane_start = ch * frames + offset;
                planar.extend_from_slice(&samples[plane_start..plane_start + chunk]);
            }
            let chunk_start = start_sample + i64::try_from(offset).unwrap_or(0);
            out.audio_block("audio", chunk_start, rate, channels, &planar);
            offset += chunk;
            self.emitted_frames = self
                .emitted_frames
                .saturating_add(u64::try_from(chunk).unwrap_or(0));
        }
    }

    fn flush_ready(&mut self, out: &mut Emitter) {
        let Some(first_start) = self.first_start_sample else {
            return;
        };
        let available = self
            .channels
            .iter()
            .map(|ch| ch.out_buf.len())
            .min()
            .unwrap_or(0);
        if available == 0 {
            return;
        }
        let ch_count = self.channels.len();
        let channels_u32 = u32::try_from(ch_count).unwrap_or(1);
        let mut emitted_now = 0;
        let mut planar = Vec::new();
        while emitted_now < available {
            let chunk = (available - emitted_now).min(MAX_EMIT_FRAMES);
            planar.clear();
            planar.reserve(chunk * ch_count);
            for state in &self.channels {
                planar.extend_from_slice(&state.out_buf[emitted_now..emitted_now + chunk]);
            }
            let start = first_start + i64::try_from(self.emitted_frames).unwrap_or(0);
            out.audio_block("audio", start, self.rate, channels_u32, &planar);
            emitted_now += chunk;
            self.emitted_frames = self
                .emitted_frames
                .saturating_add(u64::try_from(chunk).unwrap_or(0));
        }
        for state in &mut self.channels {
            state.out_buf.drain(..available);
        }
    }
}

impl Enhancer {
    #[cfg(target_arch = "wasm32")]
    fn enhance(&self, channels: &mut [ChannelState], is_final: bool) -> Result<(), Error> {
        self.enhance_in_turn(channels, is_final)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn enhance(&self, channels: &mut [ChannelState], is_final: bool) -> Result<(), Error> {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let share = channels.len().div_ceil(threads.min(MAX_THREADS)).max(1);
        let (own, others) = channels.split_at_mut(share.min(channels.len()));
        std::thread::scope(|scope| {
            let others: Vec<_> = others
                .chunks_mut(share)
                .map(|channels| {
                    std::thread::Builder::new()
                        .name("alpha2-denoise".to_owned())
                        .spawn_scoped(scope, move || self.enhance_in_turn(channels, is_final))
                })
                .collect();
            let first = self.enhance_in_turn(own, is_final);
            others.into_iter().fold(first, |before, thread| {
                let done = thread
                    .map_err(|error| Error(format!("no thread for a channel: {error}")))
                    .and_then(|thread| {
                        thread
                            .join()
                            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                    });
                before.and(done)
            })
        })
    }

    fn enhance_in_turn(&self, channels: &mut [ChannelState], is_final: bool) -> Result<(), Error> {
        channels
            .iter_mut()
            .try_for_each(|state| self.enhance_chunk(state, is_final))
    }

    fn run_chunk_models(
        &self,
        frames: &VecDeque<AnalyzedFrame>,
        valid_len: usize,
    ) -> Result<(TValue, TValue), Error> {
        let (feat_erb_tensor, feat_spec_tensor) = build_feature_tensors(frames, valid_len)?;

        let enc_out = self
            .models
            .enc
            .run(tvec!(
                feat_erb_tensor.into_tvalue(),
                feat_spec_tensor.into_tvalue()
            ))
            .map_err(|error| Error(format!("enc.onnx failed: {error}")))?;
        if enc_out.len() < 6 {
            return Err(Error("enc.onnx returned fewer than 6 outputs".to_owned()));
        }
        let e0 = enc_out[0].clone();
        let e1 = enc_out[1].clone();
        let e2 = enc_out[2].clone();
        let e3 = enc_out[3].clone();
        let emb = enc_out[4].clone();
        let c0 = enc_out[5].clone();

        let erb_out = self
            .models
            .erb_dec
            .run(tvec!(emb.clone(), e3, e2, e1, e0))
            .map_err(|error| Error(format!("erb_dec.onnx failed: {error}")))?;
        let mask_tv = erb_out
            .into_iter()
            .next()
            .ok_or("erb_dec.onnx gave no output")?;

        let df_out = self
            .models
            .df_dec
            .run(tvec!(emb, c0))
            .map_err(|error| Error(format!("df_dec.onnx failed: {error}")))?;
        let coefs_tv = df_out
            .into_iter()
            .next()
            .ok_or("df_dec.onnx gave no output")?;

        Ok((mask_tv, coefs_tv))
    }

    fn enhance_chunk(&self, state: &mut ChannelState, is_final: bool) -> Result<(), Error> {
        let valid_len = state.frames.len().min(CHUNK_FRAMES);
        if valid_len == 0 {
            return Ok(());
        }

        let (mask_tv, coefs_tv) = self.run_chunk_models(&state.frames, valid_len)?;
        let mask = mask_tv
            .to_plain_array_view::<f32>()
            .map_err(|error| Error(format!("erb_dec.onnx output is not f32: {error}")))?;
        let mask_slice = mask
            .as_slice()
            .ok_or("erb_dec.onnx output is not contiguous")?;
        let coefs = coefs_tv
            .to_plain_array_view::<f32>()
            .map_err(|error| Error(format!("df_dec.onnx output is not f32: {error}")))?;
        let coefs_slice = coefs
            .as_slice()
            .ok_or("df_dec.onnx output is not contiguous")?;

        let mut synth = StftSynthesizer::new(&self.plan);
        let mut hop_out = [0.0_f32; HOP_SIZE];
        let mut enhanced_spec = [Complex::new(0.0, 0.0); N_FREQS];
        let emit_end = if is_final {
            valid_len
        } else {
            CHUNK_FRAMES - WARMUP_FRAMES
        };

        let mut synthesize_frame =
            |frames: &VecDeque<AnalyzedFrame>, t: usize, out_hop: &mut [f32; HOP_SIZE]| {
                enhance_frame(
                    frames,
                    valid_len,
                    t,
                    mask_slice,
                    coefs_slice,
                    &self.bin_erb,
                    self.atten_lim,
                    &mut enhanced_spec,
                );
                synth.synthesize(&self.plan, &enhanced_spec, out_hop);
            };

        if let Some(prev_tail) = state.seam_tail.take() {
            synthesize_frame(&state.frames, WARMUP_FRAMES - 1, &mut hop_out);
            synthesize_frame(&state.frames, WARMUP_FRAMES, &mut hop_out);
            let mut blended_seam = [0.0_f32; HOP_SIZE];
            for (dst, ((&prev, &curr), &a)) in blended_seam.iter_mut().zip(
                prev_tail
                    .iter()
                    .zip(hop_out.iter())
                    .zip(self.xfade_weights.iter()),
            ) {
                *dst = prev * (1.0 - a) + curr * a;
            }
            state.push_wet_hop(&blended_seam, self.strength);

            for t in (WARMUP_FRAMES + 1)..emit_end {
                synthesize_frame(&state.frames, t, &mut hop_out);
                state.push_wet_hop(&hop_out, self.strength);
            }
        } else {
            synthesize_frame(&state.frames, 0, &mut hop_out);
            for t in 1..emit_end {
                synthesize_frame(&state.frames, t, &mut hop_out);
                state.push_wet_hop(&hop_out, self.strength);
            }
        }

        if is_final {
            state.frames.clear();
            state.seam_tail = None;
        } else {
            synthesize_frame(&state.frames, emit_end, &mut hop_out);
            state.seam_tail = Some(hop_out);
            state.frames.drain(..STRIDE_FRAMES);
        }

        Ok(())
    }
}

fn cosine_xfade_weights() -> [f32; HOP_SIZE] {
    let mut weights = [0.0_f32; HOP_SIZE];
    #[expect(clippy::cast_precision_loss, reason = "HOP_SIZE is 480")]
    let len = HOP_SIZE as f32;
    for (i, w) in weights.iter_mut().enumerate() {
        #[expect(clippy::cast_precision_loss, reason = "i < 480")]
        {
            *w = 0.5 * (1.0 - libm::cosf(PI * (i as f32 + 0.5) / len));
        }
    }
    weights
}

// DeepFilterNet3 shifts encoder inputs left by conv_lookahead = 2 frames with zero right padding.
fn build_feature_tensors(
    frames: &VecDeque<AnalyzedFrame>,
    valid_len: usize,
) -> Result<(Tensor, Tensor), Error> {
    let mut feat_erb = vec![0.0_f32; CHUNK_FRAMES * NB_ERB];
    let plane_len = CHUNK_FRAMES * NB_DF;
    let mut feat_spec = vec![0.0_f32; 2 * plane_len];

    for t in 0..CHUNK_FRAMES {
        let src_t = t + CONV_LOOKAHEAD;
        if src_t < valid_len {
            let frame = &frames[src_t];
            feat_erb[t * NB_ERB..(t + 1) * NB_ERB].copy_from_slice(&frame.feat_erb);
            feat_spec[t * NB_DF..(t + 1) * NB_DF].copy_from_slice(&frame.feat_spec_re);
            feat_spec[plane_len + t * NB_DF..plane_len + (t + 1) * NB_DF]
                .copy_from_slice(&frame.feat_spec_im);
        }
    }

    let erb_tensor = Tensor::from_shape(&[1, 1, CHUNK_FRAMES, NB_ERB], &feat_erb)
        .map_err(|error| Error(error.to_string()))?;
    let spec_tensor = Tensor::from_shape(&[1, 2, CHUNK_FRAMES, NB_DF], &feat_spec)
        .map_err(|error| Error(error.to_string()))?;
    Ok((erb_tensor, spec_tensor))
}

#[expect(
    clippy::too_many_arguments,
    reason = "reuses caller-owned buffers across frames"
)]
fn enhance_frame(
    frames: &VecDeque<AnalyzedFrame>,
    valid_len: usize,
    t: usize,
    mask: &[f32],
    coefs: &[f32],
    bin_erb: &[usize; N_FREQS],
    atten_lim: Option<f32>,
    out: &mut [Complex<f32>; N_FREQS],
) {
    let noisy = &frames[t].spec;
    let mask_row = &mask[t * NB_ERB..(t + 1) * NB_ERB];

    for k in NB_DF..N_FREQS {
        let g = mask_row[bin_erb[k]];
        out[k] = Complex::new(noisy[k].re * g, noisy[k].im * g);
    }

    // DeepFilterNet3 MultiFrameModule unfolds 5 taps centered at t (t - 2 ..= t + 2).
    let coef_stride = DF_ORDER * 2;
    let frame_coef_base = t * NB_DF * coef_stride;
    let lag = DF_ORDER - 1 - DF_LOOKAHEAD;
    for (f, dst) in out.iter_mut().enumerate().take(NB_DF) {
        let bin_base = frame_coef_base + f * coef_stride;
        let mut acc_re = 0.0_f32;
        let mut acc_im = 0.0_f32;
        for tap in 0..DF_ORDER {
            let Some(src_t) = (t + tap).checked_sub(lag) else {
                continue;
            };
            if src_t >= valid_len {
                continue;
            }
            let s = frames[src_t].spec[f];
            let c_re = coefs[bin_base + tap * 2];
            let c_im = coefs[bin_base + tap * 2 + 1];
            acc_re += s.re * c_re - s.im * c_im;
            acc_im += s.re * c_im + s.im * c_re;
        }
        *dst = Complex::new(acc_re, acc_im);
    }

    if let Some(lim) = atten_lim {
        let keep = 1.0 - lim;
        for k in 0..N_FREQS {
            out[k] = Complex::new(
                out[k].re * keep + noisy[k].re * lim,
                out[k].im * keep + noisy[k].im * lim,
            );
        }
    }
}
