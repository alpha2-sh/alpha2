//! Frame-exact video decoding over a container reader and a platform decoder session.
//!
//! [`VideoStream`] owns the policy every native backend shares: a seek answers with the last frame
//! at or before the time plus the stream's presentation slack, found by decoding from the keyframe
//! before it (stepping back a keyframe at a time when every frame from that keyframe comes later);
//! sequential reads keep one frame of lookahead; frames a session emits in decode order are put
//! back in presentation order; a failing session is replaced by one of the next kind its
//! [`DecodePreference`] names, and a session the system takes away is reopened where the stream
//! was. Where the packets change to another sample description or to other parameter sets, the
//! session is drained and one for those goes on.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use alpha2_container::{
    ContainerReader, DemuxError, Packet, TrackId, TrackInfo, TrackKind, VideoCodec, VideoTrack,
};
use alpha2_media::{
    CancelToken, ChromaLocation, ColorMetadata, ContainerCrop, DecodeError, DecodeEvent,
    DecodeRequest, DecodeResult, DecodedVideoFrame, Decoder, Orientation, PixelFormat, Plane, Rect,
    SampleAspectRatio, SourceAlpha, StreamAlpha, StreamInfo, StreamKind, YuvFormat,
};
use alpha2_time::{MediaTime, PictureClock, TICKS_PER_SECOND};

use crate::ends::cut_end;
use crate::recovery::{
    BudgetSpent, DECODE_WORK_LIMIT, DecodeFailure, DecodePolicy, Recovery, WorkBudget,
};
use alpha2_container::hevc_pictures::{HevcPicture, HevcPictures};
use alpha2_container::parameter_sets::{
    CropWindow, ParameterSetCodec, Vui, hevc_nal_length_size, sequence_facts,
};

/// Whether a decoder session runs on dedicated hardware.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendKind {
    /// A hardware decoder.
    Hardware,
    /// A software decoder.
    Software,
}

impl BackendKind {
    /// `hardware` or `software`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hardware => "hardware",
            Self::Software => "software",
        }
    }
}

/// Why a decoder session failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BackendError {
    /// The system took the session away (app backgrounded, codec reclaimed, device lost); a new
    /// session can continue.
    SessionLost(String),
    /// The session cannot decode this stream.
    Unsupported(String),
    /// The packet just submitted, or one the decoder just answered for, is damaged.
    Corrupt(String),
    /// A hardware session could not decode a picture.
    HardwarePicture(String),
    /// Anything else.
    Failed(String),
}

impl std::fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionLost(reason) => write!(formatter, "decoder session lost: {reason}"),
            Self::Unsupported(reason)
            | Self::Corrupt(reason)
            | Self::HardwarePicture(reason)
            | Self::Failed(reason) => write!(formatter, "{reason}"),
        }
    }
}

impl From<BackendError> for DecodeError {
    fn from(error: BackendError) -> Self {
        match error {
            BackendError::Unsupported(reason) => Self::Unsupported(reason),
            BackendError::Corrupt(reason) => Self::Damaged(reason),
            error => Self::Adapter(error.to_string()),
        }
    }
}

/// What a session did with a packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Submit {
    /// The packet is queued.
    Accepted,
    /// The session's input is full; receive pictures, then submit the same packet again.
    Busy,
}

/// A decoded picture that stays on the platform's surface until the lease drops.
pub trait SurfaceLease: std::fmt::Debug + Send + Sync + 'static {
    /// Bytes the surface holds, charged to the frame budget.
    fn retained_bytes(&self) -> u64;

    /// Lets the platform importer recover its own lease type.
    fn as_any(&self) -> &dyn std::any::Any;
}

/// A decoded picture's pixels.
#[derive(Clone, Debug)]
pub enum BackendImage {
    /// Planes in memory.
    Cpu {
        /// Their layout.
        format: YuvFormat,
        /// Luma, then chroma (one interleaved or two planar), then alpha.
        planes: Vec<Plane>,
    },
    /// A platform surface the renderer imports.
    Surface(Arc<dyn SurfaceLease>),
}

/// One picture a session produced, with what the session knows about it.
#[derive(Clone, Debug)]
pub struct BackendFrame {
    /// The presentation time of the packet it came from, in the track's timescale.
    pub pts: i64,
    /// Its pixels.
    pub image: BackendImage,
    /// The width and height of the image's buffer.
    pub coded: (u32, u32),
    /// The visible area, when the session applied or reported the crop.
    pub visible: Option<Rect>,
    /// The pixel aspect ratio the bitstream signals, when the session reports it.
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    /// The color the bitstream signals, when the session reports it.
    pub color: Option<ColorMetadata>,
    /// The chroma siting the bitstream signals; `None` when it signals none.
    pub chroma_location: Option<ChromaLocation>,
}

/// What a session had on a receive.
#[derive(Debug)]
pub enum Poll {
    /// A picture.
    Frame(BackendFrame),
    /// Nothing yet; submit more input.
    Pending,
    /// Input ended and every picture was given.
    Drained,
}

/// One decoder session for one video track, used from one thread at a time.
pub trait VideoDecodeBackend: Send {
    /// Whether it runs on hardware.
    fn kind(&self) -> BackendKind;

    /// The decoder's name, for reports; the default has none.
    fn name(&self) -> Option<&str> {
        None
    }

    /// Queues a packet for decoding.
    ///
    /// # Errors
    /// A lost session, a damaged packet, or a failed decoder.
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError>;

    /// Takes a decoded picture, in decode order or, when [`Self::presentation_order`], in
    /// presentation order. With `wait`, blocks briefly for one: the session refused input, or
    /// input ended.
    ///
    /// # Errors
    /// A lost session, an undecodable picture, or a failed decoder.
    fn receive(&mut self, wait: bool) -> Result<Poll, BackendError>;

    /// Whether pictures come out in presentation order, so the stream holds none back to reorder
    /// them. Sessions that emit decode order keep the default.
    fn presentation_order(&self) -> bool {
        false
    }

    /// No more packets follow until a [`Self::flush`]; receives then drain the session.
    ///
    /// # Errors
    /// A lost session or a failed decoder.
    fn finish_input(&mut self) -> Result<(), BackendError>;

    /// Drops every queued packet and picture, ready for packets from a keyframe.
    ///
    /// # Errors
    /// A lost session or a failed decoder.
    fn flush(&mut self) -> Result<(), BackendError>;
}

