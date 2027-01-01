use alpha2_media::{ColorMetadata, SourceId};
use alpha2_model::{
    AudioStreamShape, ChannelMap, ChannelTerm, ColorPipeline, HdrSources, MediaFingerprint,
    MediaKind, Project, StreamTopology, VideoStreamShape,
};
use alpha2_time::{FrameRate, MediaTime};
use serde_json::json;

use crate::{
    AssetCatalog, AssetEntry, AudioStreamFacts, ConformIssue, FingerprintField, FingerprintMatch,
    MediaPurpose, OriginalState, ProxyMismatch, ProxyProblem, ProxyState, ProxyVariant, Selection,
    color_pipeline_fingerprint, compare, conform, conform_sources, select,
};

fn rate(num: u32, den: u32) -> FrameRate {
    FrameRate::new(num, den).expect("rate")
}

fn hash(digit: char) -> String {
    std::iter::repeat_n(digit, 64).collect()
}

/// A 10 s 1080p 29.97 fps file with stereo 48 kHz audio.
fn fingerprint() -> MediaFingerprint {
    MediaFingerprint {
        content_sha256: Some(hash('a')),
        byte_length: Some(1_000_000),
        modified_ms: Some(1_790_000_000_000),
        streams: Some(StreamTopology {
            video: Some(VideoStreamShape::new(
                1_920,
                1_080,
                Some(rate(30_000, 1_001)),
            )),
            audio: Some(AudioStreamShape::new(2, 48_000)),
        }),
        duration_ticks: Some(MediaTime(1_200_000)),
        start_ticks: None,
        color: Some(ColorMetadata::default()),
    }
}

fn unhashed() -> MediaFingerprint {
    MediaFingerprint {
        content_sha256: None,
        ..fingerprint()
    }
}

fn proxy(id: &str) -> ProxyVariant {
    ProxyVariant {
        id: id.into(),
        source_revision: 0,
        made_from: fingerprint(),
        width: 960,
        height: 540,
        frame_rate: Some(rate(30_000, 1_001)),
        duration_ticks: Some(1_200_000),
        audio_sample_rate: Some(48_000),
        alpha: false,
        audio_streams: None,
        color_pipeline: None,
        state: ProxyState::Ready,
    }
}

fn source_id(id: &str) -> SourceId {
    SourceId::new(id).expect("id")
}

fn entry(original: OriginalState, proxies: Vec<ProxyVariant>) -> AssetEntry {
    let mut entry = AssetEntry::new(source_id("video"), 0, original);
    entry.proxies = proxies;
    entry
}

fn online() -> OriginalState {
    OriginalState::Online {
        fingerprint: fingerprint(),
    }
}

/// A project showing `video` (recorded with [`fingerprint`]) and a generated fill, plus an
/// unused `spare` source.
fn project() -> Project {
    let recorded = serde_json::to_value(fingerprint()).expect("fingerprint");
    Project::from_json(
        &json!({
            "schema_version": 1,
            "id": "conform",
            "name": "Conform",
            "settings": {
                "width": 1920, "height": 1080,
                "frame_rate": { "num": 30000, "den": 1001 },
                "sample_rate": 48000
            },
            "sources": [
                { "id": "video", "locator": "asset://video", "kind": "video", "fingerprint": recorded },
                { "id": "spare", "locator": "asset://spare", "kind": "video" },
                { "id": "wash", "kind": "generated", "generator": {
                    "type": "fill",
                    "paint": { "type": "solid", "color": { "red": 1, "green": 0, "blue": 0, "alpha": 1 } }
                } }
            ],
            "timeline": { "tracks": [ {
                "id": "v1", "name": "V1", "kind": "video",
                "clips": [
                    { "id": "a", "source_id": "video",
                      "timeline_range": { "start": 0, "end": 120_000 },
                      "source_range": { "start": 0, "end": 120_000 } },
                    { "id": "b", "source_id": "wash",
                      "timeline_range": { "start": 120_000, "end": 240_000 },
                      "source_range": { "start": 0, "end": 120_000 } }
                ]
            } ] }
        })
        .to_string(),
    )
    .expect("project")
}

#[test]
fn hashes_decide_alone() {
    let copied = MediaFingerprint {
        modified_ms: Some(1),
        ..fingerprint()
    };
    assert_eq!(
        compare(&fingerprint(), &copied),
        FingerprintMatch::Identical
    );
    let edited = MediaFingerprint {
        content_sha256: Some(hash('b')),
        ..fingerprint()
    };
    assert_eq!(
        compare(&fingerprint(), &edited),
        FingerprintMatch::Mismatch {
            fields: vec![FingerprintField::Content]
        }
    );
}

#[test]
fn without_hashes_every_shared_part_is_compared_with_demuxer_tolerance() {
    // Another demuxer: an averaged rate, a duration one frame shorter, no color.
    let other = MediaFingerprint {
        streams: Some(StreamTopology {
            video: Some(VideoStreamShape::new(1_920, 1_080, Some(rate(2_997, 100)))),
            audio: Some(AudioStreamShape::new(2, 48_000)),
        }),
        duration_ticks: Some(MediaTime(1_200_000 - 4_004)),
        color: None,
        ..unhashed()
    };
    assert_eq!(compare(&unhashed(), &other), FingerprintMatch::Consistent);
    let longer = MediaFingerprint {
        duration_ticks: Some(MediaTime(1_200_000 + 5_121)),
        byte_length: Some(999),
        ..unhashed()
    };
    assert_eq!(
        compare(&unhashed(), &longer),
        FingerprintMatch::Mismatch {
            fields: vec![FingerprintField::ByteLength, FingerprintField::Duration]
        }
    );
    let silent = MediaFingerprint {
        streams: Some(StreamTopology {
            video: Some(VideoStreamShape::new(1_080, 1_920, None)),
            audio: None,
        }),
        ..unhashed()
    };
    assert_eq!(
        compare(&unhashed(), &silent),
        FingerprintMatch::Mismatch {
            fields: vec![FingerprintField::Streams, FingerprintField::Video]
        }
    );
    // Only a modification time in common, so nothing was compared.
    let dated = MediaFingerprint {
        modified_ms: Some(5),
        ..MediaFingerprint::default()
    };
    assert_eq!(compare(&unhashed(), &dated), FingerprintMatch::Unverified);
    assert!(FingerprintMatch::Unverified.is_acceptable());
}

#[test]
fn each_purpose_reads_its_media() {
    let pipeline = ColorPipeline::default();
    let both = entry(online(), vec![proxy("half")]);
    let original_only = entry(online(), Vec::new());
    let proxy_only = entry(OriginalState::Offline { path: None }, vec![proxy("half")]);
    let half = Selection::Proxy { id: "half".into() };
    let cases = [
        (
            MediaPurpose::Preview,
            [Selection::Original, Selection::Original, half.clone()],
        ),
        (
            MediaPurpose::PreviewProxy,
            [half.clone(), Selection::Original, half.clone()],
        ),
        (
            MediaPurpose::Thumbnail,
            [half.clone(), Selection::Original, half.clone()],
        ),
        (
            MediaPurpose::RemoteEdit,
            [half.clone(), Selection::Original, half.clone()],
        ),
        (
            MediaPurpose::ExportOriginal,
            [
                Selection::Original,
                Selection::Original,
                Selection::Unavailable,
            ],
        ),
        (
            MediaPurpose::ExportProxy,
            [half.clone(), Selection::Original, half],
        ),
    ];
    for (purpose, expected) in cases {
        let got = [&both, &original_only, &proxy_only]
            .map(|entry| select(entry, purpose, Some(&fingerprint()), &pipeline, &[]));
        assert_eq!(got, expected, "{purpose:?}");
    }
}

