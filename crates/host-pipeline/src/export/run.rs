//! The export loop: frame needs in, decoded and prepared frames into the store, rendered planes
//! out to the encoder.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Weak};
use std::time::Duration;

use alpha2_engine::{
    EngineError, EngineProject, ErrorCode, ExportPlaneStep, ExportStep, ExportStepTimings,
    Exporter, FrameProvider, FramesWithText, TextTextures,
};
use alpha2_eval::{FrameNeed, OpaqueSource};
use alpha2_media::{
    CancelToken, DecodeError, DecodedVideoFrame, EncodeError, PixelLayout, SourceId,
};
use alpha2_render::{
    ColorPolicy, CpuRenderer, CpuSource, Nv12PlaneTargets, PendingSourceWork, PlaneTarget,
    RenderSize, Renderer, SourceFit, SourceView, Yuv420pReadback,
};
use alpha2_time::MediaTime;

use super::ahead::{Opening, SharedOpener, Spare};
use super::budget::FrameBudget;
use super::prepare::{
    GpuSource, SurfaceImport, SurfaceImportError, prepare_cpu, prepare_gpu, shown_shape,
};
use crate::cursor::{CursorReads, DecodeCursorKey, Route, decode_cursor_key, route};
use alpha2_engine::frame_store::{FramePair, FrameStore, StoredFrame, WorkingSetOverBudget};
use alpha2_host_media::encode::{LentBuffer, PlaneBuffer, VideoSink};
use alpha2_host_media::video_stream::{
    BackendImage, DecoderReport, DroppedLayer, FrameFacts, StreamFrame, SurfaceLease, VideoStream,
};

/// Steps an export may wait on the same frame, refilling between them, before it fails: a frame
/// still missing after this many refills will not arrive.
pub const MAX_EXPORT_REFILLS: u32 = 4;

/// The renderer an export draws with.
#[derive(Clone, Copy)]
pub enum ExportRenderer<'a> {
    /// The GPU renderer.
    Gpu(&'a Renderer),
    /// The CPU renderer.
    Cpu(&'a CpuRenderer),
}

impl ExportRenderer<'_> {
    /// Keeps finished pictures for later frames of `size`, as many bytes as `budget` allows now.
    pub fn keep_pictures(self, budget: &FrameBudget, size: RenderSize) {
        match self {
            Self::Gpu(renderer) => renderer.set_result_cache_budget(
                budget.result_cache_bytes(size, renderer.intermediate_format()),
            ),
            Self::Cpu(renderer) => renderer.set_result_cache_budget(
                budget.result_cache_bytes(size, wgpu::TextureFormat::Rgba16Float),
            ),
        }
    }
}

/// A decoded source frame: planes in memory, or a platform surface the GPU renderer imports.
#[derive(Clone, Debug)]
pub enum SourceFrame {
    /// Planes in memory, for either renderer.
    Cpu(Arc<DecodedVideoFrame>),
    /// A still picture in memory, which its source shows at every time.
    Still(Arc<DecodedVideoFrame>),
    /// A decoder surface, for the GPU renderer only.
    Surface(SurfaceFrame),
}

impl SourceFrame {
    /// When the frame is presented.
    #[must_use]
    pub fn pts(&self) -> MediaTime {
        match self {
            Self::Cpu(frame) | Self::Still(frame) => frame.pts,
            Self::Surface(surface) => surface.facts.pts,
        }
    }

    fn shown_shape(&self) -> OpaqueSource {
        let (visible, orientation, pixels) = match self {
            Self::Cpu(frame) | Self::Still(frame) => (
                frame.visible_rect,
                frame.orientation,
                frame.sample_aspect_ratio,
            ),
            Self::Surface(SurfaceFrame { facts, .. }) => (
                facts.visible_rect,
                facts.orientation,
                facts.sample_aspect_ratio,
            ),
        };
        shown_shape((visible.width, visible.height), orientation, pixels)
    }
}

/// A frame decoded on the way to the frame asked for.
#[derive(Debug)]
pub struct PassedFrame {
    /// The frame.
    pub frame: SourceFrame,
    /// The source times, in ticks, it is the frame shown at.
    pub shown: Range<i64>,
}

/// A decoder surface and the import that turns it into a GPU source.
#[derive(Clone)]
pub struct SurfaceFrame {
    /// The frame's facts.
    pub facts: FrameFacts,
    /// The surface, held until the frame is prepared.
    pub lease: Arc<dyn SurfaceLease>,
    /// Prepares the surface for the GPU renderer.
    pub import: Arc<dyn SurfaceImport>,
}

impl std::fmt::Debug for SurfaceFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SurfaceFrame")
            .field("facts", &self.facts)
            .field("lease", &self.lease)
            .finish_non_exhaustive()
    }
}

/// Why a source gave no frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SourceError {
    /// The caller cancelled.
    Cancelled,
    /// The file could not be read or decoded.
    Decode(DecodeError),
    /// The source was refused with a protocol code, such as `MISSING_INPUT`.
    Coded {
        /// The code.
        code: &'static str,
        /// Why.
        message: String,
    },
    /// A frame the renderer cannot use, or a failure without a code.
    Unusable(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(formatter, "the operation was cancelled"),
            Self::Decode(error) => write!(formatter, "{error}"),
            Self::Coded { message, .. } | Self::Unusable(message) => {
                write!(formatter, "{message}")
            }
        }
    }
}

impl std::error::Error for SourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(error) => Some(error),
            Self::Cancelled | Self::Coded { .. } | Self::Unusable(_) => None,
        }
    }
}

impl From<DecodeError> for SourceError {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Cancelled => Self::Cancelled,
            error => Self::Decode(error),
        }
    }
}

#[cfg(feature = "providers")]
impl From<crate::providers::ProviderError> for SourceError {
    fn from(error: crate::providers::ProviderError) -> Self {
        match error.code {
            Some("CANCELLED") => Self::Cancelled,
            Some(code) => Self::Coded {
                code,
                message: error.message,
            },
            None => Self::Unusable(error.message),
        }
    }
}

/// Decoded frames of the project's sources, by need.
pub trait SourceFrames {
    /// The decoded frame `need` of output frame `index` shows: the frame presented at its media
    /// time; `None` for an audio source, which audio clips name but nothing draws.
    ///
    /// # Errors
    /// A source that cannot be opened or decoded there, with the reason.
    fn frame(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError>;

    /// As [`Self::frame`], handing `passed` the frames decoded on the way that are shown before
    /// the answer, in presentation order. The default decodes no frame on the way.
    ///
    /// # Errors
    /// As [`Self::frame`].
    fn frame_passing(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
        _passed: &mut dyn FnMut(PassedFrame),
    ) -> Result<Option<SourceFrame>, SourceError> {
        self.frame(need, index, cancel)
    }

    /// The frame after the one [`Self::frame`] just answered for `need`, asked for a need that
    /// follows ([`FrameNeed::following`]). `None` when that frame is its source's last, which is
    /// also what the default answers: the clip then holds its frame.
    ///
    /// # Errors
    /// A source that cannot be decoded there, with the reason.
    fn following(
        &mut self,
        _need: &FrameNeed,
        _index: u64,
        _cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        Ok(None)
    }

    /// Makes `need`'s stream decode into memory from now on, after the GPU refused one of its
    /// surfaces; the next [`Self::frame`] for `need` reads it again. `false` when it cannot (the
    /// default, and a stream that already decodes into memory).
    ///
    /// # Errors
    /// The stream cannot be reopened.
    fn switch_to_memory(&mut self, _need: &FrameNeed) -> Result<bool, SourceError> {
        Ok(false)
    }

    /// Lets go of what only frames before timeline `time` read; called before the frame at `time`
    /// is decoded.
    fn release_finished(&mut self, _time: MediaTime) {}

    /// Bytes of decoded frames held outside the prepared-frame cache.
    fn held_bytes(&self) -> u64 {
        0
    }
}

/// The luma and chroma render targets of a lent buffer, as [`Nv12PlaneTargets`] takes them.
#[derive(Clone, Debug)]
pub struct LentPlanes {
    /// `R8Unorm`, or `R16Uint` for P010, at the output size.
    pub luma: wgpu::TextureView,
    /// `Rg8Unorm`, or `Rg16Uint` for P010, at half the output size each way.
    pub chroma: wgpu::TextureView,
}

/// Makes lent encoder buffers render targets on the GPU renderer's device: the platform's half
/// of rendering frames in place, as [`SurfaceImport`] is of decoding them.
pub trait EncoderTargets {
    /// The planes of `buffer` as render targets for a frame of `size`.
    ///
    /// # Errors
    /// A buffer that cannot be a render target there; the export then reads frames back.
    fn planes(&mut self, buffer: &LentBuffer, size: RenderSize) -> Result<LentPlanes, String>;

    /// The submission a wait for the frame just drawn has to reach.
    fn drawn(&mut self) -> wgpu::SubmissionIndex;

    /// Waits until the GPU finished the frame rendered into `buffer`'s planes, which
    /// [`Self::drawn`] answered `mark` for.
    ///
    /// # Errors
    /// A wait that failed or ran out of time, with its engine error code.
    fn finished(
        &mut self,
        buffer: &LentBuffer,
        mark: wgpu::SubmissionIndex,
    ) -> Result<(), (ErrorCode, String)>;
}

/// What an export asks of the host it runs in, and tells it. `()` never holds and is told nothing.
pub trait ExportHost {
    /// Whether the export has to hold. It then empties the encoder and calls
    /// [`Self::wait_while_held`] before its next frame.
    fn held(&self) -> bool {
        false
    }

