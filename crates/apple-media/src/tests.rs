//! The backend conformance suite on `VideoToolbox` and `AudioToolbox`, run on macOS, in the iOS
//! simulator, or on a device with the corpus copied to `ALPHA2_TESTS_DIR`.

// The capability probes call the media frameworks directly.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::Arc;

use alpha2_backend_conformance::{ContainerBackend, conformance_tests, corpus};
use alpha2_container::parameter_sets::vp9_format;
use alpha2_container::{AudioCodec, Packet, TrackInfo, TrackKind, VideoCodec};
use alpha2_host_media::audio_stream::{AudioDecodeBackend as _, AudioPoll, WithPcm};
use alpha2_host_media::video_stream::{BackendError, DecodePreference, VideoBackends};
use alpha2_media::ColorMetadata;
use objc2_audio_toolbox::{
    kAudioFormatProperty_AvailableDecodeNumberChannels, kAudioFormatProperty_DecodeFormatIDs,
};
use objc2_core_audio_types::AudioStreamBasicDescription;
use objc2_core_foundation::{CFData, CFRetained, CFString};
use objc2_core_media::{
    CMFormatDescription, CMVideoFormatDescriptionCreate,
    kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms,
};
use objc2_video_toolbox::{
    VTDecompressionSession, kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder,
};

use crate::audio::{AudioToolboxAudio, format_property};
use crate::config::es_descriptor;
use crate::sys::{self, code, dictionary};
use crate::{AppleAudio, AppleVideo};

/// The default `kind` track of the file at `path`.
fn track(path: &Path, kind: TrackKind) -> Option<alpha2_container::TrackInfo> {
    let reader = alpha2_container::open(path).ok()?;
    let index = alpha2_container::default_track(reader.tracks(), kind)?;
    Some(reader.tracks()[index].clone())
}

/// The 32-bit words of an `AudioFormatGetProperty` result.
fn format_words(property: u32, specifier: &[u8]) -> Vec<u32> {
    format_property(property, specifier)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_ne_bytes(*word))
        .collect()
}

/// Whether `AudioToolbox` lists a decoder for the default audio track of `path` and, when it says,
/// for the track's channel count.
fn system_decodes_audio(path: &Path) -> bool {
    let Some(audio) = track(path, TrackKind::Audio).and_then(|track| track.audio) else {
        return false;
    };
    let id = match audio.codec {
        AudioCodec::Aac => code(*b"aac "),
        AudioCodec::Mp3 => code(*b".mp3"),
        AudioCodec::Opus => code(*b"opus"),
        AudioCodec::Flac => code(*b"flac"),
        AudioCodec::Alac => code(*b"alac"),
        AudioCodec::Ac3 => code(*b"ac-3"),
        AudioCodec::Eac3 => code(*b"ec-3"),
        _ => return false,
    };
    if !format_words(kAudioFormatProperty_DecodeFormatIDs, &[]).contains(&id) {
        return false;
    }
    let format = AudioStreamBasicDescription {
        mSampleRate: f64::from(audio.sample_rate),
        mFormatID: id,
        mFormatFlags: 0,
        mBytesPerPacket: 0,
        mFramesPerPacket: 0,
        mBytesPerFrame: 0,
        mChannelsPerFrame: audio.channels,
        mBitsPerChannel: 0,
        mReserved: 0,
    };
    // SAFETY: the description is plain data read as bytes.
    let specifier = unsafe {
        std::slice::from_raw_parts(
            ptr::from_ref(&format).cast::<u8>(),
            size_of::<AudioStreamBasicDescription>(),
        )
    };
    let channels = format_words(
        kAudioFormatProperty_AvailableDecodeNumberChannels,
        specifier,
    );
    channels.is_empty() || channels.contains(&audio.channels)
}

/// The `vpcC` record the first key frame of the default video track of `path` declares.
fn first_frame_vp9_record(path: &Path, color: Option<ColorMetadata>) -> Option<Vec<u8>> {
    let mut reader = alpha2_container::open(path).ok()?;
    let index = alpha2_container::default_track(reader.tracks(), TrackKind::Video)?;
    let id = reader.tracks()[index].id;
    let packet = reader.next_packet(id).ok()??;
    Some(vp9_format(&packet.data)?.vpcc_record(color).to_vec())
}