/// Opens decoder sessions for tracks.
pub trait VideoBackends: Send + Sync {
    /// A session of `kind` for `track`.
    ///
    /// # Errors
    /// [`BackendError::Unsupported`] when no decoder of that kind reads the track.
    fn open(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError>;

    /// A session of `kind` for `track` whose pictures are in memory, for a stream whose
    /// surfaces the renderer refused. The default is [`Self::open`].
    ///
    /// # Errors
    /// As [`Self::open`].
    fn open_memory(
        &self,
        track: &TrackInfo,
        kind: BackendKind,
    ) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
        self.open(track, kind)
    }
}

/// What the bitstream's configuration declares beyond the container, which hardware sessions
/// do not report reliably.
#[derive(Clone, Copy, Debug, Default)]
struct Bitstream {
    vui: Vui,
    chroma_location: Option<ChromaLocation>,
}

/// The chroma siting an `av1C` record's `chroma_sample_position` declares.
fn av1_chroma_location(record: &[u8]) -> Option<ChromaLocation> {
    match record.get(2)? & 3 {
        1 => Some(ChromaLocation::Left),
        2 => Some(ChromaLocation::TopLeft),
        _ => None,
    }
}

/// Which sessions a stream may use.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DecodePreference {
    /// Hardware, then software once when hardware fails.
    #[default]
    Auto,
    /// Hardware only.
    Hardware,
    /// Software only.
    Software,
    /// Software, whose pixels are the same on every device, then hardware once when software
    /// cannot decode the stream.
    SoftwareFirst,
}

impl DecodePreference {
    /// The kinds of session a stream tries, in this order, each at most once.
    #[must_use]
    pub const fn kinds(self) -> &'static [BackendKind] {
        match self {
            Self::Auto => &[BackendKind::Hardware, BackendKind::Software],
            Self::Hardware => &[BackendKind::Hardware],
            Self::Software => &[BackendKind::Software],
            Self::SoftwareFirst => &[BackendKind::Software, BackendKind::Hardware],
        }
    }
}

/// How a [`VideoStream`] is opened.
#[derive(Clone, Copy, Debug, Default)]
pub struct StreamOptions {
    /// Which sessions it may use.
    pub preference: DecodePreference,
    /// Whether pictures come in memory from the start, never as surfaces.
    pub in_memory: bool,
    /// How damaged input is handled.
    pub policy: DecodePolicy,
    /// The color the project declares for the source, which every frame then carries.
    pub declared_color: Option<ColorMetadata>,
}

/// The facts every frame carries besides its pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameFacts {
    /// Presentation time.
    pub pts: MediaTime,
    /// The visible area in buffer pixels.
    pub visible_rect: Rect,
    /// How the picture is shown.
    pub orientation: Orientation,
    /// Pixel aspect ratio.
    pub sample_aspect_ratio: SampleAspectRatio,
    /// Chroma siting.
    pub chroma_location: ChromaLocation,
    /// Color, when declared or tagged.
    pub color: Option<ColorMetadata>,
}

/// A decoded frame of a [`VideoStream`].
#[derive(Clone, Debug)]
pub struct StreamFrame {
    /// Its facts.
    pub facts: FrameFacts,
    /// Its pixels.
    pub image: BackendImage,
}

impl StreamFrame {
    /// Bytes the frame holds: its planes, or what its surface retains.
    #[must_use]
    pub fn retained_bytes(&self) -> u64 {
        match &self.image {
            BackendImage::Cpu { planes, .. } => {
                planes.iter().map(|plane| plane.bytes.len() as u64).sum()
            }
            BackendImage::Surface(lease) => lease.retained_bytes(),
        }
    }

    /// The frame as a CPU frame; `None` for a surface.
    #[must_use]
    pub fn to_cpu(&self) -> Option<DecodedVideoFrame> {
        let BackendImage::Cpu { format, planes } = &self.image else {
            return None;
        };
        Some(DecodedVideoFrame {
            pts: self.facts.pts,
            dts: None,
            duration: None,
            visible_rect: self.facts.visible_rect,
            sample_aspect_ratio: self.facts.sample_aspect_ratio,
            orientation: self.facts.orientation,
            pixel_format: PixelFormat::Yuv(*format),
            chroma_location: self.facts.chroma_location,
            color: self.facts.color,
            planes: planes.clone(),
        })
    }
}

/// Puts pictures a session emits in decode order back in presentation order.
///
/// With a reorder depth (pictures that may precede any picture in decode order and follow it in
/// presentation order), the earliest held picture is released once more than that many are held:
/// a later picture would follow every held one in decode order and precede it in presentation
/// order, exceeding the depth. Without one, held pictures are released once a picture arrives no
/// earlier than all of them, which is exact for streams that reorder at most one picture deep.
#[derive(Debug, Default)]
pub struct ReorderBuffer {
    depth: Option<usize>,
    arriving: Vec<BackendFrame>,
    ready: std::collections::VecDeque<BackendFrame>,
}

impl ReorderBuffer {
    /// An empty buffer for a stream reordered at most `depth` pictures deep; `None` when unknown.
    #[must_use]
    pub fn new(depth: Option<usize>) -> Self {
        Self {
            depth,
            ..Self::default()
        }
    }

    /// Takes a picture from the session.
    pub fn arrive(&mut self, frame: BackendFrame) {
        if self.depth.is_none()
            && self
                .arriving
                .last()
                .is_some_and(|latest| frame.pts >= latest.pts)
        {
            self.ready.extend(self.arriving.drain(..));
        }
        let at = self
            .arriving
            .iter()
            .position(|held| held.pts > frame.pts)
            .unwrap_or(self.arriving.len());
        self.arriving.insert(at, frame);
        if let Some(depth) = self.depth {
            let excess = self.arriving.len().saturating_sub(depth);
            self.ready.extend(self.arriving.drain(..excess));
        }
    }

    /// The session drained: every held picture is released.
    pub fn drain(&mut self) {
        self.ready.extend(self.arriving.drain(..));
    }

    /// The next picture in presentation order, once it is certain.
    pub fn take(&mut self) -> Option<BackendFrame> {
        self.ready.pop_front()
    }

    /// Drops everything.
    pub fn clear(&mut self) {
        self.arriving.clear();
        self.ready.clear();
    }

    /// Pictures held now.
    #[must_use]
    pub fn len(&self) -> usize {
        self.arriving.len() + self.ready.len()
    }

    /// Whether nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Sessions the system may take from one stream in a row, with no frame decoded between them,
/// before its decode fails.
const MAX_SESSION_REOPENS: u32 = 3;

const SESSION_READ_AHEAD: usize = 4;

/// Where a session's input stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    /// Packets go in.
    Open,
    /// The session refused the pending packet until it outputs.
    Full,
    DrainingToJoin,
    ReadyToJoin,
    /// Every packet is in; the session drains.
    Ended,
    /// The session gave its last picture.
    Drained,
}

