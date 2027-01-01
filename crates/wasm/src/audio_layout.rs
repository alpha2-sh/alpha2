//! Audio speaker layout bindings backed by `alpha2-container`.

use alpha2_container::{
    AacLayout, AudioCodec, CodecLayout, CountedTrack, FourCc, Mp3Edges, ParametricStereo, PcmFormat,
};
use alpha2_media::{Speaker, SpeakerLayout};
use wasm_bindgen::prelude::*;

use crate::resample::{index, number};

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

/// Speakers declared by the `chan` or version-0 `chnl` box of an MP4 `moov` box's audio track
/// `number`, counted from 1 in file order.
#[wasm_bindgen(js_name = mp4MoovAudioSpeakers)]
#[must_use]
pub fn mp4_moov_audio_speakers(moov: &[u8], number: u32, channels: u32) -> Option<Vec<String>> {
    layout_names(alpha2_container::mp4_moov_speakers(moov, number, channels))
}

/// Whether an Ogg file holds several streams one after another, by its first and last 64 KiB.
#[wasm_bindgen(js_name = oggIsChained)]
#[must_use]
pub fn ogg_is_chained(head: &[u8], tail: &[u8]) -> bool {
    alpha2_container::ogg_is_chained(head, tail)
}

/// Whether the sample descriptions in the `stsd` box of an MP4 or `QuickTime` sound track need
/// decoders of different settings. `ftyp` is the payload of the file's `ftyp` box.
#[wasm_bindgen(js_name = audioSettingsChange)]
#[must_use]
pub fn audio_settings_change(ftyp: &[u8], stsd: &[u8]) -> bool {
    alpha2_container::sound_settings_change(ftyp, stsd)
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

/// The sound of an AC-3, E-AC-3, MP2 or MP3 packet, which a container may state wrongly, as JSON
/// `{"channels", "sampleRate"}`. `codec` is as `audioPacketSeconds` takes it; `undefined` for other
/// codecs and for a packet without a readable header.
#[wasm_bindgen(js_name = packetSound)]
#[must_use]
pub fn packet_sound(codec: &str, packet: &[u8]) -> Option<String> {
    let sound = alpha2_container::packet_sound(codec_named(codec)?, packet)?;
    let sound = serde_json::json!({
        "channels": sound.channels,
        "sampleRate": sound.sample_rate,
    });
    Some(sound.to_string())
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

/// How long an audio packet lasts in seconds by its codec's framing, for a demuxer that found no
/// stated duration. `codec` is `mediabunny`'s codec name or the container's codec ID; `undefined`
/// when the packet does not parse.
#[wasm_bindgen(js_name = audioPacketSeconds)]
#[must_use]
pub fn audio_packet_seconds(
    codec: &str,
    config: &[u8],
    sample_rate: u32,
    channels: u32,
    packet: &[u8],
) -> Option<f64> {
    let codec = codec_named(codec)?;
    alpha2_container::audio_packet_seconds(codec, config, sample_rate, channels, packet)
}

/// Where the first sound decoded after an open or a seek starts, so that a seek gives the samples
/// of a decode from the start. Times count `1 / timeResolution` seconds.
#[wasm_bindgen]
pub struct AudioPlaces {
    places: alpha2_container::AudioPlaces,
}

#[wasm_bindgen]
impl AudioPlaces {
    /// Before the scan of a track's first packets. `codec` is as `audioPacketSeconds` takes it, and
    /// `sampleRate` the rate the track decodes at.
    ///
    /// # Errors
    /// Rejects a time resolution that is not a whole number.
    #[wasm_bindgen(constructor)]
    pub fn new(
        codec: &str,
        config: &[u8],
        sample_rate: u32,
        channels: u32,
        time_resolution: f64,
    ) -> Result<Self, JsValue> {
        Ok(Self {
            places: alpha2_container::AudioPlaces::new(CountedTrack {
                codec: codec_named(codec).unwrap_or(AudioCodec::Other(FourCc([0; 4]))),
                config,
                sample_rate,
                channels,
                time_base: (1, index(time_resolution, "timeResolution")?),
            }),
        })
    }

    /// Whether `times`, of a track's first packets, are rounded so far or so uneven that a track
    /// needs its places. Otherwise its times are exact. `packetFrames` is how many samples each of
    /// the packets holds, empty when that is unknown.
    ///
    /// # Errors
    /// Rejects a time or time resolution that is not a whole number.
    #[wasm_bindgen(js_name = mayRound)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "wasm-bindgen passes arrays by value."
    )]
    pub fn may_round(
        times: Vec<f64>,
        packet_frames: Vec<u32>,
        time_resolution: f64,
        sample_rate: u32,
    ) -> Result<bool, JsValue> {
        let times = times
            .iter()
            .map(|time| index(*time, "times"))
            .collect::<Result<Vec<_>, _>>()?;
        let resolution = index(time_resolution, "timeResolution")?;
        let packets = times
            .iter()
            .copied()
            .zip(packet_frames.into_iter().map(i64::from))
            .collect::<Vec<_>>();
        let places = alpha2_time::AudioTimes::may_round(&times, 1, resolution, sample_rate)
            || alpha2_time::AudioTimes::of(&packets, 1, resolution, sample_rate)
                == alpha2_time::AudioTimes::Uneven;
        Ok(places)
    }

    /// Takes the packet at `time`, in the order of the stream.
    ///
    /// # Errors
    /// Rejects a time that is not a whole number.
    pub fn push(&mut self, time: f64, packet: &[u8]) -> Result<(), JsValue> {
        self.places.push(index(time, "time")?, packet);
        Ok(())
    }

    /// Whether another of the first packets would tell more about the stream.
    #[must_use]
    pub fn scans(&mut self) -> bool {
        self.places.scans()
    }

    /// Ends the scan of the first packets.
    pub fn open(&mut self) {
        self.places.open();
    }

    /// Forgets the packets taken. After a seek, the ones from there on are pushed anew.
    pub fn restart(&mut self) {
        self.places.restart();
    }

    /// Seconds of packets before `target`, in seconds, that a seek to it reads to find its place.
    #[wasm_bindgen(js_name = seekReach)]
    #[must_use]
    pub fn seek_reach(&self, target: f64) -> f64 {
        let per_second = number(alpha2_time::TICKS_PER_SECOND);
        #[expect(clippy::cast_possible_truncation, reason = "a float cast saturates")]
        let target = alpha2_time::MediaTime::from_ticks((target * per_second).floor() as i64);
        number(self.places.seek_reach(target).ticks()) / per_second
    }

    /// Whether `SoundStretches` places the track's sound, not [`Self::place`].
    #[wasm_bindgen(js_name = isUneven)]
    #[must_use]
    pub fn is_uneven(&self) -> bool {
        self.places.is_uneven()
    }

    /// The start of the first `frames` samples decoded after an open or a seek, which the time
    /// `time` puts at sample `at`.
    ///
    /// # Errors
    /// Rejects a position or a time that is not a whole number.
    pub fn place(&self, at: f64, frames: u32, time: f64) -> Result<f64, JsValue> {
        let (at, time) = (index(at, "at")?, index(time, "time")?);
        Ok(number(self.places.place(at, i64::from(frames), time)))
    }
}

