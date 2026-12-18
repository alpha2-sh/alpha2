//! The face outline: `MediaPipe`'s face landmark network on a crop around each detected face.

use alpha2_plugin_sdk::{Emitter, ExecutionMode, FallbackRunner, Host};
use tract_onnx::tract_core::runtime::Runnable;
use tract_tflite::prelude::*;

use crate::detect::Detection;
use crate::prepare_runnable;

/// The network's fixed input side, in pixels.
const SIDE: usize = 192;
const MESH_POINTS: usize = 468;
/// `MediaPipe`'s face landmark crop: a square of the box's longer side times 1.5.
const CROP_SCALE: f32 = 1.5;
pub const OUTLINE_POINTS: usize = 36;
/// `MediaPipe`'s `FACEMESH_FACE_OVAL` as one loop, from the top of the forehead.
const FACE_OVAL: [usize; OUTLINE_POINTS] = [
    10, 338, 297, 332, 284, 251, 389, 356, 454, 323, 361, 288, 397, 365, 379, 378, 400, 377, 152,
    148, 176, 149, 150, 136, 172, 58, 132, 93, 234, 127, 162, 21, 54, 103, 67, 109,
];

pub type Outline = [[f32; 2]; OUTLINE_POINTS];

pub struct Mesh {
    model: FallbackRunner<Box<dyn Runnable>, TractError>,
}

impl Mesh {
    pub fn load(bytes: &[u8], device: ExecutionMode) -> TractResult<Self> {
        let model = tract_tflite::tflite()
            .model_for_read(&mut &*bytes)?
            .into_decluttered()?;
        let model = prepare_runnable(model, device, "alpha2.faces (landmarks.tflite)")?;
        Ok(Self { model })
    }

    pub fn log_warning(&mut self, host: &Host) {
        self.model.log_warning(host);
    }

    pub fn emit_warning(&mut self, out: &mut Emitter) {
        self.model.emit_warning(out);
    }

    #[expect(clippy::cast_precision_loss, reason = "frame sides of at most 960")]
    pub fn outline(
        &mut self,
        rgba: &[u8],
        width: usize,
        height: usize,
        face: &Detection,
    ) -> TractResult<Option<Outline>> {
        if width == 0 || height == 0 || rgba.len() != width * height * 4 {
            return Err(TractError::msg("the frame is not width x height RGBA"));
        }
        let crop = Crop::around(face, width as f32, height as f32);
        let input = crop.sample(rgba, width, height).into_tvalue();
        let outputs = self.model.run(|model| model.run(tvec!(input.clone())))?;
        let mesh = outputs
            .iter()
            .filter_map(|output| output.try_as_plain_ram().ok()?.as_slice::<f32>().ok())
            .find(|values| values.len() == 3 * MESH_POINTS)
            .ok_or_else(|| TractError::msg("the model has no output of 468 points"))?;
        Ok(project_outline(mesh, crop, [width as f32, height as f32]))
    }
}

