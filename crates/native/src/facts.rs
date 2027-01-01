//! What a file is, measured once: its streams, its frame rate, and where it starts and ends.

use alpha2_assets::FrameRateEvidence;
use alpha2_ffmpeg_bridge::DemuxInput;
use alpha2_host_media::ends::{MAX_COUNTED_REMOTE_BYTES, file_end, media_ends};
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::request_watch::beat_request;
use alpha2_media::stills::{StillFormat, StillInfo};
use alpha2_media::{CancelToken, DecodeError, SampleAspectRatio, StreamInfo, StreamKind};
use alpha2_time::{FrameRate, MediaTime};
use rsmpeg::avcodec::AVPacket;
use rsmpeg::avutil::av_rescale_q;
use rsmpeg::ffi;

use crate::convert::{tick_base, timestamp};
use crate::decode::{
    Prefetched, ProbeResult, interrupt_on_cancel, open_input, read_failure, read_picture_clock,
    still_info,
};
use crate::sound_parts::probe_with_joined_sound;

/// `FFmpeg`'s `DURATION_MAX_READ_SIZE`, the first tail read; doubled up to five times while it
/// holds no timed packet.
const TAIL_READ: u64 = 250_000;

/// What a file holds and how long it is.
#[derive(Clone, Debug, PartialEq)]
pub struct FileFacts {
    /// The streams and the ones a reader uses.
    pub probe: ProbeResult,
    /// The selected video stream's rate, measured from its packet times. `None` for a still, for
    /// a file without video, and when the times give none.
    pub frame_rate: Option<FrameRate>,
    /// The file ends before the media it declares, as a download or a recording that stopped does.
    pub cut_short: bool,
    /// Where the file's first picture or sound is on its own timeline. `None` when that is not
    /// after zero, for a still, and when [`Self::end`] is `None`.
    pub start: Option<MediaTime>,
    /// Where the file ends on its own timeline: the end of its last packet. `None` for a still
    /// and when it cannot be measured.
    pub end: Option<MediaTime>,
    /// Where the selected video stream ends on the file's timeline, when that could be measured.
    pub video_end: Option<MediaTime>,
    /// The file's length in bytes.
    pub byte_length: u64,
}

#[derive(Clone, Copy, Default)]
struct Ends {
    start: Option<MediaTime>,
    file: Option<MediaTime>,
    video: Option<MediaTime>,
}

/// Measures the facts of `source` with one open; a `still` has no rate and no end.
///
/// # Errors
/// A file alpha2 does not read, read failures, and [`DecodeError::Cancelled`] once `cancel` is set.
pub fn file_facts(
    source: impl Into<SourceLocation>,
    still: bool,
    cancel: &CancelToken,
) -> Result<FileFacts, DecodeError> {
    let source = source.into();
    let byte_length = source
        .byte_length()
        .map_err(|error| DecodeError::Unsupported(error.to_string()))?;
    if still && let Some(info) = still_info(&source)? {
        return Ok(FileFacts {
            probe: still_probe(&info),
            frame_rate: None,
            cut_short: false,
            start: None,
            end: None,
            video_end: None,
            byte_length,
        });
    }
    let input = open_input(&source)?;
    interrupt_on_cancel(&input, cancel);
    input_facts(input, &source, still, byte_length, cancel)
}

pub(crate) fn input_facts(
    mut input: DemuxInput,
    source: &SourceLocation,
    still: bool,
    byte_length: u64,
    cancel: &CancelToken,
) -> Result<FileFacts, DecodeError> {
    let (probe, _) = probe_with_joined_sound(&input, source)?;
    every_read_succeeded(&input, cancel)?;
    let mut facts = FileFacts {
        probe,
        frame_rate: None,
        cut_short: false,
        start: None,
        end: None,
        video_end: None,
        byte_length,
    };
    if still {
        return Ok(facts);
    }
    if let Some(video) = facts.probe.selected_video {
        facts.frame_rate = measured_rate(&mut input, video, cancel)?;
    }
    let ends = if let Some(ends) = media_ends(source, cancel)? {
        facts.cut_short = ends.cut_short;
        Ends {
            start: ends.start,
            file: ends.file,
            video: facts
                .probe
                .selected_video
                .and_then(|video| container_position(&input, video, ends.tracks.len()))
                .and_then(|position| ends.tracks[position]),
        }
    } else {
        let start = first_start(&input);
        let ends = demuxer_ends(&mut input, &facts.probe, source, byte_length, cancel)?;
        every_read_succeeded(&input, cancel)?;
        Ends {
            start: start
                .filter(|start| start.ticks() > 0 && ends.file.is_some_and(|end| *start < end)),
            ..ends
        }
    };
    facts.start = ends.start;
    facts.end = ends.file;
    facts.video_end = ends.video;
    Ok(facts)
}

