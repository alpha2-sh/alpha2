//! Validates and copies compressed source video packets into an export without re-encoding.

use alpha2_assets::FrameRateEvidence;
use alpha2_container::parameter_sets::{
    HevcLayers, ParameterSetCodec, Vui, hevc_layers, lists_several_sequences, sequence_facts_in_use,
};
use alpha2_host_media::remote::SourceLocation;

use alpha2_ffmpeg_bridge::{DemuxInput, stream_crop};
use alpha2_media::{
    CancelToken, ChromaLocation, ColorMetadata, ContainerCrop, DecodeError, EncodeError,
    StreamKind, YuvEncoding,
};
use alpha2_time::{FrameRate, MediaTime};
use rsmpeg::avutil::{AVRational, av_rescale_q};
use rsmpeg::ffi;

use crate::NativeVideoCodec;
use crate::capabilities::FfmpegCodec;
use crate::convert::tick_base;
use crate::decode::fatal_demux_failure;
use crate::mux::{AudioStream, Muxer, VideoStream};
use crate::sound_scan::{SoundScan, is_outside_edits};

/// The stream an export copies from and what it must match.
#[derive(Clone, Debug)]
pub struct PacketCopyRequest<'a> {
    /// The source.
    pub source: &'a SourceLocation,
    /// Each output frame's source time, in order: what rendering would show.
    pub frame_times: &'a [MediaTime],
    /// The output size, which the stream must already have.
    pub width: u32,
    /// The output height, which the stream must already have.
    pub height: u32,
    /// The codec the export asked for, which the stream must already be.
    pub codec: NativeVideoCodec,
    /// The file format the export writes, which must offer the copied streams' codecs.
    pub container: alpha2_media::Container,
    /// The color the output is tagged with; a copy keeps the source's tags, so they must match.
    pub color: ColorMetadata,
    /// Where this run's first frame lands in the output: zero for a single copy, a
    /// segment's start in a join.
    pub output_start: MediaTime,
    /// The source's own untouched audio, copied where that can be exact (the whole file). Otherwise
    /// the plan says why ([`PacketCopyPlan::audio_copy_refusal`]) and the caller encodes the mix;
    /// the video copy stands either way.
    pub audio: Option<PacketCopyAudio>,
}

/// What a copied audio stream must match.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PacketCopyAudio {
    /// The project's sample rate.
    pub sample_rate: u32,
    /// The export's channel count.
    pub channels: u32,
}

/// A copy that can be made, and what it copies.
#[derive(Clone, Debug)]
pub struct PacketCopyPlan {
    source: SourceLocation,
    video_stream: usize,
    audio: Option<CopiedAudio>,
    /// Why audio the request offered to copy is not copied.
    audio_refusal: Option<String>,
    /// The copied run, as positions in the video stream's decode order.
    first_packet: u64,
    last_packet: u64,
    /// The first packet's timestamps in the video time base, by which a
    /// seeking writer recognizes it.
    first_timestamps: (i64, i64),
    /// The first output frame's presentation time in the video time base; it lands at `offset`.
    origin: i64,
    /// `output_start`, in the video stream's time base.
    offset: i64,
    video_time_base: AVRational,
    /// What an MP4 sample description records; joined runs must agree on all of it.
    contract: StreamContract,
    /// The run's first and last decode times in the output, in ticks.
    decode_span: (i64, i64),
    frame_rate: Option<FrameRate>,
}

#[derive(Clone, Copy, Debug)]
struct CopiedAudio {
    index: usize,
    lead: MediaTime,
}

/// The part of a video stream a single MP4 sample description fixes.
#[derive(Clone, Debug, Eq, PartialEq)]
struct StreamContract {
    codec_id: ffi::AVCodecID,
    width: i32,
    height: i32,
    format: i32,
    extradata: Vec<u8>,
    time_base: (i32, i32),
}

/// One or more copy runs written back to back into one output.
#[derive(Clone, Debug)]
pub struct PacketCopy {
    segments: Vec<PacketCopyPlan>,
}

impl PacketCopy {
    /// Joins runs, in output order, into one copy.
    ///
    /// Every run starts at an IDR, so a decoder restarts at each join. The join also requires one
    /// sample description for all runs (codec, size, pixel format, parameter sets, time base) and
    /// decode times that keep increasing, which fails when runs reorder pictures differently.
    ///
    /// # Errors
    /// Names the join that breaks either, or a run copying audio in a join (copied audio only
    /// travels with one whole file).
    pub fn join(segments: Vec<PacketCopyPlan>) -> Result<Self, String> {
        let first = segments
            .first()
            .ok_or_else(|| "a copy needs at least one run".to_owned())?;
        if segments.len() > 1 && segments.iter().any(PacketCopyPlan::copies_audio) {
            return Err("copied audio travels only with one whole file".to_owned());
        }
        for (index, pair) in segments.windows(2).enumerate() {
            if pair[1].contract != first.contract {
                return Err(format!(
                    "the source of run {} is not encoded like the first run's (codec, size, pixel format, parameter sets, or time base differ), and one MP4 sample description must fit both",
                    index + 2
                ));
            }
            if pair[1].decode_span.0 <= pair[0].decode_span.1 {
                return Err(format!(
                    "at the join into run {}, decode times go back: the runs reorder pictures differently",
                    index + 2
                ));
            }
        }
        Ok(Self { segments })
    }

    fn frame_rate(&self) -> Option<FrameRate> {
        let rate = self.segments.first()?.frame_rate;
        let same = self.segments.iter().all(|run| run.frame_rate == rate);
        rate.filter(|_| same)
    }

    /// Video packets the copy writes: one per output frame.
    #[must_use]
    pub fn video_packets(&self) -> u64 {
        self.segments
            .iter()
            .map(PacketCopyPlan::video_packets)
            .sum()
    }

    /// Runs joined.
    #[must_use]
    pub fn segments(&self) -> usize {
        self.segments.len()
    }

    /// Whether the source's audio is copied too.
    #[must_use]
    pub fn copies_audio(&self) -> bool {
        matches!(&self.segments[..], [only] if only.copies_audio())
    }

    /// Why the source's audio, offered for copying, is not copied.
    #[must_use]
    pub fn audio_copy_refusal(&self) -> Option<&str> {
        self.segments
            .first()
            .and_then(PacketCopyPlan::audio_copy_refusal)
    }
}

