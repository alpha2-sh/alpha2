//! Pure-Rust media container demuxer and muxer for hosts without `libavformat`.
//!
//! [`open`] sniffs MP4/MOV and Matroska/WebM into a [`ContainerReader`] on the presentation
//! timeline; [`ContainerWriter`] writes MP4/MOV and Matroska/WebM.
//!
//! Inputs are untrusted: dimensions (<= 16384 per side, <= 2^26 pixels), track counts (<= 256),
//! and index entries (<= 2^23) are bounded before allocation with checked arithmetic.

use std::ops::Range;
use std::path::Path;

use alpha2_media::{ColorMetadata, ContainerCrop, Orientation, SampleAspectRatio, SpeakerLayout};
use alpha2_time::FrameRate;
use bytes::Bytes;

/// The most tracks a file may have.
pub(crate) const MAX_TRACKS: usize = 256;

mod audio;
mod error;
pub mod hevc_pictures;
mod matroska;
mod mp4;
pub mod parameter_sets;

pub use audio::adts::adts_sample_rate;
pub use audio::eac3::eac3_packet_frames;
pub use audio::layout::{
    AacLayout, CodecLayout, PacketSound, ParametricStereo, SpectralBandReplication,
    aac_channel_configuration, aac_parametric_stereo, aac_program_config_elements, aac_speakers,
    aac_spectral_band_replication, ac3_speakers, codec_layout, codec_speakers, decoder_order_key,
    dts_speakers, flac_comment_speakers, flac_description_speakers, opus_mapping_family,
    packet_sound, speakers_of_mask, speakers_with_lfe, wav_fmt_speakers,
};
pub use audio::places::{AudioPlaces, CountedTrack};
pub use audio::preroll::{SeekPreroll, audio_seek_preroll};
pub use audio::{
    MP3_HEAD_BYTES, MP3_TAIL_BYTES, Mp3Edges, WavShape, WavTooLong, WavWriter, derived_wave_layout,
    ogg_is_chained, vorbis_order, wave_channel_layout,
};
pub use error::{DemuxError, MuxError};
pub use matroska::{
    MatroskaFlavor, MatroskaReader, MatroskaWriter, audio_packet_seconds, blocks_lost_between,
    matroska_video_crop, whole_blocks_lost_after,
};
pub use mp4::describe::{iso_chnl_speakers, mov_chan_speakers, mp4_moov_speakers, mp4_video_crop};
pub use mp4::{
    EditedPicture, Mp4Flavor, Mp4Reader, Mp4Writer, PictureEdits, SoundTrack, picture_edits,
    sound_settings_change, sound_tracks,
};

/// A track's number within its container (MP4 `track_ID`, Matroska `TrackNumber`).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TrackId(pub u32);

/// What a track carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrackKind {
    /// Pictures.
    Video,
    /// Sound.
    Audio,
    /// Anything else (subtitles, timecode, metadata), listed but never decoded.
    Other,
}

/// A four-character code, as MP4 sample entries name codecs.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FourCc(pub [u8; 4]);

impl std::fmt::Display for FourCc {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for byte in self.0 {
            let shown = if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '?'
            };
            write!(formatter, "{shown}")?;
        }
        Ok(())
    }
}

/// A video codec, as the container declares it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoCodec {
    /// H.264/AVC; `codec_private` is the `AVCDecoderConfigurationRecord` (`avcC`).
    H264,
    /// H.265/HEVC; `codec_private` is the `HEVCDecoderConfigurationRecord` (`hvcC`).
    Hevc,
    /// VP8; no `codec_private`.
    Vp8,
    /// VP9; `codec_private` is the `vpcC` body (version, flags and config), when present.
    Vp9,
    /// AV1; `codec_private` is the `AV1CodecConfigurationRecord` (`av1C`).
    Av1,
    /// MPEG-4 Part 2; `codec_private` is the decoder-specific info from `esds`.
    Mpeg4Part2,
    /// Apple `ProRes`, by its sample-entry four-character code.
    ProRes(FourCc),
    /// Anything else, by its four-character code or Matroska codec ID's first four bytes.
    Other(FourCc),
}

/// How PCM samples are stored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmFormat {
    /// Bits per sample: 8, 16, 24, 32 or 64.
    pub bits: u16,
    /// IEEE float rather than integer.
    pub float: bool,
    /// Big-endian rather than little-endian.
    pub big_endian: bool,
    /// Signed integers (8-bit WAV is unsigned).
    pub signed: bool,
}

