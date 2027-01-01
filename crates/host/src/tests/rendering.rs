use super::*;

#[test]
fn a_reversed_clip_exports_its_frames_in_reverse_order() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("reverse");
    let end_ticks = alpha2_time::TICKS_PER_SECOND;
    let assets = HashMap::from([("video-source".to_owned(), corpus("h264-long-gop.mp4"))]);
    let export = |time_map: &str| {
        let mut project: Value = serde_json::from_str(include_str!(
            "../../../../tests/cases/host-video-export-project.json"
        ))
        .expect("video export project");
        project["settings"]["width"] = json!(128);
        project["settings"]["height"] = json!(96);
        let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
        clip["timeline_range"]["end"] = json!(end_ticks);
        clip["source_range"]["end"] = json!(end_ticks);
        clip["time_map"] = json!({ "type": time_map });
        let output = directory.join(format!("{time_map}.mp4"));
        let mut host = create_host(VideoDecodePolicy::Software).expect("host");
        host.export(
            crate::tests::request_project(&project),
            &crate::tests::locations(&assets),
            &HashMap::new(),
            Vec::new(),
            0,
            end_ticks,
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
            &output,
            &mut |_| Ok(()),
        )
        .expect("export");
        decoded_luma(&output)
    };
    let forward = export("forward");
    let reverse = export("reverse");
    assert_eq!((forward.len(), reverse.len()), (30, 30));
    let distance = |a: &[u8], b: &[u8]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| u64::from(x.abs_diff(*y)))
            .sum::<u64>()
    };
    // Encoding is lossy and neighbouring frames can be alike, so only require the mirrored frame
    // to be among the closest.
    let is_closest = |frame: &[u8], candidate: usize| {
        let best = forward
            .iter()
            .map(|other| distance(frame, other))
            .min()
            .expect("frames");
        distance(frame, &forward[candidate]) == best
    };
    for (index, frame) in reverse.iter().enumerate() {
        assert!(is_closest(frame, 29 - index), "reversed frame {index}");
    }
    assert!(
        (0..30)
            .filter(|&index| !is_closest(&reverse[index], index))
            .count()
            > 20,
        "the reversed export is not the forward one"
    );
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_clip_on_a_time_curve_exports_the_frames_its_curve_names() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("time-curve");
    let end_ticks = alpha2_time::TICKS_PER_SECOND;
    let assets = HashMap::from([("video-source".to_owned(), corpus("frame-index-90fps.mov"))]);
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    clip["source_range"]["end"] = json!(40_000);
    clip["time_map"] = json!({ "type": "curve", "keyframes": [
        { "time": 0, "source_time": 0,
          "interpolation": { "type": "value_bezier", "leave": 0, "arrive": 0 } },
        { "time": 40_000, "source_time": 24_000, "interpolation": { "type": "hold" } },
        { "time": 60_000, "source_time": 24_000, "interpolation": { "type": "linear" } },
        { "time": 120_000, "source_time": 0, "interpolation": { "type": "linear" } },
    ] });
    let eased = [0_u64, 0, 1, 3, 6, 9, 11, 14, 16, 17];
    let held = [18; 5];
    let falling = [18, 16, 15, 14, 13, 12, 10, 9, 8, 7, 6, 4, 3, 2, 1];
    let named = [&eased[..], &held[..], &falling[..]].concat();
    for (name, renderer) in [
        ("configured", None),
        ("cpu", Some(crate::config::RendererPolicy::Cpu)),
    ] {
        let output = directory.join(format!("{name}.mp4"));
        let mut host = match renderer {
            None => create_host(VideoDecodePolicy::Software),
            Some(renderer) => create_host_with(VideoDecodePolicy::Software, renderer),
        }
        .expect("host");
        host.export(
            crate::tests::request_project(&project),
            &crate::tests::locations(&assets),
            &HashMap::new(),
            Vec::new(),
            0,
            end_ticks,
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
            &output,
            &mut |_| Ok(()),
        )
        .expect("export");
        let shown = decoded_luma(&output)
            .iter()
            .map(|luma| {
                let pixels = u64::try_from(luma.len()).expect("pixels");
                let sum = luma.iter().map(|&value| u64::from(value)).sum::<u64>();
                (sum + 3 * pixels).saturating_sub(16 * pixels) / (6 * pixels)
            })
            .collect::<Vec<_>>();
        assert_eq!(shown, named, "{name}");
    }
    std::fs::remove_dir_all(&directory).ok();
}

fn decoded_left(path: &Path, sample_rate: u32) -> Vec<f32> {
    let mut audio = alpha2_native::NativeAudioDecoder::open(path, sample_rate).expect("open audio");
    let cancel = CancelToken::default();
    let mut left = Vec::new();
    loop {
        match audio.decode_next(&cancel).expect("decode audio") {
            alpha2_media::DecodeEvent::Audio(block) => left.extend_from_slice(&block.channels[0]),
            alpha2_media::DecodeEvent::EndOfStream => return left,
            _ => {}
        }
    }
}

fn swell_project(sample_rate: u32, time_map: &Value, source_end: i64) -> Value {
    let seconds = alpha2_time::TICKS_PER_SECOND;
    let white = json!({"red": 1, "green": 1, "blue": 1, "alpha": 1});
    json!({
        "schema_version": 1, "id": "reverse-audio", "name": "Reverse audio",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1}, "sample_rate": sample_rate},
        "sources": [
            {"id": "white", "kind": "generated",
             "generator": {"type": "fill", "paint": {"type": "solid", "color": white}}},
            {"id": "swell", "locator": "fixture://swell", "kind": "audio"}
        ],
        "timeline": {"tracks": [
            {"id": "video", "name": "Video", "kind": "video", "clips": [{
                "id": "picture", "source_id": "white",
                "timeline_range": {"start": 0, "end": 2 * seconds},
                "source_range": {"start": 0, "end": 2 * seconds}
            }]},
            {"id": "audio", "name": "Audio", "kind": "audio", "clips": [{
                "id": "sound", "source_id": "swell",
                "timeline_range": {"start": 0, "end": 2 * seconds},
                "source_range": {"start": 0, "end": source_end},
                "time_map": time_map
            }]}
        ]}
    })
}

