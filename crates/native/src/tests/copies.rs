//! Copies: when packets are copied instead of encoded, and the copy planner.

use super::*;

/// A copy keeps codec parameters, display matrix and coded pixel aspect, which a render would
/// apply, so a mirrored or codec-only-aspect source is not copied.
#[test]
fn a_copy_refuses_a_source_whose_carried_display_a_render_would_not_show() {
    let frame_times = (0..60)
        .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30))
        .collect::<Vec<_>>();
    let plan = |name: &str| {
        let source = corpus(name);
        crate::plan_packet_copy(&crate::PacketCopyRequest {
            source: &alpha2_host_media::remote::SourceLocation::from(&source),
            frame_times: &frame_times,
            width: 128,
            height: 96,
            codec: NativeVideoCodec::H264,
            color: alpha2_media::ColorMetadata::EXPORT,
            output_start: MediaTime::ZERO,
            audio: None,
            container: alpha2_media::Container::Mp4,
        })
        .map_err(|error| error.to_string())
    };
    plan("h264-bt709-copy.mp4").expect("the stream these are made from is copied");
    for (name, expected) in [
        ("h264-bt709-hflip.mp4", "mirrors"),
        ("h264-bt709-vui-sar.mp4", "4:3 pixels"),
        ("h264-bt709-pasp.mp4", "4:3 pixels"),
    ] {
        let reason = plan(name).expect_err(name);
        assert!(reason.contains(expected), "{name}: {reason}");
    }
}

#[expect(
    unsafe_code,
    reason = "the crop is packet side data that only FFmpeg allocates"
)]
fn with_matroska_crop(label: &str) -> PathBuf {
    let path = output_path(label).with_extension("mkv");
    let _ = fs::remove_file(&path);
    let source = corpus("h264-bt709-copy.mp4");
    let c_string =
        |path: &Path| std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let mut input =
        rsmpeg::avformat::AVFormatContextInput::open(&c_string(&source)).expect("source");
    let mut output =
        rsmpeg::avformat::AVFormatContextOutput::create(&c_string(&path)).expect("output");
    let video = input
        .streams()
        .iter()
        .position(|stream| stream.codecpar().codec_type == ffi::AVMEDIA_TYPE_VIDEO)
        .expect("a video stream");
    let from = input.streams()[video].time_base;
    {
        let mut parameters = input.streams()[video].codecpar().clone();
        let raw = parameters.as_mut_ptr();
        // SAFETY: `raw` is live; the new entry has room for the four 32-bit counts written to it.
        unsafe {
            (*raw).codec_tag = 0;
            let entry = ffi::av_packet_side_data_new(
                &raw mut (*raw).coded_side_data,
                &raw mut (*raw).nb_coded_side_data,
                ffi::AV_PKT_DATA_FRAME_CROPPING,
                16,
                0,
            );
            assert!(!entry.is_null());
            let crop = [8_u32, 10, 16, 20].map(u32::to_le_bytes).concat();
            std::ptr::copy_nonoverlapping(crop.as_ptr(), (*entry).data, crop.len());
        }
        let mut stream = output.new_stream();
        stream.set_codecpar(parameters);
        stream.set_time_base(from);
    }
    output.write_header(&mut None).expect("header");
    let to = output.streams()[0].time_base;
    while let Some(mut packet) = input.read_packet().expect("packet") {
        if usize::try_from(packet.stream_index).ok() != Some(video) {
            continue;
        }
        packet.set_stream_index(0);
        packet.rescale_ts(from, to);
        packet.set_pos(-1);
        output.interleaved_write_frame(&mut packet).expect("write");
    }
    output.write_trailer().expect("trailer");
    path
}