    /// Blocks until the hold ends or the export is cancelled.
    fn wait_while_held(&mut self) {}

    /// Called after each frame the encoder took, with the frames it took so far and the frames of
    /// the export.
    fn report(&mut self, _done: u64, _total: u64) {}

    /// Called about ten times a second while the export waits for its sound.
    fn waiting(&mut self) {}
}

impl ExportHost for () {}

const SOUND_LOOK: Duration = Duration::from_millis(100);

/// How [`export_video`] drew its frames.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ExportedVideo {
    /// Frames drawn while the frame before them was still in flight on the GPU.
    pub frames_overlapped: u64,
}

/// Why an export stopped.
#[derive(Debug)]
pub enum ExportError {
    /// The caller cancelled.
    Cancelled,
    /// A source could not be decoded.
    Source {
        /// The source.
        source: SourceId,
        /// Why.
        error: Box<SourceError>,
    },
    /// A frame's sources never arrived after [`MAX_EXPORT_REFILLS`] refills.
    Stalled {
        /// The frame's timeline time.
        time: MediaTime,
        /// The sources still missing.
        missing: Vec<SourceId>,
    },
    /// The engine failed to evaluate or render.
    Engine(EngineError),
    /// A lent encoder target failed outside the engine.
    Render {
        /// The failure's engine error code.
        code: ErrorCode,
        /// Why.
        message: String,
    },
    /// The encoder or output failed.
    Encode(EncodeError),
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => write!(formatter, "the export was cancelled"),
            Self::Source { source, error } => write!(formatter, "source {source}: {error}"),
            Self::Stalled { time, missing } => write!(
                formatter,
                "frame at {} ticks still lacks {} after {MAX_EXPORT_REFILLS} refills",
                time.ticks(),
                missing
                    .iter()
                    .map(SourceId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Engine(error) => write!(formatter, "{error}"),
            Self::Render { message, .. } => write!(formatter, "{message}"),
            Self::Encode(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ExportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Engine(error) => Some(error),
            Self::Encode(error) => Some(error),
            Self::Source { error, .. } => Some(error.as_ref()),
            Self::Cancelled | Self::Stalled { .. } | Self::Render { .. } => None,
        }
    }
}

impl ExportError {
    fn from_source(source: &SourceId, error: SourceError) -> Self {
        match error {
            SourceError::Cancelled => Self::Cancelled,
            error => Self::Source {
                source: source.clone(),
                error: Box::new(error),
            },
        }
    }
}

/// Decoded source frames prepared for one renderer, kept within a byte budget: what an export or a
/// preview renders from.
pub struct SourceFrameCache {
    store: Store,
    passed: Passed,
    reductions: HashMap<SourceId, u32>,
    reads: HashMap<DecodeCursorKey, CursorRead>,
}

#[derive(Clone, Copy)]
struct CursorRead {
    time: MediaTime,
    backward: bool,
}

enum Store {
    Gpu(FrameStore<Shown<GpuSource>>),
    Cpu(FrameStore<Shown<CpuSource>>),
}

struct Shown<T> {
    picture: T,
    shape: OpaqueSource,
}

impl Shown<GpuSource> {
    fn retained_bytes(&self) -> u64 {
        self.picture.retained_bytes()
    }
}

impl Shown<CpuSource> {
    fn retained_bytes(&self) -> u64 {
        self.picture.retained_bytes()
    }
}

impl<T: StoredFrame> StoredFrame for Shown<T> {
    fn view(&self) -> SourceView<'_> {
        self.picture.view()
    }

    fn pending_work(&self) -> Option<&PendingSourceWork> {
        self.picture.pending_work()
    }
}

#[derive(Default)]
struct Passed {
    share: u64,
    readers: PassedReaders,
    kept: Vec<KeptPassed>,
    frame_bytes: Option<u64>,
}

#[derive(Default)]
enum PassedReaders {
    #[default]
    Every,
    Backward,
}

struct KeptPassed {
    source: String,
    shown: Range<i64>,
    bytes: u64,
}

impl SourceFrameCache {
    /// An empty cache for `renderer`, keeping up to `bytes` of frames. The frames one output frame
    /// shows are held whatever they take: a budget cannot make that frame smaller.
    #[must_use]
    pub fn for_renderer(renderer: ExportRenderer<'_>, bytes: u64) -> Self {
        let store = match renderer {
            ExportRenderer::Gpu(_) => {
                let mut store = FrameStore::sized(Shown::<GpuSource>::retained_bytes, bytes);
                store.set_working_set_limit(u64::MAX);
                Store::Gpu(store)
            }
            ExportRenderer::Cpu(_) => {
                let mut store = FrameStore::sized(Shown::<CpuSource>::retained_bytes, bytes);
                store.set_working_set_limit(u64::MAX);
                Store::Cpu(store)
            }
        };
        Self {
            store,
            passed: Passed::default(),
            reductions: HashMap::new(),
            reads: HashMap::new(),
        }
    }

    /// Sets the cache's budget to `budget` less the `held` bytes the sources keep, evicting at once
    /// to fit. It never goes below the last output frame's working set, so what the next frame
    /// shows again stays when memory pressure lowers the budget.
    pub fn follow(&mut self, budget: &FrameBudget, held: u64) {
        let bytes = budget
            .bytes()
            .saturating_sub(held)
            .max(self.last_working_set_bytes());
        match &mut self.store {
            Store::Gpu(store) => store.set_video_byte_budget(bytes),
            Store::Cpu(store) => store.set_video_byte_budget(bytes),
        }
    }

    /// Keeps up to `bytes` of the frames decoded on the way to those [`Self::fill`] asks for, and
    /// answers later needs from them; 0, the default, keeps none and drops those kept.
    pub fn keep_passed(&mut self, bytes: u64) {
        self.passed.readers = PassedReaders::Every;
        self.passed.share = bytes;
        self.trim_passed(None, &[]);
    }

    /// As [`Self::keep_passed`], for the cursors of `needs` that read their source backward, and
    /// nothing while none does. A cursor reads backward from the first time it is asked for an
    /// earlier frame until it is asked for a later one.
    pub fn keep_passed_backward(&mut self, needs: &[FrameNeed], bytes: u64) {
        self.reads = needs
            .iter()
            .map(|need| {
                let cursor = decode_cursor_key(need);
                let time = need.media_time;
                let backward = self
                    .reads
                    .get(&cursor)
                    .is_some_and(|last| time < last.time || (time == last.time && last.backward));
                (cursor, CursorRead { time, backward })
            })
            .collect();
        let any = self.reads.values().any(|read| read.backward);
        self.passed.readers = PassedReaders::Backward;
        self.passed.share = if any { bytes } else { 0 };
        self.trim_passed(None, &[]);
    }

    /// Bytes of the frames the last output frame showed.
    #[must_use]
    pub const fn last_working_set_bytes(&self) -> u64 {
        match &self.store {
            Store::Gpu(store) => store.last_working_set_bytes(),
            Store::Cpu(store) => store.last_working_set_bytes(),
        }
    }

    fn keeps_passed_for(&self, need: &FrameNeed) -> bool {
        self.passed.share > 0
            && !need.following
            && match self.passed.readers {
                PassedReaders::Every => true,
                PassedReaders::Backward => self
                    .reads
                    .get(&decode_cursor_key(need))
                    .is_some_and(|read| read.backward),
            }
    }

    /// Bytes of the frames kept from those decoded on the way ([`Self::keep_passed`]).
    #[must_use]
    pub fn passed_bytes(&self) -> u64 {
        self.passed.kept.iter().map(|kept| kept.bytes).sum()
    }

    /// The frames, for the renderer.
    #[must_use]
    pub fn provider(&self) -> &dyn FrameProvider {
        match &self.store {
            Store::Gpu(store) => store,
            Store::Cpu(store) => store,
        }
    }

    /// Decodes and prepares every frame `needs` (of output frame `index`) names that the cache
    /// does not hold, and keeps them until [`Self::unpin`].
    ///
    /// # Errors
    /// A source that cannot be decoded or prepared.
    pub fn fill(
        &mut self,
        renderer: ExportRenderer<'_>,
        size: RenderSize,
        color: ColorPolicy,
        (index, needs): (u64, &[FrameNeed]),
        sources: &mut dyn SourceFrames,
        cancel: &CancelToken,
    ) -> Result<(), ExportError> {
        fill(self, renderer, size, color, (index, needs), sources, cancel)
    }

    /// The source of `needs` that [`FrameNeed::covers`] names while the picture [`Self::fill`] kept
    /// for it does not fill the canvas of `snapshot`, so what lies under it shows. The host
    /// withdraws the source ([`EngineProject::withdraw_opaque_source`]) and asks for the needs
    /// again.
    #[must_use]
    pub fn refuted_cover(&self, snapshot: &EngineProject, needs: &[FrameNeed]) -> Option<SourceId> {
        let cover = needs.iter().find(|need| need.covers)?;
        let (source, time) = (cover.source_id.as_str(), cover.media_time.ticks());
        let shape = match &self.store {
            Store::Gpu(store) => store.get(source, time)?.shape,
            Store::Cpu(store) => store.get(source, time)?.shape,
        };
        let settings = &snapshot.project().settings;
        (!shape.fills((settings.width, settings.height))).then(|| cover.source_id.clone())
    }

