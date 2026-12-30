use super::*;

#[test]
fn a_reader_end_has_a_code_and_details() {
    let source = SourceId::new("logo").expect("source ID");
    for (end, code, details) in [
        (
            ReaderEnd::Crashed {
                signal: Some(11),
                exit: None,
            },
            "INVALID_INPUT",
            serde_json::json!({"ended": "crashed", "signal": 11}),
        ),
        (
            ReaderEnd::Crashed {
                signal: None,
                exit: Some(7),
            },
            "INVALID_INPUT",
            serde_json::json!({"ended": "crashed", "exit": 7}),
        ),
        (
            ReaderEnd::Crashed {
                signal: None,
                exit: None,
            },
            "INVALID_INPUT",
            serde_json::json!({"ended": "crashed"}),
        ),
        (
            ReaderEnd::MemoryLimit { limit_bytes: 9 },
            "RESOURCE_LIMIT",
            serde_json::json!({"ended": "memory-limit", "limitBytes": 9}),
        ),
        (
            ReaderEnd::TimeLimit { limit_ms: 8 },
            "RESOURCE_LIMIT",
            serde_json::json!({"ended": "time-limit", "limitMs": 8}),
        ),
        (
            ReaderEnd::NotStarted,
            "INTERNAL",
            serde_json::json!({"ended": "not-started"}),
        ),
    ] {
        let error = refused(
            &source,
            &ExtensionError::Reader {
                end,
                message: "it ended".to_owned(),
            },
        );
        assert_eq!(error.code, Some(code));
        assert_eq!(error.message, "extension source logo: it ended");
        let named = error.details.expect("details");
        assert_eq!(named["reader"], details);
        assert_eq!(named.len(), 1);
    }
    let missing = refused(&source, &ExtensionError::MissingResource("a".to_owned()));
    assert_eq!(missing.details, None);
}

#[test]
fn notes_outlive_the_providers_that_made_them() {
    let gif = std::env::temp_dir().join(format!("alpha2-notes-{}.gif", std::process::id()));
    let mut bytes = b"GIF89a\x01\0\x01\0\x80\0\0\x10\x20\x30\xff\xff\xff".to_vec();
    for _ in 0..2 {
        bytes.extend_from_slice(&[0x21, 0xf9, 4, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&[0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
        bytes.extend_from_slice(&[2, 2, 0x44, 1, 0]);
    }
    bytes.push(0x3b);
    std::fs::write(&gif, bytes).expect("a GIF");
    let project = alpha2_model::Project::from_json(
        &serde_json::json!({
            "schema_version": 1, "id": "p", "name": "P",
            "settings": { "width": 2, "height": 2,
                          "frame_rate": { "num": 30, "den": 1 }, "sample_rate": 48_000 },
            "sources": [{ "id": "g", "kind": "video", "locator": "asset://g",
                          "provider": { "format": "animated_image" } }],
            "timeline": { "tracks": [{ "id": "t", "name": "T", "kind": "video", "clips": [{
                "id": "c", "source_id": "g",
                "timeline_range": { "start": 0, "end": 12_000 },
                "source_range": { "start": 0, "end": 12_000 }
            }] }] }
        })
        .to_string(),
    )
    .expect("a project");
    let snapshot = EngineProject::new(project).expect("a valid project");
    let cursor = (
        SourceId::new("g").expect("a source ID"),
        ClipId::new("c").expect("a clip ID"),
        None,
    );
    let notes = Arc::new(ProviderNotes::default());
    for _ in 0..2 {
        let media = ProviderMedia::new(
            Arc::new(Registry::with_defaults()),
            &snapshot,
            ProviderFiles {
                originals: HashMap::from([("g".to_owned(), gif.as_path().into())]),
                ..ProviderFiles::default()
            },
            (2, 2),
            1 << 20,
        )
        .with_notes(Arc::clone(&notes));
        media
            .frame(&cursor, MediaTime::ZERO, 0, &CancelToken::default())
            .expect("a picture");
        assert_eq!(media.diagnostics_json(), notes.to_json());
    }
    std::fs::remove_file(&gif).ok();
    assert_eq!(
        notes.to_json(),
        (
            serde_json::json!([{"source": "g", "kind": "normalized_delay", "first_frame": 0,
                "frames": 2, "declared_ms": 0}]),
            0
        )
    );
}