#[test]
fn neither_packets_nor_planes_are_taken_from_a_picture_the_container_crops() {
    use alpha2_host_media::remote::SourceLocation;
    let fixture = fs::read(corpus("h264-bt709-copy.mp4")).expect("fixture");
    let with_aperture = |label: &str, width: u32, height: u32| {
        let path = output_path(label);
        let edited = alpha2_test_support::mp4::with_clean_aperture(&fixture, width, height);
        fs::write(&path, edited).expect("edited");
        path
    };
    let cropped = with_aperture("clap-part", 112, 80);
    let whole = with_aperture("clap-whole", 128, 96);
    let matroska = with_matroska_crop("pixel-crop");
    let times = copy_frame_times(0..60);
    let copy = |path: &Path, width: u32, height: u32| {
        crate::plan_packet_copy(&crate::PacketCopyRequest {
            width,
            height,
            ..picture_run(&SourceLocation::from(path), 0, &times)
        })
        .map(|_| ())
        .map_err(|error| error.to_string())
    };
    let planes = |path: &Path, width: u32, height: u32| {
        let encoding = alpha2_media::YuvEncoding::export(alpha2_media::VideoCodec::H264);
        crate::check_yuv_transcode(&SourceLocation::from(path), width, height, encoding)
    };
    copy(&whole, 128, 96).expect("an aperture of the whole picture is copied");
    planes(&whole, 128, 96).expect("an aperture of the whole picture is taken");
    for (width, height) in [(128, 96), (112, 80), (92, 78)] {
        for (name, refused) in [
            ("clap, copied", copy(&cropped, width, height)),
            ("clap, transcoded", planes(&cropped, width, height)),
            ("PixelCrop, transcoded", planes(&matroska, width, height)),
        ] {
            let reason = refused.expect_err(name);
            assert!(reason.contains("crops the picture"), "{name}: {reason}");
        }
    }
    for path in [cropped, whole, matroska] {
        fs::remove_file(path).expect("cleanup");
    }
}

#[test]
fn a_yuv_transcode_takes_any_codec_whose_pictures_already_are_the_output() {
    use alpha2_media::{VideoCodec, YuvEncoding};
    let h264 = YuvEncoding::export(VideoCodec::H264);
    let vp9 = YuvEncoding::export(VideoCodec::Vp9);
    // Container and codec do not matter (VP9 in WebM qualifies like H.264 in MP4) as long
    // as chroma siting matches.
    for (name, width, height, output) in [
        ("h264-bt709-copy.mp4", 128, 96, h264),
        ("vp9-color.webm", 256, 64, vp9),
    ] {
        crate::check_yuv_transcode(
            &alpha2_host_media::remote::SourceLocation::from(&corpus(name)),
            width,
            height,
            output,
        )
        .unwrap_or_else(|reason| panic!("{name}: {reason}"));
    }
    let opened = || crate::decode::INPUTS_OPENED.with(std::cell::Cell::get);
    let before = opened();
    crate::check_yuv_transcode(
        &alpha2_host_media::remote::SourceLocation::from(&corpus("h264-bt709-copy.mp4")),
        128,
        96,
        h264,
    )
    .expect("the copy fixture qualifies");
    assert_eq!(opened() - before, 1, "inputs opened by one check");
    // H.264 without VUI sites chroma left, as an H.264 output does.
    crate::check_yuv_transcode(
        &alpha2_host_media::remote::SourceLocation::from(&corpus("h264-bt709-no-vui.mp4")),
        128,
        96,
        h264,
    )
    .unwrap_or_else(|reason| panic!("h264-bt709-no-vui.mp4: {reason}"));
    for (name, width, height, output, expected) in [
        (
            "h264-bt709-copy.mp4",
            256,
            192,
            h264,
            "not the 256x192 output",
        ),
        ("h264-high10.mp4", 128, 96, h264, "tagged"),
        ("bt601-full.mp4", 64, 48, h264, "tagged"),
        // Copied unchanged, centred chroma would land left of where an H.264 output reads it, and
        // left chroma right of a VP9 output's.
        ("vp9-color.webm", 256, 64, h264, "chroma sits"),
        ("h264-bt709-copy.mp4", 128, 96, vp9, "chroma sits"),
        // A render applies the mirror; the decoded planes do not have it.
        ("h264-bt709-hflip.mp4", 128, 96, h264, "mirrors"),
        // And shows 4:3 pixels 16:9, whether the container or only the codec declares them.
        ("h264-bt709-vui-sar.mp4", 128, 96, h264, "4:3 pixels"),
        ("h264-bt709-vui-sar.ts", 128, 96, h264, "4:3 pixels"),
        ("h264-bt709-pasp.mp4", 128, 96, h264, "4:3 pixels"),
        (
            "h264-bt709-transcode-vui-bt601.mp4",
            256,
            144,
            h264,
            "stream declares",
        ),
    ] {
        let reason = crate::check_yuv_transcode(
            &alpha2_host_media::remote::SourceLocation::from(&corpus(name)),
            width,
            height,
            output,
        )
        .expect_err(name);
        assert!(reason.contains(expected), "{name}: {reason}");
    }
}

