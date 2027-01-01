//! Audio speaker layouts from container payloads and codec headers, matching `FFmpeg`.

use alpha2_media::{Speaker, SpeakerLayout};

use super::{flac, mpeg, speakers_from_mask};
use crate::{AudioCodec, AudioTrack};

/// Result of parsing an AAC `AudioSpecificConfig` for its output speaker layout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AacLayout {
    /// Speakers in `FFmpeg`'s decoder plane order.
    Declared(Vec<Speaker>),
    /// Valid config whose layout stays unspecified.
    Unspecified,
    /// Config `FFmpeg` would not decode.
    Invalid,
}

/// Speaker layout resolution from a codec's own headers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodecLayout {
    /// Speakers in `FFmpeg`'s decoder plane order.
    Declared(Vec<Speaker>),
    /// The decoder leaves the layout unspecified.
    Unspecified,
    /// The container decides the layout.
    DeferToContainer,
}

/// Speakers of a native-order channel mask in bit order (`av_channel_layout_from_mask`).
#[must_use]
pub fn speakers_of_mask(mask: u64) -> Vec<Speaker> {
    (0..64_i64)
        .filter(|bit| mask & (1_u64 << bit) != 0)
        .map(Speaker::from_ffmpeg_channel)
        .collect()
}

/// Inserts `LFE` into `speakers` in `FFmpeg` native channel order, returning the updated list and
/// the inserted plane index. Returns `None` if `LFE` is already present or `speakers` is not
/// strictly ascending named channels.
#[must_use]
pub fn speakers_with_lfe(speakers: &[Speaker]) -> Option<(Vec<Speaker>, usize)> {
    let lfe = Speaker::LowFrequency.ffmpeg_channel();
    let mut previous = None;
    let mut lfe_plane = speakers.len();
    for (index, &speaker) in speakers.iter().enumerate() {
        if speaker == Speaker::Unnamed {
            return None;
        }
        let channel = speaker.ffmpeg_channel();
        if channel == lfe {
            return None;
        }
        if previous.is_some_and(|prev| channel <= prev) {
            return None;
        }
        if lfe_plane == speakers.len() && channel > lfe {
            lfe_plane = index;
        }
        previous = Some(channel);
    }
    let mut updated = Vec::with_capacity(speakers.len() + 1);
    updated.extend_from_slice(&speakers[..lfe_plane]);
    updated.push(Speaker::LowFrequency);
    updated.extend_from_slice(&speakers[lfe_plane..]);
    Some((updated, lfe_plane))
}

fn declared_speakers(speakers: Vec<Speaker>) -> Option<Vec<Speaker>> {
    if speakers.is_empty() || speakers.iter().all(|speaker| *speaker == Speaker::Unnamed) {
        return None;
    }
    Some(speakers)
}

fn declared_mask_layout(mask: u64, channels: u32) -> Option<SpeakerLayout> {
    let layout = speakers_from_mask(mask, channels)?;
    if layout
        .speakers()
        .iter()
        .all(|speaker| *speaker == Speaker::Unnamed)
    {
        return None;
    }
    Some(layout)
}

/// Speakers of a `WAVE_FORMAT_EXTENSIBLE` channel mask in a `fmt ` chunk payload, per `FFmpeg`'s
/// RIFF demuxer.
#[must_use]
pub fn wav_fmt_speakers(fmt: &[u8], channels: u32) -> Option<SpeakerLayout> {
    if fmt.len() < 24 {
        return None;
    }
    if u16::from_le_bytes([fmt[0], fmt[1]]) != 0xfffe {
        return None;
    }
    let mask = u32::from_le_bytes([fmt[20], fmt[21], fmt[22], fmt[23]]);
    declared_mask_layout(u64::from(mask), channels)
}

/// Speakers declared by a `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` entry in a FLAC `VORBIS_COMMENT`
/// block, when its bit count matches `channels`.
#[must_use]
pub fn flac_comment_speakers(block: &[u8], channels: u32) -> Option<SpeakerLayout> {
    let mask = flac::comment_channel_mask(block)?;
    declared_mask_layout(mask, channels)
}

/// Speakers declared by a `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` comment inside Matroska FLAC
/// `CodecPrivate` bytes.
#[must_use]
pub fn flac_description_speakers(description: &[u8], channels: u32) -> Option<SpeakerLayout> {
    if description.len() < 42 || description[4] & 0x7f != 0 {
        return None;
    }
    let mut at = 42_usize;
    for _ in 0..128 {
        let header = description.get(at..at + 4)?;
        let length =
            (usize::from(header[1]) << 16) | (usize::from(header[2]) << 8) | usize::from(header[3]);
        if header[0] & 0x7f == 4 {
            let start = at + 4;
            let end = start.saturating_add(length).min(description.len());
            return flac_comment_speakers(&description[start..end], channels);
        }
        if header[0] & 0x80 != 0 {
            return None;
        }
        at = at.checked_add(4)?.checked_add(length)?;
    }
    None
}

/// `OpusHead` channel mapping family; `0` without a valid `OpusHead`.
#[must_use]
pub fn opus_mapping_family(description: &[u8]) -> u8 {
    if description.len() >= 19 && &description[..8] == b"OpusHead" {
        description[18]
    } else {
        0
    }
}

