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

    let mut partial = valid.clone();
    partial["outputs"] =
        serde_json::json!({ "a": abs, "b": abs.with_file_name("out.a2partial.wav") });
    let refused = parse_request(&partial.to_string())
        .err()
        .expect("one output is the other's partial file");
    assert_eq!(refused.code, "INVALID_REQUEST");
    assert!(
        refused
            .message
            .contains("is a name an output uses for itself"),
        "{}",
        refused.message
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

fn proxy_line(fields: serde_json::Value) -> String {
    let mut request = serde_json::json!({
        "protocolVersion": 2, "requestId": "proxy-1", "operation": "proxy",
        "input": "/media/clip.mov", "outputPath": "/proxies/clip.mp4"
    });
    let request_fields = request.as_object_mut().expect("an object");
    if let serde_json::Value::Object(fields) = fields {
        request_fields.extend(fields);
    }
    request.to_string()
}

#[test]
fn a_proxy_request_takes_the_editors_defaults() {
    let request = parse_request(&proxy_line(serde_json::json!({}))).expect("a proxy request");
    assert_eq!(request.request_id(), "proxy-1");
    let Request::Proxy(proxy) = request else {
        panic!("a proxy line parses as a proxy");
    };
    assert_eq!(proxy.input, MediaLocation::Path("/media/clip.mov".into()));
    assert_eq!(proxy.output_path, std::path::Path::new("/proxies/clip.mp4"));
    assert_eq!(proxy.long_edge, 960);
    assert_eq!(proxy.keyframe_interval_seconds.to_bits(), 1.0_f64.to_bits());
    assert_eq!(proxy.video_codec, ProxyVideoCodec::H264);
    assert_eq!(proxy.audio, ProxyAudio::CopyOrAac);
    assert_eq!(proxy.hdr, ProxyHdr::Reject);
    assert_eq!(proxy.alpha, ProxyAlpha::Reject);
    assert!(!proxy.overwrite);
}

#[test]
fn a_proxy_request_takes_every_field() {
    let line = proxy_line(serde_json::json!({
        "input": "https://media.example/clip.mov", "outputPath": "/proxies/clip.MP4",
        "overwrite": true, "longEdge": 1280, "keyframeIntervalSeconds": 0.5,
        "videoCodec": "h264", "audio": "discard", "hdr": "reject", "alpha": "reject"
    }));
    let Ok(Request::Proxy(proxy)) = parse_request(&line) else {
        panic!("a proxy line parses as a proxy");
    };
    assert_eq!(proxy.input.url(), Some("https://media.example/clip.mov"));
    assert!(proxy.overwrite);
    assert_eq!(proxy.long_edge, 1280);
    assert_eq!(proxy.keyframe_interval_seconds.to_bits(), 0.5_f64.to_bits());
    assert_eq!(proxy.audio, ProxyAudio::Discard);
}

#[test]
fn a_proxy_request_refuses_what_it_cannot_make() {
    for (fields, code, named) in [
        (
            serde_json::json!({"longEdge": 1}),
            "INVALID_INPUT",
            "longEdge",
        ),
        (
            serde_json::json!({"longEdge": alpha2_model::MAX_CANVAS_DIMENSION + 1}),
            "INVALID_INPUT",
            "longEdge",
        ),
        (
            serde_json::json!({"longEdge": 960.5}),
            "INVALID_REQUEST",
            "960.5",
        ),
        (
            serde_json::json!({"keyframeIntervalSeconds": 0}),
            "INVALID_INPUT",
            "keyframeIntervalSeconds",
        ),
        (
            serde_json::json!({"keyframeIntervalSeconds": 61}),
            "INVALID_INPUT",
            "keyframeIntervalSeconds",
        ),
        (
            serde_json::json!({"outputPath": "/proxies/clip.mov"}),
            "INVALID_INPUT",
            "outputPath",
        ),
        (
            serde_json::json!({"outputPath": ""}),
            "INVALID_INPUT",
            "outputPath",
        ),
        (
            serde_json::json!({"outputPath": "https://media.example/clip.mp4"}),
            "INVALID_REQUEST",
            "outputPath",
        ),
        (
            serde_json::json!({"input": "http://media.example/clip.mov"}),
            "INVALID_REQUEST",
            "https:",
        ),
        (
            serde_json::json!({"videoCodec": "hevc"}),
            "INVALID_REQUEST",
            "hevc",
        ),
        (
            serde_json::json!({"audio": "copy"}),
            "INVALID_REQUEST",
            "copy_or_aac",
        ),
        (
            serde_json::json!({"hdr": "tonemap_sdr"}),
            "INVALID_REQUEST",
            "tonemap_sdr",
        ),
        (
            serde_json::json!({"output": "/proxies/clip.mp4"}),
            "INVALID_REQUEST",
            "output",
        ),
    ] {
        let error = parse_request(&proxy_line(fields.clone()))
            .err()
            .unwrap_or_else(|| panic!("{fields} parses"));
        assert_eq!(error.code, code, "{fields}: {error}");
        assert!(error.message.contains(named), "{fields}: {error}");
    }
}

#[test]
fn a_proxy_is_never_larger_than_its_original_and_has_even_edges() {
    for (shown, long_edge, size) in [
        ((3840, 2160), 960, (960, 540)),
        ((2160, 3840), 960, (540, 960)),
        ((640, 360), 960, (640, 360)),
        ((641, 361), 960, (642, 362)),
        ((4096, 2160), 960, (960, 506)),
        ((1920, 1080), 1280, (1280, 720)),
        ((4000, 2), 960, (960, 2)),
        ((1, 1), 2, (2, 2)),
    ] {
        assert_eq!(proxy_size(shown, long_edge), size, "{shown:?}");
    }
}

#[test]
fn a_proxy_result_names_every_field_and_writes_absent_ones_as_null() {
    let result = GenerateProxyResult {
        output: "/proxies/clip.mp4".to_owned(),
        recipe: PROXY_RECIPE,
        width: 960,
        height: 540,
        frame_rate: alpha2_time::FrameRate::new(30_000, 1_001).ok(),
        duration_ticks: Some(120_000),
        audio_streams: vec![ProxyAudioTrack {
            codec: "aac",
            sample_rate: 48_000,
            channels: 2,
            copied: true,
        }],
        video_encoder: "h264_nvenc".to_owned(),
        video_pipeline: "readback".to_owned(),
        hardware_decode: true,
        hardware_fallback_reason: None,
        bytes: 5,
        elapsed_ms: 1.5,
    };
    assert_eq!(
        serde_json::to_value(result).expect("JSON"),
        serde_json::json!({
            "output": "/proxies/clip.mp4", "recipe": PROXY_RECIPE, "width": 960, "height": 540,
            "frameRate": {"num": 30_000, "den": 1_001}, "durationTicks": 120_000,
            "audioStreams": [{"codec": "aac", "sampleRate": 48_000, "channels": 2, "copied": true}],
            "videoEncoder": "h264_nvenc", "videoPipeline": "readback", "hardwareDecode": true,
            "hardwareFallbackReason": null, "bytes": 5, "elapsedMs": 1.5
        })
    );
}
