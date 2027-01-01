use alpha2_container::Packet;

use super::*;

fn make_proxy(
    host: &mut Host,
    input: &Path,
    output: &Path,
    fields: &Value,
    progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
) -> Result<Value, HostError> {
    let mut request = json!({
        "protocolVersion": 2, "requestId": "proxy", "operation": "proxy",
        "input": input, "outputPath": output,
    });
    for (name, value) in fields.as_object().expect("fields") {
        request[name] = value.clone();
    }
    host.handle(parse_request(&request.to_string())?, progress)
}

fn small_picture_host() -> Option<Host> {
    if alpha2_native::openh264_status().library().is_none() {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Openh264,
            "OpenH264 is not installed: no small proxy was made"
        );
        return None;
    }
    Some(create_host(VideoDecodePolicy::Software).expect("host"))
}

fn conformed(original: &Path, proxy: &Path) -> Value {
    let request = json!({
        "protocolVersion": 2, "requestId": "conform", "operation": "conform",
        "project": conform_project(&json!({})),
        "assets": {"video": original},
        "proxies": {"video": [{"path": proxy}]},
    });
    let Request::Conform(request) = parse_request(&request.to_string()).expect("request") else {
        panic!("not a conform request");
    };
    crate::host::conform_media(request, VideoDecodePolicy::Software).expect("a conform report")
}

fn video_packets(path: &Path) -> (Vec<Packet>, u32) {
    let mut reader = alpha2_container::open(path).expect("open");
    let index = reader.default_video().expect("a video track");
    let (track, timescale) = {
        let track = &reader.tracks()[index];
        (track.id, track.timescale)
    };
    let mut packets = Vec::new();
    while let Some(packet) = reader.next_packet(track).expect("packet") {
        packets.push(packet);
    }
    (packets, timescale)
}

fn picture_times(path: &Path) -> Vec<i64> {
    let mut video = alpha2_native::NativeDecoder::open(path).expect("open video");
    let mut times = Vec::new();
    loop {
        match video.decode_next(&CancelToken::default()).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => times.push(frame.pts.ticks()),
            alpha2_media::DecodeEvent::EndOfStream => return times,
            _ => {}
        }
    }
}

fn assert_key_frames(proxy: &Path, seconds: f64, count: usize) {
    let (packets, timescale) = video_packets(proxy);
    let times = packets
        .iter()
        .filter(|packet| packet.keyframe)
        .map(|packet| f64::from(i32::try_from(packet.pts).expect("pts")) / f64::from(timescale))
        .collect::<Vec<_>>();
    assert_eq!(times.len(), count, "{times:?}");
    assert!(
        times
            .windows(2)
            .all(|pair| pair[1] - pair[0] <= seconds + 1e-6),
        "{times:?}"
    );
}

fn with_pictures_at(original: &Path, millis: &[i64], path: &Path) {
    use alpha2_container::{ContainerWriter as _, Mp4Flavor, Mp4Writer};

    let (mut packets, _) = video_packets(original);
    assert_eq!(packets.len(), millis.len());
    let reader = alpha2_container::open(original).expect("open");
    let mut track = reader.tracks()[reader.default_video().expect("a video track")].clone();
    track.timescale = 1_000;
    let mut shown = packets.iter().map(|packet| packet.pts).collect::<Vec<_>>();
    assert!(!shown.is_sorted(), "B-frames");
    shown.sort_unstable();
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .expect("file");
    let mut writer = Box::new(Mp4Writer::create(file, Mp4Flavor::Mp4));
    let written = writer.add_track(&track).expect("track");
    for (stored, mut packet) in packets.drain(..).enumerate() {
        let picture = shown.binary_search(&packet.pts).expect("a picture");
        packet.track = written;
        packet.pts = millis[picture];
        packet.dts = match stored.checked_sub(2) {
            Some(earlier) => millis[earlier],
            None => i64::try_from(stored).expect("small") - 2,
        };
        packet.duration = 33;
        writer.write(packet).expect("write");
    }
    writer.finish().expect("finish");
}