#[test]
fn an_outdated_proxy_is_read_only_when_nothing_else_can_be() {
    let pipeline = ColorPipeline::default();
    let outdated = |id: &str| ProxyVariant {
        state: ProxyState::Outdated,
        ..proxy(id)
    };
    let offline = || OriginalState::Offline { path: None };
    let old = Selection::Proxy { id: "old".into() };
    let new = Selection::Proxy { id: "new".into() };
    let cases = [
        (
            entry(online(), vec![outdated("old")]),
            [Selection::Original, Selection::Original],
        ),
        (
            entry(online(), vec![outdated("old"), proxy("new")]),
            [Selection::Original, new.clone()],
        ),
        (
            entry(offline(), vec![outdated("old"), proxy("new")]),
            [new.clone(), new],
        ),
        (
            entry(offline(), vec![outdated("old")]),
            [old.clone(), old.clone()],
        ),
        (
            entry(
                offline(),
                vec![ProxyVariant {
                    width: 540,
                    height: 960,
                    ..outdated("old")
                }],
            ),
            [Selection::Unavailable, Selection::Unavailable],
        ),
    ];
    for (entry, [preview, proxied]) in cases {
        let found = entry.original != offline();
        let read = |purpose| select(&entry, purpose, Some(&fingerprint()), &pipeline, &[]);
        assert_eq!(read(MediaPurpose::Preview), preview);
        for purpose in [
            MediaPurpose::PreviewProxy,
            MediaPurpose::Thumbnail,
            MediaPurpose::RemoteEdit,
            MediaPurpose::ExportProxy,
        ] {
            assert_eq!(read(purpose), proxied, "{purpose:?}");
        }
        assert_eq!(
            read(MediaPurpose::ExportOriginal),
            if found {
                Selection::Original
            } else {
                Selection::Unavailable
            }
        );
    }

    let report = conform(
        &project(),
        &catalog(entry(offline(), vec![outdated("old")])),
        MediaPurpose::ExportProxy,
    );
    assert!(report.ready);
    assert_eq!(report.sources[0].usable_proxy.as_deref(), Some("old"));
    assert_eq!(
        report.sources[0].issues[1].issue,
        ConformIssue::Proxy {
            proxy: "old".into(),
            problem: ProxyProblem::Outdated
        }
    );
    assert_eq!(
        kinds(&report),
        [
            ("offline".into(), false),
            ("proxy".into(), false),
            ("using_proxy".into(), false)
        ]
    );
    let online = conform(
        &project(),
        &catalog(entry(online(), vec![outdated("old")])),
        MediaPurpose::ExportProxy,
    );
    assert_eq!(online.sources[0].usable_proxy, None);
    assert_eq!(kinds(&online), [("proxy".into(), false)]);
}

#[test]
fn a_sources_selection_does_not_depend_on_where_its_clips_read_it() {
    let shown = project();
    let mut edited = serde_json::to_value(&shown).expect("JSON");
    let clips = edited["timeline"]["tracks"][0]["clips"]
        .as_array_mut()
        .expect("clips");
    let mut later = clips[0].clone();
    later["id"] = json!("later");
    later["timeline_range"] = json!({ "start": 480_000, "end": 500_000 });
    later["source_range"] = json!({ "start": 700_000, "end": 720_000 });
    later["audio"] = json!({ "stream": 1 });
    clips.push(later);
    clips[0]["timeline_range"] = json!({ "start": 0, "end": 60_000 });
    clips[0]["source_range"] = json!({ "start": 30_000, "end": 90_000 });
    let edited = Project::from_json(&edited.to_string()).expect("project");
    for entry in [
        entry(online(), vec![proxy("half")]),
        entry(online(), Vec::new()),
        entry(OriginalState::Offline { path: None }, vec![proxy("half")]),
    ] {
        let catalog = catalog(entry);
        for purpose in [
            MediaPurpose::Preview,
            MediaPurpose::PreviewProxy,
            MediaPurpose::Thumbnail,
            MediaPurpose::RemoteEdit,
            MediaPurpose::ExportOriginal,
            MediaPurpose::ExportProxy,
        ] {
            let [shown, edited] = [&shown, &edited].map(|project| {
                conform(project, &catalog, purpose)
                    .sources
                    .into_iter()
                    .map(|source| (source.source_id, source.selection))
                    .collect::<Vec<_>>()
            });
            assert_eq!(shown, edited, "{purpose:?}");
        }
    }
}

#[test]
fn a_proxy_stands_in_only_for_the_media_it_was_made_from() {
    let pipeline = ColorPipeline::default();
    let reference = fingerprint();
    let check = |proxy: ProxyVariant| {
        crate::proxy_problem(
            &entry(OriginalState::Offline { path: None }, Vec::new()),
            &proxy,
            Some(&reference),
            &pipeline,
            &[],
        )
    };
    assert_eq!(check(proxy("fine")), None);
    assert_eq!(
        check(ProxyVariant {
            source_revision: 1,
            ..proxy("old")
        }),
        Some(ProxyProblem::StaleRevision)
    );
    let mut other = pipeline;
    other.hdr_peak_nits = 4_000;
    assert_eq!(
        check(ProxyVariant {
            color_pipeline: Some(color_pipeline_fingerprint(&other)),
            ..proxy("graded")
        }),
        Some(ProxyProblem::StaleColorPipeline)
    );
    assert_eq!(
        check(ProxyVariant {
            color_pipeline: Some(color_pipeline_fingerprint(&pipeline)),
            ..proxy("graded")
        }),
        None
    );
    assert_eq!(
        check(ProxyVariant {
            state: ProxyState::Generating,
            ..proxy("soon")
        }),
        Some(ProxyProblem::Pending)
    );
    assert_eq!(
        check(ProxyVariant {
            made_from: MediaFingerprint {
                content_sha256: Some(hash('c')),
                ..fingerprint()
            },
            frame_rate: Some(rate(25, 1)),
            duration_ticks: Some(600_000),
            width: 540,
            height: 960,
            audio_sample_rate: Some(44_100),
            ..proxy("wrong")
        }),
        Some(ProxyProblem::Invalid {
            reasons: vec![
                ProxyMismatch::MadeFrom,
                ProxyMismatch::FrameRate,
                ProxyMismatch::Duration,
                ProxyMismatch::Aspect,
                ProxyMismatch::AudioSampleRate,
            ]
        })
    );
    assert_eq!(
        check(ProxyVariant {
            audio_sample_rate: None,
            ..proxy("mute")
        }),
        Some(ProxyProblem::Invalid {
            reasons: vec![ProxyMismatch::AudioMissing]
        })
    );
}

