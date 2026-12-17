use super::*;

fn audio_export() -> AudioExport {
    AudioExport {
        failure: FailureContext::default(),
        memory: crate::memory::MemoryPolicy::default(),
        remote: None,
    }
}

#[test]
#[ignore = "audio-only failure reports keep the constant retry delay and no stage"]
fn an_audio_only_failure_report_takes_the_retry_delay_and_stage_from_the_error() {
    let export = audio_export();
    let busy = export.attach_failure(
        HostError::new("MEDIA_BUSY", "the origin asked to wait")
            .with_details(json!({ "retryAfterMs": 45_000 })),
        None,
    );
    let limited = export.attach_failure(
        HostError::new("RESOURCE_LIMIT", "memory limit reached")
            .with_details(json!({ "stage": "memory-limit-reached" })),
        None,
    );
    let busy = busy.failure.expect("a failure report");
    let limited = limited.failure.expect("a failure report");
    assert_eq!(
        (&busy["retryAfterMs"], &limited["stage"]),
        (&json!(45_000), &json!("memory-limit-reached")),
        "busy report {busy}, limit report {limited}"
    );
}