/// Whether a `VideoToolbox` session, hardware when `hardware` asks, opens for the default video
/// track of `path`, from its sample description or, for VP9 without one, its first key frame.
fn system_decodes_video(path: &Path, hardware: bool) -> bool {
    let Some(video) = track(path, TrackKind::Video).and_then(|track| track.video) else {
        return false;
    };
    let record = if video.codec == VideoCodec::Vp9 && video.codec_private.is_empty() {
        let Some(record) = first_frame_vp9_record(path, video.color) else {
            return false;
        };
        record
    } else {
        video.codec_private.to_vec()
    };
    let private = &record[..];
    let (codec_type, atom, body) = match video.codec {
        VideoCodec::H264 => (*b"avc1", "avcC", private.to_vec()),
        VideoCodec::Hevc => (*b"hvc1", "hvcC", private.to_vec()),
        VideoCodec::Av1 => (*b"av01", "av1C", private.to_vec()),
        VideoCodec::Vp9 => (*b"vp09", "vpcC", private.to_vec()),
        VideoCodec::Mpeg4Part2 => {
            let mut esds = vec![0; 4];
            esds.extend_from_slice(&es_descriptor(0x20, 4, private));
            (*b"mp4v", "esds", esds)
        }
        _ => return false,
    };
    if let Some(register) = sys::symbol(c"VTRegisterSupplementalVideoDecoderIfAvailable") {
        // SAFETY: the symbol is `void VTRegisterSupplementalVideoDecoderIfAvailable(CMVideoCodecType)`.
        let register: unsafe extern "C" fn(u32) = unsafe { std::mem::transmute(register) };
        // SAFETY: any codec type is accepted.
        unsafe { register(code(codec_type)) };
    }
    let atoms = dictionary(&[(&CFString::from_str(atom), &CFData::from_bytes(&body))]);
    // SAFETY: the key is a framework constant.
    let key = unsafe { kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms };
    let extensions = dictionary(&[(key, &atoms)]);
    let mut description: *const CMFormatDescription = ptr::null();
    // SAFETY: `extensions` is a property-list dictionary and `description` a valid out pointer.
    let status = unsafe {
        CMVideoFormatDescriptionCreate(
            None,
            code(codec_type),
            i32::try_from(video.width).unwrap_or(i32::MAX),
            i32::try_from(video.height).unwrap_or(i32::MAX),
            Some(extensions.as_opaque()),
            NonNull::from(&mut description),
        )
    };
    let Some(description) = NonNull::new(description.cast_mut()).filter(|_| status == 0) else {
        return false;
    };
    // SAFETY: a successful create returns a +1 reference.
    let description = unsafe { CFRetained::from_raw(description) };
    // SAFETY: a framework constant.
    let require = unsafe { kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder };
    let specification = dictionary(&[(require, sys::boolean(true))]);
    let mut session: *mut VTDecompressionSession = ptr::null_mut();
    // SAFETY: the specification holds the documented value type, no callback is needed for a
    // session that decodes nothing, and `session` is a valid out pointer.
    let status = unsafe {
        VTDecompressionSession::create(
            None,
            &description,
            hardware.then(|| specification.as_opaque()),
            None,
            ptr::null(),
            NonNull::from(&mut session),
        )
    };
    let Some(session) = NonNull::new(session) else {
        return false;
    };
    // SAFETY: a successful create returns a +1 reference.
    let session = unsafe { CFRetained::from_raw(session) };
    // SAFETY: the session is live and not used after this.
    unsafe { session.invalidate() };
    status == 0
}

/// The fixtures whether a system decodes depends on, and the probe that asks it.
enum Probe {
    Audio,
    /// Any video decoder.
    Video,
    /// A hardware video decoder: the software H.264 decoder opens sessions for streams beyond
    /// 8-bit 4:2:0 that it cannot decode, which the backend refuses.
    HardwareVideo,
}