fn catalog(entry: AssetEntry) -> AssetCatalog {
    AssetCatalog::new(vec![entry])
}

fn kinds(report: &crate::ConformReport) -> Vec<(String, bool)> {
    report.sources[0]
        .issues
        .iter()
        .map(|entry| {
            let value = serde_json::to_value(&entry.issue).expect("issue");
            (
                value["kind"].as_str().expect("kind").to_owned(),
                entry.blocking,
            )
        })
        .collect()
}

#[test]
fn conform_reports_what_blocks_each_purpose() {
    let project = project();
    // Nothing known: every purpose blocks. Unused and generated sources are not listed.
    let empty = conform(&project, &AssetCatalog::default(), MediaPurpose::Preview);
    assert!(!empty.ready);
    assert_eq!(empty.sources.len(), 1);
    assert_eq!(kinds(&empty), [("missing".into(), true)]);

    // Offline with a proxy: preview and proxy export go ahead, an original export does not.
    let offline = catalog(entry(
        OriginalState::Offline { path: None },
        vec![proxy("half")],
    ));
    let preview = conform(&project, &offline, MediaPurpose::Preview);
    assert!(preview.ready);
    assert_eq!(
        kinds(&preview),
        [("offline".into(), false), ("using_proxy".into(), false)]
    );
    let original = conform(&project, &offline, MediaPurpose::ExportOriginal);
    assert!(!original.ready);
    assert_eq!(original.sources[0].selection, Selection::Unavailable);
    assert_eq!(original.sources[0].usable_proxy.as_deref(), Some("half"));
    assert_eq!(kinds(&original), [("offline".into(), true)]);
    assert!(conform(&project, &offline, MediaPurpose::ExportProxy).ready);

    // Found media that differs: a preview warns, an export refuses.
    let relinked = catalog(entry(
        OriginalState::Online {
            fingerprint: MediaFingerprint {
                content_sha256: Some(hash('d')),
                ..fingerprint()
            },
        },
        Vec::new(),
    ));
    assert_eq!(
        kinds(&conform(&project, &relinked, MediaPurpose::Preview)),
        [("fingerprint_mismatch".into(), false)]
    );
    let export = conform(&project, &relinked, MediaPurpose::ExportOriginal);
    assert!(!export.ready);
    assert_eq!(
        export
            .blocking()
            .map(|(_, issue)| issue.clone())
            .collect::<Vec<_>>(),
        [ConformIssue::FingerprintMismatch {
            fields: vec![FingerprintField::Content]
        }]
    );

    // A stale proxy is reported, never read.
    let stale = catalog(entry(
        OriginalState::Offline { path: None },
        vec![ProxyVariant {
            source_revision: 7,
            ..proxy("old")
        }],
    ));
    let preview = conform(&project, &stale, MediaPurpose::Preview);
    assert!(!preview.ready);
    assert_eq!(
        kinds(&preview),
        [("offline".into(), true), ("proxy".into(), false)]
    );

    let fine = conform(
        &project,
        &catalog(entry(online(), Vec::new())),
        MediaPurpose::ExportOriginal,
    );
    assert!(fine.ready);
    assert_eq!(fine.sources[0].issues, [] as [conform::ConformEntry; 0]);
}

#[test]
fn an_hdr_source_blocks_a_project_that_refuses_hdr() {
    let mut project = project();
    project.settings.color.hdr = HdrSources::Reject;
    let hdr = catalog(entry(
        OriginalState::Online {
            fingerprint: MediaFingerprint {
                color: Some(ColorMetadata {
                    dynamic_range: alpha2_media::DynamicRange::Hdr,
                    transfer: alpha2_media::TransferFunction::Pq,
                    ..ColorMetadata::default()
                }),
                content_sha256: None,
                ..fingerprint()
            },
        },
        Vec::new(),
    ));
    let report = conform(&project, &hdr, MediaPurpose::Preview);
    assert!(!report.ready);
    assert_eq!(
        kinds(&report),
        [
            ("fingerprint_mismatch".into(), false),
            ("hdr_rejected".into(), true)
        ]
    );
}

#[test]
fn a_pq_or_hlg_source_is_hdr_whatever_its_dynamic_range_says() {
    // The renderer refuses a PQ or HLG signal as HDR, so conform does too.
    for transfer in [
        alpha2_media::TransferFunction::Pq,
        alpha2_media::TransferFunction::Hlg,
    ] {
        let color = ColorMetadata {
            dynamic_range: alpha2_media::DynamicRange::Sdr,
            transfer,
            ..ColorMetadata::default()
        };
        let mut project = project();
        project.settings.color.hdr = HdrSources::Reject;
        project.sources[0].color_metadata = Some(color);
        if let Some(recorded) = project.sources[0].fingerprint.as_mut() {
            recorded.color = Some(color);
        }
        let found = catalog(entry(
            OriginalState::Online {
                fingerprint: MediaFingerprint {
                    color: Some(color),
                    content_sha256: None,
                    ..fingerprint()
                },
            },
            Vec::new(),
        ));
        let report = conform(&project, &found, MediaPurpose::Preview);
        assert_eq!(
            kinds(&report),
            [("hdr_rejected".into(), true)],
            "{transfer:?}"
        );
    }
}

#[test]
fn a_video_that_declares_no_color_is_reported_as_read_by_the_fallback() {
    // Untagged video is read as BT.709 limited SDR and reported up front.
    let untagged = || {
        catalog(entry(
            OriginalState::Online {
                fingerprint: MediaFingerprint {
                    color: None,
                    content_sha256: None,
                    ..fingerprint()
                },
            },
            Vec::new(),
        ))
    };
    let mut project = project();
    if let Some(recorded) = project.sources[0].fingerprint.as_mut() {
        recorded.color = None;
    }
    for purpose in [MediaPurpose::Preview, MediaPurpose::ExportOriginal] {
        let report = conform(&project, &untagged(), purpose);
        assert!(report.ready, "{purpose:?}: the fallback blocks nothing");
        assert_eq!(
            kinds(&report),
            [("undeclared_color".into(), false)],
            "{purpose:?}"
        );
    }
    // A declaration in the project is what the source is read as.
    let mut declared = project.clone();
    declared.sources[0].color_metadata = Some(ColorMetadata::EXPORT);
    assert!(
        kinds(&conform(&declared, &untagged(), MediaPurpose::Preview)).is_empty(),
        "declared"
    );
    let tagged = catalog(entry(
        OriginalState::Online {
            fingerprint: MediaFingerprint {
                content_sha256: None,
                ..fingerprint()
            },
        },
        Vec::new(),
    ));
    let mut recorded = project.clone();
    recorded.sources[0].fingerprint = Some(fingerprint());
    assert!(
        kinds(&conform(&recorded, &tagged, MediaPurpose::Preview)).is_empty(),
        "tagged"
    );
    // Provider-drawn media is RGB, which the fallback matrix and range do not affect.
    let mut animated = project.clone();
    animated.sources[0].provider = Some(alpha2_model::ProviderSource::AnimatedImage);
    assert!(
        kinds(&conform(&animated, &untagged(), MediaPurpose::Preview)).is_empty(),
        "provider"
    );
    let offline = conform(
        &project,
        &catalog(entry(OriginalState::Offline { path: None }, Vec::new())),
        MediaPurpose::Preview,
    );
    assert_eq!(kinds(&offline), [("offline".into(), true)]);
}

