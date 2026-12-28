//! GIF, animated WebP, and APNG, composited frame by frame as each format defines.
//!
//! Probing reads only headers and refuses, before allocating, files past the canvas limit,
//! [`MAX_ANIMATION_FRAMES`], or [`MAX_ANIMATION_PIXELS`]. Opening decodes once to check the file
//! and keeps what fits the frame budget: the first frames, and in a longer animation the canvas at
//! up to [`MAX_RESUME_POINTS`] frames spread over it. A request for an uncached frame decodes
//! forward from the decoder's place or the nearest such canvas, caching the frames just before the
//! target, so reverse playback restarts once per budget of frames.
//!
//! Extra readers (clips at unrelated times) each get their own decoder but share the file and the
//! kept frames under one budget.

mod compositor;

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alpha2_time::{MediaTime, TICKS_PER_SECOND};

use alpha2_model::ProviderSource;

use crate::api::{
    Diagnostic, ExtensionError, Format, FramePixels, MAX_NORMALIZED_DELAY_MS, NORMALIZED_DELAY_MS,
    ProbeReport, ResourceResolver, Timing, VisualFrame, VisualProvider, VisualSource, premultiply,
};
use crate::budget::{
    FrameShare, MAX_ANIMATION_FRAMES, MAX_ANIMATION_PIXELS, MAX_CANVAS_PIXELS, check_canvas,
    check_document_size,
};
use crate::raster::webp_picture_size;
use compositor::{Blend, Compositor, Dispose, PartialFrame};

/// Reads GIF, animated WebP, and APNG. Still files of those formats are left to the host.
pub struct AnimatedImageProvider;

impl VisualProvider for AnimatedImageProvider {
    fn name(&self) -> &'static str {
        "animated-image"
    }

    fn probe(&self, bytes: &[u8]) -> Option<Result<ProbeReport, ExtensionError>> {
        let format = sniff(bytes)?;
        Some(index(format, bytes).map(|index| index.report(format)))
            .filter(|report| !matches!(report, Ok(report) if report.timing.frame_count() < 2))
    }

    fn open(
        &self,
        bytes: Arc<[u8]>,
        source: &ProviderSource,
        resolver: &dyn ResourceResolver,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        self.open_within(bytes, source, resolver, &FrameShare::default())
    }

    fn open_within(
        &self,
        bytes: Arc<[u8]>,
        _source: &ProviderSource,
        _resolver: &dyn ResourceResolver,
        share: &FrameShare,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        Ok(Box::new(AnimatedSource::open(bytes, share.clone())?))
    }
}

/// The format by signature; APNG and WebP only when they declare animation.
fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(Format::Gif);
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return png_is_animated(bytes).then_some(Format::Apng);
    }
    if bytes.len() >= 21 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        // An extended header whose flags byte sets the animation bit.
        return (&bytes[12..16] == b"VP8X" && bytes[20] & 0x02 != 0).then_some(Format::Webp);
    }
    None
}

/// Whether a PNG has an animation control before its image data. A chunk length that would
/// overflow the address space (easy on wasm32) ends the walk.
fn png_is_animated(bytes: &[u8]) -> bool {
    let mut at = 8_usize;
    while bytes.len().saturating_sub(at) >= 8 {
        let length = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let kind = &bytes[at + 4..at + 8];
        if kind == b"acTL" {
            return true;
        }
        if kind == b"IDAT" {
            return false;
        }
        let Some(next) = usize::try_from(length)
            .ok()
            .and_then(|length| at.checked_add(12)?.checked_add(length))
        else {
            return false;
        };
        at = next;
    }
    false
}

/// What an animation's headers declare.
struct Index {
    width: u32,
    height: u32,
    loop_count: Option<u32>,
    frames: Vec<Delay>,
    /// Pixels of all frame rectangles together.
    pixels: u64,
}

impl Index {
    fn new(width: u32, height: u32) -> Result<Self, ExtensionError> {
        check_canvas(width, height)?;
        Ok(Self {
            width,
            height,
            loop_count: None,
            frames: Vec::new(),
            pixels: 0,
        })
    }

