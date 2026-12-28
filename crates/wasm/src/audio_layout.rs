//! Audio speaker layout bindings backed by `alpha2-container`.

use alpha2_container::{AacLayout, AudioCodec, CodecLayout, FourCc, ParametricStereo};
use alpha2_media::{Speaker, SpeakerLayout};
use wasm_bindgen::prelude::*;

fn speaker_names(speakers: &[Speaker]) -> Vec<String> {
    speakers
        .iter()
        .map(|speaker| speaker.name().to_owned())
        .collect()
}

fn layout_names(layout: Option<SpeakerLayout>) -> Option<Vec<String>> {
    layout.map(|layout| speaker_names(layout.speakers()))
}

/// Speakers of a native-order channel mask in bit order.
#[wasm_bindgen(js_name = audioSpeakersOfMask)]
#[must_use]
pub fn audio_speakers_of_mask(mask: u64) -> Vec<String> {
    speaker_names(&alpha2_container::speakers_of_mask(mask))
}

/// Inserts `LFE` into `speakers` in native `FFmpeg` channel order, returning JSON
/// `{"speakers": [...], "lfePlane": index}` or `undefined`.
#[wasm_bindgen(js_name = audioSpeakersWithLfe)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes string arrays by value."
)]
pub fn audio_speakers_with_lfe(speakers: Vec<String>) -> Option<String> {
    let parsed: Option<Vec<Speaker>> = speakers
        .iter()
        .map(|name| Speaker::from_name(name))
        .collect();
    let (updated, lfe_plane) = alpha2_container::speakers_with_lfe(&parsed?)?;
    serde_json::to_string(&serde_json::json!({
        "speakers": speaker_names(&updated),
        "lfePlane": lfe_plane,
    }))
    .ok()
}

/// Speakers of a `WAVE_FORMAT_EXTENSIBLE` channel mask in a `fmt ` payload.
#[wasm_bindgen(js_name = wavAudioSpeakers)]
#[must_use]
pub fn wav_audio_speakers(fmt: &[u8], channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::wav_fmt_speakers(fmt, channels))
}

/// Speakers declared by a `QuickTime` `chan` payload after its version and flags.
#[wasm_bindgen(js_name = movChanAudioSpeakers)]
#[must_use]
pub fn mov_chan_audio_speakers(chan: &[u8], channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::mov_chan_speakers(chan, channels))
}

/// Speakers declared by an ISO `chnl` payload after its version and flags.
#[wasm_bindgen(js_name = chnlAudioSpeakers)]
#[must_use]
pub fn chnl_audio_speakers(chnl: &[u8], channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::iso_chnl_speakers(chnl, channels))
}

/// Speakers declared by a `chan` or version-0 `chnl` box inside an MP4 `moov` box.
#[wasm_bindgen(js_name = mp4MoovAudioSpeakers)]
#[must_use]
pub fn mp4_moov_audio_speakers(moov: &[u8], track_id: u32, channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::mp4_moov_speakers(
        moov, track_id, channels,
    ))
}

/// Speakers declared by a `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` entry in a FLAC `VORBIS_COMMENT`.
#[wasm_bindgen(js_name = flacCommentAudioSpeakers)]
#[must_use]
pub fn flac_comment_audio_speakers(block: &[u8], channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::flac_comment_speakers(block, channels))
}

/// Speakers declared by a `WAVEFORMATEXTENSIBLE_CHANNEL_MASK` comment inside Matroska FLAC
/// `CodecPrivate` bytes.
#[wasm_bindgen(js_name = flacDescriptionAudioSpeakers)]
#[must_use]
pub fn flac_description_audio_speakers(description: &[u8], channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::flac_description_speakers(
        description,
        channels,
    ))
}

/// AAC channel configuration from an `AudioSpecificConfig`, or `undefined` when truncated or `0`.
#[wasm_bindgen(js_name = aacChannelConfiguration)]
#[must_use]
pub fn aac_channel_configuration(config: &[u8]) -> Option<u32> {
    alpha2_container::aac_channel_configuration(config).map(u32::from)
}

/// PCE output elements as type and position letters, or `undefined`.
#[wasm_bindgen(js_name = aacProgramConfigElements)]
#[must_use]
pub fn aac_program_config_elements(config: &[u8]) -> Option<String> {
    alpha2_container::aac_program_config_elements(config)
}

/// Speakers of an `AudioSpecificConfig` as JSON: a speaker array, `"null"` when unspecified, or
/// `undefined` when invalid.
#[wasm_bindgen(js_name = aacAudioSpeakers)]
#[must_use]
pub fn aac_audio_speakers(config: &[u8]) -> Option<String> {
    match alpha2_container::aac_speakers(config) {
        AacLayout::Declared(speakers) => serde_json::to_string(&speaker_names(&speakers)).ok(),
        AacLayout::Unspecified => Some("null".to_owned()),
        AacLayout::Invalid => None,
    }
}

