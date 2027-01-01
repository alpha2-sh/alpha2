use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use crate::assets::{
    HardwareVideoDecode, ProxyRequest, RequestMedia, ResolvedMedia, blocking_summary,
};
use crate::config::VideoDecodePolicy;
use crate::protocol::HostError;
use alpha2_assets::MediaPurpose;
use alpha2_model::{MediaFingerprint, Project};
use serde_json::{Value, json};

use super::Host;

#[cfg(test)]
thread_local! {
    /// Makes the next conform on this thread panic, as a provider or demuxer defect does.
    pub static PANIC_IN_CONFORM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Host {
    pub(super) fn conform_export(
        &self,
        project: &Project,
        assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
        proxies: &HashMap<String, Vec<ProxyRequest>>,
        frames: &HashMap<String, Vec<Option<PathBuf>>>,
        media: crate::protocol::ExportMedia,
    ) -> Result<ResolvedMedia, HostError> {
        let resolved = request_media(
            project,
            assets,
            proxies,
            frames,
            media.purpose(),
            &self.hardware_video_decode(),
            None,
            self.remote.as_ref(),
        )
        .map_err(|error| self.attach_failure(error, None))?;
        if !resolved.report.ready {
            let error = HostError::new("CONFORM_FAILED", blocking_summary(&resolved.report))
                .with_details(json!(resolved.report));
            return Err(self.attach_failure(error, None));
        }
        Ok(resolved)
    }
}

/// Reads media alone, so `serve` answers it without a GPU host. No device is opened, so a mode
/// that may decode in hardware is assumed to reach every stream a session might
/// ([`conform_hardware`]); an export conforms again against its own device.
pub fn conform_media(
    request: crate::protocol::ConformRequest,
    policy: VideoDecodePolicy,
) -> Result<Value, HostError> {
    catch_unwind(AssertUnwindSafe(|| conform_answer(request, policy))).unwrap_or_else(|payload| {
        Err(HostError::new(
            "INTERNAL",
            format!(
                "the host panicked handling the request: {}",
                crate::failure::caught_panic_message(&*payload)
            ),
        ))
    })
}

pub(super) fn conform_answer(
    crate::protocol::ConformRequest {
        project,
        assets,
        proxies,
        frames,
        purpose,
        remote_content_hash,
        ..
    }: crate::protocol::ConformRequest,
    policy: VideoDecodePolicy,
) -> Result<Value, HostError> {
    let remote = crate::remote_media::RemoteInputs::for_request(
        &assets,
        &HashMap::new(),
        alpha2_host_media::remote::DEFAULT_CACHE_BYTES,
        remote_content_hash,
    )?;
    let resolved = request_media(
        crate::request_project::RequestProject::read(project.text())?.document(),
        &assets,
        &proxies,
        &frames,
        purpose,
        &conform_hardware(policy),
        None,
        remote.as_ref(),
    )?;
    Ok(json!({
        "catalog": resolved.catalog,
        "report": resolved.report,
    }))
}

pub fn conform_hardware(policy: VideoDecodePolicy) -> HardwareVideoDecode {
    if cfg!(feature = "hwdecode") && policy.allows_hardware() {
        HardwareVideoDecode::PerStream
    } else {
        HardwareVideoDecode::None
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SourceRead<'a> {
    pub source: &'a alpha2_media::SourceId,
    pub stream: Option<u32>,
}

/// # Errors
/// A proxy whose `madeFrom` is malformed, or a remote source that
/// fails the request.
#[expect(
    clippy::too_many_arguments,
    reason = "a request's media inputs, one by one"
)]
pub(crate) fn request_media(
    project: &Project,
    assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    proxies: &HashMap<String, Vec<ProxyRequest>>,
    frames: &HashMap<String, Vec<Option<PathBuf>>>,
    purpose: MediaPurpose,
    hardware: &HardwareVideoDecode,
    reads: Option<SourceRead<'_>>,
    remote: Option<&crate::remote_media::RemoteInputs>,
) -> Result<ResolvedMedia, HostError> {
    #[cfg(test)]
    assert!(
        !PANIC_IN_CONFORM.with(std::cell::Cell::take),
        "injected conform panic"
    );
    // Malformed caller evidence is an input error, never other media. Sources are sorted so the
    // error is the same each time.
    let mut by_source = proxies.iter().collect::<Vec<_>>();
    by_source.sort_by(|a, b| a.0.cmp(b.0));
    for (source, requests) in by_source {
        for (index, request) in requests.iter().enumerate() {
            if let Some(part) = request
                .made_from
                .as_ref()
                .and_then(MediaFingerprint::malformed_part)
            {
                return Err(HostError::invalid_input(format!(
                    "proxy {index} of source {source}: madeFrom has a malformed {part}"
                )));
            }
        }
    }
    let links = RequestMedia {
        originals: assets,
        proxies,
        frames,
        remote,
    };
    let (sources, stream) = match reads {
        Some(read) => (
            project
                .sources
                .iter()
                .filter(|source| &source.id == read.source)
                .collect(),
            read.stream,
        ),
        None => (project.used_sources(), None),
    };
    crate::assets::resolve_sources(
        project,
        sources,
        stream.as_slice(),
        &links,
        &links,
        purpose,
        hardware,
    )
}

pub(crate) fn media_selections(
    report: &alpha2_assets::ConformReport,
) -> serde_json::Map<String, Value> {
    report
        .sources
        .iter()
        .map(|source| {
            (
                source.source_id.as_str().to_owned(),
                json!(source.selection),
            )
        })
        .collect()
}
