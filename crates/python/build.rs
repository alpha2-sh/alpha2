//! Embeds the workspace's `schema/` directory, so an editable install and a wheel read the same files.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn files(dir: &Path, found: &mut Vec<PathBuf>) {
    let mut entries = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, found);
        } else {
            found.push(path);
        }
    }
}

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let schema = manifest.join("../../schema");
    println!("cargo:rerun-if-changed={}", schema.display());
    let mut found = Vec::new();
    files(&schema, &mut found);
    let mut table = String::from("pub(crate) const SCHEMA_FILES: &[(&str, &str)] = &[\n");
    for path in found {
        let relative = path
            .strip_prefix(&schema)
            .expect("a file under schema/")
            .to_str()
            .expect("an ASCII path")
            .replace('\\', "/");
        let absolute = fs::canonicalize(&path).expect("a schema file");
        let absolute = absolute.to_str().expect("a UTF-8 path");
        println!("cargo:rerun-if-changed={absolute}");
        writeln!(table, "    ({relative:?}, include_str!({absolute:?})),").expect("a String write");
    }
    table.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out.join("schema_files.rs"), table).expect("writing schema_files.rs");
}