    /// Adds a frame, refusing it past the frame or pixel budget.
    fn push(&mut self, width: u32, height: u32, delay: Delay) -> Result<(), ExtensionError> {
        check_frame_count(self.frames.len())?;
        let pixels = u64::from(width) * u64::from(height);
        if pixels > MAX_CANVAS_PIXELS {
            return Err(ExtensionError::Budget(format!(
                "a {width}x{height} frame is larger than {MAX_CANVAS_PIXELS} pixels"
            )));
        }
        self.pixels += pixels;
        if self.pixels > MAX_ANIMATION_PIXELS {
            return Err(ExtensionError::Budget(format!(
                "the frames together cover more than {MAX_ANIMATION_PIXELS} pixels"
            )));
        }
        self.frames.push(delay);
        Ok(())
    }

    fn report(&self, format: Format) -> ProbeReport {
        let short =
            |delay: &Delay| delay.ticks <= i64::from(MAX_NORMALIZED_DELAY_MS) * TICKS_PER_MS;
        let durations = self
            .frames
            .iter()
            .map(|delay| {
                if short(delay) {
                    i64::from(NORMALIZED_DELAY_MS) * TICKS_PER_MS
                } else {
                    delay.ticks
                }
            })
            .collect();
        let normalized = || self.frames.iter().filter(|delay| short(delay));
        let diagnostics = self
            .frames
            .iter()
            .position(short)
            .map(|first_frame| Diagnostic::NormalizedDelay {
                first_frame,
                frames: normalized().count(),
                declared_ms: normalized().map(|delay| delay.ms).min().unwrap_or(0),
            })
            .into_iter()
            .collect();
        ProbeReport {
            format,
            width: self.width,
            height: self.height,
            timing: Timing::Frames { durations },
            loop_count: self.loop_count,
            items: Vec::new(),
            item: None,
            color: None,
            diagnostics,
        }
    }
}

fn check_frame_count(before: usize) -> Result<(), ExtensionError> {
    if before == MAX_ANIMATION_FRAMES {
        return Err(ExtensionError::Budget(format!(
            "more than {MAX_ANIMATION_FRAMES} frames"
        )));
    }
    Ok(())
}

/// Reads an animation's headers without decoding any frame.
fn index(format: Format, bytes: &[u8]) -> Result<Index, ExtensionError> {
    let index = match format {
        Format::Gif => gif_index(bytes)?,
        Format::Apng => apng_index(bytes)?,
        Format::Webp => WebpLayout::read(bytes)?.index()?,
        other => {
            return Err(ExtensionError::Unsupported(format!(
                "{other:?} is not an animation"
            )));
        }
    };
    if index.frames.is_empty() {
        return Err(ExtensionError::Malformed(
            "the animation has no frames".into(),
        ));
    }
    Ok(index)
}

fn gif_index(bytes: &[u8]) -> Result<Index, ExtensionError> {
    let mut options = gif_options();
    options.skip_frame_decoding(true);
    let mut decoder = options.read_info(Cursor::new(bytes)).map_err(malformed)?;
    let mut index = Index::new(u32::from(decoder.width()), u32::from(decoder.height()))?;
    while let Some(frame) = decoder.next_frame_info().map_err(malformed)? {
        let (width, height) = (u32::from(frame.width), u32::from(frame.height));
        // Hundredths of a second.
        let delay = Delay {
            ticks: i64::from(frame.delay) * 10 * TICKS_PER_MS,
            ms: u32::from(frame.delay) * 10,
        };
        index.push(width, height, delay)?;
    }
    // The loop extension counts repeats after the first play (0 is forever). Without one, which
    // the decoder reports as `Finite(0)`, the GIF plays once.
    index.loop_count = Some(match decoder.repeat() {
        gif::Repeat::Infinite => 0,
        gif::Repeat::Finite(count) => u32::from(count) + 1,
    });
    Ok(index)
}

fn apng_index(bytes: &[u8]) -> Result<Index, ExtensionError> {
    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(malformed)?;
    let info = reader.info();
    let mut index = Index::new(info.width, info.height)?;
    index.loop_count = info.animation_control.map(|control| control.num_plays);
    // The default image is a frame when its frame control comes before it.
    if let Some(control) = info.frame_control {
        index.push(control.width, control.height, apng_delay(&control))?;
    }
    loop {
        // Skip the image data unread.
        let control = match reader.next_frame_info() {
            Ok(control) => *control,
            Err(png::DecodingError::Parameter(_)) => break,
            Err(error) => return Err(malformed(error)),
        };
        index.push(control.width, control.height, apng_delay(&control))?;
    }
    Ok(index)
}

