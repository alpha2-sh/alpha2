use super::*;

#[test]
fn fingerprints_round_trip_and_are_checked() {
    let mut project = project();
    let hash = "0123456789abcdef".repeat(4);
    let mut fingerprint = crate::MediaFingerprint {
        content_sha256: Some(hash),
        byte_length: Some(1_024),
        modified_ms: Some(1_790_000_000_000),
        streams: Some(crate::StreamTopology {
            video: Some(crate::VideoStreamShape::new(
                1_920,
                1_080,
                Some(alpha2_time::FrameRate::new(30_000, 1_001).expect("rate")),
            )),
            audio: Some(crate::AudioStreamShape::new(2, 48_000)),
        }),
        duration_ticks: Some(MediaTime(120_000)),
        start_ticks: None,
        color: Some(alpha2_media::ColorMetadata::default()),
    };
    project.sources[0].fingerprint = Some(fingerprint.clone());
    project.validate().expect("valid");
    let json = serde_json::to_string(&project).expect("serialize");
    assert_eq!(Project::from_json(&json).expect("load"), project);
    project.sources[0].fingerprint = None;
    assert!(
        !serde_json::to_string(&project)
            .expect("serialize")
            .contains("fingerprint")
    );

    for broken in [
        crate::MediaFingerprint {
            content_sha256: Some("0123456789ABCDEF".repeat(4)),
            ..fingerprint.clone()
        },
        crate::MediaFingerprint {
            content_sha256: Some("abc".into()),
            ..fingerprint.clone()
        },
        crate::MediaFingerprint {
            duration_ticks: Some(MediaTime(-1)),
            ..fingerprint.clone()
        },
        crate::MediaFingerprint {
            streams: Some(crate::StreamTopology {
                video: Some(crate::VideoStreamShape::new(0, 1_080, None)),
                audio: None,
            }),
            ..fingerprint.clone()
        },
        crate::MediaFingerprint {
            streams: Some(crate::StreamTopology {
                video: None,
                audio: Some(crate::AudioStreamShape::new(2, 0)),
            }),
            ..fingerprint.clone()
        },
    ] {
        project.sources[0].fingerprint = Some(broken.clone());
        assert!(
            matches!(
                project.validate(),
                Err(crate::ModelError::InvalidFingerprint { .. })
            ),
            "{broken:?}"
        );
    }
    fingerprint = crate::MediaFingerprint::default();
    project.sources[0].fingerprint = Some(fingerprint.clone());
    project.validate().expect("empty evidence");
    let mut generated = crate::MediaSource::generated(
        id(SourceId::new, "wash"),
        crate::Generator::Fill {
            paint: crate::Paint::Solid {
                color: crate::Rgba::new(1.0, 0.0, 0.0, 1.0),
            },
        },
    );
    generated.fingerprint = Some(fingerprint);
    project.sources.push(generated);
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidFingerprint { .. })
    ));
}

#[test]
fn provider_sources_fit_their_kind_and_settings() {
    use crate::{MissingFrames, ProviderSource};
    let mut project = project();
    let rate = alpha2_time::FrameRate::new(24, 1).expect("rate");
    let sequence = |frames: Vec<Option<&str>>, missing| ProviderSource::ImageSequence {
        frames: frames.into_iter().map(|f| f.map(str::to_owned)).collect(),
        frame_rate: rate,
        start_number: 1,
        missing,
        primaries: None,
    };
    for provider in [
        ProviderSource::AnimatedImage,
        sequence(vec![Some("f1"), Some("f2")], MissingFrames::Reject),
        sequence(vec![Some("f1"), None, Some("f3")], MissingFrames::Hold),
        sequence(vec![Some("f1"), None], MissingFrames::Blank),
        ProviderSource::ImageSequence {
            frames: vec![Some("f1".to_owned())],
            frame_rate: rate,
            start_number: 1,
            missing: MissingFrames::Reject,
            primaries: Some(crate::LinearPrimaries::AcesAp1),
        },
    ] {
        project.sources[0].provider = Some(provider.clone());
        project
            .validate()
            .unwrap_or_else(|error| panic!("{provider:?}: {error}"));
        let json = serde_json::to_string(&project).expect("serialize");
        assert_eq!(Project::from_json(&json).expect("load"), project);
    }
    for provider in [
        ProviderSource::Svg,
        ProviderSource::Exr { primaries: None },
        sequence(Vec::new(), MissingFrames::Reject),
        sequence(vec![None, Some("f2")], MissingFrames::Hold),
        sequence(vec![Some("f1"), None], MissingFrames::Reject),
        sequence(vec![Some("f1"), Some("f1")], MissingFrames::Reject),
        sequence(vec![Some("")], MissingFrames::Reject),
    ] {
        project.sources[0].provider = Some(provider.clone());
        assert!(
            matches!(
                project.validate(),
                Err(crate::ModelError::InvalidProvider { .. })
            ),
            "{provider:?}"
        );
    }
    project.sources[0].provider = Some(ProviderSource::AnimatedImage);
    project.sources[0].has_audio = true;
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidProvider { .. })
    ));
}