impl PacketCopyPlan {
    /// Video packets the copy writes: one per output frame.
    #[must_use]
    pub const fn video_packets(&self) -> u64 {
        self.last_packet - self.first_packet + 1
    }

    /// Whether the source's audio is copied too.
    #[must_use]
    pub const fn copies_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Why the source's audio, offered for copying, is not copied.
    #[must_use]
    pub fn audio_copy_refusal(&self) -> Option<&str> {
        self.audio_refusal.as_deref()
    }
}

/// The export's mixed audio, block by block, for a copy that encodes it.
pub trait AudioBlockFeed {
    /// The next block, continuing from the previous one at output sample
    /// zero; `None` once complete.
    ///
    /// # Errors
    /// Says why the mix could not be produced.
    fn next_block(&mut self) -> Result<Option<alpha2_media::AudioBlock>, String>;
}

/// The audio a packet copy writes beside its video.
pub enum CopyAudio<'a> {
    /// No audio.
    None,
    /// The plan's copied audio packets; see [`PacketCopyPlan::copies_audio`].
    Source,
    /// The export's mix, encoded.
    Encode {
        /// The encoder's settings.
        config: crate::AudioStreamConfig,
        /// Where the mix comes from.
        feed: &'a mut dyn AudioBlockFeed,
    },
}

/// What a copy wrote.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PacketCopyReport {
    /// Video packets written.
    pub video_packets: u64,
    /// Audio packets copied.
    pub audio_packets: u64,
    /// Audio sample frames encoded from the mix.
    pub encoded_audio_frames: u64,
    /// Payload bytes written, both streams.
    pub bytes: u64,
    /// How the finished file was published.
    pub publish: Option<crate::PublishReport>,
}

/// Why there is no plan.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PlanError {
    /// The range cannot be copied, and why; a render can still make it.
    Ineligible(String),
    /// The source's bytes could not be read, or the plan was cancelled: [`DecodeError::Source`] or
    /// [`DecodeError::Cancelled`]. A render would read the same source.
    Read(DecodeError),
}

impl PlanError {
    fn of(error: DecodeError, what: &str) -> Self {
        match error {
            DecodeError::Source(_) | DecodeError::Cancelled => Self::Read(error),
            error => Self::Ineligible(format!("{what}: {error}")),
        }
    }
}

impl From<String> for PlanError {
    fn from(reason: String) -> Self {
        Self::Ineligible(reason)
    }
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ineligible(reason) => formatter.write_str(reason),
            Self::Read(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ineligible(_) => None,
            Self::Read(error) => Some(error),
        }
    }
}

/// How a copy failed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CopyError {
    /// The copy was cancelled.
    Cancelled,
    /// A source could not be opened or read.
    Read(DecodeError),
    /// The output, or the mix encoded into it, failed.
    Write(EncodeError),
}

impl From<DecodeError> for CopyError {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::Cancelled => Self::Cancelled,
            error => Self::Read(error),
        }
    }
}

impl From<EncodeError> for CopyError {
    fn from(error: EncodeError) -> Self {
        match error {
            EncodeError::Cancelled => Self::Cancelled,
            error => Self::Write(error),
        }
    }
}

impl std::fmt::Display for CopyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => EncodeError::Cancelled.fmt(formatter),
            Self::Read(error) => error.fmt(formatter),
            Self::Write(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for CopyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Cancelled => None,
            Self::Read(error) => Some(error),
            Self::Write(error) => Some(error),
        }
    }
}

#[derive(Clone)]
struct ScannedPacket {
    pts: i64,
    dts: i64,
    idr: bool,
    /// The stream's sample description changes here (`AV_PKT_DATA_NEW_EXTRADATA`).
    new_description: bool,
    hidden_by_an_edit_list: bool,
}

/// Decides whether `request` can be served by copying packets.
///
/// Hosts planning several runs use one [`PacketCopyPlanner`], which reads each source once.
///
/// # Errors
/// [`PlanError::Ineligible`] names the container, codec, size, color or frame timing a copy would
/// not reproduce, or a run that does not start at an IDR picture; [`PlanError::Read`] is a source
/// that could not be read.
pub fn plan_packet_copy(request: &PacketCopyRequest<'_>) -> Result<PacketCopyPlan, PlanError> {
    PacketCopyPlanner::new(CancelToken::default()).plan(request)
}

/// Plans the runs of one export, reading each source once, no further than its runs need, and
/// stopping on cancel.
pub struct PacketCopyPlanner {
    cancel: CancelToken,
    sources: std::collections::HashMap<SourceLocation, SourceFacts>,
}

/// What a plan learns of one source file, each part read on first use.
#[derive(Default)]
struct SourceFacts {
    probe: Option<Result<crate::ProbeResult, PlanError>>,
    video: Option<Result<VideoParameters, PlanError>>,
    scan: Option<Result<Scanner, PlanError>>,
}

/// The selected video stream's codec parameters a copy depends on.
#[derive(Clone)]
struct VideoParameters {
    codec_id: ffi::AVCodecID,
    format: i32,
    field_order: ffi::AVFieldOrder,
    sample_aspect_ratio: AVRational,
    extradata: Vec<u8>,
    time_base: AVRational,
    width: i32,
    height: i32,
    crop: ContainerCrop,
    tags: (
        ffi::AVColorPrimaries,
        ffi::AVColorTransferCharacteristic,
        ffi::AVColorSpace,
        ffi::AVColorRange,
    ),
    vui: Option<Vui>,
}

impl PacketCopyPlanner {
    /// A planner that gives up as soon as `cancel` is set.
    #[must_use]
    pub fn new(cancel: CancelToken) -> Self {
        Self {
            cancel,
            sources: std::collections::HashMap::new(),
        }
    }

