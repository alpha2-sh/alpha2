//! Probe, seek, and stream selection: which frame a seek answers with and what a decoder reads.

use super::*;

#[test]
fn a_seek_lands_on_a_keyframe_its_container_rounds_to_a_later_time() {
    let path = corpus("frame-rounding-30-gop32.mkv");
    let presented = presented_ticks(&path);
    let mut decoder = NativeDecoder::open(&path).expect("decoder");
    let time = alpha2_time::FrameRate::new(30, 1)
        .expect("rate")
        .frame_start(32)
        .expect("frame start");
    assert_eq!(presented[32], time.ticks());
    let frames_decoded = || crate::decode::VIDEO_FRAMES_DECODED.with(std::cell::Cell::get);
    let before = frames_decoded();
    let result = decoder
        .seek(
            DecodeRequest {
                source: alpha2_media::SourceId::new("gop").expect("source ID"),
                time,
                kind: alpha2_media::DecodeRequestKind::Seek,
                generation: 1,
            },
            &CancelToken::default(),
        )
        .expect("seek");
    let DecodeEvent::Video(frame) = result.event else {
        panic!("video");
    };
    assert_eq!(frame.pts.ticks(), presented[32]);
    let work = frames_decoded() - before;
    assert!(
        work <= 2,
        "{work} frames decoded for a seek onto a keyframe"
    );
}

fn presented_ticks(path: &Path) -> Vec<i64> {
    let cancel = CancelToken::default();
    let mut decoder = NativeDecoder::open(path).expect("linear decoder");
    let mut presented = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("linear decode") {
            DecodeEvent::Video(frame) => presented.push(frame.pts.ticks()),
            DecodeEvent::EndOfStream => break,
            event => panic!("unexpected {event:?}"),
        }
    }
    presented
}

#[test]
fn the_pinned_sdk_decodes_av1_in_software() {
    // `FFmpeg`'s own AV1 decoder is hardware-only; the pinned SDK's
    // libdav1d lets software read AV1.
    let path = corpus("av1.mp4");
    let probed = probe(&path).expect("an AV1 stream probes");
    let video = probed
        .streams
        .iter()
        .find(|stream| stream.kind == StreamKind::Video)
        .expect("video stream");
    assert_eq!(crate::software_decode_unsupported(video), None);
    let decoder = crate::decode::software_video_decoder(ffi::AV_CODEC_ID_AV1).expect("av1");
    assert_eq!(decoder.name().to_string_lossy(), "libdav1d");
    let mut decoder = NativeDecoder::open(&path).expect("a software session opens AV1");
    match decoder.decode_next(&CancelToken::default()) {
        Ok(DecodeEvent::Video(frame)) => assert_eq!(
            (frame.visible_rect.width, frame.visible_rect.height),
            (64, 48)
        ),
        other => panic!("decoded {other:?}"),
    }
    // A hardware session still finds `FFmpeg`'s own decoder, which alone
    // has hardware configurations.
    assert!(
        crate::decode::registered_video_decoders(ffi::AV_CODEC_ID_AV1)
            .any(|decoder| decoder.name().to_string_lossy() == "av1")
    );
}

#[test]
fn timestamp_conversion_is_exact_at_common_time_bases() {
    assert_eq!(
        timestamp(90_000, ra(1, 90_000)),
        Some(MediaTime::from_seconds(1))
    );
    assert_eq!(
        timestamp(1_001, ra(1, 30_000)),
        Some(MediaTime::from_ticks(4_004))
    );
}

/// A transport stream whose duration `FFmpeg` estimates from its last raw packet ends at its last
/// parsed frame, as `ffprobe -show_packets` reports. A stated container duration is kept.
#[test]
fn a_transport_stream_ends_at_its_last_parsed_frame() {
    for (name, end) in [
        ("audio-mpegts.ts", 219_200),
        ("audio-late-start.ts", 1_481_593_600),
        ("h264-bt709-copy.ts", 416_000),
        ("h264-bt709-copy.mp4", 240_000),
    ] {
        let facts = file_facts(corpus(name), false, &CancelToken::default()).expect("facts");
        assert_eq!(facts.end, Some(MediaTime::from_ticks(end)), "{name}");
    }
}

/// `FFmpeg` divides the size of raw AAC by the bit rate of its first frames.
#[test]
fn speech_after_silence_has_its_own_length() {
    const SILENT_STEREO_BLOCK: [u8; 6] = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
    let speech = std::fs::read(corpus("audio-adts.aac")).expect("fixture");
    let mut silence = speech[..7].to_vec();
    let length = u8::try_from(silence.len() + SILENT_STEREO_BLOCK.len()).expect("frame length");
    silence[3] &= 0xfc;
    silence[4] = length >> 3;
    silence[5] = (length << 5) | (silence[5] & 0x1f);
    silence.extend_from_slice(&SILENT_STEREO_BLOCK);
    let (silent_frames, copies) = (56, 30);
    let path = output_path("speech-after-silence").with_extension("aac");
    std::fs::write(
        &path,
        [silence.repeat(silent_frames), speech.repeat(copies)].concat(),
    )
    .expect("write");
    let facts = file_facts(&path, false, &CancelToken::default()).expect("facts");
    std::fs::remove_file(&path).ok();
    let frames = i64::try_from(silent_frames + 20 * copies).expect("frames");
    assert_eq!(facts.end, Some(MediaTime::from_ticks(frames * 2_560)));
}