#[derive(Clone)]
struct Bits<'a> {
    bytes: &'a [u8],
    bit: usize,
}

impl<'a> Bits<'a> {
    const fn new(bytes: &'a [u8], bit: usize) -> Self {
        Self { bytes, bit }
    }

    const fn left(&self) -> usize {
        self.bytes.len().saturating_mul(8).saturating_sub(self.bit)
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        if count > self.left() || count > 32 {
            return None;
        }
        let mut value = 0_u32;
        for _ in 0..count {
            let byte = self.bytes[self.bit >> 3];
            let bit = u32::from((byte >> (7 - (self.bit & 7))) & 1);
            value = (value << 1) | bit;
            self.bit += 1;
        }
        Some(value)
    }

    fn show(&self, count: usize) -> u32 {
        let mut copy = self.clone();
        let available = count.min(copy.left());
        let value = copy.read(available).unwrap_or(0);
        if count > available {
            value
                .checked_shl(u32::try_from(count - available).unwrap_or(32))
                .unwrap_or(0)
        } else {
            value
        }
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        if count > self.left() {
            return None;
        }
        self.bit += count;
        Some(())
    }
}

const SCE: u8 = 0;
const CPE: u8 = 1;
const CCE: u8 = 2;
const LFE_ELEMENT: u8 = 3;

const FRONT: usize = 1;
const SIDE: usize = 2;
const BACK: usize = 3;
const LFE: usize = 4;
const CC: usize = 5;

#[derive(Clone, Copy)]
struct AacElement {
    kind: u8,
    position: usize,
}

const AAC_NONE: i16 = -1;
const AAC_UNUSED: i16 = 0x200;

