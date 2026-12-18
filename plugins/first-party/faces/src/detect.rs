//! `YuNet` on a 640x640 letterbox of the delivered frame: boxes and five landmarks.

use alpha2_plugin_sdk::{Emitter, ExecutionMode, FallbackRunner, Host};
use tract_onnx::prelude::*;
use tract_onnx::tract_core::runtime::Runnable;

use crate::prepare_runnable;

/// `YuNet` 2023mar's fixed input side, in pixels.
pub const SIDE: usize = 640;
/// The strides of `YuNet`'s three heads, in input pixels.
const STRIDES: [usize; 3] = [8, 16, 32];
const SAME_FACE_IOU: f32 = 0.3;
pub const LANDMARKS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Detection {
    pub center: [f32; 2],
    pub size: [f32; 2],
    /// In `YuNet`'s order: right eye, left eye, nose tip, right and left mouth corner.
    pub landmarks: [[f32; 2]; LANDMARKS],
    pub score: f32,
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

pub struct Detector {
    model: FallbackRunner<Box<dyn Runnable>, TractError>,
}

impl Detector {
    pub fn load(bytes: &[u8], device: ExecutionMode) -> TractResult<Self> {
        let model = tract_onnx::onnx()
            .model_for_read(&mut &*bytes)?
            .with_input_fact(0, f32::fact([1, 3, SIDE, SIDE]).into())?
            .into_typed()?
            .into_decluttered()?;
        let model = prepare_runnable(model, device, "alpha2.faces (detector.onnx)")?;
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
        reason = "frame sides and grid cells far inside an f32"
    )]
    pub fn detect(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
        min_score: f32,
    ) -> TractResult<Vec<Detection>> {
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return Err(TractError::msg("the frame is not width x height RGBA"));
        }
        let (input, scale) = letterbox_top_left(rgba, width, height);
        let input = input.into_tvalue();
        let outputs = self.model.run(|model| model.run(tvec!(input.clone())))?;
        let heads = STRIDES.len();
        if outputs.len() != 4 * heads {
            return Err(TractError::msg("the model does not have twelve outputs"));
        }
        let to_frame = [1.0 / (scale * width as f32), 1.0 / (scale * height as f32)];
        let mut found = Vec::new();
        for (head, &stride) in STRIDES.iter().enumerate() {
            let cells = SIDE / stride;
            let view = |index: usize, width: usize| -> TractResult<&[f32]> {
                let values = outputs[index].try_as_plain_ram()?.as_slice::<f32>()?;
                if values.len() == cells * cells * width {
                    Ok(values)
                } else {
                    Err(TractError::msg("an output has an unexpected shape"))
                }
            };
            let cls = view(head, 1)?;
            let obj = view(heads + head, 1)?;
            let bbox = view(2 * heads + head, 4)?;
            let kps = view(3 * heads + head, 2 * LANDMARKS)?;
            let cell_to_frame = [stride as f32 * to_frame[0], stride as f32 * to_frame[1]];
            for cell in 0..cells * cells {
                let raw = RawCell {
                    cls: cls[cell],
                    obj: obj[cell],
                    bbox: &bbox[cell * 4..cell * 4 + 4],
                    kps: &kps[cell * 2 * LANDMARKS..(cell + 1) * 2 * LANDMARKS],
                    origin: [(cell % cells) as f32, (cell / cells) as f32],
                };
                found.extend(raw.detection(cell_to_frame, min_score));
            }
        }
        Ok(suppress_overlaps(found))
    }
}

struct RawCell<'a> {
    cls: f32,
    obj: f32,
    bbox: &'a [f32],
    kps: &'a [f32],
    origin: [f32; 2],
}

impl RawCell<'_> {
    fn detection(&self, cell_to_frame: [f32; 2], min_score: f32) -> Option<Detection> {
        if !(self.cls.is_finite() && self.obj.is_finite()) {
            return None;
        }
        let score = libm::sqrtf(self.cls.clamp(0.0, 1.0) * self.obj.clamp(0.0, 1.0));
        if score < min_score {
            return None;
        }
        let point = |offset: [f32; 2]| {
            [
                (self.origin[0] + offset[0]) * cell_to_frame[0],
                (self.origin[1] + offset[1]) * cell_to_frame[1],
            ]
        };
        let (b, k) = (self.bbox, self.kps);
        let mut landmarks = [[0.0; 2]; LANDMARKS];
        for (index, landmark) in landmarks.iter_mut().enumerate() {
            *landmark = point([k[2 * index], k[2 * index + 1]]);
        }
        let detection = Detection {
            center: point([b[0], b[1]]),
            size: [
                libm::expf(b[2]) * cell_to_frame[0],
                libm::expf(b[3]) * cell_to_frame[1],
            ],
            landmarks,
            score,
        };
        let finite = detection
            .center
            .iter()
            .chain(&detection.size)
            .chain(detection.landmarks.iter().flatten())
            .all(|value| value.is_finite());
        finite.then_some(detection)
    }
}

fn suppress_overlaps(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<Detection> = Vec::new();
    for candidate in found {
        if kept
            .iter()
            .all(|face| face.iou(&candidate) <= SAME_FACE_IOU)
        {
            kept.push(candidate);
        }
    }
    kept
}

