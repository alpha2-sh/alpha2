//! `alpha2.faces`: the faces in video, each in one of eight slots, with its box, eyes, nose tip
//! and mouth corners (`faces`, points), whether the slot holds a face, the detector's score and
//! the face's roll (`presence`, scalars), and with `contours` the face's outline (`ovalK`, points).
//!
//! Each frame goes through `YuNet` (the `detector.onnx` resource) in tract; with `contours`, each
//! face found then goes through `MediaPipe`'s face landmark network (`landmarks.tflite`). At `end`,
//! detections are linked into tracks and tracks laid into slots: a slot holds one face at a time
//! and is reused once its track has ended, so the slot index is the face's identity.
//!
//! Params: `min_score` (0.7), `max_faces` (8), `smoothing` (0.5), `contours` (false). Another
//! key, or a value outside the range the descriptor declares, fails `begin`.

mod detect;
mod emit;
mod mesh;
mod track;

use std::collections::BTreeMap;

use alpha2_plugin_sdk::{
    Context, Emitter, Error, Extractor, Frame, Host, NumberParam, VideoFormat,
};

use detect::{Detection, Detector};
use mesh::Mesh;
use track::{Sample, Track};

const ID: &str = "alpha2.faces";
const CONTOURS: &str = "contours";

const PARAMS: [NumberParam; 3] = [
    NumberParam {
        key: "min_score",
        default: 0.7,
        min: 0.3,
        max: 0.95,
    },
    NumberParam {
        key: "max_faces",
        default: 8.0,
        min: 1.0,
        max: 8.0,
    },
    NumberParam {
        key: "smoothing",
        default: 0.5,
        min: 0.0,
        max: 1.0,
    },
];

/// The extractor.
pub struct Faces {
    detector: Detector,
    min_score: f32,
    most: usize,
    smoothing: f32,
    mesh: Option<Mesh>,
    detections: BTreeMap<i64, Vec<Detection>>,
    frame_size: Option<(u32, u32)>,
}

impl Extractor for Faces {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        let (contours, numbers) = contours_param(context)?;
        let [min_score, max_faces, smoothing] = numbers.number_params(ID, &PARAMS)?;
        if max_faces.fract() != 0.0 {
            return Err(Error(
                "params.max_faces must be a whole number from 1 to 8".into(),
            ));
        }
        let bytes = host
            .resource("detector.onnx")
            .ok_or("no resource named detector.onnx")?;
        let detector = Detector::load(&bytes)
            .map_err(|error| Error(format!("detector.onnx does not load: {error}")))?;
        let mesh = if contours {
            let bytes = host
                .resource("landmarks.tflite")
                .ok_or("no resource named landmarks.tflite")?;
            Some(
                Mesh::load(&bytes)
                    .map_err(|error| Error(format!("landmarks.tflite does not load: {error}")))?,
            )
        } else {
            None
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "params checked against their bounds"
        )]
        Ok(Self {
            detector,
            min_score: min_score as f32,
            most: max_faces as usize,
            smoothing: smoothing as f32,
            mesh,
            detections: BTreeMap::new(),
            frame_size: None,
        })
    }

    fn video(&mut self, frame: &Frame<'_>, _out: &mut Emitter) -> Result<(), Error> {
        if frame.format != VideoFormat::Rgba8 {
            return Err("frames must be rgba8".into());
        }
        if self.detections.contains_key(&frame.time) {
            return Ok(());
        }
        let mut faces = self
            .detector
            .detect(
                frame.data,
                frame.width as usize,
                frame.height as usize,
                self.min_score,
            )
            .map_err(|error| Error(format!("the detector failed: {error}")))?;
        faces.truncate(self.most);
        if let Some(mesh) = &self.mesh {
            for face in &mut faces {
                let outline = mesh
                    .outline(
                        frame.data,
                        frame.width as usize,
                        frame.height as usize,
                        face,
                    )
                    .map_err(|error| Error(format!("the landmark model failed: {error}")))?;
                face.outline = Some(outline);
            }
        }
        self.frame_size.get_or_insert((frame.width, frame.height));
        self.detections.insert(frame.time, faces);
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        let Some((width, height)) = self.frame_size else {
            return Ok(());
        };
        #[expect(clippy::cast_precision_loss, reason = "frame sides of at most 960")]
        let (width, height) = (width as f32, height as f32);
        let aspect = width / height;
        let samples: Vec<Sample> = std::mem::take(&mut self.detections)
            .into_iter()
            .map(|(time, faces)| Sample { time, faces })
            .collect();
        let tracks = track::link(&samples, aspect);
        let slots = track::slots(&tracks, self.most);
        let smoothed: Vec<Track> = tracks
            .iter()
            .map(|track| track::smooth(track, &samples, self.smoothing, aspect))
            .collect();
        emit::emit(
            out,
            &samples,
            &smoothed,
            &slots,
            (width, height),
            self.mesh.is_some(),
        );
        Ok(())
    }
}

fn contours_param(context: &Context) -> Result<(bool, Context), Error> {
    let mut numbers = context.clone();
    let contours = match numbers.params.remove(CONTOURS) {
        None => false,
        Some(serde_json::Value::Bool(on)) => on,
        Some(_) => return Err(Error(format!("params.{CONTOURS} must be true or false"))),
    };
    Ok((contours, numbers))
}

alpha2_plugin_sdk::export_extractor!(Faces);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_descriptor_declares_the_defaults_bounds_and_channels_the_plugin_uses() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Faces as Extractor>::DESCRIPTOR).expect("descriptor");
        for param in PARAMS {
            let schema = &descriptor["params_schema"]["properties"][param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
        let channels = |output: usize| {
            descriptor["outputs"][output]["channels"]
                .as_array()
                .map(Vec::len)
        };
        assert_eq!(channels(0), Some(track::SLOTS * emit::POINTS_PER_SLOT));
        assert_eq!(channels(1), Some(track::SLOTS * emit::SCALARS_PER_SLOT));
        for (slot, name) in emit::OUTLINE_OUTPUTS.iter().enumerate() {
            let output = &descriptor["outputs"][2 + slot];
            assert_eq!(output["name"], *name);
            assert_eq!(channels(2 + slot), Some(mesh::OUTLINE_POINTS));
            assert_eq!(output["channels"][35], "v35");
        }
        assert_eq!(
            descriptor["params_schema"]["properties"][CONTOURS]["default"],
            false
        );
        assert_eq!(descriptor["outputs"][0]["channels"][8], "face1.size");
        assert_eq!(
            descriptor["outputs"][1]["channels"][5],
            "face1.roll_degrees"
        );
    }
}