fn files_in(directory: &Path) -> Vec<String> {
    let mut names = std::fs::read_dir(directory)
        .expect("directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

fn stands_in(
    host: &mut Host,
    directory: &Path,
    name: &str,
    long_edge: u32,
    size: (u32, u32),
    audio: Option<(&str, bool)>,
) -> PathBuf {
    let original = corpus(name);
    let proxy = directory.join(format!("{name}.mp4"));
    let made = make_proxy(
        host,
        &original,
        &proxy,
        &json!({"longEdge": long_edge}),
        &mut |_| Ok(()),
    )
    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    assert_eq!(
        (&made["width"], &made["height"]),
        (&json!(size.0), &json!(size.1)),
        "{name}"
    );
    let sound = made["audioStreams"]
        .as_array()
        .expect("audio streams")
        .iter()
        .map(|stream| {
            (
                stream["codec"].as_str().expect("codec"),
                stream["copied"] == true,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(sound, audio.into_iter().collect::<Vec<_>>(), "{name}");
    assert_eq!(
        made["recipe"],
        json!(alpha2_host_protocol::requests::PROXY_RECIPE)
    );
    let report = conformed(&original, &proxy);
    assert_eq!(
        report["report"]["sources"][0]["usable_proxy"],
        json!("video#proxy0"),
        "{name}: {report}"
    );
    assert_eq!(picture_times(&proxy), picture_times(&original), "{name}");
    proxy
}

fn makes_proxies(host: &Host) -> bool {
    let report = serde_json::to_value(host.capability_report()).expect("report");
    let available = report["features"]["proxyGeneration"]["available"] == true;
    if !available {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::Openh264,
            "this host has no H.264 encoder: no proxy was made"
        );
    }
    available
}

#[test]
fn a_proxy_of_an_avi_with_b_frames_holds_every_picture() {
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = scratch_directory("proxy-avi");
    let proxy = directory.join("proxy.mp4");
    let original = corpus("mpeg4-b-frames.avi");
    make_proxy(
        &mut host,
        &original,
        &proxy,
        &json!({"longEdge": 64}),
        &mut |_| Ok(()),
    )
    .expect("a proxy");
    let every_frame = (0..15).map(|index| index * 4_000).collect::<Vec<_>>();
    assert_eq!(picture_times(&original), every_frame);
    assert_eq!(picture_times(&proxy), every_frame);
}

#[test]
fn a_vp9_original_without_transparency_gets_a_proxy() {
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = scratch_directory("proxy-vp9");
    let proxy = directory.join("proxy.mp4");
    let original = corpus("vp9.webm");
    make_proxy(&mut host, &original, &proxy, &json!({}), &mut |_| Ok(())).expect("a proxy");
    assert_eq!(picture_times(&proxy), picture_times(&original));
}

#[test]
fn a_proxy_of_uneven_pictures_with_b_frames_ends_where_its_original_does() {
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = alpha2_test_support::scratch_dir("uneven-proxy");
    let slower = |picture: i64| (picture.min(57) * 50 + (picture - 57).max(0) * 100) / 3;
    let pause = |picture: i64| picture * 100 / 3 + if picture < 57 { 0 } else { 1_000 };
    for (name, millis) in [
        ("slower.mp4", (0..60).map(slower).collect::<Vec<_>>()),
        ("pause.mp4", (0..60).map(pause).collect::<Vec<_>>()),
    ] {
        let original = directory.join(name);
        with_pictures_at(&corpus("h264-bt709-copy.mp4"), &millis, &original);
        let proxy = directory.join(format!("proxy-{name}"));
        make_proxy(
            &mut host,
            &original,
            &proxy,
            &json!({"longEdge": 64}),
            &mut |_| Ok(()),
        )
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let report = conformed(&original, &proxy);
        assert_eq!(
            report["report"]["sources"][0]["usable_proxy"],
            json!("video#proxy0"),
            "{name}: {report}"
        );
    }
}

#[test]
fn a_large_proxy_stands_in_for_its_original() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Auto).expect("host");
    if !makes_proxies(&host) {
        return;
    }
    let directory = scratch_directory("proxy-large");
    let adapter = host.renderer.adapter();
    if cfg!(target_os = "windows") && alpha2_gpu::software_renderer_name(&adapter.name) {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareGpu,
            "{} takes over ten minutes for ten seconds of 4K",
            adapter.name
        );
    } else {
        let proxy = stands_in(
            &mut host,
            &directory,
            "h264-4k-long-gop.mp4",
            960,
            (960, 540),
            None,
        );
        assert_key_frames(&proxy, 1.0, 10);
    }
    stands_in(
        &mut host,
        &directory,
        "h264-1080p.mp4",
        640,
        (640, 360),
        None,
    );
}

#[test]
fn a_proxy_of_the_originals_size_shows_pictures_that_start_late() {
    let _gpu = gpu_test_lock();
    for decode in [VideoDecodePolicy::Auto, VideoDecodePolicy::Software] {
        let mut host = create_host(decode).expect("host");
        if !makes_proxies(&host) {
            return;
        }
        let directory = scratch_directory("proxy-late");
        stands_in(
            &mut host,
            &directory,
            "late-video-transcode.mp4",
            960,
            (256, 144),
            Some(("aac", true)),
        );
    }
}

#[test]
fn a_small_proxy_stands_in_for_its_original() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = scratch_directory("proxy-small");
    for (name, size, audio) in [
        ("rotation.mp4", (48, 64), None),
        ("sar-16-15.mp4", (64, 48), None),
        ("frame-rounding-vfr-90000.mp4", (64, 48), None),
        ("frame-rounding-vfr-ms.mkv", (64, 48), None),
        ("vp9.webm", (128, 96), None),
        ("h264-bt709-copy.mp4", (128, 96), Some(("aac", true))),
        (
            "h264-bt709-audio-longer.mp4",
            (128, 96),
            Some(("aac", true)),
        ),
        ("late-video.mp4", (128, 96), Some(("aac", true))),
        ("edit-list.mp4", (64, 48), Some(("aac", true))),
        ("h264-pcm-index-first.mov", (64, 48), Some(("aac", false))),
        ("video-ima4.mov", (128, 96), None),
        ("hevc-alpha.mov", (128, 96), None),
    ] {
        stands_in(&mut host, &directory, name, 960, size, audio);
    }
}

