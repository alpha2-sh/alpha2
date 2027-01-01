//! Extension-backed media providers (SVG, animated images, Lottie, `OpenEXR`, image sequences).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use alpha2_engine::EngineProject;
use alpha2_extensions::{
    DEFAULT_FRAME_BUDGET, Diagnostic, ExtensionError, FramePixels, FrameShare, MAX_RESOURCE_BYTES,
    OpenSource as SourceToOpen, ReaderEnd, Registry, ResourceResolver, SharedResolver,
    SourceOpener, VisualSource, check_document_size, document_limit,
};
use alpha2_media::{
    CancelToken, ChromaLocation, DecodedVideoFrame, Orientation, PixelFormat, Plane, Rect,
    SampleAspectRatio, SourceId,
};
use alpha2_model::{ClipId, NodeId, ProviderSource};
use alpha2_os::FileStamp;
use alpha2_time::MediaTime;

use crate::cursor::DecodeCursorKey;
use alpha2_host_media::remote::{RemoteError, SourceLocation};

/// The files provider sources read, by source ID.
#[derive(Clone, Debug, Default)]
pub struct ProviderFiles {
    /// None for an image sequence.
    pub originals: HashMap<String, SourceLocation>,
    /// In project order; `None` where the sequence has a gap.
    pub frames: HashMap<String, Vec<Option<PathBuf>>>,
    /// Read once when the export starts.
    pub fonts: Vec<Arc<[u8]>>,
    /// Files an SVG or Lottie source names outside itself, by source ID and then by locator, as a
    /// browser page registers them with `registerResource`. A missing locator draws as
    /// `missing_image`.
    pub resources: HashMap<String, HashMap<String, SourceLocation>>,
}

/// What a provider call tells a watchdog: when it waits for another caller of the same source, and
/// when it starts work of its own.
pub trait ProviderWatch {
    /// Held while the caller waits.
    type Waiting;

    /// The caller waits until the returned guard drops.
    fn waiting(&self) -> Self::Waiting;

    /// The caller starts work.
    fn beat(&self);
}

/// No watchdog.
#[derive(Clone, Copy, Debug)]
pub struct Unwatched;

impl ProviderWatch for Unwatched {
    type Waiting = ();

    fn waiting(&self) {}

    fn beat(&self) {}
}

/// Why a provider source gave no frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderError {
    /// The error code the failure answers (`MISSING_INPUT`, `INVALID_INPUT`, `CANCELLED`), when it
    /// is one.
    pub code: Option<&'static str>,
    /// What failed.
    pub message: String,
    /// More about it, as the members of an answer's `details`.
    pub details: Option<serde_json::Map<String, serde_json::Value>>,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

impl From<String> for ProviderError {
    fn from(message: String) -> Self {
        Self {
            code: None,
            message,
            details: None,
        }
    }
}

/// Opened on first use and shared by every decode session.
pub struct ProviderMedia {
    opener: Arc<dyn SourceOpener>,
    specs: HashMap<SourceId, ProviderSource>,
    files: ProviderFiles,
    fit: (u32, u32),
    reductions: HashMap<SourceId, u32>,
    budget: u64,
    frame_share: FrameShare,
    open: Mutex<OpenSources>,
    notes: Arc<ProviderNotes>,
    remote_failure: RemoteFailure,
    frames_read: FramesRead,
}

type FramesRead = Arc<Mutex<HashMap<PathBuf, Option<FileStamp>>>>;

/// Whether [`ProviderMedia`] rasterizes a source of `provider` at the size its pictures are stored
/// at, so that a change of that size draws it anew. Only Lottie is: the others are drawn once.
#[must_use]
pub const fn is_drawn_at_its_stored_size(provider: &ProviderSource) -> bool {
    matches!(provider, ProviderSource::Lottie { .. })
}

type RemoteFailure = Arc<Mutex<Option<RemoteError>>>;

/// Past this, distinct provider diagnostics are only counted.
pub const MAX_PROVIDER_DIAGNOSTICS: usize = 256;

#[derive(Default)]
struct Diagnostics {
    seen: Vec<(SourceId, Diagnostic)>,
    omitted: u64,
}

/// What provider sources could not draw as asked. Shared, it outlives the [`ProviderMedia`] that
/// record into it.
#[derive(Default)]
pub struct ProviderNotes {
    inner: Mutex<Diagnostics>,
}