/// `h264-bt709-copy.mp4` remuxed into fragments, with the first audio fragment's `tfdt` (taken
/// unchecked by the demuxer) set to `audio_start`.
pub(super) fn fragmented_copy_source(label: &str, audio_start: Option<i64>) -> PathBuf {
    let path = output_path(label);
    let _ = fs::remove_file(&path);
    let mut input = rsmpeg::avformat::AVFormatContextInput::open(
        &std::ffi::CString::new(corpus("h264-bt709-copy.mp4").to_str().expect("UTF-8"))
            .expect("no NUL"),
    )
    .expect("source");
    let name = std::ffi::CString::new(path.to_str().expect("UTF-8")).expect("no NUL");
    let mut output = rsmpeg::avformat::AVFormatContextOutput::create(&name).expect("output");
    for stream in input.streams() {
        let mut copied = output.new_stream();
        copied.set_codecpar(stream.codecpar().clone());
        copied.set_time_base(stream.time_base);
        alpha2_ffmpeg_bridge::set_stream_codec_tag(&mut copied, 0);
    }
    let mut options = Some(AVDictionary::new(
        c"movflags",
        c"frag_keyframe+empty_moov+default_base_moof",
        0,
    ));
    output.write_header(&mut options).expect("header");
    let bases = input
        .streams()
        .iter()
        .zip(output.streams())
        .map(|(from, to)| (from.time_base, to.time_base))
        .collect::<Vec<_>>();
    while let Some(mut packet) = input.read_packet().expect("packet") {
        let (from, to) = bases[usize::try_from(packet.stream_index).expect("index")];
        packet.rescale_ts(from, to);
        packet.set_pos(-1);
        output.interleaved_write_frame(&mut packet).expect("write");
    }
    output.write_trailer().expect("trailer");
    drop(output);
    let Some(audio_start) = audio_start else {
        return path;
    };
    let mut bytes = fs::read(&path).expect("read");
    let boxes = |bytes: &[u8], from: usize, to: usize| {
        let mut found = Vec::new();
        let mut at = from;
        while at + 8 <= to {
            let size =
                usize::try_from(u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap())).unwrap();
            found.push((bytes[at + 4..at + 8].to_vec(), at, at + size));
            at += size.max(8);
        }
        found
    };
    let audio_tfdt = boxes(&bytes, 0, bytes.len())
        .into_iter()
        .filter(|(kind, ..)| kind == b"moof")
        .flat_map(|(_, from, to)| boxes(&bytes, from + 8, to))
        .filter(|(kind, ..)| kind == b"traf")
        .find_map(|(_, from, to)| {
            let children = boxes(&bytes, from + 8, to);
            let (_, tfhd, _) = children.iter().find(|(kind, ..)| kind == b"tfhd")?;
            // The audio track is `track_ID` 2.
            (bytes[tfhd + 12..tfhd + 16] == 2_u32.to_be_bytes()).then_some(())?;
            let (_, tfdt, _) = children.iter().find(|(kind, ..)| kind == b"tfdt")?;
            assert_eq!(bytes[tfdt + 8], 1, "a 64-bit tfdt");
            Some(*tfdt)
        })
        .expect("an audio fragment");
    bytes[audio_tfdt + 12..audio_tfdt + 20].copy_from_slice(&audio_start.to_be_bytes());
    fs::write(&path, bytes).expect("patched");
    path
}

