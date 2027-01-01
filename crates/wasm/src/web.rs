//! `WebEffectRegistry`, the browser GPU renderer (device, effects, uploaded frames and audio,
//! preview, export), plus free functions that publish engine decisions to the page.

use alpha2_engine::effect_request::EffectRequest;
use alpha2_engine::frame_store::{FramePair, FrameStore, KeptFrame};
use alpha2_engine::{
    EngineProject, ExportStep, Exporter, FramesWithText, GpuFrameRenderer, Player, QualityProfile,
    TextTextures,
};
use alpha2_gpu::GpuContext;
use alpha2_media::{
    ChromaLocation, ColorMetadata, Orientation, Rect, Rotation, SourceId, VideoCodec, YuvEncoding,
};
use alpha2_model::{ProjectParts, ValidProject};
use alpha2_render::{
    EffectId, Lut3dData, RenderSize, Renderer, SourceFit, SourcePresentation, builtin_catalog_json,
};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use wasm_bindgen::prelude::*;

use crate::cpu_backend::CpuState;
use crate::error::{BindingError, Code, EngineTyped};
use crate::interop::{
    DeviceHealth, ReadbackFrame, diagnostics_to_js, export_readback_promise, export_status,
    frame_upload_receipt, gpu_diagnostics_json, js_safe_integer, renderer_with_builtins, resolved,
    set, texture_byte_len, validate_texture_extent, watch_device,
};
use crate::present::{
    UploadedTexture, UploadedTextureBacking, WebMissingFrame, WebPlaybackResult, present_texture,
};
use crate::project_audio::ProjectAudio;
use crate::project_cache::StalePresentations;
use crate::working_set::{
    GPU_WORKING_SET_BYTES, hold_needs, pin_frame, source_fit, working_set_refusal,
};

/// An `Alpha2Error` with the `code` chosen by the caller, never parsed from the message.
pub(crate) fn coded_error(code: Code, message: impl std::fmt::Display) -> JsValue {
    BindingError::new(code, message.to_string()).into()
}

/// The caller's input is refused: an argument, a frame, a block.
pub(crate) fn invalid_input(message: impl std::fmt::Display) -> JsValue {
    coded_error(Code::INVALID_INPUT, message)
}

/// The call needs state the binding lacks: a project, an export, a canvas.
pub(crate) fn invalid_state(message: impl std::fmt::Display) -> JsValue {
    coded_error(Code::InvalidState, message)
}

/// The binding's own step failed, not the caller's input.
pub(crate) fn internal_error(message: impl std::fmt::Display) -> JsValue {
    coded_error(Code::ALPHA2_ERROR, message)
}

const MAX_PENDING_INPUT_BYTES: u64 = 64 << 20;

fn gpu_frame_store() -> FrameStore<UploadedTexture> {
    let mut frames = FrameStore::sized(
        UploadedTexture::retained_bytes,
        alpha2_engine::frame_store::DEFAULT_VIDEO_FRAME_BYTES,
    );
    frames.set_working_set_limit(GPU_WORKING_SET_BYTES);
    frames
}

/// One fallback the renderer applied, for `diagnostics().degradations`.
fn degradation_json(diagnostic: &alpha2_render::CapabilityDiagnostic) -> serde_json::Value {
    use alpha2_render::CapabilityDiagnostic;
    match diagnostic {
        CapabilityDiagnostic::Rgba8Intermediate => {
            serde_json::json!({ "kind": "rgba8Intermediate" })
        }
        CapabilityDiagnostic::TextureBudgetReduced { requested, applied } => {
            serde_json::json!({ "kind": "textureBudgetReduced", "requested": requested, "applied": applied })
        }
        CapabilityDiagnostic::DecoderSessionLimit { limit } => {
            serde_json::json!({ "kind": "decoderSessionLimit", "limit": limit })
        }
        CapabilityDiagnostic::FilterSamplesReduced { requested, applied } => {
            serde_json::json!({ "kind": "filterSamplesReduced", "requested": requested, "applied": applied })
        }
    }
}

/// An engine error with the code its variant names ([`alpha2_engine::ErrorCode::of`]), as the
/// native host answers it.
pub(crate) fn typed_error<E: EngineTyped>(error: &E) -> JsValue {
    BindingError::typed(error).into()
}

/// The `Orientation` (1 to 8) in a picture's Exif metadata, 1 when it names none
/// ([`alpha2_media::exif_orientation`]).
#[wasm_bindgen(js_name = exifOrientation)]
#[must_use]
pub fn exif_orientation(exif: &[u8]) -> u16 {
    alpha2_media::exif_orientation(exif).unwrap_or(1)
}

/// How many ticks after a source time a decoded frame's timestamp may fall and still be the
/// frame shown there ([`alpha2_time::presentation_slack`]). The stream's timestamps are whole
/// multiples of `num / den` seconds rounded to `quantum` units (0 for no rounding); an unknown
/// time base gives zero. Decoder adapters allow this much past a requested time before taking
/// the last frame at or before it, as the native host does.
#[wasm_bindgen(js_name = presentationSlackTicks)]
#[must_use]
pub fn presentation_slack_ticks(num: i64, den: i64, quantum: i64) -> i64 {
    alpha2_time::presentation_slack(num, den, quantum).ticks()
}

/// The unit a stream's first timestamps (in time base units) are rounded to, or 0 for none
/// ([`alpha2_time::rounding_quantum`]).
#[wasm_bindgen(js_name = roundingQuantum)]
#[must_use]
pub fn rounding_quantum(timestamps: &[i64]) -> i64 {
    alpha2_time::rounding_quantum(timestamps)
}

/// The frame grid a video stream's first timestamps (in time base units of `num / den` seconds)
/// show ([`alpha2_time::picture_grid`]), or `undefined` for none: the rate's numerator and
/// denominator, then in ticks the phase, half a rounding unit, the lead and the reach.
#[wasm_bindgen(js_name = pictureGrid)]
#[must_use]
pub fn picture_grid(timestamps: &[i64], num: i64, den: i64) -> Option<Vec<i64>> {
    let grid = alpha2_time::picture_grid(timestamps, num, den)?;
    Some(vec![
        i64::from(grid.rate().numerator()),
        i64::from(grid.rate().denominator()),
        grid.phase().ticks(),
        grid.half_unit().ticks(),
        grid.lead().ticks(),
        grid.reach().ticks(),
    ])
}

/// Resolves a quality level into the rate control every sink encodes with, as JSON
/// `{ "bitrate", "mode", "quantizer" }`. The native host calls the same engine function.
#[wasm_bindgen(js_name = resolveRateControl)]
pub fn resolve_rate_control(
    codec: &str,
    width: u32,
    height: u32,
    frame_rate_num: u32,
    frame_rate_den: u32,
    level: &str,
) -> Result<String, JsValue> {
    alpha2_media::resolve_rate_control_json(
        codec,
        width,
        height,
        frame_rate_num,
        frame_rate_den,
        level,
    )
    .map_err(invalid_input)
}

/// Replaces the GPU watchdog, in milliseconds, that losses are classified against (zero
/// restores the default of 2000). A page has no environment, so tests set it here.
#[wasm_bindgen(js_name = setGpuWatchdogMs)]
pub fn set_gpu_watchdog_ms(milliseconds: u32) {
    alpha2_gpu::set_watchdog_ms(milliseconds);
}

/// The engine's quality level names, lowest first, as a JSON array.
#[wasm_bindgen(js_name = qualityLevels)]
pub fn quality_levels() -> String {
    alpha2_media::quality_levels_json()
}

/// Resolves a quality level into a stereo audio bitrate in bits per second. `codec` is `aac`
/// or `opus`.
#[wasm_bindgen(js_name = resolveAudioBitrate)]
pub fn resolve_audio_bitrate(codec: &str, level: &str) -> Result<u32, JsValue> {
    alpha2_media::resolve_audio_bitrate_for(codec, level).map_err(invalid_input)
}

/// A runtime effect compiled by a renderer's `compileEffect`, waiting for the same renderer's
/// `registerCompiledEffect`.
#[wasm_bindgen(js_name = CompiledEffect)]
pub struct WebCompiledEffect(pub(crate) CompiledKind);

pub(crate) enum CompiledKind {
    Gpu(Box<alpha2_render::CompiledEffect>),
    /// A definition the CPU renderer validated; it records the effect but cannot draw it.
    Cpu(EffectId),
}

impl WebCompiledEffect {
    pub(crate) fn effect_id(&self) -> &EffectId {
        match &self.0 {
            CompiledKind::Gpu(compiled) => compiled.id(),
            CompiledKind::Cpu(id) => id,
        }
    }
}

#[wasm_bindgen(js_class = CompiledEffect)]
impl WebCompiledEffect {
    /// The `id@version` the effect registers under.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn id(&self) -> String {
        let id = self.effect_id();
        format!("{}@{}", id.as_str(), id.version())
    }
}

/// The browser renderer (WebGPU, WebGL2, or CPU), with its runtime effect registry.
#[wasm_bindgen]
pub struct WebEffectRegistry {
    backend: Backend,
    project: Option<EngineProject>,
    parts: Option<ProjectParts>,
    audio: ProjectAudio,
    exporter: Option<Exporter>,
    texts: TextTextures,
    source_uploads: u64,
    physical_source_reuses: u64,
    effects_to_prepare: Vec<alpha2_render::EffectId>,
}

enum Backend {
    Gpu(Box<GpuState>),
    Cpu(Box<CpuState>),
}

struct GpuState {
    renderer: Renderer,
    ticks: std::rc::Rc<crate::submission_ticks::SubmissionTicks>,
    device: wgpu::Device,
    gpu: GpuContext,
    frames: FrameStore<UploadedTexture>,
    player: Player,
    device_lost: Arc<AtomicBool>,
    health: DeviceHealth,
    surface: Option<wgpu::Surface<'static>>,
    surface_config: Option<wgpu::SurfaceConfiguration>,
    presenter: Option<alpha2_render::SurfacePresenter>,
    browser_webgpu: bool,
    adapter_info: BrowserAdapterInfo,
    context_loss: Option<ContextLossListener>,
}

/// Marks the device lost when a WebGL canvas loses its context, and cancels the event so the
/// browser may restore it.
///
/// WebGL context loss arrives as a DOM event, not through wgpu's device-lost callback, so
/// without this `deviceLost` stays false and a pending readback polls a dead context forever.
/// The WebGL spec restores a lost context only if `webglcontextlost` was cancelled.
struct ContextLossListener {
    target: web_sys::EventTarget,
    callback: wasm_bindgen::closure::Closure<dyn FnMut(web_sys::Event)>,
}

impl ContextLossListener {
    fn new(target: web_sys::EventTarget, health: DeviceHealth) -> Result<Self, JsValue> {
        let callback = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(
            move |event: web_sys::Event| {
                event.prevent_default();
                health.mark_lost("webglcontextlost", "the WebGL context was lost");
            },
        );
        target.add_event_listener_with_callback(
            "webglcontextlost",
            wasm_bindgen::JsCast::unchecked_ref(callback.as_ref()),
        )?;
        Ok(Self { target, callback })
    }
}

/// The browser's `GPUAdapterInfo` for the renderer's adapter. wgpu keeps only `description`,
/// which Chrome leaves empty, so this is what tells two machines apart. Empty on WebGL2.
#[derive(Clone, Debug, Default)]
struct BrowserAdapterInfo {
    vendor: String,
    architecture: String,
    device: String,
    description: String,
    is_fallback_adapter: bool,
}

impl BrowserAdapterInfo {
    /// The `info` of the adapter the renderer gets. Empty without WebGPU or an answer.
    async fn read() -> Self {
        let get = |target: &JsValue, name: &str| {
            web_sys::js_sys::Reflect::get(target, &JsValue::from_str(name))
                .ok()
                .filter(|value| !value.is_undefined() && !value.is_null())
        };
        let Ok(Some(adapter)) = request_browser_adapter().await else {
            return Self::default();
        };
        let info = get(&adapter, "info").unwrap_or(JsValue::NULL);
        let text = |name: &str| {
            get(&info, name)
                .and_then(|value| value.as_string())
                .unwrap_or_default()
        };
        // `isFallbackAdapter` moved from the adapter to its info; either answers.
        let is_fallback_adapter = get(&info, "isFallbackAdapter")
            .or_else(|| get(&adapter, "isFallbackAdapter"))
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        Self {
            vendor: text("vendor"),
            architecture: text("architecture"),
            device: text("device"),
            description: text("description"),
            is_fallback_adapter,
        }
    }

    /// wgpu's adapter name, or else `<vendor> <architecture>` (Chrome leaves a WebGPU adapter's
    /// description empty).
    fn name(&self, wgpu_name: &str) -> String {
        if wgpu_name.is_empty() {
            [self.vendor.as_str(), self.architecture.as_str()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            wgpu_name.to_owned()
        }
    }

    /// Whether the browser flags the adapter as fallback or any field names a software
    /// rasterizer (Chrome's `SwiftShader` has architecture `swiftshader`).
    fn software(&self) -> bool {
        self.is_fallback_adapter
            || [
                &self.vendor,
                &self.architecture,
                &self.device,
                &self.description,
            ]
            .iter()
            .any(|field| alpha2_gpu::software_renderer_name(field))
    }

    /// wgpu's account of `adapter` with this one's fields and [`Self::name`].
    fn json(&self, adapter: &alpha2_render::AdapterDiagnostics) -> serde_json::Value {
        serde_json::json!({
            "name": self.name(&adapter.name),
            "vendor": self.vendor,
            "architecture": self.architecture,
            "device": self.device,
            "description": self.description,
            "isFallbackAdapter": self.is_fallback_adapter,
            "backend": adapter.backend,
            "driver": adapter.driver,
            "driverInfo": adapter.driver_info,
            "shaderCompiler": adapter.shader_compiler,
            "tier": format!("{:?}", adapter.tier),
            "timestampQueries": adapter.timestamp_queries,
        })
    }
}

/// Requests an adapter from `navigator.gpu` with wgpu's (empty) options, which yields the
/// renderer's adapter.
async fn request_browser_adapter() -> Result<Option<JsValue>, JsValue> {
    use wasm_bindgen::JsCast;
    let get = |target: &JsValue, name: &str| {
        web_sys::js_sys::Reflect::get(target, &JsValue::from_str(name))
    };
    let present = |value: &JsValue| !value.is_undefined() && !value.is_null();
    let navigator = get(&web_sys::js_sys::global(), "navigator")?;
    let gpu = get(&navigator, "gpu")?;
    if !present(&gpu) {
        return Ok(None);
    }
    let promise = get(&gpu, "requestAdapter")?
        .dyn_into::<web_sys::js_sys::Function>()?
        .call0(&gpu)?
        .dyn_into::<web_sys::js_sys::Promise>()?;
    let adapter = wasm_bindgen_futures::JsFuture::from(promise).await?;
    Ok(Some(adapter).filter(present))
}

enum WebCanvas {
    Offscreen(web_sys::OffscreenCanvas),
    Html(web_sys::HtmlCanvasElement),
}

impl WebCanvas {
    fn size(&self) -> (u32, u32) {
        match self {
            Self::Offscreen(canvas) => (canvas.width(), canvas.height()),
            Self::Html(canvas) => (canvas.width(), canvas.height()),
        }
    }

    fn target(&self) -> wgpu::SurfaceTarget<'static> {
        match self {
            Self::Offscreen(canvas) => wgpu::SurfaceTarget::OffscreenCanvas(canvas.clone()),
            Self::Html(canvas) => wgpu::SurfaceTarget::Canvas(canvas.clone()),
        }
    }

    fn event_target(&self) -> web_sys::EventTarget {
        match self {
            Self::Offscreen(canvas) => canvas.clone().into(),
            Self::Html(canvas) => canvas.clone().into(),
        }
    }

    fn throwaway(&self) -> Result<Self, String> {
        let refused = |error: JsValue| format!("no canvas to try WebGL2 on: {error:?}");
        match self {
            Self::Offscreen(_) => web_sys::OffscreenCanvas::new(1, 1)
                .map(Self::Offscreen)
                .map_err(refused),
            Self::Html(canvas) => canvas
                .clone_node()
                .map(|node| {
                    let canvas: web_sys::HtmlCanvasElement = node.unchecked_into();
                    canvas.set_width(1);
                    canvas.set_height(1);
                    Self::Html(canvas)
                })
                .map_err(refused),
        }
    }
}

thread_local! {
    static WEBGL2_TEXTURE_LIMIT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

async fn webgl2_texture_limit(canvas: &WebCanvas) -> Result<u32, String> {
    if let Some(known) = WEBGL2_TEXTURE_LIMIT.get() {
        return Ok(known);
    }
    let throwaway = canvas.throwaway()?;
    let instance = alpha2_gpu::new_instance(wgpu::Backends::GL);
    let surface = instance
        .create_surface(throwaway.target())
        .map_err(|error| format!("the browser gives no WebGL2 context: {error}"))?;
    let target = throwaway.event_target();
    if webgl_context_lost(target.as_ref()) {
        return Err("the browser gives only a lost WebGL2 context".to_owned());
    }
    let opened = GpuContext::request_compatible(&instance, Some(&surface)).await;
    lose_webgl_context(target.as_ref());
    let gpu = opened.map_err(|error| error.to_string())?;
    let limit = largest_texture(&gpu);
    WEBGL2_TEXTURE_LIMIT.set(Some(limit));
    Ok(limit)
}

#[expect(
    clippy::disallowed_methods,
    reason = "read before the renderer that caches the limits exists"
)]
fn largest_texture(gpu: &GpuContext) -> u32 {
    gpu.device().limits().max_texture_dimension_2d
}

fn lose_webgl_context(canvas: &JsValue) {
    use wasm_bindgen::JsCast;
    let call = |target: &JsValue, name: &str, arguments: &web_sys::js_sys::Array| {
        web_sys::js_sys::Reflect::get(target, &JsValue::from_str(name))
            .ok()?
            .dyn_into::<web_sys::js_sys::Function>()
            .ok()?
            .apply(target, arguments)
            .ok()
            .filter(JsValue::is_object)
    };
    let named = |name: &str| web_sys::js_sys::Array::of1(&JsValue::from_str(name));
    if let Some(context) = call(canvas, "getContext", &named("webgl2"))
        && let Some(extension) = call(&context, "getExtension", &named("WEBGL_lose_context"))
    {
        call(&extension, "loseContext", &web_sys::js_sys::Array::new());
    }
}

/// Whether a canvas renderer may draw on a software adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SoftwareAdapter {
    Allow,
    Refuse,
}

