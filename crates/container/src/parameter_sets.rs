//! What the headers of a video stream declare: H.264 and HEVC sequence parameter sets (coded size,
//! cropping, the VUI's aspect ratio, color and chroma siting), HEVC VPS layers, AV1 sequence
//! headers and VP9 frame headers.

use alpha2_media::{ChromaLocation, ColorMetadata, SampleAspectRatio};

/// The codecs whose headers [`stream_facts`] reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeaderCodec {
    /// H.264.
    H264,
    /// HEVC.
    Hevc,
    /// AV1.
    Av1,
}

/// What a stream's own headers declare about its pictures, each as `FFmpeg`'s decoder reports it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct StreamFacts {
    /// The chroma siting. H.264 without a declared one infers left; another chroma format than
    /// 4:2:0 is `Unspecified` in HEVC and AV1. `None` when no header was found or read.
    pub chroma_location: Option<ChromaLocation>,
    /// The pixel aspect ratio of an H.264 or HEVC stream, when declared.
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    /// What an H.264 or HEVC stream's crop leaves of its coded pictures.
    pub visible: Option<alpha2_media::Rect>,
    /// Whether the stream's first packet, which was not given, tells the sequence header: the
    /// record has none, or lists several H.264 or HEVC ones.
    pub needs_packet: bool,
}

/// Reads the sequence header that the first picture of `packet`, the stream's first, uses, or else
/// the first one: of `record` (`avcC`, `hvcC` or `av1C`; empty when there is none), or else of
/// `packet`, which is Annex B, NAL units with the lengths `record` states, or AV1 OBUs.
#[must_use]
pub fn stream_facts(codec: HeaderCodec, record: &[u8], packet: &[u8]) -> StreamFacts {
    let codec = match codec {
        HeaderCodec::H264 => ParameterSetCodec::H264,
        HeaderCodec::Hevc => ParameterSetCodec::Hevc,
        HeaderCodec::Av1 => return av1_stream_facts(record, packet),
    };
    let hevc = codec == ParameterSetCodec::Hevc;
    let position = |units: &[&[u8]]| {
        sequence_in_use(hevc, record, units, packet)
            .or_else(|| units.iter().position(|unit| is_sps(hevc, unit)))
    };
    let in_record =
        configuration_units(hevc, record).and_then(|units| Some(units[position(&units)?]));
    let nal = in_record.or_else(|| {
        let units = packet_units(hevc, record, packet);
        Some(units[position(&units)?])
    });
    let Some(facts) = nal.and_then(|nal| sequence_parameter_set(codec, nal)) else {
        return StreamFacts {
            needs_packet: packet.is_empty(),
            ..StreamFacts::default()
        };
    };
    StreamFacts {
        chroma_location: Some(if hevc {
            facts
                .chroma_location()
                .unwrap_or(ChromaLocation::Unspecified)
        } else {
            facts.vui.chroma_location.unwrap_or(ChromaLocation::Left)
        }),
        sample_aspect_ratio: facts.vui.sample_aspect_ratio,
        visible: facts.crop.visible(),
        needs_packet: packet.is_empty() && lists_several_sequences(codec, record),
    }
}

fn av1_stream_facts(record: &[u8], packet: &[u8]) -> StreamFacts {
    let sequence = av1_sequence(record, packet);
    StreamFacts {
        chroma_location: sequence.as_ref().map(Av1Sequence::chroma_location),
        needs_packet: packet.is_empty() && sequence.is_none(),
        ..StreamFacts::default()
    }
}

pub(crate) fn av1_sequence(record: &[u8], packet: &[u8]) -> Option<Av1Sequence> {
    av1c_sequence(record)
        .or_else(|| av1_sequence_header(packet))
        .and_then(|(_, payload)| Av1Sequence::parse(payload))
}

// `av1C` (AV1-ISOBMFF 2.3): a marker bit and version 1, three bytes of fields, then OBUs.
const AV1C_FIELDS: usize = 4;

fn av1c(record: &[u8]) -> Option<&[u8]> {
    record.first().filter(|first| *first & 0x7f == 1)?;
    (record.len() >= AV1C_FIELDS).then_some(record)
}

pub(crate) fn av1c_sequence(record: &[u8]) -> Option<(&[u8], &[u8])> {
    av1_sequence_header(&av1c(record)?[AV1C_FIELDS..])
}

pub(crate) fn av1c_bit_depth(record: &[u8]) -> Option<u8> {
    let flags = av1c(record)?[2];
    Some(av1_bit_depth(flags & 0x40 != 0, flags & 0x20 != 0))
}

const fn av1_bit_depth(high_bitdepth: bool, twelve_bit: bool) -> u8 {
    match (high_bitdepth, twelve_bit) {
        (false, _) => 8,
        (true, false) => 10,
        (true, true) => 12,
    }
}

pub(crate) fn configuration_units(hevc: bool, record: &[u8]) -> Option<Vec<&[u8]>> {
    match (hevc, record) {
        (false, [1, ..]) => Some(avcc_units(record)),
        (true, _) if is_hvcc_record(record) => Some(hvcc_units(record)),
        _ => None,
    }
}

fn packet_units<'a>(hevc: bool, record: &[u8], packet: &'a [u8]) -> Vec<&'a [u8]> {
    units_and_first_slice(hevc, record, packet).0
}

fn units_and_first_slice<'a>(
    hevc: bool,
    record: &[u8],
    packet: &'a [u8],
) -> (Vec<&'a [u8]>, Option<&'a [u8]>) {
    let length_size = match (nal_length_size(hevc, record), packet) {
        (Some(size), _) => size,
        (None, [0, 0, 1, ..] | [0, 0, 0, 1, ..]) => {
            let before = annex_b_before_slices(hevc, packet);
            return (annex_b_units(before), packet.get(before.len() + 3..));
        }
        (None, _) => 4,
    };
    let mut units = Vec::new();
    for unit in length_prefixed_packet(length_size, packet) {
        if unit.first().is_some_and(|header| is_slice(hevc, *header)) {
            return (units, Some(unit));
        }
        units.push(unit);
    }
    (units, None)
}

/// The codecs whose parameter sets this module reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParameterSetCodec {
    /// H.264 (`avcC` or Annex B).
    H264,
    /// HEVC (`hvcC` or Annex B).
    Hevc,
}

/// The coded picture size an SPS declares and the luma samples it crops off each edge.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CropWindow {
    /// Coded width in luma samples.
    pub coded_width: u32,
    /// Coded height in luma samples.
    pub coded_height: u32,
    /// Columns off the left.
    pub left: u32,
    /// Columns off the right.
    pub right: u32,
    /// Rows off the top.
    pub top: u32,
    /// Rows off the bottom.
    pub bottom: u32,
}

impl CropWindow {
    /// The visible area: the coded picture less the crop, `None` when the crop leaves nothing.
    #[must_use]
    pub fn visible(&self) -> Option<alpha2_media::Rect> {
        let width = self
            .coded_width
            .checked_sub(self.left)?
            .checked_sub(self.right)?;
        let height = self
            .coded_height
            .checked_sub(self.top)?
            .checked_sub(self.bottom)?;
        (width > 0 && height > 0).then_some(alpha2_media::Rect {
            x: self.left,
            y: self.top,
            width,
            height,
        })
    }
}

/// What an SPS's video usability information declares.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Vui {
    /// The pixel aspect ratio, when declared and not 0:0.
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    /// The color the video signal type declares.
    pub color: Option<ColorMetadata>,
    /// The video signal type as coded.
    pub signal: Option<VideoSignal>,
    /// The chroma siting, when declared; `Unspecified` for the bottom positions, which nothing
    /// here samples from.
    pub chroma_location: Option<ChromaLocation>,
}

/// A VUI video signal type's range flag and colour description, as coded.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct VideoSignal {
    /// `video_full_range_flag`.
    pub full_range: bool,
    /// `colour_primaries`, `transfer_characteristics` and `matrix_coeffs` (ITU-T H.273), when
    /// the colour description is present.
    pub description: Option<[u8; 3]>,
}

/// What one SPS declares.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SequenceFacts {
    /// The coded size and crop.
    pub crop: CropWindow,
    /// `chroma_format_idc`: 0 monochrome, 1 4:2:0, 2 4:2:2, 3 4:4:4.
    pub chroma_format: u32,
    /// Luma bits per sample.
    pub bit_depth_luma: u32,
    /// Chroma bits per sample.
    pub bit_depth_chroma: u32,
    /// The VUI; empty when absent or unreadable.
    pub vui: Vui,
}

impl SequenceFacts {
    /// The chroma siting 4:2:0 frames have: the VUI's, else the default both codecs infer (type 0,
    /// left). `None` for another chroma format.
    #[must_use]
    pub fn chroma_location(&self) -> Option<ChromaLocation> {
        (self.chroma_format == 1).then(|| self.vui.chroma_location.unwrap_or(ChromaLocation::Left))
    }
}

/// What the first SPS in `extradata` (`avcC`, `hvcC` or Annex B) declares; `None` when there is
/// none or its fields up to the crop do not parse.
#[must_use]
pub fn sequence_facts(codec: ParameterSetCodec, extradata: &[u8]) -> Option<SequenceFacts> {
    let hevc = codec == ParameterSetCodec::Hevc;
    sequence_parameter_set(codec, sequence_parameter_sets(hevc, extradata).first()?)
}

fn sequence_parameter_set(codec: ParameterSetCodec, nal: &[u8]) -> Option<SequenceFacts> {
    match codec {
        ParameterSetCodec::H264 => h264_sps(nal),
        ParameterSetCodec::Hevc => hevc_sps(nal),
    }
}

/// `annex_b`'s NAL units with 4-byte big-endian lengths in place of start codes, as MP4 stores
/// H.264 and HEVC samples.
#[must_use]
pub fn length_prefixed_units(annex_b: &[u8]) -> Vec<u8> {
    let units = annex_b_units(annex_b);
    let mut out = Vec::with_capacity(annex_b.len() + units.len());
    for unit in units {
        out.extend_from_slice(&u32::try_from(unit.len()).unwrap_or(u32::MAX).to_be_bytes());
        out.extend_from_slice(unit);
    }
    out
}

pub(crate) fn lacks_parameter_sets(codec: ParameterSetCodec, record: &[u8]) -> bool {
    let hevc = codec == ParameterSetCodec::Hevc;
    configuration_units(hevc, record).is_some_and(|units| !missing_sets(hevc, &units).is_empty())
}

pub(crate) fn completed_record(
    codec: ParameterSetCodec,
    record: &[u8],
    packet: &[u8],
) -> Option<Vec<u8>> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let mut units = configuration_units(hevc, record)?;
    let missing = missing_sets(hevc, &units);
    let length_size = nal_length_size(hevc, record).filter(|_| !missing.is_empty())?;
    for unit in length_prefixed_units_before_slices(hevc, length_size, packet) {
        if unit.len() > 2 && missing.contains(&unit_type(hevc, unit[0])) && !units.contains(&unit) {
            units.push(unit);
        }
    }
    record_of(hevc, &units, length_size)
}

/// Whether `extradata` (`avcC`, `hvcC` or Annex B) lists different SPS, of which the stream's
/// first packet says which one its pictures use ([`sequence_facts_in_use`]).
#[must_use]
pub fn lists_several_sequences(codec: ParameterSetCodec, extradata: &[u8]) -> bool {
    let hevc = codec == ParameterSetCodec::Hevc;
    sequence_parameter_sets(hevc, extradata)
        .windows(2)
        .any(|sets| !equal_but_for_trailing_zeros(sets[0], sets[1]))
}

/// As [`sequence_facts`], of the SPS that the first picture of `packet` uses where `extradata`
/// lists several.
#[must_use]
pub fn sequence_facts_in_use(
    codec: ParameterSetCodec,
    extradata: &[u8],
    packet: &[u8],
) -> Option<SequenceFacts> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let units = listed_units(hevc, extradata);
    let in_use = sequence_in_use(hevc, extradata, &units, packet)
        .and_then(|at| sequence_parameter_set(codec, units[at]));
    in_use.or_else(|| sequence_facts(codec, extradata))
}

fn sequence_in_use(hevc: bool, record: &[u8], units: &[&[u8]], packet: &[u8]) -> Option<usize> {
    let (sps, pps) = if hevc { (33, 34) } else { (H264_SPS, H264_PPS) };
    let (in_packet, slice) = units_and_first_slice(hevc, record, packet);
    let slice = slice?;
    // The last set of an id counts (ITU-T H.264 7.4.1.2.1, ITU-T H.265 7.4.2.4.2).
    let last = |units: &[&[u8]], wanted: (u8, u32)| {
        units
            .iter()
            .rposition(|unit| set_identity(hevc, unit) == Some(wanted))
    };
    let picture = picture_set_of(hevc, &slice[..slice.len().min(SLICE_HEADER_BYTES)])?;
    let picture_set = last(&in_packet, (pps, picture))
        .map(|at| in_packet[at])
        .or_else(|| last(units, (pps, picture)).map(|at| units[at]))?;
    last(units, (sps, sequence_set_of(hevc, picture_set)?))
}