/// Copied audio is shifted by the video's placement, using unchecked fragment timestamps that could
/// overflow. Audio that cannot be shifted, or lands outside the video, is encoded instead.
#[test]
fn copied_audio_whose_timestamps_land_outside_the_video_is_not_copied() {
    // The remux drops the edit list, so two frames of B-frame delay come first.
    let frame_times = (2..62)
        .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30))
        .collect::<Vec<_>>();
    let plan = |source: &Path| {
        crate::plan_packet_copy(&crate::PacketCopyRequest {
            source: &alpha2_host_media::remote::SourceLocation::from(source),
            frame_times: &frame_times,
            width: 128,
            height: 96,
            codec: NativeVideoCodec::H264,
            color: alpha2_media::ColorMetadata::EXPORT,
            output_start: MediaTime::ZERO,
            audio: Some(crate::PacketCopyAudio {
                sample_rate: 48_000,
                channels: 2,
            }),
            container: alpha2_media::Container::Mp4,
        })
        .expect("the video is copied")
    };
    let untouched = fragmented_copy_source("fragmented", None);
    let copied = plan(&untouched);
    assert!(copied.copies_audio(), "{:?}", copied.audio_copy_refusal());
    fs::remove_file(&untouched).expect("cleanup");
    for (label, start) in [
        ("tfdt-min", i64::MIN + 1),
        ("tfdt-early", -48_000 * 60),
        ("tfdt-late", 48_000 * 60),
    ] {
        let source = fragmented_copy_source(label, Some(start));
        let refused = plan(&source);
        fs::remove_file(&source).expect("cleanup");
        assert!(!refused.copies_audio(), "{label}");
        assert!(
            refused
                .audio_copy_refusal()
                .is_some_and(|reason| reason.contains("outside its video")),
            "{label}: {:?}",
            refused.audio_copy_refusal()
        );
    }
}

fn copy_frame_times(frames: std::ops::Range<i64>) -> Vec<MediaTime> {
    frames
        .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30))
        .collect()
}

/// A copy plan of `name`'s frames `frames`, as the host requests it, with
/// audio offered when `audio`.
fn copy_plan(
    name: &str,
    frames: std::ops::Range<i64>,
    output_start: MediaTime,
    audio: bool,
) -> Result<crate::PacketCopyPlan, String> {
    let source = corpus(name);
    let frame_times = copy_frame_times(frames);
    crate::plan_packet_copy(&crate::PacketCopyRequest {
        source: &alpha2_host_media::remote::SourceLocation::from(&source),
        frame_times: &frame_times,
        width: 128,
        height: 96,
        codec: NativeVideoCodec::H264,
        color: alpha2_media::ColorMetadata::EXPORT,
        output_start,
        audio: audio.then_some(crate::PacketCopyAudio {
            sample_rate: 48_000,
            channels: 2,
        }),
        container: alpha2_media::Container::Mp4,
    })
    .map_err(|error| error.to_string())
}

#[test]
fn a_copy_plan_reports_progress_for_each_packet_it_reads() {
    let reported = std::rc::Rc::new(std::cell::Cell::new(0_usize));
    let counter = std::rc::Rc::clone(&reported);
    let watch = crate::watch_decode_progress(move || counter.set(counter.get() + 1));
    copy_plan("h264-bt709-copy.mp4", 0..60, MediaTime::ZERO, true).expect("copy");
    drop(watch);
    assert!(reported.get() >= 60, "{} reports", reported.get());
}

#[test]
fn copied_audio_that_outlasts_the_video_is_not_copied() {
    let plan = copy_plan("h264-bt709-copy.mp4", 0..60, MediaTime::ZERO, true).expect("copy");
    assert!(plan.copies_audio(), "{:?}", plan.audio_copy_refusal());
    let plan = copy_plan("h264-bt709-audio-longer.mp4", 0..60, MediaTime::ZERO, true)
        .expect("video copies");
    assert!(!plan.copies_audio());
    assert!(
        plan.audio_copy_refusal()
            .is_some_and(|reason| reason.contains("outlasts")),
        "{:?}",
        plan.audio_copy_refusal()
    );
}

/// A copy keeps the source's colour tags, so they must equal the output's exactly; a range-only tag
/// is not copied, since the copy would be untagged where a render tags BT.709.
#[test]
fn a_copy_takes_only_a_source_whose_container_and_stream_are_tagged_as_the_output() {
    let reason = copy_plan("h264-bt709-range-only.mp4", 0..60, MediaTime::ZERO, false)
        .expect_err("primaries, transfer and matrix are unspecified");
    assert!(reason.contains("tagged"), "{reason}");
    let frame_times = copy_frame_times(0..15);
    let plan = |name: &str| {
        let source = corpus(name);
        crate::plan_packet_copy(&crate::PacketCopyRequest {
            source: &alpha2_host_media::remote::SourceLocation::from(&source),
            frame_times: &frame_times,
            width: 256,
            height: 144,
            codec: NativeVideoCodec::H264,
            color: alpha2_media::ColorMetadata::EXPORT,
            output_start: MediaTime::ZERO,
            audio: None,
            container: alpha2_media::Container::Mp4,
        })
        .map_err(|error| error.to_string())
    };
    plan("h264-bt709-transcode.mp4").expect("the stream the next is made from is copied");
    let reason = plan("h264-bt709-transcode-vui-bt601.mp4")
        .expect_err("the stream declares BT.601 under a BT.709 container");
    assert!(reason.contains("stream declares"), "{reason}");
}

