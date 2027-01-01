use std::collections::{BTreeMap, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use crate::assets::{ProxyRequest, ResolvedMedia, blocking_summary};
use crate::protocol::{HostError, RateRequest, Request};
use crate::request_inputs::RequestInputs;
use crate::request_project::RequestProject;
use alpha2_host_media::partial::{ClaimedNames, claimed_names};
use alpha2_host_media::remote::SourceLocation;
use alpha2_model::{MediaFingerprint, Project};
use alpha2_native::{ExistingOutput, NativeVideoCodec, OutputTarget};
use alpha2_render::{Renderer, builtin_catalog};
use serde_json::{Value, json};

use super::Host;
use super::conform::{SourceRead, conform_answer, media_selections, request_media};

pub(crate) struct ExportRequestFacts<'a> {
    project: &'a str,
    assets: &'a HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
    start_ticks: i64,
    end_ticks: i64,
    frame_rate: RateRequest,
    include_audio: bool,
    media: crate::protocol::ExportMedia,
    video_codec: NativeVideoCodec,
    video_encoder: Option<&'a str>,
    input_policy: crate::config::VideoInputPolicy,
}

/// Only the canvas size is parsed; the rest of the document is skipped.
#[derive(serde::Deserialize)]
struct ProjectCanvas {
    settings: CanvasSize,
}

#[derive(serde::Deserialize)]
struct CanvasSize {
    width: u64,
    height: u64,
}

pub(crate) struct PreparedRequest {
    pub(crate) resolved: ResolvedMedia,
    selections: serde_json::Map<String, Value>,
    released: u64,
    provider_files: alpha2_host_pipeline::providers::ProviderFiles,
}

pub(crate) const fn existing_output(overwrite: bool) -> ExistingOutput {
    if overwrite {
        ExistingOutput::Replace
    } else {
        ExistingOutput::Refuse
    }
}

pub(crate) fn written_path(path: &Path) -> String {
    let text = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
        .display()
        .to_string();
    if cfg!(windows) {
        if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{share}");
        }
        if let Some(local) = text.strip_prefix(r"\\?\") {
            return local.to_owned();
        }
    }
    text
}

impl Host {
    /// A panic while handling a request fails that request with `INTERNAL`; the unwind has dropped
    /// what it held (decoders, encoders, partial output). `serve` then retires the host
    /// ([`crate::failure::caught_panic_message`]).
    pub fn handle(
        &mut self,
        request: Request,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        let export = matches!(request, Request::Export(_) | Request::Still(_));
        let proxy = matches!(request, Request::Proxy(_));
        let result = match catch_unwind(AssertUnwindSafe(|| self.handle_request(request, progress)))
        {
            Ok(result) => result,
            Err(payload) => {
                let error = HostError::new(
                    "INTERNAL",
                    format!(
                        "the host panicked handling the request: {}",
                        crate::failure::caught_panic_message(&*payload)
                    ),
                );
                if proxy {
                    self.end_export();
                }
                if !export {
                    return Err(error);
                }
                let error = self.attach_failure(error, None);
                self.end_export();
                Err(error)
            }
        };
        if (export || proxy) && self.alone() {
            // Frame buffers help only within one request, so an idle host holds none.
            self.renderer.release_frame_buffers();
        }
        result
    }

