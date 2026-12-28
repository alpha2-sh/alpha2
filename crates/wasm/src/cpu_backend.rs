use alpha2_engine::frame_store::{FramePair, FrameStore, KeptFrame, StoredFrame};
use alpha2_engine::{
    EngineProject, ExportPlaneStep, Exporter, FrameRenderer, FramesWithText, Player,
    QualityProfile, TextTextures,
};
use alpha2_media::{ColorMetadata, Orientation, VideoCodec, YuvEncoding};
use alpha2_render::{
    CpuImage, CpuRenderer, CpuSource, EffectId, Lut3dData, PlaneTarget, RenderControls, RenderSize,
    RgbaPixels, SourceAlpha, SourceFit, SourcePlane, SourcePresentation, SourceView,
    Yuv420pTargets, YuvFrame, YuvPlanes,
};
use alpha2_time::MediaTime;
use std::collections::HashSet;
use std::sync::Arc;
use wasm_bindgen::prelude::*;

use crate::error::Code;
use crate::interop::{
    export_status, frame_upload_receipt, js_safe_integer, resolved, set, video_color_space,
};
use crate::present::WebPlaybackResult;
use crate::project_cache::StalePresentations;
use crate::web::{
    CompiledKind, WebCompiledEffect, coded_error, export_waiting, internal_error, invalid_input,
    invalid_state, missing_frames, result_cache_json, typed_error,
};
use crate::working_set::{CPU_WORKING_SET_BYTES, pin_frame, working_set_refusal};

const DEFAULT_CPU_FRAME_BYTES: u64 = 256 << 20;

const RUNTIME_EFFECT_REFUSAL: &str = "runtime WGSL effects run only on a GPU, and this renderer \
     draws on the CPU (the browser offers no hardware GPU, or renderer \"cpu\" was asked for)";

#[wasm_bindgen(inline_js = r#"
export function alpha2Canvas2d(canvas) {
  const context = canvas.getContext("2d");
  if (context === null)
    throw new Error("the canvas has no 2D context: it already holds a WebGL or WebGPU one");
  return context;
}
let scratch;
export function alpha2PutRgba(context, pixels, width, height) {
  // WebAssembly linear memory can detach on growth; copy before passing to ImageData.
  const image = new ImageData(new Uint8ClampedArray(pixels), width, height);
  const canvas = context.canvas;
  if (canvas.width === width && canvas.height === height) {
    context.putImageData(image, 0, 0);
    return;
  }
  if (scratch === undefined || scratch.canvas.width !== width || scratch.canvas.height !== height)
    scratch = new OffscreenCanvas(width, height).getContext("2d");
  scratch.putImageData(image, 0, 0);
  context.imageSmoothingQuality = "high";
  context.globalCompositeOperation = "copy";
  context.drawImage(scratch.canvas, 0, 0, canvas.width, canvas.height);
}
let reader;
export function alpha2ImagePixels(image, width, height) {
  if (reader === undefined || reader.canvas.width !== width || reader.canvas.height !== height) {
    reader = new OffscreenCanvas(width, height).getContext("2d", { willReadFrequently: true });
    if (reader === null) throw new Error("the frame import could not create a 2D canvas");
    reader.globalCompositeOperation = "copy";
  }
  // Safari draws a frame with alpha source-over in a "copy" context.
  reader.clearRect(0, 0, width, height);
  reader.drawImage(image, 0, 0, width, height);
  return new Uint8Array(reader.getImageData(0, 0, width, height).data.buffer);
}
export function alpha2ResizeCanvas(canvas, width, height) {
  canvas.width = width;
  canvas.height = height;
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = alpha2Canvas2d, catch)]
    fn canvas_2d(canvas: &JsValue) -> Result<JsValue, JsValue>;

    #[wasm_bindgen(js_name = alpha2PutRgba, catch)]
    fn put_rgba(context: &JsValue, pixels: &[u8], width: u32, height: u32) -> Result<(), JsValue>;

    #[wasm_bindgen(js_name = alpha2ImagePixels, catch)]
    fn image_pixels(image: &JsValue, width: u32, height: u32) -> Result<Vec<u8>, JsValue>;

    #[wasm_bindgen(js_name = alpha2ResizeCanvas, catch)]
    fn resize_canvas(canvas: &JsValue, width: u32, height: u32) -> Result<(), JsValue>;
}

