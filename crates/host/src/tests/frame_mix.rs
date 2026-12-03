use super::*;
use crate::decode::DecodedFollowing;

fn decode_state(name: &str) -> ExportDecodeState {
    let project: Project = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let assets = HashMap::from([("video-source".to_owned(), corpus(name))]);
    ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state")
}

fn following_need(clip: &str, ticks: i64) -> FrameNeed {
    let (source, clip, _) = cursor_of(clip);
    FrameNeed {
        reader: None,
        clip_id: clip,
        source_id: source,
        media_time: MediaTime::from_ticks(ticks),
        following: true,
    }
}

fn pair(frame: &DecodedSourceFrame) -> (i64, Option<i64>) {
    let following = match frame.following.as_ref().expect("the need follows") {
        DecodedFollowing::Last => None,
        DecodedFollowing::Frame(frame) => Some(frame.pts().ticks()),
    };
    (frame.frame.pts().ticks(), following)
}

fn followed(state: &mut ExportDecodeState, clip: &str, ticks: i64) -> (i64, Option<i64>) {
    pair(
        &state
            .decode_need(&following_need(clip, ticks), &CancelToken::default())
            .expect("decodes")
            .expect("a video frame"),
    )
}

#[test]
fn a_following_frame_is_decoded_once() {
    // vfr.mp4 presents frames at 0, 4000, 12000, 24000 and 40000 ticks.
    let mut state = decode_state("vfr.mp4");
    let pairs = [
        0, 2_000, 4_000, 6_000, 12_000, 20_000, 24_000, 30_000, 40_000, 43_000,
    ]
    .map(|ticks| followed(&mut state, "slow", ticks));
    assert_eq!(
        pairs,
        [
            (0, Some(4_000)),
            (0, Some(4_000)),
            (4_000, Some(12_000)),
            (4_000, Some(12_000)),
            (12_000, Some(24_000)),
            (12_000, Some(24_000)),
            (24_000, Some(40_000)),
            (24_000, Some(40_000)),
            (40_000, None),
            (40_000, None),
        ]
    );
    assert_eq!(state.software_decoded_frames, 5);

    assert_eq!(presented(&mut state, "plain", 2_000), 0);
    assert!(state.decoded[&cursor_of("plain")].following.is_none());
    assert_eq!(state.software_decoded_frames, 6);
}

#[test]
fn a_need_that_stops_following_reads_on_from_the_kept_frame() {
    let mut state = decode_state("vfr.mp4");
    assert_eq!(followed(&mut state, "clip", 0), (0, Some(4_000)));
    assert_eq!(presented(&mut state, "clip", 2_000), 0);
    assert_eq!(presented(&mut state, "clip", 4_000), 4_000);
    assert_eq!(presented(&mut state, "clip", 12_000), 12_000);
    assert_eq!(followed(&mut state, "clip", 24_000), (24_000, Some(40_000)));
    assert_eq!(state.software_decoded_frames, 5);
}

#[test]
fn a_reverse_window_keeps_the_frame_after_its_top() {
    // long-gop.mp4 has 33 frames at 30 fps; its last is at 128 000 ticks.
    let mut state = decode_state("long-gop.mp4");
    presented(&mut state, "probe", 0);
    let frame_bytes = state.decoded[&cursor_of("probe")].frame.retained_bytes();
    state.max_reverse_cache_bytes = 10 * frame_bytes;
    let times = (0..12).rev().map(|frame| frame * 4_000).collect::<Vec<_>>();
    let mut job = run_job("reverse", &times);
    job.needs[0].following = true;
    let first = state
        .decode_job(job, &CancelToken::default())
        .expect("the run's first frame decodes");
    assert_eq!(pair(&first.frames[0]), (44_000, Some(48_000)));
    let kept = state.decoded[&cursor_of("reverse")].following.as_ref();
    assert_eq!(kept.map(|frame| frame.pts().ticks()), Some(48_000));
    let decoded = state.software_decoded_frames;
    for &time in &times[1..10] {
        assert_eq!(
            followed(&mut state, "reverse", time),
            (time, Some(time + 4_000))
        );
    }
    assert_eq!(
        state.software_decoded_frames, decoded,
        "the window answers both frames"
    );
    for &time in &times[10..] {
        assert_eq!(
            followed(&mut state, "reverse", time),
            (time, Some(time + 4_000))
        );
    }
    assert_eq!(state.reverse_windows_built, 2);

    let past = [240_000, 200_000, 132_000, 128_000, 124_000];
    let mut job = run_job("past", &past);
    job.needs[0].following = true;
    let first = state
        .decode_job(job, &CancelToken::default())
        .expect("a run past the end decodes");
    assert_eq!(pair(&first.frames[0]), (128_000, None));
    for (&time, expected) in past[1..].iter().zip([
        (128_000, None),
        (128_000, None),
        (128_000, None),
        (124_000, Some(128_000)),
    ]) {
        assert_eq!(followed(&mut state, "past", time), expected);
    }
}

