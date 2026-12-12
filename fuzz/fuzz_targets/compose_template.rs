#![no_main]

use alpha2_compose::diagnose::{TemplateOptions, diagnose_template};
use alpha2_compose::template::{self, BindOptions};
use alpha2_diagnose::Options;
use libfuzzer_sys::fuzz_target;
use serde_json::Value;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut parts = text.splitn(3, '\0');
    let template_text = parts.next().unwrap_or_default();
    let data_part = parts.next();
    let options_part = parts.next();

    let data_value = data_part.and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let options_value = options_part.and_then(|raw| serde_json::from_str::<Value>(raw).ok());

    let theme = options_value
        .as_ref()
        .and_then(|v| v.get("theme"))
        .filter(|v| !v.is_null())
        .cloned();
    let templates = options_value
        .as_ref()
        .and_then(|v| v.get("templates"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut diag_options = TemplateOptions {
        base: Options {
            text: true,
            excerpt: true,
            limit: usize::MAX,
            ..Options::default()
        },
        data: data_value.clone(),
        templates: templates.clone(),
    };
    let report = diagnose_template(template_text, &diag_options);
    assert_eq!(report.valid, !report.has_errors(), "{report:#?}");

    diag_options.base.fix = true;
    let fixed = diagnose_template(template_text, &diag_options);
    assert_eq!(fixed.valid, !fixed.has_errors(), "{fixed:#?}");

    let Ok(template_value) = serde_json::from_str::<Value>(template_text) else {
        return;
    };
    let bind_options = BindOptions { theme, templates };
    let _ = template::data_schema(&template_value);
    let _ = template::bind(
        &template_value,
        data_value.as_ref().unwrap_or(&Value::Null),
        &bind_options,
    );
    let _ = template::lint(
        &template_value,
        data_value.as_ref(),
        &bind_options.templates,
    );
});