#[test]
fn a_transport_stream_is_counted_on_past_the_wrap_of_its_clock() {
    const FILES_APART: i64 = 400 * alpha2_time::TICKS_PER_SECOND;
    let cancel = CancelToken::default();
    let [wrapping, other] = ["clock-wraps.ts", "clock-before-wrap.ts"].map(corpus);
    let facts = |path: &Path| file_facts(path, false, &cancel).expect("facts");
    let ends = |path: &Path| {
        let facts = facts(path);
        [facts.start, facts.end].map(|at| at.expect("measured").ticks())
    };
    assert_eq!(ends(&wrapping), [11_453_121_440, 11_453_364_640]);
    assert_eq!(ends(&other).map(|at| at + FILES_APART), ends(&wrapping));
    assert_eq!(facts(&wrapping).frame_rate, FrameRate::new(30, 1).ok());

    let pictures = |path: &Path| {
        let mut decoder = NativeDecoder::open(path).expect("pictures");
        let mut pictures = Vec::new();
        while let DecodeEvent::Video(frame) = decoder.decode_next(&cancel).expect("picture") {
            pictures.push(frame);
        }
        pictures
    };
    let (moved, kept) = (pictures(&wrapping), pictures(&other));
    assert_eq!((moved.len(), moved[0].pts.ticks()), (60, 11_453_124_000));
    for (index, (moved, kept)) in moved.iter().zip(&kept).enumerate() {
        assert_eq!(moved.pts.ticks(), kept.pts.ticks() + FILES_APART, "{index}");
        assert!(moved.planes == kept.planes, "picture {index}");
    }
    let mut decoder = NativeDecoder::open(wrapping.as_path()).expect("pictures");
    for index in [45, 10, 31, 0, 59] {
        let sought = decoder
            .seek(
                DecodeRequest {
                    source: alpha2_media::SourceId::new("clock").expect("source ID"),
                    time: moved[index].pts,
                    kind: alpha2_media::DecodeRequestKind::Seek,
                    generation: 0,
                },
                &cancel,
            )
            .expect("a seek");
        assert!(
            sought.event == DecodeEvent::Video(moved[index].clone()),
            "picture {index}"
        );
    }

    let sound = |path: &Path, from: Option<i64>| {
        let mut decoder = NativeAudioDecoder::open(path, 48_000).expect("sound");
        let first = match from {
            None => decoder.decode_next(&cancel).expect("sound"),
            Some(from) => {
                let request = DecodeRequest {
                    source: alpha2_media::SourceId::new("clock").expect("source ID"),
                    time: MediaTime::from_ticks(from),
                    kind: alpha2_media::DecodeRequestKind::Seek,
                    generation: 0,
                };
                decoder.seek(request, &cancel).expect("a seek").event
            }
        };
        let mut samples = Vec::new();
        let mut next = first;
        while let DecodeEvent::Audio(block) = next {
            samples.push((block.start_sample, block.channels));
            next = decoder.decode_next(&cancel).expect("sound");
        }
        samples
    };
    let second = alpha2_time::TICKS_PER_SECOND;
    for from in [None, Some(second / 2), Some(3 * second / 2)] {
        let from = from.map(|after| ends(&other)[0] + after);
        let moved = sound(&wrapping, from.map(|at| at + FILES_APART));
        let kept = sound(&other, from);
        assert!(kept.len() > 10, "from {from:?}");
        for (moved, kept) in moved.iter().zip(&kept) {
            assert_eq!(moved.0, kept.0 + 400 * 48_000, "from {from:?}");
            assert!(moved.1 == kept.1, "from {from:?}");
        }
        assert_eq!(moved.len(), kept.len(), "from {from:?}");
    }
}

#[test]
fn the_facts_of_a_file_take_one_input() {
    let opened = || crate::decode::INPUTS_OPENED.with(std::cell::Cell::get);
    for name in [
        "h264-bt709-copy.mp4",
        "h264-bt709-copy.mkv",
        "h264-bt709-copy.ts",
    ] {
        let before = opened();
        let facts = file_facts(corpus(name), false, &CancelToken::default()).expect("facts");
        assert_eq!(opened() - before, 1, "{name}");
        assert_eq!(facts.frame_rate, FrameRate::new(30, 1).ok(), "{name}");
        assert_eq!(facts.video_end, facts.end, "{name}");
    }
}

