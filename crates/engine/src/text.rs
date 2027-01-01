//! Text rendering for captions, text generators and layouts, rasterized by the portable text host.
//!
//! The engine draws text from host-registered font bytes, so browser preview and native export
//! draw identical pixels given the same fonts. A host keeps one [`TextTextures`] beside its frame
//! provider, calls [`TextTextures::prepare`] before each frame, and answers
//! [`crate::FrameProvider::text`] from it.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use alpha2_eval::{FrameDesc, GeneratorPlan, LayoutPlan, StepOp};
use alpha2_layout::{
    PictureSize, ShadowPixels, TextAnimation, TextBounds, TextDraw, animated_text_key, shaped_key,
    text_draw,
};
use alpha2_media::CancelToken;
use alpha2_model::{Generator, TextContent, TextStyle};
use alpha2_render::{
    CpuImage, CpuRenderer, CpuSource, RenderCacheKey, RenderError, RenderSize, Renderer,
    SourceView, UploadTexture,
};
use alpha2_text::{
    CheckedFont, ClusterState, ShapedText, TextFont, TextLayout, TextRasterError,
    TextRasterRequest, TextRasterizer,
};

use crate::layout::PreparedLayout;

pub(crate) fn picture(size: RenderSize) -> PictureSize {
    PictureSize::new(size.width, size.height).expect("a render size is a picture size")
}

/// High 64 bits of a text cache key before the font set is added. Never zero, so text keys never
/// collide with host source keys ([`RenderCacheKey::source`]).
const TEXT_CACHE_DOMAIN: u64 = 0x6361_7074_696f_6e73;

/// Next font set identity; every store and every added font takes a new one.
static NEXT_FONT_SET: AtomicU64 = AtomicU64::new(1);

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a clamped reach in pixels"
)]
fn shadow_reach<'s>(shadows: impl Iterator<Item = &'s ShadowPixels>) -> [u32; 4] {
    shadows
        .fold([0.0_f32; 4], |held, shadow| {
            let reach = alpha2_render::gaussian_reach_pixels(shadow.sigma) + 1.0;
            let [x, y] = shadow.offset;
            [
                held[0].max(reach - x),
                held[1].max(reach - y),
                held[2].max(reach + x),
                held[3].max(reach + y),
            ]
        })
        .map(|side| side.ceil() as u32)
}

/// Rasterized texts kept between frames, beyond those of the current frame.
const RETAINED_TEXTS: usize = 16;

const RETAINED_TEXT_BYTES: usize = 64 << 20;

/// Resolved layouts kept between frames, beyond those of the current frame.
const RETAINED_LAYOUTS: usize = 8;

const RECENTLY_USED_KEPT: usize = 4 * alpha2_model::MAX_LAYOUT_TEXTS;

/// Where [`TextTextures`] keeps rasterized pixels: a GPU texture or CPU memory.
pub trait TextUpload {
    /// Stores tightly packed premultiplied sRGB-encoded RGBA of `size` as a text source.
    ///
    /// # Errors
    /// Returns [`RenderError::InvalidImageData`] when `rgba8` does not match `size`, or an upload
    /// failure.
    fn upload_text(&self, size: RenderSize, rgba8: &[u8]) -> Result<TextPixels, RenderError>;
}

/// The pixels of one prepared text.
#[derive(Debug)]
pub struct TextPixels(TextStorage);

#[derive(Debug)]
enum TextStorage {
    Gpu(UploadTexture),
    Cpu(CpuSource),
}

impl TextPixels {
    fn view(&self) -> SourceView<'_> {
        match &self.0 {
            TextStorage::Gpu(texture) => SourceView::from(texture),
            TextStorage::Cpu(source) => SourceView::cpu(source),
        }
    }
}

impl TextUpload for Renderer {
    fn upload_text(&self, size: RenderSize, rgba8: &[u8]) -> Result<TextPixels, RenderError> {
        self.upload_rgba8(size, rgba8)
            .map(|texture| TextPixels(TextStorage::Gpu(texture)))
    }
}

impl TextUpload for CpuRenderer {
    fn upload_text(&self, size: RenderSize, rgba8: &[u8]) -> Result<TextPixels, RenderError> {
        let picture = CpuImage::from_premultiplied_rgba8(size, rgba8)?;
        Ok(TextPixels(TextStorage::Cpu(CpuSource::image(Arc::new(
            picture,
        )))))
    }
}

