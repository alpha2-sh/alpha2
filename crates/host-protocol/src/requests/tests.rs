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