/// A frame control's delay of `delay_num`/`delay_den` seconds (zero denominator means
/// hundredths). Denominators dividing 120 000 are exact in ticks; others round to the nearest.
fn apng_delay(control: &png::FrameControl) -> Delay {
    let den = if control.delay_den == 0 {
        100
    } else {
        i64::from(control.delay_den)
    };
    let num = i64::from(control.delay_num);
    let rounded = |per_second: i64| (num * per_second + den / 2) / den;
    Delay {
        ticks: rounded(TICKS_PER_SECOND),
        ms: u32::try_from(rounded(1_000)).unwrap_or(u32::MAX),
    }
}

#[derive(Clone, Copy)]
struct Delay {
    ticks: i64,
    /// Rounded, for diagnostics.
    ms: u32,
}

const TICKS_PER_MS: i64 = TICKS_PER_SECOND / 1_000;

const MAX_RESUME_POINTS: usize = 8;

struct ResumePoint {
    next: usize,
    state: Arc<Compositor>,
}

/// An LRU cache of premultiplied canvases within what a share leaves beside the file and the
/// resume points.
struct Kept {
    resume: Vec<ResumePoint>,
    /// Canvas and last-use time by frame index.
    frames: BTreeMap<usize, (Arc<[u8]>, u64)>,
    by_use: BTreeMap<u64, usize>,
    clock: u64,
    frame_bytes: usize,
    file_bytes: usize,
    share: FrameShare,
}

impl Kept {
    fn new(frame_bytes: usize, file_bytes: usize, share: FrameShare) -> Self {
        Self {
            resume: Vec::new(),
            frames: BTreeMap::new(),
            by_use: BTreeMap::new(),
            clock: 0,
            frame_bytes,
            file_bytes,
            share,
        }
    }

    fn available(&self) -> usize {
        self.share.bytes().saturating_sub(self.file_bytes)
    }

    fn capacity(&self) -> usize {
        self.available().saturating_sub(self.resume_bytes()) / self.frame_bytes.max(1)
    }

    fn resume_bytes(&self) -> usize {
        self.resume.iter().map(|point| point.state.bytes()).sum()
    }

    fn bytes(&self) -> usize {
        self.frames.len() * self.frame_bytes + self.resume_bytes()
    }

    fn resume_before(&self, index: usize, after: usize) -> Option<(usize, Arc<Compositor>)> {
        self.resume
            .iter()
            .rfind(|point| point.next <= index)
            .filter(|point| point.next > after)
            .map(|point| (point.next, Arc::clone(&point.state)))
    }

    fn contains(&self, index: usize) -> bool {
        self.frames.contains_key(&index)
    }

    /// A kept frame, marked as most recently used.
    fn get(&mut self, index: usize) -> Option<Arc<[u8]>> {
        let (canvas, used) = self.frames.remove(&index)?;
        self.by_use.remove(&used);
        self.insert(index, Arc::clone(&canvas));
        Some(canvas)
    }

    /// Keeps a frame as the most recently used. Past the share, resume points that take more than
    /// half of it go first, then the least recently used frames.
    fn insert(&mut self, index: usize, canvas: Arc<[u8]>) {
        self.clock += 1;
        if let Some((_, used)) = self.frames.insert(index, (canvas, self.clock)) {
            self.by_use.remove(&used);
        }
        self.by_use.insert(self.clock, index);
        while self.resume_bytes() > self.available() / 2 {
            self.resume.remove(0);
        }
        let capacity = self.capacity();
        while self.frames.len() > capacity
            && let Some((_, oldest)) = self.by_use.pop_first()
        {
            self.frames.remove(&oldest);
        }
    }
}

