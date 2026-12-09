//! Plugin packs `scripts/pack-plugins.sh` made once for a test run, in the directory
//! `ALPHA2_PLUGINS_DIR` names, laid out as `<group>/<name>/manifest.json`.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// The variable naming the directory of packs.
pub const PLUGINS_DIR: &str = "ALPHA2_PLUGINS_DIR";

/// A pack found in `ALPHA2_PLUGINS_DIR`.
pub struct Prepacked {
    /// The directory the manifest lies in; its URLs are relative to it.
    pub dir: PathBuf,
    /// The parsed `manifest.json`.
    pub manifest: Value,
}

impl Prepacked {
    /// The pack of the plugin crate `crate_path` (`plugins/<group>/<name>` or `<group>/<name>`),
    /// when `ALPHA2_PLUGINS_DIR` is set and holds it with a native artifact, as a pack made without
    /// `--no-native` does.
    #[must_use]
    pub fn with_native(crate_path: &str) -> Option<Self> {
        let root = std::env::var_os(PLUGINS_DIR)?;
        let dir = Path::new(&root).join(crate_path.strip_prefix("plugins/").unwrap_or(crate_path));
        let manifest =
            serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).ok()?).ok()?;
        let pack = Self { dir, manifest };
        pack.artifact("cdylib", None).is_some().then_some(pack)
    }

    /// The existing file of the artifact of `kind` (`wasm` or `cdylib`), for `target` when given.
    #[must_use]
    pub fn artifact(&self, kind: &str, target: Option<&str>) -> Option<PathBuf> {
        self.manifest["artifacts"]
            .as_array()?
            .iter()
            .filter(|artifact| artifact["type"] == kind)
            .filter(|artifact| target.is_none_or(|target| artifact["target"] == target))
            .find_map(|artifact| Some(self.dir.join(artifact["url"].as_str()?)))
            .filter(|path| path.is_file())
    }
}