pub(crate) struct CpuFrame {
    source: CpuSource,
    raw: bool,
}

impl CpuFrame {
    pub(crate) fn retained_bytes(&self) -> u64 {
        self.source.retained_bytes()
    }
}

impl StoredFrame for CpuFrame {
    fn view(&self) -> SourceView<'_> {
        SourceView::cpu(&self.source)
    }
}

#[derive(Debug)]
struct UploadedPlanes {
    data: Vec<u8>,
    format: alpha2_media::YuvFormat,
    size: RenderSize,
    planes: [(usize, usize, u32); 4],
    color: ColorMetadata,
}

impl YuvPlanes for UploadedPlanes {
    fn frame(&self) -> YuvFrame<'_> {
        let plane = |index: usize| {
            let (offset, length, stride) = self.planes[index];
            SourcePlane {
                bytes: &self.data[offset..offset + length],
                stride,
            }
        };
        YuvFrame {
            format: self.format,
            planes: [plane(0), plane(1), plane(2)],
            alpha_plane: self.format.alpha.then(|| plane(3)),
            size: self.size,
            alpha: 1.0,
            color: Some(self.color),
        }
    }
}

struct ExportedFrame {
    index: u64,
    time: MediaTime,
    planes: Vec<u8>,
    size: RenderSize,
    color: ColorMetadata,
}

#[derive(Debug)]
struct PackedPixels(Vec<u8>);

impl RgbaPixels for PackedPixels {
    fn plane(&self) -> SourcePlane<'_> {
        SourcePlane {
            bytes: &self.0,
            stride: 0,
        }
    }
}

pub(crate) fn picture_bytes(size: RenderSize) -> u64 {
    u64::from(size.width) * u64::from(size.height) * 8
}

pub(crate) struct CpuState {
    pub(crate) renderer: CpuRenderer,
    canvas: Option<(JsValue, JsValue)>,
    pub(crate) frames: FrameStore<CpuFrame>,
    pub(crate) player: Player<Arc<CpuImage>>,
    runtime_effects: HashSet<EffectId>,
}

impl CpuState {
    pub(crate) fn new(canvas: &JsValue) -> Result<Self, JsValue> {
        let canvas = if canvas.is_undefined() || canvas.is_null() {
            None
        } else {
            let context = canvas_2d(canvas).map_err(|error| {
                coded_error(
                    Code::INVALID_INPUT,
                    format!(
                        "the CPU renderer cannot draw on this canvas: {}",
                        js_message(&error)
                    ),
                )
            })?;
            Some((canvas.clone(), context))
        };
        let mut frames = FrameStore::sized(CpuFrame::retained_bytes, DEFAULT_CPU_FRAME_BYTES);
        frames.set_working_set_limit(CPU_WORKING_SET_BYTES);
        Ok(Self {
            renderer: CpuRenderer::new(1),
            canvas,
            frames,
            player: Player::default(),
            runtime_effects: HashSet::new(),
        })
    }

    pub(crate) fn compile_effect(json: &str) -> Result<web_sys::js_sys::Promise, JsValue> {
        let definition = alpha2_engine::effect_request::EffectRequest::parse(json)
            .map_err(|error| coded_error(Code::EFFECT_ERROR, error))?;
        let compiled = WebCompiledEffect(CompiledKind::Cpu(EffectId::new(
            definition.id,
            definition.version,
        )));
        Ok(resolved(&compiled.into()))
    }

    pub(crate) fn register_compiled_effect(
        &mut self,
        compiled: WebCompiledEffect,
    ) -> Result<String, JsValue> {
        let label = compiled.id();
        let CompiledKind::Cpu(id) = compiled.0 else {
            return Err(coded_error(
                Code::EFFECT_ERROR,
                format!(
                    "effect {label} was compiled by a GPU renderer; compile it on this renderer"
                ),
            ));
        };
        if self.runtime_effects.contains(&id) {
            return Err(coded_error(
                Code::EFFECT_ERROR,
                format!(
                    "effect {} version {} is already registered",
                    id.as_str(),
                    id.version()
                ),
            ));
        }
        self.runtime_effects.insert(id);
        Ok(label)
    }

    pub(crate) fn unregister_effect(&mut self, id: String, version: u32) -> bool {
        self.runtime_effects.remove(&EffectId::new(id, version))
    }

