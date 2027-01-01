//! The reference projects exported through the public API on a device or emulator, with the
//! repository's `tests/` copied to `ALPHA2_TESTS_DIR`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use alpha2_container::TrackKind;
use serde_json::Value;

use crate::measurements::{LightDrag, footprint_mib, measured};
use crate::project_update::cut::By;
use crate::{
    Alpha2, EngineConfig, ExportProgress, ExportProgressEvent, ExportRequest, FontFile,
    ProgressFailure,
};

struct Quiet;

impl ExportProgress for Quiet {
    fn on_progress(&self, _event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        Ok(())
    }
}

fn tests_dir() -> PathBuf {
    std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(|| PathBuf::from("tests"), PathBuf::from)
}

/// Exports `project` (a `tests/cases` file) with `assets` (`tests/corpus` files by source ID)
/// and returns the output and its report.
fn export(
    project: &str,
    assets: &[(&str, &str)],
    fonts: &[&str],
    output: &str,
) -> (PathBuf, Value) {
    export_with_frames(project, assets, &[], fonts, output)
}

/// [`export`] with image sequence frames (`tests/corpus` files) by source ID.
fn export_with_frames(
    project: &str,
    assets: &[(&str, &str)],
    frames: &[(&str, &[&str])],
    fonts: &[&str],
    output: &str,
) -> (PathBuf, Value) {
    export_configured(
        EngineConfig::default(),
        project,
        (assets, frames),
        fonts,
        output,
    )
}

/// Files by source ID, and image sequence frames by source ID.
type Assets<'a> = (&'a [(&'a str, &'a str)], &'a [(&'a str, &'a [&'a str])]);

/// [`export_with_frames`] by a session set up with `config`.
fn export_configured(
    config: EngineConfig,
    project: &str,
    assets: Assets<'_>,
    fonts: &[&str],
    output: &str,
) -> (PathBuf, Value) {
    let (path, report) = try_export(config, project, assets, fonts, output);
    (
        path,
        report.unwrap_or_else(|error| panic!("{project}: {error:?}")),
    )
}

/// [`export_configured`], answering the export's failure instead of panicking on it.
fn try_export(
    config: EngineConfig,
    project: &str,
    assets: Assets<'_>,
    fonts: &[&str],
    output: &str,
) -> (PathBuf, Result<Value, crate::Alpha2Error>) {
    try_export_request(
        config,
        project,
        assets,
        fonts,
        output,
        ExportRequest::default(),
    )
}

fn try_export_request(
    config: EngineConfig,
    project: &str,
    (assets, frames): Assets<'_>,
    fonts: &[&str],
    output: &str,
    settings: ExportRequest,
) -> (PathBuf, Result<Value, crate::Alpha2Error>) {
    let tests = tests_dir();
    let engine = Alpha2::new(config);
    if !fonts.is_empty() {
        let files = fonts
            .iter()
            .map(|name| FontFile {
                bytes: std::fs::read(tests.join("fonts").join(name)).expect("font"),
                face_index: 0,
            })
            .collect();
        engine.set_fonts(files).expect("fonts");
    }
    let path = std::env::temp_dir().join(output);
    let request = ExportRequest {
        project_json: std::fs::read_to_string(tests.join("cases").join(project)).expect("project"),
        assets: assets
            .iter()
            .map(|(id, name)| {
                let file = tests.join("corpus").join(name);
                ((*id).to_owned(), file.to_string_lossy().into_owned())
            })
            .collect::<HashMap<_, _>>(),
        frames: frames
            .iter()
            .map(|(id, names)| {
                let files = names
                    .iter()
                    .map(|name| {
                        tests
                            .join("corpus")
                            .join(name)
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                ((*id).to_owned(), files)
            })
            .collect(),
        resources: HashMap::new(),
        output_path: path.to_string_lossy().into_owned(),
        overwrite: true,
        include_audio: true,
        ..settings
    };
    let handle = engine
        .export(request, Arc::new(Quiet))
        .expect("export starts");
    let report = pollster::block_on(handle.outcome()).map(|outcome| {
        let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
        eprintln!("{project}: {report}");
        report
    });
    (path, report)
}

/// The output has a video track with the reported frames, and audio when `audio`.
fn check(path: &std::path::Path, report: &Value, audio: bool) {
    let mut reader = alpha2_container::open(path).expect("the output reads back");
    let tracks = reader.tracks().to_vec();
    let video = tracks
        .iter()
        .find(|track| track.kind == TrackKind::Video)
        .expect("video");
    assert_eq!(
        tracks.iter().any(|track| track.kind == TrackKind::Audio),
        audio,
        "audio track"
    );
    let mut packets = 0;
    while reader.next_packet(video.id).expect("packet").is_some() {
        packets += 1;
    }
    assert_eq!(Some(packets), report["frames"].as_u64(), "frames");
}

/// Packed I420 planes, `width` x `height` luma samples.
type Frame = Vec<Vec<u8>>;

/// Below this the decoded export differs visibly from what was rendered; the device encoders at
/// their default rate stay above it on the parity project's 64x48 frames.
const EXPORT_PSNR_FLOOR_DB: f64 = 30.0;

/// The frames at output indices `wanted` of the export at `path`, decoded on this device.
fn decoded_frames(
    path: &std::path::Path,
    wanted: &[u64],
    (width, height): (u32, u32),
) -> Vec<Frame> {
    use alpha2_host_media::video_stream::{StreamOptions, VideoStream};
    use alpha2_media::{PixelFormat, YuvFormat};
    let decoders = crate::platform::current()
        .video_decoders()
        .expect("this platform has video decoders");
    let mut stream = VideoStream::open_file(path, decoders, StreamOptions::default())
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let cancel = alpha2_media::CancelToken::default();
    let (width, height) = (width as usize, height as usize);
    let mut frames = Vec::new();
    for index in 0..=*wanted.iter().max().expect("a frame") {
        let frame = stream.next(&cancel).expect("decodes").expect("a frame");
        if !wanted.contains(&index) {
            continue;
        }
        let frame = frame.to_cpu().expect("decoded into memory");
        let (left, top) = (frame.visible_rect.x as usize, frame.visible_rect.y as usize);
        let rows = |plane: &alpha2_media::Plane, x: usize, y: usize, w: usize, h: usize| {
            (y..y + h)
                .flat_map(|row| {
                    let start = row * plane.stride as usize + x;
                    plane.bytes[start..start + w].to_vec()
                })
                .collect::<Vec<u8>>()
        };
        let luma = rows(&frame.planes[0], left, top, width, height);
        let (cw, ch, cx, cy) = (width / 2, height / 2, left / 2, top / 2);
        let chroma = match frame.pixel_format {
            PixelFormat::Yuv(YuvFormat::I420) => vec![
                rows(&frame.planes[1], cx, cy, cw, ch),
                rows(&frame.planes[2], cx, cy, cw, ch),
            ],
            PixelFormat::Yuv(YuvFormat::NV12) => {
                let pairs = rows(&frame.planes[1], cx * 2, cy, cw * 2, ch);
                vec![
                    pairs.iter().step_by(2).copied().collect(),
                    pairs.iter().skip(1).step_by(2).copied().collect(),
                ]
            }
            other => panic!("decoded as {other:?}"),
        };
        frames.push([vec![luma], chroma].concat());
    }
    frames
}

/// The planes the CPU renderer hands the encoder at output indices `wanted` for `project` (a
/// `tests/cases` file) with `assets`, its sources decoded by this device's decoders.
fn rendered_frames(project: &str, assets: &[(&str, &str)], wanted: &[u64]) -> Vec<Frame> {
    use alpha2_engine::{EngineProject, Exporter, QualityProfile, TextTextures};
    use alpha2_host_media::encode::PlaneBuffer;
    use alpha2_host_media::video_stream::DecodePreference;
    use alpha2_host_pipeline::export::{ExportRenderer, FrameBudget, StreamSources, VideoSink};

    struct Collect<'a>(&'a [u64], Vec<Frame>);
    impl VideoSink for Collect<'_> {
        fn write_video(
            &mut self,
            index: u64,
            _time: alpha2_time::MediaTime,
            _layout: alpha2_media::PixelLayout,
            planes: &[PlaneBuffer],
        ) -> Result<(), alpha2_media::EncodeError> {
            if self.0.contains(&index) {
                self.1.push(
                    planes
                        .iter()
                        .map(|plane| {
                            plane
                                .bytes
                                .chunks(plane.stride)
                                .take(plane.height as usize)
                                .flat_map(|row| row[..plane.width as usize].to_vec())
                                .collect()
                        })
                        .collect(),
                );
            }
            Ok(())
        }
    }
    let tests = tests_dir();
    let project = alpha2_model::Project::from_json(
        &std::fs::read_to_string(tests.join("cases").join(project)).expect("project"),
    )
    .expect("project");
    let snapshot = EngineProject::new(project.clone()).expect("snapshot");
    let mut exporter = Exporter::for_project(
        &snapshot,
        QualityProfile::export(),
        alpha2_media::VideoCodec::H264,
    )
    .expect("exporter");
    let assets = assets
        .iter()
        .map(|(id, name)| ((*id).to_owned(), tests.join("corpus").join(name)))
        .collect();
    let mut sources = StreamSources::new(crate::export::source_opener(
        &project,
        assets,
        crate::platform::current().video_decoders(),
        DecodePreference::Auto,
    ));
    let renderer = alpha2_render::CpuRenderer::new(2);
    let mut sink = Collect(wanted, Vec::new());
    alpha2_host_pipeline::export::export_video(
        &snapshot,
        &mut exporter,
        (ExportRenderer::Cpu(&renderer), None),
        &mut TextTextures::new(),
        &mut sources,
        &mut sink,
        (
            &FrameBudget::new(1 << 30),
            &alpha2_media::CancelToken::default(),
        ),
        &mut (),
    )
    .expect("renders");
    sink.1
}

/// Compares the first and middle frames of the export at `path` with the CPU renderer's.
fn check_pictures(path: &std::path::Path, report: &Value, project: &str, assets: &[(&str, &str)]) {
    let frames = report["frames"].as_u64().expect("frames");
    let size = (
        u32::try_from(report["width"].as_u64().expect("width")).expect("width"),
        u32::try_from(report["height"].as_u64().expect("height")).expect("height"),
    );
    let mut wanted = vec![0, frames / 2];
    wanted.dedup();
    let decoded = decoded_frames(path, &wanted, size);
    let rendered = rendered_frames(project, assets, &wanted);
    for (index, (frame, source)) in decoded.iter().zip(&rendered).enumerate() {
        let psnr = (0..3)
            .map(|plane| {
                format!(
                    "{:.1}",
                    alpha2_test_support::media::plane_psnr(&frame[plane], &source[plane])
                )
            })
            .collect::<Vec<_>>();
        eprintln!(
            "{project}: frame {} of {} by {}: Y U V {} dB",
            wanted[index],
            report["videoEncoder"],
            path.display(),
            psnr.join(" ")
        );
    }
    alpha2_test_support::media::plane_check(&decoded, &rendered, size.0, EXPORT_PSNR_FLOOR_DB)
        .unwrap_or_else(|problem| panic!("{project} ({}): {problem}", report["videoEncoder"]));
}

/// The RMS of each channel of the default audio track of `path` over `[from, to)` seconds,
/// decoded by this device's decoders at 48 kHz.
fn channel_rms(path: &std::path::Path, (from, to): (f64, f64)) -> Vec<f64> {
    let decoders = crate::platform::current()
        .audio_decoders()
        .expect("this platform has audio decoders");
    let mut stream = alpha2_host_media::audio_stream::AudioStream::open_file(
        path,
        decoders,
        48_000,
        None,
        alpha2_host_media::DecodePolicy::default(),
    )
    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let cancel = alpha2_media::CancelToken::default();
    #[allow(clippy::cast_possible_truncation)]
    let span = ((from * 48_000.0) as i64, (to * 48_000.0) as i64);
    let mut sums: Vec<(f64, usize)> = Vec::new();
    while let Some(block) = stream.next_block(&cancel).expect("decodes") {
        sums.resize(block.channels.len(), (0.0, 0));
        for (sum, channel) in sums.iter_mut().zip(&block.channels) {
            for (at, sample) in (block.start_sample..).zip(channel) {
                if (span.0..span.1).contains(&at) {
                    sum.0 += f64::from(*sample) * f64::from(*sample);
                    sum.1 += 1;
                }
            }
        }
    }
    #[allow(clippy::cast_precision_loss)]
    sums.iter()
        .map(|(sum, count)| (sum / (*count).max(1) as f64).sqrt())
        .collect()
}

/// The audio of an export of `host-audio-export-project.json` carries the source's 0.4 s tone at
/// its level on every channel, and silence after it.
fn check_sound(path: &std::path::Path) {
    let tone = (0.05, 0.35);
    let source = channel_rms(&tests_dir().join("corpus/audio-only-aac-priming.m4a"), tone)[0];
    let exported = channel_rms(path, tone);
    let after = channel_rms(path, (0.6, 0.95));
    eprintln!(
        "{}: tone RMS {source:.4} in the source, {exported:.4?} exported, {after:.4?} after it",
        path.display()
    );
    assert!(source > 0.01, "the source tone decodes: {source}");
    assert_eq!(exported.len(), 2, "stereo");
    for (rms, quiet) in exported.iter().zip(&after) {
        let decibels = 20.0 * (rms / source).log10();
        assert!(
            decibels.abs() < 3.0,
            "{}: the tone is {decibels:.1} dB from the source's level",
            path.display()
        );
        assert!(
            *quiet < source / 30.0,
            "{}: {quiet} RMS where the project is silent",
            path.display()
        );
    }
}

/// In a Matroska or `WebM` export the two tracks stay within 1.5 s of each other in file order:
/// audio leads the video by at most a second, plus a packet.
fn check_interleaving(path: &std::path::Path) {
    let bytes = std::fs::read(path).expect("the output");
    let (blocks, _) = alpha2_test_support::media::matroska_blocks(&bytes);
    let widest = alpha2_test_support::media::widest_track_distance(&blocks);
    eprintln!("{}: tracks at most {widest} ms apart", path.display());
    assert!(
        widest < 1_500,
        "{}: the tracks are {widest} ms apart",
        path.display()
    );
}

/// A project file, its assets by source ID, its fonts, and whether its output has audio.
type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
    bool,
);

#[test]
fn reference_projects_export_to_mp4() {
    let cases: [Case; 7] = [
        (
            "host-parity-project.json",
            &[("image-source", "cross_topology_parity.png")],
            &[],
            false,
        ),
        (
            "host-video-export-project.json",
            &[("video-source", "video-only.mp4")],
            &[],
            false,
        ),
        (
            "host-time-offset-export-project.json",
            &[("video-source", "video-only.mp4")],
            &[],
            false,
        ),
        (
            "host-audio-export-project.json",
            &[
                ("image-source", "cross_topology_parity.png"),
                ("audio-source", "audio-only-aac-priming.m4a"),
            ],
            &[],
            true,
        ),
        (
            "host-parity-shapes-project.json",
            &[("still", "parity-image.png")],
            &[],
            false,
        ),
        (
            "host-parity-layout-project.json",
            &[("still", "parity-image.png")],
            &["Alpha2Fixture.ttf"],
            false,
        ),
        (
            "host-first-frame-small-layer-project.json",
            &[("still", "parity-image.png")],
            &[],
            false,
        ),
    ];
    for (project, assets, fonts, audio) in cases {
        let output = project.replace("-project.json", ".mp4");
        let (path, report) = export(project, assets, fonts, &output);
        check(&path, &report, audio);
        if [
            "host-parity-project.json",
            "host-video-export-project.json",
            "host-time-offset-export-project.json",
        ]
        .contains(&project)
        {
            check_pictures(&path, &report, project, assets);
        }
        if audio {
            check_sound(&path);
        }
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn extension_sources_export_to_mp4() {
    let (path, report) = export_with_frames(
        "host-parity-extensions-project.json",
        &[
            ("gif", "extensions/animation.gif"),
            ("webp", "extensions/animation.webp"),
            ("apng", "extensions/animation.png"),
            ("logo", "extensions/shapes.svg"),
            ("label", "extensions/label.svg"),
            ("lottie", "extensions/moving.json"),
            ("dot", "extensions/pair.lottie"),
            ("exr", "extensions/window.exr"),
        ],
        &[
            (
                "seq",
                &[
                    "extensions/sequence_0007.png",
                    "extensions/sequence_0008.png",
                    "extensions/sequence_0009.png",
                    "extensions/sequence_0010.png",
                ][..],
            ),
            (
                "exrseq",
                &[
                    "extensions/sequence_0001.exr",
                    "extensions/sequence_0002.exr",
                ][..],
            ),
        ],
        &["Alpha2Fixture.ttf"],
        "host-parity-extensions.mp4",
    );
    check(&path, &report, false);
    let _ = std::fs::remove_file(path);
}

#[test]
fn latex_and_pdf_sources_export_to_mp4() {
    // The small parity project with a formula and a PDF page drawn over its picture.
    let tests = tests_dir();
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-parity-project.json")).expect("project"),
    )
    .expect("JSON");
    project["sources"].as_array_mut().expect("sources").extend([
        serde_json::json!({
            "id": "formula",
            "kind": "image",
            "provider": { "format": "latex", "latex": "x^2 + \\frac{a}{b}", "font_size": 24 },
        }),
        serde_json::json!({
            "id": "page",
            "locator": "asset://page",
            "kind": "image",
            "provider": { "format": "pdf", "page": 1 },
        }),
    ]);
    let tracks = project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks");
    for (id, source) in [("formula", "formula"), ("page", "page")] {
        tracks.push(serde_json::json!({
            "id": id,
            "name": id,
            "kind": "video",
            "clips": [{
                "id": format!("{id}-clip"),
                "source_id": source,
                "timeline_range": { "start": 0, "end": 5000 },
                "source_range": { "start": 0, "end": 5000 },
            }],
        }));
    }
    let engine = Alpha2::new(EngineConfig::default());
    let output = std::env::temp_dir().join("latex-pdf.mp4");
    let request = ExportRequest {
        project_json: project.to_string(),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "page".to_owned(),
                tests
                    .join("corpus/extensions/pages.pdf")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ]),
        output_path: output.to_string_lossy().into_owned(),
        overwrite: true,
        ..ExportRequest::default()
    };
    let handle = engine
        .export(request, Arc::new(Quiet))
        .expect("export starts");
    let outcome = pollster::block_on(handle.outcome()).expect("export");
    let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
    eprintln!("latex and pdf: {report}");
    check(&output, &report, false);
    let _ = std::fs::remove_file(output);
}

fn over_blue(
    video: &str,
    (width, height): (u32, u32),
    frames: i64,
) -> (String, HashMap<String, String>) {
    let range = serde_json::json!({"start": 0, "end": frames * 4_000});
    let clip = |id: &str| {
        serde_json::json!([{"id": id, "source_id": id, "timeline_range": range,
            "source_range": range}])
    };
    let project = serde_json::json!({
        "schema_version": 1, "id": "over", "name": "over",
        "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [
            {"id": "blue", "kind": "generated", "generator": {"type": "fill", "paint": {
                "type": "solid",
                "color": {"red": 0.0, "green": 0.0, "blue": 1.0, "alpha": 1.0}}}},
            {"id": "video", "locator": "fixture://video", "kind": "video"}
        ],
        "timeline": {"tracks": [
            {"id": "low", "name": "low", "kind": "video", "clips": clip("blue")},
            {"id": "high", "name": "high", "kind": "video", "clips": clip("video")}
        ]}
    });
    let assets = HashMap::from([("video".to_owned(), video.to_owned())]);
    (project.to_string(), assets)
}

fn left_edge_is_blue(
    engine: &Alpha2,
    (project_json, assets): (String, HashMap<String, String>),
    frames: &[i64],
) -> Vec<bool> {
    let output = |frame: i64| {
        std::env::temp_dir()
            .join(format!("left-edge-{frame}.png"))
            .to_string_lossy()
            .into_owned()
    };
    let stills = frames.iter().map(|frame| crate::StillEntry {
        time_ticks: frame * 4_000,
        output_path: output(*frame),
    });
    engine
        .stills(crate::StillsRequest {
            project_json,
            assets,
            stills: stills.collect(),
            overwrite: true,
            ..crate::StillsRequest::default()
        })
        .expect("stills");
    frames
        .iter()
        .map(|frame| {
            let bytes = std::fs::read(output(*frame)).expect("png");
            let still = alpha2_media::stills::decode_still(&bytes).expect("still");
            let _ = std::fs::remove_file(output(*frame));
            let middle = (still.info.width * (still.info.height / 2) * 4) as usize;
            let [red, green, blue, _] = still.rgba[middle + 8..middle + 12] else {
                unreachable!("four channels");
            };
            blue > 200 && red < 60 && green < 60
        })
        .collect()
}

#[test]
fn what_a_smaller_picture_uncovers_is_drawn_in_stills_and_exports() {
    let engine = Alpha2::new(EngineConfig::default());
    let mut videos = vec![("h264-joined-turned.mp4", (320, 180), 15)];
    if cfg!(target_os = "android") {
        videos.push(("vp9-res-change.webm", (192, 128), 30));
    }
    for (name, canvas, changes_at) in videos {
        let corpus = |name: &str| tests_dir().join("corpus").join(name);
        let project = over_blue(&corpus(name).to_string_lossy(), canvas, changes_at + 14);
        let frames = [0, changes_at - 1, changes_at, changes_at + 13];
        let wanted = [false, false, true, true];
        assert_eq!(
            left_edge_is_blue(&engine, project.clone(), &frames),
            wanted,
            "{name}, stills"
        );
        let output = std::env::temp_dir().join(format!("{name}-over-blue.mp4"));
        let report = pollster::block_on(
            engine
                .export(
                    ExportRequest {
                        project_json: project.0.clone(),
                        assets: project.1.clone(),
                        output_path: output.to_string_lossy().into_owned(),
                        overwrite: true,
                        ..ExportRequest::default()
                    },
                    Arc::new(Quiet),
                )
                .expect("starts")
                .outcome(),
        );
        report.expect("exports");
        let exported = over_blue(&output.to_string_lossy(), canvas, changes_at + 14);
        assert_eq!(
            left_edge_is_blue(&engine, exported, &frames),
            wanted,
            "{name}, export"
        );
        let _ = std::fs::remove_file(output);
    }
}