/// One prepared text: its texture, pixel size and layout box position.
#[derive(Clone, Copy, Debug)]
pub struct TextTexture<'a> {
    /// Premultiplied, sRGB-encoded RGBA, as every source texture.
    pub texture: SourceView<'a>,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pixel margin on each side of the decorated text for overflowing ink (such as accents),
    /// `[left, top, right, bottom]`. Placement ignores it, so such ink never moves the text.
    pub margin: [u32; 4],
    /// Result cache key for this texture, or `None` to bypass the cache. Like
    /// [`crate::FrameProvider::source_key`], it promises the pixels depend on nothing else.
    pub cache_key: Option<RenderCacheKey>,
    /// Background boxes as a separate texture (with its cache key) when the text has both boxes
    /// and shadows, since shadows lie between them. `texture` then holds no boxes.
    pub background: Option<(SourceView<'a>, Option<RenderCacheKey>)>,
    /// Glyph shadows, first on top, in picture pixels.
    pub shadows: &'a [ShadowPixels],
    /// When runs cast their own shadows, each caster plane with its shadows, the first casting
    /// `shadows` in place of the glyphs; none otherwise.
    pub casters: TextCasters<'a>,
    /// When the text's boxes bleed, those boxes, left out of every texture and drawn beneath
    /// them out to the picture's edges.
    pub bleed: Option<&'a crate::TextBleed>,
}

/// The caster planes of a prepared text ([`TextTexture::casters`]).
#[derive(Clone, Copy, Debug)]
pub struct TextCasters<'a> {
    planes: &'a [Arc<TextPixels>],
    shadows: &'a [ShadowPixels],
    run_shadows: &'a [Vec<ShadowPixels>],
    key: (u64, u64),
}

impl<'a> TextCasters<'a> {
    /// No caster planes: the glyphs cast the text's shadows.
    pub const NONE: Self = Self {
        planes: &[],
        shadows: &[],
        run_shadows: &[],
        key: (0, 0),
    };

    /// Whether there are none.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.planes.is_empty()
    }

    /// Each plane with its shadows, in plane order.
    pub fn iter(&self) -> impl Iterator<Item = TextCaster<'a>> + use<'a> {
        let (domain, content) = self.key;
        let (shadows, run_shadows) = (self.shadows, self.run_shadows);
        self.planes.iter().enumerate().map(move |(plane, texture)| {
            let high = domain ^ (1 << 61) ^ ((plane as u64) << 56);
            TextCaster {
                texture: texture.view(),
                cache_key: Some(RenderCacheKey::from_value(
                    (u128::from(high) << 64) | u128::from(content),
                )),
                shadows: match plane {
                    0 => shadows,
                    plane => run_shadows.get(plane - 1).map_or(&[], Vec::as_slice),
                },
            }
        })
    }
}

/// A text's glyphs of the runs that cast one shadow list, and that list.
#[derive(Clone, Copy, Debug)]
pub struct TextCaster<'a> {
    /// Premultiplied, sRGB-encoded RGBA, the size of the text's texture.
    pub texture: SourceView<'a>,
    /// Result cache key for this plane, as [`TextTexture::cache_key`].
    pub cache_key: Option<RenderCacheKey>,
    /// The shadows this plane casts, first on top, in picture pixels.
    pub shadows: &'a [ShadowPixels],
}

impl<'a> TextTexture<'a> {
    pub(crate) fn every_shadow(&self) -> impl Iterator<Item = &'a ShadowPixels> + use<'a> {
        self.shadows.iter().chain(
            self.casters
                .iter()
                .skip(1)
                .flat_map(|caster| caster.shadows),
        )
    }
}

/// Why text could not be prepared.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum TextError {
    /// The text host refused: no fonts, a malformed font, or a text too large to rasterize.
    Raster(TextRasterError),
    /// The rasterized text could not be uploaded.
    Render(RenderError),
}

impl fmt::Display for TextError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Raster(TextRasterError::NoFonts) => {
                formatter.write_str("the project shows text, but no fonts were registered")
            }
            Self::Raster(error) => write!(formatter, "text failed: {error}"),
            Self::Render(error) => write!(formatter, "text upload failed: {error}"),
        }
    }
}

impl std::error::Error for TextError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Raster(error) => Some(error),
            Self::Render(error) => Some(error),
        }
    }
}

struct TextEntry {
    texture: Arc<TextPixels>,
    background: Option<Arc<TextPixels>>,
    shadows: Vec<ShadowPixels>,
    casters: Vec<Arc<TextPixels>>,
    run_shadows: Vec<Vec<ShadowPixels>>,
    bleed: Option<Arc<crate::TextBleed>>,
    /// Pixel identity: the static key, mixed with the animator state hash when animated, so
    /// identical animation moments share pixels and cache entries.
    content: u64,
    width: u32,
    height: u32,
    margin: [u32; 4],
    /// Where the layout box's top-left corner lies in the texture.
    corner: [u32; 2],
    last_used: u64,
}