/// `YuNet` reads BGR planes of 0 to 255.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixel coordinates far inside every float and integer type"
)]
fn letterbox_top_left(rgba: &[u8], width: usize, height: usize) -> (Tensor, f32) {
    let scale = SIDE as f32 / width.max(height) as f32;
    let fitted = |side: usize| ((side as f32 * scale).round() as usize).clamp(1, SIDE);
    let (fitted_width, fitted_height) = (fitted(width), fitted(height));
    let mut planes = vec![0.0_f32; 3 * SIDE * SIDE];
    let columns: Vec<(usize, usize, f32)> = (0..fitted_width)
        .map(|x| bilinear_taps(x, width, scale))
        .collect();
    for y in 0..fitted_height {
        let (y0, y1, fy) = bilinear_taps(y, height, scale);
        let (top, bottom) = (&rgba[y0 * width * 4..], &rgba[y1 * width * 4..]);
        for (x, &(x0, x1, fx)) in columns.iter().enumerate() {
            for channel in 0..3 {
                let at = |row: &[u8], column: usize| f32::from(row[column * 4 + channel]);
                let upper = at(top, x0) + (at(top, x1) - at(top, x0)) * fx;
                let lower = at(bottom, x0) + (at(bottom, x1) - at(bottom, x0)) * fx;
                planes[(2 - channel) * SIDE * SIDE + y * SIDE + x] = upper + (lower - upper) * fy;
            }
        }
    }
    let tensor =
        Tensor::from_shape(&[1, 3, SIDE, SIDE], &planes).unwrap_or_else(|_| tensor0(0.0_f32));
    (tensor, scale)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "pixel coordinates far inside every float and integer type"
)]
fn bilinear_taps(at: usize, side: usize, scale: f32) -> (usize, usize, f32) {
    let position = ((at as f32 + 0.5) / scale - 0.5).clamp(0.0, (side - 1) as f32);
    let first = position as usize;
    (first, (first + 1).min(side - 1), position - first as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(x: f32, y: f32, side: f32, score: f32) -> Detection {
        Detection {
            center: [x, y],
            size: [side, side],
            landmarks: [[x, y]; LANDMARKS],
            score,
        }
    }

    #[test]
    fn detection_excludes_outline_storage() {
        assert!(size_of::<Detection>() <= 64);
        assert!(size_of::<Option<Detection>>() < size_of::<crate::mesh::Outline>());
    }

    #[test]
    fn overlapping_boxes_keep_the_better_one_and_apart_boxes_stay() {
        let kept = suppress_overlaps(vec![
            face(0.5, 0.5, 0.2, 0.7),
            face(0.51, 0.5, 0.2, 0.9),
            face(0.1, 0.1, 0.1, 0.8),
        ]);
        assert_eq!(
            kept,
            vec![face(0.51, 0.5, 0.2, 0.9), face(0.1, 0.1, 0.1, 0.8)]
        );
    }

    #[test]
    fn the_letterbox_keeps_the_aspect_at_the_top_left_and_is_black_elsewhere() {
        let (width, height) = (320, 160);
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|_| [10, 20, 30, 255])
            .collect();
        let (tensor, scale) = letterbox_top_left(&rgba, width, height);
        assert!((scale - 2.0).abs() < f32::EPSILON);
        let planes = tensor
            .try_as_plain_ram()
            .expect("plain")
            .as_slice::<f32>()
            .expect("floats");
        let at = |plane: usize, x: usize, y: usize| planes[plane * SIDE * SIDE + y * SIDE + x];
        assert_eq!([at(0, 0, 0), at(1, 0, 0), at(2, 0, 0)], [30.0, 20.0, 10.0]);
        assert_eq!(at(0, 639, 319), 30.0);
        assert_eq!(at(0, 639, 320), 0.0);
        assert_eq!(at(2, 0, 639), 0.0);
    }

    fn cell(cls: f32, obj: f32, bbox: [f32; 4], kps: [f32; 2 * LANDMARKS]) -> Option<Detection> {
        RawCell {
            cls,
            obj,
            bbox: &bbox,
            kps: &kps,
            origin: [3.0, 4.0],
        }
        .detection([0.01, 0.02], 0.5)
    }

    #[test]
    fn a_cell_with_a_nan_score_is_not_a_detection() {
        let (bbox, kps) = ([0.5; 4], [0.25; 2 * LANDMARKS]);
        for (cls, obj) in [
            (f32::NAN, 0.9),
            (0.9, f32::NAN),
            (f32::INFINITY, 0.9),
            (0.9, f32::INFINITY),
            (f32::NEG_INFINITY, 0.9),
        ] {
            assert_eq!(cell(cls, obj, bbox, kps), None, "{cls} {obj}");
        }
    }

    #[test]
    fn a_cell_with_a_non_finite_box_or_landmark_is_not_a_detection() {
        let (bbox, kps) = ([0.5; 4], [0.25; 2 * LANDMARKS]);
        for at in 0..4 {
            for value in [f32::NAN, f32::INFINITY] {
                let mut bad = bbox;
                bad[at] = value;
                assert_eq!(cell(0.9, 0.9, bad, kps), None, "box {at} {value}");
            }
        }
        let mut overflowing = bbox;
        overflowing[2] = 100.0;
        assert_eq!(cell(0.9, 0.9, overflowing, kps), None);
        for at in 0..2 * LANDMARKS {
            let mut bad = kps;
            bad[at] = f32::NAN;
            assert_eq!(cell(0.9, 0.9, bbox, bad), None, "landmark {at}");
        }
    }

    #[test]
    fn a_finite_cell_above_the_threshold_is_a_detection() {
        let found = cell(0.9, 0.9, [0.5, 0.5, 0.0, 0.0], [0.25; 2 * LANDMARKS]).expect("a face");
        assert!((found.score - 0.9).abs() < 1e-6);
        assert!((found.center[0] - 0.035).abs() < 1e-6 && (found.center[1] - 0.09).abs() < 1e-6);
        assert_eq!(found.size, [0.01, 0.02]);
        assert_eq!(cell(0.2, 0.9, [0.5; 4], [0.25; 2 * LANDMARKS]), None);
    }
}
