//! Single-object neural tracker backed by `VitTrack` (`tracker.onnx`).

use std::sync::Arc;

use tract_onnx::prelude::*;

pub const TEMPLATE_SIZE: usize = 128;
pub const SEARCH_SIZE: usize = 256;
pub const GRID_SIZE: usize = 16;

// OpenCV `TrackerVit` crop factors and ImageNet RGB normalization constants.
const TEMPLATE_FACTOR: f32 = 2.0;
const SEARCH_FACTOR: f32 = 4.0;
const SEARCH_FACTOR_STEP: f32 = 0.5;
const SEARCH_FACTOR_MAX: f32 = 6.0;
const MIN_MARGIN_PX: f32 = 10.0;
const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackedBox {
    pub center: [f32; 2],
    pub size: [f32; 2],
    pub score: f32,
}

pub struct PassState {
    pub width: usize,
    pub height: usize,
    template: Tensor,
    state_box: PixelBox,
    lost_frames: u32,
}

pub struct VitTracker {
    model: Arc<TypedRunnableModel>,
    hanning: Box<[f32; GRID_SIZE * GRID_SIZE]>,
}

impl VitTracker {
    pub fn load(bytes: &[u8]) -> TractResult<Self> {
        let model = tract_onnx::onnx()
            .model_for_read(&mut &*bytes)?
            .with_input_fact(0, f32::fact([1, 3, TEMPLATE_SIZE, TEMPLATE_SIZE]).into())?
            .with_input_fact(1, f32::fact([1, 3, SEARCH_SIZE, SEARCH_SIZE]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self {
            model,
            hanning: Box::new(build_hanning_2d()),
        })
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "frame dimensions fit inside f32"
    )]
    pub fn init_pass(
        rgba: &[u8],
        width: usize,
        height: usize,
        region: [f32; 4],
    ) -> TractResult<(PassState, TrackedBox)> {
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return Err(TractError::msg("the frame is not width x height RGBA"));
        }
        let state_box = PixelBox {
            x: region[0] * width as f32,
            y: region[1] * height as f32,
            width: region[2] * width as f32,
            height: region[3] * height as f32,
        };
        let (template, _, _, _) = crop_and_normalize(
            rgba,
            width,
            height,
            state_box,
            TEMPLATE_FACTOR,
            TEMPLATE_SIZE,
        )?;
        let initial = TrackedBox {
            center: [region[0] + 0.5 * region[2], region[1] + 0.5 * region[3]],
            size: [region[2], region[3]],
            score: 1.0,
        };
        let state = PassState {
            width,
            height,
            template,
            state_box,
            lost_frames: 0,
        };
        Ok((state, initial))
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "frame dimensions, grid indices, and lost counters fit inside f32"
    )]
    pub fn update(
        &self,
        state: &mut PassState,
        rgba: &[u8],
        width: usize,
        height: usize,
        confidence: f32,
    ) -> TractResult<Option<TrackedBox>> {
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return Err(TractError::msg("the frame is not width x height RGBA"));
        }
        let factor =
            (SEARCH_FACTOR + SEARCH_FACTOR_STEP * state.lost_frames as f32).min(SEARCH_FACTOR_MAX);
        let (search, crop_size, origin_x, origin_y) =
            crop_and_normalize(rgba, width, height, state.state_box, factor, SEARCH_SIZE)?;
        let outputs = self.model.run(tvec!(
            state.template.clone().into_tvalue(),
            search.into_tvalue(),
        ))?;
        if outputs.len() != 3 {
            return Err(TractError::msg("tracker.onnx must produce three outputs"));
        }
        let cells = GRID_SIZE * GRID_SIZE;
        let scores = outputs[0].try_as_plain_ram()?.as_slice::<f32>()?;
        let sizes = outputs[1].try_as_plain_ram()?.as_slice::<f32>()?;
        let offsets = outputs[2].try_as_plain_ram()?.as_slice::<f32>()?;
        if scores.len() != cells || sizes.len() != 2 * cells || offsets.len() != 2 * cells {
            return Err(TractError::msg("tracker.onnx output tensor shape mismatch"));
        }
        let mut best_index = 0usize;
        let mut best_windowed = f32::NEG_INFINITY;
        for (index, (&raw, &window)) in scores.iter().zip(self.hanning.iter()).enumerate() {
            let weighted = raw * window;
            if weighted > best_windowed {
                best_windowed = weighted;
                best_index = index;
            }
        }
        let raw_score = scores[best_index];
        if !raw_score.is_finite() || raw_score < confidence {
            state.lost_frames = state.lost_frames.saturating_add(1);
            return Ok(None);
        }

        let Some(decoded) = decode_box(
            best_index,
            [offsets[best_index], offsets[cells + best_index]],
            [sizes[best_index], sizes[cells + best_index]],
            [origin_x, origin_y],
            crop_size,
        ) else {
            state.lost_frames = state.lost_frames.saturating_add(1);
            return Ok(None);
        };
        let next_box = clip_box(decoded, width as f32, height as f32);
        state.state_box = next_box;
        state.lost_frames = 0;

        let fw = width as f32;
        let fh = height as f32;
        Ok(Some(TrackedBox {
            center: [
                (next_box.x + 0.5 * next_box.width) / fw,
                (next_box.y + 0.5 * next_box.height) / fh,
            ],
            size: [next_box.width / fw, next_box.height / fh],
            score: raw_score.clamp(0.0, 1.0),
        }))
    }
}