    /// [`plan_packet_copy`], from what this planner has read of the source.
    ///
    /// # Errors
    /// As [`plan_packet_copy`], and a cancel.
    pub fn plan(&mut self, request: &PacketCopyRequest<'_>) -> Result<PacketCopyPlan, PlanError> {
        if request.frame_times.is_empty() {
            return Err("the range has no frames".to_owned().into());
        }
        let probed = self.probe(request.source)?;
        let video_index = copyable_video(&probed, request)?;
        let parameters = self.video(request.source, video_index)?;
        check_picture(
            &probed,
            video_index,
            parameters.crop,
            (request.width, request.height),
            request.color,
        )?;
        let audio_stream = request
            .audio
            .map(|audio| copyable_audio(&probed, audio, request.container));
        let (length_size, contract) = stream_framing(request, &parameters)?;
        let time_base = parameters.time_base;
        let expected = request
            .frame_times
            .iter()
            .map(|time| av_rescale_q(time.ticks(), tick_base(), time_base))
            .collect::<Vec<_>>();
        // Exact frame identity: each expected pts must convert back to the frame time itself, or
        // the grid does not land on the stream's time base.
        if expected
            .iter()
            .zip(request.frame_times)
            .any(|(pts, time)| av_rescale_q(*pts, time_base, tick_base()) != time.ticks())
        {
            return Err(PlanError::Ineligible(
                "the export's frame times do not land on the source's time base".to_owned(),
            ));
        }
        let cancel = self.cancel.clone();
        let last_shown = expected.iter().copied().max().unwrap_or(i64::MAX);
        let scan = self.facts(request.source).scan.get_or_insert_with(|| {
            Scanner::open(
                request.source,
                video_index,
                probed.selected_audio,
                request.codec,
                length_size,
                cancel,
            )
        });
        let read = match scan {
            Ok(scanner) => scanner.read_through(last_shown),
            Err(error) => Err(error.clone()),
        };
        if let Err(error) = read {
            *scan = Err(error.clone());
            return Err(error);
        }
        let Ok(scanner) = scan else {
            unreachable!("a failed scan returned above");
        };
        plan_run(
            request,
            scanner,
            &expected,
            video_index,
            audio_stream,
            contract,
        )
        .map_err(PlanError::Ineligible)
    }

    /// Forgets what was read of `source` and closes it, once no later run is taken from it.
    pub fn release(&mut self, source: &SourceLocation) {
        self.sources.remove(source);
    }

    fn facts(&mut self, source: &SourceLocation) -> &mut SourceFacts {
        self.sources.entry(source.clone()).or_default()
    }

    fn probe(&mut self, source: &SourceLocation) -> Result<crate::ProbeResult, PlanError> {
        self.facts(source)
            .probe
            .get_or_insert_with(|| {
                crate::probe(source).map_err(|error| PlanError::of(error, "probe failed"))
            })
            .clone()
    }

    fn video(
        &mut self,
        source: &SourceLocation,
        index: usize,
    ) -> Result<VideoParameters, PlanError> {
        self.facts(source)
            .video
            .get_or_insert_with(|| video_parameters(source, index))
            .clone()
    }
}

const NOT_EXACTLY_ITS_FRAMES: &str = "the packets under the range are not exactly its frames: the source is off the export's frame grid, or a picture in it depends on one outside it";

fn plan_run(
    request: &PacketCopyRequest<'_>,
    scanned: &Scanner,
    expected: &[i64],
    video_index: usize,
    audio_stream: Option<Result<usize, String>>,
    contract: StreamContract,
) -> Result<PacketCopyPlan, String> {
    let time_base = AVRational {
        num: contract.time_base.0,
        den: contract.time_base.1,
    };
    let packets = &scanned.video;
    let first = packets
        .iter()
        .position(|packet| packet.pts == expected[0])
        .ok_or_else(|| "no source frame is at the range's first frame time".to_owned())?;
    let last = first + expected.len() - 1;
    let run = packets.get(first..=last).ok_or_else(|| {
        if scanned.is_whole() {
            "the source ends before the range does"
        } else {
            NOT_EXACTLY_ITS_FRAMES
        }
        .to_owned()
    })?;
    if !run[0].idr {
        return Err(
            "the range does not start at an IDR picture, so its first frames may refer to earlier ones"
                .to_owned(),
        );
    }
    // Parameter sets come from the first sample description; a run under another would
    // decode with the wrong ones.
    if packets[1..=last]
        .iter()
        .any(|packet| packet.new_description)
    {
        return Err(
            "the source changes its sample description (its parameter sets) before or inside the range, and a copy carries only the first"
                .to_owned(),
        );
    }
    if run.iter().any(|packet| packet.hidden_by_an_edit_list) {
        return Err(
            "an edit list hides a picture of the range, and a copy would show it".to_owned(),
        );
    }
    let mut presented = run.iter().map(|packet| packet.pts).collect::<Vec<_>>();
    presented.sort_unstable();
    if presented != expected {
        return Err(NOT_EXACTLY_ITS_FRAMES.to_owned());
    }
    // Except over the whole file, boundary audio packets straddle the range, and
    // cutting them is not a copy.
    let (audio, audio_refusal) = match audio_stream {
        Some(Ok(_)) if first != 0 || last + 1 != packets.len() || !scanned.is_whole() => (
            None,
            Some("audio is copied only with the whole of its video".to_owned()),
        ),
        Some(Ok(index)) => match copied_sound_lead(scanned, expected[0], time_base, request) {
            Ok(lead) => (Some(CopiedAudio { index, lead }), None),
            Err(reason) => (None, Some(reason)),
        },
        Some(Err(reason)) => (None, Some(reason)),
        None => (None, None),
    };
    let offset = av_rescale_q(request.output_start.ticks(), tick_base(), time_base);
    let output_decode = |dts: i64| av_rescale_q(dts - expected[0] + offset, time_base, tick_base());
    let decode_span = (
        output_decode(run.iter().map(|packet| packet.dts).min().unwrap_or(0)),
        output_decode(run.iter().map(|packet| packet.dts).max().unwrap_or(0)),
    );
    Ok(PacketCopyPlan {
        source: request.source.to_owned(),
        video_stream: video_index,
        audio,
        audio_refusal,
        first_packet: u64::try_from(first).unwrap_or(u64::MAX),
        last_packet: u64::try_from(last).unwrap_or(u64::MAX),
        first_timestamps: (run[0].pts, run[0].dts),
        origin: expected[0],
        offset,
        video_time_base: time_base,
        contract,
        decode_span,
        frame_rate: even_rate(&presented, time_base),
    })
}