impl ProviderNotes {
    /// `[{source, kind, ...}]` in first-seen order, and how many past
    /// [`MAX_PROVIDER_DIAGNOSTICS`] were only counted.
    pub fn to_json(&self) -> (serde_json::Value, u64) {
        let diagnostics = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let list = diagnostics
            .seen
            .iter()
            .map(|(source, diagnostic)| diagnostic_json(source, diagnostic))
            .collect();
        (serde_json::Value::Array(list), diagnostics.omitted)
    }

    fn record<'a>(&self, source: &SourceId, reported: impl IntoIterator<Item = &'a Diagnostic>) {
        let mut diagnostics = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        for diagnostic in reported {
            if diagnostics
                .seen
                .iter()
                .any(|(seen, known)| seen == source && known == diagnostic)
            {
                continue;
            }
            if diagnostics.seen.len() >= MAX_PROVIDER_DIAGNOSTICS {
                diagnostics.omitted += 1;
                continue;
            }
            alpha2_os::diagnostic!(
                "alpha2: extension source {}: {}",
                alpha2_os::one_line(source.as_str()),
                alpha2_os::one_line(&diagnostic_json(source, diagnostic).to_string())
            );
            diagnostics.seen.push((source.clone(), diagnostic.clone()));
        }
    }
}

/// A provider source, and for one decoded in order, the reader it is open for.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct OpenKey {
    source: SourceId,
    reader: Option<(ClipId, Option<NodeId>)>,
}

#[derive(Default)]
struct OpenSources {
    sources: HashMap<OpenKey, OpenSource>,
    /// Counts renders, to order sources by when they were last shown.
    clock: u64,
    peak_bytes: u64,
    reopens: u64,
    /// Sources closed for the budget, to tell a reopen from a first open.
    closed: std::collections::HashSet<OpenKey>,
    readers: HashMap<SourceId, Weak<Readers>>,
}

/// Makes more readers of a source decoded in order. Each open reader holds it, so what they share
/// lives while one is open.
#[derive(Default)]
struct Readers {
    /// Locked while the first reader opens, so a concurrent reader waits instead of decoding the
    /// file again.
    maker: Mutex<Option<Box<dyn VisualSource>>>,
}

struct OpenSource {
    slot: Arc<Slot>,
    frame: u64,
    used: u64,
}

#[derive(Default)]
struct Slot {
    visual: Mutex<Option<Box<dyn VisualSource>>>,
    /// What the budget counts, readable without waiting for a render in progress.
    resident: AtomicU64,
    shared: AtomicU64,
    readers: Option<Arc<Readers>>,
}

impl ProviderMedia {
    /// The provider sources the project of `snapshot` uses, reading `files` through `opener`, with
    /// `budget` bytes for the open sources. Vector ones are rasterized to fit `fit`, and moving ones
    /// to fit the size their pictures are stored at ([`EngineProject::source_reductions`]).
    #[must_use]
    pub fn new(
        opener: Arc<dyn SourceOpener>,
        snapshot: &EngineProject,
        files: ProviderFiles,
        fit: (u32, u32),
        budget: u64,
    ) -> Self {
        let specs = snapshot
            .project()
            .used_sources()
            .into_iter()
            .filter_map(|source| {
                source
                    .provider
                    .clone()
                    .map(|provider| (source.id.clone(), provider))
            })
            .collect::<HashMap<_, _>>();
        let reductions = specs
            .iter()
            .filter(|(_, provider)| is_drawn_at_its_stored_size(provider))
            .map(|(source, _)| (source.clone(), snapshot.source_reductions().of(source)))
            .collect();
        Self {
            opener,
            specs,
            files,
            fit,
            reductions,
            budget,
            frame_share: FrameShare::default(),
            open: Mutex::new(OpenSources::default()),
            notes: Arc::default(),
            remote_failure: RemoteFailure::default(),
            frames_read: FramesRead::default(),
        }
    }

    /// No provider sources.
    #[must_use]
    pub fn none() -> Arc<Self> {
        Arc::new(Self {
            opener: Arc::new(Registry::default()),
            specs: HashMap::new(),
            files: ProviderFiles::default(),
            fit: (0, 0),
            reductions: HashMap::new(),
            budget: u64::MAX,
            frame_share: FrameShare::default(),
            open: Mutex::new(OpenSources::default()),
            notes: Arc::default(),
            remote_failure: RemoteFailure::default(),
            frames_read: FramesRead::default(),
        })
    }