/// A layout resolved at one size, with its text requests for re-rasterizing evicted texts.
struct LayoutEntry {
    prepared: Arc<PreparedLayout>,
    requests: Vec<(u64, TextDraw)>,
    last_used: u64,
}

impl TextEntry {
    fn planes(&self) -> impl Iterator<Item = &Arc<TextPixels>> {
        std::iter::once(&self.texture)
            .chain(&self.background)
            .chain(&self.casters)
    }

    const fn bytes_of_one_plane(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

struct Recent<T> {
    held: HashMap<u64, (Arc<T>, u64)>,
    made: u64,
}

impl<T> Recent<T> {
    fn new() -> Self {
        Self {
            held: HashMap::new(),
            made: 0,
        }
    }

    fn get_or_make<E>(
        &mut self,
        key: u64,
        frame: u64,
        make: impl FnOnce() -> Result<T, E>,
    ) -> Result<Arc<T>, E> {
        if let Some((held, last_used)) = self.held.get_mut(&key) {
            *last_used = frame;
            return Ok(Arc::clone(held));
        }
        self.made += 1;
        let value = Arc::new(make()?);
        if self.held.len() >= RECENTLY_USED_KEPT
            && let Some(oldest) = self
                .held
                .iter()
                .min_by_key(|(_, (_, last_used))| *last_used)
                .map(|(key, _)| *key)
        {
            self.held.remove(&oldest);
        }
        self.held.insert(key, (Arc::clone(&value), frame));
        Ok(value)
    }
}

/// Fonts and the texts rasterized with them, keyed by content and render size.
pub struct TextTextures {
    rasterizer: TextRasterizer,
    /// Font set identity from [`NEXT_FONT_SET`].
    font_set: u64,
    entries: HashMap<u64, TextEntry>,
    /// Resolved layouts by [`layout_key`].
    layouts: HashMap<u128, LayoutEntry>,
    /// Texts shaped for layout, by [`shaped_key`].
    shaped: Recent<ShapedText>,
    laid_out: Recent<TextLayout>,
    caption_shifts: crate::caption_stack::CaptionShifts,
    /// Layout resolutions so far (a static layout resolves once).
    resolves: u64,
    frame: u64,
}

impl fmt::Debug for TextTextures {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TextTextures")
            .field("fonts", &self.rasterizer.font_count())
            .field("texts", &self.entries.len())
            .field("layouts", &self.layouts.len())
            .finish_non_exhaustive()
    }
}

impl Default for TextTextures {
    fn default() -> Self {
        Self::new()
    }
}

impl TextTextures {
    /// No fonts and no texts.
    #[must_use]
    pub fn new() -> Self {
        Self {
            rasterizer: TextRasterizer::empty(),
            font_set: NEXT_FONT_SET.fetch_add(1, Ordering::Relaxed),
            entries: HashMap::new(),
            layouts: HashMap::new(),
            shaped: Recent::new(),
            laid_out: Recent::new(),
            caption_shifts: crate::caption_stack::CaptionShifts::default(),
            resolves: 0,
            frame: 0,
        }
    }

    /// Appends an `OpenType` font to the fallback stack and drops rasterized texts.
    ///
    /// # Errors
    /// Returns [`TextError::Raster`] for malformed font bytes.
    pub fn add_font(
        &mut self,
        family: impl Into<String>,
        bytes: impl Into<Arc<[u8]>>,
        face_index: u32,
    ) -> Result<(), TextError> {
        let font = CheckedFont::new(TextFont {
            family: family.into(),
            bytes: bytes.into(),
            face_index,
        })
        .map_err(TextError::Raster)?;
        self.add_checked_font(font)
    }