#[test]
fn reports_and_catalogs_have_a_stable_wire_form() {
    let offline = catalog(entry(
        OriginalState::Offline { path: None },
        vec![proxy("half")],
    ));
    let wire = serde_json::to_value(&offline).expect("catalog");
    assert_eq!(wire["assets"][0]["original"], json!({ "state": "offline" }));
    assert_eq!(
        wire["assets"][0]["proxies"][0]["state"],
        json!({ "state": "ready" })
    );
    let round: AssetCatalog = serde_json::from_value(wire).expect("round trip");
    assert_eq!(round, offline);
    let report = conform(&project(), &offline, MediaPurpose::ExportOriginal);
    assert_eq!(
        serde_json::to_value(&report).expect("report"),
        json!({
            "purpose": "export_original",
            "ready": false,
            "sources": [{
                "source_id": "video",
                "selection": { "media": "unavailable" },
                "usable_proxy": "half",
                "issues": [{ "kind": "offline", "blocking": true }]
            }],
            "stale_data": []
        })
    );
}

#[test]
fn conform_checks_the_media_groups_and_composition_sources_read() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/used-sources-corpus.json");
    let cases: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("used-sources corpus"))
            .expect("JSON");
    for case in cases.as_array().expect("cases") {
        let name = case["name"].as_str().expect("name");
        let project = Project::from_json(&case["project"].to_string()).expect("valid");
        let report = conform(
            &project,
            &AssetCatalog::default(),
            MediaPurpose::ExportOriginal,
        );
        let checked = report
            .sources
            .iter()
            .map(|source| source.source_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let read = case["used"]
            .as_array()
            .expect("used")
            .iter()
            .map(|id| id.as_str().expect("id"))
            .filter(|id| {
                project
                    .sources
                    .iter()
                    .any(|source| source.id.as_str() == *id && source.is_host_supplied())
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(checked, read, "{name}");
        assert!(!report.ready, "{name}");
    }
}

#[path = "../benches/support/sources.rs"]
mod sources;

#[test]
fn conform_takes_time_in_proportion_to_the_sources() {
    alpha2_scaling_support::assert_linear_shared(
        "conform",
        10_000 / alpha2_scaling_support::GROWTH,
        sources::many_sources,
        |(project, catalog)| {
            let report = conform(project, catalog, MediaPurpose::Preview);
            assert_eq!(report.sources.len(), project.sources.len());
            report
        },
    );
}

#[test]
fn the_first_entry_for_a_source_is_the_one_conform_reads() {
    let twice = AssetCatalog::new(vec![
        entry(OriginalState::Offline { path: None }, Vec::new()),
        entry(online(), Vec::new()),
    ]);
    let report = conform(&project(), &twice, MediaPurpose::Preview);
    assert_eq!(kinds(&report), [("offline".into(), true)]);
}

#[test]
fn a_proxy_is_checked_against_the_recorded_media_when_the_found_original_differs() {
    let project = project();
    let other = MediaFingerprint {
        content_sha256: Some(hash('b')),
        ..fingerprint()
    };
    let relinked = |made_from: MediaFingerprint| {
        catalog(entry(
            OriginalState::Online {
                fingerprint: other.clone(),
            },
            vec![ProxyVariant {
                made_from,
                ..proxy("half")
            }],
        ))
    };
    // Made from the found media, not the recorded media: never read.
    let wrong = conform(
        &project,
        &relinked(other.clone()),
        MediaPurpose::ExportProxy,
    );
    assert!(!wrong.ready);
    assert_eq!(wrong.sources[0].selection, Selection::Original);
    assert_eq!(wrong.sources[0].usable_proxy, None);
    assert_eq!(
        kinds(&wrong),
        [
            ("fingerprint_mismatch".into(), true),
            ("proxy".into(), false)
        ]
    );
    // Made from the recorded media: a proxy export reads it.
    let right = conform(
        &project,
        &relinked(fingerprint()),
        MediaPurpose::ExportProxy,
    );
    assert!(right.ready, "{:?}", kinds(&right));
    assert_eq!(
        right.sources[0].selection,
        Selection::Proxy { id: "half".into() }
    );
    let original = conform(
        &project,
        &relinked(fingerprint()),
        MediaPurpose::ExportOriginal,
    );
    assert!(!original.ready);
    assert_eq!(original.sources[0].usable_proxy.as_deref(), Some("half"));
}

#[test]
fn a_recorded_hdr_original_blocks_a_project_that_refuses_hdr_while_it_is_offline() {
    let mut project = project();
    project.settings.color.hdr = HdrSources::Reject;
    if let Some(recorded) = project.sources[0].fingerprint.as_mut() {
        recorded.color = Some(ColorMetadata {
            dynamic_range: alpha2_media::DynamicRange::Hdr,
            transfer: alpha2_media::TransferFunction::Pq,
            ..ColorMetadata::default()
        });
    }
    let offline = catalog(entry(
        OriginalState::Offline { path: None },
        vec![proxy("half")],
    ));
    for purpose in [MediaPurpose::Preview, MediaPurpose::ExportProxy] {
        let report = conform(&project, &offline, purpose);
        assert!(!report.ready, "{purpose:?}");
        assert_eq!(
            kinds(&report),
            [
                ("offline".into(), false),
                ("using_proxy".into(), false),
                ("hdr_rejected".into(), true)
            ],
            "{purpose:?}"
        );
    }
}

#[test]
fn a_rate_only_one_side_declares_sets_the_duration_tolerance_either_way() {
    let shape = |rate| {
        Some(StreamTopology {
            video: Some(VideoStreamShape::new(1_920, 1_080, rate)),
            audio: None,
        })
    };
    let without = MediaFingerprint {
        streams: shape(None),
        duration_ticks: Some(MediaTime(1_200_000)),
        ..MediaFingerprint::default()
    };
    let with = MediaFingerprint {
        streams: shape(Some(rate(30_000, 1_001))),
        duration_ticks: Some(MediaTime(1_204_000)),
        ..MediaFingerprint::default()
    };
    assert_eq!(compare(&without, &with), FingerprintMatch::Consistent);
    assert_eq!(compare(&with, &without), FingerprintMatch::Consistent);
    // A proxy's declared rate does the same for a recording without one.
    let reference = MediaFingerprint {
        streams: shape(None),
        duration_ticks: Some(MediaTime(1_200_000)),
        ..MediaFingerprint::default()
    };
    let longer = ProxyVariant {
        made_from: MediaFingerprint::default(),
        duration_ticks: Some(1_204_000),
        audio_sample_rate: None,
        ..proxy("half")
    };
    assert_eq!(
        crate::proxy_problem(
            &entry(OriginalState::Offline { path: None }, Vec::new()),
            &longer,
            Some(&reference),
            &ColorPipeline::default(),
            &[],
        ),
        None
    );
}

#[test]
fn a_stated_rate_is_rounded_to_a_rational() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/cases/media-evidence-corpus.json");
    let corpus: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("corpus")).expect("JSON");
    for case in corpus["rational"].as_array().expect("table") {
        let measured = case[0].as_f64().expect("measured");
        let expected = case[1].as_object().map(|listed| {
            let part = |key: &str| u32::try_from(listed[key].as_u64().expect(key)).expect("u32");
            rate(part("num"), part("den"))
        });
        assert_eq!(crate::rational_rate(measured), expected, "{measured}");
    }
}