#[test]
fn the_sound_of_a_proxy_is_encoded_or_left_out_on_request() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-sound");
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let original = corpus("h264-bt709-copy.mp4");
    for (audio, codec) in [("aac", Some("aac")), ("discard", None)] {
        let proxy = directory.join(format!("{audio}.mp4"));
        let made = make_proxy(
            &mut host,
            &original,
            &proxy,
            &json!({"audio": audio}),
            &mut |_| Ok(()),
        )
        .expect(audio);
        let sound = codec.map(
            |codec| json!({"codec": codec, "sampleRate": 48_000, "channels": 2, "copied": false}),
        );
        assert_eq!(
            made["audioStreams"],
            json!(sound.into_iter().collect::<Vec<_>>()),
            "{audio}"
        );
    }
}

#[test]
fn a_proxy_plays_every_sound_track_of_its_original() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-sound-tracks");
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let original = corpus("h264-two-sounds.mp4");
    let proxy = directory.join("proxy.mp4");
    let made =
        make_proxy(&mut host, &original, &proxy, &json!({}), &mut |_| Ok(())).expect("a proxy");
    let track = json!({"codec": "aac", "sampleRate": 48_000, "channels": 1, "copied": true});
    assert_eq!(made["audioStreams"], json!([track, track]));
    let heard = |media: &str, audio: &Value| {
        let output = directory.join("heard.wav");
        let request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "heard",
            "project": {
                "schema_version": 1, "id": "p", "name": "P",
                "settings": {
                    "width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1},
                    "sample_rate": 48_000,
                },
                "sources": [{"id": "s", "locator": "s", "kind": "video", "has_audio": true}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "c", "source_id": "s", "audio": audio,
                    "timeline_range": {"start": 0, "end": 240_000},
                    "source_range": {"start": 0, "end": 240_000},
                }]}]},
            },
            "assets": {"s": original}, "proxies": {"s": [{"path": proxy}]}, "media": media,
            "startTicks": 0, "endTicks": 240_000, "frameRate": {"num": 30, "den": 1},
            "includeVideo": false, "overwrite": true, "output": output,
        });
        super::audio_export::export_audio(&request).expect("an export");
        let mut sound = std::hash::DefaultHasher::new();
        std::hash::Hash::hash(&std::fs::read(&output).expect("sound"), &mut sound);
        std::hash::Hasher::finish(&sound)
    };
    let [tone, noise] = [0, 1].map(|stream| json!({"stream": stream}));
    for audio in [&tone, &noise, &json!({})] {
        assert_eq!(heard("original", audio), heard("proxies", audio), "{audio}");
    }
    assert_ne!(heard("proxies", &tone), heard("proxies", &noise));
    assert_eq!(heard("proxies", &json!({})), heard("proxies", &noise));
}