    /// The image sequence frames read so far that changed since: those whose file has another stamp
    /// now than before its last read, or is gone.
    #[must_use]
    pub fn changed_frames(&self) -> HashSet<PathBuf> {
        let read = self
            .frames_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        read.into_iter()
            .filter(|(path, stamp)| alpha2_os::file_stamp_at(path).ok() != *stamp)
            .map(|(path, _)| path)
            .collect()
    }

    /// Lets each image sequence and animated image, open ones included, keep an equal share of the
    /// budget in decoded frames, for `shown_at_once` of them, and never more than one keeps by
    /// default.
    pub fn share_budget(&self, shown_at_once: usize) {
        let share = self.budget / u64::try_from(shown_at_once.max(1)).unwrap_or(u64::MAX);
        self.frame_share.set(
            usize::try_from(share)
                .unwrap_or(usize::MAX)
                .min(DEFAULT_FRAME_BUDGET),
        );
    }

    /// The most bytes the open sources held at once.
    pub fn peak_bytes(&self) -> u64 {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .peak_bytes
    }

    /// How many sources the budget closed that were shown again.
    pub fn reopens(&self) -> u64 {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reopens
    }

    /// The bytes the open sources hold now.
    pub fn resident_bytes(&self) -> u64 {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .resident_bytes()
    }

    /// How many sources are open.
    pub fn open_sources(&self) -> usize {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sources
            .len()
    }

    /// What the sources could not draw as asked, as [`ProviderNotes::to_json`] gives it.
    pub fn diagnostics_json(&self) -> (serde_json::Value, u64) {
        self.notes.to_json()
    }

    /// Records into `notes`, so that what is noted outlives these open sources.
    #[must_use]
    pub fn with_notes(mut self, notes: Arc<ProviderNotes>) -> Self {
        self.notes = notes;
        self
    }

    fn fit_of(&self, source: &SourceId) -> (u32, u32) {
        let reduction = self.reductions.get(source).copied().unwrap_or(1);
        (
            self.fit.0.div_ceil(reduction),
            self.fit.1.div_ceil(reduction),
        )
    }

    /// Whether `source` is a provider source.
    #[must_use]
    pub fn supplies(&self, source: &SourceId) -> bool {
        self.specs.contains_key(source)
    }

    /// The open source `cursor` renders through, or `None` when `cursor` reads no provider source.
    #[must_use]
    pub fn open_source_of(&self, cursor: &DecodeCursorKey) -> Option<OpenKey> {
        self.open_key(cursor).ok()
    }

    /// # Errors
    /// Why the source cannot be opened or the frame produced, `CANCELLED` once `cancel` is set.
    pub fn frame(
        &self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
        frame: u64,
        cancel: &CancelToken,
    ) -> Result<DecodedVideoFrame, ProviderError> {
        self.frame_watched(cursor, time, frame, cancel, None::<&Unwatched>)
    }