fn probe(name: &str) -> Option<Probe> {
    Some(match name {
        "av1.mp4"
        | "av1-colocated.mp4"
        | "av1-bt601-full-untagged.mp4"
        | "av1-pq-untagged.mp4"
        | "cfr-bt709-limited.mp4"
        | "long-gop.mp4"
        | "vp9-128.webm"
        | "vp9.webm"
        | "vp9-bt601-full-untagged.webm"
        | "vp9-color.webm"
        | "vp9-pq-vpcc.mp4"
        | "vp9-alpha.webm" => Probe::Video,
        "hdr-pq.mp4" | "hdr-pq-topleft.mp4" => Probe::HardwareVideo,
        "audio-ac3-5.1.mp4"
        | "audio-ac3-5.1-stereo-entry.mp4"
        | "audio-eac3-5.0.mp4"
        | "audio-eac3-mono-stereo-entry.mp4"
        | "audio-aac-3.0.mp4"
        | "audio-adts-3.0.aac"
        | "audio-aac-quad.mp4"
        | "audio-aac-5.1.mp4"
        | "audio-aac-7.1.mp4"
        | "audio-opus-5.1.ogg"
        | "audio-opus-5.1.webm"
        | "audio-dts-5.1.mkv" => Probe::Audio,
        _ => return None,
    })
}

/// Whether the system decodes the file at `path`, for a fixture `probe` names.
fn system_decodes(path: &Path, probe: &Probe) -> bool {
    match probe {
        Probe::Audio => system_decodes_audio(path),
        Probe::Video => system_decodes_video(path, false),
        Probe::HardwareVideo => system_decodes_video(path, true),
    }
}

/// Refuses only what the container layer does not read and what the system itself declares no
/// decoder for, so the backend must open every fixture the system decodes.
fn refuses(name: &str) -> Option<&'static str> {
    match name.rsplit('.').next().unwrap_or_default() {
        "ts" | "avi" => return Some("the container layer reads no MPEG-TS or AVI"),
        _ => {}
    }
    let probe = probe(name)?;
    (!system_decodes(&corpus(name), &probe)).then_some("this system declares no decoder for it")
}

fn apple() -> ContainerBackend {
    ContainerBackend::new(
        "apple",
        Arc::new(AppleVideo::default()),
        Arc::new(WithPcm(AppleAudio)),
        refuses,
    )
}

conformance_tests!(apple());
alpha2_reader_conformance::reader_conformance_tests!(apple());

#[test]
fn a_crop_that_begins_midway_starts_with_its_picture_on_each_kind_of_decoder() {
    let video: Arc<dyn VideoBackends> = Arc::new(AppleVideo::default());
    if let Err(failures) =
        alpha2_backend_conformance::a_crop_that_begins_midway_on_each_kind_of_decoder(
            &video,
            &[DecodePreference::Hardware, DecodePreference::Software],
        )
    {
        panic!("{failures}");
    }
}

#[test]
fn every_keyframe_of_a_phone_recording_with_open_gops_starts_a_decode() {
    let Some(path) = std::env::var_os("ALPHA2_OPEN_GOP_RECORDING") else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::SampleMedia,
            "ALPHA2_OPEN_GOP_RECORDING names no recording"
        );
        return;
    };
    if let Err(failures) =
        alpha2_backend_conformance::sync_samples_decode_exactly(&apple(), Path::new(&path))
    {
        panic!("{failures}");
    }
}

#[test]
fn an_h264_decode_from_a_later_sync_sample_is_exact_or_refused_as_corrupt() {
    let outcome = alpha2_backend_conformance::sync_samples_decode_exactly(
        &apple(),
        &corpus("h264-open-gop.mp4"),
    );
    eprintln!("h264-open-gop.mp4 from each sync sample: {outcome:?}");
    if let Err(failures) = outcome {
        assert!(
            failures
                .lines()
                .all(|failure| failure.contains("seek") && failure.contains("corrupt input")),
            "{failures}"
        );
    }
}

/// Decodes the first picture of the default video track of `path`.
fn first_picture(path: &Path) -> Result<(), String> {
    use alpha2_backend_conformance::Backend as _;
    use alpha2_media::{CancelToken, DecodeEvent};
    let mut decoder = apple().open_video(path).map_err(|e| e.to_string())?;
    loop {
        match decoder.decode_next(&CancelToken::default()) {
            Ok(DecodeEvent::Video(_)) => return Ok(()),
            Ok(DecodeEvent::Retry) => {}
            Ok(event) => return Err(format!("{event:?}")),
            Err(error) => return Err(error.to_string()),
        }
    }
}