/// An audio codec, as the container declares it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioCodec {
    /// AAC; `codec_private` is the `AudioSpecificConfig`.
    Aac,
    /// MPEG-1/2 Layer II; no `codec_private`.
    Mp2,
    /// MPEG-1/2 Layer III; no `codec_private`.
    Mp3,
    /// Opus; `codec_private` is the `OpusHead` (identification header).
    Opus,
    /// Vorbis; `codec_private` holds the three headers, Xiph-laced as Matroska stores them.
    Vorbis,
    /// FLAC; `codec_private` is `fLaC` followed by the metadata blocks (at least `STREAMINFO`).
    Flac,
    /// Apple Lossless; `codec_private` is the `ALACSpecificConfig` (magic cookie).
    Alac,
    /// Uncompressed PCM.
    Pcm(PcmFormat),
    /// AC-3; no `codec_private`.
    Ac3,
    /// E-AC-3; no `codec_private`.
    Eac3,
    /// DTS; no `codec_private`.
    Dts,
    /// Anything else, by its four-character code or Matroska codec ID's first four bytes.
    Other(FourCc),
}

impl AudioCodec {
    /// Whether alpha2 plays this codec as a source's sound, on one host or another.
    #[must_use]
    pub const fn is_source_sound(self) -> bool {
        match self {
            Self::Other(FourCc(code)) => matches!(&code, b"alaw" | b"ulaw"),
            _ => true,
        }
    }
}

/// A video track's picture facts.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoTrack {
    /// The codec.
    pub codec: VideoCodec,
    /// The decoder configuration record (see [`VideoCodec`]); empty when the codec has none.
    /// Parameter sets an `avcC` or `hvcC` leaves to the packets are added from the first packet.
    pub codec_private: Bytes,
    /// Whether parameter sets also travel in the packets (`hev1`, `avc3`).
    pub in_band_parameter_sets: bool,
    /// Coded width in pixels, as the sample entry stores it.
    pub width: u32,
    /// Coded height in pixels.
    pub height: u32,
    /// How the stored picture is shown: the track matrix, or the Matroska projection pose, with
    /// `FFmpeg`'s rotation and mirror semantics.
    pub orientation: Orientation,
    /// The pixel aspect ratio the container declares (`pasp`, Matroska display size).
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    /// The color the container declares (`colr` `nclx`, Matroska `Colour`).
    pub color: Option<ColorMetadata>,
    /// The color the stream declares: the VUI of H.264 and HEVC, the sequence header of AV1, the
    /// frame header of VP9, which names a matrix and a range. VP9 is not asked when the container
    /// declares a color.
    pub coded_color: Option<ColorMetadata>,
    /// Bits per luma sample, as the configuration record or the stream's headers state them.
    pub bit_depth: Option<u8>,
    /// What the container crops of the pictures the codec shows.
    pub crop: ContainerCrop,
    /// The nominal frame rate, when the container states one.
    pub frame_rate: Option<FrameRate>,
    /// Whether the track carries alpha the way alpha2 reads it (HEVC alpha layer, VP9 block
    /// additions).
    pub alpha: bool,
    /// The most pictures that precede any picture in decode order and follow it in presentation
    /// order, as the bitstream declares or implies it; `None` when unknown.
    ///
    /// H.264 takes `max_num_reorder_frames` (inferred per ITU-T H.264 E.2.1 when the VUI has no
    /// bitstream restriction), HEVC `sps_max_num_reorder_pics` of the highest sub-layer, MPEG-4
    /// Part 2 1 when B-VOPs may follow. VP8, VP9, AV1 and `ProRes` are 0: each packet yields at
    /// most one shown picture, in packet order.
    pub reorder_depth: Option<usize>,
    /// Bytes of the track's largest packet, over every sample description, when the container's
    /// index states them.
    pub largest_packet: Option<u32>,
}

impl VideoTrack {
    fn parameter_set_codec(&self) -> Option<parameter_sets::ParameterSetCodec> {
        match self.codec {
            VideoCodec::H264 => Some(parameter_sets::ParameterSetCodec::H264),
            VideoCodec::Hevc => Some(parameter_sets::ParameterSetCodec::Hevc),
            _ => None,
        }
    }