fn even_rate(presented: &[i64], time_base: AVRational) -> Option<FrameRate> {
    let intervals = || presented.windows(2).map(|pair| pair[1] - pair[0]);
    if intervals().max()? - intervals().min()? > 1 {
        return None;
    }
    let mut evidence = FrameRateEvidence::new();
    for pts in presented {
        #[expect(
            clippy::cast_precision_loss,
            reason = "a packet time is far below 2^52 units"
        )]
        let units = *pts as f64;
        if !evidence.push(units * f64::from(time_base.num) / f64::from(time_base.den)) {
            break;
        }
    }
    evidence.rate()
}

/// The video stream of a source whose container can be copied from and whose codec the output's
/// container takes.
fn copyable_video(
    probed: &crate::ProbeResult,
    request: &PacketCopyRequest<'_>,
) -> Result<usize, String> {
    if !probed
        .format
        .split(',')
        .any(|name| matches!(name, "mov" | "mp4"))
    {
        return Err(format!(
            "the source is {}, and only MP4/MOV sources are copied",
            probed.format
        ));
    }
    if !request.container.offers_video(request.codec.model()) {
        return Err(format!(
            "the source's {} is not offered in {}",
            request.codec.as_str(),
            request.container
        ));
    }
    probed
        .selected_video
        .ok_or_else(|| "the source has no video stream".to_owned())
}

/// Whether the video's pictures, shown as they are, already are the output's: whole, of its size,
/// upright, with square pixels, and with its color tags.
fn check_picture(
    probed: &crate::ProbeResult,
    video_index: usize,
    crop: ContainerCrop,
    (width, height): (u32, u32),
    color: ColorMetadata,
) -> Result<(), String> {
    let video = probed
        .streams
        .iter()
        .find(|stream| stream.index == video_index)
        .ok_or_else(|| "the source's video stream is missing".to_owned())?;
    if crop != ContainerCrop::default() {
        return Err(format!(
            "the source's container crops the picture by {} rows at the top, {} at the bottom, {} columns at the left and {} at the right",
            crop.top, crop.bottom, crop.left, crop.right
        ));
    }
    if video.dimensions != Some((width, height)) {
        return Err(format!(
            "the source is {:?}, not the {width}x{height} output",
            video.dimensions
        ));
    }
    if video.orientation.mirror {
        return Err(
            "the source mirrors the picture in its display matrix, which a render applies"
                .to_owned(),
        );
    }
    if video.orientation.rotation != alpha2_media::Rotation::Deg0 {
        return Err("the source is rotated".to_owned());
    }
    let aspect = video.sample_aspect_ratio;
    if aspect != alpha2_media::SampleAspectRatio::default() {
        return Err(format!(
            "the source shows {}:{} pixels, which a render makes square",
            aspect.num, aspect.den
        ));
    }
    if video.color != Some(color) {
        return Err(format!(
            "the source is tagged {:?}, and the output must be tagged {color:?}",
            video.color
        ));
    }
    Ok(())
}

/// Whether the codec's pixel aspect ratio, which a copy carries (bitstream and `pasp`), shows
/// the pictures as a render does. A render uses the container's ratio, so a codec ratio the
/// container overrides to square would show differently. Only copies ask this; a YUV transcode
/// encodes its own parameters.
fn check_carried_display(aspect: AVRational) -> Result<(), String> {
    if aspect.num > 0 && aspect.den > 0 && aspect.num != aspect.den {
        return Err(format!(
            "the source's codec declares {}:{} pixels, which a copy keeps and its container overrides to square",
            aspect.num, aspect.den
        ));
    }
    Ok(())
}

/// Whether the pictures are progressive 8-bit 4:2:0 in one of `formats`.
fn check_sampling(
    format: i32,
    field_order: ffi::AVFieldOrder,
    formats: &[ffi::AVPixelFormat],
) -> Result<(), String> {
    if !formats.contains(&format) {
        return Err("the source is not 8-bit 4:2:0".to_owned());
    }
    if !matches!(
        field_order,
        ffi::AV_FIELD_PROGRESSIVE | ffi::AV_FIELD_UNKNOWN
    ) {
        return Err("the source is interlaced".to_owned());
    }
    Ok(())
}

/// Whether `source`'s decoded pictures can become a `width`x`height` output's frames with no
/// conversion: the file side of a YUV transcode, encoded as `encoding`.
///
/// Unlike a copy any container, codec and frame grid qualify, since frames are picked exactly as
/// for a render; only size, orientation, pixel shape, color, sampling and chroma siting decide.
///
/// # Errors
/// Names what the render would have changed.
pub fn check_yuv_transcode(
    source: &SourceLocation,
    width: u32,
    height: u32,
    encoding: YuvEncoding,
) -> Result<(), String> {
    let input =
        crate::decode::open_input(source).map_err(|error| format!("probe failed: {error}"))?;
    let probed = crate::decode::probe_context(&input, source)
        .map_err(|error| format!("probe failed: {error}"))?;
    let video_index = probed
        .selected_video
        .ok_or_else(|| "the source has no video stream".to_owned())?;
    let parameters = input.streams()[video_index].codecpar();
    check_picture(
        &probed,
        video_index,
        stream_crop(&parameters),
        (width, height),
        encoding.color,
    )?;
    let extradata = alpha2_ffmpeg_bridge::codec_parameters_extradata(&parameters);
    if let Some(declared) =
        stream_vui(source, video_index, parameters.codec_id, &extradata).and_then(|vui| vui.color)
        && declared != encoding.color
    {
        return Err(format!(
            "the source's stream declares {declared:?}, and the output must be tagged {:?}",
            encoding.color
        ));
    }
    check_sampling(
        parameters.format,
        parameters.field_order,
        &[ffi::AV_PIX_FMT_YUV420P, ffi::AV_PIX_FMT_NV12],
    )?;
    let siting =
        crate::convert::decoded_chroma_location(parameters.codec_id, parameters.chroma_location);
    if !same_chroma_siting(siting, encoding.chroma) {
        return Err(format!(
            "the source's chroma sits {siting:?}, and the output's must sit {:?}",
            encoding.chroma
        ));
    }
    Ok(())
}