#[test]
fn every_probed_fixture_the_system_decodes_opens() {
    use alpha2_host_media::audio_stream::AudioBackends;
    let names = [
        "av1.mp4",
        "av1-colocated.mp4",
        "av1-bt601-full-untagged.mp4",
        "av1-pq-untagged.mp4",
        "cfr-bt709-limited.mp4",
        "long-gop.mp4",
        "vp9-128.webm",
        "vp9.webm",
        "vp9-bt601-full-untagged.webm",
        "vp9-color.webm",
        "vp9-pq-vpcc.mp4",
        "vp9-alpha.webm",
        "hdr-pq.mp4",
        "hdr-pq-topleft.mp4",
        "audio-ac3-5.1.mp4",
        "audio-ac3-5.1-stereo-entry.mp4",
        "audio-eac3-5.0.mp4",
        "audio-eac3-mono-stereo-entry.mp4",
        "audio-aac-3.0.mp4",
        "audio-adts-3.0.aac",
        "audio-aac-quad.mp4",
        "audio-aac-5.1.mp4",
        "audio-aac-7.1.mp4",
        "audio-opus-5.1.ogg",
        "audio-opus-5.1.webm",
        "audio-dts-5.1.mkv",
    ];
    let mut failures = Vec::new();
    for name in names {
        let probe = probe(name).expect("a probed fixture");
        let path = corpus(name);
        let opened = match probe {
            Probe::Audio => track(&path, TrackKind::Audio)
                .map(|track| AppleAudio.open(&track).map(drop).map_err(|e| e.to_string())),
            // Some sessions open at the first packet, so a video fixture opens when its first
            // picture decodes.
            Probe::Video | Probe::HardwareVideo => Some(first_picture(&path)),
        }
        .unwrap_or_else(|| Err("no track".into()));
        match (system_decodes(&path, &probe), opened) {
            (true, Err(error)) => failures.push(format!("{name}: the system decodes it: {error}")),
            (false, Ok(())) => failures.push(format!("{name}: opened without a system decoder")),
            _ => {}
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Samples by which a decoded tone of `frequency` Hz lags a sine starting at sample 0, measured
/// over 0.1 s to 0.3 s.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn tone_offset(samples: &[f32], frequency: f64, rate: u32) -> f64 {
    let step = std::f64::consts::TAU * frequency / f64::from(rate);
    let window = rate as usize / 10..rate as usize * 3 / 10;
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (index, sample) in samples
        .iter()
        .enumerate()
        .take(window.end)
        .skip(window.start)
    {
        let angle = step * index as f64;
        sine += f64::from(*sample) * angle.sin();
        cosine += f64::from(*sample) * angle.cos();
    }
    -cosine.atan2(sine) / step
}

/// A stereo libopus stream with a 300 Hz tone on the left and 500 Hz on the right, written to a
/// temporary file.
fn stereo_opus() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "alpha2-apple-opus-stereo-{}.ogg",
        std::process::id()
    ));
    std::fs::write(&path, include_bytes!("testdata/audio-opus-stereo.ogg")).expect("temp file");
    path
}

