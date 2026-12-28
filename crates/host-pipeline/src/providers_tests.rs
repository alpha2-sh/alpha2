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