/// 440 Hz rising linearly from silence to -6 dBFS.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn swell(sample_rate: u32, seconds: usize) -> Vec<f32> {
    let length = sample_rate as usize * seconds;
    (0..length)
        .map(|index| {
            let progress = index as f64 / length as f64;
            (0.5 * progress
                * (std::f64::consts::TAU * 440.0 * index as f64 / f64::from(sample_rate)).sin())
                as f32
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn quarter_second_levels(samples: &[f32], sample_rate: u32) -> Vec<f64> {
    samples
        .chunks(sample_rate as usize / 4)
        .take(8)
        .map(|chunk| {
            (chunk
                .iter()
                .map(|value| f64::from(*value).powi(2))
                .sum::<f64>()
                / chunk.len() as f64)
                .sqrt()
        })
        .collect()
}

#[test]
fn reversed_and_looped_sound_exports_as_mapped() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("reverse-audio");
    let sample_rate = 48_000_u32;
    let tone_path = directory.join("swell.wav");
    write_float_wav(&tone_path, sample_rate, &swell(sample_rate, 2));
    let seconds = alpha2_time::TICKS_PER_SECOND;
    let export = |time_map: Value, source_end: i64| {
        let project = swell_project(sample_rate, &time_map, source_end);
        let output = directory.join(format!(
            "{}-{source_end}.mp4",
            time_map["type"].as_str().expect("type")
        ));
        let mut host = create_host(VideoDecodePolicy::Software).expect("host");
        host.export(
            crate::tests::request_project(&project),
            &crate::tests::sources([("swell".to_owned(), tone_path.clone())]),
            &HashMap::new(),
            Vec::new(),
            0,
            2 * seconds,
            RateRequest { num: 30, den: 1 },
            true,
            crate::protocol::ResolvedFormat {
                container: alpha2_media::Container::Mp4,
                video: NativeVideoCodec::Mpeg4Part2,
                audio: NativeAudioCodec::Aac,
                pixels: alpha2_media::PixelLayout::YUV420P,
            },
            None,
            VideoQualityRequest::Level(QualityLevel::High),
            AudioQualityRequest::Level(QualityLevel::VeryHigh),
            None,
            &output,
            &mut |_| Ok(()),
        )
        .expect("export");
        decoded_left(&output, sample_rate)
    };
    let levels = |samples: &[f32]| quarter_second_levels(samples, sample_rate);
    let forward = levels(&export(json!({"type": "forward"}), 2 * seconds));
    let reverse = levels(&export(json!({"type": "reverse"}), 2 * seconds));
    for quarter in 0..8 {
        assert!(
            (reverse[quarter] - forward[7 - quarter]).abs() < forward[7 - quarter] * 0.05,
            "quarter {quarter}: reversed {reverse:?} against forward {forward:?}"
        );
    }
    assert!(reverse[0] > reverse[7] * 4.0, "{reverse:?}");
    let looped = levels(&export(
        json!({"type": "loop", "mode": "repeat"}),
        seconds / 2,
    ));
    for quarter in 0..8 {
        let expected = if quarter % 2 == 0 {
            forward[0]
        } else {
            forward[1]
        };
        assert!(
            (looped[quarter] - expected).abs() < expected * 0.05,
            "quarter {quarter}: looped {looped:?} against {forward:?}"
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

/// The mix's windows hold no readahead, and a newly opened source's first read does not count as
/// moving backward.
#[test]
fn a_fast_reversed_clip_exports_from_the_media_its_needs_name() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("fast-reverse-audio");
    let sample_rate = 48_000_u32;
    let tone_path = directory.join("swell.wav");
    write_float_wav(&tone_path, sample_rate, &swell(sample_rate, 8));
    let seconds = alpha2_time::TICKS_PER_SECOND;
    let project = swell_project(sample_rate, &json!({"type": "reverse"}), 8 * seconds);
    let output = directory.join("reverse-4x.mp4");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    host.export(
        crate::tests::request_project(&project),
        &crate::tests::sources([("swell".to_owned(), tone_path)]),
        &HashMap::new(),
        Vec::new(),
        0,
        2 * seconds,
        RateRequest { num: 30, den: 1 },
        true,
        crate::protocol::ResolvedFormat {
            container: alpha2_media::Container::Mp4,
            video: NativeVideoCodec::Mpeg4Part2,
            audio: NativeAudioCodec::Aac,
            pixels: alpha2_media::PixelLayout::YUV420P,
        },
        None,
        VideoQualityRequest::Level(QualityLevel::High),
        AudioQualityRequest::Level(QualityLevel::VeryHigh),
        None,
        &output,
        &mut |_| Ok(()),
    )
    .expect("export");
    let levels = quarter_second_levels(&decoded_left(&output, sample_rate), sample_rate);
    assert!(levels[0] > levels[7] * 4.0, "{levels:?}");
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn text_exports_with_the_requested_fonts() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("captions");
    let second = alpha2_time::TICKS_PER_SECOND;
    let black = json!({"red": 0, "green": 0, "blue": 0, "alpha": 1});
    let style =
        json!({"font_size": 0.2, "position": {"x": 0.5, "y": 0.5}, "anchor": {"x": 0.5, "y": 0.5}});
    let range = json!({"start": 0, "end": second});
    let project = |text_track: Value| {
        json!({
            "schema_version": 1, "id": "captions", "name": "Captions",
            "settings": {"width": 160, "height": 96, "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
            "sources": [
                {"id": "black", "kind": "generated",
                 "generator": {"type": "fill", "paint": {"type": "solid", "color": black}}},
                {"id": "title", "kind": "generated",
                 "generator": {"type": "text", "text": "Hello", "style": style}}
            ],
            "timeline": {"tracks": [
                {"id": "video", "name": "Video", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "black", "timeline_range": range, "source_range": range
                }]},
                text_track
            ]}
        })
    };
    let captions = project(
        json!({"id": "subs", "name": "Subtitles", "kind": "caption", "captions": {
            "style": style,
            "cues": [{"timeline_range": range, "text": "Hello"}]
        }}),
    );
    let titles = project(
        json!({"id": "titles", "name": "Titles", "kind": "video", "clips": [{
            "id": "title-clip", "source_id": "title", "timeline_range": range, "source_range": range
        }]}),
    );
    let export = |host: &mut crate::host::Host, project: &Value, name: &str| {
        host.export(
            crate::tests::request_project(&project),
            &HashMap::new(),
            &HashMap::new(),
            Vec::new(),
            0,
            second / 10,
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
            directory.join(name),
            &mut |_| Ok(()),
        )
    };
    for (name, project) in [("captions", &captions), ("titles", &titles)] {
        let mut host = create_host(VideoDecodePolicy::Software).expect("host");
        let error = export(&mut host, project, &format!("{name}-no-fonts.mp4"))
            .expect_err("text needs fonts");
        assert!(error.message.contains("no fonts"), "{name}: {error}");

        host.set_fonts(&[corpus("../fonts/Alpha2Fixture.ttf")])
            .expect("the fixture font");
        let output = directory.join(format!("{name}.mp4"));
        export(&mut host, project, &format!("{name}.mp4")).expect("export");
        let frames = decoded_luma(&output);
        let luma = &frames[0];
        let at = |x: usize, y: usize| luma[y * 160 + x];
        assert!(
            (40..56).any(|y| (50..110).any(|x| at(x, y) > 180)),
            "{name}: no text"
        );
        assert!(at(2, 2) < 24, "{name}: {}", at(2, 2));
        assert!(
            host.set_fonts(&[corpus("long-gop.mp4")]).is_err(),
            "a video is not a font"
        );
    }
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_font_collection_registers_every_face() {
    let _gpu = gpu_test_lock();
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let files = host
        .set_fonts(&[
            corpus("../fonts/Alpha2Fixture.ttf"),
            corpus("../fonts/Alpha2FixturePair.ttc"),
        ])
        .expect("the fixture fonts");
    assert_eq!(files.len(), 2);
    assert_eq!(
        host.texts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .font_count(),
        3
    );
}

#[test]
fn audio_window_rejects_unreported_internal_gaps_and_overlaps() {
    use crate::audio::append_audio_block;
    use alpha2_media::AudioBlock;
    for start_sample in [2, 4] {
        let mut window = AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::MONO,
            channels: vec![vec![1.0; 3]],
        };
        let next = AudioBlock {
            start_sample,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::MONO,
            channels: vec![vec![1.0; 3]],
        };
        assert!(append_audio_block(&mut window, next).is_err());
        assert_eq!(window.channels[0].len(), 3);
    }
}

#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::used_underscore_binding
)]
fn hdr_sources_decode_and_tone_map_or_are_refused_in_words() {
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let size = RenderSize::new(64, 48).expect("size");
    let tone = alpha2_render::ColorPolicy::ToneMapHdr(alpha2_render::hdr::HdrToneMap::default());
    for (name, transfer) in [
        ("hdr-pq.mp4", alpha2_media::TransferFunction::Pq),
        ("hdr-hlg.mp4", alpha2_media::TransferFunction::Hlg),
    ] {
        let mut decoder = alpha2_native::NativeDecoder::open(corpus(name))
            .unwrap_or_else(|error| panic!("{name} opens: {error:?}"));
        let cancel = CancelToken::default();
        let frame = loop {
            match decoder.decode_next(&cancel).expect("decode") {
                alpha2_media::DecodeEvent::Video(frame) => break frame,
                alpha2_media::DecodeEvent::EndOfStream => panic!("{name}: no frame"),
                _ => {}
            }
        };
        let color = frame.color.expect("tagged");
        assert_eq!(color.transfer, transfer, "{name}");
        assert_eq!(
            color.primaries,
            alpha2_media::ColorPrimaries::Bt2020,
            "{name}"
        );
        let refused = crate::frames::upload_frame(
            &renderer,
            size.into(),
            alpha2_render::ColorPolicy::RejectHdr,
            &frame,
        )
        .err()
        .unwrap_or_else(|| panic!("{name}: refused"));
        assert!(refused.message.contains("refuses HDR"), "{refused}");
        assert_eq!(HostError::from(refused).code, "INVALID_INPUT", "{name}");
        let upload = crate::frames::upload_frame(&renderer, size.into(), tone, &frame)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert!(renderer.submit_pending_source(upload.texture.pending.as_ref().expect("pending")));
        let pixels = renderer
            .read_rgba8(&upload.texture._texture)
            .expect("readback");
        for x in [0_usize, 31, 63] {
            // Row 0 is Y = 64 + 876*x/63, Cb = Cr = 512.
            let code = 64.0 + (876.0 * x as f32 / 63.0).floor();
            let (linear, _) = alpha2_render::convert_yuv_to_linear_rgba(
                alpha2_render::YuvSample {
                    y: code / 1023.0,
                    u: 512.0 / 1023.0,
                    v: 512.0 / 1023.0,
                    alpha: 1.0,
                },
                10,
                Some(color),
                tone,
            )
            .expect("reference");
            let expected = srgb_encoded([linear[0], linear[1], linear[2]])
                .map(|value| (value * 255.0).round() as u8);
            let pixel = &pixels[x * 4..x * 4 + 3];
            for channel in 0..3 {
                assert!(
                    pixel[channel].abs_diff(expected[channel]) <= 2,
                    "{name} x {x} channel {channel}: {pixel:?} != {expected:?}"
                );
            }
        }
    }
}

