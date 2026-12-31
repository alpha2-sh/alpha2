//! The binding's failures, each with a code chosen where it is refused, and `fatal` only when
//! the binding can render no more.
//!
//! Codes are never parsed from messages, which carry caller-chosen source IDs and browser text.
//! Engine errors take the code their type names ([`alpha2_engine::ErrorCode::of`]), matching
//! the native host.

use alpha2_engine::ErrorCode;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Code {
    /// A code the native host answers too.
    Engine(ErrorCode),
    /// A call the binding's state does not allow: no project, export, or canvas.
    InvalidState,
    /// A store's bound refuses an upload; what it held stays.
    ResourceLimit,
    /// The browser offers no GPU device.
    GpuInitFailed,
    /// An export would show a source the browser gave only as frames the engine cannot convert.
    PlanarDecodeUnavailable,
    PluginAbiUnsupported,
    PluginLoadFailed,
    PluginUnsupportedFeature,
    PluginLimit,
    /// An extractor emitted a value the session refuses.
    #[cfg(target_arch = "wasm32")]
    InvalidEmit,
    #[cfg(target_arch = "wasm32")]
    ExtractorFailed,
}

impl Code {
    pub(crate) const INVALID_INPUT: Self = Self::Engine(ErrorCode::InvalidInput);
    pub(crate) const MISSING_INPUT: Self = Self::Engine(ErrorCode::MissingInput);
    pub(crate) const EFFECT_ERROR: Self = Self::Engine(ErrorCode::EffectError);
    pub(crate) const GPU_DEVICE_LOST: Self = Self::Engine(ErrorCode::GpuDeviceLost);
    pub(crate) const GPU_DEVICE_HUNG: Self = Self::Engine(ErrorCode::GpuDeviceHung);
    pub(crate) const GPU_TIMEOUT: Self = Self::Engine(ErrorCode::GpuTimeout);
    /// A failure of the binding's own steps, not of the caller's input.
    pub(crate) const ALPHA2_ERROR: Self = Self::Engine(ErrorCode::Alpha2Error);

    /// Every code the binding makes.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) const ALL: [Self; 20] = [
        Self::Engine(ErrorCode::ALL[0]),
        Self::Engine(ErrorCode::ALL[1]),
        Self::Engine(ErrorCode::ALL[2]),
        Self::Engine(ErrorCode::ALL[3]),
        Self::Engine(ErrorCode::ALL[4]),
        Self::Engine(ErrorCode::ALL[5]),
        Self::Engine(ErrorCode::ALL[6]),
        Self::Engine(ErrorCode::ALL[7]),
        Self::Engine(ErrorCode::ALL[8]),
        Self::Engine(ErrorCode::ALL[9]),
        Self::Engine(ErrorCode::ALL[10]),
        Self::Engine(ErrorCode::ALL[11]),
        Self::InvalidState,
        Self::ResourceLimit,
        Self::GpuInitFailed,
        Self::PlanarDecodeUnavailable,
        Self::PluginAbiUnsupported,
        Self::PluginLoadFailed,
        Self::PluginUnsupportedFeature,
        Self::PluginLimit,
    ];
    /// Every code the binding makes.
    #[cfg(all(test, target_arch = "wasm32"))]
    pub(crate) const ALL: [Self; 22] = [
        Self::Engine(ErrorCode::ALL[0]),
        Self::Engine(ErrorCode::ALL[1]),
        Self::Engine(ErrorCode::ALL[2]),
        Self::Engine(ErrorCode::ALL[3]),
        Self::Engine(ErrorCode::ALL[4]),
        Self::Engine(ErrorCode::ALL[5]),
        Self::Engine(ErrorCode::ALL[6]),
        Self::Engine(ErrorCode::ALL[7]),
        Self::Engine(ErrorCode::ALL[8]),
        Self::Engine(ErrorCode::ALL[9]),
        Self::Engine(ErrorCode::ALL[10]),
        Self::Engine(ErrorCode::ALL[11]),
        Self::InvalidState,
        Self::ResourceLimit,
        Self::GpuInitFailed,
        Self::PlanarDecodeUnavailable,
        Self::PluginAbiUnsupported,
        Self::PluginLoadFailed,
        Self::PluginUnsupportedFeature,
        Self::PluginLimit,
        Self::InvalidEmit,
        Self::ExtractorFailed,
    ];

    /// The code as `Alpha2Error.code` spells it.
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Engine(code) => code.as_str(),
            Self::InvalidState => "INVALID_STATE",
            Self::ResourceLimit => "RESOURCE_LIMIT",
            Self::GpuInitFailed => "GPU_INIT_FAILED",
            Self::PlanarDecodeUnavailable => "PLANAR_DECODE_UNAVAILABLE",
            Self::PluginAbiUnsupported => "PLUGIN_ABI_UNSUPPORTED",
            Self::PluginLoadFailed => "PLUGIN_LOAD_FAILED",
            Self::PluginUnsupportedFeature => "PLUGIN_UNSUPPORTED_FEATURE",
            Self::PluginLimit => "PLUGIN_LIMIT",
            #[cfg(target_arch = "wasm32")]
            Self::InvalidEmit => "INVALID_EMIT",
            #[cfg(target_arch = "wasm32")]
            Self::ExtractorFailed => "EXTRACTOR_FAILED",
        }
    }

    /// Whether the binding can render no more because its device or context is lost. A wasm
    /// trap is also fatal, but the host classifies that since a trapped module answers nothing.
    pub(crate) const fn fatal(self) -> bool {
        matches!(
            self,
            Self::Engine(ErrorCode::GpuDeviceLost | ErrorCode::GpuDeviceHung)
        )
    }
}