#[test]
fn a_frame_rate_is_measured_from_presentation_times() {
    let measure = |times: &[f64]| {
        let mut evidence = crate::FrameRateEvidence::new();
        let taken = times
            .iter()
            .take_while(|&&time| evidence.push(time))
            .count();
        (taken, evidence.rate())
    };
    // Ten frames at 10 fps, then ten at 5 fps: 19 frames over 2.8 s.
    let variable = (0..10)
        .map(|frame| f64::from(frame) / 10.0)
        .chain((0..10).map(|frame| 1.0 + f64::from(frame) / 5.0))
        .collect::<Vec<_>>();
    assert_eq!(measure(&variable), (20, Some(rate(6_786, 1_000))));
    // Stored with B-frames (I P B B ...): the same rate as in order.
    let reordered = (0..200)
        .map(|frame| {
            let frame = match frame % 3 {
                0 => frame,
                1 => frame + 1,
                _ => frame - 1,
            };
            f64::from(frame) * 1_001.0 / 30_000.0
        })
        .collect::<Vec<_>>();
    let (taken, measured) = measure(&reordered);
    assert_eq!(measured, Some(rate(30_000, 1_001)));
    assert_eq!(taken, 136);
    assert_eq!(measure(&[0.0]).1, None);
    assert_eq!(measure(&[1.0, 1.0, 1.0]).1, None);
    assert_eq!(measure(&[f64::NAN, 0.0, 0.5]).1, Some(rate(2, 1)));
}

fn measured_rate(times: impl IntoIterator<Item = f64>) -> Option<FrameRate> {
    let mut evidence = crate::FrameRateEvidence::new();
    for time in times {
        if !evidence.push(time) {
            break;
        }
    }
    evidence.rate()
}

#[test]
fn a_missing_picture_rounding_and_a_first_picture_at_another_time_do_not_change_the_rate() {
    let at = |rate: f64| move |frame: u32| f64::from(frame) / rate;
    let rounded = |seconds: f64| (seconds * 1_000.0).round() / 1_000.0;
    let thirty = at(30.0);
    assert_eq!(
        measured_rate((0..30).map(|frame| rounded(thirty(frame)))),
        Some(rate(30, 1))
    );
    assert_eq!(
        measured_rate((0..150).filter(|frame| *frame != 70).map(thirty)),
        Some(rate(30, 1))
    );
    let jitter =
        |frame: u32| thirty(frame) + [0.0, 0.002, -0.001, 0.001, -0.002][frame as usize % 5];
    assert_eq!(measured_rate((0..150).map(jitter)), Some(rate(30, 1)));
    for (num, den) in [(24_000, 1_001), (25, 1), (30_000, 1_001), (30, 1), (60, 1)] {
        let time = at(f64::from(num) / f64::from(den));
        let late = (0..150).map(|frame| if frame == 0 { 0.0 } else { 0.021 + time(frame) });
        assert_eq!(measured_rate(late), Some(rate(num, den)));
    }
    let cut_by_an_edit = [0.0, 398.0, 4_398.0, 8_398.0];
    assert_eq!(
        measured_rate(cut_by_an_edit.map(|ticks| ticks / 120_000.0)),
        Some(rate(30, 1))
    );
}

#[test]
fn a_variable_or_unusual_rate_is_kept() {
    let telecine =
        (0..150).map(|frame| f64::from(frame / 2 * 5 + frame % 2 * 2) * 1_001.0 / 60_000.0);
    assert_eq!(measured_rate(telecine), Some(rate(24_016, 1_000)));
    let fast = (0..1_200).map(|frame| f64::from(frame) * 1_001.0 / 240_000.0);
    assert_eq!(measured_rate(fast), Some(rate(239_760, 1_000)));
}

#[test]
fn the_order_pictures_are_stored_in_does_not_change_the_rate() {
    let mut time = 0.0;
    let times = (0..400_u32)
        .map(|frame| {
            time += f64::from(20 + frame * frame % 47) / 1_000.0;
            time
        })
        .collect::<Vec<_>>();
    let mut stored = vec![times[0]];
    for group in times[1..].chunks(4) {
        stored.extend(group.last());
        stored.extend(&group[..group.len() - 1]);
    }
    assert_ne!(stored, times);
    assert_eq!(measured_rate(stored), measured_rate(times));
}

#[test]
fn a_frame_rate_from_millisecond_timestamps_matches_ntsc_and_whole_rates() {
    let measure = |num: u32, den: u32| {
        let mut evidence = crate::FrameRateEvidence::new();
        for frame in 0..200_u32 {
            let millis = (f64::from(frame) * f64::from(den) * 1_000.0 / f64::from(num)).round();
            if !evidence.push(millis / 1_000.0) {
                break;
            }
        }
        evidence.rate()
    };
    let measured = [
        (24_000, 1_001),
        (24, 1),
        (30_000, 1_001),
        (30, 1),
        (48_000, 1_001),
        (48, 1),
        (60_000, 1_001),
        (60, 1),
        (120_000, 1_001),
        (120, 1),
    ]
    .map(|(num, den)| (rate(num, den), measure(num, den)));
    let missed: Vec<_> = measured
        .iter()
        .filter(|(declared, measured)| *measured != Some(*declared))
        .collect();
    assert!(missed.is_empty(), "declared and measured: {missed:?}");
}

#[test]
fn a_frame_rate_from_millisecond_timestamps_past_a_start_offset_matches() {
    let measure = |num: u32, den: u32| {
        let mut evidence = crate::FrameRateEvidence::new();
        for frame in 0..1_000_u32 {
            let millis =
                7.0 + (f64::from(frame) * f64::from(den) * 1_000.0 / f64::from(num)).round();
            if !evidence.push(millis / 1_000.0) {
                break;
            }
        }
        evidence.rate()
    };
    assert_eq!(measure(60, 1), Some(rate(60, 1)));
    assert_eq!(measure(60_000, 1_001), Some(rate(60_000, 1_001)));
    assert_eq!(measure(120, 1), Some(rate(120, 1)));
    assert_eq!(measure(120_000, 1_001), Some(rate(120_000, 1_001)));
    assert_eq!(crate::rational_rate(29.985), Some(rate(29_985, 1_000)));
    assert_eq!(crate::rational_rate(29.9786), Some(rate(29_979, 1_000)));
}