#[test]
fn a_copy_refuses_a_run_another_sample_description_describes() {
    copy_plan("h264-bt709-two-stsd.mp4", 0..30, MediaTime::ZERO, false)
        .expect("the first description's frames copy");
    let reason = copy_plan("h264-bt709-two-stsd.mp4", 30..60, MediaTime::ZERO, false)
        .expect_err("the second description's frames");
    assert!(reason.contains("sample description"), "{reason}");
}

#[test]
fn a_copy_names_each_refusal_its_correctness_rests_on() {
    let source = corpus("h264-bt709-copy.mp4");
    let off_grid = (0..50)
        .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 25))
        .collect::<Vec<_>>();
    let reason = crate::plan_packet_copy(&crate::PacketCopyRequest {
        source: &alpha2_host_media::remote::SourceLocation::from(&source),
        frame_times: &off_grid,
        width: 128,
        height: 96,
        codec: NativeVideoCodec::H264,
        color: alpha2_media::ColorMetadata::EXPORT,
        output_start: MediaTime::ZERO,
        audio: None,
        container: alpha2_media::Container::Mp4,
    })
    .expect_err("25 fps of a 30 fps source")
    .to_string();
    assert!(
        reason.contains("time base") || reason.contains("not exactly its frames"),
        "{reason}"
    );
    let reason =
        copy_plan("h264-bt709-copy.mp4", 30..70, MediaTime::ZERO, false).expect_err("past the end");
    assert!(reason.contains("ends before"), "{reason}");
    // Frames 30 to 44: the P picture shown at 45 is decoded before the B pictures at 43 and 44.
    let reason = copy_plan("h264-bt709-copy.mp4", 30..45, MediaTime::ZERO, false)
        .expect_err("a run whose packets are not its frames");
    assert!(reason.contains("not exactly its frames"), "{reason}");
    let first = copy_plan("h264-bt709-copy.mp4", 0..30, MediaTime::ZERO, false).expect("first");
    let second = copy_plan(
        "h264-bt709-level.mp4",
        30..60,
        MediaTime::from_ticks(alpha2_time::TICKS_PER_SECOND),
        false,
    )
    .expect("second");
    let reason = crate::PacketCopy::join(vec![first, second]).expect_err("other parameter sets");
    assert!(reason.contains("not encoded like"), "{reason}");
}

#[test]
fn a_cancelled_copy_leaves_nothing() {
    let plan = copy_plan("h264-bt709-copy.mp4", 0..60, MediaTime::ZERO, false).expect("copy");
    let copy = crate::PacketCopy::join(vec![plan]).expect("one run");
    let output = output_path("cancelled-copy");
    let _ = fs::remove_file(&output);
    let cancel = CancelToken::default();
    let mut progress = |written: u64| {
        if written == 10 {
            cancel.cancel();
        }
    };
    let error = crate::copy_packets(
        &copy,
        &output,
        alpha2_media::Container::Mp4,
        crate::CopyAudio::None,
        &cancel,
        &mut progress,
    )
    .expect_err("cancelled");
    assert_eq!(error, crate::CopyError::Cancelled);
    assert!(!output.exists() && !partial_beside(&output).exists());
}

fn picture_run<'a>(
    source: &'a alpha2_host_media::remote::SourceLocation,
    first: i64,
    times: &'a [MediaTime],
) -> crate::PacketCopyRequest<'a> {
    crate::PacketCopyRequest {
        source,
        frame_times: times,
        width: 128,
        height: 96,
        codec: NativeVideoCodec::H264,
        color: alpha2_media::ColorMetadata::EXPORT,
        output_start: MediaTime::from_ticks(first * alpha2_time::TICKS_PER_SECOND / 30),
        audio: None,
        container: alpha2_media::Container::Mp4,
    }
}

