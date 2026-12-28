#![no_main]

use alpha2_compose::diagnose::{SpecOptions, diagnose_spec};
use alpha2_diagnose::{Path, Report, read};
use libfuzzer_sys::fuzz_target;

const FACTS: &str = r#"{"media": {
  "slides/01.jpg": {"width": 2400, "height": 1600}, "slides/02.jpg": {"width": 2400, "height": 1600},
  "slides/03.jpg": {"width": 2400, "height": 1600}, "slides/04.jpg": {"width": 2400, "height": 1600},
  "music.m4a": {"duration_ticks": 8400000, "has_audio": true},
  "talk.mp4": {"width": 1080, "height": 1920, "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 7200000, "has_audio": true},
  "logo.png": {"width": 512, "height": 512},
  "wide.mp4": {"width": 1920, "height": 1080, "frame_rate": {"num": 30, "den": 1}, "duration_ticks": 1200000, "has_audio": true}
}}"#;

fn engine_accepts(spec: &str, facts: &str) -> bool {
    alpha2_compose::bind_json(spec, "null", "{}")
        .is_ok_and(|bound| alpha2_compose::compile_json(&bound, facts, &[]).is_ok())
}

fn check(text: &str, facts: &str, report: &Report) {
    let recovered = report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code.starts_with("syntax."));
    assert_eq!(
        report.valid,
        engine_accepts(text, facts) && !recovered,
        "verdict: {report:#?}"
    );
    assert_eq!(
        report.valid,
        !report.has_errors(),
        "errors and verdict: {report:#?}"
    );
    let Some(tree) = read::json(text, &Path::root("spec")).tree else {
        return;
    };
    for error in report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
    {
        assert!(
            tree.at(&error.path).is_some(),
            "{} names no value: {error:#?}",
            error.path
        );
    }
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (spec, facts) = text.split_once('\0').unwrap_or((text, FACTS));
    if alpha2_compose::parse_facts(facts).is_err() {
        return;
    }
    let Ok(facts_value) = serde_json::from_str::<serde_json::Value>(facts) else {
        return;
    };
    let options = serde_json::json!({"facts": facts_value, "text": true, "excerpt": true, "limit": usize::MAX});
    let Ok(mut parsed) = serde_json::from_value::<SpecOptions>(options) else {
        return;
    };
    check(spec, facts, &diagnose_spec(spec, &parsed));
    parsed.base.fix = true;
    let fixed = diagnose_spec(spec, &parsed);
    if let Some(fixed_text) = &fixed.fixed {
        check(fixed_text, facts, &fixed);
    }
});