#[test]
fn the_tolerances_between_hosts_hold_at_their_limits() {
    use crate::rates_agree;
    assert!(rates_agree(rate(2_997, 100), rate(30_000, 1_001)));
    assert!(rates_agree(rate(30, 1), rate(29_986, 1_000)), "0.047 %");
    assert!(!rates_agree(rate(30, 1), rate(29_984, 1_000)), "0.053 %");
    assert!(!rates_agree(rate(30, 1), rate(29_940, 1_000)), "0.2 %");
    for whole in [24, 30, 48, 60, 120] {
        assert!(
            !rates_agree(rate(whole, 1), rate(whole * 1_000, 1_001)),
            "{whole} against its NTSC neighbour"
        );
    }
    // A 30p proxy of a 29.97 original does not map its timestamps one to one.
    let pipeline = ColorPipeline::default();
    let thirty = ProxyVariant {
        frame_rate: Some(rate(30, 1)),
        ..proxy("30p")
    };
    assert_eq!(
        crate::proxy_problem(
            &entry(OriginalState::Offline { path: None }, Vec::new()),
            &thirty,
            Some(&fingerprint()),
            &pipeline,
            &[],
        ),
        Some(ProxyProblem::Invalid {
            reasons: vec![ProxyMismatch::FrameRate]
        })
    );

    let duration = |streams: Option<StreamTopology>, ticks: i64| {
        let recorded = MediaFingerprint {
            streams: streams.clone(),
            duration_ticks: Some(MediaTime(1_200_000)),
            ..MediaFingerprint::default()
        };
        let found = MediaFingerprint {
            streams,
            duration_ticks: Some(MediaTime(1_200_000 + ticks)),
            ..MediaFingerprint::default()
        };
        compare(&recorded, &found).is_acceptable()
    };
    let audio = Some(StreamTopology {
        video: None,
        audio: Some(AudioStreamShape::new(2, 48_000)),
    });
    assert!(duration(audio.clone(), 5_120));
    assert!(!duration(audio, 5_121));
    // Nothing that says a frame: a millisecond, 120 ticks.
    assert!(duration(None, -120));
    assert!(!duration(None, -121));
}

#[test]
fn the_longer_of_a_frame_and_a_packet_is_the_tolerance() {
    let tolerance =
        |video: FrameRate, audio: u32| crate::duration_tolerance(&[Some(video)], &[Some(audio)]);
    assert_eq!(tolerance(rate(25, 1), 48_000), 5_120);
    assert_eq!(tolerance(rate(10, 1), 48_000), 12_000);
    assert_eq!(tolerance(rate(25, 1), 8_000), 30_720);
}

fn sound(channels: u32, sample_rate: u32) -> MediaFingerprint {
    MediaFingerprint {
        streams: Some(StreamTopology {
            video: None,
            audio: Some(AudioStreamShape::new(channels, sample_rate)),
        }),
        ..MediaFingerprint::default()
    }
}

#[test]
fn a_header_and_its_decoded_sound_agree() {
    for (header, decoded) in [
        (sound(1, 24_000), sound(2, 48_000)),
        (sound(1, 24_000), sound(1, 48_000)),
        (sound(2, 22_050), sound(2, 44_100)),
    ] {
        assert_eq!(compare(&header, &decoded), FingerprintMatch::Consistent);
        assert_eq!(compare(&decoded, &header), FingerprintMatch::Consistent);
    }
}

#[test]
fn another_channel_count_is_a_mismatch() {
    for (recorded, found) in [
        (sound(2, 48_000), sound(6, 48_000)),
        (sound(1, 24_000), sound(6, 48_000)),
        (sound(2, 24_000), sound(1, 48_000)),
        (sound(1, 48_000), sound(2, 48_000)),
    ] {
        for (recorded, found) in [(&recorded, &found), (&found, &recorded)] {
            assert_eq!(
                compare(recorded, found),
                FingerprintMatch::Mismatch {
                    fields: vec![FingerprintField::Audio]
                }
            );
        }
    }
}

/// A failed or unready proxy is never read, even with no evidence to check it against.
#[test]
fn a_failed_proxy_is_reported_and_never_read() {
    let failed = ProxyVariant {
        width: 0,
        height: 0,
        frame_rate: None,
        duration_ticks: None,
        audio_sample_rate: None,
        made_from: MediaFingerprint::default(),
        state: ProxyState::Failed {
            reason: "the proxy file is missing".into(),
        },
        ..proxy("gone")
    };
    let offline = entry(OriginalState::Offline { path: None }, vec![failed.clone()]);
    let pipeline = ColorPipeline::default();
    let problem = Some(ProxyProblem::Failed {
        reason: "the proxy file is missing".into(),
    });
    for reference in [None, Some(MediaFingerprint::default())] {
        assert_eq!(
            crate::proxy_problem(&offline, &failed, reference.as_ref(), &pipeline, &[]),
            problem
        );
        assert_eq!(
            select(
                &offline,
                MediaPurpose::ExportProxy,
                reference.as_ref(),
                &pipeline,
                &[]
            ),
            Selection::Unavailable
        );
    }
    let mut unrecorded = project();
    unrecorded.sources[0].fingerprint = None;
    let report = conform(&unrecorded, &catalog(offline), MediaPurpose::ExportProxy);
    assert!(!report.ready);
    assert_eq!(
        serde_json::to_value(&report.sources[0].issues).expect("issues"),
        json!([
            { "kind": "offline", "blocking": true },
            { "kind": "proxy", "proxy": "gone",
              "problem": { "kind": "failed", "reason": "the proxy file is missing" },
              "blocking": false }
        ])
    );
}

#[test]
fn a_recording_that_shares_nothing_with_the_media_found_is_unverified() {
    let mut project = project();
    project.sources[0].fingerprint = Some(MediaFingerprint {
        modified_ms: Some(5),
        ..MediaFingerprint::default()
    });
    for purpose in [MediaPurpose::Preview, MediaPurpose::ExportOriginal] {
        let report = conform(&project, &catalog(entry(online(), Vec::new())), purpose);
        assert!(report.ready, "{purpose:?}");
        assert_eq!(
            kinds(&report),
            [("fingerprint_unverified".into(), false)],
            "{purpose:?}"
        );
    }
}

