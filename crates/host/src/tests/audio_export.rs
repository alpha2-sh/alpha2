//! Exports without video, and stems.

use super::*;

const RATE: u32 = 48_000;
const SECONDS: i64 = 2;
const END_TICKS: i64 = SECONDS * alpha2_time::TICKS_PER_SECOND;

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "a test tone"
)]
fn tone(hertz: f64, amplitude: f64, seconds: usize) -> Vec<f32> {
    (0..RATE as usize * seconds)
        .map(|index| {
            (amplitude * (std::f64::consts::TAU * hertz * index as f64 / f64::from(RATE)).sin())
                as f32
        })
        .collect()
}

fn stem_project(end_ticks: i64) -> Value {
    let clip = |id: &str, source: &str| {
        json!({
            "id": id, "source_id": source,
            "timeline_range": {"start": 0, "end": end_ticks},
            "source_range": {"start": 0, "end": end_ticks}
        })
    };
    json!({
        "schema_version": 1,
        "id": "stems",
        "name": "Stems",
        "settings": {
            "width": 64, "height": 48,
            "frame_rate": {"num": 30, "den": 1},
            "sample_rate": RATE
        },
        "sources": [
            {"id": "image", "locator": "fixture://image", "kind": "image"},
            {"id": "voice", "locator": "fixture://voice", "kind": "audio"},
            {"id": "music", "locator": "fixture://music", "kind": "audio"}
        ],
        "timeline": {"tracks": [
            {"id": "picture", "name": "Picture", "kind": "video",
             "clips": [clip("image-clip", "image")]},
            {"id": "dialogue", "name": "Dialogue", "kind": "audio",
             "clips": [clip("voice-clip", "voice")],
             "audio": {
                 "gain": {"mode": "constant", "value": 0.75},
                 "pan": {"mode": "constant", "value": -0.25}
             }},
            {"id": "score", "name": "Score", "kind": "audio",
             "clips": [clip("music-clip", "music")],
             "audio": {"output": "bed"}}
        ]},
        "audio": {
            "limiter": null,
            "buses": [{"id": "bed", "gain": {"mode": "constant", "value": 0.5}}]
        }
    })
}

fn stem_assets(directory: &Path, seconds: usize) -> HashMap<String, PathBuf> {
    let voice = directory.join("voice.wav");
    write_float_wav(&voice, RATE, &tone(440.0, 0.4, seconds));
    let music = directory.join("music.wav");
    write_float_wav(&music, RATE, &tone(660.0, 0.3, seconds));
    HashMap::from([
        (
            "image".to_owned(),
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/corpus/cross_topology_parity.png"),
        ),
        ("voice".to_owned(), voice),
        ("music".to_owned(), music),
    ])
}

fn export_request(
    project: &Value,
    assets: &HashMap<String, PathBuf>,
    output: &Path,
    fields: &Value,
) -> Value {
    let mut request = json!({
        "protocolVersion": 2, "operation": "export", "requestId": "audio",
        "project": project, "assets": assets,
        "startTicks": 0, "endTicks": END_TICKS,
        "frameRate": {"num": 30, "den": 1},
        "includeVideo": false,
        "output": output,
    });
    for (name, value) in fields.as_object().expect("fields") {
        request[name] = value.clone();
    }
    request
}

fn parsed(request: &Value) -> crate::protocol::ExportRequest {
    match parse_request(&request.to_string()).expect("a valid request") {
        Request::Export(request) => *request,
        _ => panic!("not an export"),
    }
}

pub(super) fn export_audio(request: &Value) -> Result<Value, HostError> {
    as_a_request(|| {
        crate::audio_export::handle(&parsed(request), VideoDecodePolicy::Software, &mut |_| {
            Ok(())
        })
    })
}

fn as_a_request<T>(body: impl FnOnce() -> T) -> T {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _request =
        crate::termination::terminations().begin_request(&format!("audio-export-test-{id}"));
    body()
}

fn float_wav_planes(path: &Path) -> Vec<Vec<f32>> {
    let bytes = std::fs::read(path).expect("wav");
    assert_eq!(&bytes[0..4], b"RIFF", "{}", path.display());
    assert_eq!(u16::from_le_bytes([bytes[44], bytes[45]]), 3, "IEEE float");
    let channels = usize::from(u16::from_le_bytes([bytes[22], bytes[23]]));
    let mut planes = vec![Vec::new(); channels];
    for (index, sample) in bytes[80..].as_chunks::<4>().0.iter().enumerate() {
        planes[index % channels].push(f32::from_le_bytes(*sample));
    }
    planes
}

fn bits(planes: &[Vec<f32>]) -> Vec<Vec<u32>> {
    planes
        .iter()
        .map(|plane| plane.iter().map(|sample| sample.to_bits()).collect())
        .collect()
}

#[derive(Default)]
struct CapturedAudio {
    planes: Vec<Vec<f32>>,
    finished: bool,
}

impl alpha2_media::AudioBlockSink for CapturedAudio {
    fn write_audio(
        &mut self,
        block: &AudioBlock,
        _: &CancelToken,
    ) -> Result<(), alpha2_media::EncodeError> {
        self.planes.resize(block.channels.len(), Vec::new());
        for (plane, channel) in self.planes.iter_mut().zip(&block.channels) {
            plane.extend_from_slice(channel);
        }
        Ok(())
    }

    fn finish_audio(&mut self, _: &CancelToken) -> Result<(), alpha2_media::EncodeError> {
        self.finished = true;
        Ok(())
    }

    fn abort_audio(&mut self) -> Result<(), alpha2_media::EncodeError> {
        Ok(())
    }
}

