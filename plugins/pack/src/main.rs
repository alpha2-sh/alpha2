//! Packs a plugin crate (wasm32 and native artifacts, resources, `manifest.json`, and license
//! files) into an upload-ready directory without uploading it.
//!
//! ```text
//! cargo run -p alpha2-plugin-pack -- <plugin-dir> --out <dir> [--target <triple>]... [--staticlib-entry <triple>]... [--no-native]
//! cargo run -p alpha2-plugin-pack -- merge <pack-dir> <pack-dir>... --out <dir>
//! cargo run -p alpha2-plugin-pack -- builds-wasm <plugin-dir>
//! ```
//!
//! Reads `descriptor.json`, optional `resources/`, `resources.json`, `about.json`, and
//! `[package.metadata.alpha2-plugin]` (`wasm`, `native-env`). `merge` combines per-target packs.

mod check;
mod merge;
mod notices;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const WASM_RUSTFLAGS: [&str; 3] = [
    "-Ctarget-feature=+simd128,-relaxed-simd",
    "--cfg",
    "getrandom_backend=\"unsupported\"",
];
const ANDROID_16KB_PAGE_RUSTFLAGS: [&str; 2] = ["-C", "link-arg=-Wl,-z,max-page-size=16384"];
const MSVC_STATIC_RUNTIME_RUSTFLAGS: [&str; 2] = ["-C", "target-feature=+crt-static"];
pub(crate) const EMPTY_SHA256: &str =
    "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

const USAGE: &str = "usage: alpha2-plugin-pack <plugin-dir> --out <dir> [--target <triple>]... [--staticlib-entry <triple>]... [--no-native]
       alpha2-plugin-pack merge <pack-dir> <pack-dir>... --out <dir>
       alpha2-plugin-pack builds-wasm <plugin-dir>";

struct Options {
    plugin: PathBuf,
    out: PathBuf,
    targets: Vec<String>,
    staticlib_targets: Vec<String>,
    native: bool,
}

enum Job {
    Pack(Options),
    Merge { inputs: Vec<PathBuf>, out: PathBuf },
    BuildsWasm(PathBuf),
}

