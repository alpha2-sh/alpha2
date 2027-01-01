#![no_main]

//! H.264 and HEVC parameter sets (`avcC`, `hvcC` or Annex B), HEVC packets, AV1 sequence headers and
//! VP9 frame headers.

use alpha2_container::hevc_pictures::HevcPictures;
use alpha2_container::parameter_sets::{
    HeaderCodec, ParameterSetCodec, avc_decoder_config, crop_window, hevc_decoder_config,
    hevc_layers, hevc_nal_length_size, leading_crop, length_prefixed_units, sequence_facts,
    sequence_facts_in_use, stream_facts, vp9_format,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    for codec in [ParameterSetCodec::H264, ParameterSetCodec::Hevc] {
        let _ = sequence_facts(codec, bytes);
        let _ = crop_window(codec, bytes);
        let _ = leading_crop(codec, bytes);
    }
    let split = bytes
        .first()
        .map_or(0, |at| usize::from(*at))
        .min(bytes.len());
    let (record, packet) = bytes.split_at(split);
    for codec in [ParameterSetCodec::H264, ParameterSetCodec::Hevc] {
        let _ = sequence_facts_in_use(codec, record, packet);
    }
    for codec in [HeaderCodec::H264, HeaderCodec::Hevc, HeaderCodec::Av1] {
        let _ = stream_facts(codec, bytes, &[]);
        let _ = stream_facts(codec, &[], bytes);
        let _ = stream_facts(codec, record, packet);
    }
    let _ = hevc_layers(bytes);
    let _ = hevc_nal_length_size(bytes);
    let mut pictures = HevcPictures::new(record);
    let _ = pictures.next(packet);
    let _ = pictures.next(bytes);
    let _ = vp9_format(bytes);
    let _ = length_prefixed_units(bytes);
    if let Some(config) = avc_decoder_config(bytes) {
        let _ = sequence_facts(ParameterSetCodec::H264, &config);
    }
    if let Some(config) = hevc_decoder_config(bytes) {
        let _ = sequence_facts(ParameterSetCodec::Hevc, &config);
        let _ = hevc_layers(&config);
    }
});