#[test]
fn a_source_with_alpha_is_reported_as_drawn_opaque() {
    let (path, report) = try_export(
        EngineConfig::default(),
        "host-video-export-project.json",
        (&[("video-source", "hevc-alpha.mov")], &[]),
        &[],
        "alpha-dropped.mp4",
    );
    match report {
        Ok(report) => {
            let entries = report["decodeDiagnostics"].as_array().expect("diagnostics");
            assert_eq!(entries.len(), 1, "{report}");
            assert_eq!(entries[0]["type"], "layerDropped");
            assert_eq!(entries[0]["code"], "alpha-dropped");
            assert_eq!(entries[0]["source"], "video-source");
        }
        // A device without an HEVC decoder refuses the source by name instead.
        Err(error) => assert!(format!("{error:?}").contains("HEVC"), "{error:?}"),
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn cuts_of_one_source_hand_its_decoder_to_the_next_clip() {
    let clip = |id: &str, start: i64, offset: i64| {
        serde_json::json!({"id": id, "source_id": "video-source",
            "timeline_range": {"start": start, "end": start + 36_000},
            "source_range": {"start": offset, "end": offset + 36_000}})
    };
    let project = serde_json::json!({
        "schema_version": 1, "id": "cuts", "name": "cuts",
        "settings": {"width": 128, "height": 96, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "video-source", "locator": "fixture://cuts", "kind": "video"}],
        "timeline": {"tracks": [{"id": "video", "name": "Video", "kind": "video", "clips": [
            clip("first", 0, 36_000), clip("forward", 36_000, 84_000), clip("backward", 72_000, 0)
        ]}]}
    });
    let output = std::env::temp_dir().join("cuts-of-one-source.mp4");
    let request = ExportRequest {
        project_json: project.to_string(),
        assets: HashMap::from([(
            "video-source".to_owned(),
            tests_dir()
                .join("corpus/h264-long-gop.mp4")
                .to_string_lossy()
                .into_owned(),
        )]),
        output_path: output.to_string_lossy().into_owned(),
        overwrite: true,
        ..ExportRequest::default()
    };
    let handle = Alpha2::new(EngineConfig::default())
        .export(request, Arc::new(Quiet))
        .expect("export starts");
    let outcome = pollster::block_on(handle.outcome()).expect("export");
    let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
    eprintln!("cuts of one source: {report}");
    check(&output, &report, false);
    assert_eq!(report["frames"], 27, "{report}");
    assert_eq!(report["decoderHandovers"], 2, "{report}");
    let _ = std::fs::remove_file(output);
}

/// A session drawing on the CPU renderer, whose extraction bytes every device pins alike.
fn cpu_engine() -> Arc<Alpha2> {
    Alpha2::new(EngineConfig {
        renderer: crate::RendererMode::Cpu,
        ..EngineConfig::default()
    })
}

#[test]
fn the_surface_table_source_digests_hash_as_pinned() {
    let engine = cpu_engine();
    let mut failures = Vec::new();
    // MPEG-4 Part 2 (`rotation.mp4`, `sar-16-15.mp4`) has no bit-exact inverse transform, so
    // only that its frames arrive is checked; the reader conformance suite checks their times.
    for (name, exact) in [
        ("digest-source-h264-bt709-copy", true),
        ("digest-source-declared-full-range", true),
        ("digest-source-hevc-hvc1", true),
        ("digest-source-rotation", false),
        ("digest-source-sar-16-15", false),
        ("digest-source-hdr-pq", true),
    ] {
        match crate::extract_cases::client_case_hash(&engine, name) {
            Ok((found, pinned)) if exact && found != pinned => {
                failures.push(format!("{name}: {found}, pinned {pinned}"));
            }
            Ok(_) => {}
            // 10-bit H.264 High 4:4:4 Predictive, which a device without its decoder refuses as
            // unsupported.
            Err(crate::Alpha2Error::Unsupported { reason })
                if name == "digest-source-hdr-pq" && reason.contains(NO_DECODER) =>
            {
                eprintln!("{name}: {reason}");
            }
            Err(error) => failures.push(format!("{name}: {error:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn a_hold_sample_starts_when_its_frame_is_shown_on_this_device() {
    use crate::extract_cases::{Digest, case, request, settled, table};
    let table = table();
    let case = case(&table, "digest-source-h264-bt709-copy");
    let mut asked = request(&table, &case);
    let file = tests_dir().join("corpus/frame-rounding-2997-remux.mp4");
    for path in asked.assets.values_mut() {
        *path = file.to_string_lossy().into_owned();
    }
    let handle = cpu_engine()
        .extract(asked, Arc::new(Digest::new(&case)), None)
        .expect("started");
    let sets: Value = serde_json::from_str(&settled(handle, 120).expect("extracts")).expect("json");
    let times = sets[0]["times"].as_array().expect("times");
    // The file rounds the times of its 29.97 fps frames, 4004 ticks apart, to milliseconds.
    assert_eq!(times[..4], [0, 4_004 - 2, 8_008 - 2, 12_012 - 2]);
}

fn read_with(
    path: &std::path::Path,
    preference: alpha2_host_media::video_stream::DecodePreference,
) -> String {
    use alpha2_host_media::video_stream::{StreamOptions, VideoStream};
    let decoders = crate::platform::current()
        .video_decoders()
        .expect("this platform has video decoders");
    let options = StreamOptions {
        preference,
        ..StreamOptions::default()
    };
    let mut stream = match VideoStream::open_file(path, decoders, options) {
        Ok(stream) => stream,
        Err(error) => return format!("does not open: {error}"),
    };
    let cancel = alpha2_media::CancelToken::default();
    let mut frames = 0;
    loop {
        match stream.next(&cancel) {
            Ok(Some(_)) => frames += 1,
            Ok(None) => return format!("{frames} frames"),
            Err(error) => return format!("fails after {frames} frames: {error}"),
        }
    }
}

#[derive(Default)]
struct Drawn(std::sync::Mutex<(u32, Option<String>)>);

impl crate::FramesListener for Drawn {
    fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
        self.0.lock().expect("drawn").0 += 1;
        Ok(())
    }

    fn on_failed(
        &self,
        _index: u32,
        code: String,
        reason: String,
    ) -> Result<(), crate::ListenerFailure> {
        let mut drawn = self.0.lock().expect("drawn");
        drawn.1.get_or_insert(format!("{code}: {reason}"));
        Ok(())
    }
}

#[test]
fn a_ten_bit_hevc_source_is_extracted_as_it_is_drawn() {
    use crate::extract_cases::{Digest, case, request, settled, table};
    use alpha2_host_media::video_stream::DecodePreference;
    let table = table();
    let case = case(&table, "digest-source-hevc-hvc1");
    let mut refused = Vec::new();
    for (name, expected) in [("hevc-hvc1.mp4", 6), ("hevc-main10-hlg.mp4", 10)] {
        let file = tests_dir().join("corpus").join(name);
        let path = file.to_string_lossy().into_owned();
        for preference in [DecodePreference::Hardware, DecodePreference::Software] {
            measured(&format!(
                "{name}: {preference:?} decoder: {}",
                read_with(&file, preference)
            ));
        }
        let listener = Arc::new(Drawn::default());
        let drawn = Alpha2::new(EngineConfig::default())
            .frames(
                crate::FramesRequest {
                    project_json: source_project("video"),
                    assets: HashMap::from([("v".to_owned(), path.clone())]),
                    from: crate::FramesFrom::Source {
                        source_id: "v".into(),
                    },
                    size: 96,
                    entries: [0, 4_000, 20_000]
                        .map(|time_ticks| crate::FrameEntry {
                            time_ticks,
                            path: None,
                        })
                        .to_vec(),
                    ..crate::FramesRequest::default()
                },
                Arc::clone(&listener) as Arc<dyn crate::FramesListener>,
            )
            .and_then(|handle| pollster::block_on(handle.outcome()));
        let (made, failure) = std::mem::take(&mut *listener.0.lock().expect("drawn"));
        measured(&format!(
            "{name}: frames() draws {made} of 3 pictures: {}",
            drawn
                .err()
                .map(|error| error.to_string())
                .or(failure)
                .unwrap_or_else(|| "done".into())
        ));

        let extractor = Arc::new(Digest::new(&case));
        let mut asked = request(&table, &case);
        asked.assets = HashMap::from([("v".to_owned(), path)]);
        let outcome = cpu_engine()
            .extract(
                asked,
                Arc::clone(&extractor) as Arc<dyn crate::Extractor>,
                None,
            )
            .and_then(|handle| settled(handle, 60));
        let given = extractor.frames.load(std::sync::atomic::Ordering::SeqCst);
        measured(&format!(
            "{name}: extract() gives {given} of {expected} frames: {}",
            outcome
                .as_ref()
                .map_or_else(ToString::to_string, |_| "data".into())
        ));
        if made == 3 && (outcome.is_err() || given != expected) {
            refused.push(name);
        }
    }
    assert_eq!(refused, Vec::<&str>::new(), "drawn, but not extracted");
}

#[test]
fn a_cancel_during_a_source_extraction_aborts_it() {
    use crate::extract_cases::{Digest, case, request, settled, table};
    let table = table();
    let case = case(&table, "digest-source-h264-bt709-copy");
    let extractor = Arc::new(Digest::new(&case));
    let handle = cpu_engine()
        .extract(
            request(&table, &case),
            Arc::clone(&extractor) as Arc<dyn crate::Extractor>,
            None,
        )
        .expect("started");
    let _ = extractor.cancel.set(Arc::clone(&handle));
    let outcome = settled(handle, 60);
    assert!(
        matches!(outcome, Err(crate::Alpha2Error::Aborted)),
        "{outcome:?}"
    );
}

#[test]
fn a_project_with_audio_exports_to_mkv_and_webm() {
    let assets = [
        ("image-source", "cross_topology_parity.png"),
        ("audio-source", "audio-only-aac-priming.m4a"),
    ];
    // Twelve seconds of picture, so audio written far ahead of the video shows in the file order.
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests_dir().join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    let picture = &mut project["timeline"]["tracks"][0]["clips"][0];
    for range in ["timeline_range", "source_range"] {
        picture[range]["end"] = Value::from(12 * alpha2_time::TICKS_PER_SECOND);
    }
    let long = std::env::temp_dir().join("audio-export-long-project.json");
    std::fs::write(&long, project.to_string()).expect("project file");
    // An absolute path replaces the cases directory the helper joins it to.
    let long = long.to_string_lossy().into_owned();
    let (path, report) = export(&long, &assets, &[], "audio-export.mkv");
    check(&path, &report, true);
    assert_eq!(report["container"], "mkv");
    check_sound(&path);
    check_interleaving(&path);
    let _ = std::fs::remove_file(path);
    // `WebM` takes VP9 or AV1, which not every device encodes.
    let capabilities: Value =
        serde_json::from_str(&Alpha2::new(EngineConfig::default()).capabilities()).expect("JSON");
    let encoders = &capabilities["media"]["videoEncoders"];
    let webm = ["vp9", "av1"].iter().any(|codec| {
        encoders
            .as_array()
            .is_some_and(|all| all.iter().any(|e| e == codec))
    });
    if !webm {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::WebmEncode,
            "the device encodes {encoders}"
        );
        let _ = std::fs::remove_file(&long);
        return;
    }
    let (path, report) = export(&long, &assets, &[], "audio-export.webm");
    check(&path, &report, true);
    assert_eq!(report["container"], "webm");
    check_sound(&path);
    check_interleaving(&path);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(&long);
}

#[test]
fn an_export_takes_its_frame_rate_and_quality() {
    let project = "host-audio-export-project.json";
    let assets = [
        ("image-source", "cross_topology_parity.png"),
        ("audio-source", "audio-only-aac-priming.m4a"),
    ];
    let (path, report) = try_export_request(
        EngineConfig::default(),
        project,
        (&assets, &[]),
        &[],
        "rate-and-quality.mp4",
        ExportRequest {
            frame_rate: Some(crate::FrameRateValue { num: 15, den: 1 }),
            video_quality: Some(crate::VideoQuality::Explicit {
                bitrate: 400_000,
                mode: Some("constant".into()),
                quantizer: None,
            }),
            audio_quality: Some(crate::AudioQuality::Level {
                level: "low".into(),
            }),
            ..ExportRequest::default()
        },
    );
    let report = report.expect("export");
    check(&path, &report, true);
    let range = alpha2_model::Project::from_json(
        &std::fs::read_to_string(tests_dir().join("cases").join(project)).expect("project"),
    )
    .expect("project")
    .default_export_range()
    .expect("range");
    let ticks = u64::try_from(range.end().ticks() - range.start().ticks()).expect("ticks");
    let second = u64::try_from(alpha2_time::TICKS_PER_SECOND).expect("ticks");
    assert_eq!(
        report["frames"].as_u64(),
        Some((ticks * 15).div_ceil(second))
    );
    assert_eq!(
        report["frameRate"],
        serde_json::json!({"num": 15, "den": 1})
    );
    assert_eq!(report["videoRateControl"]["bitrate"], 400_000);
    assert_eq!(report["videoRateControl"]["mode"], "constant");
    assert_eq!(report["videoRateControl"]["applied"], "bitrate");
    assert_eq!(report["audioRateControl"]["bitrate"], 96_000);
    assert_eq!(report["audioRateControl"]["level"], "low");
    check_sound(&path);
    let _ = std::fs::remove_file(path);
}

const NO_DECODER: &str = "no decoder here reads this stream";

fn hevc_encoded(what: &str, report: Result<Value, crate::Alpha2Error>) -> Option<Value> {
    if let Err(crate::Alpha2Error::EncodersRefused { reason, .. }) = &report
        && cfg!(target_os = "android")
    {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::MediacodecEncodeHevc,
            "{what}: {reason}"
        );
        return None;
    }
    Some(report.unwrap_or_else(|error| panic!("{what}: {error:?}")))
}

fn hevc_depth_and_color(path: &std::path::Path) -> (u32, Option<alpha2_media::ColorMetadata>) {
    let reader = alpha2_container::open(path).expect("the output reads back");
    let video = reader
        .tracks()
        .iter()
        .find_map(|track| track.video.clone())
        .expect("video");
    assert_eq!(video.codec, alpha2_container::VideoCodec::Hevc);
    let facts = alpha2_container::parameter_sets::sequence_facts(
        alpha2_container::parameter_sets::ParameterSetCodec::Hevc,
        &video.codec_private,
    )
    .expect("an HEVC sequence parameter set");
    assert_eq!(facts.bit_depth_luma, facts.bit_depth_chroma);
    (facts.bit_depth_luma, video.color)
}

#[test]
fn an_hlg_project_exports_to_ten_bit_hevc_and_eight_bits_stay_eight() {
    let second = alpha2_time::TICKS_PER_SECOND;
    let project = serde_json::json!({
        "schema_version": 1, "id": "hlg-ten-bit", "name": "HLG at 10 bits",
        "settings": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000, "color": {"hdr": "tone_map", "hdr_peak_nits": 1000}},
        "sources": [{"id": "hlg", "locator": "fixture://hevc-main10-hlg", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
            {"id": "clip", "source_id": "hlg",
                "timeline_range": {"start": 0, "end": second / 5},
                "source_range": {"start": 0, "end": second / 5}}
        ]}]}
    });
    let file = std::env::temp_dir().join("hlg-ten-bit-project.json");
    std::fs::write(&file, project.to_string()).expect("project file");
    let file = file.to_string_lossy().into_owned();
    let assets = [("hlg", "hevc-main10-hlg.mp4")];
    for bits in [10, 8] {
        let (path, report) = try_export_request(
            EngineConfig::default(),
            &file,
            (&assets, &[]),
            &[],
            &format!("hlg-{bits}-bit.mp4"),
            ExportRequest {
                video_codec: Some("hevc".into()),
                bit_depth: (bits == 10).then_some(10),
                ..ExportRequest::default()
            },
        );
        let report = match report {
            Err(
                crate::Alpha2Error::Unsupported { reason }
                | crate::Alpha2Error::Failed { reason, .. },
            ) if reason.contains(NO_DECODER) => {
                alpha2_test_support::skip!(
                    alpha2_test_support::Capability::HardwareVideoDecode,
                    "{bits} bits: {reason}"
                );
                continue;
            }
            report => match hevc_encoded(&format!("{bits} bits"), report) {
                Some(report) => report,
                None => continue,
            },
        };
        check(&path, &report, false);
        assert_eq!(report["bitDepth"], bits);
        let (depth, color) = hevc_depth_and_color(&path);
        assert_eq!(depth, bits, "the stream's bit depth");
        assert_eq!(color, Some(alpha2_media::ColorMetadata::EXPORT));
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(&file);
}

#[cfg(target_os = "ios")]
#[test]
fn measure_ten_bit_export() {
    use std::sync::atomic::Ordering;
    use std::time::Instant;

    const FRAMES: i64 = 50;

    let end = FRAMES * alpha2_time::TICKS_PER_SECOND / 30;
    let range = serde_json::json!({"start": 0, "end": end});
    let project = serde_json::json!({
        "schema_version": 1, "id": "ten-bit", "name": "ten bits",
        "settings": {"width": 3840, "height": 2160, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "v", "locator": "fixture://long-gop", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
            {"id": "clip", "source_id": "v", "timeline_range": range, "source_range": range}
        ]}]}
    });
    let file = std::env::temp_dir().join("ten-bit-project.json");
    std::fs::write(&file, project.to_string()).expect("project file");
    for withheld in [true, false, true, false] {
        crate::export::hooks::WITHHOLD_TARGETS.store(withheld, Ordering::SeqCst);
        let started = Instant::now();
        let exported = try_export_request(
            EngineConfig::default(),
            &file.to_string_lossy(),
            (&[("v", "h264-4k-long-gop.mp4")], &[]),
            &[],
            "ten-bit.mp4",
            ExportRequest {
                video_codec: Some("hevc".into()),
                bit_depth: Some(10),
                ..ExportRequest::default()
            },
        );
        let elapsed = started.elapsed();
        crate::export::hooks::WITHHOLD_TARGETS.store(false, Ordering::SeqCst);
        let (path, report) = exported;
        let report = report.expect("exports");
        measured(&format!(
            "{FRAMES} ten-bit frames of 3840x2160, {}: {:.2} ms a frame, in place {}",
            if withheld { "read back" } else { "in place" },
            elapsed.as_secs_f64() * 1_000.0 / 50.0,
            report["framesRenderedInPlace"]
        ));
        assert_eq!(report["bitDepth"], 10);
        assert_eq!(
            report["framesRenderedInPlace"],
            if withheld { 0 } else { FRAMES }
        );
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(file);
}