fn offline_mix(
    project: &Value,
    assets: &HashMap<String, PathBuf>,
    (start_sample, frames): (i64, usize),
    taps: &[alpha2_engine::AudioTap],
) -> (Vec<Vec<f32>>, Vec<Vec<Vec<f32>>>) {
    let project = Project::from_json(&project.to_string()).expect("project");
    let snapshot = alpha2_engine::EngineProject::new(project.clone()).expect("snapshot");
    let mut sources = crate::audio::windowed_audio_sources(
        &project,
        &crate::tests::locations(assets),
        RATE,
        crate::memory::ByteBudget::exact(64 * 1024 * 1024),
        std::sync::Arc::default(),
    )
    .expect("sources");
    let mut mix = CapturedAudio::default();
    let mut tapped = taps
        .iter()
        .map(|_| CapturedAudio::default())
        .collect::<Vec<_>>();
    let mut tap_sinks = tapped
        .iter_mut()
        .map(|sink| sink as &mut dyn alpha2_media::AudioBlockSink)
        .collect::<Vec<_>>();
    alpha2_host_pipeline::render_project_audio_with_taps(
        &snapshot,
        &alpha2_host_pipeline::ProjectAudioRequest {
            channels: 2,
            start_sample,
            total_frames: frames,
            block_sizes: &[1_000, 333, 4_096],
            taps,
        },
        &mut sources,
        &mut mix,
        &mut tap_sinks,
        &CancelToken::default(),
    )
    .expect("offline mix");
    assert!(mix.finished);
    (
        mix.planes,
        tapped.into_iter().map(|sink| sink.planes).collect(),
    )
}

fn tap(node: &Value, point: &str) -> alpha2_engine::AudioTap {
    serde_json::from_value(json!({ "node": node, "tap": point })).expect("tap")
}

#[test]
fn an_audio_only_wav_is_the_mix() {
    let directory = scratch_directory("audio-only-wav");
    let assets = stem_assets(&directory, 3);
    let project = stem_project(3 * alpha2_time::TICKS_PER_SECOND);
    let output = directory.join("mix.wav");
    let request = export_request(
        &project,
        &assets,
        &output,
        &json!({ "startTicks": 12_001, "endTicks": 183_999 }),
    );
    let result = export_audio(&request).expect("export");
    assert_eq!(result["container"], "wav");
    assert_eq!(result["audioCodec"], "pcm-f32");
    assert_eq!(result["audioEncoder"], Value::Null);
    assert_eq!(result["audioRateControl"], Value::Null);
    assert_eq!(
        result["effectiveRange"],
        json!({ "startTicks": 12_000, "endTicks": 184_000 })
    );
    let frames = 68_800_usize;
    assert_eq!(result["audioFrames"], json!(frames));
    assert_eq!(result["frames"], 0);
    assert_eq!(result["output"], json!(crate::host::written_path(&output)));
    assert_eq!(result["publish"]["method"], "rename-no-replace");
    assert_eq!(result["stems"], json!([]));
    assert!(result["media"]["voice"].is_object(), "{result}");

    let (mix, _) = offline_mix(&project, &assets, (4_800, frames), &[]);
    let written = float_wav_planes(&output);
    assert_eq!(written.len(), 2);
    assert_eq!(bits(&written), bits(&mix));
    assert!(mix[0].iter().any(|sample| sample.abs() > 0.1));

    let mut decoder = alpha2_native::NativeAudioDecoder::open(&output, RATE).expect("open");
    let mut read = vec![Vec::new(); 2];
    while let alpha2_media::DecodeEvent::Audio(block) = decoder
        .decode_next(&CancelToken::default())
        .expect("decode")
    {
        for (plane, channel) in read.iter_mut().zip(&block.channels) {
            plane.extend_from_slice(channel);
        }
    }
    assert_eq!(bits(&read), bits(&mix));
}

fn write_one_channel_wav(path: &Path, mask: u32, samples: &[f32]) {
    const FLOAT_SUBFORMAT: [u8; 16] = [
        3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71,
    ];
    let data = samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect::<Vec<_>>();
    let length = u32::try_from(data.len()).expect("small");
    let bytes = [
        b"RIFF".as_slice(),
        &(60 + length).to_le_bytes(),
        b"WAVEfmt ",
        &40_u32.to_le_bytes(),
        &0xfffe_u16.to_le_bytes(),
        &1_u16.to_le_bytes(),
        &RATE.to_le_bytes(),
        &(RATE * 4).to_le_bytes(),
        &4_u16.to_le_bytes(),
        &32_u16.to_le_bytes(),
        &22_u16.to_le_bytes(),
        &32_u16.to_le_bytes(),
        &mask.to_le_bytes(),
        &FLOAT_SUBFORMAT,
        b"data",
        &length.to_le_bytes(),
        &data,
    ]
    .concat();
    std::fs::write(path, bytes).expect("wav");
}

#[test]
fn a_file_of_one_channel_plays_on_both_sides_unless_the_clip_maps_it() {
    const FRONT_LEFT: u32 = 1;
    let directory = scratch_directory("one-channel");
    let voice = tone(440.0, 0.4, 1);
    let path = directory.join("left.wav");
    write_one_channel_wav(&path, FRONT_LEFT, &voice);
    let end = alpha2_time::TICKS_PER_SECOND;
    for (name, audio, [left, right]) in [
        ("plain", json!({}), [true, true]),
        (
            "mapped",
            json!({"channel_map": {"left": [], "right": [{"channel": 0, "gain": 1.0}]}}),
            [false, true],
        ),
    ] {
        let project = json!({
            "schema_version": 1, "id": "one", "name": "One",
            "settings": {
                "width": 64, "height": 48,
                "frame_rate": {"num": 30, "den": 1}, "sample_rate": RATE
            },
            "sources": [{"id": "voice", "locator": "fixture://voice", "kind": "audio"}],
            "timeline": {"tracks": [{"id": "a", "name": "A", "kind": "audio", "clips": [{
                "id": "clip", "source_id": "voice", "audio": audio,
                "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}
            }]}]},
            "audio": {"limiter": null}
        });
        let output = directory.join(format!("{name}.wav"));
        let assets = HashMap::from([("voice".to_owned(), path.clone())]);
        let request = export_request(&project, &assets, &output, &json!({ "endTicks": end }));
        export_audio(&request).expect("export");
        let expected = [left, right].map(|heard| {
            voice
                .iter()
                .map(|sample| if heard { *sample } else { 0.0 })
                .collect::<Vec<_>>()
        });
        assert!(float_wav_planes(&output) == expected, "{name}");
    }
}