fn export(
    renderer: crate::config::RendererPolicy,
    project: &Value,
    assets: &HashMap<String, PathBuf>,
    frames: i64,
    output: &Path,
) -> Value {
    let mut host = crate::create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
    host.export(
        &project.to_string(),
        &crate::tests::locations(assets),
        &HashMap::new(),
        Vec::new(),
        0,
        frames * 4_000,
        RateRequest { num: 30, den: 1 },
        false,
        crate::protocol::ResolvedFormat {
            container: alpha2_media::Container::Mp4,
            video: NativeVideoCodec::Mpeg4Part2,
            audio: NativeAudioCodec::Aac,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
        None,
        VideoQualityRequest::Level(QualityLevel::VeryHigh),
        AudioQualityRequest::Level(QualityLevel::High),
        None,
        output,
        &mut |_| Ok(()),
    )
    .expect("export")
}

fn mean_luma(path: &Path) -> Vec<f64> {
    decoded_luma(path)
        .iter()
        .map(|frame| {
            frame.iter().map(|code| f64::from(*code)).sum::<f64>()
                / f64::from(u32::try_from(frame.len()).expect("a frame's samples"))
        })
        .collect()
}

fn greys(directory: &Path) -> PathBuf {
    let levels = [0.2, 0.8, 0.4, 0.6];
    let sources = levels
        .iter()
        .enumerate()
        .map(|(index, level)| {
            json!({ "id": format!("grey-{index}"), "kind": "generated",
                "generator": { "type": "fill", "paint": { "type": "solid",
                    "color": { "red": level, "green": level, "blue": level, "alpha": 1 } } } })
        })
        .collect::<Vec<_>>();
    let clips = (0..i64::try_from(levels.len()).expect("levels"))
        .map(|index| {
            let range = json!({ "start": index * 4_000, "end": (index + 1) * 4_000 });
            json!({ "id": format!("clip-{index}"), "source_id": format!("grey-{index}"),
                "timeline_range": range, "source_range": range })
        })
        .collect::<Vec<_>>();
    let project = json!({
        "schema_version": 1, "id": "greys", "name": "Greys",
        "settings": { "width": 64, "height": 48, "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48000 },
        "sources": sources,
        "timeline": { "tracks": [
            { "id": "video", "name": "Video", "kind": "video", "clips": clips } ] }
    });
    let output = directory.join("greys.mp4");
    export(
        crate::config::RendererPolicy::Cpu,
        &project,
        &HashMap::new(),
        4,
        &output,
    );
    output
}

#[test]
fn a_slowed_mixing_clip_exports_the_weighted_sum_of_its_frames() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("frame-mix");
    let source = greys(&directory);
    let levels = mean_luma(&source);
    assert_eq!(levels.len(), 4);
    let assets = HashMap::from([("video-source".to_owned(), source)]);
    let slowed = |interpolation: &str| {
        let mut project: Value = serde_json::from_str(include_str!(
            "../../../../tests/cases/host-video-export-project.json"
        ))
        .expect("video export project");
        project["settings"]["blend_space"] = json!("srgb_encoded");
        let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
        clip["timeline_range"] = json!({ "start": 0, "end": 48_000 });
        clip["source_range"] = json!({ "start": 0, "end": 12_000 });
        clip["frame_interpolation"] = json!(interpolation);
        project
    };
    for (name, renderer) in [
        ("gpu", crate::config::RendererPolicy::Gpu),
        ("cpu", crate::config::RendererPolicy::Cpu),
    ] {
        for interpolation in ["mix", "hold"] {
            let output = directory.join(format!("{name}-{interpolation}.mp4"));
            let report = export(renderer, &slowed(interpolation), &assets, 12, &output);
            let shown = mean_luma(&output);
            assert_eq!(shown.len(), 12);
            for (index, shown) in shown.iter().enumerate() {
                let (frame, step) = (index / 4, index % 4);
                let weight = if interpolation == "mix" {
                    f64::from(u32::try_from(step).expect("a step")) / 4.0
                } else {
                    0.0
                };
                let expected = (1.0 - weight) * levels[frame] + weight * levels[frame + 1];
                assert!(
                    (shown - expected).abs() <= 2.0,
                    "{name} {interpolation} frame {index}: {shown:.2}, not {expected:.2}"
                );
            }
            let decoded = report["performance"]["softwareDecodedFrames"].as_u64();
            let frames = if interpolation == "mix" { 4 } else { 3 };
            assert_eq!(decoded, Some(frames), "{name} {interpolation}: {report}");
        }
    }
}

#[cfg(feature = "extensions")]
fn write_grey_apng(path: &Path, levels: &[u8]) {
    let file = std::fs::File::create(path).expect("animation file");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 16, 16);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .set_animated(u32::try_from(levels.len()).expect("frames"), 0)
        .expect("animated");
    encoder.set_frame_delay(1, 10).expect("delay");
    let mut writer = encoder.write_header().expect("header");
    for level in levels {
        let pixels = [*level, *level, *level, 255].repeat(16 * 16);
        writer.write_image_data(&pixels).expect("frame");
    }
    writer.finish().expect("animation");
}