// `ff_aac_channel_map` in FFmpeg `aacdec_template.c`, indexed by height layer then position.
const AAC_CHANNEL_MAP: [[[i16; 6]; 4]; 3] = [
    [
        [2, 6, 7, 0, 1, AAC_NONE],
        [AAC_UNUSED, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
        [AAC_UNUSED, 9, 10, 4, 5, 8],
        [3, 35, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
    ],
    [
        [13, AAC_NONE, AAC_NONE, 12, 14, AAC_NONE],
        [AAC_UNUSED, 36, 37, AAC_NONE, AAC_NONE, 11],
        [AAC_UNUSED, AAC_NONE, AAC_NONE, 15, 17, 16],
        [AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
    ],
    [
        [38, AAC_NONE, AAC_NONE, 39, 40, AAC_NONE],
        [AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
        [AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
        [AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE, AAC_NONE],
    ],
];

const fn el(kind: u8, position: usize) -> AacElement {
    AacElement { kind, position }
}

const SF: AacElement = el(SCE, FRONT);
const CF: AacElement = el(CPE, FRONT);
const SB: AacElement = el(SCE, BACK);
const CB: AacElement = el(CPE, BACK);
const SS: AacElement = el(SCE, SIDE);
const CS: AacElement = el(CPE, SIDE);
const LL: AacElement = el(LFE_ELEMENT, LFE);

// `ff_aac_channel_layout_map` in FFmpeg; configuration 7 uses two back pairs (7.1).
fn aac_configuration_elements(configuration: u8) -> Option<&'static [AacElement]> {
    match configuration {
        1 => Some(&[SF]),
        2 => Some(&[CF]),
        3 => Some(&[SF, CF]),
        4 => Some(&[SF, CF, SB]),
        5 => Some(&[SF, CF, CB]),
        6 => Some(&[SF, CF, CB, LL]),
        7 | 12 => Some(&[SF, CF, CB, CB, LL]),
        11 => Some(&[SF, CF, CB, SB, LL]),
        13 => Some(&[
            SF, CF, CF, CB, CB, SB, LL, LL, SF, CF, CS, SS, CB, SB, SF, CF,
        ]),
        14 => Some(&[SF, CF, CB, LL, CF]),
        _ => None,
    }
}

const AAC_CONFIGURATION_CHANNELS: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 8, 0, 0, 0, 7, 8, 24, 8];

const AAC_SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

const AOT_AAC_LC: u32 = 2;
const AOT_SBR: u32 = 5;
const AOT_PS: u32 = 29;

fn count_paired_channels(map: &[AacElement], position: usize, current: usize) -> Option<usize> {
    let mut channels = 0_usize;
    let mut first_cpe = false;
    let mut sce_parity = false;
    for element in &map[current..] {
        if element.position != position {
            break;
        }
        if element.kind == CPE {
            if sce_parity {
                if position == FRONT && !first_cpe {
                    sce_parity = false;
                } else {
                    return None;
                }
            }
            channels += 2;
            first_cpe = true;
        } else {
            channels += 1;
            if position != LFE {
                sce_parity = !sce_parity;
            }
        }
    }
    if sce_parity && position == FRONT && first_cpe {
        return None;
    }
    Some(channels)
}

fn assign_channels(
    map: &[AacElement],
    layer: usize,
    position: usize,
    current: &mut usize,
    mask: &mut u64,
) -> bool {
    let channels_of = AAC_CHANNEL_MAP[layer][position - 1];
    let Some(mut channels) = count_paired_channels(map, position, *current) else {
        return true;
    };
    if channels > 5 {
        return true;
    }
    if position == LFE {
        for &channel in &channels_of {
            if channels == 0 {
                break;
            }
            if channel == AAC_NONE {
                return false;
            }
            *mask |= 1_u64 << channel;
            *current += 1;
            channels -= 1;
        }
        return channels == 0;
    }
    while channels & 1 != 0 {
        if channels_of[0] == AAC_NONE {
            return false;
        }
        if channels_of[0] == AAC_UNUSED {
            break;
        }
        *mask |= 1_u64 << channels_of[0];
        *current += 1;
        channels -= 1;
    }
    let mut pair = if position != SIDE && channels <= 3 {
        3
    } else {
        1
    };
    while channels >= 2 {
        if channels_of[pair] == AAC_NONE || channels_of[pair + 1] == AAC_NONE {
            return false;
        }
        *mask |= 1_u64 << channels_of[pair];
        *mask |= 1_u64 << channels_of[pair + 1];
        *current += if map[*current].kind == CPE { 1 } else { 2 };
        pair += 2;
        channels -= 2;
    }
    while channels & 1 != 0 {
        if channels_of[5] == AAC_NONE {
            return false;
        }
        *mask |= 1_u64 << channels_of[5];
        *current += 1;
        channels -= 1;
    }
    channels == 0
}

fn aac_elements_mask(map: &[AacElement], ps: bool) -> u64 {
    let mut current = 0_usize;
    let mut mask = 0_u64;
    for layer in 0..3 {
        if current >= map.len() {
            break;
        }
        for position in [FRONT, SIDE, BACK, LFE] {
            if !assign_channels(map, layer, position, &mut current, &mut mask) {
                return 0;
            }
        }
    }
    let channels: usize = map
        .iter()
        .map(|element| match element.kind {
            CCE => 0,
            CPE => 2,
            SCE if ps => 2,
            _ => 1,
        })
        .sum();
    if ps && channels == 2 {
        return if mask == (1_u64 << Speaker::FrontCenter.ffmpeg_channel()) {
            (1_u64 << Speaker::FrontLeft.ffmpeg_channel())
                | (1_u64 << Speaker::FrontRight.ffmpeg_channel())
        } else {
            0
        };
    }
    mask
}

fn decode_pce(bits: &mut Bits<'_>, alignment: usize) -> Option<Vec<AacElement>> {
    bits.skip(2 + 4)?;
    let front = bits.read(4)? as usize;
    let side = bits.read(4)? as usize;
    let back = bits.read(4)? as usize;
    let lfe = bits.read(2)? as usize;
    let data = bits.read(3)? as usize;
    let cc = bits.read(4)? as usize;
    if bits.read(1)? != 0 {
        bits.skip(4)?;
    }
    if bits.read(1)? != 0 {
        bits.skip(4)?;
    }
    if bits.read(1)? != 0 {
        bits.skip(3)?;
    }
    if bits.left() < 5 * (front + side + back + cc) + 4 * (lfe + data + cc) {
        return None;
    }
    let mut map = Vec::with_capacity(front + side + back + lfe + cc);
    for (count, position) in [(front, FRONT), (side, SIDE), (back, BACK)] {
        for _ in 0..count {
            let kind = if bits.read(1)? != 0 { CPE } else { SCE };
            map.push(el(kind, position));
            bits.skip(4)?;
        }
    }
    for _ in 0..lfe {
        map.push(el(LFE_ELEMENT, LFE));
        bits.skip(4)?;
    }
    bits.skip(4 * data)?;
    for _ in 0..cc {
        map.push(el(CCE, CC));
        bits.skip(5)?;
    }
    bits.skip(alignment.wrapping_sub(bits.bit) & 7)?;
    let comment = (bits.read(8)? as usize) * 8;
    if bits.left() < comment {
        return None;
    }
    Some(map)
}

fn aac_object_type(bits: &mut Bits<'_>) -> Option<u32> {
    let kind = bits.read(5)?;
    if kind == 31 {
        Some(32 + bits.read(6)?)
    } else {
        Some(kind)
    }
}

fn aac_rate(bits: &mut Bits<'_>) -> Option<u32> {
    let index = bits.read(4)? as usize;
    if index == 15 {
        bits.read(24)
    } else {
        Some(AAC_SAMPLE_RATES.get(index).copied().unwrap_or(0))
    }
}

fn scan_aac_sync_extension(
    bits: &Bits<'_>,
    sample_rate: u32,
    sbr: &mut i8,
    ps: &mut i8,
) -> Option<u32> {
    let mut sync = bits.clone();
    let mut extension_rate = 0;
    while sync.left() > 15 {
        if sync.show(11) != 0x2b7 {
            sync.skip(1)?;
            continue;
        }
        sync.skip(11)?;
        if aac_object_type(&mut sync)? == AOT_SBR {
            *sbr = i8::try_from(sync.read(1)?).ok()?;
            if *sbr == 1 {
                extension_rate = aac_rate(&mut sync)?;
                if extension_rate == sample_rate {
                    *sbr = -1;
                }
            }
        }
        if sync.left() > 11 && sync.read(11)? == 0x548 {
            *ps = i8::try_from(sync.read(1)?).ok()?;
        }
        break;
    }
    Some(extension_rate)
}

/// Whether a mono AAC track carries parametric stereo, which decodes it to a stereo pair.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParametricStereo {
    /// The config signals it explicitly (object type 29, or sync extension `0x548` set).
    Signalled,
    /// The config leaves it open; only the raw frames tell, so only a decoder does.
    Possible,
    /// The config rules it out, or the core is not mono.
    Absent,
}

/// Whether an AAC track's upper band comes from spectral band replication (HE-AAC), which decodes
/// it to twice its core rate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpectralBandReplication {
    /// The config signals it explicitly.
    Signalled,
    /// The config leaves it open; only the raw frames tell.
    Possible,
    /// The config rules it out, or its core rate is above 24 kHz, where nothing signals it
    /// implicitly.
    Absent,
}

/// An `AudioSpecificConfig` as `FFmpeg`'s `avpriv_mpeg4audio_get_config2` reads it.
pub(crate) struct AacConfig {
    pub(crate) core_rate: u32,
    pub(crate) core_frame: u32,
    pub(crate) output_rate: u32,
    pub(crate) channels: u32,
    elements: Option<Vec<AacElement>>,
    pub(crate) ps: ParametricStereo,
    sbr: SpectralBandReplication,
    configuration: u8,
    decoder_ps: bool,
    decoder_accepts: bool,
}

fn element_channels(elements: &[AacElement]) -> u32 {
    elements
        .iter()
        .map(|element| {
            if element.position == CC {
                0
            } else if element.kind == CPE {
                2
            } else {
                1
            }
        })
        .sum()
}

pub(crate) fn aac_config(config: &[u8]) -> Option<AacConfig> {
    let mut bits = Bits::new(config, 0);
    let mut object_type = aac_object_type(&mut bits)?;
    let rate_index = bits.show(4) as usize;
    let core_rate = aac_rate(&mut bits)?;
    if core_rate == 0 {
        return None;
    }
    let configuration = u8::try_from(bits.read(4)?).ok()?;
    let cfg_channels = *AAC_CONFIGURATION_CHANNELS.get(usize::from(configuration))?;
    let mut sbr = -1_i8;
    let mut ps = -1_i8;
    let extension_rate;
    if object_type == AOT_SBR
        || (object_type == AOT_PS
            && !((bits.show(3) & 0x03) != 0 && bits.show(9).trailing_zeros() >= 6))
    {
        if object_type == AOT_PS {
            ps = 1;
        }
        sbr = 1;
        extension_rate = aac_rate(&mut bits)?;
        object_type = aac_object_type(&mut bits)?;
        if object_type == 22 {
            bits.skip(4)?;
        }
    } else {
        extension_rate = scan_aac_sync_extension(&bits, core_rate, &mut sbr, &mut ps)?;
    }
    if sbr == 0 {
        ps = 0;
    }
    if (ps == -1 && object_type != AOT_AAC_LC) || (cfg_channels & !1) != 0 {
        ps = 0;
    }
    let mut decoder_accepts = rate_index <= 12;
    let mut core_frame = 1_024;
    let elements = if matches!(object_type, 1..=4 | 6 | 7 | 17 | 19..=23) {
        let frame_length = bits.read(1);
        if frame_length == Some(1) {
            core_frame = 960;
        }
        let ga_complete = frame_length.is_some()
            && match bits.read(1) {
                Some(1) => bits.skip(14).is_some(),
                Some(_) => true,
                None => false,
            }
            && bits.skip(1).is_some();
        let decoded_type = matches!(object_type, 1 | 2 | 3 | 4 | 17 | 23);
        if !decoded_type {
            ps = 0;
        } else if !ga_complete {
            decoder_accepts = false;
        }
        if configuration == 0 {
            (decoded_type && ga_complete)
                .then(|| {
                    bits.skip(4)?;
                    decode_pce(&mut bits, 0)
                })
                .flatten()
        } else {
            aac_configuration_elements(configuration).map(<[AacElement]>::to_vec)
        }
    } else {
        ps = 0;
        aac_configuration_elements(configuration).map(<[AacElement]>::to_vec)
    };
    let core_channels = elements.as_deref().map_or(0, element_channels);
    if core_channels > 1 {
        ps = 0;
    }
    let decoder_ps = ps == 1 || (sbr == 1 && ps == -1);
    let ps = match (core_channels, ps) {
        (1, 1) => ParametricStereo::Signalled,
        (1, -1) => ParametricStereo::Possible,
        _ => ParametricStereo::Absent,
    };
    Some(AacConfig {
        core_rate,
        core_frame,
        output_rate: if sbr == 1 && extension_rate > 0 {
            extension_rate
        } else {
            core_rate
        },
        channels: core_channels + u32::from(ps == ParametricStereo::Signalled),
        elements,
        ps,
        sbr: match sbr {
            1 => SpectralBandReplication::Signalled,
            -1 if core_rate <= 24_000 => SpectralBandReplication::Possible,
            _ => SpectralBandReplication::Absent,
        },
        configuration,
        decoder_ps,
        decoder_accepts,
    })
}

/// Whether a mono AAC track may decode to a stereo pair (parametric stereo). `None` stands for
/// a track without an `AudioSpecificConfig` (ADTS), whose frames alone tell.
#[must_use]
pub fn aac_parametric_stereo(config: Option<&[u8]>) -> ParametricStereo {
    config.map_or(ParametricStereo::Possible, |config| {
        aac_config(config).map_or(ParametricStereo::Absent, |config| config.ps)
    })
}

/// Whether an AAC track may be HE-AAC. `None` stands for a track without an `AudioSpecificConfig`
/// (ADTS), whose frames alone tell, as do those of a track with a config that cannot be read.
#[must_use]
pub fn aac_spectral_band_replication(config: Option<&[u8]>) -> SpectralBandReplication {
    config
        .and_then(aac_config)
        .map_or(SpectralBandReplication::Possible, |config| config.sbr)
}

fn decoder_elements(config: &[u8]) -> Option<(u8, Vec<AacElement>, bool)> {
    let config = aac_config(config)?;
    if !config.decoder_accepts {
        return None;
    }
    Some((config.configuration, config.elements?, config.decoder_ps))
}

/// AAC channel configuration from an `AudioSpecificConfig`, or `None` when truncated or `0`.
#[must_use]
pub fn aac_channel_configuration(config: &[u8]) -> Option<u8> {
    let mut bits = Bits::new(config, 0);
    aac_object_type(&mut bits)?;
    if bits.read(4)? == 15 {
        bits.skip(24)?;
    }
    let configuration = u8::try_from(bits.read(4)?).ok()?;
    (configuration != 0).then_some(configuration)
}

/// Speakers of an `AudioSpecificConfig` as `FFmpeg`'s `ff_aac_output_configure` orders them.
#[must_use]
pub fn aac_speakers(config: &[u8]) -> AacLayout {
    let Some((_, map, ps)) = decoder_elements(config) else {
        return AacLayout::Invalid;
    };
    let mask = aac_elements_mask(&map, ps);
    if mask == 0 {
        AacLayout::Unspecified
    } else {
        AacLayout::Declared(speakers_of_mask(mask))
    }
}

/// PCE output elements as type and position letters (for example `"SF CF CB LL"`), or `None` when
/// the config has a non-zero channel configuration or is invalid.
#[must_use]
pub fn aac_program_config_elements(config: &[u8]) -> Option<String> {
    let (configuration, map, _) = decoder_elements(config)?;
    if configuration != 0 {
        return None;
    }
    let parts: Vec<String> = map
        .into_iter()
        .filter(|element| element.kind != CCE)
        .map(|element| {
            let kind = match element.kind {
                SCE => 'S',
                CPE => 'C',
                LFE_ELEMENT => 'L',
                _ => ' ',
            };
            let position = match element.position {
                FRONT => 'F',
                SIDE => 'S',
                BACK => 'B',
                LFE => 'L',
                _ => ' ',
            };
            let mut token = String::with_capacity(2);
            token.push(kind);
            token.push(position);
            token
        })
        .collect();
    Some(parts.join(" "))
}

const FL: u64 = 1 << 0;
const FR: u64 = 1 << 1;
const FC: u64 = 1 << 2;
const LFE_BIT: u64 = 1 << 3;
const BL: u64 = 1 << 4;
const BR: u64 = 1 << 5;
const FLC: u64 = 1 << 6;
const FRC: u64 = 1 << 7;
const BC: u64 = 1 << 8;
const SL: u64 = 1 << 9;
const SR: u64 = 1 << 10;
const TC: u64 = 1 << 11;
const TFL: u64 = 1 << 12;
const TFC: u64 = 1 << 13;
const TFR: u64 = 1 << 14;
const TBL: u64 = 1 << 15;
const TBR: u64 = 1 << 17;
const WL: u64 = 1 << 31;
const WR: u64 = 1 << 32;
const SDL: u64 = 1 << 33;
const SDR: u64 = 1 << 34;
const LFE2: u64 = 1 << 35;

const AC3_MODE_MASKS: [u64; 8] = [
    FL | FR,
    FC,
    FL | FR,
    FL | FR | FC,
    FL | FR | BC,
    FL | FR | FC | BC,
    FL | FR | SL | SR,
    FL | FR | FC | SL | SR,
];

const EAC3_CHANNEL_MAP: [u64; 16] = [
    FL,
    FC,
    FR,
    SL,
    SR,
    FLC | FRC,
    BL | BR,
    BC,
    TC,
    SDL | SDR,
    WL | WR,
    TFL | TFR,
    TFC,
    TBL | TBR,
    LFE2,
    LFE_BIT,
];

const AC3_SAMPLE_RATES: [u32; 3] = [48_000, 44_100, 32_000];

// ATSC A/52 Table 5.18 (`ff_ac3_bitrate_tab`), in kbit/s.
const AC3_BIT_RATES: [usize; 19] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
];