#[test]
fn an_audio_only_export_writes_what_the_video_export_encodes() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("audio-only-as-video");
    let assets = stem_assets(&directory, 3);
    let project = stem_project(3 * alpha2_time::TICKS_PER_SECOND);
    let range = json!({ "startTicks": 30_500, "endTicks": 200_100 });
    let stems = |stem: &str| {
        json!([
            { "node": { "track": "dialogue" }, "output": directory.join(format!("{stem}-dialogue.wav")) },
            { "node": { "bus": "bed" }, "tap": "pre_fader",
              "output": directory.join(format!("{stem}-bed.wav")) }
        ])
    };

    let wav = directory.join("mix.wav");
    let mut audio_only = export_request(&project, &assets, &wav, &range);
    audio_only["stems"] = stems("alone");
    let alone = export_audio(&audio_only).expect("audio-only export");

    let mut with_video = export_request(&project, &assets, &directory.join("video.mp4"), &range);
    with_video["includeVideo"] = json!(true);
    with_video["videoCodec"] = json!("mpeg4-part2");
    with_video["inputPolicy"] = json!("cpu-readback");
    with_video["stems"] = stems("video");
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    crate::host::CAPTURE_ENCODED_AUDIO.with(|captured| *captured.borrow_mut() = Some(Vec::new()));
    let video = host.handle(Request::Export(Box::new(parsed(&with_video))), &mut |_| {
        Ok(())
    });
    let blocks = crate::host::CAPTURE_ENCODED_AUDIO
        .with(|captured| captured.borrow_mut().take())
        .expect("captured");
    let video = video.expect("video export");
    assert_eq!(video["videoPipeline"], "readback");
    assert_eq!(video["effectiveRange"], alone["effectiveRange"]);
    assert_eq!(video["audioFrames"], alone["audioFrames"]);

    let mut encoded = vec![Vec::new(); 2];
    let mut next = 0;
    for block in &blocks {
        assert_eq!(block.start_sample, next);
        next += i64::try_from(block.channels[0].len()).expect("small");
        for (plane, channel) in encoded.iter_mut().zip(&block.channels) {
            plane.extend_from_slice(channel);
        }
    }
    assert_eq!(json!(encoded[0].len()), alone["audioFrames"]);
    assert_eq!(bits(&float_wav_planes(&wav)), bits(&encoded));

    for (index, name) in ["dialogue", "bed"].into_iter().enumerate() {
        let alone_stem = directory.join(format!("alone-{name}.wav"));
        let video_stem = directory.join(format!("video-{name}.wav"));
        assert_eq!(
            std::fs::read(&alone_stem).expect("stem"),
            std::fs::read(&video_stem).expect("stem"),
            "{name}"
        );
        for result in [&alone, &video] {
            let stem = &result["stems"][index];
            assert_eq!(stem["audioCodec"], "pcm-f32", "{stem}");
            assert_eq!(stem["publish"]["method"], "rename-no-replace", "{stem}");
        }
        assert_eq!(
            video["stems"][index]["output"],
            json!(crate::host::written_path(&video_stem))
        );
    }
}

#[test]
fn an_audio_only_export_needs_no_gpu() {
    let directory = scratch_directory("audio-only-no-gpu");
    let assets = stem_assets(&directory, 2);
    let project = stem_project(END_TICKS);
    let output = directory.join("mix.m4a");
    let mut request = export_request(&project, &assets, &output, &json!({}));
    request["requestId"] = json!("no-gpu");
    let mut input = request.to_string();
    input.push('\n');
    let mut serving = Serving::new(VideoDecodePolicy::Software);
    serving.create = no_gpu;
    let (served, written) = serve_input(&mut serving, input.as_bytes(), &|host| {
        assert!(host.is_none(), "an export without video made no host");
        None
    });
    served.expect("serve");
    assert!(serving.device.is_none());
    let answers = answers_of(&written);
    let answer = answers
        .iter()
        .find(|message| message["requestId"] == "no-gpu" && message.get("ok").is_some())
        .unwrap_or_else(|| panic!("no answer in {answers:?}"));
    assert_eq!(answer["ok"], true, "{answer}");
    let result = &answer["result"];
    assert_eq!(result["renderer"], Value::Null);
    assert_eq!(result["adapter"], Value::Null);
    assert_eq!(result["videoPipeline"], Value::Null);
    assert_eq!(result["videoEncoder"], Value::Null);
    assert_eq!(result["videoCodec"], Value::Null);
    assert_eq!(result["frames"], 0);
    assert_eq!(result["audio"], true);
    assert_eq!(result["container"], "mp4");
    assert_eq!(result["audioCodec"], "aac");
    assert_eq!(result["audioEncoder"], "aac");
    assert_eq!(result["audioRateControl"]["bitrate"], 192_000);
    assert_eq!(result["audioFrames"], json!(SECONDS * i64::from(RATE)));
    let finalizing = answers
        .iter()
        .rfind(|message| message["type"] == "progress")
        .expect("progress");
    assert_eq!(finalizing["phase"], "finalizing", "{finalizing}");
    assert_eq!(finalizing["total"], json!(SECONDS * i64::from(RATE)));
    assert!(
        answers
            .iter()
            .any(|message| message["type"] == "progress" && message["phase"] == "samples"),
        "{answers:?}"
    );

    let probed = alpha2_native::probe(&output).expect("probe");
    assert_eq!(probed.streams.len(), 1);
    assert_eq!(probed.selected_video, None);
    assert_eq!(probed.streams[0].codec, "aac");
}