/// A BT.2020 SDR file (`bt2020-10` transfer) decodes as SDR and converts to BT.709 primaries
/// without a tone map; BT.2020 green, outside BT.709's gamut, clips to green.
#[test]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn a_bt2020_sdr_source_converts_into_bt709_primaries_without_a_tone_map() {
    let name = "bt2020-sdr.mkv";
    let mut decoder = alpha2_native::NativeDecoder::open(corpus(name))
        .unwrap_or_else(|error| panic!("{name} opens: {error:?}"));
    let cancel = CancelToken::default();
    let frame = loop {
        match decoder.decode_next(&cancel).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => break frame,
            alpha2_media::DecodeEvent::EndOfStream => panic!("{name}: no frame"),
            _ => {}
        }
    };
    let color = frame.color.expect("tagged");
    assert_eq!(
        color,
        alpha2_media::ColorMetadata {
            primaries: alpha2_media::ColorPrimaries::Bt2020,
            transfer: alpha2_media::TransferFunction::Bt709,
            matrix: alpha2_media::ColorMatrix::Bt2020Ncl,
            range: alpha2_media::ColorRange::Limited,
            dynamic_range: alpha2_media::DynamicRange::Sdr,
        }
    );
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let sdr = alpha2_render::ColorPolicy::RejectHdr;
    let pixels = uploaded_first_frame(&renderer, name, sdr);
    let reference = |codes: [f32; 3], color| {
        let (linear, diagnostics) = alpha2_render::convert_yuv_to_linear_rgba(
            alpha2_render::YuvSample {
                y: codes[0] / 1023.0,
                u: codes[1] / 1023.0,
                v: codes[2] / 1023.0,
                alpha: 1.0,
            },
            10,
            Some(color),
            sdr,
        )
        .expect("SDR");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        srgb_encoded([linear[0], linear[1], linear[2]]).map(|value| (value * 255.0).round() as u8)
    };
    let as_bt709 = alpha2_media::ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt709,
        ..color
    };
    // The middle of each 32x24 block and its codes (`tests/corpus/generate/media.sh`).
    for (label, (x, y), codes) in [
        ("gray", (16_usize, 12_usize), [470.0, 512.0, 512.0]),
        ("muted green", (48, 12), [520.0, 470.0, 440.0]),
        ("BT.2020 green", (16, 36), [658.0, 189.0, 100.0]),
        ("skin", (48, 36), [600.0, 430.0, 600.0]),
    ] {
        let pixel = &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        let expected = reference(codes, color);
        for channel in 0..3 {
            assert!(
                pixel[channel].abs_diff(expected[channel]) <= 1,
                "{label} channel {channel}: {pixel:?} != {expected:?}"
            );
        }
        assert_eq!(pixel[3], 255, "{label}");
        let unconverted = reference(codes, as_bt709);
        match label {
            "gray" => {
                assert_eq!(expected, unconverted, "a gray is a gray in both gamuts");
                assert!(pixel[0] == pixel[1] && pixel[1] == pixel[2], "{pixel:?}");
            }
            "BT.2020 green" => assert_eq!(
                [pixel[0], pixel[2]],
                [0, 0],
                "{pixel:?}: outside BT.709, red and blue clip"
            ),
            _ => assert!(
                (0..3).any(|channel| pixel[channel].abs_diff(unconverted[channel]) > 8),
                "{label}: {pixel:?} is the BT.709 reading {unconverted:?}"
            ),
        }
    }
}

