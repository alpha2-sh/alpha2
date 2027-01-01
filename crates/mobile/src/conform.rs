//! A project's media checked as the desktop host's `conform` checks it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use alpha2_assets::{AssetCatalog, AssetEntry, MediaPurpose, OriginalState};
use alpha2_extensions::{MAX_RESOURCE_BYTES, NoResources, Registry, Timing};
use alpha2_host_media::probe::{ProbeError, file_evidence, probe_file, sha256};
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_pipeline::providers::{frame_files, read_resource, read_source};
use alpha2_media::CancelToken;
use alpha2_model::{
    MediaFingerprint, MediaKind, Project, ProviderSource, StreamTopology, VideoStreamShape,
};
use serde_json::json;

use crate::error::Alpha2Error;
use crate::job::Job;
use crate::platform::Platform;
use crate::probe::internal;
use crate::session::Alpha2;

/// What [`Alpha2::conform`] reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct ConformRequest {
    /// The project, as project JSON.
    pub project_json: String,
    /// Media file paths in the app's sandbox, by source ID.
    pub assets: HashMap<String, String>,
    /// What the media is read for: `preview`, `preview_proxy`, `thumbnail`, `remote_edit`,
    /// `export_original` or `export_proxy`; `export_original` when unset.
    pub purpose: Option<String>,
    /// Each image sequence's frame files, by source ID, in the sequence's order; an empty path
    /// where the sequence has a gap.
    #[uniffi(default)]
    pub frames: HashMap<String, Vec<String>>,
}

/// A running conform.
#[derive(uniffi::Object)]
pub struct ConformHandle {
    job: Arc<Job<String>>,
}

#[uniffi::export]
impl ConformHandle {
    /// Stops at the next source or block; [`Self::outcome`] then returns [`Alpha2Error::Aborted`].
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
    }

    /// Whether the conform has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// `{"catalog", "report"}` once every source is read.
    ///
    /// # Errors
    /// [`Alpha2Error::Aborted`] after [`Self::cancel`]; `INTERNAL` when its thread panicked;
    /// [`Alpha2Error::InvalidInput`] when the outcome was already taken.
    pub async fn outcome(&self) -> Result<String, Alpha2Error> {
        self.job.outcome().await
    }
}

#[uniffi::export]
impl Alpha2 {
    /// Starts checking the media of every source the project renders on a library thread, as
    /// the desktop host's `conform` does. The outcome is `{"catalog", "report"}`: the asset
    /// catalog of what this device finds (each file probed, hashed only where the project
    /// records a hash, and opened by a decoder here) and the conform report for `purpose`.
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for an invalid project or an unknown purpose. Later
    /// failures are what [`ConformHandle::outcome`] returns.
    pub fn conform(&self, request: ConformRequest) -> Result<Arc<ConformHandle>, Alpha2Error> {
        let project = Project::from_json(&request.project_json).map_err(|error| {
            Alpha2Error::InvalidInput {
                problems: vec![error.to_string()],
            }
        })?;
        let purpose = match &request.purpose {
            None => MediaPurpose::ExportOriginal,
            Some(purpose) => serde_json::from_value(json!(purpose)).map_err(|_| {
                Alpha2Error::invalid(format!("unknown conform purpose {purpose:?}"))
            })?,
        };
        let handle = Arc::new(ConformHandle {
            job: Job::new("conform"),
        });
        let cancel = handle.job.cancel_token().clone();
        let platform = self.platform();
        handle.job.spawn("alpha2-conform", move || {
            let catalog = catalog(&project, &request, platform.as_ref(), &cancel)?;
            let report = alpha2_assets::conform(&project, &catalog, purpose);
            serde_json::to_string(&json!({"catalog": catalog, "report": report})).map_err(internal)
        })?;
        Ok(handle)
    }
}

pub(crate) fn catalog(
    project: &Project,
    request: &ConformRequest,
    platform: &dyn Platform,
    cancel: &CancelToken,
) -> Result<AssetCatalog, Alpha2Error> {
    let mut assets = Vec::new();
    for source in project
        .used_sources()
        .into_iter()
        .filter(|source| source.is_host_supplied())
    {
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        let hash = source
            .fingerprint
            .as_ref()
            .is_some_and(|fingerprint| fingerprint.content_sha256.is_some());
        let path = request.assets.get(source.id.as_str()).map(PathBuf::from);
        if let Some(provider) = &source.provider {
            let frames = request.frames.get(source.id.as_str());
            if let Some(original) =
                provider_original(provider, path.as_deref(), frames, hash, cancel)?
            {
                assets.push(AssetEntry::new(source.id.clone(), 0, original));
            }
            continue;
        }
        let Some(path) = path else {
            continue;
        };
        let mut entry = AssetEntry::new(
            source.id.clone(),
            0,
            OriginalState::Offline {
                path: Some(path.display().to_string()),
            },
        );
        match file_evidence(&path, hash, cancel) {
            Ok(found) => {
                let opened = if has_stream_of(source.kind, &found.fingerprint) {
                    platform.open_check(&path, source.kind)
                } else {
                    Ok(None)
                };
                match opened {
                    Ok(alpha_dropped) => {
                        entry.alpha = found.alpha && alpha_dropped.is_none();
                        entry.original = OriginalState::Online {
                            fingerprint: found.fingerprint,
                        };
                        entry.alpha_dropped = alpha_dropped;
                        entry.audio_streams = Some(found.audio_streams);
                        entry.cut_short = found.cut_short;
                    }
                    Err(reason) => entry.original = OriginalState::Unsupported { reason },
                }
            }
            Err(ProbeError::Missing) => {}
            Err(ProbeError::Cancelled) => return Err(Alpha2Error::Aborted),
            Err(error) => {
                entry.original = OriginalState::Unsupported {
                    reason: error.to_string(),
                };
            }
        }
        assets.push(entry);
    }
    Ok(AssetCatalog::new(assets))
}