    /// Lets the frames the last [`Self::fill`] kept go when the budget needs room.
    pub fn unpin(&mut self) {
        match &mut self.store {
            Store::Gpu(store) => store.unpin(),
            Store::Cpu(store) => store.unpin(),
        }
    }

    /// Drops the frames of the sources in `sources`, whose media changed.
    pub fn release_sources(&mut self, sources: &HashSet<SourceId>) {
        let stale = sources.iter().map(SourceId::as_str).collect::<HashSet<_>>();
        match &mut self.store {
            Store::Gpu(store) => store.retain_sources(|source| !stale.contains(source)),
            Store::Cpu(store) => store.retain_sources(|source| !stale.contains(source)),
        }
        self.passed
            .kept
            .retain(|kept| !stale.contains(kept.source.as_str()));
    }

    /// Drops every frame.
    pub fn clear(&mut self) {
        match &mut self.store {
            Store::Gpu(store) => store.clear(),
            Store::Cpu(store) => store.clear(),
        }
        self.passed.kept.clear();
    }

    fn release_coarser(&mut self, needs: &[FrameNeed]) {
        let coarser = needs
            .iter()
            .filter(|need| {
                self.reductions
                    .insert(need.source_id.clone(), need.reduction)
                    .is_some_and(|held| held > need.reduction)
            })
            .map(|need| need.source_id.clone())
            .collect::<HashSet<_>>();
        if !coarser.is_empty() {
            self.release_sources(&coarser);
        }
    }

    fn pin(&mut self, keys: Vec<(String, i64)>) {
        match &mut self.store {
            Store::Gpu(store) => store.pin(keys),
            Store::Cpu(store) => store.pin(keys),
        }
    }

    fn holds(&self, source: &str, time: i64) -> bool {
        match &self.store {
            Store::Gpu(store) => store.get(source, time).is_some(),
            Store::Cpu(store) => store.get(source, time).is_some(),
        }
    }

    fn follows(&self, source: &str, time: i64) -> bool {
        match &self.store {
            Store::Gpu(store) => store.follows(source, time),
            Store::Cpu(store) => store.follows(source, time),
        }
    }

    fn insert(
        &mut self,
        key: (String, i64),
        frame: Prepared,
        pts: i64,
    ) -> Result<(), WorkingSetOverBudget> {
        match (&mut self.store, frame) {
            (Store::Gpu(store), Prepared::Gpu(frame)) => {
                store.insert_presented(key, frame, pts).map(|_| ())
            }
            (Store::Cpu(store), Prepared::Cpu(frame)) => {
                store.insert_presented(key, frame, pts).map(|_| ())
            }
            _ => unreachable!("the store matches the renderer"),
        }
    }

    fn insert_image(
        &mut self,
        source: String,
        frame: Prepared,
    ) -> Result<(), WorkingSetOverBudget> {
        match (&mut self.store, frame) {
            (Store::Gpu(store), Prepared::Gpu(frame)) => {
                store.insert_image(source, frame).map(|_| ())
            }
            (Store::Cpu(store), Prepared::Cpu(frame)) => {
                store.insert_image(source, frame).map(|_| ())
            }
            _ => unreachable!("the store matches the renderer"),
        }
    }

    fn insert_following(
        &mut self,
        key: (String, i64),
        frame: Prepared,
        times: FramePair,
    ) -> Result<(), WorkingSetOverBudget> {
        match (&mut self.store, frame) {
            (Store::Gpu(store), Prepared::Gpu(frame)) => {
                store.insert_following(key, frame, times).map(|_| ())
            }
            (Store::Cpu(store), Prepared::Cpu(frame)) => {
                store.insert_following(key, frame, times).map(|_| ())
            }
            _ => unreachable!("the store matches the renderer"),
        }
    }

    fn share(
        &mut self,
        pts: i64,
        key: &(String, i64),
        times: Option<FramePair>,
    ) -> Result<bool, WorkingSetOverBudget> {
        macro_rules! share {
            ($store:expr) => {{
                let Some((existing, kept)) = $store.kept_at(&key.0, pts) else {
                    return Ok(false);
                };
                match times {
                    Some(times) => $store.alias_following((&existing, kept), key.clone(), times),
                    None => $store.alias_kept((&existing, kept), key.clone()),
                }
            }};
        }
        match &mut self.store {
            Store::Gpu(store) => share!(store),
            Store::Cpu(store) => share!(store),
        }
    }

    fn set_last(&mut self, key: (String, i64)) {
        match &mut self.store {
            Store::Gpu(store) => store.set_last(key),
            Store::Cpu(store) => store.set_last(key),
        };
    }

    fn answer_from_passed(&mut self, key: &(String, i64)) -> Result<bool, WorkingSetOverBudget> {
        self.forget_evicted_passed();
        let Some(kept) = self
            .passed
            .kept
            .iter()
            .find(|kept| kept.source == key.0 && kept.shown.contains(&key.1))
        else {
            return Ok(false);
        };
        let existing = (kept.source.clone(), kept.shown.start);
        match &mut self.store {
            Store::Gpu(store) => store.alias(&existing, key.clone()),
            Store::Cpu(store) => store.alias(&existing, key.clone()),
        }
    }

