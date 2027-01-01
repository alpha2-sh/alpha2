use std::path::Path;

use alpha2_test_support::scratch_dir;
use serde_json::json;

use super::*;

const SECOND: i64 = alpha2_time::TICKS_PER_SECOND;

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn picture(path: &Path) {
    std::fs::copy(tests_file("corpus/parity-image.png"), path).expect("copy");
}

fn pictures_project(ids: &[&str]) -> Value {
    let sources = ids
        .iter()
        .map(|id| json!({"id": id, "kind": "image", "locator": id}))
        .collect::<Vec<_>>();
    let clips = (0_i64..)
        .zip(ids)
        .map(|(index, id)| {
            json!({"id": format!("clip-{id}"), "source_id": id,
                "timeline_range": {"start": index * SECOND, "end": (index + 1) * SECOND},
                "source_range": {"start": 0, "end": SECOND}})
        })
        .collect::<Vec<_>>();
    json!({
        "schema_version": 1, "id": "p", "name": "P",
        "settings": {"width": 64, "height": 36, "frame_rate": {"num": 10, "den": 1},
            "sample_rate": 48_000},
        "sources": sources,
        "timeline": {"tracks": [{"id": "t", "name": "T", "kind": "video", "clips": clips}]}
    })
}

fn assets(files: &[(&str, &Path)]) -> HashMap<String, String> {
    files
        .iter()
        .map(|(id, path)| ((*id).to_owned(), text(path)))
        .collect()
}

fn refused(answer: Result<(), Alpha2Error>, named: &str) {
    assert!(
        matches!(&answer, Err(Alpha2Error::InvalidInput { problems })
            if problems.len() == 1 && problems[0].contains(named)),
        "{answer:?}"
    );
}

fn still(asset: &Path, outputs: &[&Path]) -> Result<(), Alpha2Error> {
    cpu()
        .stills(StillsRequest {
            project_json: pictures_project(&["pic"]).to_string(),
            assets: assets(&[("pic", asset)]),
            stills: (0..)
                .zip(outputs)
                .map(|(index, output)| StillEntry {
                    time_ticks: index * SECOND / 2,
                    output_path: text(output),
                })
                .collect(),
            overwrite: true,
            ..StillsRequest::default()
        })
        .map(drop)
}

fn export(request: ExportRequest) -> Result<(), Alpha2Error> {
    let handle = Alpha2::with_platform(
        EngineConfig {
            renderer: RendererMode::Cpu,
            ..EngineConfig::default()
        },
        Arc::new(crate::platform::MediaPlatform {
            name: "test",
            media: crate::export::MediaBackends {
                video_decoders: Arc::new(fake_media::Media),
                audio_decoders: Arc::new(fake_media::Media),
                video_encoders: Arc::new(fake_media::Media),
                audio_encoders: Arc::new(fake_media::Media),
            },
            video_codecs: Vec::new,
            audio_codecs: Vec::new,
        }),
    )
    .export(
        ExportRequest {
            project_json: pictures_project(&["pic"]).to_string(),
            overwrite: true,
            video_codec: Some("vp9".into()),
            ..request
        },
        Arc::new(Quiet),
    )?;
    pollster::block_on(handle.outcome()).map(drop)
}

fn source_picture(asset: &Path, output: &Path) -> Result<(), Alpha2Error> {
    struct Unheard;

    impl crate::FramesListener for Unheard {
        fn on_frame(&self, _frame: crate::FrameResult) -> Result<(), crate::ListenerFailure> {
            Ok(())
        }

        fn on_failed(
            &self,
            _index: u32,
            _code: String,
            _reason: String,
        ) -> Result<(), crate::ListenerFailure> {
            Ok(())
        }
    }

    let handle = cpu().frames(
        crate::FramesRequest {
            project_json: pictures_project(&["pic"]).to_string(),
            assets: assets(&[("pic", asset)]),
            from: crate::FramesFrom::Source {
                source_id: "pic".into(),
            },
            size: 16,
            entries: vec![crate::FrameEntry {
                time_ticks: 0,
                path: Some(text(output)),
            }],
            overwrite: true,
            ..crate::FramesRequest::default()
        },
        Arc::new(Unheard),
    )?;
    pollster::block_on(handle.outcome()).map(drop)
}

#[test]
fn a_still_never_replaces_its_own_input() {
    let dir = scratch_dir("still-over-input");
    let logo = dir.join("logo.png");
    picture(&logo);
    let before = std::fs::read(&logo).expect("read");
    refused(
        still(&logo, &[&dir.join("a.png"), &logo]),
        "the asset \"pic\"",
    );
    assert_eq!(std::fs::read(&logo).expect("read"), before);
    assert!(!dir.join("a.png").exists(), "nothing was written");
}

#[test]
fn a_still_elsewhere_leaves_its_own_input() {
    let dir = scratch_dir("still-elsewhere");
    let logo = dir.join("logo.png");
    picture(&logo);
    let before = std::fs::read(&logo).expect("read");
    let outputs = [dir.join("a.png"), dir.join("b.png")];
    std::fs::write(&outputs[0], b"an earlier still").expect("write");
    still(&logo, &[&outputs[0], &outputs[1]]).expect("stills");
    assert_eq!(std::fs::read(&logo).expect("read"), before);
    assert_ne!(
        std::fs::read(&outputs[0]).expect("read"),
        b"an earlier still"
    );
}