#[test]
fn an_export_normalizes_its_mix_to_a_loudness_target() {
    let assets = [
        ("image-source", "cross_topology_parity.png"),
        ("audio-source", "audio-only-aac-priming.m4a"),
    ];
    let (path, report) = try_export_request(
        EngineConfig::default(),
        "host-audio-export-project.json",
        (&assets, &[]),
        &[],
        "loudness.mp4",
        ExportRequest {
            loudness: Some(crate::LoudnessTarget {
                target_lufs: -20.0,
                true_peak_ceiling_dbtp: Some(-2.0),
            }),
            ..ExportRequest::default()
        },
    );
    let report = report.expect("export");
    check(&path, &report, true);
    check_sound(&path);
    let loudness = &report["loudness"];
    assert_eq!(loudness["targetLufs"], -20.0);
    assert_eq!(loudness["truePeakCeilingDbtp"], -2.0);
    let output = &loudness["output"];
    let peak = output["truePeakDbtp"].as_f64().expect("a peak");
    assert!(peak <= -2.0 + 0.1, "{loudness}");
    let integrated = output["integratedLufs"].as_f64().expect("loudness");
    let limited = loudness["applied"]["peakLimited"] == true;
    assert!(
        (integrated - -20.0).abs() < 0.5 || (limited && integrated < -20.0),
        "{loudness}"
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn an_export_without_video_writes_an_m4a_and_a_stem_pair() {
    let assets = [
        ("image-source", "cross_topology_parity.png"),
        ("audio-source", "audio-only-aac-priming.m4a"),
    ];
    let stem = |name: &str, tap, codec: &str| {
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        crate::StemRequest {
            node: crate::AudioNode::Track { id: "audio".into() },
            tap: Some(tap),
            output_path: path.to_string_lossy().into_owned(),
            audio_codec: Some(codec.into()),
            audio_quality: None,
        }
    };
    let stems = vec![
        stem("stem-post.wav", crate::StemTap::PostFader, "pcm-s16"),
        stem("stem-pre.m4a", crate::StemTap::PreFader, "aac"),
    ];
    let (path, report) = try_export_request(
        EngineConfig::default(),
        "host-audio-export-project.json",
        (&assets, &[]),
        &[],
        "sound-only.m4a",
        ExportRequest {
            include_video: Some(false),
            stems: stems.clone(),
            ..ExportRequest::default()
        },
    );
    let report = report.expect("export");
    assert_eq!(report["frames"], 0);
    assert_eq!(report["container"], "mp4");
    let reader = alpha2_container::open(&path).expect("the output reads back");
    assert_eq!(reader.tracks().len(), 1);
    assert_eq!(reader.tracks()[0].kind, TrackKind::Audio);
    check_sound(&path);
    for (entry, stem) in report["stems"]
        .as_array()
        .expect("stems")
        .iter()
        .zip(&stems)
    {
        let stem_path = std::path::Path::new(&stem.output_path);
        assert_eq!(entry["output"], stem.output_path.as_str());
        check_sound(stem_path);
        let _ = std::fs::remove_file(stem_path);
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn an_export_with_video_finishes_its_encoded_stems() {
    let assets = [
        ("image-source", "cross_topology_parity.png"),
        ("audio-source", "audio-only-aac-priming.m4a"),
    ];
    let stems = (0..6)
        .map(|index| {
            let path = std::env::temp_dir().join(format!("video-stem-{index}.m4a"));
            let _ = std::fs::remove_file(&path);
            crate::StemRequest {
                node: crate::AudioNode::Track { id: "audio".into() },
                tap: Some(crate::StemTap::PreFader),
                output_path: path.to_string_lossy().into_owned(),
                audio_codec: Some("aac".into()),
                audio_quality: None,
            }
        })
        .collect::<Vec<_>>();
    for _ in 0..3 {
        let (path, report) = try_export_request(
            EngineConfig::default(),
            "host-audio-export-project.json",
            (&assets, &[]),
            &[],
            "video-with-stems.mp4",
            ExportRequest {
                stems: stems.clone(),
                ..ExportRequest::default()
            },
        );
        let report = report.expect("export");
        assert!(report["frames"].as_u64().expect("frames") > 0);
        for stem in &stems {
            let stem_path = std::path::Path::new(&stem.output_path);
            check_sound(stem_path);
            let _ = std::fs::remove_file(stem_path);
        }
        let _ = std::fs::remove_file(path);
    }
}

/// Counts the frames an export reports.
struct Counting(std::sync::atomic::AtomicU64);

impl ExportProgress for Counting {
    fn on_progress(&self, event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        self.0
            .store(event.frames_done, std::sync::atomic::Ordering::Release);
        Ok(())
    }
}

#[test]
fn an_export_holds_in_the_background_and_finishes_after_a_memory_warning() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let tests = tests_dir();
    let engine = Alpha2::new(EngineConfig::default());
    let output = std::env::temp_dir().join("background-round-trip.mp4");
    let progress = Arc::new(Counting(std::sync::atomic::AtomicU64::new(0)));
    let request = ExportRequest {
        project_json: std::fs::read_to_string(
            tests.join("cases/host-first-frame-small-layer-project.json"),
        )
        .expect("project"),
        assets: HashMap::from([(
            "still".to_owned(),
            tests
                .join("corpus/parity-image.png")
                .to_string_lossy()
                .into_owned(),
        )]),
        output_path: output.to_string_lossy().into_owned(),
        overwrite: true,
        ..ExportRequest::default()
    };
    let handle = engine
        .export(request, Arc::clone(&progress) as Arc<dyn ExportProgress>)
        .expect("export starts");
    let until = Instant::now() + Duration::from_secs(30);
    while progress.0.load(Ordering::Acquire) < 3 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    // The app leaves the foreground, where the system warns it of memory pressure: the export
    // finishes the frame it is drawing, if any, and holds at the next boundary, then continues
    // on a halved frame budget.
    engine.pause();
    let paused_at = progress.0.load(Ordering::Acquire);
    engine.memory_warning();
    let until = Instant::now() + Duration::from_secs(30);
    while !handle.is_held() && !handle.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(handle.is_held(), "the export did not hold");
    let held = progress.0.load(Ordering::Acquire);
    assert!(
        held <= paused_at + 2,
        "paused at frame {paused_at}, then reached {held}"
    );
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(
        progress.0.load(Ordering::Acquire),
        held,
        "frames while held"
    );
    assert!(!handle.is_finished());
    engine.resume();
    let outcome = pollster::block_on(handle.outcome()).expect("export");
    let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
    eprintln!("held at frame {held}; {report}");
    check(&output, &report, false);
    let _ = std::fs::remove_file(output);
}

/// Counts the progress events of an export.
struct Events(std::sync::atomic::AtomicU64);

impl ExportProgress for Events {
    fn on_progress(&self, _event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn an_export_paused_as_it_starts_holds_before_any_frame() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let tests = tests_dir();
    let wav = std::env::temp_dir().join("alpha2-minute-silence.wav");
    write_silence(&wav, 8_000, 60);
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for clip in track["clips"].as_array_mut().expect("clips") {
            clip["timeline_range"]["end"] = 7_200_000.into();
            clip["source_range"]["end"] = 7_200_000.into();
        }
    }
    let output = std::env::temp_dir().join("alpha2-paused-start.mp4");
    let engine = Alpha2::new(EngineConfig::default());
    let events = Arc::new(Events(std::sync::atomic::AtomicU64::new(0)));
    let request = ExportRequest {
        project_json: project.to_string(),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "audio-source".to_owned(),
                wav.to_string_lossy().into_owned(),
            ),
        ]),
        output_path: output.to_string_lossy().into_owned(),
        overwrite: true,
        include_audio: true,
        ..ExportRequest::default()
    };
    let handle = engine
        .export(request, Arc::clone(&events) as Arc<dyn ExportProgress>)
        .expect("export starts");
    engine.pause();
    let until = Instant::now() + Duration::from_secs(30);
    while !handle.is_held() && !handle.is_finished() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(handle.is_held(), "the export did not hold");
    assert_eq!(
        events.0.load(Ordering::Acquire),
        0,
        "progress before the hold"
    );
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(events.0.load(Ordering::Acquire), 0, "progress while held");
    assert!(!handle.is_finished());
    engine.resume();
    let outcome = pollster::block_on(handle.outcome()).expect("export");
    let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
    check(&output, &report, true);
    let _ = std::fs::remove_file(output);
    let _ = std::fs::remove_file(wav);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[derive(Default)]
struct FirstEvent(std::sync::OnceLock<std::time::Instant>);

#[cfg(any(target_os = "android", target_os = "ios"))]
impl ExportProgress for FirstEvent {
    fn on_progress(&self, _event: ExportProgressEvent) -> Result<(), ProgressFailure> {
        self.0.get_or_init(std::time::Instant::now);
        Ok(())
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_montage(name: &str, pictures: bool, sounds: usize) {
    use alpha2_test_support::{Capability, skip};
    use serde_json::json;

    const CUTS: i64 = 5;
    const CUT_SECONDS: i64 = 8;

    let Some(footage) = std::env::var_os("ALPHA2_PHONE_FOOTAGE") else {
        skip!(
            Capability::SampleMedia,
            "ALPHA2_PHONE_FOOTAGE names no recording"
        );
        return;
    };
    let second = alpha2_time::TICKS_PER_SECOND;
    let track = |id: &str, kind: &str| {
        let clips = (0..CUTS)
            .map(|at| {
                json!({
                    "id": format!("{id}-{at}"), "source_id": id,
                    "timeline_range": {
                        "start": at * CUT_SECONDS * second,
                        "end": (at + 1) * CUT_SECONDS * second,
                    },
                    "source_range": {"start": 0, "end": CUT_SECONDS * second},
                })
            })
            .collect::<Vec<_>>();
        (
            json!({"id": id, "locator": format!("asset://{id}"), "kind": kind}),
            json!({"id": format!("track-{id}"), "name": id, "kind": kind, "clips": clips}),
        )
    };
    let (sources, tracks): (Vec<_>, Vec<_>) = std::iter::once(track("footage", "video"))
        .chain((0..sounds).map(|at| track(&format!("sound-{at}"), "audio")))
        .unzip();
    let assets = sources
        .iter()
        .map(|source| {
            let id = source["id"].as_str().expect("an id").to_owned();
            (id, footage.to_string_lossy().into_owned())
        })
        .collect();
    let project = json!({
        "schema_version": 1, "id": "montage", "name": "montage",
        "settings": {"width": 1920, "height": 1080,
            "frame_rate": {"num": 30, "den": 1}, "sample_rate": 48_000},
        "sources": sources, "timeline": {"tracks": tracks}
    });
    let output = std::env::temp_dir().join(if pictures {
        "alpha2-montage.mp4"
    } else {
        "alpha2-montage.m4a"
    });
    let engine = Alpha2::new(EngineConfig::default());
    let first = Arc::new(FirstEvent::default());
    let started = std::time::Instant::now();
    let handle = engine
        .export(
            ExportRequest {
                project_json: project.to_string(),
                assets,
                output_path: output.to_string_lossy().into_owned(),
                overwrite: true,
                include_audio: sounds > 0,
                include_video: Some(pictures),
                ..ExportRequest::default()
            },
            Arc::clone(&first) as Arc<dyn ExportProgress>,
        )
        .expect("export starts");
    pollster::block_on(handle.outcome()).expect("export");
    let whole = started.elapsed();
    let first = first.0.get().expect("an event").duration_since(started);
    let _ = std::fs::remove_file(output);
    measured(&format!(
        "a montage of {} s, {name}: the first event after {:.2} s, the whole {:.2} s",
        CUTS * CUT_SECONDS,
        first.as_secs_f64(),
        whole.as_secs_f64()
    ));
    assert!(first.as_secs_f64() < 1.0, "the first event after {first:?}");
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn measure_montage_pictures_alone() {
    measured_montage("pictures alone", true, 0);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn measure_montage_sound_alone() {
    measured_montage("one sound track alone", false, 1);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn measure_montage_one_sound() {
    measured_montage("one sound track", true, 1);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn measure_montage_three_sounds() {
    measured_montage("three sound tracks", true, 3);
}

/// Plays `player` through its timeline of `frames` frames lasting `seconds` and checks it kept
/// time: each frame is drawn or, where it came due before the previous one was drawn, counted as
/// dropped, the first and the last are always drawn, and playing by the clock takes no less than
/// the timeline's length. `wait(seconds, done)` waits as the platform's test window needs.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn play_through(
    player: &crate::Player,
    wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool,
    frames: u64,
    seconds: f64,
) {
    let (presented, dropped) = (player.frames_presented(), player.frames_dropped());
    let started = std::time::Instant::now();
    player.play();
    assert!(wait(5, &|| player.is_playing()));
    assert!(
        wait(10, &|| !player.is_playing()),
        "{:?}",
        player.last_error()
    );
    let elapsed = started.elapsed().as_secs_f64();
    let drawn = player.frames_presented() - presented;
    let skipped = player.frames_dropped() - dropped;
    eprintln!("played {frames} frames in {elapsed:.3} s: {drawn} drawn, {skipped} dropped");
    assert_eq!(
        drawn + skipped,
        frames,
        "{drawn} drawn and {skipped} dropped"
    );
    assert!(drawn >= 2, "only {drawn} frames drawn");
    let frame = seconds / f64::from(u32::try_from(frames).unwrap_or(u32::MAX));
    assert!(
        elapsed >= seconds - frame,
        "played {seconds} s in {elapsed:.3} s"
    );
}

/// Seeks 240 times in 2 s between two distant times of a player shown on a window. The last
/// target must be reached within 500 ms, or three single seeks on a slower device.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn scrub(player: &crate::Player, wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool) {
    use std::time::{Duration, Instant};

    let far = 108_000;
    let single = Instant::now();
    player.seek(far);
    assert!(wait(10, &|| player.position_ticks() == far));
    let single = single.elapsed();
    player.seek(0);
    assert!(wait(10, &|| player.position_ticks() == 0));
    let bound = Duration::from_millis(500).max(single * 3);
    let (presented, dropped) = (player.frames_presented(), player.frames_dropped());
    for index in 0..240 {
        player.seek(if index % 2 == 0 { 0 } else { far });
        std::thread::sleep(Duration::from_micros(8_333));
    }
    let last_call = Instant::now();
    assert!(
        wait(5, &|| player.position_ticks() == far),
        "{:?}",
        player.last_error()
    );
    let reached = last_call.elapsed();
    let shown = player.frames_presented() - presented + player.frames_dropped() - dropped;
    eprintln!(
        "240 seeks: {shown} frames shown, last target reached {reached:?} after the call \
         (one seek takes {single:?})"
    );
    assert!(reached < bound, "{reached:?}");
    assert_eq!(player.last_error(), None);
}

/// The video project's player on `engine`.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn video_player(engine: Arc<Alpha2>) -> Arc<crate::Player> {
    let tests = tests_dir();
    crate::Player::new(
        engine,
        crate::PlayerRequest {
            project_json: std::fs::read_to_string(
                tests.join("cases/host-video-export-project.json"),
            )
            .expect("project"),
            assets: HashMap::from([(
                "video-source".to_owned(),
                tests
                    .join("corpus/h264-bt709-copy.mp4")
                    .to_string_lossy()
                    .into_owned(),
            )]),
            ..crate::PlayerRequest::default()
        },
    )
    .expect("player")
}

/// Seeks `player`, which shows a frame on a window, while `engine` is paused: nothing is drawn
/// until the session resumes, and then one frame at the new position.
#[cfg(any(target_os = "android", target_os = "ios"))]
fn seek_while_paused(
    engine: &Alpha2,
    player: &crate::Player,
    wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool,
) {
    let shown = || player.frames_presented() + player.frames_dropped();
    assert!(wait(10, &|| shown() >= 1), "{:?}", player.last_error());
    engine.pause();
    let before = (shown(), player.position_ticks());
    player.seek(108_000);
    player.resize(80, 60);
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(
        (shown(), player.position_ticks()),
        before,
        "drawn while paused"
    );
    engine.resume();
    assert!(
        wait(10, &|| player.position_ticks() == 108_000),
        "{:?}",
        player.last_error()
    );
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(shown(), before.0 + 1, "frames drawn after the resume");
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const GRADED_TICKS: i64 = alpha2_time::TICKS_PER_SECOND * 3 / 4;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn graded_project() -> String {
    let half = alpha2_time::TICKS_PER_SECOND / 2;
    let clip = |id: &str, start: i64, composition: Option<&str>| {
        let mut clip = serde_json::json!({
            "id": id,
            "source_id": "solid",
            "timeline_range": { "start": start, "end": start + half },
            "source_range": { "start": 0, "end": half },
        });
        if let Some(composition) = composition {
            clip["composition"] = serde_json::json!({ "id": composition });
        }
        clip
    };
    serde_json::json!({
        "schema_version": 1,
        "id": "graded",
        "name": "Graded",
        "settings": {
            "width": 64,
            "height": 48,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48000,
        },
        "sources": [{
            "id": "solid",
            "kind": "generated",
            "generator": {
                "type": "fill",
                "paint": {
                    "type": "solid",
                    "color": { "red": 0.3, "green": 0.5, "blue": 0.7, "alpha": 1 },
                },
            },
        }],
        "effect_resources": [{ "id": "grade", "kind": "lut3d", "locator": "asset://grade" }],
        "compositions": [{
            "id": "look",
            "nodes": [
                { "id": "clip", "op": { "type": "clip" } },
                {
                    "id": "effect",
                    "op": {
                        "type": "effect",
                        "input": "clip",
                        "effect": {
                            "id": "alpha2.effect.lut-3d",
                            "version": 1,
                            "resources": { "lut": "grade" },
                        },
                    },
                },
            ],
            "output": "effect",
        }],
        "timeline": { "tracks": [{
            "id": "video",
            "name": "Video",
            "kind": "video",
            "clips": [clip("plain", 0, None), clip("graded", half, Some("look"))],
        }]},
    })
    .to_string()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn grade_file() -> PathBuf {
    tests_dir().join("corpus/parity-grade.cube")
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn graded_player(engine: Arc<Alpha2>, with_lut: bool) -> Arc<crate::Player> {
    crate::Player::new(engine, graded_request(with_lut)).expect("player")
}

#[cfg(target_os = "android")]
fn graded_still_mean(engine: &Alpha2, ticks: i64) -> [f64; 3] {
    let output = std::env::temp_dir().join(format!("graded-still-{ticks}.png"));
    engine
        .stills(crate::StillsRequest {
            project_json: graded_project(),
            effect_assets: HashMap::from([(
                "grade".to_owned(),
                grade_file().to_string_lossy().into_owned(),
            )]),
            stills: vec![crate::StillEntry {
                time_ticks: ticks,
                output_path: output.to_string_lossy().into_owned(),
            }],
            overwrite: true,
            ..crate::StillsRequest::default()
        })
        .expect("still");
    let mut reader = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(&output).expect("png"),
    ))
    .read_info()
    .expect("png header");
    let mut pixels = vec![0; reader.output_buffer_size().expect("png size")];
    let info = reader.next_frame(&mut pixels).expect("png pixels");
    let _ = std::fs::remove_file(output);
    assert_eq!(
        (info.color_type, info.bit_depth),
        (png::ColorType::Rgba, png::BitDepth::Eight)
    );
    let mut sums = [0.0; 3];
    let samples = &pixels[..info.buffer_size()];
    for pixel in samples.as_chunks::<4>().0 {
        for (sum, value) in sums.iter_mut().zip(pixel) {
            *sum += f64::from(*value);
        }
    }
    #[allow(clippy::cast_precision_loss)]
    sums.map(|sum| sum / (samples.len() / 4).max(1) as f64)
}

#[cfg(target_os = "android")]
fn within_one_step(left: [f64; 3], right: [f64; 3]) -> bool {
    left.iter()
        .zip(right)
        .all(|(left, right)| (left - right).abs() <= 1.0)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn seek_into_the_grade(player: &crate::Player, wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool) {
    assert!(
        wait(10, &|| player.frames_presented() >= 1),
        "{:?}",
        player.last_error()
    );
    let before = player.frames_presented();
    player.seek(GRADED_TICKS);
    assert!(
        wait(10, &|| player.position_ticks() == GRADED_TICKS
            && player.frames_presented() > before),
        "{:?}",
        player.last_error()
    );
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn open_without_the_grade(player: &crate::Player, wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool) {
    assert!(wait(10, &|| player.frames_presented() >= 1));
    let error = player
        .last_error()
        .expect("the missing resource is reported");
    assert!(error.contains("effect resource grade"), "{error}");
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn graded_request(with_lut: bool) -> crate::PlayerRequest {
    crate::PlayerRequest {
        project_json: graded_project(),
        effect_assets: if with_lut {
            HashMap::from([(
                "grade".to_owned(),
                grade_file().to_string_lossy().into_owned(),
            )])
        } else {
            HashMap::new()
        },
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn an_update_supplies_the_missing_grade(player: &crate::Player, wait: Wait<'_>) {
    open_without_the_grade(player, wait);
    player.update(graded_request(true)).expect("update");
    assert!(wait(10, &|| player.shown_revision() == 1));
    let before = player.frames_presented();
    player.seek(GRADED_TICKS);
    assert!(
        wait(10, &|| player.position_ticks() == GRADED_TICKS
            && player.frames_presented() > before),
        "the graded frame did not draw: {:?}",
        player.last_error()
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const OPEN_GOP_SYNC_TICKS: [i64; 3] = [
    alpha2_time::TICKS_PER_SECOND / 2,
    alpha2_time::TICKS_PER_SECOND,
    alpha2_time::TICKS_PER_SECOND * 3 / 2,
];

#[cfg(any(target_os = "android", target_os = "ios"))]
fn open_gop_project(source_start: i64, length: i64) -> String {
    serde_json::json!({
        "schema_version": 1,
        "id": "open-gop",
        "name": "Open GOP",
        "settings": {
            "width": 320,
            "height": 180,
            "frame_rate": { "num": 30, "den": 1 },
            "sample_rate": 48000,
        },
        "sources": [{ "id": "v", "locator": "asset://v", "kind": "video" }],
        "timeline": { "tracks": [{
            "id": "video",
            "name": "Video",
            "kind": "video",
            "clips": [{
                "id": "clip",
                "source_id": "v",
                "timeline_range": { "start": 0, "end": length },
                "source_range": { "start": source_start, "end": source_start + length },
            }],
        }]},
    })
    .to_string()
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn open_gop_assets() -> HashMap<String, String> {
    HashMap::from([(
        "v".to_owned(),
        tests_dir()
            .join("corpus/hevc-open-gop.mp4")
            .to_string_lossy()
            .into_owned(),
    )])
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn start_past_a_later_keyframe(
    engine: &Arc<Alpha2>,
    attach: &dyn Fn(&crate::Player) -> bool,
    wait: &dyn Fn(u64, &dyn Fn() -> bool) -> bool,
) {
    let whole = open_gop_project(0, 2 * alpha2_time::TICKS_PER_SECOND);
    for ticks in OPEN_GOP_SYNC_TICKS {
        let output = std::env::temp_dir().join(format!("open-gop-{ticks}.png"));
        engine
            .stills(crate::StillsRequest {
                project_json: whole.clone(),
                assets: open_gop_assets(),
                stills: vec![crate::StillEntry {
                    time_ticks: ticks,
                    output_path: output.to_string_lossy().into_owned(),
                }],
                overwrite: true,
                ..crate::StillsRequest::default()
            })
            .unwrap_or_else(|error| panic!("still at {ticks}: {error}"));
        let _ = std::fs::remove_file(output);
    }

    let player = crate::Player::new(
        Arc::clone(engine),
        crate::PlayerRequest {
            project_json: whole,
            assets: open_gop_assets(),
            ..crate::PlayerRequest::default()
        },
    )
    .expect("player");
    if attach(&player) {
        for ticks in OPEN_GOP_SYNC_TICKS.into_iter().rev() {
            let before = player.frames_presented();
            player.seek(ticks);
            assert!(
                wait(10, &|| player.position_ticks() == ticks
                    && player.frames_presented() > before),
                "seek {ticks}: {:?}",
                player.last_error()
            );
        }
        assert_eq!(player.last_error(), None);
    }
    player.end();

    let tenth = alpha2_time::TICKS_PER_SECOND / 10;
    let trimmed = std::env::temp_dir().join("open-gop-trimmed-project.json");
    std::fs::write(
        &trimmed,
        open_gop_project(OPEN_GOP_SYNC_TICKS[2] + tenth, 4 * tenth),
    )
    .expect("project file");
    let (path, report) = export(
        &trimmed.to_string_lossy(),
        &[("v", "hevc-open-gop.mp4")],
        &[],
        "open-gop-trimmed.mp4",
    );
    check(&path, &report, false);
    assert_eq!(report["frames"], 12);
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(trimmed);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
type Wait<'a> = &'a dyn Fn(u64, &dyn Fn() -> bool) -> bool;

#[cfg(any(target_os = "android", target_os = "ios"))]
type Mean<'a> = &'a dyn Fn() -> Option<[f64; 3]>;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn video_request(end: i64, fill: Option<[f64; 3]>) -> crate::PlayerRequest {
    let tests = tests_dir();
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-video-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    clip["timeline_range"]["end"] = end.into();
    clip["source_range"]["end"] = end.into();
    if let Some([red, green, blue]) = fill {
        project["sources"]
            .as_array_mut()
            .expect("sources")
            .push(serde_json::json!({
                "id": "fill",
                "kind": "generated",
                "generator": {"type": "fill", "paint": {"type": "solid", "color":
                    {"red": red, "green": green, "blue": blue, "alpha": 1}}}
            }));
        project["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks")
            .push(serde_json::json!({
                "id": "over", "name": "Over", "kind": "video",
                "clips": [{
                    "id": "fill-clip", "source_id": "fill",
                    "timeline_range": {"start": 0, "end": end},
                    "source_range": {"start": 0, "end": end}
                }]
            }));
    }
    crate::PlayerRequest {
        project_json: project.to_string(),
        assets: HashMap::from([(
            "video-source".to_owned(),
            tests
                .join("corpus/h264-bt709-copy.mp4")
                .to_string_lossy()
                .into_owned(),
        )]),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const SWEPT_SECONDS: i64 = 10;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn footage_request(path: &std::path::Path, seconds: i64) -> crate::PlayerRequest {
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests_dir().join("cases/host-video-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    project["settings"]["width"] = 1920.into();
    project["settings"]["height"] = 1080.into();
    let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
    let end = seconds * alpha2_time::TICKS_PER_SECOND;
    clip["timeline_range"]["end"] = end.into();
    clip["source_range"]["end"] = end.into();
    crate::PlayerRequest {
        project_json: project.to_string(),
        assets: HashMap::from([(
            "video-source".to_owned(),
            path.to_string_lossy().into_owned(),
        )]),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn long_gop() -> PathBuf {
    tests_dir().join("corpus/h264-4k-long-gop.mp4")
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn long_gop_request() -> crate::PlayerRequest {
    footage_request(&long_gop(), SWEPT_SECONDS)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
struct TrimDrag<'a> {
    footage: &'a std::path::Path,
    later: bool,
    by_updates: bool,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl TrimDrag<'_> {
    const SHOWN: i64 = 2 * alpha2_time::TICKS_PER_SECOND;

    fn trimmed(&self, start: i64) -> crate::PlayerRequest {
        let mut request = footage_request(self.footage, SWEPT_SECONDS);
        let mut project: Value = serde_json::from_str(&request.project_json).expect("JSON");
        let clip = &mut project["timeline"]["tracks"][0]["clips"][0];
        clip["timeline_range"] = serde_json::json!({"start": 0, "end": Self::SHOWN});
        clip["source_range"] = serde_json::json!({"start": start, "end": start + Self::SHOWN});
        request.project_json = project.to_string();
        request
    }

    fn pictures_shown(&self, player: &crate::Player, wait: Wait<'_>) -> u64 {
        use std::time::{Duration, Instant};

        const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;

        let (from, step) = if self.later {
            (SECOND, SECOND * 16 / 1_000)
        } else {
            (7 * SECOND, -SECOND * 16 / 1_000)
        };
        let show = |source_ticks: i64| {
            if self.by_updates {
                player.update(self.trimmed(source_ticks)).expect("update");
            } else {
                player.seek(source_ticks);
            }
        };
        let shown = || player.frames_presented() + player.frames_dropped();
        let before = shown();
        show(from);
        assert!(wait(10, &|| shown() > before), "{:?}", player.last_error());
        wait(1, &|| false);
        let before = shown();
        let started = Instant::now();
        let mut asked = 0;
        while started.elapsed() < Duration::from_secs(2) {
            asked += 1;
            show(from + i64::from(asked) * step);
            let next = started + SEEK_INTERVAL * asked;
            wait(1, &|| Instant::now() >= next);
        }
        let pictures = shown() - before;
        measured(&format!(
            "a drag of 2 s to {} frames of {}: {asked} {}, {pictures} pictures",
            if self.later { "later" } else { "earlier" },
            self.footage.file_name().unwrap_or_default().display(),
            if self.by_updates { "updates" } else { "seeks" }
        ));
        pictures
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn on_a_hardware_gpu(engine: &Alpha2) -> bool {
    let capabilities: Value = serde_json::from_str(&engine.capabilities()).expect("JSON");
    let gpu = &capabilities["gpu"];
    if gpu["softwareRasterizer"] == true {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::HardwareGpu,
            "the preview draws on {}, a software rasterizer",
            gpu["adapter"]
        );
        return false;
    }
    true
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[derive(Default)]
struct Timed(std::sync::Mutex<Vec<(std::time::Instant, crate::PlayerEvent)>>);

#[cfg(any(target_os = "android", target_os = "ios"))]
impl crate::PlayerListener for Timed {
    fn on_event(&self, event: crate::PlayerEvent) -> Result<(), crate::ListenerFailure> {
        self.0
            .lock()
            .expect("events")
            .push((std::time::Instant::now(), event));
        Ok(())
    }

    fn on_end(&self) -> Result<(), crate::ListenerFailure> {
        Ok(())
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const SEEK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

#[cfg(any(target_os = "android", target_os = "ios"))]
struct Sweep {
    seeks: u32,
    exact: usize,
    frames: usize,
    presented: u64,
    last: i64,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn sweep(
    player: &crate::Player,
    wait: Wait<'_>,
    start: i64,
    rate: i64,
    seconds: u32,
    end: i64,
) -> Sweep {
    use std::time::Instant;

    let step = i64::try_from(SEEK_INTERVAL.as_millis()).expect("small")
        * rate
        * alpha2_time::TICKS_PER_SECOND
        / 1000;
    let seeks = seconds * 1000 / u32::try_from(SEEK_INTERVAL.as_millis()).expect("small");
    let timed = Arc::new(Timed::default());
    let shown_before = player.position_ticks();
    player.set_listener(Some(Arc::clone(&timed) as Arc<dyn crate::PlayerListener>));
    let presented = player.frames_presented();
    let mut asked = std::collections::HashSet::new();
    let mut last = start;
    let started = Instant::now();
    for index in 0..seeks {
        last = (start + i64::from(index) * step).rem_euclid(end);
        player.seek(last);
        asked.insert(last);
        let next = started + SEEK_INTERVAL * (index + 1);
        wait(2, &|| Instant::now() >= next);
    }
    let ended = Instant::now();
    let presented = player.frames_presented() - presented;
    player.set_listener(None);
    let frames = timed
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|(at, _)| *at <= ended)
        .filter_map(|(_, event)| match event {
            crate::PlayerEvent::Frame {
                position_ticks,
                exact,
                ..
            } => Some((*position_ticks, *exact)),
            _ => None,
        })
        .skip_while(|(position, _)| *position == shown_before && !asked.contains(position))
        .collect::<Vec<_>>();
    for (position, _) in &frames {
        assert!(
            asked.contains(position),
            "a frame at {position}, never asked for"
        );
    }
    Sweep {
        seeks,
        exact: frames.iter().filter(|(_, exact)| *exact).count(),
        frames: frames.len(),
        presented,
        last,
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn forward_drag(player: &crate::Player, wait: Wait<'_>) {
    let end = SWEPT_SECONDS * alpha2_time::TICKS_PER_SECOND;
    let drag = sweep(player, wait, 0, 1, 3, end);
    measured(&format!(
        "a forward drag over 3 s of 4K: {} seeks, {} frames ({} exact), {} presented",
        drag.seeks, drag.frames, drag.exact, drag.presented
    ));
    assert!(
        drag.exact >= 10,
        "{} exact frames while dragging",
        drag.exact
    );
    assert!(
        wait(10, &|| player.position_ticks() == drag.last),
        "{:?}",
        player.last_error()
    );
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn phone_footage_request(sound: bool, opacity: f64) -> Option<crate::PlayerRequest> {
    use alpha2_test_support::{Capability, skip};

    let Some(path) = std::env::var_os("ALPHA2_PHONE_FOOTAGE") else {
        skip!(
            Capability::SampleMedia,
            "ALPHA2_PHONE_FOOTAGE names no recording"
        );
        return None;
    };
    let mut request = footage_request(std::path::Path::new(&path), SWEPT_SECONDS);
    let mut project: Value = serde_json::from_str(&request.project_json).expect("JSON");
    let tracks = project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks");
    tracks[0]["clips"][0]["visual"] =
        serde_json::json!({"opacity": {"mode": "constant", "value": opacity}});
    if sound {
        let mut audio = tracks[0].clone();
        audio["id"] = "audio".into();
        audio["name"] = "Audio".into();
        audio["kind"] = "audio".into();
        audio["clips"][0]["id"] = "audio-clip".into();
        audio["clips"][0]["source_id"] = "footage-sound".into();
        if let Some(clip) = audio["clips"][0].as_object_mut() {
            clip.remove("visual");
        }
        tracks.push(audio);
        project["sources"]
            .as_array_mut()
            .expect("sources")
            .push(serde_json::json!({
                "id": "footage-sound",
                "locator": "fixture://footage-sound",
                "kind": "audio"
            }));
        request.assets.insert(
            "footage-sound".to_owned(),
            path.to_string_lossy().into_owned(),
        );
    }
    request.project_json = project.to_string();
    Some(request)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_sweep(player: &crate::Player, wait: Wait<'_>, source: &str, rate: i64) {
    let end = SWEPT_SECONDS * alpha2_time::TICKS_PER_SECOND;
    let start = if rate < 0 { end - 1 } else { 0 };
    let seconds = 10;
    let swept = sweep(player, wait, start, rate, seconds, end);
    measured(&format!(
        "seeks every 16 ms for {seconds} s over {source} at {rate}x: {} seeks, {} frames \
         shown ({} exact), {} presented",
        swept.seeks, swept.frames, swept.exact, swept.presented
    ));
    assert!(
        wait(10, &|| player.position_ticks() == swept.last),
        "{:?}",
        player.last_error()
    );
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
struct Pieces {
    pieces: i64,
    files: i64,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl Pieces {
    const LENGTH: i64 = 6 * alpha2_time::TICKS_PER_SECOND;
    const LONGEST_STAND: std::time::Duration = std::time::Duration::from_millis(100);

    fn request(&self) -> Option<crate::PlayerRequest> {
        let mut request = phone_footage_request(false, 1.0)?;
        let mut project: Value = serde_json::from_str(&request.project_json).expect("JSON");
        let whole = project["timeline"]["tracks"][0]["clips"][0].clone();
        let length = Self::LENGTH / self.pieces;
        let clips = (0..self.pieces).map(|piece| {
            let range = serde_json::json!({"start": piece * length, "end": (piece + 1) * length});
            let mut clip = whole.clone();
            clip["id"] = format!("piece-{piece}").into();
            clip["timeline_range"] = range.clone();
            clip["source_range"] = range;
            if piece % self.files != 0 {
                clip["source_id"] = "second-source".into();
            }
            clip
        });
        project["timeline"]["tracks"][0]["clips"] = clips.collect::<Vec<_>>().into();
        if self.files > 1 {
            let second = serde_json::json!({"id": "second-source", "locator": "fixture://second",
                "kind": "video"});
            project["sources"]
                .as_array_mut()
                .expect("sources")
                .push(second);
            let footage = request.assets["video-source"].clone();
            request.assets.insert("second-source".to_owned(), footage);
        }
        request.project_json = project.to_string();
        Some(request)
    }

    fn play(&self, player: &crate::Player, wait: Wait<'_>) {
        let timed = Arc::new(Timed::default());
        player.set_listener(Some(Arc::clone(&timed) as Arc<dyn crate::PlayerListener>));
        let dropped = player.frames_dropped();
        player.play();
        assert!(wait(5, &|| player.is_playing()));
        assert!(
            wait(15, &|| !player.is_playing()),
            "{:?}",
            player.last_error()
        );
        let dropped = player.frames_dropped() - dropped;
        player.set_listener(None);
        let events = timed.0.lock().expect("events");
        let shown = events
            .iter()
            .filter_map(|(at, event)| match event {
                crate::PlayerEvent::Frame { position_ticks, .. } => Some((*at, *position_ticks)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let length = Self::LENGTH / self.pieces;
        let at_cuts = shown
            .windows(2)
            .filter(|pair| pair[0].1 / length != pair[1].1 / length)
            .map(|pair| pair[1].0.duration_since(pair[0].0))
            .collect::<Vec<_>>();
        measured(&format!(
            "6 s of the phone footage as {} pieces of {} files: {} shown, {dropped} dropped; the \
             picture stood {at_cuts:?} at the cuts",
            self.pieces,
            self.files,
            shown.len()
        ));
        assert_eq!(player.last_error(), None);
        assert!(at_cuts.iter().all(|stood| *stood <= Self::LONGEST_STAND));
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_reverse_play(player: &crate::Player, wait: Wait<'_>) {
    let (presented, dropped) = (player.frames_presented(), player.frames_dropped());
    player
        .play_with(crate::PlayOptions {
            rate: -1.0,
            ..crate::PlayOptions::default()
        })
        .expect("play");
    assert!(wait(5, &|| player.is_playing()));
    assert!(
        wait(15, &|| !player.is_playing()),
        "{:?}",
        player.last_error()
    );
    let drawn = player.frames_presented() - presented;
    let skipped = player.frames_dropped() - dropped;
    measured(&format!(
        "playing the phone footage at -1x: {drawn} drawn and {skipped} dropped, {:.1}% \
         drawn",
        percent(drawn, drawn + skipped)
    ));
    assert!(drawn >= 2, "{drawn} drawn");
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn percent(part: u64, whole: u64) -> f64 {
    let whole = u32::try_from(whole.max(1)).unwrap_or(u32::MAX);
    f64::from(u32::try_from(part).unwrap_or(u32::MAX)) * 100.0 / f64::from(whole)
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_update_while_paused(player: &crate::Player, wait: Wait<'_>) {
    use std::time::{Duration, Instant};

    const UPDATES: u64 = 40;

    player.seek(5 * alpha2_time::TICKS_PER_SECOND);
    let presented = player.frames_presented();
    assert!(wait(10, &|| player.frames_presented() > presented));
    wait(1, &|| false);
    let timed = Arc::new(Timed::default());
    player.set_listener(Some(Arc::clone(&timed) as Arc<dyn crate::PlayerListener>));
    let mut latencies = Vec::new();
    for revision in 1..=UPDATES {
        let opacity = if revision % 2 == 0 { 1.0 } else { 0.5 };
        let request = phone_footage_request(false, opacity).expect("footage");
        let sent = Instant::now();
        player.update(request).expect("update");
        let shown = || {
            timed
                .0
                .lock()
                .expect("events")
                .iter()
                .find_map(|(at, event)| match event {
                    crate::PlayerEvent::Frame {
                        revision: shown, ..
                    } if *shown == revision => Some(*at),
                    _ => None,
                })
        };
        assert!(wait(5, &|| shown().is_some()), "{:?}", player.last_error());
        latencies.push(shown().expect("shown").duration_since(sent));
    }
    player.set_listener(None);
    latencies.sort_unstable();
    let at = |share: usize| latencies[(latencies.len() * share).div_ceil(100) - 1];
    measured(&format!(
        "{UPDATES} updates while paused, update to frame: median {:?}, 95th percentile \
         {:?}, longest {:?}",
        at(50),
        at(95),
        latencies.last().copied().unwrap_or(Duration::ZERO)
    ));
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_play(player: &crate::Player, wait: Wait<'_>, updating: bool) {
    use std::time::{Duration, Instant};

    const UPDATES_PER_SECOND: u32 = 60;
    const COUNTED_SECONDS: i64 = 6;

    let (presented, dropped) = (player.frames_presented(), player.frames_dropped());
    let shortfall = player.audio_shortfall();
    player.play();
    assert!(wait(5, &|| player.is_playing()));
    let started = Instant::now();
    let mut updates = 0;
    let mut early = None;
    let mut sounded = false;
    while player.is_playing() && started.elapsed() < Duration::from_secs(15) {
        sounded |= player.is_sounding();
        if early.is_none()
            && player.position_ticks() >= COUNTED_SECONDS * alpha2_time::TICKS_PER_SECOND
        {
            early = Some((
                player.frames_presented() - presented,
                player.frames_dropped() - dropped,
            ));
        }
        let due = started + Duration::from_secs(1) * updates / UPDATES_PER_SECOND;
        if updating && Instant::now() >= due {
            let opacity = if updates % 2 == 0 { 1.0 } else { 0.5 };
            player
                .update(phone_footage_request(true, opacity).expect("footage"))
                .expect("update");
            updates += 1;
        }
        let next = Instant::now() + Duration::from_millis(2);
        wait(1, &|| Instant::now() >= next);
    }
    let elapsed = started.elapsed();
    let drawn = player.frames_presented() - presented;
    let skipped = player.frames_dropped() - dropped;
    let shortfall = player.audio_shortfall() - shortfall;
    let (early_drawn, early_skipped) = early.unwrap_or_default();
    measured(&format!(
        "playing the phone footage with {updates} updates in {elapsed:?}: {drawn} drawn \
         and {skipped} dropped ({:.1}% dropped); in its first {COUNTED_SECONDS} s {early_drawn} \
         drawn and {early_skipped} dropped; sounded {sounded}, shortfall {shortfall} frames",
        percent(skipped, drawn + skipped)
    ));
    assert!(!player.is_playing(), "still playing after {elapsed:?}");
    assert_eq!(picture_error(player), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn measured_reopened_sources(player: &crate::Player, wait: Wait<'_>) {
    const ROUNDS: i64 = 8;

    measured(&format!("reopened sources before: {}", footprint_mib()));
    for round in 1..=ROUNDS {
        let mut request = long_gop_request();
        let source = format!("video-source-{round}");
        request.project_json = request.project_json.replace("video-source", &source);
        let path = request.assets.remove("video-source").expect("asset");
        request.assets.insert(source, path);
        let presented = player.frames_presented();
        player.update(request).expect("update");
        let target = round * alpha2_time::TICKS_PER_SECOND / 2;
        player.seek(target);
        assert!(
            wait(10, &|| player.frames_presented() > presented
                && player.position_ticks() == target),
            "round {round}: {:?}",
            player.last_error()
        );
        measured(&format!(
            "reopened sources round {round}: {}",
            footprint_mib()
        ));
    }
    assert_eq!(player.last_error(), None);
}

// iOS ends a test app that is still launching after 20 s, so each measurement is a test.
#[cfg(any(target_os = "android", target_os = "ios"))]
macro_rules! measurements {
    ($on:ident) => {
        fn on_footage(
            sound: bool,
            test: impl FnOnce(&Arc<crate::Player>, super::Wait<'_>, super::Mean<'_>),
        ) {
            let engine = Alpha2::new(EngineConfig::default());
            if let Some(request) = super::phone_footage_request(sound, 1.0)
                && super::on_a_hardware_gpu(&engine)
            {
                $on(engine, request, test);
            }
        }

        fn on_long_gop(test: impl FnOnce(&Arc<crate::Player>, super::Wait<'_>, super::Mean<'_>)) {
            let engine = Alpha2::new(EngineConfig::default());
            if super::on_a_hardware_gpu(&engine) {
                $on(engine, super::long_gop_request(), test);
            }
        }

        #[test]
        fn measure_seeks_over_the_phone_footage_forward() {
            on_footage(false, |player, wait, _| {
                super::measured_sweep(player, wait, "the phone footage", 1);
            });
        }

        #[test]
        fn measure_seeks_over_the_phone_footage_forward_at_four_times() {
            on_footage(false, |player, wait, _| {
                super::measured_sweep(player, wait, "the phone footage", 4);
            });
        }

        #[test]
        fn measure_seeks_over_the_phone_footage_backward() {
            on_footage(false, |player, wait, _| {
                super::measured_sweep(player, wait, "the phone footage", -1);
            });
        }

        #[test]
        fn measure_seeks_over_a_4k_long_gop_forward() {
            on_long_gop(|player, wait, _| super::measured_sweep(player, wait, "4K long GOP", 1));
        }

        #[test]
        fn measure_seeks_over_a_4k_long_gop_forward_at_four_times() {
            on_long_gop(|player, wait, _| super::measured_sweep(player, wait, "4K long GOP", 4));
        }

        #[test]
        fn measure_seeks_over_a_4k_long_gop_backward() {
            on_long_gop(|player, wait, _| super::measured_sweep(player, wait, "4K long GOP", -1));
        }

        #[test]
        fn measure_playing_the_phone_footage_backward() {
            on_footage(false, |player, wait, _| {
                super::measured_reverse_play(player, wait);
            });
        }

        #[test]
        fn measure_updates_while_paused() {
            on_footage(false, |player, wait, _| {
                super::measured_update_while_paused(player, wait);
            });
        }

        fn on_pieces(pieces: i64, files: i64) {
            let engine = Alpha2::new(EngineConfig::default());
            let pieces = super::Pieces { pieces, files };
            if let Some(request) = pieces.request()
                && super::on_a_hardware_gpu(&engine)
            {
                $on(engine, request, |player, wait, _| pieces.play(player, wait));
            }
        }

        #[test]
        fn measure_playing_the_phone_footage_uncut() {
            on_pieces(1, 1);
        }

        #[test]
        fn a_recording_cut_into_four_plays_without_a_stop() {
            on_pieces(4, 1);
        }

        #[test]
        fn two_files_in_turn_play_without_a_stop() {
            on_pieces(4, 2);
        }

        fn a_trim_drag_shows_pictures(footage: &std::path::Path, later: bool) {
            const ROUNDS: usize = if cfg!(target_abi = "sim") { 3 } else { 1 };

            let mut rounds = Vec::new();
            while rounds.len() < ROUNDS {
                let [Some(by_updates), Some(by_seeks)] = pictures_of_a_trim_drag(footage, later)
                else {
                    return;
                };
                if by_updates >= 20 || by_updates * 2 >= by_seeks {
                    return;
                }
                rounds.push((by_updates, by_seeks));
            }
            panic!("pictures of a drag of 2 s, by updates and by seeks: {rounds:?}");
        }

        fn pictures_of_a_trim_drag(footage: &std::path::Path, later: bool) -> [Option<u64>; 2] {
            [true, false].map(|by_updates| {
                let engine = Alpha2::new(EngineConfig::default());
                let mut pictures = None;
                if super::on_a_hardware_gpu(&engine) {
                    let request = super::footage_request(footage, super::SWEPT_SECONDS);
                    $on(engine, request, |player, wait, _| {
                        let drag = super::TrimDrag {
                            footage,
                            later,
                            by_updates,
                        };
                        pictures = Some(drag.pictures_shown(player, wait));
                    });
                }
                pictures
            })
        }

        #[test]
        fn a_trim_drag_to_later_frames_shows_pictures_over_short_gops() {
            if let Some(footage) = super::noise_footage("trimmed", (3840, 2160), 10, 8) {
                a_trim_drag_shows_pictures(&footage, true);
            }
        }

        #[test]
        fn a_trim_drag_to_earlier_frames_shows_pictures_over_short_gops() {
            if let Some(footage) = super::noise_footage("trimmed", (3840, 2160), 10, 8) {
                a_trim_drag_shows_pictures(&footage, false);
            }
        }

        #[test]
        fn a_trim_drag_to_later_frames_shows_pictures_over_one_long_gop() {
            a_trim_drag_shows_pictures(&super::long_gop(), true);
        }

        #[test]
        fn a_trim_drag_to_earlier_frames_shows_pictures_over_one_long_gop() {
            a_trim_drag_shows_pictures(&super::long_gop(), false);
        }

        #[test]
        fn measure_memory_over_reopened_sources() {
            on_long_gop(|player, wait, _| super::measured_reopened_sources(player, wait));
        }

        #[test]
        fn measure_playing_the_phone_footage() {
            on_footage(true, |player, wait, _| {
                super::measured_play(player, wait, false);
            });
        }

        #[test]
        fn measure_playing_the_phone_footage_with_updates() {
            on_footage(true, |player, wait, _| {
                super::measured_play(player, wait, true);
            });
        }

        fn measured_light_updates(by: By, large_data: bool) {
            crate::measurements::measured_light_updates(by, large_data, |request, measure| {
                let engine = Alpha2::new(EngineConfig::default());
                $on(engine, request, |player, _, _| measure(player));
            });
        }

        crate::measurements::light_update_measurements!(measured_light_updates);
    };
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const RED: [f64; 3] = [1.0, 0.0, 0.0];

#[cfg(any(target_os = "android", target_os = "ios"))]
fn update_while_paused(by: By, player: &crate::Player, wait: Wait<'_>, mean: Mean<'_>) {
    use std::sync::atomic::Ordering;

    use crate::export::VIDEOS_OPENED;

    player.seek(30_000);
    assert!(wait(10, &|| player.position_ticks() == 30_000));
    std::thread::sleep(std::time::Duration::from_millis(200));
    let before = mean();
    let (shown, opened) = (
        player.frames_presented() + player.frames_dropped(),
        VIDEOS_OPENED.load(Ordering::Relaxed),
    );
    by.update(player, video_request(120_000, Some(RED)))
        .expect("update");
    assert!(
        wait(10, &|| player.shown_revision() == 1),
        "{:?}",
        player.last_error()
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        player.frames_presented() + player.frames_dropped(),
        shown + 1,
        "frames drawn by the update"
    );
    assert_eq!(player.position_ticks(), 30_000);
    assert_eq!(
        VIDEOS_OPENED.load(Ordering::Relaxed),
        opened,
        "decoders opened by the update"
    );
    let after = mean();
    eprintln!("mean before the update {before:?}, after {after:?}");
    if let Some([red, green, blue]) = after {
        assert!(red > 200.0 && green + blue < 60.0, "{after:?}");
    }
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn update_while_playing(by: By, player: &Arc<crate::Player>, wait: Wait<'_>) {
    use std::time::{Duration, Instant};

    const UPDATES: u32 = 20;

    let updater = {
        let player = Arc::clone(player);
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(5);
            while !player.is_playing() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            let started = Instant::now();
            let mut sent = 0_u32;
            while started.elapsed() < Duration::from_millis(600) || sent < UPDATES {
                let fill = sent.is_multiple_of(2).then_some(RED);
                by.update(&player, video_request(120_000, fill))
                    .expect("update");
                sent += 1;
                std::thread::sleep(Duration::from_millis(16));
            }
            assert!(
                player.is_playing(),
                "{sent} updates in {:?}",
                started.elapsed()
            );
            sent
        })
    };
    play_through(player, wait, 30, 1.0);
    let sent = updater.join().expect("updater");
    eprintln!(
        "{sent} updates while playing; frame shown last from update {}",
        player.shown_revision()
    );
    assert!(player.shown_revision() > 0);
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn long_animation() -> PathBuf {
    let path = std::env::temp_dir().join("alpha2-long-animation.png");
    let file = std::fs::File::create(&path).expect("animation file");
    let (width, height) = (1920_u32, 1080_u32);
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.set_animated(600, 0).expect("animated");
    encoder.set_frame_delay(1, 30).expect("delay");
    let mut writer = encoder.write_header().expect("header");
    let mut pixels = vec![255_u8; (width * height * 4) as usize];
    for frame in 0..600_u32 {
        let level = frame.to_le_bytes()[0];
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[0] = level;
        }
        writer.write_image_data(&pixels).expect("frame");
    }
    writer.finish().expect("animation");
    path
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn ending_while_an_animation_opens(player: &crate::Player, control: &crate::Player) {
    use std::time::{Duration, Instant};

    let path = long_animation();
    let end = 2 * alpha2_time::TICKS_PER_SECOND;
    let range = serde_json::json!({"start": 0, "end": end});
    player
        .update(crate::PlayerRequest {
            project_json: serde_json::json!({
                "schema_version": 1, "id": "animation", "name": "animation",
                "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
                    "sample_rate": 48_000},
                "sources": [{"id": "long", "locator": "long.png", "kind": "video",
                    "provider": {"format": "animated_image"}}],
                "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                    {"id": "c", "source_id": "long", "timeline_range": range, "source_range": range}
                ]}]}
            })
            .to_string(),
            assets: HashMap::from([("long".to_owned(), path.to_string_lossy().into_owned())]),
            ..crate::PlayerRequest::default()
        })
        .expect("update");
    std::thread::sleep(Duration::from_millis(300));
    let timed = |player: &crate::Player| {
        let started = Instant::now();
        player.end();
        started.elapsed()
    };
    let (took, usual) = (timed(player), timed(control));
    let _ = std::fs::remove_file(path);
    eprintln!("end() while an animation opened took {took:?}, usually {usual:?}");
    assert!(took < Duration::from_secs(1), "{took:?}");
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn seeks_beside_updates_of_another_thread_are_drawn(player: &crate::Player, wait: Wait<'_>) {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..200 {
                barrier.wait();
                player.update(video_request(120_000, None)).expect("update");
                barrier.wait();
            }
        });
        let mut lost = Vec::new();
        for round in 0..200 {
            let ticks = 4_000 * (1 + round % 25);
            barrier.wait();
            player.seek(ticks);
            barrier.wait();
            if !wait(5, &|| player.position_ticks() == ticks) {
                lost.push((round, ticks, player.position_ticks()));
            }
        }
        assert!(lost.is_empty(), "{lost:?}: {:?}", player.last_error());
    });
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn update_shortening_the_timeline(player: &crate::Player, wait: Wait<'_>) {
    player.seek(100_000);
    assert!(wait(10, &|| player.position_ticks() == 100_000));
    player.update(video_request(60_000, None)).expect("update");
    assert!(
        wait(10, &|| player.shown_revision() == 1),
        "{:?}",
        player.last_error()
    );
    assert_eq!(player.position_ticks(), 60_000);
    player.play();
    assert!(wait(10, &|| !player.is_playing()
        && player.position_ticks() < 60_000));
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn a_lost_device_is_replaced_on_the_next_frame(
    player: &crate::Player,
    wait: Wait<'_>,
    lose_device: &dyn Fn(),
) {
    player.seek(30_000);
    assert!(wait(10, &|| player.position_ticks() == 30_000));
    let presented = player.frames_presented();
    lose_device();
    player.seek(60_000);
    assert!(wait(10, &|| player.position_ticks() == 60_000));
    player.seek(90_000);
    assert!(
        wait(10, &|| player.frames_presented() > presented + 1),
        "{} frames presented after the device was lost, last error {:?}",
        player.frames_presented() - presented,
        player.last_error()
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn text_request() -> crate::PlayerRequest {
    let second = alpha2_time::TICKS_PER_SECOND;
    let clip = |id: &str, source: &str, start: i64| {
        serde_json::json!({
            "id": id, "source_id": source,
            "timeline_range": {"start": start, "end": 2 * second},
            "source_range": {"start": 0, "end": 2 * second - start}
        })
    };
    crate::PlayerRequest {
        project_json: serde_json::json!({
            "schema_version": 1, "id": "text", "name": "text",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48_000},
            "sources": [
                {"id": "fill", "kind": "generated", "generator": {"type": "fill",
                    "paint": {"type": "solid", "color": "#203040"}}},
                {"id": "words", "kind": "generated", "generator": {"type": "text",
                    "text": "Alpha", "style": {"font_size": 0.4}}}
            ],
            "timeline": {"tracks": [
                {"id": "back", "name": "Back", "kind": "video", "clips": [clip("f", "fill", 0)]},
                {"id": "text", "name": "Text", "kind": "video",
                    "clips": [clip("t", "words", second)]}
            ]}
        })
        .to_string(),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn fonts_after_the_player(engine: &Alpha2, player: &crate::Player, wait: Wait<'_>) {
    let second = alpha2_time::TICKS_PER_SECOND;
    let shown = player.frames_presented();
    player.seek(second + second / 2);
    assert!(wait(10, &|| player.last_error().is_some()), "the text drew");
    assert_eq!(player.frames_presented(), shown);
    engine
        .set_fonts(vec![FontFile {
            bytes: std::fs::read(tests_dir().join("fonts/Alpha2Fixture.ttf")).expect("font"),
            face_index: 0,
        }])
        .expect("fonts");
    player.update(text_request()).expect("update");
    assert!(
        wait(10, &|| player.shown_revision() == 1),
        "{:?}",
        player.last_error()
    );
    assert_eq!(player.frames_presented(), shown + 1);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[derive(Default)]
struct Heard(std::sync::Mutex<Vec<crate::PlayerEvent>>);

#[cfg(any(target_os = "android", target_os = "ios"))]
impl crate::PlayerListener for Heard {
    fn on_event(&self, event: crate::PlayerEvent) -> Result<(), crate::ListenerFailure> {
        self.0.lock().expect("events").push(event);
        Ok(())
    }

    fn on_end(&self) -> Result<(), crate::ListenerFailure> {
        Ok(())
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn played_timeline_events(player: &crate::Player, wait: Wait<'_>) {
    use crate::PlayerEvent;

    let heard = Arc::new(Heard::default());
    player.set_listener(Some(Arc::clone(&heard) as Arc<dyn crate::PlayerListener>));
    player.play();
    assert!(
        wait(10, &|| heard
            .0
            .lock()
            .expect("events")
            .iter()
            .any(|event| matches!(event, PlayerEvent::Ended { .. }))),
        "{:?}",
        player.last_error()
    );
    player.set_listener(None);
    let events = heard.0.lock().expect("events").clone();
    eprintln!("{} events, the last {:?}", events.len(), events.last());
    let playing = events
        .iter()
        .position(|event| matches!(event, PlayerEvent::Playing { .. }))
        .expect("playing");
    assert!(
        events[..playing].iter().all(|event| matches!(
            event,
            PlayerEvent::Frame {
                position_ticks: 0,
                ..
            }
        )),
        "{:?}",
        &events[..playing]
    );
    let events = &events[playing..];
    let frames = events
        .iter()
        .filter_map(|event| match event {
            PlayerEvent::Frame { position_ticks, .. } => Some(*position_ticks),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(frames.len() > 1, "{frames:?}");
    assert!(frames.is_sorted(), "{frames:?}");
    let ended = events
        .iter()
        .position(|event| matches!(event, PlayerEvent::Ended { .. }))
        .expect("ended");
    assert_eq!(ended, events.len() - 1, "{:?}", &events[ended..]);
    assert!(matches!(events[ended - 1], PlayerEvent::Frame { .. }));
    let last = frames.last().copied();
    assert_eq!(last, Some(player.position_ticks()));
    assert_eq!(
        events[ended],
        PlayerEvent::Ended {
            position_ticks: player.position_ticks()
        }
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn listening(player: &crate::Player) -> Arc<Heard> {
    let heard = Arc::new(Heard::default());
    player.set_listener(Some(Arc::clone(&heard) as Arc<dyn crate::PlayerListener>));
    heard
}

#[cfg(any(target_os = "android", target_os = "ios"))]
impl Heard {
    fn events(&self) -> Vec<crate::PlayerEvent> {
        self.0.lock().expect("events").clone()
    }

    fn played_frames(&self) -> Vec<i64> {
        let events = self.events();
        let playing = events
            .iter()
            .position(|event| matches!(event, crate::PlayerEvent::Playing { .. }))
            .unwrap_or(events.len());
        events[playing..]
            .iter()
            .filter_map(|event| match event {
                crate::PlayerEvent::Frame { position_ticks, .. } => Some(*position_ticks),
                _ => None,
            })
            .collect()
    }

    fn ended(&self) -> Option<i64> {
        self.events().iter().find_map(|event| match event {
            crate::PlayerEvent::Ended { position_ticks } => Some(*position_ticks),
            _ => None,
        })
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const RANGE: (i64, i64) = (30_000, 90_000);

#[cfg(any(target_os = "android", target_os = "ios"))]
const LONGEST_FRAME: i64 = alpha2_time::TICKS_PER_SECOND / 23;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn range_options(rate: f64, looping: bool) -> crate::PlayOptions {
    crate::PlayOptions {
        start_ticks: Some(RANGE.0),
        end_ticks: Some(RANGE.1),
        looping,
        rate,
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn play_a_range(player: &crate::Player, wait: Wait<'_>) {
    let heard = listening(player);
    player.play_with(range_options(1.0, false)).expect("play");
    assert!(
        wait(10, &|| heard.ended().is_some()),
        "{:?}",
        player.last_error()
    );
    let frames = heard.played_frames();
    let ended = heard.ended().expect("ended");
    eprintln!("range frames {frames:?}, ended at {ended}");
    assert!(frames.is_sorted(), "{frames:?}");
    assert!(
        frames
            .iter()
            .all(|&position| position > RANGE.0 - LONGEST_FRAME && position <= ended)
    );
    assert!(
        ended < RANGE.1 && ended > RANGE.1 - LONGEST_FRAME,
        "{ended}"
    );
    assert_eq!(player.position_ticks(), ended);
    assert!(!player.is_playing());
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn play_a_loop(player: &crate::Player, wait: Wait<'_>) {
    let heard = listening(player);
    player
        .play_with(crate::PlayOptions {
            end_ticks: Some(60_000),
            ..range_options(1.0, true)
        })
        .expect("play");
    let wraps = || {
        heard
            .played_frames()
            .windows(2)
            .filter(|pair| pair[1] < pair[0])
            .count()
    };
    assert!(wait(10, &|| wraps() >= 3), "{:?}", heard.played_frames());
    player.pause();
    assert!(wait(10, &|| !player.is_playing()));
    eprintln!("loop frames {:?}", heard.played_frames());
    assert_eq!(heard.ended(), None);
    assert!(
        heard
            .played_frames()
            .iter()
            .all(|&position| position < 60_000)
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn play_backwards(player: &crate::Player, wait: Wait<'_>) {
    let heard = listening(player);
    player.seek(RANGE.1 - 1);
    player.play_with(range_options(-1.0, false)).expect("play");
    assert!(
        wait(10, &|| heard.ended().is_some()),
        "{:?}",
        player.last_error()
    );
    let frames = heard.played_frames();
    let ended = heard.ended().expect("ended");
    eprintln!("backward frames {frames:?}, ended at {ended}");
    assert!(frames.len() >= 2, "{frames:?}");
    assert!(
        frames.windows(2).all(|pair| pair[1] <= pair[0]),
        "{frames:?}"
    );
    assert!(
        ended <= RANGE.0 && ended > RANGE.0 - LONGEST_FRAME,
        "{ended}"
    );
    assert_eq!(frames.last(), Some(&ended));
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn sound_only_at_the_projects_rate(player: &crate::Player, wait: Wait<'_>) {
    use alpha2_test_support::{Capability, skip};

    player
        .play_with(crate::PlayOptions {
            looping: true,
            ..crate::PlayOptions::default()
        })
        .expect("play");
    if !wait(3, &|| player.is_sounding()) {
        skip!(
            Capability::AudioOutput,
            "the preview did not sound: {:?}",
            player.last_error()
        );
        return;
    }
    player.pause();
    assert!(wait(10, &|| !player.is_playing()));
    let heard = listening(player);
    player
        .play_with(crate::PlayOptions {
            looping: true,
            rate: 2.0,
            ..crate::PlayOptions::default()
        })
        .expect("play");
    let playing = || {
        heard
            .events()
            .into_iter()
            .find(|event| matches!(event, crate::PlayerEvent::Playing { .. }))
    };
    assert!(wait(10, &|| playing().is_some()));
    std::thread::sleep(2 * crate::player::AUDIO_STALL);
    assert_eq!(
        playing(),
        Some(crate::PlayerEvent::Playing { sounding: false })
    );
    assert!(player.is_playing());
    assert!(!player.is_sounding());
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn assert_no_shortfall_in_each_round(missed: &[u64]) {
    let shares_its_cores_with_other_machines = cfg!(target_abi = "sim");
    let with_a_gap = missed.iter().filter(|frames| **frames > 0).count();
    let most = if shares_its_cores_with_other_machines {
        missed.len() / 2
    } else {
        0
    };
    assert!(
        with_a_gap <= most,
        "{with_a_gap} of {most} rounds: {missed:?} frames"
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn a_looped_sound_has_no_gap(player: &crate::Player, wait: Wait<'_>) {
    use alpha2_test_support::{Capability, skip};

    let heard = listening(player);
    player
        .play_with(crate::PlayOptions {
            start_ticks: Some(6_000),
            end_ticks: Some(42_000),
            looping: true,
            rate: 1.0,
        })
        .expect("play");
    if !wait(3, &|| player.is_sounding()) {
        skip!(
            Capability::AudioOutput,
            "the preview did not sound: {:?}",
            player.last_error()
        );
        return;
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
    let mut before = player.audio_shortfall();
    let wraps = || {
        heard
            .played_frames()
            .windows(2)
            .filter(|pair| pair[1] < pair[0])
            .count()
    };
    let rounds = wraps();
    let missed = (1..=4)
        .map(|round| {
            assert!(
                wait(10, &|| wraps() >= rounds + round),
                "{:?}",
                heard.played_frames()
            );
            let now = player.audio_shortfall();
            now - std::mem::replace(&mut before, now)
        })
        .collect::<Vec<_>>();
    eprintln!(
        "looped {} rounds, shortfall {missed:?} frames, sounding {}",
        wraps() - rounds,
        player.is_sounding()
    );
    assert!(player.is_sounding());
    assert_no_shortfall_in_each_round(&missed);
    assert_eq!(heard.ended(), None);
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn tone_and_silence_request() -> crate::PlayerRequest {
    let rate = 48_000_u32;
    let tone = std::env::temp_dir().join("alpha2-levels-tone.wav");
    let silence = std::env::temp_dir().join("alpha2-levels-silence.wav");
    write_pcm(&tone, rate, 2 * rate, |index| {
        let phase = f64::from(index) * TONE_HZ / f64::from(rate) * std::f64::consts::TAU;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "half of full scale stays within i16"
        )]
        let value = (phase.sin() * 16_384.0).round() as i16;
        value
    });
    write_silence(&silence, rate, 2);
    let second = alpha2_time::TICKS_PER_SECOND;
    let clip = |id: &str, source: &str| {
        serde_json::json!({"id": id, "source_id": source,
            "timeline_range": {"start": 0, "end": 2 * second},
            "source_range": {"start": 0, "end": 2 * second}})
    };
    let path = |path: &std::path::Path| path.to_string_lossy().into_owned();
    crate::PlayerRequest {
        project_json: serde_json::json!({
            "schema_version": 1, "id": "levels", "name": "levels",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": rate},
            "sources": [
                {"id": "picture", "locator": "picture.png", "kind": "image"},
                {"id": "tone", "locator": "tone.wav", "kind": "audio"},
                {"id": "silence", "locator": "silence.wav", "kind": "audio"}
            ],
            "timeline": {"tracks": [
                {"id": "video", "name": "Video", "kind": "video",
                    "clips": [clip("picture-clip", "picture")]},
                {"id": "tone", "name": "Tone", "kind": "audio",
                    "clips": [clip("tone-clip", "tone")]},
                {"id": "quiet", "name": "Quiet", "kind": "audio",
                    "clips": [clip("silence-clip", "silence")]}
            ]}
        })
        .to_string(),
        assets: HashMap::from([
            (
                "picture".to_owned(),
                path(&tests_dir().join("corpus/cross_topology_parity.png")),
            ),
            ("tone".to_owned(), path(&tone)),
            ("silence".to_owned(), path(&silence)),
        ]),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const TONE_HZ: f64 = 937.5;

#[cfg(any(target_os = "android", target_os = "ios"))]
fn levels_of_a_tone_and_a_silent_track(player: &crate::Player, wait: Wait<'_>) {
    use crate::{AudioLevels, AudioNode, PlayerEvent};
    use alpha2_test_support::{Capability, skip};

    let heard = listening(player);
    player.set_audio_levels(true);
    player.play();
    if !wait(3, &|| player.is_sounding()) {
        skip!(
            Capability::AudioOutput,
            "the preview did not sound: {:?}",
            player.last_error()
        );
        return;
    }
    let inside = || {
        heard
            .events()
            .into_iter()
            .filter_map(|event| match event {
                PlayerEvent::AudioLevels { levels } => Some(levels),
                _ => None,
            })
            .filter(|levels| (12_000..84_000).contains(&levels.timeline_sample))
            .collect::<Vec<AudioLevels>>()
    };
    assert!(
        wait(10, &|| inside().len() >= 20),
        "{:?}",
        player.last_error()
    );
    player.pause();
    let blocks = inside();
    assert!(
        blocks
            .windows(2)
            .all(|pair| pair[0].timeline_sample < pair[1].timeline_sample),
        "{:?}",
        blocks
            .iter()
            .map(|block| block.timeline_sample)
            .collect::<Vec<_>>()
    );
    let decibels = |value: f32, expected: f64| (20.0 * (f64::from(value) / expected).log10()).abs();
    let mut worst = 0.0_f64;
    for block in &blocks {
        let node = |wanted: Option<AudioNode>| {
            block
                .nodes
                .iter()
                .find(|levels| levels.node == wanted)
                .unwrap_or_else(|| panic!("no {wanted:?} in {:?}", block.nodes))
        };
        let quiet = node(Some(AudioNode::Track { id: "quiet".into() }));
        assert_eq!(
            (&quiet.peak, &quiet.rms),
            (&vec![0.0, 0.0], &vec![0.0, 0.0])
        );
        for measured in [
            node(Some(AudioNode::Track { id: "tone".into() })),
            node(None),
        ] {
            for channel in 0..2 {
                let off = decibels(measured.peak[channel], 0.5).max(decibels(
                    measured.rms[channel],
                    0.5 / std::f64::consts::SQRT_2,
                ));
                worst = worst.max(off);
                assert!(
                    off < 0.1,
                    "{off} dB in {measured:?} at {}",
                    block.timeline_sample
                );
            }
        }
    }
    eprintln!(
        "{} blocks of levels, the furthest {worst:.4} dB from the tone",
        blocks.len()
    );
    player.set_listener(None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn sounding_request() -> crate::PlayerRequest {
    let tests = tests_dir();
    crate::PlayerRequest {
        project_json: std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "audio-source".to_owned(),
                tests
                    .join("corpus/audio-only-aac-priming.m4a")
                    .to_string_lossy()
                    .into_owned(),
            ),
        ]),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn runtime_effect_request(body: &str) -> crate::PlayerRequest {
    let second = alpha2_time::TICKS_PER_SECOND;
    crate::PlayerRequest {
        project_json: serde_json::json!({
            "schema_version": 1, "id": "runtime", "name": "runtime",
            "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48_000},
            "sources": [{"id": "made", "kind": "generated", "generator": {"type": "effect",
                "effect": {"id": "studio.flat", "version": 1}}}],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
                {"id": "clip", "source_id": "made",
                    "timeline_range": {"start": 0, "end": second},
                    "source_range": {"start": 0, "end": second}}
            ]}]}
        })
        .to_string(),
        effects_json: Some(
            serde_json::json!([{"id": "studio.flat", "version": 1, "kind": "generator",
                "wgslBody": format!("fn generate(uv: vec2f) -> vec4f {{ {body} }}")}])
            .to_string(),
        ),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
const FIRST_EFFECTS: [(&str, i64); 3] = [("halftone", 1), ("glow", 2), ("film burn", 3)];

#[cfg(any(target_os = "android", target_os = "ios"))]
fn first_effects_request() -> crate::PlayerRequest {
    let second = alpha2_time::TICKS_PER_SECOND;
    let effect = |id: &str| {
        serde_json::json!({"id": id, "output": "fx", "nodes": [
            {"id": "clip", "op": {"type": "clip"}},
            {"id": "fx", "op": {"type": "effect", "input": "clip",
                "effect": {"id": format!("alpha2.effect.{id}"), "version": 1}}}]})
    };
    let clips = (0..4_i64).map(|index| {
        let source = if index % 2 == 0 { "warm" } else { "cold" };
        let mut clip = serde_json::json!({"id": format!("c{index}"), "source_id": source,
            "timeline_range": {"start": index * second,
                "end": (index + 1) * second + if index == 2 { second } else { 0 }},
            "source_range": {"start": 0, "end": second + if index == 2 { second } else { 0 }}});
        if index == 1 || index == 2 {
            let id = if index == 1 { "halftone" } else { "glow" };
            clip["composition"] = serde_json::json!({"id": id});
        }
        clip
    });
    let fill = |id: &str, red: f64| {
        serde_json::json!({"id": id, "kind": "generated", "generator": {"type": "fill",
            "paint": {"type": "solid",
                "color": {"red": red, "green": 0.3, "blue": 0.5, "alpha": 1.0}}}})
    };
    crate::PlayerRequest {
        project_json: serde_json::json!({
            "schema_version": 1, "id": "first", "name": "first",
            "settings": {"width": 1920, "height": 1080, "frame_rate": {"num": 30, "den": 1},
                "sample_rate": 48_000},
            "sources": [fill("warm", 0.9), fill("cold", 0.1)],
            "compositions": [effect("halftone"), effect("glow")],
            "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video",
                "clips": clips.collect::<Vec<_>>(),
                "transitions": [{"from_clip": "c2", "to_clip": "c3",
                    "timeline_range": {"start": 3 * second, "end": 4 * second},
                    "easing": {"type": "linear"},
                    "effect": {"id": "alpha2.transition.film-burn", "version": 1}}]}]}
        })
        .to_string(),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn time_first_effect_frames(player: &crate::Player, idle: std::time::Duration) {
    std::thread::sleep(idle);
    let shown_after = |ticks: i64| {
        let shown = player.frames_presented();
        let from = std::time::Instant::now();
        player.seek(ticks);
        while player.frames_presented() == shown && from.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
        from.elapsed().as_secs_f64() * 1000.0
    };
    for (name, second) in FIRST_EFFECTS {
        let start = second * alpha2_time::TICKS_PER_SECOND;
        let first = shown_after(start + 4_000);
        let mut later: Vec<f64> = (2..9)
            .map(|frame| shown_after(start + frame * 4_000))
            .collect();
        later.sort_by(f64::total_cmp);
        measured(&format!(
            "{name} after {idle:?} idle: first frame {first:.1} ms, later {:.1} ms",
            later[later.len() / 2]
        ));
    }
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn a_preview_scale_keeps_the_picture(player: &crate::Player, wait: Wait<'_>, mean: Mean<'_>) {
    let project: Value =
        serde_json::from_str(&video_request(120_000, None).project_json).expect("project");
    let settings = &project["settings"];
    let size = |scale: f64| {
        let side = |name: &str| {
            let pixels = settings[name].as_f64().expect("size") * scale;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a scaled test project side is a small positive number"
            )]
            let pixels = pixels.round().max(1.0) as u32;
            pixels
        };
        Some((side("width"), side("height")))
    };
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(player.rendered_size(), size(0.5));
    let half = mean();
    for scale in [0.25_f32, 1.0] {
        let shown = player.frames_presented();
        player.set_preview_scale(scale).expect("scale");
        assert!(
            wait(10, &|| player.frames_presented() > shown),
            "{:?}",
            player.last_error()
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(player.rendered_size(), size(f64::from(scale)));
        let seen = mean();
        eprintln!("preview scale {scale}: mean {seen:?}, at 0.5 {half:?}");
        if let (Some(half), Some(seen)) = (half, seen) {
            for channel in 0..3 {
                assert!(
                    (half[channel] - seen[channel]).abs() < 8.0,
                    "{seen:?} at {scale} against {half:?}"
                );
            }
        }
    }
    for scale in [0.0, 8.5, f32::NAN] {
        assert!(player.set_preview_scale(scale).is_err(), "{scale}");
    }
    assert_eq!(player.last_error(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn runtime_effect_updates(player: &crate::Player, wait: Wait<'_>, mean: Mean<'_>) {
    std::thread::sleep(std::time::Duration::from_millis(200));
    let red = mean();
    player
        .update(runtime_effect_request("return vec4f(0.0, 1.0, 0.0, 1.0);"))
        .expect("update");
    assert!(
        wait(10, &|| player.shown_revision() == 1),
        "{:?}",
        player.last_error()
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    let green = mean();
    eprintln!("runtime effect means: first body {red:?}, edited body {green:?}");
    if let (Some(red), Some(green)) = (red, green) {
        assert!(red[0] > 200.0 && red[1] < 60.0, "{red:?}");
        assert!(green[1] > 200.0 && green[0] < 60.0, "{green:?}");
    }
    assert_eq!(player.last_error(), None);
    let shown = player.frames_presented();
    player
        .update(runtime_effect_request("return nothing;"))
        .expect("update");
    assert!(
        wait(10, &|| player.last_error().is_some()),
        "a broken body drew"
    );
    let error = player.last_error().unwrap_or_default();
    assert!(
        error.contains("studio.flat@1, but its shader registration failed")
            && error.contains("nothing"),
        "{error}"
    );
    assert_eq!(player.frames_presented(), shown);
}

fn noise_footage(
    name: &str,
    (width, height): (u32, u32),
    seconds: i32,
    bits: u8,
) -> Option<PathBuf> {
    let made = std::env::temp_dir().join(format!("{name}.mp4"));
    if made.exists() {
        return Some(made);
    }
    let started = std::time::Instant::now();
    let end = i64::from(seconds) * alpha2_time::TICKS_PER_SECOND;
    let float = |value: f64| serde_json::json!({"mode": "constant", "value": {"type": "float", "value": value}});
    let project = serde_json::json!({
        "schema_version": 1, "id": name, "name": name,
        "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "noise", "kind": "generated", "generator": {"type": "effect",
            "effect": {"id": "alpha2.generator.fractal-noise", "version": 1, "params": {
                "scale": float(3.0), "complexity": float(2.5),
                "evolution": {"mode": "keyframes", "keyframes": [
                    {"time": 0, "value": {"type": "float", "value": 0.0},
                        "interpolation": {"type": "linear"}},
                    {"time": end, "value": {"type": "float", "value": 90.0 * f64::from(seconds)},
                        "interpolation": {"type": "hold"}}]}}}}}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
            {"id": "c", "source_id": "noise", "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}}]}]}
    });
    let file = std::env::temp_dir().join(format!("{name}-project.json"));
    std::fs::write(&file, project.to_string()).expect("project file");
    let (path, report) = try_export_request(
        EngineConfig::default(),
        &file.to_string_lossy(),
        (&[], &[]),
        &[],
        &format!("{name}.mp4"),
        ExportRequest {
            video_codec: Some("hevc".into()),
            bit_depth: (bits == 10).then_some(10),
            include_audio: false,
            ..ExportRequest::default()
        },
    );
    let _ = std::fs::remove_file(file);
    hevc_encoded(name, report)?;
    measured(&format!(
        "{name} made in {:.1} s",
        started.elapsed().as_secs_f64()
    ));
    Some(path)
}

#[test]
fn export_overlaps_and_draws_the_same_pictures() {
    let Some(footage) = noise_footage("overlap-wide", (3840, 2160), 2, 8) else {
        return;
    };
    let end = 2 * alpha2_time::TICKS_PER_SECOND;
    let project = serde_json::json!({
        "schema_version": 1, "id": "overlap", "name": "Overlap",
        "settings": {"width": 3840, "height": 2160, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "wide", "locator": "asset://wide", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
            {"id": "c", "source_id": "wide", "timeline_range": {"start": 0, "end": end},
                "source_range": {"start": 0, "end": end}}]}]}
    });
    let wanted = [0, 1, 29, 30, 58, 59];
    let mut shown = Vec::new();
    for (memory_warnings, overlapped) in [(0, 59), (8, 0)] {
        let engine = Alpha2::new(EngineConfig::default());
        if !on_a_hardware_gpu(&engine) {
            return;
        }
        let output = std::env::temp_dir().join(format!("overlap-{overlapped}.mp4"));
        engine.pause();
        let started = std::time::Instant::now();
        let handle = engine
            .export(
                ExportRequest {
                    project_json: project.to_string(),
                    assets: HashMap::from([(
                        "wide".to_owned(),
                        footage.to_string_lossy().into_owned(),
                    )]),
                    output_path: output.to_string_lossy().into_owned(),
                    overwrite: true,
                    ..ExportRequest::default()
                },
                Arc::new(Quiet),
            )
            .expect("export starts");
        for _ in 0..memory_warnings {
            engine.memory_warning();
        }
        engine.resume();
        let outcome = pollster::block_on(handle.outcome()).expect("export");
        let report: Value = serde_json::from_str(&outcome.report_json).expect("report");
        measured(&format!(
            "{overlapped} of 60 4K frames overlapped: {:.2} s, {}",
            started.elapsed().as_secs_f64(),
            footprint_mib()
        ));
        assert_eq!(report["frames"], 60, "{report}");
        assert_eq!(report["framesOverlapped"], overlapped, "{report}");
        shown.push(decoded_frames(&output, &wanted, (3840, 2160)));
        let _ = std::fs::remove_file(output);
    }
    let _ = std::fs::remove_file(footage);
    for ((index, overlapped), alone) in wanted.iter().zip(&shown[0]).zip(&shown[1]) {
        for (seen, expected) in overlapped.iter().zip(alone) {
            let psnr = alpha2_test_support::media::plane_psnr(seen, expected);
            assert!(psnr >= 40.0, "frame {index}: {psnr:.1} dB");
        }
    }
}

fn measured_4k_exports(
    name: &str,
    (width, height): (u32, u32),
    clip: &Value,
    compositions: &Value,
    memory_warnings: &[usize],
) {
    const FRAMES: i64 = 50;

    let engine = Alpha2::new(EngineConfig::default());
    if !on_a_hardware_gpu(&engine) {
        return;
    }
    let end = FRAMES * alpha2_time::TICKS_PER_SECOND / 30;
    let mut clip = clip.clone();
    clip["id"] = "c".into();
    clip["source_id"] = "wide".into();
    clip["timeline_range"] = serde_json::json!({"start": 0, "end": end});
    clip["source_range"] = clip["timeline_range"].clone();
    let project = serde_json::json!({
        "schema_version": 1, "id": "wide", "name": "Wide",
        "settings": {"width": width, "height": height, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "wide", "locator": "fixture://long-gop", "kind": "video"}],
        "compositions": compositions,
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [clip]}]}
    });
    let output = std::env::temp_dir().join("measured-4k.mp4");
    for &warnings in memory_warnings {
        engine.pause();
        let handle = engine
            .export(
                ExportRequest {
                    project_json: project.to_string(),
                    assets: HashMap::from([(
                        "wide".to_owned(),
                        tests_dir()
                            .join("corpus/h264-4k-long-gop.mp4")
                            .to_string_lossy()
                            .into_owned(),
                    )]),
                    output_path: output.to_string_lossy().into_owned(),
                    overwrite: true,
                    include_audio: false,
                    video_codec: Some("hevc".into()),
                    ..ExportRequest::default()
                },
                Arc::new(Quiet),
            )
            .expect("export starts");
        for _ in 0..warnings {
            engine.memory_warning();
        }
        let started = std::time::Instant::now();
        engine.resume();
        let report = pollster::block_on(handle.outcome())
            .map(|outcome| serde_json::from_str(&outcome.report_json).expect("report"));
        let elapsed = started.elapsed();
        let Some(report) = hevc_encoded(name, report) else {
            return;
        };
        assert_eq!(report["frames"], FRAMES, "{report}");
        measured(&format!(
            "{name}, {warnings} memory warnings: {:.2} ms a frame, {} overlapped, {} in place, {}",
            elapsed.as_secs_f64() * 1_000.0 / 50.0,
            report["framesOverlapped"],
            report["framesRenderedInPlace"],
            footprint_mib()
        ));
    }
    let _ = std::fs::remove_file(output);
}

#[test]
fn measure_export_4k_to_4k() {
    let plain = serde_json::json!({});
    measured_4k_exports(
        "4K to 4K",
        (3840, 2160),
        &plain,
        &serde_json::json!([]),
        &[8, 0],
    );
}

#[test]
fn measure_export_4k_to_1080p() {
    let plain = serde_json::json!({});
    measured_4k_exports(
        "4K to 1080p",
        (1920, 1080),
        &plain,
        &serde_json::json!([]),
        &[8, 0],
    );
}

#[test]
fn measure_export_4k_graded() {
    let graded = serde_json::json!([{"id": "graded", "output": "soft", "nodes": [
        {"id": "clip", "op": {"type": "clip"}},
        {"id": "grade", "op": {"type": "effect", "input": "clip",
            "effect": {"id": "alpha2.effect.lift-gamma-gain", "version": 1}}},
        {"id": "soft", "op": {"type": "effect", "input": "grade", "effect": {
            "id": "alpha2.effect.gaussian-blur", "version": 1,
            "params": {"radius": {"mode": "constant",
                "value": {"type": "float", "value": 0.004}}}}}}
    ]}]);
    let clip = serde_json::json!({"composition": {"id": "graded"}});
    measured_4k_exports("4K graded", (3840, 2160), &clip, &graded, &[8, 0]);
}

#[test]
fn measure_export_4k_three_in_a_row() {
    let plain = serde_json::json!({});
    measured_4k_exports(
        "4K in a row",
        (3840, 2160),
        &plain,
        &serde_json::json!([]),
        &[0, 0, 0],
    );
}

#[test]
fn measure_reversed_4k() {
    let reversed = serde_json::json!({"time_map": {"type": "reverse"}});
    measured_4k_exports(
        "4K reversed",
        (3840, 2160),
        &reversed,
        &serde_json::json!([]),
        &[0],
    );
}

fn pictures_project() -> String {
    let second = alpha2_time::TICKS_PER_SECOND;
    serde_json::json!({
        "schema_version": 1, "id": "pictures", "name": "Pictures",
        "settings": {"width": 160, "height": 90, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "wide", "locator": "asset://wide", "kind": "video"},
            {"id": "phone", "locator": "asset://phone", "kind": "video"}],
        "timeline": {"tracks": [{"id": "v", "name": "V", "kind": "video", "clips": [
            {"id": "a", "source_id": "wide", "timeline_range": {"start": 0, "end": 4 * second},
                "source_range": {"start": second, "end": 5 * second}},
            {"id": "b", "source_id": "phone",
                "timeline_range": {"start": 4 * second, "end": 8 * second},
                "source_range": {"start": 0, "end": 4 * second}}]}]}
    })
    .to_string()
}

fn pictures_assets() -> Option<HashMap<String, String>> {
    let wide = noise_footage("pictures-wide", (3840, 2160), 6, 8)?;
    let phone = match std::env::var_os("ALPHA2_PHONE_FOOTAGE") {
        Some(given) => PathBuf::from(given),
        None => noise_footage("pictures-phone", (1080, 1920), 5, 10)?,
    };
    measured(&format!("pictures phone clip: {}", phone.display()));
    Some(HashMap::from([
        ("wide".to_owned(), wide.to_string_lossy().into_owned()),
        ("phone".to_owned(), phone.to_string_lossy().into_owned()),
    ]))
}

fn remove_made_pictures(assets: &HashMap<String, String>) {
    let given = std::env::var_os("ALPHA2_PHONE_FOOTAGE");
    for path in assets.values() {
        if given.as_deref() != Some(std::ffi::OsStr::new(path)) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Default)]
struct Arrivals(std::sync::Mutex<Vec<(std::time::Instant, crate::FrameResult)>>);

impl crate::FramesListener for Arrivals {
    fn on_frame(&self, frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
        self.0
            .lock()
            .expect("arrivals")
            .push((std::time::Instant::now(), frame));
        Ok(())
    }

    fn on_failed(
        &self,
        index: u32,
        code: String,
        reason: String,
    ) -> Result<(), crate::ListenerFailure> {
        panic!("picture {index} failed: {code}: {reason}");
    }
}

fn timed_pictures(
    engine: &Alpha2,
    request: crate::FramesRequest,
) -> (crate::FramesSummary, Vec<f64>) {
    let arrivals = Arc::new(Arrivals::default());
    let started = std::time::Instant::now();
    let handle = engine
        .frames(
            request,
            Arc::clone(&arrivals) as Arc<dyn crate::FramesListener>,
        )
        .expect("frames start");
    let summary = pollster::block_on(handle.outcome()).expect("frames");
    let arrivals = arrivals.0.lock().expect("arrivals");
    let mut last = started;
    let times = arrivals
        .iter()
        .map(|(at, _)| {
            let took = at.duration_since(last).as_secs_f64() * 1000.0;
            last = *at;
            took
        })
        .collect();
    (summary, times)
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

fn timeline_pictures_request(assets: &HashMap<String, String>) -> crate::FramesRequest {
    let half = alpha2_time::TICKS_PER_SECOND / 2;
    crate::FramesRequest {
        project_json: pictures_project(),
        assets: assets.clone(),
        size: 160,
        entries: (0..16)
            .map(|index| crate::FrameEntry {
                time_ticks: index * half,
                path: None,
            })
            .collect(),
        ..crate::FramesRequest::default()
    }
}

fn timeline_pictures_on_the_kept_renderer(
    engine: &Arc<Alpha2>,
    assets: &HashMap<String, String>,
    before_player: &str,
) {
    let with_player = footprint_mib();
    let mut kept = Vec::new();
    let mut first = None;
    for call in 0..5 {
        let (summary, times) = timed_pictures(engine, timeline_pictures_request(assets));
        assert_eq!((summary.made, summary.failed), (16, 0));
        assert_eq!(summary.renderer, "gpu");
        if call == 0 {
            first = summary.renderer_open_ms;
            assert!(first.is_some(), "the first call opens the renderer");
        } else {
            assert_eq!(
                summary.renderer_open_ms, None,
                "call {call} opened a renderer"
            );
        }
        measured(&format!(
            "pictures kept call {call}: {:.1} ms in all, per picture {:?}; {}",
            summary.elapsed_ms,
            times.iter().map(|ms| ms.round()).collect::<Vec<_>>(),
            footprint_mib()
        ));
        kept.extend(times);
    }
    assert_eq!(
        engine.kept().opened(),
        1,
        "no renderer opened after the first call"
    );
    measured(&format!(
        "pictures median per picture on the kept renderer: {:.1} ms (warm calls {:.1} ms); \
         opened in {:.1} ms",
        median(&kept),
        median(&kept[16..]),
        first.unwrap_or_default()
    ));
    measured(&format!(
        "pictures memory: before the player {before_player}; with the player {with_player}; \
         with the player and the kept renderer {}",
        footprint_mib()
    ));
}

fn timeline_pictures_on_a_new_session_each_call(assets: &HashMap<String, String>) {
    let mut fresh = Vec::new();
    for call in 0..5 {
        let session = Alpha2::new(EngineConfig::default());
        let (summary, times) = timed_pictures(&session, timeline_pictures_request(assets));
        assert_eq!((summary.made, summary.failed), (16, 0));
        measured(&format!(
            "pictures new-session call {call}: {:.1} ms in all, renderer opened in {:?} ms; {}",
            summary.elapsed_ms,
            summary.renderer_open_ms,
            footprint_mib()
        ));
        fresh.extend(times);
    }
    measured(&format!(
        "pictures median per picture on a new session each call: {:.1} ms",
        median(&fresh)
    ));
}

/// In a test of its own so each test that times the pictures stays inside the iOS launch limit.
#[test]
fn footage_for_the_timeline_pictures_is_made() {
    let Some(assets) = pictures_assets() else {
        return;
    };
    for path in assets.values() {
        assert!(std::path::Path::new(path).exists(), "{path}");
    }
}

struct Delivered {
    descriptor: String,
    frames: std::sync::Mutex<Vec<crate::ExtractVideoFrame>>,
}

impl crate::Extractor for Delivered {
    fn describe(&self) -> String {
        self.descriptor.clone()
    }

    fn begin(&self, _context_json: String) -> Result<(), crate::ExtractorFailure> {
        Ok(())
    }

    fn pass(&self, _pass: u32, _backward: bool) -> Result<(), crate::ExtractorFailure> {
        Ok(())
    }

    fn video(&self, frame: crate::ExtractVideoFrame) -> Result<String, crate::ExtractorFailure> {
        self.frames.lock().expect("frames").push(frame);
        Ok("[]".into())
    }

    fn audio(&self, _block: crate::ExtractAudioBlock) -> Result<String, crate::ExtractorFailure> {
        Ok("[]".into())
    }

    fn end(&self) -> Result<String, crate::ExtractorFailure> {
        Ok("[]".into())
    }
}

fn source_project(kind: &str) -> String {
    serde_json::json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48000},
        "sources": [{"id": "v", "locator": "v", "kind": kind}],
        "timeline": {"tracks": []}
    })
    .to_string()
}

fn source_pictures(
    file: &std::path::Path,
    size: u32,
    times: &[i64],
) -> Option<Vec<crate::FrameResult>> {
    let arrivals = Arc::new(Arrivals::default());
    let handle = Alpha2::new(EngineConfig::default())
        .frames(
            crate::FramesRequest {
                project_json: source_project("video"),
                assets: HashMap::from([("v".to_owned(), file.to_string_lossy().into_owned())]),
                from: crate::FramesFrom::Source {
                    source_id: "v".into(),
                },
                size,
                entries: times
                    .iter()
                    .map(|&time_ticks| crate::FrameEntry {
                        time_ticks,
                        path: None,
                    })
                    .collect(),
                ..crate::FramesRequest::default()
            },
            Arc::clone(&arrivals) as Arc<dyn crate::FramesListener>,
        )
        .expect("frames start");
    let summary = pollster::block_on(handle.outcome()).expect("frames");
    if let Some(reason) = &summary.gpu_unavailable {
        alpha2_test_support::skip!(alpha2_test_support::Capability::GpuRenderer, "{reason}");
        return None;
    }
    assert_eq!(summary.renderer, "gpu");
    let mut pictures = arrivals
        .0
        .lock()
        .expect("arrivals")
        .drain(..)
        .map(|(_, frame)| frame)
        .collect::<Vec<_>>();
    pictures.sort_by_key(|frame| frame.index);
    Some(pictures)
}

#[test]
fn a_source_whose_picture_starts_late_is_drawn_to_its_last_picture() {
    let times = [
        180_000, 232_000, 236_000, 240_000, 264_000, 288_000, 296_000,
    ];
    let clip = tests_dir().join("corpus/late-video.mp4");
    let Some(pictures) = source_pictures(&clip, 192, &times) else {
        return;
    };
    let repeated = pictures
        .windows(2)
        .filter(|pair| pair[0].pixels == pair[1].pixels)
        .map(|pair| times[pair[1].index as usize])
        .collect::<Vec<_>>();
    assert_eq!(pictures.len(), times.len());
    assert_eq!(repeated, Vec::<i64>::new());
}

#[test]
fn a_source_frame_is_close_to_the_picture_an_extractor_is_given() {
    use crate::extract_cases::{case, request, settled, table};
    let table = table();
    let case = case(&table, "digest-source-h264-bt709-copy");
    let extractor = Arc::new(Delivered {
        descriptor: case["extractor"]["client"].to_string(),
        frames: std::sync::Mutex::new(Vec::new()),
    });
    let handle = cpu_engine()
        .extract(
            request(&table, &case),
            Arc::clone(&extractor) as Arc<dyn crate::Extractor>,
            None,
        )
        .expect("started");
    settled(handle, 60).expect("extraction");
    let given = extractor.frames.lock().expect("frames");
    assert!(given.len() >= 2, "{} frames", given.len());
    let times = given.iter().map(|frame| frame.time).collect::<Vec<_>>();
    let Some(pictures) =
        source_pictures(&tests_dir().join("corpus/h264-bt709-copy.mp4"), 96, &times)
    else {
        return;
    };
    assert_eq!(pictures.len(), given.len());
    for (frame, picture) in given.iter().zip(&pictures) {
        assert_eq!(
            (picture.frame_time_ticks, picture.width, picture.height),
            (frame.time, frame.width, frame.height)
        );
        assert_eq!(frame.format, "rgba8");
        let difference = picture
            .pixels
            .iter()
            .zip(&frame.data)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / f64::from(u32::try_from(picture.pixels.len()).expect("small"));
        measured(&format!(
            "source picture at {}: mean difference {difference:.3} from the extractor's",
            frame.time
        ));
        assert!(difference < 3.0, "the picture at {} differs", frame.time);
    }
}

#[test]
fn rotated_and_anamorphic_sources_come_displayed() {
    let corpus = tests_dir().join("corpus");
    let size = |name: &str| {
        source_pictures(&corpus.join(name), 1000, &[0])
            .map(|pictures| (pictures[0].width, pictures[0].height))
    };
    let Some(copy) = size("h264-bt709-copy.mp4") else {
        return;
    };
    assert_eq!(copy, (128, 96));
    assert_eq!(size("h264-bt709-transverse.mp4"), Some((96, 128)));
    assert_eq!(size("h264-bt709-vui-sar.mp4"), Some((171, 96)));
}

#[test]
fn times_past_the_end_answer_the_last_frame() {
    let file = tests_dir().join("corpus/h264-bt709-copy.mp4");
    let frame = 4_000;
    let Some(pictures) = source_pictures(
        &file,
        96,
        &[3 * frame + 100, 100_000_000, 1_000_000, 0, 236_000],
    ) else {
        return;
    };
    let drawn = pictures
        .iter()
        .map(|picture| picture.frame_time_ticks)
        .collect::<Vec<_>>();
    assert_eq!(drawn[0], 3 * frame + 100);
    assert_eq!(drawn[1], drawn[2]);
    assert!((236_000..240_000).contains(&drawn[1]), "{drawn:?}");
    assert_eq!(pictures[1].pixels, pictures[4].pixels);
    assert_eq!(pictures[2].pixels, pictures[4].pixels);
    assert_ne!(pictures[3].pixels, pictures[4].pixels);
}

#[test]
fn sixteen_pictures_of_the_phone_footage() {
    let Some(path) = std::env::var_os("ALPHA2_PHONE_FOOTAGE") else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::SampleMedia,
            "ALPHA2_PHONE_FOOTAGE is not set"
        );
        return;
    };
    let half = alpha2_time::TICKS_PER_SECOND / 2;
    let engine = Alpha2::new(EngineConfig::default());
    let mut times = Vec::new();
    for call in 0..3 {
        let (summary, took) = timed_pictures(
            &engine,
            crate::FramesRequest {
                project_json: source_project("video"),
                assets: HashMap::from([("v".to_owned(), path.to_string_lossy().into_owned())]),
                from: crate::FramesFrom::Source {
                    source_id: "v".into(),
                },
                size: 160,
                entries: (0..16)
                    .map(|index| crate::FrameEntry {
                        time_ticks: index * half,
                        path: None,
                    })
                    .collect(),
                ..crate::FramesRequest::default()
            },
        );
        assert_eq!((summary.made, summary.failed), (16, 0));
        assert_eq!(summary.renderer, "gpu");
        assert_eq!(summary.renderer_open_ms.is_some(), call == 0);
        measured(&format!(
            "source pictures call {call}: {:.1} ms in all, renderer opened in {:?} ms, per \
             picture {:?}",
            summary.elapsed_ms,
            summary.renderer_open_ms,
            took.iter().map(|ms| ms.round()).collect::<Vec<_>>()
        ));
        times.extend(took);
    }
    measured(&format!(
        "source pictures median per picture: {:.1} ms; {}",
        median(&times),
        footprint_mib()
    ));
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn write_silence(path: &std::path::Path, rate: u32, seconds: u32) {
    write_pcm(path, rate, rate * seconds, |_| 0);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn write_pcm(
    path: &std::path::Path,
    rate: u32,
    frames: u32,
    sample: impl Fn(u32) -> i16,
) {
    use std::io::Write;

    let bytes = frames * 2;
    let mut file = std::io::BufWriter::new(std::fs::File::create(path).expect("wav"));
    let mut header = Vec::new();
    header.extend(b"RIFF");
    header.extend((36 + bytes).to_le_bytes());
    header.extend(b"WAVEfmt ");
    header.extend(16_u32.to_le_bytes());
    header.extend(1_u16.to_le_bytes());
    header.extend(1_u16.to_le_bytes());
    header.extend(rate.to_le_bytes());
    header.extend((rate * 2).to_le_bytes());
    header.extend(2_u16.to_le_bytes());
    header.extend(16_u16.to_le_bytes());
    header.extend(b"data");
    header.extend(bytes.to_le_bytes());
    file.write_all(&header).expect("header");
    for index in 0..frames {
        file.write_all(&sample(index).to_le_bytes())
            .expect("samples");
    }
    file.flush().expect("flush");
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn a_preview_of_a_long_recording_ends_at_once_and_plays_from_windows() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use alpha2_host_media::audio_stream::INJECT_DECODE_DELAY_MS_PER_SECOND;

    use crate::{Player, PlayerRequest};

    const SECONDS: u32 = 3_600;
    const DECODE_DELAY_MS_PER_SECOND: u64 = 20;

    let tests = tests_dir();
    let wav = std::env::temp_dir().join("alpha2-long-silence.wav");
    write_silence(&wav, 8_000, SECONDS);
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for clip in track["clips"].as_array_mut().expect("clips") {
            clip["timeline_range"]["end"] = 600_000.into();
            clip["source_range"]["end"] = 600_000.into();
        }
    }
    let request = PlayerRequest {
        project_json: project.to_string(),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "audio-source".to_owned(),
                wav.to_string_lossy().into_owned(),
            ),
        ]),
        ..PlayerRequest::default()
    };
    let engine = Alpha2::new(EngineConfig::default());

    let player = Player::new(Arc::clone(&engine), request.clone()).expect("player");
    INJECT_DECODE_DELAY_MS_PER_SECOND.store(DECODE_DELAY_MS_PER_SECOND, Ordering::Relaxed);
    player.play();
    std::thread::sleep(Duration::from_millis(100));
    let ending = Instant::now();
    player.end();
    let took = ending.elapsed();
    INJECT_DECODE_DELAY_MS_PER_SECOND.store(0, Ordering::Relaxed);
    let whole = Duration::from_millis(DECODE_DELAY_MS_PER_SECOND * u64::from(SECONDS));
    eprintln!("end() during the audio decode took {took:?}, the whole decode {whole:?} or more");
    assert!(took < whole / 4, "{took:?}");

    let resident = || alpha2_os::process_memory().resident_bytes;
    let before = resident();
    let player = Player::new(engine, request).expect("player");
    let started = Instant::now();
    player.play();
    let until = started + Duration::from_secs(3);
    while !player.is_sounding() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    let sounding = player.is_sounding().then(|| started.elapsed());
    std::thread::sleep(Duration::from_secs(2));
    let after = resident();
    eprintln!(
        "sounding {sounding:?} after play(); resident {:?} MiB before, {:?} MiB after",
        before.map(|bytes| bytes >> 20),
        after.map(|bytes| bytes >> 20)
    );
    assert_eq!(picture_error(&player), None);
    if let (Some(before), Some(after)) = (before, after) {
        assert!(
            after.saturating_sub(before) < 128 << 20,
            "{} MiB more resident",
            after.saturating_sub(before) >> 20
        );
    }
    player.end();
    let _ = std::fs::remove_file(wav);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn silent_wav_request(
    wav: &std::path::Path,
    end_seconds: i64,
    effects: &Value,
) -> crate::PlayerRequest {
    let tests = tests_dir();
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(tests.join("cases/host-audio-export-project.json"))
            .expect("project"),
    )
    .expect("JSON");
    for track in project["timeline"]["tracks"]
        .as_array_mut()
        .expect("tracks")
    {
        for clip in track["clips"].as_array_mut().expect("clips") {
            clip["timeline_range"]["end"] = (end_seconds * alpha2_time::TICKS_PER_SECOND).into();
            clip["source_range"]["end"] = (end_seconds * alpha2_time::TICKS_PER_SECOND).into();
        }
    }
    project["timeline"]["tracks"][1]["audio"] = serde_json::json!({ "effects": effects });
    crate::PlayerRequest {
        project_json: project.to_string(),
        assets: HashMap::from([
            (
                "image-source".to_owned(),
                tests
                    .join("corpus/cross_topology_parity.png")
                    .to_string_lossy()
                    .into_owned(),
            ),
            (
                "audio-source".to_owned(),
                wav.to_string_lossy().into_owned(),
            ),
        ]),
        ..crate::PlayerRequest::default()
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn picture_error(player: &crate::Player) -> Option<String> {
    player
        .last_error()
        .filter(|error| !error.starts_with(crate::player::WITHOUT_SOUND))
}

#[cfg(target_os = "ios")]
#[test]
fn a_preview_sounds_whatever_the_projects_rate() {
    use std::time::{Duration, Instant};

    const PARTS: u32 = if cfg!(target_abi = "sim") { 4 } else { 1 };

    for rate in [48_000_u32, 44_100, 96_000] {
        let wav = std::env::temp_dir().join(format!("alpha2-rate-{rate}.wav"));
        write_pcm(&wav, rate, rate * 8, |_| 0);
        let mut request = silent_wav_request(&wav, 8, &serde_json::json!([]));
        let mut project: Value = serde_json::from_str(&request.project_json).expect("JSON");
        project["settings"]["sample_rate"] = rate.into();
        request.project_json = project.to_string();
        let player =
            crate::Player::new(Alpha2::new(EngineConfig::default()), request).expect("player");
        player.play();
        let until = Instant::now() + Duration::from_secs(5);
        while player.position_ticks() < alpha2_time::TICKS_PER_SECOND && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(player.is_sounding(), "{rate} Hz: {:?}", player.last_error());
        let ratios: Vec<f64> = (0..PARTS)
            .map(|_| {
                let (started, from) = (Instant::now(), player.position_ticks());
                std::thread::sleep(Duration::from_secs(4) / PARTS);
                #[expect(clippy::cast_precision_loss, reason = "a few seconds of ticks")]
                let seconds = (player.position_ticks() - from) as f64 / 120_000.0;
                seconds / started.elapsed().as_secs_f64()
            })
            .collect();
        measured(&format!("{rate} Hz: plays at {ratios:.3?} times real time"));
        player.end();
        let _ = std::fs::remove_file(wav);
        assert!(
            ratios.iter().any(|ratio| (ratio - 1.0).abs() < 0.03),
            "{rate} Hz: {ratios:.3?}"
        );
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn sounding_player(wav: &std::path::Path) -> Option<Arc<crate::Player>> {
    use std::time::{Duration, Instant};

    use alpha2_test_support::{Capability, skip};

    let player = crate::Player::new(
        Alpha2::new(EngineConfig::default()),
        silent_wav_request(wav, 20, &serde_json::json!([])),
    )
    .expect("player");
    player.play();
    let until = Instant::now() + Duration::from_secs(3);
    while !player.is_sounding() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(1));
    }
    if player.is_sounding() {
        return Some(player);
    }
    let error = player.last_error();
    player.end();
    skip!(
        Capability::AudioOutput,
        "the preview did not sound: {error:?}"
    );
    None
}

#[cfg(any(target_os = "android", target_os = "ios"))]
struct AudioUpdate {
    by: By,
    clip_end_seconds: i64,
    track_effects: Value,
    until_next: std::time::Duration,
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn assert_updates_cause_no_shortfall(
    name: &str,
    updates: &[AudioUpdate],
    data: Option<&LightDrag>,
) {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use alpha2_host_media::audio_stream::INJECT_DECODE_DELAY_MS_PER_SECOND;

    const DECODE_DELAY_MS_PER_SECOND: u64 = 20;
    const ROUNDS: usize = 6;
    const LAST_ROUND_START_TICKS: i64 = 12 * alpha2_time::TICKS_PER_SECOND;
    const EMULATED: bool = cfg!(any(target_abi = "sim", target_arch = "x86_64"));

    let wav = std::env::temp_dir().join(format!("alpha2-{name}.wav"));
    write_silence(&wav, 48_000, 30);
    let Some(player) = sounding_player(&wav) else {
        return;
    };
    INJECT_DECODE_DELAY_MS_PER_SECOND.store(DECODE_DELAY_MS_PER_SECOND, Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(300));
    let mut before = player.audio_shortfall();
    let started = Instant::now();
    let mut next = started;
    let mut missed = Vec::new();
    for round in updates.chunks(updates.len().div_ceil(ROUNDS)) {
        if EMULATED && player.position_ticks() > LAST_ROUND_START_TICKS {
            break;
        }
        for update in round {
            let request = silent_wav_request(&wav, update.clip_end_seconds, &update.track_effects);
            match data {
                Some(data) => data.update_beside(&player, request),
                None => update.by.update(&player, request),
            }
            .expect("update");
            next += update.until_next;
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        let now = player.audio_shortfall();
        missed.push(now - std::mem::replace(&mut before, now));
    }
    std::thread::sleep(Duration::from_millis(200));
    if let Some(last) = missed.last_mut() {
        *last += player.audio_shortfall() - before;
    }
    INJECT_DECODE_DELAY_MS_PER_SECOND.store(0, Ordering::Relaxed);
    eprintln!(
        "{} rounds of updates in {:?}: shortfall {missed:?} frames, at {} ticks, sounding {}",
        missed.len(),
        started.elapsed(),
        player.position_ticks(),
        player.is_sounding()
    );
    assert_eq!(player.last_error(), None);
    assert!(player.is_sounding());
    assert_no_shortfall_in_each_round(&missed);
    player.end();
    let _ = std::fs::remove_file(wav);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn updates_while_playing_cause_no_shortfall() {
    let updates = (0..300).map(|index| AudioUpdate {
        by: if index < 150 { By::Text } else { By::Parts },
        clip_end_seconds: if index % 2 == 0 { 19 } else { 20 },
        track_effects: serde_json::json!([]),
        until_next: std::time::Duration::from_secs(1) / 60,
    });
    assert_updates_cause_no_shortfall("update-sound", &updates.collect::<Vec<_>>(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn updates_beside_a_large_data_set_while_playing_cause_no_shortfall() {
    let updates = (0..300).map(|index| AudioUpdate {
        by: By::Parts,
        clip_end_seconds: if index % 2 == 0 { 19 } else { 20 },
        track_effects: serde_json::json!([]),
        until_next: std::time::Duration::from_secs(1) / 60,
    });
    assert_updates_cause_no_shortfall(
        "update-sound-beside-data",
        &updates.collect::<Vec<_>>(),
        Some(&LightDrag::new(true)),
    );
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn graph_changing_updates_while_playing_cause_no_shortfall() {
    use std::time::Duration;

    use serde_json::json;

    const BURST: u32 = 20;
    const TIME_TO_SETTLE: Duration = Duration::from_millis(700);

    let updates = (0..6 * BURST).map(|index| {
        let track_effects = match index % 3 {
            0 => json!([]),
            1 => json!([{ "type": "reverb", "room_size": 0.9, "damping": 0.1, "mix": { "mode": "constant", "value": 0.4 } }]),
            _ => json!([
                { "type": "reverb", "room_size": 0.6, "damping": 0.1, "mix": { "mode": "constant", "value": 0.4 } },
                { "type": "eq", "bands": [
                    { "kind": "peaking", "frequency_hz": { "mode": "constant", "value": 700.0 }, "q": { "mode": "constant", "value": 1.0 }, "gain_db": { "mode": "constant", "value": 6.0 } }
                ] },
            ]),
        };
        let burst_ends = index % BURST == BURST - 1;
        AudioUpdate {
            by: if index % 2 == 0 { By::Text } else { By::Parts },
            clip_end_seconds: 20,
            track_effects,
            until_next: if burst_ends {
                TIME_TO_SETTLE
            } else {
                Duration::from_secs(1) / 60
            },
        }
    });
    assert_updates_cause_no_shortfall("graph-update-sound", &updates.collect::<Vec<_>>(), None);
}

#[cfg(any(target_os = "android", target_os = "ios"))]
#[test]
fn an_update_whose_audio_does_not_open_is_reported_once_while_the_preview_sounds() {
    use std::time::{Duration, Instant};

    use serde_json::json;

    let wav = std::env::temp_dir().join("alpha2-unopened-update-sound.wav");
    write_silence(&wav, 48_000, 30);
    let Some(player) = sounding_player(&wav) else {
        return;
    };
    let heard = Arc::new(Heard::default());
    player.set_listener(Some(Arc::clone(&heard) as Arc<dyn crate::PlayerListener>));
    std::fs::remove_file(&wav).expect("remove");
    for end in [20, 19, 18] {
        let effects = json!([
            { "type": "reverb", "room_size": 0.9, "damping": 0.1, "mix": { "mode": "constant", "value": 0.4 } }
        ]);
        player
            .update(silent_wav_request(&wav, end, &effects))
            .expect("update");
        let until = Instant::now() + Duration::from_secs(5);
        while player.last_error().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let error = player.last_error();
    let sounding = player.is_sounding();
    player.set_listener(None);
    let failures = heard
        .0
        .lock()
        .expect("events")
        .iter()
        .filter(|event| matches!(event, crate::PlayerEvent::Failed { .. }))
        .count();
    player.end();
    eprintln!("{failures} failures, the last {error:?}, sounding {sounding}");
    assert!(
        error
            .as_ref()
            .is_some_and(|error| error.contains("audio does not mix")),
        "{error:?}"
    );
    assert!(sounding);
    assert_eq!(failures, 1);
}

/// Previews into an image reader's window, which only Android has.
#[cfg(target_os = "android")]
mod reader_window {
    use super::*;

    struct WindowReader {
        reader: std::ptr::NonNull<ndk_sys::AImageReader>,
        newest: std::cell::Cell<Option<[f64; 3]>>,
    }

    impl WindowReader {
        fn new(width: i32, height: i32) -> Self {
            /// `AIMAGE_FORMAT_RGBA_8888`, and GPU color output plus frequent CPU reads.
            const RGBA_8888: i32 = 1;
            const USAGE: u64 = 0x200 | 0x3;
            let mut reader = std::ptr::null_mut();
            // SAFETY: the out-pointer is valid; the reader is deleted on drop.
            let status = unsafe {
                ndk_sys::AImageReader_newWithUsage(
                    width,
                    height,
                    RGBA_8888,
                    USAGE,
                    4,
                    &raw mut reader,
                )
            };
            assert_eq!(status.0, 0, "AImageReader_newWithUsage");
            Self {
                reader: std::ptr::NonNull::new(reader).expect("reader"),
                newest: std::cell::Cell::new(None),
            }
        }

        /// The window, with a reference of its own for the player to take over.
        fn window(&self) -> u64 {
            let mut window = std::ptr::null_mut();
            // SAFETY: the reader is live; the window it returns belongs to it.
            let status =
                unsafe { ndk_sys::AImageReader_getWindow(self.reader.as_ptr(), &raw mut window) };
            assert_eq!(status.0, 0, "AImageReader_getWindow");
            // SAFETY: the window is live; the player releases this reference.
            unsafe { ndk_sys::ANativeWindow_acquire(window) };
            window as u64
        }

        /// The mean of the red, green and blue samples of the newest presented image, read now or
        /// by an earlier call.
        fn latest_mean(&self) -> Option<[f64; 3]> {
            let mut image = std::ptr::null_mut();
            // SAFETY: the reader is live and the image is deleted below.
            let status = unsafe {
                ndk_sys::AImageReader_acquireLatestImage(self.reader.as_ptr(), &raw mut image)
            };
            if status.0 != 0 || image.is_null() {
                return self.newest.get();
            }
            let (mut data, mut length, mut stride) = (std::ptr::null_mut(), 0, 0);
            // SAFETY: the image is live; the plane stays mapped until the image is deleted.
            let mean = unsafe {
                let read = ndk_sys::AImage_getPlaneData(image, 0, &raw mut data, &raw mut length);
                ndk_sys::AImage_getPlaneRowStride(image, 0, &raw mut stride);
                (read.0 == 0 && !data.is_null()).then(|| {
                    let bytes =
                        std::slice::from_raw_parts(data, usize::try_from(length).unwrap_or(0));
                    let mut sums = [0.0; 3];
                    let pixels = bytes.len() / 4;
                    for pixel in bytes.as_chunks::<4>().0 {
                        for (sum, value) in sums.iter_mut().zip(pixel) {
                            *sum += f64::from(*value);
                        }
                    }
                    let _ = stride;
                    #[allow(clippy::cast_precision_loss)]
                    sums.map(|sum| sum / pixels.max(1) as f64)
                })
            };
            // SAFETY: the image came from this reader and is not used after.
            unsafe { ndk_sys::AImage_delete(image) };
            if mean.is_some() {
                self.newest.set(mean);
            }
            self.newest.get()
        }
    }

    impl Drop for WindowReader {
        fn drop(&mut self) {
            // SAFETY: the reader is owned and not used after.
            unsafe { ndk_sys::AImageReader_delete(self.reader.as_ptr()) };
        }
    }

    /// Waits up to `seconds` for `done`, consuming what `reader` was shown as a compositor would, so
    /// its window always has a buffer free.
    fn wait_for(reader: Option<&WindowReader>, seconds: u64, done: impl Fn() -> bool) -> bool {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while std::time::Instant::now() < until {
            if done() {
                return true;
            }
            if let Some(reader) = reader {
                let _ = reader.latest_mean();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        done()
    }

    /// Attaches `reader`'s window to `player` and waits for its first frame; `false`, recorded as
    /// a skip, when the GPU refuses the window (the emulator's GL-only images refuse an image
    /// reader's window; their export path is tested all the same). Any other failure fails.
    fn attached(player: &crate::Player, reader: &WindowReader, width: u32, height: u32) -> bool {
        use alpha2_test_support::{Capability, skip};

        player
            .attach_window(reader.window(), width, height)
            .expect("attach");
        let shown = wait_for(Some(reader), 10, || {
            player.frames_presented() >= 1 || player.last_error().is_some()
        });
        match player.last_error() {
            Some(error) if error.starts_with(crate::player::PRESENT_REFUSED) => {
                skip!(Capability::WindowPresent, "{error}");
                false
            }
            Some(error) => panic!("{error}"),
            None => {
                assert!(shown, "no first frame in 10 s");
                true
            }
        }
    }

    fn on_window(
        engine: Arc<Alpha2>,
        request: crate::PlayerRequest,
        test: impl FnOnce(&Arc<crate::Player>, super::Wait<'_>, super::Mean<'_>),
    ) {
        let player = crate::Player::new(engine, request).expect("player");
        player_on_window(&player, test);
    }

    fn player_on_window(
        player: &Arc<crate::Player>,
        test: impl FnOnce(&Arc<crate::Player>, super::Wait<'_>, super::Mean<'_>),
    ) {
        let reader = WindowReader::new(64, 48);
        if !attached(player, &reader, 64, 48) {
            return;
        }
        test(
            player,
            &|seconds, done| wait_for(Some(&reader), seconds, done),
            &|| reader.latest_mean(),
        );
        player.end();
    }

    #[test]
    fn timeline_pictures_are_made_on_the_kept_renderer_beside_a_player() {
        let engine = Alpha2::new(EngineConfig::default());
        let Some(assets) = super::pictures_assets() else {
            return;
        };
        let before = super::footprint_mib();
        let request = crate::PlayerRequest {
            project_json: super::pictures_project(),
            assets: assets.clone(),
            ..crate::PlayerRequest::default()
        };
        on_window(Arc::clone(&engine), request, |_, _, _| {
            super::timeline_pictures_on_the_kept_renderer(&engine, &assets, &before);
        });
    }

    #[test]
    fn timeline_pictures_on_a_new_session_each_call_beside_a_player() {
        let Some(assets) = super::pictures_assets() else {
            return;
        };
        let request = crate::PlayerRequest {
            project_json: super::pictures_project(),
            assets: assets.clone(),
            ..crate::PlayerRequest::default()
        };
        on_window(Alpha2::new(EngineConfig::default()), request, |_, _, _| {
            super::timeline_pictures_on_a_new_session_each_call(&assets);
        });
        super::remove_made_pictures(&assets);
    }

    #[test]
    fn playing_a_range_stops_on_its_last_frame() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_a_range(player, wait),
        );
    }

    #[test]
    fn a_loop_goes_round_and_reports_no_end() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_a_loop(player, wait),
        );
    }

    #[test]
    fn playing_backwards_ends_at_the_range_start() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_backwards(player, wait),
        );
    }

    #[test]
    fn a_looped_preview_sounds_without_a_gap_at_the_wrap() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::sounding_request(),
            |player, wait, _| super::a_looped_sound_has_no_gap(player, wait),
        );
    }

    #[test]
    fn the_levels_of_a_tone_and_a_silent_track_reach_the_listener() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::tone_and_silence_request(),
            |player, wait, _| super::levels_of_a_tone_and_a_silent_track(player, wait),
        );
    }

    #[test]
    fn a_preview_scale_changes_the_render_size_and_keeps_the_picture() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::a_preview_scale_keeps_the_picture(player, wait, mean),
        );
    }

    #[test]
    fn playing_at_another_rate_is_silent() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::sounding_request(),
            |player, wait, _| super::sound_only_at_the_projects_rate(player, wait),
        );
    }

    #[test]
    fn a_played_timeline_reports_playing_frames_and_ended() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(60_000, None),
            |player, wait, _| super::played_timeline_events(player, wait),
        );
    }

    #[test]
    fn an_update_while_paused_draws_the_new_project_at_the_position() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::update_while_paused(By::Text, player, wait, mean),
        );
    }

    #[test]
    fn an_update_by_parts_while_paused_draws_the_new_project_at_the_position() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::update_while_paused(By::Parts, player, wait, mean),
        );
    }

    #[test]
    fn ending_while_an_animation_opens_stops_the_decode() {
        let engine = Alpha2::new(EngineConfig::default());
        let control = crate::Player::new(Arc::clone(&engine), super::video_request(120_000, None))
            .expect("player");
        on_window(
            engine,
            super::video_request(120_000, None),
            |player, _, _| super::ending_while_an_animation_opens(player, &control),
        );
    }

    #[test]
    fn seeks_beside_updates_of_another_thread_are_drawn() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| {
                super::seeks_beside_updates_of_another_thread_are_drawn(player, wait);
            },
        );
    }

    #[test]
    fn an_update_while_playing_goes_on_playing() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_while_playing(By::Text, player, wait),
        );
    }

    #[test]
    fn an_update_by_parts_while_playing_goes_on_playing() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_while_playing(By::Parts, player, wait),
        );
    }

    #[test]
    fn a_lost_device_is_replaced_on_the_next_frame() {
        for submissions in 0..=4 {
            let engine = Alpha2::new(EngineConfig::default());
            let player =
                crate::Player::new(engine, super::video_request(120_000, None)).expect("player");
            player.lossy_devices().enable();
            player_on_window(&player, |player, wait, _| {
                let Some(switch) = player.lossy_devices().newest() else {
                    alpha2_test_support::skip!(
                        alpha2_test_support::Capability::Vulkan,
                        "no Vulkan 1.2 device"
                    );
                    return;
                };
                super::a_lost_device_is_replaced_on_the_next_frame(player, wait, &|| {
                    switch.lose_after_submissions(submissions);
                });
                assert_eq!(player.lossy_devices().count(), 2);
            });
        }
    }

    #[test]
    fn an_update_that_shortens_the_timeline_clamps_the_position() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_shortening_the_timeline(player, wait),
        );
    }

    #[test]
    fn a_font_set_after_the_player_was_made_draws_after_an_update() {
        let engine = Alpha2::new(EngineConfig::default());
        on_window(
            Arc::clone(&engine),
            super::text_request(),
            |player, wait, _| super::fonts_after_the_player(&engine, player, wait),
        );
    }

    #[test]
    #[ignore = "a measurement; run it alone, as a driver keeps what a process compiled"]
    fn time_first_effect_frames_at_once() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::first_effects_request(),
            |player, _, _| {
                super::time_first_effect_frames(player, std::time::Duration::from_millis(0));
            },
        );
    }

    #[test]
    #[ignore = "a measurement; run it alone, as a driver keeps what a process compiled"]
    fn time_first_effect_frames_after_idle() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::first_effects_request(),
            |player, _, _| {
                super::time_first_effect_frames(player, std::time::Duration::from_secs(4));
            },
        );
    }

    #[test]
    fn a_preview_draws_a_runtime_effect_and_an_update_can_change_its_body() {
        on_window(
            Alpha2::new(EngineConfig::default()),
            super::runtime_effect_request("return vec4f(1.0, 0.0, 0.0, 1.0);"),
            |player, wait, mean| super::runtime_effect_updates(player, wait, mean),
        );
    }

    #[test]
    fn preview_presents_frames_into_a_window_and_survives_a_rebuild() {
        use crate::{Player, PlayerRequest};

        let tests = tests_dir();
        let engine = Alpha2::new(EngineConfig::default());
        let player = Player::new(
            engine,
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-video-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([(
                    "video-source".to_owned(),
                    tests
                        .join("corpus/h264-bt709-copy.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let reader = WindowReader::new(64, 48);
        if !attached(&player, &reader, 64, 48) {
            return;
        }
        let shown = reader.latest_mean();
        eprintln!("first frame mean {shown:?}");
        assert!(
            shown.is_some_and(|mean| mean.iter().any(|value| *value > 1.0)),
            "{shown:?}"
        );

        // One second of playing at 30 fps presents about 30 frames and stops at the end.
        play_through(
            &player,
            &|seconds, done| wait_for(Some(&reader), seconds, done),
            30,
            1.0,
        );

        // A seek shows its frame; a new window (the app's surface rebuilt) shows it again.
        player.seek(0);
        assert!(
            wait_for(Some(&reader), 10, || player.position_ticks() == 0),
            "{:?}",
            player.last_error()
        );
        player.detach_window();
        let rebuilt = WindowReader::new(64, 48);
        let before = player.frames_presented();
        player
            .attach_window(rebuilt.window(), 64, 48)
            .expect("reattach");
        assert!(
            wait_for(None, 10, || player.frames_presented() > before),
            "{:?}",
            player.last_error()
        );
        assert!(rebuilt.latest_mean().is_some());
        assert_eq!(player.last_error(), None);
        player.end();
    }

    #[test]
    fn a_preview_draws_a_clip_graded_by_a_lut() {
        let engine = Alpha2::new(EngineConfig::default());
        let (plain, graded) = (
            super::graded_still_mean(&engine, 0),
            super::graded_still_mean(&engine, super::GRADED_TICKS),
        );
        assert!(
            plain
                .iter()
                .zip(graded)
                .any(|(plain, graded)| (plain - graded).abs() > 8.0),
            "the grade leaves {plain:?} as {graded:?}"
        );
        let player = super::graded_player(engine, true);
        let reader = WindowReader::new(64, 48);
        if !attached(&player, &reader, 64, 48) {
            return;
        }
        super::seek_into_the_grade(&player, &|seconds, done| {
            wait_for(Some(&reader), seconds, done)
        });
        wait_for(Some(&reader), 2, || {
            reader
                .latest_mean()
                .is_some_and(|shown| super::within_one_step(shown, graded))
        });
        let shown = reader.latest_mean();
        assert!(
            shown.is_some_and(|shown| super::within_one_step(shown, graded)),
            "shown {shown:?}, the still {graded:?}"
        );
        player.end();
    }

    #[test]
    fn a_still_a_seek_and_a_trimmed_export_start_past_a_later_keyframe() {
        let engine = Alpha2::new(EngineConfig::default());
        let reader = WindowReader::new(320, 180);
        super::start_past_a_later_keyframe(
            &engine,
            &|player| attached(player, &reader, 320, 180),
            &|seconds, done| wait_for(Some(&reader), seconds, done),
        );
    }

    #[test]
    fn an_update_that_supplies_a_missing_lut_file_draws_the_grade() {
        use alpha2_test_support::{Capability, skip};

        let player = super::graded_player(Alpha2::new(EngineConfig::default()), false);
        let reader = WindowReader::new(64, 48);
        player
            .attach_window(reader.window(), 64, 48)
            .expect("attach");
        wait_for(Some(&reader), 10, || {
            player.frames_presented() >= 1 || player.last_error().is_some()
        });
        if let Some(error) = player
            .last_error()
            .filter(|error| error.starts_with(crate::player::PRESENT_REFUSED))
        {
            skip!(Capability::WindowPresent, "{error}");
            return;
        }
        super::an_update_supplies_the_missing_grade(&player, &|seconds, done| {
            wait_for(Some(&reader), seconds, done)
        });
        player.end();
    }

    #[test]
    fn a_preview_whose_lut_file_is_missing_opens_and_reports_it() {
        use alpha2_test_support::{Capability, skip};

        let engine = Alpha2::new(EngineConfig::default());
        let plain = super::graded_still_mean(&engine, 0);
        let player = super::graded_player(engine, false);
        let reader = WindowReader::new(64, 48);
        player
            .attach_window(reader.window(), 64, 48)
            .expect("attach");
        wait_for(Some(&reader), 10, || {
            player.frames_presented() >= 1 || player.last_error().is_some()
        });
        if let Some(error) = player
            .last_error()
            .filter(|error| error.starts_with(crate::player::PRESENT_REFUSED))
        {
            skip!(Capability::WindowPresent, "{error}");
            return;
        }
        super::open_without_the_grade(&player, &|seconds, done| {
            wait_for(Some(&reader), seconds, done)
        });
        wait_for(Some(&reader), 2, || {
            reader
                .latest_mean()
                .is_some_and(|shown| super::within_one_step(shown, plain))
        });
        let shown = reader.latest_mean();
        assert!(
            shown.is_some_and(|shown| super::within_one_step(shown, plain)),
            "shown {shown:?}, the still {plain:?}"
        );
        player.end();
    }

    #[test]
    fn preview_of_a_project_with_audio_keeps_time_without_an_output() {
        use crate::{Player, PlayerRequest};

        // A test process has no app context, so audio output cannot open; the picture keeps time by
        // the wall clock instead.
        let tests = tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-audio-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([
                    (
                        "image-source".to_owned(),
                        tests
                            .join("corpus/cross_topology_parity.png")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                    (
                        "audio-source".to_owned(),
                        tests
                            .join("corpus/audio-only-aac-priming.m4a")
                            .to_string_lossy()
                            .into_owned(),
                    ),
                ]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let reader = WindowReader::new(64, 48);
        if !attached(&player, &reader, 64, 48) {
            return;
        }
        play_through(
            &player,
            &|seconds, done| wait_for(Some(&reader), seconds, done),
            12,
            0.4,
        );
        let told = player.last_error();
        assert!(
            told.as_ref()
                .is_some_and(|told| told.starts_with(crate::player::WITHOUT_SOUND)),
            "{told:?}"
        );
        player.end();
    }

    measurements!(on_window);

    #[test]
    fn a_forward_drag_presents_frames_while_it_moves() {
        on_long_gop(|player, wait, _| super::forward_drag(player, wait));
    }

    #[test]
    fn a_scrub_on_a_window_reaches_its_last_target_and_skips_stale_seeks() {
        use crate::{Player, PlayerRequest};

        let tests = tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-video-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([(
                    "video-source".to_owned(),
                    tests
                        .join("corpus/h264-bt709-copy.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let reader = WindowReader::new(64, 48);
        if !attached(&player, &reader, 64, 48) {
            return;
        }
        super::scrub(&player, &|seconds, done| {
            wait_for(Some(&reader), seconds, done)
        });
        player.end();
    }

    #[test]
    fn a_seek_on_a_window_while_paused_draws_once_after_the_resume() {
        let engine = Alpha2::new(EngineConfig::default());
        let player = super::video_player(Arc::clone(&engine));
        let reader = WindowReader::new(64, 48);
        if !attached(&player, &reader, 64, 48) {
            return;
        }
        super::seek_while_paused(&engine, &player, &|seconds, done| {
            wait_for(Some(&reader), seconds, done)
        });
        player.end();
    }

    #[test]
    fn preview_of_a_video_presents_its_frames() {
        use crate::{Player, PlayerRequest};

        let tests = super::tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: super::gpu_frames::project(320, 180, 15),
                assets: HashMap::from([(
                    "v".to_owned(),
                    tests
                        .join("corpus/h264-padded.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let reader = WindowReader::new(320, 180);
        if !attached(&player, &reader, 320, 180) {
            return;
        }
        play_through(
            &player,
            &|seconds, done| wait_for(Some(&reader), seconds, done),
            15,
            0.5,
        );
        let before = player.frames_presented();
        player.seek(alpha2_time::TICKS_PER_SECOND / 5);
        assert!(wait_for(Some(&reader), 5, || player.position_ticks()
            == alpha2_time::TICKS_PER_SECOND / 5));
        assert!(
            wait_for(Some(&reader), 5, || player.frames_presented() > before),
            "the seek presented no frame"
        );
        assert_eq!(player.last_error(), None);
        player.end();
    }
}

/// Previews into a Metal layer, as an iOS view's.
#[cfg(target_os = "ios")]
mod metal_layer {
    use super::*;

    /// Waits up to `seconds` for `done`.
    fn wait_for(seconds: u64, done: impl Fn() -> bool) -> bool {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
        while std::time::Instant::now() < until {
            if done() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        done()
    }

    fn on_layer(
        engine: Arc<Alpha2>,
        request: crate::PlayerRequest,
        test: impl FnOnce(&Arc<crate::Player>, super::Wait<'_>, super::Mean<'_>),
    ) {
        let player = crate::Player::new(engine, request).expect("player");
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        assert!(
            wait_for(10, || player.frames_presented() >= 1),
            "{:?}",
            player.last_error()
        );
        test(&player, &|seconds, done| wait_for(seconds, done), &|| None);
        player.end();
    }

    #[test]
    fn timeline_pictures_are_made_on_the_kept_renderer_beside_a_player() {
        let engine = Alpha2::new(EngineConfig::default());
        let Some(assets) = super::pictures_assets() else {
            return;
        };
        let before = super::footprint_mib();
        let request = crate::PlayerRequest {
            project_json: super::pictures_project(),
            assets: assets.clone(),
            ..crate::PlayerRequest::default()
        };
        on_layer(Arc::clone(&engine), request, |_, _, _| {
            super::timeline_pictures_on_the_kept_renderer(&engine, &assets, &before);
        });
    }

    #[test]
    fn timeline_pictures_on_a_new_session_each_call_beside_a_player() {
        let Some(assets) = super::pictures_assets() else {
            return;
        };
        let request = crate::PlayerRequest {
            project_json: super::pictures_project(),
            assets: assets.clone(),
            ..crate::PlayerRequest::default()
        };
        on_layer(Alpha2::new(EngineConfig::default()), request, |_, _, _| {
            super::timeline_pictures_on_a_new_session_each_call(&assets);
        });
        super::remove_made_pictures(&assets);
    }

    #[test]
    fn playing_a_range_stops_on_its_last_frame() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_a_range(player, wait),
        );
    }

    #[test]
    fn a_loop_goes_round_and_reports_no_end() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_a_loop(player, wait),
        );
    }

    #[test]
    fn playing_backwards_ends_at_the_range_start() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::play_backwards(player, wait),
        );
    }

    #[test]
    fn a_looped_preview_sounds_without_a_gap_at_the_wrap() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::sounding_request(),
            |player, wait, _| super::a_looped_sound_has_no_gap(player, wait),
        );
    }

    #[test]
    fn the_levels_of_a_tone_and_a_silent_track_reach_the_listener() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::tone_and_silence_request(),
            |player, wait, _| super::levels_of_a_tone_and_a_silent_track(player, wait),
        );
    }

    #[test]
    fn a_preview_scale_changes_the_render_size_and_keeps_the_picture() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::a_preview_scale_keeps_the_picture(player, wait, mean),
        );
    }

    #[test]
    fn playing_at_another_rate_is_silent() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::sounding_request(),
            |player, wait, _| super::sound_only_at_the_projects_rate(player, wait),
        );
    }

    #[test]
    fn a_played_timeline_reports_playing_frames_and_ended() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(60_000, None),
            |player, wait, _| super::played_timeline_events(player, wait),
        );
    }

    #[test]
    fn an_update_while_paused_draws_the_new_project_at_the_position() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::update_while_paused(By::Text, player, wait, mean),
        );
    }

    #[test]
    fn an_update_by_parts_while_paused_draws_the_new_project_at_the_position() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, mean| super::update_while_paused(By::Parts, player, wait, mean),
        );
    }

    #[test]
    fn ending_while_an_animation_opens_stops_the_decode() {
        let engine = Alpha2::new(EngineConfig::default());
        let control = crate::Player::new(Arc::clone(&engine), super::video_request(120_000, None))
            .expect("player");
        on_layer(
            engine,
            super::video_request(120_000, None),
            |player, _, _| super::ending_while_an_animation_opens(player, &control),
        );
    }

    #[test]
    fn seeks_beside_updates_of_another_thread_are_drawn() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| {
                super::seeks_beside_updates_of_another_thread_are_drawn(player, wait);
            },
        );
    }

    #[test]
    fn an_update_while_playing_goes_on_playing() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_while_playing(By::Text, player, wait),
        );
    }

    #[test]
    fn an_update_by_parts_while_playing_goes_on_playing() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_while_playing(By::Parts, player, wait),
        );
    }

    #[test]
    fn a_lost_device_is_replaced_on_the_next_frame() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| {
                super::a_lost_device_is_replaced_on_the_next_frame(player, wait, &|| {
                    player.lose_device();
                });
            },
        );
    }

    #[test]
    fn an_update_that_shortens_the_timeline_clamps_the_position() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::video_request(120_000, None),
            |player, wait, _| super::update_shortening_the_timeline(player, wait),
        );
    }

    #[test]
    fn a_font_set_after_the_player_was_made_draws_after_an_update() {
        let engine = Alpha2::new(EngineConfig::default());
        on_layer(
            Arc::clone(&engine),
            super::text_request(),
            |player, wait, _| super::fonts_after_the_player(&engine, player, wait),
        );
    }

    #[test]
    #[ignore = "a measurement; run it alone, as a driver keeps what a process compiled"]
    fn time_first_effect_frames_at_once() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::first_effects_request(),
            |player, _, _| {
                super::time_first_effect_frames(player, std::time::Duration::from_millis(0));
            },
        );
    }

    #[test]
    #[ignore = "a measurement; run it alone, as a driver keeps what a process compiled"]
    fn time_first_effect_frames_after_idle() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::first_effects_request(),
            |player, _, _| {
                super::time_first_effect_frames(player, std::time::Duration::from_secs(4));
            },
        );
    }

    #[test]
    fn a_preview_draws_a_runtime_effect_and_an_update_can_change_its_body() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::runtime_effect_request("return vec4f(1.0, 0.0, 0.0, 1.0);"),
            |player, wait, mean| super::runtime_effect_updates(player, wait, mean),
        );
    }

    #[test]
    fn preview_plays_into_a_metal_layer_and_survives_a_new_one() {
        use crate::{Player, PlayerRequest};

        let tests = tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-video-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([(
                    "video-source".to_owned(),
                    tests
                        .join("corpus/h264-bt709-copy.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        assert!(
            wait_for(10, || player.frames_presented() >= 1),
            "{:?}",
            player.last_error()
        );
        super::play_through(&player, &|seconds, done| wait_for(seconds, done), 30, 1.0);
        player.detach_window();
        let rebuilt = objc2_quartz_core::CAMetalLayer::new();
        let before = player.frames_presented();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&rebuilt) as u64, 64, 48)
            .expect("reattach");
        assert!(wait_for(10, || player.frames_presented() > before));
        assert_eq!(player.last_error(), None);
        player.end();
    }

    measurements!(on_layer);

    #[test]
    fn a_forward_drag_presents_frames_while_it_moves() {
        on_long_gop(|player, wait, _| super::forward_drag(player, wait));
    }

    #[test]
    fn a_scrub_on_a_metal_layer_reaches_its_last_target_and_skips_stale_seeks() {
        use crate::{Player, PlayerRequest};

        let tests = tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-video-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([(
                    "video-source".to_owned(),
                    tests
                        .join("corpus/h264-bt709-copy.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        assert!(
            wait_for(10, || player.frames_presented() >= 1),
            "{:?}",
            player.last_error()
        );
        super::scrub(&player, &|seconds, done| wait_for(seconds, done));
        player.end();
    }

    #[test]
    fn a_seek_on_a_metal_layer_while_paused_draws_once_after_the_resume() {
        let engine = Alpha2::new(EngineConfig::default());
        let player = super::video_player(Arc::clone(&engine));
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        super::seek_while_paused(&engine, &player, &|seconds, done| wait_for(seconds, done));
        player.end();
    }

    #[test]
    fn a_preview_draws_a_clip_graded_by_a_lut() {
        let player = super::graded_player(Alpha2::new(EngineConfig::default()), true);
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        super::seek_into_the_grade(&player, &|seconds, done| wait_for(seconds, done));
        player.end();
    }

    #[test]
    fn a_still_a_seek_and_a_trimmed_export_start_past_a_later_keyframe() {
        let layer = objc2_quartz_core::CAMetalLayer::new();
        super::start_past_a_later_keyframe(
            &Alpha2::new(EngineConfig::default()),
            &|player| {
                player
                    .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 320, 180)
                    .expect("attach");
                assert!(
                    wait_for(10, || player.frames_presented() >= 1),
                    "{:?}",
                    player.last_error()
                );
                true
            },
            &|seconds, done| wait_for(seconds, done),
        );
    }

    #[test]
    fn an_update_that_supplies_a_missing_lut_file_draws_the_grade() {
        on_layer(
            Alpha2::new(EngineConfig::default()),
            super::graded_request(false),
            |player, wait, _| super::an_update_supplies_the_missing_grade(player, wait),
        );
    }

    #[test]
    fn a_preview_whose_lut_file_is_missing_opens_and_reports_it() {
        let player = super::graded_player(Alpha2::new(EngineConfig::default()), false);
        let layer = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&layer) as u64, 64, 48)
            .expect("attach");
        super::open_without_the_grade(&player, &|seconds, done| wait_for(seconds, done));
        player.end();
    }

    #[test]
    fn a_layer_the_app_releases_right_after_attaching_it_stays_valid_for_the_player() {
        use crate::{Player, PlayerRequest};

        let tests = tests_dir();
        let player = Player::new(
            Alpha2::new(EngineConfig::default()),
            PlayerRequest {
                project_json: std::fs::read_to_string(
                    tests.join("cases/host-video-export-project.json"),
                )
                .expect("project"),
                assets: HashMap::from([(
                    "video-source".to_owned(),
                    tests
                        .join("corpus/h264-bt709-copy.mp4")
                        .to_string_lossy()
                        .into_owned(),
                )]),
                ..PlayerRequest::default()
            },
        )
        .expect("player");
        let first = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&first) as u64, 64, 48)
            .expect("attach");
        // Seeks on an attached window decode and draw, so the next attach waits behind them.
        wait_for(10, || {
            player.frames_presented() >= 1 || player.last_error().is_some()
        });
        for seek in 0..8 {
            player.seek(seek * 20_000);
        }
        let second = objc2_quartz_core::CAMetalLayer::new();
        player
            .attach_window(objc2::rc::Retained::as_ptr(&second) as u64, 64, 48)
            .expect("attach");
        drop(second);
        // Time for the seeks and the attach of the released layer to run before the detach.
        std::thread::sleep(std::time::Duration::from_secs(3));
        player.detach_window();
        player.end();
        drop(first);
    }
}

#[cfg(target_os = "android")]
#[test]
fn the_memory_frame_path_stays_selectable() {
    let assets: &[(&str, &str)] = &[("v", "h264-padded.mp4")];
    let project = std::env::temp_dir().join("gpu-frames-project.json");
    std::fs::write(&project, gpu_frames::project(320, 180, 15)).expect("project file");
    // An absolute path replaces the cases directory the helper joins it to.
    let project_path = project.to_string_lossy().into_owned();
    let imports = gpu_frames::renders_surfaces("h264-padded.mp4");
    for (mode, surfaces) in [
        (crate::VideoFrameMode::Cpu, false),
        (crate::VideoFrameMode::Auto, imports),
    ] {
        let config = EngineConfig {
            video_frames: mode,
            ..EngineConfig::default()
        };
        let (path, report) =
            export_configured(config, &project_path, (assets, &[]), &[], "gpu-frames.mp4");
        check(&path, &report, false);
        let imported = report["surfaceFrames"].as_u64().expect("surfaceFrames");
        assert_eq!(
            imported > 0,
            surfaces,
            "{mode:?}: {imported} surface frames"
        );
        let _ = std::fs::remove_file(path);
    }
    let _ = std::fs::remove_file(project);
}

#[cfg(target_os = "android")]
#[test]
fn a_decoder_buffer_that_does_not_import_is_copied_through_memory_and_counted() {
    use crate::zero_copy::hooks;

    if !gpu_frames::renders_surfaces("h264-padded.mp4") {
        return;
    }
    let assets: &[(&str, &str)] = &[("v", "h264-padded.mp4")];
    let project = std::env::temp_dir().join("refused-import-project.json");
    std::fs::write(&project, gpu_frames::project(320, 180, 15)).expect("project file");
    let project_path = project.to_string_lossy().into_owned();
    for way in ["refused", "failed"] {
        let set = if way == "refused" {
            hooks::refuse_imports
        } else {
            hooks::fail_imports_without_a_fault
        };
        set(1);
        let (path, report) = try_export(
            EngineConfig::default(),
            &project_path,
            (assets, &[]),
            &[],
            &format!("{way}-import.mp4"),
        );
        set(0);
        let report =
            report.unwrap_or_else(|error| panic!("one {way} buffer failed the export: {error:?}"));
        check(&path, &report, false);
        let _ = std::fs::remove_file(path);
        let fallbacks = report["surfaceFallbacks"].as_u64().expect("fallbacks");
        let surfaces = report["surfaceFrames"].as_u64().expect("surface frames");
        assert!(fallbacks >= 1, "{way}: {report}");
        assert_eq!(surfaces + fallbacks, 15, "{way}: {report}");
    }
    let _ = std::fs::remove_file(&project);
}

#[cfg(target_os = "android")]
mod gpu_frames {
    //! Frames decoded into GPU buffers and imported, against the same frames decoded into
    //! memory.

    use std::sync::Arc;

    use alpha2_android_media::{AndroidSurface, AndroidVideo, VideoOutput};
    use alpha2_engine::{EngineProject, Exporter, QualityProfile, TextTextures};
    use alpha2_gpu::GpuContext;
    use alpha2_host_media::encode::PlaneBuffer;
    use alpha2_host_media::video_stream::{
        BackendImage, DecodePreference, StreamOptions, VideoBackends, VideoStream,
    };
    use alpha2_host_pipeline::export::{ExportRenderer, StreamSources, VideoSink, export_video};
    use alpha2_media::{CancelToken, EncodeError, PixelLayout, SourceId};
    use alpha2_native_gpu::{AhbImporter, open_for_ahb_import};
    use alpha2_render::Renderer;
    use alpha2_test_support::{Capability, skip};
    use alpha2_time::MediaTime;

    use super::tests_dir;
    use crate::zero_copy::{DeviceRequest, GpuFrames};

    const CONVERSION_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

    /// A project of `width` x `height` at 30 fps showing source `v` from its start for `frames`
    /// frames.
    pub(super) fn project(width: u32, height: u32, frames: i64) -> String {
        let end = frames * alpha2_time::TICKS_PER_SECOND / 30;
        serde_json::json!({
            "schema_version": 1,
            "id": "gpu-frames",
            "name": "GPU frames",
            "settings": {
                "width": width,
                "height": height,
                "frame_rate": { "num": 30, "den": 1 },
                "sample_rate": 48000,
            },
            "sources": [{ "id": "v", "locator": "asset://v", "kind": "video" }],
            "timeline": { "tracks": [{
                "id": "video",
                "name": "Video",
                "kind": "video",
                "clips": [{
                    "id": "clip",
                    "source_id": "v",
                    "timeline_range": { "start": 0, "end": end },
                    "source_range": { "start": 0, "end": end },
                }],
            }]},
        })
        .to_string()
    }

    /// Whether this device decodes `name` into surfaces it imports; skipped when not.
    pub(super) fn renders_surfaces(name: &str) -> bool {
        importer().is_some_and(|(_, importer)| {
            hardware_stream(
                name,
                VideoOutput::Surfaces {
                    ten_bit: importer.supports_ten_bit(),
                },
            )
            .is_some()
        })
    }

    fn importer() -> Option<(GpuContext, AhbImporter)> {
        let request = alpha2_gpu::ProductRequest::default();
        let request = GpuContext::request_product_opened(&request, open_for_ahb_import);
        let opened = match pollster::block_on(request) {
            Ok(opened) => opened,
            Err(error) => {
                skip!(Capability::AhbImport, "no GPU device: {error}");
                return None;
            }
        };
        let Some(device) = opened.accepted else {
            skip!(Capability::AhbImport, "{}", opened.refusals);
            return None;
        };
        let importer = device
            .importer(opened.context.clone())
            .expect("an importer");
        Some((opened.context, importer))
    }

    fn importing() -> Option<(GpuContext, GpuFrames)> {
        let (gpu, frames) = match crate::zero_copy::open(&DeviceRequest::Product, true) {
            Ok(opened) => opened,
            Err(error) => {
                skip!(Capability::AhbImport, "no GPU device: {error}");
                return None;
            }
        };
        let Some(frames) = frames else {
            skip!(
                Capability::AhbImport,
                "the GPU device does not import decoder buffers"
            );
            return None;
        };
        Some((gpu, frames))
    }

    /// Whether `name` decodes on the emulator's host-backed decoder, recorded as a skip. Those
    /// stand in for hardware but are no device's decoder: they keep the left columns of a
    /// left-cropped picture, which nothing in their output tells apart from a correct crop, so
    /// the comparisons of a device decoder's two paths leave them out.
    fn emulated(name: &str) -> bool {
        let path = tests_dir().join("corpus").join(name);
        let reader = alpha2_container::open(&path).expect("open");
        let Some(track) = reader
            .tracks()
            .iter()
            .find(|track| track.video.is_some())
            .cloned()
        else {
            return false;
        };
        match alpha2_android_media::MediaCodecVideo::open(
            &track,
            alpha2_host_media::video_stream::BackendKind::Hardware,
            VideoOutput::ByteBuffers,
        ) {
            Ok(session) if session.component().starts_with("c2.goldfish.") => {
                skip!(
                    Capability::HardwareVideoDecode,
                    "{name}: {} is the emulator's decoder",
                    session.component()
                );
                true
            }
            _ => false,
        }
    }

    /// A stream of `name`; the reference in memory may fall back to software, which decodes the
    /// same pictures, and the surface stream stays on hardware, which alone renders surfaces.
    fn hardware_stream(name: &str, output: VideoOutput) -> Option<VideoStream> {
        let preference = match output {
            VideoOutput::ByteBuffers => DecodePreference::Auto,
            VideoOutput::Surfaces { .. } => DecodePreference::Hardware,
        };
        let opened = VideoStream::open_file(
            &tests_dir().join("corpus").join(name),
            Arc::new(AndroidVideo { output }),
            StreamOptions {
                preference,
                ..StreamOptions::default()
            },
        );
        match opened {
            Ok(stream) => Some(stream),
            Err(error) => {
                skip!(
                    Capability::HardwareVideoDecode,
                    "{name} has no hardware decoder: {error}"
                );
                None
            }
        }
    }

    /// The texture's texels, rows packed, and bytes per texel.
    fn read(gpu: &GpuContext, texture: &wgpu::Texture) -> (Vec<u8>, usize) {
        let size = texture.size();
        let texel = texture
            .format()
            .block_copy_size(None)
            .expect("plain format") as usize;
        let row = size.width as usize * texel;
        let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("plane readback"),
            size: (padded * size.height as usize) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(u32::try_from(padded).expect("row size")),
                    rows_per_image: Some(size.height),
                },
            },
            size,
        );
        gpu.submit([encoder.finish()]);
        gpu.map_async(&buffer.slice(..), wgpu::MapMode::Read, |result| {
            result.expect("mapped");
        });
        gpu.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(std::time::Duration::from_secs(10)),
        })
        .expect("readback finishes");
        let mapped = buffer.slice(..).get_mapped_range().expect("mapped range");
        let packed = mapped
            .chunks(padded)
            .flat_map(|line| &line[..row])
            .copied()
            .collect();
        drop(mapped);
        buffer.unmap();
        (packed, texel)
    }

    /// Sample `index` of a row of `bytes`, `width` bytes per sample: 8-bit as is, 16-bit as its
    /// 10-bit code.
    fn sample(row: &[u8], index: usize, width: usize) -> i32 {
        if width == 1 {
            i32::from(row[index])
        } else {
            i32::from(u16::from_le_bytes([row[index * 2], row[index * 2 + 1]]) >> 6)
        }
    }

    /// The largest code difference between `cpu` (`stride` bytes per row) and `gpu` (packed,
    /// `gpu_width` samples per row) over `area`, `(x, y, columns, rows)` in samples from each
    /// side's own origin.
    struct Planes<'a> {
        cpu: &'a [u8],
        stride: usize,
        cpu_origin: (usize, usize),
        gpu: &'a [u8],
        gpu_width: usize,
        gpu_origin: (usize, usize),
        /// Samples per texel on the GPU side, and which of them this compares.
        gpu_step: (usize, usize),
        cpu_step: (usize, usize),
        bytes: usize,
    }

    impl Planes<'_> {
        fn max_difference(&self, columns: usize, rows: usize) -> (i32, usize) {
            let mut most = 0;
            let mut unpadded = 0;
            for y in 0..rows {
                let cpu_row = &self.cpu[(self.cpu_origin.1 + y) * self.stride..];
                let gpu_row = &self.gpu
                    [(self.gpu_origin.1 + y) * self.gpu_width * self.bytes * self.gpu_step.0..];
                for x in 0..columns {
                    let cpu = sample(
                        cpu_row,
                        (self.cpu_origin.0 + x) * self.cpu_step.0 + self.cpu_step.1,
                        self.bytes,
                    );
                    let at = (self.gpu_origin.0 + x) * self.gpu_step.0 + self.gpu_step.1;
                    let gpu = sample(gpu_row, at, self.bytes);
                    if self.bytes == 2
                        && u16::from_le_bytes([gpu_row[at * 2], gpu_row[at * 2 + 1]]) & 63 != 0
                    {
                        unpadded += 1;
                    }
                    most = most.max((cpu - gpu).abs());
                }
            }
            (most, unpadded)
        }
    }

    /// Decodes `name` into memory and into GPU buffers, imports each GPU buffer, and returns the
    /// frame count and the largest luma and chroma code differences over the visible area.
    #[allow(clippy::too_many_lines)]
    fn compare(name: &str) -> Option<(usize, i32, i32)> {
        let (gpu, decoder_buffers) = importer()?;
        let mut memory = hardware_stream(name, VideoOutput::ByteBuffers)?;
        let mut surfaces = hardware_stream(
            name,
            VideoOutput::Surfaces {
                ten_bit: decoder_buffers.supports_ten_bit(),
            },
        )?;
        let cancel = CancelToken::default();
        let (mut frames, mut luma, mut chroma) = (0, 0, 0);
        loop {
            let (cpu, surface) = match (
                memory.next(&cancel).expect("memory frame"),
                surfaces.next(&cancel).expect("surface frame"),
            ) {
                (Some(cpu), Some(surface)) => (cpu, surface),
                (None, None) => break,
                (cpu, surface) => panic!(
                    "{name}: frame {frames} exists in one path only ({} {})",
                    cpu.is_some(),
                    surface.is_some()
                ),
            };
            assert_eq!(cpu.facts.pts, surface.facts.pts, "{name}: frame {frames}");
            let (shown, gpu_shown) = (cpu.facts.visible_rect, surface.facts.visible_rect);
            assert_eq!(
                (shown.width, shown.height),
                (gpu_shown.width, gpu_shown.height),
                "{name}: visible sizes"
            );
            let BackendImage::Cpu { format, planes } = &cpu.image else {
                panic!("{name}: the byte-buffer session produced a surface");
            };
            let BackendImage::Surface(lease) = &surface.image else {
                panic!("{name}: the hardware session did not render into a surface");
            };
            let android = lease
                .as_any()
                .downcast_ref::<AndroidSurface>()
                .expect("an Android surface");
            let scope = gpu.device().push_error_scope(wgpu::ErrorFilter::Validation);
            // SAFETY: the importer keeps the lease, so the buffer lives and is not rewritten
            // until the conversion has read it.
            let imported = unsafe {
                decoder_buffers.import(
                    android.hardware_buffer(),
                    android.ten_bit(),
                    Box::new(Arc::clone(lease)),
                )
            }
            .unwrap_or_else(|error| panic!("{name}: {error}"));
            let [y_texture, uv_texture] = imported.lease.textures();
            let (y, bytes) = read(&gpu, y_texture);
            let (uv, _) = read(&gpu, uv_texture);
            assert!(
                pollster::block_on(scope.pop()).is_none(),
                "{name}: GPU validation error"
            );
            if frames == 0 {
                eprintln!(
                    "{name}: memory {:?} {}x{} visible {shown:?}; surface {:?} visible {gpu_shown:?}",
                    format, planes[0].width, planes[0].height, imported.coded_size
                );
            }
            let gpu_width = imported.coded_size[0] as usize;
            let (columns, rows) = (shown.width as usize, shown.height as usize);
            let origin = |rect: alpha2_media::Rect, shift: u32| {
                ((rect.x >> shift) as usize, (rect.y >> shift) as usize)
            };
            let (difference, unpadded) = Planes {
                cpu: &planes[0].bytes,
                stride: planes[0].stride as usize,
                cpu_origin: origin(shown, 0),
                gpu: &y,
                gpu_width,
                gpu_origin: origin(gpu_shown, 0),
                gpu_step: (1, 0),
                cpu_step: (1, 0),
                bytes,
            }
            .max_difference(columns, rows);
            luma = luma.max(difference);
            assert_eq!(unpadded, 0, "{name}: 10-bit luma not stored as code << 6");
            let chroma_size = (columns.div_ceil(2), rows.div_ceil(2));
            let chroma_width = gpu_width.div_ceil(2);
            for component in 0..2 {
                let (cpu_plane, cpu_step) = if format.interleaved_chroma {
                    (&planes[1], (2, component))
                } else {
                    (&planes[1 + component], (1, 0))
                };
                let (difference, unpadded) = Planes {
                    cpu: &cpu_plane.bytes,
                    stride: cpu_plane.stride as usize,
                    cpu_origin: origin(shown, 1),
                    gpu: &uv,
                    gpu_width: chroma_width,
                    gpu_origin: origin(gpu_shown, 1),
                    gpu_step: (2, component),
                    cpu_step,
                    bytes,
                }
                .max_difference(chroma_size.0, chroma_size.1);
                chroma = chroma.max(difference);
                assert_eq!(unpadded, 0, "{name}: 10-bit chroma not stored as code << 6");
            }
            frames += 1;
        }
        eprintln!("{name}: {frames} frames, largest code difference luma {luma} chroma {chroma}");
        Some((frames, luma, chroma))
    }

    #[test]
    fn imported_decoder_buffers_equal_the_decoded_planes() {
        for name in [
            "h264-padded.mp4",
            "h264-bt709-crop-left.mp4",
            "hevc-padded.mp4",
            "hevc-main10-padded.mp4",
            "h264-1080p.mp4",
        ] {
            // A fixture the device does not decode in hardware is skipped (recorded); the rest
            // are still compared.
            if emulated(name) {
                continue;
            }
            let Some((frames, luma, chroma)) = compare(name) else {
                continue;
            };
            assert!(frames > 0, "{name}: no frames");
            assert!(
                luma <= 1 && chroma <= 1,
                "{name}: luma {luma} chroma {chroma}"
            );
        }
    }

    /// Every rendered plane of a project showing the fixture, decoded by `decoders` and, with
    /// `import`, imported from GPU buffers.
    fn render(
        renderer: &Renderer,
        name: &str,
        (width, height): (u32, u32),
        decoders: Arc<dyn VideoBackends>,
        import: Option<Arc<dyn alpha2_host_pipeline::export::SurfaceImport>>,
    ) -> Vec<Vec<u8>> {
        struct Collect(Vec<Vec<u8>>);
        impl VideoSink for Collect {
            fn write_video(
                &mut self,
                _index: u64,
                _time: MediaTime,
                _layout: PixelLayout,
                planes: &[PlaneBuffer],
            ) -> Result<(), EncodeError> {
                self.0.push(
                    planes
                        .iter()
                        .flat_map(|plane| plane.bytes.clone())
                        .collect(),
                );
                Ok(())
            }
        }
        let snapshot = EngineProject::new(
            alpha2_model::Project::from_json(&project(width, height, 12)).expect("project"),
        )
        .expect("snapshot");
        let mut exporter = Exporter::for_project(
            &snapshot,
            QualityProfile::export(),
            alpha2_media::VideoCodec::H264,
        )
        .expect("exporter");
        let path = tests_dir().join("corpus").join(name);
        let mut sources = StreamSources::new(move |_: &SourceId| {
            crate::export::open_source(
                &path,
                Arc::clone(&decoders),
                StreamOptions {
                    preference: DecodePreference::Hardware,
                    ..StreamOptions::default()
                },
            )
        });
        if let Some(import) = import {
            sources = sources.with_surface_import(import);
        }
        let mut sink = Collect(Vec::new());
        export_video(
            &snapshot,
            &mut exporter,
            (ExportRenderer::Gpu(renderer), None),
            &mut TextTextures::new(),
            &mut sources,
            &mut sink,
            (
                &alpha2_host_pipeline::export::FrameBudget::new(1 << 30),
                &CancelToken::default(),
            ),
            &mut (),
        )
        .unwrap_or_else(|error| panic!("{name}: {error}"));
        sink.0
    }

    #[test]
    fn a_dropped_plane_lease_lets_its_decoder_buffer_go_without_another_import() {
        let Some((gpu, frames)) = importing() else {
            return;
        };
        let name = "h264-padded.mp4";
        if emulated(name) {
            return;
        }
        let mut renderer = Renderer::new(gpu.clone());
        renderer.register_builtins().expect("built-in effects");
        let Ok(mut stream) = VideoStream::open_file(
            &tests_dir().join("corpus").join(name),
            Arc::clone(&frames.decoders),
            StreamOptions {
                preference: DecodePreference::Hardware,
                ..StreamOptions::default()
            },
        ) else {
            skip!(
                Capability::HardwareVideoDecode,
                "{name} has no hardware decoder"
            );
            return;
        };
        let size = alpha2_render::RenderSize::new(320, 180).expect("size");
        let cancel = CancelToken::default();
        let mut surfaces = Vec::new();
        for index in 0..3 {
            let frame = stream.next(&cancel).expect("decodes").expect("a frame");
            let BackendImage::Surface(lease) = &frame.image else {
                panic!("frame {index} is not a surface");
            };
            surfaces.push(Arc::downgrade(lease));
            let prepared = frames
                .import
                .prepare(
                    &renderer,
                    size.into(),
                    alpha2_render::ColorPolicy::RejectHdr,
                    &frame.facts,
                    lease,
                )
                .unwrap_or_else(|error| panic!("frame {index}: {error}"));
            gpu.poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .expect("the renderer's work finishes");
            drop(prepared);
        }
        drop(stream);
        let alive = || {
            surfaces
                .iter()
                .filter(|surface| surface.strong_count() > 0)
                .count()
        };
        let deadline = std::time::Instant::now() + CONVERSION_DEADLINE;
        while alive() > 0 && std::time::Instant::now() < deadline {
            frames.import.collect();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(alive(), 0, "decoder buffers still held");
    }

    #[test]
    fn rendered_frames_match_between_the_memory_and_gpu_paths() {
        let Some((gpu, frames)) = importing() else {
            return;
        };
        let mut renderer = Renderer::new(gpu);
        renderer.register_builtins().expect("built-in effects");
        for name in ["h264-padded.mp4", "hevc-main10-padded.mp4"] {
            if emulated(name) || !renders_surfaces(name) {
                continue;
            }
            let memory = render(
                &renderer,
                name,
                (320, 180),
                Arc::new(AndroidVideo::default()),
                None,
            );
            let surfaces = render(
                &renderer,
                name,
                (320, 180),
                Arc::clone(&frames.decoders),
                Some(Arc::clone(&frames.import)),
            );
            assert_eq!(memory.len(), surfaces.len(), "{name}: frame count");
            let most = memory
                .iter()
                .zip(&surfaces)
                .flat_map(|(a, b)| a.iter().zip(b))
                .map(|(a, b)| a.abs_diff(*b))
                .max()
                .unwrap_or(0);
            let differing = memory
                .iter()
                .zip(&surfaces)
                .flat_map(|(a, b)| a.iter().zip(b))
                .filter(|(a, b)| a != b)
                .count();
            eprintln!(
                "{name}: {} rendered frames, largest difference {most}, {differing} samples differ",
                memory.len()
            );
            assert!(most <= 1, "{name}: largest difference {most}");
        }
    }
}