    /// Opening and rendering are one watched operation, kept alive by every frame an animation
    /// decodes ([`alpha2_extensions::watch_progress`]). Waiting for another shard's call to the
    /// same source leaves this shard idle, so only a call stuck inside a provider is its stall.
    ///
    /// A call that `cancel` stops leaves the source as usable as it was.
    ///
    /// # Errors
    /// Why the source cannot be opened or the frame produced, `CANCELLED` once `cancel` is set.
    pub fn frame_watched<W: ProviderWatch>(
        &self,
        cursor: &DecodeCursorKey,
        time: MediaTime,
        frame: u64,
        cancel: &CancelToken,
        heartbeat: Option<&W>,
    ) -> Result<DecodedVideoFrame, ProviderError> {
        let source = &cursor.0;
        let key = self.open_key(cursor)?;
        let slot = {
            let mut open = {
                let _waiting = heartbeat.map(ProviderWatch::waiting);
                self.open.lock().unwrap_or_else(PoisonError::into_inner)
            };
            open.shown(key, frame)
        };
        let rendered = {
            let mut visual = {
                let _waiting = heartbeat.map(ProviderWatch::waiting);
                slot.visual.lock().unwrap_or_else(PoisonError::into_inner)
            };
            if let Some(heartbeat) = heartbeat {
                heartbeat.beat();
            }
            if cancel.is_cancelled() {
                return Err(refused(source, &ExtensionError::Cancelled));
            }
            let cancelled = cancel.clone();
            let _cancel =
                alpha2_extensions::watch_cancel(Arc::new(move || cancelled.is_cancelled()));
            if visual.is_none() {
                let opened = match &slot.readers {
                    Some(readers) => self.open_reader(source, readers, heartbeat),
                    None => self.open_source(source),
                }
                .map_err(|error| self.refused(source, &error))?;
                // A probe without the resources would report every font and image missing.
                self.notes.record(source, &opened.report().diagnostics);
                *visual = Some(opened);
            }
            let visual = visual
                .as_mut()
                .ok_or_else(|| "an opened extension source disappeared".to_owned())?;
            let rendered = visual.render(time, self.fit_of(source));
            slot.resident.store(
                u64::try_from(visual.resident_bytes()).unwrap_or(u64::MAX),
                Ordering::Release,
            );
            slot.shared.store(
                u64::try_from(visual.shared_bytes()).unwrap_or(u64::MAX),
                Ordering::Release,
            );
            rendered
        };
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .within(self.budget, frame);
        let frame = rendered.map_err(|error| self.refused(source, &error))?;
        self.notes.record(source, &frame.diagnostics);
        let (pixel_format, bytes, bytes_per_pixel) = match frame.pixels {
            FramePixels::Rgba8(pixels) => (
                PixelFormat::Rgba8Premultiplied,
                bytes::Bytes::from_owner(pixels),
                4,
            ),
            FramePixels::LinearF16(halves) => (PixelFormat::LinearRgbaF16, half_bytes(halves), 8),
            other => {
                return Err(
                    format!("extension source {}: frames of {other:?}", source.as_str()).into(),
                );
            }
        };
        Ok(DecodedVideoFrame {
            pts: MediaTime::from_ticks(frame.start.ticks().max(0)),
            dts: None,
            duration: frame
                .end
                .map(|end| MediaTime::from_ticks(end.ticks() - frame.start.ticks().max(0))),
            visible_rect: Rect {
                x: 0,
                y: 0,
                width: frame.width,
                height: frame.height,
            },
            sample_aspect_ratio: SampleAspectRatio::default(),
            orientation: Orientation::UPRIGHT,
            pixel_format,
            chroma_location: ChromaLocation::Unspecified,
            color: None,
            planes: vec![Plane {
                bytes,
                stride: frame.width * bytes_per_pixel,
                width: frame.width,
                height: frame.height,
            }],
        })
    }

    /// The frame after `shown`, which `cursor` produced: the one that starts where `shown` ends.
    /// `None` after the source's last frame.
    ///
    /// # Errors
    /// Why the frame cannot be produced, `CANCELLED` once `cancel` is set.
    pub fn following_watched<W: ProviderWatch>(
        &self,
        cursor: &DecodeCursorKey,
        shown: &DecodedVideoFrame,
        frame: u64,
        cancel: &CancelToken,
        heartbeat: Option<&W>,
    ) -> Result<Option<DecodedVideoFrame>, ProviderError> {
        let Some(duration) = shown.duration else {
            return Ok(None);
        };
        let end = MediaTime::from_ticks(shown.pts.ticks().saturating_add(duration.ticks()));
        self.frame_watched(cursor, end, frame, cancel, heartbeat)
            .map(Some)
    }

    fn open_key(&self, cursor: &DecodeCursorKey) -> Result<OpenKey, String> {
        let (source, clip, node) = cursor;
        let spec = self.specs.get(source).ok_or_else(|| {
            format!(
                "extension source {}: not an extension source",
                source.as_str()
            )
        })?;
        Ok(OpenKey {
            source: source.clone(),
            reader: decodes_in_order(spec).then(|| (clip.clone(), node.clone())),
        })
    }