/// An error type whose code the engine decides by its variant. Only these reach
/// [`BindingError::typed`], so an unknown type cannot become `ALPHA2_ERROR` by accident.
pub(crate) trait EngineTyped: std::error::Error + 'static {}

impl EngineTyped for alpha2_engine::EngineError {}
impl EngineTyped for alpha2_engine::TextError {}
impl EngineTyped for alpha2_eval::EvalError {}
impl EngineTyped for alpha2_render::RenderError {}
impl EngineTyped for alpha2_render::GraphError {}
impl EngineTyped for alpha2_render::ColorError {}
impl EngineTyped for alpha2_render::LutParseError {}
impl EngineTyped for alpha2_text::TextRasterError {}
impl EngineTyped for alpha2_model::ModelError {}
impl EngineTyped for alpha2_model::ProjectLoadError {}
impl EngineTyped for alpha2_model::ProjectPartsError {}
impl EngineTyped for alpha2_time::TimeRangeError {}
impl EngineTyped for alpha2_time::FrameRateError {}
impl EngineTyped for alpha2_media::RateControlError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BindingError {
    pub(crate) code: Code,
    pub(crate) message: String,
}

impl BindingError {
    pub(crate) fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn typed<E: EngineTyped>(error: &E) -> Self {
        Self::new(
            ErrorCode::of(error).map_or(Code::ALPHA2_ERROR, Code::Engine),
            error.to_string(),
        )
    }

    pub(crate) const fn fatal(&self) -> bool {
        self.code.fatal()
    }
}

#[cfg(target_arch = "wasm32")]
impl From<BindingError> for wasm_bindgen::JsValue {
    /// An `Error` named `Alpha2Error`, with `code` and `fatal`.
    fn from(error: BindingError) -> Self {
        let value = web_sys::js_sys::Error::new(&error.message);
        value.set_name("Alpha2Error");
        let _ = web_sys::js_sys::Reflect::set(
            value.as_ref(),
            &Self::from_str("code"),
            &Self::from_str(error.code.as_str()),
        );
        let _ = web_sys::js_sys::Reflect::set(
            value.as_ref(),
            &Self::from_str("fatal"),
            &Self::from_bool(error.fatal()),
        );
        value.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_eval::{EvalError, PlanError};
    use alpha2_model::{ClipId, CompositionId, NodeId};
    use alpha2_render::RenderError;

    #[test]
    fn only_a_lost_device_is_fatal() {
        // A fatal code makes the host drop a binding it could still use.
        let codes = [
            Code::INVALID_INPUT,
            Code::MISSING_INPUT,
            Code::Engine(ErrorCode::IncompleteComposition),
            Code::EFFECT_ERROR,
            Code::Engine(ErrorCode::EncodeError),
            Code::Engine(ErrorCode::MediaDamaged),
            Code::GPU_TIMEOUT,
            Code::Engine(ErrorCode::Cancelled),
            Code::Engine(ErrorCode::Internal),
            Code::ALPHA2_ERROR,
            Code::InvalidState,
            Code::ResourceLimit,
            Code::GpuInitFailed,
            Code::PlanarDecodeUnavailable,
            Code::PluginAbiUnsupported,
            Code::PluginLoadFailed,
            Code::PluginUnsupportedFeature,
            Code::PluginLimit,
        ];
        for code in codes {
            assert!(!code.fatal(), "{}", code.as_str());
        }
        assert!(Code::GPU_DEVICE_LOST.fatal());
        assert!(Code::GPU_DEVICE_HUNG.fatal());
        assert_eq!(ErrorCode::ALL.len() + 8, codes.len() + 2);
        let mut names: Vec<_> = codes
            .iter()
            .chain([&Code::GPU_DEVICE_LOST, &Code::GPU_DEVICE_HUNG])
            .map(|code| code.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), codes.len() + 2);
    }