fn job() -> Result<Job, String> {
    let mut args = std::env::args().skip(1).peekable();
    match args.peek().map(String::as_str) {
        Some("merge") => {}
        Some("builds-wasm") => {
            args.next();
            return match (args.next(), args.next()) {
                (Some(plugin), None) if !plugin.starts_with('-') => {
                    Ok(Job::BuildsWasm(PathBuf::from(plugin)))
                }
                _ => Err(USAGE.to_owned()),
            };
        }
        _ => return options(args).map(Job::Pack),
    }
    args.next();
    let (mut inputs, mut out) = (Vec::new(), None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            _ if !arg.starts_with('-') => inputs.push(PathBuf::from(arg)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(Job::Merge {
        inputs,
        out: out.ok_or(USAGE)?,
    })
}

fn options(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let (mut plugin, mut out, mut targets, mut staticlib_targets, mut native) =
        (None, None, Vec::new(), Vec::new(), true);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next().map(PathBuf::from),
            "--target" => targets.push(args.next().ok_or(USAGE)?),
            "--staticlib-entry" => staticlib_targets.push(args.next().ok_or(USAGE)?),
            "--no-native" => native = false,
            _ if plugin.is_none() && !arg.starts_with('-') => plugin = Some(PathBuf::from(arg)),
            _ => return Err(USAGE.to_owned()),
        }
    }
    Ok(Options {
        plugin: plugin.ok_or(USAGE)?,
        out: out.ok_or(USAGE)?,
        targets,
        staticlib_targets,
        native,
    })
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command
        .output()
        .map_err(|error| format!("{command:?}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{command:?} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| error.to_string())
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn rustc() -> Command {
    Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
}

fn rustc_version(field: &str) -> Result<String, String> {
    run(rustc().arg("-vV"))?
        .lines()
        .find_map(|line| line.strip_prefix(field)?.strip_prefix(": "))
        .map(str::to_owned)
        .ok_or_else(|| format!("rustc -vV names no {field}"))
}

fn host_triple() -> Result<String, String> {
    rustc_version("host")
}

fn local_root(metadata: &Value) -> Option<PathBuf> {
    let mut directories = metadata["packages"]
        .as_array()?
        .iter()
        .filter(|package| package["source"].is_null())
        .filter_map(|package| Path::new(package["manifest_path"].as_str()?).parent());
    let first = directories.next()?.to_owned();
    let root = directories.try_fold(first, |root, directory| {
        root.ancestors()
            .find(|ancestor| directory.starts_with(ancestor))
            .map(Path::to_owned)
    })?;
    root.parent().is_some().then_some(root)
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(std::env::home_dir()?.join(".cargo")))
}

/// rustc applies the last `--remap-path-prefix` that matches, so a nested directory comes later.
fn path_prefixes(metadata: &Value, target_dir: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let sysroot = PathBuf::from(run(rustc().args(["--print", "sysroot"]))?.trim());
    let commit = rustc_version("commit-hash")?;
    let mut prefixes = Vec::new();
    if let Some(root) = local_root(metadata) {
        prefixes.push((root, "/alpha2".to_owned()));
    }
    if let Some(home) = cargo_home() {
        prefixes.push((home, "/cargo".to_owned()));
    }
    prefixes.push((
        sysroot.join("lib").join("rustlib").join("src").join("rust"),
        format!("/rustc/{commit}"),
    ));
    prefixes.push((target_dir.to_owned(), "/target".to_owned()));
    Ok(prefixes)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Copies `bytes` to `url` under `out` and describes the file as a manifest entry does.
fn place(out: &Path, url: &str, bytes: &[u8]) -> Result<Value, String> {
    let path = out.join(url);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    std::fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(json!({ "url": url, "sha256": sha256(bytes), "bytes": bytes.len() }))
}

fn native_file(library: &str, target: &str) -> String {
    if target.contains("windows") {
        format!("{library}.dll")
    } else if target.contains("apple") {
        format!("lib{library}.dylib")
    } else {
        format!("lib{library}.so")
    }
}

fn staticlib_entry(library: &str, target: &str) -> Result<Value, String> {
    if target.is_empty()
        || target == "wasm32"
        || target.contains(['/', '\\'])
        || target.contains("..")
        || target.chars().any(char::is_whitespace)
    {
        return Err(format!("invalid --staticlib-entry target: {target:?}"));
    }
    Ok(json!({
        "target": target,
        "type": "staticlib",
        "url": format!("{target}/lib{library}.a"),
        "sha256": EMPTY_SHA256,
        "bytes": 0,
    }))
}

fn rustflags_for(
    target: &str,
    wasm: bool,
    prefixes: &[(PathBuf, String)],
) -> Result<(Vec<String>, Vec<String>), String> {
    let mut rustflags = Vec::new();
    if wasm {
        // Relaxed SIMD results differ between runtimes; the target never enables threads. A
        // plugin has no randomness, so getrandom reports it unsupported instead of importing it.
        rustflags.extend(WASM_RUSTFLAGS.map(str::to_owned));
    } else if target.contains("android") {
        rustflags.extend(ANDROID_16KB_PAGE_RUSTFLAGS.map(str::to_owned));
    } else if target.ends_with("-windows-msvc") {
        rustflags.extend(MSVC_STATIC_RUNTIME_RUSTFLAGS.map(str::to_owned));
    }
    let mut cflags = Vec::new();
    for (from, to) in prefixes {
        let from = from
            .to_str()
            .ok_or_else(|| format!("{} is not UTF-8", from.display()))?;
        rustflags.push(format!("--remap-path-prefix={from}={to}"));
        if !from.contains(char::is_whitespace) {
            cflags.push(format!("-ffile-prefix-map={from}={to}"));
        }
    }
    Ok((rustflags, cflags))
}

fn build(
    manifest: &Path,
    target: &str,
    wasm: bool,
    prefixes: &[(PathBuf, String)],
    env: &[(String, String)],
) -> Result<(), String> {
    let mut command = cargo();
    command.args(["build", "--release", "--target", target, "--manifest-path"]);
    command.arg(manifest);
    if !wasm {
        command.envs(env.iter().map(|(name, value)| (name, value)));
    }
    let (rustflags, cflags) = rustflags_for(target, wasm, prefixes)?;
    command.env("CARGO_ENCODED_RUSTFLAGS", rustflags.join("\u{1f}"));
    if !wasm && !target.contains("msvc") {
        for variable in ["CFLAGS", "CXXFLAGS"] {
            let given = std::env::var(variable).unwrap_or_default();
            let flags = std::iter::once(given.as_str())
                .chain(cflags.iter().map(String::as_str))
                .filter(|flag| !flag.is_empty())
                .collect::<Vec<_>>();
            command.env(variable, flags.join(" "));
        }
    }
    run(&mut command).map(drop)
}

/// The regular files directly under `<plugin>/resources/`, copied to `out`, and those
/// `resources.json` lists.
fn resources(plugin: &Path, out: &Path) -> Result<Vec<Value>, String> {
    let mut resources = Vec::new();
    let local = plugin.join("resources");
    if local.is_dir() {
        let mut files = std::fs::read_dir(&local)
            .map_err(|error| error.to_string())?
            .map(|entry| entry.and_then(|entry| Ok((entry.path(), entry.file_type()?))))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        files.sort_by(|(a, _), (b, _)| a.cmp(b));
        for (path, kind) in &files {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("bad resource name")?;
            if !kind.is_file() {
                return Err(format!(
                    "resources/{name} is not a file; resources/ holds files only"
                ));
            }
            let mut entry = place(out, &format!("resources/{name}"), &read(path)?)?;
            entry["name"] = json!(name);
            resources.push(entry);
        }
    }
    let local_count = resources.len();
    let remote = plugin.join("resources.json");
    if remote.is_file() {
        let listed: Vec<Value> = serde_json::from_slice(&read(&remote)?)
            .map_err(|error| format!("resources.json: {error}"))?;
        let mut overlaid = std::collections::HashSet::new();
        for entry in listed {
            let Some(object) = entry.as_object() else {
                return Err("resources.json: every entry must be an object".to_owned());
            };
            let has_source = ["url", "sha256", "bytes", "supplied"]
                .iter()
                .any(|key| object.contains_key(*key));
            if has_source {
                if let Some(name) = object.get("name").and_then(Value::as_str)
                    && resources[..local_count]
                        .iter()
                        .any(|item| item["name"] == name)
                {
                    return Err(format!(
                        "resources.json: entry {name:?} duplicates a file under resources/"
                    ));
                }
                resources.push(entry);
                continue;
            }
            if let Some(unknown) = object
                .keys()
                .find(|key| !matches!(key.as_str(), "name" | "lazy" | "when"))
            {
                return Err(format!(
                    "resources.json: metadata entry has unknown field {unknown:?}"
                ));
            }
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "resources.json: entry has no string name".to_owned())?;
            if !overlaid.insert(name.to_owned()) {
                return Err(format!(
                    "resources.json: duplicate metadata entry for {name:?}"
                ));
            }
            let target = resources[..local_count]
                .iter_mut()
                .find(|item| item["name"] == name)
                .ok_or_else(|| {
                    format!(
                        "resources.json: entry {name:?} has neither url/supplied nor a matching \
                         file under resources/"
                    )
                })?;
            for key in ["lazy", "when"] {
                if let Some(value) = object.get(key) {
                    target[key] = value.clone();
                }
            }
        }
    }

    Ok(resources)
}

fn plugin_kind(package: &Value) -> Result<&'static str, String> {
    match &package["metadata"]["alpha2-plugin"]["kind"] {
        Value::Null => Ok("extractor"),
        Value::String(kind) if kind == "extractor" => Ok("extractor"),
        Value::String(kind) if kind == "processor" => Ok("processor"),
        other => Err(format!(
            "package.metadata.alpha2-plugin.kind is {other}, not \"extractor\" or \"processor\""
        )),
    }
}

fn builds_wasm(package: &Value) -> Result<bool, String> {
    match &package["metadata"]["alpha2-plugin"]["wasm"] {
        Value::Null => Ok(true),
        Value::Bool(wasm) => Ok(*wasm),
        other => Err(format!(
            "package.metadata.alpha2-plugin.wasm is {other}, not true or false"
        )),
    }
}

fn native_env(package: &Value, plugin: &Path) -> Result<Vec<(String, String)>, String> {
    let declared = match &package["metadata"]["alpha2-plugin"]["native-env"] {
        Value::Null => return Ok(Vec::new()),
        Value::Object(declared) => declared,
        other => {
            return Err(format!(
                "package.metadata.alpha2-plugin.native-env is {other}, not a table"
            ));
        }
    };
    declared
        .iter()
        .map(|(name, value)| {
            if let Some(text) = value.as_str() {
                return Ok((name.clone(), text.to_owned()));
            }
            let path = value["path"].as_str().ok_or_else(|| {
                format!("native-env.{name} is neither a string nor {{ path = \"...\" }}")
            })?;
            let file = std::path::absolute(plugin.join(path))
                .map_err(|error| format!("native-env.{name}: {path}: {error}"))?;
            if !file.is_file() {
                return Err(format!(
                    "native-env.{name}: {} is not a file",
                    file.display()
                ));
            }
            Ok((name.clone(), file.to_string_lossy().replace('\\', "/")))
        })
        .collect()
}

fn metadata(manifest_path: &Path) -> Result<Value, String> {
    serde_json::from_str(&run(cargo()
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(manifest_path))?)
    .map_err(|error| error.to_string())
}

fn package<'a>(metadata: &'a Value, manifest_path: &Path) -> Result<&'a Value, String> {
    metadata["packages"]
        .as_array()
        .and_then(|packages| {
            let wanted = std::fs::canonicalize(manifest_path).ok()?;
            packages.iter().find(|package| {
                package["manifest_path"]
                    .as_str()
                    .and_then(|path| std::fs::canonicalize(path).ok())
                    == Some(wanted.clone())
            })
        })
        .ok_or_else(|| "cargo metadata does not list the plugin crate".to_owned())
}