/// The parameter sets that `record` (`avcC` or `hvcC`) lists, without those of every SPS but the
/// first. The SPS a stream's first picture uses is listed first.
#[must_use]
pub fn sets_of_first_sequence(codec: ParameterSetCodec, record: &[u8]) -> Vec<&[u8]> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let (sps, pps) = if hevc { (33, 34) } else { (H264_SPS, H264_PPS) };
    let sequence_of = |unit: &[u8]| match set_identity(hevc, unit)? {
        (kind, id) if kind == sps => Some(id),
        (kind, _) if kind == pps => sequence_set_of(hevc, unit),
        _ => None,
    };
    let mut units = listed_units(hevc, record);
    let first = units
        .iter()
        .find(|unit| is_sps(hevc, unit))
        .and_then(|unit| sequence_of(unit));
    units.retain(|unit| first.is_none() || sequence_of(unit).is_none_or(|id| Some(id) == first));
    units
}

const SLICE_HEADER_BYTES: usize = 32;

fn picture_set_of(hevc: bool, slice: &[u8]) -> Option<u32> {
    let kind = unit_type(hevc, *slice.first()?);
    let payload = unescape(slice.get(if hevc { 2 } else { 1 }..)?);
    let mut bits = Bits::new(&payload);
    if hevc {
        bits.skip(1)?; // first_slice_segment_in_pic_flag
        if (16..=23).contains(&kind) {
            bits.skip(1)?; // no_output_of_prior_pics_flag
        }
    } else {
        bits.ue()?; // first_mb_in_slice
        bits.ue()?; // slice_type
    }
    bits.ue()
}

fn sequence_set_of(hevc: bool, picture_set: &[u8]) -> Option<u32> {
    let payload = unescape(picture_set.get(if hevc { 2 } else { 1 }..)?);
    let mut bits = Bits::new(&payload);
    bits.ue()?; // pic_parameter_set_id
    bits.ue()
}

pub(crate) fn record_in_use(
    codec: ParameterSetCodec,
    record: &[u8],
    packet: &[u8],
) -> Option<Vec<u8>> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let mut units = configuration_units(hevc, record)?;
    if !lists_several_sequences(codec, record) {
        return None;
    }
    let at = sequence_in_use(hevc, record, &units, packet)?;
    if units[..at].iter().all(|unit| !is_sps(hevc, unit)) {
        return None;
    }
    let in_use = units.remove(at);
    let identity = set_identity(hevc, in_use);
    units.retain(|unit| set_identity(hevc, unit) != identity);
    units.insert(0, in_use);
    record_of(hevc, &units, nal_length_size(hevc, record)?)
}

fn record_of(hevc: bool, units: &[&[u8]], length_size: usize) -> Option<Vec<u8>> {
    if hevc {
        hevc_record(units, length_size, InBand::Possible)
    } else {
        avc_record(units, length_size)
    }
}

pub(crate) fn record_after(
    codec: ParameterSetCodec,
    record: &[u8],
    packet: &[u8],
) -> Option<Vec<u8>> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let before = configuration_units(hevc, record)?;
    let length_size = nal_length_size(hevc, record)?;
    let mut units = length_prefixed_units_before_slices(hevc, length_size, packet);
    units.retain(|unit| set_identity(hevc, unit).is_some());
    let known = |unit: &&[u8]| {
        before
            .iter()
            .any(|set| equal_but_for_trailing_zeros(set, unit))
    };
    if units.iter().all(known) {
        return None;
    }
    let replaced = units
        .iter()
        .map(|unit| set_identity(hevc, unit))
        .collect::<Vec<_>>();
    units.extend(
        before
            .iter()
            .filter(|unit| !replaced.contains(&set_identity(hevc, unit))),
    );
    record_of(hevc, &units, length_size)
}

fn equal_but_for_trailing_zeros(one: &[u8], other: &[u8]) -> bool {
    fn trimmed(mut unit: &[u8]) -> &[u8] {
        while let [rest @ .., 0] = unit {
            unit = rest;
        }
        unit
    }
    trimmed(one) == trimmed(other)
}

fn set_identity(hevc: bool, unit: &[u8]) -> Option<(u8, u32)> {
    let kind = unit_type(hevc, *unit.first()?);
    let header = if hevc { 2 } else { 1 };
    let payload = unescape(unit.get(header..)?);
    let mut bits = Bits::new(&payload);
    let id = match (hevc, kind) {
        (false, H264_SPS) => {
            bits.skip(24)?; // profile_idc, constraint flags and level_idc
            bits.ue()?
        }
        (true, 32..=34) if unit[0] & 1 != 0 || unit[1] >> 3 != 0 => return None,
        (true, 32) => bits.read(4)?,
        (true, 33) => {
            bits.skip(4)?; // sps_video_parameter_set_id
            let sub_layers = bits.read(3)?; // sps_max_sub_layers_minus1
            bits.skip(1)?; // sps_temporal_id_nesting_flag
            skip_profile_tier_level(&mut bits, true, sub_layers)?;
            bits.ue()?
        }
        (false, H264_PPS) | (true, 34) => bits.ue()?,
        _ => return None,
    };
    Some((kind, id))
}

fn missing_sets(hevc: bool, units: &[&[u8]]) -> Vec<u8> {
    let needed: &[u8] = if hevc {
        &HEVC_PARAMETER_SETS
    } else {
        &[H264_SPS, H264_PPS]
    };
    needed
        .iter()
        .copied()
        .filter(|kind| {
            !units.iter().any(|unit| {
                unit.first()
                    .is_some_and(|first| unit_type(hevc, *first) == *kind)
            })
        })
        .collect()
}

const H264_SPS: u8 = 7;
const H264_PPS: u8 = 8;
/// VPS, SPS and PPS (ITU-T H.265 Table 7-1).
const HEVC_PARAMETER_SETS: [u8; 3] = [32, 33, 34];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InBand {
    Never,
    Possible,
}

/// The `avcC` record (ISO/IEC 14496-15 5.3.3.1) of the SPS and PPS units in `annex_b`, with
/// 4-byte NAL lengths; `None` without a readable SPS and a PPS.
#[must_use]
pub fn avc_decoder_config(annex_b: &[u8]) -> Option<Vec<u8>> {
    avc_record(&annex_b_units(annex_b), 4)
}

fn avc_record(units: &[&[u8]], length_size: usize) -> Option<Vec<u8>> {
    let of_type = |kind: u8| -> Vec<&[u8]> {
        units
            .iter()
            .copied()
            .filter(|unit| unit.first().is_some_and(|first| first & 0x1f == kind))
            .collect()
    };
    let (sps, pps) = (of_type(H264_SPS), of_type(H264_PPS));
    let first = *sps.first()?;
    if pps.is_empty() || first.len() < 4 {
        return None;
    }
    let facts = h264_sps(first)?;
    let lengths = u8::try_from(length_size.checked_sub(1)?).ok()?;
    let mut record = vec![1, first[1], first[2], first[3], 0xfc | lengths];
    record.push(0xe0 | u8::try_from(sps.len()).ok().filter(|count| *count < 32)?);
    for unit in &sps {
        record.extend_from_slice(&u16::try_from(unit.len()).ok()?.to_be_bytes());
        record.extend_from_slice(unit);
    }
    record.push(u8::try_from(pps.len()).ok()?);
    for unit in &pps {
        record.extend_from_slice(&u16::try_from(unit.len()).ok()?.to_be_bytes());
        record.extend_from_slice(unit);
    }
    // The High profiles' extension: chroma format and bit depths, no SPS extensions.
    if matches!(first[1], 100 | 110 | 122 | 144) {
        record.push(0xfc | u8::try_from(facts.chroma_format & 3).ok()?);
        record.push(0xf8 | u8::try_from(facts.bit_depth_luma.checked_sub(8)? & 7).ok()?);
        record.push(0xf8 | u8::try_from(facts.bit_depth_chroma.checked_sub(8)? & 7).ok()?);
        record.push(0);
    }
    Some(record)
}

/// The `hvcC` record (ISO/IEC 14496-15 8.3.3.1) of the VPS, SPS and PPS units in `annex_b`, with
/// 4-byte NAL lengths; `None` without a readable SPS.
#[must_use]
pub fn hevc_decoder_config(annex_b: &[u8]) -> Option<Vec<u8>> {
    hevc_record(&annex_b_units(annex_b), 4, InBand::Never)
}

fn hevc_record(units: &[&[u8]], length_size: usize, in_band: InBand) -> Option<Vec<u8>> {
    let sps = *units
        .iter()
        .find(|unit| unit.len() > 2 && is_sps(true, unit))?;
    let facts = hevc_sps(sps)?;
    // After the NAL header: VPS id, sub-layer count and nesting, then the general profile, tier
    // and level that the record repeats (12 bytes).
    let payload = unescape(sps.get(2..)?);
    let general = payload.get(1..13)?;
    let sub_layers = (payload[0] >> 1) & 7;
    let nested = payload[0] & 1;
    let mut record = vec![1];
    record.extend_from_slice(general);
    record.extend_from_slice(&[0xf0, 0x00, 0xfc]); // no segmentation or parallelism declared
    record.push(0xfc | u8::try_from(facts.chroma_format & 3).ok()?);
    record.push(0xf8 | u8::try_from(facts.bit_depth_luma.checked_sub(8)? & 7).ok()?);
    record.push(0xf8 | u8::try_from(facts.bit_depth_chroma.checked_sub(8)? & 7).ok()?);
    record.extend_from_slice(&[0, 0]); // average frame rate unknown
    let lengths = u8::try_from(length_size.checked_sub(1)?).ok()?;
    record.push(((sub_layers + 1) << 3) | (nested << 2) | lengths);
    let arrays = HEVC_PARAMETER_SETS
        .into_iter()
        .map(|wanted| {
            units
                .iter()
                .copied()
                .filter(|unit| unit.len() > 2 && unit_type(true, unit[0]) == wanted)
                .collect::<Vec<_>>()
        })
        .filter(|array| !array.is_empty())
        .collect::<Vec<_>>();
    record.push(u8::try_from(arrays.len()).ok()?);
    for array in arrays {
        let complete = u8::from(in_band == InBand::Never) << 7;
        record.push(complete | unit_type(true, array[0][0]));
        record.extend_from_slice(&u16::try_from(array.len()).ok()?.to_be_bytes());
        for unit in array {
            record.extend_from_slice(&u16::try_from(unit.len()).ok()?.to_be_bytes());
            record.extend_from_slice(unit);
        }
    }
    Some(record)
}

/// The size in bytes of the NAL unit lengths before each unit of the samples an `hvcC` record
/// (ISO/IEC 14496-15 8.3.3.1) describes; `None` for Annex B extradata or a record too short.
#[must_use]
pub fn hevc_nal_length_size(extradata: &[u8]) -> Option<usize> {
    is_hvcc_record(extradata).then(|| usize::from(extradata[21] & 3) + 1)
}

/// `FFmpeg` tells an `hvcC` record from Annex B by its first three bytes not being a start code.
fn is_hvcc_record(data: &[u8]) -> bool {
    data.len() >= 23 && !matches!(data, [0, 0, 0 | 1, ..])
}

fn crop_windows(hevc: bool, sets: Vec<&[u8]>) -> Option<Vec<CropWindow>> {
    sets.into_iter()
        .map(|nal| if hevc { hevc_sps(nal) } else { h264_sps(nal) }.map(|facts| facts.crop))
        .collect()
}

/// The crop window of the first SPS in `extradata`; `None` when there is none or it does not
/// parse.
#[must_use]
pub fn crop_window(codec: ParameterSetCodec, extradata: &[u8]) -> Option<CropWindow> {
    let hevc = codec == ParameterSetCodec::Hevc;
    crop_windows(hevc, sequence_parameter_sets(hevc, extradata))?
        .first()
        .copied()
}

/// Luma columns and rows the first SPS that crops a leading edge takes off the left and top.
///
/// `(0, 0)` when every SPS crops only right/bottom; `None` when `extradata` (`avcC`, `hvcC` or
/// Annex B) holds no readable parameter set.
#[must_use]
pub fn leading_crop(codec: ParameterSetCodec, extradata: &[u8]) -> Option<(u32, u32)> {
    let hevc = codec == ParameterSetCodec::Hevc;
    leading_crop_of(hevc, sequence_parameter_sets(hevc, extradata))
}