#[test]
fn loudness_normalization_applies_to_an_audio_only_export() {
    let directory = scratch_directory("audio-only-loudness");
    let end_ticks = 6 * alpha2_time::TICKS_PER_SECOND;
    let project = image_and_tone_project(end_ticks, RATE);
    let mut assets = stem_assets(&directory, 1);
    let quiet = directory.join("tone.wav");
    write_float_wav(&quiet, RATE, &tone(1_000.0, 10_f64.powf(-30.0 / 20.0), 6));
    assets.insert("tone".to_owned(), quiet);
    let target = -16.0;
    let output = directory.join("normalized.wav");
    let request = export_request(
        &project,
        &assets,
        &output,
        &json!({ "endTicks": end_ticks, "loudness": { "targetLufs": target } }),
    );
    let result = export_audio(&request).expect("export");
    let loudness = &result["loudness"];
    let measured = loudness["measured"]["integratedLufs"]
        .as_f64()
        .expect("measured");
    assert!((measured + 30.0).abs() < 0.1, "{loudness}");
    let planned = loudness["applied"]["integratedLufs"]
        .as_f64()
        .expect("planned");
    assert!((planned - target).abs() < 1e-9, "{loudness}");
    let mut meter = alpha2_audio::LoudnessMeter::new(RATE, 2).expect("meter");
    let planes = float_wav_planes(&output);
    meter
        .push(&planes.iter().map(Vec::as_slice).collect::<Vec<_>>())
        .expect("stereo");
    let file = meter.report().integrated_lufs.expect("loud enough");
    assert!(
        (file - target).abs() <= 0.1,
        "the file measures {file} LUFS against {target}: {loudness}"
    );
    let reported = loudness["output"]["integratedLufs"]
        .as_f64()
        .expect("the output measured");
    assert!((reported - file).abs() <= 0.05, "{loudness}");
    assert!(result["performance"]["loudnessMs"].as_f64().expect("ms") > 0.0);
}

fn progress_of(
    request: &Value,
    mut each: impl FnMut(&crate::protocol::Progress) -> Result<(), HostError>,
) -> Result<Value, HostError> {
    as_a_request(|| {
        crate::audio_export::handle(
            &parsed(request),
            VideoDecodePolicy::Software,
            &mut |progress| each(&progress),
        )
    })
}

#[test]
fn an_export_reports_progress_while_it_measures_loudness() {
    use crate::protocol::ProgressPhase;
    let directory = scratch_directory("audio-only-loudness-progress");
    let seconds = 5;
    let end_ticks = i64::try_from(seconds).expect("small") * alpha2_time::TICKS_PER_SECOND;
    let assets = stem_assets(&directory, seconds);
    for loudness in [json!({ "targetLufs": -16 }), Value::Null] {
        let request = export_request(
            &stem_project(end_ticks),
            &assets,
            &directory.join("mix.wav"),
            &json!({ "endTicks": end_ticks, "loudness": loudness, "overwrite": true }),
        );
        let mut reports = Vec::new();
        progress_of(&request, |progress| {
            reports.push((progress.phase, progress.completed, progress.total));
            Ok(())
        })
        .expect("export");
        let total = u64::from(RATE) * u64::try_from(seconds).expect("small");
        let of = |phase: ProgressPhase| {
            reports
                .iter()
                .filter(|report| report.0 == phase)
                .map(|report| {
                    assert_eq!(report.2, total, "{reports:?}");
                    report.1
                })
                .collect::<Vec<_>>()
        };
        let (measured, written) = (of(ProgressPhase::Loudness), of(ProgressPhase::Samples));
        assert!(written.len() > 2, "{reports:?}");
        assert!(written.is_sorted_by(|a, b| a < b), "{reports:?}");
        if loudness.is_null() {
            assert!(measured.is_empty(), "{reports:?}");
        } else {
            assert_eq!(measured, written, "{reports:?}");
            assert!(
                reports[..measured.len()]
                    .iter()
                    .all(|report| report.0 == ProgressPhase::Loudness),
                "{reports:?}"
            );
        }
    }
}

#[test]
fn a_cancel_stops_the_loudness_pass() {
    use crate::protocol::ProgressPhase;
    let directory = scratch_directory("audio-only-loudness-cancel");
    let seconds = 5;
    let end_ticks = i64::try_from(seconds).expect("small") * alpha2_time::TICKS_PER_SECOND;
    let assets = stem_assets(&directory, seconds);
    let before = files_in(&directory);
    let request = export_request(
        &stem_project(end_ticks),
        &assets,
        &directory.join("mix.wav"),
        &json!({ "endTicks": end_ticks, "loudness": { "targetLufs": -16 } }),
    );
    let mut reports = Vec::new();
    let error = progress_of(&request, |progress| {
        reports.push(progress.phase);
        Err(HostError::new("CANCELLED", "the client is gone"))
    })
    .expect_err("cancelled");
    assert_eq!(error.code, "CANCELLED", "{error:?}");
    assert_eq!(reports, [ProgressPhase::Loudness]);
    assert_eq!(files_in(&directory), before);
}

#[test]
fn stems_are_the_taps_over_the_range() {
    let directory = scratch_directory("stems-are-taps");
    let assets = stem_assets(&directory, 3);
    let project = stem_project(3 * alpha2_time::TICKS_PER_SECOND);
    let output = directory.join("mix.wav");
    let stems = [
        (json!({ "track": "dialogue" }), "post_fader", "dialogue.wav"),
        (json!({ "bus": "bed" }), "post_fader", "bed.wav"),
        (json!({ "track": "score" }), "post_fader", "score.wav"),
        (
            json!({ "track": "dialogue" }),
            "pre_fader",
            "dialogue-dry.wav",
        ),
    ];
    let request = export_request(
        &project,
        &assets,
        &output,
        &json!({
            "startTicks": 40_000, "endTicks": 280_000,
            "stems": stems.iter().map(|(node, point, name)| json!({
                "node": node, "tap": point, "output": directory.join(name)
            })).collect::<Vec<_>>(),
        }),
    );
    let result = export_audio(&request).expect("export");
    let frames = usize::try_from(result["audioFrames"].as_u64().expect("frames")).expect("small");
    assert_eq!(frames, 96_000);
    let taps = stems
        .iter()
        .map(|(node, point, _)| tap(node, point))
        .collect::<Vec<_>>();
    let (mix, tapped) = offline_mix(&project, &assets, (16_000, frames), &taps);
    assert_eq!(bits(&float_wav_planes(&output)), bits(&mix));
    let mut files = Vec::new();
    for (index, (node, point, name)) in stems.iter().enumerate() {
        let planes = float_wav_planes(&directory.join(name));
        assert_eq!(bits(&planes), bits(&tapped[index]), "{name}");
        assert!(planes[0].iter().any(|sample| sample.abs() > 0.05), "{name}");
        let entry = &result["stems"][index];
        assert_eq!(entry["node"], *node, "{entry}");
        assert_eq!(entry["tap"], *point, "{entry}");
        assert_eq!(
            entry["output"],
            json!(crate::host::written_path(&directory.join(name)))
        );
        assert_eq!(entry["container"], "wav");
        files.push(planes);
    }
    assert_ne!(
        bits(&files[0]),
        bits(&files[3]),
        "the fader shows in a stem"
    );

    for channel in 0..2 {
        for (frame, mixed) in mix[channel].iter().enumerate() {
            let summed = files[0][channel][frame] + files[1][channel][frame];
            assert_eq!(
                summed.to_bits(),
                mixed.to_bits(),
                "channel {channel}, frame {frame}"
            );
        }
    }
}