#[test]
fn checked_in_corpus_covers_probe_decode_seek_and_metadata() {
    for name in [
        "cfr-bt709-limited.mp4",
        "vfr.mp4",
        "long-gop.mp4",
        "edit-list.mp4",
        "rotation.mp4",
        "video-only.mp4",
        "odd-dimensions.avi",
        "bt601-full.mp4",
        "missing-color-metadata.mp4",
    ] {
        let result = probe(corpus(name)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert!(result.selected_video.is_some(), "{name}");
        let mut decoder =
            NativeDecoder::open(corpus(name)).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert!(
            matches!(
                decoder.decode_next(&CancelToken::default()),
                Ok(DecodeEvent::Video(_))
            ),
            "{name}"
        );
    }
    // `-display_rotation 90` is counter-clockwise, so the frame is shown
    // turned a quarter clockwise.
    let rotated = probe(corpus("rotation.mp4")).expect("rotation probe");
    assert_eq!(
        rotated
            .selected_video_stream()
            .expect("video")
            .orientation
            .rotation,
        Rotation::Deg270
    );
    let odd = probe(corpus("odd-dimensions.avi")).expect("odd probe");
    assert_eq!(
        odd.selected_video_stream().expect("video").dimensions,
        Some((65, 49))
    );
    let bt601 = probe(corpus("bt601-full.mp4")).expect("601 probe");
    let color = bt601
        .selected_video_stream()
        .expect("video")
        .color
        .expect("color");
    assert_eq!(color.matrix, ColorMatrix::Bt601);
    assert_eq!(color.range, ColorRange::Full);
    let missing = probe(corpus("missing-color-metadata.mp4")).expect("fallback probe");
    assert!(
        missing
            .selected_video_stream()
            .expect("video")
            .color
            .is_none()
    );

    let mut cached = NativeDecoder::open(corpus("long-gop.mp4")).expect("cached decoder");
    assert!(cached.video_scaler.is_empty());
    let first = cached
        .decode_next(&CancelToken::default())
        .expect("decode direct YUV frame");
    assert!(matches!(
        first,
        DecodeEvent::Video(DecodedVideoFrame {
            pixel_format: PixelFormat::Yuv(YuvFormat::I420),
            ..
        })
    ));
    assert!(cached.video_scaler.is_empty());
    assert!(matches!(
        cached.decode_next(&CancelToken::default()),
        Ok(DecodeEvent::Video(DecodedVideoFrame {
            pixel_format: PixelFormat::Yuv(YuvFormat::I420),
            ..
        }))
    ));
    assert!(cached.video_scaler.is_empty());
}

#[test]
fn a_seek_that_keeps_decoding_frames_is_not_cut_off() {
    // On the budget's own clock, advanced only by the injected frame delay, so
    // slow builds do not matter.
    let limit = std::time::Duration::from_millis(100);
    crate::recovery::WORK_LIMIT.with(|cell| cell.set(limit));
    crate::recovery::FRAME_DELAY.with(|cell| cell.set(std::time::Duration::from_millis(10)));
    crate::recovery::VIRTUAL_CLOCK.with(|cell| cell.set(Some(std::time::Duration::ZERO)));
    let frames = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counted = std::rc::Rc::clone(&frames);
    let watch = crate::watch_decode_progress(move || counted.set(counted.get() + 1));
    let mut decoder = NativeDecoder::open(corpus("long-gop.mp4")).expect("open");
    // Frame 28 of the first 30-frame GOP: 29 frames from its keyframe.
    let result = decoder.seek(seek_request(112_000), &CancelToken::default());
    let took = crate::recovery::VIRTUAL_CLOCK
        .with(std::cell::Cell::get)
        .expect("the clock");
    drop(watch);
    crate::recovery::WORK_LIMIT.with(|cell| cell.set(crate::DECODE_WORK_LIMIT));
    crate::recovery::FRAME_DELAY.with(|cell| cell.set(std::time::Duration::ZERO));
    crate::recovery::VIRTUAL_CLOCK.with(|cell| cell.set(None));
    result.expect("a seek that keeps producing frames");
    assert!(took > limit * 2, "the seek outlasted the limit: {took:?}");
    assert!(
        frames.get() >= 28,
        "progress reported {} times",
        frames.get()
    );
}

/// A probe names streams by `AVStream` index and lists only audio and video, so with a subtitle
/// first the selected video is stream 1 at position 0. An undecodable stream leaves its type
/// unselected rather than failing the probe, and cover art is not video.
#[test]
fn stream_selection_names_streams_by_index_and_skips_what_does_not_play() {
    let subtitled = probe(corpus("subtitle-first.mkv")).expect("probe");
    assert_eq!(
        (subtitled.selected_video, subtitled.selected_audio),
        (Some(1), Some(2))
    );
    assert_eq!(
        subtitled
            .selected_video_stream()
            .map(|stream| (stream.index, stream.kind)),
        Some((1, StreamKind::Video))
    );
    assert_eq!(
        subtitled
            .selected_audio_stream()
            .map(|stream| (stream.index, stream.kind)),
        Some((2, StreamKind::Audio))
    );

    let undecodable = probe(corpus("audio-undecodable.mp4")).expect("an undecodable track probes");
    assert_eq!(undecodable.selected_video, Some(0));
    assert_eq!(undecodable.selected_audio, None);
    assert_eq!(
        undecodable.streams.len(),
        2,
        "the AC-4 track is still listed"
    );
    NativeDecoder::open(corpus("audio-undecodable.mp4")).expect("its video opens");
    assert!(matches!(
        NativeAudioDecoder::open(corpus("audio-undecodable.mp4"), 48_000),
        Err(DecodeError::Unsupported(_))
    ));

    let song = probe(corpus("cover-art.m4a")).expect("probe");
    assert_eq!((song.selected_video, song.selected_audio), (None, Some(0)));
    assert!(matches!(
        NativeDecoder::open(corpus("cover-art.m4a")),
        Err(DecodeError::Unsupported(_))
    ));
    NativeAudioDecoder::open(corpus("cover-art.m4a"), 48_000).expect("its audio opens");

    let policy = probe(corpus("audio-disallowed-first.mov")).expect("probe");
    assert_eq!(policy.selected_audio, Some(1), "the allowed AAC track");
    NativeAudioDecoder::open(corpus("audio-disallowed-first.mov"), 48_000)
        .expect("the allowed track opens");
}

#[test]
fn a_decoder_has_the_demuxer_skip_the_streams_it_does_not_read() {
    let audio = NativeAudioDecoder::open(corpus("h264-bt709-copy.mp4"), 48_000).expect("audio");
    let video = NativeDecoder::open(corpus("h264-bt709-copy.mp4")).expect("video");
    let discards = |input: &alpha2_ffmpeg_bridge::DemuxInput| {
        input
            .streams()
            .iter()
            .map(|stream| stream.discard)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        discards(&audio.ffmpeg().input),
        [ffi::AVDISCARD_ALL, ffi::AVDISCARD_DEFAULT]
    );
    assert_eq!(
        discards(&video.input),
        [ffi::AVDISCARD_DEFAULT, ffi::AVDISCARD_ALL]
    );
}

/// A raw ADTS stream past a rate change seeks by decoding from the start. Placed frames count as
/// progress and unread output is dropped, so neither the budget nor memory grows with distance.
/// With a 2,000-step budget, a 50 s seek stands for a 500 s one at the default.
#[test]
fn a_seek_past_a_raw_adts_rate_change_reaches_a_distant_target_holding_little() {
    let bytes = std::fs::read(corpus("audio-adts-rate-change.aac")).expect("fixture");
    let frame_length = |at: usize| {
        assert_eq!((bytes[at], bytes[at + 1] & 0xF0), (0xFF, 0xF0), "ADTS sync");
        (usize::from(bytes[at + 3] & 3) << 11)
            | (usize::from(bytes[at + 4]) << 3)
            | usize::from(bytes[at + 5] >> 5)
    };
    let rate_index = |at: usize| (bytes[at + 2] >> 2) & 0xF;
    let mut change = 0;
    while rate_index(change) == rate_index(0) {
        change += frame_length(change);
    }
    // The 48 kHz half's frames after its priming, repeated: 61 s at 48 kHz after 0.5 s at 44.1 kHz.
    let mut frames = Vec::new();
    let mut at = change;
    while at < bytes.len() {
        let length = frame_length(at);
        frames.push(&bytes[at..at + length]);
        at += length;
    }
    let mut long = bytes[..change].to_vec();
    for frame in frames[2..].iter().cycle().take(61 * 48_000 / 1_024) {
        long.extend_from_slice(frame);
    }
    let path = output_path("adts-rate-change-long").with_extension("aac");
    std::fs::write(&path, &long).expect("long fixture");
    crate::recovery::WORK_STEPS.with(|steps| steps.set(2_000));
    let cancel = CancelToken::default();
    let seeks = [10_i64, 50].map(|seconds| {
        let mut decoder = NativeAudioDecoder::open(&path, 48_000).expect("decoder");
        let seeked = decoder.seek(
            DecodeRequest {
                source: alpha2_media::SourceId::new("adts").expect("source ID"),
                time: MediaTime::from_ticks(seconds * alpha2_time::TICKS_PER_SECOND),
                kind: alpha2_media::DecodeRequestKind::Seek,
                generation: 1,
            },
            &cancel,
        );
        (seconds, seeked, decoder.ffmpeg().peak_held_samples())
    });
    crate::recovery::WORK_STEPS.with(|steps| steps.set(65_536));
    std::fs::remove_file(&path).expect("remove");
    for (seconds, seeked, peak) in seeks {
        let event = seeked.expect("a seek reaches its target").event;
        let DecodeEvent::Audio(block) = event else {
            panic!("{seconds} s: {event:?}");
        };
        assert_eq!(block.start_sample, seconds * 48_000);
        assert!(block.channels[0].iter().any(|sample| sample.abs() > 0.05));
        assert!(peak < 8_192, "{seconds} s: {peak} samples held at once");
    }
}

/// Other streams' packets do not count against the decode budget, for demuxers that ignore the
/// discard; the test reads them on purpose.
#[test]
fn another_streams_packets_do_not_spend_the_decode_budget() {
    let mut video = NativeDecoder::open(corpus("video-short-audio-long.mkv")).expect("video");
    video.input.keep_only(&[0, 1]);
    crate::recovery::WORK_STEPS.with(|steps| steps.set(100));
    let cancel = CancelToken::default();
    let first = video.decode_next(&cancel);
    let end = video.decode_next(&cancel);
    crate::recovery::WORK_STEPS.with(|steps| steps.set(65_536));
    assert!(matches!(first, Ok(DecodeEvent::Video(_))), "{first:?}");
    assert!(matches!(end, Ok(DecodeEvent::EndOfStream)), "{end:?}");
}

/// Writes raw 8-bit grey frames into `path` (extension picks the muxer) at `timestamps` in
/// a 1/`time_base` time base.
fn write_raw_grey_video(path: &Path, width: i32, height: i32, time_base: i32, timestamps: &[i64]) {
    let codec = AVCodec::find_encoder(ffi::AV_CODEC_ID_RAWVIDEO).expect("rawvideo encoder");
    let mut context = AVCodecContext::new(&codec);
    context.set_width(width);
    context.set_height(height);
    context.set_pix_fmt(ffi::AV_PIX_FMT_GRAY8);
    context.set_time_base(ra(1, time_base));
    context.open(None).expect("open encoder");
    let name = std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let mut output = rsmpeg::avformat::AVFormatContextOutput::create(&name).expect("output");
    {
        let mut stream = output.new_stream();
        stream.set_codecpar(context.extract_codecpar());
        stream.set_time_base(ra(1, time_base));
    }
    output.write_header(&mut None).expect("header");
    let stream_base = output.streams()[0].time_base;
    let write = |context: &mut AVCodecContext,
                 output: &mut rsmpeg::avformat::AVFormatContextOutput| {
        while let Ok(mut packet) = context.receive_packet() {
            packet.rescale_ts(ra(1, time_base), stream_base);
            packet.set_stream_index(0);
            output.interleaved_write_frame(&mut packet).expect("packet");
        }
    };
    let columns = u32::try_from(width).expect("positive width");
    let rows = u32::try_from(height).expect("positive height");
    let grey = vec![128_u8; usize::try_from(columns * rows).expect("frame size")];
    for &pts in timestamps {
        let mut frame = alpha2_ffmpeg_bridge::planar_frame(
            ffi::AV_PIX_FMT_GRAY8,
            &[(&grey, columns)],
            columns,
            rows,
        )
        .expect("grey frame");
        frame.set_pts(pts);
        context.send_frame(Some(&frame)).expect("send frame");
        write(&mut context, &mut output);
    }
    context.send_frame(None).expect("flush");
    write(&mut context, &mut output);
    output.write_trailer().expect("trailer");
}

/// The presentation slack scan stops at 64 packets or 16 MiB. Eight exact 2 MiB frames come first,
/// then frames of the same period rounded to 16 units, so the slack reflects only the time base.
#[test]
fn the_presentation_slack_reads_no_more_than_16_mib_of_first_packets() {
    let path = output_path("rounding-scan-bytes").with_extension("mov");
    let (width, height) = (2048, 1024);
    let frame_bytes = u64::try_from(width * height).expect("size");
    let exact = usize::try_from(alpha2_time::ROUNDING_SCAN_BYTES / frame_bytes).expect("frames");
    assert_eq!(exact, 8);
    let mut timestamps = (0..exact)
        .map(|index| i64::try_from(index).expect("index") * 640)
        .collect::<Vec<_>>();
    let mut last = timestamps[exact - 1];
    for step in [624, 656, 624, 656] {
        last += step;
        timestamps.push(last);
    }
    assert!(timestamps.len() < alpha2_time::ROUNDING_SCAN_FRAMES);
    write_raw_grey_video(&path, width, height, 16_000, &timestamps);
    let decoder = NativeDecoder::open(&path).expect("decoder");
    let slack = decoder.presentation_deadline(MediaTime::ZERO);
    let scanned = alpha2_time::presentation_slack(
        1,
        16_000,
        alpha2_time::rounding_quantum(&timestamps[..exact]),
    );
    let unbounded =
        alpha2_time::presentation_slack(1, 16_000, alpha2_time::rounding_quantum(&timestamps));
    assert_ne!(scanned, unbounded, "the frames past 16 MiB show a rounding");
    assert_eq!(slack, scanned, "the slack of the first 16 MiB");
    drop(decoder);
    let _ = fs::remove_file(&path);
}

#[test]
fn the_probe_reports_decoded_frame_bytes() {
    for (name, bytes_per_two_pixels) in [
        ("h264-1080p.mp4", 3),
        ("h264-high10.mp4", 6),
        ("hevc-main10-padded.mp4", 6),
    ] {
        let probed = probe(corpus(name)).expect("probe");
        let video = probed.selected_video_stream().expect("video");
        let (width, height) = video.dimensions.expect("size");
        assert_eq!(
            video.frame_bytes,
            Some(u64::from(width) * u64::from(height) * bytes_per_two_pixels / 2),
            "{name}"
        );
    }
    let audio = probe(corpus("audio-adts.aac")).expect("probe");
    assert!(
        audio
            .streams
            .iter()
            .all(|stream| stream.frame_bytes.is_none())
    );
}

#[test]
fn a_packet_read_slower_than_the_work_limit_still_gives_its_frame() {
    crate::require_pinned_ffmpeg_for_tests();
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(std::time::Duration::ZERO)));
    let limit = crate::recovery::WORK_LIMIT.with(std::cell::Cell::get);
    let mut decoder = NativeDecoder::open_with_threads(corpus("long-gop.mp4"), 1).expect("open");
    let cancel = CancelToken::default();
    // Past the packets read ahead at open, so the delayed read is a real one.
    for frame in 0..20 {
        assert!(
            matches!(decoder.decode_next(&cancel), Ok(DecodeEvent::Video(_))),
            "frame {frame}"
        );
    }
    crate::decode::READ_DELAY.with(|delay| delay.set(limit + std::time::Duration::from_secs(1)));
    let next = decoder.decode_next(&cancel);
    let consumed = crate::decode::READ_DELAY
        .with(std::cell::Cell::get)
        .is_zero();
    crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(None));
    assert!(consumed, "the delayed read happened");
    assert!(
        matches!(next, Ok(DecodeEvent::Video(_))),
        "{:?}",
        next.err()
    );
}