    fn handle_request(
        &mut self,
        request: Request,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        match request {
            Request::Capabilities { .. } => {
                let mut result = self.response_metadata(0.0);
                result["status"] = json!("ready");
                result["capabilities"] = json!(self.capability_report());
                result["effectCatalog"] = builtin_catalog();
                Ok(result)
            }
            Request::Conform(request) => conform_answer(request, self.decode_policy),
            Request::Export(export) => self.handle_export(*export, progress),
            Request::Still(still) => self.handle_still(*still),
            Request::Compose(compose) => crate::compose_request::answer(&compose),
            Request::Edit(edit) => crate::compose_request::answer_edit(&edit),
            Request::Diagnose(diagnose) => crate::diagnose_request::answer(&diagnose),
            Request::Extract(_) | Request::ProcessPlugin(_) => Err(HostError::new(
                "INTERNAL",
                "a plugin request runs on its own worker",
            )),
            Request::Proxy(proxy) => self.handle_proxy(*proxy, progress),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn handle_export(
        &mut self,
        request: crate::protocol::ExportRequest,
        progress: &mut dyn FnMut(crate::protocol::Progress) -> Result<(), HostError>,
    ) -> Result<Value, HostError> {
        // Resolved again: the request was checked when it was parsed.
        let format = request.format()?;
        let crate::protocol::ExportRequest {
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            font_files,
            effects,
            start_ticks,
            end_ticks,
            frame_rate,
            include_audio,
            video_encoder,
            video_quality,
            audio_quality,
            loudness,
            render_cache,
            input_policy,
            strategy,
            memory,
            output,
            overwrite,
            remote_content_hash,
            stems,
            ..
        } = request;
        let output = OutputTarget {
            path: output,
            existing: existing_output(overwrite),
        };
        let stem_outputs = stems
            .iter()
            .map(|stem| stem.output.as_path())
            .collect::<Vec<_>>();
        let outputs = std::iter::once(output.path.as_path())
            .chain(stem_outputs)
            .map(claimed_names)
            .collect::<Vec<_>>();
        let text = project.text();
        self.begin_export(
            &ExportRequestFacts {
                project: text,
                assets: &assets,
                start_ticks,
                end_ticks,
                frame_rate,
                include_audio,
                media,
                video_codec: format.video,
                video_encoder: video_encoder.as_deref(),
                input_policy,
            },
            memory,
        )?;
        let project =
            RequestProject::read(text).map_err(|error| self.attach_failure(error.into(), None))?;
        let inputs = RequestInputs {
            assets: &assets,
            proxies: &proxies,
            frames: &frames,
            resources: &resources,
            effect_assets: &effect_assets,
            font_files: &font_files,
            remote_content_hash,
        };
        let render_cache = render_cache.map(|request| (request, inputs.stamped_files()));
        let PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        } = self.prepare_request(project.document(), &inputs, media, &outputs)?;
        self.input_policy = input_policy;
        self.strategy = strategy;
        let render_cache_unavailable = render_cache.and_then(|(request, files)| {
            self.open_render_cache(
                request,
                files,
                text,
                &resolved.paths,
                &provider_files,
                &effect_assets,
                &font_files,
                &effects,
            )
        });
        self.provider_files = provider_files;
        let stems_cancel = crate::termination::export_cancel();
        let exported = self
            .render_stems(
                &project,
                &resolved.paths,
                (start_ticks, end_ticks, frame_rate),
                stems,
                audio_quality,
                output.existing,
                &stems_cancel,
                progress,
            )
            .and_then(|stems| Ok((stems, self.set_fonts(&font_files)?)))
            .and_then(|(mut stems, fonts)| {
                // An SVG's text draws with these bytes, so no provider open reads a font file.
                self.provider_files.fonts = fonts;
                self.export(
                    project,
                    &resolved.paths,
                    &effect_assets,
                    effects,
                    start_ticks,
                    end_ticks,
                    frame_rate,
                    include_audio,
                    format,
                    video_encoder.as_deref(),
                    video_quality,
                    audio_quality,
                    loudness,
                    &output,
                    progress,
                )
                .and_then(|mut result| {
                    stems.publish(&stems_cancel, std::slice::from_ref(&output.path))?;
                    result["stems"] = stems.to_json();
                    Ok(result)
                })
            })
            .map(|mut result| {
                result["media"] = Value::Object(selections);
                result["memoryPolicy"] = self.memory.to_json();
                if let Some(remote) = &self.remote {
                    remote.add_performance(&mut result);
                }
                result["idleBytesReleasedAtStart"] = json!(released);
                let (diagnostics, omitted) = self.failure.provider_diagnostics();
                result["providerDiagnostics"] = diagnostics;
                result["providerDiagnosticsOmitted"] = json!(omitted);
                result["decodeDiagnostics"] = self.failure.decode_diagnostics();
                if let Some(reason) = &render_cache_unavailable {
                    result["renderCache"] = crate::render_cache::unavailable(reason);
                }
                result
            });
        self.end_export();
        exported.map_err(|error| {
            let position = error.phase();
            let error = crate::termination::cancelled_by_request_or_termination(error);
            let error = crate::remote_media::name_source(HostError::from(error), &assets);
            self.attach_failure(error, position)
        })
    }

    /// Setup shared by `export` and `still`: refuses an output that is an input, conforms the
    /// media, checks provider files, and releases what the renderer keeps only for reuse.
    pub(crate) fn prepare_request(
        &mut self,
        project: &Project,
        inputs: &RequestInputs<'_>,
        media: crate::protocol::ExportMedia,
        outputs: &[ClaimedNames],
    ) -> Result<PreparedRequest, HostError> {
        self.remote = crate::remote_media::RemoteInputs::for_request(
            inputs.assets,
            inputs.resources,
            self.memory.remote_cache_bytes(),
            inputs.remote_content_hash,
        )
        .map_err(|error| self.attach_failure(error, None))?;
        inputs
            .refuse_outputs(outputs, &[])
            .map_err(|error| self.attach_failure(error, None))?;
        let resolved =
            self.conform_export(project, inputs.assets, inputs.proxies, inputs.frames, media)?;
        crate::providers::check_resources(project, inputs.resources)
            .map_err(|error| self.attach_failure(HostError::from(error), None))?;
        let selections = media_selections(&resolved.report);
        // A resident host's last request must not crowd this one; a running one keeps its pools.
        let released = if self.alone() {
            self.renderer
                .release_idle_memory()
                .saturating_add(self.release_idle_decode_copies())
        } else {
            0
        };
        let provider_files = alpha2_host_pipeline::providers::ProviderFiles {
            originals: resolved.paths.clone(),
            frames: inputs.frames.clone(),
            fonts: Vec::new(),
            resources: self
                .resource_locations(inputs.resources)
                .map_err(|error| self.attach_failure(error, None))?,
        };
        self.conformed_video_frames = Some(resolved.video_frames.clone());
        self.opaque_sources = resolved
            .opaque_sources
            .iter()
            .filter(|(source, _)| {
                !resolved
                    .paths
                    .get(source.as_str())
                    .is_some_and(|file| self.refuted_covers.contains(file))
            })
            .map(|(source, shape)| (source.clone(), *shape))
            .collect();
        Ok(PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        })
    }