/// Decodes every frame once to check the file, keeping the first canvases and the resume points that
/// fit the budget.
fn decode_whole(
    format: Format,
    bytes: &Arc<[u8]>,
    index: &Index,
    share: FrameShare,
) -> Result<Kept, ExtensionError> {
    let mut cursor = open_cursor(format, bytes)?;
    let frame_bytes = index.width as usize * index.height as usize * 4;
    let mut kept = Kept::new(frame_bytes, bytes.len(), share);
    let frames = index.frames.len();
    let capacity = kept.capacity();
    let points = if frames > capacity {
        MAX_RESUME_POINTS.min(capacity / 2)
    } else {
        0
    };
    let apart = frames.div_ceil(points + 1);
    let mut first = Vec::with_capacity(frames.min(capacity - points));
    for at in 0..frames {
        if at > 0 && at.is_multiple_of(apart) {
            kept.resume.push(ResumePoint {
                next: at,
                state: Arc::new(cursor.compositor().clone()),
            });
        }
        if !cursor.advance()? {
            return Err(ended_early());
        }
        crate::progress::progressed()?;
        if at < capacity - points {
            first.push(premultiplied(cursor.compositor().canvas()));
        }
    }
    for (at, canvas) in first.into_iter().enumerate().rev() {
        kept.insert(at, canvas);
    }
    Ok(kept)
}

/// What all readers of one open animation share.
struct Animation {
    format: Format,
    bytes: Arc<[u8]>,
    report: ProbeReport,
    /// Locked only to look up or keep a frame, never while decoding.
    frames: Mutex<Kept>,
}

impl Animation {
    /// The kept frames. After a reader panics holding the lock, every reader fails, since the
    /// cache may be half changed.
    fn kept(&self) -> Result<MutexGuard<'_, Kept>, ExtensionError> {
        self.frames.lock().map_err(|_| {
            ExtensionError::Malformed(
                "another reader of this animation failed while keeping its frames".into(),
            )
        })
    }

    fn keeps(&self, index: usize) -> bool {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(index)
    }

    /// Works even after a reader panicked.
    fn kept_bytes(&self) -> usize {
        self.frames
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .bytes()
    }
}

/// One reader of a shared animation, with its own decoder.
struct AnimatedSource {
    shared: Arc<Animation>,
    /// The decoder and the index of the next frame it produces.
    cursor: Option<(Box<dyn FrameCursor>, usize)>,
    shown: Option<(usize, Arc<[u8]>)>,
}

impl AnimatedSource {
    fn open(bytes: Arc<[u8]>, share: FrameShare) -> Result<Self, ExtensionError> {
        let format = sniff(&bytes)
            .ok_or_else(|| ExtensionError::Mismatch("not an animated GIF, WebP, or APNG".into()))?;
        check_document_size(&ProviderSource::AnimatedImage, &bytes, bytes.len() as u64)?;
        let index = index(format, &bytes)?;
        if index.frames.len() < 2 {
            return Err(ExtensionError::Mismatch(
                "a still image, which the host's image decoders read".into(),
            ));
        }
        let frames = decode_whole(format, &bytes, &index, share)?;
        Ok(Self {
            shared: Arc::new(Animation {
                format,
                bytes,
                report: index.report(format),
                frames: Mutex::new(frames),
            }),
            cursor: None,
            shown: None,
        })
    }

    fn frame(&mut self, index: usize) -> Result<Arc<[u8]>, ExtensionError> {
        if let Some((_, frame)) = self.shown.as_ref().filter(|(shown, _)| *shown == index) {
            return Ok(Arc::clone(frame));
        }
        let frame = self.kept_or_decoded(index)?;
        self.shown = Some((index, Arc::clone(&frame)));
        Ok(frame)
    }