#[test]
fn a_join_the_probe_read_past_is_still_seen() {
    let name = "h264-two-parts-tiny.mp4";
    let cancel = CancelToken::default();
    let mut linear = NativeDecoder::open(corpus(name)).expect(name);
    let mut expected = Vec::new();
    while let DecodeEvent::Video(frame) = linear.decode_next(&cancel).expect(name) {
        expected.push(frame);
    }
    assert_eq!(expected.len(), 200);
    for first in [150, 50] {
        let mut decoder = NativeDecoder::open(corpus(name)).expect(name);
        for index in [first, 150, 50] {
            let sought = decoder
                .seek(
                    DecodeRequest {
                        source: alpha2_media::SourceId::new("joined").expect("source ID"),
                        time: expected[index].pts,
                        kind: alpha2_media::DecodeRequestKind::Seek,
                        generation: 0,
                    },
                    &cancel,
                )
                .unwrap_or_else(|error| panic!("frame {index} after {first}: {error}"));
            assert!(
                sought.event == DecodeEvent::Video(expected[index].clone()),
                "frame {index} after {first}"
            );
        }
    }
}

/// `FFmpeg` hands a failed read of a local file over as the end of the file, or as damage.
#[test]
fn a_failed_read_of_a_local_file_is_an_error_of_its_facts() {
    let directory = alpha2_test_support::scratch_dir("failed-read");
    for name in ["h264-bt709-copy.ts", "audio-mpegts.ts"] {
        let path = directory.join(name);
        let part = std::fs::read(corpus(name)).expect("a corpus file");
        std::fs::write(&path, part.repeat((3 << 20) / part.len())).expect("write");
        let source = alpha2_host_media::remote::SourceLocation::from(path.as_path());
        let length = source.byte_length().expect("length");
        let cancel = CancelToken::default();
        let right = file_facts(source.clone(), false, &cancel).expect("facts");
        let mut failures = 0;
        for failing in 0..24 {
            let input = crate::decode::open_input(&source).expect("open");
            let asked = std::sync::atomic::AtomicUsize::new(0);
            input.interrupt_when(move || {
                asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == failing
            });
            match crate::facts::input_facts(input, &source, false, length, &cancel) {
                Ok(facts) => assert_eq!(facts, right, "{name}: read {failing}"),
                Err(error) => {
                    assert!(matches!(error, DecodeError::Adapter(_)), "{name}: {error}");
                    failures += 1;
                }
            }
        }
        assert!(failures > 4, "{name}: {failures} failures");
    }
}

