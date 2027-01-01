use super::*;

/// `project`'s first clip shown through one effect node.
pub(crate) fn with_effect(mut project: Project, effect: crate::ClipEffect) -> Project {
    let node = |value: &str| id(crate::NodeId::new, value);
    let composition = id(crate::CompositionId::new, "look");
    project.compositions = vec![crate::Composition {
        id: composition.clone(),
        nodes: vec![
            crate::CompositionNode::new(node("clip"), crate::NodeOp::Clip {}),
            crate::CompositionNode::new(
                node("effect"),
                crate::NodeOp::Effect {
                    input: Some(node("clip")),
                    inputs: std::collections::BTreeMap::new(),
                    effect,
                },
            ),
        ],
        output: Some(node("effect")),
        inputs: Vec::new(),
        controls: Vec::new(),
    }];
    project.timeline.tracks[0].clips[0].composition =
        Some(crate::ClipComposition::new(composition));
    project
}

#[test]
fn a_project_draws_text_through_a_caption_track_a_source_or_a_composition() {
    let text = || crate::Generator::Text {
        text: "Title".into(),
        style: Box::default(),
    };
    let fill = crate::Generator::Fill {
        paint: crate::Paint::Solid {
            color: crate::Rgba::new(1.0, 1.0, 1.0, 1.0),
        },
    };
    assert!(!project().draws_text());
    let mut captioned = project();
    captioned.timeline.tracks[0].captions = Some(crate::Captions::default());
    assert!(captioned.draws_text());
    let with_source = |generator: crate::Generator| {
        let mut project = project();
        project.sources[0].generator = Some(generator);
        project
    };
    assert!(with_source(text()).draws_text());
    assert!(!with_source(fill.clone()).draws_text());
    let with_node = |generator: crate::Generator| {
        let mut project = project();
        project.compositions = vec![crate::Composition {
            id: id(crate::CompositionId::new, "titles"),
            nodes: vec![crate::CompositionNode::new(
                id(crate::NodeId::new, "title"),
                crate::NodeOp::Generator {
                    generator,
                    inputs: std::collections::BTreeMap::new(),
                },
            )],
            output: Some(id(crate::NodeId::new, "title")),
            inputs: Vec::new(),
            controls: Vec::new(),
        }];
        project
    };
    assert!(with_node(text()).draws_text());
    assert!(!with_node(fill).draws_text());
}

#[test]
fn a_valid_project_round_trips_through_json() {
    let project = project();
    project.validate().expect("valid project");
    let json = serde_json::to_string(&project).expect("serialize project");
    let decoded: Project = serde_json::from_str(&json).expect("deserialize project");
    assert_eq!(decoded, project);
}

#[test]
fn validation_rejects_cross_domain_clips() {
    let mut project = project();
    project.sources[0].kind = MediaKind::Audio;
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::IncompatibleClipSource { .. })
    ));
}

#[test]
fn deserialization_rejects_reversed_ranges() {
    let json = r#"{"start":10,"end":9}"#;
    let result = serde_json::from_str::<TimeRange>(json);
    assert!(result.is_err());
}

#[test]
fn documents_omitting_optional_visual_fields_receive_defaults() {
    let value = serde_json::to_value(project()).expect("serialize project");
    let mut value = value;
    let clip = value["timeline"]["tracks"][0]["clips"][0]
        .as_object_mut()
        .expect("clip object");
    clip.remove("composition");
    clip.remove("blend_mode");
    let decoded: Project = serde_json::from_value(value).expect("optional fields are omittable");
    assert!(decoded.timeline.tracks[0].clips[0].composition.is_none());
    assert_eq!(
        decoded.timeline.tracks[0].clips[0].blend_mode,
        crate::ClipBlendMode::Normal
    );
}