    /// A frame's premultiplied canvas. An uncached frame is decoded forward from the decoder's
    /// place or a resume point, whichever is nearer, else from the start, caching the frames just
    /// before it so reverse playback rarely restarts.
    fn kept_or_decoded(&mut self, index: usize) -> Result<Arc<[u8]>, ExtensionError> {
        let shared = Arc::clone(&self.shared);
        let place = self
            .cursor
            .as_ref()
            .map(|(_, next)| *next)
            .filter(|next| *next <= index);
        let (capacity, resume) = {
            let mut kept = shared.kept()?;
            if let Some(frame) = kept.get(index) {
                return Ok(frame);
            }
            (
                kept.capacity(),
                kept.resume_before(index, place.unwrap_or(0)),
            )
        };
        if let Some((next, state)) = resume {
            let mut cursor = open_cursor(shared.format, &shared.bytes)?;
            cursor.resume(next, Compositor::clone(&state))?;
            self.cursor = Some((cursor, next));
        } else if place.is_none() {
            self.cursor = Some((open_cursor(shared.format, &shared.bytes)?, 0));
        }
        let window = (index + 1).saturating_sub(capacity);
        loop {
            let (cursor, next) = self.cursor.as_mut().ok_or_else(|| {
                ExtensionError::Malformed("the animation's decoder is gone".into())
            })?;
            if !cursor.advance()? {
                return Err(ended_early());
            }
            let at = *next;
            *next += 1;
            crate::progress::progressed()?;
            // Every frame on the way is drawn; only those the budget keeps are copied.
            if at != index && (at < window || shared.kept()?.contains(at)) {
                continue;
            }
            let canvas = premultiplied(cursor.compositor().canvas());
            shared.kept()?.insert(at, Arc::clone(&canvas));
            if at == index {
                return Ok(canvas);
            }
        }
    }
}

impl VisualSource for AnimatedSource {
    fn report(&self) -> &ProbeReport {
        &self.shared.report
    }

    fn render(&mut self, time: MediaTime, _fit: (u32, u32)) -> Result<VisualFrame, ExtensionError> {
        let (index, start, end) = self.shared.report.timing.frame_at(time);
        let pixels = self.frame(index)?;
        Ok(VisualFrame {
            width: self.shared.report.width,
            height: self.shared.report.height,
            pixels: FramePixels::Rgba8(pixels),
            index,
            start,
            end,
            diagnostics: Vec::new(),
        })
    }

    fn resident_bytes(&self) -> usize {
        let canvas = self.shared.report.width as usize * self.shared.report.height as usize * 4;
        let shown_alone = self
            .shown
            .as_ref()
            .is_some_and(|(shown, _)| !self.shared.keeps(*shown));
        // The decoder reads the shared file, so it adds only its canvas.
        self.shared_bytes()
            + canvas * (usize::from(self.cursor.is_some()) + usize::from(shown_alone))
    }

    /// A reader with no decoder until it needs an uncached frame.
    fn reader(&self) -> Option<Box<dyn VisualSource>> {
        Some(Box::new(Self {
            shared: Arc::clone(&self.shared),
            cursor: None,
            shown: None,
        }))
    }

    fn shared_bytes(&self) -> usize {
        self.shared.bytes.len() + self.shared.kept_bytes()
    }
}

fn premultiplied(canvas: &[u8]) -> Arc<[u8]> {
    let mut shared = Arc::<[u8]>::from(canvas);
    if let Some(pixels) = Arc::get_mut(&mut shared) {
        premultiply(pixels);
    }
    shared
}

trait FrameCursor: Send {
    /// Draws the next frame; `false` past the last.
    fn advance(&mut self) -> Result<bool, ExtensionError>;
    fn resume(&mut self, next: usize, left: Compositor) -> Result<(), ExtensionError>;
    fn compositor(&self) -> &Compositor;
}

fn ended_early() -> ExtensionError {
    ExtensionError::Malformed("the animation ended before a frame it listed".into())
}

/// A decoder at the first frame. It shares the file, so a restart copies nothing.
fn open_cursor(format: Format, bytes: &Arc<[u8]>) -> Result<Box<dyn FrameCursor>, ExtensionError> {
    let bytes = Arc::clone(bytes);
    match format {
        Format::Gif => Ok(Box::new(GifCursor::new(bytes)?)),
        Format::Apng => Ok(Box::new(ApngCursor::new(bytes)?)),
        Format::Webp => Ok(Box::new(WebpCursor::new(bytes)?)),
        other => Err(ExtensionError::Unsupported(format!(
            "{other:?} is not an animation"
        ))),
    }
}

/// GIF decoding to RGBA, with frame buffers capped at the largest canvas.
fn gif_options() -> gif::DecodeOptions {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    options.set_memory_limit(gif::MemoryLimit::Bytes(
        std::num::NonZeroU64::new(MAX_CANVAS_PIXELS * 4).unwrap_or(std::num::NonZeroU64::MIN),
    ));
    options
}