fn srgb_encoded(linear: [f32; 3]) -> [f32; 3] {
    linear.map(|value| {
        let value = value.clamp(0.0, 1.0);
        if value <= 0.003_130_8 {
            12.92 * value
        } else {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        }
    })
}

/// Read back as stored: sRGB-encoded, premultiplied RGBA.
#[allow(clippy::used_underscore_binding)]
fn uploaded_first_frame(
    renderer: &alpha2_render::Renderer,
    name: &str,
    policy: alpha2_render::ColorPolicy,
) -> Vec<u8> {
    let mut decoder = alpha2_native::NativeDecoder::open(corpus(name))
        .unwrap_or_else(|error| panic!("{name} opens: {error:?}"));
    let cancel = CancelToken::default();
    let frame = loop {
        match decoder.decode_next(&cancel).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => break frame,
            alpha2_media::DecodeEvent::EndOfStream => panic!("{name}: no frame"),
            _ => {}
        }
    };
    let upload = crate::frames::upload_frame(
        renderer,
        RenderSize::new(64, 48).expect("size").into(),
        policy,
        &frame,
    )
    .unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(renderer.submit_pending_source(upload.texture.pending.as_ref().expect("pending")));
    renderer
        .read_rgba8(&upload.texture._texture)
        .expect("readback")
}

/// `ProRes` 422 declares no chroma siting; its chroma reads co-sited with even luma columns, as
/// `ProRes` exports pack it.
#[allow(clippy::used_underscore_binding)]
#[test]
fn unsited_prores_422_reads_its_chroma_as_left() {
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let mut decoder = alpha2_native::NativeDecoder::open(corpus("prores-422-unsited.mov"))
        .expect("the clip opens");
    let cancel = CancelToken::default();
    let frame = loop {
        match decoder.decode_next(&cancel).expect("decode") {
            alpha2_media::DecodeEvent::Video(frame) => break frame,
            alpha2_media::DecodeEvent::EndOfStream => panic!("no frame"),
            _ => {}
        }
    };
    assert_eq!(
        frame.pixel_format,
        alpha2_media::PixelFormat::Yuv(alpha2_media::YuvFormat::planar(1, 0, 10))
    );
    assert_eq!(
        frame.chroma_location,
        alpha2_media::ChromaLocation::Unspecified
    );
    let drawn = |siting| {
        let mut sited = frame.clone();
        sited.chroma_location = siting;
        let upload = crate::frames::upload_frame(
            &renderer,
            RenderSize::new(64, 48).expect("size").into(),
            alpha2_render::ColorPolicy::RejectHdr,
            &sited,
        )
        .expect("the frame uploads");
        assert!(renderer.submit_pending_source(upload.texture.pending.as_ref().expect("pending")));
        renderer
            .read_rgba8(&upload.texture._texture)
            .expect("readback")
    };
    let unsited = drawn(alpha2_media::ChromaLocation::Unspecified);
    assert_eq!(unsited, drawn(alpha2_media::ChromaLocation::Left));
    assert_ne!(unsited, drawn(alpha2_media::ChromaLocation::Center));
}