    pub(crate) fn clear_effects(&mut self) {
        self.runtime_effects.clear();
    }

    pub(crate) fn project_runtime_effects(&self, project: &EngineProject) -> Vec<String> {
        project
            .effects()
            .into_iter()
            .map(|(id, version)| EffectId::new(id.to_owned(), version))
            .filter(|id| self.runtime_effects.contains(id))
            .map(|id| format!("{}@{}", id.as_str(), id.version()))
            .collect()
    }

    pub(crate) fn register_lut_3d(&mut self, id: String, cube: &str) -> Result<(), JsValue> {
        let data = Lut3dData::from_cube(cube).map_err(|error| typed_error(&error))?;
        self.renderer
            .register_lut3d(id, &data)
            .map_err(|error| typed_error(&error))
    }

    pub(crate) fn require_effects<'a>(
        &self,
        effects: impl IntoIterator<Item = (&'a str, u32)>,
    ) -> Result<(), JsValue> {
        for (id, version) in effects {
            if alpha2_render::EffectCatalog::project_effect_id(&self.renderer, id, version)
                .is_none()
            {
                return Err(effect_refusal(&self.runtime_effects, id, version));
            }
        }
        Ok(())
    }

    fn keep(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        frame: CpuFrame,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let bytes = frame.retained_bytes();
        let generation = match time {
            Some(time) => self.frames.insert((source_id.to_owned(), time), frame),
            None => self.frames.insert_image(source_id.to_owned(), frame),
        }
        .map_err(working_set_refusal)?;
        *source_uploads = source_uploads.saturating_add(1);
        frame_upload_receipt(generation, bytes)
    }

    fn settled(&self, source: &CpuSource) -> CpuFrame {
        let source = source.settled(&self.renderer);
        CpuFrame { source, raw: false }
    }

    fn rgba_source(
        &self,
        size: RenderSize,
        pixels: Vec<u8>,
        alpha: SourceAlpha,
        fit: SourceFit,
        orientation: Orientation,
    ) -> Result<CpuFrame, JsValue> {
        let source = self
            .renderer
            .present_rgba8(
                Arc::new(PackedPixels(pixels)),
                size,
                0,
                fit.stored(SourcePresentation {
                    orientation,
                    ..SourcePresentation::identity(size)
                }),
                alpha,
            )
            .map_err(|error| typed_error(&error))?;
        Ok(self.settled(&source))
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    pub(crate) fn upload_image_source(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        image: &JsValue,
        size: (u32, u32),
        declared: Option<ColorMetadata>,
        fit: SourceFit,
        orientation: Orientation,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let (hdr, kind) = match image.dyn_ref::<web_sys::VideoFrame>() {
            Some(frame) => (crate::web::frame_shows_hdr(declared, frame), "VideoFrame"),
            None => (declared.is_some_and(alpha2_render::is_hdr), "ImageBitmap"),
        };
        if hdr {
            return Err(crate::web::hdr_upload_refusal(source_id, kind));
        }
        let render_size = RenderSize::new(size.0, size.1).map_err(|error| typed_error(&error))?;
        let pixels = image_pixels(image, size.0, size.1).map_err(|error| {
            invalid_input(format!(
                "the browser could not read the frame's pixels: {}",
                js_message(&error)
            ))
        })?;
        let frame =
            self.rgba_source(render_size, pixels, SourceAlpha::Straight, fit, orientation)?;
        self.keep(source_id, Some(media_time_ticks), frame, source_uploads)
    }

    #[expect(clippy::too_many_arguments, reason = "Internal YUV upload helper.")]
    pub(crate) fn upload_yuv_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        format: alpha2_media::YuvFormat,
        coded: RenderSize,
        data: Vec<u8>,
        planes: [(usize, usize, u32); 4],
        color: ColorMetadata,
        presentation: SourcePresentation,
        policy: alpha2_render::ColorPolicy,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let (source, _) = self
            .renderer
            .present_yuv(
                Arc::new(UploadedPlanes {
                    data,
                    format,
                    size: coded,
                    planes,
                    color,
                }),
                presentation,
                policy,
            )
            .map_err(|error| typed_error(&error))?;
        let frame = self.settled(&source);
        self.keep(source_id, Some(media_time_ticks), frame, source_uploads)
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    pub(crate) fn upload_presented_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
        premultiplied: bool,
        fit: SourceFit,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let size = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        let frame = self.rgba_source(
            size,
            pixels,
            if premultiplied {
                SourceAlpha::Premultiplied
            } else {
                SourceAlpha::Straight
            },
            fit,
            Orientation::UPRIGHT,
        )?;
        self.keep(source_id, time, frame, source_uploads)
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    pub(crate) fn upload_presented_linear(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u16],
        fit: SourceFit,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let size = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        let bytes: Vec<u8> = pixels
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let source = self
            .renderer
            .present_linear_rgba16f(
                Arc::new(PackedPixels(bytes)),
                size,
                0,
                fit.stored(SourcePresentation::identity(size)),
            )
            .map_err(|error| typed_error(&error))?;
        let frame = self.settled(&source);
        self.keep(source_id, time, frame, source_uploads)
    }