fn malformed(error: impl std::fmt::Display) -> ExtensionError {
    ExtensionError::Malformed(error.to_string())
}

struct GifCursor {
    decoder: gif::Decoder<Cursor<Arc<[u8]>>>,
    compositor: Compositor,
}

impl GifCursor {
    fn new(bytes: Arc<[u8]>) -> Result<Self, ExtensionError> {
        let decoder = gif_options()
            .read_info(Cursor::new(bytes))
            .map_err(malformed)?;
        let compositor = Compositor::new(u32::from(decoder.width()), u32::from(decoder.height()))?;
        Ok(Self {
            decoder,
            compositor,
        })
    }
}

impl FrameCursor for GifCursor {
    fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    fn resume(&mut self, next: usize, left: Compositor) -> Result<(), ExtensionError> {
        for _ in 0..next {
            self.decoder
                .next_frame_info()
                .map_err(malformed)?
                .ok_or_else(ended_early)?;
        }
        self.compositor = left;
        Ok(())
    }

    fn advance(&mut self) -> Result<bool, ExtensionError> {
        let Some(frame) = self.decoder.read_next_frame().map_err(malformed)? else {
            return Ok(false);
        };
        let partial = PartialFrame {
            x: u32::from(frame.left),
            y: u32::from(frame.top),
            width: u32::from(frame.width),
            height: u32::from(frame.height),
            pixels: frame.buffer.to_vec(),
            // A transparent index leaves the canvas as it is: GIF draws over.
            blend: Blend::Over,
            dispose: match frame.dispose {
                gif::DisposalMethod::Background => Dispose::Background,
                gif::DisposalMethod::Previous => Dispose::Previous,
                _ => Dispose::None,
            },
        };
        self.compositor.draw(&partial)?;
        Ok(true)
    }
}

struct ApngCursor {
    reader: png::Reader<Cursor<Arc<[u8]>>>,
    compositor: Compositor,
    /// The default image is not a frame and has not been skipped yet.
    skip_default: bool,
    first: bool,
    buffer: Vec<u8>,
}

impl ApngCursor {
    fn new(bytes: Arc<[u8]>) -> Result<Self, ExtensionError> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(
            png::Transformations::EXPAND
                | png::Transformations::STRIP_16
                | png::Transformations::ALPHA,
        );
        let reader = decoder.read_info().map_err(malformed)?;
        let info = reader.info();
        let compositor = Compositor::new(info.width, info.height)?;
        let skip_default = info.frame_control.is_none();
        let size = reader
            .output_buffer_size()
            .ok_or_else(|| ExtensionError::Budget("the PNG is too large".into()))?;
        Ok(Self {
            reader,
            compositor,
            skip_default,
            first: true,
            buffer: vec![0; size],
        })
    }
}

impl FrameCursor for ApngCursor {
    fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    fn resume(&mut self, next: usize, left: Compositor) -> Result<(), ExtensionError> {
        let default = usize::from(std::mem::take(&mut self.skip_default));
        for _ in 0..next + default {
            self.reader.next_frame_info().map_err(malformed)?;
        }
        self.first = false;
        self.compositor = left;
        Ok(())
    }

    fn advance(&mut self) -> Result<bool, ExtensionError> {
        loop {
            let output = match self.reader.next_frame(&mut self.buffer) {
                Ok(output) => output,
                Err(png::DecodingError::Parameter(_)) => return Ok(false),
                Err(error) => return Err(malformed(error)),
            };
            if std::mem::take(&mut self.skip_default) {
                continue;
            }
            let control = self.reader.info().frame_control.ok_or_else(|| {
                ExtensionError::Malformed("an APNG frame has no frame control".into())
            })?;
            let pixels = crate::raster::to_rgba8(
                &self.buffer[..output.buffer_size()],
                output.color_type,
                output.width,
                output.height,
                output.line_size,
            )?;
            let first = std::mem::take(&mut self.first);
            let partial = PartialFrame {
                x: control.x_offset,
                y: control.y_offset,
                width: control.width,
                height: control.height,
                pixels,
                blend: match control.blend_op {
                    png::BlendOp::Over => Blend::Over,
                    png::BlendOp::Source => Blend::Source,
                },
                dispose: match control.dispose_op {
                    png::DisposeOp::None => Dispose::None,
                    png::DisposeOp::Background => Dispose::Background,
                    // The first frame has nothing before it to return to.
                    png::DisposeOp::Previous if first => Dispose::Background,
                    png::DisposeOp::Previous => Dispose::Previous,
                },
            };
            self.compositor.draw(&partial)?;
            return Ok(true);
        }
    }
}

