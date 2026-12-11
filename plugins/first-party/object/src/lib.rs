//! `alpha2.object`: unified neural object detector and single-object tracker plugin.
//!
//! Runs `YOLOX-Nano` (`detector.onnx`) in `detect` mode and `VitTrack` (`tracker.onnx`) in `track`
//! mode through `tract-onnx`, emitting unified slotted `objects`, `presence`, and `appearances`
//! data sets.

mod coco;
mod emit;
mod smooth;
mod track;
mod vit;
mod yolox;

use std::collections::BTreeMap;

use alpha2_plugin_sdk::{
    Context, DeviceChoice, Direction, Emitter, Error, Extractor, Frame, GpuWorkload, Host,
    NumberParam, Range, VideoFormat,
};

use coco::NUM_CLASSES;
use smooth::smooth_boxes;
use track::{Sample, Track};
use vit::{PassState, TrackedBox, VitTracker};
use yolox::{Detection, ModelDevice, YoloxDetector};

const ID: &str = "alpha2.object";
const MIN_REGION_SIDE: f64 = 0.02;
const EDGE_ROUNDING: f64 = 1e-9;

const CONFIDENCE: NumberParam = NumberParam {
    key: "confidence",
    default: 0.45,
    min: 0.05,
    max: 0.95,
};

const SMOOTHING: NumberParam = NumberParam {
    key: "smoothing",
    default: 0.4,
    min: 0.0,
    max: 1.0,
};

const MAX_OBJECTS: NumberParam = NumberParam {
    key: "max_objects",
    default: 8.0,
    min: 1.0,
    max: 8.0,
};

const REGION_FIELDS: [(&str, f64, f64); 4] = [
    ("x", 0.0, 1.0),
    ("y", 0.0, 1.0),
    ("width", MIN_REGION_SIDE, 1.0),
    ("height", MIN_REGION_SIDE, 1.0),
];

const KNOWN_PARAMS: [&str; 7] = [
    "mode",
    "confidence",
    "smoothing",
    "region",
    "max_objects",
    "classes",
    "device",
];

enum Backend {
    Detect {
        detector: YoloxDetector,
        max_objects: usize,
        allowed_classes: Option<[bool; NUM_CLASSES]>,
        detections: BTreeMap<i64, Vec<Detection>>,
    },
    Track {
        tracker: VitTracker,
        region: [f32; 4],
        pass_state: Option<PassState>,
        samples: BTreeMap<i64, Option<TrackedBox>>,
    },
}

/// The object detection and tracking extractor.
pub struct Object {
    backend: Backend,
    confidence: f32,
    smoothing: f32,
    range: Range,
    frame_size: Option<(u32, u32)>,
}

fn bounded(value: Option<&serde_json::Value>, key: &str, min: f64, max: f64) -> Result<f64, Error> {
    value
        .and_then(serde_json::Value::as_f64)
        .filter(|number| (min..=max).contains(number))
        .ok_or_else(|| Error(format!("params.{key} must be a number from {min} to {max}")))
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "normalized region bounds 0..=1 fit cleanly in f32"
)]
fn parse_region(value: Option<&serde_json::Value>) -> Result<[f32; 4], Error> {
    let shape = "params.region must be an object with x, y, width and height";
    let fields = value
        .ok_or_else(|| Error(format!("{shape}; it is required in track mode")))?
        .as_object()
        .ok_or_else(|| Error(shape.to_owned()))?;
    if let Some(key) = fields
        .keys()
        .find(|key| REGION_FIELDS.iter().all(|(name, ..)| name != key))
    {
        return Err(Error(format!(
            "params.region.{key} is not a field: {shape}"
        )));
    }
    let mut values = [0.0; 4];
    for (slot, (key, min, max)) in values.iter_mut().zip(REGION_FIELDS) {
        *slot = bounded(fields.get(key), &format!("region.{key}"), min, max)?;
    }
    let [x, y, width, height] = values;
    if x + width > 1.0 + EDGE_ROUNDING || y + height > 1.0 + EDGE_ROUNDING {
        return Err(Error(
            "params.region must lie inside the frame: x + width and y + height at most 1"
                .to_owned(),
        ));
    }
    Ok([x as f32, y as f32, width as f32, height as f32])
}