#[test]
fn latex_and_pdf_sources_read_with_their_defaults() {
    use crate::{ProviderSource, Rgba};
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
    let parsed = |json: &str| serde_json::from_str::<ProviderSource>(json).expect("provider");
    assert_eq!(
        parsed(r#"{"format":"latex","latex":"x^2","font_size":64}"#),
        ProviderSource::Latex {
            latex: "x^2".into(),
            font_size: 64.0,
            color: white,
            display: true,
        }
    );
    assert_eq!(
        parsed(
            r##"{"format":"latex","latex":"x","font_size":8,"color":"#ff000080","display":false}"##
        ),
        ProviderSource::Latex {
            latex: "x".into(),
            font_size: 8.0,
            color: Rgba::from_hex("#ff000080").expect("hex"),
            display: false,
        }
    );
    assert!(serde_json::from_str::<ProviderSource>(r#"{"format":"latex","latex":"x"}"#).is_err());
    assert_eq!(
        parsed(r#"{"format":"pdf"}"#),
        ProviderSource::Pdf {
            page: 1,
            background: white,
        }
    );
    assert!(serde_json::from_str::<ProviderSource>(r#"{"format":"pdf","pages":2}"#).is_err());
}

#[test]
fn latex_and_pdf_sources_are_checked_against_their_limits_and_locators() {
    use crate::{MAX_LATEX_BYTES, MAX_LATEX_FONT_SIZE, MAX_PDF_PAGES, ProviderSource, Rgba};
    let white = Rgba::new(1.0, 1.0, 1.0, 1.0);
    let latex = |latex: String, font_size: f32| ProviderSource::Latex {
        latex,
        font_size,
        color: white,
        display: true,
    };
    let pdf = |page: u32| ProviderSource::Pdf {
        page,
        background: Rgba::new(0.0, 0.0, 0.0, 0.0),
    };
    assert!(!latex("x".into(), 64.0).reads_file());
    assert!(pdf(1).reads_file() && ProviderSource::Svg.reads_file());
    let mut project = project();
    project.sources[0].kind = crate::MediaKind::Image;
    project.sources[0].locator = "asset://document".into();
    for provider in [pdf(1), pdf(MAX_PDF_PAGES)] {
        project.sources[0].provider = Some(provider.clone());
        project
            .validate()
            .unwrap_or_else(|error| panic!("{provider:?}: {error}"));
        let json = serde_json::to_string(&project).expect("serialize");
        assert_eq!(Project::from_json(&json).expect("load"), project);
    }
    for provider in [pdf(0), pdf(MAX_PDF_PAGES + 1)] {
        project.sources[0].provider = Some(provider.clone());
        assert!(
            matches!(
                project.validate(),
                Err(crate::ModelError::InvalidProvider { .. })
            ),
            "{provider:?}"
        );
    }
    project.sources[0].provider = Some(latex("x".into(), 64.0));
    assert!(
        matches!(
            project.validate(),
            Err(crate::ModelError::InvalidProvider { .. })
        ),
        "a LaTeX source has no locator"
    );
    project.sources[0].locator = String::new();
    for provider in [
        latex("x".into(), 64.0),
        latex("x".repeat(MAX_LATEX_BYTES), MAX_LATEX_FONT_SIZE),
    ] {
        project.sources[0].provider = Some(provider.clone());
        project
            .validate()
            .unwrap_or_else(|error| panic!("{provider:?}: {error}"));
        let json = serde_json::to_string(&project).expect("serialize");
        assert_eq!(Project::from_json(&json).expect("load"), project);
    }
    for provider in [
        latex(String::new(), 64.0),
        latex("x".repeat(MAX_LATEX_BYTES + 1), 64.0),
        latex("x".into(), 0.0),
        latex("x".into(), MAX_LATEX_FONT_SIZE * 2.0),
        latex("x".into(), f32::NAN),
        pdf(1),
    ] {
        project.sources[0].provider = Some(provider.clone());
        assert!(
            matches!(
                project.validate(),
                Err(crate::ModelError::InvalidProvider { .. }
                    | crate::ModelError::EmptyLocator { .. })
            ),
            "{provider:?}"
        );
    }
    project.sources[0].provider = Some(latex("x".into(), 64.0));
    project.sources[0].fingerprint = Some(crate::MediaFingerprint {
        content_sha256: None,
        byte_length: Some(1),
        modified_ms: None,
        streams: None,
        duration_ticks: None,
        start_ticks: None,
        color: None,
    });
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidProvider { .. })
    ));
}

fn minimal_source_made_by() -> crate::SourceMadeBy {
    crate::SourceMadeBy {
        processor: "alpha2.denoise".to_owned(),
        version: 1,
        output: None,
        params: serde_json::Map::new(),
        source_id: None,
        range: None,
        input_fingerprint: None,
        plugin: None,
    }
}

#[test]
fn source_made_by_round_trips() {
    let mut project = project();
    let hash = "0123456789abcdef".repeat(4);
    let mut params = serde_json::Map::new();
    params.insert("quality".to_owned(), serde_json::json!("balanced"));
    let made_by = crate::SourceMadeBy {
        processor: "alpha2.matte".to_owned(),
        version: 1,
        output: Some("matte".to_owned()),
        params,
        source_id: Some(id(SourceId::new, "original-source")),
        range: Some(TimeRange::new(MediaTime(0), MediaTime(120_000)).expect("range")),
        input_fingerprint: Some(crate::MediaFingerprint {
            content_sha256: Some(hash.clone()),
            byte_length: Some(2_048),
            modified_ms: None,
            streams: None,
            duration_ticks: Some(MediaTime(120_000)),
            start_ticks: None,
            color: None,
        }),
        plugin: Some(crate::MadeByPlugin {
            version: "0.11.0".to_owned(),
            artifact_sha256: hash.clone(),
            manifest_sha256: hash.clone(),
            supplied: vec![crate::SuppliedFile {
                name: "model/weights.onnx".to_owned(),
                sha256: hash,
                bytes: 42,
            }],
        }),
    };
    project.sources[0].made_by = Some(made_by);
    project
        .validate()
        .expect("valid with absent provenance source_id");
    let json = serde_json::to_string(&project).expect("serialize");
    assert_eq!(Project::from_json(&json).expect("load"), project);

    project.sources[0].made_by = None;
    assert!(
        !serde_json::to_string(&project)
            .expect("serialize")
            .contains("made_by")
    );

    project.sources[0].made_by = Some(minimal_source_made_by());
    project.validate().expect("minimal made_by");
}

#[test]
fn source_made_by_checks_fields() {
    let mut project = project();
    let hash = "0123456789abcdef".repeat(4);
    let minimal = minimal_source_made_by();

    for broken in [
        crate::SourceMadeBy {
            processor: String::new(),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            processor: "p".repeat(crate::MAX_DATA_LABEL_BYTES + 1),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            version: 0,
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            output: Some(String::new()),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            output: Some("o".repeat(crate::MAX_DATA_ID_BYTES + 1)),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            range: Some(TimeRange::new(MediaTime(1_000), MediaTime(1_000)).expect("empty range")),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            range: Some(TimeRange::new(MediaTime(-1), MediaTime(1_000)).expect("negative start")),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            input_fingerprint: Some(crate::MediaFingerprint {
                content_sha256: Some("not-a-hash".to_owned()),
                ..crate::MediaFingerprint::default()
            }),
            ..minimal.clone()
        },
        crate::SourceMadeBy {
            plugin: Some(crate::MadeByPlugin {
                version: "0.11.0".to_owned(),
                artifact_sha256: "short".to_owned(),
                manifest_sha256: hash,
                supplied: Vec::new(),
            }),
            ..minimal
        },
    ] {
        project.sources[0].made_by = Some(broken.clone());
        assert!(
            matches!(
                project.validate(),
                Err(crate::ModelError::InvalidSourceMadeBy { .. })
            ),
            "{broken:?}"
        );
    }

    let report = crate::diagnose_project(
        &serde_json::to_string(&project).expect("serialize"),
        &crate::DiagnoseOptions::default(),
    );
    assert!(!report.valid);
    assert!(report.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "model.invalid_source_made_by"
            && diagnostic.path.to_string() == "project.sources[0].made_by"
    }));
}

#[test]
fn source_made_by_is_refused_on_non_host_supplied_sources() {
    let project = project();
    let minimal = minimal_source_made_by();

    let mut generated = crate::MediaSource::generated(
        id(SourceId::new, "wash"),
        crate::Generator::Fill {
            paint: crate::Paint::Solid {
                color: crate::Rgba::new(1.0, 0.0, 0.0, 1.0),
            },
        },
    );
    generated.made_by = Some(minimal.clone());
    let mut with_generated = project.clone();
    with_generated.sources.push(generated);
    assert!(matches!(
        with_generated.validate(),
        Err(crate::ModelError::InvalidSourceMadeBy { .. })
    ));

    let comp_id = id(crate::CompositionId::new, "comp-a");
    let mut comp_source =
        crate::MediaSource::composition(id(SourceId::new, "comp-src"), comp_id.clone());
    comp_source.made_by = Some(minimal.clone());
    let mut with_comp = project.clone();
    with_comp.compositions.push(crate::Composition {
        id: comp_id,
        inputs: Vec::new(),
        controls: Vec::new(),
        nodes: Vec::new(),
        output: None,
    });
    with_comp.sources.push(comp_source);
    assert!(matches!(
        with_comp.validate(),
        Err(crate::ModelError::InvalidCompositionSource { .. })
    ));

    let mut adjustment = crate::MediaSource::adjustment(id(SourceId::new, "adj-src"));
    adjustment.made_by = Some(minimal);
    let mut with_adjustment = project;
    with_adjustment.sources.push(adjustment);
    assert!(matches!(
        with_adjustment.validate(),
        Err(crate::ModelError::InvalidAdjustmentSource { .. })
    ));
}
