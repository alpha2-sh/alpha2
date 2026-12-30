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

use alpha2_plugin_sdk::{
    Context, Emitter, Error, ExecutionMode, Extractor, FallbackRunner, Frame, GpuWorkload, Host,
    NumberParam, VideoFormat, probe_gpu,
};
#[cfg(not(target_arch = "wasm32"))]
use tract_linalg::multithread::{Executor, set_default_executor};
use tract_onnx::prelude::{IntoRunnable, TractError, TractResult, TypedModel};
use tract_onnx::tract_core::runtime::Runnable;

use detect::{Detection, Detector};
use emit::EmittedTrack;
use mesh::{Mesh, Outline};
use track::{MAX_DETECTIONS_PER_FRAME, Sample};

const ID: &str = "alpha2.faces";
const CONTOURS: &str = "contours";
const DEVICE: &str = "device";
#[cfg(not(target_arch = "wasm32"))]
const MAX_THREADS: usize = 4;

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
    outlines: BTreeMap<i64, Vec<Option<Outline>>>,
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
        let device = probe_gpu_for_faces(device, host)?;
        let bytes = host
            .resource("detector.onnx")
            .ok_or("no resource named detector.onnx")?;
        let mut detector = Detector::load(&bytes, device)
            .map_err(|error| Error(format!("detector.onnx does not load: {error}")))?;
        detector.log_warning(host);
        let mesh = if contours {
            let bytes = host
                .resource("landmarks.tflite")
                .ok_or("no resource named landmarks.tflite")?;
            let mut loaded = Mesh::load(&bytes, device)
                .map_err(|error| Error(format!("landmarks.tflite does not load: {error}")))?;
            loaded.log_warning(host);
            Some(loaded)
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
            outlines: BTreeMap::new(),
            frame_size: None,
        })
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        if frame.format != VideoFormat::Rgba8 {
            return Err("frames must be rgba8".into());
        }
        if self.detections.contains_key(&frame.time) {
            return Ok(());
        }
        let detected = self.detector.detect(
            frame.data,
            frame.width as usize,
            frame.height as usize,
            self.min_score,
        );
        self.detector.emit_warning(out);
        let mut faces = detected.map_err(|error| Error(format!("the detector failed: {error}")))?;
        faces.truncate(MAX_DETECTIONS_PER_FRAME);
        if let Some(mesh) = &mut self.mesh {
            let mut frame_outlines = Vec::with_capacity(faces.len());
            for face in &faces {
                let outlined = mesh.outline(
                    frame.data,
                    frame.width as usize,
                    frame.height as usize,
                    face,
                );
                mesh.emit_warning(out);
                let outline = outlined
                    .map_err(|error| Error(format!("the landmark model failed: {error}")))?;
                frame_outlines.push(outline);
            }
            self.outlines.insert(frame.time, frame_outlines);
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
        let has_outlines = self.mesh.is_some();
        let raw_detections = std::mem::take(&mut self.detections);
        let mut raw_outlines = std::mem::take(&mut self.outlines);
        let mut samples = Vec::with_capacity(raw_detections.len());
        let mut outlines_by_sample = has_outlines.then(|| Vec::with_capacity(raw_detections.len()));
        for (time, faces) in raw_detections {
            if let Some(list) = outlines_by_sample.as_mut() {
                list.push(raw_outlines.remove(&time).unwrap_or_default());
            }
            samples.push(Sample { time, faces });
        }
        let tracks = track::link(&samples, aspect);
        let slots = track::slots(&tracks, self.most);
        let mut emitted = Vec::new();
        for (track, slot) in tracks.iter().zip(&slots) {
            let Some(slot) = *slot else {
                continue;
            };
            let (smoothed, track_outlines) = track::smooth(
                track,
                &samples,
                outlines_by_sample.as_deref(),
                self.smoothing,
                aspect,
            );
            let (points, outlines) = track::filled(&smoothed, track_outlines.as_deref(), &samples);
            emitted.push(EmittedTrack {
                slot,
                points,
                outlines,
            });
        }
        emit::emit(out, &samples, &emitted, (width, height), has_outlines);
        Ok(())
    }
}

#[cfg(all(feature = "gpu", not(target_arch = "wasm32")))]
fn prepare_wgpu(model: TypedModel) -> TractResult<Box<dyn Runnable>> {
    tract_wgpu::try_wgpu_context()?;
    let runtime = tract_onnx::tract_core::runtime::runtime_for_name("wgpu")?
        .ok_or_else(|| TractError::msg("wgpu runtime is not registered"))?;
    runtime.prepare(model)
}