#[cfg(feature = "extensions")]
#[test]
fn a_mixing_clip_of_a_provider_source_mixes_the_frames_its_intervals_name() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("frame-mix-provider");
    let animation = directory.join("greys.png");
    write_grey_apng(&animation, &[40, 200, 90]);
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let mut export = |interpolation: &str| {
        let range = json!({ "start": 0, "end": 36_000 });
        let project = json!({
            "schema_version": 1, "id": "greys", "name": "Greys",
            "settings": { "width": 64, "height": 48, "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48000, "blend_space": "srgb_encoded" },
            "sources": [{ "id": "anim", "locator": "asset://anim", "kind": "video",
                "provider": { "format": "animated_image" } }],
            "timeline": { "tracks": [{ "id": "video", "name": "Video", "kind": "video",
                "clips": [{ "id": "clip", "source_id": "anim", "timeline_range": range,
                    "source_range": range, "frame_interpolation": interpolation }] }] }
        });
        let output = directory.join(format!("{interpolation}.mp4"));
        host.handle(
            parse_request(
                &json!({
                    "protocolVersion": 2, "requestId": "frame-mix", "operation": "export",
                    "project": project,
                    "assets": { "anim": animation },
                    "startTicks": 0, "endTicks": 36_000,
                    "frameRate": { "num": 30, "den": 1 },
                    "videoCodec": "mpeg4-part2",
                    "videoQuality": { "bitrate": 4_000_000 },
                    "output": output
                })
                .to_string(),
            )
            .expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
        mean_luma(&output)
    };
    let held = export("hold");
    let mixed = export("mix");
    assert_eq!((held.len(), mixed.len()), (9, 9));
    assert!((held[0] - held[3]).abs() > 50.0, "{held:?}");
    for (index, shown) in mixed.iter().enumerate() {
        let (first, step) = (index - index % 3, index % 3);
        let weight = f64::from(u32::try_from(step).expect("a step")) / 3.0;
        let next = held[(first + 3).min(8)];
        let expected = (1.0 - weight) * held[first] + weight * next;
        assert!(
            (shown - expected).abs() <= 2.0,
            "frame {index}: {shown:.2}, not {expected:.2}"
        );
    }
}