/// An animated WebP composited as libwebp does; `image-webp` decodes each frame's picture.
struct WebpCursor {
    bytes: Arc<[u8]>,
    frames: Vec<WebpFrame>,
    next: usize,
    compositor: Compositor,
}

struct WebpLayout {
    width: u32,
    height: u32,
    /// Plays, 0 for forever.
    loop_count: Option<u32>,
    frames: Vec<WebpFrame>,
}

/// One `ANMF` chunk.
struct WebpFrame {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    duration_ms: u32,
    blend: Blend,
    dispose: Dispose,
    data: std::ops::Range<usize>,
}

fn riff_chunks(
    bytes: &[u8],
    mut at: usize,
    end: usize,
) -> impl Iterator<Item = ([u8; 4], std::ops::Range<usize>)> + '_ {
    std::iter::from_fn(move || {
        if at + 8 > end {
            return None;
        }
        let kind = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
        let size = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]])
            as usize;
        let start = at + 8;
        let stop = start.checked_add(size).filter(|stop| *stop <= end)?;
        at = stop + (size & 1);
        Some((kind, start..stop))
    })
}

fn le24(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) | u32::from(bytes[1]) << 8 | u32::from(bytes[2]) << 16
}

impl WebpLayout {
    fn read(bytes: &[u8]) -> Result<Self, ExtensionError> {
        let mut header = None;
        let mut loop_count = None;
        let mut frames = Vec::new();
        for (kind, range) in riff_chunks(bytes, 12, bytes.len()) {
            let chunk = &bytes[range.clone()];
            match &kind {
                b"VP8X" if header.is_none() => header = Some(chunk),
                b"ANIM" if loop_count.is_none() && chunk.len() >= 6 => {
                    loop_count = Some(u32::from(u16::from_le_bytes([chunk[4], chunk[5]])));
                }
                b"ANMF" if chunk.len() >= 16 => {
                    check_frame_count(frames.len())?;
                    let flags = chunk[15];
                    frames.push(WebpFrame {
                        x: le24(chunk) * 2,
                        y: le24(&chunk[3..]) * 2,
                        width: le24(&chunk[6..]) + 1,
                        height: le24(&chunk[9..]) + 1,
                        duration_ms: le24(&chunk[12..]),
                        blend: if flags & 0x02 == 0 {
                            Blend::OverWebp
                        } else {
                            Blend::Source
                        },
                        dispose: if flags & 0x01 == 0 {
                            Dispose::None
                        } else {
                            Dispose::Background
                        },
                        data: range.start + 16..range.end,
                    });
                }
                _ => {}
            }
        }
        let header = header
            .filter(|header| header.len() >= 10)
            .ok_or_else(|| ExtensionError::Malformed("the WebP has no extended header".into()))?;
        let width = le24(&header[4..]) + 1;
        let height = le24(&header[7..]) + 1;
        Ok(Self {
            width,
            height,
            loop_count,
            frames,
        })
    }

    /// Every frame must lie within the canvas (RFC 9649).
    fn index(&self) -> Result<Index, ExtensionError> {
        let mut index = Index::new(self.width, self.height)?;
        index.loop_count = self.loop_count;
        for frame in &self.frames {
            if frame.x + frame.width > self.width || frame.y + frame.height > self.height {
                return Err(ExtensionError::Malformed(format!(
                    "a {}x{} frame at ({}, {}) lies outside the {}x{} canvas",
                    frame.width, frame.height, frame.x, frame.y, self.width, self.height
                )));
            }
            let delay = Delay {
                ticks: i64::from(frame.duration_ms) * TICKS_PER_MS,
                ms: frame.duration_ms,
            };
            index.push(frame.width, frame.height, delay)?;
        }
        Ok(index)
    }
}