    fn keep_passed_frame(
        &mut self,
        (renderer, fit, color): (ExportRenderer<'_>, SourceFit, ColorPolicy),
        (source, target): (&str, i64),
        pinned: &[(String, i64)],
        passed: PassedFrame,
    ) {
        let shown = passed.shown;
        if self
            .passed
            .kept
            .iter()
            .any(|kept| kept.source == source && kept.shown.start == shown.start)
        {
            return;
        }
        if let Some(bytes) = self.passed.frame_bytes {
            let length = (shown.end - shown.start).max(1);
            let between = u64::try_from(target.saturating_sub(shown.end) / length).unwrap_or(0);
            if between.saturating_mul(bytes) >= self.passed.share {
                return;
            }
        }
        let (import, planes) = match &passed.frame {
            SourceFrame::Surface(surface) => (Some(Arc::clone(&surface.import)), 0),
            SourceFrame::Cpu(frame) | SourceFrame::Still(frame) => (
                None,
                frame
                    .planes
                    .iter()
                    .map(|plane| plane.bytes.len() as u64)
                    .sum(),
            ),
        };
        let pts = passed.frame.pts().ticks();
        let Ok(prepared) = prepare(renderer, fit, color, passed.frame) else {
            return;
        };
        let bytes = match &prepared {
            Prepared::Gpu(frame) => {
                if let (ExportRenderer::Gpu(renderer), Some(pending)) =
                    (renderer, frame.pending_work())
                {
                    renderer.submit_pending_source(pending);
                    if let Some(import) = import {
                        let _ = renderer.reclaim_external_leases();
                        import.collect();
                    }
                }
                frame.retained_bytes()
            }
            Prepared::Cpu(frame) => frame.retained_bytes().max(planes),
        };
        self.passed.frame_bytes = Some(bytes);
        if self
            .insert((source.to_owned(), shown.start), prepared, pts)
            .is_err()
        {
            return;
        }
        self.passed.kept.push(KeptPassed {
            source: source.to_owned(),
            shown,
            bytes,
        });
        self.trim_passed(Some((source, target)), pinned);
    }

    fn trim_passed(&mut self, target: Option<(&str, i64)>, pinned: &[(String, i64)]) {
        self.forget_evicted_passed();
        let distance = |kept: &KeptPassed| match target {
            Some((source, time)) if source == kept.source => kept.shown.start.abs_diff(time),
            _ => u64::MAX,
        };
        while self.passed_bytes() > self.passed.share {
            let Some(farthest) = self
                .passed
                .kept
                .iter()
                .enumerate()
                .filter(|(_, kept)| {
                    !pinned
                        .iter()
                        .any(|key| key.0 == kept.source && key.1 == kept.shown.start)
                })
                .max_by_key(|(_, kept)| distance(kept))
                .map(|(at, _)| at)
            else {
                return;
            };
            let kept = self.passed.kept.swap_remove(farthest);
            match &mut self.store {
                Store::Gpu(store) => store.remove(&kept.source, kept.shown.start),
                Store::Cpu(store) => store.remove(&kept.source, kept.shown.start),
            };
        }
    }

    fn forget_evicted_passed(&mut self) {
        let mut kept = std::mem::take(&mut self.passed.kept);
        kept.retain(|kept| self.holds(&kept.source, kept.shown.start));
        self.passed.kept = kept;
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "moved once into the store, which keeps the value itself"
)]
enum Prepared {
    Gpu(Shown<GpuSource>),
    Cpu(Shown<CpuSource>),
}

fn prepare(
    renderer: ExportRenderer<'_>,
    fit: SourceFit,
    color: ColorPolicy,
    frame: SourceFrame,
) -> Result<Prepared, SurfaceImportError> {
    let failed = |message: String| SurfaceImportError::Failed {
        fault: None,
        message,
    };
    let shape = frame.shown_shape();
    match (renderer, frame) {
        (ExportRenderer::Gpu(renderer), SourceFrame::Cpu(frame) | SourceFrame::Still(frame)) => {
            prepare_gpu(renderer, fit, color, &frame)
                .map(|picture| Prepared::Gpu(Shown { picture, shape }))
                .map_err(failed)
        }
        (ExportRenderer::Gpu(renderer), SourceFrame::Surface(surface)) => surface
            .import
            .prepare(renderer, fit, color, &surface.facts, &surface.lease)
            .map(|picture| Prepared::Gpu(Shown { picture, shape })),
        (ExportRenderer::Cpu(renderer), SourceFrame::Cpu(frame) | SourceFrame::Still(frame)) => {
            prepare_cpu(renderer, fit, color, frame)
                .map(|picture| Prepared::Cpu(Shown { picture, shape }))
                .map_err(failed)
        }
        (ExportRenderer::Cpu(_), SourceFrame::Surface(_)) => Err(failed(
            "the decoder produced a GPU surface, which the CPU renderer cannot draw".into(),
        )),
    }
}

fn prepare_error(source: &SourceId, error: SurfaceImportError) -> ExportError {
    match error {
        SurfaceImportError::Failed {
            fault: Some(fault),
            message,
        } => ExportError::Render {
            code: match fault {
                alpha2_media::GpuFault::Timeout => ErrorCode::GpuTimeout,
                alpha2_media::GpuFault::DeviceLost => ErrorCode::GpuDeviceLost,
                alpha2_media::GpuFault::DeviceHung => ErrorCode::GpuDeviceHung,
                _ => ErrorCode::Alpha2Error,
            },
            message,
        },
        SurfaceImportError::Refused(reason)
        | SurfaceImportError::Failed {
            message: reason, ..
        } => ExportError::from_source(source, SourceError::Unusable(reason)),
    }
}

fn prepare_or_refuse(
    renderer: ExportRenderer<'_>,
    fit: SourceFit,
    color: ColorPolicy,
    frame: SourceFrame,
) -> Result<Result<Prepared, String>, SurfaceImportError> {
    let is_surface = matches!(frame, SourceFrame::Surface(_));
    match prepare(renderer, fit, color, frame) {
        Ok(prepared) => Ok(Ok(prepared)),
        Err(
            SurfaceImportError::Refused(reason)
            | SurfaceImportError::Failed {
                fault: None,
                message: reason,
            },
        ) if is_surface => Ok(Err(reason)),
        Err(error) => Err(error),
    }
}

fn read_from_memory(
    sources: &mut dyn SourceFrames,
    need: &FrameNeed,
    (index, cancel): (u64, &CancelToken),
    reason: String,
) -> Result<SourceFrame, ExportError> {
    let failed = |error: SourceError| ExportError::from_source(&need.source_id, error);
    if !sources.switch_to_memory(need).map_err(failed)? {
        return Err(failed(SourceError::Unusable(reason)));
    }
    sources
        .frame(need, index, cancel)
        .map_err(failed)?
        .ok_or_else(|| failed(SourceError::Unusable(reason)))
}

fn prepare_or_read(
    (renderer, fit, color): (ExportRenderer<'_>, SourceFit, ColorPolicy),
    frame: SourceFrame,
    sources: &mut dyn SourceFrames,
    need: &FrameNeed,
    at: (u64, &CancelToken),
) -> Result<(Prepared, bool), ExportError> {
    let failed = |error| prepare_error(&need.source_id, error);
    match prepare_or_refuse(renderer, fit, color, frame).map_err(failed)? {
        Ok(prepared) => Ok((prepared, false)),
        Err(reason) => {
            let frame = read_from_memory(sources, need, at, reason)?;
            prepare(renderer, fit, color, frame)
                .map(|prepared| (prepared, true))
                .map_err(failed)
        }
    }
}

/// Renders every frame of `exporter` into `sink`, decoding sources through `sources`.
///
/// Frames wait for their sources and never repeat a late one, so output does not depend on
/// decode timing. Decoded frames stay within `budget`, read before every frame. `host` may hold
/// the export between two frames and is told of each frame the encoder took. With the GPU
/// renderer, `targets` and a sink that lends, frames are drawn into the encoder's buffers; once
/// `targets` refuses one, the rest of the export reads frames back. While `budget` has room for
/// both, a frame is decoded and drawn before the GPU finished the one before it; the encoder
/// still takes them in order, and none is in flight during a hold.
///
/// # Errors
/// Cancellation, a source or render failure, a frame whose sources never arrive, or a sink
/// failure.
#[allow(clippy::too_many_arguments)]
pub fn export_video(
    snapshot: &EngineProject,
    exporter: &mut Exporter,
    (renderer, targets): (ExportRenderer<'_>, Option<&mut (dyn EncoderTargets + '_)>),
    texts: &mut TextTextures,
    sources: &mut dyn SourceFrames,
    sink: &mut dyn VideoSink,
    (budget, cancel): (&FrameBudget, &CancelToken),
    host: &mut dyn ExportHost,
) -> Result<ExportedVideo, ExportError> {
    let size = exporter
        .render_size(snapshot)
        .map_err(ExportError::Engine)?;
    let color = alpha2_engine::color_policy(&snapshot.project().settings.color);
    let mut store = SourceFrameCache::for_renderer(renderer, budget.bytes());
    let mut output = Output {
        renderer,
        size,
        lending: targets.is_some(),
        targets,
        kept: None,
        lent: false,
        layout: exporter.pixels(),
        planes: plane_buffers(exporter.pixels(), size),
        sink,
        in_flight: None,
        overlapped: 0,
        total: exporter.progress().total,
    };
    let mut snapshot = Cow::Borrowed(snapshot);
    let mut refills = 0;
    loop {
        if host.held() {
            output.finish_drawn(host)?;
            output.sink.settle().map_err(ExportError::Encode)?;
            host.wait_while_held();
        }
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        if !output.sink.takes_picture() {
            output.finish_drawn(host)?;
            output
                .sink
                .wait_for_sound(SOUND_LOOK)
                .map_err(ExportError::Encode)?;
            host.waiting();
            continue;
        }
        let needs = exporter
            .prefetch_needs(&snapshot, 1)
            .map_err(ExportError::Engine)?;
        let Some(frame) = needs.first() else {
            return output.end(host);
        };
        sources.release_finished(frame.time);
        let shown = store.last_working_set_bytes();
        if budget.bytes() < sources.held_bytes() + output.in_flight_bytes(shown) + shown {
            output.finish_drawn(host)?;
        }
        let held = sources.held_bytes() + output.in_flight_bytes(shown);
        store.follow(budget, held);
        renderer.keep_pictures(budget, size);
        store.keep_passed_backward(
            &frame.needs,
            budget.bytes().saturating_sub(held).saturating_sub(shown),
        );
        fill(
            &mut store,
            renderer,
            size,
            color,
            (frame.index, &frame.needs),
            sources,
            cancel,
        )?;
        if let Some(source) = store.refuted_cover(&snapshot, &frame.needs) {
            snapshot.to_mut().withdraw_opaque_source(&source);
            continue;
        }
        if let Some(time) = exporter.pending_time() {
            let upload: &dyn alpha2_engine::TextUpload = match renderer {
                ExportRenderer::Gpu(renderer) => renderer,
                ExportRenderer::Cpu(renderer) => renderer,
            };
            texts
                .prepare_at_until(upload, &snapshot, time, size, cancel)
                .map_err(engine_failure)?;
        }
        let provider = FramesWithText::new(store.provider(), texts).with_stop(cancel);
        match output.draw(&snapshot, exporter, &provider)? {
            DrawStep::Drawn(drawn) => {
                refills = 0;
                store.unpin();
                output.keep_drawn(drawn, host)?;
            }
            DrawStep::Waiting { time, missing } => {
                refills += 1;
                if refills > MAX_EXPORT_REFILLS {
                    return Err(ExportError::Stalled { time, missing });
                }
            }
            DrawStep::Complete => return output.end(host),
        }
    }
}

fn engine_failure(error: EngineError) -> ExportError {
    if error.code() == ErrorCode::Cancelled {
        return ExportError::Cancelled;
    }
    ExportError::Engine(error)
}

enum DrawStep {
    Drawn(Drawn),
    Waiting {
        time: MediaTime,
        missing: Vec<SourceId>,
    },
    Complete,
}

struct Drawn {
    index: u64,
    time: MediaTime,
    picture: Picture,
    bytes: u64,
}

enum Picture {
    Lent(LentBuffer, wgpu::SubmissionIndex),
    Readback(Box<Yuv420pReadback>),
    InPlanes,
}

struct Output<'a, 't> {
    renderer: ExportRenderer<'a>,
    size: RenderSize,
    targets: Option<&'a mut (dyn EncoderTargets + 't)>,
    lending: bool,
    kept: Option<LentBuffer>,
    lent: bool,
    layout: PixelLayout,
    planes: Vec<PlaneBuffer>,
    sink: &'a mut dyn VideoSink,
    in_flight: Option<Drawn>,
    overlapped: u64,
    total: u64,
}

impl Output<'_, '_> {
    fn in_flight_bytes(&self, working_set: u64) -> u64 {
        self.in_flight
            .as_ref()
            .map_or(0, |drawn| drawn.bytes + working_set)
    }

    fn finish_drawn(&mut self, host: &mut dyn ExportHost) -> Result<(), ExportError> {
        if let Some(drawn) = self.in_flight.take() {
            let done = self.finish(drawn)?;
            host.report(done, self.total);
        }
        Ok(())
    }