    fn open_reader<W: ProviderWatch>(
        &self,
        source: &SourceId,
        readers: &Readers,
        heartbeat: Option<&W>,
    ) -> Result<Box<dyn VisualSource>, ExtensionError> {
        let mut maker = {
            let _waiting = heartbeat.map(ProviderWatch::waiting);
            readers.maker.lock().unwrap_or_else(PoisonError::into_inner)
        };
        if let Some(heartbeat) = heartbeat {
            heartbeat.beat();
        }
        if let Some(reader) = maker.as_ref().and_then(|maker| maker.reader()) {
            return Ok(reader);
        }
        let opened = self.open_source(source)?;
        *maker = opened.reader();
        Ok(opened)
    }

    /// A provider failure, by the remote failure behind it when a remote read failed.
    fn refused(&self, source: &SourceId, error: &ExtensionError) -> ProviderError {
        if matches!(error, ExtensionError::Cancelled) {
            return refused(source, error);
        }
        match self
            .remote_failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
        {
            Some(remote) => ProviderError {
                code: Some(remote.failure.code()),
                message: format!("extension source {}: {}", source.as_str(), remote.message),
                details: None,
            },
            None => refused(source, error),
        }
    }

    fn open_source(&self, source: &SourceId) -> Result<Box<dyn VisualSource>, ExtensionError> {
        let spec = self
            .specs
            .get(source)
            .ok_or_else(|| ExtensionError::Unsupported("not an extension source".into()))?;
        let own = self
            .files
            .originals
            .get(source.as_str())
            .map(|location| {
                read_source(location, spec).map_err(|error| error.kept_in(&self.remote_failure))
            })
            .transpose()?;
        let resolver: SharedResolver = Arc::new(FileResolver::new(
            spec,
            self.files.frames.get(source.as_str()),
            self.files.resources.get(source.as_str()),
            &self.files.fonts,
            Arc::clone(&self.remote_failure),
            Arc::clone(&self.frames_read),
        )?);
        self.opener.open(SourceToOpen {
            source: spec,
            bytes: own,
            resolver,
            share: &self.frame_share,
            fit: Some(self.fit_of(source)),
        })
    }
}

impl OpenSources {
    /// Shared bytes count once per source.
    fn resident_bytes(&self) -> u64 {
        let mut shared = HashMap::<&SourceId, u64>::new();
        let own = self
            .sources
            .iter()
            .map(|(key, open)| {
                let resident = open.slot.resident.load(Ordering::Acquire);
                let common = open.slot.shared.load(Ordering::Acquire).min(resident);
                if common > 0 {
                    let counted = shared.entry(&key.source).or_default();
                    *counted = (*counted).max(common);
                }
                resident - common
            })
            .fold(0, u64::saturating_add);
        shared.into_values().fold(own, u64::saturating_add)
    }

    fn shown(&mut self, key: OpenKey, frame: u64) -> Arc<Slot> {
        self.clock += 1;
        let clock = self.clock;
        if !self.sources.contains_key(&key) && self.closed.remove(&key) {
            self.reopens += 1;
        }
        let readers = (key.reader.is_some() && !self.sources.contains_key(&key))
            .then(|| self.readers(&key.source));
        let entry = self.sources.entry(key).or_insert_with(|| OpenSource {
            slot: Arc::new(Slot {
                readers,
                ..Slot::default()
            }),
            frame,
            used: 0,
        });
        entry.frame = entry.frame.max(frame);
        entry.used = clock;
        Arc::clone(&entry.slot)
    }

    fn readers(&mut self, source: &SourceId) -> Arc<Readers> {
        if let Some(readers) = self.readers.get(source).and_then(Weak::upgrade) {
            return readers;
        }
        self.readers.retain(|_, readers| readers.strong_count() > 0);
        let readers = Arc::new(Readers::default());
        self.readers
            .insert(source.clone(), Arc::downgrade(&readers));
        readers
    }

    fn within(&mut self, budget: u64, frame: u64) {
        let mut held = self.resident_bytes();
        while held > budget {
            let Some(oldest) = self
                .sources
                .iter()
                .filter(|(_, open)| open.frame.saturating_add(1) < frame)
                .min_by_key(|(_, open)| open.used)
                .map(|(source, _)| source.clone())
            else {
                break;
            };
            // A shard still drawing it keeps it alive until that render ends. Closing one reader
            // frees what the others share only when it was the last.
            if self.sources.remove(&oldest).is_some() {
                held = self.resident_bytes();
            }
            self.closed.insert(oldest);
        }
        self.peak_bytes = self.peak_bytes.max(held);
    }
}