#[allow(clippy::used_underscore_binding)]
#[test]
fn a_small_layer_stores_a_small_picture() {
    use alpha2_engine::FrameProvider as _;

    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let cpu_renderer = alpha2_render::CpuRenderer::new(2);
    let source = SourceId::new("video-source").expect("source ID");
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("h264-long-gop.mp4"))]);
    let size = RenderSize::new(640, 480).expect("size");
    for (scale, stored) in [(0.1, [160, 120]), (0.3, [640, 480])] {
        let mut project: Value = serde_json::from_str(include_str!(
            "../../../../tests/cases/host-video-export-project.json"
        ))
        .expect("video export project");
        project["settings"]["width"] = json!(size.width);
        project["settings"]["height"] = json!(size.height);
        project["timeline"]["tracks"][0]["clips"][0]["visual"] =
            json!({"scale": {"mode": "constant", "value": {"x": scale, "y": scale}}});
        let project = Project::from_json(&project.to_string()).expect("project");
        let snapshot = alpha2_engine::EngineProject::new(project.clone()).expect("snapshot");
        let needs = snapshot.frame_needs(MediaTime::ZERO).expect("needs");
        let decode = || {
            ExportDecodeState::new(&project, &crate::tests::locations(&assets))
                .expect("decode state")
                .decode_job(
                    DecodeJob {
                        generation: 0,
                        index: 0,
                        time: MediaTime::ZERO,
                        needs: needs.clone(),
                        reverse_runs: HashMap::new(),
                    },
                    &CancelToken::default(),
                )
                .expect("decodes")
        };
        let scope = crate::frames::next_cache_scope();
        let mut frames = crate::frames::NativeGpuFrames::new(size, scope);
        frames.reductions = snapshot.source_reductions().clone();
        frames.install(&renderer, decode()).expect("installs");
        let picture = &frames
            .frames
            .get(&source, MediaTime::ZERO)
            .expect("installed")
            .texture
            ._texture;
        assert_eq!(
            [picture.size().width, picture.size().height],
            stored,
            "scale {scale}"
        );
        let mut frames = crate::cpu_frames::NativeCpuFrames::new(size, scope);
        frames.reductions = snapshot.source_reductions().clone();
        frames.install(&cpu_renderer, decode()).expect("installs");
        let picture = frames
            .texture_for(&source, MediaTime::ZERO)
            .and_then(alpha2_render::SourceView::cpu_source)
            .expect("installed")
            .settled(&cpu_renderer);
        let texels = u64::from(stored[0] * stored[1]) * 8;
        let held = picture.retained_bytes();
        assert!(
            held >= texels && held <= texels / 4 * 5,
            "scale {scale}: {held} bytes for {texels}"
        );
    }
}

/// PQ BT.2020 with alpha is a layout the renderer does not sample; it must still tone-map like the
/// opaque picture and keep its alpha.
#[allow(clippy::used_underscore_binding)]
#[test]
fn a_frame_the_renderer_cannot_sample_is_tone_mapped_and_keeps_its_alpha() {
    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let tone = alpha2_render::ColorPolicy::ToneMapHdr(alpha2_render::hdr::HdrToneMap::default());
    let alpha = uploaded_first_frame(&renderer, "prores-pq-alpha.mov", tone);
    let opaque = uploaded_first_frame(&renderer, "prores-pq-opaque.mov", tone);
    for (index, (pixel, reference)) in alpha
        .as_chunks::<4>()
        .0
        .iter()
        .zip(opaque.as_chunks::<4>().0)
        .enumerate()
    {
        let (x, y) = (index % 64, index / 64);
        // Columns 31 and 32 straddle the half-alpha edge, which the bilinear filter blends.
        if y >= 32 && x < 31 {
            assert!(
                pixel[3].abs_diff(128) <= 1,
                "half alpha at ({x}, {y}): {pixel:?}"
            );
            for channel in 0..3 {
                let halved = (f32::from(reference[channel]) * 512.0 / 1023.0).round();
                assert!(
                    (f32::from(pixel[channel]) - halved).abs() <= 2.0,
                    "({x}, {y}) channel {channel}: {pixel:?} against half of {reference:?}"
                );
            }
        } else if y < 31 || x > 32 {
            for channel in 0..4 {
                assert!(
                    pixel[channel].abs_diff(reference[channel]) <= 1,
                    "({x}, {y}) channel {channel}: {pixel:?} against {reference:?}"
                );
            }
        }
    }
}