    /// The track from the key picture in `packet` on, whose parameter sets replace those of the
    /// record: the record, with the SPS the picture uses first, the size and the reorder depth they
    /// state. `None` when they change nothing, and for codecs without parameter sets.
    #[must_use]
    pub fn with_sets_of(&self, packet: &[u8]) -> Option<Self> {
        let codec = self.parameter_set_codec()?;
        let after = parameter_sets::record_after(codec, &self.codec_private, packet);
        let before = after.as_deref().unwrap_or(&self.codec_private);
        let record = parameter_sets::record_in_use(codec, before, packet).or(after)?;
        let visible = parameter_sets::crop_window(codec, &record)?.visible()?;
        let mut next = Self {
            width: visible.width,
            height: visible.height,
            reorder_depth: mp4::nal::declared_reorder_depth(self.codec, &record),
            codec_private: record.into(),
            ..self.clone()
        };
        next.take_stream_facts(packet);
        Some(next)
    }

    /// The color pictures are shown in: the container's, else the stream's.
    #[must_use]
    pub fn declared_color(&self) -> Option<ColorMetadata> {
        self.color.or(self.coded_color)
    }

    pub(crate) fn needs_first_packet(&self) -> bool {
        match self.codec {
            VideoCodec::Av1 => parameter_sets::av1c_sequence(&self.codec_private).is_none(),
            VideoCodec::Vp9 => self.color.is_none() || self.vpcc_bit_depth().is_none(),
            _ => self.needs_sets_of_packets(),
        }
    }

    fn vpcc_bit_depth(&self) -> Option<u8> {
        let depth = self.codec_private.get(6)? >> 4;
        (depth > 0).then_some(depth)
    }

    pub(crate) fn take_stream_facts(&mut self, packet: &[u8]) {
        (self.coded_color, self.bit_depth) = match self.codec {
            VideoCodec::Av1 => {
                let record = &self.codec_private;
                let sequence = parameter_sets::av1_sequence(record, packet);
                (
                    sequence.and_then(|sequence| sequence.color),
                    sequence
                        .map(|sequence| sequence.bit_depth())
                        .or_else(|| parameter_sets::av1c_bit_depth(record)),
                )
            }
            VideoCodec::Vp9 => {
                let format = parameter_sets::vp9_format(packet);
                (
                    format.and_then(|format| format.color()),
                    self.vpcc_bit_depth()
                        .or_else(|| format.map(|format| format.bit_depth)),
                )
            }
            _ => {
                let facts = self
                    .parameter_set_codec()
                    .and_then(|codec| parameter_sets::sequence_facts(codec, &self.codec_private));
                (
                    facts.and_then(|facts| facts.vui.color),
                    facts.and_then(|facts| u8::try_from(facts.bit_depth_luma).ok()),
                )
            }
        };
    }

    fn needs_sets_of_packets(&self) -> bool {
        self.parameter_set_codec().is_some_and(|codec| {
            parameter_sets::lacks_parameter_sets(codec, &self.codec_private)
                || parameter_sets::lists_several_sequences(codec, &self.codec_private)
        })
    }

    pub(crate) fn take_sets_of_packet(&mut self, packet: &[u8]) {
        let Some(codec) = self.parameter_set_codec() else {
            return;
        };
        for next in [
            parameter_sets::completed_record,
            parameter_sets::record_in_use,
        ] {
            if let Some(record) = next(codec, &self.codec_private, packet) {
                self.reorder_depth = mp4::nal::declared_reorder_depth(self.codec, &record);
                self.codec_private = record.into();
            }
        }
    }
}

/// An audio track's sound facts.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioTrack {
    /// The codec.
    pub codec: AudioCodec,
    /// The codec's setup data (see [`AudioCodec`]); empty when it has none.
    pub codec_private: Bytes,
    /// Samples per second.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u32,
    /// Speaker positions the container declares (`chan`, `WAVEFORMATEXTENSIBLE` mask), when it
    /// does.
    pub speakers: Option<SpeakerLayout>,
    /// Bits per coded sample, when the container states it or the codec fixes it.
    pub bits_per_sample: Option<u16>,
    /// Decoder output samples to drop at the start: AAC priming from the edit list or
    /// `iTunSMPB`, Matroska `CodecDelay`, Opus pre-skip.
    pub priming: u32,
    /// Samples a decoder needs to decode before a seek target to converge, in the units of
    /// [`Self::priming`] (Matroska `SeekPreRoll`), when the container declares it.
    pub seek_preroll: Option<u32>,
}

