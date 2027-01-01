use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use alpha2_engine::EngineProject;
use alpha2_eval::OpaqueSource;
use alpha2_media::{CancelToken, SourceId};
use alpha2_model::MediaSource;
use alpha2_os::FileStamp;
use alpha2_time::{MediaTime, TimeRange};

fn read_from_files<'a>(
    mut named: BTreeSet<&'a SourceId>,
    sources: &[MediaSource],
) -> BTreeSet<&'a SourceId> {
    if !named.is_empty() {
        let files = sources
            .iter()
            .filter(|source| source.provider.is_none())
            .map(|source| &source.id)
            .collect::<HashSet<_>>();
        named.retain(|id| files.contains(id));
    }
    named
}

#[derive(Default)]
pub(crate) struct OpaqueFiles {
    read: HashMap<PathBuf, (Option<FileStamp>, Option<OpaqueSource>)>,
}

impl OpaqueFiles {
    pub(crate) fn of(
        &mut self,
        snapshot: &EngineProject,
        range: TimeRange,
        assets: &HashMap<String, PathBuf>,
        cancel: &CancelToken,
    ) -> HashMap<SourceId, OpaqueSource> {
        read_from_files(snapshot.possible_covers(range), &snapshot.project().sources)
            .into_iter()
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

    pub(crate) fn withdraw(
        &mut self,
        source: &SourceId,
        snapshot: &mut EngineProject,
        assets: &HashMap<String, PathBuf>,
    ) {
        snapshot.withdraw_opaque_source(source);
        if let Some((_, shape)) = assets
            .get(source.as_str())
            .and_then(|path| self.read.get_mut(path))
        {
            *shape = None;
        }
    }

    fn shape(&mut self, path: &PathBuf, cancel: &CancelToken) -> Option<OpaqueSource> {
        let stamp = alpha2_os::file_stamp_at(path).ok();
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

#[cfg(test)]
mod tests {
    use super::*;
    use alpha2_model::{MediaKind, ProviderSource};

    fn source(id: String) -> MediaSource {
        let locator = format!("{id}.mp4");
        MediaSource::new(SourceId::new(id).expect("id"), locator, MediaKind::Video)
    }

    #[test]
    fn a_cover_is_a_named_source_that_no_provider_draws() {
        let mut sources = ["file", "drawn", "unnamed"].map(|id| source(id.to_owned()));
        sources[1].provider = Some(
            serde_json::from_value::<ProviderSource>(serde_json::json!({ "format": "lottie" }))
                .expect("provider"),
        );
        let missing = SourceId::new("missing").expect("id");
        let named = BTreeSet::from([&sources[0].id, &sources[1].id, &missing]);
        assert_eq!(
            read_from_files(named, &sources),
            BTreeSet::from([&sources[0].id])
        );
    }

    #[test]
    fn a_picture_replaced_with_its_length_and_date_kept_is_measured_again() {
        let directory = alpha2_test_support::scratch_dir("covers-replaced");
        let (path, next) = (directory.join("still"), directory.join("next"));
        let write = |path: &PathBuf, name: &str| {
            let corpus = crate::extract_cases::tests_dir().join("corpus");
            let mut bytes = std::fs::read(corpus.join(name)).expect("fixture");
            bytes.resize(65_536, 0);
            std::fs::write(path, bytes).expect("write");
        };
        let mut files = OpaqueFiles::default();
        let mut shape = || files.shape(&path, &CancelToken::default());
        write(&path, "exif-orientation-1.jpg");
        assert!(shape().is_some(), "a JPEG is opaque");
        let date = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .expect("date");
        write(&next, "cross_topology_parity.png");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&next)
            .and_then(|next| next.set_modified(date))
            .expect("set the date");
        std::fs::rename(&next, &path).expect("replace");
        assert!(shape().is_none(), "a PNG may not be");
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn covers_are_found_in_time_linear_in_the_sources() {
        alpha2_scaling_support::assert_linear_shared(
            "possible covers",
            alpha2_model::MAX_CLIPS_PER_TRACK * 4 / alpha2_scaling_support::GROWTH,
            |count| {
                (0..count)
                    .map(|at| source(format!("s{at}")))
                    .collect::<Vec<_>>()
            },
            |sources| {
                let named = sources.iter().map(|source| &source.id).collect();
                assert_eq!(read_from_files(named, sources).len(), sources.len());
            },
        );
    }
}