#[test]
fn an_aac_streams_waveform_holds_each_channels_tone() {
    let request = crate::WaveformRequest {
        path: tests_dir()
            .join("corpus/audio-aac-quad.mp4")
            .to_string_lossy()
            .into_owned(),
        stream: None,
        base_bucket: 4_800,
        levels: 2,
    };
    let handle = Alpha2::new(EngineConfig::default())
        .waveform(request)
        .expect("started");
    let waveform = pollster::block_on(handle.outcome()).expect("waveform");
    assert_eq!(waveform.sample_rate, 48_000);
    assert!(
        waveform.frames.abs_diff(24_000) <= 1_024,
        "{}",
        waveform.frames
    );
    let finest = &waveform.levels[0];
    assert_eq!(finest.bucket_samples, 4_800);
    assert_eq!(finest.channels.len(), 4);
    for (channel, buckets) in finest.channels.iter().enumerate() {
        let middle = &crate::samples::floats(buckets)[3 * 2..3 * 3];
        let (min, max, rms) = (middle[0], middle[1], middle[2]);
        assert!((0.25..0.35).contains(&max), "channel {channel}: max {max}");
        assert!(
            (-0.35..-0.25).contains(&min),
            "channel {channel}: min {min}"
        );
        assert!((0.18..0.25).contains(&rms), "channel {channel}: rms {rms}");
    }
}