fn staticlib_entries(library: &str, targets: &[String]) -> Result<Vec<Value>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::with_capacity(targets.len());
    for target in targets {
        if !seen.insert(target.as_str()) {
            return Err(format!("duplicate --staticlib-entry target: {target}"));
        }
        entries.push(staticlib_entry(library, target)?);
    }
    Ok(entries)
}

fn pack(options: &Options) -> Result<PathBuf, String> {
    let manifest_path = options.plugin.join("Cargo.toml");
    let metadata = metadata(&manifest_path)?;
    let package = package(&metadata, &manifest_path)?;
    let library = package["name"]
        .as_str()
        .ok_or("unnamed package")?
        .replace('-', "_");
    let target_dir = PathBuf::from(
        metadata["target_directory"]
            .as_str()
            .ok_or("no target dir")?,
    );
    let descriptor_text = String::from_utf8(read(&options.plugin.join("descriptor.json"))?)
        .map_err(|_| "descriptor.json is not UTF-8".to_owned())?;
    let descriptor: Value = serde_json::from_str(&descriptor_text)
        .map_err(|error| format!("descriptor.json: {error}"))?;
    let id = descriptor["id"]
        .as_str()
        .ok_or("descriptor.json has no id")?
        .to_owned();

    let wasm = builds_wasm(package)?;
    let kind = plugin_kind(package)?;
    let native_env = native_env(package, &options.plugin)?;
    if !wasm && !options.native && options.staticlib_targets.is_empty() {
        return Err(format!(
            "{} is native only (package.metadata.alpha2-plugin.wasm = false): --no-native leaves \
             nothing to pack",
            package["name"].as_str().unwrap_or_default()
        ));
    }
    let staticlib = staticlib_entries(&library, &options.staticlib_targets)?;

    let prefixes = path_prefixes(&metadata, &target_dir)?;
    std::fs::create_dir_all(&options.out).map_err(|error| error.to_string())?;
    let mut artifacts = Vec::new();
    if wasm {
        build(
            &manifest_path,
            "wasm32-unknown-unknown",
            true,
            &prefixes,
            &[],
        )?;
        let module =
            read(&target_dir.join(format!("wasm32-unknown-unknown/release/{library}.wasm")))?;
        check::wasm_module(&module)?;
        let mut entry = place(&options.out, &format!("{library}.wasm"), &module)?;
        entry["target"] = json!("wasm32");
        entry["type"] = json!("wasm");
        artifacts.push(entry);
    }
    let mut targets = options.targets.clone();
    if options.native && targets.is_empty() {
        targets.push(host_triple()?);
    }
    for target in targets.iter().filter(|_| options.native) {
        build(&manifest_path, target, false, &prefixes, &native_env)?;
        let file = native_file(&library, target);
        let bytes = read(&target_dir.join(target).join("release").join(&file))?;
        if target.contains("windows") {
            check::windows_library(&file, &bytes)?;
        }
        let mut entry = place(&options.out, &format!("{target}/{file}"), &bytes)?;
        entry["target"] = json!(target);
        entry["type"] = json!("cdylib");
        artifacts.push(entry);
    }
    artifacts.extend(staticlib);

    let resources = resources(&options.plugin, &options.out)?;
    notices::copy_plugin_licences(&options.plugin, &options.out)?;
    let root = package["id"].as_str().ok_or("the plugin crate has no id")?;
    let notices_path = options.out.join("THIRD_PARTY_NOTICES.txt");
    std::fs::write(
        &notices_path,
        notices::third_party_notices(&metadata, root)?,
    )
    .map_err(|error| format!("{}: {error}", notices_path.display()))?;

    let mut manifest = json!({
        "id": id,
        "version": package["version"],
        "abi": "alpha2-plugin/1",
        "kind": kind,
        "artifacts": artifacts,
    });
    if !resources.is_empty() {
        manifest["resources"] = json!(resources);
    }
    let about = options.plugin.join("about.json");
    if about.is_file() {
        let about: Value = serde_json::from_slice(&read(&about)?)
            .map_err(|error| format!("about.json: {error}"))?;
        if !about.is_object() {
            return Err("about.json is not an object".to_owned());
        }
        manifest["about"] = about;
    }
    let path = options.out.join("manifest.json");
    let text = manifest_text(manifest, &descriptor_text)?;
    std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(path)
}

