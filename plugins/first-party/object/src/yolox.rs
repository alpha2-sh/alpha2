//! Multi-object detector backed by `YOLOX-Nano` (`detector.onnx`).

use alpha2_plugin_sdk::{Emitter, ExecutionMode, FallbackRunner, Host};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::runtime::Runnable;

use crate::coco::NUM_CLASSES;

pub const SIDE: usize = 416;
const PAD_VALUE: f32 = 114.0;
const STRIDES: [usize; 3] = [8, 16, 32];
const ANCHORS: usize = 3549;
const ROW_WIDTH: usize = 5 + NUM_CLASSES;
const NMS_IOU: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    pub center: [f32; 2],
    pub size: [f32; 2],
    pub score: f32,
    pub class_id: usize,
}

impl Detection {
    #[must_use]
    pub fn iou(&self, other: &Self) -> f32 {
        let overlap = |axis: usize| {
            let low = (self.center[axis] - 0.5 * self.size[axis])
                .max(other.center[axis] - 0.5 * other.size[axis]);
            let high = (self.center[axis] + 0.5 * self.size[axis])
                .min(other.center[axis] + 0.5 * other.size[axis]);
            (high - low).max(0.0)
        };
        let inter = overlap(0) * overlap(1);
        let union = self.size[0] * self.size[1] + other.size[0] * other.size[1] - inter;
        if union > 0.0 { inter / union } else { 0.0 }
    }
}

pub struct YoloxDetector {
    model: FallbackRunner<Box<dyn Runnable>, TractError>,
}

#[cfg(all(feature = "gpu", not(target_arch = "wasm32")))]
fn prepare_wgpu(model: TypedModel) -> TractResult<Box<dyn Runnable>> {
    tract_wgpu::try_wgpu_context()?;
    let runtime = tract_onnx::tract_core::runtime::runtime_for_name("wgpu")?
        .ok_or_else(|| TractError::msg("wgpu runtime is not registered"))?;
    runtime.prepare(model)
}

fn prepare_runnable(
    model: TypedModel,
    device: ExecutionMode,
) -> TractResult<FallbackRunner<Box<dyn Runnable>, TractError>> {
    #[cfg(all(feature = "gpu", not(target_arch = "wasm32")))]
    let prepare_gpu = {
        let gpu_model = (device != ExecutionMode::Cpu).then(|| model.clone());
        move || {
            let gpu_model =
                gpu_model.ok_or_else(|| TractError::msg("GPU model was not prepared"))?;
            prepare_wgpu(gpu_model)
        }
    };
    #[cfg(not(all(feature = "gpu", not(target_arch = "wasm32"))))]
    let prepare_gpu = || -> TractResult<Box<dyn Runnable>> {
        Err(TractError::msg("wgpu support is not enabled in this build"))
    };
    let fallback_cpu = move || -> TractResult<Box<dyn Runnable>> {
        Ok(Box::new(model.into_optimized()?.into_runnable()?))
    };
    FallbackRunner::prepare(device, "alpha2.object", prepare_gpu, fallback_cpu)
}

impl YoloxDetector {
    pub fn load(bytes: &[u8], device: ExecutionMode) -> TractResult<Self> {
        let model = tract_onnx::onnx()
            .model_for_read(&mut &*bytes)?
            .with_input_fact(0, f32::fact([1, 3, SIDE, SIDE]).into())?
            .into_typed()?
            .into_decluttered()?;
        let model = prepare_runnable(model, device)?;
        Ok(Self { model })
    }

    pub fn log_warning(&mut self, host: &Host) {
        self.model.log_warning(host);
    }

