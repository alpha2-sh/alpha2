//! `alpha2.faces`: face detection, tracking, and optional contour extractor plugin.
//!
//! Runs `YuNet` (`detector.onnx`) and optional `MediaPipe` landmarks (`landmarks.tflite`) in
//! `tract`, emitting slotted `faces`, `presence`, and `ovalK` data sets.
//! Params: `min_score` (0.7), `max_faces` (8), `smoothing` (0.5), `contours` (false),
//! `device` (`"auto"` | `"cpu"` | `"gpu"`).

mod detect;
mod emit;
mod mesh;
mod track;

use std::collections::BTreeMap;

#[cfg(not(target_arch = "wasm32"))]
use alpha2_plugin_sdk::log_level;
use alpha2_plugin_sdk::{
    Context, DeviceChoice, Emitter, Error, Extractor, Frame, GpuWorkload, Host, NumberParam,
    VideoFormat,
};
use tract_onnx::prelude::{IntoRunnable, TractError, TractResult, TypedModel};
use tract_onnx::tract_core::runtime::Runnable;

use detect::{Detection, Detector};
use mesh::Mesh;
use track::{Sample, Track};

const ID: &str = "alpha2.faces";
const CONTOURS: &str = "contours";
const DEVICE: &str = "device";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelDevice {
    Cpu,
    GpuAuto,
    GpuRequired,
}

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
        let (contours, device, numbers) = parse_non_number_params(context)?;
        let [min_score, max_faces, smoothing] = numbers.number_params(ID, &PARAMS)?;
        if max_faces.fract() != 0.0 {
            return Err(Error(
                "params.max_faces must be a whole number from 1 to 8".into(),
            ));
        }
        let device = probe_gpu(device, host)?;
        let bytes = host
            .resource("detector.onnx")
            .ok_or("no resource named detector.onnx")?;
        let detector = Detector::load(&bytes, device, Some(host))
            .map_err(|error| Error(format!("detector.onnx does not load: {error}")))?;
        let mesh = if contours {
            let bytes = host
                .resource("landmarks.tflite")
                .ok_or("no resource named landmarks.tflite")?;
            Some(
                Mesh::load(&bytes, device, Some(host))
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

#[cfg(not(target_arch = "wasm32"))]
fn prepare_wgpu(model: TypedModel) -> TractResult<Box<dyn Runnable>> {
    tract_wgpu::try_wgpu_context()?;
    let runtime = tract_onnx::tract_core::runtime::runtime_for_name("wgpu")?
        .ok_or_else(|| TractError::msg("wgpu runtime is not registered"))?;
    runtime.prepare(model)
}

pub(crate) fn prepare_runnable(
    model: TypedModel,
    device: ModelDevice,
    host: Option<&Host>,
    label: &str,
) -> TractResult<Box<dyn Runnable>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match device {
            ModelDevice::Cpu => Ok(Box::new(model.into_optimized()?.into_runnable()?)),
            ModelDevice::GpuRequired => prepare_wgpu(model),
            ModelDevice::GpuAuto => {
                let fallback = model.clone();
                match prepare_wgpu(model) {
                    Ok(runnable) => Ok(runnable),
                    Err(error) => {
                        if let Some(host) = host {
                            host.log(
                                log_level::WARN,
                                &format!(
                                    "{label}: GPU model preparation failed ({error}); falling back to CPU"
                                ),
                            );
                        }
                        Ok(Box::new(fallback.into_optimized()?.into_runnable()?))
                    }
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (host, label);
        match device {
            ModelDevice::GpuRequired => Err(TractError::msg("wgpu is unavailable on wasm32")),
            ModelDevice::Cpu | ModelDevice::GpuAuto => {
                Ok(Box::new(model.into_optimized()?.into_runnable()?))
            }
        }
    }
}

fn probe_gpu(device: ModelDevice, host: &Host) -> Result<ModelDevice, Error> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        match device {
            ModelDevice::Cpu => Ok(ModelDevice::Cpu),
            ModelDevice::GpuAuto => match tract_wgpu::try_wgpu_context() {
                Ok(_) => Ok(ModelDevice::GpuAuto),
                Err(error) => {
                    host.log(
                        log_level::WARN,
                        &format!("{ID}: GPU initialization failed ({error}); falling back to CPU"),
                    );
                    Ok(ModelDevice::Cpu)
                }
            },
            ModelDevice::GpuRequired => {
                tract_wgpu::try_wgpu_context()
                    .map_err(|error| Error(format!("GPU initialization failed: {error}")))?;
                Ok(ModelDevice::GpuRequired)
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = host;
        match device {
            ModelDevice::GpuRequired => Err(Error::new("wgpu is unavailable on wasm32")),
            ModelDevice::Cpu | ModelDevice::GpuAuto => Ok(ModelDevice::Cpu),
        }
    }
}

fn parse_non_number_params(context: &Context) -> Result<(bool, ModelDevice, Context), Error> {
    let param_device = context.device_param()?;
    let device = match (
        DeviceChoice::resolve(
            param_device,
            context.gpu.as_ref(),
            GpuWorkload::CompactVision,
        )?,
        param_device,
    ) {
        (DeviceChoice::Cpu, _) => ModelDevice::Cpu,
        (DeviceChoice::Gpu, Some("gpu")) => ModelDevice::GpuRequired,
        (DeviceChoice::Gpu, _) => ModelDevice::GpuAuto,
    };
    let mut numbers = context.clone();
    numbers.params.remove(DEVICE);
    let contours = match numbers.params.remove(CONTOURS) {
        None => false,
        Some(serde_json::Value::Bool(on)) => on,
        Some(_) => return Err(Error(format!("params.{CONTOURS} must be true or false"))),
    };
    Ok((contours, device, numbers))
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
        assert_eq!(descriptor["recommended_backend"], "gpu");
        assert_eq!(
            descriptor["params_schema"]["properties"][CONTOURS]["default"],
            false
        );
        assert_eq!(
            descriptor["params_schema"]["properties"][DEVICE]["default"],
            "auto"
        );
        assert_eq!(descriptor["outputs"][0]["channels"][8], "face1.size");
        assert_eq!(
            descriptor["outputs"][1]["channels"][5],
            "face1.roll_degrees"
        );
    }

    #[test]
    fn device_param_rejects_invalid_and_disallowed_gpu_and_keeps_integrated_mobile_on_cpu() {
        use std::collections::HashMap;

        use alpha2_plugin_abi::status;
        use alpha2_plugin_sdk::testing::Instance;
        use alpha2_plugin_sdk::{AdapterClass, GpuBackend, GpuHints, GpuPreference};
        use serde_json::json;

        let make_ctx = |params: serde_json::Value| {
            json!({
                "range": { "start": 0, "end": 12_000 },
                "passes": [{ "start": 0, "direction": "forward" }],
                "from": "source",
                "video": { "size": 640, "format": "rgba8" },
                "frame_rate": null,
                "params": params
            })
            .to_string()
        };

        for params in [
            json!({ "device": "cuda" }),
            json!({ "device": 42 }),
            json!({ "device": "gpu" }),
        ] {
            // SAFETY: this crate's own static function table.
            let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
            assert_eq!(
                plugin.begin(&make_ctx(params.clone())),
                status::FAILED,
                "{params}"
            );
            let failure = plugin.take().failure.expect("failure message");
            assert!(failure.contains("params.device"), "{failure}");
        }

        // SAFETY: this crate's own static function table.
        let mut disallowed = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
        disallowed.set_gpu(Some(GpuHints {
            allowed: false,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }));
        assert_eq!(
            disallowed.begin(&make_ctx(json!({ "device": "gpu" }))),
            status::FAILED
        );
        let failure = disallowed.take().failure.expect("failure message");
        assert!(failure.contains("params.device"), "{failure}");

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("detector.onnx");
        let detector_bytes = std::fs::read(path).expect("detector model");
        for adapter_class in [AdapterClass::Integrated, AdapterClass::Mobile] {
            let mut resources = HashMap::new();
            resources.insert("detector.onnx".to_owned(), detector_bytes.clone());
            // SAFETY: this crate's own static function table.
            let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
            plugin.set_gpu(Some(GpuHints {
                allowed: true,
                preference: GpuPreference::Auto,
                adapter_class,
                backend: GpuBackend::Vulkan,
            }));
            assert_eq!(
                plugin.begin(&make_ctx(json!({ "device": "auto" }))),
                status::OK,
                "{adapter_class:?}: {:?}",
                plugin.take().failure
            );
            assert_eq!(plugin.take().logs, Vec::new());
        }
    }
}