fn every_read_succeeded(input: &DemuxInput, cancel: &CancelToken) -> Result<(), DecodeError> {
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }
    match input.failed_read() {
        Some(error) => Err(read_failure(&error)),
        None => Ok(()),
    }
}

fn still_probe(still: &StillInfo) -> ProbeResult {
    let (format, codec) = match still.format {
        StillFormat::Png => ("png_pipe", "png"),
        StillFormat::Jpeg => ("jpeg_pipe", "mjpeg"),
        StillFormat::WebP => ("webp_pipe", "webp"),
    };
    let pixels = u64::from(still.width) * u64::from(still.height);
    ProbeResult {
        format: format.to_owned(),
        duration: None,
        start: None,
        streams: vec![StreamInfo {
            index: 0,
            kind: StreamKind::Video,
            codec: codec.to_owned(),
            duration: None,
            dimensions: Some((still.width, still.height)),
            container_crop: alpha2_media::ContainerCrop::default(),
            frame_rate: None,
            sample_rate: None,
            channels: None,
            orientation: still.orientation,
            sample_aspect_ratio: SampleAspectRatio::default(),
            color: None,
            frame_bytes: Some(pixels * 4 * u64::from(still.bit_depth) / 8),
            alpha: still.alpha,
            language: None,
            title: None,
        }],
        selected_video: Some(0),
        selected_audio: None,
    }
}

fn container_position(input: &DemuxInput, index: usize, tracks: usize) -> Option<usize> {
    let attached = ffi::AV_DISPOSITION_ATTACHED_PIC.cast_signed();
    let listed = input
        .streams()
        .iter()
        .enumerate()
        .filter(|(_, stream)| stream.disposition & attached == 0)
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    (listed.len() == tracks)
        .then(|| listed.iter().position(|listed| *listed == index))
        .flatten()
}

fn visit_presented_packets(
    input: &mut DemuxInput,
    mut prefetched: Prefetched,
    cancel: &CancelToken,
    mut visit: impl FnMut(&AVPacket) -> bool,
) -> Result<(), DecodeError> {
    loop {
        beat_request();
        let packet = prefetched
            .pop_front()
            .unwrap_or_else(|| input.read_packet());
        let Ok(Some(packet)) = packet else {
            return every_read_succeeded(input, cancel);
        };
        let outside_edits = packet.flags & ffi::AV_PKT_FLAG_DISCARD.cast_signed() != 0;
        if !outside_edits && !visit(&packet) {
            return every_read_succeeded(input, cancel);
        }
    }
}

fn measured_rate(
    input: &mut DemuxInput,
    stream: usize,
    cancel: &CancelToken,
) -> Result<Option<FrameRate>, DecodeError> {
    let Some(time_base) = input.streams().get(stream).map(|found| found.time_base) else {
        return Ok(None);
    };
    input.discard_all_but(stream);
    let (prefetched, clock) = read_picture_clock(input, stream, time_base);
    let mut evidence = FrameRateEvidence::new();
    visit_presented_packets(input, prefetched, cancel, |packet| {
        if usize::try_from(packet.stream_index) != Ok(stream) {
            return true;
        }
        let time = [packet.pts, packet.dts]
            .into_iter()
            .find(|time| *time != ffi::AV_NOPTS_VALUE);
        time.is_none_or(|time| {
            let placed = clock
                .grid()
                .and_then(|grid| Some(grid.place(timestamp(time, time_base)?)));
            let (time, base) =
                placed.map_or((time, time_base), |shown| (shown.ticks(), tick_base()));
            #[expect(
                clippy::cast_precision_loss,
                reason = "a packet time is far below 2^52 units"
            )]
            let seconds = time as f64 * f64::from(base.num) / f64::from(base.den);
            evidence.push(seconds)
        })
    })?;
    let every = (0..input.streams().len()).collect::<Vec<_>>();
    input.keep_only(&every);
    Ok(evidence.rate())
}