#[test]
fn a_proxy_shows_the_original_the_way_it_is_turned() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-turned");
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let original = corpus("rotation.mp4");
    let proxy = directory.join("turned.mp4");
    make_proxy(&mut host, &original, &proxy, &json!({}), &mut |_| Ok(())).expect("proxy");
    let (stored, turned) = (decoded_luma(&original), decoded_luma(&proxy));
    assert_eq!(stored.len(), turned.len());
    let (width, height) = (64, 48);
    for (stored, turned) in stored.iter().zip(&turned) {
        let differences = (0..width)
            .flat_map(|y| (0..height).map(move |x| (x, y)))
            .map(|(x, y)| {
                u64::from(turned[y * height + x].abs_diff(stored[x * width + width - 1 - y]))
            })
            .sum::<u64>();
        let mean = differences / (width * height) as u64;
        assert!(mean < 6, "the pictures differ by {mean} on average");
    }
}

#[test]
fn a_proxy_has_a_key_frame_in_every_interval() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-key-frames");
    let mut host = create_host(VideoDecodePolicy::Auto).expect("host");
    if !makes_proxies(&host) {
        return;
    }
    for (seconds, keys) in [(0.2, 3), (0.1, 5)] {
        let proxy = directory.join("keys.mp4");
        make_proxy(
            &mut host,
            &corpus("h264-1080p.mp4"),
            &proxy,
            &json!({"keyframeIntervalSeconds": seconds, "overwrite": true}),
            &mut |_| Ok(()),
        )
        .expect("proxy");
        assert_key_frames(&proxy, seconds, keys);
    }
}

fn write_video_that_slows_from_60_pictures_a_second_to_one(path: &Path) {
    let (width, height) = (64, 48);
    let rate = alpha2_time::FrameRate::new(60, 1).expect("rate");
    let mut sink = alpha2_native::NativeVideoEncodeSink::create(
        path,
        &alpha2_native::VideoEncodeConfig {
            width,
            height,
            frame_rate: rate,
            color: alpha2_media::ColorMetadata::EXPORT,
            rate_control: alpha2_media::VideoRateControl::bitrate(
                400_000,
                alpha2_media::BitrateMode::Variable,
            )
            .expect("rate control"),
            codec: alpha2_native::NativeVideoCodec::Mpeg4Part2,
            display: alpha2_native::VideoDisplay::default(),
            container: alpha2_media::Container::Mp4,
            pixels: alpha2_media::PixelLayout::YUV420P,
            key_frames: None,
        },
    )
    .expect("sink");
    let mut frame = alpha2_native::packed_frame(width, height, alpha2_media::PixelLayout::YUV420P)
        .expect("frame");
    for index in (0..240).chain((240..960).step_by(60)) {
        let time = rate.frame_start(index).expect("time");
        sink.write_prepared_video(&mut frame, time).expect("write");
    }
    alpha2_media::EncodeSink::finish(&mut sink, &CancelToken::default()).expect("finish");
}

#[test]
fn a_proxy_of_pictures_far_apart_has_a_key_frame_in_every_interval() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-sparse-key-frames");
    let original = directory.join("sparse.mp4");
    write_video_that_slows_from_60_pictures_a_second_to_one(&original);
    let Some(mut host) = small_picture_host() else {
        return;
    };
    for (seconds, longest) in [(0.5, 1.0), (1.0, 1.0), (2.0, 2.0)] {
        let proxy = directory.join("keys.mp4");
        make_proxy(
            &mut host,
            &original,
            &proxy,
            &json!({"keyframeIntervalSeconds": seconds, "overwrite": true}),
            &mut |_| Ok(()),
        )
        .expect("proxy");
        let (packets, timescale) = video_packets(&proxy);
        let seconds_of = |packet: &Packet| {
            f64::from(i32::try_from(packet.pts).expect("pts")) / f64::from(timescale)
        };
        let keys = packets
            .iter()
            .filter(|packet| packet.keyframe)
            .map(seconds_of)
            .collect::<Vec<_>>();
        let gap = keys
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .fold(0.0, f64::max);
        assert!((gap - longest).abs() < 1e-3, "{seconds}: {gap} in {keys:?}");
        assert!(
            seconds_of(packets.last().expect("a packet")) - keys[keys.len() - 1] <= longest + 1e-3,
            "{seconds}: {keys:?}"
        );
    }
}