#[test]
fn a_stem_of_a_bus_is_the_tap_an_extractor_reads() {
    let directory = scratch_directory("stem-is-the-extract-tap");
    let assets = stem_assets(&directory, 3);
    let mut project = stem_project(3 * alpha2_time::TICKS_PER_SECOND);
    let dialogue = &mut project["timeline"]["tracks"][1];
    dialogue["clips"][0]["audio"] = json!({ "pitch_cents": 300 });
    dialogue["audio"]["sends"] = json!([{
        "to": "bed", "tap": "post_fader",
        "gain": {
            "mode": "keyframes",
            "keyframes": [
                {"time": 30_000, "value": 0.1,
                 "interpolation": {"type": "value_bezier", "leave": 0.6, "arrive": -0.4}},
                {"time": 90_007, "value": 0.9,
                 "interpolation": {"type": "steps", "count": 5, "position": "end"}},
                {"time": 150_000, "value": 0.3, "interpolation": {"type": "hold"}}
            ],
            "after": "ping_pong"
        }
    }]);
    let bed = json!({ "bus": "bed" });
    let stem = directory.join("bed.wav");
    let request = export_request(
        &project,
        &assets,
        &directory.join("mix.wav"),
        &json!({
            "startTicks": 40_000, "endTicks": 280_000,
            "stems": [{ "node": bed, "output": stem }],
        }),
    );
    let result = export_audio(&request).expect("export");
    let frames = usize::try_from(result["audioFrames"].as_u64().expect("frames")).expect("small");
    assert_eq!(frames, 96_000);
    let written = float_wav_planes(&stem);

    let model = Project::from_json(&project.to_string()).expect("project");
    let sources = crate::audio::windowed_audio_sources(
        &model,
        &crate::tests::locations(&assets),
        RATE,
        crate::memory::ByteBudget::exact(64 * 1024 * 1024),
        std::sync::Arc::default(),
    )
    .expect("sources");
    let mut supplier = alpha2_host_pipeline::timeline_audio::TimelineAudioSupplier::new(
        alpha2_engine::EngineProject::new(model).expect("snapshot"),
        Some(&tap(&bed, "post_fader")),
        RATE,
        sources,
        CancelToken::default(),
    )
    .expect("supplier");
    let read = supplier
        .block(
            16_000,
            u32::try_from(frames).expect("small"),
            alpha2_engine::extract::AudioChannels::Source,
        )
        .expect("tap read");
    assert_eq!(read.channels(), 2);
    let (left, right) = read.samples.split_at(frames);
    assert_eq!(bits(&written), bits(&[left.to_vec(), right.to_vec()]));

    let changed = |change: &dyn Fn(&mut Value)| {
        let mut project = project.clone();
        change(&mut project["timeline"]["tracks"][1]);
        offline_mix(
            &project,
            &assets,
            (16_000, frames),
            &[tap(&bed, "post_fader")],
        )
        .1
    };
    let unpitched = changed(&|dialogue| dialogue["clips"][0]["audio"] = json!({}));
    assert_ne!(bits(&written), bits(&unpitched[0]), "the clip's pitch");
    let level = changed(&|dialogue| {
        dialogue["audio"]["sends"][0]["gain"] = json!({"mode": "constant", "value": 0.1});
    });
    assert_ne!(bits(&written), bits(&level[0]), "the send's curve");
}

#[test]
fn a_stem_takes_its_own_container_and_codec() {
    let directory = scratch_directory("stem-formats");
    let assets = stem_assets(&directory, 2);
    let project = stem_project(END_TICKS);
    let request = export_request(
        &project,
        &assets,
        &directory.join("mix.m4a"),
        &json!({
            "audioQuality": "low",
            "stems": [
                { "node": { "track": "dialogue" }, "output": directory.join("dialogue.wav"),
                  "audioCodec": "pcm-s16" },
                { "node": { "bus": "bed" }, "output": directory.join("bed.webm") },
                { "node": { "bus": "bed" }, "output": directory.join("bed.m4a"),
                  "audioQuality": { "bitrate": 64_000 } }
            ],
        }),
    );
    let result = export_audio(&request).expect("export");
    assert_eq!(result["audioRateControl"]["level"], "low");
    let stems = result["stems"].as_array().expect("stems");
    assert_eq!(stems[0]["audioCodec"], "pcm-s16");
    assert_eq!(stems[0]["audioRateControl"], Value::Null);
    assert_eq!(stems[1]["container"], "webm");
    assert_eq!(stems[1]["audioCodec"], "opus");
    assert_eq!(stems[1]["audioEncoder"], "libopus");
    assert_eq!(stems[1]["audioRateControl"]["level"], "low", "{}", stems[1]);
    assert_eq!(stems[2]["audioCodec"], "aac");
    assert_eq!(stems[2]["audioRateControl"]["bitrate"], 64_000);
    assert_eq!(stems[2]["audioRateControl"]["level"], Value::Null);
    for name in ["dialogue.wav", "bed.webm", "bed.m4a", "mix.m4a"] {
        let probed = alpha2_native::probe(directory.join(name)).expect("probe");
        assert_eq!(probed.streams.len(), 1, "{name}");
        assert_eq!(probed.selected_video, None, "{name}");
    }
    let sixteen = std::fs::read(directory.join("dialogue.wav")).expect("wav");
    assert_eq!(u16::from_le_bytes([sixteen[20], sixteen[21]]), 1);
    assert_eq!(u16::from_le_bytes([sixteen[34], sixteen[35]]), 16);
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
    names.sort();
    names
}