impl SoftwareAdapter {
    /// `options.softwareAdapter`: `"allow"` (also when absent) or `"refuse"`.
    fn from_options(options: Option<&JsValue>) -> Result<Self, JsValue> {
        let Some(options) = options.filter(|value| !value.is_undefined() && !value.is_null())
        else {
            return Ok(Self::Allow);
        };
        let value = web_sys::js_sys::Reflect::get(options, &JsValue::from_str("softwareAdapter"))
            .unwrap_or(JsValue::UNDEFINED);
        if value.is_undefined() {
            return Ok(Self::Allow);
        }
        match value.as_string().as_deref() {
            Some("allow") => Ok(Self::Allow),
            Some("refuse") => Ok(Self::Refuse),
            _ => Err(invalid_input(
                "options.softwareAdapter must be \"allow\" or \"refuse\"",
            )),
        }
    }
}

/// The unmasked renderer of a throwaway `OffscreenCanvas` WebGL2 context when it is a software
/// rasterizer, so a refusal is known before the caller's canvas is permanently bound to WebGL2.
/// `None` for hardware, or when no WebGL2 context can be made.
fn software_webgl2_renderer() -> Option<String> {
    use wasm_bindgen::JsCast;
    let global = web_sys::js_sys::global();
    let get = |target: &JsValue, name: &str| {
        web_sys::js_sys::Reflect::get(target, &JsValue::from_str(name))
            .ok()
            .filter(|value| !value.is_undefined() && !value.is_null())
    };
    let call = |target: &JsValue, name: &str, arguments: &[JsValue]| {
        let method = get(target, name)?
            .dyn_into::<web_sys::js_sys::Function>()
            .ok()?;
        let arguments: web_sys::js_sys::Array = arguments.iter().collect();
        method
            .apply(target, &arguments)
            .ok()
            .filter(|value| !value.is_undefined() && !value.is_null())
    };
    get(&global, "OffscreenCanvas")?;
    let canvas = web_sys::OffscreenCanvas::new(1, 1).ok()?;
    let context = call(
        canvas.as_ref(),
        "getContext",
        &[JsValue::from_str("webgl2")],
    )?;
    // Without the debug extension the masked renderer is all there is.
    let renderer = call(
        &context,
        "getExtension",
        &[JsValue::from_str("WEBGL_debug_renderer_info")],
    )
    .and_then(|_| {
        call(
            &context,
            "getParameter",
            &[JsValue::from(GL_UNMASKED_RENDERER)],
        )
    })
    .or_else(|| call(&context, "getParameter", &[JsValue::from(GL_RENDERER)]))
    .and_then(|value| value.as_string());
    // Release the context now; browsers cap live WebGL contexts per page.
    if let Some(lose) = call(
        &context,
        "getExtension",
        &[JsValue::from_str("WEBGL_lose_context")],
    ) {
        let _ = call(&lose, "loseContext", &[]);
    }
    renderer.filter(|name| alpha2_gpu::software_renderer_name(name))
}

/// Chrome and Firefox answer `getContext` with `null` both without a GPU and while they withhold
/// one, so a refused context is no proof.
fn browser_lacks_webgl2() -> bool {
    web_sys::js_sys::Reflect::get(
        &web_sys::js_sys::global(),
        &JsValue::from_str("WebGL2RenderingContext"),
    )
    .is_ok_and(|interface| interface.is_undefined())
}

fn no_gpu_in_this_browser() -> JsValue {
    let error = coded_error(
        Code::GpuInitFailed,
        "the browser offers no WebGPU adapter and has no WebGL2",
    );
    let failure = web_sys::js_sys::Object::new();
    for (key, value) in [("code", "INVALID_INPUT"), ("resource", "gpu")] {
        let _ = web_sys::js_sys::Reflect::set(
            &failure,
            &JsValue::from_str(key),
            &JsValue::from_str(value),
        );
    }
    let _ = web_sys::js_sys::Reflect::set(&error, &JsValue::from_str("failure"), &failure);
    error
}

/// `WEBGL_debug_renderer_info.UNMASKED_RENDERER_WEBGL`.
const GL_UNMASKED_RENDERER: u32 = 0x9246;
/// `RENDERER`.
const GL_RENDERER: u32 = 0x1F01;

/// How long a binding on a canvas with a lost WebGL context waits for restoration before
/// failing as a lost device.
const CONTEXT_RESTORE_TIMEOUT_MS: i32 = 5_000;

/// Whether `canvas` holds a lost WebGL2 context.
///
/// Called once the surface exists, when the context mode is fixed, so `getContext("webgl2")`
/// returns the surface's context (or `null` for WebGPU) and creates nothing.
fn webgl_context_lost(canvas: &JsValue) -> bool {
    use wasm_bindgen::JsCast;
    let method = |target: &JsValue, name: &str| {
        web_sys::js_sys::Reflect::get(target, &JsValue::from_str(name))
            .ok()
            .and_then(|value| value.dyn_into::<web_sys::js_sys::Function>().ok())
    };
    let Some(context) = method(canvas, "getContext")
        .and_then(|get| get.call1(canvas, &JsValue::from_str("webgl2")).ok())
        .filter(JsValue::is_object)
    else {
        return false;
    };
    method(&context, "isContextLost")
        .and_then(|is_lost| is_lost.call0(&context).ok())
        .and_then(|lost| lost.as_bool())
        .unwrap_or(false)
}

/// Waits up to `timeout_ms` for `canvas`'s `webglcontextrestored` event; returns whether it
/// came.
async fn webgl_context_restored(
    canvas: &web_sys::EventTarget,
    timeout_ms: i32,
) -> Result<bool, JsValue> {
    use wasm_bindgen::JsCast;
    let mut resolver = None;
    let settled = web_sys::js_sys::Promise::new(&mut |resolve, _reject| resolver = Some(resolve));
    let Some(resolve) = resolver else {
        return Ok(false);
    };
    let on_restore = {
        let resolve = resolve.clone();
        wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
            let _ = resolve.call1(&JsValue::NULL, &JsValue::TRUE);
        })
    };
    let on_timeout = wasm_bindgen::closure::Closure::<dyn FnMut()>::new(move || {
        let _ = resolve.call1(&JsValue::NULL, &JsValue::FALSE);
    });
    canvas.add_event_listener_with_callback(
        "webglcontextrestored",
        on_restore.as_ref().unchecked_ref(),
    )?;
    let global = web_sys::js_sys::global();
    let timer_function = |name: &str| -> Result<web_sys::js_sys::Function, JsValue> {
        web_sys::js_sys::Reflect::get(&global, &JsValue::from_str(name))?.dyn_into()
    };
    let timer = timer_function("setTimeout")
        .and_then(|set| set.call2(&global, on_timeout.as_ref(), &JsValue::from(timeout_ms)));
    let restored = match &timer {
        Ok(_) => wasm_bindgen_futures::JsFuture::from(settled)
            .await
            .map(|value| value.is_truthy()),
        Err(error) => Err(error.clone()),
    };
    let _ = canvas.remove_event_listener_with_callback(
        "webglcontextrestored",
        on_restore.as_ref().unchecked_ref(),
    );
    if let (Ok(id), Ok(clear)) = (&timer, timer_function("clearTimeout")) {
        let _ = clear.call1(&global, id);
    }
    restored
}

impl Drop for ContextLossListener {
    fn drop(&mut self) {
        let _ = self.target.remove_event_listener_with_callback(
            "webglcontextlost",
            wasm_bindgen::JsCast::unchecked_ref(self.callback.as_ref()),
        );
    }
}

// Browser WebGPU frees device memory lazily; destroy eagerly on free() so retries do not overlap.
impl Drop for GpuState {
    fn drop(&mut self) {
        let _ = self.renderer.release_idle_memory();
        self.device.destroy();
    }
}

impl WebEffectRegistry {
    fn from_backend(backend: Backend) -> Self {
        Self {
            backend,
            project: None,
            parts: None,
            audio: ProjectAudio::default(),
            exporter: None,
            texts: TextTextures::new(),
            source_uploads: 0,
            physical_source_reuses: 0,
            effects_to_prepare: Vec::new(),
        }
    }

    fn declared_color(&self, source_id: &str) -> Option<ColorMetadata> {
        declared_color(self.project.as_ref(), source_id)
    }

    fn forget_export(&mut self) {
        self.exporter = None;
        self.unpin_frames();
        self.audio.end_export();
    }

    fn unpin_frames(&mut self) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.unpin(),
            Backend::Cpu(cpu) => cpu.frames.unpin(),
        }
    }
}

fn declared_color(project: Option<&EngineProject>, source_id: &str) -> Option<ColorMetadata> {
    project.and_then(|project| {
        project
            .project()
            .sources
            .iter()
            .find(|source| source.id.as_str() == source_id)
            .and_then(alpha2_model::MediaSource::declared_video_color)
    })
}

fn parse_codec(codec: &str) -> Result<VideoCodec, JsValue> {
    codec
        .parse()
        .map_err(|error: <VideoCodec as std::str::FromStr>::Err| invalid_input(error.to_string()))
}

fn yuv_plane_bounds(
    yuv_format: alpha2_media::YuvFormat,
    plane_count: usize,
    coded_width: u32,
    coded_height: u32,
    data_len: usize,
    layout: &[u32],
) -> Result<[(usize, usize, u32); 4], JsValue> {
    let (_, chroma_rows) = yuv_format.chroma_size(coded_width, coded_height);
    let mut planes = [(0usize, 0usize, 0u32); 4];
    for index in 0..yuv_format.plane_count() {
        let rows = if index == 0 || index == plane_count {
            coded_height
        } else {
            chroma_rows
        };
        let stride = layout[index * 2 + 1];
        let offset = usize::try_from(layout[index * 2]).unwrap_or(usize::MAX);
        let length = usize::try_from(u64::from(stride) * u64::from(rows))
            .ok()
            .filter(|length| {
                offset
                    .checked_add(*length)
                    .is_some_and(|end| end <= data_len)
            })
            .ok_or_else(|| invalid_input("YUV plane runs past the frame data"))?;
        let slot = if index == plane_count { 3 } else { index };
        planes[slot] = (offset, length, stride);
    }
    Ok(planes)
}

#[wasm_bindgen]
impl WebEffectRegistry {
    /// Acquires a surface-independent WebGPU device.
    #[wasm_bindgen(js_name = create)]
    pub async fn create() -> Result<WebEffectRegistry, JsValue> {
        let gpu = GpuContext::request()
            .await
            .map_err(|error| coded_error(Code::GpuInitFailed, error.to_string()))?;
        let device = gpu.device().clone();
        let browser_webgpu = gpu.capabilities().backend == "BrowserWebGpu";
        let adapter_info = if browser_webgpu {
            BrowserAdapterInfo::read().await
        } else {
            BrowserAdapterInfo::default()
        };
        let context = gpu.clone();
        let health = watch_device(&device);
        let device_lost = Arc::clone(&health.lost);
        let renderer = renderer_with_builtins(gpu, &health)?;
        Ok(Self::from_backend(Backend::Gpu(Box::new(GpuState {
            ticks: crate::submission_ticks::SubmissionTicks::new(&renderer),
            renderer,
            device,
            gpu: context,
            frames: gpu_frame_store(),
            player: Player::default(),
            device_lost,
            health,
            context_loss: None,
            surface: None,
            surface_config: None,
            presenter: None,
            browser_webgpu,
            adapter_info,
        }))))
    }

    /// Creates the CPU renderer, for a browser with no WebGPU adapter or WebGL2 context, or on
    /// request. It presents preview frames on `canvas`'s 2D context (`OffscreenCanvas`, page
    /// canvas, or `undefined` for none) and packs export frames in wasm, single-threaded,
    /// byte-identical to the native CPU renderer. Runtime WGSL effects are refused.
    ///
    /// # Errors
    /// Rejects (`INVALID_INPUT`) a canvas with no 2D context, such as one already holding a
    /// WebGL or WebGPU context.
    #[wasm_bindgen(js_name = createCpu)]
    pub fn create_cpu(canvas: &JsValue) -> Result<WebEffectRegistry, JsValue> {
        Ok(Self::from_backend(Backend::Cpu(Box::new(CpuState::new(
            canvas,
        )?))))
    }

