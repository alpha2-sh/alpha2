#![no_main]

use alpha2_diagnose::{Path, Report, read};
use alpha2_model::{DiagnoseOptions, Project, diagnose_project};
use libfuzzer_sys::fuzz_target;

fn check(text: &str, report: &Report) {
    let accepted = Project::from_json(text).is_ok();
    assert_eq!(report.valid, accepted, "verdict: {report:#?}");
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect();
    if accepted {
        assert!(
            errors.is_empty(),
            "errors on an accepted project: {errors:#?}"
        );
        return;
    }
    assert!(!errors.is_empty(), "refused without an error: {report:#?}");
    let Some(tree) = read::json(text, &Path::root("project")).tree else {
        return;
    };
    for error in errors {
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
    let options = DiagnoseOptions {
        text: true,
        excerpt: true,
        limit: usize::MAX,
        ..DiagnoseOptions::default()
    };
    check(text, &diagnose_project(text, &options));
    let fixed = diagnose_project(
        text,
        &DiagnoseOptions {
            fix: true,
            ..options
        },
    );
    if let Some(fixed_text) = &fixed.fixed {
        check(fixed_text, &fixed);
    }
});