fn parse_classes(value: Option<&serde_json::Value>) -> Result<Option<[bool; NUM_CLASSES]>, Error> {
    let Some(value) = value else {
        return Ok(None);
    };
    let items = value
        .as_array()
        .ok_or_else(|| Error("params.classes must be an array of COCO class names".to_owned()))?;
    if items.is_empty() {
        return Ok(None);
    }
    let mut mask = [false; NUM_CLASSES];
    for item in items {
        let name = item.as_str().ok_or_else(|| {
            Error("params.classes entries must be COCO class name strings".to_owned())
        })?;
        let id = coco::class_id(name).ok_or_else(|| {
            Error(format!(
                "params.classes contains unknown COCO class {name:?}"
            ))
        })?;
        mask[id] = true;
    }
    Ok(Some(mask))
}

fn smooth_tracked_spans(
    times: &[i64],
    tracked: &mut [Option<TrackedBox>],
    smoothing: f32,
    aspect: f32,
) {
    if smoothing <= 0.0 {
        return;
    }
    let mut index = 0usize;
    while index < tracked.len() {
        if tracked[index].is_none() {
            index += 1;
            continue;
        }
        let start = index;
        while index < tracked.len() && tracked[index].is_some() {
            index += 1;
        }
        let end = index;
        if end - start < 3 {
            continue;
        }
        let mut span: Vec<(i64, [f32; 4])> = (start..end)
            .map(|at| {
                let b = tracked[at].expect("checked present");
                (times[at], [b.center[0], b.center[1], b.size[0], b.size[1]])
            })
            .collect();
        smooth_boxes(&mut span, smoothing, aspect);
        for (offset, (_, vals)) in span.into_iter().enumerate() {
            if let Some(entry) = &mut tracked[start + offset] {
                entry.center = [vals[0], vals[1]];
                entry.size = [vals[2], vals[3]];
            }
        }
    }
}

fn begin_track(
    context: &Context,
    host: &Host,
    param_device: Option<&str>,
) -> Result<Backend, Error> {
    if context.params.contains_key("max_objects") {
        return Err(Error(
            "params.max_objects is only valid when params.mode is \"detect\"".to_owned(),
        ));
    }
    if context.params.contains_key("classes") {
        return Err(Error(
            "params.classes is only valid when params.mode is \"detect\"".to_owned(),
        ));
    }
    match param_device {
        None | Some("auto" | "cpu") => {}
        Some("gpu") => {
            return Err(Error(
                "params.device \"gpu\" is not supported: alpha2.object track mode runs on cpu only"
                    .to_owned(),
            ));
        }
        Some(other) => {
            return Err(Error(format!(
                "params.device must be auto, cpu, or gpu, not {other:?}"
            )));
        }
    }
    let region = parse_region(context.params.get("region"))?;
    let bytes = host
        .resource("tracker.onnx")
        .ok_or("no resource named tracker.onnx")?;
    let tracker = VitTracker::load(&bytes)
        .map_err(|error| Error(format!("tracker.onnx does not load: {error}")))?;
    Ok(Backend::Track {
        tracker,
        region,
        pass_state: None,
        samples: BTreeMap::new(),
    })
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "max_objects is checked against integer bounds 1..=8"
)]
fn begin_detect(
    context: &Context,
    host: &Host,
    param_device: Option<&str>,
) -> Result<Backend, Error> {
    if context.params.contains_key("region") {
        return Err(Error(
            "params.region is only valid when params.mode is \"track\"".to_owned(),
        ));
    }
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
    let max_objects = MAX_OBJECTS.value(context.params.get(MAX_OBJECTS.key))?;
    if max_objects.fract() != 0.0 {
        return Err(Error(
            "params.max_objects must be a whole number from 1 to 8".to_owned(),
        ));
    }
    let allowed_classes = parse_classes(context.params.get("classes"))?;
    let bytes = host
        .resource("detector.onnx")
        .ok_or("no resource named detector.onnx")?;
    let detector = YoloxDetector::load(&bytes, device, Some(host))
        .map_err(|error| Error(format!("detector.onnx does not load: {error}")))?;
    Ok(Backend::Detect {
        detector,
        max_objects: max_objects as usize,
        allowed_classes,
        detections: BTreeMap::new(),
    })
}

impl Extractor for Object {
    const DESCRIPTOR: &'static str = include_str!("../descriptor.json");