fn diagnostic_json(source: &SourceId, diagnostic: &Diagnostic) -> serde_json::Value {
    let mut value = serde_json::to_value(diagnostic).unwrap_or_else(
        |error| serde_json::json!({"kind": "unreported", "error": error.to_string()}),
    );
    if let Some(object) = value.as_object_mut() {
        object.insert("source".to_owned(), serde_json::json!(source.as_str()));
    }
    value
}

const fn decodes_in_order(spec: &ProviderSource) -> bool {
    matches!(spec, ProviderSource::AnimatedImage)
}

/// Why a provider source's or resource's bytes could not be read.
#[derive(Debug)]
pub enum SourceReadError {
    /// The file or bytes are not what a provider reads.
    Extension(ExtensionError),
    /// A remote source failed: refused, changed or unreachable.
    Remote(RemoteError),
}

impl SourceReadError {
    /// The extension error a provider call reports, the remote failure kept in `failure` for the
    /// answer's code.
    fn kept_in(self, failure: &RemoteFailure) -> ExtensionError {
        match self {
            Self::Extension(error) => error,
            Self::Remote(error) => {
                let message = error.message.clone();
                *failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                ExtensionError::MissingResource(message)
            }
        }
    }
}

impl std::fmt::Display for SourceReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Extension(error) => error.fmt(formatter),
            Self::Remote(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for SourceReadError {}

fn unreadable(location: &SourceLocation, error: &std::io::Error) -> SourceReadError {
    RemoteError::of(error).map_or_else(
        || {
            SourceReadError::Extension(ExtensionError::MissingResource(format!(
                "{}: {error}",
                location.shown()
            )))
        },
        |remote| SourceReadError::Remote(remote.clone()),
    )
}

/// The first byte on: a file, or a remote object streamed past its request's block cache.
fn whole_reader(location: &SourceLocation) -> std::io::Result<Box<dyn std::io::Read>> {
    Ok(match location {
        SourceLocation::File(path) => Box::new(std::fs::File::open(path)?),
        SourceLocation::Remote(object) => Box::new(object.stream()),
    })
}

fn read_whole(location: &SourceLocation, length: u64, limit: u64) -> std::io::Result<Arc<[u8]>> {
    use std::io::Read as _;
    let mut reader = whole_reader(location)?;
    let mut bytes = std::iter::repeat_n(0, usize::try_from(length).unwrap_or(usize::MAX))
        .collect::<Arc<[u8]>>();
    let mut filled = 0;
    if let Some(buffer) = Arc::get_mut(&mut bytes) {
        while filled < buffer.len() {
            match reader.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(count) => filled += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }
    if filled < bytes.len() {
        return Ok(Arc::from(&bytes[..filled]));
    }
    let mut rest = Vec::new();
    reader
        .take(limit.saturating_sub(length).saturating_add(1))
        .read_to_end(&mut rest)?;
    if rest.is_empty() {
        return Ok(bytes);
    }
    Ok(Arc::from([&bytes[..], &rest].concat()))
}

fn check_regular(location: &SourceLocation) -> std::io::Result<()> {
    match location {
        SourceLocation::File(path) if !std::fs::metadata(path)?.is_file() => Err(
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file"),
        ),
        _ => Ok(()),
    }
}

/// Reads a provider source's file whole. One past the [`document_limit`] of its format is refused
/// from its size and first bytes before it is read, a remote one from the length its probe stated
/// and its first block, and a local path that is not a regular file before it is opened.
///
/// # Errors
/// [`ExtensionError::Budget`] for a file past its limit, [`ExtensionError::MissingResource`] when
/// it cannot be read or is not a file, [`ExtensionError::Unsupported`] for a source without a file
/// of its own, and the remote failure of a remote source.
pub fn read_source(
    location: &SourceLocation,
    spec: &ProviderSource,
) -> Result<Arc<[u8]>, SourceReadError> {
    use std::io::Read as _;
    let failed = |error: std::io::Error| unreadable(location, &error);
    check_regular(location).map_err(failed)?;
    if let SourceLocation::File(path) = location {
        hooks::before_read(path);
    }
    let length = location.byte_length().map_err(failed)?;
    let mut head = Vec::with_capacity(4);
    let head_reader: Box<dyn std::io::Read> = match location {
        SourceLocation::File(path) => Box::new(std::fs::File::open(path).map_err(failed)?),
        SourceLocation::Remote(object) => Box::new(object.reader()),
    };
    head_reader.take(4).read_to_end(&mut head).map_err(failed)?;
    let Some((limit, _)) = document_limit(spec, &head) else {
        return Err(SourceReadError::Extension(ExtensionError::Unsupported(
            "the source reads no file of its own".into(),
        )));
    };
    let check =
        |length: u64| check_document_size(spec, &head, length).map_err(SourceReadError::Extension);
    check(length)?;
    let bytes = read_whole(location, length, limit as u64).map_err(failed)?;
    check(bytes.len() as u64)?;
    Ok(bytes)
}

/// Reads a resource or image sequence frame file whole. One past `limit` bytes is refused from
/// its size before it is read, and a local path that is not a regular file before it is opened.
///
/// # Errors
/// [`ExtensionError::Budget`] past `limit`, [`ExtensionError::MissingResource`] when it cannot be
/// read or is not a file, and the remote failure of a remote source.
pub fn read_resource(location: &SourceLocation, limit: u64) -> Result<Arc<[u8]>, SourceReadError> {
    let failed = |error: std::io::Error| unreadable(location, &error);
    check_regular(location).map_err(failed)?;
    if let SourceLocation::File(path) = location {
        hooks::before_read(path);
    }
    let check = |length: u64| {
        if length > limit {
            return Err(SourceReadError::Extension(ExtensionError::Budget(format!(
                "{} is {length} bytes, more than the {limit} a provider reads",
                location.shown()
            ))));
        }
        Ok(())
    };
    let length = location.byte_length().map_err(failed)?;
    check(length)?;
    let bytes = read_whole(location, length, limit).map_err(failed)?;
    check(bytes.len() as u64)?;
    Ok(bytes)
}

#[cfg(not(any(test, feature = "test-hooks")))]
mod hooks {
    pub(super) const fn before_read(_path: &std::path::Path) {}
}

/// Test hooks for resource reads. Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
pub mod hooks {
    use std::path::Path;
    use std::sync::{Arc, Mutex, PoisonError};

    /// What [`BEFORE_READ`] calls.
    pub type BeforeRead = Arc<dyn Fn(&Path) + Send + Sync>;

    /// Called on every thread with each local file a provider source reads before it is opened.
    pub static BEFORE_READ: Mutex<Option<BeforeRead>> = Mutex::new(None);

    pub(super) fn before_read(path: &Path) {
        let hook = BEFORE_READ
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(hook) = hook {
            hook(path);
        }
    }
}

struct FileResolver {
    files: HashMap<String, SourceLocation>,
    fonts: Vec<Arc<[u8]>>,
    remote_failure: RemoteFailure,
    frames_read: Option<FramesRead>,
}

impl FileResolver {
    fn new(
        spec: &ProviderSource,
        frames: Option<&Vec<Option<PathBuf>>>,
        resources: Option<&HashMap<String, SourceLocation>>,
        fonts: &[Arc<[u8]>],
        remote_failure: RemoteFailure,
        frames_read: FramesRead,
    ) -> Result<Self, ExtensionError> {
        let mut files = resources.cloned().unwrap_or_default();
        if let ProviderSource::ImageSequence {
            frames: locators, ..
        } = spec
        {
            let paths = frames.ok_or_else(|| {
                ExtensionError::MissingResource("the sequence's frame files".into())
            })?;
            files = frame_files(locators, paths)
                .map_err(ExtensionError::Mismatch)?
                .into_iter()
                .map(|(locator, path)| (locator, SourceLocation::File(path)))
                .collect();
        }
        Ok(Self {
            files,
            fonts: if matches!(spec, ProviderSource::Svg) {
                fonts.to_vec()
            } else {
                Vec::new()
            },
            remote_failure,
            frames_read: matches!(spec, ProviderSource::ImageSequence { .. })
                .then_some(frames_read),
        })
    }
}

impl ResourceResolver for FileResolver {
    fn bytes(&self, locator: &str) -> Result<Arc<[u8]>, ExtensionError> {
        let path = self
            .files
            .get(locator)
            .ok_or_else(|| ExtensionError::MissingResource(locator.to_owned()))?;
        if let (Some(read), SourceLocation::File(path)) = (&self.frames_read, path) {
            let stamp = alpha2_os::file_stamp_at(path).ok();
            read.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.clone(), stamp);
        }
        read_resource(path, MAX_RESOURCE_BYTES).map_err(|error| error.kept_in(&self.remote_failure))
    }

    fn fonts(&self) -> Vec<Arc<[u8]>> {
        self.fonts.clone()
    }
}

/// # Errors
/// Where the request's files and the project's frames disagree.
pub fn frame_files(
    locators: &[Option<String>],
    paths: &[Option<PathBuf>],
) -> Result<HashMap<String, PathBuf>, String> {
    if paths.len() != locators.len() {
        return Err(format!(
            "the request lists {} frame files for a sequence of {}",
            paths.len(),
            locators.len()
        ));
    }
    let mut files = HashMap::new();
    for (index, (locator, path)) in locators.iter().zip(paths).enumerate() {
        match (locator, path) {
            (Some(locator), Some(path)) => {
                files.insert(locator.clone(), path.clone());
            }
            (None, None) => {}
            (Some(_), None) => {
                return Err(format!(
                    "the request has no file for frame {index}, which the sequence lists"
                ));
            }
            (None, Some(_)) => {
                return Err(format!(
                    "the request has a file for frame {index}, a gap in the sequence"
                ));
            }
        }
    }
    Ok(files)
}

/// A missing resource is `MISSING_INPUT`; a file the provider will not draw is `INVALID_INPUT`.
fn refused(source: &SourceId, error: &ExtensionError) -> ProviderError {
    let code = match error {
        ExtensionError::MissingResource(_) => "MISSING_INPUT",
        ExtensionError::Cancelled => "CANCELLED",
        ExtensionError::Reader { end, .. } => reader_code(*end),
        _ => "INVALID_INPUT",
    };
    ProviderError {
        code: Some(code),
        message: format!("extension source {}: {error}", source.as_str()),
        details: match error {
            ExtensionError::Reader { end, .. } => Some(reader_details(*end)),
            _ => None,
        },
    }
}

/// The code of an answer whose request failed with its reader. A file that crashes its reader does
/// so again, so it is `INVALID_INPUT`.
#[must_use]
pub const fn reader_code(end: ReaderEnd) -> &'static str {
    match end {
        ReaderEnd::MemoryLimit { .. } | ReaderEnd::TimeLimit { .. } => "RESOURCE_LIMIT",
        ReaderEnd::NotStarted => "INTERNAL",
        _ => "INVALID_INPUT",
    }
}