    fn keep_drawn(&mut self, drawn: Drawn, host: &mut dyn ExportHost) -> Result<(), ExportError> {
        if self.in_flight.is_some() {
            self.overlapped += 1;
            self.finish_drawn(host)?;
        }
        let on_gpu = !matches!(drawn.picture, Picture::InPlanes);
        self.in_flight = Some(drawn);
        if on_gpu {
            Ok(())
        } else {
            self.finish_drawn(host)
        }
    }

    fn end(&mut self, host: &mut dyn ExportHost) -> Result<ExportedVideo, ExportError> {
        self.finish_drawn(host)?;
        self.confirm()?;
        Ok(ExportedVideo {
            frames_overlapped: self.overlapped,
        })
    }

    fn draw(
        &mut self,
        snapshot: &EngineProject,
        exporter: &mut Exporter,
        provider: &dyn FrameProvider,
    ) -> Result<DrawStep, ExportError> {
        match self.renderer {
            ExportRenderer::Gpu(renderer) => {
                if self.lending {
                    if let Some(step) = self.draw_lent(snapshot, exporter, renderer, provider)? {
                        return Ok(step);
                    }
                    self.lending = false;
                }
                let step = exporter
                    .render_next(snapshot, renderer, provider)
                    .map_err(engine_failure)?;
                Ok(match step {
                    ExportStep::Rendered {
                        index,
                        time,
                        readback,
                    } => DrawStep::Drawn(Drawn {
                        index,
                        time,
                        bytes: readback.staging_bytes() + drawn_bytes(renderer),
                        picture: Picture::Readback(Box::new(readback)),
                    }),
                    ExportStep::Waiting {
                        time,
                        missing_sources: missing,
                    } => DrawStep::Waiting { time, missing },
                    ExportStep::Complete => DrawStep::Complete,
                })
            }
            ExportRenderer::Cpu(renderer) => {
                let mut targets = plane_targets(&mut self.planes);
                let step = exporter
                    .render_next_into_planes(snapshot, renderer, provider, &mut targets, None)
                    .map_err(engine_failure)?;
                Ok(match step {
                    ExportPlaneStep::Rendered { index, time } => DrawStep::Drawn(Drawn {
                        index,
                        time,
                        picture: Picture::InPlanes,
                        bytes: 0,
                    }),
                    ExportPlaneStep::Waiting {
                        time,
                        missing_sources: missing,
                    } => DrawStep::Waiting { time, missing },
                    ExportPlaneStep::Complete => DrawStep::Complete,
                })
            }
        }
    }

    fn draw_lent(
        &mut self,
        snapshot: &EngineProject,
        exporter: &mut Exporter,
        renderer: &Renderer,
        provider: &dyn FrameProvider,
    ) -> Result<Option<DrawStep>, ExportError> {
        let (Some(targets), Some(lender)) = (self.targets.as_deref_mut(), self.sink.lender())
        else {
            return Ok(None);
        };
        let buffer = match self.kept.take() {
            Some(buffer) => buffer,
            None => lender.lend().map_err(ExportError::Encode)?,
        };
        let Ok(planes) = targets.planes(&buffer, self.size) else {
            return Ok(None);
        };
        let step = exporter
            .render_next_nv12_timed(
                snapshot,
                renderer,
                provider,
                Nv12PlaneTargets {
                    luma: &planes.luma,
                    chroma: &planes.chroma,
                },
                &mut ExportStepTimings::default(),
            )
            .map_err(engine_failure)?;
        Ok(Some(match step {
            ExportPlaneStep::Rendered { index, time } => {
                self.lent = true;
                DrawStep::Drawn(Drawn {
                    index,
                    time,
                    picture: Picture::Lent(buffer, targets.drawn()),
                    bytes: drawn_bytes(renderer),
                })
            }
            ExportPlaneStep::Waiting {
                time,
                missing_sources: missing,
            } => {
                self.kept = Some(buffer);
                DrawStep::Waiting { time, missing }
            }
            ExportPlaneStep::Complete => DrawStep::Complete,
        }))
    }

    fn finish(&mut self, drawn: Drawn) -> Result<u64, ExportError> {
        let Drawn {
            index,
            time,
            picture,
            bytes: _,
        } = drawn;
        match picture {
            Picture::Lent(buffer, mark) => {
                let (Some(targets), Some(lender)) =
                    (self.targets.as_deref_mut(), self.sink.lender())
                else {
                    return Err(ExportError::Render {
                        code: ErrorCode::Internal,
                        message: "a frame drawn into a lent buffer lost its lender".into(),
                    });
                };
                targets
                    .finished(&buffer, mark)
                    .map_err(|(code, message)| ExportError::Render { code, message })?;
                lender
                    .write_lent(index, time, buffer)
                    .map_err(ExportError::Encode)?;
            }
            Picture::Readback(readback) => {
                readback
                    .wait_ready()
                    .and_then(|()| {
                        readback.finish_into_planes(&mut plane_targets(&mut self.planes))
                    })
                    .map_err(|error| ExportError::Engine(EngineError::Render(error)))?;
                self.write_planes(index, time)?;
            }
            Picture::InPlanes => self.write_planes(index, time)?,
        }
        Ok(index + 1)
    }

    fn write_planes(&mut self, index: u64, time: MediaTime) -> Result<(), ExportError> {
        self.sink
            .write_video(index, time, self.layout, &self.planes)
            .map_err(ExportError::Encode)
    }

    fn confirm(&self) -> Result<(), ExportError> {
        match self.renderer {
            ExportRenderer::Gpu(renderer) if self.lent => renderer
                .confirm_gpu_work()
                .map_err(|error| ExportError::Engine(EngineError::Render(error))),
            _ => Ok(()),
        }
    }
}

fn drawn_bytes(renderer: &Renderer) -> u64 {
    renderer
        .texture_pool_stats()
        .active_bytes
        .saturating_sub(renderer.result_cache_stats().bytes)
}

fn plane_targets(planes: &mut [PlaneBuffer]) -> Vec<PlaneTarget<'_>> {
    planes
        .iter_mut()
        .map(|plane| PlaneTarget::new(&mut plane.bytes, plane.stride))
        .collect()
}

fn plane_buffers(layout: PixelLayout, size: RenderSize) -> Vec<PlaneBuffer> {
    layout
        .planes(size.width, size.height)
        .into_iter()
        .map(|(width, height, bytes)| {
            let stride = usize::try_from(width * bytes).unwrap_or(0);
            PlaneBuffer {
                bytes: vec![0; stride * usize::try_from(height).unwrap_or(0)],
                stride,
                width,
                height,
            }
        })
        .collect()
}

/// Decodes and prepares every frame `needs` names that the store does not hold, pinning them.
fn fill(
    store: &mut SourceFrameCache,
    renderer: ExportRenderer<'_>,
    size: RenderSize,
    color: ColorPolicy,
    (index, needs): (u64, &[FrameNeed]),
    sources: &mut dyn SourceFrames,
    cancel: &CancelToken,
) -> Result<(), ExportError> {
    let keys = needs
        .iter()
        .map(|need| (need.source_id.as_str().to_owned(), need.media_time.ticks()))
        .collect::<Vec<_>>();
    store.release_coarser(needs);
    store.pin(keys.clone());
    let mut done = HashSet::new();
    for need in needs {
        let key = (need.source_id.as_str().to_owned(), need.media_time.ticks());
        if !done.insert(key.clone())
            || (store.holds(&key.0, key.1) && (!need.following || store.follows(&key.0, key.1)))
        {
            continue;
        }
        let failed = |error: SourceError| ExportError::from_source(&need.source_id, error);
        let over = |over: WorkingSetOverBudget| {
            failed(SourceError::Unusable(format!(
                "the frame's sources need {} bytes, over the {} byte budget",
                over.needed(),
                over.limit
            )))
        };
        let fit = SourceFit {
            canvas: size,
            reduction: need.reduction,
        };
        let drawing = (renderer, fit, color);
        let keeps_passed = store.keeps_passed_for(need);
        if keeps_passed && store.answer_from_passed(&key).map_err(over)? {
            continue;
        }
        let answer = if keeps_passed {
            sources.frame_passing(need, index, cancel, &mut |passed| {
                store.keep_passed_frame(drawing, (&key.0, key.1), &keys, passed);
            })
        } else {
            sources.frame(need, index, cancel)
        };
        let Some(frame) = answer.map_err(failed)? else {
            continue;
        };
        if matches!(frame, SourceFrame::Still(_)) {
            let prepared = prepare(renderer, fit, color, frame)
                .map_err(|error| prepare_error(&need.source_id, error))?;
            store.insert_image(key.0, prepared).map_err(over)?;
            continue;
        }
        let mut after = if need.following {
            sources.following(need, index, cancel).map_err(failed)?
        } else {
            None
        };
        let presented_at = frame.pts().ticks();
        if !store.share(presented_at, &key, None).map_err(over)? {
            let (prepared, switched) =
                prepare_or_read(drawing, frame, sources, need, (index, cancel))?;
            if switched && need.following {
                after = sources.following(need, index, cancel).map_err(failed)?;
            }
            store
                .insert(key.clone(), prepared, presented_at)
                .map_err(over)?;
        }
        if !need.following {
            continue;
        }
        let Some(after) = after else {
            store.set_last(key);
            continue;
        };
        let times = FramePair {
            presented_at,
            at: after.pts().ticks(),
        };
        if !store.share(times.at, &key, Some(times)).map_err(over)? {
            let unprepared = |error| prepare_error(&need.source_id, error);
            let prepared =
                match prepare_or_refuse(renderer, fit, color, after).map_err(unprepared)? {
                    Ok(prepared) => prepared,
                    Err(reason) => {
                        read_from_memory(sources, need, (index, cancel), reason)?;
                        let after = sources
                            .following(need, index, cancel)
                            .map_err(failed)?
                            .ok_or_else(|| {
                                failed(SourceError::Unusable(
                                    "the frame after is gone from memory".into(),
                                ))
                            })?;
                        prepare(renderer, fit, color, after).map_err(unprepared)?
                    }
                };
            store.insert_following(key, prepared, times).map_err(over)?;
        }
    }
    Ok(())
}