fn conform_one(kind: &str, path: &std::path::Path) -> Value {
    let mut project: Value = serde_json::from_str(
        &std::fs::read_to_string(
            tests_dir().join("cases/host-first-frame-small-layer-project.json"),
        )
        .expect("project"),
    )
    .expect("JSON");
    project["sources"][0]["kind"] = kind.into();
    let request = crate::ConformRequest {
        project_json: project.to_string(),
        assets: HashMap::from([("still".to_owned(), path.to_string_lossy().into_owned())]),
        ..crate::ConformRequest::default()
    };
    let handle = Alpha2::new(EngineConfig::default())
        .conform(request)
        .expect("started");
    serde_json::from_str(&pollster::block_on(handle.outcome()).expect("conform")).expect("JSON")
}

#[test]
fn a_source_no_decoder_here_reads_is_unsupported_with_the_reason() {
    let result = conform_one("video", &tests_dir().join("corpus/bt2020-sdr.mkv"));
    let original = &result["catalog"]["assets"][0]["original"];
    assert_eq!(original["state"], "unsupported", "{result}");
    assert!(
        original["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{result}"
    );
    let issue = &result["report"]["sources"][0]["issues"][0];
    assert_eq!(issue["kind"], "unsupported", "{result}");
    assert_eq!(issue["blocking"], true, "{result}");
}

#[test]
fn a_clip_a_decoder_here_reads_is_online_with_its_probed_fingerprint() {
    let path = tests_dir().join("corpus/h264-bt709-copy.mp4");
    let result = conform_one("video", &path);
    assert_eq!(result["report"]["ready"], true, "{result}");
    let handle = Alpha2::new(EngineConfig::default())
        .probe(crate::ProbeRequest {
            paths: vec![path.to_string_lossy().into_owned()],
            hash: false,
        })
        .expect("started");
    let probed: Value =
        serde_json::from_str(&pollster::block_on(handle.outcome()).expect("probe")).expect("JSON");
    assert_eq!(
        result["catalog"]["assets"][0]["original"]["fingerprint"],
        probed["files"][0]["fingerprint"]
    );
}

#[test]
fn the_phone_footage_is_online_with_a_size_a_rate_and_a_duration() {
    let Some(path) = std::env::var_os("ALPHA2_PHONE_FOOTAGE") else {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::SampleMedia,
            "ALPHA2_PHONE_FOOTAGE is not set"
        );
        return;
    };
    let result = conform_one("video", std::path::Path::new(&path));
    assert_eq!(result["report"]["ready"], true, "{result}");
    let fingerprint = &result["catalog"]["assets"][0]["original"]["fingerprint"];
    let video = &fingerprint["streams"]["video"];
    assert!(
        video["width"].as_u64().is_some_and(|width| width > 0),
        "{result}"
    );
    assert!(
        video["height"].as_u64().is_some_and(|height| height > 0),
        "{result}"
    );
    assert!(video["frame_rate"]["num"].as_u64().is_some(), "{result}");
    assert!(
        fingerprint["duration_ticks"]
            .as_i64()
            .is_some_and(|ticks| ticks > 0),
        "{result}"
    );
}