#[test]
fn a_partial_visual_takes_the_default_of_each_field_it_leaves_out() {
    let visual: crate::VisualProperties =
        serde_json::from_str(r#"{"opacity": {"mode": "constant", "value": 0.25}}"#)
            .expect("a partial visual");
    assert_eq!(
        visual,
        crate::VisualProperties {
            opacity: crate::Animated::Constant { value: 0.25 },
            ..crate::VisualProperties::default()
        }
    );
    let written = serde_json::to_value(&visual).expect("serialize");
    let mut fields = written
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    fields.sort();
    assert_eq!(
        fields,
        ["anchor", "opacity", "position", "rotation_degrees", "scale"]
    );
    let empty: crate::VisualProperties = serde_json::from_str("{}").expect("an empty visual");
    assert_eq!(empty, crate::VisualProperties::default());
}

#[test]
fn validation_rejects_invalid_effect_values() {
    let project = with_effect(
        project(),
        crate::ClipEffect {
            id: "test.tint".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::from([(
                "tint".into(),
                crate::Animated::Constant {
                    value: crate::EffectValue::Float(f32::NAN),
                },
            )]),
        },
    );
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidNode { .. })
    ));
}

#[test]
fn effect_parameters_animate_with_one_type_and_hold_only_discrete_values() {
    use crate::{Animated, EffectValue, Interpolation, Keyframe};

    let keyframes = |values: [(EffectValue, Interpolation); 2]| {
        Animated::keyed(
            values
                .into_iter()
                .zip([0, 60_000])
                .map(|((value, interpolation), time)| Keyframe {
                    time: MediaTime(time),
                    value,
                    interpolation,
                })
                .collect(),
        )
    };
    let with_param = |param: Animated<EffectValue>| {
        with_effect(
            project(),
            crate::ClipEffect {
                id: "test.blur".into(),
                version: 1,
                resources: BTreeMap::new(),
                params: BTreeMap::from([("radius".into(), param)]),
            },
        )
        .validate()
    };
    let hold = Interpolation::Hold;
    let linear = Interpolation::Linear;

    with_param(keyframes([
        (EffectValue::Float(0.0), linear.clone()),
        (EffectValue::Float(0.5), hold.clone()),
    ]))
    .expect("a keyframed float");
    with_param(keyframes([
        (EffectValue::Color([0.0, 0.0, 0.0, 1.0]), linear.clone()),
        (EffectValue::Color([1.0, 0.5, 0.0, 1.0]), hold.clone()),
    ]))
    .expect("a keyframed color");
    with_param(keyframes([
        (EffectValue::Enum(0), hold.clone()),
        (EffectValue::Enum(2), hold.clone()),
    ]))
    .expect("held enum keyframes");

    for invalid in [
        keyframes([
            (EffectValue::Float(0.0), linear.clone()),
            (EffectValue::Vec2([0.0, 0.0]), hold.clone()),
        ]),
        keyframes([
            (EffectValue::Enum(0), linear.clone()),
            (EffectValue::Enum(1), hold.clone()),
        ]),
        keyframes([
            (EffectValue::Bool(false), linear.clone()),
            (EffectValue::Bool(true), hold.clone()),
        ]),
        keyframes([
            (EffectValue::Color([0.0, 0.0, 0.0, 1.0]), linear),
            (EffectValue::Color([2.0, 0.0, 0.0, 1.0]), hold),
        ]),
        Animated::keyed(Vec::new()),
    ] {
        assert!(
            matches!(
                with_param(invalid.clone()),
                Err(crate::ModelError::InvalidNode { .. })
            ),
            "{invalid:?}"
        );
    }

    let wire: crate::ClipEffect = serde_json::from_str(
        r#"{"id":"e","version":1,"params":{"radius":{"mode":"keyframes","keyframes":[
            {"time":0,"value":{"type":"float","value":0},"interpolation":{"type":"linear"}},
            {"time":60000,"value":{"type":"float","value":0.5},"interpolation":{"type":"hold"}}]}}}"#,
    )
    .expect("keyframed parameter JSON");
    assert!(matches!(wire.params["radius"], Animated::Keyframes { .. }));
    assert!(
        serde_json::from_str::<crate::ClipEffect>(
            r#"{"id":"e","version":1,"params":{"radius":{"type":"float","value":0}}}"#
        )
        .is_err()
    );
}

#[test]
fn effect_resources_are_typed_and_references_must_resolve() {
    let mut project = with_effect(
        project(),
        crate::ClipEffect {
            id: "alpha2.effect.lut-3d".into(),
            version: 1,
            resources: std::collections::BTreeMap::from([(
                "lut".into(),
                crate::EffectResourceId::new("look").expect("id"),
            )]),
            params: BTreeMap::new(),
        },
    );
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::UnknownNodeResource { .. })
    ));
    project.effect_resources.push(crate::EffectResource {
        id: crate::EffectResourceId::new("look").expect("id"),
        kind: crate::EffectResourceKind::Lut3d,
        locator: "asset://looks/cinematic.cube".into(),
    });
    project.validate().expect("resource reference resolves");
    let json = serde_json::to_string(&project).expect("serializes");
    assert_eq!(Project::from_json(&json).expect("round trip"), project);
}