/// Why decoding stopped: a session to replace, or a failure for the caller.
enum Interrupt {
    Backend(BackendError),
    Decode(DecodeError),
}

impl From<DecodeError> for Interrupt {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

impl From<alpha2_container::DemuxError> for Interrupt {
    fn from(error: alpha2_container::DemuxError) -> Self {
        Self::Decode(error.into())
    }
}

/// Something a stream's pictures go without (they still decode), for reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DroppedLayer {
    /// `alpha-dropped`, the code the desktop host reports too.
    pub code: &'static str,
    /// Why, for people.
    pub reason: String,
}

pub(crate) fn declared_alpha(video: &alpha2_container::VideoTrack) -> StreamAlpha {
    match (video.alpha, video.codec) {
        (true, VideoCodec::Vp8 | VideoCodec::Vp9) => {
            StreamAlpha::Carried(SourceAlpha::BlockAddition)
        }
        (true, VideoCodec::Hevc) => StreamAlpha::Carried(SourceAlpha::HevcAuxiliaryLayer),
        (true, _) => StreamAlpha::Carried(SourceAlpha::Planar),
        (
            false,
            VideoCodec::H264
            | VideoCodec::Hevc
            | VideoCodec::Vp8
            | VideoCodec::Vp9
            | VideoCodec::Av1
            | VideoCodec::Mpeg4Part2,
        ) => StreamAlpha::Opaque,
        (false, _) => StreamAlpha::Unknown,
    }
}

/// The alpha a track declares, which the platform sessions decode opaque.
fn dropped_alpha(video: &alpha2_container::VideoTrack) -> Option<DroppedLayer> {
    let reason = match declared_alpha(video).carried()? {
        SourceAlpha::BlockAddition => {
            "VP8 or VP9 alpha in block additions is not decoded on this platform"
        }
        SourceAlpha::HevcAuxiliaryLayer => "alpha in an HEVC auxiliary layer is not decoded",
        SourceAlpha::Planar => "the alpha plane is not decoded on this platform",
    };
    Some(DroppedLayer {
        code: "alpha-dropped",
        reason: reason.into(),
    })
}

struct Coding {
    description: u32,
    described: Option<VideoTrack>,
    track: TrackInfo,
    crop: Option<CropWindow>,
    bitstream: Bitstream,
    leading: LeadingPictures,
}

impl Coding {
    fn of(track: TrackInfo, description: u32) -> Result<Self, DecodeError> {
        let Some(video) = &track.video else {
            return Err(DecodeError::Unsupported(format!(
                "track {} is not video",
                track.id.0
            )));
        };
        let sequence = match video.codec {
            VideoCodec::H264 => sequence_facts(ParameterSetCodec::H264, &video.codec_private),
            VideoCodec::Hevc => sequence_facts(ParameterSetCodec::Hevc, &video.codec_private),
            _ => None,
        };
        Ok(Self {
            description,
            described: track.video.clone(),
            crop: sequence.map(|facts| facts.crop),
            bitstream: Bitstream {
                vui: sequence.map(|facts| facts.vui).unwrap_or_default(),
                chroma_location: match video.codec {
                    VideoCodec::Av1 => av1_chroma_location(&video.codec_private),
                    _ => sequence.and_then(|facts| facts.chroma_location()),
                },
            },
            leading: LeadingPictures::of(video),
            track,
        })
    }

    fn changed_by(&self, packet: &Packet, follows: bool) -> Result<Option<Self>, DecodeError> {
        if !packet.keyframe {
            return Ok(None);
        }
        let before = if follows {
            &self.track.video
        } else {
            &self.described
        };
        let changed = before
            .as_ref()
            .and_then(|video| video.with_sets_of(&packet.data));
        let after = changed.or_else(|| before.clone());
        if after == self.track.video {
            return Ok(None);
        }
        let track = TrackInfo {
            video: after,
            ..self.track.clone()
        };
        Ok(Some(Self {
            described: self.described.clone(),
            ..Self::of(track, self.description)?
        }))
    }
}

/// A decoder that refused a stream or failed on it, so another kind took over.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecoderFallback {
    /// Whether it ran on hardware.
    pub kind: BackendKind,
    /// Its name, when a session was open and has one.
    pub component: Option<String>,
    /// Why it was given up, for people.
    pub reason: String,
}

impl DecoderFallback {
    fn told(kind: BackendKind, component: Option<&str>, error: &BackendError) -> Self {
        alpha2_os::diagnostic!(
            "alpha2 decode: the {} decoder{} is given up: {error}",
            kind.name(),
            component.map_or_else(String::new, |name| format!(" {name}")),
        );
        Self {
            kind,
            component: component.map(str::to_owned),
            reason: error.to_string(),
        }
    }
}

/// What decodes a stream, for reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecoderReport {
    /// Whether the decoder in use runs on hardware.
    pub kind: BackendKind,
    /// Its name, when it has one.
    pub component: Option<String>,
    /// The decoders given up before it, in order.
    pub fallbacks: Vec<DecoderFallback>,
}

#[derive(Default)]
struct Refusals {
    told: Vec<DecoderFallback>,
    any_failed: bool,
}

impl Refusals {
    fn add(&mut self, kind: BackendKind, component: Option<&str>, error: &BackendError) {
        self.any_failed |= !matches!(error, BackendError::Unsupported(_));
        self.told
            .push(DecoderFallback::told(kind, component, error));
    }

    fn with_last(&self, kind: BackendKind, error: BackendError) -> DecodeError {
        if self.told.is_empty() {
            return error.into();
        }
        let reasons = self
            .told
            .iter()
            .map(|refusal| format!("{}: {}", refusal.kind.name(), refusal.reason))
            .chain([format!("{}: {error}", kind.name())])
            .collect::<Vec<_>>()
            .join("; ");
        let reason = format!("no decoder here reads this stream ({reasons})");
        if self.any_failed || !matches!(error, BackendError::Unsupported(_)) {
            DecodeError::Adapter(reason)
        } else {
            DecodeError::Unsupported(reason)
        }
    }
}

struct NoSession(BackendKind);

impl NoSession {
    fn error() -> BackendError {
        BackendError::SessionLost("no decoder session is open".into())
    }
}

impl VideoDecodeBackend for NoSession {
    fn kind(&self) -> BackendKind {
        self.0
    }

    fn submit(&mut self, _packet: &Packet) -> Result<Submit, BackendError> {
        Err(Self::error())
    }

    fn receive(&mut self, _wait: bool) -> Result<Poll, BackendError> {
        Err(Self::error())
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        Err(Self::error())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        Err(Self::error())
    }
}