/// The VUI of the SPS that an H.264 or HEVC stream's first picture uses. `FFmpeg`'s decoders give
/// the pictures its color over the container's.
pub(crate) fn stream_vui(
    source: &SourceLocation,
    index: usize,
    codec_id: ffi::AVCodecID,
    extradata: &[u8],
) -> Option<Vui> {
    let codec = match codec_id {
        ffi::AV_CODEC_ID_H264 => ParameterSetCodec::H264,
        ffi::AV_CODEC_ID_HEVC => ParameterSetCodec::Hevc,
        _ => return None,
    };
    let packet = if lists_several_sequences(codec, extradata) {
        first_packet(source, index).unwrap_or_default()
    } else {
        Vec::new()
    };
    Some(sequence_facts_in_use(codec, extradata, &packet)?.vui)
}

fn first_packet(source: &SourceLocation, index: usize) -> Option<Vec<u8>> {
    let mut input = crate::decode::open_input(source).ok()?;
    loop {
        let packet = input.read_packet().ok()??;
        if usize::try_from(packet.stream_index) == Ok(index) {
            return Some(alpha2_ffmpeg_bridge::packet_bytes(&packet).to_vec());
        }
    }
}

/// Whether chroma sited at `source` matches `output`, reading unspecified as centred like import.
#[must_use]
pub fn same_chroma_siting(source: ChromaLocation, output: ChromaLocation) -> bool {
    let centred = |location| {
        if location == ChromaLocation::Unspecified {
            ChromaLocation::Center
        } else {
            location
        }
    };
    centred(source) == centred(output)
}

fn video_parameters(source: &SourceLocation, index: usize) -> Result<VideoParameters, PlanError> {
    let input = open(source)?;
    let stream = input
        .streams()
        .get(index)
        .ok_or_else(|| "the source's video stream is missing".to_owned())?;
    let parameters = stream.codecpar();
    let extradata = alpha2_ffmpeg_bridge::codec_parameters_extradata(&parameters);
    Ok(VideoParameters {
        vui: stream_vui(source, index, parameters.codec_id, &extradata),
        codec_id: parameters.codec_id,
        format: parameters.format,
        field_order: parameters.field_order,
        sample_aspect_ratio: parameters.sample_aspect_ratio,
        extradata,
        time_base: stream.time_base,
        width: parameters.width,
        height: parameters.height,
        crop: stream_crop(&parameters),
        tags: (
            parameters.color_primaries,
            parameters.color_trc,
            parameters.color_space,
            parameters.color_range,
        ),
    })
}

/// The video stream's NAL framing and sample description, after the codec-parameter checks.
fn stream_framing(
    request: &PacketCopyRequest<'_>,
    parameters: &VideoParameters,
) -> Result<(usize, StreamContract), String> {
    if parameters.codec_id != request.codec.codec_id() {
        return Err(format!(
            "the source's video is not {}",
            request.codec.as_str()
        ));
    }
    check_sampling(
        parameters.format,
        parameters.field_order,
        &[ffi::AV_PIX_FMT_YUV420P],
    )?;
    check_carried_display(parameters.sample_aspect_ratio)?;
    // A copy keeps the stream's own tags, so they must equal the output's exactly, not
    // just read as the same color.
    if parameters.tags != crate::convert::color_tags(request.color) {
        return Err(format!(
            "the source is tagged primaries {}, transfer {}, matrix {}, range {} (FFmpeg's numbers), and the output must be tagged {:?}",
            parameters.tags.0,
            parameters.tags.1,
            parameters.tags.2,
            parameters.tags.3,
            request.color
        ));
    }
    if let Some(signal) = parameters.vui.and_then(|vui| vui.signal) {
        let tags = crate::convert::color_tags(request.color);
        let output = [tags.0, tags.1, tags.2].map(|tag| u8::try_from(tag).unwrap_or(u8::MAX));
        if signal.full_range != (tags.3 == ffi::AVCOL_RANGE_JPEG)
            || signal
                .description
                .is_some_and(|description| description != output)
        {
            return Err(format!(
                "the source's stream declares {:?} (H.273 primaries, transfer, matrix) and full \
                 range {}, and the output must be tagged {:?}",
                signal.description, signal.full_range, request.color
            ));
        }
    }
    check_only_the_layer_a_render_draws(request.codec, &parameters.extradata)?;
    let length_size = nal_length_size(request.codec, &parameters.extradata)?;
    Ok((
        length_size,
        StreamContract {
            codec_id: parameters.codec_id,
            width: parameters.width,
            height: parameters.height,
            format: parameters.format,
            extradata: parameters.extradata.clone(),
            time_base: (parameters.time_base.num, parameters.time_base.den),
        },
    ))
}

fn check_only_the_layer_a_render_draws(
    codec: NativeVideoCodec,
    extradata: &[u8],
) -> Result<(), String> {
    if codec != NativeVideoCodec::Hevc {
        return Ok(());
    }
    match hevc_layers(extradata) {
        Some(HevcLayers::AuxiliaryAlpha) => {
            Err("the source has an alpha layer, which a render drops".to_owned())
        }
        Some(HevcLayers::Extra) => {
            Err("the source has more than one layer, and a render draws the first".to_owned())
        }
        Some(HevcLayers::Single) | None => Ok(()),
    }
}

/// The source's audio stream, when it is what the export would mix.
fn copyable_audio(
    probed: &crate::ProbeResult,
    audio: PacketCopyAudio,
    container: alpha2_media::Container,
) -> Result<usize, String> {
    let index = probed
        .selected_audio
        .ok_or_else(|| "the source has no audio stream to copy".to_owned())?;
    let stream = probed
        .streams
        .iter()
        .find(|stream| stream.index == index && stream.kind == StreamKind::Audio)
        .ok_or_else(|| "the source's audio stream is missing".to_owned())?;
    if stream.codec != "aac" {
        return Err(format!("the source's audio is {}, not AAC", stream.codec));
    }
    if !container.offers_audio(alpha2_media::AudioCodec::Aac) {
        return Err(format!("the source's aac is not offered in {container}"));
    }
    if stream.sample_rate != Some(audio.sample_rate) || stream.channels != Some(audio.channels) {
        return Err(format!(
            "the source's audio is {:?} Hz x {:?}, not the export's {} Hz x {}",
            stream.sample_rate, stream.channels, audio.sample_rate, audio.channels
        ));
    }
    Ok(index)
}