    /// As [`Self::add_font`], for a face that has been checked.
    ///
    /// # Errors
    /// Returns [`TextError::Raster`] when the face cannot be opened.
    pub fn add_checked_font(&mut self, font: CheckedFont) -> Result<(), TextError> {
        self.rasterizer
            .add_checked_font(font)
            .map_err(TextError::Raster)?;
        self.entries.clear();
        self.layouts.clear();
        self.shaped.held.clear();
        self.laid_out.held.clear();
        self.caption_shifts.clear();
        self.font_set = NEXT_FONT_SET.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Fonts in the fallback stack.
    #[must_use]
    pub fn font_count(&self) -> usize {
        self.rasterizer.font_count()
    }

    /// Requested families no registered font has, sorted
    /// ([`alpha2_text::TextRasterizer::unmatched_families`]).
    #[must_use]
    pub fn unmatched_font_families(&self) -> Vec<String> {
        self.rasterizer.unmatched_families()
    }

    /// Lists the families `frame`'s texts name that no registered font has, as [`Self::prepare`]
    /// does, for a frame shown without preparing it.
    pub fn note_font_families(&self, frame: &FrameDesc) {
        for text in frame_texts(frame) {
            self.note_text(&text);
        }
        for (plan, time) in frame_layouts(frame) {
            self.note_layout(&plan.evaluate(time));
        }
    }

    fn note_text(&self, text: &FrameText<'_>) {
        crate::text_families::text_families(text.content, text.style, &mut |family| {
            self.rasterizer.note_family(family);
        });
    }

    fn note_layout(&self, layout: &alpha2_eval::EvaluatedLayout) {
        crate::text_families::layout_families(layout, &mut |family| {
            self.rasterizer.note_family(family);
        });
    }

    /// Rasterizes and uploads every text and resolves every layout `frame` shows at `size` that is
    /// not already held, evicting the least recently shown beyond a small number.
    ///
    /// # Errors
    /// Returns [`TextError`] when a text cannot be rasterized or uploaded;
    /// with no fonts registered, only if the frame shows one.
    pub fn prepare(
        &mut self,
        renderer: &dyn TextUpload,
        frame: &FrameDesc,
        size: RenderSize,
    ) -> Result<(), TextError> {
        self.prepare_until(renderer, frame, size, &CancelToken::default())
    }

    fn prepare_until(
        &mut self,
        renderer: &dyn TextUpload,
        frame: &FrameDesc,
        size: RenderSize,
        stop: &CancelToken,
    ) -> Result<(), TextError> {
        self.frame += 1;
        let picture = picture(size);
        for text in frame_texts(frame) {
            check_stop(stop)?;
            self.note_text(&text);
            let key = animated_text_key(text.content, text.style, picture, text.time);
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.last_used = self.frame;
                continue;
            }
            let content = alpha2_layout::TextAt::new(text.content, text.time);
            let frame_number = self.frame;
            let fitted = alpha2_layout::fit_text(&content, text.style, picture, |request| {
                self.shape(request, frame_number)
            })
            .map_err(TextError::Raster)?;
            let mut draw = text_draw(&content, text.style, picture, key, fitted.font_pixels);
            if !text.style.animators.is_empty() {
                draw.animation = Some(TextAnimation {
                    animators: alpha2_eval::sample_text_animators(&text.style.animators, text.time),
                    runs: text.content.runs().to_vec(),
                    time: text.time,
                });
            }
            self.rasterize(renderer, key, &draw)?;
        }
        for caption in frame
            .captions
            .iter()
            .filter(|caption| !caption.over.is_empty())
        {
            self.caption_shifts.prepare(
                &self.rasterizer,
                (caption.stack, caption.cue),
                size,
                self.frame,
                stop,
            )?;
        }
        for (plan, time) in frame_layouts(frame) {
            check_stop(stop)?;
            self.prepare_layout(renderer, plan, time, size, stop)?;
        }
        while self.layouts.len() > RETAINED_LAYOUTS {
            let Some(oldest) = self
                .layouts
                .iter()
                .filter(|(_, entry)| entry.last_used < self.frame)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            self.layouts.remove(&oldest);
        }
        while self.entries.len() > RETAINED_TEXTS || self.held_text_bytes() > RETAINED_TEXT_BYTES {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.last_used < self.frame)
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| *key)
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
        Ok(())
    }

    pub(crate) fn held_text_bytes(&self) -> usize {
        self.entries
            .values()
            .flat_map(|entry| {
                entry
                    .planes()
                    .map(|plane| (Arc::as_ptr(plane), entry.bytes_of_one_plane()))
            })
            .collect::<HashMap<_, _>>()
            .into_values()
            .sum()
    }

    #[cfg(test)]
    pub(crate) fn held_texts(&self) -> usize {
        self.entries.len()
    }

    fn states(&mut self, draw: &TextDraw) -> Result<Option<(Vec<ClusterState>, u64)>, TextError> {
        if draw.animation.is_none() {
            return Ok(None);
        }
        let layout = self
            .laid_out
            .get_or_make(text_key_of(&draw.request), self.frame, || {
                self.rasterizer.layout(&draw.request)
            })
            .map_err(TextError::Raster)?;
        Ok(draw.states(&layout))
    }