/// Opens one [`VideoStream`] per cursor and decodes forward or seeks as [`route`] answers.
///
/// A cursor its reads say is finished is closed, at most a set number of video streams stay open,
/// and one decoded still serves every cursor of its source. A closed cursor reopens with a seek.
/// A finished cursor's video stream is parked while its source still reads, and the next cursor of
/// that source to open takes it over from where it stopped.
pub struct StreamSources<F> {
    open: F,
    pub(super) streams: HashMap<DecodeCursorKey, Cursor>,
    handovers: u64,
    /// When each cursor reads, which closes a finished one.
    pub(super) reads: Option<Arc<CursorReads>>,
    /// Video streams open at most, beyond the ones the current output frame reads.
    pub(super) session_limit: Option<usize>,
    /// Each still source's decoded picture while a cursor holds it.
    pub(super) stills: HashMap<SourceId, Weak<DecodedVideoFrame>>,
    /// Sources that opened as something other than a video stream.
    not_video: HashSet<SourceId>,
    /// What each source's pictures go without, noted when it first opens.
    dropped: BTreeMap<SourceId, DroppedLayer>,
    decoders: BTreeMap<SourceId, Vec<DecoderReport>>,
    /// Prepares the decoder surfaces the streams produce.
    surfaces: Option<Arc<dyn SurfaceImport>>,
    /// Supplies the extension sources.
    #[cfg(feature = "providers")]
    pub(super) providers: Option<Arc<crate::providers::ProviderMedia>>,
    pub(super) spares: Vec<Spare>,
    pub(super) opening: Option<Opening>,
    pub(super) shared: Option<SharedOpener>,
    pub(super) refused: HashSet<(DecodeCursorKey, MediaTime)>,
}

fn note_decoder(
    decoders: &mut BTreeMap<SourceId, Vec<DecoderReport>>,
    source: &SourceId,
    stream: &SourceStream,
) {
    let SourceStream::Video(video) = stream else {
        return;
    };
    let report = video.decoder_report();
    let known = decoders.entry(source.clone()).or_default();
    let Some(same) = known
        .iter_mut()
        .find(|known| (known.kind, &known.component) == (report.kind, &report.component))
    else {
        known.push(report);
        return;
    };
    for fallback in report.fallbacks {
        let listed = same
            .fallbacks
            .iter()
            .any(|listed| (listed.kind, &listed.component) == (fallback.kind, &fallback.component));
        if !listed {
            same.fallbacks.push(fallback);
        }
    }
}

/// What a source decodes from: a video stream, or a still shown at every time.
pub enum SourceStream {
    /// A video track's frames.
    Video(Box<VideoStream>),
    /// One picture.
    Still(Arc<DecodedVideoFrame>),
    /// Audio alone: audio clips name the source, but it has no pictures.
    AudioOnly,
}

/// One cursor's source, the time it was last asked for and the frame it answered, and the output
/// frame that last read it.
pub(super) struct Cursor {
    pub(super) stream: SourceStream,
    last: Option<(MediaTime, StreamFrame)>,
    reached: bool,
    same_keyframe_until: Option<MediaTime>,
    following: Option<StreamFrame>,
    pub(super) used: u64,
    memory_fallback: bool,
    pub(super) parked: bool,
}

impl<F> StreamSources<F>
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    /// Opens sources with `open`, a source's stream from the start.
    pub fn new(open: F) -> Self {
        Self {
            open,
            streams: HashMap::new(),
            handovers: 0,
            reads: None,
            session_limit: None,
            stills: HashMap::new(),
            not_video: HashSet::new(),
            dropped: BTreeMap::new(),
            decoders: BTreeMap::new(),
            surfaces: None,
            #[cfg(feature = "providers")]
            providers: None,
            spares: Vec::new(),
            opening: None,
            shared: None,
            refused: HashSet::new(),
        }
    }

    /// Closes a cursor once `reads` say it reads nothing more ([`SourceFrames::release_finished`]).
    /// A cursor `reads` does not know is never closed this way.
    #[must_use]
    pub fn with_reads(mut self, reads: impl Into<Arc<CursorReads>>) -> Self {
        self.set_reads(reads);
        self
    }

    /// From now on, `reads` say when each cursor reads ([`Self::with_reads`]).
    pub fn set_reads(&mut self, reads: impl Into<Arc<CursorReads>>) {
        self.reads = Some(reads.into());
    }

    /// Offers the video stream of a cursor that reads nothing from `time` on to the next cursor of
    /// its source, for as long as the cursor is not asked for a frame again. Closes nothing.
    pub fn park_finished(&mut self, time: MediaTime) {
        let Some(reads) = &self.reads else {
            return;
        };
        for (cursor, entry) in &mut self.streams {
            entry.parked |= matches!(entry.stream, SourceStream::Video(_))
                && reads.finished(cursor, time)
                && reads.source_next_read(&cursor.0, time).is_some();
        }
    }

    /// Before opening a video stream while `limit` are open, closes the one read longest ago that
    /// the current output frame does not read.
    #[must_use]
    pub fn with_session_limit(mut self, limit: usize) -> Self {
        self.session_limit = Some(limit.max(1));
        self
    }

    /// From now on, before opening a video stream while `limit` are open, closes the one read
    /// longest ago that the current output frame does not read.
    pub fn set_session_limit(&mut self, limit: usize) {
        self.session_limit = Some(limit.max(1));
    }

    /// Opens the sources read from now on with `open`; open cursors stay.
    pub fn set_opener(&mut self, open: F) {
        self.open = open;
    }

    /// Closes every cursor of the sources in `stale` and forgets what their opening noted.
    pub fn forget(&mut self, stale: &HashSet<SourceId>) {
        let open = self.streams.len() + self.spares.len();
        self.streams
            .retain(|(source, ..), _| !stale.contains(source));
        self.spares.retain(|spare| !stale.contains(&spare.cursor.0));
        self.give_up_opening(|cursor| stale.contains(&cursor.0));
        self.refused
            .retain(|((source, ..), _)| !stale.contains(source));
        self.stills.retain(|source, _| !stale.contains(source));
        self.not_video.retain(|source| !stale.contains(source));
        self.dropped.retain(|source, _| !stale.contains(source));
        self.decoders.retain(|source, _| !stale.contains(source));
        if self.streams.len() + self.spares.len() < open {
            self.collect_surfaces();
        }
    }

    /// Closes every cursor `keep` refuses.
    pub fn retain_cursors(&mut self, keep: impl Fn(&DecodeCursorKey) -> bool) {
        let open = self.streams.len() + self.spares.len();
        let decoders = &mut self.decoders;
        let mut kept = |cursor: &DecodeCursorKey, entry: &Cursor| {
            let kept = keep(cursor);
            if !kept {
                note_decoder(decoders, &cursor.0, &entry.stream);
            }
            kept
        };
        self.streams.retain(|cursor, entry| kept(cursor, entry));
        self.spares
            .retain(|spare| kept(&spare.cursor, &spare.entry));
        self.give_up_opening(|cursor| !keep(cursor));
        if self.streams.len() + self.spares.len() < open {
            self.collect_surfaces();
        }
    }

    /// Parked streams taken over by another cursor so far.
    #[must_use]
    pub const fn handovers(&self) -> u64 {
        self.handovers
    }

    /// Opens `source`'s stream, reusing a still another cursor holds.
    fn open_stream(&mut self, source: &SourceId, index: u64) -> Result<SourceStream, SourceError> {
        if let Some(still) = self.stills.get(source).and_then(Weak::upgrade) {
            return Ok(SourceStream::Still(still));
        }
        if let Some(limit) = self.session_limit
            && !self.not_video.contains(source)
        {
            self.make_room(limit, index);
        }
        let stream = (self.open)(source)?;
        self.note_opened(source, &stream);
        Ok(stream)
    }

    /// What the pictures of each source opened so far go without, one entry per source.
    #[must_use]
    pub const fn dropped_layers(&self) -> &BTreeMap<SourceId, DroppedLayer> {
        &self.dropped
    }

    /// The decoders that ended up decoding each source, one entry per decoder, with those given up
    /// for it.
    #[must_use]
    pub fn decoders(&self) -> BTreeMap<SourceId, Vec<DecoderReport>> {
        let mut decoders = self.decoders.clone();
        for (cursor, entry) in &self.streams {
            note_decoder(&mut decoders, &cursor.0, &entry.stream);
        }
        for spare in &self.spares {
            note_decoder(&mut decoders, &spare.cursor.0, &spare.entry.stream);
        }
        decoders
    }

    /// Prepares the decoder surfaces the streams produce with `import`; without it a surface
    /// frame fails its source.
    #[must_use]
    pub fn with_surface_import(mut self, import: Arc<dyn SurfaceImport>) -> Self {
        self.surfaces = Some(import);
        self
    }

    /// Also takes the frames of the sources `providers` supplies from it.
    #[cfg(feature = "providers")]
    #[must_use]
    pub fn with_providers(mut self, providers: Arc<crate::providers::ProviderMedia>) -> Self {
        self.providers = Some(providers);
        self
    }

    /// Takes the frames of the sources `providers` supplies from it from now on, instead of the
    /// extension sources set before.
    #[cfg(feature = "providers")]
    pub fn set_providers(&mut self, providers: Arc<crate::providers::ProviderMedia>) {
        self.providers = Some(providers);
    }
}