pub(crate) fn sound_project(seconds: i64, clips: i64) -> String {
    use serde_json::json;

    const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;
    let range = |start: i64, end: i64| json!({"start": start, "end": end});
    let sounding = (0..clips)
        .map(|clip| {
            let start = seconds * SECOND * clip / clips;
            let end = seconds * SECOND * (clip + 1) / clips;
            let skipped = clip * SECOND / 4;
            json!({"id": format!("clip-{clip}"), "source_id": "sound",
                "timeline_range": range(start, end),
                "source_range": range(start + skipped, end + skipped)})
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1, "id": "cuts", "name": "Cuts",
        "settings": {"width": 64, "height": 48, "frame_rate": {"num": 30, "den": 1},
            "sample_rate": 48_000},
        "sources": [{"id": "sound", "locator": "fixture://sound", "kind": "audio"}],
        "timeline": {"tracks": [
            {"id": "track", "name": "Sound", "kind": "audio", "clips": sounding}]}
    })
    .to_string()
}

pub(crate) fn sound_export_time(
    project: String,
    sound: &std::path::Path,
    output: &std::path::Path,
) -> std::time::Duration {
    let started = std::time::Instant::now();
    let handle = Alpha2::new(EngineConfig::default())
        .export(
            ExportRequest {
                project_json: project,
                assets: HashMap::from([("sound".to_owned(), sound.to_string_lossy().into_owned())]),
                output_path: output.to_string_lossy().into_owned(),
                overwrite: true,
                include_audio: true,
                include_video: Some(false),
                ..ExportRequest::default()
            },
            Arc::new(Quiet),
        )
        .expect("export starts");
    pollster::block_on(handle.outcome()).expect("export");
    started.elapsed()
}