    fn handle_still(&mut self, request: crate::protocol::StillRequest) -> Result<Value, HostError> {
        let crate::protocol::StillRequest {
            project,
            assets,
            proxies,
            frames,
            resources,
            media,
            effect_assets,
            font_files,
            effects,
            size,
            stills,
            overwrite,
            alpha,
            remote_content_hash,
            ..
        } = request;
        self.begin_request(crate::memory::MemoryRequest::default(), None)?;
        let project =
            RequestProject::read_at(project.text(), size.map(|size| (size.width, size.height)))
                .map_err(|error| self.attach_failure(error.into(), None))?;
        let outputs = stills
            .iter()
            .filter_map(|still| still.output.as_deref().map(claimed_names))
            .collect::<Vec<_>>();
        let PreparedRequest {
            resolved,
            selections,
            released,
            provider_files,
        } = self.prepare_request(
            project.document(),
            &RequestInputs {
                assets: &assets,
                proxies: &proxies,
                frames: &frames,
                resources: &resources,
                effect_assets: &effect_assets,
                font_files: &font_files,
                remote_content_hash,
            },
            media,
            &outputs,
        )?;
        self.provider_files = provider_files;
        let mut written = Vec::new();
        let rendered = self
            .set_fonts(&font_files)
            .and_then(|fonts| {
                self.provider_files.fonts = fonts;
                self.render_stills(
                    crate::still_session::StillInputs {
                        project,
                        assets: &resolved.paths,
                        effect_assets: &effect_assets,
                        effects,
                        alpha,
                    },
                    &stills,
                    existing_output(overwrite),
                    &mut written,
                )
            })
            .map(|mut result| {
                result["media"] = Value::Object(selections);
                result["idleBytesReleasedAtStart"] = json!(released);
                let (diagnostics, omitted) = self.failure.provider_diagnostics();
                result["providerDiagnostics"] = diagnostics;
                result["providerDiagnosticsOmitted"] = json!(omitted);
                result["decodeDiagnostics"] = self.failure.decode_diagnostics();
                result
            });
        self.end_export();
        rendered.map_err(|error| {
            let error = crate::termination::cancelled_by_request_or_termination(error)
                .already_in_place(&written);
            crate::remote_media::name_source(HostError::from(error), &assets)
        })
    }