#[test]
fn a_proxy_smaller_than_every_encoder_takes_is_invalid_input() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = scratch_directory("proxy-below-encoders");
    let original = corpus("h264-1080p.mp4");
    let mut proxy_of = |long_edge: u32| {
        let proxy = directory.join(format!("{long_edge}.mp4"));
        let made = make_proxy(
            &mut host,
            &original,
            &proxy,
            &json!({"longEdge": long_edge}),
            &mut |_| Ok(()),
        );
        assert_eq!(made.is_ok(), proxy.exists(), "{long_edge}: {made:?}");
        made
    };
    for (long_edge, size) in [(2, "2x2"), (26, "26x14")] {
        let error = match proxy_of(long_edge) {
            Ok(made) => {
                assert_eq!(made["videoEncoder"], "h264_videotoolbox", "{made}");
                continue;
            }
            Err(error) => error,
        };
        assert_eq!(error.code, "INVALID_INPUT", "{}", error.message);
        for named in [size, "openh264 16x16"] {
            assert!(error.message.contains(named), "{}", error.message);
        }
        assert!(
            !error.message.contains("install the OpenH264 encoder"),
            "{}",
            error.message
        );
    }
    let made = proxy_of(28).expect("a proxy of 28x16");
    assert_eq!([&made["width"], &made["height"]], [28, 16], "{made}");
}

fn without_key_frames(transport_stream: &Path, dropped: usize, output: &Path) {
    let bytes = std::fs::read(transport_stream).expect("read");
    let mut key_frames = 0;
    let mut dropped_pid = None;
    let mut kept = Vec::new();
    for packet in bytes.as_chunks::<188>().0 {
        let pid = u16::from_be_bytes([packet[1], packet[2]]) & 0x1fff;
        if packet[1] & 0x40 != 0 && pid >= 0x100 {
            let is_random_access = packet[3] & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x40 != 0;
            key_frames += usize::from(is_random_access);
            dropped_pid = (is_random_access && key_frames <= dropped).then_some(pid);
        }
        if dropped_pid != Some(pid) {
            kept.extend_from_slice(packet);
        }
    }
    assert!(key_frames >= dropped, "{key_frames}");
    std::fs::write(output, kept).expect("write");
}

#[test]
fn a_video_whose_size_cannot_be_read_is_named_by_proxy_and_conform() {
    let _gpu = gpu_test_lock();
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let directory = scratch_directory("proxy-no-size");
    let unreadable = directory.join("unreadable.ts");
    let late = directory.join("late.ts");
    let original = corpus("h264-bt709-copy.ts");
    without_key_frames(&original, 2, &unreadable);
    without_key_frames(&original, 1, &late);
    let proxy = directory.join("proxy.mp4");
    let error = make_proxy(&mut host, &unreadable, &proxy, &json!({}), &mut |_| Ok(()))
        .expect_err("a picture without a size");
    assert_eq!(error.code, "CONFORM_FAILED", "{}", error.message);
    for named in [
        unreadable.to_str().expect("UTF-8"),
        "its picture size cannot be read",
    ] {
        assert!(error.message.contains(named), "{}", error.message);
    }
    assert!(!proxy.exists());
    let report = conformed(&unreadable, &proxy);
    assert_eq!(report["report"]["ready"], json!(false), "{report}");
    let issues = &report["report"]["sources"][0]["issues"];
    assert!(
        issues
            .as_array()
            .expect("issues")
            .iter()
            .any(|issue| issue["kind"] == "missing_stream" && issue["stream"] == "video"),
        "{report}"
    );
    let made = make_proxy(&mut host, &late, &proxy, &json!({}), &mut |_| Ok(()))
        .expect("the size is read at the second key frame");
    assert_eq!([&made["width"], &made["height"]], [128, 96], "{made}");
}

#[test]
fn a_proxy_that_cannot_be_made_is_refused_and_leaves_no_file() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-refused");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let output = directory.join("refused.mp4");
    for (name, code, said) in [
        ("h264-bars-hlg.mp4", "INVALID_INPUT", "HDR"),
        ("hdr-pq.mp4", "INVALID_INPUT", "HDR"),
        ("vp9-alpha.webm", "INVALID_INPUT", "transparency"),
        (
            "prores4444-frame-count.mov",
            "INVALID_INPUT",
            "transparency",
        ),
        ("audio-opus.mp4", "INVALID_INPUT", "no video"),
        ("no-such-file.mp4", "CONFORM_FAILED", ""),
    ] {
        let error = make_proxy(&mut host, &corpus(name), &output, &json!({}), &mut |_| {
            Ok(())
        })
        .expect_err(name);
        assert_eq!(error.code, code, "{name}: {}", error.message);
        assert!(error.message.contains(said), "{name}: {}", error.message);
        assert!(error.failure.is_none(), "{name}");
        assert_eq!(files_in(&directory), Vec::<String>::new(), "{name}");
    }
    std::fs::write(&output, b"kept").expect("write");
    let error = make_proxy(
        &mut host,
        &corpus("rotation.mp4"),
        &output,
        &json!({}),
        &mut |_| Ok(()),
    )
    .expect_err("an existing file is not overwritten");
    assert_eq!(error.code, "IO_ERROR", "{}", error.message);
    assert_eq!(std::fs::read(&output).expect("read"), b"kept");
    assert_eq!(files_in(&directory), ["refused.mp4"]);
}

