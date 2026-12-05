//! Writes the project schema, limits and easing presets to `<dir>` and the embedded shape.
//!
//! `cargo run -p alpha2-model --features schema --example emit-schema -- <dir> [<shape>]`

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args
        .next()
        .map_or_else(|| PathBuf::from("schema"), PathBuf::from);
    let shape = args.next().map_or_else(
        || PathBuf::from("crates/model/src/project-shape.json"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&dir)?;
    for (name, value) in [
        (
            "project.v1.schema.json",
            alpha2_model::project_json_schema(),
        ),
        (
            "project-limits.v1.json",
            alpha2_model::project_limits_json(),
        ),
        (
            "easing-presets.v1.json",
            alpha2_model::easing_presets_json(),
        ),
    ] {
        let mut text = serde_json::to_string_pretty(&value)?;
        text.push('\n');
        std::fs::write(dir.join(name), text)?;
    }
    let mut text = serde_json::to_string(&alpha2_model::project_shape_json())?;
    text.push('\n');
    std::fs::write(shape, text)
}