    /// Which renderer this is: `"gpu"` (WebGPU or WebGL2) or `"cpu"`.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn renderer(&self) -> String {
        match &self.backend {
            Backend::Gpu(_) => "gpu",
            Backend::Cpu(_) => "cpu",
        }
        .to_owned()
    }

    /// Creates a worker-owned renderer for an `OffscreenCanvas` (WebGPU first, then WebGL2, also
    /// when the WebGPU device fails to open).
    ///
    /// `options.softwareAdapter` is `"allow"` (default) or `"refuse"`, which skips software
    /// adapters before binding the canvas.
    ///
    /// # Errors
    /// - `GPU_INIT_FAILED`: no device opened or only a refused software adapter was offered; after
    ///   a failed WebGPU device, any WebGL2 failure, naming both. Its `failure` is `INVALID_INPUT`
    ///   (`gpu`) when the browser offers no WebGPU adapter and has no WebGL2 at all.
    /// - `GPU_DEVICE_LOST`: WebGL context was lost and not restored.
    /// - `INVALID_INPUT`: canvas cannot take a GPU surface or options are invalid, or the canvas is
    ///   larger than the GPU's largest texture; it is then still free for another context.
    #[wasm_bindgen(js_name = createForCanvas)]
    pub async fn create_for_canvas(
        canvas: web_sys::OffscreenCanvas,
        options: Option<JsValue>,
    ) -> Result<WebEffectRegistry, JsValue> {
        Self::create_for_surface(
            WebCanvas::Offscreen(canvas),
            SoftwareAdapter::from_options(options.as_ref())?,
        )
        .await
    }

    /// Creates a renderer presenting directly to a main-thread HTML canvas, as
    /// [`Self::create_for_canvas`] does for an `OffscreenCanvas`, with the same `options`.
    ///
    /// # Errors
    /// As [`Self::create_for_canvas`].
    #[wasm_bindgen(js_name = createForHtmlCanvas)]
    pub async fn create_for_html_canvas(
        canvas: web_sys::HtmlCanvasElement,
        options: Option<JsValue>,
    ) -> Result<WebEffectRegistry, JsValue> {
        Self::create_for_surface(
            WebCanvas::Html(canvas),
            SoftwareAdapter::from_options(options.as_ref())?,
        )
        .await
    }

    async fn create_for_surface(
        canvas: WebCanvas,
        software: SoftwareAdapter,
    ) -> Result<WebEffectRegistry, JsValue> {
        let (width, height) = canvas.size();
        // A software adapter refused on WebGPU, named in the refusal if WebGL2 has nothing
        // better.
        let mut refused = None;
        let mut webgpu_failure = None;
        if wgpu::util::is_browser_webgpu_supported().await {
            let instance = alpha2_gpu::new_instance(wgpu::Backends::BROWSER_WEBGPU);
            // Binding the canvas to `webgpu` is permanent, so open (or refuse) the device first.
            match GpuContext::request_compatible(&instance, None).await {
                Err(error) => webgpu_failure = Some(error.to_string()),
                Ok(gpu) => {
                    let adapter_info = BrowserAdapterInfo::read().await;
                    if software == SoftwareAdapter::Refuse
                        && (gpu.capabilities().software_rasterizer || adapter_info.software())
                    {
                        refused = Some(adapter_info.name(&gpu.capabilities().adapter_name));
                        gpu.device().destroy();
                    } else {
                        let limit = largest_texture(&gpu);
                        if let Err(error) =
                            validate_texture_extent(limit, width.max(1), height.max(1))
                        {
                            gpu.device().destroy();
                            return Err(error);
                        }
                        let surface =
                            instance.create_surface(canvas.target()).map_err(|error| {
                                invalid_input(format!("the canvas takes no GPU surface: {error}"))
                            })?;
                        return Self::on_surface(
                            gpu,
                            surface,
                            &canvas,
                            width,
                            height,
                            adapter_info,
                            true,
                        );
                    }
                }
            }
        } else if browser_lacks_webgl2() && matches!(request_browser_adapter().await, Ok(None)) {
            return Err(no_gpu_in_this_browser());
        }
        let refusal = |code: Code, reason: String| match &webgpu_failure {
            Some(webgpu) => coded_error(
                Code::GpuInitFailed,
                format!("could not open a WebGPU device ({webgpu}); {reason}"),
            ),
            None => coded_error(code, reason),
        };
        if software == SoftwareAdapter::Refuse
            && let Some(renderer) = software_webgl2_renderer()
        {
            return Err(refusal(
                Code::GpuInitFailed,
                format!(
                    "the browser offers only the software adapter {}",
                    refused.unwrap_or(renderer)
                ),
            ));
        }
        let limit = webgl2_texture_limit(&canvas)
            .await
            .map_err(|reason| refusal(Code::GpuInitFailed, reason))?;
        validate_texture_extent(limit, width.max(1), height.max(1))?;
        let instance = alpha2_gpu::new_instance(wgpu::Backends::GL);
        let surface = instance.create_surface(canvas.target()).map_err(|error| {
            refusal(
                Code::INVALID_INPUT,
                format!("the canvas takes no GPU surface: {error}"),
            )
        })?;
        // glow panics on a lost WebGL context's null extensions during adapter selection, so
        // wait for restoration or fail as a lost device.
        let target = canvas.event_target();
        if webgl_context_lost(target.as_ref())
            && !webgl_context_restored(&target, CONTEXT_RESTORE_TIMEOUT_MS).await?
        {
            return Err(coded_error(
                Code::GPU_DEVICE_LOST,
                format!(
                    "the canvas's WebGL context is lost and the browser did not restore it within {} s; make the renderer on a new canvas",
                    CONTEXT_RESTORE_TIMEOUT_MS / 1000
                ),
            ));
        }
        let gpu = GpuContext::request_compatible(&instance, Some(&surface))
            .await
            .map_err(|error| refusal(Code::GpuInitFailed, error.to_string()))?;
        Self::on_surface(
            gpu,
            surface,
            &canvas,
            width,
            height,
            BrowserAdapterInfo::default(),
            false,
        )
    }

    fn on_surface(
        gpu: GpuContext,
        surface: wgpu::Surface<'static>,
        canvas: &WebCanvas,
        width: u32,
        height: u32,
        adapter_info: BrowserAdapterInfo,
        browser_webgpu: bool,
    ) -> Result<WebEffectRegistry, JsValue> {
        let config = gpu
            .surface_config(&surface, width.max(1), height.max(1))
            .ok_or_else(|| {
                coded_error(
                    Code::GpuInitFailed,
                    "the GPU device cannot present to this canvas",
                )
            })?;
        let maximum = largest_texture(&gpu);
        validate_texture_extent(maximum, width.max(1), height.max(1))?;
        surface.configure(gpu.device(), &config);
        let device = gpu.device().clone();
        let context = gpu.clone();
        let health = watch_device(&device);
        let device_lost = Arc::clone(&health.lost);
        let context_loss = if browser_webgpu {
            None
        } else {
            Some(ContextLossListener::new(
                canvas.event_target(),
                health.clone(),
            )?)
        };
        let presenter = alpha2_render::SurfacePresenter::new(&device, config.format);
        let renderer = renderer_with_builtins(gpu, &health)?;
        Ok(Self::from_backend(Backend::Gpu(Box::new(GpuState {
            ticks: crate::submission_ticks::SubmissionTicks::new(&renderer),
            renderer,
            device,
            gpu: context,
            frames: gpu_frame_store(),
            player: Player::default(),
            device_lost,
            health,
            context_loss,
            surface: Some(surface),
            surface_config: Some(config),
            presenter: Some(presenter),
            browser_webgpu,
            adapter_info,
        }))))
    }

    /// The graphics API this renderer draws through: `"webgpu"` or `"webgl2"`, or `undefined` on
    /// the CPU renderer.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn backend(&self) -> Option<String> {
        match &self.backend {
            Backend::Gpu(gpu) => Some(
                if gpu.browser_webgpu {
                    "webgpu"
                } else {
                    "webgl2"
                }
                .to_owned(),
            ),
            Backend::Cpu(_) => None,
        }
    }

    /// The adapter as the browser names it: wgpu's name (the unmasked WebGL renderer or a
    /// WebGPU adapter's description), else `<vendor> <architecture>`; empty when unnamed, or
    /// `undefined` on the CPU renderer.
    #[wasm_bindgen(getter)]
    #[must_use]
    pub fn adapter(&self) -> Option<String> {
        match &self.backend {
            Backend::Gpu(gpu) => Some(gpu.adapter_info.name(&gpu.gpu.capabilities().adapter_name)),
            Backend::Cpu(_) => None,
        }
    }

    /// Parses one JSON effect definition and compiles it on this binding's device. The promise
    /// resolves to the compiled effect for [`Self::register_compiled_effect`], or rejects with
    /// the shader's diagnostics. On the CPU renderer, validates the definition without compiling.
    ///
    /// Returns once the shader and pipeline are created; while the browser compiles, the
    /// binding stays fully usable and may be freed.
    ///
    /// # Errors
    /// Throws `EFFECT_ERROR` for a definition the engine refuses before compiling.
    #[wasm_bindgen(js_name = compileEffect)]
    pub fn compile_effect(&self, json: &str) -> Result<web_sys::js_sys::Promise, JsValue> {
        match &self.backend {
            Backend::Gpu(gpu) => {
                gpu.ensure_device()?;
                let definition = EffectRequest::parse(json)
                    .map_err(|error| coded_error(Code::EFFECT_ERROR, error))?;
                let pending = gpu
                    .renderer
                    .compile_effect(definition)
                    .map_err(|diagnostics| diagnostics_to_js(Code::EFFECT_ERROR, &diagnostics))?;
                Ok(wasm_bindgen_futures::future_to_promise(async move {
                    let compiled = pending.compiled().await.map_err(|diagnostics| {
                        diagnostics_to_js(Code::EFFECT_ERROR, &diagnostics)
                    })?;
                    Ok(WebCompiledEffect(CompiledKind::Gpu(Box::new(compiled))).into())
                }))
            }
            Backend::Cpu(_) => CpuState::compile_effect(json),
        }
    }

    /// Adds an effect [`Self::compile_effect`] compiled on this binding and returns its
    /// `id@version`. The compiled effect is consumed either way.
    ///
    /// # Errors
    /// Throws `EFFECT_ERROR` for an effect compiled by another binding, one registered while it
    /// compiled, or a full registry.
    #[wasm_bindgen(js_name = registerCompiledEffect)]
    #[allow(clippy::needless_pass_by_value)] // The compiled effect moves into the registry.
    pub fn register_compiled_effect(
        &mut self,
        compiled: WebCompiledEffect,
    ) -> Result<String, JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                gpu.ensure_device()?;
                let CompiledKind::Gpu(compiled) = compiled.0 else {
                    return Err(coded_error(
                        Code::EFFECT_ERROR,
                        format!(
                            "effect {} was compiled by a CPU renderer; compile it on this renderer",
                            compiled.id()
                        ),
                    ));
                };
                let id = gpu
                    .renderer
                    .register_compiled(*compiled)
                    .map_err(|diagnostics| diagnostics_to_js(Code::EFFECT_ERROR, &diagnostics))?;
                Ok(format!("{}@{}", id.as_str(), id.version()))
            }
            Backend::Cpu(cpu) => cpu.register_compiled_effect(compiled),
        }
    }

    /// Compiles the next built-in effect of the loaded project that has not been drawn yet, for a
    /// host with time to spare. Resolves to whether it found one, once the device has compiled it;
    /// always `false` on the CPU renderer and after the device is lost. The binding stays usable
    /// meanwhile. An effect that does not compile is reported by the frame that draws it.
    #[wasm_bindgen(js_name = prepareNextEffect)]
    pub fn prepare_next_effect(&mut self) -> web_sys::js_sys::Promise {
        let pending = match &self.backend {
            Backend::Gpu(gpu) if gpu.ensure_device().is_ok() => {
                std::iter::from_fn(|| self.effects_to_prepare.pop())
                    .find_map(|effect| gpu.renderer.prepare_effect(&effect))
            }
            _ => None,
        };
        wasm_bindgen_futures::future_to_promise(async move {
            let found = pending.is_some();
            if let Some(pending) = pending {
                pending.settled().await;
            }
            Ok(JsValue::from_bool(found))
        })
    }

    /// The registered runtime effects the loaded project can draw, as `id@version` strings,
    /// sorted; empty without a project. Built-ins are not listed.
    #[wasm_bindgen(js_name = projectRuntimeEffects)]
    #[must_use]
    pub fn project_runtime_effects(&self) -> Vec<String> {
        let Some(project) = self.project.as_ref() else {
            return Vec::new();
        };
        match &self.backend {
            Backend::Gpu(gpu) => project
                .effects()
                .into_iter()
                .filter_map(|(id, version)| gpu.renderer.project_effect_id(id, version))
                .filter(|id| !gpu.renderer.is_builtin_effect(id))
                .map(|id| format!("{}@{}", id.as_str(), id.version()))
                .collect(),
            Backend::Cpu(cpu) => cpu.project_runtime_effects(project),
        }
    }

    /// Releases one compiled runtime effect by exact identity and version.
    #[wasm_bindgen(js_name = unregisterEffect)]
    pub fn unregister_effect(&mut self, id: String, version: u32) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.renderer.unregister_effect(&EffectId::new(id, version)),
            Backend::Cpu(cpu) => cpu.unregister_effect(id, version),
        }
    }

    /// Releases every host-registered runtime effect.
    #[wasm_bindgen(js_name = clearEffects)]
    pub fn clear_effects(&mut self) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.renderer.clear_effects(),
            Backend::Cpu(cpu) => cpu.clear_effects(),
        }
    }

    /// Returns the engine-owned effect and transition authoring catalog.
    #[wasm_bindgen(js_name = builtinCatalog)]
    #[allow(clippy::unused_self)] // An instance method in the JS API.
    pub fn builtin_catalog(&self) -> String {
        builtin_catalog_json()
    }

    /// Parses and uploads one `.cube` 3D LUT resource.
    #[wasm_bindgen(js_name = registerLut3d)]
    pub fn register_lut_3d(&mut self, id: String, cube: &str) -> Result<(), JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                gpu.ensure_device()?;
                let data = Lut3dData::from_cube(cube).map_err(|error| typed_error(&error))?;
                gpu.renderer
                    .register_lut3d(id, &data)
                    .map_err(|error| typed_error(&error))
            }
            Backend::Cpu(cpu) => cpu.register_lut_3d(id, cube),
        }
    }

    /// Releases one uploaded external effect resource.
    #[wasm_bindgen(js_name = unregisterEffectResource)]
    pub fn unregister_effect_resource(&mut self, id: &str) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.renderer.unregister_effect_resource(id),
            Backend::Cpu(cpu) => cpu.renderer.unregister_effect_resource(id),
        }
    }

    /// Releases every uploaded external effect resource.
    #[wasm_bindgen(js_name = clearEffectResources)]
    pub fn clear_effect_resources(&mut self) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.renderer.clear_effect_resources(),
            Backend::Cpu(cpu) => cpu.renderer.clear_effect_resources(),
        }
    }

    /// Uploads a decoded browser frame as [`Self::upload_presented_video_frame`] does, upright,
    /// fitted to the loaded project's size (or the frame's display size with no project), under
    /// `source_id` at `media_time_ticks`.
    ///
    /// Takes ownership of `frame` and always closes it. HDR frames are refused.
    #[wasm_bindgen(js_name = uploadVideoFrame)]
    #[allow(clippy::needless_pass_by_value)] // The API takes ownership and closes the frame.
    pub fn upload_video_frame(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        frame: web_sys::VideoFrame,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let fit = self
            .project
            .as_ref()
            .map_or_else(
                || RenderSize::new(frame.display_width(), frame.display_height()),
                |project| {
                    let settings = &project.project().settings;
                    RenderSize::new(settings.width, settings.height)
                },
            )
            .map_err(|error| typed_error(&error))
            .and_then(|canvas| source_fit(self.project.as_ref(), &source_id, canvas, reduction));
        let fit = match fit {
            Ok(fit) => fit,
            Err(error) => {
                frame.close();
                return Err(error);
            }
        };
        let declared = self.declared_color(&source_id);
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_inner(
                source_id,
                media_time_ticks,
                PresentedImage::Frame(frame),
                declared,
                fit,
                Orientation::UPRIGHT,
                false,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => {
                let size = (frame.display_width(), frame.display_height());
                let result = cpu.upload_image_source(
                    &source_id,
                    media_time_ticks,
                    frame.as_ref(),
                    size,
                    declared,
                    fit,
                    Orientation::UPRIGHT,
                    &mut self.source_uploads,
                );
                frame.close();
                result
            }
        }
    }

    /// Imports a decoded `VideoFrame` without a CPU readback, then applies contain placement,
    /// rotation, filtering, and alpha premultiplication in a GPU pass. The frame is mirrored
    /// left to right when `mirror` is set, then turned clockwise by `rotation_degrees`.
    ///
    /// `reduction` stores the picture that many times smaller than the output, as `frameNeeds`
    /// says it may be: 1 (the default), 2, 4, 8 or 16. It is never stored smaller than the
    /// loaded project allows.
    ///
    /// The frame is drawn on a reused 2D canvas first: browser WebGPU copies the canvas, WebGL2 a
    /// bitmap of it.
    ///
    /// Both paths use the page's own color conversion, so an HDR frame (PQ or HLG, by the
    /// project's declared color for the source, else the frame's `colorSpace`) is refused with
    /// `INVALID_INPUT`; send its planes to [`Self::upload_yuv_frame`] instead.
    #[wasm_bindgen(js_name = uploadPresentedVideoFrame)]
    // Takes ownership and closes the frame; the arguments mirror the JS call.
    #[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
    pub fn upload_presented_video_frame(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        frame: web_sys::VideoFrame,
        output_width: u32,
        output_height: u32,
        rotation_degrees: u32,
        mirror: bool,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let placement = presented_placement(output_width, output_height, rotation_degrees, mirror)
            .and_then(|(canvas, orientation)| {
                let fit = source_fit(self.project.as_ref(), &source_id, canvas, reduction)?;
                Ok((fit, orientation))
            });
        let (fit, orientation) = match placement {
            Ok(placement) => placement,
            Err(error) => {
                frame.close();
                return Err(error);
            }
        };
        let declared = self.declared_color(&source_id);
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_inner(
                source_id,
                media_time_ticks,
                PresentedImage::Frame(frame),
                declared,
                fit,
                orientation,
                false,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => {
                let size = (frame.display_width(), frame.display_height());
                let result = cpu.upload_image_source(
                    &source_id,
                    media_time_ticks,
                    frame.as_ref(),
                    size,
                    declared,
                    fit,
                    orientation,
                    &mut self.source_uploads,
                );
                frame.close();
                result
            }
        }
    }

    /// [`Self::upload_presented_video_frame`] for a bitmap from
    /// `createImageBitmap(frame, { premultiplyAlpha: "none" })`, which skips the canvas draw.
    /// Always closes `bitmap`; HDR sources are refused.
    #[wasm_bindgen(js_name = uploadPresentedImageBitmap)]
    #[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
    pub fn upload_presented_image_bitmap(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        bitmap: web_sys::ImageBitmap,
        output_width: u32,
        output_height: u32,
        rotation_degrees: u32,
        mirror: bool,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let placement = presented_placement(output_width, output_height, rotation_degrees, mirror)
            .and_then(|(canvas, orientation)| {
                let fit = source_fit(self.project.as_ref(), &source_id, canvas, reduction)?;
                Ok((fit, orientation))
            });
        let (fit, orientation) = match placement {
            Ok(placement) => placement,
            Err(error) => {
                bitmap.close();
                return Err(error);
            }
        };
        let declared = self.declared_color(&source_id);
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_inner(
                source_id,
                media_time_ticks,
                PresentedImage::Bitmap(bitmap),
                declared,
                fit,
                orientation,
                false,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => {
                let size = (bitmap.width(), bitmap.height());
                let result = cpu.upload_image_source(
                    &source_id,
                    media_time_ticks,
                    bitmap.as_ref(),
                    size,
                    declared,
                    fit,
                    orientation,
                    &mut self.source_uploads,
                );
                bitmap.close();
                result
            }
        }
    }

    /// [`Self::upload_presented_video_frame`] for a frame the engine should convert from planes
    /// (HDR, or declared color) but the browser decodes only without planes. The browser's
    /// conversion (and tone mapping) imports it, drawn as SDR BT.709.
    ///
    /// The stored frame is then degraded: `renderAt` lists its source in `degradedSources` while
    /// a frame draws it, and an export frame that draws it is refused with
    /// `PLANAR_DECODE_UNAVAILABLE`, so browser and native exports never differ by the browser's
    /// conversion. Uploading the same frame again in any other way replaces it. Always closes
    /// `frame`.
    #[wasm_bindgen(js_name = uploadDegradedVideoFrame)]
    #[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
    pub fn upload_degraded_video_frame(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        frame: web_sys::VideoFrame,
        output_width: u32,
        output_height: u32,
        rotation_degrees: u32,
        mirror: bool,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let declared = self.declared_color(&source_id);
        let Backend::Gpu(gpu) = &mut self.backend else {
            frame.close();
            return Err(invalid_state(
                "uploadDegradedVideoFrame requires a GPU renderer",
            ));
        };
        let image = PresentedImage::Frame(frame);
        let placement = presented_placement(output_width, output_height, rotation_degrees, mirror)
            .and_then(|(canvas, orientation)| {
                let fit = source_fit(self.project.as_ref(), &source_id, canvas, reduction)?;
                Ok((fit, orientation))
            });
        let (fit, orientation) = match placement {
            Ok(placement) => placement,
            Err(error) => {
                image.close();
                return Err(error);
            }
        };
        gpu.upload_presented_inner(
            source_id,
            media_time_ticks,
            image,
            declared,
            fit,
            orientation,
            true,
            &mut self.source_uploads,
        )
    }

    /// Uploads planar YCbCr samples from `VideoFrame.copyTo` and converts them under the project's
    /// color pipeline (preserving HDR PQ/HLG input).
    ///
    /// - `format`: `WebCodecs` pixel format (`I420`, `I422`, `I444` at 8/10/12 bits, optional
    ///   alpha `A`, or `NV12`; >8-bit samples are low-bit 16-bit words).
    /// - `layout`: `[offset, stride]` per plane; `visible`: `[x, y, width, height]`.
    /// - `color`: color metadata as project JSON; `chroma_siting`: `left`, `center`, `top-left`,
    ///   or `unspecified`.
    /// - `display_width` / `display_height`: pre-rotation display size (defines PAR); `mirror`
    ///   applies before clockwise `rotation_degrees`.
    ///
    /// # Errors
    /// Rejects with `INVALID_INPUT` for an unknown format or chroma siting, out-of-bounds plane
    /// layout, invalid size or rotation, or HDR input refused by the project's color pipeline.
    #[wasm_bindgen(js_name = uploadYuvFrame)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_yuv_frame(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        format: &str,
        coded_width: u32,
        coded_height: u32,
        data: Vec<u8>,
        layout: &[u32],
        visible: &[u32],
        display_width: u32,
        display_height: u32,
        color: &str,
        chroma_siting: &str,
        output_width: u32,
        output_height: u32,
        rotation_degrees: u32,
        mirror: bool,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        if let Backend::Gpu(gpu) = &self.backend {
            gpu.ensure_device()?;
        }
        let chroma_siting = chroma_siting_named(chroma_siting)?;
        let yuv_format = webcodecs_yuv_format(format)?;
        let color: ColorMetadata = serde_json::from_str(color)
            .map_err(|error| invalid_input(format!("invalid frame color metadata: {error}")))?;
        let plane_count = yuv_format.color_plane_count();
        if layout.len() != yuv_format.plane_count() * 2 || visible.len() != 4 {
            return Err(invalid_input("YUV frame layout does not match its format"));
        }
        let planes = yuv_plane_bounds(
            yuv_format,
            plane_count,
            coded_width,
            coded_height,
            data.len(),
            layout,
        )?;
        let coded =
            RenderSize::new(coded_width, coded_height).map_err(|error| typed_error(&error))?;
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        let fit = source_fit(self.project.as_ref(), &source_id, canvas, reduction)?;
        let sample_aspect_ratio = alpha2_media::SampleAspectRatio::of_display(
            (visible[2], visible[3]),
            (display_width, display_height),
        )
        .ok_or_else(|| {
            invalid_input(format!(
                "YUV frame shows its {}x{} picture at {display_width}x{display_height}",
                visible[2], visible[3]
            ))
        })?;
        let orientation = Orientation {
            rotation: rotation_from_degrees(rotation_degrees)?,
            mirror,
        };
        let policy = self.project.as_ref().map_or_else(
            || alpha2_engine::color_policy(&alpha2_model::ColorPipeline::default()),
            |project| alpha2_engine::color_policy(&project.project().settings.color),
        );
        if policy == alpha2_render::ColorPolicy::RejectHdr && alpha2_render::is_hdr(color) {
            return Err(invalid_input(format!(
                "the project refuses HDR sources (its color pipeline's hdr is \"reject\"): {source_id}"
            )));
        }
        let presentation = fit.stored(SourcePresentation {
            visible_rect: Rect {
                x: visible[0],
                y: visible[1],
                width: visible[2],
                height: visible[3],
            },
            orientation,
            sample_aspect_ratio: (sample_aspect_ratio.num, sample_aspect_ratio.den),
            chroma_siting,
            ..SourcePresentation::identity(coded)
        });
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_yuv_frame(
                source_id,
                media_time_ticks,
                yuv_format,
                coded,
                &data,
                planes,
                color,
                presentation,
                policy,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_yuv_frame(
                &source_id,
                media_time_ticks,
                yuv_format,
                coded,
                data,
                planes,
                color,
                presentation,
                policy,
                &mut self.source_uploads,
            ),
        }
    }

    /// Uploads RGBA8 pixels at their own size and presents them into the output as the engine
    /// presents every source (contained, on the GPU), so a page never scales a source itself.
    /// `premultiplied` says whether color is already multiplied by alpha. Extension providers'
    /// frames arrive this way.
    #[wasm_bindgen(js_name = uploadPresentedRgbaFrame)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_presented_rgba_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        premultiplied: bool,
        output_width: u32,
        output_height: u32,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        let fit = source_fit(self.project.as_ref(), source_id, canvas, reduction)?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_pixels(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                PresentedPixels::Rgba8 {
                    pixels: &pixels,
                    premultiplied,
                },
                fit,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_presented_rgba(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                pixels,
                premultiplied,
                fit,
                &mut self.source_uploads,
            ),
        }
    }

    /// Like [`Self::upload_presented_rgba_frame`], for premultiplied linear-light RGBA half
    /// floats (as bits) in BT.709 primaries, as `OpenEXR` sources arrive. Values outside
    /// `0.0..=1.0` are kept as far as the intermediate format allows.
    #[wasm_bindgen(js_name = uploadPresentedLinearFrame)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_presented_linear_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        width: u32,
        height: u32,
        pixels: &[u16],
        output_width: u32,
        output_height: u32,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        let fit = source_fit(self.project.as_ref(), source_id, canvas, reduction)?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_pixels(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                PresentedPixels::Linear(pixels),
                fit,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_presented_linear(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                pixels,
                fit,
                &mut self.source_uploads,
            ),
        }
    }

    /// Like [`Self::upload_presented_linear_frame`], for a still shown at every time.
    #[wasm_bindgen(js_name = uploadPresentedLinearImage)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_presented_linear_image(
        &mut self,
        source_id: &str,
        width: u32,
        height: u32,
        pixels: &[u16],
        output_width: u32,
        output_height: u32,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        let fit = source_fit(self.project.as_ref(), source_id, canvas, reduction)?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_pixels(
                source_id,
                None,
                width,
                height,
                PresentedPixels::Linear(pixels),
                fit,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_presented_linear(
                source_id,
                None,
                width,
                height,
                pixels,
                fit,
                &mut self.source_uploads,
            ),
        }
    }

    /// Like [`Self::upload_presented_rgba_frame`], for a still shown at every time.
    #[wasm_bindgen(js_name = uploadPresentedRgbaImage)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_presented_rgba_image(
        &mut self,
        source_id: &str,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        premultiplied: bool,
        output_width: u32,
        output_height: u32,
        reduction: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        let fit = source_fit(self.project.as_ref(), source_id, canvas, reduction)?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_presented_pixels(
                source_id,
                None,
                width,
                height,
                PresentedPixels::Rgba8 {
                    pixels: &pixels,
                    premultiplied,
                },
                fit,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_presented_rgba(
                source_id,
                None,
                width,
                height,
                pixels,
                premultiplied,
                fit,
                &mut self.source_uploads,
            ),
        }
    }

    /// Whether the loaded project declares `source_id` an HDR (PQ or HLG) source, whose frames
    /// must go through [`Self::upload_yuv_frame`].
    #[wasm_bindgen(js_name = hdrSource)]
    #[must_use]
    pub fn hdr_source(&self, source_id: &str) -> bool {
        self.declared_color(source_id)
            .is_some_and(alpha2_render::is_hdr)
    }

    /// The color metadata the loaded project declares for `source_id`, as JSON, or `undefined`.
    #[wasm_bindgen(js_name = sourceColorMetadata)]
    #[must_use]
    pub fn source_color_metadata(&self, source_id: &str) -> Option<String> {
        self.declared_color(source_id)
            .and_then(|color| serde_json::to_string(&color).ok())
    }

    /// Uploads tightly packed premultiplied RGBA8 pixels. Used by WebGL2, whose wgpu backend
    /// cannot import a `VideoFrame` directly.
    #[wasm_bindgen(js_name = uploadRgbaFrame)]
    pub fn upload_rgba_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<JsValue, JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_raw_rgba(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                pixels,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_raw_rgba(
                source_id,
                Some(media_time_ticks),
                width,
                height,
                pixels,
                &mut self.source_uploads,
            ),
        }
    }

    /// Uploads one time-independent still image, kept until its generation is released.
    #[wasm_bindgen(js_name = uploadRgbaImage)]
    pub fn upload_rgba_image(
        &mut self,
        source_id: &str,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<JsValue, JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_raw_rgba(
                source_id,
                None,
                width,
                height,
                pixels,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_raw_rgba(
                source_id,
                None,
                width,
                height,
                pixels,
                &mut self.source_uploads,
            ),
        }
    }

    /// Uploads a premultiplied RGBA8 picture that lies unscaled in the middle of an otherwise
    /// transparent canvas, at `media_time_ticks` or, without one, for every time. What reaches
    /// over the canvas is cut off.
    #[wasm_bindgen(js_name = uploadPlacedRgba)]
    #[allow(clippy::too_many_arguments)]
    pub fn upload_placed_rgba(
        &mut self,
        source_id: &str,
        media_time_ticks: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u8],
        output_width: u32,
        output_height: u32,
    ) -> Result<JsValue, JsValue> {
        let canvas =
            RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.upload_placed_rgba(
                source_id,
                media_time_ticks,
                width,
                height,
                pixels,
                canvas,
                &mut self.source_uploads,
            ),
            Backend::Cpu(cpu) => cpu.upload_placed_rgba(
                source_id,
                media_time_ticks,
                width,
                height,
                pixels,
                canvas,
                &mut self.source_uploads,
            ),
        }
    }

    /// Aliases a new exact source-time request to an already uploaded frame. Returns `false`
    /// when no frame is stored at the existing time.
    ///
    /// # Errors
    /// Refuses with `RESOURCE_LIMIT` an alias that would push the held frame's sources over the
    /// limit for one frame (see `holdFrame`).
    #[wasm_bindgen(js_name = aliasVideoFrame)]
    pub fn alias_video_frame(
        &mut self,
        source_id: &str,
        existing_media_time_ticks: i64,
        requested_media_time_ticks: i64,
    ) -> Result<bool, JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                let aliased = gpu
                    .frames
                    .alias(
                        &(source_id.to_owned(), existing_media_time_ticks),
                        (source_id.to_owned(), requested_media_time_ticks),
                    )
                    .map_err(working_set_refusal)?;
                if aliased {
                    self.physical_source_reuses = self.physical_source_reuses.saturating_add(1);
                }
                Ok(aliased)
            }
            Backend::Cpu(cpu) => cpu.alias_video_frame(
                source_id,
                existing_media_time_ticks,
                requested_media_time_ticks,
                &mut self.physical_source_reuses,
            ),
        }
    }

    /// Makes the frame kept at `following_media_time_ticks` the frame after the one kept at
    /// `media_time_ticks`, which a clip that mixes frames draws with it. The two frames are
    /// presented at `presented_at_ticks` and `at_ticks` of source time. Upload the following
    /// frame at its own presentation time first; both keys then share it. Returns `false`,
    /// changing nothing, when either time holds no frame.
    ///
    /// # Errors
    /// Refuses with `RESOURCE_LIMIT` a frame that would push the held frame's sources over the
    /// limit for one frame (see `holdFrame`).
    #[wasm_bindgen(js_name = followVideoFrame)]
    pub fn follow_video_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        following_media_time_ticks: i64,
        presented_at_ticks: i64,
        at_ticks: i64,
    ) -> Result<bool, JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu
                .frames
                .alias_following(
                    (
                        &(source_id.to_owned(), following_media_time_ticks),
                        KeptFrame::Presented,
                    ),
                    (source_id.to_owned(), media_time_ticks),
                    FramePair {
                        presented_at: presented_at_ticks,
                        at: at_ticks,
                    },
                )
                .map_err(working_set_refusal),
            Backend::Cpu(cpu) => cpu.follow_video_frame(
                source_id,
                media_time_ticks,
                following_media_time_ticks,
                presented_at_ticks,
                at_ticks,
            ),
        }
    }

    /// Records that no frame follows the one kept at `media_time_ticks`: it is its source's
    /// last, or the host has none to give. A clip that mixes frames then shows that frame alone.
    /// Returns `false` when the time holds no frame.
    #[wasm_bindgen(js_name = holdVideoFrame)]
    pub fn hold_video_frame(&mut self, source_id: &str, media_time_ticks: i64) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu
                .frames
                .set_last((source_id.to_owned(), media_time_ticks)),
            Backend::Cpu(cpu) => cpu
                .frames
                .set_last((source_id.to_owned(), media_time_ticks)),
        }
    }

    /// Releases an uploaded source texture after decode-cache eviction.
    #[wasm_bindgen(js_name = releaseFrame)]
    pub fn release_frame(&mut self, source_id: &str, media_time_ticks: i64) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.remove(source_id, media_time_ticks),
            Backend::Cpu(cpu) => cpu.frames.remove(source_id, media_time_ticks),
        }
    }

    /// Releases exactly one uploaded generation, leaving any newer texture under the same
    /// source and timestamp.
    #[wasm_bindgen(js_name = releaseFrameGeneration)]
    pub fn release_frame_generation(&mut self, generation: u64) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.release_generation(generation),
            Backend::Cpu(cpu) => cpu.frames.release_generation(generation),
        }
    }

    /// Whether the still `sourceId` is still the upload `generation` names. The store evicts
    /// stills on its own, so a host checks before skipping a re-upload.
    #[wasm_bindgen(js_name = holdsImage)]
    pub fn holds_image(&self, source_id: &str, generation: u64) -> bool {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.frames.holds_image(source_id, generation),
            Backend::Cpu(cpu) => cpu.frames.holds_image(source_id, generation),
        }
    }

    /// Releases every uploaded frame and the still of one source whose media changed under the
    /// same ID and locator. Retired generations stay until released.
    #[wasm_bindgen(js_name = releaseSourceFrames)]
    pub fn release_source_frames(&mut self, source_id: &str) -> bool {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.release_source(source_id),
            Backend::Cpu(cpu) => cpu.frames.release_source(source_id),
        }
    }

    /// Releases all uploaded video frames, images, and retired generations.
    #[wasm_bindgen(js_name = clearFrames)]
    pub fn clear_frames(&mut self) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.clear(),
            Backend::Cpu(cpu) => cpu.frames.clear(),
        }
    }

    /// Sets the cache budget for live, image, and retired generations (default 1 GiB on GPU,
    /// 256 MiB on CPU); aliases count once and the oldest generations go first. A new frame
    /// larger than the budget is kept alone.
    ///
    /// The budget bounds what is kept beyond the frame being made: that frame's own sources are
    /// held until it is drawn and may pass it, up to the limit for one frame (see `holdFrame`).
    #[wasm_bindgen(js_name = setUploadedFrameBudget)]
    pub fn set_uploaded_frame_budget(&mut self, bytes: f64) -> Result<(), JsValue> {
        if !(bytes.is_finite() && bytes >= 0.0) {
            return Err(invalid_input(
                "the uploaded frame budget must be a non-negative number",
            ));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Checked above.
        let budget = bytes as u64;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.set_video_byte_budget(budget),
            Backend::Cpu(cpu) => cpu.frames.set_video_byte_budget(budget),
        }
        Ok(())
    }

    /// Lets rendered results (each clip's finished picture and the frame) use up to `bytes` of
    /// memory for reuse when a frame repeats; zero (the default) disables it. Only results
    /// from reused uploads hit: a still, or a frame uploaded once and drawn at several times.
    ///
    /// # Errors
    /// Rejects a negative or non-finite budget.
    #[wasm_bindgen(js_name = setResultCacheBudget)]
    pub fn set_result_cache_budget(&mut self, bytes: f64) -> Result<(), JsValue> {
        if !(bytes.is_finite() && bytes >= 0.0) {
            return Err(invalid_input(
                "the result cache budget must be a non-negative number",
            ));
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // Checked above.
        let budget = bytes as u64;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.renderer.set_result_cache_budget(budget),
            Backend::Cpu(cpu) => cpu.renderer.set_result_cache_budget(budget),
        }
        Ok(())
    }

    /// Releases `source_id`'s video frames older than `media_time_ticks`, a time on that
    /// source's own timeline. A source two clips read at different times is trimmed only below
    /// what both need.
    #[wasm_bindgen(js_name = trimFramesBefore)]
    pub fn trim_frames_before(&mut self, source_id: &str, media_time_ticks: i64) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.frames.trim_before(source_id, media_time_ticks),
            Backend::Cpu(cpu) => cpu.frames.trim_before(source_id, media_time_ticks),
        }
    }

    /// Returns replaced generations still awaiting explicit release.
    #[wasm_bindgen(getter, js_name = retiredFrameCount)]
    pub fn retired_frame_count(&self) -> usize {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.frames.retired_len(),
            Backend::Cpu(cpu) => cpu.frames.retired_len(),
        }
    }

    /// Returns the number of browser frames currently retained by the binding.
    #[wasm_bindgen(getter, js_name = uploadedFrameCount)]
    pub fn uploaded_frame_count(&self) -> usize {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.frames.len(),
            Backend::Cpu(cpu) => cpu.frames.len(),
        }
    }

    /// Returns texture or picture bytes retained by uploaded source generations.
    #[wasm_bindgen(getter, js_name = uploadedFrameBytes)]
    pub fn uploaded_frame_bytes(&self) -> u64 {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.frames.retained_bytes(UploadedTexture::retained_bytes),
            Backend::Cpu(cpu) => cpu
                .frames
                .retained_bytes(crate::cpu_backend::CpuFrame::retained_bytes),
        }
    }

    /// Whether decoded `VideoFrame`s can be imported without CPU copies. Both backends can,
    /// directly or through a canvas bitmap (see `uploadPresentedVideoFrame`).
    #[wasm_bindgen(getter, js_name = supportsExternalVideoFrame)]
    #[allow(clippy::unused_self, clippy::missing_const_for_fn)] // A JS getter.
    pub fn supports_external_video_frame(&self) -> bool {
        true
    }

    /// Destroys memory kept only for reuse (idle pooled textures and buffers, kept graph
    /// results) so the browser frees it now rather than at garbage collection, and returns the
    /// bytes destroyed. Nothing a render or readback holds is released. An export calls it
    /// when its byte budget stops it submitting.
    #[wasm_bindgen(js_name = releaseIdleMemory)]
    #[allow(clippy::cast_precision_loss)] // Byte counts stay far below 2^53.
    pub fn release_idle_memory(&self) -> f64 {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.renderer.release_idle_memory() as f64,
            Backend::Cpu(cpu) => cpu.renderer.release_idle_memory() as f64,
        }
    }

    /// Whether the owning worker must recreate this binding: its device or context was lost,
    /// or the GPU stopped running work, after which every readback is refused. A frame the GPU
    /// rejected with an error is not a loss; the binding renders on. Always `false` on the CPU.
    #[wasm_bindgen(getter, js_name = deviceLost)]
    pub fn device_lost(&self) -> bool {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.device_lost(),
            Backend::Cpu(_) => false,
        }
    }

    /// After a loss ([`Self::device_lost`]), what the renderer's submission times say about it,
    /// as JSON `{ hung, gpuMs, measured, submissions, watchdogMs, timeTicks, frameIndex, effects,
    /// predictedMs }`; `gpuMs` is an upper bound unless `measured`. `hung` means a recent
    /// submission ran at least half the GPU watchdog, or `submissions` completed together did and
    /// ran more than twice their predicted time, so the loss was most likely this work's and
    /// rerunning it would stop the GPU again; the other fields describe that submission, else the
    /// longest. `undefined` before any loss and on the CPU renderer.
    #[wasm_bindgen(getter, js_name = lossReport)]
    pub fn loss_report(&self) -> Option<String> {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.loss_report(),
            Backend::Cpu(_) => None,
        }
    }

    /// Reconfigures the presentation surface after the host changes its canvas size.
    #[wasm_bindgen(js_name = resizeSurface)]
    pub fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.resize_surface(width, height),
            Backend::Cpu(cpu) => cpu.resize_surface(width, height),
        }
    }

    /// The shared capability report JSON (`alpha2-capabilities`) with runtime `browser`.
    /// `decode` and `encode` are `null` for the page to fill; `features` names only
    /// `renderer.gpu`, `renderer.cpu`, `effects.runtime`, and on WebGL2
    /// `uploads.webgl2-bitmap` (unavailable where frames upload as CPU pixels).
    ///
    /// # Errors
    /// Returns an error if the report cannot be serialized, or on WebGL2 when the upload probe
    /// throws.
    #[wasm_bindgen(js_name = capabilityReport)]
    pub fn capability_report(&self) -> Result<String, JsValue> {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.capability_report(),
            Backend::Cpu(cpu) => cpu.capability_report(),
        }
    }

    /// How frames rendered since the last call were split into GPU submissions to stay under
    /// the watchdog budget, as JSON `{ frames, splitFrames, maxPerFrame, maxPredictedMs,
    /// overBudget }` (the native host's `performance.gpuSubmissions`). Resets the counts.
    ///
    /// # Errors
    /// Returns `INVALID_STATE` on the CPU renderer.
    #[wasm_bindgen(js_name = takeGpuSubmissionStats)]
    pub fn take_gpu_submission_stats(&self) -> Result<String, JsValue> {
        match &self.backend {
            Backend::Gpu(gpu) => Ok(gpu.take_gpu_submission_stats()),
            Backend::Cpu(_) => Err(invalid_state(
                "takeGpuSubmissionStats requires a GPU renderer",
            )),
        }
    }

    /// Returns a JSON snapshot suitable for browser developer tooling.
    #[wasm_bindgen(js_name = diagnostics)]
    pub fn diagnostics(&self) -> Result<String, JsValue> {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.diagnostics(self.source_uploads, self.physical_source_reuses),
            Backend::Cpu(cpu) => cpu.diagnostics(self.source_uploads, self.physical_source_reuses),
        }
    }

    /// Draws an uploaded frame to the configured worker canvas.
    ///
    /// # Errors
    /// Returns `INVALID_STATE` on the CPU renderer, `MISSING_INPUT` when absent, or a GPU error.
    #[wasm_bindgen(js_name = presentUploadedFrame)]
    pub fn present_uploaded_frame(
        &self,
        source_id: &str,
        media_time_ticks: i64,
    ) -> Result<(), JsValue> {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.present_uploaded_frame(source_id, media_time_ticks),
            Backend::Cpu(_) => Err(invalid_state(
                "presentUploadedFrame requires a GPU renderer",
            )),
        }
    }

    /// Enables or disables per-pass GPU/CPU timing in `diagnostics()`. Off by default because
    /// it reads a clock per pass and allocates GPU timestamp resources. No-op on the CPU renderer.
    #[wasm_bindgen(js_name = setPassTiming)]
    pub fn set_pass_timing(&self, enabled: bool) {
        if let Backend::Gpu(gpu) = &self.backend {
            gpu.renderer.set_pass_timing_enabled(enabled);
        }
    }

    /// Loads and validates a versioned project document.
    ///
    /// Uploaded frames and audio are kept for every source whose ID, locator, kind, provider and
    /// fingerprint are unchanged, so an edit needs no re-decode. Presentation frames are
    /// invalidated by a new canvas size or color pipeline (`settings.color`), or per source by
    /// new declared color (`color_metadata`). All audio is dropped when the project sample rate
    /// changes. Media that changes in a way the document does not show needs a new source ID.
    ///
    /// The audio mix starts fresh, as after `resetAudio`, except under `"continue-small-gaps"`
    /// (`setAudioContinuity`): there a project with the same audio graph (tracks, buses, routing,
    /// effects, clips with effects and which faders are animated) keeps every processor's state,
    /// unless an export runs or loudness was metered or normalized.
    ///
    /// Loading ends a running export (`endExport`), so its next step is refused.
    #[wasm_bindgen(js_name = loadProject)]
    pub fn load_project(&mut self, json: &str) -> Result<(), JsValue> {
        self.show(ValidProject::from_json(json).map_err(|error| typed_error(&error))?)?;
        self.parts = None;
        Ok(())
    }

    /// `loadProject` for a project in parts (a `ProjectUpdate` of `alpha2/project-parts`): the
    /// parts the last `syncProject` used need not be sent again. The outcome is that of
    /// `loadProject` with the complete text. `loadProject` forgets every part.
    ///
    /// # Errors
    /// `INVALID_INPUT` for a part that is neither sent nor held or does not fit, and for a project
    /// that does not load. The project shown and the held parts stay.
    #[wasm_bindgen(js_name = syncProject)]
    pub fn sync_project(
        &mut self,
        #[wasm_bindgen(
            unchecked_param_type = "{ readonly project: string; readonly leftOut: string; readonly parts: readonly { readonly key: number; readonly json: string; readonly leftOut?: string }[] }"
        )]
        update: &JsValue,
    ) -> Result<(), JsValue> {
        let parts = crate::project_update::load_update(self.parts.as_ref(), update)?;
        self.show(parts.project().clone())?;
        self.parts = Some(parts);
        Ok(())
    }

    fn show(&mut self, project: ValidProject) -> Result<(), JsValue> {
        let mut snapshot = EngineProject::of_valid_after(project, self.project.as_ref())
            .map_err(|error| typed_error(&error))?;
        if let Some(previous) = &self.project {
            snapshot.set_opaque_sources(kept_opaque_sources(previous, &snapshot));
        }
        let rebuilt = self.audio.prepare_for(&snapshot, self.exporter.is_some())?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.retain_frames_for_project(self.project.as_ref(), &snapshot),
            Backend::Cpu(cpu) => cpu.retain_frames_for_project(self.project.as_ref(), &snapshot),
        }
        self.audio
            .install(self.project.as_ref(), &snapshot, rebuilt);
        self.effects_to_prepare = match &self.backend {
            Backend::Gpu(gpu) => snapshot
                .effects()
                .into_iter()
                .filter_map(|(id, version)| gpu.renderer.project_effect_id(id, version))
                .collect(),
            Backend::Cpu(_) => Vec::new(),
        };
        self.project = Some(snapshot);
        self.reset_player();
        self.forget_export();
        Ok(())
    }

    /// States which sources have only pictures without alpha: a JSON object by source ID of the
    /// displayed shape, `{ width, height, pixelAspect?: [width, height] }`, replacing the last one.
    /// What a clip of such a source covers is then neither needed nor drawn. The drawn frames stay
    /// the same, so this may be called during an export. If a picture decoded for a need with
    /// `covers` has another shape than stated, state the sources without it and ask for the needs
    /// again before drawing. Kept over `loadProject` for unchanged sources.
    #[wasm_bindgen(js_name = setOpaqueSources)]
    pub fn set_opaque_sources(&mut self, sources_json: &str) -> Result<(), JsValue> {
        let sources = parse_opaque_sources(sources_json)?;
        self.project
            .as_mut()
            .ok_or_else(|| invalid_state("no project is loaded"))?
            .set_opaque_sources(sources);
        Ok(())
    }

    /// How many sources of the last `setOpaqueSources` still hold: `loadProject` drops those that
    /// changed.
    #[wasm_bindgen(getter, js_name = opaqueSourceCount)]
    #[must_use]
    pub fn opaque_source_count(&self) -> usize {
        self.project
            .as_ref()
            .map_or(0, |project| project.opaque_sources().len())
    }

    /// Uploads project-rate planar audio for one source, replacing overlapping windows and joining
    /// adjacent same-speaker windows.
    ///
    /// - `start_sample`: first sample index in the source at the project rate.
    /// - `layout`: 1 to 24 `FFmpeg` speaker names in plane order (`"UNK"` for unnamed), or a
    ///   channel count for `FFmpeg`'s default layout.
    /// - `samples`: concatenated planes; set `ends_source` when the upload reaches the source end.
    /// - `stream`: optional audio stream index from `audioNeeds` (isolated per stream).
    #[wasm_bindgen(js_name = uploadAudioBlock)]
    #[allow(clippy::too_many_arguments)] // The JS API's positional arguments.
    pub fn upload_audio_block(
        &mut self,
        source_id: &str,
        start_sample: i64,
        sample_rate: u32,
        layout: &JsValue,
        samples: &web_sys::js_sys::Float32Array,
        ends_source: Option<bool>,
        stream: Option<u32>,
    ) -> Result<(), JsValue> {
        self.audio.upload_block(
            source_id,
            start_sample,
            sample_rate,
            layout,
            samples,
            ends_source,
            stream,
        )
    }

    /// Drops one source's retained audio, every stream of it.
    #[wasm_bindgen(js_name = releaseAudioSource)]
    pub fn release_audio_source(&mut self, source_id: &str) -> bool {
        self.audio.release_source(source_id)
    }

    /// Drops every source's retained audio.
    #[wasm_bindgen(js_name = clearAudioSources)]
    pub fn clear_audio_sources(&mut self) {
        self.audio.clear_sources();
    }

    /// Total retained audio samples across every source, for host budgeting.
    #[wasm_bindgen(js_name = audioRetainedFrames)]
    pub fn audio_retained_frames(&self) -> u32 {
        self.audio.retained_frames()
    }

    /// Allocated audio sample bytes, including spare capacity.
    #[wasm_bindgen(js_name = audioRetainedBytes)]
    pub fn audio_retained_bytes(&self) -> u32 {
        self.audio.retained_bytes()
    }

    /// Half-open project-rate sample intervals of the windows of one source's `stream` (absent for
    /// the default one), most recently uploaded first, as JSON `[{startSample, endSample}]`. A host decodes only what these do not
    /// cover, since the store may have extended, replaced or dropped windows.
    #[wasm_bindgen(js_name = audioRetainedWindows)]
    pub fn audio_retained_windows(
        &self,
        source_id: &str,
        stream: Option<u32>,
    ) -> Result<String, JsValue> {
        self.audio.retained_windows(source_id, stream)
    }

    /// Discards `source_id`'s audio that ends before `ticks`, a time on that source's own
    /// timeline. A source two clips read at different times is trimmed only below what both
    /// need. Call it as playback moves on, a few seconds behind the earliest time still mixed.
    #[wasm_bindgen(js_name = trimAudioBefore)]
    pub fn trim_audio_before(&mut self, source_id: &str, ticks: i64) {
        self.audio.trim_before(source_id, ticks);
    }

    /// Chooses what `renderAudio` does, outside an export, with a block that does not start
    /// where the previous one ended.
    ///
    /// `"exact"` (default) resets and replays the settling history, mixing what a fresh
    /// renderer would. `"continue-small-gaps"` is for live preview: a jump of at most
    /// `audioMaxBlock` samples continues from the previous state, a longer one replays less than
    /// half of the history (what is left out is 122 dB down), and `loadProject` keeps the state of
    /// an unchanged audio graph, so its output is not reproducible. Exports are always exact.
    /// Changing the policy resets the audio, as `resetAudio` does.
    ///
    /// # Errors
    /// Rejects any other policy name (`INVALID_INPUT`, not fatal).
    #[wasm_bindgen(js_name = setAudioContinuity)]
    pub fn set_audio_continuity(&mut self, policy: &str) -> Result<(), JsValue> {
        self.audio.set_continuity(policy, self.exporter.is_some())
    }

    /// Clears every processor history after a seek or a transport stop.
    #[wasm_bindgen(js_name = resetAudio)]
    pub fn reset_audio(&mut self) {
        self.audio.reset();
    }

    /// Source intervals a host must decode before mixing a sample range, including
    /// interpolation neighbours, read-ahead, delay lines, and after a seek the settling history
    /// effect stages replay, as JSON `[{sourceId, stream?, startTicks, endTicks}]`. `stream` is
    /// set when clips play another audio stream than the default one (`audio.stream`). Tick values
    /// are strings to preserve the full i64 range.
    #[wasm_bindgen(js_name = audioNeeds)]
    pub fn audio_needs(&self, start_sample: i64, frames: u32) -> Result<String, JsValue> {
        self.audio
            .needs(self.project.as_ref(), start_sample, frames, false)
    }

    /// `audioNeeds` for a block that playback has yet to reach: without the settling history a
    /// seek there would replay.
    #[wasm_bindgen(js_name = audioNeedsAhead)]
    pub fn audio_needs_ahead(&self, start_sample: i64, frames: u32) -> Result<String, JsValue> {
        self.audio
            .needs(self.project.as_ref(), start_sample, frames, true)
    }

    /// The most samples per channel one `renderAudio` call mixes.
    #[wasm_bindgen(getter, js_name = audioMaxBlock)]
    #[allow(clippy::unused_self, clippy::missing_const_for_fn)] // A JS getter.
    pub fn audio_max_block(&self) -> u32 {
        u32::try_from(crate::AUDIO_BLOCK).unwrap_or(u32::MAX)
    }

    /// Mixes one project audio block of at most `audioMaxBlock` samples per channel and returns
    /// its planar samples, channels end to end. Missing sources are reported by
    /// `audioMissingSources`.
    ///
    /// # Errors
    /// Rejects (`INVALID_INPUT`, not fatal) more than `audioMaxBlock` frames.
    #[wasm_bindgen(js_name = renderAudio)]
    pub fn render_audio(
        &mut self,
        start_sample: i64,
        frames: u32,
        playing: bool,
    ) -> Result<Vec<f32>, JsValue> {
        self.audio
            .render(self.project.as_ref(), start_sample, frames, playing)
    }

    /// Starts (from empty) or stops measuring loudness of the mix before the master limiter,
    /// over subsequent `renderAudio` blocks. Starting removes the normalization gain so the mix
    /// is measured as authored; blocks with a missing source are not measured.
    ///
    /// # Errors
    /// Returns an error without an audio renderer.
    #[wasm_bindgen(js_name = setLoudnessMetering)]
    pub fn set_loudness_metering(&mut self, enabled: bool) -> Result<(), JsValue> {
        self.audio.set_loudness_metering(enabled)
    }

    /// The loudness measured since metering started as JSON (`LoudnessReport` in
    /// `alpha2/loudness`), or `null` while off. `limiterThreshold` (or `null`) is the master
    /// limiter it measured in front of, which `planLoudnessNormalization` keeps the mix under.
    #[wasm_bindgen(js_name = loudnessReport)]
    #[must_use]
    pub fn loudness_report(&self) -> String {
        self.audio.loudness_report()
    }

    /// Starts (from empty) or stops measuring loudness of the mix as written, after the master
    /// limiter, over subsequent `renderAudio` blocks. The normalization gain stays.
    ///
    /// # Errors
    /// Returns an error without an audio renderer.
    #[wasm_bindgen(js_name = setOutputLoudnessMetering)]
    pub fn set_output_loudness_metering(&mut self, enabled: bool) -> Result<(), JsValue> {
        self.audio.set_output_loudness_metering(enabled)
    }

    /// The loudness of the mix as written since output metering started, as JSON
    /// (`LoudnessReport` in `alpha2/loudness`, without `limiterThreshold`), or `null` while off.
    #[wasm_bindgen(js_name = outputLoudnessReport)]
    #[must_use]
    pub fn output_loudness_report(&self) -> String {
        self.audio.output_loudness_report()
    }

    /// Applies a static gain in dB after the master gain and before the limiter; zero or
    /// `setLoudnessMetering(true)` removes it. A normalized export sets the gain
    /// `planLoudnessNormalization` returns; it persists until set again.
    ///
    /// # Errors
    /// Returns an error without an audio renderer, or for a gain that is not finite or whose
    /// factor overflows a 32-bit float (`INVALID_INPUT`).
    #[wasm_bindgen(js_name = setNormalizationGainDb)]
    pub fn set_normalization_gain_db(&mut self, gain_db: f64) -> Result<(), JsValue> {
        self.audio.set_normalization_gain_db(gain_db)
    }

    /// Chooses the tracks and buses to read beside the mix: a JSON array of
    /// `{ "node": { "track": id } | { "bus": id }, "tap": "post_fader" | "pre_fader" }`, `tap`
    /// after the fader when absent. After the next `renderAudio`, `audioTapChannel` holds each
    /// tap's samples, sample for sample in line with the mix. Taps do not change the mix; an
    /// unmuted tapped track or bus is mixed whatever is soloed, and a muted one taps silence.
    /// Setting taps resets the audio renderer. They stay through an export and through project
    /// loads while the project has the tapped tracks and buses.
    ///
    /// # Errors
    /// Rejects (`INVALID_INPUT`, not fatal) JSON of another shape, a track or bus the project
    /// lacks and more than 32 taps; returns an error without a project.
    #[wasm_bindgen(js_name = setAudioTaps)]
    pub fn set_audio_taps(&mut self, taps: &str) -> Result<(), JsValue> {
        self.audio.set_taps(self.project.as_ref(), taps)
    }

    /// One channel of tap `index` from the most recent `renderAudio` call; empty for a tap or
    /// channel there is none of.
    #[wasm_bindgen(js_name = audioTapChannel)]
    #[must_use]
    pub fn audio_tap_channel(&self, index: u32, channel: u32) -> Vec<f32> {
        self.audio.tap_channel(index, channel)
    }

    /// Turns the measuring of levels on or off. Levels do not change the mix.
    #[wasm_bindgen(js_name = setAudioLevels)]
    pub fn set_audio_levels(&mut self, enabled: bool) {
        self.audio.set_levels(enabled);
    }

    /// The levels of the most recent `renderAudio` call as JSON: for every track and bus that is
    /// mixed, tracks first, then the master (`node` is `null`),
    /// `{ node, startSample, frames, peak: [left, right], rms: [left, right] }`, measured after
    /// the fader and pan (the master after its limiter). `startSample` is the timeline sample of
    /// the first sample measured, which for a track or bus is ahead of the block by the latency
    /// of what follows it. An empty array while levels are off and for a block that missed a
    /// source.
    ///
    /// # Errors
    /// Returns an error if the levels cannot be serialized.
    #[wasm_bindgen(js_name = audioLevels)]
    pub fn audio_levels(&self) -> Result<String, JsValue> {
        self.audio.levels()
    }

    /// Source IDs the most recent `renderAudio` call could not mix, as a JSON array.
    #[wasm_bindgen(js_name = audioMissingSources)]
    pub fn audio_missing_sources(&self) -> Result<String, JsValue> {
        self.audio.missing_sources()
    }

    /// Channel count of every mixed block.
    #[wasm_bindgen(js_name = audioChannels)]
    pub fn audio_channels(&self) -> u32 {
        self.audio.channels()
    }

    /// Project sample rate used by uploads and mixed blocks.
    #[wasm_bindgen(js_name = audioSampleRate)]
    pub fn audio_sample_rate(&self) -> u32 {
        self.audio.sample_rate()
    }

    /// Starts a deterministic offscreen export at [`QualityProfile::export`] over a half-open
    /// timeline range.
    ///
    /// Resets export audio state until `endExport` (blocks missing a source return silence without
    /// advancing DSP state) and packs frames with the chroma siting of `codec` (`h264`, `hevc`,
    /// `vp9`, `av1`; [`alpha2_media::YuvEncoding::export`]).
    ///
    /// # Errors
    /// Returns an error without a loaded project, for an empty range, invalid frame rate, or
    /// unknown codec.
    #[wasm_bindgen(js_name = beginExport)]
    pub fn begin_export(
        &mut self,
        start_ticks: i64,
        end_ticks: i64,
        rate_num: u32,
        rate_den: u32,
        codec: &str,
    ) -> Result<(), JsValue> {
        if let Backend::Gpu(gpu) = &self.backend {
            gpu.ensure_device()?;
        }
        let codec = parse_codec(codec)?;
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        if let Backend::Cpu(cpu) = &self.backend {
            cpu.require_effects(project.effects())?;
        }
        let range = TimeRange::new(MediaTime(start_ticks), MediaTime(end_ticks))
            .map_err(|error| typed_error(&error))?;
        let frame_rate = if rate_num > 0 && rate_den > 0 {
            FrameRate::new(rate_num, rate_den).map_err(|error| typed_error(&error))?
        } else {
            project.project().settings.frame_rate
        };
        self.exporter = Some(
            Exporter::new(project, range, frame_rate, QualityProfile::export(), codec)
                .map_err(|error| typed_error(&error))?,
        );
        self.unpin_frames();
        self.audio.begin_export();
        Ok(())
    }

    /// Ends the current export and releases its scheduler.
    #[wasm_bindgen(js_name = endExport)]
    pub fn end_export(&mut self) {
        self.forget_export();
    }

    /// Completed and total frame counts for the running export and the range it covers, as
    /// JSON.
    ///
    /// `effectiveRange` is the requested range widened to the frame grid; its start is the
    /// output's zero. `audioWindow` is the project-rate samples the export's audio covers:
    /// `startSample` (a decimal string) at the output's zero, and `frames`. Hosts take audio
    /// from these, never from the request.
    ///
    /// # Errors
    /// Returns an error when no export is running or the range does not fit in samples.
    #[wasm_bindgen(js_name = exportProgress)]
    pub fn export_progress(&self) -> Result<String, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let exporter = self
            .exporter
            .as_ref()
            .ok_or_else(|| invalid_state("no export is running"))?;
        let progress = exporter.progress();
        let range = exporter.effective_range();
        let audio = exporter
            .audio_window(project.project().settings.sample_rate)
            .map_err(|error| typed_error(&error))?;
        serde_json::to_string(&serde_json::json!({
            "completed": progress.completed,
            "total": progress.total,
            "effectiveRange": {
                "startTicks": range.start().ticks().to_string(),
                "endTicks": range.end().ticks().to_string(),
            },
            "audioWindow": {
                "startSample": audio.start_sample.to_string(),
                "frames": audio.frames,
            },
        }))
        .map_err(|error| internal_error(error.to_string()))
    }

    /// Renders the next export frame and resolves with its pixels.
    ///
    /// Resolves to `{ kind: "complete" }`; to `{ kind: "waiting", timeTicks, missingSources,
    /// missingFrames }` when a source is missing (`missingFrames` as `renderAt` reports it); or
    /// to `{ kind: "rendered", index, timeTicks, width, height, format: "I420", colorSpace,
    /// layout, pixels }` with padded planes at `layout`'s offsets and strides. Waiting never
    /// advances the cursor.
    ///
    /// # Errors
    /// Returns an error without a running export or loaded project. The promise rejects with a
    /// `failure` when the readback times out, the device is lost, or the mapping fails.
    #[wasm_bindgen(js_name = exportFrame)]
    pub fn export_frame(&mut self) -> Result<web_sys::js_sys::Promise, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let exporter = self
            .exporter
            .as_mut()
            .ok_or_else(|| invalid_state("no export is running"))?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.export_frame(project, exporter, &mut self.texts),
            Backend::Cpu(cpu) => cpu.export_frame(project, exporter, &mut self.texts),
        }
    }

    /// Starts the next export render and returns before its GPU readback maps.
    ///
    /// A rendered result carries a `readback` promise; calling again while it is pending keeps
    /// two or three readbacks in flight. Waiting results do not advance the cursor.
    #[wasm_bindgen(js_name = beginExportFrame)]
    pub fn begin_export_frame(&mut self) -> Result<JsValue, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let exporter = self
            .exporter
            .as_mut()
            .ok_or_else(|| invalid_state("no export is running"))?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.begin_export_frame(project, exporter, &mut self.texts),
            Backend::Cpu(cpu) => cpu.begin_export_frame(project, exporter, &mut self.texts),
        }
    }

    /// Renders the next export frame and presents it on this renderer's canvas instead of
    /// reading it back (experimental): the page captures it with `new VideoFrame(canvas)`.
    ///
    /// The canvas must be sized to the export (`resizeSurface`) and serve only this export.
    /// Capture it in the same task, before the next call replaces the drawing buffer. Returns
    /// `{kind: "rendered", index, timeTicks}`, or the `waiting` and `complete` results of
    /// `beginExportFrame`.
    ///
    /// # Errors
    /// Returns an error on the CPU renderer, without a loaded project, a running export, or a
    /// canvas, or when rendering or presentation fails.
    #[wasm_bindgen(js_name = beginExportPresent)]
    pub fn begin_export_present(&mut self) -> Result<JsValue, JsValue> {
        let Backend::Gpu(gpu) = &mut self.backend else {
            return Err(invalid_state("beginExportPresent requires a GPU renderer"));
        };
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let exporter = self
            .exporter
            .as_mut()
            .ok_or_else(|| invalid_state("no export is running"))?;
        gpu.begin_export_present(project, exporter, &mut self.texts)
    }

    /// Starts one offscreen export frame at `time_ticks` and returns its readback handle for
    /// pipelined JavaScript scheduling.
    ///
    /// Packs frames for `codec` in `pixels` (`yuva420p` for alpha, `yuv420p10le` for 10-bit, or
    /// I420 when omitted).
    ///
    /// # Errors
    /// Returns an error without a loaded project, for an unknown codec or pixel format, or when
    /// rendering or submission fails.
    #[wasm_bindgen(js_name = beginExportAt)]
    #[allow(clippy::needless_pass_by_value)] // wasm-bindgen hands an optional string over owned.
    pub fn begin_export_at(
        &mut self,
        time_ticks: i64,
        codec: &str,
        pixels: Option<String>,
    ) -> Result<JsValue, JsValue> {
        if let Backend::Gpu(gpu) = &self.backend {
            gpu.ensure_device()?;
        }
        let pixels = crate::interop::parse_pixels(pixels.as_deref())?;
        let codec = parse_codec(codec)?;
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                gpu.begin_export_at(project, &mut self.texts, time_ticks, codec, pixels)
            }
            Backend::Cpu(cpu) => {
                cpu.begin_export_at(project, &mut self.texts, time_ticks, codec, pixels)
            }
        }
    }

    /// Drops the held preview frame after a seek without changing the project.
    #[wasm_bindgen(js_name = resetPlayer)]
    pub fn reset_player(&mut self) {
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu.player.reset(),
            Backend::Cpu(cpu) => cpu.player.reset(),
        }
    }

    /// Renders preview frames at `scale` times the project size from now on (default 0.5).
    /// Drops the held frame so the next `renderAt` presents; resize the surface to
    /// `previewSize` afterwards.
    ///
    /// # Errors
    /// Rejects a scale that is not finite, above 0 and at most 8.
    #[wasm_bindgen(js_name = setPreviewScale)]
    pub fn set_preview_scale(&mut self, scale: f32) -> Result<(), JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                let player = Player::new(gpu.player.quality().with_resolution_scale(scale))
                    .map_err(|error| typed_error(&error))?
                    .with_missing_frame_policy(gpu.player.missing_frame_policy())
                    .with_prefetch_frames(gpu.player.prefetch_frames());
                gpu.player = player;
                Ok(())
            }
            Backend::Cpu(cpu) => cpu.set_preview_scale(scale),
        }
    }

    /// Averages preview layers marked `motion_blur` from at most `samples` shutter samples from
    /// now on, rounded down to a power of two (default 8). Below 2 they are drawn unblurred;
    /// `undefined` takes as many as the project's shutter allows. Export uses the project's.
    ///
    /// # Errors
    /// Rejects more than 64 samples.
    #[wasm_bindgen(js_name = setPreviewShutterSamples)]
    pub fn set_preview_shutter_samples(&mut self, samples: Option<u32>) -> Result<(), JsValue> {
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                let player = Player::new(gpu.player.quality().with_shutter_samples(samples))
                    .map_err(|error| typed_error(&error))?
                    .with_missing_frame_policy(gpu.player.missing_frame_policy())
                    .with_prefetch_frames(gpu.player.prefetch_frames());
                gpu.player = player;
                Ok(())
            }
            Backend::Cpu(cpu) => cpu.set_preview_shutter_samples(samples),
        }
    }

    /// The loaded project's render size at the preview scale, `[width, height]`: what
    /// `renderAt` renders and the surface should be.
    ///
    /// # Errors
    /// Fails when no project is loaded.
    #[wasm_bindgen(getter, js_name = previewSize)]
    pub fn preview_size(&self) -> Result<Vec<u32>, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        match &self.backend {
            Backend::Gpu(gpu) => {
                let size = gpu
                    .player
                    .render_size(project)
                    .map_err(|error| typed_error(&error))?;
                Ok(vec![size.width, size.height])
            }
            Backend::Cpu(cpu) => cpu.preview_size(project),
        }
    }

    /// Exact clip/source/timestamp requests from the same snapshot `renderAt` uses. Hosts keep
    /// separate decoder cursors per clip ID. Tick values are strings to preserve i64. A request
    /// whose clip mixes frames carries `following: true`: the frame after it is needed with it
    /// (`followVideoFrame`, `holdVideoFrame`). `reduction`, when not 1, is what the upload methods
    /// take: how many times smaller than the canvas, per axis, the picture may be stored.
    #[wasm_bindgen(js_name = frameNeeds)]
    pub fn frame_needs(&self, time_ticks: i64) -> Result<String, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let needs = project
            .frame_needs(MediaTime(time_ticks))
            .map_err(|error| typed_error(&error))?;
        frame_needs_json(&needs)
    }

    /// [`Self::frame_needs`], and keeps the frame's sources from eviction until it is drawn,
    /// another frame is held, or an export begins or ends: call it before the first decode and
    /// upload of a frame. Drawing another time leaves it held. `renderAt`, `readRgbaAt` and the
    /// export calls keep the sources of a frame they find incomplete, beside a held one, until the
    /// next frame is drawn; the limit for one frame bounds what is kept in all.
    ///
    /// # Errors
    /// Refuses with `RESOURCE_LIMIT` a frame whose sources do not fit the limit for one frame
    /// (4 GiB on a GPU, 2 GiB on the CPU renderer): `failure.stage` `working-set-over-budget`,
    /// `failure.requestedBytes` the least it needs, `failure.sources` its pictures. No source is
    /// then held.
    #[wasm_bindgen(js_name = holdFrame)]
    pub fn hold_frame(&mut self, time_ticks: i64) -> Result<String, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        let time = MediaTime(time_ticks);
        let needs = project
            .frame_needs(time)
            .map_err(|error| typed_error(&error))?;
        let held = (time, needs.as_slice());
        match &mut self.backend {
            Backend::Gpu(gpu) => {
                let format = gpu.renderer.intermediate_format();
                hold_needs(&mut gpu.frames, project, held, |size| {
                    texture_byte_len(size, format)
                })
            }
            Backend::Cpu(cpu) => hold_needs(
                &mut cpu.frames,
                project,
                held,
                crate::cpu_backend::picture_bytes,
            ),
        }
        .map_err(working_set_refusal)?;
        frame_needs_json(&needs)
    }

    /// Resolves when submitted WebGPU preview work completes, so the host can pace frames. The
    /// returned promise releases the wasm borrow at once, allowing edits while waiting.
    #[wasm_bindgen(js_name = submittedWorkDone)]
    pub fn submitted_work_done(&self) -> web_sys::js_sys::Promise {
        match &self.backend {
            Backend::Gpu(gpu) => gpu.submitted_work_done(),
            Backend::Cpu(_) => resolved(&JsValue::UNDEFINED),
        }
    }

    /// Appends an OpenType font to the fallback stack for captions, text generators and
    /// layouts. With the same fonts as the export host, preview text matches exported text
    /// pixel for pixel.
    ///
    /// # Errors
    /// Returns an error for malformed font bytes.
    #[wasm_bindgen(js_name = addFont)]
    pub fn add_font(
        &mut self,
        family: String,
        bytes: Vec<u8>,
        face_index: u32,
    ) -> Result<(), JsValue> {
        self.texts
            .add_font(family, bytes, face_index)
            .map_err(|error| typed_error(&error))
    }

    /// Appends every face of an OpenType font file (each weight of a `.ttc`) to the fallback
    /// stack in file order, all checked before any is added.
    ///
    /// # Errors
    /// Returns an error for malformed font bytes; no face is added.
    #[wasm_bindgen(js_name = addFontFile)]
    pub fn add_font_file(&mut self, family: &str, bytes: Vec<u8>) -> Result<(), JsValue> {
        let faces = crate::text::file_faces(family, bytes)
            .map_err(|error| typed_error(&alpha2_engine::TextError::Raster(error)))?;
        for face in faces {
            self.texts
                .add_checked_font(face)
                .map_err(|error| typed_error(&error))?;
        }
        Ok(())
    }

    /// Families that drawn texts asked for and no font of this renderer had, sorted, as spelled,
    /// since the last `clearFonts`.
    #[wasm_bindgen(getter, js_name = unmatchedFontFamilies)]
    #[must_use]
    pub fn unmatched_font_families(&self) -> Vec<String> {
        self.texts.unmatched_font_families()
    }

    /// Drops every font, and the text drawn with them.
    #[wasm_bindgen(js_name = clearFonts)]
    pub fn clear_fonts(&mut self) {
        self.texts = TextTextures::new();
    }

    /// The project's frame at `time_ticks`, drawn at export quality at `width` x `height` from the
    /// frames uploaded so far, as straight-alpha sRGB RGBA8, without touching the canvas. Only the
    /// CPU renderer has it, and earlier renders do not change its result.
    ///
    /// # Errors
    /// `INVALID_STATE` on a GPU renderer or without a project, `MISSING_INPUT` when a source
    /// frame it shows has not been uploaded, and what drawing the frame refuses.
    #[wasm_bindgen(js_name = readRgbaAt)]
    pub fn read_rgba_at(
        &mut self,
        time_ticks: i64,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, JsValue> {
        let Backend::Cpu(cpu) = &mut self.backend else {
            return Err(invalid_state("readRgbaAt requires the CPU renderer"));
        };
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        cpu.read_rgba_at(project, &mut self.texts, time_ticks, width, height)
    }

    /// Evaluates and presents one project frame on the worker-owned canvas.
    ///
    /// Returns JSON `{ requestedTimeTicks, presentedTimeTicks, missingSources, missingFrames,
    /// repeated, unchanged }`. `presentedTimeTicks` is `null` until a frame is presented;
    /// `missingFrames` gives the exact source time each missing source was needed at;
    /// `unchanged` means the frame equals the last one, so nothing was rendered or presented.
    #[wasm_bindgen(js_name = renderAt)]
    pub fn render_at(&mut self, time_ticks: i64) -> Result<String, JsValue> {
        let project = self
            .project
            .as_ref()
            .ok_or_else(|| invalid_state("no project is loaded"))?;
        match &mut self.backend {
            Backend::Gpu(gpu) => gpu
                .render_at(project, &mut self.texts, time_ticks)
                .inspect_err(|_| gpu.player.forget_shown()),
            Backend::Cpu(cpu) => cpu
                .render_at(project, &mut self.texts, time_ticks)
                .inspect_err(|_| cpu.player.forget_shown()),
        }
    }
}