fn open(source: &SourceLocation) -> Result<DemuxInput, PlanError> {
    crate::decode::open_input(source)
        .map_err(|error| PlanError::of(error, "cannot open the source"))
}

/// The byte width of each NAL length prefix. Only length-prefixed (MP4) streams are copied; Annex B
/// would need its framing rewritten.
pub(crate) fn nal_length_size(codec: NativeVideoCodec, extradata: &[u8]) -> Result<usize, String> {
    let annex_b = || "the source's parameter sets are not in MP4 form".to_owned();
    match codec {
        NativeVideoCodec::H264 if extradata.len() >= 7 && extradata[0] == 1 => {
            Ok(usize::from(extradata[4] & 0b11) + 1)
        }
        NativeVideoCodec::Hevc if extradata.len() >= 23 && extradata[0] == 1 => {
            Ok(usize::from(extradata[21] & 0b11) + 1)
        }
        NativeVideoCodec::H264 | NativeVideoCodec::Hevc => Err(annex_b()),
        other => Err(format!(
            "{} is not copied; only H.264 and HEVC are",
            other.as_str()
        )),
    }
}

/// Whether a length-prefixed access unit holds an IDR picture.
pub(crate) fn is_idr(codec: NativeVideoCodec, length_size: usize, data: &[u8]) -> bool {
    let mut at = 0_usize;
    while at + length_size < data.len() {
        let length = data[at..at + length_size]
            .iter()
            .fold(0_usize, |value, byte| (value << 8) | usize::from(*byte));
        let Some(&header) = data.get(at + length_size) else {
            return false;
        };
        let idr = match codec {
            NativeVideoCodec::H264 => header & 0x1f == 5,
            // IDR_W_RADL and IDR_N_LP. A CRA may be followed by pictures referring to the previous
            // GOP, so it does not count.
            NativeVideoCodec::Hevc => matches!((header >> 1) & 0x3f, 19 | 20),
            _ => false,
        };
        if idr {
            return true;
        }
        at = at.saturating_add(length_size).saturating_add(length);
    }
    false
}

struct Scanner {
    input: Option<DemuxInput>,
    index: usize,
    audio_stream: Option<usize>,
    codec: NativeVideoCodec,
    length_size: usize,
    cancel: CancelToken,
    video: Vec<ScannedPacket>,
    audio: Option<AudioSpan>,
    sound: SoundScan,
}

#[derive(Clone, Copy)]
struct AudioSpan {
    first: i64,
    last: i64,
    /// Where the last packet ends (latest presentation time plus duration), and that duration.
    end: i64,
    last_duration: i64,
    time_base: AVRational,
}

impl AudioSpan {
    fn extend(span: &mut Option<Self>, packet: &rsmpeg::avcodec::AVPacket, time_base: AVRational) {
        for time in [packet.pts, packet.dts] {
            if time != ffi::AV_NOPTS_VALUE {
                let span = span.get_or_insert(Self {
                    first: time,
                    last: time,
                    end: time,
                    last_duration: 0,
                    time_base,
                });
                span.first = span.first.min(time);
                span.last = span.last.max(time);
            }
        }
        if packet.pts != ffi::AV_NOPTS_VALUE {
            let duration = packet.duration.max(0);
            let end = packet.pts.saturating_add(duration);
            if let Some(span) = span.as_mut()
                && end >= span.end
            {
                span.end = end;
                span.last_duration = duration;
            }
        }
    }
}

impl Scanner {
    fn open(
        source: &SourceLocation,
        index: usize,
        audio_stream: Option<usize>,
        codec: NativeVideoCodec,
        length_size: usize,
        cancel: CancelToken,
    ) -> Result<Self, PlanError> {
        let mut input = open(source)?;
        crate::decode::interrupt_on_cancel(&input, &cancel);
        input.keep_only(
            &[Some(index), audio_stream]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        );
        Ok(Self {
            input: Some(input),
            index,
            audio_stream,
            codec,
            length_size,
            cancel,
            video: Vec::new(),
            audio: None,
            sound: SoundScan::default(),
        })
    }

    const fn is_whole(&self) -> bool {
        self.input.is_none()
    }

    /// `FFmpeg` packets have no PTS before their DTS, so none shown by `last_shown` comes later.
    fn read_through(&mut self, last_shown: i64) -> Result<(), PlanError> {
        while self
            .video
            .last()
            .is_none_or(|packet| packet.dts <= last_shown)
        {
            let Some(input) = self.input.as_mut() else {
                return Ok(());
            };
            if self.cancel.is_cancelled() {
                return Err(PlanError::Read(DecodeError::Cancelled));
            }
            let packet = match input.read_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.input = None;
                    return Ok(());
                }
                Err(error) => {
                    let error = fatal_demux_failure(input, error, &self.cancel);
                    return Err(PlanError::of(error, "cannot read the source"));
                }
            };
            crate::recovery::report_decode_progress();
            let Ok(stream) = usize::try_from(packet.stream_index) else {
                continue;
            };
            if Some(stream) == self.audio_stream {
                let time_base = input.streams()[stream].time_base;
                AudioSpan::extend(&mut self.audio, &packet, time_base);
                self.sound.push(&packet);
            } else if stream == self.index {
                let packet = ScannedPacket::of(&packet, self.codec, self.length_size)?;
                self.video.push(packet);
            }
        }
        Ok(())
    }
}

impl ScannedPacket {
    fn of(
        packet: &rsmpeg::avcodec::AVPacket,
        codec: NativeVideoCodec,
        length_size: usize,
    ) -> Result<Self, PlanError> {
        if packet.pts == ffi::AV_NOPTS_VALUE {
            return Err(PlanError::Ineligible(
                "a source video packet has no presentation time".to_owned(),
            ));
        }
        let flagged = |flag: u32| packet.flags & flag.cast_signed() != 0;
        Ok(Self {
            pts: packet.pts,
            dts: if packet.dts == ffi::AV_NOPTS_VALUE {
                packet.pts
            } else {
                packet.dts
            },
            idr: flagged(ffi::AV_PKT_FLAG_KEY)
                && is_idr(
                    codec,
                    length_size,
                    alpha2_ffmpeg_bridge::packet_bytes(packet),
                ),
            new_description: alpha2_ffmpeg_bridge::packet_has_side_data(
                packet,
                ffi::AV_PKT_DATA_NEW_EXTRADATA,
            ),
            hidden_by_an_edit_list: is_outside_edits(packet),
        })
    }
}