/// [`leading_crop`] of the parameter sets ahead of the slices in `packet`, an access unit of the
/// stream `extradata` describes.
#[must_use]
pub fn packet_leading_crop(
    codec: ParameterSetCodec,
    extradata: &[u8],
    packet: &[u8],
) -> Option<(u32, u32)> {
    let hevc = codec == ParameterSetCodec::Hevc;
    let mut units = match nal_length_size(hevc, extradata) {
        Some(length_size) => length_prefixed_units_before_slices(hevc, length_size, packet),
        None => annex_b_units(annex_b_before_slices(hevc, packet)),
    };
    units.retain(|unit| is_sps(hevc, unit));
    leading_crop_of(hevc, units)
}

fn leading_crop_of(hevc: bool, sets: Vec<&[u8]>) -> Option<(u32, u32)> {
    let crops = crop_windows(hevc, sets)?;
    let first = *crops.first()?;
    let leading = crops
        .into_iter()
        .find(|crop| crop.left > 0 || crop.top > 0)
        .unwrap_or(first);
    Some((leading.left, leading.top))
}

fn nal_length_size(hevc: bool, extradata: &[u8]) -> Option<usize> {
    match extradata {
        _ if hevc => hevc_nal_length_size(extradata),
        [1, _, _, _, lengths, ..] => Some(usize::from(lengths & 3) + 1),
        _ => None,
    }
}

const fn unit_type(hevc: bool, header: u8) -> u8 {
    if hevc {
        (header >> 1) & 0x3f
    } else {
        header & 0x1f
    }
}

/// ITU-T H.264 Table 7-1 and ITU-T H.265 Table 7-1.
const fn is_slice(hevc: bool, header: u8) -> bool {
    let kind = unit_type(hevc, header);
    if hevc {
        kind < 32
    } else {
        matches!(kind, 1..=5)
    }
}

fn annex_b_before_slices(hevc: bool, packet: &[u8]) -> &[u8] {
    let slice = packet
        .windows(4)
        .position(|bytes| bytes[..3] == [0, 0, 1] && is_slice(hevc, bytes[3]));
    &packet[..slice.unwrap_or(packet.len())]
}

fn length_prefixed_units_before_slices(
    hevc: bool,
    length_size: usize,
    packet: &[u8],
) -> Vec<&[u8]> {
    length_prefixed_packet(length_size, packet)
        .take_while(|unit| !unit.first().is_some_and(|header| is_slice(hevc, *header)))
        .collect()
}

fn length_prefixed_packet(length_size: usize, packet: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = packet;
    std::iter::from_fn(move || {
        let (length, after) = rest.split_at_checked(length_size)?;
        let length = length
            .iter()
            .fold(0_usize, |length, byte| length << 8 | usize::from(*byte));
        let (unit, next) = after.split_at_checked(length)?;
        rest = next;
        Some(unit)
    })
}

/// The layers besides the base one that an HEVC VPS declares.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HevcLayers {
    /// Only the base layer.
    Single,
    /// An auxiliary picture layer carrying alpha: `scalability_mask_flag[3]` in the VPS extension
    /// (ITU-T H.265 F.7.4.3.1.1, Table F.1).
    AuxiliaryAlpha,
    /// More layers, none declared auxiliary, or a VPS extension this cannot read.
    Extra,
}

/// The layers the first HEVC VPS in `extradata` declares, or `None` when there is none.
#[must_use]
pub fn hevc_layers(extradata: &[u8]) -> Option<HevcLayers> {
    Some(readable_hevc_layers(extradata)?.unwrap_or(HevcLayers::Extra))
}

/// Whether the first VPS in `extradata` declares an auxiliary picture layer; `None` when there is
/// no VPS or its extension cannot be reached.
pub(crate) fn hevc_alpha_layer(extradata: &[u8]) -> Option<bool> {
    readable_hevc_layers(extradata)?.map(|layers| layers == HevcLayers::AuxiliaryAlpha)
}

#[expect(
    clippy::option_option,
    reason = "a missing VPS and an unread one differ"
)]
fn readable_hevc_layers(extradata: &[u8]) -> Option<Option<HevcLayers>> {
    let vps = configuration_units(true, extradata)
        .unwrap_or_else(|| annex_b_units(extradata))
        .into_iter()
        .find(|nal| matches!(nal, [first, ..] if (first >> 1) & 0x3f == 32))?;
    let payload = unescape(vps.get(2..)?);
    let mut bits = Bits::new(&payload);
    bits.skip(4)?; // vps_video_parameter_set_id
    let base_internal = bits.flag()?;
    bits.skip(1)?; // vps_base_layer_available_flag
    let max_layers = bits.read(6)?; // vps_max_layers_minus1
    if max_layers == 0 {
        return Some(Some(HevcLayers::Single));
    }
    Some(vps_auxiliary_layer(&mut bits, base_internal))
}

/// Reads the rest of a multi-layer VPS up to its extension's scalability mask (ITU-T H.265 7.3.2.1,
/// F.7.3.2.1.1). `None` when unread fields (timing, HRD) come first.
fn vps_auxiliary_layer(bits: &mut Bits<'_>, base_internal: bool) -> Option<HevcLayers> {
    let sub_layers = bits.read(3)?; // vps_max_sub_layers_minus1
    bits.skip(1 + 16)?; // vps_temporal_id_nesting_flag, vps_reserved_0xffff_16bits
    skip_profile_tier_level(bits, true, sub_layers)?;
    let ordering_for_all = bits.flag()?; // vps_sub_layer_ordering_info_present_flag
    for _ in if ordering_for_all { 0 } else { sub_layers }..=sub_layers {
        bits.ue()?; // vps_max_dec_pic_buffering_minus1
        bits.ue()?; // vps_max_num_reorder_pics
        bits.ue()?; // vps_max_latency_increase_plus1
    }
    let max_layer_id = bits.read(6)?; // vps_max_layer_id
    let layer_sets = bits.ue()?; // vps_num_layer_sets_minus1
    bits.skip(
        usize::try_from(layer_sets)
            .ok()?
            .checked_mul(max_layer_id as usize + 1)?,
    )?;
    if bits.flag()? {
        // vps_timing_info_present_flag: HRD parameters follow, which this does not read.
        return None;
    }
    if !bits.flag()? {
        // vps_extension_flag unset: more layers with no extension to describe them.
        return Some(HevcLayers::Extra);
    }
    while !bits.at.is_multiple_of(8) {
        bits.skip(1)?; // vps_extension_alignment_bit_equal_to_one
    }
    if base_internal {
        skip_profile_tier_level(bits, false, sub_layers)?;
    }
    bits.skip(1)?; // splitting_flag
    let mask = bits.read(16)?; // scalability_mask_flag[0..16]
    Some(if mask & (1 << (15 - 3)) != 0 {
        HevcLayers::AuxiliaryAlpha
    } else {
        HevcLayers::Extra
    })
}

/// Skips `profile_tier_level(profile_present, max_sub_layers_minus1)` (ITU-T H.265 7.3.3).
pub(crate) fn skip_profile_tier_level(
    bits: &mut Bits<'_>,
    profile_present: bool,
    sub_layers: u32,
) -> Option<()> {
    // The general profile (88 bits) when present, and the general level.
    bits.skip(if profile_present { 88 } else { 0 } + 8)?;
    let mut present = Vec::new();
    for _ in 0..sub_layers {
        present.push((bits.flag()?, bits.flag()?));
    }
    if sub_layers > 0 {
        bits.skip(2 * (8 - sub_layers as usize))?;
    }
    for (profile, level) in present {
        bits.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 })?;
    }
    Some(())
}

/// The SPS NAL units (header included, still escaped) of a sample description.
fn sequence_parameter_sets(hevc: bool, extradata: &[u8]) -> Vec<&[u8]> {
    let mut units = listed_units(hevc, extradata);
    units.retain(|nal| is_sps(hevc, nal));
    units
}

fn listed_units(hevc: bool, extradata: &[u8]) -> Vec<&[u8]> {
    configuration_units(hevc, extradata).unwrap_or_else(|| annex_b_units(extradata))
}

fn is_sps(hevc: bool, nal: &[u8]) -> bool {
    match (hevc, nal) {
        (false, [header, ..]) => header & 0x1f == 7,
        // Type 33 at the base layer only: a higher layer's SPS is laid out differently.
        (true, [first, second, ..]) => {
            (first >> 1) & 0x3f == 33 && (first & 1) == 0 && second >> 3 == 0
        }
        _ => false,
    }
}

/// The parameter sets of an `avcC` box body: its SPS list, then its PPS list.
fn avcc_units(data: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let Some(&count) = data.get(5) else {
        return units;
    };
    let mut at = 6;
    for _ in 0..(count & 0x1f) {
        let Some((nal, next)) = length_prefixed(data, at) else {
            return units;
        };
        units.push(nal);
        at = next;
    }
    let Some(&count) = data.get(at) else {
        return units;
    };
    at += 1;
    for _ in 0..count {
        let Some((nal, next)) = length_prefixed(data, at) else {
            break;
        };
        units.push(nal);
        at = next;
    }
    units
}

pub(crate) fn hvcc_units(data: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let Some(&arrays) = data.get(22) else {
        return units;
    };
    let mut at = 23;
    for _ in 0..arrays {
        let Some(count) = data.get(at + 1..at + 3) else {
            break;
        };
        let count = u16::from_be_bytes([count[0], count[1]]);
        at += 3;
        for _ in 0..count {
            let Some((nal, next)) = length_prefixed(data, at) else {
                return units;
            };
            units.push(nal);
            at = next;
        }
    }
    units
}

/// The unit after a 16-bit length at `at`, and where the next length begins.
fn length_prefixed(data: &[u8], at: usize) -> Option<(&[u8], usize)> {
    let length = data.get(at..at + 2)?;
    let end = at + 2 + usize::from(u16::from_be_bytes([length[0], length[1]]));
    Some((data.get(at + 2..end)?, end))
}

pub(crate) fn annex_b_units(data: &[u8]) -> Vec<&[u8]> {
    let starts = (0..data.len().saturating_sub(2))
        .filter(|&at| data[at..at + 3] == [0, 0, 1])
        .map(|at| at + 3)
        .collect::<Vec<_>>();
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts.get(index + 1).map_or(data.len(), |next| next - 3);
            // A four-byte start code leaves its leading zero on the unit before.
            let mut unit = &data[start..end.max(start)];
            while let [rest @ .., 0] = unit {
                unit = rest;
            }
            unit
        })
        .filter(|unit| !unit.is_empty())
        .collect()
}