    fn rasterize(
        &mut self,
        renderer: &dyn TextUpload,
        key: u64,
        draw: &TextDraw,
    ) -> Result<(), TextError> {
        let request = &draw.request;
        let states = self.states(draw)?;
        let content = match &states {
            // Identical animation moments share pixels; an all-identity state (hash 0) matches the
            // static text.
            Some((_, hash)) => Some(match *hash {
                0 => text_key_of(request),
                hash => mix_key(text_key_of(request), hash),
            }),
            None if !draw.shadows.is_empty() || !draw.run_shadows.is_empty() => {
                Some(text_key_of(request))
            }
            None => None,
        };
        let content = match content {
            Some(content) => {
                if let Some(held) = self.entries.values().find(|entry| entry.content == content) {
                    let shared = TextEntry {
                        texture: Arc::clone(&held.texture),
                        background: held.background.clone(),
                        shadows: draw.shadows.clone(),
                        casters: held.casters.clone(),
                        run_shadows: draw.run_shadows.clone(),
                        bleed: held.bleed.clone(),
                        content,
                        width: held.width,
                        height: held.height,
                        margin: held.margin,
                        corner: held.corner,
                        last_used: self.frame,
                    };
                    self.entries.insert(key, shared);
                    return Ok(());
                }
                content
            }
            None => key,
        };
        let raster = match &states {
            Some((states, hash)) if *hash != 0 => self
                .rasterizer
                .rasterize_animated(request, states)
                .map_err(TextError::Raster)?,
            _ => self
                .rasterizer
                .rasterize(request)
                .map_err(TextError::Raster)?,
        };
        // Each text is rasterized once per key; keep no copy.
        self.rasterizer.invalidate(key);
        let texture_size = &raster.descriptor.texture;
        let corner = [raster.margins[0], raster.margins[1]];
        let [across, down] = request.decoration_margin();
        let decoration = [across, down, across, down];
        let margin =
            std::array::from_fn(|side| raster.margins[side].saturating_sub(decoration[side]));
        let size =
            RenderSize::new(texture_size.width, texture_size.height).map_err(TextError::Render)?;
        let texture = renderer
            .upload_text(size, &raster.pixels.rgba8)
            .map_err(TextError::Render)?;
        let background = raster
            .background
            .as_deref()
            .map(|rgba8| renderer.upload_text(size, rgba8))
            .transpose()
            .map_err(TextError::Render)?;
        let casters = if draw.run_shadows.is_empty() {
            Vec::new()
        } else {
            raster
                .casters
                .iter()
                .map(|rgba8| renderer.upload_text(size, rgba8))
                .collect::<Result<Vec<_>, _>>()
                .map_err(TextError::Render)?
        };
        // Pixels are `Send` on native targets, where hosts move the store between threads; wasm
        // is single-threaded.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let (texture, background, casters) = (
            Arc::new(texture),
            background.map(Arc::new),
            casters.into_iter().map(Arc::new).collect(),
        );
        let bleed = crate::TextBleed::of(request, &raster);
        self.entries.insert(
            key,
            TextEntry {
                texture,
                background,
                shadows: draw.shadows.clone(),
                casters,
                run_shadows: draw.run_shadows.clone(),
                bleed,
                content,
                width: texture_size.width,
                height: texture_size.height,
                margin,
                corner,
                last_used: self.frame,
            },
        );
        Ok(())
    }

    /// Resolves `plan` at `time` and `size` and rasterizes its texts. A held layout only
    /// re-rasterizes evicted texts.
    fn prepare_layout(
        &mut self,
        renderer: &dyn TextUpload,
        plan: &LayoutPlan,
        time: alpha2_time::MediaTime,
        size: RenderSize,
        stop: &CancelToken,
    ) -> Result<(), TextError> {
        let evaluated = plan.evaluate(time);
        self.note_layout(&evaluated);
        let key = layout_key(evaluated.key, size);
        if let Some(entry) = self.layouts.get_mut(&key) {
            entry.last_used = self.frame;
            let requests = entry.requests.clone();
            for (text, request) in &requests {
                match self.entries.get_mut(text) {
                    Some(held) => held.last_used = self.frame,
                    None => self.rasterize(renderer, *text, request)?,
                }
            }
            return Ok(());
        }
        self.resolves += 1;
        let frame = self.frame;
        let picture = picture(size);
        let shaped =
            alpha2_layout::shape_texts(&evaluated, picture, |request| self.shape(request, frame))
                .map_err(TextError::Raster)?;
        let mut resolved = alpha2_layout::resolve(&evaluated, picture, &shaped);
        alpha2_layout::fit_texts(&evaluated, &mut resolved, picture, |request| {
            self.shape(request, frame)
        })
        .map_err(TextError::Raster)?;
        let (texts, requests) = alpha2_layout::layout_texts(&evaluated, &resolved, picture);
        let mut boxes = Vec::with_capacity(texts.len());
        for text in &texts {
            check_stop(stop)?;
            boxes.push(match text {
                None => None,
                Some(text_key) => {
                    let draw = &requests
                        .iter()
                        .find(|(key, _)| key == text_key)
                        .expect("a request per text")
                        .1;
                    match self.entries.get_mut(text_key) {
                        Some(held) => held.last_used = self.frame,
                        None => self.rasterize(renderer, *text_key, draw)?,
                    }
                    let entry = &self.entries[text_key];
                    Some(crate::layout::paint::TextBox {
                        corner: entry.corner,
                        size: [entry.width, entry.height],
                        shadow_reach: shadow_reach(
                            draw.shadows.iter().chain(draw.run_shadows.iter().flatten()),
                        ),
                    })
                }
            });
        }
        let items = crate::layout::paint::paint_list(&evaluated, &resolved, size, &boxes, &|| {
            stop.is_cancelled()
        })
        .map_err(|alpha2_geometry::Stopped| TextError::Render(RenderError::Stopped))?;
        self.layouts.insert(
            key,
            LayoutEntry {
                prepared: Arc::new(PreparedLayout { items, texts }),
                requests,
                last_used: self.frame,
            },
        );
        Ok(())
    }

    fn shape(
        &mut self,
        request: &TextRasterRequest,
        frame: u64,
    ) -> Result<Arc<ShapedText>, TextRasterError> {
        self.shaped.get_or_make(shaped_key(request), frame, || {
            self.rasterizer.shape(request)
        })
    }

    /// Layout resolutions so far, held or not.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn layout_resolves(&self) -> u64 {
        self.resolves
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn layout_shapings(&self) -> u64 {
        self.shaped.made
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) const fn text_layouts(&self) -> u64 {
        self.laid_out.made
    }

    /// The prepared layout with `key`, as [`layout_key`] names it.
    #[must_use]
    pub fn layout(&self, key: u128) -> Option<Arc<PreparedLayout>> {
        self.layouts
            .get(&key)
            .map(|entry| Arc::clone(&entry.prepared))
    }

    /// [`crate::measure_layout`] with these fonts.
    ///
    /// # Errors
    /// Returns [`TextError::Raster`] as [`Self::prepare`] would.
    pub fn measure_layout(
        &self,
        root: &alpha2_model::LayoutNode,
        time: alpha2_time::MediaTime,
        size: RenderSize,
        canvas: (u32, u32),
    ) -> Result<crate::LayoutBounds, TextError> {
        crate::measure_layout(&self.rasterizer, root, time, picture(size), canvas)
            .map_err(TextError::Raster)
    }

    /// [`Self::prepare`] for `project` at `time`; skips evaluation when the project draws no text
    /// ([`crate::EngineProject::draws_text`]).
    ///
    /// # Errors
    /// Returns [`crate::EngineError::Evaluate`] or
    /// [`crate::EngineError::Text`].
    pub fn prepare_at(
        &mut self,
        renderer: &dyn TextUpload,
        project: &crate::EngineProject,
        time: alpha2_time::MediaTime,
        size: RenderSize,
    ) -> Result<(), crate::EngineError> {
        self.prepare_at_until(renderer, project, time, size, &CancelToken::default())
    }

    /// [`Self::prepare_at`], ending between two texts or shapes once `stop` is cancelled.
    ///
    /// # Errors
    /// As [`Self::prepare_at`], and [`RenderError::Stopped`] in [`crate::EngineError::Text`] once
    /// stopped.
    pub fn prepare_at_until(
        &mut self,
        renderer: &dyn TextUpload,
        project: &crate::EngineProject,
        time: alpha2_time::MediaTime,
        size: RenderSize,
        stop: &CancelToken,
    ) -> Result<(), crate::EngineError> {
        if !project.draws_text() {
            return Ok(());
        }
        let frame = project.evaluate(time)?;
        self.prepare_until(renderer, &frame, size, stop)
            .map_err(crate::EngineError::Text)
    }

    /// [`crate::measure_text`] with these fonts.
    ///
    /// # Errors
    /// Returns [`TextError::Raster`] as [`Self::prepare`] would for the text.
    pub fn measure(
        &self,
        text: &alpha2_layout::TextAt<'_>,
        style: &TextStyle,
        size: RenderSize,
    ) -> Result<TextBounds, TextError> {
        crate::measure_text(&self.rasterizer, text, style, picture(size)).map_err(TextError::Raster)
    }

    /// How far a caption of a higher row stands past its style's place in a prepared frame of
    /// `size` ([`crate::FrameProvider::caption_shift`]).
    #[must_use]
    pub fn caption_shift(
        &self,
        caption: &alpha2_eval::ActiveCaption<'_>,
        size: RenderSize,
    ) -> Option<f32> {
        self.caption_shifts.get(caption.stack, caption.cue, size)
    }

    /// The prepared text with `key`, as [`crate::text_key`] names it.
    #[must_use]
    pub fn get(&self, key: u64) -> Option<TextTexture<'_>> {
        self.entries.get(&key).map(|entry| TextTexture {
            texture: entry.texture.view(),
            width: entry.width,
            height: entry.height,
            margin: entry.margin,
            cache_key: Some(self.cache_key(entry.content)),
            background: entry.background.as_ref().map(|background| {
                (
                    background.view(),
                    Some(self.background_cache_key(entry.content)),
                )
            }),
            shadows: &entry.shadows,
            casters: TextCasters {
                planes: &entry.casters,
                shadows: &entry.shadows,
                run_shadows: &entry.run_shadows,
                key: (TEXT_CACHE_DOMAIN ^ self.font_set, entry.content),
            },
            bleed: entry.bleed.as_deref(),
        })
    }

    /// Result cache key of text `key`: font set and domain in the high half, text in the low.
    fn cache_key(&self, key: u64) -> RenderCacheKey {
        let high = TEXT_CACHE_DOMAIN ^ self.font_set;
        RenderCacheKey::from_value((u128::from(high) << 64) | u128::from(key))
    }

    /// [`Self::cache_key`] in a separate domain for the background plane.
    fn background_cache_key(&self, key: u64) -> RenderCacheKey {
        let high = (TEXT_CACHE_DOMAIN ^ self.font_set) ^ (1 << 62);
        RenderCacheKey::from_value((u128::from(high) << 64) | u128::from(key))
    }
}