/// `FFmpeg` estimates the duration of MPEG-TS and MPEG-PS from unparsed packets, so a PES with
/// several AAC frames ends at the first of them, and that of formats without times from the bit rate.
fn demuxer_ends(
    input: &mut DemuxInput,
    probe: &ProbeResult,
    source: &SourceLocation,
    byte_length: u64,
    cancel: &CancelToken,
) -> Result<Ends, DecodeError> {
    match input.duration_estimation_method {
        ffi::AVFMT_DURATION_FROM_PTS => {
            for doubling in 0..6 {
                let from = byte_length.saturating_sub(TAIL_READ << doubling);
                if !seek_to_byte(input, from) {
                    break;
                }
                let ends = packet_ends(input, probe.selected_video, cancel)?;
                if ends.file.is_some() || from == 0 {
                    return Ok(ends);
                }
            }
            Ok(Ends::default())
        }
        ffi::AVFMT_DURATION_FROM_BITRATE => {
            let counted = source.path().is_some() || byte_length <= MAX_COUNTED_REMOTE_BYTES;
            if !counted || !seek_to_byte(input, 0) {
                return Ok(Ends::default());
            }
            packet_ends(input, probe.selected_video, cancel)
        }
        _ => {
            let start = probe.start.unwrap_or(MediaTime::ZERO).ticks();
            let end = |duration: Option<MediaTime>| {
                let end = start.saturating_add(duration?.ticks());
                (end > 0).then(|| MediaTime::from_ticks(end))
            };
            let video = probe
                .selected_video_stream()
                .and_then(|stream| end(stream.duration));
            Ok(Ends {
                file: file_end(video, end(probe.duration)),
                video,
                ..Ends::default()
            })
        }
    }
}

fn first_start(input: &DemuxInput) -> Option<MediaTime> {
    let attached = ffi::AV_DISPOSITION_ATTACHED_PIC.cast_signed();
    input
        .streams()
        .iter()
        .filter(|stream| {
            let kind = stream.codecpar().codec_type();
            (kind.is_audio() || kind.is_video()) && stream.disposition & attached == 0
        })
        .filter(|stream| stream.start_time != ffi::AV_NOPTS_VALUE)
        .map(|stream| av_rescale_q(stream.start_time, stream.time_base, tick_base()))
        .min()
        .map(MediaTime::from_ticks)
}

fn seek_to_byte(input: &mut DemuxInput, byte: u64) -> bool {
    let Ok(byte) = i64::try_from(byte) else {
        return false;
    };
    input
        .seek(-1, byte, ffi::AVSEEK_FLAG_BYTE.cast_signed())
        .is_ok()
}

fn packet_ends(
    input: &mut DemuxInput,
    video: Option<usize>,
    cancel: &CancelToken,
) -> Result<Ends, DecodeError> {
    let time_bases = input
        .streams()
        .iter()
        .map(|stream| {
            let kind = stream.codecpar().codec_type();
            (kind.is_audio() || kind.is_video()).then_some((stream.time_base, kind.is_video()))
        })
        .collect::<Vec<_>>();
    let mut ends = Ends::default();
    let (mut pictures, mut sound) = (None, None);
    visit_presented_packets(input, Prefetched::new(), cancel, |packet| {
        let stream = usize::try_from(packet.stream_index).unwrap_or(usize::MAX);
        if let Some(Some((time_base, is_video))) = time_bases.get(stream)
            && packet.pts != ffi::AV_NOPTS_VALUE
        {
            let end = packet.pts.saturating_add(packet.duration.max(0));
            let end = av_rescale_q(end, *time_base, tick_base());
            let end = (end > 0).then(|| MediaTime::from_ticks(end));
            let latest = if *is_video { &mut pictures } else { &mut sound };
            *latest = end.max(*latest);
            if Some(stream) == video {
                ends.video = ends.video.max(end);
            }
        }
        true
    })?;
    ends.file = file_end(pictures, sound);
    Ok(ends)
}
