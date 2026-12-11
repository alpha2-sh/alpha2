//! Replacing a file while it is decoded would corrupt the render that writes it, so an output that
//! is the same file as any input is refused, even when the request overwrites. Files are compared
//! by identity ([`alpha2_os::same_file_at`]), so hard links and symbolic links are caught.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::assets::ProxyRequest;
use crate::protocol::HostError;

pub struct RequestInputs<'a> {
    pub assets: &'a HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    pub proxies: &'a HashMap<String, Vec<ProxyRequest>>,
    pub frames: &'a HashMap<String, Vec<Option<PathBuf>>>,
    pub resources:
        &'a HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
    pub effect_assets: &'a HashMap<String, PathBuf>,
    pub font_files: &'a [PathBuf],
    pub remote_content_hash: alpha2_host_protocol::requests::RemoteContentHash,
}

impl RequestInputs<'_> {
    /// Sorted by ID within each kind, so the input a refusal names does not depend on hash order.
    fn named(&self) -> Vec<(String, &Path)> {
        let mut named = Vec::new();
        for (id, location) in sorted(self.assets) {
            if let Some(path) = location.path() {
                named.push((format!("the asset {id:?}"), path));
            }
        }
        for (id, proxies) in sorted(self.proxies) {
            for proxy in proxies {
                named.push((format!("a proxy of {id:?}"), proxy.path.as_path()));
            }
        }
        for (id, frames) in sorted(self.frames) {
            for path in frames.iter().flatten() {
                named.push((format!("a frame of {id:?}"), path.as_path()));
            }
        }
        for (id, resources) in sorted(self.resources) {
            for (locator, location) in sorted(resources) {
                if let Some(path) = location.path() {
                    named.push((format!("the resource {locator:?} of {id:?}"), path));
                }
            }
        }
        for (id, path) in sorted(self.effect_assets) {
            named.push((format!("the effect asset {id:?}"), path.as_path()));
        }
        for path in self.font_files {
            named.push((format!("the font {}", path.display()), path.as_path()));
        }
        named
    }

    /// # Errors
    /// `INVALID_REQUEST` naming the input, or `IO_ERROR` when a file's identity cannot be read.
    pub fn refuse_output(&self, output: &Path) -> Result<(), HostError> {
        self.refuse_output_with(output, &[])
    }

    /// # Errors
    /// `INVALID_REQUEST` naming the input, or `IO_ERROR` when a file's identity cannot be read.
    pub fn refuse_output_with(
        &self,
        output: &Path,
        extra: &[(String, &Path)],
    ) -> Result<(), HostError> {
        if std::fs::symlink_metadata(output).is_err() {
            return Ok(());
        }
        let output_canonical = std::fs::canonicalize(output).ok();
        for (name, input) in self
            .named()
            .into_iter()
            .chain(extra.iter().map(|(label, path)| (label.clone(), *path)))
        {
            if alpha2_os::same_file_at(output, input).map_err(HostError::io)? {
                return Err(HostError::new(
                    "INVALID_REQUEST",
                    format!(
                        "the output {} is {name}: write it elsewhere",
                        output.display()
                    ),
                ));
            }
            if input.is_dir()
                && let (Some(out_path), Ok(dir_path)) =
                    (output_canonical.as_ref(), std::fs::canonicalize(input))
                && out_path.starts_with(&dir_path)
            {
                return Err(HostError::new(
                    "INVALID_REQUEST",
                    format!(
                        "the output {} lies inside {name}: write it elsewhere",
                        output.display()
                    ),
                ));
            }
        }
        Ok(())
    }
}

fn sorted<T>(map: &HashMap<String, T>) -> Vec<(&String, &T)> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
}