/// One track of a container.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackInfo {
    /// The track's number.
    pub id: TrackId,
    /// What it carries.
    pub kind: TrackKind,
    /// Units per second of its timestamps.
    pub timescale: u32,
    /// Presentation duration in `timescale` units, after edits, when the file states it.
    /// [`ContainerReader::presented_end`] measures it from the packets.
    pub duration: Option<i64>,
    /// ISO 639-2 language, when tagged and not `und`.
    pub language: Option<String>,
    /// The track's name, when tagged.
    pub title: Option<String>,
    /// Flagged as a default track (`tkhd` enabled for MP4, `FlagDefault` for Matroska).
    pub default: bool,
    /// Flagged enabled (MP4 `tkhd`, Matroska `FlagEnabled`).
    pub enabled: bool,
    /// Picture facts of a video track.
    pub video: Option<VideoTrack>,
    /// Sound facts of an audio track.
    pub audio: Option<AudioTrack>,
}

/// One compressed frame of one track.
#[derive(Clone, Debug, PartialEq)]
pub struct Packet {
    /// The track it belongs to.
    pub track: TrackId,
    /// Presentation time in the track's timescale, after edits; negative for priming and
    /// pre-roll.
    pub pts: i64,
    /// Decode time in the track's timescale.
    pub dts: i64,
    /// Duration in the track's timescale; 0 when unknown.
    pub duration: i64,
    /// Decodable on its own (a sync sample).
    pub keyframe: bool,
    /// The frame, as the codec stores it (length-prefixed NAL units for `avcC`/`hvcC` tracks).
    pub data: Bytes,
    /// Decoded samples to drop from the start and end of this packet's output (Matroska
    /// `DiscardPadding`, the last AAC frame's padding), as `FFmpeg`'s skip-samples side data.
    pub discard: (u32, u32),
    /// Decoded for the frames that refer to it, not shown (outside every edit).
    pub hidden: bool,
    /// The sample description it was coded with, for [`ContainerReader::description`]. Always 0
    /// outside MP4 and MOV.
    pub description: u32,
}

/// A demuxer: the tracks of one file and their packets.
///
/// Each track is read on its own, in decode order, as if no other track existed. Hosts open one
/// reader per consumer when they read several tracks at different positions.
pub trait ContainerReader: Send {
    /// The tracks, in container order.
    fn tracks(&self) -> &[TrackInfo];

    /// The file's own duration when its header states one apart from its tracks (a Matroska
    /// segment's `Duration`), as `FFmpeg` reports it.
    fn file_duration(&self) -> Option<alpha2_time::MediaTime> {
        None
    }

    /// The index into [`Self::tracks`] of the default video track, as [`default_track`] finds it.
    fn default_video(&self) -> Option<usize> {
        default_track(self.tracks(), TrackKind::Video)
    }

    /// The index into [`Self::tracks`] of the default audio track, as [`default_track`] finds it.
    fn default_audio(&self) -> Option<usize> {
        default_track(self.tracks(), TrackKind::Audio)
    }

    /// `track` as its sample description `index` ([`Packet::description`]) codes it; 0 answers what
    /// [`Self::tracks`] holds. A file joined without encoding describes each part apart.
    ///
    /// # Errors
    /// An unknown track or index, or a description this layer cannot read.
    fn description(&mut self, track: TrackId, index: u32) -> Result<TrackInfo, DemuxError> {
        let info = self
            .tracks()
            .iter()
            .find(|info| info.id == track)
            .ok_or(DemuxError::NoSuchTrack(track.0))?;
        if index == 0 {
            Ok(info.clone())
        } else {
            Err(DemuxError::Invalid(format!(
                "track {} has no sample description {index}",
                track.0
            )))
        }
    }

    /// The sample descriptions ([`Packet::description`]) the packets of `track` use, in rising
    /// order.
    fn descriptions(&self, _track: TrackId) -> Vec<u32> {
        vec![0]
    }

    /// Whether each sample description of `track` starts a stream of its own, as the links of a
    /// chained Ogg file do: its packets follow none of the part before, and its first sample plays
    /// where that part ends.
    fn parts_stand_alone(&self, _track: TrackId) -> bool {
        false
    }

    /// Positions `track` so its next packet is the latest keyframe whose presentation time is at
    /// or before `pts`, or its first packet when none is. Returns that keyframe's `pts`; `None`
    /// for a track without packets.
    ///
    /// # Errors
    /// An unknown track, or a file that cannot be read there.
    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError>;

    /// The presentation time of the latest keyframe of `track` at or before `pts` that the file's
    /// index names, without moving the reader. `None` where the reader has no index for it.
    fn keyframe_before(&self, _track: TrackId, _pts: i64) -> Option<i64> {
        None
    }