/// `{"reader": {"ended": ...}}` for an answer's `details`.
#[must_use]
pub fn reader_details(end: ReaderEnd) -> serde_json::Map<String, serde_json::Value> {
    let reader = match end {
        ReaderEnd::Crashed {
            signal: Some(signal),
            ..
        } => serde_json::json!({"ended": "crashed", "signal": signal}),
        ReaderEnd::Crashed {
            exit: Some(exit), ..
        } => serde_json::json!({"ended": "crashed", "exit": exit}),
        ReaderEnd::MemoryLimit { limit_bytes } => {
            serde_json::json!({"ended": "memory-limit", "limitBytes": limit_bytes})
        }
        ReaderEnd::TimeLimit { limit_ms } => {
            serde_json::json!({"ended": "time-limit", "limitMs": limit_ms})
        }
        ReaderEnd::NotStarted => serde_json::json!({"ended": "not-started"}),
        _ => serde_json::json!({"ended": "crashed"}),
    };
    serde_json::Map::from_iter([("reader".to_owned(), reader)])
}

/// On a little-endian target the halves already are the plane's bytes, so the plane shares the
/// buffer (a 4K frame is 66 MB the upload would otherwise copy twice).
fn half_bytes(halves: Arc<[u16]>) -> bytes::Bytes {
    if cfg!(target_endian = "little") {
        bytes::Bytes::from_owner(LittleEndianHalves(halves))
    } else {
        halves
            .iter()
            .flat_map(|half| half.to_le_bytes())
            .collect::<Vec<u8>>()
            .into()
    }
}

struct LittleEndianHalves(Arc<[u16]>);

impl AsRef<[u8]> for LittleEndianHalves {
    fn as_ref(&self) -> &[u8] {
        bytemuck::cast_slice(&self.0)
    }
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