#[cfg(not(target_arch = "wasm32"))]
fn use_several_threads() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        if threads > 1 {
            set_default_executor(Executor::multithread_with_name(
                threads.min(MAX_THREADS),
                "alpha2-faces",
            ));
        }
    });
}

pub(crate) fn prepare_runnable(
    model: TypedModel,
    device: ExecutionMode,
    label: &str,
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
        #[cfg(not(target_arch = "wasm32"))]
        use_several_threads();
        Ok(Box::new(model.into_optimized()?.into_runnable()?))
    };
    FallbackRunner::prepare(device, label, prepare_gpu, fallback_cpu)
}

fn probe_gpu_for_faces(device: ExecutionMode, host: &Host) -> Result<ExecutionMode, Error> {
    #[cfg(all(feature = "gpu", not(target_arch = "wasm32")))]
    {
        probe_gpu(device, ID, host, tract_wgpu::try_wgpu_context)
    }
    #[cfg(not(all(feature = "gpu", not(target_arch = "wasm32"))))]
    {
        probe_gpu(device, ID, host, || -> Result<(), &'static str> {
            Err("wgpu support is not enabled in this build")
        })
    }
}

fn parse_non_number_params(context: &Context) -> Result<(bool, ExecutionMode, Context), Error> {
    let param_device = context.device_param()?;
    let device = ExecutionMode::resolve(
        param_device,
        context.gpu.as_ref(),
        GpuWorkload::CompactVision,
    )?;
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
    use tract_linalg::multithread::multithread_tract_scope;
    use tract_onnx::prelude::*;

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

    fn outputs_on(threads: usize, model: TypedModel) -> Vec<Vec<u8>> {
        let shape = model
            .input_fact(0)
            .and_then(|fact| {
                fact.shape
                    .as_concrete()
                    .map(<[usize]>::to_vec)
                    .ok_or_else(|| TractError::msg("no fixed shape"))
            })
            .expect("input");
        let values: Vec<f32> = (0_u16..=255)
            .cycle()
            .map(|value| f32::from(value * 37 % 256) / 255.0)
            .take(shape.iter().product())
            .collect();
        let input = Tensor::from_shape(&shape, &values)
            .expect("tensor")
            .into_tvalue();
        let mut runner =
            prepare_runnable(model, ExecutionMode::Cpu, "threads").expect("a CPU model");
        multithread_tract_scope(Executor::multithread(threads), || {
            runner.run(|model| model.run(tvec!(input.clone())))
        })
        .expect("outputs")
        .iter()
        .map(|output| {
            output
                .try_as_plain_ram()
                .expect("plain")
                .as_bytes()
                .to_vec()
        })
        .collect()
    }

    #[test]
    fn the_models_give_the_same_bytes_on_one_and_four_threads() {
        let detector = tract_onnx::onnx()
            .model_for_read(&mut &include_bytes!("../resources/detector.onnx")[..])
            .and_then(|model| {
                model.with_input_fact(0, f32::fact([1, 3, detect::SIDE, detect::SIDE]).into())
            })
            .and_then(InferenceModelExt::into_typed)
            .and_then(TypedModel::into_decluttered)
            .expect("detector");
        let landmarks = tract_tflite::tflite()
            .model_for_read(&mut &include_bytes!("../resources/landmarks.tflite")[..])
            .and_then(TypedModel::into_decluttered)
            .expect("landmarks");
        for model in [detector, landmarks] {
            assert_eq!(outputs_on(1, model.clone()), outputs_on(4, model));
        }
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

    #[test]
    fn without_contours_held_frame_state_excludes_outlines() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("detector.onnx");
        let detector = Detector::load(
            &std::fs::read(path).expect("detector model"),
            ExecutionMode::Cpu,
        )
        .expect("detector loads");
        let mut faces = Faces {
            detector,
            min_score: 0.7,
            most: 8,
            smoothing: 0.5,
            mesh: None,
            detections: BTreeMap::new(),
            outlines: BTreeMap::new(),
            frame_size: None,
        };
        let mut emitter = Emitter::default();
        let blank = vec![0_u8; 64 * 64 * 4];
        for index in 0..4_i64 {
            let frame = Frame {
                time: index * 4_000,
                width: 64,
                height: 64,
                format: VideoFormat::Rgba8,
                data: &blank,
            };
            faces.video(&frame, &mut emitter).expect("video succeeds");
        }
        assert!(faces.outlines.is_empty());
        let held_per_frame = size_of::<(i64, Vec<Detection>)>()
            + faces
                .detections
                .values()
                .map(|list| list.len() * size_of::<Detection>())
                .sum::<usize>()
                / faces.detections.len();
        assert!(
            held_per_frame < size_of::<Outline>(),
            "held_per_frame={held_per_frame}, outline={}",
            size_of::<Outline>()
        );
    }
}