// `ff_ac3_frame_size_tab`: 16-bit words per frame; at 44.1 kHz odd codes carry one more word.
pub(crate) fn ac3_frame_words(size_code: usize, rate: usize) -> usize {
    let kbps = AC3_BIT_RATES[size_code / 2];
    match rate {
        0 => kbps * 2,
        1 => kbps * 96_000 / 44_100 + (size_code & 1),
        _ => kbps * 3,
    }
}
const EAC3_DEPENDENT: u8 = 1;

struct Ac3Header {
    frame_type: u8,
    frame_size: usize,
    blocks: u8,
    sample_rate: u32,
    mask: u64,
    channel_map: u16,
}

fn ac3_header(frame: &[u8]) -> Option<Ac3Header> {
    let mut bits = Bits::new(frame, 0);
    if bits.read(16)? != 0x0b77 {
        return None;
    }
    let bsid = bits.show(29) & 0x1f;
    if bsid > 16 {
        return None;
    }
    if bsid <= 10 {
        bits.skip(16)?;
        let rate = bits.read(2)? as usize;
        let size_code = bits.read(6)? as usize;
        if rate == 3 || size_code > 37 {
            return None;
        }
        bits.skip(5 + 3)?;
        let mode = bits.read(3)? as usize;
        if mode == 2 {
            bits.skip(2)?;
        } else {
            if mode & 1 != 0 && mode != 1 {
                bits.skip(2)?;
            }
            if mode & 4 != 0 {
                bits.skip(2)?;
            }
        }
        let lfe = bits.read(1)? == 1;
        return Some(Ac3Header {
            frame_type: 2,
            frame_size: ac3_frame_words(size_code, rate) * 2,
            blocks: 6,
            sample_rate: AC3_SAMPLE_RATES[rate] >> (bsid.max(8) - 8),
            mask: AC3_MODE_MASKS[mode] | if lfe { LFE_BIT } else { 0 },
            channel_map: 0,
        });
    }
    let frame_type = u8::try_from(bits.read(2)?).ok()?;
    if frame_type == 3 {
        return None;
    }
    let substream = bits.read(3)?;
    let frame_size = ((bits.read(11)? as usize) + 1) * 2;
    if frame_size < 7 {
        return None;
    }
    let rate = bits.read(2)? as usize;
    let (sample_rate, blocks) = if rate == 3 {
        let half_rate = bits.read(2)? as usize;
        if half_rate == 3 {
            return None;
        }
        (AC3_SAMPLE_RATES[half_rate] / 2, 6)
    } else {
        let blocks = [1, 2, 3, 6][bits.read(2)? as usize];
        (AC3_SAMPLE_RATES[rate], blocks)
    };
    let mode = bits.read(3)? as usize;
    let lfe = bits.read(1)? == 1;
    if substream != 0 {
        return None;
    }
    bits.skip(5)?;
    let programs = if mode == 0 { 2 } else { 1 };
    for _ in 0..programs {
        bits.skip(5)?;
        if bits.read(1)? != 0 {
            bits.skip(8)?;
        }
    }
    let mut channel_map = 0_u16;
    if frame_type == EAC3_DEPENDENT && bits.read(1)? != 0 {
        channel_map = u16::try_from(bits.read(16)?).ok()?;
        let mut extra = 0_u64;
        for (bit, &channels) in EAC3_CHANNEL_MAP.iter().enumerate() {
            if channel_map & (1_u16 << (15 - bit)) != 0 {
                extra |= channels;
            }
        }
        if extra.count_ones() > 16 {
            return None;
        }
    }
    Some(Ac3Header {
        frame_type,
        frame_size,
        blocks,
        sample_rate,
        mask: AC3_MODE_MASKS[mode] | if lfe { LFE_BIT } else { 0 },
        channel_map,
    })
}