fn codec_named(name: &str) -> Option<AudioCodec> {
    let pcm = |format: &str| {
        let digits = format.trim_start_matches(|first: char| !first.is_ascii_digit());
        let bits = digits.trim_end_matches("be").parse().ok()?;
        Some(AudioCodec::Pcm(PcmFormat {
            bits,
            float: format.starts_with('f'),
            big_endian: format.ends_with("be"),
            signed: !format.starts_with('u'),
        }))
    };
    match name {
        "aac" => Some(AudioCodec::Aac),
        "opus" => Some(AudioCodec::Opus),
        "vorbis" => Some(AudioCodec::Vorbis),
        "flac" => Some(AudioCodec::Flac),
        "mp3" => Some(AudioCodec::Mp3),
        "ac3" => Some(AudioCodec::Ac3),
        "eac3" => Some(AudioCodec::Eac3),
        "ulaw" | "alaw" => pcm("u8"),
        _ if name.starts_with("A_MPEG/L2") || name == ".mp2" => Some(AudioCodec::Mp2),
        _ if name.starts_with("A_DTS") || name.starts_with("dts") => Some(AudioCodec::Dts),
        _ => name.strip_prefix("pcm-").and_then(pcm),
    }
}

/// Where the sound of an MP3 file ends in seconds. `head` is the first 128 KiB after
/// its `ID3v2` tags, `tail` the last 160 bytes and `byte_length` the length from `head` on.
///
/// `undefined` when the file has no frame count that agrees with its length; then pass the start
/// and end of its last frame, which loses the encoder's padding.
#[wasm_bindgen(js_name = mp3PresentedEnd)]
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "A file's length is a whole number of bytes."
)]
pub fn mp3_presented_end(
    head: &[u8],
    tail: &[u8],
    byte_length: f64,
    last_frame_start: Option<f64>,
    last_frame_end: Option<f64>,
) -> Option<f64> {
    let edges = Mp3Edges {
        head,
        tail,
        byte_length: byte_length as u64,
    };
    edges.presented_end(last_frame_start.zip(last_frame_end))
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