    /// The next packet of `track` in decode order; `None` at its end.
    ///
    /// # Errors
    /// An unknown track, damaged data, or a read failure. [`DemuxError::Truncated`] where the file
    /// ends before the track's samples do; every further call answers the same until a seek.
    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError>;

    /// Whether the file ends before the media it declares, so that reading some track to its end
    /// gives [`DemuxError::Truncated`]. Moves the read positions.
    ///
    /// # Errors
    /// Damaged data, or a read failure.
    fn is_cut_short(&mut self) -> Result<bool, DemuxError> {
        Ok(false)
    }

    /// Where the last shown packet of `track` ends, in its timescale: the latest presentation time
    /// plus duration less end discard, cut where the container's last edit ends. `None` for a
    /// track that shows no packet.
    ///
    /// Moves the read position of `track`. A reader that answers from an index or from the end of
    /// the file gives the time a walk over every packet gives.
    ///
    /// # Errors
    /// An unknown track, damaged data, or a read failure.
    fn presented_end(&mut self, track: TrackId) -> Result<Option<i64>, DemuxError> {
        walked_end(self, track)
    }

    /// From when to when the packet of `track` that ends last is presented, otherwise as
    /// [`Self::presented_end`].
    ///
    /// # Errors
    /// As [`Self::presented_end`].
    fn last_presented(&mut self, track: TrackId) -> Result<Option<Range<i64>>, DemuxError> {
        walked_last(self, track)
    }

    /// Whether [`Self::presented_end`] reads the file from its first byte to its last, since only
    /// the frames tell how long it is.
    fn end_needs_every_frame(&self) -> bool {
        false
    }
}

fn walked_end<R: ContainerReader + ?Sized>(
    reader: &mut R,
    track: TrackId,
) -> Result<Option<i64>, DemuxError> {
    Ok(walked_last(reader, track)?.map(|last| last.end))
}

fn walked_last<R: ContainerReader + ?Sized>(
    reader: &mut R,
    track: TrackId,
) -> Result<Option<Range<i64>>, DemuxError> {
    reader.seek(track, i64::MIN)?;
    let info = reader
        .tracks()
        .iter()
        .find(|info| info.id == track)
        .cloned()
        .ok_or(DemuxError::NoSuchTrack(track.0))?;
    let mut latest = None;
    loop {
        match reader.next_packet(track) {
            Ok(Some(packet)) if packet.hidden => {}
            Ok(Some(packet)) => {
                latest = later(latest, Some(packet.pts..packet_end(&info, &packet)));
            }
            Ok(None) | Err(DemuxError::Truncated { .. }) => return Ok(latest),
            Err(error) => return Err(error),
        }
    }
}

fn later(one: Option<Range<i64>>, other: Option<Range<i64>>) -> Option<Range<i64>> {
    one.into_iter().chain(other).max_by_key(|shown| shown.end)
}

fn packet_end(track: &TrackInfo, packet: &Packet) -> i64 {
    let rate = track.audio.as_ref().map_or(0, |audio| audio.sample_rate);
    let discard = audio::rescale(
        i64::from(packet.discard.1),
        i64::from(track.timescale),
        i64::from(rate),
    );
    packet
        .pts
        .saturating_add(packet.duration)
        .saturating_sub(discard)
}

/// A muxer: writes tracks' packets into one file.
pub trait ContainerWriter: Send {
    /// Adds a track described by `track` (its `id` is ignored) and returns the id it gets.
    ///
    /// # Errors
    /// A codec the container cannot carry, or a track added after the first packet.
    fn add_track(&mut self, track: &TrackInfo) -> Result<TrackId, MuxError>;

    /// Writes `packet`. Packets of each track arrive in decode order, and the writer interleaves
    /// the tracks. A track may run ahead of the others by up to 10 s (Matroska) or 64 MiB of
    /// packets (MP4) before the file's layout degrades: the leading track is then written in one
    /// run, and a reader seeking in it finds the other tracks far away.
    ///
    /// # Errors
    /// Timestamps that go backward, or a write failure.
    fn write(&mut self, packet: Packet) -> Result<(), MuxError>;

    /// Writes the index and closes the file.
    ///
    /// # Errors
    /// A write failure.
    fn finish(self: Box<Self>) -> Result<(), MuxError>;
}