    #[expect(
        clippy::cast_possible_truncation,
        reason = "parameters are checked against finite schema bounds"
    )]
    fn begin(context: &Context, host: &Host) -> Result<Self, Error> {
        if let Some(key) = context
            .params
            .keys()
            .find(|key| !KNOWN_PARAMS.contains(&key.as_str()))
        {
            return Err(Error(format!("params.{key} is not a param of {ID}")));
        }
        let mode = match context.params.get("mode") {
            None => "detect",
            Some(value) => value
                .as_str()
                .ok_or_else(|| Error("params.mode must be \"detect\" or \"track\"".to_owned()))?,
        };
        let confidence = CONFIDENCE.value(context.params.get(CONFIDENCE.key))? as f32;
        let smoothing = SMOOTHING.value(context.params.get(SMOOTHING.key))? as f32;
        let param_device = context.device_param()?;

        let backend = match mode {
            "track" => begin_track(context, host, param_device)?,
            "detect" => begin_detect(context, host, param_device)?,
            other => {
                return Err(Error(format!(
                    "params.mode {other:?} is invalid; expected \"detect\" or \"track\""
                )));
            }
        };

        Ok(Self {
            backend,
            confidence,
            smoothing,
            range: context.range,
            frame_size: None,
        })
    }

    fn pass(&mut self, _pass: u32, _direction: Direction) -> Result<(), Error> {
        if let Backend::Track { pass_state, .. } = &mut self.backend {
            *pass_state = None;
        }
        Ok(())
    }

    fn video(&mut self, frame: &Frame<'_>, _out: &mut Emitter) -> Result<(), Error> {
        if frame.format != VideoFormat::Rgba8 {
            return Err("frames must be rgba8".into());
        }
        let width = usize::try_from(frame.width).map_err(|_| "the frame is too wide")?;
        let height = usize::try_from(frame.height).map_err(|_| "the frame is too tall")?;
        if width == 0 || height == 0 || frame.data.len() != width * height * 4 {
            return Err("the frame's bytes are not width * height * 4".into());
        }
        self.frame_size.get_or_insert((frame.width, frame.height));

        match &mut self.backend {
            Backend::Detect {
                detector,
                allowed_classes,
                detections,
                ..
            } => {
                if detections.contains_key(&frame.time) {
                    return Ok(());
                }
                let found = detector
                    .detect(
                        frame.data,
                        width,
                        height,
                        self.confidence,
                        allowed_classes.as_ref(),
                    )
                    .map_err(|error| Error(format!("the detector failed: {error}")))?;
                detections.insert(frame.time, found);
            }
            Backend::Track {
                tracker,
                region,
                pass_state,
                samples,
            } => {
                let sample = match pass_state.as_mut() {
                    None => {
                        let (state, initial) = VitTracker::init_pass(
                            frame.data, width, height, *region,
                        )
                        .map_err(|error| Error(format!("the tracker failed to init: {error}")))?;
                        *pass_state = Some(state);
                        Some(initial)
                    }
                    Some(state) if (state.width, state.height) != (width, height) => None,
                    Some(state) => tracker
                        .update(state, frame.data, width, height, self.confidence)
                        .map_err(|error| Error(format!("the tracker failed: {error}")))?,
                };
                samples.entry(frame.time).or_insert(sample);
            }
        }
        Ok(())
    }

    fn end(&mut self, out: &mut Emitter) -> Result<(), Error> {
        let Some((width, height)) = self.frame_size else {
            return Ok(());
        };
        #[expect(clippy::cast_precision_loss, reason = "frame sides of at most 960")]
        let aspect = width as f32 / height as f32;
        match &mut self.backend {
            Backend::Detect {
                max_objects,
                detections,
                ..
            } => {
                let samples: Vec<Sample> = std::mem::take(detections)
                    .into_iter()
                    .map(|(time, detections)| Sample { time, detections })
                    .collect();
                if samples.is_empty() {
                    return Ok(());
                }
                let tracks = track::link(&samples, aspect);
                let slots = track::slots(&tracks, *max_objects);
                let smoothed: Vec<Track> = tracks
                    .iter()
                    .map(|track| track::smooth(track, &samples, self.smoothing, aspect))
                    .collect();
                emit::emit_detect(out, &samples, &smoothed, &slots, self.range);
            }
            Backend::Track { samples, .. } => {
                let merged = std::mem::take(samples);
                if merged.is_empty() {
                    return Ok(());
                }
                let mut times = Vec::with_capacity(merged.len());
                let mut tracked = Vec::with_capacity(merged.len());
                for (time, entry) in merged {
                    times.push(time);
                    tracked.push(entry);
                }
                smooth_tracked_spans(&times, &mut tracked, self.smoothing, aspect);
                emit::emit_track(out, &times, &tracked, self.range);
            }
        }
        Ok(())
    }
}

