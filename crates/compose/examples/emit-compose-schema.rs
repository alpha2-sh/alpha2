//! Writes `<dir>/compose.v1.schema.json`, `<dir>/compose-core.v1.schema.json` and, when given,
//! the diagnostics walker's shape to `<shape>`.
//!
//! `cargo run -p alpha2-compose --features schema --example emit-compose-schema -- <dir> [<shape>]`

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args
        .next()
        .map_or_else(|| PathBuf::from("schema"), PathBuf::from);
    std::fs::create_dir_all(&dir)?;
    for (name, schema) in [
        (
            "compose.v1.schema.json",
            alpha2_compose::compose_json_schema(),
        ),
        (
            "compose-core.v1.schema.json",
            alpha2_compose::compose_core_json_schema(),
        ),
    ] {
        let mut text = serde_json::to_string_pretty(&schema)?;
        text.push('\n');
        std::fs::write(dir.join(name), text)?;
    }
    if let Some(shape) = args.next() {
        let mut text = serde_json::to_string(&alpha2_compose::compose_shape_json())?;
        text.push('\n');
        std::fs::write(shape, text)?;
    }
    Ok(())
}