/// Whether a mono AAC track may decode to a stereo pair: `"signalled"`, `"possible"` or
/// `"absent"`. Without a config (ADTS) only the frames tell, so `"possible"`.
#[wasm_bindgen(js_name = aacParametricStereo)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional byte arrays by value."
)]
pub fn aac_parametric_stereo(config: Option<Vec<u8>>) -> String {
    match alpha2_container::aac_parametric_stereo(config.as_deref()) {
        ParametricStereo::Signalled => "signalled",
        ParametricStereo::Possible => "possible",
        ParametricStereo::Absent => "absent",
    }
    .to_owned()
}

/// Seconds of sound a decoder decodes before a seek target so that the samples from the target on
/// are those of a straight decode. `codec` is a short name as `codecAudioSpeakers` takes, `config`
/// an AAC track's `AudioSpecificConfig` and `rate` the coded sample rate.
#[wasm_bindgen(js_name = audioSeekPreroll)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional strings and byte arrays by value."
)]
pub fn audio_seek_preroll(codec: Option<String>, config: Option<Vec<u8>>, rate: u32) -> f64 {
    let codec = match codec.as_deref() {
        Some("aac") => AudioCodec::Aac,
        Some("mp3") => AudioCodec::Mp3,
        Some("opus") => AudioCodec::Opus,
        Some("vorbis") => AudioCodec::Vorbis,
        Some("ac3") => AudioCodec::Ac3,
        Some("eac3") => AudioCodec::Eac3,
        Some("dts") => AudioCodec::Dts,
        _ => AudioCodec::Other(FourCc([0; 4])),
    };
    let preroll = alpha2_container::audio_seek_preroll(&codec, config.as_deref(), rate);
    f64::from(preroll.samples) / f64::from(preroll.rate)
}

/// Speakers `FFmpeg`'s AC-3 or E-AC-3 decoder produces for a packet.
#[wasm_bindgen(js_name = ac3AudioSpeakers)]
#[must_use]
pub fn ac3_audio_speakers(packet: &[u8]) -> Option<Vec<String>> {
    alpha2_container::ac3_speakers(packet).map(|speakers| speaker_names(&speakers))
}

/// Speakers of a core-only DTS packet.
#[wasm_bindgen(js_name = dtsAudioSpeakers)]
#[must_use]
pub fn dts_audio_speakers(packet: &[u8]) -> Option<Vec<String>> {
    alpha2_container::dts_speakers(packet).map(|speakers| speaker_names(&speakers))
}

/// `OpusHead` channel mapping family; `0` without a valid `OpusHead`.
#[wasm_bindgen(js_name = opusMappingFamily)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional byte arrays by value."
)]
pub fn opus_mapping_family(description: Option<Vec<u8>>) -> u8 {
    description
        .as_deref()
        .map_or(0, alpha2_container::opus_mapping_family)
}

/// Speakers declared by a codec's own headers in `FFmpeg`'s decoder plane order.
#[wasm_bindgen(js_name = codecAudioSpeakers)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional strings and byte arrays by value."
)]
pub fn codec_audio_speakers(
    codec: Option<String>,
    description: Option<Vec<u8>>,
    channels: u32,
    packet: Option<Vec<u8>>,
) -> Option<Vec<String>> {
    alpha2_container::codec_speakers(
        codec.as_deref(),
        description.as_deref(),
        channels,
        packet.as_deref(),
    )
    .map(|speakers| speaker_names(&speakers))
}

/// Speaker layout from a codec's own headers as JSON: a speaker array, `"null"` when unspecified,
/// or `undefined` when the container decides.
#[wasm_bindgen(js_name = decoderAudioLayout)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional strings and byte arrays by value."
)]
pub fn decoder_audio_layout(
    codec: Option<String>,
    description: Option<Vec<u8>>,
    channels: u32,
    packet: Option<Vec<u8>>,
) -> Option<String> {
    match alpha2_container::codec_layout(
        codec.as_deref(),
        description.as_deref(),
        channels,
        packet.as_deref(),
    ) {
        CodecLayout::Declared(speakers) => serde_json::to_string(&speaker_names(&speakers)).ok(),
        CodecLayout::Unspecified => Some("null".to_owned()),
        CodecLayout::DeferToContainer => None,
    }
}

/// Fixture key for the stream property that decides browser decoder plane order.
#[wasm_bindgen(js_name = decoderOrderKey)]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "wasm-bindgen passes optional strings and byte arrays by value."
)]
pub fn decoder_order_key(
    codec: Option<String>,
    description: Option<Vec<u8>>,
    channels: u32,
    packet: Option<Vec<u8>>,
) -> Option<String> {
    alpha2_container::decoder_order_key(
        codec.as_deref(),
        description.as_deref(),
        channels,
        packet.as_deref(),
    )
}