fn has_stream_of(kind: MediaKind, fingerprint: &MediaFingerprint) -> bool {
    fingerprint.streams.as_ref().is_some_and(|streams| {
        if kind == MediaKind::Audio {
            streams.audio.is_some()
        } else {
            streams.video.is_some()
        }
    })
}

fn provider_original(
    provider: &ProviderSource,
    path: Option<&Path>,
    frames: Option<&Vec<String>>,
    hash: bool,
    cancel: &CancelToken,
) -> Result<Option<OriginalState>, Alpha2Error> {
    let registry = Registry::with_defaults();
    if !registry.supports(provider) {
        return Ok(Some(OriginalState::Unsupported {
            reason: "this build has no provider for the source's format".into(),
        }));
    }
    if let ProviderSource::ImageSequence {
        frames: locators,
        frame_rate,
        ..
    } = provider
    {
        return Ok(frames.and_then(|frames| {
            sequence_original(&registry, locators, *frame_rate, frames, cancel)
        }));
    }
    if !provider.reads_file() {
        return Ok(Some(
            match registry.open(provider, None, Arc::new(NoResources)) {
                Ok(source) => online(source.report().width, source.report().height),
                Err(error) => OriginalState::Unsupported {
                    reason: error.to_string(),
                },
            },
        ));
    }
    let Some(path) = path else {
        return Ok(None);
    };
    if !path.is_file() {
        return Ok(Some(offline(path)));
    }
    let bytes = match read_source(&SourceLocation::File(path.to_owned()), provider) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Ok(Some(OriginalState::Unsupported {
                reason: error.to_string(),
            }));
        }
    };
    let found = match provider {
        ProviderSource::Lottie { .. } | ProviderSource::Pdf { .. } => Some(
            registry
                .open(provider, Some(bytes.clone()), Arc::new(NoResources))
                .map(|source| source.report().clone()),
        ),
        _ => registry
            .probe(&bytes)
            .map(|found| found.map(|(_, report)| report)),
    };
    Ok(Some(match found {
        Some(Ok(report)) => {
            let content_sha256 = if hash {
                Some(sha256(path, cancel).map_err(|error| match error {
                    ProbeError::Cancelled => Alpha2Error::Aborted,
                    error => Alpha2Error::Unsupported {
                        reason: error.to_string(),
                    },
                })?)
            } else {
                None
            };
            OriginalState::Online {
                fingerprint: MediaFingerprint {
                    content_sha256,
                    byte_length: Some(bytes.len() as u64),
                    modified_ms: modified_ms(path),
                    streams: Some(StreamTopology {
                        video: Some(VideoStreamShape::new(report.width, report.height, None)),
                        audio: None,
                    }),
                    duration_ticks: report.timing.duration(),
                    ..MediaFingerprint::default()
                },
            }
        }
        Some(Err(error)) => OriginalState::Unsupported {
            reason: error.to_string(),
        },
        None => OriginalState::Unsupported {
            reason: "no provider reads the file".into(),
        },
    }))
}

fn sequence_original(
    registry: &Registry,
    locators: &[Option<String>],
    frame_rate: alpha2_time::FrameRate,
    frames: &[String],
    cancel: &CancelToken,
) -> Option<OriginalState> {
    let paths = frames
        .iter()
        .map(|path| (!path.is_empty()).then(|| PathBuf::from(path)))
        .collect::<Vec<_>>();
    if let Err(reason) = frame_files(locators, &paths) {
        return Some(OriginalState::Unsupported { reason });
    }
    if let Some(missing) = paths.iter().flatten().find(|path| !path.is_file()) {
        return Some(offline(missing));
    }
    let first = paths.iter().flatten().next()?;
    let timing = Timing::Rate {
        rate: frame_rate,
        frames: locators.len(),
    };
    let read = read_resource(&SourceLocation::File(first.clone()), MAX_RESOURCE_BYTES);
    let streams = match read {
        Ok(bytes) => match registry.probe(&bytes) {
            Some(Ok((_, report))) => Ok(Some(StreamTopology {
                video: Some(VideoStreamShape::new(report.width, report.height, None)),
                audio: None,
            })),
            Some(Err(error)) => Err(error.to_string()),
            None => probe_file(first, false, cancel)
                .map(|probe| probe.fingerprint.streams)
                .map_err(|error| error.to_string()),
        },
        Err(error) => Err(error.to_string()),
    };
    Some(match streams {
        Ok(streams) => OriginalState::Online {
            fingerprint: MediaFingerprint {
                streams,
                duration_ticks: timing.duration(),
                ..MediaFingerprint::default()
            },
        },
        Err(reason) => OriginalState::Unsupported { reason },
    })
}

fn online(width: u32, height: u32) -> OriginalState {
    OriginalState::Online {
        fingerprint: MediaFingerprint {
            streams: Some(StreamTopology {
                video: Some(VideoStreamShape::new(width, height, None)),
                audio: None,
            }),
            ..MediaFingerprint::default()
        },
    }
}

fn offline(path: &Path) -> OriginalState {
    OriginalState::Offline {
        path: Some(path.display().to_string()),
    }
}

fn modified_ms(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_millis()).ok())
}

#[cfg(test)]
#[path = "conform_tests.rs"]
mod tests;
