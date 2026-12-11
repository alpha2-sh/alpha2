//! Fast 48 kHz audio denoiser backed by `nnnoiseless` (`RNNoise`).

use std::collections::VecDeque;

use alpha2_plugin_sdk::{Audio, Emitter, Error};
use nnnoiseless::DenoiseState;

pub const FRAME_SIZE: usize = DenoiseState::FRAME_SIZE;
const RNNOISE_SCALE: f32 = 32_768.0;
const INV_RNNOISE_SCALE: f32 = 1.0 / RNNOISE_SCALE;
const RNNOISE_LOOKAHEAD: usize = FRAME_SIZE;
const VAD_SPEECH_THRESHOLD: f32 = 0.5;
const VAD_FLOOR_GAIN: f32 = 0.1;
const VAD_RELEASE_COEFF: f32 = 0.818_730_8;
const MAX_EMIT_FRAMES: usize = 4_096;

struct ChannelState {
    denoiser: Box<DenoiseState<'static>>,
    in_buf: Vec<f32>,
    dry_queue: VecDeque<f32>,
    delay_remaining: usize,
    grace_remaining: u32,
    gate_gain: f32,
    out_buf: Vec<f32>,
}

impl ChannelState {
    fn new() -> Self {
        Self {
            denoiser: DenoiseState::new(),
            in_buf: Vec::with_capacity(FRAME_SIZE * 2),
            dry_queue: VecDeque::with_capacity(FRAME_SIZE * 2),
            delay_remaining: RNNOISE_LOOKAHEAD,
            grace_remaining: 0,
            gate_gain: 1.0,
            out_buf: Vec::with_capacity(FRAME_SIZE * 4),
        }
    }

    fn process_frame(
        &mut self,
        frame_in: &[f32; FRAME_SIZE],
        strength: f32,
        vad_grace_frames: Option<u32>,
    ) {
        let mut scaled = [0.0_f32; FRAME_SIZE];
        for (dst, &src) in scaled.iter_mut().zip(frame_in.iter()) {
            *dst = src * RNNOISE_SCALE;
        }
        let mut wet = [0.0_f32; FRAME_SIZE];
        let vad = self.denoiser.process_frame(&mut wet, &scaled);

        if let Some(grace_frames) = vad_grace_frames {
            let next_gain = if vad >= VAD_SPEECH_THRESHOLD {
                self.grace_remaining = grace_frames;
                1.0
            } else if self.grace_remaining > 0 {
                self.grace_remaining -= 1;
                1.0
            } else {
                VAD_FLOOR_GAIN + (self.gate_gain - VAD_FLOOR_GAIN) * VAD_RELEASE_COEFF
            };
            let prev_gain = self.gate_gain;
            let delta = next_gain - prev_gain;
            #[expect(clippy::cast_precision_loss, reason = "FRAME_SIZE is 480")]
            let inv_len = 1.0 / FRAME_SIZE as f32;
            for (index, sample) in wet.iter_mut().enumerate() {
                #[expect(clippy::cast_precision_loss, reason = "index < 480")]
                let gain = prev_gain + delta * (index as f32 * inv_len);
                *sample *= gain;
            }
            self.gate_gain = next_gain;
        }

        let skip = self.delay_remaining.min(FRAME_SIZE);
        self.delay_remaining -= skip;
        let wet_valid = &wet[skip..];
        let count = wet_valid.len().min(self.dry_queue.len());
        let dry_mix = 1.0 - strength;
        for &w in &wet_valid[..count] {
            let dry = self.dry_queue.pop_front().unwrap_or(0.0);
            let wet_sample = (w * INV_RNNOISE_SCALE).clamp(-1.0, 1.0);
            let blended = if wet_sample.is_finite() {
                dry * dry_mix + wet_sample * strength
            } else {
                dry
            };
            self.out_buf.push(blended);
        }
    }
}

pub struct FastDenoiser {
    strength: f32,
    vad_grace_frames: Option<u32>,
    channels: Vec<ChannelState>,
    rate: u32,
    first_start_sample: Option<i64>,
    emitted_frames: u64,
    total_input_frames: u64,
}

impl FastDenoiser {
    pub fn new(strength: f32, vad_grace_ms: f32) -> Self {
        let vad_grace_frames = if vad_grace_ms > 0.0 {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "vad_grace_ms is validated in 0..=500"
            )]
            let frames = (libm::roundf(vad_grace_ms / 10.0) as u32).max(1);
            Some(frames)
        } else {
            None
        };
        Self {
            strength,
            vad_grace_frames,
            channels: Vec::new(),
            rate: 48_000,
            first_start_sample: None,
            emitted_frames: 0,
            total_input_frames: 0,
        }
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

        if self.strength == 0.0 {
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
            self.channels = (0..ch_count).map(|_| ChannelState::new()).collect();
        } else if self.channels.len() != ch_count {
            return Err(Error("audio channel count changed mid-stream".to_owned()));
        }

        for (ch, state) in self.channels.iter_mut().enumerate() {
            let plane = &block.samples[ch * frames..(ch + 1) * frames];
            state.in_buf.extend_from_slice(plane);
            state.dry_queue.extend(plane.iter().copied());
            let mut offset = 0;
            while state.in_buf.len() - offset >= FRAME_SIZE {
                let mut frame = [0.0_f32; FRAME_SIZE];
                frame.copy_from_slice(&state.in_buf[offset..offset + FRAME_SIZE]);
                state.process_frame(&frame, self.strength, self.vad_grace_frames);
                offset += FRAME_SIZE;
            }
            if offset > 0 {
                state.in_buf.drain(..offset);
            }
        }

        self.flush_ready(out);
        Ok(())
    }

    pub fn finish(&mut self, out: &mut Emitter) {
        if self.total_input_frames == 0 || self.strength == 0.0 {
            return;
        }
        for state in &mut self.channels {
            while !state.dry_queue.is_empty() {
                let mut frame = [0.0_f32; FRAME_SIZE];
                let take = state.in_buf.len().min(FRAME_SIZE);
                if take > 0 {
                    frame[..take].copy_from_slice(&state.in_buf[..take]);
                    state.in_buf.drain(..take);
                }
                state.process_frame(&frame, self.strength, self.vad_grace_frames);
            }
        }
        self.flush_ready(out);
        debug_assert_eq!(self.emitted_frames, self.total_input_frames);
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
