//! `alpha2.matte`: extensible foreground matte processor plugin.
//!
//! Runs foreground segmentation backends (starting with `subject: "person"` backed by `MediaPipe`
//! Selfie Segmenter `TFLite` models) and emits full-range `luma8` frames on `"matte"`.
//! Params: `subject` (`"person"`), `quality` (`"auto"` | `"fast"` | `"balanced"`),
//! `temporal_smoothing` (0.3), `threshold` (0.5), `softness` (0.5),
//! `device` (`"auto"` | `"cpu"` | `"gpu"`).

mod backend;
mod post;
mod selfie;

use alpha2_plugin_sdk::{
    Context, Direction, Emitter, Error, ExecutionMode, Frame, GpuWorkload, Host, NumberParam,
    Processor, VideoFormat, log_level, probe_gpu,
};

pub use backend::MatteBackend;

use post::PostProcessor;
use selfie::{
    PERSON_LANDSCAPE_RESOURCE, PERSON_SQUARE_RESOURCE, SelfieBackend, Variant, select_variant,
};

const ID: &str = "alpha2.matte";
const SUBJECT_KEY: &str = "subject";
const QUALITY_KEY: &str = "quality";
const DEVICE_KEY: &str = "device";
const OUTPUT_MATTE: &str = "matte";

const NUMBER_PARAMS: [NumberParam; 3] = [
    NumberParam {
        key: "temporal_smoothing",
        default: 0.3,
        min: 0.0,
        max: 0.9,
    },
    NumberParam {
        key: "threshold",
        default: 0.5,
        min: 0.1,
        max: 0.9,
    },
    NumberParam {
        key: "softness",
        default: 0.5,
        min: 0.0,
        max: 1.0,
    },
];

/// Foreground subject category selected by `params.subject`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    /// Human foreground subject.
    Person,
}

/// Model detail and speed preset selected by `params.quality`; the matte has the frame's size
/// whatever the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// Picks landscape for widescreen frames and square otherwise.
    Auto,
    /// Forces the faster `256x144` landscape model.
    Fast,
    /// Forces the `256x256` square model.
    Balanced,
}

enum BackendState {
    Ready(Box<dyn MatteBackend>),
    PendingAuto {
        square: Vec<u8>,
        landscape: Vec<u8>,
        device: ExecutionMode,
    },
}

/// The foreground matte processor.
pub struct Matte {
    backend: BackendState,
    post: PostProcessor,
    probs: Vec<f32>,
    scaled: Vec<f32>,
    luma: Vec<u8>,
}

const fn even_side(side: u32) -> u32 {
    if side < 2 { 2 } else { side & !1 }
}

impl Processor for Matte {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        let (subject, quality, device, numbers) = parse_enum_params(context)?;
        let [temporal_smoothing, threshold, softness] =
            numbers.number_params(ID, &NUMBER_PARAMS)?;

        let backend = match (subject, quality) {
            (Subject::Person, Quality::Fast) => {
                let bytes = read_resource(host, PERSON_LANDSCAPE_RESOURCE)?;
                let mut loaded = SelfieBackend::load(&bytes, device)?;
                if let Some(warning) = loaded.take_warning() {
                    host.log(log_level::WARN, &warning);
                }
                BackendState::Ready(Box::new(loaded))
            }
            (Subject::Person, Quality::Balanced) => {
                let bytes = read_resource(host, PERSON_SQUARE_RESOURCE)?;
                let mut loaded = SelfieBackend::load(&bytes, device)?;
                if let Some(warning) = loaded.take_warning() {
                    host.log(log_level::WARN, &warning);
                }
                BackendState::Ready(Box::new(loaded))
            }
            (Subject::Person, Quality::Auto) => {
                let square = read_resource(host, PERSON_SQUARE_RESOURCE)?;
                let landscape = read_resource(host, PERSON_LANDSCAPE_RESOURCE)?;
                let device = probe_gpu_for_auto(device, host)?;
                BackendState::PendingAuto {
                    square,
                    landscape,
                    device,
                }
            }
        };