    pub(crate) fn upload_raw_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u8],
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        let frame = raw_frame(width, height, pixels)?;
        self.keep(source_id, time, frame, source_uploads)
    }

    #[expect(clippy::too_many_arguments, reason = "Internal upload helper.")]
    pub(crate) fn upload_placed_rgba(
        &mut self,
        source_id: &str,
        time: Option<i64>,
        width: u32,
        height: u32,
        pixels: &[u8],
        canvas: RenderSize,
        source_uploads: &mut u64,
    ) -> Result<JsValue, JsValue> {
        if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
            return Err(invalid_input(
                "RGBA frame byte length does not match its dimensions",
            ));
        }
        let mut placed = vec![0; canvas.width as usize * canvas.height as usize * 4];
        if let Some(part) =
            crate::placement::centered((width, height), (canvas.width, canvas.height))
        {
            let length = part.size.0 as usize * 4;
            for row in 0..part.size.1 as usize {
                let from =
                    ((part.from.1 as usize + row) * width as usize + part.from.0 as usize) * 4;
                let to =
                    ((part.to.1 as usize + row) * canvas.width as usize + part.to.0 as usize) * 4;
                placed[to..to + length].copy_from_slice(&pixels[from..from + length]);
            }
        }
        let frame = raw_frame(canvas.width, canvas.height, &placed)?;
        self.keep(source_id, time, frame, source_uploads)
    }

    pub(crate) fn alias_video_frame(
        &mut self,
        source_id: &str,
        existing_media_time_ticks: i64,
        requested_media_time_ticks: i64,
        physical_source_reuses: &mut u64,
    ) -> Result<bool, JsValue> {
        let aliased = self
            .frames
            .alias(
                &(source_id.to_owned(), existing_media_time_ticks),
                (source_id.to_owned(), requested_media_time_ticks),
            )
            .map_err(working_set_refusal)?;
        if aliased {
            *physical_source_reuses = physical_source_reuses.saturating_add(1);
        }
        Ok(aliased)
    }

    pub(crate) fn follow_video_frame(
        &mut self,
        source_id: &str,
        media_time_ticks: i64,
        following_media_time_ticks: i64,
        presented_at_ticks: i64,
        at_ticks: i64,
    ) -> Result<bool, JsValue> {
        self.frames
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
            .map_err(working_set_refusal)
    }

    pub(crate) fn retain_frames_for_project(
        &mut self,
        previous: Option<&EngineProject>,
        snapshot: &EngineProject,
    ) {
        if let Some(previous) = previous {
            let stale = crate::project_cache::stale_sources(previous.project(), snapshot.project());
            self.frames.retain_sources(|source| !stale.contains(source));
            match crate::project_cache::stale_presentations(previous.project(), snapshot.project())
            {
                StalePresentations::All => self.frames.retain_values(|frame| frame.raw),
                StalePresentations::Sources(sources) => {
                    if !sources.is_empty() {
                        self.frames
                            .retain_entries(|source, frame| frame.raw || !sources.contains(source));
                    }
                }
            }
            let grown = crate::project_cache::grown_sources(previous, snapshot);
            if !grown.is_empty() {
                self.frames
                    .retain_entries(|source, frame| frame.raw || !grown.contains(source));
            }
        } else {
            self.frames.clear();
        }
    }

    pub(crate) fn resize_surface(&mut self, width: u32, height: u32) -> Result<(), JsValue> {
        RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        let (canvas, _) = self
            .canvas
            .as_ref()
            .ok_or_else(|| invalid_state("renderer was created without a canvas"))?;
        resize_canvas(canvas, width, height).map_err(|error| {
            internal_error(format!(
                "the canvas was not resized: {}",
                js_message(&error)
            ))
        })?;
        self.player.reset();
        Ok(())
    }

    pub(crate) fn capability_report(&self) -> Result<String, JsValue> {
        let report =
            alpha2_engine::CapabilityReport::cpu(alpha2_engine::Runtime::Browser, &self.renderer)
                .with_feature(
                    "renderer.gpu",
                    alpha2_engine::Feature::unavailable(
                        "this renderer draws on the CPU; the browser offers no WebGPU adapter or \
                         WebGL2 context, or the CPU renderer was asked for",
                    ),
                )
                .with_feature("renderer.cpu", alpha2_engine::Feature::available())
                .with_feature("frames.following", alpha2_engine::Feature::available())
                .with_feature(
                    "effects.runtime",
                    alpha2_engine::Feature::unavailable(RUNTIME_EFFECT_REFUSAL),
                );
        serde_json::to_string(&report).map_err(|error| internal_error(error.to_string()))
    }

    pub(crate) fn diagnostics(
        &self,
        source_uploads: u64,
        physical_source_reuses: u64,
    ) -> Result<String, JsValue> {
        let stats = self.renderer.stats();
        let (presented, repeated) = self.renderer.frame_outcomes();
        let value = serde_json::json!({
            "renderer": "cpu",
            "resultCache": result_cache_json(self.renderer.result_cache_stats()),
            "frames": { "presented": presented, "repeated": repeated },
            "cpu": {
                "threads": self.renderer.threads(),
                "graphs": stats.graphs,
                "nodes": stats.nodes,
                "renderMicros": stats.render_micros,
                "presentedSources": stats.presented_sources,
                "imageHighWaterBytes": stats.image_high_water_bytes,
            },
            "sourceFrames": {
                "count": self.frames.len(),
                "retired": self.frames.retired_len(),
                "retainedBytes": self.frames.retained_bytes(CpuFrame::retained_bytes),
                "uploads": source_uploads,
                "physicalReuses": physical_source_reuses,
            },
        });
        serde_json::to_string(&value).map_err(|error| internal_error(error.to_string()))
    }

    fn present(&self, picture: &CpuImage) -> Result<(), JsValue> {
        let Some((_, context)) = &self.canvas else {
            return Ok(());
        };
        let size = picture.size();
        let mut pixels = picture.read_rgba8();
        unpremultiply(&mut pixels);
        put_rgba(context, &pixels, size.width, size.height).map_err(|error| {
            internal_error(format!(
                "the canvas refused the frame: {}",
                js_message(&error)
            ))
        })
    }

    fn rendered_frame(
        planes: &[u8],
        size: RenderSize,
        index: Option<u64>,
        time: MediaTime,
        color: ColorMetadata,
    ) -> Result<web_sys::js_sys::Object, JsValue> {
        let (width, height) = (size.width, size.height);
        let luma = u64::from(width) * u64::from(height);
        let layout = web_sys::js_sys::Array::new();
        for (offset, stride) in [(0, width), (luma, width / 2), (luma + luma / 4, width / 2)] {
            let entry = web_sys::js_sys::Object::new();
            set(&entry, "offset", &js_safe_integer(offset, "plane offset")?)?;
            set(&entry, "stride", &JsValue::from_f64(f64::from(stride)))?;
            layout.push(&entry);
        }
        let result = web_sys::js_sys::Object::new();
        set(&result, "kind", &JsValue::from_str("rendered"))?;
        if let Some(index) = index {
            #[expect(clippy::cast_precision_loss, reason = "Frame index stays below 2^53.")]
            set(&result, "index", &JsValue::from_f64(index as f64))?;
        }
        set(
            &result,
            "timeTicks",
            &JsValue::from_str(&time.ticks().to_string()),
        )?;
        set(&result, "width", &JsValue::from_f64(f64::from(width)))?;
        set(&result, "height", &JsValue::from_f64(f64::from(height)))?;
        set(&result, "format", &JsValue::from_str("I420"))?;
        set(&result, "colorSpace", &video_color_space(color)?)?;
        set(&result, "layout", &layout)?;
        let pixels = crate::interop::copy_out_bytes(planes)
            .map_err(|error| crate::interop::copy_out_failure(&error))?;
        set(&result, "pixels", &pixels)?;
        Ok(result)
    }

    fn next_export_frame(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<Result<ExportedFrame, JsValue>, JsValue> {
        let size = exporter
            .render_size(project)
            .map_err(|error| typed_error(&error))?;
        if let Some(time) = exporter.pending_time() {
            texts
                .prepare_at(&self.renderer, project, time, size)
                .map_err(|error| typed_error(&error))?;
        }
        let mut planes = i420_buffer(size);
        let step = {
            let mut targets = i420_targets(&mut planes, size);
            exporter
                .render_next_into_yuv420p(
                    project,
                    &self.renderer,
                    &FramesWithText::new(&self.frames, texts),
                    &mut targets,
                    None,
                )
                .map_err(|error| cpu_engine_error(&self.runtime_effects, &error))?
        };
        match step {
            ExportPlaneStep::Complete => {
                self.frames.unpin();
                Ok(Err(export_status("complete", None, &[])?))
            }
            ExportPlaneStep::Waiting {
                time,
                missing_sources,
            } => {
                pin_frame(&mut self.frames, project, time)?;
                Ok(Err(export_waiting(project, time, &missing_sources)?))
            }
            ExportPlaneStep::Rendered { index, time } => {
                self.frames.unpin();
                Ok(Ok(ExportedFrame {
                    index,
                    time,
                    planes,
                    size,
                    color: exporter.encoding().color,
                }))
            }
        }
    }

    pub(crate) fn export_frame(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<web_sys::js_sys::Promise, JsValue> {
        Ok(resolved(
            &match self.next_export_frame(project, exporter, texts)? {
                Ok(frame) => Self::rendered_frame(
                    &frame.planes,
                    frame.size,
                    Some(frame.index),
                    frame.time,
                    frame.color,
                )?
                .into(),
                Err(status) => status,
            },
        ))
    }

    pub(crate) fn begin_export_frame(
        &mut self,
        project: &EngineProject,
        exporter: &mut Exporter,
        texts: &mut TextTextures,
    ) -> Result<JsValue, JsValue> {
        let rendered = match self.next_export_frame(project, exporter, texts)? {
            Ok(rendered) => rendered,
            Err(status) => return Ok(status),
        };
        let frame = Self::rendered_frame(
            &rendered.planes,
            rendered.size,
            Some(rendered.index),
            rendered.time,
            rendered.color,
        )?;
        ticket(
            Some(rendered.index),
            rendered.time,
            rendered.planes.len() as u64,
            &frame,
        )
    }

    pub(crate) fn begin_export_at(
        &mut self,
        project: &EngineProject,
        texts: &mut TextTextures,
        time_ticks: i64,
        codec: VideoCodec,
        pixels: alpha2_media::PixelLayout,
    ) -> Result<JsValue, JsValue> {
        let encoding = YuvEncoding::export(codec);
        let time = MediaTime(time_ticks);
        let mut frame = project
            .evaluate(time)
            .map_err(|error| typed_error(&error))?;
        if pixels.alpha {
            frame.background = None;
        }
        alpha2_engine::check_frame_effects(&self.renderer, &frame)
            .map_err(|error| cpu_engine_error(&self.runtime_effects, &error))?;
        let quality = QualityProfile::export();
        let size = quality
            .export_size(&project.project().settings)
            .map_err(|error| typed_error(&error))?;
        Self::use_export_quality(&self.renderer);
        texts
            .prepare(&self.renderer, &frame, size)
            .map_err(|error| typed_error(&error))?;
        if !pixels.is_yuv420p() {
            let (mut memory, layout, offsets) = crate::interop::tight_planes(pixels, size)?;
            let report = self
                .renderer
                .render_frame_into_planes(
                    size,
                    &frame,
                    &FramesWithText::new(&self.frames, texts),
                    encoding,
                    pixels,
                    &mut crate::interop::plane_targets(&mut memory, &offsets),
                )
                .map_err(|error| typed_error(&error))?;
            if !report.is_complete() {
                pin_frame(&mut self.frames, project, time)?;
                return export_waiting(project, time, &report.missing_sources);
            }
            self.frames.unpin();
            let rendered = Self::rendered_frame(&memory, size, None, time, encoding.color)?;
            set(
                &rendered,
                "format",
                &JsValue::from_str(crate::interop::webcodecs_format(pixels)),
            )?;
            set(&rendered, "layout", &layout)?;
            return ticket(None, time, memory.len() as u64, &rendered);
        }
        let mut planes = i420_buffer(size);
        let report = {
            let mut targets = i420_targets(&mut planes, size);
            self.renderer
                .render_frame_into_yuv420p(
                    size,
                    &frame,
                    &FramesWithText::new(&self.frames, texts),
                    encoding,
                    &mut targets,
                )
                .map_err(|error| typed_error(&error))?
        };
        if !report.is_complete() {
            pin_frame(&mut self.frames, project, time)?;
            return export_waiting(project, time, &report.missing_sources);
        }
        self.frames.unpin();
        let rendered = Self::rendered_frame(&planes, size, None, time, encoding.color)?;
        ticket(None, time, planes.len() as u64, &rendered)
    }

    pub(crate) fn set_preview_scale(&mut self, scale: f32) -> Result<(), JsValue> {
        let player = Player::new(self.player.quality().with_resolution_scale(scale))
            .map_err(|error| typed_error(&error))?
            .with_missing_frame_policy(self.player.missing_frame_policy())
            .with_prefetch_frames(self.player.prefetch_frames());
        self.player = player;
        Ok(())
    }

    pub(crate) fn set_preview_shutter_samples(
        &mut self,
        samples: Option<u32>,
    ) -> Result<(), JsValue> {
        let player = Player::new(self.player.quality().with_shutter_samples(samples))
            .map_err(|error| typed_error(&error))?
            .with_missing_frame_policy(self.player.missing_frame_policy())
            .with_prefetch_frames(self.player.prefetch_frames());
        self.player = player;
        Ok(())
    }

    pub(crate) fn preview_size(&self, project: &EngineProject) -> Result<Vec<u32>, JsValue> {
        let size = self
            .player
            .render_size(project)
            .map_err(|error| typed_error(&error))?;
        Ok(vec![size.width, size.height])
    }

    fn use_export_quality(renderer: &CpuRenderer) {
        let quality = QualityProfile::export();
        renderer.set_texture_budget_bytes(quality.texture_budget_bytes);
        renderer.set_quality_controls(quality.max_filter_samples);
    }

    pub(crate) fn read_rgba_at(
        &mut self,
        project: &EngineProject,
        texts: &mut TextTextures,
        time_ticks: i64,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, JsValue> {
        let size = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
        let time = MediaTime(time_ticks);
        Self::use_export_quality(&self.renderer);
        texts
            .prepare_at(&self.renderer, project, time, size)
            .map_err(|error| typed_error(&error))?;
        let frame = project
            .evaluate(time)
            .map_err(|error| typed_error(&error))?;
        let output = self
            .renderer
            .render_frame(size, &frame, &FramesWithText::new(&self.frames, texts))
            .map_err(|error| typed_error(&error))?;
        let Some(picture) = output.texture else {
            pin_frame(&mut self.frames, project, time)?;
            return Err(coded_error(
                Code::MISSING_INPUT,
                format!("a source frame at {time_ticks} has not been uploaded"),
            ));
        };
        self.frames.unpin();
        let mut pixels = picture.read_rgba8();
        unpremultiply(&mut pixels);
        Ok(pixels)
    }

    pub(crate) fn render_at(
        &mut self,
        project: &EngineProject,
        texts: &mut TextTextures,
        time_ticks: i64,
    ) -> Result<String, JsValue> {
        let size = self
            .player
            .render_size(project)
            .map_err(|error| typed_error(&error))?;
        texts
            .prepare_at(&self.renderer, project, MediaTime(time_ticks), size)
            .map_err(|error| typed_error(&error))?;
        let playback = self
            .player
            .render_at(
                project,
                &self.renderer,
                &FramesWithText::new(&self.frames, texts),
                MediaTime(time_ticks),
            )
            .map_err(|error| cpu_engine_error(&self.runtime_effects, &error))?;
        if playback.missing_sources.is_empty() {
            self.frames.unpin();
        } else {
            pin_frame(&mut self.frames, project, playback.requested_time)?;
        }
        let missing_frames =
            missing_frames(project, playback.requested_time, &playback.missing_sources)?;
        let result = WebPlaybackResult {
            requested_time_ticks: playback.requested_time.ticks(),
            presented_time_ticks: playback.presented_time.map(MediaTime::ticks),
            missing_sources: playback
                .missing_sources
                .iter()
                .map(ToString::to_string)
                .collect(),
            missing_frames,
            degraded_sources: Vec::new(),
            repeated: playback.repeated,
            unchanged: playback.unchanged,
        };
        let picture = playback
            .texture
            .filter(|_| !playback.unchanged)
            .map(Arc::clone);
        if let Some(picture) = picture {
            self.present(&picture)?;
        }
        serde_json::to_string(&result).map_err(|error| internal_error(error.to_string()))
    }
}

fn raw_frame(width: u32, height: u32, pixels: &[u8]) -> Result<CpuFrame, JsValue> {
    let size = RenderSize::new(width, height).map_err(|error| typed_error(&error))?;
    if pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(invalid_input(
            "RGBA frame byte length does not match its dimensions",
        ));
    }
    let picture =
        CpuImage::from_premultiplied_rgba8(size, pixels).map_err(|error| typed_error(&error))?;
    Ok(CpuFrame {
        source: CpuSource::image(Arc::new(picture)),
        raw: true,
    })
}

fn i420_buffer(size: RenderSize) -> Vec<u8> {
    let luma = size.width as usize * size.height as usize;
    vec![0; luma + luma / 2]
}

fn i420_targets(planes: &mut [u8], size: RenderSize) -> Yuv420pTargets<'_> {
    let width = size.width as usize;
    let luma = width * size.height as usize;
    let (y, chroma) = planes.split_at_mut(luma);
    let (u, v) = chroma.split_at_mut(luma / 4);
    Yuv420pTargets {
        y: PlaneTarget::new(y, width),
        u: PlaneTarget::new(u, width / 2),
        v: PlaneTarget::new(v, width / 2),
    }
}

