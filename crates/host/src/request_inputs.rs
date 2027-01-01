//! The files a request reads, and the refusal of outputs that would replace or delete one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use alpha2_host_media::partial::{ClaimedNames, InputRefusal, refuse_inputs};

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

    pub fn stamped_files(&self) -> crate::render_cache::StampedFiles {
        let mut files = crate::render_cache::StampedFiles::default();
        for (_, path) in self.named() {
            files.add(path);
        }
        files
    }

    /// # Errors
    /// `INVALID_REQUEST` naming the input, or `IO_ERROR` when a file's identity cannot be read.
    pub fn refuse_outputs(
        &self,
        outputs: &[ClaimedNames],
        supplied: &[(String, &Path)],
    ) -> Result<(), HostError> {
        let inputs = [self.named(), supplied.to_vec()].concat();
        refuse_inputs(outputs, &inputs).map_err(|refusal| match refusal {
            InputRefusal::Input(message) => HostError::new("INVALID_REQUEST", message),
            InputRefusal::Io(error) => HostError::io(error),
        })
    }
}

fn sorted<T>(map: &HashMap<String, T>) -> Vec<(&String, &T)> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
}
