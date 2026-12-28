use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use alpha2_engine::EngineProject;
use alpha2_eval::OpaqueSource;
use alpha2_media::{CancelToken, SourceId};
use alpha2_time::{MediaTime, TimeRange};

type Stamp = Option<(u64, Option<SystemTime>)>;

#[derive(Default)]
pub(crate) struct OpaqueFiles {
    read: HashMap<PathBuf, (Stamp, Option<OpaqueSource>)>,
}

impl OpaqueFiles {
    pub(crate) fn of(
        &mut self,
        snapshot: &EngineProject,
        range: TimeRange,
        assets: &HashMap<String, PathBuf>,
        cancel: &CancelToken,
    ) -> HashMap<SourceId, OpaqueSource> {
        snapshot
            .possible_covers(range)
            .into_iter()
            .filter(|id| {
                snapshot
                    .project()
                    .sources
                    .iter()
                    .any(|source| source.id == **id && source.provider.is_none())
            })
            .filter_map(|id| {
                let shape = self.shape(assets.get(id.as_str())?, cancel)?;
                Some((id.clone(), shape))
            })
            .collect()
    }

    pub(crate) fn state_at(
        &mut self,
        ticks: i64,
        snapshot: &mut EngineProject,
        assets: &HashMap<String, PathBuf>,
        cancel: &CancelToken,
    ) {
        let time = MediaTime::from_ticks;
        if let Ok(instant) = TimeRange::new(time(ticks), time(ticks.saturating_add(1))) {
            snapshot.set_opaque_sources(self.of(snapshot, instant, assets, cancel));
        }
    }

    fn shape(&mut self, path: &PathBuf, cancel: &CancelToken) -> Option<OpaqueSource> {
        let stamp = std::fs::metadata(path)
            .ok()
            .map(|file| (file.len(), file.modified().ok()));
        if let Some((read, shape)) = self.read.get(path)
            && *read == stamp
        {
            return *shape;
        }
        let shape =
            alpha2_host_media::probe::opaque_picture(path, cancel).map(|picture| OpaqueSource {
                size: picture.size,
                pixel_aspect: picture.pixel_aspect,
            });
        if !cancel.is_cancelled() {
            self.read.insert(path.clone(), (stamp, shape));
        }
        shape
    }
}