#[test]
fn a_failed_stem_leaves_no_partial_file_and_fails_the_export() {
    let directory = scratch_directory("stem-fails");
    let assets = stem_assets(&directory, 2);
    let project = stem_project(END_TICKS);
    let before = files_in(&directory);
    let request = |stems: Value| {
        export_request(
            &project,
            &assets,
            &directory.join("mix.wav"),
            &json!({ "stems": stems }),
        )
    };

    let unwritable = export_audio(&request(json!([
        { "node": { "track": "dialogue" }, "output": directory.join("dialogue.wav") },
        { "node": { "bus": "bed" }, "output": directory.join("absent/bed.wav") }
    ])))
    .expect_err("the second stem's folder does not exist");
    assert_eq!(unwritable.code, "IO_ERROR", "{unwritable:?}");
    let failure = unwritable.failure.expect("a failure report");
    assert_eq!(failure["phase"], "prepare", "{failure}");
    assert_eq!(
        failure["diagnostics"]["environment"]["adapter"],
        Value::Null
    );
    assert_eq!(files_in(&directory), before);

    let unknown = export_audio(&request(json!([
        { "node": { "bus": "absent" }, "output": directory.join("absent.wav") }
    ])))
    .expect_err("the project has no such bus");
    assert_eq!(unknown.code, "INVALID_INPUT", "{unknown:?}");
    assert_eq!(
        unknown.message,
        "stems[0].node: the project has no bus absent"
    );
    assert_eq!(files_in(&directory), before);

    std::fs::write(directory.join("bed.wav"), b"kept").expect("a file in the way");
    let existing = export_audio(&request(json!([
        { "node": { "track": "dialogue" }, "output": directory.join("dialogue.wav") },
        { "node": { "bus": "bed" }, "output": directory.join("bed.wav") }
    ])))
    .expect_err("the second stem exists and overwrite is off");
    assert_eq!(existing.code, "IO_ERROR", "{existing:?}");
    assert_eq!(
        std::fs::read(directory.join("bed.wav")).expect("kept"),
        b"kept"
    );
    std::fs::remove_file(directory.join("bed.wav")).expect("remove");
    assert_eq!(files_in(&directory), before);
}

#[test]
#[expect(clippy::too_many_lines, reason = "one row per rule")]
fn stems_and_audio_only_requests_are_checked_before_anything_opens() {
    let request = |fields: Value| {
        let mut request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "r",
            "project": {}, "assets": {}, "startTicks": 0, "endTicks": 1,
            "frameRate": {"num": 30, "den": 1}, "output": "/tmp/alpha2-out.mp4"
        });
        for (name, value) in fields.as_object().expect("fields") {
            request[name] = value.clone();
        }
        request.to_string()
    };
    let refused = |fields: Value| match parse_request(&request(fields)) {
        Err(error) => (error.code, error.message),
        Ok(_) => panic!("accepted"),
    };
    let stem = |output: &str| json!({ "node": { "track": "a" }, "output": output });
    let probe = Path::new("/tmp/alpha2-a.wav").with_file_name("alpha2-a.a2probe2.wav");
    let own_name = format!(
        "stems[1].output: two outputs of the export write one file: /tmp/alpha2-a.a2probe2.wav and /tmp/alpha2-a.wav ({} is a name an output uses for itself)",
        probe.display()
    );
    for (fields, code, message) in [
        (
            json!({ "includeVideo": false, "includeAudio": false }),
            "INVALID_INPUT",
            "includeVideo: false writes the export's audio alone and needs includeAudio: true",
        ),
        (
            json!({ "includeAudio": false, "stems": [stem("/tmp/alpha2-a.wav")] }),
            "INVALID_INPUT",
            "stems are written from the export's audio and need includeAudio: true",
        ),
        (
            json!({ "output": "/tmp/alpha2-out.wav" }),
            "INVALID_INPUT",
            "includeVideo: wav holds sound only; it takes an output without video",
        ),
        (
            json!({ "output": "/tmp/alpha2-out.m4a" }),
            "INVALID_INPUT",
            "output: \".m4a\" names a mp4 output without video; a mp4 output with video ends in .mp4, .m4v",
        ),
        (
            json!({ "includeVideo": false, "videoCodec": "h264" }),
            "INVALID_INPUT",
            "videoCodec: video codec h264 was named for an output without video",
        ),
        (
            json!({ "includeVideo": false, "alpha": true }),
            "INVALID_INPUT",
            "alpha describes the export's video, and includeVideo is false",
        ),
        (
            json!({ "includeVideo": false, "bitDepth": 10 }),
            "INVALID_INPUT",
            "bitDepth describes the export's video, and includeVideo is false",
        ),
        (
            json!({ "includeVideo": false, "videoEncoder": "libx264" }),
            "INVALID_INPUT",
            "videoEncoder describes the export's video, and includeVideo is false",
        ),
        (
            json!({ "includeVideo": false, "audioCodec": "pcm-s16" }),
            "INVALID_INPUT",
            "audioCodec: mp4 does not offer audio codec pcm-s16; it offers aac, opus",
        ),
        (
            json!({ "audioCodec": "mp3" }),
            "INVALID_INPUT",
            "audioCodec: unknown codec \"mp3\"; expected one of aac, opus, pcm-f32, pcm-s24, pcm-s16",
        ),
        (
            json!({ "stems": [stem("/tmp/alpha2-a.flac")] }),
            "INVALID_INPUT",
            "stems[0].output: the output extension \".flac\" names no container; use one of .mp4, .m4v, .m4a, .mov, .mkv, .webm, .wav",
        ),
        (
            json!({ "stems": [{ "node": { "track": "a" }, "output": "/tmp/alpha2-a.wav", "audioCodec": "aac" }] }),
            "INVALID_INPUT",
            "stems[0].audioCodec: wav does not offer audio codec aac; it offers pcm-f32, pcm-s24, pcm-s16",
        ),
        (
            json!({ "stems": [stem("/tmp/alpha2-a.wav"), stem("/tmp/ALPHA2-A.wav")] }),
            "INVALID_INPUT",
            "stems[1].output: two outputs of the export write one file: /tmp/alpha2-a.wav and /tmp/ALPHA2-A.wav",
        ),
        (
            json!({ "stems": [stem("/tmp/alpha2-a.wav"), stem("/tmp/alpha2-a.a2partial.wav")] }),
            "INVALID_INPUT",
            "stems[1].output: two outputs of the export write one file: /tmp/alpha2-a.wav and /tmp/alpha2-a.a2partial.wav (/tmp/alpha2-a.a2partial.wav is a name an output uses for itself)",
        ),
        (
            json!({ "stems": [stem("/tmp/alpha2-a.a2probe2.wav"), stem("/tmp/alpha2-a.wav")] }),
            "INVALID_INPUT",
            &own_name,
        ),
        (
            json!({ "stems": [stem("/tmp/alpha2-out.mp4")] }),
            "INVALID_INPUT",
            "stems[0].output: two outputs of the export write one file: /tmp/alpha2-out.mp4 and /tmp/alpha2-out.mp4",
        ),
        (
            json!({ "stems": [stem("")] }),
            "INVALID_INPUT",
            "stems[0].output must not be empty",
        ),
        (
            json!({ "stems": [stem("https://example.com/a.wav")] }),
            "INVALID_REQUEST",
            "a stem's output",
        ),
        (
            json!({ "stems": (0..33).map(|index| stem(&format!("/tmp/alpha2-{index}.wav"))).collect::<Vec<_>>() }),
            "INVALID_INPUT",
            "stems has 33 entries; an export writes at most 32",
        ),
        (
            json!({ "stems": [{ "node": { "clip": "a" }, "output": "/tmp/alpha2-a.wav" }] }),
            "INVALID_REQUEST",
            "unknown variant `clip`",
        ),
    ] {
        let (refused_code, refused_message) = refused(fields.clone());
        assert_eq!(refused_code, code, "{fields}: {refused_message}");
        assert!(
            refused_message.contains(message),
            "{fields}: {refused_message}"
        );
    }
    for accepted in [
        json!({ "includeVideo": false }),
        json!({ "includeVideo": false, "output": "/tmp/alpha2-out.M4A", "audioCodec": "opus" }),
        json!({ "includeVideo": false, "output": "/tmp/alpha2-out.wav", "audioCodec": "pcm-s24",
                "videoQuality": "low", "strategy": "prefer-copy", "inputPolicy": "cpu-readback" }),
        json!({ "stems": (0..32).map(|index| stem(&format!("/tmp/alpha2-{index}.wav"))).collect::<Vec<_>>() }),
    ] {
        assert!(
            parse_request(&request(accepted.clone())).is_ok(),
            "{accepted}"
        );
    }
}