const B_FRAME_PICTURES: i64 = 15;

fn assert_pictures_have_their_times(path: &Path, ticks: impl Fn(i64) -> i64) {
    const BASE: i64 = 16;
    const STEP: i64 = 14;
    let index = |frame: &DecodedVideoFrame| {
        let plane = &frame.planes[0];
        let middle = plane.bytes[usize::try_from(plane.stride * 24 + 32).expect("offset")];
        (i64::from(middle) - BASE + STEP / 2).div_euclid(STEP)
    };
    let video = |event| match event {
        DecodeEvent::Video(frame) => frame,
        event => panic!("unexpected {event:?}"),
    };
    let cancel = CancelToken::default();
    for threads in [1, 4] {
        let case = format!("{}, {threads} threads", path.display());
        let mut decoder = NativeDecoder::open_with_threads(path, threads).expect("decoder");
        for picture in 0..B_FRAME_PICTURES {
            let frame = video(decoder.decode_next(&cancel).expect("decode"));
            let shown = (frame.pts.ticks(), index(&frame));
            assert_eq!(shown, (ticks(picture), picture), "{case}");
        }
        assert_eq!(
            decoder.decode_next(&cancel).expect("the end"),
            DecodeEvent::EndOfStream
        );
        for picture in (0..B_FRAME_PICTURES).rev().chain([0, 7, 14, 3]) {
            let request = DecodeRequest {
                source: alpha2_media::SourceId::new("avi").expect("source ID"),
                time: MediaTime::from_ticks(picture * 4_000),
                kind: alpha2_media::DecodeRequestKind::Seek,
                generation: 1,
            };
            let frame = video(decoder.seek(request, &cancel).expect("seek").event);
            let shown = (frame.pts.ticks(), index(&frame));
            assert_eq!(shown, (ticks(picture), picture), "{case}, sought");
            if picture + 1 < B_FRAME_PICTURES {
                let next = video(decoder.decode_next(&cancel).expect("decode"));
                let shown = (next.pts.ticks(), index(&next));
                let wanted = (ticks(picture + 1), picture + 1);
                assert_eq!(shown, wanted, "{case}, after a seek");
            }
        }
    }
}