// Centered 2D Hanning window matching OpenCV `TrackerVit` `hann2d(Size(16, 16), true)`.
#[expect(
    clippy::cast_precision_loss,
    reason = "grid index 0..16 fits inside f32"
)]
fn build_hanning_2d() -> [f32; GRID_SIZE * GRID_SIZE] {
    let mut h1 = [0.0_f32; GRID_SIZE];
    let denom = (GRID_SIZE + 1) as f32;
    for (index, slot) in h1.iter_mut().enumerate() {
        let angle = 2.0 * std::f32::consts::PI * (index + 1) as f32 / denom;
        *slot = 0.5 * (1.0 - libm::cosf(angle));
    }
    let mut h2 = [0.0_f32; GRID_SIZE * GRID_SIZE];
    for y in 0..GRID_SIZE {
        for x in 0..GRID_SIZE {
            h2[y * GRID_SIZE + x] = h1[y] * h1[x];
        }
    }
    h2
}

#[expect(
    clippy::cast_precision_loss,
    reason = "grid index 0..256 fits inside f32"
)]
fn decode_box(
    cell: usize,
    offset: [f32; 2],
    size: [f32; 2],
    crop_origin: [f32; 2],
    crop_size: f32,
) -> Option<PixelBox> {
    if !offset.iter().chain(&size).all(|value| value.is_finite()) {
        return None;
    }
    // Box decode matches OpenCV `TrackerVitImpl::update`.
    let grid = GRID_SIZE as f32;
    let rel_x = ((cell % GRID_SIZE) as f32 + offset[0]) / grid;
    let rel_y = ((cell / GRID_SIZE) as f32 + offset[1]) / grid;
    let decoded = PixelBox {
        x: crop_origin[0] + (rel_x - 0.5 * size[0]) * crop_size,
        y: crop_origin[1] + (rel_y - 0.5 * size[1]) * crop_size,
        width: size[0] * crop_size,
        height: size[1] * crop_size,
    };
    [
        decoded.x,
        decoded.y,
        decoded.width,
        decoded.height,
        decoded.x + decoded.width,
        decoded.y + decoded.height,
    ]
    .iter()
    .all(|value| value.is_finite())
    .then_some(decoded)
}