/// A declared color wins over the stream's tags on both the decode pool and the upload path.
#[allow(clippy::used_underscore_binding)]
#[test]
fn a_declared_color_wins_on_the_native_frame_paths() {
    let declared = alpha2_media::ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt2020,
        transfer: alpha2_media::TransferFunction::Pq,
        matrix: alpha2_media::ColorMatrix::Bt2020Ncl,
        range: alpha2_media::ColorRange::Limited,
        dynamic_range: alpha2_media::DynamicRange::Hdr,
    };
    let mut project: Value = serde_json::from_str(include_str!(
        "../../../../tests/cases/host-video-export-project.json"
    ))
    .expect("video export project");
    project["settings"]["color"] = json!({"hdr": "tone_map", "hdr_peak_nits": 1000});
    project["sources"][0]["color_metadata"] = serde_json::to_value(declared).expect("color");
    let project = Project::from_json(&project.to_string()).expect("project");
    let source = SourceId::new("video-source").expect("source ID");
    let need = FrameNeed {
        reader: None,
        clip_id: ClipId::new("video-clip").expect("clip ID"),
        source_id: source.clone(),
        media_time: MediaTime::ZERO,
        following: false,
        reduction: 1,
        covers: false,
    };
    let assets = HashMap::from([(source.as_str().to_owned(), corpus("hdr-pq-untagged.mp4"))]);
    let mut state =
        ExportDecodeState::new(&project, &crate::tests::locations(&assets)).expect("decode state");
    let decoded = state
        .decode_need(&need, &CancelToken::default())
        .expect("decodes")
        .expect("a video frame");
    assert_eq!(decoded.frame.metadata().color, Some(declared));

    let _gpu = gpu_test_lock();
    let gpu = pollster::block_on(alpha2_gpu::GpuContext::request_product()).expect("a GPU device");
    let renderer = alpha2_render::Renderer::new(gpu);
    let size = RenderSize::new(64, 48).expect("size");
    let mut frames = crate::frames::NativeFrames::new(
        size,
        crate::frames::next_cache_scope(),
        &project,
        &crate::tests::locations(&assets),
        std::sync::Arc::default(),
        CancelToken::default(),
    )
    .expect("frames");
    frames
        .supply(&renderer, std::slice::from_ref(&need))
        .expect("supplies");
    let uploaded = Arc::clone(
        &frames
            .frames
            .get(&source, MediaTime::ZERO)
            .expect("installed")
            .texture,
    );
    assert!(renderer.submit_pending_source(uploaded.pending.as_ref().expect("pending")));
    let pixels = renderer.read_rgba8(&uploaded._texture).expect("readback");
    let tone = alpha2_render::ColorPolicy::ToneMapHdr(alpha2_render::hdr::HdrToneMap::default());
    assert_eq!(
        pixels,
        uploaded_first_frame(&renderer, "hdr-pq.mp4", tone),
        "the untagged stream declared PQ is shown as the tagged one"
    );
}

fn tinted_still_project() -> Value {
    let mut project = still_project([0.0, 0.0, 0.0], "auto");
    project["compositions"] = json!([{
        "id": "look",
        "nodes": [
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "effect", "op": {"type": "effect", "input": "clip",
                "effect": {"id": "test.tint", "version": 1}}}
        ],
        "output": "effect"
    }]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "look"});
    project
}

fn export_tinted(host: &mut Host, effects: &Value, output: &Path) -> Result<Value, HostError> {
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "tinted",
            "project": tinted_still_project(),
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png")},
            "effects": effects,
            "startTicks": 0,
            "endTicks": 3 * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": output,
        })
        .to_string(),
    )
    .expect("request");
    host.handle(request, &mut |_| Ok(()))
}

fn tint(body: &str) -> Value {
    json!({"id": "test.tint", "version": 1, "kind": "effect", "wgslBody": body})
}

const RED_ONLY: &str =
    "fn effect(uv: vec2f, src: vec4f) -> vec4f { return vec4f(src.r, 0.0, 0.0, src.a); }";

const GREEN_ONLY: &str =
    "fn effect(uv: vec2f, src: vec4f) -> vec4f { return vec4f(0.0, src.g, 0.0, src.a); }";

fn export_look(
    host: &mut Host,
    nodes: &Value,
    output: &str,
    effects: &Value,
    path: &Path,
) -> Result<Value, HostError> {
    let mut project = still_project([0.0, 0.0, 0.0], "auto");
    project["sources"] = json!([
        {"id": "image", "locator": "fixture://image", "kind": "image"},
        {"id": "white", "kind": "generated", "generator": {"type": "fill", "paint": {"type": "solid",
            "color": {"red": 1, "green": 1, "blue": 1, "alpha": 1}}}}
    ]);
    project["timeline"]["tracks"][0]["clips"][0]["source_id"] = json!("white");
    project["compositions"] = json!([{"id": "look", "nodes": nodes, "output": output}]);
    project["timeline"]["tracks"][0]["clips"][0]["composition"] = json!({"id": "look"});
    let request = parse_request(
        &json!({
            "protocolVersion": 2,
            "operation": "export",
            "requestId": "look",
            "project": project,
            "assets": {"image": Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/parity-image.png")},
            "effects": effects,
            "startTicks": 0,
            "endTicks": 3 * 4_000,
            "frameRate": {"num": 30, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "output": path,
        })
        .to_string(),
    )
    .expect("request");
    host.handle(request, &mut |_| Ok(()))
}

#[test]
fn an_export_draws_an_image_through_a_named_input() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("named-input");
    let bytes = |name: &str| sha256_hex(&directory.join(name));
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let effects = json!([
        {"id": "test.multiply-map", "version": 1, "kind": "effect", "inputs": [{"name": "map"}],
         "wgslBody": "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src * sample_map(uv); }"},
        {"id": "test.same", "version": 1, "kind": "effect",
         "wgslBody": "fn effect(uv: vec2f, src: vec4f) -> vec4f { return src; }"}
    ]);
    export_look(
        &mut host,
        &json!([
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "map", "op": {"type": "media", "source_id": "image"}},
            {"id": "fx", "op": {"type": "effect", "input": "clip", "inputs": {"map": "map"},
                "effect": {"id": "test.multiply-map", "version": 1}}}
        ]),
        "fx",
        &effects,
        &directory.join("named.mp4"),
    )
    .expect("an image through a named input exports");
    export_look(
        &mut host,
        &json!([
            {"id": "image", "op": {"type": "media", "source_id": "image"}},
            {"id": "fx", "op": {"type": "effect", "input": "image",
                "effect": {"id": "test.same", "version": 1}}}
        ]),
        "fx",
        &effects,
        &directory.join("direct.mp4"),
    )
    .expect("the image through an effect exports");
    export_look(
        &mut host,
        &json!([{"id": "clip", "op": {"type": "clip"}}]),
        "clip",
        &effects,
        &directory.join("white.mp4"),
    )
    .expect("the white clip exports");
    assert_eq!(bytes("named.mp4"), bytes("direct.mp4"));
    assert_ne!(bytes("named.mp4"), bytes("white.mp4"));
}