#[test]
fn an_opaque_proxy_does_not_stand_in_for_a_transparent_original() {
    let opaque_here = "hevc-alpha.mov";
    for (original, proxy, refused) in [
        ("vp9-alpha.webm", opaque_here, true),
        ("vp9-alpha.webm", "qtrle-alpha.mov", false),
        (opaque_here, opaque_here, false),
    ] {
        let report = conformed(&corpus(original), &corpus(proxy));
        let source = &report["report"]["sources"][0];
        let named = source["issues"]
            .as_array()
            .expect("issues")
            .iter()
            .filter_map(|issue| issue["problem"]["reasons"].as_array())
            .any(|reasons| reasons.contains(&json!("alpha")));
        assert_eq!(named, refused, "{original} {proxy}: {source}");
        if refused {
            assert_eq!(source["selection"], json!({"media": "original"}));
            assert_eq!(source.get("usable_proxy"), None, "{source}");
        }
    }
}

#[test]
fn a_proxy_that_would_delete_its_original_is_refused() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let directory = scratch_directory("proxy-deletes-original");
    let output = directory.join("small.mp4");
    for name in [
        "small.a2partial.mp4",
        "small.a2probe1.mp4",
        "small.a2picture.mp4",
        "small.a2picture.a2partial.mp4",
        "small.a2picture.a2probe2.mp4",
    ] {
        let original = directory.join(name);
        std::fs::copy(corpus("h264-bt709-copy.mp4"), &original).expect("original");
        let before = sha256_hex(&original);
        let error =
            make_proxy(&mut host, &original, &output, &json!({}), &mut |_| Ok(())).expect_err(name);
        assert_eq!(error.code, "INVALID_REQUEST", "{name}: {error:?}");
        assert!(original.exists(), "{name} was deleted");
        assert_eq!(sha256_hex(&original), before, "{name}");
        std::fs::remove_file(&original).expect("the next case");
    }
}

#[test]
fn a_cancelled_proxy_leaves_no_file_and_the_host_goes_on() {
    alpha2_test_support::in_own_process(|| {
        let _gpu = gpu_test_lock();
        let directory = scratch_directory("proxy-cancelled");
        let Some(mut host) = small_picture_host() else {
            return;
        };
        let output = directory.join("cancelled.mp4");
        let request = crate::termination::terminations().begin_request("proxy-cancelled");
        let error = make_proxy(
            &mut host,
            &corpus("h264-bt709-copy.mp4"),
            &output,
            &json!({}),
            &mut |_| {
                crate::termination::terminations().cancel_request("proxy-cancelled");
                Ok(())
            },
        )
        .expect_err("cancelled");
        drop(request);
        assert_eq!(error.code, "CANCELLED", "{}", error.message);
        assert_eq!(files_in(&directory), Vec::<String>::new());
        make_proxy(
            &mut host,
            &corpus("h264-bt709-copy.mp4"),
            &output,
            &json!({}),
            &mut |_| Ok(()),
        )
        .expect("the next proxy");
        assert_eq!(files_in(&directory), ["cancelled.mp4"]);
    });
}

#[test]
fn a_proxy_reports_its_frames_and_then_that_it_finishes() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("proxy-progress");
    let Some(mut host) = small_picture_host() else {
        return;
    };
    let mut events = Vec::new();
    make_proxy(
        &mut host,
        &corpus("h264-bt709-copy.mp4"),
        &directory.join("progress.mp4"),
        &json!({}),
        &mut |event| {
            events.push((event.phase.as_str(), event.completed, event.total));
            Ok(())
        },
    )
    .expect("proxy");
    assert_eq!(events.last(), Some(&("finalizing", 60, 60)), "{events:?}");
    assert!(
        events[..events.len() - 1]
            .iter()
            .all(|event| event.0 == "frames" && event.2 == 60),
        "{events:?}"
    );
}