    pub fn emit_warning(&mut self, out: &mut Emitter) {
        self.model.emit_warning(out);
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "frame dimensions and anchor indices fit inside f32"
    )]
    pub fn detect(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
        confidence: f32,
        allowed_classes: Option<&[bool; NUM_CLASSES]>,
    ) -> TractResult<Vec<Detection>> {
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return Err(TractError::msg("the frame is not width x height RGBA"));
        }
        let (input, scale) = letterbox_top_left(rgba, width, height)?;
        let input = input.into_tvalue();
        let outputs = self.model.run(|model| model.run(tvec!(input.clone())))?;
        if outputs.is_empty() {
            return Err(TractError::msg("detector.onnx produced no outputs"));
        }
        let raw = outputs[0].try_as_plain_ram()?.as_slice::<f32>()?;
        if raw.len() != ANCHORS * ROW_WIDTH {
            return Err(TractError::msg(
                "detector.onnx output tensor shape mismatch",
            ));
        }
        let to_x = 1.0 / (scale * width as f32);
        let to_y = 1.0 / (scale * height as f32);
        let mut found = Vec::new();
        let mut anchor_idx = 0usize;
        for &stride in &STRIDES {
            let cells = SIDE / stride;
            let stride_f = stride as f32;
            for gy in 0..cells {
                for gx in 0..cells {
                    let row = &raw[anchor_idx * ROW_WIDTH..(anchor_idx + 1) * ROW_WIDTH];
                    anchor_idx += 1;
                    let Some((class_id, best_score)) = best_class(row, confidence, allowed_classes)
                    else {
                        continue;
                    };
                    let cx = (row[0] + gx as f32) * stride_f * to_x;
                    let cy = (row[1] + gy as f32) * stride_f * to_y;
                    let bw = libm::expf(row[2]) * stride_f * to_x;
                    let bh = libm::expf(row[3]) * stride_f * to_y;
                    if cx.is_finite()
                        && cy.is_finite()
                        && bw.is_finite()
                        && bh.is_finite()
                        && bw > 0.0
                        && bh > 0.0
                    {
                        found.push(Detection {
                            center: [cx, cy],
                            size: [bw, bh],
                            score: best_score.clamp(0.0, 1.0),
                            class_id,
                        });
                    }
                }
            }
        }
        Ok(class_aware_nms(found))
    }
}

fn class_aware_nms(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(a.class_id.cmp(&b.class_id))
    });
    let mut kept: Vec<Detection> = Vec::new();
    for candidate in found {
        let suppressed = kept.iter().any(|existing| {
            existing.class_id == candidate.class_id && existing.iou(&candidate) > NMS_IOU
        });
        if !suppressed {
            kept.push(candidate);
        }
    }
    kept
}

// YOLOX expects top-left letterboxed BGR planes in 0..255 with 114.0 padding.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixel coordinates fit inside integer and float bounds"
)]
fn letterbox_top_left(rgba: &[u8], width: usize, height: usize) -> TractResult<(Tensor, f32)> {
    let scale = SIDE as f32 / width.max(height) as f32;
    let fitted = |side: usize| ((side as f32 * scale).round() as usize).clamp(1, SIDE);
    let (fitted_w, fitted_h) = (fitted(width), fitted(height));
    let plane = SIDE * SIDE;
    let mut planes = vec![PAD_VALUE; 3 * plane];
    let columns: Vec<(usize, usize, f32)> = (0..fitted_w)
        .map(|x| bilinear_taps(x, width, scale))
        .collect();
    for y in 0..fitted_h {
        let (y0, y1, fy) = bilinear_taps(y, height, scale);
        let top = &rgba[y0 * width * 4..];
        let bot = &rgba[y1 * width * 4..];
        for (x, &(x0, x1, fx)) in columns.iter().enumerate() {
            for channel in 0..3 {
                let at = |row: &[u8], col: usize| f32::from(row[col * 4 + channel]);
                let upper = at(top, x0) + (at(top, x1) - at(top, x0)) * fx;
                let lower = at(bot, x0) + (at(bot, x1) - at(bot, x0)) * fx;
                planes[(2 - channel) * plane + y * SIDE + x] = upper + (lower - upper) * fy;
            }
        }
    }
    let tensor = Tensor::from_shape(&[1, 3, SIDE, SIDE], &planes)?;
    Ok((tensor, scale))
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixel coordinates fit inside integer and float bounds"
)]
fn bilinear_taps(at: usize, side: usize, scale: f32) -> (usize, usize, f32) {
    let pos = ((at as f32 + 0.5) / scale - 0.5).clamp(0.0, (side - 1) as f32);
    let first = pos as usize;
    (first, (first + 1).min(side - 1), pos - first as f32)
}