        #[expect(
            clippy::cast_possible_truncation,
            reason = "validated numeric parameters within 0.0..=1.0"
        )]
        Ok(Self {
            backend,
            post: PostProcessor::new(temporal_smoothing as f32, threshold as f32, softness as f32),
            probs: Vec::new(),
            scaled: Vec::new(),
            luma: Vec::new(),
        })
    }

    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        self.post.reset();
        Ok(())
    }

    fn video(&mut self, frame: &Frame<'_>, out: &mut Emitter) -> Result<(), Error> {
        if frame.format != VideoFormat::Rgba8 {
            return Err("frames must be rgba8".into());
        }
        if frame.width == 0 || frame.height == 0 {
            return Err("frame dimensions must be nonzero".into());
        }

        let backend = self.backend.resolve(frame.width, frame.height)?;
        if let Some(warning) = backend.take_warning() {
            out.log(log_level::WARN, &warning);
        }
        let (model_w, model_h) = backend.output_size();
        let model_pixels = (model_w as usize) * (model_h as usize);
        if self.probs.len() != model_pixels {
            self.probs.resize(model_pixels, 0.0);
        }
        let (out_w, out_h) = (even_side(frame.width), even_side(frame.height));
        let out_pixels = (out_w as usize) * (out_h as usize);
        if self.luma.len() != out_pixels {
            self.scaled.resize(out_pixels, 0.0);
            self.luma.resize(out_pixels, 0);
        }

        let inferred = backend.infer(
            frame.data,
            frame.width as usize,
            frame.height as usize,
            &mut self.probs,
        );
        if let Some(warning) = backend.take_warning() {
            out.log(log_level::WARN, &warning);
        }
        inferred?;
        let smoothed = self.post.smooth(&self.probs);
        post::resample(
            smoothed,
            model_w as usize,
            model_h as usize,
            &mut self.scaled,
            out_w as usize,
            out_h as usize,
        );
        self.post.tone_map(&self.scaled, &mut self.luma);
        out.mask_frame(OUTPUT_MATTE, frame.time, out_w, out_h, &self.luma);
        Ok(())
    }
}

impl BackendState {
    fn resolve(&mut self, width: u32, height: u32) -> Result<&mut dyn MatteBackend, Error> {
        if let Self::PendingAuto {
            square,
            landscape,
            device,
        } = self
        {
            let chosen = match select_variant(Quality::Auto, width, height) {
                Variant::Square => std::mem::take(square),
                Variant::Landscape => std::mem::take(landscape),
            };
            let loaded = SelfieBackend::load(&chosen, *device)?;
            *self = Self::Ready(Box::new(loaded));
        }
        match self {
            Self::Ready(backend) => Ok(backend.as_mut()),
            Self::PendingAuto { .. } => unreachable!(),
        }
    }
}