#[test]
fn the_background_defaults_to_black_and_must_be_in_range() {
    let mut project = project();
    let mut json: serde_json::Value = serde_json::to_value(&project).expect("serializes");
    json["settings"]
        .as_object_mut()
        .expect("settings object")
        .remove("background");
    let parsed = Project::from_json(&json.to_string()).expect("background is optional");
    assert_eq!(parsed.settings.background, crate::Rgb::BLACK);

    project.settings.background = crate::Rgb::new(0.25, 0.5, 1.0);
    project.validate().expect("in-range background");
    let json = serde_json::to_string(&project).expect("serializes");
    assert_eq!(Project::from_json(&json).expect("round trip"), project);

    for invalid in [
        crate::Rgb::new(1.5, 0.0, 0.0),
        crate::Rgb::new(0.0, -0.1, 0.0),
        crate::Rgb::new(0.0, 0.0, f32::NAN),
    ] {
        project.settings.background = invalid;
        assert_eq!(
            project.validate(),
            Err(crate::ModelError::InvalidBackground)
        );
    }
    assert_eq!(
        project
            .settings
            .clone()
            .with_background(crate::Rgb::new(2.0, 0.0, 0.0)),
        Err(crate::ModelError::InvalidBackground)
    );
}

#[test]
fn validation_enforces_resource_limits_before_rendering() {
    let mut invalid_rate = project();
    invalid_rate.settings.sample_rate = 4_000_000_000;
    assert!(matches!(
        invalid_rate.validate(),
        Err(crate::ModelError::UnsupportedSampleRate { .. })
    ));

    let mut invalid_canvas = project();
    invalid_canvas.settings.width = u32::MAX;
    assert!(matches!(
        invalid_canvas.validate(),
        Err(crate::ModelError::CanvasDimensionTooLarge { .. })
    ));

    let mut nodes = with_effect(
        project(),
        crate::ClipEffect {
            id: "bounded.effect".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::new(),
        },
    );
    let template = nodes.compositions[0].nodes[1].clone();
    nodes.compositions[0].nodes = (0..=crate::MAX_COMPOSITION_NODES)
        .map(|index| crate::CompositionNode {
            id: id(crate::NodeId::new, &format!("n{index}")),
            ..template.clone()
        })
        .collect();
    nodes.compositions[0].output = None;
    assert!(matches!(
        nodes.validate(),
        Err(crate::ModelError::TooManyCompositionNodes { .. })
    ));
}

#[test]
fn from_json_rejects_documents_over_the_parser_budget() {
    let oversized = " ".repeat(crate::MAX_PROJECT_JSON_BYTES + 1);
    assert!(matches!(
        Project::from_json(&oversized),
        Err(crate::ProjectLoadError::TooLarge { .. })
    ));
}

#[test]
fn disjoint_clips_at_the_track_limit_validate() {
    let mut project = project();
    let template = project.timeline.tracks[0].clips[0].clone();
    project.timeline.tracks[0].clips = (0..crate::MAX_CLIPS_PER_TRACK)
        .map(|index| {
            let start = i64::try_from(index).expect("index") * 2;
            let mut clip = template.clone();
            clip.id = id(ClipId::new, &format!("clip-{index}"));
            clip.timeline_range =
                TimeRange::new(MediaTime(start), MediaTime(start + 1)).expect("ordered range");
            clip
        })
        .collect();
    project.validate().expect("bounded disjoint clips validate");
}