/// A resident host must register each request's runtime effect definitions, not only the first
/// definition of an (id, version).
#[test]
fn each_export_renders_the_runtime_effects_its_own_request_defines() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("runtime-effects");
    let bytes = |name: &str| sha256_hex(&directory.join(name));
    let mut fresh = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    export_tinted(
        &mut fresh,
        &json!([tint(GREEN_ONLY)]),
        &directory.join("fresh.mp4"),
    )
    .expect("fresh export");
    drop(fresh);

    let mut warm = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    export_tinted(
        &mut warm,
        &json!([tint(RED_ONLY)]),
        &directory.join("red.mp4"),
    )
    .expect("first body");
    export_tinted(
        &mut warm,
        &json!([tint(GREEN_ONLY)]),
        &directory.join("green.mp4"),
    )
    .expect("edited body");
    assert_ne!(bytes("red.mp4"), bytes("green.mp4"));
    assert_eq!(
        bytes("fresh.mp4"),
        bytes("green.mp4"),
        "a warm host rendered another request's definition"
    );

    let error = export_tinted(&mut warm, &json!([]), &directory.join("none.mp4"))
        .expect_err("an effect this request does not define");
    assert!(
        error.message.contains("unregistered effect test.tint@1"),
        "{}",
        error.message
    );

    let error = export_tinted(
        &mut warm,
        &json!([tint(
            "fn effect(uv: vec2f, src: vec4f) -> vec4f { return nonsense; }"
        )]),
        &directory.join("broken.mp4"),
    )
    .expect_err("a body that does not compile");
    assert!(
        error.message.contains("registration failed"),
        "{}",
        error.message
    );
    export_tinted(
        &mut warm,
        &json!([tint(GREEN_ONLY)]),
        &directory.join("fixed.mp4"),
    )
    .expect("the fixed body registers");
    assert_eq!(bytes("fresh.mp4"), bytes("fixed.mp4"));

    // A definition that differs only in its named inputs is another definition.
    let mut with_input = tint(GREEN_ONLY);
    with_input["inputs"] = json!([{"name": "map"}]);
    let error = export_tinted(
        &mut warm,
        &json!([with_input]),
        &directory.join("input.mp4"),
    )
    .expect_err("a declared input the node leaves out");
    assert_eq!(error.code, "EFFECT_ERROR", "{}", error.message);
    export_tinted(
        &mut warm,
        &json!([tint(GREEN_ONLY)]),
        &directory.join("again.mp4"),
    )
    .expect("the definition without the input registers again");
    assert_eq!(bytes("fresh.mp4"), bytes("again.mp4"));

    let error = export_tinted(
        &mut warm,
        &json!([tint(RED_ONLY), tint(GREEN_ONLY)]),
        &directory.join("twice.mp4"),
    )
    .expect_err("two definitions of one id@version");
    assert_eq!(error.code, "INVALID_INPUT", "{}", error.message);
    std::fs::remove_dir_all(&directory).ok();
}

#[test]
fn a_refused_runtime_effect_answers_with_the_compilers_reason() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("refused-effect");
    let mut host = create_gpu_test_host(VideoDecodePolicy::Software).expect("host");
    let answers = [
        (
            "fn effect(uv: vec2f, src: vec4f) -> vec4f { return nonsense; }",
            "nonsense",
        ),
        (
            "fn effect(uv: vec2f, src: vec4f) -> vec4f { while (true) { } return src; }",
            "while",
        ),
    ]
    .map(|(body, reason)| {
        let error = export_tinted(
            &mut host,
            &json!([tint(body)]),
            &directory.join("refused.mp4"),
        )
        .expect_err("a body the compiler refuses");
        assert_eq!(error.code, "EFFECT_ERROR", "{}", error.message);
        (error, reason)
    });
    std::fs::remove_dir_all(&directory).ok();
    for (error, reason) in answers {
        assert!(
            !error.message.contains("ShaderDiagnostic"),
            "{}",
            error.message
        );
        assert!(
            error.message.contains(reason),
            "the answer does not name `{reason}`: {}",
            error.message
        );
    }
}

fn export_generated(
    renderer: crate::config::RendererPolicy,
    generator: &Value,
    effects: &Value,
    output: &Path,
) -> Result<Value, HostError> {
    let end = alpha2_time::TICKS_PER_SECOND / 5;
    let request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "generated",
        "project": {
            "schema_version": 1, "id": "generated", "name": "Generated",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 25, "den": 1}, "sample_rate": 48000},
            "sources": [
                {"id": "made", "kind": "generated", "generator": generator},
                {"id": "spare", "kind": "generated", "generator": {"type": "effect",
                    "effect": {"id": "test.halves", "version": 1}}}
            ],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                "id": "clip", "source_id": "made",
                "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}
            }]}]}
        },
        "assets": {},
        "effects": effects,
        "startTicks": 0, "endTicks": end,
        "frameRate": {"num": 25, "den": 1},
        "includeAudio": false,
        "videoCodec": "mpeg4-part2",
        "videoQuality": "very-high",
        "output": output
    });
    let mut host = create_host_with(VideoDecodePolicy::Software, renderer)?;
    host.handle(
        parse_request(&request.to_string()).expect("request"),
        &mut |_| Ok(()),
    )
}

