#![no_main]

use alpha2_container::{
    aac_channel_configuration, aac_parametric_stereo, aac_program_config_elements, aac_speakers,
    ac3_speakers, codec_layout, codec_speakers, decoder_order_key, dts_speakers,
};
use libfuzzer_sys::fuzz_target;

const CODECS: [Option<&str>; 8] = [
    Some("aac"),
    Some("opus"),
    Some("vorbis"),
    Some("flac"),
    Some("ac3"),
    Some("eac3"),
    Some("dts"),
    None,
];

fuzz_target!(|data: &[u8]| {
    let [selector, channels, described, rest @ ..] = data else {
        return;
    };
    let codec = CODECS[usize::from(*selector) % CODECS.len()];
    let channels = u32::from(*channels);
    let split = usize::from(*described).min(rest.len());
    let (description, packet) = rest.split_at(split);
    let description = (*described != 0).then_some(description);
    let packet = (!packet.is_empty()).then_some(packet);
    let _ = codec_layout(codec, description, channels, packet);
    let _ = codec_speakers(codec, description, channels, packet);
    let _ = decoder_order_key(codec, description, channels, packet);
    let _ = aac_speakers(rest);
    let _ = aac_parametric_stereo(description);
    let _ = aac_channel_configuration(rest);
    let _ = aac_program_config_elements(rest);
    let _ = ac3_speakers(rest);
    let _ = dts_speakers(rest);
});