#[test]
fn decoded_tones_keep_their_timing() {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder, Speaker};
    let stereo = stereo_opus();
    // Codecs whose decoders drop leading samples or hold some back, and some that do neither.
    let cases = [
        ("audio-ac3-5.1.mp4", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-eac3-5.0.mp4", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-opus-5.1.ogg", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-opus-stereo.ogg", Speaker::FrontRight, 500.0, 48_000),
        ("audio-mp3-lame.mp3", Speaker::FrontCenter, 440.0, 44_100),
        ("audio-aac-5.1.mp4", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-flac-4.0.flac", Speaker::FrontLeft, 300.0, 48_000),
        ("audio-vorbis-5.1.ogg", Speaker::FrontLeft, 300.0, 48_000),
    ];
    let mut failures = Vec::new();
    for (name, speaker, frequency, rate) in cases {
        let path = if name == "audio-opus-stereo.ogg" {
            stereo.clone()
        } else {
            corpus(name)
        };
        if probe(name).is_some_and(|probe| !system_decodes(&path, &probe)) {
            continue;
        }
        let mut stream = AudioStream::open_file(
            &path,
            std::sync::Arc::new(WithPcm(AppleAudio)),
            rate,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let channel = stream
            .speakers()
            .speakers()
            .iter()
            .position(|named| *named == speaker)
            .expect("speaker");
        // The tone starts with the stream's first sample, after any skipped priming.
        let mut first = None;
        let mut samples = Vec::new();
        while let DecodeEvent::Audio(block) = stream
            .decode_next(&CancelToken::default())
            .unwrap_or_else(|error| panic!("{name}: {error}"))
        {
            let start = *first.get_or_insert(block.start_sample);
            let at = i64::try_from(samples.len()).expect("small");
            assert_eq!(block.start_sample - start, at, "{name}");
            samples.extend_from_slice(&block.channels[channel]);
        }
        let offset = tone_offset(&samples, frequency, rate);
        if offset.abs() > 1.0 {
            failures.push(format!("{name}: the tone is {offset:.2} samples late"));
        }
    }
    let _ = std::fs::remove_file(&stereo);
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn he_aac_v2_files_decode_to_their_stereo_pair() {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _};
    let decode = |name: &str| {
        AudioStream::open_file(
            &corpus(name),
            std::sync::Arc::new(WithPcm(AppleAudio)),
            48_000,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .map_err(|error| error.to_string())
        .and_then(|mut stream| {
            let channels = stream.speakers().speakers().len();
            let mut frames = 0;
            loop {
                match stream.decode_next(&CancelToken::default()) {
                    Ok(DecodeEvent::Audio(block)) => frames += block.frames(),
                    Ok(_) => break Ok((channels, frames)),
                    Err(error) => break Err(error.to_string()),
                }
            }
        })
    };
    let outcomes = [
        "audio-he-aac-v2.m4a",
        "audio-he-aac-v2.aac",
        "audio-adts.aac",
    ]
    .map(|name| (name, decode(name)));
    println!("(file, decoded channels and frames): {outcomes:?}");
    assert!(
        matches!(outcomes[0].1, Ok((2, frames)) if frames > 48_000)
            && matches!(outcomes[1].1, Ok((2, frames)) if frames > 48_000)
            && matches!(outcomes[2].1, Ok((1, frames)) if frames > 15_000),
        "(file, decoded channels and frames): {outcomes:#?}"
    );
}

#[cfg(target_os = "macos")]
fn noise_wav(seconds: u32) -> Vec<u8> {
    const RATE: u32 = 48_000;
    let data = RATE * seconds * 4;
    let mut file = Vec::new();
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + data).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16_u32.to_le_bytes());
    file.extend_from_slice(&1_u16.to_le_bytes());
    file.extend_from_slice(&2_u16.to_le_bytes());
    file.extend_from_slice(&RATE.to_le_bytes());
    file.extend_from_slice(&(RATE * 4).to_le_bytes());
    file.extend_from_slice(&4_u16.to_le_bytes());
    file.extend_from_slice(&16_u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&data.to_le_bytes());
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..RATE * seconds * 2 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let sample = i16::from_le_bytes([state.to_le_bytes()[3], state.to_le_bytes()[4]]) / 4;
        file.extend_from_slice(&sample.to_le_bytes());
    }
    file
}

#[cfg(target_os = "macos")]
#[allow(clippy::cast_precision_loss)]
fn band_power(samples: &[f32], band: std::ops::Range<u32>) -> f64 {
    const WINDOW: usize = 2_048;
    let mut power = 0.0;
    let mut count = 0.0;
    for window in samples[9_600..].as_chunks::<WINDOW>().0 {
        for frequency in band.clone().step_by(125) {
            let step = std::f64::consts::TAU * f64::from(frequency) / 48_000.0;
            let (mut sine, mut cosine) = (0.0, 0.0);
            for (index, sample) in window.iter().enumerate() {
                let hann = 0.5 - 0.5 * (std::f64::consts::TAU * index as f64 / WINDOW as f64).cos();
                let value = f64::from(*sample) * hann;
                sine += value * (step * index as f64).sin();
                cosine += value * (step * index as f64).cos();
            }
            power += sine * sine + cosine * cosine;
            count += 1.0;
        }
    }
    10.0 * (power / count + 1e-12).log10()
}

#[cfg(target_os = "macos")]
fn left_samples(path: &Path) -> (usize, Vec<f32>) {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _};
    let mut stream = AudioStream::open_file(
        path,
        std::sync::Arc::new(WithPcm(AppleAudio)),
        48_000,
        None,
        alpha2_host_media::DecodePolicy::default(),
    )
    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let channels = stream.speakers().speakers().len();
    let mut samples = Vec::new();
    while let DecodeEvent::Audio(block) = stream
        .decode_next(&CancelToken::default())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    {
        samples.extend_from_slice(&block.channels[0]);
    }
    (channels, samples)
}