impl WebpCursor {
    fn new(bytes: Arc<[u8]>) -> Result<Self, ExtensionError> {
        let layout = WebpLayout::read(&bytes)?;
        let compositor = Compositor::new(layout.width, layout.height)?;
        Ok(Self {
            bytes,
            frames: layout.frames,
            next: 0,
            compositor,
        })
    }

    /// Decodes a frame's picture, rewrapped as a still WebP, to straight RGBA8.
    fn picture(&self, frame: &WebpFrame) -> Result<Vec<u8>, ExtensionError> {
        let wanted = |kind: &[u8; 4]| {
            riff_chunks(&self.bytes, frame.data.start, frame.data.end)
                .find(|(chunk, _)| chunk == kind)
        };
        let alpha = wanted(b"ALPH");
        let lossy = wanted(b"VP8 ");
        let lossless = wanted(b"VP8L");
        // image-webp allocates a lossy picture by its own header before it compares the sizes.
        if let Some((kind, range)) = lossless.clone().or_else(|| lossy.clone())
            && let Some((width, height)) = webp_picture_size(&kind, &self.bytes[range.clone()])
            && (width, height) != (frame.width, frame.height)
        {
            return Err(ExtensionError::Malformed(format!(
                "a frame declares {}x{} and its picture is {width}x{height}",
                frame.width, frame.height
            )));
        }
        let mut body = Vec::new();
        let mut push = |kind: &[u8; 4], payload: &[u8]| {
            body.extend_from_slice(kind);
            body.extend_from_slice(
                &u32::try_from(payload.len())
                    .unwrap_or(u32::MAX)
                    .to_le_bytes(),
            );
            body.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                body.push(0);
            }
        };
        match (lossless, lossy) {
            (Some((_, range)), _) => push(b"VP8L", &self.bytes[range.clone()]),
            (None, Some((_, range))) => {
                // A lossy picture with an alpha plane needs an extended header saying so.
                let mut header = vec![0_u8; 10];
                if alpha.is_some() {
                    header[0] = 0x10;
                }
                header[4..7].copy_from_slice(&(frame.width - 1).to_le_bytes()[..3]);
                header[7..10].copy_from_slice(&(frame.height - 1).to_le_bytes()[..3]);
                push(b"VP8X", &header);
                if let Some((_, range)) = alpha {
                    push(b"ALPH", &self.bytes[range.clone()]);
                }
                push(b"VP8 ", &self.bytes[range.clone()]);
            }
            (None, None) => {
                return Err(ExtensionError::Malformed(
                    "a WebP frame has no picture".into(),
                ));
            }
        }
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(
            &u32::try_from(body.len() + 4)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        file.extend_from_slice(b"WEBP");
        file.extend_from_slice(&body);
        let mut decoder = image_webp::WebPDecoder::new(Cursor::new(file)).map_err(malformed)?;
        let mut buffer =
            vec![
                0;
                decoder
                    .output_buffer_size()
                    .ok_or_else(|| ExtensionError::Budget("a WebP frame is too large".into()))?
            ];
        decoder.read_image(&mut buffer).map_err(malformed)?;
        Ok(if decoder.has_alpha() {
            buffer
        } else {
            buffer
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|[red, green, blue]| [*red, *green, *blue, 255])
                .collect()
        })
    }
}

impl FrameCursor for WebpCursor {
    fn compositor(&self) -> &Compositor {
        &self.compositor
    }

    fn resume(&mut self, next: usize, left: Compositor) -> Result<(), ExtensionError> {
        self.next = next;
        self.compositor = left;
        Ok(())
    }

    fn advance(&mut self) -> Result<bool, ExtensionError> {
        let Some(frame) = self.frames.get(self.next) else {
            return Ok(false);
        };
        let partial = PartialFrame {
            x: frame.x,
            y: frame.y,
            width: frame.width,
            height: frame.height,
            pixels: self.picture(frame)?,
            blend: frame.blend,
            dispose: frame.dispose,
        };
        self.next += 1;
        self.compositor.draw(&partial)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