#[test]
fn a_request_defines_a_generator_and_the_cpu_renderer_refuses_it_only_when_drawn() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("generators");
    let halves = json!({"id": "test.halves", "version": 1, "kind": "generator",
        "params": [{"name": "edge", "type": "float", "default": 0.5, "min": 0.0, "max": 1.0,
                    "unit": "normalized"}],
        "wgslBody": "fn generate(uv: vec2f) -> vec4f { let lit = step(uv.x, params.edge); \
                     return vec4f(lit, lit, lit, 1.0); }"});
    let drawn = json!({"type": "effect", "effect": {"id": "test.halves", "version": 1, "params": {
        "edge": {"mode": "constant", "value": {"type": "float", "value": 0.25}}}}});
    let builtin = json!({"type": "effect", "effect": {
        "id": "alpha2.generator.checkerboard", "version": 1, "params": {
            "size": {"mode": "constant", "value": {"type": "float", "value": 0.5}}}}});
    let luma = |name: &str, x: usize, y: usize| {
        let frames = decoded_planes(&directory.join(name));
        assert!(!frames.is_empty(), "{name}");
        frames[0][0][y * 64 + x]
    };
    let (gpu, cpu) = (
        crate::config::RendererPolicy::Gpu,
        crate::config::RendererPolicy::Cpu,
    );

    export_generated(gpu, &drawn, &json!([halves]), &directory.join("host.mp4"))
        .expect("a generator the request defines");
    assert!(luma("host.mp4", 8, 24) > 200, "left of the edge is lit");
    assert!(luma("host.mp4", 40, 24) < 40, "right of the edge is dark");

    for (name, renderer) in [("gpu.mp4", gpu), ("cpu.mp4", cpu)] {
        export_generated(renderer, &builtin, &json!([halves]), &directory.join(name))
            .expect("a built-in generator beside an unused host generator");
        assert!(luma(name, 40, 30) > 200, "{name}: white below and right");
        assert!(luma(name, 24, 30) < 40, "{name}: black below and left");
    }

    let refused = export_generated(
        cpu,
        &drawn,
        &json!([halves]),
        &directory.join("refused.mp4"),
    )
    .expect_err("a host generator drawn on the CPU");
    assert_eq!(refused.code, "EFFECT_ERROR", "{}", refused.message);
    assert!(
        refused.message.contains("test.halves@1"),
        "{}",
        refused.message
    );
    assert!(!directory.join("refused.mp4").exists());

    let undefined = export_generated(gpu, &drawn, &json!([]), &directory.join("undefined.mp4"))
        .expect_err("a generator this request does not define");
    assert!(
        undefined
            .message
            .contains("unregistered effect test.halves@1"),
        "{}",
        undefined.message
    );

    let mut fed = halves.clone();
    fed["inputs"] = json!([{"name": "map"}]);
    let with_inputs = export_generated(gpu, &drawn, &json!([fed]), &directory.join("fed.mp4"))
        .expect_err("a generator that declares an input");
    assert_eq!(with_inputs.code, "EFFECT_ERROR", "{}", with_inputs.message);
    assert!(
        with_inputs.message.contains("registration failed"),
        "{}",
        with_inputs.message
    );
    std::fs::remove_dir_all(&directory).ok();
}

/// A red 10-bit RGB source exports red on both renderers, its codes scaled to full range.
#[test]
fn a_ten_bit_rgb_source_exports_its_colour_on_both_renderers() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("rgb10");
    let end = alpha2_time::TICKS_PER_SECOND / 5;
    for (name, renderer) in [
        ("gpu", crate::config::RendererPolicy::Gpu),
        ("cpu", crate::config::RendererPolicy::Cpu),
    ] {
        let output = directory.join(format!("{name}.mp4"));
        let request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": name,
            "project": {
                "schema_version": 1, "id": "rgb10", "name": "RGB",
                "settings": {"width": 64, "height": 48, "frame_rate": {"num": 25, "den": 1}, "sample_rate": 48000},
                "sources": [{"id": "video", "locator": "asset://video", "kind": "video"}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [{
                    "id": "clip", "source_id": "video",
                    "timeline_range": {"start": 0, "end": end},
                    "source_range": {"start": 0, "end": end}
                }]}]}
            },
            "assets": {"video": corpus("rgb10-bt2020.mkv")},
            "startTicks": 0, "endTicks": end,
            "frameRate": {"num": 25, "den": 1},
            "includeAudio": false,
            "videoCodec": "mpeg4-part2",
            "videoQuality": "very-high",
            "output": output
        });
        let mut host = create_host_with(VideoDecodePolicy::Software, renderer).expect("host");
        host.handle(
            parse_request(&request.to_string()).expect("request"),
            &mut |_| Ok(()),
        )
        .expect("export");
        let frames = decoded_planes(&output);
        assert!(!frames.is_empty(), "{name}");
        for planes in frames {
            let mean = |plane: &Vec<u8>| {
                plane.iter().map(|value| u64::from(*value)).sum::<u64>() / plane.len() as u64
            };
            let (y, u, v) = (mean(&planes[0]), mean(&planes[1]), mean(&planes[2]));
            // BT.709 limited red is Y 63, Cb 102, Cr 240.
            assert!(
                y.abs_diff(63) <= 6 && u.abs_diff(102) <= 6 && v.abs_diff(240) <= 6,
                "{name}: Y {y} Cb {u} Cr {v}"
            );
        }
    }
}

#[test]
fn a_texture_budget_the_gpu_memory_cap_lowers_is_reported_once_per_change() {
    let _lock = gpu_test_lock();
    let host = create_gpu_test_host(VideoDecodePolicy::Software).expect("GPU host");
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = std::sync::Arc::clone(&lines);
    alpha2_os::set_diagnostic_sink(Some(std::sync::Arc::new(move |line: &str| {
        if line.contains("texture budget:") {
            kept.lock().expect("lines").push(line.to_owned());
        }
    })));
    let mib = 1024 * 1024;
    let renderer = host.gpu_renderer();
    renderer.set_gpu_memory_budget(Some(1024 * mib));
    renderer.set_texture_budget_bytes(512 * mib);
    host.response_metadata(0.0);
    host.response_metadata(0.0);
    renderer.set_texture_budget_bytes(64 * mib);
    host.response_metadata(0.0);
    renderer.set_texture_budget_bytes(512 * mib);
    host.response_metadata(0.0);
    alpha2_os::set_diagnostic_sink(None);
    let expected = format!(
        "alpha2-host texture budget: {} bytes requested, held to {}, a quarter of the GPU memory \
         budget",
        512 * mib,
        256 * mib
    );
    assert_eq!(*lines.lock().expect("lines"), [expected.clone(), expected]);
}
