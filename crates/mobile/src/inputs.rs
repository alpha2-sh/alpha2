//! The files a request supplies for its project.

use std::collections::HashMap;

use alpha2_model::{MediaKind, MediaSource, Project, ProviderSource};

use crate::error::Alpha2Error;
use crate::export::failed;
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
    pub effect_assets: &'a HashMap<String, String>,
}

impl RequestInputs<'_> {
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
}

impl ExportRequest {
    pub(crate) const fn inputs(&self) -> RequestInputs<'_> {
        RequestInputs {
            assets: &self.assets,
            frames: &self.frames,
            effect_assets: &self.effect_assets,
        }
    }
}

impl StillsRequest {
    pub(crate) const fn inputs(&self) -> RequestInputs<'_> {
        RequestInputs {
            assets: &self.assets,
            frames: &self.frames,
            effect_assets: &self.effect_assets,
        }
    }
}

pub(crate) fn no_path(kind: &str, id: &str) -> Alpha2Error {
    failed("MISSING_INPUT", format!("{kind} {id} has no asset path"))
}