fn project_outline(mesh: &[f32], crop: Crop, frame: [f32; 2]) -> Option<Outline> {
    let mut outline = [[0.0; 2]; OUTLINE_POINTS];
    for (point, &index) in outline.iter_mut().zip(&FACE_OVAL) {
        let [x, y] = crop.to_frame([mesh[3 * index], mesh[3 * index + 1]]);
        *point = [x / frame[0], y / frame[1]];
    }
    outline
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(outline)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Crop {
    center: [f32; 2],
    across: [f32; 2],
    down: [f32; 2],
}

impl Crop {
    #[expect(clippy::cast_precision_loss, reason = "the network's input side")]
    fn around(face: &Detection, width: f32, height: f32) -> Self {
        let [right_eye, left_eye] = [face.landmarks[0], face.landmarks[1]];
        let roll = libm::atan2f(
            (left_eye[1] - right_eye[1]) * height,
            (left_eye[0] - right_eye[0]) * width,
        );
        let side = CROP_SCALE * (face.size[0] * width).max(face.size[1] * height);
        let step = side / SIDE as f32;
        let (sin, cos) = libm::sincosf(roll);
        Self {
            center: [face.center[0] * width, face.center[1] * height],
            across: [step * cos, step * sin],
            down: [-step * sin, step * cos],
        }
    }

    #[expect(clippy::cast_precision_loss, reason = "the network's input side")]
    fn to_frame(self, at: [f32; 2]) -> [f32; 2] {
        let half = 0.5 * SIDE as f32;
        let [x, y] = [at[0] - half, at[1] - half];
        [
            self.center[0] + x * self.across[0] + y * self.down[0],
            self.center[1] + x * self.across[1] + y * self.down[1],
        ]
    }

    /// The network reads RGB of 0 to 1, NHWC.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "pixel coordinates far inside every float and integer type"
    )]
    fn sample(&self, rgba: &[u8], width: usize, height: usize) -> Tensor {
        let mut pixels = vec![0.0_f32; SIDE * SIDE * 3];
        let texel = |x: isize, y: isize, channel: usize| -> f32 {
            if x < 0 || y < 0 || x as usize >= width || y as usize >= height {
                0.0
            } else {
                f32::from(rgba[(y as usize * width + x as usize) * 4 + channel])
            }
        };
        for row in 0..SIDE {
            for column in 0..SIDE {
                let [x, y] = self.to_frame([column as f32 + 0.5, row as f32 + 0.5]);
                let (x, y) = (x - 0.5, y - 0.5);
                let (left, top) = (libm::floorf(x), libm::floorf(y));
                let (fx, fy) = (x - left, y - top);
                let (left, top) = (left as isize, top as isize);
                let at = (row * SIDE + column) * 3;
                for channel in 0..3 {
                    let upper = texel(left, top, channel)
                        + (texel(left + 1, top, channel) - texel(left, top, channel)) * fx;
                    let lower = texel(left, top + 1, channel)
                        + (texel(left + 1, top + 1, channel) - texel(left, top + 1, channel)) * fx;
                    pixels[at + channel] = (upper + (lower - upper) * fy) / 255.0;
                }
            }
        }
        Tensor::from_shape(&[1, SIDE, SIDE, 3], &pixels).unwrap_or_else(|_| tensor0(0.0_f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::LANDMARKS;

    fn face(center: [f32; 2], side: f32, eyes: [[f32; 2]; 2]) -> Detection {
        let mut landmarks = [center; LANDMARKS];
        landmarks[..2].copy_from_slice(&eyes);
        Detection {
            center,
            size: [side, side],
            landmarks,
            score: 0.9,
        }
    }

    #[test]
    fn the_face_oval_is_one_loop_of_distinct_mesh_points() {
        let mut seen = FACE_OVAL.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), OUTLINE_POINTS);
        assert!(seen.iter().all(|&index| index < MESH_POINTS));
    }

    #[test]
    fn a_level_crop_is_the_box_scaled_by_one_and_a_half_around_its_centre() {
        let crop = Crop::around(
            &face([0.5, 0.5], 0.2, [[0.45, 0.45], [0.55, 0.45]]),
            100.0,
            100.0,
        );
        assert_eq!(crop.to_frame([96.0, 96.0]), [50.0, 50.0]);
        let corner = crop.to_frame([0.0, 0.0]);
        assert!((corner[0] - 35.0).abs() < 1e-4 && (corner[1] - 35.0).abs() < 1e-4);
    }

    #[test]
    fn a_crop_turns_with_the_eye_line() {
        let crop = Crop::around(
            &face([0.5, 0.5], 0.2, [[0.45, 0.45], [0.45, 0.55]]),
            100.0,
            100.0,
        );
        let right = crop.to_frame([192.0, 96.0]);
        assert!((right[0] - 50.0).abs() < 1e-4 && (right[1] - 65.0).abs() < 1e-4);
    }

    #[test]
    fn an_outline_with_a_non_finite_point_is_dropped() {
        let crop = Crop::around(
            &face([0.5, 0.5], 0.2, [[0.45, 0.45], [0.55, 0.45]]),
            100.0,
            100.0,
        );
        let mut mesh = vec![96.0_f32; 3 * MESH_POINTS];
        let outline = project_outline(&mesh, crop, [100.0, 100.0]).expect("a finite outline");
        assert_eq!(outline, [[0.5, 0.5]; OUTLINE_POINTS]);
        for value in [f32::NAN, f32::INFINITY] {
            mesh[3 * FACE_OVAL[7] + 1] = value;
            assert_eq!(
                project_outline(&mesh, crop, [100.0, 100.0]),
                None,
                "{value}"
            );
        }
    }

    #[test]
    fn the_crop_reads_the_frame_and_black_outside_it() {
        let (width, height) = (40, 20);
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|_| [255, 0, 51, 255])
            .collect();
        let crop = Crop::around(&face([0.5, 0.5], 0.5, [[0.4, 0.5], [0.6, 0.5]]), 40.0, 20.0);
        let tensor = crop.sample(&rgba, width, height);
        let pixels = tensor
            .try_as_plain_ram()
            .expect("plain")
            .as_slice::<f32>()
            .expect("floats");
        let at = |row: usize, column: usize| &pixels[(row * SIDE + column) * 3..][..3];
        assert_eq!(at(96, 96), [1.0, 0.0, 0.2]);
        assert_eq!(at(0, 96), [0.0, 0.0, 0.0]);
        assert_eq!(at(96, 0), [1.0, 0.0, 0.2]);
    }
}