    /// Conforms an extract request's media and loads its fonts: the path each source reads, and
    /// the conformed original fingerprint of `source` for `made_from`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn extract_media(
        &mut self,
        project: &RequestProject,
        assets: &HashMap<String, alpha2_host_protocol::requests::MediaLocation>,
        proxies: &HashMap<String, Vec<ProxyRequest>>,
        frames: &HashMap<String, Vec<Option<PathBuf>>>,
        resources: &HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        media: crate::protocol::ExportMedia,
        source: Option<SourceRead<'_>>,
        remote_content_hash: alpha2_host_protocol::requests::RemoteContentHash,
    ) -> Result<
        (
            HashMap<String, alpha2_host_media::remote::SourceLocation>,
            Option<MediaFingerprint>,
        ),
        HostError,
    > {
        self.begin_request(crate::memory::MemoryRequest::default(), None)?;
        // A source extraction reads its one source, placed on the timeline or not.
        if let Some(source) = source {
            self.remote = crate::remote_media::RemoteInputs::for_request(
                assets,
                resources,
                self.memory.remote_cache_bytes(),
                remote_content_hash,
            )?;
            let resolved = request_media(
                project.document(),
                assets,
                proxies,
                frames,
                media.purpose(),
                &self.hardware_video_decode(),
                Some(source),
                self.remote.as_ref(),
            )?;
            if !resolved.report.ready {
                return Err(
                    HostError::new("CONFORM_FAILED", blocking_summary(&resolved.report))
                        .with_details(json!(resolved.report)),
                );
            }
            let original =
                crate::extract_request::original_fingerprint(&resolved.catalog, source.source);
            return Ok((resolved.paths, original));
        }
        let PreparedRequest {
            resolved,
            provider_files,
            ..
        } = self.prepare_request(
            project.document(),
            &RequestInputs {
                assets,
                proxies,
                frames,
                resources,
                effect_assets,
                font_files,
                remote_content_hash,
            },
            media,
            &[],
        )?;
        self.provider_files = provider_files;
        let fonts = self.set_fonts(font_files).map_err(HostError::from)?;
        self.provider_files.fonts = fonts;
        Ok((resolved.paths, None))
    }

    /// Ends what [`Self::extract_media`] began.
    pub(crate) fn end_extract(&mut self) {
        self.end_export();
    }

    /// Each resource's location: a file, or a remote object probed now.
    fn resource_locations(
        &self,
        resources: &HashMap<String, HashMap<String, alpha2_host_protocol::requests::MediaLocation>>,
    ) -> Result<HashMap<String, HashMap<String, SourceLocation>>, HostError> {
        let resources = resources
            .iter()
            .map(|(id, locators)| (id, locators.iter().collect::<BTreeMap<_, _>>()))
            .collect::<BTreeMap<_, _>>();
        if let Some(remote) = &self.remote {
            remote.open_all(
                resources
                    .values()
                    .flat_map(BTreeMap::values)
                    .filter_map(|location| location.url()),
            );
        }
        let mut located = HashMap::new();
        for (id, locators) in resources {
            let mut files = HashMap::new();
            for (locator, location) in locators {
                let source = match location {
                    alpha2_host_protocol::requests::MediaLocation::Path(path) => {
                        SourceLocation::File(path.clone())
                    }
                    alpha2_host_protocol::requests::MediaLocation::Url(url) => {
                        let remote = self.remote.as_ref().ok_or_else(|| {
                            HostError::new(
                                "INTERNAL",
                                "a remote resource was read without its request's session",
                            )
                        })?;
                        SourceLocation::Remote(remote.open(id, url)?)
                    }
                };
                files.insert(locator.clone(), source);
            }
            located.insert(id.clone(), files);
        }
        Ok(located)
    }

    pub(crate) fn end_export(&mut self) {
        self.release_result_cache();
        self.remote = None;
        self.conformed_video_frames = None;
        self.opaque_sources.clear();
        self.render_cache = None;
        self.input_policy = crate::config::VideoInputPolicy::Auto;
        self.strategy = crate::config::ExportStrategy::Render;
        self.paced = None;
        self.memory = crate::memory::MemoryPolicy::default();
    }

    /// Records identifiers and settings only, never media bytes or project contents. Device events
    /// before this export are forgotten, a loss excepted.
    fn begin_export(
        &mut self,
        facts: &ExportRequestFacts<'_>,
        memory: crate::memory::MemoryRequest,
    ) -> Result<(), HostError> {
        self.begin_request(memory, Some(facts))
    }

    /// Device events before it are forgotten, a loss excepted, unless another request runs on the
    /// device and they may be its.
    pub(crate) fn begin_request(
        &mut self,
        memory: crate::memory::MemoryRequest,
        facts: Option<&ExportRequestFacts<'_>>,
    ) -> Result<(), HostError> {
        self.cache_scope = crate::frames::next_cache_scope();
        self.failure.begin();
        if self.requests.load(std::sync::atomic::Ordering::Relaxed) <= 1 {
            self.gpu_log.clear();
        }
        if let Some(facts) = facts {
            self.note_request(facts);
        }
        let decoding = crate::recovery::ExportDecoding::from_env()
            .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.begin_decoding(decoding);
        let gpu_budget = self.renderer.gpu().and_then(Renderer::gpu_memory_budget);
        self.memory = crate::memory::MemoryPolicy::resolve_on(
            memory,
            &crate::memory::machine_capacity(),
            gpu_budget,
        )
        .map_err(|error| self.attach_failure(HostError::invalid_input(error), None))?;
        self.failure.note("memoryPolicy", self.memory.to_json());
        Ok(())
    }

    fn note_request(&self, facts: &ExportRequestFacts<'_>) {
        let mut asset_ids = facts.assets.keys().cloned().collect::<Vec<_>>();
        asset_ids.sort();
        self.failure.note(
            "request",
            json!({
                "startTicks": facts.start_ticks.to_string(),
                "endTicks": facts.end_ticks.to_string(),
                "frameRate": { "num": facts.frame_rate.num, "den": facts.frame_rate.den },
                "includeAudio": facts.include_audio,
                "media": match facts.media {
                    crate::protocol::ExportMedia::Original => "original",
                    crate::protocol::ExportMedia::Proxies => "proxies",
                },
                "videoCodec": facts.video_codec.as_str(),
                "videoEncoder": facts.video_encoder,
                "inputPolicy": facts.input_policy.as_str(),
                "assets": asset_ids,
            }),
        );
        if let Ok(ProjectCanvas {
            settings: CanvasSize { width, height },
        }) = serde_json::from_str(facts.project)
        {
            self.failure
                .note("output", json!({ "width": width, "height": height }));
        }
    }
}