/// Speakers `FFmpeg`'s AC-3 or E-AC-3 decoder produces for a packet, including channels added by
/// an E-AC-3 dependent substream.
#[must_use]
pub fn ac3_speakers(packet: &[u8]) -> Option<Vec<Speaker>> {
    let first = ac3_header(packet)?;
    if first.frame_type == EAC3_DEPENDENT {
        return None;
    }
    let mut mask = first.mask;
    if first.frame_size > 0
        && packet.len().saturating_sub(first.frame_size) > 16
        && let Some(next) = ac3_header(&packet[first.frame_size..])
        && next.frame_type == EAC3_DEPENDENT
        && next.blocks == first.blocks
        && next.sample_rate == first.sample_rate
    {
        for (bit, &channels) in EAC3_CHANNEL_MAP.iter().enumerate() {
            if next.channel_map & (1_u16 << (15 - bit)) != 0 {
                mask |= channels;
            }
        }
    }
    Some(speakers_of_mask(mask))
}

/// The most bytes of a packet that [`packet_sound`] reads: an E-AC-3 frame of 4096 bytes (ETSI TS
/// 102 366 E.1.3.1) and the header of the one after it lie within.
pub(crate) const PACKET_SOUND_BYTES: u32 = 16 << 10;

/// What a packet's own headers say of its sound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PacketSound {
    /// Channels the packet decodes to.
    pub channels: u32,
    /// Their speakers in `FFmpeg`'s native order, for AC-3 and E-AC-3.
    pub speakers: Option<SpeakerLayout>,
    /// Samples per second.
    pub sample_rate: u32,
}