/// An H.264 SPS's coded size, crop offsets in luma samples and VUI (ITU-T H.264 7.3.2.1.1).
fn h264_sps(nal: &[u8]) -> Option<SequenceFacts> {
    let payload = unescape(nal.get(1..)?);
    let mut bits = Bits::new(&payload);
    let profile = bits.read(8)?;
    bits.skip(16)?; // constraint flags and level_idc
    bits.ue()?; // seq_parameter_set_id
    let (mut chroma_format, mut bit_depth_luma, mut bit_depth_chroma) = (1, 8, 8);
    if h264_profile_states_chroma(profile) {
        chroma_format = bits.ue()?;
        if chroma_format == 3 {
            bits.skip(1)?; // separate_colour_plane_flag
        }
        bit_depth_luma = bits.ue()?.saturating_add(8);
        bit_depth_chroma = bits.ue()?.saturating_add(8);
        bits.skip(1)?; // qpprime_y_zero_transform_bypass_flag
        if bits.flag()? {
            for list in 0..if chroma_format == 3 { 12 } else { 8 } {
                if bits.flag()? {
                    skip_scaling_list(&mut bits, if list < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    bits.ue()?; // log2_max_frame_num_minus4
    match bits.ue()? {
        0 => {
            bits.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            bits.skip(1)?; // delta_pic_order_always_zero_flag
            bits.se()?; // offset_for_non_ref_pic
            bits.se()?; // offset_for_top_to_bottom_field
            for _ in 0..bits.ue()?.min(255) {
                bits.se()?; // offset_for_ref_frame
            }
        }
        _ => {}
    }
    bits.ue()?; // max_num_ref_frames
    bits.skip(1)?; // gaps_in_frame_num_value_allowed_flag
    let width_in_mbs = bits.ue()?.saturating_add(1);
    let height_in_map_units = bits.ue()?.saturating_add(1);
    let frame_mbs_only = bits.flag()?;
    let coded_width = width_in_mbs.saturating_mul(16);
    let coded_height = height_in_map_units
        .saturating_mul(16)
        .saturating_mul(if frame_mbs_only { 1 } else { 2 });
    if !frame_mbs_only {
        bits.skip(1)?; // mb_adaptive_frame_field_flag
    }
    bits.skip(1)?; // direct_8x8_inference_flag
    let mut crop = CropWindow {
        coded_width,
        coded_height,
        ..CropWindow::default()
    };
    if bits.flag()? {
        let (left, right, top, bottom) = (bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?);
        // Crop units (7-19, 7-20): chroma samples, and field pairs in a stream that may code
        // fields.
        let (unit_x, unit_y) = crop_units(chroma_format);
        let unit_y = unit_y * if frame_mbs_only { 1 } else { 2 };
        crop.left = left.saturating_mul(unit_x);
        crop.right = right.saturating_mul(unit_x);
        crop.top = top.saturating_mul(unit_y);
        crop.bottom = bottom.saturating_mul(unit_y);
    }
    let vui = bits
        .flag()
        .filter(|present| *present)
        .and_then(|_| vui(&mut bits, None))
        .unwrap_or_default();
    Some(SequenceFacts {
        crop,
        chroma_format,
        bit_depth_luma,
        bit_depth_chroma,
        vui,
    })
}

/// Whether an SPS of `profile` carries `chroma_format_idc` and what follows it (ITU-T H.264
/// 7.3.2.1.1); 144 is the High 4:4:4 profile of the 2005 edition, which `FFmpeg` reads as well.
pub(crate) const fn h264_profile_states_chroma(profile: u32) -> bool {
    matches!(
        profile,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135 | 144
    )
}

/// `SubWidthC` and `SubHeightC` (H.264 Table 6-1, H.265 Table 6-1).
const fn crop_units(chroma_format: u32) -> (u32, u32) {
    match chroma_format {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    }
}

/// The leading fields of `vui_parameters()`, which H.264 (E.1.1) and HEVC (E.2.1) share: aspect
/// ratio, overscan, video signal type and chroma location. `reserved` is what `FFmpeg` takes a
/// chroma location type above 5 for.
fn vui(bits: &mut Bits<'_>, reserved: Option<ChromaLocation>) -> Option<Vui> {
    /// Table E-1: `aspect_ratio_idc` 1 to 16.
    const RATIOS: [(u32, u32); 16] = [
        (1, 1),
        (12, 11),
        (10, 11),
        (16, 11),
        (40, 33),
        (24, 11),
        (20, 11),
        (32, 11),
        (80, 33),
        (18, 11),
        (15, 11),
        (64, 33),
        (160, 99),
        (4, 3),
        (3, 2),
        (2, 1),
    ];
    let mut vui = Vui::default();
    if bits.flag()? {
        let ratio = match bits.read(8)? {
            255 => Some((bits.read(16)?, bits.read(16)?)),
            idc @ 1..=16 => RATIOS.get(idc as usize - 1).copied(),
            _ => None,
        };
        vui.sample_aspect_ratio = ratio
            .filter(|(num, den)| *num > 0 && *den > 0)
            .map(|(num, den)| SampleAspectRatio { num, den });
    }
    if bits.flag()? {
        bits.skip(1)?; // overscan_appropriate_flag
    }
    if bits.flag()? {
        bits.skip(3)?; // video_format
        let full = bits.flag()?;
        let code = |value: u32| u8::try_from(value).unwrap_or(2);
        let description = if bits.flag()? {
            Some([
                code(bits.read(8)?),
                code(bits.read(8)?),
                code(bits.read(8)?),
            ])
        } else {
            None
        };
        let [primaries, transfer, matrix] = description.unwrap_or([2, 2, 2]);
        vui.color = ColorMetadata::from_h273(primaries, transfer, matrix, Some(full));
        vui.signal = Some(VideoSignal {
            full_range: full,
            description,
        });
    }
    if bits.flag()? {
        let top = bits.ue()?;
        bits.ue()?; // chroma_sample_loc_type_bottom_field
        vui.chroma_location = match top {
            0 => Some(ChromaLocation::Left),
            1 => Some(ChromaLocation::Center),
            2 => Some(ChromaLocation::TopLeft),
            3..=5 => Some(ChromaLocation::Unspecified),
            _ => reserved,
        };
    }
    Some(vui)
}

/// Skips one `scaling_list()` of `size` coefficients.
pub(crate) fn skip_scaling_list(bits: &mut Bits<'_>, size: usize) -> Option<()> {
    let (mut last, mut next) = (8_i64, 8_i64);
    for _ in 0..size {
        if next != 0 {
            next = (last + bits.se()? + 256).rem_euclid(256);
        }
        if next != 0 {
            last = next;
        }
    }
    Some(())
}

/// An HEVC SPS's coded size, conformance window offsets in luma samples and VUI (ITU-T H.265
/// 7.3.2.2.1).
fn hevc_sps(nal: &[u8]) -> Option<SequenceFacts> {
    let payload = unescape(nal.get(2..)?);
    let mut bits = Bits::new(&payload);
    bits.skip(4)?; // sps_video_parameter_set_id
    let sub_layers = bits.read(3)?; // sps_max_sub_layers_minus1
    bits.skip(1)?; // sps_temporal_id_nesting_flag
    // profile_tier_level(1, sps_max_sub_layers_minus1): general profile and level, then sub-layers.
    bits.skip(96)?;
    let mut present = Vec::new();
    for _ in 0..sub_layers {
        present.push((bits.flag()?, bits.flag()?));
    }
    if sub_layers > 0 {
        bits.skip(2 * (8 - sub_layers as usize))?;
    }
    for (profile, level) in present {
        bits.skip(if profile { 88 } else { 0 } + if level { 8 } else { 0 })?;
    }
    bits.ue()?; // sps_seq_parameter_set_id
    let chroma_format = bits.ue()?;
    if chroma_format == 3 {
        bits.skip(1)?; // separate_colour_plane_flag
    }
    let coded_width = bits.ue()?;
    let coded_height = bits.ue()?;
    let mut crop = CropWindow {
        coded_width,
        coded_height,
        ..CropWindow::default()
    };
    if bits.flag()? {
        let (left, right, top, bottom) = (bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?);
        let (unit_x, unit_y) = crop_units(chroma_format);
        crop.left = left.saturating_mul(unit_x);
        crop.right = right.saturating_mul(unit_x);
        crop.top = top.saturating_mul(unit_y);
        crop.bottom = bottom.saturating_mul(unit_y);
    }
    let bit_depth_luma = bits.ue()?.saturating_add(8);
    let bit_depth_chroma = bits.ue()?.saturating_add(8);
    let vui = hevc_vui(&mut bits, sub_layers).unwrap_or_default();
    Some(SequenceFacts {
        crop,
        chroma_format,
        bit_depth_luma,
        bit_depth_chroma,
        vui,
    })
}

/// The HEVC SPS fields from `log2_max_pic_order_cnt_lsb_minus4` to the VUI, then the VUI.
fn hevc_vui(bits: &mut Bits<'_>, sub_layers: u32) -> Option<Vui> {
    // 0 to 12 (H.265 7.4.3.2.1).
    let poc_lsb_bits = bits.ue().filter(|value| *value <= 12)? + 4;
    let first = if bits.flag()? { 0 } else { sub_layers };
    for _ in first..=sub_layers {
        bits.ue()?; // sps_max_dec_pic_buffering_minus1
        bits.ue()?; // sps_max_num_reorder_pics
        bits.ue()?; // sps_max_latency_increase_plus1
    }
    for _ in 0..6 {
        // Coding and transform block sizes, transform hierarchy depths.
        bits.ue()?;
    }
    if bits.flag()? && bits.flag()? {
        skip_hevc_scaling_lists(bits)?;
    }
    bits.skip(2)?; // amp_enabled_flag, sample_adaptive_offset_enabled_flag
    if bits.flag()? {
        bits.skip(8)?; // PCM sample bit depths
        bits.ue()?; // log2_min_pcm_luma_coding_block_size_minus3
        bits.ue()?; // log2_diff_max_min_pcm_luma_coding_block_size
        bits.skip(1)?; // pcm_loop_filter_disabled_flag
    }
    skip_short_term_ref_pic_sets(bits)?;
    if bits.flag()? {
        for _ in 0..bits.ue()?.min(32) {
            bits.skip(poc_lsb_bits as usize)?; // lt_ref_pic_poc_lsb_sps
            bits.skip(1)?; // used_by_curr_pic_lt_sps_flag
        }
    }
    bits.skip(2)?; // sps_temporal_mvp_enabled_flag, strong_intra_smoothing_enabled_flag
    if !bits.flag()? {
        return Some(Vui::default());
    }
    vui(bits, Some(ChromaLocation::Unspecified))
}

/// Skips `scaling_list_data()` (H.265 7.3.4).
fn skip_hevc_scaling_lists(bits: &mut Bits<'_>) -> Option<()> {
    for size in 0..4_u32 {
        let step = if size == 3 { 3 } else { 1 };
        for _ in (0..6).step_by(step) {
            if bits.flag()? {
                let coefficients = 64.min(1 << (4 + (size << 1)));
                if size > 1 {
                    bits.se()?; // scaling_list_dc_coef_minus8
                }
                for _ in 0..coefficients {
                    bits.se()?; // scaling_list_delta_coef
                }
            } else {
                bits.ue()?; // scaling_list_pred_matrix_id_delta
            }
        }
    }
    Some(())
}

/// Skips the SPS's `st_ref_pic_set()` list (H.265 7.3.7), which predicts sets from earlier ones.
fn skip_short_term_ref_pic_sets(bits: &mut Bits<'_>) -> Option<()> {
    let count = bits.ue()?;
    if count > 64 {
        return None;
    }
    let mut set: Vec<i64> = Vec::new();
    for index in 0..count {
        let predicted = index != 0 && bits.flag()?;
        if predicted {
            let sign = if bits.flag()? { -1 } else { 1 };
            let delta_rps = sign * (i64::from(bits.ue()?) + 1);
            let mut predicted_set = Vec::with_capacity(set.len() + 1);
            for delta in set.into_iter().chain([0]) {
                let used = bits.flag()?;
                let kept = used || bits.flag()?;
                if kept && delta + delta_rps != 0 {
                    predicted_set.push(delta + delta_rps);
                }
            }
            predicted_set.sort_by_key(|delta| (*delta > 0, delta.abs()));
            set = predicted_set;
        } else {
            let negative = bits.ue()?;
            let positive = bits.ue()?;
            negative
                .checked_add(positive)
                .filter(|total| *total <= 32)?;
            set = Vec::new();
            for (pictures, sign) in [(negative, -1), (positive, 1)] {
                let mut delta = 0;
                for _ in 0..pictures {
                    delta += sign * (i64::from(bits.ue()?) + 1);
                    bits.skip(1)?;
                    set.push(delta);
                }
            }
        }
    }
    Some(())
}

/// The picture format a VP9 key frame or intra-only frame declares in its uncompressed header
/// (VP9 bitstream 6.2).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Vp9Format {
    /// The profile, 0 to 3.
    pub profile: u8,
    /// Bits per sample: 8 for profiles 0 and 1, 10 or 12 for profiles 2 and 3.
    pub bit_depth: u8,
    /// `subsampling_x` and `subsampling_y`: `(true, true)` is 4:2:0, `(true, false)` 4:2:2.
    pub subsampling: (bool, bool),
    /// `color_space` (VP9 7.2.2): 1 BT.601, 2 BT.709, 3 SMPTE 170, 4 SMPTE 240, 5 BT.2020, 7 RGB.
    pub color_space: u8,
    /// `color_range`: full range when set.
    pub full_range: bool,
    /// Frame width in luma samples.
    pub width: u32,
    /// Frame height in luma samples.
    pub height: u32,
}

impl Vp9Format {
    /// The color the header names. `color_space` stands for a whole recommendation, so BT.601 and
    /// BT.2020 name their primaries too.
    #[must_use]
    pub fn color(&self) -> Option<ColorMetadata> {
        let matrix = self.matrix_code();
        let primaries = if matches!(matrix, 6 | 9) { matrix } else { 2 };
        ColorMetadata::from_h273(primaries, 2, matrix, Some(self.full_range))
    }

    const fn matrix_code(&self) -> u8 {
        match self.color_space {
            1 | 3 => 6,
            2 => 1,
            4 => 7,
            5 => 9,
            7 => 0,
            _ => 2,
        }
    }

    /// A `vpcC` body (VP Codec ISO Media File Format Binding 2.2, version 1) for a stream of
    /// this format. The color codes are `color`'s when the container declares one, else what
    /// `color_space` implies, and the level is the lowest whose picture size holds the frame.
    #[must_use]
    pub fn vpcc_record(&self, color: Option<ColorMetadata>) -> [u8; 12] {
        use alpha2_media::{ColorMatrix, ColorPrimaries, TransferFunction};
        let (primaries, transfer, matrix) = match color {
            Some(color) => (
                match color.primaries {
                    ColorPrimaries::Bt601 => 6,
                    ColorPrimaries::Bt709 => 1,
                    ColorPrimaries::Bt2020 => 9,
                    ColorPrimaries::DisplayP3 => 12,
                },
                match color.transfer {
                    TransferFunction::Bt709 => 1,
                    TransferFunction::Srgb => 13,
                    TransferFunction::Pq => 16,
                    TransferFunction::Hlg => 18,
                },
                match color.matrix {
                    ColorMatrix::Bt601 => 6,
                    ColorMatrix::Bt709 => 1,
                    ColorMatrix::Bt2020Ncl => 9,
                    ColorMatrix::Rgb => 0,
                },
            ),
            None => (2, 2, self.matrix_code()),
        };
        // 0 and 1 are both 4:2:0 (1 sited with luma); 4:4:0 has no code.
        let chroma = match self.subsampling {
            (true, true) => 1,
            (true, false) => 2,
            (false, _) => 3,
        };
        // VP9 Annex A: the largest luma picture size of each level.
        let samples = u64::from(self.width) * u64::from(self.height);
        let level = [
            (36_864, 10),
            (73_728, 11),
            (122_880, 20),
            (245_760, 21),
            (552_960, 30),
            (983_040, 31),
            (2_228_224, 40),
            (8_912_896, 50),
            (35_651_584, 60),
        ]
        .iter()
        .find(|(size, _)| samples <= *size)
        .map_or(62, |(_, level)| *level);
        [
            1,
            0,
            0,
            0,
            self.profile,
            level,
            (self.bit_depth << 4) | (chroma << 1) | u8::from(self.full_range),
            primaries,
            transfer,
            matrix,
            0,
            0,
        ]
    }
}

/// The format a VP9 frame's uncompressed header declares. `None` for a frame without a color
/// config (an inter frame, or one that shows an existing frame) or a header that does not parse.
/// Intra-only frames of profile 0 carry no color config and are 8-bit 4:2:0 BT.601.
#[must_use]
pub fn vp9_format(frame: &[u8]) -> Option<Vp9Format> {
    const SYNC_CODE: u32 = 0x49_83_42;
    const CS_RGB: u8 = 7;
    let mut bits = Bits::new(frame);
    if bits.read(2)? != 2 {
        return None;
    }
    let low = bits.read(1)?;
    let profile = u8::try_from((bits.read(1)? << 1) | low).ok()?;
    if profile == 3 {
        bits.skip(1)?;
    }
    if bits.flag()? {
        return None;
    }
    let key_frame = !bits.flag()?;
    let show_frame = bits.flag()?;
    let error_resilient = bits.flag()?;
    let mut format = Vp9Format {
        profile,
        bit_depth: 8,
        subsampling: (true, true),
        color_space: 1,
        full_range: false,
        width: 0,
        height: 0,
    };
    let intra_only = if key_frame {
        false
    } else {
        let intra_only = !show_frame && bits.flag()?;
        if !error_resilient {
            bits.skip(2)?;
        }
        if !intra_only {
            return None;
        }
        true
    };
    if bits.read(24)? != SYNC_CODE {
        return None;
    }
    if !intra_only || profile > 0 {
        if profile >= 2 {
            format.bit_depth = if bits.flag()? { 12 } else { 10 };
        }
        format.color_space = u8::try_from(bits.read(3)?).ok()?;
        let four_four_four = profile == 1 || profile == 3;
        if format.color_space == CS_RGB {
            format.full_range = true;
            if four_four_four {
                format.subsampling = (false, false);
                bits.skip(1)?;
            }
        } else {
            format.full_range = bits.flag()?;
            if four_four_four {
                format.subsampling = (bits.flag()?, bits.flag()?);
                bits.skip(1)?;
            }
        }
    }
    if intra_only {
        bits.skip(8)?; // refresh_frame_flags
    }
    format.width = bits.read(16)? + 1;
    format.height = bits.read(16)? + 1;
    Some(format)
}

/// The first `OBU_SEQUENCE_HEADER` in `data`, whole and its payload.
#[must_use]
pub fn av1_sequence_header(mut data: &[u8]) -> Option<(&[u8], &[u8])> {
    const OBU_SEQUENCE_HEADER: u8 = 1;
    while let Some(&header) = data.first() {
        let mut at = 1 + usize::from(header & 4 != 0);
        let size = if header & 2 != 0 {
            let (size, length) = leb128(data.get(at..)?)?;
            at += length;
            size
        } else {
            data.len().checked_sub(at)?
        };
        let obu = data.get(..at.checked_add(size)?)?;
        if (header >> 3) & 0xf == OBU_SEQUENCE_HEADER {
            return Some((obu, &obu[at..]));
        }
        data = &data[obu.len()..];
    }
    None
}

/// A `leb128()` value (AV1 4.10.5) and the bytes it took.
fn leb128(data: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0_u64;
    for (index, &byte) in data.iter().take(8).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((usize::try_from(value).ok()?, index + 1));
        }
    }
    None
}

/// What a sequence header declares that `av1C` repeats: `seq_profile`, `seq_level_idx[0]`,
/// `seq_tier[0]` and the color config.
#[expect(clippy::struct_excessive_bools, reason = "the header's one-bit fields")]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Av1Sequence {
    /// `seq_profile`.
    pub profile: u8,
    /// `seq_level_idx[0]`.
    pub level: u8,
    /// `seq_tier[0]`.
    pub tier: bool,
    /// `high_bitdepth`: 10 or 12 bits per sample.
    pub high_bitdepth: bool,
    /// `twelve_bit`.
    pub twelve_bit: bool,
    /// `mono_chrome`.
    pub monochrome: bool,
    /// `subsampling_x`.
    pub subsampling_x: bool,
    /// `subsampling_y`.
    pub subsampling_y: bool,
    /// `chroma_sample_position`; 0 when unknown or not 4:2:0.
    pub chroma_sample_position: u8,
    /// The color the color config declares. It always states a range.
    pub color: Option<ColorMetadata>,
}

impl Av1Sequence {
    /// Bits per sample.
    #[must_use]
    pub const fn bit_depth(&self) -> u8 {
        av1_bit_depth(self.high_bitdepth, self.twelve_bit)
    }

    /// The siting `chroma_sample_position` names (AV1 6.4.2).
    #[must_use]
    pub const fn chroma_location(&self) -> ChromaLocation {
        match self.chroma_sample_position {
            1 => ChromaLocation::Left,
            2 => ChromaLocation::TopLeft,
            _ => ChromaLocation::Unspecified,
        }
    }

    /// The fields of a `sequence_header_obu()` payload (AV1 5.5).
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        let mut bits = Bits::new(payload);
        let mut sequence = Self {
            profile: u8::try_from(bits.read(3)?).ok()?,
            ..Self::default()
        };
        bits.read(1)?; // still_picture
        let reduced = bits.flag()?;
        let mut frame_id_numbers = false;
        if reduced {
            sequence.level = u8::try_from(bits.read(5)?).ok()?;
        } else {
            let mut buffer_delay_length = 0;
            let mut decoder_model = false;
            if bits.flag()? {
                // timing_info()
                bits.read(32)?;
                bits.read(32)?;
                if bits.flag()? {
                    bits.uvlc()?;
                }
                decoder_model = bits.flag()?;
                if decoder_model {
                    buffer_delay_length = bits.read(5)? + 1;
                    bits.read(32)?;
                    bits.read(10)?;
                }
            }
            let display_delay = bits.flag()?;
            let operating_points = bits.read(5)? + 1;
            for point in 0..operating_points {
                bits.read(12)?; // operating_point_idc
                let level = u8::try_from(bits.read(5)?).ok()?;
                let tier = level > 7 && bits.flag()?;
                if point == 0 {
                    sequence.level = level;
                    sequence.tier = tier;
                }
                if decoder_model && bits.flag()? {
                    bits.read(buffer_delay_length)?;
                    bits.read(buffer_delay_length)?;
                    bits.read(1)?;
                }
                if display_delay && bits.flag()? {
                    bits.read(4)?;
                }
            }
        }
        let width_bits = bits.read(4)? + 1;
        let height_bits = bits.read(4)? + 1;
        bits.read(width_bits)?;
        bits.read(height_bits)?;
        if !reduced {
            frame_id_numbers = bits.flag()?;
        }
        if frame_id_numbers {
            bits.read(7)?;
        }
        bits.read(3)?; // 128x128 superblocks, filter intra, intra edge filter
        if !reduced {
            bits.read(4)?; // interintra and masked compound, warped motion, dual filter
            let order_hint = bits.flag()?;
            if order_hint {
                bits.read(2)?;
            }
            // seq_force_screen_content_tools is SELECT_SCREEN_CONTENT_TOOLS when chosen.
            let screen_content = bits.flag()? || bits.flag()?;
            if screen_content && !bits.flag()? {
                bits.read(1)?;
            }
            if order_hint {
                bits.read(3)?;
            }
        }
        bits.read(3)?; // superres, CDEF, loop restoration
        sequence.color_config(&mut bits)?;
        Some(sequence)
    }

    /// `color_config()` (AV1 5.5.2).
    fn color_config(&mut self, bits: &mut Bits<'_>) -> Option<()> {
        self.high_bitdepth = bits.flag()?;
        self.twelve_bit = self.profile == 2 && self.high_bitdepth && bits.flag()?;
        self.monochrome = self.profile != 1 && bits.flag()?;
        let (mut primaries, mut transfer, mut matrix) = (2, 2, 2);
        if bits.flag()? {
            let mut code = || u8::try_from(bits.read(8)?).ok();
            (primaries, transfer, matrix) = (code()?, code()?, code()?);
        }
        let color = |full| ColorMetadata::from_h273(primaries, transfer, matrix, Some(full));
        if self.monochrome {
            self.color = color(bits.flag()?);
            self.subsampling_x = true;
            self.subsampling_y = true;
            return Some(());
        }
        // BT.709 primaries, sRGB transfer and the identity matrix: 4:4:4, full range.
        if (primaries, transfer, matrix) == (1, 13, 0) {
            self.color = color(true);
            return Some(());
        }
        self.color = color(bits.flag()?);
        (self.subsampling_x, self.subsampling_y) = match self.profile {
            0 => (true, true),
            1 => (false, false),
            _ if self.twelve_bit => {
                let x = bits.flag()?;
                (x, x && bits.flag()?)
            }
            _ => (true, false),
        };
        if self.subsampling_x && self.subsampling_y {
            self.chroma_sample_position = u8::try_from(bits.read(2)?).ok()?;
        }
        Some(())
    }
}