alpha2_plugin_sdk::export_extractor!(Object);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_declares_defaults_bounds_and_channels_the_plugin_uses() {
        let descriptor: serde_json::Value =
            serde_json::from_str(<Object as Extractor>::DESCRIPTOR).expect("descriptor");
        assert_eq!(descriptor["recommended_backend"], "gpu");
        let props = &descriptor["params_schema"]["properties"];
        assert_eq!(props["mode"]["default"], "detect");
        assert_eq!(props["device"]["default"], "auto");
        for param in [CONFIDENCE, SMOOTHING, MAX_OBJECTS] {
            let schema = &props[param.key];
            assert_eq!(schema["default"].as_f64(), Some(param.default), "{param:?}");
            assert_eq!(schema["minimum"].as_f64(), Some(param.min), "{param:?}");
            assert_eq!(schema["maximum"].as_f64(), Some(param.max), "{param:?}");
        }
        let region = &props["region"];
        assert_eq!(region["x-alpha2-display"], "box");
        for (name, min, max) in REGION_FIELDS {
            assert_eq!(region["properties"][name]["minimum"].as_f64(), Some(min));
            assert_eq!(region["properties"][name]["maximum"].as_f64(), Some(max));
        }
        let objects = &descriptor["outputs"][0];
        let presence = &descriptor["outputs"][1];
        let appearances = &descriptor["outputs"][2];
        assert_eq!(
            objects["channels"].as_array().map(Vec::len),
            Some(track::SLOTS * emit::POINTS_PER_SLOT)
        );
        assert_eq!(
            presence["channels"].as_array().map(Vec::len),
            Some(track::SLOTS * emit::SCALARS_PER_SLOT)
        );
        assert_eq!(objects["channels"][0], "obj0.center");
        assert_eq!(objects["channels"][15], "obj7.size");
        assert_eq!(presence["channels"][2], "obj0.class_id");
        assert_eq!(presence["channels"][23], "obj7.class_id");
        assert_eq!(appearances["name"], "appearances");
        assert_eq!(appearances["kind"], "intervals");
    }

    #[test]
    fn device_param_validates_both_modes_and_keeps_integrated_mobile_on_cpu() {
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
        let valid_region = json!({ "x": 0.2, "y": 0.2, "width": 0.3, "height": 0.3 });

        for params in [
            json!({ "mode": "detect", "device": "cuda" }),
            json!({ "mode": "detect", "device": 1 }),
            json!({ "mode": "detect", "device": "gpu" }),
            json!({ "mode": "track", "region": valid_region, "device": "cuda" }),
            json!({ "mode": "track", "region": valid_region, "device": 1 }),
            json!({ "mode": "track", "region": valid_region, "device": "gpu" }),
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
            disallowed.begin(&make_ctx(json!({ "mode": "detect", "device": "gpu" }))),
            status::FAILED
        );
        let failure = disallowed.take().failure.expect("failure message");
        assert!(failure.contains("params.device"), "{failure}");

        // SAFETY: this crate's own static function table.
        let mut track_gpu = unsafe { Instance::new(alpha2_plugin_v1(), HashMap::new()) };
        track_gpu.set_gpu(Some(GpuHints {
            allowed: true,
            preference: GpuPreference::Gpu,
            adapter_class: AdapterClass::Discrete,
            backend: GpuBackend::Vulkan,
        }));
        assert_eq!(
            track_gpu.begin(&make_ctx(json!({
                "mode": "track",
                "region": valid_region,
                "device": "gpu"
            }))),
            status::FAILED
        );
        let failure = track_gpu.take().failure.expect("failure message");
        assert!(failure.contains("track mode runs on cpu only"), "{failure}");

        let detector_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("detector.onnx");
        let detector_bytes = std::fs::read(detector_path).expect("detector model");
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
                plugin.begin(&make_ctx(json!({ "mode": "detect", "device": "auto" }))),
                status::OK,
                "{adapter_class:?}: {:?}",
                plugin.take().failure
            );
            assert_eq!(plugin.take().logs, Vec::new());
        }
    }
}