impl GpuState {
    fn ensure_device(&self) -> Result<(), JsValue> {
        if !self.device_lost.load(Ordering::Acquire) {
            let context_lost = self
                .context_loss
                .as_ref()
                .is_some_and(|listener| webgl_context_lost(listener.target.as_ref()));
            if !context_lost {
                return Ok(());
            }
            self.health
                .mark_lost("webglcontextlost", "the WebGL context was lost");
        }
        Err(coded_error(
            Code::GPU_DEVICE_LOST,
            "the GPU device was lost; make the renderer again before using it",
        ))
    }

    fn device_lost(&self) -> bool {
        self.device_lost.load(Ordering::Acquire) || self.renderer.gpu_lost().is_some()
    }

    fn loss_report(&self) -> Option<String> {
        if !self.device_lost() {
            return None;
        }
        let hung = self.renderer.hung_submission();
        let is_hung = hung.is_some();
        let longest = hung.or_else(|| self.renderer.longest_submission());
        let frame = longest.as_ref().and_then(|report| report.frame);
        Some(
            serde_json::json!({
                "hung": is_hung,
                "lostAt": self.health.lost_at.get(),
                "gpuMs": longest.as_ref().map(|report| (report.gpu_ms * 10.0).round() / 10.0),
                "measured": longest.as_ref().is_some_and(|report| report.measured),
                "submissions": longest.as_ref().map(|report| report.submissions),
                "watchdogMs": alpha2_gpu::watchdog_ms(),
                "timeTicks": frame.map(|frame| frame.time_ticks.to_string()),
                "frameIndex": frame.and_then(|frame| frame.frame_index),
                "predictedMs": longest
                    .as_ref()
                    .and_then(|report| report.predicted_ms)
                    .map(|ms| (ms * 10.0).round() / 10.0),
                "effects": longest.map(|report| report.effects).unwrap_or_default(),
            })
            .to_string(),
        )
    }