/// A video track decoded frame-exactly.
pub struct VideoStream {
    reader: Box<dyn ContainerReader>,
    track: TrackInfo,
    coding: Coding,
    next_coding: Option<Result<Coding, DecodeError>>,
    backends: Arc<dyn VideoBackends>,
    backend: Box<dyn VideoDecodeBackend>,
    options: StreamOptions,
    kind_index: usize,
    refusals: Refusals,
    memory_only: bool,
    reopens: u32,
    recovery: Recovery,
    reorder: ReorderBuffer,
    lookahead: Option<StreamFrame>,
    passed: Option<StreamFrame>,
    pending: Option<Packet>,
    submitted: HashMap<i64, VecDeque<bool>>,
    input: Input,
    fed: bool,
    gave_picture: bool,
    /// The last frame handed out, which a replacement session decodes past.
    last_returned: Option<MediaTime>,
    /// Frames at or before this time are dropped: they were handed out by a lost session.
    resume_after: Option<MediaTime>,
    /// The stream's first keyframe, where a seek cannot step back from.
    first_keyframe: Option<i64>,
    clock: PictureClock,
    info: Vec<StreamInfo>,
    dropped: Option<DroppedLayer>,
}

struct LeadingPictures {
    hevc: Option<HevcPictures>,
    skipped_since_flush: bool,
}

impl LeadingPictures {
    fn of(video: &alpha2_container::VideoTrack) -> Self {
        Self {
            hevc: (video.codec == VideoCodec::Hevc
                && hevc_nal_length_size(&video.codec_private).is_some())
            .then(|| HevcPictures::new(&video.codec_private)),
            skipped_since_flush: false,
        }
    }

    fn flushed(&mut self) {
        if let Some(pictures) = &mut self.hevc {
            pictures.flushed();
        }
        self.skipped_since_flush = false;
    }

    fn skips_next(&mut self, packet: &Packet) -> bool {
        let skips = self
            .hevc
            .as_mut()
            .is_some_and(|pictures| pictures.next(&packet.data) == HevcPicture::SkippedLeading);
        if skips && !std::mem::replace(&mut self.skipped_since_flush, true) {
            alpha2_os::diagnostic!(
                "alpha2: skipping the leading pictures of the random access point a decode starts at, from {}",
                packet.pts
            );
        }
        skips
    }
}

impl std::fmt::Debug for VideoStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VideoStream")
            .field("track", &self.track.id)
            .field("backend", &self.backend.kind())
            .finish_non_exhaustive()
    }
}

impl VideoStream {
    /// Opens track `index` of `reader` with a session from `backends`.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`] for a track that is not video or that no allowed session
    /// reads.
    pub fn open(
        mut reader: Box<dyn ContainerReader>,
        index: usize,
        backends: Arc<dyn VideoBackends>,
        options: StreamOptions,
    ) -> Result<Self, DecodeError> {
        let track =
            reader.tracks().get(index).cloned().ok_or_else(|| {
                DecodeError::Unsupported(format!("the file has no track {index}"))
            })?;
        let coding = Coding::of(track.clone(), 0)?;
        let Some(video) = track.video.clone() else {
            return Err(DecodeError::Unsupported(format!(
                "track {} is not video",
                track.id.0
            )));
        };
        let (crop, bitstream) = (coding.crop, coding.bitstream);
        let (backend, refusals) = open_first(backends.as_ref(), &track, options)?;
        let first_keyframe = reader.seek(track.id, i64::MIN)?;
        let timescale = i64::from(track.timescale.max(1));
        let clock = scan_clock(reader.as_mut(), &track)?;
        let mut recovery = Recovery::new((1, i32::try_from(timescale).unwrap_or(i32::MAX)));
        recovery.policy = options.policy;
        recovery.set_hardware(backend.kind() == BackendKind::Hardware);
        let uncropped = codec_size(&video, crop.and_then(|crop| crop.visible()));
        let dimensions = video.crop.size_of(uncropped);
        let reorder = ReorderBuffer::new(reorder_depth(backend.as_ref(), &track));
        let dropped = dropped_alpha(&video);
        let info = vec![StreamInfo {
            index,
            kind: StreamKind::Video,
            codec: codec_name(video.codec),
            duration: track
                .duration
                .map(|duration| to_media_time(duration, track.timescale)),
            dimensions: Some(dimensions),
            container_crop: if dimensions == uncropped {
                ContainerCrop::default()
            } else {
                video.crop
            },
            frame_rate: video.frame_rate,
            sample_rate: None,
            channels: None,
            orientation: video.orientation,
            sample_aspect_ratio: video
                .sample_aspect_ratio
                .or(bitstream.vui.sample_aspect_ratio)
                .unwrap_or(SampleAspectRatio { num: 1, den: 1 }),
            color: options.declared_color.or(video.declared_color()),
            frame_bytes: None,
            alpha: declared_alpha(&video),
            language: track.language.clone(),
            title: track.title.clone(),
        }];
        Ok(Self {
            reader,
            coding,
            next_coding: None,
            backends,
            backend,
            options,
            kind_index: refusals.told.len(),
            refusals,
            memory_only: options.in_memory,
            reopens: 0,
            recovery,
            reorder,
            lookahead: None,
            passed: None,
            pending: None,
            submitted: HashMap::new(),
            input: Input::Open,
            fed: false,
            gave_picture: false,
            last_returned: None,
            resume_after: None,
            first_keyframe,
            clock,
            info,
            dropped,
            track,
        })
    }

    /// Opens the default video track of the file at `path`.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`] for a container this layer does not read, a file without
    /// video, or a track no allowed session reads; read failures.
    pub fn open_file(
        path: &std::path::Path,
        backends: Arc<dyn VideoBackends>,
        options: StreamOptions,
    ) -> Result<Self, DecodeError> {
        let reader = alpha2_container::open(path)?;
        let index = alpha2_container::default_track(reader.tracks(), TrackKind::Video)
            .ok_or_else(|| DecodeError::Unsupported("the file has no video track".into()))?;
        Self::open(reader, index, backends, options)
    }

    /// The track decoded.
    #[must_use]
    pub const fn track(&self) -> &TrackInfo {
        &self.track
    }

    /// What the track declares that its pictures go without: the alpha of a track that has one.
    #[must_use]
    pub const fn dropped_layer(&self) -> Option<&DroppedLayer> {
        self.dropped.as_ref()
    }

    /// Bytes of the frame decoded ahead and kept for the next [`Self::next`].
    #[must_use]
    pub fn lookahead_bytes(&self) -> u64 {
        self.lookahead
            .as_ref()
            .map_or(0, StreamFrame::retained_bytes)
    }

