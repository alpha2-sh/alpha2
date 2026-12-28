//! The files a request supplies for its project.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use alpha2_model::{MediaKind, MediaSource, Project, ProviderSource};

use crate::error::Alpha2Error;
use crate::export::failed;
use crate::frames::FramesRequest;
use crate::session::{ExportRequest, StillsRequest};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Reads {
    pub pictures: bool,
    pub sound: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct RequestInputs<'a> {
    pub assets: &'a HashMap<String, String>,
    pub frames: &'a HashMap<String, Vec<String>>,
    pub resources: &'a HashMap<String, HashMap<String, String>>,
    pub effect_assets: &'a HashMap<String, String>,
}

impl<'a> RequestInputs<'a> {
    pub(crate) fn require(&self, project: &Project, reads: Reads) -> Result<(), Alpha2Error> {
        for source in project.used_sources() {
            let read = (reads.pictures && source.kind != MediaKind::Audio)
                || (reads.sound && source.is_audible());
            if read && source.is_host_supplied() && !self.names(source) {
                return Err(no_path("source", source.id.as_str()));
            }
        }
        let missing = project
            .effect_resources
            .iter()
            .filter(|_| reads.pictures)
            .map(|resource| resource.id.as_str())
            .find(|id| !self.effect_assets.contains_key(*id));
        missing.map_or(Ok(()), |id| Err(no_path("effect resource", id)))
    }

    fn names(&self, source: &MediaSource) -> bool {
        let id = source.id.as_str();
        match &source.provider {
            Some(ProviderSource::ImageSequence { .. }) => {
                self.frames.get(id).is_some_and(|files| !files.is_empty())
            }
            Some(provider) if !provider.reads_file() => true,
            _ => self.assets.contains_key(id),
        }
    }

    pub(crate) fn refuse_outputs<P: AsRef<Path>>(
        &self,
        outputs: impl IntoIterator<Item = P>,
    ) -> Result<(), Alpha2Error> {
        self.refuse_outputs_with(outputs, &BTreeMap::new())
    }

    pub(crate) fn refuse_outputs_with<P: AsRef<Path>>(
        &self,
        outputs: impl IntoIterator<Item = P>,
        supplied: &BTreeMap<String, PathBuf>,
    ) -> Result<(), Alpha2Error> {
        let mut inputs = self.named();
        for (slot, path) in supplied {
            inputs.push((format!("the supplied resource {slot:?}"), path));
        }
        for output in outputs {
            let output = output.as_ref();
            if std::fs::symlink_metadata(output).is_err() {
                continue;
            }
            let canonical = std::fs::canonicalize(output).ok();
            for (name, input) in &inputs {
                let same = alpha2_os::same_file_at(output, input)
                    .map_err(|error| failed("IO_ERROR", error.to_string()))?;
                let inside = input.is_dir()
                    && canonical.as_ref().is_some_and(|output| {
                        std::fs::canonicalize(input).is_ok_and(|input| output.starts_with(input))
                    });
                let relation = match (same, inside) {
                    (true, _) => "is",
                    (false, true) => "lies inside",
                    (false, false) => continue,
                };
                return Err(Alpha2Error::invalid(format!(
                    "the output {} {relation} {name}: write it elsewhere",
                    output.display()
                )));
            }
        }
        Ok(())
    }

    fn named(&self) -> Vec<(String, &'a Path)> {
        let assets = sorted(self.assets)
            .into_iter()
            .map(|(id, path)| (format!("the asset {id:?}"), Path::new(path)));
        let frames = sorted(self.frames).into_iter().flat_map(|(id, files)| {
            files
                .iter()
                .filter(|file| !file.is_empty())
                .map(move |file| (format!("a frame of {id:?}"), Path::new(file)))
        });
        let resources = sorted(self.resources).into_iter().flat_map(|(id, files)| {
            sorted(files).into_iter().map(move |(locator, path)| {
                (
                    format!("the resource {locator:?} of {id:?}"),
                    Path::new(path),
                )
            })
        });
        let effects = sorted(self.effect_assets)
            .into_iter()
            .map(|(id, path)| (format!("the effect asset {id:?}"), Path::new(path)));
        assets
            .chain(frames)
            .chain(resources)
            .chain(effects)
            .collect()
    }
}

fn sorted<T>(map: &HashMap<String, T>) -> Vec<(&String, &T)> {
    let mut entries = map.iter().collect::<Vec<_>>();
    entries.sort_by_key(|(id, _)| *id);
    entries
}

macro_rules! request_inputs {
    ($($request:ty),+) => {$(
        impl $request {
            pub(crate) const fn inputs(&self) -> RequestInputs<'_> {
                RequestInputs {
                    assets: &self.assets,
                    frames: &self.frames,
                    resources: &self.resources,
                    effect_assets: &self.effect_assets,
                }
            }
        }
    )+};
}

request_inputs!(ExportRequest, StillsRequest, FramesRequest);
#[cfg(feature = "plugins")]
request_inputs!(crate::process::ProcessRequest);

pub(crate) fn no_path(kind: &str, id: &str) -> Alpha2Error {
    failed("MISSING_INPUT", format!("{kind} {id} has no asset path"))
}