impl Cursor {
    pub(super) const fn opened(stream: SourceStream, used: u64) -> Self {
        Self {
            stream,
            last: None,
            reached: false,
            same_keyframe_until: None,
            following: None,
            used,
            memory_fallback: false,
            parked: false,
        }
    }

    pub(super) const fn is_video(&self) -> bool {
        matches!(self.stream, SourceStream::Video(_))
    }

    pub(super) fn position(&self) -> Option<MediaTime> {
        self.last.as_ref().map(|(time, _)| *time)
    }

    fn reaches(&self, time: MediaTime) -> bool {
        let SourceStream::Video(stream) = &self.stream else {
            return true;
        };
        let same_keyframe = self.same_keyframe_until.is_some_and(|until| time <= until);
        let deadline = time.presentation_deadline(stream.presentation_slack());
        match &self.last {
            Some((last, frame)) if time < *last => frame.facts.pts <= deadline,
            Some((last, _)) => same_keyframe || crate::cursor::decodes_on(*last, time),
            None => same_keyframe,
        }
    }

    pub(super) fn stand_at(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<(), SourceError> {
        self.last = None;
        self.following = None;
        self.same_keyframe_until = None;
        self.parked = false;
        if let SourceStream::Video(stream) = &mut self.stream {
            self.last = Some((time, stream.seek_passing(time, cancel, None)?));
            self.reached = true;
        }
        Ok(())
    }

    fn stop(&mut self, time: MediaTime, stopped: Stopped) -> SourceError {
        self.following = None;
        if *stopped.error == DecodeError::Cancelled {
            self.last = stopped.reached.map(|frame| (frame.facts.pts, frame));
            self.reached = true;
            self.same_keyframe_until = if stopped.sought {
                Some(time)
            } else {
                self.same_keyframe_until.filter(|until| time <= *until)
            };
        } else {
            self.same_keyframe_until = None;
        }
        (*stopped.error).into()
    }
}

impl<F> StreamSources<F>
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    fn connect(
        &mut self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<(), SourceError> {
        if !self.streams.contains_key(cursor) {
            self.await_opening(cursor, time, cancel)?;
        }
        let own = self.streams.get(cursor);
        if own.is_some_and(|entry| entry.reaches(time)) {
            return Ok(());
        }
        let (open, left) = own.map_or((false, true), |entry| (true, entry.used + 1 < index));
        let found = self
            .take_ready(cursor, time)
            .or_else(|| left.then(|| self.take_parked(cursor, time, open)).flatten());
        let entry = match found {
            Some(entry) => entry,
            None if open => return Ok(()),
            None => Cursor::opened(self.open_stream(&cursor.0, index)?, index),
        };
        if let Some(entry) = self.streams.insert(cursor.clone(), entry) {
            self.spares.push(Spare {
                cursor: cursor.clone(),
                ready_at: None,
                entry,
            });
        }
        Ok(())
    }

    fn frame_with(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
        passed: Option<&mut dyn FnMut(PassedFrame)>,
    ) -> Result<Option<SourceFrame>, SourceError> {
        let cursor = decode_cursor_key(need);
        // Only provider sources keep frames by output frame.
        #[cfg(not(feature = "providers"))]
        let _ = index;
        #[cfg(feature = "providers")]
        if let Some(providers) = self
            .providers
            .as_ref()
            .filter(|providers| providers.supplies(&need.source_id))
        {
            return providers
                .frame(&cursor, need.media_time, index, cancel)
                .map(|frame| Some(SourceFrame::Cpu(Arc::new(frame))))
                .map_err(SourceError::from);
        }
        self.connect(&cursor, need.media_time, index, cancel)?;
        let entry = self
            .streams
            .get_mut(&cursor)
            .ok_or_else(|| SourceError::Unusable("the stream was not opened".into()))?;
        entry.used = index;
        entry.parked = false;
        let stream = match &mut entry.stream {
            SourceStream::Still(frame) => return Ok(Some(SourceFrame::Still(Arc::clone(frame)))),
            SourceStream::AudioOnly => return Ok(None),
            SourceStream::Video(stream) => stream,
        };
        let time = need.media_time;
        let slack = stream.presentation_slack().ticks();
        let surfaces = self.surfaces.as_ref();
        let mut hand_on = passed.map(|passed| {
            move |frame: StreamFrame, next: MediaTime| {
                let from = frame.facts.pts.ticks().saturating_sub(slack);
                if let Ok(frame) = source_frame(frame, surfaces) {
                    passed(PassedFrame {
                        frame,
                        shown: from..next.ticks().saturating_sub(slack),
                    });
                }
            }
        });
        let hand_on = hand_on
            .as_mut()
            .map(|hand_on| hand_on as &mut dyn FnMut(StreamFrame, MediaTime));
        let same_keyframe = entry.same_keyframe_until.is_some_and(|until| time <= until);
        let deadline = time.presentation_deadline(stream.presentation_slack());
        let decoded = match entry.last.take() {
            Some((previous, frame)) if time < previous && frame.facts.pts <= deadline => Ok(frame),
            Some((previous, frame))
                if (same_keyframe && previous <= time) || goes_on(stream, previous, time) =>
            {
                decode_forward(
                    stream,
                    time,
                    (Some(frame), entry.reached, &mut entry.following),
                    cancel,
                    hand_on,
                )
            }
            None if same_keyframe => decode_forward(
                stream,
                time,
                (None, true, &mut entry.following),
                cancel,
                hand_on,
            ),
            _ => {
                entry.following = None;
                stream
                    .seek_passing(time, cancel, hand_on)
                    .map_err(|error| Stopped::seeking(stream, error))
            }
        };
        let frame = decoded.map_err(|stopped| entry.stop(time, stopped))?;
        entry.last = Some((time, frame.clone()));
        entry.reached = false;
        entry.same_keyframe_until = None;
        let answer = source_frame(frame, self.surfaces.as_ref())?;
        note_fallback(entry.memory_fallback, &answer, self.surfaces.as_ref());
        Ok(Some(answer))
    }
}

fn goes_on(stream: &VideoStream, position: MediaTime, time: MediaTime) -> bool {
    route(position, time, stream.refill(), || {
        stream.keyframe_before(time)
    }) == Route::DecodeOn
}

impl<F> StreamSources<F> {
    /// Video streams open now, one being opened ahead included.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        let read = self.streams.values().filter(|cursor| cursor.is_video());
        read.count() + self.spares.len() + usize::from(self.opening.is_some())
    }

    fn make_room(&mut self, limit: usize, index: u64) {
        while self.open_streams() >= limit {
            if self.close_idle_spare() {
                continue;
            }
            let oldest = self
                .streams
                .iter()
                .filter(|(_, cursor)| cursor.used != index && cursor.is_video())
                .min_by_key(|(key, cursor)| (!cursor.parked, cursor.used, *key))
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.close_stream(&oldest);
            } else if let Some(ready) = self.spares.pop() {
                self.close(&ready.cursor.0, ready.entry);
            } else {
                return;
            }
        }
    }

    pub(super) fn close_idle_spare(&mut self) -> bool {
        let idle = self
            .spares
            .iter()
            .position(|spare| spare.ready_at.is_none());
        let Some(spare) = idle.map(|idle| self.spares.swap_remove(idle)) else {
            return false;
        };
        self.close(&spare.cursor.0, spare.entry);
        true
    }

    pub(super) fn close_stream(&mut self, cursor: &DecodeCursorKey) {
        if let Some(entry) = self.streams.remove(cursor) {
            self.close(&cursor.0, entry);
        }
    }

    fn close(&mut self, source: &SourceId, entry: Cursor) {
        note_decoder(&mut self.decoders, source, &entry.stream);
        drop(entry);
        self.collect_surfaces();
    }

    /// Lets the surface import free what the closed streams' frames held.
    fn collect_surfaces(&self) {
        if let Some(import) = &self.surfaces {
            import.collect();
        }
    }

    pub(super) fn note_opened(&mut self, source: &SourceId, stream: &SourceStream) {
        match stream {
            SourceStream::Still(still) => {
                self.stills.insert(source.clone(), Arc::downgrade(still));
                self.not_video.insert(source.clone());
            }
            SourceStream::AudioOnly => {
                self.not_video.insert(source.clone());
            }
            SourceStream::Video(video) => {
                if let Some(dropped) = video.dropped_layer() {
                    self.dropped
                        .entry(source.clone())
                        .or_insert_with(|| dropped.clone());
                }
            }
        }
    }

    fn take_parked(
        &mut self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
        other_open: bool,
    ) -> Option<Cursor> {
        let parked = self.cheapest_parked(&cursor.0, time).filter(|parked| {
            !other_open
                || self
                    .streams
                    .get(parked)
                    .is_some_and(|entry| entry.reaches(time))
        });
        let taken = match parked {
            Some(parked) => self.streams.remove(&parked),
            None if other_open => None,
            None => self.take_idle_spare(&cursor.0),
        }?;
        self.handovers += 1;
        Some(taken)
    }

    fn cheapest_parked(&self, source: &SourceId, time: MediaTime) -> Option<DecodeCursorKey> {
        self.streams
            .iter()
            .filter(|((parked, ..), entry)| parked == source && entry.parked)
            .filter_map(|(key, entry)| match &entry.stream {
                SourceStream::Video(stream) => Some((key, entry, stream)),
                _ => None,
            })
            .map(|(key, entry, stream)| {
                let stopped = entry.last.as_ref().map(|(stopped, _)| *stopped);
                let route = match stopped {
                    Some(stopped) if goes_on(stream, stopped, time) => 2,
                    Some(stopped) if stopped <= time => 1,
                    _ => 0,
                };
                ((route, stopped), key)
            })
            .max_by(|(a, a_key), (b, b_key)| a.cmp(b).then_with(|| b_key.cmp(a_key)))
            .map(|(_, key)| key.clone())
    }
}