/// A text a frame may draw, with the time its animators are keyed in.
#[derive(Copy, Clone, Debug)]
pub(crate) struct FrameText<'f> {
    pub(crate) content: &'f TextContent,
    pub(crate) style: &'f TextStyle,
    pub(crate) time: alpha2_time::MediaTime,
}

/// Every text `frame` may draw: captions, then text generators of drawn clips. Duplicates repeat.
pub(crate) fn frame_texts<'f>(frame: &'f FrameDesc<'_>) -> impl Iterator<Item = FrameText<'f>> {
    let captions = frame.captions.iter().map(|caption| FrameText {
        content: caption.text,
        style: caption.style,
        time: caption.local_time,
    });
    let generators = frame
        .visual
        .iter()
        .filter(|clip| clip.drawn)
        .flat_map(|clip| {
            let own = clip
                .generator
                .map(|generator| (generator, clip.source_time));
            let shifted = clip
                .generator
                .into_iter()
                .flat_map(|generator| shifted_clip_times(clip).map(move |time| (generator, time)));
            let steps = clip
                .composition
                .iter()
                .chain(&clip.source_composition)
                .flat_map(|composition| {
                    let (time, plan) = (composition.time(), composition.plan());
                    plan.steps
                        .iter()
                        .enumerate()
                        .filter_map(move |(index, step)| match &step.op {
                            StepOp::Generator { generator, .. } => Some((
                                &**generator,
                                step.op.clock()?.source_time(plan.step_time(index, time)),
                            )),
                            _ => None,
                        })
                });
            own.into_iter().chain(shifted).chain(steps)
        })
        .filter_map(|(generator, time)| match generator {
            Generator::Text { text, style } => Some(FrameText {
                content: text,
                style,
                time,
            }),
            _ => None,
        });
    captions.chain(generators)
}