#[test]
fn the_overlap_check_scales_without_comparing_all_pairs() {
    // Far more clips than a track holds, so a pairwise comparison could not finish. Each run gets
    // its own track so cache warmth does not distort the linearity check.
    let template = project().timeline.tracks[0].clips[0].clone();
    let with_clips = |count: usize| {
        let mut track = project().timeline.tracks[0].clone();
        track.clips = (0..i64::try_from(count).expect("count"))
            .map(|index| {
                let mut clip = template.clone();
                clip.id = id(ClipId::new, &format!("clip-{index}"));
                clip.timeline_range =
                    TimeRange::new(MediaTime(index * 2), MediaTime(index * 2 + 1)).expect("range");
                clip
            })
            .collect();
        track
    };
    alpha2_scaling_support::assert_linear(
        "the overlap check",
        200_000 / alpha2_scaling_support::GROWTH,
        with_clips,
        |track| crate::project::ensure_overlaps_have_transitions(track).expect("disjoint clips"),
    );
}

#[test]
fn audio_clips_cannot_show_a_composition() {
    let mut project = with_effect(
        project(),
        crate::ClipEffect {
            id: "e".into(),
            version: 1,
            resources: BTreeMap::new(),
            params: BTreeMap::new(),
        },
    );
    project.sources[0].kind = MediaKind::Audio;
    project.timeline.tracks[0].kind = TrackKind::Audio;
    assert!(matches!(
        project.validate(),
        Err(crate::ModelError::InvalidClipComposition { .. })
    ));
}

#[test]
fn validation_rejects_negative_ranges_and_uncovered_overlaps() {
    let mut negative = project();
    negative.timeline.tracks[0].clips[0].source_range =
        TimeRange::new(MediaTime(-1), MediaTime(1)).expect("ordered range");
    assert!(matches!(
        negative.validate(),
        Err(crate::ModelError::NegativeClipRange { .. })
    ));

    let mut overlapping = project();
    let mut second = overlapping.timeline.tracks[0].clips[0].clone();
    second.id = id(ClipId::new, "clip-b");
    second.timeline_range =
        TimeRange::new(MediaTime(60_000), MediaTime(180_000)).expect("ordered range");
    overlapping.timeline.tracks[0].clips.push(second);
    assert!(matches!(
        overlapping.validate(),
        Err(crate::ModelError::OverlappingClips { .. })
    ));
}