#[test]
fn pictures_of_an_avi_with_b_frames_are_shown_in_order_from_its_start_to_its_end() {
    for name in [
        "mpeg4-b-frames.avi",
        "mpeg2video-b-frames.avi",
        "h264-b-frames.avi",
    ] {
        assert_pictures_have_their_times(&corpus(name), |picture| picture * 4_000);
    }
}

fn avi_video_chunks(avi: &[u8]) -> Vec<(bool, &[u8])> {
    const VOP_START_CODE: [u8; 4] = [0, 0, 1, 0xb6];
    const INTRA_VOP: u8 = 0;
    let movi = avi
        .windows(4)
        .position(|window| window == b"movi")
        .expect("movi");
    let (mut at, mut chunks) = (movi + 4, Vec::new());
    while avi.get(at..at + 4) == Some(b"00dc") {
        let size = u32::from_le_bytes(avi[at + 4..at + 8].try_into().expect("size"));
        let size = usize::try_from(size).expect("size");
        let data = &avi[at + 8..at + 8 + size];
        let vop = data
            .windows(4)
            .position(|window| window == VOP_START_CODE)
            .expect("a VOP");
        chunks.push((data[vop + 4] >> 6 == INTRA_VOP, data));
        at += 8 + size + size % 2;
    }
    chunks
}