/// How far outside the copied video's span copied audio may reach, in ticks: AAC priming before
/// plus the last frame's duration after.
const COPIED_AUDIO_SLACK: i64 = alpha2_time::TICKS_PER_SECOND;

/// Some players ignore the codec delay by which Matroska hides the start of a sound, and play AAC
/// late by all of it.
const COPIED_LEAD_LIMIT: i64 = alpha2_time::TICKS_PER_SECOND / 10;

/// How far before output time 0 the copied sound starts, when it lands where the render's mix
/// does: every timestamp, shifted to put the first video frame in place, within the output video
/// give or take [`COPIED_AUDIO_SLACK`]. The shift itself is checked, since timestamps are
/// unchecked file data (a fragment's `tfdt` is any 64-bit value).
fn copied_sound_lead(
    scanned: &Scanner,
    origin: i64,
    video_time_base: AVRational,
    request: &PacketCopyRequest<'_>,
) -> Result<MediaTime, String> {
    let Some(span) = scanned.audio else {
        return Err("the source's sound has no packets".to_owned());
    };
    let out_of_range = || {
        "the source's audio timestamps lie outside its video, so copying them would not play the render's mix".to_owned()
    };
    let output_start = request.output_start.ticks();
    let video_ticks = request
        .frame_times
        .last()
        .map_or(0, |last| last.ticks() - request.frame_times[0].ticks());
    let earliest = output_start.saturating_sub(COPIED_AUDIO_SLACK);
    let latest = output_start
        .saturating_add(video_ticks)
        .saturating_add(COPIED_AUDIO_SLACK);
    let shift_by = av_rescale_q(
        origin - av_rescale_q(output_start, tick_base(), video_time_base),
        video_time_base,
        span.time_base,
    );
    for time in [span.first, span.last] {
        let moved = time.checked_sub(shift_by).ok_or_else(out_of_range)?;
        let ticks = av_rescale_q(moved, span.time_base, tick_base());
        if ticks == ffi::AV_NOPTS_VALUE || !(earliest..=latest).contains(&ticks) {
            return Err(out_of_range());
        }
    }
    if let Some(reason) = scanned.sound.refusal() {
        return Err(reason.to_owned());
    }
    let starts = av_rescale_q(span.first - shift_by, span.time_base, tick_base());
    let lead = starts.saturating_neg().max(0);
    if request.container == alpha2_media::Container::Mkv && lead > COPIED_LEAD_LIMIT {
        return Err(format!(
            "the source's sound starts {} ms before its first picture, which {} cannot hide for every player",
            lead * 1_000 / alpha2_time::TICKS_PER_SECOND,
            request.container
        ));
    }
    // The mix covers exactly the range, so copied audio may overrun the last frame's end by at
    // most its own last packet.
    let frames = i64::try_from(request.frame_times.len()).unwrap_or(i64::MAX);
    let frame_ticks = if frames > 1 {
        video_ticks / (frames - 1)
    } else {
        0
    };
    let video_end = output_start
        .saturating_add(video_ticks)
        .saturating_add(frame_ticks);
    let end = av_rescale_q(
        span.end.checked_sub(shift_by).ok_or_else(out_of_range)?,
        span.time_base,
        tick_base(),
    );
    let last_packet = av_rescale_q(span.last_duration, span.time_base, tick_base());
    if end > video_end.saturating_add(last_packet) {
        return Err(format!(
            "the source's audio outlasts its video by {} ms, and a render mixes only the range",
            (end - video_end) * 1_000 / alpha2_time::TICKS_PER_SECOND
        ));
    }
    Ok(MediaTime::from_ticks(lead))
}

/// Writes `copy`'s runs back to back into a new `container` file at `output`, with `audio`. The
/// runs were planned for `container` ([`PacketCopyRequest::container`]).
///
/// The output is transactional and renamed into place only when complete. Encoded audio is
/// written slightly ahead of the video so neither stream piles up in the muxer. `progress`
/// receives the video packets written.
///
/// # Errors
/// [`CopyError::Read`] for a source that cannot be opened or read, [`CopyError::Write`] for an
/// existing output, a partial a running export holds, a write failure, a failed mix or audio the
/// plan does not copy, or a cancel.
pub fn copy_packets(
    copy: &PacketCopy,
    output: impl Into<crate::OutputTarget>,
    container: alpha2_media::Container,
    audio: CopyAudio<'_>,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(u64),
) -> Result<PacketCopyReport, CopyError> {
    let first = &copy.segments[0];
    let input = crate::decode::open_input(&first.source)?;
    let video_stream = {
        let source = &input.streams()[first.video_stream];
        VideoStream {
            parameters: source.codecpar().clone(),
            time_base: source.time_base,
            copied: true,
            frame_rate: copy.frame_rate(),
        }
    };
    let audio_stream = match &audio {
        CopyAudio::None => None,
        CopyAudio::Source => {
            let copied = first
                .audio
                .ok_or_else(|| EncodeError::Adapter("the plan copies no audio".into()))?;
            let source = &input.streams()[copied.index];
            Some(AudioStream::Copy {
                parameters: source.codecpar().clone(),
                time_base: source.time_base,
                codec_delay: if container == alpha2_media::Container::Mkv {
                    copied.lead
                } else {
                    MediaTime::ZERO
                },
            })
        }
        CopyAudio::Encode { config, .. } => Some(AudioStream::Encode(*config)),
    };
    drop(input);
    let copied_audio = matches!(audio, CopyAudio::Source);
    let mut writer = RunWriter {
        muxer: Muxer::open_streams(output, container, video_stream, audio_stream)?,
        mix: match audio {
            CopyAudio::Encode { feed, .. } => Some(MixWriter {
                feed,
                covered: 0,
                done: false,
            }),
            CopyAudio::None | CopyAudio::Source => None,
        },
        stages: crate::EncodeStageTimings::default(),
        report: PacketCopyReport::default(),
    };
    for segment in &copy.segments {
        writer.write_run(segment, copied_audio, cancel, progress)?;
    }
    if writer.report.video_packets != copy.video_packets() {
        return Err(EncodeError::Adapter(format!(
            "the copy wrote {} video packets of the planned {}",
            writer.report.video_packets,
            copy.video_packets()
        ))
        .into());
    }
    let RunWriter {
        mut muxer,
        mut mix,
        mut stages,
        mut report,
    } = writer;
    if let Some(mix) = mix.as_mut() {
        mix.write_until(i64::MAX, &mut muxer, &mut stages, &mut report)?;
    }
    muxer.finish_audio()?;
    muxer.write_ready_audio(true, &mut stages)?;
    muxer.close(cancel)?;
    report.publish = muxer.publish_report();
    Ok(report)
}