    /// How far after a time a frame may be stored and still be the one shown at it.
    #[must_use]
    pub const fn presentation_slack(&self) -> MediaTime {
        self.clock.slack()
    }

    /// The last keyframe shown at or before `time` that the file's index names.
    #[must_use]
    pub fn keyframe_before(&self, time: MediaTime) -> Option<MediaTime> {
        let mut until = self.stored_until(time);
        loop {
            let keyframe = self.reader.keyframe_before(self.track.id, until)?;
            let shown = self.shown_at(keyframe);
            if shown <= time {
                return Some(shown);
            }
            until = keyframe.checked_sub(1)?;
        }
    }

    /// The span of the frames a seek costs until the session gives its first one, at 30 frames a
    /// second where the file states no rate.
    #[must_use]
    pub fn refill(&self) -> MediaTime {
        let depth = reorder_depth(self.backend.as_ref(), &self.track).unwrap_or(1);
        let frames = i64::try_from(SESSION_READ_AHEAD + depth).unwrap_or(i64::MAX);
        let rate = self.track.video.as_ref().and_then(|video| video.frame_rate);
        rate.map_or_else(
            || MediaTime::from_ticks(frames.saturating_mul(TICKS_PER_SECOND / 30)),
            |rate| rate.frame_start(frames).unwrap_or(MediaTime::ZERO),
        )
    }

    /// Whether the session open now runs on hardware.
    #[must_use]
    pub fn on_hardware(&self) -> bool {
        self.backend.kind() == BackendKind::Hardware
    }

    /// The decoder in use and those given up before it.
    #[must_use]
    pub fn decoder_report(&self) -> DecoderReport {
        DecoderReport {
            kind: self.backend.kind(),
            component: self.backend.name().map(str::to_owned),
            fallbacks: self.refusals.told.clone(),
        }
    }

    /// Damage recorded so far.
    #[must_use]
    pub const fn recovery(&self) -> &Recovery {
        &self.recovery
    }

    /// The next frame in presentation order; `None` at the end.
    ///
    /// # Errors
    /// Cancellation, a spent work budget, damage beyond the policy, or a decoder failure no
    /// replacement session survives.
    pub fn next(&mut self, cancel: &CancelToken) -> Result<Option<StreamFrame>, DecodeError> {
        self.passed = None;
        let frame = match self.lookahead.take() {
            Some(frame) => Some(frame),
            None => self.decode_next(cancel)?,
        };
        match &frame {
            Some(frame) => self.last_returned = Some(frame.facts.pts),
            None => self.recovery.past_cut()?,
        }
        Ok(frame)
    }

    /// When the frame [`Self::next`] returns is presented; `None` at the end. The frame is decoded
    /// now and kept.
    ///
    /// # Errors
    /// As [`Self::next`].
    pub fn peek_pts(&mut self, cancel: &CancelToken) -> Result<Option<MediaTime>, DecodeError> {
        self.passed = None;
        if self.lookahead.is_none() {
            self.lookahead = self.decode_next(cancel)?;
        }
        Ok(self.lookahead.as_ref().map(|frame| frame.facts.pts))
    }

    /// Whether the frame [`Self::next`] returns is shown at `time` rather than the one before it.
    /// The frame is decoded now and kept.
    ///
    /// # Errors
    /// As [`Self::next`], also for a time past the end of a file that is cut short.
    pub fn next_is_shown_at(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let Some(pts) = self.peek_pts(cancel)? else {
            self.recovery.past_cut_at(time)?;
            return Ok(false);
        };
        Ok(pts <= time.presentation_deadline(self.clock.slack()))
    }