impl PacketSound {
    pub(crate) fn correct(self, audio: &mut AudioTrack) {
        audio.channels = self.channels;
        audio.sample_rate = self.sample_rate;
        if self.speakers.is_some() {
            audio.speakers = self.speakers;
        }
    }
}

pub(crate) const fn states_its_own_sound(codec: AudioCodec) -> bool {
    matches!(
        codec,
        AudioCodec::Ac3 | AudioCodec::Eac3 | AudioCodec::Mp2 | AudioCodec::Mp3
    )
}

/// The sound of an AC-3, E-AC-3, MP2 or MP3 packet, which a container may state wrongly; `None`
/// for other codecs and for a packet without a readable header. The start of a packet is enough.
#[must_use]
pub fn packet_sound(codec: AudioCodec, packet: &[u8]) -> Option<PacketSound> {
    match codec {
        AudioCodec::Ac3 | AudioCodec::Eac3 => {
            let speakers = ac3_speakers(packet)?;
            Some(PacketSound {
                channels: u32::try_from(speakers.len()).ok()?,
                speakers: SpeakerLayout::new(&speakers),
                sample_rate: ac3_header(packet)?.sample_rate,
            })
        }
        AudioCodec::Mp2 | AudioCodec::Mp3 => {
            let header = mpeg::decode(u32::from_be_bytes(*packet.first_chunk()?))?;
            Some(PacketSound {
                channels: header.channels,
                speakers: None,
                sample_rate: header.sample_rate,
            })
        }
        _ => None,
    }
}