fn element(id: &[u8], content: &[u8]) -> Vec<u8> {
    let size = 0x1000_0000 | u32::try_from(content.len()).expect("size");
    [id, &size.to_be_bytes(), content].concat()
}

fn video_for_windows_in_matroska(avi: &[u8]) -> Vec<u8> {
    let mut header = vec![0_u8; 40];
    header[0] = 40;
    header[4] = 64;
    header[8] = 48;
    header[12] = 1;
    header[14] = 24;
    header[16..20].copy_from_slice(b"XVID");
    let track = [
        element(&[0xd7], &[1]),
        element(&[0x73, 0xc5], &[1]),
        element(&[0x83], &[1]),
        element(&[0x86], b"V_MS/VFW/FOURCC"),
        element(&[0x63, 0xa2], &header),
        element(
            &[0xe0],
            &[element(&[0xb0], &[64]), element(&[0xba], &[48])].concat(),
        ),
    ]
    .concat();
    let blocks = (0_u32..)
        .zip(avi_video_chunks(avi))
        .flat_map(|(index, (key, data))| {
            let milliseconds = u16::try_from((index * 1_000 + 15) / 30).expect("time");
            let [high, low] = milliseconds.to_be_bytes();
            let head = [0x81, high, low, if key { 0x80 } else { 0 }];
            element(&[0xa3], &[&head, data].concat())
        })
        .collect::<Vec<_>>();
    let segment = [
        element(
            &[0x15, 0x49, 0xa9, 0x66],
            &element(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]),
        ),
        element(&[0x16, 0x54, 0xae, 0x6b], &element(&[0xae], &track)),
        element(
            &[0x1f, 0x43, 0xb6, 0x75],
            &[element(&[0xe7], &[0]), blocks].concat(),
        ),
    ]
    .concat();
    [
        element(
            &[0x1a, 0x45, 0xdf, 0xa3],
            &element(&[0x42, 0x82], b"matroska"),
        ),
        element(&[0x18, 0x53, 0x80, 0x67], &segment),
    ]
    .concat()
}