    fn bound_pending_inputs(&self) {
        let waiting = self.frames.retained_bytes(|texture| {
            texture
                .pending
                .as_ref()
                .map_or(0, alpha2_render::PendingSourceWork::retained_bytes)
        });
        if waiting < MAX_PENDING_INPUT_BYTES {
            return;
        }
        for texture in self.frames.values() {
            if let Some(pending) = &texture.pending {
                self.renderer.submit_pending_source(pending);
            }
        }
    }

    fn insert_presented_frame(
        &mut self,
        key: (String, i64),
        prepared: alpha2_render::PreparedSourceTexture,
        source_uploads: &mut u64,
        degraded: bool,
    ) -> Result<JsValue, JsValue> {
        let retained_bytes = prepared.retained_bytes();
        let (presented, pending) = prepared.into_parts();
        let view = presented.view().clone();
        let output_bytes = texture_byte_len(presented.size(), presented.format());
        let generation = self
            .frames
            .insert(
                key,
                UploadedTexture {
                    backing: UploadedTextureBacking::Rendered {
                        _texture: presented,
                    },
                    view,
                    output_bytes,
                    pending,
                    degraded,
                },
            )
            .map_err(working_set_refusal)?;
        self.bound_pending_inputs();
        *source_uploads = source_uploads.saturating_add(1);
        frame_upload_receipt(generation, retained_bytes)
    }