const DTS_MODE_MASKS: [u64; 10] = [
    FC,
    FL | FR,
    FL | FR,
    FL | FR,
    FL | FR,
    FL | FR | FC,
    FL | FR | BC,
    FL | FR | FC | BC,
    FL | FR | SL | SR,
    FL | FR | FC | SL | SR,
];

const DTS_CORE_SYNC: u32 = 0x7ffe_8001;
const DTS_CORE_SYNC_LE: u32 = 0xfe7f_0180;
const DTS_SUBSTREAM_SYNC: u32 = 0x6458_2025;

/// Speakers of a core-only DTS packet, matching `FFmpeg`'s `ff_dca_parse_core_frame_header`.
/// Returns `None` for channel extensions or extension substreams.
#[must_use]
pub fn dts_speakers(packet: &[u8]) -> Option<Vec<Speaker>> {
    if packet.len() < 16 {
        return None;
    }
    let sync = u32::from_be_bytes([packet[0], packet[1], packet[2], packet[3]]);
    let swapped;
    let frame = if sync == DTS_CORE_SYNC_LE {
        let len = packet.len() & !1;
        let mut bytes = vec![0_u8; len];
        for at in (0..len).step_by(2) {
            bytes[at] = packet[at + 1];
            bytes[at + 1] = packet[at];
        }
        swapped = bytes;
        swapped.as_slice()
    } else if sync == DTS_CORE_SYNC {
        packet
    } else {
        return None;
    };
    let mut bits = Bits::new(frame, 32);
    bits.skip(1)?;
    if bits.read(5)? + 1 != 32 {
        return None;
    }
    bits.skip(1)?;
    if (bits.read(7)? + 1) & 7 != 0 {
        return None;
    }
    let frame_size = (bits.read(14)? as usize) + 1;
    if frame_size < 96 {
        return None;
    }
    let mode = bits.read(6)? as usize;
    let base_mask = *DTS_MODE_MASKS.get(mode)?;
    bits.skip(4 + 5)?;
    if bits.read(1)? != 0 {
        return None;
    }
    bits.skip(4)?;
    let extension_type = bits.read(3)?;
    let extension = bits.read(1)? == 1;
    bits.skip(1)?;
    let lfe = bits.read(2)?;
    if lfe == 3 {
        return None;
    }
    if extension && matches!(extension_type, 0 | 6) {
        return None;
    }
    if let Some(sub) = frame.get(frame_size..frame_size + 4)
        && u32::from_be_bytes([sub[0], sub[1], sub[2], sub[3]]) == DTS_SUBSTREAM_SYNC
    {
        return None;
    }
    Some(speakers_of_mask(
        base_mask | if lfe != 0 { LFE_BIT } else { 0 },
    ))
}

// Vorbis and Opus mapping family 1 layouts as `FFmpeg` reorders them.
const VORBIS_FFMPEG_MASKS: [u64; 8] = [
    FC,
    FL | FR,
    FL | FR | FC,
    FL | FR | BL | BR,
    FL | FR | FC | BL | BR,
    FL | FR | FC | LFE_BIT | BL | BR,
    FL | FR | FC | LFE_BIT | BC | SL | SR,
    FL | FR | FC | LFE_BIT | BL | BR | SL | SR,
];

// RFC 9639 / `FFmpeg` `flac_channel_layouts`.
pub(crate) const FLAC_FFMPEG_MASKS: [u64; 8] = [
    FC,
    FL | FR,
    FL | FR | FC,
    FL | FR | BL | BR,
    FL | FR | FC | SL | SR,
    FL | FR | FC | LFE_BIT | SL | SR,
    FL | FR | FC | LFE_BIT | BC | SL | SR,
    FL | FR | FC | LFE_BIT | BL | BR | SL | SR,
];