/// `key` mixed with an animation's state `hash`: FNV-1a, never zero.
fn mix_key(key: u64, hash: u64) -> u64 {
    let mut mixed = key;
    for byte in hash.to_le_bytes() {
        mixed = (mixed ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    mixed.max(1)
}

/// Key for `request` without animators, from every field but the content version.
fn text_key_of(request: &TextRasterRequest) -> u64 {
    alpha2_layout::layout_text_key(
        &TextRasterRequest {
            content_version: 1,
            ..request.clone()
        },
        &[],
        &[],
    )
}

/// A host's frame provider combined with its text store.
pub struct FramesWithText<'a> {
    frames: &'a dyn crate::FrameProvider,
    texts: &'a TextTextures,
    stop: Option<CancelToken>,
}

impl<'a> FramesWithText<'a> {
    /// `frames` with the texts `texts` holds.
    #[must_use]
    pub fn new(frames: &'a dyn crate::FrameProvider, texts: &'a TextTextures) -> Self {
        Self {
            frames,
            texts,
            stop: None,
        }
    }

    /// Ends a frame drawn from these between its steps once `stop` is cancelled
    /// ([`crate::FrameProvider::stop`]).
    #[must_use]
    pub fn with_stop(mut self, stop: &CancelToken) -> Self {
        self.stop = Some(stop.clone());
        self
    }
}

impl crate::FrameProvider for FramesWithText<'_> {
    fn texture_for(
        &self,
        source: &alpha2_media::SourceId,
        time: alpha2_time::MediaTime,
    ) -> Option<SourceView<'_>> {
        self.frames.texture_for(source, time)
    }

    fn pending_source_work(
        &self,
        source: &alpha2_media::SourceId,
        time: alpha2_time::MediaTime,
    ) -> Option<&alpha2_render::PendingSourceWork> {
        self.frames.pending_source_work(source, time)
    }

    fn following_for(
        &self,
        source: &alpha2_media::SourceId,
        time: alpha2_time::MediaTime,
    ) -> crate::Following<'_> {
        self.frames.following_for(source, time)
    }

    fn source_key(
        &self,
        source: &alpha2_media::SourceId,
        time: alpha2_time::MediaTime,
    ) -> Option<alpha2_render::RenderCacheKey> {
        self.frames.source_key(source, time)
    }

    fn stop(&self) -> Option<&CancelToken> {
        self.stop.as_ref().or_else(|| self.frames.stop())
    }

    fn text(&self, key: u64) -> Option<TextTexture<'_>> {
        self.texts.get(key)
    }

    fn caption_shift(
        &self,
        caption: &alpha2_eval::ActiveCaption<'_>,
        size: RenderSize,
    ) -> Option<f32> {
        self.texts.caption_shift(caption, size)
    }

    fn layout(&self, key: u128) -> Option<Arc<PreparedLayout>> {
        self.texts.layout(key)
    }
}