#[test]
fn a_video_for_windows_track_in_matroska_has_its_times_as_an_avi_does() {
    let avi = std::fs::read(corpus("mpeg4-b-frames.avi")).expect("fixture");
    let path = output_path("vfw").with_extension("mkv");
    std::fs::write(&path, video_for_windows_in_matroska(&avi)).expect("write");
    assert_pictures_have_their_times(&path, |picture| picture * 4_000);
}

#[test]
fn a_keyframe_is_named_at_its_frame_start_when_its_container_rounds_it() {
    let decoder = NativeDecoder::open(corpus("frame-rounding-30-gop32.mkv")).expect("decoder");
    let keyframe = |ticks| decoder.keyframe_before(MediaTime::from_ticks(ticks));
    assert_eq!(keyframe(127_999), Some(MediaTime::ZERO));
    assert_eq!(keyframe(128_000), Some(MediaTime::from_ticks(128_000)));
}

pub(super) fn matroska_pcm_of_packets(
    lengths: &[usize],
    seconds: i64,
    stated: impl Fn(i64) -> i64,
) -> (PathBuf, impl Fn(i64) -> f32) {
    use alpha2_container::{
        AudioCodec, AudioTrack, ContainerWriter as _, MatroskaFlavor, MatroskaWriter, PcmFormat,
        TrackId, TrackInfo, TrackKind,
    };
    let sample = |at: i64| i16::try_from((at * 40_503).rem_euclid(65_521) - 32_760).expect("i16");
    let path = output_path("pcm-of-uneven-packets").with_extension("mkv");
    let file = fs::File::create(&path).expect("file");
    let mut writer = Box::new(MatroskaWriter::create(file, MatroskaFlavor::Matroska));
    let track = writer
        .add_track(&TrackInfo {
            id: TrackId(0),
            kind: TrackKind::Audio,
            timescale: 48_000,
            duration: None,
            language: None,
            title: None,
            default: true,
            enabled: true,
            video: None,
            audio: Some(AudioTrack {
                codec: AudioCodec::Pcm(PcmFormat {
                    bits: 16,
                    float: false,
                    big_endian: false,
                    signed: true,
                }),
                codec_private: bytes::Bytes::new(),
                sample_rate: 48_000,
                channels: 1,
                speakers: None,
                bits_per_sample: Some(16),
                priming: 0,
                seek_preroll: None,
            }),
        })
        .expect("track");
    let mut at = 0;
    for length in lengths.iter().cycle() {
        if at >= seconds * 48_000 {
            break;
        }
        let end = at + i64::try_from(*length).expect("small");
        let data = (at..end)
            .flat_map(|at| sample(at).to_le_bytes())
            .collect::<Vec<_>>();
        writer
            .write(alpha2_container::Packet {
                track,
                pts: stated(at).max(0),
                dts: stated(at).max(0),
                duration: end - at,
                keyframe: true,
                data: data.into(),
                discard: (0, 0),
                hidden: false,
                description: 0,
            })
            .expect("packet");
        at = end;
    }
    writer.finish().expect("finish");
    (path, move |at| f32::from(sample(at)) / 32_768.0)
}

#[test]
fn a_seek_in_matroska_pcm_of_uneven_packets_gives_the_samples_of_a_straight_decode() {
    let (path, sample) = matroska_pcm_of_packets(
        &[1_114, 1_115, 1_114, 1_115, 1_114, 1_115, 1_115],
        20,
        |at| at,
    );
    let mut decoder = NativeAudioDecoder::open(&path, 48_000).expect("decoder");
    let wrong = (0..20)
        .map(|seek| 1_237 + seek * 46_021)
        .filter(|target| {
            let event = decoder
                .seek(
                    DecodeRequest {
                        source: alpha2_media::SourceId::new("pcm").expect("source ID"),
                        time: MediaTime::from_ticks(
                            target * alpha2_time::TICKS_PER_SECOND / 48_000,
                        ),
                        kind: alpha2_media::DecodeRequestKind::Seek,
                        generation: 1,
                    },
                    &CancelToken::default(),
                )
                .expect("seek")
                .event;
            let DecodeEvent::Audio(block) = event else {
                panic!("{event:?}");
            };
            (block.start_sample..)
                .zip(&block.channels[0])
                .any(|(at, heard)| (heard - sample(at)).abs() > 1e-6)
        })
        .collect::<Vec<_>>();
    drop(decoder);
    fs::remove_file(&path).expect("remove");
    assert!(wrong.is_empty(), "{wrong:?}");
}