/// The first track of `kind` flagged default, else the first of `kind`. Sound alpha2 does not play
/// ([`AudioCodec::is_source_sound`]) is passed over; a video track counts whatever its codec.
#[must_use]
pub fn default_track(tracks: &[TrackInfo], kind: TrackKind) -> Option<usize> {
    let readable = |track: &TrackInfo| {
        track.kind == kind
            && track
                .audio
                .as_ref()
                .is_none_or(|audio| audio.codec.is_source_sound())
    };
    tracks
        .iter()
        .position(|track| readable(track) && track.default)
        .or_else(|| tracks.iter().position(readable))
}

/// The container formats this layer reads, as a sniff of the first bytes finds them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerFormat {
    /// ISO base media: MP4, MOV, M4A.
    Mp4,
    /// Matroska and `WebM`.
    Matroska,
    /// RIFF WAVE, and its 64-bit forms RF64 and BW64.
    Wav,
    /// MPEG audio (MP3), with or without an `ID3v2` tag.
    Mp3,
    /// AAC in ADTS frames.
    Adts,
    /// Native FLAC.
    Flac,
    /// Ogg (Opus, Vorbis, FLAC).
    Ogg,
}

/// The format of a file starting with `head` (at least its first 4096 bytes when it has them).
///
/// # Errors
/// [`DemuxError::Unsupported`] for MPEG-TS, AVI and anything unrecognized.
pub fn sniff(head: &[u8]) -> Result<ContainerFormat, DemuxError> {
    let at = |offset: usize, bytes: &[u8]| head.get(offset..offset + bytes.len()) == Some(bytes);
    if at(4, b"ftyp") || at(4, b"moov") || at(4, b"mdat") || at(4, b"wide") || at(4, b"free") {
        return Ok(ContainerFormat::Mp4);
    }
    if at(0, &[0x1a, 0x45, 0xdf, 0xa3]) {
        return Ok(ContainerFormat::Matroska);
    }
    if (at(0, b"RIFF") || at(0, b"RF64") || at(0, b"BW64")) && at(8, b"WAVE") {
        return Ok(ContainerFormat::Wav);
    }
    if at(0, b"RIFF") && at(8, b"AVI ") {
        return Err(DemuxError::Unsupported(
            "AVI files are not read on this platform; convert to MP4 or MOV".into(),
        ));
    }
    if at(0, b"fLaC") {
        return Ok(ContainerFormat::Flac);
    }
    if at(0, b"OggS") {
        return Ok(ContainerFormat::Ogg);
    }
    if head.first() == Some(&0x47) && head.get(188) == Some(&0x47) {
        return Err(DemuxError::Unsupported(
            "MPEG-TS files are not read on this platform; convert to MP4 or MOV".into(),
        ));
    }
    if at(0, b"ID3") {
        return Ok(ContainerFormat::Mp3);
    }
    if head.len() >= 2 && head[0] == 0xff && head[1] & 0xf6 == 0xf0 {
        return Ok(ContainerFormat::Adts);
    }
    if head.len() >= 2 && head[0] == 0xff && head[1] & 0xe0 == 0xe0 {
        return Ok(ContainerFormat::Mp3);
    }
    Err(DemuxError::Unsupported(
        "the file is not a container this platform reads".into(),
    ))
}

/// A seekable byte stream a demuxer reads a file from.
pub trait Source: std::io::Read + std::io::Seek + Send {}

impl<T: std::io::Read + std::io::Seek + Send> Source for T {}

/// Opens `path` with the demuxer its first bytes call for.
///
/// # Errors
/// [`DemuxError::Unsupported`] for a format this layer does not read; read or parse failures.
pub fn open(path: &Path) -> Result<Box<dyn ContainerReader>, DemuxError> {
    open_source(Box::new(std::fs::File::open(path)?))
}

/// Opens the file `source` holds with the demuxer its first bytes call for.
///
/// # Errors
/// [`DemuxError::Unsupported`] for a format this layer does not read; read or parse failures.
pub fn open_source(mut source: Box<dyn Source>) -> Result<Box<dyn ContainerReader>, DemuxError> {
    use std::io::{Read, Seek, SeekFrom};
    let mut head = Vec::with_capacity(4096);
    (&mut source).take(4096).read_to_end(&mut head)?;
    source.seek(SeekFrom::Start(0))?;
    let format = sniff(&head)?;
    match format {
        ContainerFormat::Wav
        | ContainerFormat::Mp3
        | ContainerFormat::Adts
        | ContainerFormat::Flac
        | ContainerFormat::Ogg => audio::open(format, source),
        ContainerFormat::Mp4 => Ok(Box::new(Mp4Reader::new(source)?)),
        ContainerFormat::Matroska => Ok(Box::new(MatroskaReader::new(source)?)),
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod work_tests;