pub(crate) fn unescape(escaped: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(escaped.len());
    let mut zeros = 0;
    for &byte in escaped {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        payload.push(byte);
    }
    payload
}

/// A most-significant-bit-first reader over an unescaped payload.
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    pub fn flag(&mut self) -> Option<bool> {
        let byte = *self.data.get(self.at / 8)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(bit == 1)
    }

    pub fn read(&mut self, count: u32) -> Option<u32> {
        (0..count).try_fold(0, |value, _| Some((value << 1) | u32::from(self.flag()?)))
    }

    pub fn skip(&mut self, count: usize) -> Option<()> {
        let end = self.at.checked_add(count)?;
        (end <= self.data.len() * 8).then(|| self.at = end)
    }

    /// An unsigned Exp-Golomb value (9.1).
    pub fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1_u32 << zeros) - 1 + self.read(zeros)?)
    }

    /// A signed Exp-Golomb value (9.1.1).
    pub fn se(&mut self) -> Option<i64> {
        let code = i64::from(self.ue()?);
        Some(if code % 2 == 1 {
            (code + 1) / 2
        } else {
            -(code / 2)
        })
    }

    /// A `uvlc()` value (AV1 4.10.3).
    fn uvlc(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros >= 32 {
                return Some(u32::MAX);
            }
        }
        Some(self.read(zeros)? + ((1_u32 << zeros) - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HeaderCodec, HevcLayers, ParameterSetCodec, SequenceFacts, StreamFacts, Vp9Format,
        avc_decoder_config, crop_window, hevc_decoder_config, hevc_layers, hevc_nal_length_size,
        hvcc_units, is_sps, leading_crop, length_prefixed_units, lists_several_sequences,
        packet_leading_crop, sequence_facts, sequence_facts_in_use, stream_facts, vp9_format,
    };
    use alpha2_media::{ChromaLocation, ColorMetadata, Rect, SampleAspectRatio};

    fn picture(x: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y: 0,
            width,
            height,
        }
    }

    /// The VPS of `tests/corpus/hevc-alpha.mov` (`hevc_videotoolbox` with `-alpha_quality`): two
    /// layers, the second auxiliary.
    const ALPHA_VPS: [u8; 41] = [
        0x40, 0x01, 0x0c, 0x11, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0xb0, 0x00, 0x00,
        0x03, 0x00, 0x00, 0x03, 0x00, 0x1e, 0x17, 0x06, 0xff, 0x1e, 0x08, 0x00, 0x08, 0x30, 0x28,
        0x53, 0x80, 0x50, 0x00, 0x30, 0x50, 0x0c, 0x23, 0xf1, 0x7a, 0x40,
    ];

    #[test]
    fn the_nal_length_size_is_read_from_an_hvcc_record_only() {
        let mut record = vec![1; 23];
        record[21] = 0xff;
        assert_eq!(hevc_nal_length_size(&record), Some(4));
        record[21] = 0xfd;
        assert_eq!(hevc_nal_length_size(&record), Some(2));
        record[0] = 0;
        assert_eq!(hevc_nal_length_size(&record), Some(2));
        assert_eq!(hevc_nal_length_size(&record[..22]), None);
        let annex_b = [&[0, 0, 0, 1, 0x40, 0x01][..], &[0; 20]].concat();
        assert_eq!(hevc_nal_length_size(&annex_b), None);
        assert_eq!(hevc_nal_length_size(&annex_b[1..]), None);
    }

    fn start_coded(nal: &[u8]) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 1];
        data.extend_from_slice(nal);
        data
    }

    #[test]
    fn hevc_alpha_is_detected_from_its_vps() {
        assert_eq!(
            hevc_layers(&start_coded(&ALPHA_VPS)),
            Some(HevcLayers::AuxiliaryAlpha)
        );
        // The same VPS with one layer is the base alone.
        let mut single = ALPHA_VPS;
        single[3] &= 0x0f;
        assert_eq!(hevc_layers(&start_coded(&single)), Some(HevcLayers::Single));
        // Two layers with no auxiliary picture (MV-HEVC views): byte 25 holds
        // scalability_mask_flag[1] (0x20, multiview) and [3] (0x08, auxiliary).
        let mut views = ALPHA_VPS;
        views[25] = 0x20;
        assert_eq!(hevc_layers(&start_coded(&views)), Some(HevcLayers::Extra));
        assert_eq!(hevc_layers(&[1, 2, 3]), None);
    }

    /// The corpus's 128x96 H.264 SPS (High, 4:2:0, frames only) with
    /// `window` from the ninth byte on.
    fn h264_sps(window: &[u8]) -> Vec<u8> {
        let mut sps = vec![0x67, 0x64, 0x00, 0x0a, 0xac, 0xd9, 0x42, 0x0d];
        sps.extend_from_slice(window);
        sps.extend_from_slice(&[
            0x16, 0xa0, 0x20, 0x20, 0x28, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01,
            0xe0, 0x78, 0x91, 0x2c, 0xb0,
        ]);
        sps
    }

    /// The corpus's 64x48 HEVC SPS (Main) with `window` as its conformance window.
    fn hevc_sps(window: &[u8]) -> Vec<u8> {
        let mut sps = vec![
            0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00,
            0x00, 0x03, 0x00, 0x1e, 0xa0, 0x20, 0x83,
        ];
        sps.extend_from_slice(window);
        sps.extend_from_slice(&[
            0x59, 0x59, 0xae, 0x4c, 0xaf, 0x01, 0x69, 0x6c, 0x20, 0x00, 0x00, 0x03, 0x00, 0x20,
            0x00, 0x00, 0x03, 0x03, 0xc1,
        ]);
        sps
    }

    fn avcc(sps: &[u8]) -> Vec<u8> {
        let mut data = vec![1, 0x64, 0x00, 0x0a, 0xff, 0xe1];
        data.extend_from_slice(&u16::try_from(sps.len()).unwrap().to_be_bytes());
        data.extend_from_slice(sps);
        // One PPS after it, as every `avcC` carries.
        data.extend_from_slice(&[1, 0, 4, 0x68, 0xeb, 0xe3, 0xcb]);
        data
    }

    fn hvcc(sps: &[u8]) -> Vec<u8> {
        let mut data = vec![1];
        data.extend_from_slice(&[0; 21]);
        // Two arrays: a stand-in VPS, then the SPS.
        data.extend_from_slice(&[2, 32, 0, 1, 0, 2, 0x40, 0x01, 33, 0, 1]);
        data.extend_from_slice(&u16::try_from(sps.len()).unwrap().to_be_bytes());
        data.extend_from_slice(sps);
        data
    }

    fn annex_b(sps: &[u8]) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 1];
        data.extend_from_slice(sps);
        data.extend_from_slice(&[0, 0, 1, 0x68, 0xeb, 0xe3, 0xcb]);
        data
    }

    #[test]
    fn an_h264_sps_reports_the_columns_and_rows_it_crops_on_the_left_and_top() {
        for (window, expected) in [
            (&[0xb0][..], (0, 0)),
            (&[0xcb, 0xf0], (8, 0)),
            (&[0xf2, 0xf0], (0, 8)),
            (&[0xe5, 0xf0], (0, 0)),
            (&[0xf9, 0x30], (0, 0)),
        ] {
            let sps = h264_sps(window);
            for extradata in [avcc(&sps), annex_b(&sps)] {
                assert_eq!(
                    leading_crop(ParameterSetCodec::H264, &extradata),
                    Some(expected),
                    "{window:02x?}"
                );
            }
        }
    }

    #[test]
    fn an_hevc_sps_reports_the_columns_and_rows_its_window_takes_on_the_left_and_top() {
        for (window, expected) in [
            (&[0x16][..], (0, 0)),
            (&[0x19, 0x7e], (8, 0)),
            (&[0x1e, 0x5e], (0, 8)),
            (&[0x1c, 0xbe], (0, 0)),
            (&[0x1f, 0x2e], (0, 0)),
        ] {
            let sps = hevc_sps(window);
            for extradata in [hvcc(&sps), annex_b(&sps)] {
                assert_eq!(
                    leading_crop(ParameterSetCodec::Hevc, &extradata),
                    Some(expected),
                    "{window:02x?}"
                );
            }
        }
    }

    fn with_length(size: usize, unit: &[u8]) -> Vec<u8> {
        let mut data = unit.len().to_be_bytes()[8 - size..].to_vec();
        data.extend_from_slice(unit);
        data
    }

    #[test]
    fn a_packets_leading_crop_is_read_from_the_parameter_sets_ahead_of_its_slices() {
        let (cropped, plain) = (h264_sps(&[0xcb, 0xf0]), h264_sps(&[0xb0]));
        let (hevc_cropped, hevc_plain) = (hevc_sps(&[0x19, 0x7e]), hevc_sps(&[0x16]));
        for (codec, record, delimiter, cropped, plain, slice) in [
            (
                ParameterSetCodec::H264,
                avcc(&plain),
                [0x09, 0xf0],
                &cropped,
                &plain,
                [0x65, 0x88],
            ),
            (
                ParameterSetCodec::Hevc,
                hvcc(&hevc_plain),
                [0x46, 0x01],
                &hevc_cropped,
                &hevc_plain,
                [0x26, 0x01],
            ),
        ] {
            for length_size in [None, Some(1), Some(2), Some(4)] {
                let mut extradata = record.clone();
                if let Some(size) = length_size {
                    let at = if codec == ParameterSetCodec::H264 {
                        4
                    } else {
                        21
                    };
                    extradata[at] = 0xfc | u8::try_from(size - 1).unwrap();
                } else {
                    extradata = annex_b(plain);
                }
                let packet = |units: &[&[u8]]| {
                    units
                        .iter()
                        .flat_map(|unit| {
                            length_size
                                .map_or_else(|| start_coded(unit), |size| with_length(size, unit))
                        })
                        .collect::<Vec<_>>()
                };
                let crop = |units: &[&[u8]]| packet_leading_crop(codec, &extradata, &packet(units));
                let name = format!("{codec:?}, {length_size:?}");
                assert_eq!(crop(&[&delimiter, cropped, &slice]), Some((8, 0)), "{name}");
                assert_eq!(crop(&[&delimiter, plain, &slice]), Some((0, 0)), "{name}");
                assert_eq!(crop(&[plain, cropped, &slice]), Some((8, 0)), "{name}");
                assert_eq!(crop(&[&delimiter, &slice]), None, "{name}");
                assert_eq!(crop(&[&slice, cropped]), None, "{name}");
                assert_eq!(crop(&[&cropped[..9], &slice]), None, "{name}");
                assert_eq!(crop(&[]), None, "{name}");
            }
        }
    }

    #[test]
    fn a_length_past_the_packet_ends_the_search_for_parameter_sets() {
        let sps = h264_sps(&[0xcb, 0xf0]);
        let mut packet = with_length(4, &sps);
        packet.truncate(packet.len() - 1);
        let record = avcc(&h264_sps(&[0xb0]));
        assert_eq!(
            packet_leading_crop(ParameterSetCodec::H264, &record, &packet),
            None
        );
        let huge = [0xff; 6];
        assert_eq!(
            packet_leading_crop(ParameterSetCodec::H264, &record, &huge),
            None
        );
    }

    #[test]
    fn the_whole_crop_window_is_read_from_the_corpus() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        for (name, expected) in [
            ("h264-bt709-crop-left.mp4", (8, 0, 0, 0)),
            ("h264-bt709-crop-bottom.mp4", (0, 0, 0, 6)),
            ("h264-padded.mp4", (0, 0, 0, 12)),
            ("hevc-padded.mp4", (0, 0, 0, 4)),
        ] {
            let file = std::fs::read(corpus.join(name)).expect(name);
            let hevc = name.starts_with("hevc");
            let tag: &[u8] = if hevc { b"hvcC" } else { b"avcC" };
            let at = file
                .windows(4)
                .position(|window| window == tag)
                .expect("decoder configuration");
            let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
            let record = &file[at + 4..at - 4 + size];
            let codec = if hevc {
                ParameterSetCodec::Hevc
            } else {
                ParameterSetCodec::H264
            };
            let crop = crop_window(codec, record).expect(name);
            assert_eq!(
                (crop.left, crop.right, crop.top, crop.bottom),
                expected,
                "{name}"
            );
            let visible = crop.visible().expect("a visible area");
            let probed = match name {
                "h264-bt709-crop-left.mp4" => (120, 96),
                "h264-bt709-crop-bottom.mp4" => (128, 90),
                _ => (320, 180),
            };
            assert_eq!((visible.width, visible.height), probed, "{name}");
        }
    }

    #[test]
    fn the_vui_aspect_color_and_chroma_siting_are_read_from_the_corpus() {
        use alpha2_media::{ChromaLocation, ColorMetadata, SampleAspectRatio};

        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let hlg = ColorMetadata::from_h273(9, 18, 9, Some(false));
        let bt709 = ColorMetadata::from_h273(1, 1, 1, Some(false));
        let range_only = ColorMetadata::from_h273(2, 2, 2, Some(false));
        let facts_of = |name: &str| {
            let file = std::fs::read(corpus.join(name)).expect(name);
            let hevc = name.starts_with("hevc");
            let tag: &[u8] = if hevc { b"hvcC" } else { b"avcC" };
            let at = file
                .windows(4)
                .position(|window| window == tag)
                .expect("decoder configuration");
            let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
            let codec = if hevc {
                ParameterSetCodec::Hevc
            } else {
                ParameterSetCodec::H264
            };
            sequence_facts(codec, &file[at + 4..at - 4 + size]).expect(name)
        };
        // As ffprobe reports them.
        for (name, ratio, color, chroma) in [
            (
                "h264-bt709-vui-sar.mp4",
                (4, 3),
                bt709,
                ChromaLocation::Left,
            ),
            (
                "hevc-topleft.mp4",
                (1, 1),
                range_only,
                ChromaLocation::TopLeft,
            ),
            ("hevc-hvc1.mp4", (1, 1), range_only, ChromaLocation::TopLeft),
            ("hdr-hlg.mp4", (1, 1), hlg, ChromaLocation::Left),
            ("hevc-padded.mp4", (1, 1), bt709, ChromaLocation::Left),
            ("h264-high10.mp4", (1, 1), None, ChromaLocation::Left),
        ] {
            let facts = facts_of(name);
            let (num, den) = ratio;
            assert_eq!(
                facts
                    .vui
                    .sample_aspect_ratio
                    .unwrap_or(SampleAspectRatio { num: 1, den: 1 }),
                SampleAspectRatio { num, den },
                "{name}"
            );
            assert_eq!(facts.vui.color, color, "{name}");
            assert_eq!(facts.chroma_location(), Some(chroma), "{name}");
        }
        for (name, description) in [
            ("h264-bt709-transcode.mp4", Some([1, 1, 1])),
            ("h264-bt709-transcode-vui-bt601.mp4", Some([6, 6, 6])),
        ] {
            assert_eq!(
                facts_of(name).vui.signal,
                Some(super::VideoSignal {
                    full_range: false,
                    description
                }),
                "{name}"
            );
        }
        assert_eq!(facts_of("h264-high10.mp4").vui.signal, None);
    }

    /// The configuration record after `tag` in a corpus file.
    fn record(name: &str, tag: &[u8]) -> Vec<u8> {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let file = std::fs::read(corpus.join(name)).expect(name);
        let at = file
            .windows(4)
            .position(|window| window == tag)
            .expect("decoder configuration");
        let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
        file[at + 4..at - 4 + size].to_vec()
    }

    /// Parameter sets with start codes, as an encoder emits them.
    fn annex_b_of(units: &[&[u8]]) -> Vec<u8> {
        units
            .iter()
            .flat_map(|unit| [&[0, 0, 0, 1][..], unit].concat())
            .collect()
    }

    #[test]
    fn decoder_configurations_are_rebuilt_from_annex_b_parameter_sets() {
        let avcc = record("h264-bt709-copy.mp4", b"avcC");
        let units = super::avcc_units(&avcc);
        let built = avc_decoder_config(&annex_b_of(&units)).expect("avcC");
        assert_eq!(built, avcc);
        let hvcc = record("hevc-hvc1.mp4", b"hvcC");
        let built = hevc_decoder_config(&annex_b_of(&super::hvcc_units(&hvcc))).expect("hvcC");
        // Equal but for what the encoder may declare beyond the parameter sets: spatial
        // segmentation, parallelism, frame rate and its SEI array.
        assert_eq!(built[..13], hvcc[..13]);
        assert_eq!(built[16..19], hvcc[16..19]);
        assert_eq!(built[21] & 0x3f, hvcc[21] & 0x3f);
        let parameter_sets = |record: &[u8]| {
            super::hvcc_units(record)
                .into_iter()
                .filter(|unit| matches!((unit[0] >> 1) & 0x3f, 32..=34))
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>()
        };
        assert_eq!(parameter_sets(&built), parameter_sets(&hvcc));
        assert_eq!(built[22], 3);
        assert_eq!(
            length_prefixed_units(&[0, 0, 0, 1, 0x65, 9, 0, 0, 1, 0x41, 7]),
            [0, 0, 0, 2, 0x65, 9, 0, 0, 0, 2, 0x41, 7]
        );
    }

    #[test]
    fn a_description_without_a_readable_sps_reports_nothing() {
        assert_eq!(leading_crop(ParameterSetCodec::H264, &[]), None);
        // Cut short inside the crop window.
        let mut truncated = h264_sps(&[0xcb, 0xf0]);
        truncated.truncate(9);
        assert_eq!(
            leading_crop(ParameterSetCodec::H264, &avcc(&truncated)),
            None
        );
    }

    /// MSB-first bytes of a string of `0` and `1`, zero-padded to whole bytes.
    fn packed(bits: &str) -> Vec<u8> {
        let bits = bits.bytes().filter(|bit| *bit != b' ').collect::<Vec<_>>();
        bits.chunks(8)
            .map(|chunk| {
                (0..8).fold(0_u8, |byte, at| {
                    (byte << 1) | u8::from(chunk.get(at) == Some(&b'1'))
                })
            })
            .collect()
    }

    const VP9_SYNC: &str = "01001001 10000011 01000010";

    /// 16-bit `frame_width_minus_1` and `frame_height_minus_1` of a 128x96 frame.
    const SIZE_128X96: &str = "00000000 01111111 00000000 01011111";

    fn vp9(profile: u8, bit_depth: u8, subsampling: (bool, bool), color_space: u8) -> Vp9Format {
        Vp9Format {
            profile,
            bit_depth,
            subsampling,
            color_space,
            full_range: color_space == 7,
            width: 128,
            height: 96,
        }
    }

    #[test]
    fn vp9_keyframes_declare_their_format() {
        // The first bytes of the key frames of `tests/corpus/vp9.webm` and `vp9-color.webm`.
        let corpus = vp9_format(&[0x82, 0x49, 0x83, 0x42, 0x00, 0x07, 0xf0, 0x05, 0xf6]);
        assert_eq!(corpus, Some(vp9(0, 8, (true, true), 0)));
        let color = vp9_format(&[0x82, 0x49, 0x83, 0x42, 0x40, 0x0f, 0xf0, 0x03, 0xf6]);
        assert_eq!(
            color,
            Some(Vp9Format {
                color_space: 2,
                width: 256,
                height: 64,
                ..vp9(0, 8, (true, true), 2)
            })
        );
        // Profile 2 at 10 and 12 bits, BT.2020, full range.
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 0 1 0 0 1 0 {VP9_SYNC} 0 101 1 {SIZE_128X96}"
            ))),
            Some(Vp9Format {
                full_range: true,
                ..vp9(2, 10, (true, true), 5)
            })
        );
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 0 1 0 0 1 0 {VP9_SYNC} 1 010 0 {SIZE_128X96}"
            ))),
            Some(vp9(2, 12, (true, true), 2))
        );
        // Profile 1 4:2:2, then profile 3 (a reserved bit after the profile) 12-bit RGB 4:4:4.
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 1 0 0 0 1 0 {VP9_SYNC} 010 0 1 0 0 {SIZE_128X96}"
            ))),
            Some(vp9(1, 8, (true, false), 2))
        );
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 1 1 0 0 0 1 0 {VP9_SYNC} 1 111 0 {SIZE_128X96}"
            ))),
            Some(vp9(3, 12, (false, false), 7))
        );
    }

    #[test]
    fn vp9_intra_only_frames_declare_their_format() {
        // Not shown, not error resilient, intra-only, two bits of reset_frame_context, then the
        // color config of profiles above 0 and eight bits of refresh_frame_flags.
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 0 1 0 1 0 0 1 00 {VP9_SYNC} 0 010 0 11111111 {SIZE_128X96}"
            ))),
            Some(vp9(2, 10, (true, true), 2))
        );
        assert_eq!(
            vp9_format(&packed(&format!(
                "10 0 0 0 1 0 0 1 00 {VP9_SYNC} 11111111 {SIZE_128X96}"
            ))),
            Some(vp9(0, 8, (true, true), 1))
        );
    }

    #[test]
    fn vp9_frames_without_a_color_config_declare_nothing() {
        // An inter frame, a frame showing an existing one, a broken sync code, a wrong marker,
        // headers cut short in the sync code and before the frame size.
        assert_eq!(vp9_format(&[0x86, 0x00, 0x00, 0x00]), None);
        assert_eq!(vp9_format(&[0x88]), None);
        assert_eq!(
            vp9_format(&[0x82, 0x49, 0x83, 0x43, 0x00, 0x07, 0xf0, 0x05]),
            None
        );
        assert_eq!(
            vp9_format(&[0x42, 0x49, 0x83, 0x42, 0x00, 0x07, 0xf0, 0x05]),
            None
        );
        assert_eq!(vp9_format(&[0x92, 0x49]), None);
        assert_eq!(vp9_format(&[0x82, 0x49, 0x83, 0x42, 0x00]), None);
        assert_eq!(vp9_format(&[]), None);
    }

    #[test]
    fn a_vp9_format_makes_the_vpcc_body_videotoolbox_reads() {
        let hd = Vp9Format {
            width: 1920,
            height: 1080,
            ..vp9(0, 8, (true, true), 2)
        };
        assert_eq!(
            hd.vpcc_record(Some(ColorMetadata::EXPORT)),
            [1, 0, 0, 0, 0, 40, 0x82, 1, 1, 1, 0, 0]
        );
        // Without a container color only the matrix is known; a small frame is level 1.
        assert_eq!(
            vp9(0, 8, (true, true), 2).vpcc_record(None),
            [1, 0, 0, 0, 0, 10, 0x82, 2, 2, 1, 0, 0]
        );
        let full = Vp9Format {
            full_range: true,
            ..vp9(2, 10, (true, true), 0)
        };
        assert_eq!(
            full.vpcc_record(None),
            [1, 0, 0, 0, 2, 10, 0xa3, 2, 2, 2, 0, 0]
        );
        assert_eq!(vp9(1, 8, (true, false), 1).vpcc_record(None)[6], 0x84);
        assert_eq!(
            vp9(3, 12, (false, false), 7).vpcc_record(None)[4..10],
            [3, 10, 0xc7, 2, 2, 0]
        );
    }

    #[test]
    fn an_hvcc_record_of_version_0_reads_like_version_1() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let record_of = |name: &str| {
            let file = std::fs::read(corpus.join(name)).expect(name);
            let at = file
                .windows(4)
                .position(|window| window == b"hvcC")
                .expect("decoder configuration");
            let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
            file[at + 4..at - 4 + size].to_vec()
        };
        for name in ["hevc-padded.mp4", "hevc-alpha.mov"] {
            let first = record_of(name);
            let mut zero = first.clone();
            zero[0] = 0;
            let read = |record: &[u8]| {
                (
                    sequence_facts(ParameterSetCodec::Hevc, record).is_some(),
                    format!("{:?}", crop_window(ParameterSetCodec::Hevc, record)),
                    format!("{:?}", hevc_layers(record)),
                )
            };
            assert_eq!(read(&zero), read(&first), "{name}");
        }
    }

    #[test]
    fn annex_b_and_short_hevc_extradata_are_not_read_as_records() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let file = std::fs::read(corpus.join("hevc-padded.mp4")).expect("corpus");
        let at = file
            .windows(4)
            .position(|window| window == b"hvcC")
            .expect("decoder configuration");
        let size = u32::from_be_bytes(file[at - 4..at].try_into().expect("size")) as usize;
        let record = &file[at + 4..at - 4 + size];
        let read = |extradata: &[u8]| {
            (
                sequence_facts(ParameterSetCodec::Hevc, extradata).is_some(),
                format!("{:?}", crop_window(ParameterSetCodec::Hevc, extradata)),
                format!("{:?}", hevc_layers(extradata)),
            )
        };
        for start in [&[0, 0, 1][..], &[0, 0, 0, 1][..]] {
            let mut annex_b = Vec::new();
            for nal in hvcc_units(record) {
                annex_b.extend_from_slice(start);
                annex_b.extend_from_slice(nal);
            }
            assert_eq!(hevc_nal_length_size(&annex_b), None, "{start:?}");
            assert_eq!(read(&annex_b), read(record), "{start:?}");
        }
        let short = [0x40, 0x01, 0x0c, 0x01, 0xff, 0xff];
        assert_eq!(hevc_nal_length_size(&short), None);
    }

    fn ue(value: u32) -> String {
        let code = format!("{:b}", value + 1);
        "0".repeat(code.len() - 1) + &code
    }

    #[test]
    fn a_predicted_reference_set_leaves_out_a_picture_that_lands_on_the_current_one() {
        let sets = packed(
            &[
                &ue(3),
                &[ue(2), ue(1)].concat(),
                &[&ue(0), "1", &ue(1), "1", &ue(0), "0"].concat(),
                &["1", "0", &ue(0), "1", "01", "1", "01"].concat(),
                &["1", "1", &ue(0), "1", "1", "1", "1"].concat(),
                "101",
            ]
            .concat(),
        );
        let mut bits = super::Bits::new(&sets);
        assert_eq!(super::skip_short_term_ref_pic_sets(&mut bits), Some(()));
        assert_eq!(bits.read(3), Some(0b101));
    }

    fn h264_located(chroma_format: u32, location: u32) -> Vec<u8> {
        let separate_planes = if chroma_format == 3 { "0" } else { "" };
        let mut sps = vec![0x67];
        sps.extend_from_slice(&packed(
            &[
                "01100100 00000000 00011110",
                &ue(0),
                &ue(chroma_format),
                separate_planes,
                &[ue(0), ue(0)].concat(),
                "0 0",
                &[ue(0), ue(2), ue(1)].concat(),
                "0",
                &[ue(7), ue(5)].concat(),
                "1 1 0 1 0 0 0 1",
                &[ue(location), ue(location)].concat(),
                "0 0 0 0 0 1",
            ]
            .concat(),
        ));
        sps
    }

    #[test]
    fn a_stream_s_siting_is_the_one_ffmpeg_reports_for_its_chroma_format_and_location_type() {
        use ChromaLocation::{Center, Left, TopLeft, Unspecified};
        for (chroma_format, location, expected) in [
            (1, 0, Left),
            (1, 1, Center),
            (1, 2, TopLeft),
            (1, 3, Unspecified),
            (1, 5, Unspecified),
            (1, 6, Left),
            (2, 2, TopLeft),
            (3, 1, Center),
        ] {
            let record = avcc(&h264_located(chroma_format, location));
            let facts = stream_facts(HeaderCodec::H264, &record, &[]);
            assert_eq!(
                facts.chroma_location,
                Some(expected),
                "chroma format {chroma_format}, type {location}"
            );
            assert_eq!(facts.visible, Some(picture(0, 128, 96)));
            assert_eq!(
                sequence_facts(ParameterSetCodec::H264, &record)
                    .unwrap()
                    .chroma_location()
                    .is_some(),
                chroma_format == 1
            );
        }
    }

    #[test]
    fn a_stream_without_parameter_sets_in_its_record_is_read_from_its_first_packet() {
        let sps = h264_located(1, 2);
        let expected = stream_facts(HeaderCodec::H264, &avcc(&sps), &[]);
        assert_eq!(expected.chroma_location, Some(ChromaLocation::TopLeft));
        let prefixed = |length_size: usize| {
            let mut packet = Vec::new();
            for unit in [&[0x09, 0xf0][..], &sps, &[0x65, 0x88]] {
                packet.extend_from_slice(&unit.len().to_be_bytes()[8 - length_size..]);
                packet.extend_from_slice(unit);
            }
            packet
        };
        for packet in [annex_b(&sps), prefixed(4)] {
            assert_eq!(stream_facts(HeaderCodec::H264, &[], &packet), expected);
        }
        for length_size in [1, 2, 4] {
            let flags = 0xfc | u8::try_from(length_size - 1).unwrap();
            let record = [1, 0x64, 0, 0x1e, flags, 0xe0, 0];
            assert_eq!(
                stream_facts(HeaderCodec::H264, &record, &prefixed(length_size)),
                expected,
                "{length_size}-byte lengths"
            );
        }
        let mut cut = prefixed(4);
        cut.truncate(12);
        assert_eq!(
            stream_facts(HeaderCodec::H264, &[], &cut),
            StreamFacts::default()
        );
    }

    #[test]
    fn a_record_takes_the_kinds_of_set_it_lacks_from_the_packet() {
        let sets = |record: &[u8], hevc: bool| {
            let units = if hevc {
                super::hvcc_units(record)
            } else {
                super::avcc_units(record)
            };
            units
                .into_iter()
                .filter(|unit| !hevc || matches!((unit[0] >> 1) & 0x3f, 32..=34))
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>()
        };
        for (codec, name, tag, slice) in [
            (
                ParameterSetCodec::H264,
                "h264-full-range.mp4",
                b"avcC",
                0x65,
            ),
            (
                ParameterSetCodec::Hevc,
                "hevc-full-range.mp4",
                b"hvcC",
                0x26,
            ),
        ] {
            let hevc = codec == ParameterSetCodec::Hevc;
            let whole = record(name, tag);
            let expected = sets(&whole, hevc);
            assert!(!super::lacks_parameter_sets(codec, &whole), "{name}");
            for length_size in [1_usize, 2, 4] {
                let lengths = u8::try_from(length_size - 1).expect("small");
                let empty = if hevc {
                    [&whole[..21], &[whole[21] & 0xfc | lengths, 0]].concat()
                } else {
                    [&whole[..4], &[0xfc | lengths, 0xe0, 0]].concat()
                };
                let packet = expected
                    .iter()
                    .map(Vec::as_slice)
                    .chain([&[slice, 1, 0x88][..]])
                    .flat_map(|unit| with_length(length_size, unit))
                    .collect::<Vec<_>>();
                assert!(super::lacks_parameter_sets(codec, &empty), "{name}");
                let completed = super::completed_record(codec, &empty, &packet).expect(name);
                assert_eq!(sets(&completed, hevc), expected, "{name}");
                assert_eq!(super::nal_length_size(hevc, &completed), Some(length_size));
                assert_eq!(
                    sequence_facts(codec, &completed),
                    sequence_facts(codec, &whole),
                    "{name}"
                );
                assert_eq!(
                    super::completed_record(codec, &whole, &packet),
                    None,
                    "{name}"
                );
                let bare = with_length(length_size, &[slice, 1, 0x88]);
                assert_eq!(
                    super::completed_record(codec, &empty, &bare),
                    None,
                    "{name}"
                );
            }
        }
        assert!(!super::lacks_parameter_sets(ParameterSetCodec::H264, &[]));
    }

    #[test]
    fn the_sets_of_a_packet_take_the_place_of_those_with_the_same_id() {
        for (codec, name, tag, slice) in [
            (
                ParameterSetCodec::H264,
                "h264-full-range.mp4",
                b"avcC",
                0x65,
            ),
            (
                ParameterSetCodec::Hevc,
                "hevc-full-range.mp4",
                b"hvcC",
                0x26,
            ),
        ] {
            let hevc = codec == ParameterSetCodec::Hevc;
            let units = |record: &[u8]| {
                let sets = if hevc {
                    super::hvcc_units(record)
                } else {
                    super::avcc_units(record)
                };
                sets.into_iter()
                    .filter(|unit| super::set_identity(hevc, unit).is_some())
                    .map(<[u8]>::to_vec)
                    .collect::<Vec<_>>()
            };
            let packet = |sets: &[Vec<u8>]| {
                sets.iter()
                    .map(Vec::as_slice)
                    .chain([&[slice, 1, 0x88][..]])
                    .flat_map(|unit| with_length(4, unit))
                    .collect::<Vec<_>>()
            };
            let before = record(name, tag);
            let sets = units(&before);
            assert_eq!(super::record_after(codec, &before, &packet(&sets)), None);
            assert_eq!(super::record_after(codec, &before, &packet(&[])), None);
            let mut padded = sets.clone();
            padded[0].push(0);
            assert_eq!(super::record_after(codec, &before, &packet(&padded)), None);

            let mut changed = sets.clone();
            let last = changed.last_mut().expect("a PPS");
            last.push(0x80);
            let after = super::record_after(codec, &before, &packet(&changed[1..]));
            let after = after.expect("another PPS");
            let mut expected = changed.clone();
            if !hevc {
                assert_eq!(expected.len(), 2);
            }
            expected.sort();
            let mut found = units(&after);
            found.sort();
            assert_eq!(found, expected, "{name}");
            assert_eq!(super::record_after(codec, &after, &packet(&changed)), None);
            let back = super::record_after(codec, &after, &packet(&sets)).expect("the first PPS");
            assert_eq!(units(&back), sets, "{name}");
        }
    }

    fn first_video(name: &str) -> crate::VideoTrack {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let reader = crate::open(&corpus.join(name)).expect(name);
        reader.tracks()[0].video.clone().expect("a video")
    }

    fn first_packet(name: &str) -> Vec<u8> {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus");
        let mut reader = crate::open(&corpus.join(name)).expect(name);
        let track = reader.tracks()[0].id;
        let packet = reader.next_packet(track).expect("read").expect("a packet");
        packet.data.to_vec()
    }

    #[test]
    fn the_sequence_that_the_first_picture_uses_comes_first() {
        for (codec, header, name, tag) in [
            (
                ParameterSetCodec::H264,
                HeaderCodec::H264,
                "h264-two-sps.mp4",
                b"avcC",
            ),
            (
                ParameterSetCodec::Hevc,
                HeaderCodec::Hevc,
                "hevc-two-sps.mp4",
                b"hvcC",
            ),
        ] {
            let hevc = codec == ParameterSetCodec::Hevc;
            let listed = record(name, tag);
            let packet = first_packet(name);
            let sets = super::sequence_parameter_sets(hevc, &listed);
            let size = |facts: Option<SequenceFacts>| {
                let area = facts.and_then(|facts| facts.crop.visible());
                area.map(|area| (area.width, area.height))
            };
            let used = Some((128, 90));
            assert_eq!(size(sequence_facts(codec, &listed)), Some((128, 96)));
            assert_eq!(size(sequence_facts_in_use(codec, &listed, &packet)), used);
            let next = super::record_in_use(codec, &listed, &packet).expect(name);
            assert_eq!(size(sequence_facts(codec, &next)), used, "{name}");
            let swapped = super::sequence_parameter_sets(hevc, &next);
            assert_eq!(swapped, [sets[1], sets[0]], "{name}");
            let of_kind = |record: &[u8], kind: u8| {
                let units = super::configuration_units(hevc, record).expect("a record");
                let found = units
                    .iter()
                    .filter(|unit| super::unit_type(hevc, unit[0]) == kind);
                found.count()
            };
            for kind in if hevc { &[32, 33, 34][..] } else { &[7, 8] } {
                assert_eq!(of_kind(&next, *kind), of_kind(&listed, *kind), "{name}");
            }
            assert_eq!(super::record_in_use(codec, &next, &packet), None, "{name}");
            let in_use = super::configuration_units(hevc, &next).expect("a record");
            let named = super::sets_of_first_sequence(codec, &next);
            assert_eq!(named.len(), in_use.len() - 2, "{name}");
            let alone = super::record_of(hevc, &named, 4).expect("a record");
            assert_eq!(size(sequence_facts(codec, &alone)), used, "{name}");
            assert_eq!(
                size(sequence_facts_in_use(codec, &alone, &packet)),
                used,
                "{name}"
            );
            assert_eq!(
                super::sets_of_first_sequence(codec, &alone),
                named,
                "{name}"
            );

            let mut video = first_video(name);
            assert_eq!(video.with_sets_of(&packet), None, "{name}");
            video.codec_private = listed.clone().into();
            let other = video.with_sets_of(&packet).expect("another SPS");
            assert_eq!((other.width, other.height), (128, 90), "{name}");
            assert_eq!(other.codec_private, next, "{name}");

            let facts = stream_facts(header, &listed, &packet);
            let whole = |height| Some(picture(0, 128, height));
            assert_eq!(
                (facts.visible, facts.needs_packet),
                (whole(90), false),
                "{name}"
            );
            assert_eq!(facts.chroma_location, Some(ChromaLocation::TopLeft));
            let four_thirds = SampleAspectRatio { num: 4, den: 3 };
            assert_eq!(facts.sample_aspect_ratio, Some(four_thirds), "{name}");
            let undecided = stream_facts(header, &listed, &[]);
            assert_eq!(
                (undecided.visible, undecided.needs_packet),
                (whole(96), true),
                "{name}"
            );

            let size_bytes = super::nal_length_size(hevc, &listed).expect("lengths");
            let units = super::length_prefixed_packet(size_bytes, &packet).collect::<Vec<_>>();
            let annex_b = annex_b_of(
                &[
                    &super::configuration_units(hevc, &listed).expect("a record")[..],
                    &units[..],
                ]
                .concat(),
            );
            assert_eq!(
                stream_facts(header, &[], &annex_b).visible,
                whole(90),
                "{name}"
            );

            for unread in [&packet[..3], &[0, 0, 0, 2, 0x65, 0x88], &[]] {
                assert_eq!(super::record_in_use(codec, &listed, unread), None);
                assert_eq!(
                    size(sequence_facts_in_use(codec, &listed, unread)),
                    Some((128, 96)),
                    "{name}: a packet that says nothing keeps the first"
                );
            }
        }
    }

    #[test]
    fn a_record_of_one_sequence_is_left_as_it_is() {
        for (codec, name, tag) in [
            (ParameterSetCodec::H264, "h264-full-range.mp4", b"avcC"),
            (ParameterSetCodec::Hevc, "hevc-full-range.mp4", b"hvcC"),
        ] {
            let hevc = codec == ParameterSetCodec::Hevc;
            let whole = record(name, tag);
            let units = super::configuration_units(hevc, &whole).expect("a record");
            let sps = *units.iter().find(|unit| is_sps(hevc, unit)).expect("sps");
            let twice = super::record_of(hevc, &[&[sps][..], &units[..]].concat(), 4);
            for record in [whole.clone(), twice.expect("a record")] {
                assert!(!lists_several_sequences(codec, &record), "{name}");
                let next = super::record_in_use(codec, &record, &first_packet(name));
                assert_eq!(next, None, "{name}");
            }
        }
    }

    #[test]
    fn a_record_keeps_the_sets_it_has_when_the_packet_repeats_them() {
        let whole = record("h264-full-range.mp4", b"avcC");
        let [sps, pps] = super::avcc_units(&whole)[..] else {
            panic!("one of each");
        };
        let size = u16::try_from(sps.len()).expect("small").to_be_bytes();
        let without_pps = [&whole[..6], &size, sps, &[0]].concat();
        let mut other_sps = sps.to_vec();
        other_sps.push(0x80);
        let packet = [&other_sps[..], pps, &[0x65, 1, 0x88]]
            .iter()
            .flat_map(|unit| with_length(4, unit))
            .collect::<Vec<_>>();
        let completed = super::completed_record(ParameterSetCodec::H264, &without_pps, &packet);
        assert_eq!(super::avcc_units(&completed.expect("a record")), [sps, pps]);
    }

    #[test]
    fn an_av1_sequence_header_is_read_from_the_record_and_else_from_the_first_packet() {
        for (position, expected) in [
            ("00", ChromaLocation::Unspecified),
            ("01", ChromaLocation::Left),
            ("10", ChromaLocation::TopLeft),
            ("11", ChromaLocation::Unspecified),
        ] {
            let payload = packed(
                &[
                    "000 1 1 00000 0110 0101 0111111 101111",
                    "0 0 0 0 0 0 0 0 0 0",
                    position,
                    "0 0 1",
                ]
                .concat(),
            );
            let mut obus = vec![0x12, 0, 0x0a, u8::try_from(payload.len()).unwrap()];
            obus.extend_from_slice(&payload);
            let mut record = vec![0x81, 0, 0, 0];
            record.extend_from_slice(&obus);
            for (record, packet) in [(&record[..], &[][..]), (&record[..4], &obus), (&[], &obus)] {
                assert_eq!(
                    stream_facts(HeaderCodec::Av1, record, packet),
                    StreamFacts {
                        chroma_location: Some(expected),
                        ..StreamFacts::default()
                    }
                );
            }
        }
    }
}
