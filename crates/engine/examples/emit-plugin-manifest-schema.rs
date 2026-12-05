//! Writes `<dir>/plugin-manifest.v1.json` and, when given, the diagnostics walker's shape to
//! `<shape>`.
//!
//! `cargo run -p alpha2-engine --features schema --example emit-plugin-manifest-schema -- <dir> [<shape>]`

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let dir = args
        .next()
        .map_or_else(|| PathBuf::from("schema"), PathBuf::from);
    std::fs::create_dir_all(&dir)?;
    let mut text =
        serde_json::to_string_pretty(&alpha2_engine::extract::plugin_manifest_json_schema())?;
    text.push('\n');
    std::fs::write(dir.join("plugin-manifest.v1.json"), text)?;
    if let Some(shape) = args.next() {
        let mut text =
            serde_json::to_string(&alpha2_engine::extract::plugin_manifest_shape_json())?;
        text.push('\n');
        std::fs::write(shape, text)?;
    }
    Ok(())
}