    #[test]
    fn every_code_has_a_failure_class_in_the_shared_table() {
        let table: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/cases/failure-classes.json"))
                .expect("the shared table is JSON");
        for code in Code::ALL {
            // Exhaustive, so a new variant is listed in `ALL` too.
            match code {
                Code::Engine(_)
                | Code::InvalidState
                | Code::ResourceLimit
                | Code::GpuInitFailed
                | Code::PlanarDecodeUnavailable
                | Code::PluginAbiUnsupported
                | Code::PluginLoadFailed
                | Code::PluginUnsupportedFeature
                | Code::PluginLimit => {}
                #[cfg(target_arch = "wasm32")]
                Code::InvalidEmit | Code::ExtractorFailed => {}
            }
            let name = code.as_str();
            assert!(
                table["protocol"].get(name).is_some() || table["browser"].get(name).is_some(),
                "{name} has no class in tests/cases/failure-classes.json"
            );
        }
        assert_eq!(
            Code::ALL.len(),
            ErrorCode::ALL.len() + if cfg!(target_arch = "wasm32") { 10 } else { 8 }
        );
    }

    #[test]
    fn every_incomplete_graph_is_incomplete_whatever_its_ids_say() {
        // The code follows the variant, not the message text.
        let id = |value: &str| NodeId::new(value).expect("id");
        for reason in [
            PlanError::NoOutput,
            PlanError::MissingInput {
                node: id("device-lost-blur"),
                input: "input".into(),
            },
            PlanError::UnboundGroupInput {
                node: id("missing-input"),
            },
            PlanError::ClipWithoutClip {
                node: id("shader-clip"),
            },
        ] {
            let error = EvalError::IncompleteComposition {
                clip: ClipId::new("encode-clip").expect("id"),
                composition: CompositionId::new("invalid").expect("id"),
                reason,
            };
            let refused = BindingError::typed(&error);
            assert_eq!(refused.code.as_str(), "INCOMPLETE_COMPOSITION", "{error}");
            assert!(!refused.fatal(), "{error}");
        }
    }

    #[test]
    fn a_refusal_keeps_its_code_whatever_the_ids_it_names() {
        for source in ["missing-shot", "device-lost-scene", "shader-intro", "plain"] {
            let refused = BindingError::new(
                Code::INVALID_INPUT,
                format!("the project refuses HDR sources: {source}"),
            );
            assert_eq!(refused.code.as_str(), "INVALID_INPUT");
            assert!(!refused.fatal());
        }
        let image = BindingError::typed(&RenderError::InvalidImageData);
        assert_eq!(image.code, Code::INVALID_INPUT);
        assert!(!image.fatal());
        let dropped = BindingError::typed(&RenderError::GpuWorkDropped);
        assert_eq!(dropped.code, Code::GPU_DEVICE_LOST);
        assert!(dropped.fatal());
        let lost = BindingError::typed(&RenderError::GpuDeviceLost);
        assert_eq!(lost.code, Code::GPU_DEVICE_LOST);
        assert!(lost.fatal());
        // A frame the GPU rejects fails alone; the binding keeps rendering.
        let rejected = BindingError::typed(&RenderError::Gpu {
            kind: alpha2_gpu::GpuErrorKind::Validation,
        });
        assert_eq!(rejected.code, Code::ALPHA2_ERROR);
        assert!(!rejected.fatal());
    }
}