    /// The frame shown at `time`: the last at or before `time` plus the slack, the first for an
    /// earlier time and the last for a later one. The frame after it becomes the lookahead. A seek
    /// that fails keeps the last frame it reached for [`Self::take_passed`].
    ///
    /// # Errors
    /// [`DecodeError::OutOfRange`] for a stream without frames; otherwise as [`Self::next`].
    pub fn seek(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<StreamFrame, DecodeError> {
        self.seek_passing(time, cancel, None)
    }

    /// As [`Self::seek`], handing `passed` each frame decoded on the way that is shown before
    /// the answer, in presentation order, with the time the frame after it is presented.
    ///
    /// # Errors
    /// As [`Self::seek`].
    pub fn seek_passing(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
        mut passed: Option<&mut dyn FnMut(StreamFrame, MediaTime)>,
    ) -> Result<StreamFrame, DecodeError> {
        loop {
            match self.seek_once(time, cancel, passed.as_deref_mut()) {
                Ok(frame) => {
                    self.last_returned = Some(frame.facts.pts);
                    return Ok(frame);
                }
                Err(Interrupt::Decode(error)) => return Err(error),
                Err(Interrupt::Backend(error)) => self.replace_session(error)?,
            }
        }
    }

    fn seek_once<'a>(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
        mut passed: Option<&mut (dyn FnMut(StreamFrame, MediaTime) + 'a)>,
    ) -> Result<StreamFrame, Interrupt> {
        self.resume_after = None;
        let deadline = time.presentation_deadline(self.clock.slack());
        let mut target = self.stored_until(deadline);
        let mut keyframe = self.reader.seek(self.track.id, target)?;
        let first = loop {
            self.reset(None)?;
            let Some(first) = self.decode_raw(cancel)? else {
                self.recovery.past_cut()?;
                return Err(DecodeError::OutOfRange.into());
            };
            let at_start = keyframe.is_none() || keyframe <= self.first_keyframe;
            if first.facts.pts <= deadline || at_start {
                break first;
            }
            // Every frame from this keyframe comes later (leading frames of an open GOP, or an
            // index by decode time): decode from the keyframe before it.
            let landed = keyframe;
            let mut step = 1_i64;
            while keyframe == landed && target > i64::MIN {
                target = target.min(landed.unwrap_or(target)).saturating_sub(step);
                keyframe = self.reader.seek(self.track.id, target)?;
                step = step.saturating_mul(2);
            }
        };
        self.passed = Some(first);
        loop {
            match self.decode_raw(cancel)? {
                Some(frame) if frame.facts.pts <= deadline => {
                    let next = frame.facts.pts;
                    if let (Some(before), Some(passed)) =
                        (self.passed.replace(frame), passed.as_deref_mut())
                        && before.facts.pts < next
                    {
                        passed(before, next);
                    }
                }
                Some(frame) => {
                    self.lookahead = Some(frame);
                    break;
                }
                None => {
                    self.recovery.past_cut_at(time)?;
                    break;
                }
            }
        }
        self.passed
            .take()
            .ok_or_else(|| DecodeError::OutOfRange.into())
    }

    /// The last frame the failed [`Self::seek`] before reached, after which the stream goes on
    /// decoding; `None` when it reached none or the stream was read since.
    pub fn take_passed(&mut self) -> Option<StreamFrame> {
        let passed = self.passed.take()?;
        self.last_returned = Some(passed.facts.pts);
        Some(passed)
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<Option<StreamFrame>, DecodeError> {
        loop {
            match self.decode_raw(cancel) {
                Ok(frame) => return Ok(frame),
                Err(Interrupt::Decode(error)) => return Err(error),
                Err(Interrupt::Backend(error)) => {
                    self.replace_session(error)?;
                    self.resume().map_err(|interrupt| match interrupt {
                        Interrupt::Decode(error) => error,
                        Interrupt::Backend(error) => error.into(),
                    })?;
                }
            }
        }
    }

    /// Decodes until the next frame in presentation order is certain.
    fn decode_raw(&mut self, cancel: &CancelToken) -> Result<Option<StreamFrame>, Interrupt> {
        let mut budget = WorkBudget::new();
        loop {
            if let Some(picture) = self.reorder.take() {
                let frame = self.facts(picture);
                let pts = frame.facts.pts;
                // A frame dropped on the way back to the resume point is progress too.
                budget.progressed();
                if self.resume_after.is_some_and(|after| pts <= after) {
                    continue;
                }
                self.resume_after = None;
                self.reopens = 0;
                self.recovery.progress(Some(self.track_units(pts)))?;
                return Ok(Some(frame));
            }
            if self.input == Input::Drained {
                if self.recovery.diagnostics.corrupt_packets.is_empty() {
                    return Ok(None);
                }
                self.recovery.video_eof()?;
                return Ok(None);
            }
            budget.step(cancel).map_err(|spent| self.stopped(spent))?;
            if self.step()? {
                budget.advanced();
            }
        }
    }

    fn stopped(&self, spent: BudgetSpent) -> Interrupt {
        let last = self.kind_index + 1 == self.options.preference.kinds().len();
        match spent {
            BudgetSpent::Exhausted if !last || !self.refusals.told.is_empty() => {
                Interrupt::Backend(BackendError::Failed(format!(
                    "no picture for {} s",
                    DECODE_WORK_LIMIT.as_secs()
                )))
            }
            spent => Interrupt::Decode(spent.into()),
        }
    }

    /// One receive, or one packet in; `true` when a packet was read or accepted.
    fn step(&mut self) -> Result<bool, Interrupt> {
        if self.input == Input::ReadyToJoin {
            self.join()?;
            return Ok(true);
        }
        match self.backend.receive(self.input != Input::Open) {
            Ok(Poll::Frame(picture)) => {
                self.gave_picture = true;
                if self.input == Input::Full {
                    self.input = Input::Open;
                }
                if !self.hidden(picture.pts) {
                    self.reorder.arrive(picture);
                }
                return Ok(false);
            }
            Ok(Poll::Drained) => return self.drained().map(|()| false),
            Ok(Poll::Pending) => {}
            Err(BackendError::HardwarePicture(reason))
                if self
                    .recovery
                    .counts_as_damage(DecodeFailure::HardwarePicture) =>
            {
                self.recovery
                    .corrupt_with_detail("video receive", None, Some(reason))?;
                return Ok(false);
            }
            Err(error) => return Err(Interrupt::Backend(error)),
        }
        if matches!(
            self.input,
            Input::DrainingToJoin | Input::Ended | Input::Drained
        ) {
            return Ok(false);
        }
        let mut advanced = false;
        if self.pending.is_none() {
            if let Some(packet) = self.next_packet()? {
                self.next_coding = self.other_coding(&packet).transpose();
                if self.next_coding.is_some() {
                    self.pending = Some(packet);
                    if self.fed {
                        self.backend.finish_input().map_err(Interrupt::Backend)?;
                        self.input = Input::DrainingToJoin;
                    } else {
                        self.input = Input::ReadyToJoin;
                    }
                    return Ok(true);
                }
                if self.coding.leading.skips_next(&packet) {
                    return Ok(true);
                }
                self.pending = Some(packet);
                advanced = true;
            } else {
                self.backend.finish_input().map_err(Interrupt::Backend)?;
                self.input = Input::Ended;
                return Ok(false);
            }
        }
        let Some(packet) = self.pending.as_ref() else {
            return Ok(advanced);
        };
        match self.backend.submit(packet) {
            Ok(Submit::Accepted) => {
                self.submitted
                    .entry(packet.pts)
                    .or_default()
                    .push_back(packet.hidden);
                self.pending = None;
                self.input = Input::Open;
                self.fed = true;
                advanced = true;
            }
            Ok(Submit::Busy) => self.input = Input::Full,
            Err(BackendError::Corrupt(reason))
                if self.recovery.counts_as_damage(DecodeFailure::InvalidData) =>
            {
                let pts = packet.pts;
                self.pending = None;
                self.recovery
                    .corrupt_with_detail("video send", Some(pts), Some(reason))?;
            }
            Err(error) => return Err(Interrupt::Backend(error)),
        }
        Ok(advanced)
    }

    fn drained(&mut self) -> Result<(), Interrupt> {
        let undamaged = self.recovery.diagnostics.corrupt_packets.is_empty();
        if self.fed && !self.gave_picture && undamaged {
            return Err(Interrupt::Backend(BackendError::Unsupported(
                "the decoder gave no picture".into(),
            )));
        }
        self.reorder.drain();
        self.input = if self.next_coding.is_some() {
            Input::ReadyToJoin
        } else {
            Input::Drained
        };
        Ok(())
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, DecodeError> {
        match self.reader.next_packet(self.track.id) {
            Err(DemuxError::Truncated { at, .. }) => {
                let end = cut_end(self.reader.as_mut());
                self.recovery.cut_off(at, end).map(|()| None)
            }
            other => Ok(other?),
        }
    }

    fn other_coding(&mut self, packet: &Packet) -> Result<Option<Coding>, DecodeError> {
        let index = packet.description;
        if index == self.coding.description {
            return self.coding.changed_by(packet, self.fed);
        }
        let track = self.reader.description(self.track.id, index)?;
        let described = Coding::of(track, index)?;
        let next = described.changed_by(packet, false)?.unwrap_or(described);
        if next.track.video == self.coding.track.video {
            self.coding.description = index;
            self.coding.described = next.described;
            return Ok(None);
        }
        Ok(Some(next))
    }

    fn join(&mut self) -> Result<(), Interrupt> {
        match self.next_coding.take() {
            Some(Ok(coding)) => self.coding = coding,
            Some(Err(error)) => {
                self.next_coding = Some(Err(error.clone()));
                return Err(error.into());
            }
            None => {}
        }
        self.input = Input::Open;
        self.open_session(self.backend.kind())
            .map_err(Interrupt::Backend)?;
        if let Some(packet) = &self.pending
            && self.coding.leading.skips_next(packet)
        {
            self.pending = None;
        }
        Ok(())
    }

    fn hidden(&mut self, pts: i64) -> bool {
        let Some(queue) = self.submitted.get_mut(&pts) else {
            return false;
        };
        let hidden = queue.pop_front().unwrap_or(false);
        if queue.is_empty() {
            self.submitted.remove(&pts);
        }
        hidden
    }

    /// Empties the session and the queues, keeping `lookahead`.
    fn reset(&mut self, lookahead: Option<StreamFrame>) -> Result<(), Interrupt> {
        self.reorder.clear();
        self.submitted.clear();
        self.lookahead = lookahead;
        self.passed = None;
        self.pending = None;
        self.next_coding = None;
        self.input = Input::Open;
        self.fed = false;
        self.recovery.reset_progress();
        self.coding.leading.flushed();
        self.backend.flush().map_err(Interrupt::Backend)
    }

    /// Opens the session that continues after `error`, or fails with it.
    fn replace_session(&mut self, error: BackendError) -> Result<(), DecodeError> {
        let kind = self.backend.kind();
        match &error {
            BackendError::SessionLost(_) if self.reopens < MAX_SESSION_REOPENS => {
                self.reopens += 1;
                self.open_session(kind).map_err(|reopen| {
                    DecodeError::Adapter(format!("{error}; no session replaces it: {reopen}"))
                })
            }
            BackendError::Corrupt(_) if kind == BackendKind::Software => {
                Err(self.last_refused(error))
            }
            BackendError::SessionLost(_) => Err(self.last_refused(error)),
            BackendError::Unsupported(_)
            | BackendError::Failed(_)
            | BackendError::Corrupt(_)
            | BackendError::HardwarePicture(_) => self.open_next_kind(error),
        }
    }

    fn open_next_kind(&mut self, mut error: BackendError) -> Result<(), DecodeError> {
        loop {
            let Some(next) = self.options.preference.kinds().get(self.kind_index + 1) else {
                return Err(self.last_refused(error));
            };
            self.refusals
                .add(self.backend.kind(), self.backend.name(), &error);
            self.kind_index += 1;
            match self.open_session(*next) {
                Ok(()) => return Ok(()),
                Err(refused) => error = refused,
            }
        }
    }

    fn last_refused(&self, error: BackendError) -> DecodeError {
        self.refusals.with_last(self.backend.kind(), error)
    }

    fn open_session(&mut self, kind: BackendKind) -> Result<(), BackendError> {
        self.backend = Box::new(NoSession(kind));
        self.fed = false;
        self.gave_picture = false;
        let track = &self.coding.track;
        self.backend = open_kind(self.backends.as_ref(), track, kind, self.memory_only)?;
        self.reorder = ReorderBuffer::new(reorder_depth(self.backend.as_ref(), track));
        self.recovery
            .set_hardware(self.backend.kind() == BackendKind::Hardware);
        Ok(())
    }

    /// Replaces the session with one whose pictures are in memory, for the rest of the stream,
    /// and forgets the position: the next read must be a [`Self::seek`].
    ///
    /// # Errors
    /// No memory session opens, or the new session fails to start.
    pub fn switch_to_memory(&mut self) -> Result<(), DecodeError> {
        self.memory_only = true;
        let kind = self.backend.kind();
        self.open_session(kind).map_err(|error| {
            DecodeError::Adapter(format!("no session decodes into memory: {error}"))
        })?;
        self.last_returned = None;
        self.resume_after = None;
        match self.reset(None) {
            Ok(()) => Ok(()),
            Err(Interrupt::Decode(error)) => Err(error),
            Err(Interrupt::Backend(error)) => Err(error.into()),
        }
    }

    /// Positions a new session after the last frame handed out.
    fn resume(&mut self) -> Result<(), Interrupt> {
        let lookahead = self.lookahead.take();
        let after = lookahead
            .as_ref()
            .map(|frame| frame.facts.pts)
            .or(self.last_returned);
        self.seek_to_resume_after(after)?;
        self.reset(lookahead)?;
        self.resume_after = after;
        Ok(())
    }

    fn facts(&self, picture: BackendFrame) -> StreamFrame {
        let video = self.coding.track.video.as_ref();
        let whole = Rect {
            x: 0,
            y: 0,
            width: picture.coded.0,
            height: picture.coded.1,
        };
        // A buffer of the SPS's coded size shows the SPS's window: some sessions report the whole
        // buffer as visible, and some apply no crop at all. A buffer of the window's size was
        // cropped already. Any other buffer (a stream whose SPS changed in band) is the session's.
        let window = self.coding.crop.and_then(|crop| {
            let visible = crop.visible()?;
            if picture.coded == (crop.coded_width, crop.coded_height) {
                Some(visible)
            } else if picture.coded == (visible.width, visible.height) {
                Some(whole)
            } else {
                None
            }
        });
        let visible = window.or(picture.visible).unwrap_or(whole);
        let visible = video.map_or(visible, |video| video.crop.of(visible));
        let chroma_location = picture
            .chroma_location
            .or(self.coding.bitstream.chroma_location)
            .unwrap_or(ChromaLocation::Unspecified);
        StreamFrame {
            facts: FrameFacts {
                pts: self.shown_at(picture.pts),
                visible_rect: visible,
                orientation: video.map(|video| video.orientation).unwrap_or_default(),
                sample_aspect_ratio: video
                    .and_then(|video| video.sample_aspect_ratio)
                    .or(self.coding.bitstream.vui.sample_aspect_ratio)
                    .or(picture.sample_aspect_ratio)
                    .unwrap_or(SampleAspectRatio { num: 1, den: 1 }),
                chroma_location,
                color: self
                    .options
                    .declared_color
                    .or_else(|| video.and_then(VideoTrack::declared_color))
                    .or(picture.color),
            },
            image: picture.image,
        }
    }

    /// `time` in the track's units, rounded to nearest.
    fn track_units(&self, time: MediaTime) -> i64 {
        rescale(
            time.ticks(),
            i64::from(self.track.timescale.max(1)),
            TICKS_PER_SECOND,
            false,
        )
    }

    fn shown_at(&self, stored: i64) -> MediaTime {
        self.clock
            .place(to_media_time(stored, self.track.timescale))
    }

    fn seek_to_resume_after(&mut self, after: Option<MediaTime>) -> Result<(), DemuxError> {
        let from = after.map_or(i64::MIN, |after| self.stored_until(after));
        self.reader.seek(self.track.id, from)?;
        Ok(())
    }

    fn stored_until(&self, time: MediaTime) -> i64 {
        rescale(
            self.clock.stored_until(time).ticks(),
            i64::from(self.track.timescale.max(1)),
            TICKS_PER_SECOND,
            true,
        )
    }
}

fn open_kind(
    backends: &dyn VideoBackends,
    track: &TrackInfo,
    kind: BackendKind,
    in_memory: bool,
) -> Result<Box<dyn VideoDecodeBackend>, BackendError> {
    if in_memory {
        backends.open_memory(track, kind)
    } else {
        backends.open(track, kind)
    }
}

fn open_first(
    backends: &dyn VideoBackends,
    track: &TrackInfo,
    options: StreamOptions,
) -> Result<(Box<dyn VideoDecodeBackend>, Refusals), DecodeError> {
    let mut refusals = Refusals::default();
    let kinds = options.preference.kinds();
    for (index, kind) in kinds.iter().enumerate() {
        match open_kind(backends, track, *kind, options.in_memory) {
            Ok(backend) => return Ok((backend, refusals)),
            Err(error) if index + 1 < kinds.len() => {
                refusals.add(*kind, None, &error);
            }
            Err(error) => return Err(refusals.with_last(*kind, error)),
        }
    }
    Err(DecodeError::Unsupported(
        "no kind of decoder was asked for".into(),
    ))
}

/// How deep `track`'s pictures arrive out of presentation order from `backend`.
fn reorder_depth(backend: &dyn VideoDecodeBackend, track: &TrackInfo) -> Option<usize> {
    if backend.presentation_order() {
        return Some(0);
    }
    track.video.as_ref().and_then(|video| video.reorder_depth)
}

pub(crate) fn scan_clock(
    reader: &mut dyn ContainerReader,
    track: &TrackInfo,
) -> Result<PictureClock, DemuxError> {
    let timestamps = first_timestamps(reader, track)?;
    reader.seek(track.id, i64::MIN)?;
    Ok(PictureClock::of(
        &timestamps,
        1,
        i64::from(track.timescale.max(1)),
    ))
}

pub(crate) fn packet_or_end(
    reader: &mut dyn ContainerReader,
    track: TrackId,
) -> Result<Option<Packet>, DemuxError> {
    match reader.next_packet(track) {
        Err(DemuxError::Truncated { .. }) => Ok(None),
        other => other,
    }
}

/// The presentation times of `track`'s first packets (up to [`alpha2_time::ROUNDING_SCAN_FRAMES`]
/// or [`alpha2_time::ROUNDING_SCAN_BYTES`]), read from `reader`, which the caller seeks back.
pub(crate) fn first_timestamps(
    reader: &mut dyn ContainerReader,
    track: &TrackInfo,
) -> Result<Vec<i64>, DemuxError> {
    let mut timestamps = Vec::with_capacity(alpha2_time::ROUNDING_SCAN_FRAMES);
    let mut bytes = 0_u64;
    while timestamps.len() < alpha2_time::ROUNDING_SCAN_FRAMES
        && bytes < alpha2_time::ROUNDING_SCAN_BYTES
    {
        let Some(packet) = packet_or_end(reader, track.id)? else {
            break;
        };
        bytes = bytes.saturating_add(packet.data.len() as u64);
        if !packet.hidden {
            timestamps.push(packet.pts);
        }
    }
    Ok(timestamps)
}

/// `units` in a track of `timescale` units per second, as ticks rounded to nearest (half away
/// from zero, as `FFmpeg`'s `av_rescale_q` rounds).
#[must_use]
pub fn to_media_time(units: i64, timescale: u32) -> MediaTime {
    MediaTime::from_ticks(rescale(
        units,
        TICKS_PER_SECOND,
        i64::from(timescale.max(1)),
        false,
    ))
}

fn rescale(value: i64, numerator: i64, denominator: i64, floor: bool) -> i64 {
    let product = i128::from(value) * i128::from(numerator);
    let denominator = i128::from(denominator);
    let scaled = if floor {
        product.div_euclid(denominator)
    } else {
        let half = denominator / 2;
        if product >= 0 {
            (product + half) / denominator
        } else {
            (product - half) / denominator
        }
    };
    i64::try_from(scaled).unwrap_or(if scaled < 0 { i64::MIN } else { i64::MAX })
}

pub(crate) fn codec_size(video: &VideoTrack, window: Option<Rect>) -> (u32, u32) {
    window.map_or((video.width, video.height), |rect| {
        (rect.width, rect.height)
    })
}

pub(crate) fn codec_name(codec: VideoCodec) -> String {
    match codec {
        VideoCodec::H264 => "h264".into(),
        VideoCodec::Hevc => "hevc".into(),
        VideoCodec::Vp8 => "vp8".into(),
        VideoCodec::Vp9 => "vp9".into(),
        VideoCodec::Av1 => "av1".into(),
        VideoCodec::Mpeg4Part2 => "mpeg4".into(),
        VideoCodec::ProRes(_) => "prores".into(),
        VideoCodec::Other(fourcc) => fourcc.to_string(),
    }
}

/// The CPU-frame decoder contract, for consumers and conformance tests that take
/// [`alpha2_media::Decoder`]. A surface frame is refused as unsupported here.
impl Decoder for VideoStream {
    fn streams(&self) -> &[StreamInfo] {
        &self.info
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        let after = self.last_returned;
        self.seek_to_resume_after(after)?;
        match self.reset(None) {
            Ok(()) => {}
            Err(Interrupt::Decode(error)) => return Err(error),
            Err(Interrupt::Backend(error)) => self.replace_session(error)?,
        }
        self.resume_after = after;
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        let frame = VideoStream::seek(self, request.time, cancel)?;
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Video(cpu_frame(&frame)?),
        })
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        Ok(match self.next(cancel)? {
            Some(frame) => DecodeEvent::Video(cpu_frame(&frame)?),
            None => DecodeEvent::EndOfStream,
        })
    }

    fn cut_end(&self) -> Option<MediaTime> {
        self.recovery.cut_end()
    }
}

fn cpu_frame(frame: &StreamFrame) -> Result<DecodedVideoFrame, DecodeError> {
    frame.to_cpu().ok_or_else(|| {
        DecodeError::Unsupported(
            "the decoder produced a surface where CPU planes were asked".into(),
        )
    })
}

#[cfg(test)]
#[path = "video_stream_tests.rs"]
mod tests;