fn clip_box(box_px: PixelBox, frame_w: f32, frame_h: f32) -> PixelBox {
    let mx = MIN_MARGIN_PX.min(frame_w);
    let my = MIN_MARGIN_PX.min(frame_h);
    let x1 = box_px.x.clamp(0.0, (frame_w - mx).max(0.0));
    let y1 = box_px.y.clamp(0.0, (frame_h - my).max(0.0));
    let x2 = (box_px.x + box_px.width).clamp(mx, frame_w);
    let y2 = (box_px.y + box_px.height).clamp(my, frame_h);
    PixelBox {
        x: x1,
        y: y1,
        width: (x2 - x1).max(mx),
        height: (y2 - y1).max(my),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "frame sizes and crop coordinates fit inside integer and float bounds"
)]
fn crop_and_normalize(
    rgba: &[u8],
    width: usize,
    height: usize,
    box_px: PixelBox,
    factor: f32,
    out_size: usize,
) -> TractResult<(Tensor, f32, f32, f32)> {
    let crop_sz_f =
        libm::ceilf(libm::sqrtf((box_px.width * box_px.height).max(1.0)) * factor).max(1.0);
    let crop_sz = crop_sz_f as usize;
    let origin_x = libm::floorf(box_px.x + 0.5 * (box_px.width - crop_sz_f)) as isize;
    let origin_y = libm::floorf(box_px.y + 0.5 * (box_px.height - crop_sz_f)) as isize;

    let sample_rgb = |cx: usize, cy: usize| -> [f32; 3] {
        let sx = origin_x + cx as isize;
        let sy = origin_y + cy as isize;
        if sx >= 0 && sy >= 0 && (sx as usize) < width && (sy as usize) < height {
            let at = (sy as usize * width + sx as usize) * 4;
            [
                f32::from(rgba[at]),
                f32::from(rgba[at + 1]),
                f32::from(rgba[at + 2]),
            ]
        } else {
            [0.0, 0.0, 0.0]
        }
    };

    let scale = crop_sz_f / out_size as f32;
    let max_coord = (crop_sz - 1) as f32;
    let columns: Vec<(usize, usize, f32)> = (0..out_size)
        .map(|ox| {
            let pos = ((ox as f32 + 0.5) * scale - 0.5).clamp(0.0, max_coord);
            let i0 = pos as usize;
            (i0, (i0 + 1).min(crop_sz - 1), pos - i0 as f32)
        })
        .collect();

    let plane = out_size * out_size;
    let mut planes = vec![0.0_f32; 3 * plane];
    let inv_255 = 1.0 / 255.0;
    for oy in 0..out_size {
        let pos_y = ((oy as f32 + 0.5) * scale - 0.5).clamp(0.0, max_coord);
        let y0 = pos_y as usize;
        let y1 = (y0 + 1).min(crop_sz - 1);
        let fy = pos_y - y0 as f32;
        for (ox, &(x0, x1, fx)) in columns.iter().enumerate() {
            let p00 = sample_rgb(x0, y0);
            let p10 = sample_rgb(x1, y0);
            let p01 = sample_rgb(x0, y1);
            let p11 = sample_rgb(x1, y1);
            for channel in 0..3 {
                let top = p00[channel] + (p10[channel] - p00[channel]) * fx;
                let bot = p01[channel] + (p11[channel] - p01[channel]) * fx;
                let value = (top + (bot - top) * fy) * inv_255;
                planes[channel * plane + oy * out_size + ox] =
                    (value - IMAGENET_MEAN[channel]) / IMAGENET_STD[channel];
            }
        }
    }
    let tensor = Tensor::from_shape(&[1, 3, out_size, out_size], &planes)?;
    Ok((tensor, crop_sz_f, origin_x as f32, origin_y as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_with_a_non_finite_model_value_is_lost() {
        let decode =
            |offset, size| decode_box(7 * GRID_SIZE + 9, offset, size, [10.0, 20.0], 256.0);
        assert_eq!(decode([f32::NAN, 0.5], [0.2, 0.2]), None);
        assert_eq!(decode([0.5, 0.5], [0.2, f32::INFINITY]), None);
        assert_eq!(decode([0.5, 0.5], [1.0e38, 0.2]), None);
        assert_eq!(decode([3.0e38, 0.5], [0.2, 0.2]), None);
    }

    #[test]
    fn a_finite_box_decodes_in_frame_pixels() {
        let decoded = decode_box(
            7 * GRID_SIZE + 9,
            [0.5, 0.5],
            [0.25, 0.125],
            [10.0, 20.0],
            256.0,
        )
        .expect("a box");
        assert_eq!(
            decoded,
            PixelBox {
                x: 10.0 + (9.5 / 16.0 - 0.125) * 256.0,
                y: 20.0 + (7.5 / 16.0 - 0.0625) * 256.0,
                width: 64.0,
                height: 32.0,
            }
        );
    }

    #[test]
    fn hanning_window_is_symmetric_and_peaks_at_center() {
        let window = build_hanning_2d();
        for y in 0..GRID_SIZE {
            for x in 0..GRID_SIZE {
                let mirrored = window[(GRID_SIZE - 1 - y) * GRID_SIZE + (GRID_SIZE - 1 - x)];
                assert!((window[y * GRID_SIZE + x] - mirrored).abs() < 1e-6);
            }
        }
        assert!(window[7 * GRID_SIZE + 7] > 0.9);
        assert!(window[0] < 0.01);
    }

    #[test]
    fn clip_box_keeps_box_inside_frame_with_minimum_margin() {
        let clipped = clip_box(
            PixelBox {
                x: -20.0,
                y: 95.0,
                width: 4.0,
                height: 30.0,
            },
            100.0,
            100.0,
        );
        assert!(clipped.x >= 0.0 && clipped.y >= 0.0);
        assert!(clipped.width >= MIN_MARGIN_PX && clipped.height >= MIN_MARGIN_PX);
        assert!(clipped.x + clipped.width <= 100.0);
        assert!(clipped.y + clipped.height <= 100.0);
    }
}