/// The manifest's text with `descriptor` (the crate's `descriptor.json`) as written. The artifact
/// returns those bytes from `describe`, and a loader compares the two parsed; a number serialized
/// again may not parse back to the same value, so the bytes are kept.
fn manifest_text(mut manifest: Value, descriptor: &str) -> Result<String, String> {
    const PLACEHOLDER: &str = "alpha2-plugin-pack:descriptor";
    manifest["descriptor"] = json!(PLACEHOLDER);
    let text = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    let mut text = text.replacen(&format!("\"{PLACEHOLDER}\""), descriptor.trim(), 1);
    text.push('\n');
    Ok(text)
}

fn main() -> ExitCode {
    let done = job().and_then(|job| match job {
        Job::Pack(options) => pack(&options).map(|path| path.display().to_string()),
        Job::Merge { inputs, out } => {
            merge::merge(&inputs, &out).map(|path| path.display().to_string())
        }
        Job::BuildsWasm(plugin) => {
            let manifest_path = plugin.join("Cargo.toml");
            let metadata = metadata(&manifest_path)?;
            builds_wasm(package(&metadata, &manifest_path)?).map(|wasm| wasm.to_string())
        }
    });
    match done {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_builds_wasm_unless_its_metadata_says_wasm_false() {
        assert_eq!(builds_wasm(&json!({ "metadata": null })), Ok(true));
        assert_eq!(
            builds_wasm(&json!({ "metadata": { "other": { "wasm": false } } })),
            Ok(true)
        );
        assert_eq!(
            builds_wasm(&json!({ "metadata": { "alpha2-plugin": { "wasm": true } } })),
            Ok(true)
        );
        assert_eq!(
            builds_wasm(&json!({ "metadata": { "alpha2-plugin": { "wasm": false } } })),
            Ok(false)
        );
        let error = builds_wasm(&json!({ "metadata": { "alpha2-plugin": { "wasm": "no" } } }))
            .expect_err("refused");
        assert!(error.contains("not true or false"), "{error}");
    }

    #[test]
    fn a_crate_declares_its_native_build_environment() {
        let plugin =
            std::env::temp_dir().join(format!("alpha2-pack-native-env-{}", std::process::id()));
        std::fs::create_dir_all(plugin.join("cmake")).expect("scratch dir");
        std::fs::write(plugin.join("cmake/fix.cmake"), "").expect("scratch file");
        let declared = |env: Value| {
            native_env(
                &json!({ "metadata": { "alpha2-plugin": { "native-env": env } } }),
                &plugin,
            )
        };

        assert_eq!(
            native_env(&json!({ "metadata": null }), &plugin),
            Ok(Vec::new())
        );
        let env =
            declared(json!({ "A": "OFF", "B": { "path": "cmake/fix.cmake" } })).expect("declared");
        assert_eq!(env[0], ("A".to_owned(), "OFF".to_owned()));
        assert_eq!(env[1].0, "B");
        let path = Path::new(&env[1].1);
        assert!(path.is_absolute(), "{}", env[1].1);
        assert!(!env[1].1.contains('\\'), "{}", env[1].1);
        assert!(env[1].1.ends_with("/cmake/fix.cmake"), "{}", env[1].1);
        assert!(path.is_file(), "{}", env[1].1);

        let error = declared(json!({ "N": 1 })).expect_err("a number");
        assert!(error.contains("native-env.N"), "{error}");
        let error = declared(json!({ "M": { "path": "cmake/missing.cmake" } }))
            .expect_err("a missing file");
        assert!(error.contains("native-env.M"), "{error}");
        let error = declared(json!(["A"])).expect_err("not a table");
        assert!(error.contains("not a table"), "{error}");
        std::fs::remove_dir_all(&plugin).expect("scratch removed");
    }

    #[test]
    fn a_native_only_crate_refuses_no_native_before_building() {
        let scratch =
            std::env::temp_dir().join(format!("alpha2-pack-no-native-{}", std::process::id()));
        let plugin = scratch.join("plugin");
        let out = scratch.join("out");
        std::fs::create_dir_all(plugin.join("src")).expect("scratch dir");
        std::fs::write(
            plugin.join("Cargo.toml"),
            "[package]\nname = \"native-only\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
             [package.metadata.alpha2-plugin]\nwasm = false\n\n[workspace]\n",
        )
        .expect("scratch manifest");
        std::fs::write(plugin.join("src/lib.rs"), "").expect("scratch source");
        std::fs::write(plugin.join("descriptor.json"), r#"{ "id": "a.b" }"#)
            .expect("scratch descriptor");
        let error = pack(&Options {
            plugin,
            out: out.clone(),
            targets: Vec::new(),
            staticlib_targets: Vec::new(),
            native: false,
        })
        .expect_err("refused");
        assert!(error.contains("native only"), "{error}");
        assert!(!out.exists(), "nothing written");
        std::fs::remove_dir_all(&scratch).expect("scratch removed");
    }

    #[test]
    fn android_targets_inject_16kb_page_alignment_rustflags() {
        let (android, _) =
            rustflags_for("aarch64-linux-android", false, &[]).expect("android rustflags");
        assert_eq!(android, ["-C", "link-arg=-Wl,-z,max-page-size=16384"]);

        let (android_x86, _) =
            rustflags_for("x86_64-linux-android", false, &[]).expect("android x86 rustflags");
        assert_eq!(android_x86, ["-C", "link-arg=-Wl,-z,max-page-size=16384"]);

        let (linux, _) =
            rustflags_for("x86_64-unknown-linux-gnu", false, &[]).expect("linux rustflags");
        assert!(linux.is_empty(), "{linux:?}");

        let (wasm, _) = rustflags_for("wasm32-unknown-unknown", true, &[]).expect("wasm rustflags");
        assert!(!wasm.iter().any(|flag| flag.contains("max-page-size")));
    }

    #[test]
    fn windows_msvc_targets_link_the_c_runtime_statically() {
        for target in ["x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc"] {
            let (windows, _) = rustflags_for(target, false, &[]).expect("windows rustflags");
            assert_eq!(windows, ["-C", "target-feature=+crt-static"]);
        }
        for (target, wasm) in [
            ("x86_64-pc-windows-gnu", false),
            ("x86_64-unknown-linux-gnu", false),
            ("aarch64-linux-android", false),
            ("wasm32-unknown-unknown", true),
        ] {
            let (flags, _) = rustflags_for(target, wasm, &[]).expect("rustflags");
            assert!(
                !flags.iter().any(|flag| flag.contains("crt-static")),
                "{target}: {flags:?}"
            );
        }
    }

    #[test]
    fn staticlib_entry_parses_options_and_validates_target_names() {
        let parsed = options(
            [
                "plugin",
                "--out",
                "dist",
                "--no-native",
                "--staticlib-entry",
                "aarch64-apple-ios",
                "--staticlib-entry",
                "aarch64-apple-ios-sim",
            ]
            .into_iter()
            .map(str::to_owned),
        )
        .expect("options");
        assert!(!parsed.native);
        assert_eq!(
            parsed.staticlib_targets,
            ["aarch64-apple-ios", "aarch64-apple-ios-sim"]
        );

        let entry =
            staticlib_entry("alpha2_plugin_beats", "aarch64-apple-ios").expect("staticlib entry");
        assert_eq!(entry["target"], "aarch64-apple-ios");
        assert_eq!(entry["type"], "staticlib");
        assert_eq!(entry["url"], "aarch64-apple-ios/libalpha2_plugin_beats.a");
        assert_eq!(entry["sha256"], EMPTY_SHA256);
        assert_eq!(entry["bytes"], 0);

        for invalid in ["", "wasm32", "../ios", "ios/arm64", "ios arm64"] {
            assert!(
                staticlib_entry("alpha2_plugin_beats", invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn the_manifest_keeps_the_descriptor_text_as_written() {
        // Serialized again, this number would read back one step lower.
        let descriptor = r#"{ "id": "a.b", "params_schema": { "minimum": -99.999990023795055 } }"#;
        let text =
            manifest_text(json!({ "id": "a.b", "artifacts": [] }), descriptor).expect("manifest");
        assert!(text.contains("-99.999990023795055"), "{text}");
        let manifest: Value = serde_json::from_str(&text).expect("json");
        let written: Value = serde_json::from_str(descriptor).expect("json");
        assert_eq!(manifest["descriptor"], written);
        assert_eq!(manifest["id"], "a.b");
    }

    #[test]
    fn plugin_kind_defaults_to_extractor_and_accepts_processor() {
        assert_eq!(plugin_kind(&json!({ "metadata": null })), Ok("extractor"));
        assert_eq!(
            plugin_kind(&json!({ "metadata": { "alpha2-plugin": { "kind": "extractor" } } })),
            Ok("extractor")
        );
        assert_eq!(
            plugin_kind(&json!({ "metadata": { "alpha2-plugin": { "kind": "processor" } } })),
            Ok("processor")
        );
        let error =
            plugin_kind(&json!({ "metadata": { "alpha2-plugin": { "kind": "generator" } } }))
                .expect_err("refused");
        assert!(
            error.contains("not \"extractor\" or \"processor\""),
            "{error}"
        );
    }

    #[test]
    fn resources_merges_lazy_and_when_metadata_into_local_files() {
        let scratch =
            std::env::temp_dir().join(format!("alpha2-pack-resources-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let plugin = scratch.join("plugin");
        let out = scratch.join("out");
        std::fs::create_dir_all(plugin.join("resources")).expect("resources dir");
        std::fs::write(plugin.join("resources/a.onnx"), b"model-a").expect("a");
        std::fs::write(plugin.join("resources/b.onnx"), b"model-b").expect("b");
        std::fs::write(
            plugin.join("resources.json"),
            serde_json::to_string_pretty(&json!([
                { "name": "a.onnx", "lazy": true, "when": { "mode": ["track"] } },
                { "name": "weights", "supplied": { "shape": "file" } }
            ]))
            .expect("json"),
        )
        .expect("resources.json");

        let packed = resources(&plugin, &out).expect("packed");
        assert_eq!(packed.len(), 3);
        assert_eq!(packed[0]["name"], "a.onnx");
        assert_eq!(packed[0]["url"], "resources/a.onnx");
        assert_eq!(packed[0]["bytes"], 7);
        assert_eq!(packed[0]["lazy"], true);
        assert_eq!(packed[0]["when"], json!({ "mode": ["track"] }));
        assert_eq!(packed[1]["name"], "b.onnx");
        assert!(packed[1].get("lazy").is_none());
        assert_eq!(packed[2]["name"], "weights");

        std::fs::write(
            plugin.join("resources.json"),
            r#"[{ "name": "missing.onnx", "lazy": true }]"#,
        )
        .expect("missing");
        let error = resources(&plugin, &out).expect_err("unmatched metadata");
        assert!(error.contains("matching file under resources/"), "{error}");

        std::fs::write(
            plugin.join("resources.json"),
            r#"[{ "name": "a.onnx", "lazy": true, "extra": 1 }]"#,
        )
        .expect("extra");
        let error = resources(&plugin, &out).expect_err("unknown field");
        assert!(error.contains("unknown field"), "{error}");

        std::fs::write(
            plugin.join("resources.json"),
            r#"[{ "name": "a.onnx", "url": "https://example.com/a.onnx", "sha256": "00", "bytes": 1 }]"#,
        )
        .expect("duplicate");
        let error = resources(&plugin, &out).expect_err("duplicate local");
        assert!(
            error.contains("duplicates a file under resources/"),
            "{error}"
        );

        std::fs::remove_dir_all(&scratch).expect("cleanup");
    }

    #[test]
    fn resources_refuses_a_directory_under_resources() {
        let scratch = std::env::temp_dir().join(format!(
            "alpha2-pack-resources-nested-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&scratch);
        let plugin = scratch.join("plugin");
        std::fs::create_dir_all(plugin.join("resources/models")).expect("resources dir");
        std::fs::write(plugin.join("resources/a.onnx"), b"model-a").expect("a");
        std::fs::write(plugin.join("resources/models/x.onnx"), b"model-x").expect("x");

        let error = resources(&plugin, &scratch.join("out")).expect_err("nested");
        assert_eq!(
            error,
            "resources/models is not a file; resources/ holds files only"
        );

        std::fs::remove_dir_all(&scratch).expect("cleanup");
    }
}
