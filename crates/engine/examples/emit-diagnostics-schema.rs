//! Writes `<dir>/diagnostic-codes.v1.json`, every diagnostic code of every document kind, and
//! `<dir>/diagnostics.v1.schema.json`, the JSON Schema of a diagnostics report.
//!
//! `cargo run -p alpha2-engine --features schema --example emit-diagnostics-schema -- <dir>`

use std::path::PathBuf;

use alpha2_diagnose::codes::{SHAPE, SYNTAX, catalog};
use serde_json::{Map, Value, json};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("schema"), PathBuf::from);
    std::fs::create_dir_all(&dir)?;
    let codes = catalog(&[
        SYNTAX,
        SHAPE,
        alpha2_model::diagnose::codes::LOAD,
        alpha2_model::diagnose::codes::MODEL,
        alpha2_model::diagnose::codes::LINT,
        alpha2_compose::diagnose::CODES,
        alpha2_engine::extract::MANIFEST_CODES,
    ])?;
    let listed: Map<String, Value> = codes
        .into_iter()
        .map(|code| {
            (
                code.name.to_owned(),
                json!({
                    "severity": code.severity.name(),
                    "level": code.level,
                    "summary": code.summary,
                }),
            )
        })
        .collect();
    for (name, value) in [
        ("diagnostic-codes.v1.json", Value::Object(listed)),
        (
            "diagnostics.v1.schema.json",
            alpha2_diagnose::report_json_schema().to_value(),
        ),
    ] {
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        std::fs::write(dir.join(name), text)?;
    }
    Ok(())
}