#[test]
fn a_catalog_with_malformed_evidence_is_refused_where_it_is_malformed() {
    let upper = MediaFingerprint {
        content_sha256: Some("A".repeat(64)),
        ..fingerprint()
    };
    let found = catalog(entry(
        OriginalState::Online {
            fingerprint: upper.clone(),
        },
        Vec::new(),
    ));
    let error = found.validate().expect_err("an uppercase hash");
    assert_eq!(
        error.to_string(),
        "source video: the original's fingerprint has a malformed content_sha256"
    );
    let negative = catalog(entry(
        OriginalState::Offline { path: None },
        vec![ProxyVariant {
            made_from: MediaFingerprint {
                duration_ticks: Some(MediaTime(-5)),
                ..MediaFingerprint::default()
            },
            ..proxy("half")
        }],
    ));
    assert_eq!(
        negative
            .validate()
            .expect_err("a negative duration")
            .to_string(),
        "source video: proxy half's made_from has a malformed duration_ticks"
    );
    assert_eq!(
        catalog(entry(online(), vec![proxy("half")])).validate(),
        Ok(())
    );
    assert_eq!(upper.malformed_part(), Some("content_sha256"));
    assert_eq!(fingerprint().malformed_part(), None);
    let starting = |start: i64, end: Option<i64>| MediaFingerprint {
        start_ticks: Some(MediaTime::from_ticks(start)),
        duration_ticks: end.map(MediaTime::from_ticks),
        ..fingerprint()
    };
    for (start, end) in [(0, Some(1)), (5, Some(6)), (5, None)] {
        assert_eq!(
            starting(start, end).malformed_part(),
            None,
            "{start} {end:?}"
        );
    }
    for (start, end) in [(-1, None), (-1, Some(6)), (6, Some(6)), (7, Some(6))] {
        let malformed = starting(start, end).malformed_part();
        assert_eq!(malformed, Some("start_ticks"), "{start} {end:?}");
    }
    assert_eq!(
        compare(&starting(5, Some(600_000)), &starting(7, Some(600_000))),
        compare(&starting(5, Some(600_000)), &starting(5, Some(600_000))),
    );
}