#[test]
fn an_export_never_replaces_its_own_input() {
    let dir = scratch_dir("export-over-input");
    let film = dir.join("film.mkv");
    picture(&film);
    let before = std::fs::read(&film).expect("read");
    let over_the_film = export(ExportRequest {
        assets: assets(&[("pic", &film)]),
        output_path: text(&film),
        ..ExportRequest::default()
    });
    refused(over_the_film, "the asset \"pic\"");
    let stem = crate::export_audio::StemRequest {
        node: crate::export_audio::AudioNode::Track { id: "t".into() },
        tap: None,
        output_path: text(&film),
        audio_codec: None,
        audio_quality: None,
    };
    let stem_over_the_film = export(ExportRequest {
        assets: assets(&[("pic", &film)]),
        output_path: text(&dir.join("out.mkv")),
        include_audio: true,
        stems: vec![stem],
        ..ExportRequest::default()
    });
    refused(stem_over_the_film, "the asset \"pic\"");
    assert_eq!(std::fs::read(&film).expect("read"), before);
}

#[test]
fn a_source_picture_never_replaces_its_own_input() {
    let dir = scratch_dir("picture-over-input");
    let logo = dir.join("logo.png");
    picture(&logo);
    let before = std::fs::read(&logo).expect("read");
    refused(source_picture(&logo, &logo), "the asset \"pic\"");
    assert_eq!(std::fs::read(&logo).expect("read"), before);
}

#[test]
fn an_output_that_links_to_its_own_input_is_refused() {
    let dir = scratch_dir("links-to-input");
    let logo = dir.join("logo.png");
    picture(&logo);
    let before = std::fs::read(&logo).expect("read");
    let refuses = |link: &Path| {
        refused(still(&logo, &[link]), "the asset \"pic\"");
        refused(source_picture(&logo, link), "the asset \"pic\"");
    };
    let hard = dir.join("hard.png");
    match std::fs::hard_link(&logo, &hard) {
        Ok(()) => refuses(&hard),
        // Android's SELinux policy denies hard links to the shell and to apps.
        Err(error)
            if cfg!(target_os = "android")
                && error.kind() == std::io::ErrorKind::PermissionDenied =>
        {
            eprintln!("no hard link here: {error}");
        }
        Err(error) => panic!("hard link: {error}"),
    }
    #[cfg(unix)]
    {
        let symbolic = dir.join("symbolic.png");
        std::os::unix::fs::symlink(&logo, &symbolic).expect("symbolic link");
        refuses(&symbolic);
    }
    assert_eq!(std::fs::read(&logo).expect("read"), before);
}

#[test]
fn a_still_over_the_next_ones_source_is_refused() {
    let dir = scratch_dir("still-over-next-source");
    let (first, second) = (dir.join("first.png"), dir.join("second.png"));
    picture(&first);
    picture(&second);
    let before = std::fs::read(&second).expect("read");
    let answer = cpu().stills(StillsRequest {
        project_json: pictures_project(&["one", "two"]).to_string(),
        assets: assets(&[("one", &first), ("two", &second)]),
        stills: vec![
            StillEntry {
                time_ticks: 0,
                output_path: text(&second),
            },
            StillEntry {
                time_ticks: SECOND,
                output_path: text(&dir.join("out.png")),
            },
        ],
        overwrite: true,
        ..StillsRequest::default()
    });
    refused(answer.map(drop), "the asset \"two\"");
    assert_eq!(std::fs::read(&second).expect("read"), before);
}

const RESERVED_TAGS: [&str; 3] = ["a2partial", "a2probe1", "a2probe2"];

#[test]
fn an_input_at_a_name_an_output_uses_for_itself_is_refused_and_kept() {
    for tag in RESERVED_TAGS {
        let dir = scratch_dir(&format!("reserved-{tag}"));
        let image = dir.join(format!("out.{tag}.png"));
        picture(&image);
        let before = std::fs::read(&image).expect("read");
        let out = dir.join("out.png");
        refused(still(&image, &[&out]), "the asset \"pic\"");
        refused(source_picture(&image, &out), "the asset \"pic\"");
        let film = dir.join(format!("film.{tag}.mkv"));
        picture(&film);
        refused(
            export(ExportRequest {
                assets: assets(&[("pic", &film)]),
                output_path: text(&dir.join("film.mkv")),
                ..ExportRequest::default()
            }),
            "the asset \"pic\"",
        );
        assert_eq!(std::fs::read(&image).expect("the still's input"), before);
        assert_eq!(std::fs::read(&film).expect("the film's input"), before);
        assert!(!out.exists() && !dir.join("film.mkv").exists());
    }
}

#[test]
fn outputs_that_use_each_others_names_are_refused() {
    let dir = scratch_dir("reserved-outputs");
    let logo = dir.join("logo.png");
    picture(&logo);
    let outputs = [dir.join("a.png"), dir.join("a.a2partial.png")];
    refused(
        still(&logo, &[&outputs[0], &outputs[1]]),
        "two stills write one file",
    );
    let stem = |name: &str| crate::export_audio::StemRequest {
        node: crate::export_audio::AudioNode::Track { id: "t".into() },
        tap: None,
        output_path: text(&dir.join(name)),
        audio_codec: None,
        audio_quality: None,
    };
    refused(
        export(ExportRequest {
            assets: assets(&[("pic", &logo)]),
            output_path: text(&dir.join("out.mkv")),
            include_audio: true,
            stems: vec![stem("x.wav"), stem("x.a2partial.wav")],
            ..ExportRequest::default()
        }),
        "two outputs of the export write one file",
    );
    assert!(outputs.iter().all(|output| !output.exists()));
}