#[cfg(target_os = "macos")]
fn decoded_rate(path: &Path) -> u32 {
    use alpha2_host_media::audio_stream::AudioBackends;
    let track = track(path, TrackKind::Audio).expect("a sound track");
    let mut reader = alpha2_container::open(path).expect("reads");
    let mut session = AppleAudio.open(&track).expect("opens");
    while let Some(packet) = reader.next_packet(track.id).expect("reads") {
        session.submit(&packet).expect("decodes");
        if let AudioPoll::Chunk(chunk) = session.receive(false).expect("decodes") {
            return chunk.sample_rate;
        }
    }
    panic!("no sound");
}

#[cfg(target_os = "macos")]
#[test]
fn he_aac_in_adts_keeps_the_band_above_its_core() {
    let folder = std::env::temp_dir().join(format!("alpha2-he-aac-band-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("temp folder");
    let file = |name: &str| folder.join(name);
    std::fs::write(file("noise.wav"), noise_wav(3)).expect("noise");
    let convert = |arguments: &[&str], from: &str, to: &str| {
        let run = std::process::Command::new("/usr/bin/afconvert")
            .args(arguments)
            .arg(file(from))
            .arg(file(to))
            .output()
            .expect("afconvert");
        assert!(
            run.status.success(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    };
    convert(
        &["-f", "adts", "-d", "aach", "-b", "64000"],
        "noise.wav",
        "he.aac",
    );
    convert(
        &["-f", "m4af", "-d", "aach", "-b", "64000"],
        "noise.wav",
        "he.m4a",
    );
    convert(
        &["-f", "adts", "-d", "aac", "-b", "192000"],
        "noise.wav",
        "lc.aac",
    );
    convert(
        &["-f", "adts", "-d", "aac@24000", "-b", "64000"],
        "noise.wav",
        "lc-24.aac",
    );
    for (name, rate) in [
        ("lc.aac", 48_000),
        ("lc-24.aac", 24_000),
        ("he.aac", 48_000),
    ] {
        assert_eq!(decoded_rate(&file(name)), rate, "{name}");
    }
    convert(
        &["-f", "WAVE", "-d", "LEI16@48000"],
        "he.aac",
        "he-aac-by-the-system.wav",
    );
    convert(
        &["-f", "WAVE", "-d", "LEI16@48000"],
        "he.m4a",
        "he-m4a-by-the-system.wav",
    );
    let above = 12_500..15_000;
    let mut powers = std::collections::HashMap::new();
    for name in [
        "noise.wav",
        "lc.aac",
        "he.m4a",
        "he-m4a-by-the-system.wav",
        "he.aac",
        "he-aac-by-the-system.wav",
    ] {
        let path = file(name);
        let audio = track(&path, TrackKind::Audio).and_then(|track| track.audio);
        let (channels, samples) = left_samples(&path);
        let bands = [500..5_000, 6_000..10_000, above.clone(), 16_000..20_000]
            .map(|band| band_power(&samples, band));
        println!(
            "he-aac band: {name}: {channels} channels, {} samples, dB at 0.5-5, 6-10, 12.5-15 \
             and 16-20 kHz: {bands:.1?}; track {audio:?}",
            samples.len()
        );
        powers.insert(name, bands[2]);
    }
    let _ = std::fs::remove_dir_all(&folder);
    let below = |name: &str, reference: &str| powers[reference] - powers[name];
    assert!(below("lc.aac", "noise.wav") < 10.0, "AAC-LC in ADTS");
    assert!(
        below("he.m4a", "he-m4a-by-the-system.wav") < 10.0,
        "HE-AAC with its config in MP4"
    );
    let missing = below("he.aac", "he-aac-by-the-system.wav");
    assert!(
        missing < 10.0,
        "HE-AAC in ADTS is {missing:.1} dB down above its core"
    );
}

#[test]
fn eac3_packets_of_several_frames_keep_their_timing() {
    use alpha2_host_media::audio_stream::AudioStream;
    use alpha2_media::{CancelToken, DecodeEvent, Decoder as _, Speaker};
    for name in ["audio-eac3-5.0.mp4", "audio-eac3-three-blocks.mp4"] {
        let mut stream = AudioStream::open_file(
            &corpus(name),
            std::sync::Arc::new(WithPcm(AppleAudio)),
            48_000,
            None,
            alpha2_host_media::DecodePolicy::default(),
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        let left = stream
            .speakers()
            .speakers()
            .iter()
            .position(|named| *named == Speaker::FrontLeft)
            .expect("a left channel");
        let mut samples = Vec::new();
        let mut first = None;
        while let DecodeEvent::Audio(block) = stream
            .decode_next(&CancelToken::default())
            .unwrap_or_else(|error| panic!("{name}: {error}"))
        {
            let start = *first.get_or_insert(block.start_sample);
            let at = usize::try_from(block.start_sample - start).expect("forward");
            samples.resize(at, 0.0);
            samples.extend_from_slice(&block.channels[left]);
        }
        let silent = samples.iter().filter(|sample| **sample == 0.0).count();
        assert!(
            silent * 10 < samples.len(),
            "{name}: {silent} silent samples"
        );
        let offset = tone_offset(&samples, 300.0, 48_000);
        assert!(
            offset.abs() < 1.0,
            "{name}: the tone is {offset:.2} samples late"
        );
    }
}

fn errors_and_times(
    track: &TrackInfo,
    packets: &[Packet],
) -> (Vec<(usize, BackendError)>, Vec<i64>) {
    let mut session = AudioToolboxAudio::open(track).expect("a session");
    let (mut errors, mut times) = (Vec::new(), Vec::new());
    for (index, packet) in packets.iter().enumerate() {
        if let Err(error) = session.submit(packet) {
            errors.push((index, error));
        }
        while let Ok(AudioPoll::Chunk(chunk)) = session.receive(false) {
            times.push(chunk.pts);
        }
    }
    if let Err(error) = session.finish_input() {
        errors.push((packets.len(), error));
    }
    while let Ok(AudioPoll::Chunk(chunk)) = session.receive(false) {
        times.push(chunk.pts);
    }
    (errors, times)
}

fn damaged_forms(data: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let noise = |kept: usize| {
        let mut state = 0x1234_5678_u32;
        data.iter()
            .enumerate()
            .map(|(at, byte)| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                if at < kept {
                    *byte
                } else {
                    state.to_be_bytes()[0]
                }
            })
            .collect::<Vec<_>>()
    };
    vec![
        ("zeros", vec![0; data.len()]),
        ("ones", vec![0xff; data.len()]),
        ("noise", noise(0)),
        ("noise after its header", noise(4)),
        ("noise in its second half", noise(data.len() / 2)),
        ("cut in half", data[..data.len() / 2].to_vec()),
        ("one byte", data[..1].to_vec()),
    ]
}

#[test]
fn sound_keeps_its_times_around_a_damaged_packet_and_flac_reports_it() {
    const DAMAGED: usize = 2;
    let mut failures = Vec::new();
    for name in [
        "recovery-aac.m4a",
        "audio-mp3-mono-stereo-entry.mp4",
        "audio-alac.m4a",
        "audio-flac-4.0.flac",
    ] {
        let mut reader = alpha2_container::open(&corpus(name)).expect(name);
        let track = reader.tracks()[0].clone();
        let mut packets = Vec::new();
        while let Some(packet) = reader.next_packet(track.id).expect(name) {
            packets.push(packet);
        }
        let (errors, clean) = errors_and_times(&track, &packets);
        assert!(errors.is_empty(), "{name}: {errors:?}");
        for (damage, data) in damaged_forms(&packets[DAMAGED].data) {
            let mut sent = packets.clone();
            sent[DAMAGED].data = data.into();
            let (errors, times) = errors_and_times(&track, &sent);
            eprintln!("{name}, packet {DAMAGED} {damage}: {errors:?}");
            // `AudioToolbox` gives sound for the other codecs' damaged packets and for a FLAC
            // packet of one byte.
            let reported = match &errors[..] {
                [] => name != "audio-flac-4.0.flac" || damage == "one byte",
                [(DAMAGED, BackendError::Corrupt(_))] => name == "audio-flac-4.0.flac",
                _ => false,
            };
            let kept = clean
                .iter()
                .filter(|pts| **pts != packets[DAMAGED].pts)
                .all(|pts| times.contains(pts));
            if !reported || !kept {
                failures.push(format!(
                    "{name} {damage}: {errors:?}, {times:?} of {clean:?}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
