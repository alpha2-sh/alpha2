#![no_main]

use alpha2_audio_worklet::{
    alpha2_worklet_channels, alpha2_worklet_config_buffer, alpha2_worklet_config_capacity,
    alpha2_worklet_configure, alpha2_worklet_create, alpha2_worklet_destroy, alpha2_worklet_frames,
    alpha2_worklet_input, alpha2_worklet_latency, alpha2_worklet_output, alpha2_worklet_process,
    alpha2_worklet_resample, alpha2_worklet_reset, alpha2_worklet_set_source_rate,
    alpha2_worklet_source, alpha2_worklet_source_frames, alpha2_worklet_source_latency,
    alpha2_worklet_source_need, alpha2_worklet_transparent,
};
use libfuzzer_sys::fuzz_target;

const SAMPLE_RATES: [u32; 6] = [3_000, 8_000, 22_050, 44_100, 48_000, 96_000];
const SOURCE_RATES: [u32; 7] = [0, 3_000, 22_050, 44_100, 48_000, 96_000, 768_001];

struct WorkletGuard(u32);

impl Drop for WorkletGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            let _ = alpha2_worklet_destroy(self.0);
        }
    }
}

fn apply_config(handle: u32, payload: &[u8], prepend_v2: bool) {
    let capacity = alpha2_worklet_config_capacity() as usize;
    let ptr = alpha2_worklet_config_buffer(handle);
    if ptr.is_null() || capacity < 4 {
        return;
    }
    // SAFETY: `handle` is live and `alpha2_worklet_config_buffer` owns `capacity` writable bytes.
    let region = unsafe { std::slice::from_raw_parts_mut(ptr, capacity) };
    let len = if prepend_v2 {
        region[..4].copy_from_slice(&2_u32.to_le_bytes());
        let body = payload.len().min(capacity - 4);
        region[4..4 + body].copy_from_slice(&payload[..body]);
        4 + body
    } else {
        let body = payload.len().min(capacity);
        region[..body].copy_from_slice(&payload[..body]);
        body
    };
    let _ = alpha2_worklet_configure(handle, u32::try_from(len).unwrap_or(u32::MAX));
}

fn fill_f32_from_bytes(dst: &mut [f32], src: &[u8]) {
    for (index, slot) in dst.iter_mut().enumerate() {
        let start = index.saturating_mul(4);
        *slot = match src.get(start..start + 4) {
            Some(chunk) => f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            None => 0.0,
        };
    }
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }
    let flags = data[0];
    let sample_rate = SAMPLE_RATES[usize::from(data[1]) % SAMPLE_RATES.len()];
    let max_frames = u32::from(data[2]) + 1;
    let channels = u32::from(flags & 1) + 1;
    let frames = u32::from(data[3]) % (max_frames + 1);
    let source_rate = SOURCE_RATES[usize::from(data[4]) % SOURCE_RATES.len()];
    let config1_len = usize::from(u16::from_le_bytes([data[5], data[6]]));
    let rest = &data[8..];

    let probe = WorkletGuard(alpha2_worklet_create(
        u32::from(data[5]) * 4096,
        u32::from(data[6]) * 32,
        u32::from(data[7] & 3),
    ));
    drop(probe);

    let worklet = WorkletGuard(alpha2_worklet_create(sample_rate, max_frames, channels));
    let handle = worklet.0;
    assert_ne!(handle, 0);
    assert_eq!(alpha2_worklet_frames(handle), max_frames);
    assert_eq!(alpha2_worklet_channels(handle), channels);

    let split1 = config1_len.min(rest.len());
    let (config1, tail) = rest.split_at(split1);
    let (config2, sample_bytes) = tail.split_at(tail.len() / 2);

    apply_config(handle, config1, (flags & 0b10) != 0);
    let _ = alpha2_worklet_transparent(handle);
    let _ = alpha2_worklet_latency(handle);

    if (flags & 0b100) != 0 {
        let status = alpha2_worklet_set_source_rate(handle, source_rate);
        let src_ptr = alpha2_worklet_source(handle);
        let src_stride = alpha2_worklet_source_frames(handle);
        let need = alpha2_worklet_source_need(handle, frames);
        let _ = alpha2_worklet_source_latency(handle);
        if status == 0 && !src_ptr.is_null() && src_stride > 0 {
            let total = (src_stride as usize).saturating_mul(channels as usize);
            // SAFETY: `handle` is live and `alpha2_worklet_source` owns `src_stride * channels` f32s.
            let src_buf = unsafe { std::slice::from_raw_parts_mut(src_ptr, total) };
            fill_f32_from_bytes(src_buf, sample_bytes);
            assert_eq!(alpha2_worklet_resample(handle, need, frames), 0);
            assert_eq!(alpha2_worklet_resample(handle, src_stride + 1, frames), -2);
        }
    } else {
        let input_ptr = alpha2_worklet_input(handle);
        assert!(!input_ptr.is_null());
        let total = (max_frames as usize) * (channels as usize);
        // SAFETY: `handle` is live and `alpha2_worklet_input` owns `max_frames * channels` f32s.
        let input_buf = unsafe { std::slice::from_raw_parts_mut(input_ptr, total) };
        fill_f32_from_bytes(input_buf, sample_bytes);
    }

    assert_eq!(alpha2_worklet_process(handle, frames, channels), 0);
    assert_eq!(alpha2_worklet_process(handle, max_frames + 1, channels), -2);
    assert_eq!(alpha2_worklet_process(handle, frames, 3), -2);

    let output_ptr = alpha2_worklet_output(handle);
    assert!(!output_ptr.is_null());
    let total = (max_frames as usize) * (channels as usize);
    // SAFETY: `handle` is live and `alpha2_worklet_output` owns `max_frames * channels` f32s.
    let output_buf = unsafe { std::slice::from_raw_parts(output_ptr, total) };
    std::hint::black_box(output_buf.first());

    apply_config(handle, config2, (flags & 0b1000) != 0);
    assert_eq!(alpha2_worklet_process(handle, frames, channels), 0);
    assert_eq!(alpha2_worklet_reset(handle), 0);
    assert_eq!(alpha2_worklet_process(handle, frames, channels), 0);
});