pub(crate) fn check_stop(stop: &CancelToken) -> Result<(), TextError> {
    if stop.is_cancelled() {
        return Err(TextError::Render(RenderError::Stopped));
    }
    Ok(())
}

/// Every layout `frame` may draw, with its picture time.
pub(crate) fn frame_layouts<'f>(
    frame: &'f FrameDesc<'_>,
) -> impl Iterator<Item = (&'f LayoutPlan, alpha2_time::MediaTime)> {
    frame
        .visual
        .iter()
        .filter(|clip| clip.drawn)
        .flat_map(|clip| {
            let own = clip
                .plan
                .and_then(GeneratorPlan::layout)
                .map(|plan| (plan, clip.source_time));
            let shifted = clip
                .plan
                .and_then(GeneratorPlan::layout)
                .into_iter()
                .flat_map(|plan| shifted_clip_times(clip).map(move |time| (plan, time)));
            let steps = clip
                .composition
                .iter()
                .chain(&clip.source_composition)
                .flat_map(|composition| {
                    let (time, steps) = (composition.time(), composition.plan());
                    steps
                        .steps
                        .iter()
                        .enumerate()
                        .filter_map(move |(index, step)| match &step.op {
                            StepOp::Generator {
                                plan: Some(plan), ..
                            } => plan.layout().zip(
                                step.op
                                    .clock()
                                    .map(|clock| clock.source_time(steps.step_time(index, time))),
                            ),
                            _ => None,
                        })
                });
            own.into_iter().chain(shifted).chain(steps)
        })
}

fn shifted_clip_times<'f>(
    clip: &'f alpha2_eval::ActiveClip<'_>,
) -> impl Iterator<Item = alpha2_time::MediaTime> + 'f {
    clip.composition
        .into_iter()
        .flat_map(|composition| composition.shifted_clips())
        .filter_map(|(_, time)| time)
}

/// A layout's identity at a render size. Equal keys draw alike with the same fonts.
#[must_use]
pub fn layout_key(evaluated: u128, size: RenderSize) -> u128 {
    let mut hash = alpha2_geometry::StableHash::new();
    hash.bytes(b"layout");
    hash.bytes(&evaluated.to_le_bytes());
    hash.u32(size.width);
    hash.u32(size.height);
    hash.finish()
}