fn best_class(
    row: &[f32],
    confidence: f32,
    allowed_classes: Option<&[bool; NUM_CLASSES]>,
) -> Option<(usize, f32)> {
    let obj = row[4];
    if !obj.is_finite() || obj < confidence {
        return None;
    }
    let mut best_class = None;
    let mut best_score = confidence;
    for (class_id, &cls_prob) in row[5..].iter().enumerate() {
        let score = obj * cls_prob;
        if score >= best_score {
            best_score = score;
            best_class = Some(class_id);
        }
    }
    best_class
        .filter(|&class_id| allowed_classes.is_none_or(|mask| mask[class_id]))
        .map(|class_id| (class_id, best_score))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn det(x: f32, y: f32, side: f32, score: f32, class_id: usize) -> Detection {
        Detection {
            center: [x, y],
            size: [side, side],
            score,
            class_id,
        }
    }

    #[test]
    fn class_aware_nms_suppresses_same_class_and_keeps_other_classes() {
        let kept = class_aware_nms(vec![
            det(0.5, 0.5, 0.2, 0.7, 0),
            det(0.51, 0.5, 0.2, 0.9, 0),
            det(0.5, 0.5, 0.2, 0.8, 2),
        ]);
        assert_eq!(
            kept,
            vec![det(0.51, 0.5, 0.2, 0.9, 0), det(0.5, 0.5, 0.2, 0.8, 2),]
        );
    }

    #[test]
    fn letterbox_fills_bgr_top_left_and_pads_with_114() {
        let (width, height) = (208, 104);
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|_| [10, 20, 30, 255])
            .collect();
        let (tensor, scale) = letterbox_top_left(&rgba, width, height).expect("letterbox");
        assert!((scale - 2.0).abs() < f32::EPSILON);
        let planes = tensor
            .try_as_plain_ram()
            .expect("plain")
            .as_slice::<f32>()
            .expect("floats");
        let at = |plane: usize, x: usize, y: usize| planes[plane * SIDE * SIDE + y * SIDE + x];
        assert_eq!([at(0, 0, 0), at(1, 0, 0), at(2, 0, 0)], [30.0, 20.0, 10.0]);
        assert_eq!(at(0, 415, 207), 30.0);
        assert_eq!(at(0, 415, 208), PAD_VALUE);
        assert_eq!(at(2, 0, 415), PAD_VALUE);
    }

    fn class(name: &str) -> usize {
        crate::coco::CLASSES
            .iter()
            .position(|class| *class == name)
            .expect("a COCO class")
    }

    #[test]
    fn an_anchor_whose_best_class_is_not_allowed_is_dropped() {
        let mut row = [0.0_f32; ROW_WIDTH];
        row[4] = 0.9;
        row[5 + class("truck")] = 0.8;
        row[5 + class("car")] = 0.35;
        let mut allowed = [false; NUM_CLASSES];
        allowed[class("car")] = true;
        assert_eq!(best_class(&row, 0.3, Some(&allowed)), None);
    }

    #[test]
    fn an_anchor_whose_best_class_is_allowed_keeps_it_and_its_score() {
        let mut row = [0.0_f32; ROW_WIDTH];
        row[4] = 0.9;
        row[5 + class("truck")] = 0.8;
        row[5 + class("car")] = 0.35;
        let mut allowed = [false; NUM_CLASSES];
        allowed[class("truck")] = true;
        let expected = Some((class("truck"), 0.9 * 0.8));
        assert_eq!(best_class(&row, 0.3, Some(&allowed)), expected);
        assert_eq!(best_class(&row, 0.3, None), expected);
        assert_eq!(best_class(&row, 0.75, None), None);
    }
}