#[test]
fn a_cut_mixes_within_the_ring() {
    const CUTS: i64 = 19;
    let ring = std::time::Duration::from_millis(171);
    let temp = |name: &str| std::env::temp_dir().join(name);
    let (wav, sound, output) = (
        temp("alpha2-cuts.wav"),
        temp("alpha2-cuts.m4a"),
        temp("alpha2-cuts-mix.m4a"),
    );
    write_pcm(&wav, 48_000, 24 * 48_000, |index| {
        let mixed = index.wrapping_mul(0x9e37_79b9) ^ (index >> 7).wrapping_mul(0x85eb_ca6b);
        i16::try_from((mixed >> 13) % 401).expect("small") - 200
    });
    sound_export_time(sound_project(24, 1), &wav, &sound);
    let fastest = |clips: i64| {
        (0..4)
            .map(|_| sound_export_time(sound_project(10, clips), &sound, &output))
            .min()
            .expect("a run")
    };
    let (whole, cut) = (fastest(1), fastest(CUTS + 1));
    let each = cut.saturating_sub(whole) / u32::try_from(CUTS).expect("small");
    measured(&format!(
        "10 s of sound take {whole:.1?} in one clip and {cut:.1?} with {CUTS} cuts: {each:.1?} a cut"
    ));
    for path in [wav, sound, output] {
        let _ = std::fs::remove_file(path);
    }
    assert!(each < ring, "{each:?} a cut");
}
