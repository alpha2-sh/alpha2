use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use alpha2_engine::EngineProject;
use alpha2_eval::OpaqueSource;
use alpha2_host_media::remote::SourceLocation;
use alpha2_media::{Orientation, SampleAspectRatio, SourceId};
use alpha2_time::MediaTime;

use crate::decode::{DecodeScheduler, DecodeWorker, DecodedFrameSet};
use crate::error::HostPipelineError;
use crate::export_decode::DecodeSourcePlan;
use crate::host::Host;
use crate::metrics::ExportMetrics;

pub fn shown_shape(
    (width, height): (u32, u32),
    orientation: Orientation,
    pixels: SampleAspectRatio,
) -> OpaqueSource {
    OpaqueSource {
        size: orientation.displayed_size(width, height),
        pixel_aspect: orientation.displayed_size(pixels.num, pixels.den),
    }
}

pub struct RefutedCover {
    pub source: SourceId,
    pub decoded: DecodedFrameSet,
}

pub struct CoverInputs<'a> {
    pub assets: &'a HashMap<String, SourceLocation>,
    pub sources: &'a DecodeSourcePlan,
    pub worker: &'a DecodeWorker,
}

impl Host {
    pub(crate) fn uncover(
        &self,
        refuted: RefutedCover,
        inputs: &CoverInputs<'_>,
        snapshot: &mut EngineProject,
        scheduler: &mut DecodeScheduler,
        upcoming: impl Iterator<Item = MediaTime>,
        metrics: &mut ExportMetrics,
    ) -> Result<(), HostPipelineError> {
        let RefutedCover { source, decoded } = refuted;
        scheduler.restart(decoded, inputs.worker, metrics, || self.watch_submissions())?;
        self.withdraw_cover(&source, inputs.assets, snapshot);
        let (moved, fallbacks) = self.surfaces_past_budget(
            inputs.sources,
            snapshot,
            &scheduler.moved_to_software,
            upcoming,
        )?;
        metrics.hardware_fallbacks.merge(&fallbacks);
        if !moved.is_empty() {
            inputs.worker.decode_in_software(moved.clone())?;
            scheduler.moved_to_software.extend(moved);
        }
        Ok(())
    }

    pub(crate) fn withdraw_cover(
        &self,
        source: &SourceId,
        assets: &HashMap<String, SourceLocation>,
        snapshot: &mut EngineProject,
    ) {
        snapshot.withdraw_opaque_source(source);
        if let Some(file) = assets.get(source.as_str()) {
            self.refuted_covers.note(file);
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
struct FileIdentity {
    shown: String,
    length: u64,
    modified: Option<SystemTime>,
}

impl FileIdentity {
    fn of(location: &SourceLocation) -> Option<Self> {
        Some(Self {
            shown: location.shown(),
            length: location.byte_length().ok()?,
            modified: location
                .path()
                .and_then(|path| std::fs::metadata(path).ok()?.modified().ok()),
        })
    }
}
#[derive(Default)]
pub struct RefutedCovers(Mutex<HashSet<FileIdentity>>);

impl RefutedCovers {
    pub fn note(&self, location: &SourceLocation) {
        if let Some(file) = FileIdentity::of(location) {
            self.files().insert(file);
        }
    }

    pub fn contains(&self, location: &SourceLocation) -> bool {
        let files = self.files();
        !files.is_empty() && FileIdentity::of(location).is_some_and(|file| files.contains(&file))
    }

    fn files(&self) -> std::sync::MutexGuard<'_, HashSet<FileIdentity>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