fn probe_gpu_for_auto(device: ExecutionMode, host: &Host) -> Result<ExecutionMode, Error> {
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

fn read_resource(host: &Host, name: &str) -> Result<Vec<u8>, Error> {
    host.resource(name)
        .ok_or_else(|| Error(format!("no resource named {name}")))
}

fn parse_enum_params(
    context: &Context,
) -> Result<(Subject, Quality, ExecutionMode, Context), Error> {
    let param_device = context.device_param()?;
    let device = ExecutionMode::resolve(
        param_device,
        context.gpu.as_ref(),
        GpuWorkload::CompactVision,
    )?;
    let mut numbers = context.clone();
    numbers.params.remove(DEVICE_KEY);
    let subject = match numbers.params.remove(SUBJECT_KEY) {
        None => Subject::Person,
        Some(serde_json::Value::String(value)) if value == "person" => Subject::Person,
        Some(_) => return Err(Error(format!("params.{SUBJECT_KEY} must be \"person\""))),
    };
    let quality = match numbers.params.remove(QUALITY_KEY) {
        None => Quality::Auto,
        Some(serde_json::Value::String(value)) => match value.as_str() {
            "auto" => Quality::Auto,
            "fast" => Quality::Fast,
            "balanced" => Quality::Balanced,
            _ => {
                return Err(Error(format!(
                    "params.{QUALITY_KEY} must be \"auto\", \"fast\", or \"balanced\""
                )));
            }
        },
        Some(_) => {
            return Err(Error(format!(
                "params.{QUALITY_KEY} must be \"auto\", \"fast\", or \"balanced\""
            )));
        }
    };
    Ok((subject, quality, device, numbers))
}

alpha2_plugin_sdk::export_processor!(Matte);

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use alpha2_plugin_abi::status;
    use alpha2_plugin_sdk::testing::Instance;
    use serde_json::json;

    use super::*;

    fn context(params: &serde_json::Value) -> String {
        json!({
            "range": { "start": 0, "end": 12_000 },
            "passes": [{ "start": 0, "direction": "forward" }],
            "from": "source",
            "video": { "size": 512, "format": "rgba8" },
            "frame_rate": null,
            "params": params
        })
        .to_string()
    }

    #[test]
    fn descriptor_declares_the_defaults_bounds_and_output_the_plugin_uses() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Matte as Processor>::DESCRIPTOR).expect("descriptor");
        assert_eq!(descriptor["id"], ID);
        assert_eq!(descriptor["version"], 1);
        assert_eq!(descriptor["recommended_backend"], "gpu");
        assert_eq!(
            descriptor["params_schema"]["properties"][SUBJECT_KEY]["default"],
            "person"
        );
        assert_eq!(
            descriptor["params_schema"]["properties"][QUALITY_KEY]["default"],
            "auto"
        );
        assert_eq!(
            descriptor["params_schema"]["properties"][DEVICE_KEY]["default"],
            "auto"
        );
        for param in NUMBER_PARAMS {
            let schema = &descriptor["params_schema"]["properties"][param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
        assert_eq!(descriptor["outputs"][0]["name"], OUTPUT_MATTE);
        assert_eq!(descriptor["outputs"][0]["kind"], "video_matte");
        assert_eq!(descriptor["outputs"][0]["format"], "luma8");
    }

    #[test]
    fn unknown_subject_and_invalid_params_fail_begin_naming_the_param() {
        for (params, expected) in [
            (json!({ "subject": "salient" }), "params.subject"),
            (json!({ "subject": 1 }), "params.subject"),
            (json!({ "quality": "ultra" }), "params.quality"),
            (json!({ "device": "cuda" }), "params.device"),
            (json!({ "device": 1 }), "params.device"),
            (json!({ "device": "gpu" }), "params.device"),
            (
                json!({ "temporal_smoothing": 0.95 }),
                "params.temporal_smoothing",
            ),
            (json!({ "threshold": 0.05 }), "params.threshold"),
            (json!({ "softness": 1.5 }), "params.softness"),
            (json!({ "extra": true }), "params.extra"),
        ] {
            // SAFETY: this crate's own static function table.
            let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
            assert_eq!(plugin.begin(&context(&params)), status::FAILED, "{params}");
            let failure = plugin.take().failure.expect("failure message");
            assert!(failure.contains(expected), "{failure}");
        }
    }

    #[test]
    fn device_gpu_rejected_when_disallowed_and_auto_stays_cpu_on_integrated_and_mobile() {
        use alpha2_plugin_sdk::{AdapterClass, GpuBackend, GpuHints, GpuPreference};

        // SAFETY: this crate's own static function table.
        let mut disallowed = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
        disallowed.set_gpu(Some(GpuHints {
            allowed: false,
            preference: GpuPreference::Auto,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }));
        assert_eq!(
            disallowed.begin(&context(&json!({ "device": "gpu" }))),
            status::FAILED
        );
        let failure = disallowed.take().failure.expect("failure message");
        assert!(failure.contains("params.device"), "{failure}");

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join(PERSON_LANDSCAPE_RESOURCE);
        let model_bytes = std::fs::read(path).expect("landscape model");
        for adapter_class in [AdapterClass::Integrated, AdapterClass::Mobile] {
            let mut resources = HashMap::new();
            resources.insert(PERSON_LANDSCAPE_RESOURCE.to_owned(), model_bytes.clone());
            // SAFETY: this crate's own static function table.
            let mut plugin = unsafe { Instance::new(alpha2_plugin_v1(), resources) };
            plugin.set_gpu(Some(GpuHints {
                allowed: true,
                preference: GpuPreference::Auto,
                adapter_class,
                backend: GpuBackend::Vulkan,
            }));
            assert_eq!(
                plugin.begin(&context(&json!({ "quality": "fast", "device": "auto" }))),
                status::OK,
                "{adapter_class:?}: {:?}",
                plugin.take().failure
            );
            assert_eq!(plugin.take().logs, Vec::new());
        }
    }
}
