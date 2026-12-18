use super::*;

#[test]
fn a_control_request_is_a_json_object_not_its_fields_in_order() {
    assert_eq!(
        parse_status(r#"{"protocolVersion": 2, "requestId": "r", "operation": "status"}"#),
        Ok("r".to_owned())
    );
    assert!(parse_cancel(r#"{"protocolVersion": 2, "requestId": "c", "target": "r"}"#).is_ok());
    let status = r#"[2, "r", 0]"#;
    let cancel = r#" [2, "c", "r"]"#;
    for (line, error) in [
        (status, parse_status(status).err()),
        (cancel, parse_cancel(cancel).err()),
    ] {
        assert_eq!(error, parse_request(line).err(), "{line}");
    }
}

#[test]
fn a_loudness_target_without_a_ceiling_takes_the_one_every_host_takes() {
    let request = LoudnessRequest::from_json(&serde_json::json!({"targetLufs": -16})).expect("ok");
    assert_eq!(
        request.true_peak_ceiling_dbtp.to_bits(),
        alpha2_host_media::DEFAULT_TRUE_PEAK_CEILING_DBTP.to_bits()
    );
    assert_eq!(
        LoudnessRequest::new(-61.0, -1.0).expect_err("out of range"),
        alpha2_host_media::LoudnessTarget::new(-61.0, -1.0).expect_err("out of range")
    );
}

#[test]
fn process_plugin_request_checks_outputs_and_paths() {
    let abs = std::env::temp_dir().join("out.wav");
    let valid = serde_json::json!({
        "protocolVersion": 2,
        "requestId": "proc-1",
        "operation": "processPlugin",
        "project": { "schema_version": 1, "id": "p", "name": "P", "settings": {}, "sources": [], "timeline": { "tracks": [] } },
        "assets": {},
        "plugin": { "manifest": "/tmp/manifest.json", "sha256": "00" },
        "input": { "from": "timeline", "range": { "start": 0, "end": 4000 } },
        "params": { "gain": 0.5 },
        "outputs": { "audio": abs }
    });
    let parsed = parse_request(&valid.to_string()).expect("valid processPlugin");
    assert!(matches!(parsed, Request::ProcessPlugin(_)));
    assert_eq!(parsed.request_id(), "proc-1");

    let mut empty = valid.clone();
    empty["outputs"] = serde_json::json!({});
    assert_eq!(
        parse_request(&empty.to_string())
            .err()
            .map(|error| error.code),
        Some("INVALID_REQUEST")
    );

    let mut relative = valid.clone();
    relative["outputs"] = serde_json::json!({ "audio": "relative.wav" });
    assert_eq!(
        parse_request(&relative.to_string())
            .err()
            .map(|error| error.code),
        Some("INVALID_REQUEST")
    );

    let mut url = valid.clone();
    url["outputs"] = serde_json::json!({ "audio": "https://example.com/out.wav" });
    assert_eq!(
        parse_request(&url.to_string())
            .err()
            .map(|error| error.code),
        Some("INVALID_REQUEST")
    );

    let mut duplicate = valid.clone();
    duplicate["outputs"] = serde_json::json!({ "a": abs, "b": abs });
    assert_eq!(
        parse_request(&duplicate.to_string())
            .err()
            .map(|error| error.code),
        Some("INVALID_REQUEST")
    );
}

#[test]
fn a_control_request_without_an_integer_version_is_an_unsupported_protocol() {
    let codes = [
        r#"{"requestId":"c","operation":"cancel","target":"1"}"#,
        r#"{"protocolVersion":"2","requestId":"c","operation":"cancel","target":"1"}"#,
    ]
    .map(|line| parse_cancel(line).expect_err("refused").code)
    .into_iter()
    .chain(
        [
            r#"{"requestId":"s","operation":"status"}"#,
            r#"{"protocolVersion":"2","requestId":"s","operation":"status"}"#,
        ]
        .map(|line| parse_status(line).expect_err("refused").code),
    )
    .chain(
        parse_request(r#"{"requestId":"e","operation":"export"}"#)
            .err()
            .map(|error| error.code),
    )
    .collect::<Vec<_>>();
    assert_eq!(codes, ["UNSUPPORTED_PROTOCOL"; 5]);
}

#[test]
fn a_control_request_of_another_version_is_refused_before_its_fields_are_read() {
    let status = r#"{"protocolVersion":1,"requestId":"s","operation":"status","since":0}"#;
    let cancel = r#"{"protocolVersion":1,"requestId":"c","operation":"cancel","reason":"x"}"#;
    assert_eq!(
        parse_status(status).expect_err("refused").code,
        "UNSUPPORTED_PROTOCOL"
    );
    assert_eq!(
        parse_cancel(cancel).expect_err("refused").code,
        "UNSUPPORTED_PROTOCOL"
    );
    let unknown = r#"{"protocolVersion":2,"requestId":"s","operation":"status","since":0}"#;
    assert_eq!(
        parse_status(unknown).expect_err("refused").code,
        "INVALID_REQUEST"
    );
    let cancel = parse_cancel(r#"{"protocolVersion":2,"requestId":"c","target":"r"}"#)
        .expect("version 2 parses");
    assert_eq!(
        (cancel.request_id.as_str(), cancel.target.as_str()),
        ("c", "r")
    );
}
