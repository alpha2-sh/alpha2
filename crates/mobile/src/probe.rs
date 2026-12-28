//! Media facts of files, read from their containers and parameter sets on a library thread.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

use alpha2_host_media::probe::{MediaProbe, ProbeError, probe_file};
use alpha2_media::CancelToken;
use serde_json::{Value, json};

use crate::error::Alpha2Error;
use crate::job::Job;
use crate::session::Alpha2;

/// What [`Alpha2::probe`] reads.
#[derive(Clone, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct ProbeRequest {
    /// The media files, inside the app's sandbox.
    pub paths: Vec<String>,
    /// Record each file's SHA-256, which reads every byte.
    pub hash: bool,
}

/// A running probe.
#[derive(uniffi::Object)]
pub struct ProbeHandle {
    job: Arc<Job<String>>,
}

#[uniffi::export]
impl ProbeHandle {
    /// Stops at the next file or block; [`Self::outcome`] then returns [`Alpha2Error::Aborted`].
    pub fn cancel(&self) {
        self.job.cancel_token().cancel();
    }

    /// Whether the probe has finished, succeeded or not.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.job.is_finished()
    }

    /// The probe result JSON once every file is read.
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
    /// Starts reading each file's container and parameter sets on a library thread, opening no
    /// decoder. The outcome is `{"files": [...]}` in the request's order: per file `path`,
    /// `fingerprint` (the evidence a project records), `kind` (`video`, `audio` or `image`),
    /// `hasAudio`, `tracks` and `audioStreams`, or `path` and `error` (`kind`: `missing`,
    /// `unreadable`, `unsupported`, or `internal` when reading the file panicked, and `reason`).
    ///
    /// # Errors
    /// [`Alpha2Error::InvalidInput`] for a request without paths. Later failures are
    /// what [`ProbeHandle::outcome`] returns.
    pub fn probe(&self, request: ProbeRequest) -> Result<Arc<ProbeHandle>, Alpha2Error> {
        if request.paths.is_empty() {
            return Err(Alpha2Error::invalid("probe names no file"));
        }
        let handle = Arc::new(ProbeHandle {
            job: Job::new("probe"),
        });
        let cancel = handle.job.cancel_token().clone();
        handle
            .job
            .spawn("alpha2-probe", move || probe_files(&request, &cancel))?;
        Ok(handle)
    }
}

pub(crate) fn probe_files(
    request: &ProbeRequest,
    cancel: &CancelToken,
) -> Result<String, Alpha2Error> {
    probe_each(&request.paths, cancel, |path| {
        probe_file(path, request.hash, cancel)
    })
}

fn probe_each(
    paths: &[String],
    cancel: &CancelToken,
    probe: impl Fn(&Path) -> Result<MediaProbe, ProbeError>,
) -> Result<String, Alpha2Error> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        if cancel.is_cancelled() {
            return Err(Alpha2Error::Aborted);
        }
        let probed = catch_unwind(AssertUnwindSafe(|| probe(Path::new(path))));
        let file = match probed {
            Ok(Ok(probe)) => {
                let mut file = serde_json::to_value(&probe).map_err(internal)?;
                if let Value::Object(fields) = &mut file {
                    fields.insert("path".into(), json!(path));
                }
                file
            }
            Ok(Err(ProbeError::Cancelled)) => return Err(Alpha2Error::Aborted),
            Ok(Err(error)) => json!({"path": path, "error": error_json(&error)}),
            Err(payload) => json!({"path": path, "error": {
                "kind": "internal",
                "reason": format!(
                    "reading the file panicked: {}",
                    alpha2_host_media::panic_text(&*payload)
                ),
            }}),
        };
        files.push(file);
    }
    Ok(json!({ "files": files }).to_string())
}

fn error_json(error: &ProbeError) -> Value {
    let kind = match error {
        ProbeError::Missing => "missing",
        ProbeError::Unreadable(_) => "unreadable",
        ProbeError::Unsupported(_) | ProbeError::Cancelled => "unsupported",
    };
    json!({"kind": kind, "reason": error.to_string()})
}

pub(crate) fn internal(error: serde_json::Error) -> Alpha2Error {
    Alpha2Error::Failed {
        details: None,
        code: "INTERNAL".into(),
        reason: error.to_string(),
    }
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