#[test]
fn a_planner_reads_each_source_once_and_stops_when_cancelled() {
    let opened = || crate::decode::INPUTS_OPENED.with(std::cell::Cell::get);
    let source = alpha2_host_media::remote::SourceLocation::from(corpus("h264-bt709-copy.mp4"));
    let (early, late) = (copy_frame_times(0..30), copy_frame_times(30..60));
    let mut planner = crate::PacketCopyPlanner::new(CancelToken::default());
    let before = opened();
    planner
        .plan(&picture_run(&source, 0, &early))
        .expect("first run");
    let one = opened() - before;
    planner
        .plan(&picture_run(&source, 30, &late))
        .expect("second run");
    assert_eq!(opened() - before, one, "the second run reads nothing again");
    let cancel = CancelToken::default();
    cancel.cancel();
    let error = crate::PacketCopyPlanner::new(cancel)
        .plan(&picture_run(&source, 0, &early))
        .expect_err("cancelled");
    assert_eq!(error, crate::PlanError::Read(DecodeError::Cancelled));
}

#[test]
fn a_later_run_of_a_source_reads_on_from_the_earlier_one() {
    let source = alpha2_host_media::remote::SourceLocation::from(corpus("h264-bt709-copy.mp4"));
    let times = [0..30, 30..60, 0..60].map(copy_frame_times);
    let packets_read = |planner: &mut crate::PacketCopyPlanner, first, times: &[MediaTime]| {
        let read = std::rc::Rc::new(std::cell::Cell::new(0_usize));
        let counter = std::rc::Rc::clone(&read);
        let _watch = crate::watch_decode_progress(move || counter.set(counter.get() + 1));
        planner
            .plan(&picture_run(&source, first, times))
            .expect("a run");
        read.get()
    };
    let whole = packets_read(
        &mut crate::PacketCopyPlanner::new(CancelToken::default()),
        0,
        &times[2],
    );
    let mut planner = crate::PacketCopyPlanner::new(CancelToken::default());
    let early = packets_read(&mut planner, 0, &times[0]);
    assert!(
        early < whole,
        "{early} of {whole} packets for half the video"
    );
    let late = packets_read(&mut planner, 30, &times[1]);
    assert_eq!(early + late, whole);
    assert_eq!(packets_read(&mut planner, 0, &times[0]), 0);
    planner.release(&source);
    assert_eq!(packets_read(&mut planner, 0, &times[0]), early);
}

#[test]
fn a_run_that_ends_with_the_video_still_copies_its_sound() {
    let source = alpha2_host_media::remote::SourceLocation::from(corpus("h264-bt709-copy.mp4"));
    let mut planner = crate::PacketCopyPlanner::new(CancelToken::default());
    for (frames, copied) in [(0..30, false), (0..60, true)] {
        let times = copy_frame_times(frames);
        let plan = planner
            .plan(&crate::PacketCopyRequest {
                audio: Some(crate::PacketCopyAudio {
                    sample_rate: 48_000,
                    channels: 2,
                }),
                ..picture_run(&source, 0, &times)
            })
            .expect("a run");
        assert_eq!(
            plan.copies_audio(),
            copied,
            "{} frames: {:?}",
            times.len(),
            plan.audio_copy_refusal()
        );
    }
}

fn source_showing_pictures_0_to_14_and_33_to_47(label: &str) -> PathBuf {
    let path = output_path(label);
    let mut bytes = fs::read(corpus("h264-two-edits.mp4")).expect("fixture");
    let entries = bytes
        .windows(4)
        .position(|name| name == b"elst")
        .expect("edit list")
        + 12;
    for (entry, media_time) in [(0, 1_024_u32), (1, 17_920)] {
        let at = entries + entry * 12 + 4;
        bytes[at..at + 4].copy_from_slice(&media_time.to_be_bytes());
    }
    fs::write(&path, bytes).expect("cut source");
    path
}