#[test]
fn conform_refuses_a_map_over_a_channel_the_file_does_not_list() {
    let with = |stream: Option<u32>, channel_map: Option<ChannelMap>| {
        let mut project = project();
        let audio = &mut project.timeline.tracks[0].clips[0].audio;
        audio.stream = stream;
        audio.channel_map = channel_map;
        project
    };
    let folded = ChannelMap {
        left: vec![ChannelTerm::new(0)],
        right: vec![
            ChannelTerm::new(1),
            ChannelTerm {
                channel: 2,
                gain: -0.5,
            },
        ],
    };
    let mut listed = entry(online(), Vec::new());
    listed.audio_streams = Some(vec![
        AudioStreamFacts::new(2, false),
        AudioStreamFacts::new(4, true),
    ]);
    let check = |project: &Project, entry: &AssetEntry| {
        let report = conform(
            project,
            &catalog(entry.clone()),
            MediaPurpose::ExportOriginal,
        );
        report.sources[0]
            .issues
            .iter()
            .filter_map(|entry| match &entry.issue {
                ConformIssue::AudioSelection { clip, reason } => {
                    assert!(entry.blocking);
                    Some(format!("{clip}: {reason}"))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // The default stream has four channels; stream 0 has two.
    let none: Vec<String> = Vec::new();
    assert_eq!(
        check(&with(None, Some(ChannelMap::pair(3, 2))), &listed),
        none
    );
    assert_eq!(
        check(&with(Some(1), Some(ChannelMap::mono(0))), &listed),
        none
    );
    assert_eq!(check(&with(None, Some(folded.clone())), &listed), none);
    assert_eq!(
        check(&with(Some(0), Some(folded)), &listed),
        ["a: channel 2 does not exist; the audio stream has 2 channels"]
    );
    assert_eq!(
        check(&with(Some(2), None), &listed),
        ["a: audio stream 2 does not exist; the media has 2 audio streams"]
    );
    // Unlisted streams are not checked.
    assert_eq!(
        check(
            &with(Some(5), Some(ChannelMap::mono(9))),
            &entry(online(), Vec::new())
        ),
        none
    );
    let wire = serde_json::to_value(&listed).expect("entry");
    assert_eq!(
        wire["audio_streams"][1],
        json!({ "channels": 4, "default": true })
    );
}

#[test]
fn a_clip_that_names_an_audio_stream_reads_a_proxy_that_has_them_all() {
    let named = |stream: Option<u32>| {
        let mut project = project();
        project.timeline.tracks[0].clips[0].audio.stream = stream;
        project
    };
    let two = || {
        vec![
            AudioStreamFacts::new(2, false),
            AudioStreamFacts::new(2, true),
        ]
    };
    let listing = |streams: Option<Vec<AudioStreamFacts>>| ProxyVariant {
        audio_streams: streams,
        ..proxy("half")
    };
    let made_before = || listing(None);
    let one = || listing(Some(vec![AudioStreamFacts::new(2, true)]));
    let every = || listing(Some(two()));
    let check = |stream, original, listed: bool, proxy: ProxyVariant| {
        let mut entry = entry(original, vec![proxy]);
        entry.audio_streams = listed.then(two);
        let mut report = conform(&named(stream), &catalog(entry), MediaPurpose::ExportProxy);
        let source = report.sources.remove(0);
        let problems = source
            .issues
            .into_iter()
            .filter_map(|entry| match entry.issue {
                ConformIssue::Proxy { problem, .. } => Some(problem),
                _ => None,
            })
            .collect::<Vec<_>>();
        (report.ready, source.selection, problems)
    };
    let half = || Selection::Proxy { id: "half".into() };
    let too_few = || {
        vec![ProxyProblem::Invalid {
            reasons: vec![ProxyMismatch::AudioStreams],
        }]
    };
    let offline = || OriginalState::Offline { path: None };
    for stream in [Some(0), Some(1)] {
        for proxy in [made_before(), one()] {
            assert_eq!(
                check(stream, online(), true, proxy.clone()),
                (true, Selection::Original, too_few()),
                "{stream:?}"
            );
            assert_eq!(
                check(stream, offline(), true, proxy),
                (false, Selection::Unavailable, too_few()),
                "{stream:?}"
            );
        }
        assert_eq!(
            check(stream, online(), true, every()),
            (true, half(), Vec::new())
        );
        assert_eq!(
            check(stream, offline(), false, every()),
            (true, half(), Vec::new())
        );
        assert_eq!(
            check(stream, offline(), false, made_before()),
            (false, half(), Vec::new())
        );
    }
    assert_eq!(
        check(Some(1), offline(), false, one()),
        (false, half(), Vec::new())
    );
    for proxy in [made_before(), one(), every()] {
        for (original, listed) in [(online(), true), (offline(), true), (offline(), false)] {
            assert_eq!(
                check(None, original, listed, proxy.clone()),
                (true, half(), Vec::new())
            );
        }
    }
}

#[test]
fn an_opaque_proxy_does_not_stand_in_for_a_transparent_original() {
    let pipeline = ColorPipeline::default();
    let transparent = ProxyVariant {
        alpha: true,
        ..proxy("half")
    };
    for (original, made, problem) in [
        (true, proxy("half"), Some(ProxyMismatch::Alpha)),
        (true, transparent.clone(), None),
        (false, proxy("half"), None),
        (false, transparent, None),
    ] {
        let mut entry = entry(online(), vec![made]);
        entry.alpha = original;
        let expected = problem.map(|reason| ProxyProblem::Invalid {
            reasons: vec![reason],
        });
        assert_eq!(
            crate::proxy_problem(
                &entry,
                &entry.proxies[0],
                Some(&fingerprint()),
                &pipeline,
                &[]
            ),
            expected
        );
        let selection = select(
            &entry,
            MediaPurpose::ExportProxy,
            Some(&fingerprint()),
            &pipeline,
            &[],
        );
        assert_eq!(
            selection == Selection::Original,
            expected.is_some(),
            "{selection:?}"
        );
    }
}

#[test]
fn an_extraction_that_names_an_audio_stream_reads_a_proxy_that_has_them_all() {
    let project = project();
    let mut two = entry(online(), vec![proxy("half")]);
    two.audio_streams = Some(vec![
        AudioStreamFacts::new(2, true),
        AudioStreamFacts::new(2, false),
    ]);
    let catalog = catalog(two);
    let read = |streams: &[u32]| {
        conform_sources(
            &project,
            vec![&project.sources[0]],
            streams,
            &catalog,
            MediaPurpose::ExportProxy,
        )
        .sources
        .remove(0)
        .selection
    };
    assert_eq!(read(&[1]), Selection::Original);
    assert_eq!(read(&[]), Selection::Proxy { id: "half".into() });
}

#[test]
fn data_made_from_other_media_is_reported_stale() {
    let mut document = serde_json::to_value(project()).expect("json");
    let other = MediaFingerprint {
        content_sha256: Some(hash('b')),
        ..fingerprint()
    };
    document["data"] = json!([
        { "id": "made-here", "anchor": { "type": "source", "source_id": "video" }, "kind": "intervals",
          "intervals": [], "made_from": fingerprint() },
        { "id": "made-elsewhere", "anchor": { "type": "source", "source_id": "video" }, "kind": "intervals",
          "intervals": [], "made_from": other },
        { "id": "unrecorded", "anchor": { "type": "source", "source_id": "video" }, "kind": "intervals",
          "intervals": [] },
        { "id": "timeline", "anchor": { "type": "timeline" }, "kind": "intervals", "intervals": [] }
    ]);
    let project = Project::from_json(&document.to_string()).expect("project");
    let online = catalog(entry(
        OriginalState::Online {
            fingerprint: fingerprint(),
        },
        Vec::new(),
    ));
    let report = conform(&project, &online, MediaPurpose::Preview);
    assert!(report.ready, "stale data never blocks");
    assert_eq!(
        report.stale_data,
        vec![crate::StaleData {
            data: alpha2_model::DataSetId::new("made-elsewhere").expect("id"),
            source: SourceId::new("video").expect("id"),
            fields: vec![FingerprintField::Content],
        }]
    );
    // Media that cannot be read is not judged.
    let offline = catalog(entry(OriginalState::Offline { path: None }, Vec::new()));
    assert_eq!(
        conform(&project, &offline, MediaPurpose::Preview).stale_data,
        Vec::new()
    );
}

fn online_with(streams: Option<StreamTopology>, listed: Vec<AudioStreamFacts>) -> AssetEntry {
    let fingerprint = MediaFingerprint {
        streams,
        ..MediaFingerprint::default()
    };
    AssetEntry {
        audio_streams: Some(listed),
        ..entry(OriginalState::Online { fingerprint }, Vec::new())
    }
}

#[test]
fn a_source_whose_file_has_no_stream_of_its_kind_blocks_every_purpose() {
    let picture = || Some(alpha2_model::VideoStreamShape::new(1920, 1080, None));
    let sound = || Some(alpha2_model::AudioStreamShape::new(2, 48_000));
    let adpcm = || {
        let mut facts = AudioStreamFacts::new(1, false);
        facts.codec = Some("adpcm_ima_wav".into());
        facts
    };
    let missing = |stream, codec: Option<&str>| {
        Some(ConformIssue::MissingStream {
            stream,
            codec: codec.map(str::to_owned),
        })
    };
    let topology = |video, audio| Some(StreamTopology { video, audio });
    let (video, audio) = (
        crate::MissingStreamKind::Video,
        crate::MissingStreamKind::Audio,
    );
    for (kind, streams, listed, expected) in [
        (
            MediaKind::Video,
            topology(None, sound()),
            vec![],
            missing(video, None),
        ),
        (
            MediaKind::Image,
            topology(None, sound()),
            vec![],
            missing(video, None),
        ),
        (
            MediaKind::Video,
            topology(None, None),
            vec![],
            missing(video, None),
        ),
        (
            MediaKind::Audio,
            topology(picture(), None),
            vec![],
            missing(audio, None),
        ),
        (
            MediaKind::Audio,
            topology(None, None),
            vec![adpcm()],
            missing(audio, Some("adpcm_ima_wav")),
        ),
        (MediaKind::Video, topology(picture(), None), vec![], None),
        (MediaKind::Image, topology(picture(), sound()), vec![], None),
        (MediaKind::Audio, topology(picture(), sound()), vec![], None),
        (MediaKind::Audio, None, vec![], None),
        (MediaKind::Video, None, vec![], None),
        (
            MediaKind::Audio,
            topology(picture(), None),
            vec![AudioStreamFacts::new(0, true)],
            None,
        ),
    ] {
        let mut project = project();
        project
            .sources
            .iter_mut()
            .filter(|source| source.is_host_supplied())
            .for_each(|source| {
                source.kind = kind;
                source.fingerprint = None;
            });
        let catalog = catalog(online_with(streams.clone(), listed));
        for purpose in [MediaPurpose::Preview, MediaPurpose::ExportOriginal] {
            let report = conform(&project, &catalog, purpose);
            assert_eq!(
                report.blocking().map(|(_, issue)| issue.clone()).next(),
                expected,
                "{kind:?} {streams:?}"
            );
            assert_eq!(report.ready, expected.is_none(), "{kind:?} {streams:?}");
        }
    }
}

#[test]
fn a_ready_proxy_does_not_hide_that_the_original_has_no_video() {
    let sound = StreamTopology {
        video: None,
        audio: Some(alpha2_model::AudioStreamShape::new(2, 48_000)),
    };
    let proxied = AssetEntry {
        proxies: vec![ProxyVariant {
            made_from: MediaFingerprint::default(),
            ..proxy("half")
        }],
        ..online_with(Some(sound), vec![])
    };
    let json = serde_json::to_value(conform(
        &project(),
        &catalog(proxied),
        MediaPurpose::Preview,
    ))
    .expect("report");
    assert_eq!(
        json["sources"][0]["issues"]
            .as_array()
            .and_then(|issues| issues.last()),
        Some(&serde_json::json!(
            {"kind": "missing_stream", "stream": "video", "blocking": true}
        ))
    );
}

#[test]
fn a_cut_original_is_reported_where_it_is_read_and_blocks_nothing() {
    let cut = || AssetEntry {
        cut_short: true,
        ..entry(online(), Vec::new())
    };
    let written = serde_json::to_value(cut()).expect("json");
    assert_eq!(written["cut_short"], true);
    let whole = serde_json::to_value(entry(online(), Vec::new())).expect("json");
    assert_eq!(whole.get("cut_short"), None);
    let report = conform(&project(), &catalog(cut()), MediaPurpose::ExportOriginal);
    assert!(report.ready);
    assert_eq!(kinds(&report), [("cut_short".to_owned(), false)]);
}