    fn presented_source_size(
        &self,
        source_id: &str,
        image: &PresentedImage,
        declared: Option<ColorMetadata>,
        degraded: bool,
    ) -> Result<RenderSize, JsValue> {
        self.ensure_device()?;
        let hdr = match image {
            PresentedImage::Frame(frame) => frame_shows_hdr(declared, frame),
            PresentedImage::Bitmap(_) => declared.is_some_and(alpha2_render::is_hdr),
        };
        if hdr && !degraded {
            return Err(hdr_upload_refusal(source_id, image.kind()));
        }
        let (width, height) = image.size();
        if width == 0 || height == 0 {
            return Err(invalid_input(format!(
                "{} dimensions must be non-zero",
                image.kind()
            )));
        }
        validate_texture_extent(
            self.renderer.limits().max_texture_dimension_2d,
            width,
            height,
        )?;
        RenderSize::new(width, height).map_err(|error| typed_error(&error))
    }

    #[expect(
        clippy::needless_pass_by_value,
        clippy::too_many_arguments,
        reason = "Takes ownership of the browser handle to close it on every path."
    )]
    fn upload_presented_inner(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        image: PresentedImage,
        declared: Option<ColorMetadata>,
        fit: SourceFit,
        orientation: Orientation,
        degraded: bool,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let (width, height) = image.size();
        let source_size = match self.presented_source_size(&source_id, &image, declared, degraded) {
            Ok(size) => size,
            Err(error) => {
                image.close();
                return Err(error);
            }
        };
        let texture = match self.renderer.acquire_rgba8_upload_texture(source_size) {
            Ok(texture) => texture,
            Err(error) => {
                image.close();
                return Err(typed_error(&error));
            }
        };
        let alpha = match &image {
            PresentedImage::Frame(frame) if self.browser_webgpu => {
                crate::interop::upload_frame_webgpu(
                    self.gpu.queue(),
                    frame,
                    texture.texture(),
                    width,
                    height,
                )
            }
            PresentedImage::Frame(frame) => crate::interop::upload_frame_through_canvas(
                &self.gpu,
                frame,
                texture.texture(),
                width,
                height,
            ),
            PresentedImage::Bitmap(bitmap) => crate::interop::upload_bitmap(
                &self.gpu,
                self.browser_webgpu,
                bitmap,
                texture.texture(),
                width,
                height,
            ),
        };
        image.close();
        let alpha = alpha?;
        let prepared = self
            .renderer
            .prepare_rgba_presented(
                texture,
                source_size,
                fit.stored(SourcePresentation {
                    orientation,
                    ..SourcePresentation::identity(source_size)
                }),
                alpha,
            )
            .map_err(|error| typed_error(&error))?;
        self.insert_presented_frame(
            (source_id, media_time_ticks),
            prepared,
            source_uploads,
            degraded,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "Internal YUV upload helper.")]
    fn upload_yuv_frame(
        &mut self,
        source_id: String,
        media_time_ticks: i64,
        format: alpha2_media::YuvFormat,
        coded: RenderSize,
        data: &[u8],
        planes: [(usize, usize, u32); 4],
        color: ColorMetadata,
        presentation: SourcePresentation,
        policy: alpha2_render::ColorPolicy,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let plane = |index: usize| {
            let (offset, length, stride) = planes[index];
            alpha2_render::SourcePlane {
                bytes: &data[offset..offset + length],
                stride,
            }
        };
        let (prepared, _) = self
            .renderer
            .prepare_yuv_presented(
                alpha2_render::YuvFrame {
                    format,
                    planes: [plane(0), plane(1), plane(2)],
                    alpha_plane: format.alpha.then(|| plane(3)),
                    size: coded,
                    alpha: 1.0,
                    color: Some(color),
                },
                presentation,
                policy,
            )
            .map_err(|error| typed_error(&error))?;
        self.insert_presented_frame(
            (source_id, media_time_ticks),
            prepared,
            source_uploads,
            false,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    fn upload_presented_pixels(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: PresentedPixels<'_>,
        fit: SourceFit,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        self.ensure_device()?;
        let texture = self.presented_rgba(width, height, pixels, fit)?;
        if let Some(pending) = texture.pending.as_ref().filter(|_| time.is_none()) {
            self.renderer.submit_pending_source(pending);
        }
        let retained_bytes = texture.retained_bytes();
        let generation = match time {
            Some(time) => self.frames.insert((source_id.to_owned(), time), texture),
            None => self.frames.insert_image(source_id.to_owned(), texture),
        }
        .map_err(working_set_refusal)?;
        self.bound_pending_inputs();
        *source_uploads = source_uploads.saturating_add(1);
        frame_upload_receipt(generation, retained_bytes)
    }

    fn upload_raw_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u8],
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        self.ensure_device()?;
        let texture = self.rgba_texture(width, height, pixels)?;
        self.keep_raw_rgba(source_id, time, texture, source_uploads)
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    fn upload_placed_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u8],
        canvas: RenderSize,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        self.ensure_device()?;
        let texture = self.placed_rgba_texture(width, height, pixels, canvas)?;
        self.keep_raw_rgba(source_id, time, texture, source_uploads)
    }

    fn keep_raw_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        texture: UploadedTexture,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let retained_bytes = texture.retained_bytes();
        let generation = match time {
            Some(time) => self.frames.insert((source_id.to_owned(), time), texture),
            None => self.frames.insert_image(source_id.to_owned(), texture),
        }
        .map_err(working_set_refusal)?;
        *source_uploads = source_uploads.saturating_add(1);
        frame_upload_receipt(generation, retained_bytes)
    }

    fn presented_rgba(
        &self,
        width: u32,
        height: u32,
        pixels: PresentedPixels<'_>,
        fit: SourceFit,
    ) -> Result<UploadedTexture, JsValue> {
        validate_texture_extent(
            self.renderer.limits().max_texture_dimension_2d,
            width,
            height,
        )?;
        let size = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        let presentation = fit.stored(SourcePresentation::identity(size));
        let prepared = match pixels {
            PresentedPixels::Rgba8 {
                pixels,
                premultiplied,
            } => {
                let upload = self
                    .renderer
                    .upload_rgba8(size, pixels)
                    .map_err(|error| typed_error(&error))?;
                self.renderer.prepare_rgba_presented(
                    upload,
                    size,
                    presentation,
                    if premultiplied {
                        alpha2_render::SourceAlpha::Premultiplied
                    } else {
                        alpha2_render::SourceAlpha::Straight
                    },
                )
            }
            PresentedPixels::Linear(pixels) => {
                let upload = self
                    .renderer
                    .upload_linear_rgba16f(size, pixels)
                    .map_err(|error| typed_error(&error))?;
                self.renderer
                    .prepare_linear_presented(upload, size, presentation)
            }
        }
        .map_err(|error| typed_error(&error))?;
        let (presented, pending) = prepared.into_parts();
        let view = presented.view().clone();
        let output_bytes = texture_byte_len(presented.size(), presented.format());
        Ok(UploadedTexture {
            backing: UploadedTextureBacking::Rendered {
                _texture: presented,
            },
            view,
            output_bytes,
            pending,
            degraded: false,
        })
    }

    fn rgba_texture(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
    ) -> Result<UploadedTexture, JsValue> {
        let canvas = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        self.placed_rgba_texture(width, height, pixels, canvas)
    }

    fn placed_rgba_texture(
        &self,
        width: u32,
        height: u32,
        pixels: &[u8],
        canvas: RenderSize,
    ) -> Result<UploadedTexture, JsValue> {
        validate_texture_extent(
            self.renderer.limits().max_texture_dimension_2d,
            canvas.width,
            canvas.height,
        )?;
        if pixels.is_empty() || pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err(invalid_input(
                "RGBA frame byte length does not match its dimensions",
            ));
        }
        let texture = self
            .renderer
            .acquire_rgba8_upload_texture(canvas)
            .map_err(|error| typed_error(&error))?;
        let covered = (canvas.width, canvas.height);
        let placed = crate::placement::centered((width, height), covered);
        if placed.is_none_or(|placed| placed.size != covered) {
            self.clear_to_transparent(texture.view());
        }
        if let Some(placed) = placed {
            self.gpu.queue().write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: texture.texture(),
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: placed.to.0,
                        y: placed.to.1,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: (u64::from(placed.from.1) * u64::from(width)
                        + u64::from(placed.from.0))
                        * 4,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width: placed.size.0,
                    height: placed.size.1,
                    depth_or_array_layers: 1,
                },
            );
        }
        let view = texture.view().clone();
        let output_bytes = u64::from(canvas.width) * u64::from(canvas.height) * 4;
        Ok(UploadedTexture {
            backing: UploadedTextureBacking::Raw { _texture: texture },
            view,
            output_bytes,
            pending: None,
            degraded: false,
        })
    }

    fn clear_to_transparent(&self, view: &wgpu::TextureView) {
        let mut encoder =
            self.gpu
                .device()
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("alpha2 clear a placed picture"),
                });
        drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("alpha2 clear a placed picture"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        }));
        self.gpu.submit([encoder.finish()]);
    }

    fn retain_frames_for_project(
        &mut self,
        previous: Option<&EngineProject>,
        snapshot: &EngineProject,
    ) {
        if let Some(previous) = previous {
            let stale = crate::project_cache::stale_sources(previous.project(), snapshot.project());
            self.frames.retain_sources(|source| !stale.contains(source));
            let raw = |texture: &UploadedTexture| {
                matches!(&texture.backing, UploadedTextureBacking::Raw { .. })
            };
            match crate::project_cache::stale_presentations(previous.project(), snapshot.project())
            {
                StalePresentations::All => self.frames.retain_values(raw),
                StalePresentations::Sources(sources) => {
                    if !sources.is_empty() {
                        self.frames.retain_entries(|source, texture| {
                            raw(texture) || !sources.contains(source)
                        });
                    }
                }
            }
            let grown = crate::project_cache::grown_sources(previous, snapshot);
            if !grown.is_empty() {
                self.frames
                    .retain_entries(|source, texture| raw(texture) || !grown.contains(source));
            }
        } else {
            self.frames.clear();
        }
    }

    fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), JsValue> {
        self.ensure_device()?;
        validate_texture_extent(
            self.renderer.limits().max_texture_dimension_2d,
            width,
            height,
        )?;
        let surface = self
            .surface
            .as_ref()
            .ok_or_else(|| invalid_state("renderer was created without a canvas"))?;
        let config = self
            .surface_config
            .as_mut()
            .ok_or_else(|| invalid_state("surface configuration is unavailable"))?;
        config.width = width;
        config.height = height;
        surface.configure(&self.device, config);
        self.player.reset();
        Ok(())
    }

    fn capability_report(&self) -> Result<String, JsValue> {
        let mut report =
            alpha2_engine::CapabilityReport::new(alpha2_engine::Runtime::Browser, &self.renderer);
        report.gpu.software_adapter |= self.adapter_info.software();
        report.gpu.adapter = self.adapter_info.name(&report.gpu.adapter);
        let report = report
            .with_feature("renderer.gpu", alpha2_engine::Feature::available())
            .with_feature("frames.following", alpha2_engine::Feature::available())
            .with_feature(
                "renderer.cpu",
                alpha2_engine::Feature::unavailable(
                    "this renderer draws on a GPU; createCpu makes the one that draws on the CPU",
                ),
            )
            .with_feature("effects.runtime", alpha2_engine::Feature::available());
        let report = if self.browser_webgpu {
            report
        } else {
            report.with_feature(
                "uploads.webgl2-bitmap",
                match crate::interop::webgl2_uploads()? {
                    crate::interop::WebGl2Uploads::Bitmap { .. } => {
                        alpha2_engine::Feature::available()
                    }
                    crate::interop::WebGl2Uploads::CpuPixels => alpha2_engine::Feature::unavailable(
                        "this browser's WebGL2 does not upload canvas bitmaps; frames are uploaded as CPU pixels",
                    ),
                },
            )
        };
        serde_json::to_string(&report).map_err(|error| internal_error(error.to_string()))
    }

    fn take_gpu_submission_stats(&self) -> String {
        let stats = self.renderer.take_gpu_submission_stats();
        serde_json::json!({
            "frames": stats.frames,
            "splitFrames": stats.split_frames,
            "maxPerFrame": stats.max_per_frame,
            "maxPredictedMs": stats.max_predicted_ms.map(|ms| (ms * 10.0).round() / 10.0),
            "overBudget": stats.over_budget,
        })
        .to_string()
    }

    fn diagnostics(
        &self,
        source_uploads: u64,
        physical_source_reuses: u64,
    ) -> Result<String, JsValue> {
        let diagnostics = self.renderer.diagnostics();
        let value = serde_json::json!({
            "gpu": gpu_diagnostics_json(&self.health.log),
            "resultCache": result_cache_json(diagnostics.result_cache),
            "adapter": self.adapter_info.json(&diagnostics.adapter),
            "passes": diagnostics.passes.iter().map(|pass| serde_json::json!({
                "label": pass.label,
                "nanoseconds": pass.nanoseconds,
                "source": format!("{:?}", pass.source),
            })).collect::<Vec<_>>(),
            "textures": {
                "created": diagnostics.textures.created,
                "reused": diagnostics.textures.reused,
                "active": diagnostics.textures.active,
                "activeBytes": diagnostics.textures.active_bytes,
                "highWaterBytes": diagnostics.textures.high_water_bytes,
                "available": diagnostics.textures.available,
                "availableBytes": diagnostics.textures.available_bytes,
                "budgetBytes": diagnostics.textures.budget_bytes,
                "evicted": diagnostics.textures.evicted,
            },
            "uploadTextures": {
                "created": diagnostics.upload_textures.created,
                "reused": diagnostics.upload_textures.reused,
                "discarded": diagnostics.upload_textures.discarded,
                "active": diagnostics.upload_textures.active,
                "activeBytes": diagnostics.upload_textures.active_bytes,
                "highWaterBytes": diagnostics.upload_textures.high_water_bytes,
                "available": diagnostics.upload_textures.available,
                "availableBytes": diagnostics.upload_textures.available_bytes,
                "budgetBytes": diagnostics.upload_textures.budget_bytes,
            },
            "readbackBuffers": {
                "created": diagnostics.readback_buffers.created,
                "reused": diagnostics.readback_buffers.reused,
                "discarded": diagnostics.readback_buffers.discarded,
                "active": diagnostics.readback_buffers.active,
                "activeBytes": diagnostics.readback_buffers.active_bytes,
                "highWaterBytes": diagnostics.readback_buffers.high_water_bytes,
                "available": diagnostics.readback_buffers.available,
                "availableBytes": diagnostics.readback_buffers.available_bytes,
            },
            "uniformBuffers": {
                "created": diagnostics.uniform_buffers.created,
                "reused": diagnostics.uniform_buffers.reused,
                "discarded": diagnostics.uniform_buffers.discarded,
                "active": diagnostics.uniform_buffers.active,
                "activeBytes": diagnostics.uniform_buffers.active_bytes,
                "highWaterBytes": diagnostics.uniform_buffers.high_water_bytes,
                "available": diagnostics.uniform_buffers.available,
                "availableBytes": diagnostics.uniform_buffers.available_bytes,
            },
            "pipelineCreation": pipeline_creation_json(diagnostics.pipeline_creation),
            "pipelines": {
                "runtimeEffects": diagnostics.pipelines.runtime_effects,
                "builtins": diagnostics.pipelines.builtins,
            },
            "bindGroups": {
                "created": diagnostics.bind_groups.created,
                "reused": diagnostics.bind_groups.reused,
                "kept": diagnostics.bind_groups.kept,
            },
            "frames": {
                "presented": diagnostics.presented_frames,
                "dropped": diagnostics.dropped_frames,
                "repeated": diagnostics.repeated_frames,
            },
            "sourceFrames": {
                "count": self.frames.len(),
                "retired": self.frames.retired_len(),
                "retainedBytes": self.frames.retained_bytes(UploadedTexture::retained_bytes),
                "uploads": source_uploads,
                "physicalReuses": physical_source_reuses,
            },
            "decoderWaitNanoseconds": u64::try_from(diagnostics.decoder_wait.as_nanos())
                .unwrap_or(u64::MAX),
            "maxFilterSamples": diagnostics.max_filter_samples,
            "webgl2Uploads": crate::interop::measured_webgl2_uploads()
                .filter(|_| !self.browser_webgpu)
                .map(crate::interop::WebGl2Uploads::name),
            "degradations": diagnostics
                .degradations
                .iter()
                .map(degradation_json)
                .collect::<Vec<_>>(),
            "work": {
                "graphNodes": diagnostics.graph_nodes,
                "graphRenderPasses": diagnostics.graph_passes,
                "renderPasses": diagnostics.render_passes,
                "sourceSubmissions": diagnostics.source_submissions,
                "graphSubmissions": diagnostics.graph_submissions,
                "readbackSubmissions": diagnostics.readback_submissions,
                "frameSubmissions": diagnostics.frame_submissions,
                "gpuCopyOperations": diagnostics.copy_operations,
                "gpuCopyBytes": diagnostics.copy_bytes,
            },
        });
        serde_json::to_string(&value).map_err(|error| internal_error(error.to_string()))
    }

    fn present_uploaded_frame(
        &self,
        source_id: &str,
        media_time_ticks: i64,
    ) -> Result<(), JsValue> {
        self.ensure_device()?;
        let source = self
            .frames
            .get(source_id, media_time_ticks)
            .ok_or_else(|| coded_error(Code::MISSING_INPUT, "uploaded frame key was not found"))?;
        if let Some(pending) = source.pending.as_ref() {
            self.renderer.submit_pending_source(pending);
        }
        self.ticks.follow();
        present_texture(
            self.surface.as_ref(),
            self.surface_config.as_ref(),
            self.presenter.as_ref(),
            &self.device,
            &self.gpu,
            &self.health,
            &source.view,
        )
    }

    fn export_frame(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<web_sys::js_sys::Promise, JsValue> {
        self.ensure_device()?;
        if let Some(time) = exporter.pending_time() {
            crate::degraded::refuse_degraded(&self.frames, project, time, is_degraded)?;
            let size = exporter
                .render_size(project)
                .map_err(|error| typed_error(&error))?;
            texts
                .prepare_at(&self.renderer, project, time, size)
                .map_err(|error| typed_error(&error))?;
        }
        self.renderer.mark_frame(Some(alpha2_render::FrameMark {
            time_ticks: exporter.pending_time().map_or(0, MediaTime::ticks),
            frame_index: Some(exporter.progress().completed),
        }));
        let color = exporter.encoding().color;
        let step = exporter
            .render_next(
                project,
                &self.renderer,
                &FramesWithText::new(&self.frames, texts),
            )
            .map_err(|error| typed_error(&error))?;

        let (index, time, readback) = match step {
            ExportStep::Complete => {
                self.frames.unpin();
                return Ok(resolved(&export_status("complete", None, &[])?));
            }
            ExportStep::Waiting {
                time,
                missing_sources,
            } => {
                pin_frame(&mut self.frames, project, time)?;
                return Ok(resolved(&export_waiting(project, time, &missing_sources)?));
            }
            ExportStep::Rendered {
                index,
                time,
                readback,
            } => (index, time, readback),
        };
        self.frames.unpin_drawn(time.ticks());

        self.ticks.follow();
        let (readback, _) = export_readback_promise(
            readback,
            self.health.clone(),
            self.renderer.loss_classifier(),
            self.browser_webgpu,
            self.renderer.gpu_wait_timeout(),
            ReadbackFrame {
                index: Some(index),
                time,
                color,
            },
        );
        Ok(readback)
    }

    fn begin_export_frame(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<JsValue, JsValue> {
        self.ensure_device()?;
        if let Some(time) = exporter.pending_time() {
            crate::degraded::refuse_degraded(&self.frames, project, time, is_degraded)?;
            let size = exporter
                .render_size(project)
                .map_err(|error| typed_error(&error))?;
            texts
                .prepare_at(&self.renderer, project, time, size)
                .map_err(|error| typed_error(&error))?;
        }
        self.renderer.mark_frame(Some(alpha2_render::FrameMark {
            time_ticks: exporter.pending_time().map_or(0, MediaTime::ticks),
            frame_index: Some(exporter.progress().completed),
        }));
        let color = exporter.encoding().color;
        let step = exporter
            .render_next(
                project,
                &self.renderer,
                &FramesWithText::new(&self.frames, texts),
            )
            .map_err(|error| typed_error(&error))?;
        let (index, time, readback) = match step {
            ExportStep::Complete => {
                self.frames.unpin();
                return export_status("complete", None, &[]);
            }
            ExportStep::Waiting {
                time,
                missing_sources,
            } => {
                pin_frame(&mut self.frames, project, time)?;
                return export_waiting(project, time, &missing_sources);
            }
            ExportStep::Rendered {
                index,
                time,
                readback,
            } => (index, time, readback),
        };
        self.frames.unpin_drawn(time.ticks());
        self.ticks.follow();
        let (readback, retained_bytes) = export_readback_promise(
            readback,
            self.health.clone(),
            self.renderer.loss_classifier(),
            self.browser_webgpu,
            self.renderer.gpu_wait_timeout(),
            ReadbackFrame {
                index: Some(index),
                time,
                color,
            },
        );
        let result = web_sys::js_sys::Object::new();
        set(&result, "kind", &JsValue::from_str("rendered"))?;
        #[expect(clippy::cast_precision_loss, reason = "Frame index stays below 2^53.")]
        set(&result, "index", &JsValue::from_f64(index as f64))?;
        set(
            &result,
            "timeTicks",
            &JsValue::from_str(&time.ticks().to_string()),
        )?;
        set(
            &result,
            "retainedBytes",
            &js_safe_integer(retained_bytes, "readback byte count")?,
        )?;
        set(&result, "readback", readback.as_ref())?;
        Ok(result.into())
    }

    fn begin_export_present(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<JsValue, JsValue> {
        self.ensure_device()?;
        if let Some(time) = exporter.pending_time() {
            crate::degraded::refuse_degraded(&self.frames, project, time, is_degraded)?;
            let size = exporter
                .render_size(project)
                .map_err(|error| typed_error(&error))?;
            texts
                .prepare_at(&self.renderer, project, time, size)
                .map_err(|error| typed_error(&error))?;
        }
        let step = exporter
            .render_next_texture(
                project,
                &self.renderer,
                &FramesWithText::new(&self.frames, texts),
            )
            .map_err(|error| typed_error(&error))?;
        let (index, time, texture) = match step {
            alpha2_engine::ExportTextureStep::Complete => {
                self.frames.unpin();
                return export_status("complete", None, &[]);
            }
            alpha2_engine::ExportTextureStep::Waiting {
                time,
                missing_sources,
            } => {
                pin_frame(&mut self.frames, project, time)?;
                return export_waiting(project, time, &missing_sources);
            }
            alpha2_engine::ExportTextureStep::Rendered {
                index,
                time,
                texture,
            } => (index, time, texture),
        };
        self.frames.unpin_drawn(time.ticks());
        self.ticks.follow();
        present_texture(
            self.surface.as_ref(),
            self.surface_config.as_ref(),
            self.presenter.as_ref(),
            &self.device,
            &self.gpu,
            &self.health,
            texture.view(),
        )?;
        if self.browser_webgpu {
            // WebGPU presentation reads the texture asynchronously on the GPU queue.
            let completion = crate::completion::Completion::default();
            let signal = completion.clone();
            self.gpu.on_submitted_work_done(move || signal.finish());
            wasm_bindgen_futures::spawn_local(async move {
                completion.await;
                drop(texture);
            });
        }
        let result = web_sys::js_sys::Object::new();
        set(&result, "kind", &JsValue::from_str("rendered"))?;
        #[expect(clippy::cast_precision_loss, reason = "Frame index stays below 2^53.")]
        set(&result, "index", &JsValue::from_f64(index as f64))?;
        set(
            &result,
            "timeTicks",
            &JsValue::from_str(&time.ticks().to_string()),
        )?;
        Ok(result.into())
    }

    fn begin_export_at(
        &mut self,
        project: &EngineProject,
        texts: &mut TextTextures,
        time_ticks: i64,
        codec: VideoCodec,
        pixels: alpha2_media::PixelLayout,
    ) -> Result<JsValue, JsValue> {
        let time = MediaTime(time_ticks);
        crate::degraded::refuse_degraded(&self.frames, project, time, is_degraded)?;
        let mut frame = project
            .evaluate(time)
            .map_err(|error| typed_error(&error))?;
        if pixels.alpha {
            frame.background = None;
        }
        let quality = QualityProfile::export();
        let size = quality
            .export_size(&project.project().settings)
            .map_err(|error| typed_error(&error))?;
        self.renderer
            .set_texture_budget_bytes(quality.texture_budget_bytes);
        self.renderer
            .set_quality_controls(quality.max_filter_samples);
        texts
            .prepare(&self.renderer, &frame, size)
            .map_err(|error| typed_error(&error))?;
        let provider = FramesWithText::new(&self.frames, texts);
        self.renderer.mark_frame(Some(alpha2_render::FrameMark {
            time_ticks,
            frame_index: None,
        }));
        let encoding = YuvEncoding::export(codec);
        let (readback, missing) = if pixels.is_yuv420p() {
            let attempt = self
                .renderer
                .render_frame_yuv420p(size, &frame, &provider, encoding)
                .map_err(|error| typed_error(&error))?;
            (attempt.readback, attempt.report.missing_sources)
        } else {
            let render =
                alpha2_engine::FrameRenderer::render_frame(&self.renderer, size, &frame, &provider)
                    .map_err(|error| typed_error(&error))?;
            let readback = render
                .texture
                .map(|texture| {
                    self.renderer
                        .begin_layout_readback(&texture, encoding, pixels)
                })
                .transpose()
                .map_err(|error| typed_error(&error))?;
            (readback, render.report.missing_sources)
        };
        let Some(readback_handle) = readback else {
            pin_frame(&mut self.frames, project, time)?;
            return export_waiting(project, time, &missing);
        };
        self.frames.unpin_drawn(time.ticks());
        self.ticks.follow();
        let (readback, retained_bytes) = export_readback_promise(
            readback_handle,
            self.health.clone(),
            self.renderer.loss_classifier(),
            self.browser_webgpu,
            self.renderer.gpu_wait_timeout(),
            ReadbackFrame {
                index: None,
                time,
                color: encoding.color,
            },
        );
        let result = web_sys::js_sys::Object::new();
        set(&result, "kind", &JsValue::from_str("rendered"))?;
        set(
            &result,
            "timeTicks",
            &JsValue::from_str(&time.ticks().to_string()),
        )?;
        set(
            &result,
            "retainedBytes",
            &js_safe_integer(retained_bytes, "readback byte count")?,
        )?;
        set(&result, "readback", readback.as_ref())?;
        Ok(result.into())
    }

    fn submitted_work_done(&self) -> web_sys::js_sys::Promise {
        let completion = crate::completion::Completion::default();
        if self.browser_webgpu {
            let signal = completion.clone();
            self.gpu.on_submitted_work_done(move || signal.finish());
        } else {
            completion.finish();
        }
        let lost = Arc::clone(&self.device_lost);
        wasm_bindgen_futures::future_to_promise(async move {
            completion.await;
            if lost.load(Ordering::Acquire) {
                Err(coded_error(
                    Code::GPU_DEVICE_LOST,
                    "GPU device was lost; make the renderer again",
                ))
            } else {
                Ok(JsValue::UNDEFINED)
            }
        })
    }

    fn render_at(
        &mut self,
        project: &EngineProject,
        texts: &mut TextTextures,
        time_ticks: i64,
    ) -> Result<String, JsValue> {
        self.ensure_device()?;
        let size = self
            .player
            .render_size(project)
            .map_err(|error| typed_error(&error))?;
        texts
            .prepare_at(&self.renderer, project, MediaTime(time_ticks), size)
            .map_err(|error| typed_error(&error))?;
        self.renderer.mark_frame(Some(alpha2_render::FrameMark {
            time_ticks,
            frame_index: None,
        }));
        let playback = self
            .player
            .render_at(
                project,
                &self.renderer,
                &FramesWithText::new(&self.frames, texts),
                MediaTime(time_ticks),
            )
            .map_err(|error| typed_error(&error))?;
        if playback.missing_sources.is_empty() {
            self.frames.unpin_drawn(playback.requested_time.ticks());
        } else {
            pin_frame(&mut self.frames, project, playback.requested_time)?;
        }
        let missing_frames =
            missing_frames(project, playback.requested_time, &playback.missing_sources)?;
        let degraded_sources = crate::degraded::degraded_at(
            &self.frames,
            project,
            playback.requested_time,
            is_degraded,
        )?;
        let result = WebPlaybackResult {
            requested_time_ticks: playback.requested_time.ticks(),
            presented_time_ticks: playback.presented_time.map(MediaTime::ticks),
            missing_sources: playback
                .missing_sources
                .iter()
                .map(ToString::to_string)
                .collect(),
            missing_frames,
            degraded_sources,
            repeated: playback.repeated,
            unchanged: playback.unchanged,
        };
        if let Some(texture) = playback.texture.filter(|_| !playback.unchanged) {
            self.ticks.follow();
            present_texture(
                self.surface.as_ref(),
                self.surface_config.as_ref(),
                self.presenter.as_ref(),
                &self.device,
                &self.gpu,
                &self.health,
                texture.view(),
            )?;
            if self.browser_webgpu {
                let retained = texture.clone();
                let completion = crate::completion::Completion::default();
                let signal = completion.clone();
                self.gpu.on_submitted_work_done(move || signal.finish());
                wasm_bindgen_futures::spawn_local(async move {
                    completion.await;
                    drop(retained);
                });
            }
        }
        serde_json::to_string(&result).map_err(|error| internal_error(error.to_string()))
    }
}

/// Checks that `cube` is a `.cube` 3D LUT the engine accepts, as `registerLut3d` parses it,
/// without a renderer, so a host can refuse a file at import time.
///
/// # Errors
/// Rejects text the parser refuses, with its line and reason.
#[wasm_bindgen(js_name = checkLut3d)]
pub fn check_lut_3d(cube: &str) -> Result<(), JsValue> {
    Lut3dData::from_cube(cube)
        .map(|_| ())
        .map_err(|error| typed_error(&error))
}

const fn is_degraded(texture: &UploadedTexture) -> bool {
    texture.degraded
}

/// The exact frame each of `missing` was needed at, from the snapshot that rendered `time`.
pub(crate) fn missing_frames(
    project: &EngineProject,
    time: MediaTime,
    missing: &[SourceId],
) -> Result<Vec<WebMissingFrame>, JsValue> {
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    Ok(project
        .frame_needs(time)
        .map_err(|error| typed_error(&error))?
        .into_iter()
        .filter(|need| missing.contains(&need.source_id))
        .map(|need| WebMissingFrame {
            clip_id: need.clip_id.as_str().to_owned(),
            reader_id: need.reader.as_ref().map(|node| node.as_str().to_owned()),
            source_id: need.source_id.as_str().to_owned(),
            media_time_ticks: need.media_time.ticks().to_string(),
            following: need.following,
            reduction: need.reduction,
        })
        .collect())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpaquePicture {
    width: u32,
    height: u32,
    #[serde(default = "square_pixels")]
    pixel_aspect: (u32, u32),
}

const fn square_pixels() -> (u32, u32) {
    (1, 1)
}

fn parse_opaque_sources(
    json: &str,
) -> Result<std::collections::HashMap<SourceId, alpha2_eval::OpaqueSource>, JsValue> {
    let sources: std::collections::HashMap<SourceId, OpaquePicture> = serde_json::from_str(json)
        .map_err(|error| invalid_input(format!("invalid opaque sources: {error}")))?;
    Ok(sources
        .into_iter()
        .map(|(id, picture)| {
            let source = alpha2_eval::OpaqueSource {
                size: (picture.width, picture.height),
                pixel_aspect: picture.pixel_aspect,
            };
            (id, source)
        })
        .collect())
}

fn kept_opaque_sources(
    previous: &EngineProject,
    next: &EngineProject,
) -> std::collections::HashMap<SourceId, alpha2_eval::OpaqueSource> {
    let stale = crate::project_cache::stale_sources(previous.project(), next.project());
    previous
        .opaque_sources()
        .iter()
        .filter(|(id, _)| !stale.contains(id.as_str()))
        .map(|(id, source)| (id.clone(), *source))
        .collect()
}

pub(crate) fn frame_needs_json(needs: &[alpha2_eval::FrameNeed]) -> Result<String, JsValue> {
    let needs: Vec<_> = needs
        .iter()
        .map(|need| {
            let mut json = serde_json::json!({
                "clipId": need.clip_id.as_str(),
                "readerId": need.reader.as_ref().map(alpha2_model::NodeId::as_str),
                "sourceId": need.source_id.as_str(),
                "mediaTimeTicks": need.media_time.ticks().to_string(),
            });
            if need.following {
                json["following"] = serde_json::Value::Bool(true);
            }
            if need.reduction > 1 {
                json["reduction"] = serde_json::Value::from(need.reduction);
            }
            if need.covers {
                json["covers"] = serde_json::Value::Bool(true);
            }
            json
        })
        .collect();
    serde_json::to_string(&needs).map_err(|error| internal_error(error.to_string()))
}

/// `{ kind: "waiting", timeTicks, missingSources, missingFrames }` for an export frame at
/// `time` that lacks `missing`.
pub(crate) fn export_waiting(
    project: &EngineProject,
    time: MediaTime,
    missing: &[SourceId],
) -> Result<JsValue, JsValue> {
    let sources: Vec<String> = missing.iter().map(ToString::to_string).collect();
    let status = export_status("waiting", Some(time.ticks()), &sources)?;
    let frames = serde_json::to_string(&missing_frames(project, time, missing)?)
        .map_err(|error| internal_error(error.to_string()))?;
    web_sys::js_sys::Reflect::set(
        &status,
        &JsValue::from_str("missingFrames"),
        &web_sys::js_sys::JSON::parse(&frames)?,
    )?;
    Ok(status)
}

/// The engine's YUV layout for a `WebCodecs` planar pixel format.
pub(crate) fn webcodecs_yuv_format(format: &str) -> Result<alpha2_media::YuvFormat, JsValue> {
    Ok(match format {
        "I420" => alpha2_media::YuvFormat::I420,
        "NV12" => alpha2_media::YuvFormat::NV12,
        "I420P10" => alpha2_media::YuvFormat::planar(1, 1, 10),
        "I420P12" => alpha2_media::YuvFormat::planar(1, 1, 12),
        "I422" => alpha2_media::YuvFormat::planar(1, 0, 8),
        "I422P10" => alpha2_media::YuvFormat::planar(1, 0, 10),
        "I444" => alpha2_media::YuvFormat::planar(0, 0, 8),
        "I444P10" => alpha2_media::YuvFormat::planar(0, 0, 10),
        "I444P12" => alpha2_media::YuvFormat::planar(0, 0, 12),
        "I422P12" => alpha2_media::YuvFormat::planar(1, 0, 12),
        "I420A" => alpha2_media::YuvFormat::I420.with_alpha(),
        "I420AP10" => alpha2_media::YuvFormat::planar(1, 1, 10).with_alpha(),
        "I420AP12" => alpha2_media::YuvFormat::planar(1, 1, 12).with_alpha(),
        "I422A" => alpha2_media::YuvFormat::planar(1, 0, 8).with_alpha(),
        "I422AP10" => alpha2_media::YuvFormat::planar(1, 0, 10).with_alpha(),
        "I422AP12" => alpha2_media::YuvFormat::planar(1, 0, 12).with_alpha(),
        "I444A" => alpha2_media::YuvFormat::planar(0, 0, 8).with_alpha(),
        "I444AP10" => alpha2_media::YuvFormat::planar(0, 0, 10).with_alpha(),
        "I444AP12" => alpha2_media::YuvFormat::planar(0, 0, 12).with_alpha(),
        other => {
            return Err(invalid_input(format!(
                "unsupported YUV frame format {other}"
            )));
        }
    })
}

/// A chroma siting as the SDK names it.
pub(crate) fn chroma_siting_named(name: &str) -> Result<ChromaLocation, JsValue> {
    Ok(match name {
        "left" => ChromaLocation::Left,
        "center" => ChromaLocation::Center,
        "top-left" => ChromaLocation::TopLeft,
        "unspecified" => ChromaLocation::Unspecified,
        other => return Err(invalid_input(format!("unknown chroma siting {other}"))),
    })
}

pub(crate) fn rotation_from_degrees(degrees: u32) -> Result<Rotation, JsValue> {
    Ok(match degrees {
        0 => Rotation::Deg0,
        90 => Rotation::Deg90,
        180 => Rotation::Deg180,
        270 => Rotation::Deg270,
        _ => return Err(invalid_input("frame rotation must be 0, 90, 180, or 270")),
    })
}

/// The output size and orientation a presented upload is shown at.
pub(crate) fn presented_placement(
    output_width: u32,
    output_height: u32,
    rotation_degrees: u32,
    mirror: bool,
) -> Result<(RenderSize, Orientation), JsValue> {
    let output_size =
        RenderSize::new(output_width, output_height).map_err(|error| typed_error(&error))?;
    let rotation = rotation_from_degrees(rotation_degrees)?;
    Ok((output_size, Orientation { rotation, mirror }))
}

enum PresentedImage {
    Frame(web_sys::VideoFrame),
    Bitmap(web_sys::ImageBitmap),
}

impl PresentedImage {
    fn size(&self) -> (u32, u32) {
        match self {
            Self::Frame(frame) => (frame.display_width(), frame.display_height()),
            Self::Bitmap(bitmap) => (bitmap.width(), bitmap.height()),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Frame(_) => "VideoFrame",
            Self::Bitmap(_) => "ImageBitmap",
        }
    }

    fn close(&self) {
        match self {
            Self::Frame(frame) => frame.close(),
            Self::Bitmap(bitmap) => bitmap.close(),
        }
    }
}

/// Pixels a page hands over for GPU presentation.
#[derive(Copy, Clone)]
enum PresentedPixels<'a> {
    /// sRGB-encoded RGBA8, straight or premultiplied.
    Rgba8 {
        pixels: &'a [u8],
        premultiplied: bool,
    },
    /// Premultiplied linear-light RGBA half floats in BT.709 primaries.
    Linear(&'a [u16]),
}

fn pipeline_creation_json(creation: alpha2_render::PipelineCreationStats) -> serde_json::Value {
    serde_json::json!({
        "created": creation.created,
        "createMicrosTotal": creation.create_micros_total,
        "createMicrosMax": creation.create_micros_max,
    })
}

pub(crate) fn result_cache_json(cache: alpha2_render::ResultCacheStats) -> serde_json::Value {
    serde_json::json!({
        "budgetBytes": cache.budget_bytes,
        "bytes": cache.bytes,
        "entries": cache.entries,
        "pinned": cache.pinned,
        "hits": cache.hits,
        "misses": cache.misses,
        "ineligible": cache.ineligible,
        "inserts": cache.inserts,
        "evictions": cache.evictions,
        "skippedNodes": cache.skipped_nodes,
        "invalidations": {
            "effects": cache.invalidations[0],
            "effectResources": cache.invalidations[1],
            "quality": cache.invalidations[2],
            "explicit": cache.invalidations[3],
            "gpuError": cache.invalidations[4],
        },
    })
}

/// Whether a `VideoFrame` of a source shows HDR (PQ or HLG): by the project's declared color for
/// the source, else by the frame's own `colorSpace`.
pub(crate) fn frame_shows_hdr(
    declared: Option<ColorMetadata>,
    frame: &web_sys::VideoFrame,
) -> bool {
    declared.map_or_else(
        || {
            matches!(
                frame.color_space().transfer(),
                Some(
                    web_sys::VideoTransferCharacteristics::Pq
                        | web_sys::VideoTransferCharacteristics::Hlg
                )
            )
        },
        alpha2_render::is_hdr,
    )
}

/// The refusal of an HDR source's `kind` upload, which would show the browser's own conversion.
pub(crate) fn hdr_upload_refusal(source_id: &str, kind: &str) -> JsValue {
    invalid_input(format!(
        "source {source_id} is HDR (PQ or HLG): upload its frames' planes with uploadYuvFrame, \
         which converts them under the project's color pipeline; a {kind} upload would show \
         the browser's own conversion"
    ))
}