fn note_fallback(
    memory_fallback: bool,
    frame: &SourceFrame,
    surfaces: Option<&Arc<dyn SurfaceImport>>,
) {
    if memory_fallback
        && matches!(frame, SourceFrame::Cpu(_))
        && let Some(import) = surfaces
    {
        import.note_fallback();
    }
}

impl<F> SourceFrames for StreamSources<F>
where
    F: FnMut(&SourceId) -> Result<SourceStream, SourceError>,
{
    fn frame(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        self.frame_with(need, index, cancel, None)
    }

    fn frame_passing(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
        passed: &mut dyn FnMut(PassedFrame),
    ) -> Result<Option<SourceFrame>, SourceError> {
        self.frame_with(need, index, cancel, Some(passed))
    }

    fn following(
        &mut self,
        need: &FrameNeed,
        index: u64,
        cancel: &CancelToken,
    ) -> Result<Option<SourceFrame>, SourceError> {
        let cursor = decode_cursor_key(need);
        #[cfg(not(feature = "providers"))]
        let _ = index;
        #[cfg(feature = "providers")]
        if let Some(providers) = self
            .providers
            .as_ref()
            .filter(|providers| providers.supplies(&need.source_id))
        {
            let shown = providers.frame(&cursor, need.media_time, index, cancel)?;
            return providers
                .following_watched(
                    &cursor,
                    &shown,
                    index,
                    cancel,
                    None::<&crate::providers::Unwatched>,
                )
                .map(|frame| frame.map(|frame| SourceFrame::Cpu(Arc::new(frame))))
                .map_err(SourceError::from);
        }
        let Some(entry) = self.streams.get_mut(&cursor) else {
            return Ok(None);
        };
        let SourceStream::Video(stream) = &mut entry.stream else {
            return Ok(None);
        };
        if !matches!(entry.last, Some((time, _)) if time == need.media_time) {
            return Ok(None);
        }
        if entry.following.is_none() && stream.peek_pts(cancel)?.is_some() {
            entry.following = stream.next(cancel)?;
        }
        let Some(frame) = entry.following.clone() else {
            return Ok(None);
        };
        let answer = source_frame(frame, self.surfaces.as_ref())?;
        note_fallback(entry.memory_fallback, &answer, self.surfaces.as_ref());
        Ok(Some(answer))
    }

    fn switch_to_memory(&mut self, need: &FrameNeed) -> Result<bool, SourceError> {
        let Some(entry) = self.streams.get_mut(&decode_cursor_key(need)) else {
            return Ok(false);
        };
        let SourceStream::Video(stream) = &mut entry.stream else {
            return Ok(false);
        };
        if entry.memory_fallback {
            return Ok(false);
        }
        stream.switch_to_memory()?;
        entry.last = None;
        entry.following = None;
        entry.reached = false;
        entry.same_keyframe_until = None;
        entry.memory_fallback = true;
        self.collect_surfaces();
        Ok(true)
    }

    fn release_finished(&mut self, time: MediaTime) {
        if let Some(reads) = &self.reads {
            let open = self.streams.len();
            let decoders = &mut self.decoders;
            self.streams.retain(|cursor, entry| {
                if !reads.finished(cursor, time) {
                    return true;
                }
                entry.parked = matches!(entry.stream, SourceStream::Video(_))
                    && reads.source_next_read(&cursor.0, time).is_some();
                if !entry.parked {
                    note_decoder(decoders, &cursor.0, &entry.stream);
                }
                entry.parked
            });
            let spares = self.spares.len();
            self.spares.retain(|spare| {
                let read = reads.source_next_read(&spare.cursor.0, time).is_some();
                if !read {
                    note_decoder(decoders, &spare.cursor.0, &spare.entry.stream);
                }
                read
            });
            if self.streams.len() < open || self.spares.len() < spares {
                self.collect_surfaces();
            }
        }
    }

    fn held_bytes(&self) -> u64 {
        let mut stills = HashSet::new();
        self.streams
            .values()
            .chain(self.spares.iter().map(|spare| &spare.entry))
            .map(|cursor| match &cursor.stream {
                SourceStream::Video(stream) => {
                    stream.lookahead_bytes()
                        + cursor
                            .last
                            .as_ref()
                            .map_or(0, |(_, frame)| frame.retained_bytes())
                        + cursor
                            .following
                            .as_ref()
                            .map_or(0, StreamFrame::retained_bytes)
                }
                SourceStream::Still(still) if stills.insert(Arc::as_ptr(still)) => still
                    .planes
                    .iter()
                    .map(|plane| plane.bytes.len() as u64)
                    .sum(),
                SourceStream::Still(_) | SourceStream::AudioOnly => 0,
            })
            .sum()
    }
}

fn source_frame(
    frame: StreamFrame,
    surfaces: Option<&Arc<dyn SurfaceImport>>,
) -> Result<SourceFrame, SourceError> {
    match frame.image {
        BackendImage::Surface(lease) => {
            let import = surfaces.ok_or_else(|| {
                SourceError::Unusable(
                    "the decoder produced a GPU surface, and nothing here imports it".into(),
                )
            })?;
            Ok(SourceFrame::Surface(SurfaceFrame {
                facts: frame.facts,
                lease,
                import: Arc::clone(import),
            }))
        }
        BackendImage::Cpu { .. } => frame
            .to_cpu()
            .map(|cpu| SourceFrame::Cpu(Arc::new(cpu)))
            .ok_or_else(|| SourceError::Unusable("a CPU frame without planes".into())),
    }
}

struct Stopped {
    error: Box<DecodeError>,
    reached: Option<StreamFrame>,
    sought: bool,
}

impl Stopped {
    fn seeking(stream: &mut VideoStream, error: DecodeError) -> Self {
        Self {
            error: Box::new(error),
            reached: stream.take_passed(),
            sought: true,
        }
    }
}

/// The frame shown at `time`, decoding forward from where `stream` is; `previous` is the frame it
/// last answered, still shown when no later frame is due. That holds for a `previous` later than
/// `time` too: a seek before the stream's first frame answers that frame, shown until it is due.
fn decode_forward(
    stream: &mut VideoStream,
    time: MediaTime,
    (previous, unanswered, following): (Option<StreamFrame>, bool, &mut Option<StreamFrame>),
    cancel: &CancelToken,
    mut passed: Option<&mut dyn FnMut(StreamFrame, MediaTime)>,
) -> Result<StreamFrame, Stopped> {
    let deadline = time.presentation_deadline(stream.presentation_slack());
    let mut shown = previous;
    let mut handed_on = !unanswered;
    let mut pass = |before: Option<StreamFrame>, after: Option<&StreamFrame>| {
        let answered = std::mem::replace(&mut handed_on, false);
        if let (false, Some(passed), Some(before), Some(after)) =
            (answered, passed.as_deref_mut(), before, after)
            && before.facts.pts < after.facts.pts
        {
            passed(before, after.facts.pts);
        }
    };
    if let Some(kept) = following.take_if(|kept| kept.facts.pts <= deadline) {
        let before = shown.replace(kept);
        pass(before, shown.as_ref());
    }
    while following.is_none() {
        let due = match stream.peek_pts(cancel) {
            Ok(pts) => pts.is_some_and(|pts| pts <= deadline),
            Err(error) => {
                return Err(Stopped {
                    error: Box::new(error),
                    reached: shown,
                    sought: false,
                });
            }
        };
        if !due {
            break;
        }
        match stream.next(cancel) {
            Ok(next) => {
                let before = std::mem::replace(&mut shown, next);
                pass(before, shown.as_ref());
            }
            Err(error) => {
                return Err(Stopped {
                    error: Box::new(error),
                    reached: shown,
                    sought: false,
                });
            }
        }
    }
    match shown {
        Some(frame) => Ok(frame),
        None => stream
            .seek_passing(time, cancel, passed)
            .map_err(|error| Stopped::seeking(stream, error)),
    }
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;