fn ticket(
    index: Option<u64>,
    time: MediaTime,
    bytes: u64,
    frame: &web_sys::js_sys::Object,
) -> Result<JsValue, JsValue> {
    let result = web_sys::js_sys::Object::new();
    set(&result, "kind", &JsValue::from_str("rendered"))?;
    if let Some(index) = index {
        #[expect(clippy::cast_precision_loss, reason = "Frame index stays below 2^53.")]
        set(&result, "index", &JsValue::from_f64(index as f64))?;
    }
    set(
        &result,
        "timeTicks",
        &JsValue::from_str(&time.ticks().to_string()),
    )?;
    set(
        &result,
        "retainedBytes",
        &js_safe_integer(bytes, "frame byte count")?,
    )?;
    set(&result, "readback", resolved(frame).as_ref())?;
    Ok(result.into())
}

fn cpu_engine_error(
    runtime_effects: &HashSet<EffectId>,
    error: &alpha2_engine::EngineError,
) -> JsValue {
    if let alpha2_engine::EngineError::UnregisteredEffect { effect, version } = error {
        return effect_refusal(runtime_effects, effect, *version);
    }
    typed_error(error)
}

fn effect_refusal(runtime_effects: &HashSet<EffectId>, id: &str, version: u32) -> JsValue {
    let message = if runtime_effects.contains(&EffectId::new(id.to_owned(), version)) {
        format!(
            "effect {id}@{version} is a runtime WGSL effect, which has no CPU implementation: \
             {RUNTIME_EFFECT_REFUSAL}; remove the effect, or render on a GPU with renderer \
             \"gpu\" (a software adapter works, much slower)"
        )
    } else {
        format!("project requires unregistered effect {id}@{version}")
    };
    coded_error(Code::EFFECT_ERROR, message)
}

fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 || alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            let straight = (u16::from(*channel) * 255 + alpha / 2) / alpha;
            *channel = u8::try_from(straight.min(255)).unwrap_or(u8::MAX);
        }
    }
}

fn js_message(error: &JsValue) -> String {
    web_sys::js_sys::Reflect::get(error, &JsValue::from_str("message"))
        .ok()
        .and_then(|message| message.as_string())
        .or_else(|| error.as_string())
        .unwrap_or_else(|| format!("{error:?}"))
}