#[test]
fn a_copy_refuses_pictures_an_edit_list_hides() {
    let source = source_showing_pictures_0_to_14_and_33_to_47("copy-hidden-pictures.mp4");
    let mut decoder = NativeDecoder::open(&source).expect("open");
    let cancel = CancelToken::default();
    let mut shown = Vec::new();
    loop {
        match decoder.decode_next(&cancel).expect("decode") {
            DecodeEvent::Video(frame) => shown.push(frame.pts.ticks() / 4_000),
            DecodeEvent::EndOfStream => break,
            _ => {}
        }
    }
    assert_eq!(shown, (0..30).collect::<Vec<_>>());
    let name = source.to_str().expect("UTF-8");
    copy_plan(name, 0..13, MediaTime::ZERO, false).expect("pictures 0-12 are shown and copied");
    let reason =
        copy_plan(name, 0..30, MediaTime::ZERO, false).expect_err("pictures 15-29 are hidden");
    assert!(reason.contains("edit list"), "{reason}");
    let _ = fs::remove_file(source);
}

fn with_sound_edits(label: &str, edits: &[(u32, u32)]) -> PathBuf {
    let path = output_path(label);
    let fixture = fs::read(corpus("h264-bt709-copy.mp4")).expect("fixture");
    let edited = alpha2_test_support::mp4::with_sound_edits(&fixture, edits);
    fs::write(&path, edited).expect("edited");
    path
}

pub(super) fn source_with_sound_of_two_parts(label: &str) -> PathBuf {
    with_sound_edits(label, &[(500, 1_024), (1_000, 1_024 + 48_000)])
}

struct Tone {
    sample_rate: u32,
    written: usize,
}

impl crate::AudioBlockFeed for Tone {
    fn next_block(&mut self) -> Result<Option<AudioBlock>, String> {
        let length = usize::try_from(self.sample_rate).expect("small") * 2;
        let count = (length - self.written).min(4_096);
        if count == 0 {
            return Ok(None);
        }
        let first = i64::try_from(self.written).expect("small");
        self.written += count;
        Ok(Some(tone_block(first, count, self.sample_rate)))
    }
}

fn whole_copy_plan(
    source: &Path,
    sample_rate: u32,
    container: alpha2_media::Container,
) -> crate::PacketCopyPlan {
    crate::plan_packet_copy(&crate::PacketCopyRequest {
        audio: Some(crate::PacketCopyAudio {
            sample_rate,
            channels: 2,
        }),
        container,
        ..picture_run(
            &alpha2_host_media::remote::SourceLocation::from(source),
            0,
            &copy_frame_times(0..60),
        )
    })
    .expect("the pictures are copied")
}

fn write_copy(plan: crate::PacketCopyPlan, output: &Path, audio: crate::CopyAudio<'_>) {
    let container = output
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(alpha2_media::Container::from_extension)
        .expect("a container");
    crate::copy_packets(
        &crate::PacketCopy::join(vec![plan]).expect("one run"),
        output,
        container,
        audio,
        &CancelToken::default(),
        &mut |_| (),
    )
    .expect("copy");
}

fn frame_ticks() -> Vec<i64> {
    (0..60).map(|frame| frame * 4_000).collect()
}

fn assert_within_a_millisecond(found: &[i64], expected: &[i64], name: &str) {
    let millisecond = alpha2_time::TICKS_PER_SECOND / 1_000;
    assert_eq!(found.len(), expected.len(), "{name}");
    assert!(
        found
            .iter()
            .zip(expected)
            .all(|(found, expected)| (found - expected).abs() <= millisecond),
        "{name}: {found:?}"
    );
}

