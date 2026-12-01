//! Refuses a build without the whisper.cpp patch, and links clang's runtime for the Metal build
//! on Apple silicon.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=CC");
    println!("cargo:rerun-if-env-changed=CMAKE_PROJECT_INCLUDE");
    require_the_whisper_patch();
    let target = |key: &str| std::env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "macos" || target("CARGO_CFG_TARGET_ARCH") != "aarch64" {
        return;
    }
    // ggml's Metal code calls clang's `__isPlatformVersionAtLeast`; under fat LTO an executable
    // drops the weak copy in Rust's std, so clang's runtime archive provides it.
    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
    let output = Command::new(&compiler)
        .arg("-print-resource-dir")
        .output()
        .unwrap_or_else(|error| panic!("{compiler} -print-resource-dir: {error}"));
    assert!(
        output.status.success(),
        "{compiler} -print-resource-dir: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let resources = String::from_utf8(output.stdout).expect("a UTF-8 path");
    println!(
        "cargo:rustc-link-search=native={}/lib/darwin",
        resources.trim()
    );
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}

fn require_the_whisper_patch() {
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("cmake/whisper.cmake");
    let given = std::env::var_os("CMAKE_PROJECT_INCLUDE").map(PathBuf::from);
    let canonical = |path: &Path| std::fs::canonicalize(path).ok();
    let patched = given
        .as_deref()
        .and_then(canonical)
        .is_some_and(|given| Some(given) == canonical(&own));
    assert!(
        patched,
        "CMAKE_PROJECT_INCLUDE is {given:?}, not {}: whisper.cpp would build without its patch. \
         Run cargo from plugins/, whose .cargo/config.toml sets it, or pack the plugin, then \
         `cargo clean -p whisper-rs-sys` to rebuild what was built without it.",
        own.display()
    );
}