/// The output a copy writes its runs into, and the mix it interleaves.
struct RunWriter<'a> {
    muxer: Muxer,
    mix: Option<MixWriter<'a>>,
    stages: crate::EncodeStageTimings,
    report: PacketCopyReport,
}

impl RunWriter<'_> {
    /// Copies one run's packets, plus its source's audio when `copied_audio` (whole file only).
    fn write_run(
        &mut self,
        run: &PacketCopyPlan,
        copied_audio: bool,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), CopyError> {
        let mut input = crate::decode::open_input(&run.source)?;
        crate::decode::interrupt_on_cancel(&input, cancel);
        let audio_stream = copied_audio
            .then_some(run.audio)
            .flatten()
            .map(|audio| audio.index);
        input.keep_only(
            &[Some(run.video_stream), audio_stream]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        );
        let shift_by = run.origin - run.offset;
        // Later runs seek to their first packet (an indexed IDR). Copied audio only travels with a
        // whole file, which starts at packet zero.
        let mut video_position = if run.first_packet > 0 {
            let stream = i32::try_from(run.video_stream)
                .map_err(|_| EncodeError::Adapter("video stream index is out of range".into()))?;
            input
                .seek(
                    stream,
                    run.first_timestamps.1,
                    i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).unwrap_or(0),
                )
                .map_err(|error| fatal_demux_failure(&input, error, cancel))?;
            None
        } else {
            Some(0_u64)
        };
        while let Some(mut packet) = input
            .read_packet()
            .map_err(|error| fatal_demux_failure(&input, error, cancel))?
        {
            if cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            let stream = usize::try_from(packet.stream_index).ok();
            if stream == Some(run.video_stream) {
                let position = match video_position {
                    Some(position) => position,
                    None if (packet.pts, packet.dts) == run.first_timestamps => run.first_packet,
                    None => continue,
                };
                video_position = Some(position + 1);
                if position < run.first_packet {
                    continue;
                }
                if position > run.last_packet {
                    // Copied audio only travels with the whole video.
                    break;
                }
                packet.set_pts(shift(packet.pts, shift_by)?);
                packet.set_dts(shift(packet.dts, shift_by)?);
                packet.set_pos(-1);
                if let Some(mix) = self.mix.as_mut() {
                    let at = av_rescale_q(packet.dts, run.video_time_base, tick_base());
                    mix.write_until(
                        at.saturating_add(MIX_LEAD),
                        &mut self.muxer,
                        &mut self.stages,
                        &mut self.report,
                    )?;
                }
                self.report.bytes = self
                    .report
                    .bytes
                    .saturating_add(u64::try_from(packet.size).unwrap_or(0));
                self.muxer
                    .write_video(&mut packet, run.video_time_base, &mut self.stages)?;
                self.report.video_packets += 1;
                progress(self.report.video_packets);
            } else if let Some(index) = audio_stream.filter(|index| stream == Some(*index)) {
                let source_base = input.streams()[index].time_base;
                // The same zero as the video's; audio keeps its own offset from it, priming
                // included.
                let origin = av_rescale_q(shift_by, run.video_time_base, source_base);
                packet.set_pts(shift(packet.pts, origin)?);
                packet.set_dts(shift(packet.dts, origin)?);
                packet.set_pos(-1);
                self.report.bytes = self
                    .report
                    .bytes
                    .saturating_add(u64::try_from(packet.size).unwrap_or(0));
                self.muxer.write_copied_audio(0, &mut packet)?;
                self.report.audio_packets += 1;
            }
        }
        Ok(())
    }
}

/// How far ahead of the video the encoded mix is written, so the muxer always has audio to
/// interleave without either stream piling up.
const MIX_LEAD: i64 = alpha2_time::TICKS_PER_SECOND / 10;

/// The export's mix, written into the muxer as the video advances.
struct MixWriter<'a> {
    feed: &'a mut dyn AudioBlockFeed,
    /// Output time the mix written so far reaches, in ticks.
    covered: i64,
    done: bool,
}

impl MixWriter<'_> {
    /// Writes blocks until the mix reaches `target`, or ends.
    fn write_until(
        &mut self,
        target: i64,
        muxer: &mut Muxer,
        stages: &mut crate::EncodeStageTimings,
        report: &mut PacketCopyReport,
    ) -> Result<(), EncodeError> {
        while !self.done && self.covered < target {
            let Some(block) = self.feed.next_block().map_err(EncodeError::Adapter)? else {
                self.done = true;
                break;
            };
            let frames = block.channels.first().map_or(0, Vec::len);
            muxer.write_audio(0, &block, stages)?;
            report.encoded_audio_frames = report
                .encoded_audio_frames
                .saturating_add(u64::try_from(frames).unwrap_or(u64::MAX));
            self.covered = i64::try_from(report.encoded_audio_frames)
                .unwrap_or(i64::MAX)
                .saturating_mul(alpha2_time::TICKS_PER_SECOND)
                .div_euclid(i64::from(block.sample_rate.max(1)));
        }
        Ok(())
    }
}

/// `value` moved back by `origin`, keeping a missing timestamp missing and refusing overflow.
fn shift(value: i64, origin: i64) -> Result<i64, EncodeError> {
    if value == ffi::AV_NOPTS_VALUE {
        return Ok(value);
    }
    value
        .checked_sub(origin)
        .filter(|moved| *moved != ffi::AV_NOPTS_VALUE)
        .ok_or_else(|| {
            EncodeError::Adapter(format!(
                "a source packet's timestamp {value} cannot be moved by {origin}"
            ))
        })
}