fn fixed_mask_speakers(masks: &[u64; 8], channels: u32) -> Option<Vec<Speaker>> {
    let index = channels.checked_sub(1)? as usize;
    Some(speakers_of_mask(*masks.get(index)?))
}

fn adts_configuration(channels: u32) -> Option<u8> {
    match channels {
        1 => Some(1),
        2 => Some(2),
        3 => Some(3),
        4 => Some(4),
        5 => Some(5),
        6 => Some(6),
        8 => Some(7),
        _ => None,
    }
}

/// Speaker layout the codec's decoder sets, or whether the container decides.
#[must_use]
pub fn codec_layout(
    codec: Option<&str>,
    description: Option<&[u8]>,
    channels: u32,
    packet: Option<&[u8]>,
) -> CodecLayout {
    match codec {
        Some("aac") => {
            let synthetic;
            let config = match description {
                Some(bytes) => Some(bytes),
                None => {
                    if let Some(cfg) = adts_configuration(channels) {
                        synthetic = [0x11, 0x80 | (cfg << 3)];
                        Some(synthetic.as_slice())
                    } else {
                        None
                    }
                }
            };
            if let Some(config) = config {
                match aac_speakers(config) {
                    AacLayout::Declared(speakers) => {
                        if u32::try_from(speakers.len()) == Ok(channels) {
                            return CodecLayout::Declared(speakers);
                        }
                        return if channels <= 2 {
                            fixed_mask_speakers(&VORBIS_FFMPEG_MASKS, channels)
                                .map_or(CodecLayout::Unspecified, CodecLayout::Declared)
                        } else {
                            CodecLayout::Unspecified
                        };
                    }
                    AacLayout::Unspecified => return CodecLayout::Unspecified,
                    AacLayout::Invalid => {}
                }
            }
        }
        Some("opus") => {
            let family = description.map_or(0, opus_mapping_family);
            if family == 1 || (channels <= 2 && family == 0) {
                return fixed_mask_speakers(&VORBIS_FFMPEG_MASKS, channels)
                    .map_or(CodecLayout::Unspecified, CodecLayout::Declared);
            }
            return CodecLayout::Unspecified;
        }
        Some("vorbis") => {
            return fixed_mask_speakers(&VORBIS_FFMPEG_MASKS, channels)
                .map_or(CodecLayout::Unspecified, CodecLayout::Declared);
        }
        Some("flac") => {
            return fixed_mask_speakers(&FLAC_FFMPEG_MASKS, channels)
                .map_or(CodecLayout::Unspecified, CodecLayout::Declared);
        }
        Some("ac3" | "eac3") => {
            if let Some(packet) = packet {
                return match ac3_speakers(packet) {
                    Some(speakers) => CodecLayout::Declared(speakers),
                    None => CodecLayout::DeferToContainer,
                };
            }
        }
        Some("dts") => {
            return packet
                .and_then(dts_speakers)
                .map_or(CodecLayout::Unspecified, CodecLayout::Declared);
        }
        _ => {}
    }
    if channels <= 2 {
        fixed_mask_speakers(&VORBIS_FFMPEG_MASKS, channels)
            .map_or(CodecLayout::Unspecified, CodecLayout::Declared)
    } else {
        CodecLayout::DeferToContainer
    }
}

/// Speakers declared by a codec's own headers in `FFmpeg`'s decoder plane order, when they match
/// `channels` and name at least one loudspeaker.
#[must_use]
pub fn codec_speakers(
    codec: Option<&str>,
    description: Option<&[u8]>,
    channels: u32,
    packet: Option<&[u8]>,
) -> Option<Vec<Speaker>> {
    match codec_layout(codec, description, channels, packet) {
        CodecLayout::Declared(speakers) if u32::try_from(speakers.len()) == Ok(channels) => {
            declared_speakers(speakers)
        }
        _ => None,
    }
}

/// Fixture key for the stream property that decides browser decoder plane order, or `None` when
/// order cannot vary.
#[must_use]
pub fn decoder_order_key(
    codec: Option<&str>,
    description: Option<&[u8]>,
    channels: u32,
    packet: Option<&[u8]>,
) -> Option<String> {
    if channels <= 2 {
        return None;
    }
    match codec? {
        "aac" => match description {
            None => Some(format!("aac:adts:{}", adts_configuration(channels)?)),
            Some(config) => {
                if let Some(configuration) = aac_channel_configuration(config) {
                    Some(format!("aac:{configuration}"))
                } else {
                    Some(format!("aac:pce:{}", aac_program_config_elements(config)?))
                }
            }
        },
        "opus" => {
            (description.map_or(0, opus_mapping_family) == 1).then(|| format!("opus:1:{channels}"))
        }
        "vorbis" => Some(format!("vorbis:{channels}")),
        codec @ ("ac3" | "eac3") => {
            let speakers = ac3_speakers(packet?)?;
            let names: Vec<&str> = speakers.into_iter().map(Speaker::name).collect();
            Some(format!("{codec}:{}", names.join(" ")))
        }
        _ => None,
    }
}