#[test]
fn direct_deserialization_enforces_project_and_id_invariants() {
    assert!(serde_json::from_str::<ProjectId>(r#""""#).is_err());

    let mut value = serde_json::to_value(project()).expect("serialize project");
    value["settings"]["width"] = serde_json::Value::from(0);
    assert!(serde_json::from_value::<Project>(value).is_err());
}

#[test]
fn documents_from_another_schema_version_are_rejected() {
    let mut value = serde_json::to_value(project()).expect("serialize project");
    value["schema_version"] = serde_json::Value::from(crate::CURRENT_SCHEMA_VERSION + 1);
    let json = serde_json::to_string(&value).expect("serialize value");
    assert!(matches!(
        Project::from_json(&json),
        Err(crate::ProjectLoadError::InvalidProject(
            crate::ModelError::UnsupportedSchemaVersion { .. }
        ))
    ));
}

#[test]
fn a_document_that_does_not_parse_reports_its_version_before_its_shape() {
    let current = serde_json::to_string(&project()).expect("serialize project");
    let version = format!("\"schema_version\":{}", crate::CURRENT_SCHEMA_VERSION);
    assert!(current.contains(&version));
    let refusal = |document: &str| {
        Project::from_json(document)
            .expect_err("refused")
            .to_string()
    };

    let misshapen = current.replacen("\"settings\"", "\"setting\"", 1);
    assert!(refusal(&misshapen).contains("unknown field `setting`"));
    let later = misshapen.replacen(&version, "\"schema_version\":7", 1);
    assert!(matches!(
        Project::from_json(&later),
        Err(crate::ProjectLoadError::InvalidProject(
            crate::ModelError::UnsupportedSchemaVersion { found: 7 }
        ))
    ));

    let twice = current.replacen(&version, &format!("{version},\"schema_version\":7"), 1);
    assert!(refusal(&twice).contains("duplicate field `schema_version`"));
    let cut_off = "{\n\"schema_version\": 7,\n\"id\": ".to_owned();
    assert!(refusal(&cut_off).contains("line 3"));
}

#[test]
fn a_document_is_validated_once_when_it_loads() {
    let json = serde_json::to_string(&project()).expect("serialize project");
    let counted = |load: &dyn Fn()| {
        let before = super::VALIDATIONS.get();
        load();
        super::VALIDATIONS.get() - before
    };
    assert_eq!(
        counted(&|| drop(crate::ValidProject::from_json(&json).expect("valid"))),
        1
    );
    assert_eq!(
        counted(&|| drop(Project::from_json(&json).expect("valid"))),
        1
    );
}

#[test]
fn a_changed_project_has_to_prove_again_that_it_is_valid() {
    let json = serde_json::to_string(&project()).expect("serialize project");
    let valid = crate::ValidProject::from_json(&json).expect("valid");
    let mut changed = valid.clone().into_project();
    changed.settings.width = 0;
    assert_eq!(valid.settings.width, project().settings.width);
    let refused = changed.validate().expect_err("no width");
    assert_eq!(crate::ValidProject::try_from(changed), Err(refused));
}

#[test]
fn current_documents_round_trip_through_json() {
    let original = project();
    let json = serde_json::to_string(&original).expect("serialize project");
    let parsed = Project::from_json(&json).expect("load current document");
    assert_eq!(parsed, original);
}

#[test]
fn missing_color_metadata_defaults_to_bt709_limited_and_hdr_is_reported() {
    let mut project = project();
    let fallback = project.sources[0].effective_color_metadata();
    assert_eq!(fallback.primaries, alpha2_media::ColorPrimaries::Bt709);
    assert_eq!(fallback.matrix, alpha2_media::ColorMatrix::Bt709);
    assert_eq!(fallback.range, alpha2_media::ColorRange::Limited);

    project.sources[0].color_metadata = Some(alpha2_media::ColorMetadata {
        primaries: alpha2_media::ColorPrimaries::Bt2020,
        transfer: alpha2_media::TransferFunction::Pq,
        matrix: alpha2_media::ColorMatrix::Bt2020Ncl,
        range: alpha2_media::ColorRange::Limited,
        dynamic_range: alpha2_media::DynamicRange::Hdr,
    });
    assert_eq!(project.hdr_sources(), vec![&project.sources[0].id]);
    let issue = crate::LintIssue::HdrSource {
        source: project.sources[0].id.clone(),
    };
    assert!(!project.lint().contains(&issue));
    project.settings.color.hdr = crate::HdrSources::Reject;
    assert!(project.lint().contains(&issue));
}

#[test]
fn declared_video_color_answers_only_for_a_declared_video_source() {
    let declared = alpha2_media::ColorMetadata {
        range: alpha2_media::ColorRange::Full,
        ..alpha2_media::ColorMetadata::default()
    };
    let mut project = project();
    let video = project.sources[0].id.clone();
    assert_eq!(project.sources[0].kind, MediaKind::Video);
    assert_eq!(project.declared_video_color(&video), None);

    project.sources[0].color_metadata = Some(declared);
    assert_eq!(project.declared_video_color(&video), Some(declared));
    assert_eq!(project.sources[0].declared_video_color(), Some(declared));

    let unknown = id(SourceId::new, "missing");
    assert_eq!(project.declared_video_color(&unknown), None);

    project.sources[0].kind = MediaKind::Image;
    assert_eq!(project.declared_video_color(&video), None);
    assert_eq!(project.sources[0].declared_video_color(), None);
}

#[test]
fn a_color_is_hdr_exactly_when_its_transfer_is_pq_or_hlg() {
    use alpha2_media::{
        ColorMatrix, ColorMetadata, ColorPrimaries, ColorRange, DynamicRange, TransferFunction,
    };
    // Lint, conform and the renderer would each have to pick one field, so a document where they
    // disagree is refused.
    let color = |transfer, dynamic_range| ColorMetadata {
        primaries: ColorPrimaries::Bt2020,
        transfer,
        matrix: ColorMatrix::Bt2020Ncl,
        range: ColorRange::Limited,
        dynamic_range,
    };
    let source = project().sources[0].id.clone();
    for transfer in [
        TransferFunction::Bt709,
        TransferFunction::Srgb,
        TransferFunction::Pq,
        TransferFunction::Hlg,
    ] {
        let hdr = matches!(transfer, TransferFunction::Pq | TransferFunction::Hlg);
        for dynamic_range in [DynamicRange::Sdr, DynamicRange::Hdr] {
            let consistent = hdr == (dynamic_range == DynamicRange::Hdr);
            let mut declared = project();
            declared.sources[0].color_metadata = Some(color(transfer, dynamic_range));
            let mut recorded = project();
            recorded.sources[0].fingerprint = Some(crate::MediaFingerprint {
                color: Some(color(transfer, dynamic_range)),
                ..crate::MediaFingerprint::default()
            });
            if consistent {
                declared.validate().expect("a consistent declaration");
                recorded.validate().expect("a consistent fingerprint");
            } else {
                assert_eq!(
                    declared.validate().map_err(|error| error.to_string()),
                    Err(format!(
                        "source {source} declares a dynamic range its transfer contradicts"
                    )),
                    "{transfer:?} {dynamic_range:?}"
                );
                assert_eq!(
                    recorded.validate().map_err(|error| error.to_string()),
                    Err(format!("source {source} has an invalid fingerprint")),
                    "{transfer:?} {dynamic_range:?}"
                );
            }
        }
    }
}

#[test]
fn the_color_pipeline_defaults_to_tone_mapping_from_1000_nits_and_bounds_its_peak() {
    let mut project = project();
    assert_eq!(project.settings.color, crate::ColorPipeline::default());
    assert_eq!(project.settings.color.hdr, crate::HdrSources::ToneMap);
    assert_eq!(project.settings.color.hdr_peak_nits, 1_000);
    let json = serde_json::to_value(&project).expect("serializes");
    assert_eq!(json["settings"]["color"]["hdr"], "tone_map");
    for peak in [99, 10_001] {
        project.settings.color.hdr_peak_nits = peak;
        assert_eq!(
            project.validate(),
            Err(crate::ModelError::InvalidColorPipeline)
        );
    }
    project.settings.color.hdr_peak_nits = 4_000;
    project.validate().expect("a 4000-nit peak");
}

/// A timeline `points` data set of `samples` samples of 64 pseudo-random coordinates.
fn full_points(samples: usize) -> String {
    use std::fmt::Write as _;
    let mut json = String::from(
        r#"{"id":"a","anchor":{"type":"timeline"},"kind":"points","interpolation":"hold","channels":["#,
    );
    for channel in 0..64 {
        write!(json, "{}\"k{channel}\"", if channel > 0 { "," } else { "" }).expect("writes");
    }
    json.push_str(r#"],"times":["#);
    for sample in 0..samples {
        write!(
            json,
            "{}{}",
            if sample > 0 { "," } else { "" },
            sample * 4004
        )
        .expect("writes");
    }
    json.push_str(r#"],"values":["#);
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    for value in 0..samples * 128 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        #[allow(clippy::cast_precision_loss)]
        let coordinate = (state >> 40) as f32 / (1_u64 << 24) as f32;
        write!(json, "{}{coordinate}", if value > 0 { "," } else { "" }).expect("writes");
    }
    json.push_str("]}");
    json
}

#[test]
fn a_valid_project_past_the_document_cap_is_not_written() {
    let mut document = serde_json::to_value(project()).expect("serializes");
    // 31,250 samples of 128 values are the 4,000,000 values one set may hold.
    let set: serde_json::Value = serde_json::from_str(&full_points(31_250)).expect("JSON");
    let mut second = set.clone();
    second["id"] = serde_json::json!("b");
    document["data"] = serde_json::json!([set]);
    let one = Project::from_json(&document.to_string()).expect("one full set loads");
    assert!(one.to_json().is_ok() && one.check_json_size().is_ok());
    document["data"].as_array_mut().expect("data").push(second);
    let two: Project = serde_json::from_value(document).expect("two full sets parse");
    two.validate().expect("two full sets are valid in memory");
    assert!(matches!(
        two.to_json(),
        Err(crate::ProjectWriteError::TooLarge {
            maximum: crate::MAX_PROJECT_JSON_BYTES
        })
    ));
    assert!(matches!(
        two.check_json_size(),
        Err(crate::ProjectWriteError::TooLarge {
            maximum: crate::MAX_PROJECT_JSON_BYTES
        })
    ));
}

#[test]
fn no_float_is_written_wider_than_the_widest_float() {
    let written = |value: f32| serde_json::to_string(&value).expect("writes").len();
    let widest = crate::project::WidestFloats::TEXT.len();
    assert_eq!(
        serde_json::to_string(&f64::MIN).expect("writes").len(),
        widest
    );
    for bits in (0..=u32::MAX).step_by(9_973) {
        assert!(written(f32::from_bits(bits)) <= widest, "{bits:#x}");
    }
}

#[test]
fn a_written_project_is_its_serialization() {
    let project = project();
    assert_eq!(
        project.to_json().expect("writes"),
        serde_json::to_string(&project).expect("serializes")
    );
}

#[test]
fn a_model_error_names_the_object_it_is_about() {
    let clip = |text: &str| crate::ClipId::new(text.to_owned()).expect("an id");
    let track = crate::TrackId::new("t".to_owned()).expect("an id");
    let overlap = crate::ModelError::OverlappingClips {
        track: track.clone(),
        first: clip("a"),
        second: clip("b"),
    };
    assert_eq!(
        overlap.subject(),
        Some(crate::ErrorSubject::Clip(&clip("b")))
    );
    let cues = crate::ModelError::TooManyCaptionCues {
        track: track.clone(),
        found: 2,
        maximum: 1,
    };
    assert_eq!(cues.subject(), Some(crate::ErrorSubject::Track(&track)));
    assert_eq!(crate::ModelError::ZeroCanvasDimension.subject(), None);
    let mut project = project();
    let mut second = project.timeline.tracks[0].clips[0].clone();
    second.id = clip("second");
    project.timeline.tracks[0].clips.push(second);
    let error = project.validate().expect_err("the clips overlap");
    assert_eq!(
        error.subject(),
        Some(crate::ErrorSubject::Clip(&clip("second")))
    );
}

#[test]
fn a_time_no_document_holds_is_refused_by_validation_as_by_loading() {
    let mut project = project();
    let past = alpha2_time::MAX_SERIALIZED_TICKS + 1;
    project.timeline.tracks[0].clips[0].timeline_range =
        TimeRange::new(MediaTime(past - 120_000), MediaTime(past)).expect("range");
    assert_eq!(
        project.validate(),
        Err(crate::ModelError::UnwritableTime { ticks: past })
    );
    let json = serde_json::to_string(&project).expect("serializes");
    assert!(matches!(
        Project::from_json(&json),
        Err(crate::ProjectLoadError::Json(_))
    ));
    project.timeline.tracks[0].clips[0].timeline_range = TimeRange::new(
        MediaTime(alpha2_time::MAX_SERIALIZED_TICKS - 120_000),
        MediaTime(alpha2_time::MAX_SERIALIZED_TICKS),
    )
    .expect("range");
    project
        .validate()
        .expect("the largest time a document holds");
}

#[test]
fn whole_numbers_of_free_parameters_are_written_as_javascript_writes_them() {
    let data = |params: &str| {
        format!(
            r#"{{"id":"d","anchor":{{"type":"timeline"}},"kind":"scalars","channels":["y"],"interpolation":"linear","times":[0],"values":[1.0],"made_by":{{"extractor":"com.example.x","version":1,"params":{params}}}}}"#
        )
    };
    let written = |text: &str| {
        let data: crate::DataSet = serde_json::from_str(text).unwrap();
        serde_json::to_string(&data).unwrap()
    };
    let first = written(&data(
        r#"{"a":1.0,"b":1e21,"big":1152921504606846976.0,"c":1,"half":0.5,"k":-0.0,"n":[2.0,{"m":-3.0}],"s":"1.0"}"#,
    ));
    let params = first
        .split(r#""params":"#)
        .nth(1)
        .and_then(|rest| rest.strip_suffix("}}"))
        .unwrap();
    assert_eq!(
        params,
        r#"{"a":1,"b":1e+21,"big":1152921504606847000,"c":1,"half":0.5,"k":0,"n":[2,{"m":-3}],"s":"1.0"}"#
    );
    assert_eq!(written(&first), first);

    let whole = serde_json::json!({ "a": 1.0 });
    let whole = whole.as_object().unwrap();
    let mut made: crate::DataSet = serde_json::from_str(&data("{}")).unwrap();
    made.made_by.as_mut().unwrap().params = whole.clone();
    let source: crate::SourceMadeBy = serde_json::from_value(serde_json::json!({
        "processor": "com.example.x", "version": 1, "params": whole
    }))
    .unwrap();
    for text in [
        serde_json::to_string(&made).unwrap(),
        serde_json::to_string(&source).unwrap(),
    ] {
        assert!(text.contains(r#""params":{"a":1}"#), "{text}");
    }
}