#[test]
fn a_copy_with_its_sound_starts_at_zero_and_sounds_as_the_source() {
    for sample_rate in [48_000, 44_100] {
        let source = if sample_rate == 48_000 {
            corpus("h264-bt709-copy.mp4")
        } else {
            let source = output_path("sound-44100");
            write_copy(
                whole_copy_plan(
                    &corpus("h264-bt709-copy.mp4"),
                    48_000,
                    alpha2_media::Container::Mp4,
                ),
                &source,
                crate::CopyAudio::Encode {
                    config: crate::AudioStreamConfig {
                        codec: NativeAudioCodec::Aac,
                        sample_rate,
                        speakers: alpha2_media::SpeakerLayout::STEREO,
                        bit_rate: 128_000,
                    },
                    feed: &mut Tone {
                        sample_rate,
                        written: 0,
                    },
                },
            );
            source
        };
        let heard = super::audio_io::decode_audio_path_linearly(&source, sample_rate);
        for extension in ["mkv", "mp4", "mov"] {
            let name = format!("sound-copy-{sample_rate}.{extension}");
            let output = output_path("sound-copy").with_extension(extension);
            let container =
                alpha2_media::Container::from_extension(extension).expect("a container");
            let plan = whole_copy_plan(&source, sample_rate, container);
            assert!(
                plan.copies_audio(),
                "{name}: {:?}",
                plan.audio_copy_refusal()
            );
            write_copy(plan, &output, crate::CopyAudio::Source);
            let shown = super::proxies::shown_at(&output);
            let copied = super::audio_io::decode_audio_path_linearly(&output, sample_rate);
            fs::remove_file(&output).expect("cleanup");
            assert_within_a_millisecond(&shown, &frame_ticks(), &name);
            assert_eq!(copied.0, heard.0, "{name}: the sound's first sample");
            let length = heard.1.len().min(copied.1.len());
            assert!(
                length >= usize::try_from(sample_rate).unwrap() * 2,
                "{name}"
            );
            assert!(copied.1[..length] == heard.1[..length], "{name}: the sound");
        }
    }
}

#[test]
fn a_long_hidden_start_of_the_sound_is_encoded_where_the_container_would_be_late() {
    let source = with_sound_edits("hidden-start", &[(1_100, 1_024 + 43_008)]);
    let plan = |container| whole_copy_plan(&source, 48_000, container);
    let copied = plan(alpha2_media::Container::Mp4);
    assert!(copied.copies_audio(), "{:?}", copied.audio_copy_refusal());
    let refused = plan(alpha2_media::Container::Mkv);
    assert!(
        refused
            .audio_copy_refusal()
            .is_some_and(|reason| reason.contains("before its first picture")),
        "{:?}",
        refused.audio_copy_refusal()
    );
    let output = output_path("hidden-start-copy");
    write_copy(copied, &output, crate::CopyAudio::Source);
    assert_eq!(super::proxies::shown_at(&output), frame_ticks());
}

#[test]
fn sound_joined_from_two_parts_is_not_copied() {
    let source = source_with_sound_of_two_parts("two-parts");
    for container in [
        alpha2_media::Container::Mp4,
        alpha2_media::Container::Mov,
        alpha2_media::Container::Mkv,
    ] {
        let plan = whole_copy_plan(&source, 48_000, container);
        assert!(
            plan.audio_copy_refusal()
                .is_some_and(|reason| reason.contains("edit list")),
            "{container}: {:?}",
            plan.audio_copy_refusal()
        );
    }
}

#[test]
fn a_stream_declares_what_the_sequence_its_pictures_use_declares() {
    for name in ["h264-two-sps.mp4", "hevc-two-sps.mp4"] {
        let source = alpha2_host_media::remote::SourceLocation::from(&corpus(name));
        let input = crate::decode::open_input(&source).expect("opens");
        let parameters = input.streams()[0].codecpar();
        let extradata = alpha2_ffmpeg_bridge::codec_parameters_extradata(&parameters);
        let vui = crate::passthrough::stream_vui(&source, 0, parameters.codec_id, &extradata);
        let vui = vui.expect("a VUI");
        let four_thirds = alpha2_media::SampleAspectRatio { num: 4, den: 3 };
        assert_eq!(vui.sample_aspect_ratio, Some(four_thirds), "{name}");
        assert!(vui.signal.expect("a signal").full_range, "{name}");

        let probed = crate::probe(&source).expect("probed");
        let video = &probed.streams[0];
        assert_eq!(video.dimensions, Some((128, 90)), "{name}");
        assert_eq!(video.sample_aspect_ratio, four_thirds, "{name}");
    }
}

#[test]
fn a_copy_into_matroska_states_the_rate_of_even_pictures() {
    let even = corpus("h264-bt709-copy.mp4");
    let plan = whole_copy_plan(&even, 48_000, alpha2_media::Container::Mkv);
    let output = output_path("even-copy").with_extension("mkv");
    write_copy(plan, &output, crate::CopyAudio::Source);
    assert_eq!(
        super::muxing::stated_picture_length(&output),
        Some(33_333_333)
    );
}