#[test]
fn capabilities_list_wav_and_audio_only_extensions() {
    let containers = crate::protocol::codec_capabilities_json()["containers"].clone();
    let containers = containers.as_array().expect("containers");
    let wav = containers
        .iter()
        .find(|container| container["id"] == "wav")
        .expect("wav");
    assert_eq!(
        *wav,
        json!({
            "id": "wav",
            "extensions": ["wav"],
            "audioOnlyExtensions": [],
            "video": [],
            "audio": ["pcm-f32", "pcm-s24", "pcm-s16"],
            "defaultVideoCodec": null,
            "defaultAudioCodec": "pcm-f32",
        })
    );
    let audio_only = containers
        .iter()
        .map(|container| {
            (
                container["id"].clone(),
                container["audioOnlyExtensions"].clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        json!(audio_only),
        json!([
            ["mp4", ["m4a"]],
            ["mov", []],
            ["mkv", []],
            ["webm", []],
            ["wav", []]
        ])
    );
}

#[test]
fn the_cli_reads_no_video_and_stems() {
    let directory = scratch_directory("audio-only-cli");
    let assets = stem_assets(&directory, 2);
    let project = directory.join("project.json");
    std::fs::write(&project, stem_project(END_TICKS).to_string()).expect("project");
    let mut args = vec![
        "--project".to_owned(),
        project.display().to_string(),
        "--out".to_owned(),
        directory.join("mix.wav").display().to_string(),
        "--no-video".to_owned(),
        "--audio-codec".to_owned(),
        "pcm-s24".to_owned(),
        "--stem".to_owned(),
        format!(
            "track:dialogue={}",
            directory.join("dialogue.wav").display()
        ),
        "--stem".to_owned(),
        format!("bus:bed:pre={}", directory.join("bed.m4a").display()),
    ];
    for (id, path) in &assets {
        args.extend(["--asset".to_owned(), format!("{id}={}", path.display())]);
    }
    let options = crate::cli::parse_export_args(args).expect("flags");
    let (request, _) = crate::cli::export_request(options).expect("request");
    let Request::Export(request) = request else {
        panic!("not an export");
    };
    assert!(!request.include_video);
    assert_eq!(request.end_ticks, END_TICKS);
    assert_eq!(request.stems.len(), 2);
    assert_eq!(
        request.stems[0].audio_tap(),
        tap(&json!({ "track": "dialogue" }), "post_fader")
    );
    assert_eq!(
        request.stems[1].audio_tap(),
        tap(&json!({ "bus": "bed" }), "pre_fader")
    );
    let result = as_a_request(|| {
        crate::audio_export::handle(&request, VideoDecodePolicy::Software, &mut |_| Ok(()))
    })
    .expect("export");
    assert_eq!(result["audioCodec"], "pcm-s24");
    assert_eq!(result["stems"][1]["audioCodec"], "aac");
    for refused in [
        "dialogue=/tmp/a.wav",
        "clip:a=/tmp/a.wav",
        "track:=/tmp/a.wav",
        "track:a=",
    ] {
        let error = crate::cli::parse_export_args(vec!["--stem".to_owned(), refused.to_owned()])
            .err()
            .expect("refused");
        assert!(
            error
                .message
                .contains("--stem must be track|bus:<id>[:pre]=<path>"),
            "{refused}: {}",
            error.message
        );
    }
}

#[test]
fn an_export_range_that_starts_before_0_is_refused() {
    let directory = scratch_directory("range-before-zero");
    let project = directory.join("project.json");
    std::fs::write(&project, stem_project(END_TICKS).to_string()).expect("project");
    let requested = |start: i64, fields: Value| {
        let mut request = json!({
            "protocolVersion": 2, "operation": "export", "requestId": "r",
            "project": {}, "assets": {}, "startTicks": start, "endTicks": 120_000,
            "frameRate": {"num": 30, "den": 1}, "output": "/tmp/alpha2-out.mp4"
        });
        for (name, value) in fields.as_object().expect("fields") {
            request[name] = value.clone();
        }
        parse_request(&request.to_string()).err()
    };
    let commanded = |start: i64| {
        let args = [
            "--project",
            &project.display().to_string(),
            "--out",
            "out.mp4",
        ]
        .map(str::to_owned)
        .into_iter()
        .chain(["--start-ticks".to_owned(), start.to_string()])
        .collect();
        let options = crate::cli::parse_export_args(args).expect("flags");
        crate::cli::export_request(options).err()
    };
    for (surface, refused, accepted) in [
        ("both", requested(-5, json!({})), requested(0, json!({}))),
        (
            "sound",
            requested(-5, json!({ "includeVideo": false })),
            requested(0, json!({ "includeVideo": false })),
        ),
        (
            "pictures",
            requested(-5, json!({ "includeAudio": false })),
            requested(0, json!({ "includeAudio": false })),
        ),
        ("command line", commanded(-5), commanded(0)),
    ] {
        let refused = refused.unwrap_or_else(|| panic!("{surface}: accepted"));
        assert_eq!(
            (refused.code, refused.message.as_str()),
            ("INVALID_INPUT", "startTicks must be 0 or more"),
            "{surface}"
        );
        assert!(accepted.is_none(), "{surface}");
    }
}

#[test]
fn cancel_during_an_audio_only_export_removes_the_partial() {
    let directory = scratch_directory("audio-only-cancel");
    let seconds = 300;
    let assets = stem_assets(&directory, seconds);
    let end_ticks = i64::try_from(seconds).expect("small") * alpha2_time::TICKS_PER_SECOND;
    let mut request = export_request(
        &stem_project(end_ticks),
        &assets,
        &directory.join("long.wav"),
        &json!({
            "endTicks": end_ticks,
            "stems": [{ "node": { "bus": "bed" }, "output": directory.join("long-bed.m4a") }],
        }),
    );
    request["requestId"] = json!("long");
    let before = files_in(&directory);
    let mut serving =
        super::requests::ServeChild::start("tests::requests::serve_standard_input", &[]);
    let ready = serving.message(Duration::from_secs(60));
    assert_eq!(ready["state"], "ready", "{ready}");
    serving.write(&request.to_string());
    let progress = serving.message(Duration::from_secs(120));
    assert_eq!(progress["type"], "progress", "{progress}");
    assert_eq!(progress["phase"], "samples", "{progress}");
    assert!(
        files_in(&directory).len() > before.len(),
        "partial files exist"
    );
    serving.write(
        r#"{"protocolVersion":2,"requestId":"long:cancel","operation":"cancel","target":"long"}"#,
    );
    let answer = std::iter::repeat_with(|| serving.message(Duration::from_secs(120)))
        .find(|message| message["requestId"] == "long" && message.get("ok").is_some())
        .expect("an answer");
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(answer["error"]["code"], "CANCELLED", "{answer}");
    assert_eq!(answer["hostState"], "ready", "{answer}");
    assert_eq!(files_in(&directory), before);
    assert_eq!(serving.finish(), Some(0));
}

#[test]
fn a_video_export_reports_progress_while_its_stems_are_written() {
    let _gpu = gpu_test_lock();
    let directory = scratch_directory("stems-progress");
    let assets = stem_assets(&directory, 3);
    let project = stem_project(3 * alpha2_time::TICKS_PER_SECOND);
    let mut request = export_request(
        &project,
        &assets,
        &directory.join("video.mp4"),
        &json!({ "endTicks": 3 * alpha2_time::TICKS_PER_SECOND }),
    );
    request["includeVideo"] = json!(true);
    request["videoCodec"] = json!("mpeg4-part2");
    request["inputPolicy"] = json!("cpu-readback");
    request["stems"] = json!([
        { "node": { "track": "dialogue" }, "output": directory.join("dialogue.wav") }
    ]);
    let mut host = create_host(VideoDecodePolicy::Software).expect("host");
    let mut phases = Vec::new();
    host.handle(
        Request::Export(Box::new(parsed(&request))),
        &mut |progress| {
            phases.push(progress.phase);
            Ok(())
        },
    )
    .expect("video export");
    assert_eq!(
        phases.first(),
        Some(&crate::protocol::ProgressPhase::Samples),
        "samples progress before the video frames: {phases:?}"
    );
}

#[test]
fn a_wav_that_cannot_fit_is_refused_before_its_file_exists() {
    let directory = scratch_directory("wav-too-long");
    let hour = 3_600 * alpha2_time::TICKS_PER_SECOND;
    let project = image_and_tone_project(4 * hour, RATE);
    let mut assets = stem_assets(&directory, 1);
    assets.insert("tone".to_owned(), assets["voice"].clone());
    let mix = directory.join("mix.wav");
    let stem = directory.join("stem.wav");
    let refused = |output: &Path, more: &Value| {
        let mut options = json!({ "endTicks": 4 * hour });
        for (name, value) in more.as_object().expect("options") {
            options[name] = value.clone();
        }
        let error = export_audio(&export_request(&project, &assets, output, &options))
            .expect_err("over four gibibytes");
        assert!(!output.exists());
        assert_eq!(error.code, "INVALID_INPUT", "{error:?}");
        error.message
    };
    let message = refused(&mix, &json!({}));
    assert!(message.starts_with("output: 4.00 hours"), "{message}");
    let stems = json!([{ "node": { "track": "audio" }, "output": stem }]);
    let message = refused(&directory.join("mix.m4a"), &json!({ "stems": stems }));
    assert!(
        message.starts_with("stems[0].output: 4.00 hours"),
        "{message}"
    );
    assert!(
        std::fs::read_dir(&directory)
            .expect("the directory")
            .all(|entry| entry.expect("an entry").path().extension() != Some("part".as_ref())),
        "a partial file is left"
    );
}
