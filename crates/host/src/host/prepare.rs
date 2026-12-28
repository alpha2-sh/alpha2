use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use crate::error::HostPipelineError;
use crate::metrics::ExportMetrics;
use crate::protocol::EffectRequest;
use crate::renderer_backend::RendererBackend;
use alpha2_engine::{EngineProject, TextTextures};
use alpha2_model::Project;
use alpha2_render::{EffectId, Lut3dData};

use super::Host;
use crate::fonts::FontError;

/// Why registering a runtime effect the request defined failed, when it did.
pub struct RuntimeEffect {
    rejected: Option<String>,
}

pub(super) const CPU_RUNTIME_EFFECT: &str = "the CPU renderer runs no runtime WGSL effects";

fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    use std::fmt::Write as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

impl Host {
    /// In fallback order, read once. Each request names its own; none is kept from another.
    ///
    /// # Errors
    /// Returns a message naming a font file that cannot be read or parsed.
    pub fn set_fonts(
        &mut self,
        paths: &[PathBuf],
    ) -> Result<Vec<std::sync::Arc<[u8]>>, HostPipelineError> {
        let alpha2_layout::FontFiles {
            faces,
            bytes: fonts,
        } = crate::fonts::admitted_fonts(paths).map_err(|error| match error {
            FontError::Reader(error) => error,
            FontError::File(alpha2_layout::FontFileError::Read { path, error }) => {
                HostPipelineError::missing_input(format!("font {}: {error}", path.display()))
            }
            FontError::File(alpha2_layout::FontFileError::Invalid { path, error, .. }) => {
                HostPipelineError::coded(
                    "INVALID_INPUT",
                    format!(
                        "font {}: {}",
                        path.display(),
                        alpha2_engine::TextError::Raster(error)
                    ),
                )
            }
            FontError::File(error) => HostPipelineError::coded("INVALID_INPUT", error.to_string()),
        })?;
        let mut texts = TextTextures::new();
        for face in faces {
            crate::heartbeat::request_step(crate::heartbeat::RequestSide::Compute, "fonts");
            texts
                .add_checked_font(face)
                .map_err(|error| HostPipelineError::coded("INVALID_INPUT", error.to_string()))?;
        }
        *self
            .texts
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = texts;
        Ok(fonts)
    }

    /// # Errors
    /// An unreadable project, a missing or malformed effect resource, or an effect the project
    /// draws that is not registered.
    pub fn prepare(
        &mut self,
        project: &str,
        effect_assets: &HashMap<String, PathBuf>,
        effects: Vec<EffectRequest>,
    ) -> Result<(Project, EngineProject), HostPipelineError> {
        self.register_request_effects(effects)?;
        let project = Project::from_json(project).map_err(HostPipelineError::from_error)?;
        let mut luts = HashMap::new();
        for resource in &project.effect_resources {
            let path = effect_assets.get(resource.id.as_str()).ok_or_else(|| {
                HostPipelineError::missing_input(format!(
                    "effect resource {} has no supplied asset path",
                    resource.id
                ))
            })?;
            crate::heartbeat::request_step(
                crate::heartbeat::RequestSide::Input,
                "effect resources",
            );
            match resource.kind {
                alpha2_model::EffectResourceKind::Lut3d => {
                    let bytes = fs::read(path).map_err(|error| {
                        HostPipelineError::missing_input(format!(
                            "failed to read effect resource {} ({}): {error}",
                            resource.id,
                            path.display()
                        ))
                    })?;
                    let cube = crate::text_file::decode_user_text(&bytes).map_err(|offset| {
                        HostPipelineError::coded(
                            "INVALID_INPUT",
                            crate::text_file::not_text(
                                &format!("effect resource {}", resource.id),
                                path,
                                offset,
                            ),
                        )
                    })?;
                    let data = Lut3dData::from_cube(&cube).map_err(|error| {
                        HostPipelineError::coded(
                            "INVALID_INPUT",
                            format!("effect resource {}: {error}", resource.id),
                        )
                    })?;
                    luts.insert(resource.id.to_string(), (hex_digest(&bytes), data));
                }
            }
        }
        self.register_request_resources(luts)?;
        let mut snapshot =
            EngineProject::new(project.clone()).map_err(HostPipelineError::from_error)?;
        snapshot.set_opaque_sources(self.opaque_sources.clone());
        self.validate_project_effects(&snapshot)?;
        Ok((project, snapshot))
    }

    /// Registers only the runtime effects this request defines.
    ///
    /// A definition an earlier request registered and this one does not repeat exactly is
    /// unregistered first, so an edited body renders as edited and an effect only an earlier
    /// request defined is gone. One repeated unchanged keeps its compiled pipelines. A failed
    /// registration is reported when the project draws it ([`Self::require_effect`]).
    ///
    /// # Errors
    /// `INVALID_INPUT` when the request defines one id@version twice, differently.
    pub fn register_request_effects(
        &mut self,
        effects: Vec<EffectRequest>,
    ) -> Result<(), HostPipelineError> {
        let mut requested = HashMap::<(String, u32), (String, EffectRequest)>::new();
        for effect in effects {
            let key = (effect.id.clone(), effect.version);
            let definition = format!("{effect:?}");
            match requested.get(&key) {
                Some((first, _)) if *first == definition => {}
                Some(_) => {
                    return Err(HostPipelineError::coded(
                        "INVALID_INPUT",
                        format!("effects defines {}@{} twice, differently", key.0, key.1),
                    ));
                }
                None => {
                    requested.insert(key, (definition, effect));
                }
            }
        }
        self.release_held(crate::registrations::Kind::Effect);
        self.runtime_effects.clear();
        let mut definitions = HashMap::new();
        let wanted = requested
            .into_iter()
            .map(|((id, version), (definition, effect))| {
                let key = crate::registrations::Key::Effect(id, version);
                definitions.insert(key.clone(), effect);
                (key, definition)
            })
            .collect::<Vec<_>>();
        let device = std::sync::Arc::clone(&self.device);
        let refusals = device.registrations.hold(
            crate::registrations::Kind::Effect,
            &wanted,
            &mut self.held,
            &mut |key| {
                let crate::registrations::Key::Effect(id, version) = key else {
                    return None;
                };
                let effect = definitions.remove(key)?;
                crate::heartbeat::request_step(
                    crate::heartbeat::RequestSide::Gpu,
                    "effect registration",
                );
                let refused = match (effect.into_definition(), device.renderer.gpu()) {
                    (Ok(effect), Some(renderer)) => {
                        pollster::block_on(renderer.register_effect(effect))
                            .err()
                            .map(|diagnostics| HostPipelineError::new(diagnostics.to_string()))
                    }
                    (Ok(_), None) => Some(HostPipelineError::new(CPU_RUNTIME_EFFECT)),
                    (Err(error), _) => Some(HostPipelineError::new(error)),
                };
                if let Some(reason) = &refused {
                    alpha2_os::diagnostic!(
                        "alpha2 native web host skipped runtime effect {}@{version}: {}",
                        alpha2_os::one_line(id),
                        alpha2_os::one_line(&reason.to_string())
                    );
                }
                refused
            },
            &mut |key| {
                if let (crate::registrations::Key::Effect(id, version), Some(renderer)) =
                    (key, device.renderer.gpu())
                {
                    renderer.unregister_effect(&EffectId::new(id.clone(), *version));
                }
            },
        )?;
        for ((key, _), rejected) in wanted.into_iter().zip(refusals) {
            if let crate::registrations::Key::Effect(id, version) = key {
                self.runtime_effects.insert(
                    (id, version),
                    RuntimeEffect {
                        rejected: rejected.map(|error| error.message),
                    },
                );
            }
        }
        Ok(())
    }

    /// Registers the request's effect resources by id, each identified by its file's digest.
    ///
    /// # Errors
    /// A resource the renderer refuses.
    fn register_request_resources(
        &mut self,
        luts: HashMap<String, (String, Lut3dData)>,
    ) -> Result<(), HostPipelineError> {
        self.release_held(crate::registrations::Kind::Resource);
        let mut data = HashMap::new();
        let wanted = luts
            .into_iter()
            .map(|(id, (digest, lut))| {
                let key = crate::registrations::Key::Resource(id);
                data.insert(key.clone(), lut);
                (key, digest)
            })
            .collect::<Vec<_>>();
        let device = std::sync::Arc::clone(&self.device);
        let refusals = device.registrations.hold(
            crate::registrations::Kind::Resource,
            &wanted,
            &mut self.held,
            &mut |key| {
                let crate::registrations::Key::Resource(id) = key else {
                    return None;
                };
                let lut = data.remove(key)?;
                device
                    .renderer
                    .register_lut3d(id, &lut)
                    .err()
                    .map(HostPipelineError::from_error)
            },
            &mut |key| {
                if let crate::registrations::Key::Resource(id) = key {
                    device.renderer.unregister_effect_resource(id);
                }
            },
        )?;
        refusals.into_iter().flatten().next().map_or(Ok(()), Err)
    }

    fn release_held(&mut self, kind: crate::registrations::Kind) {
        let (released, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
            .into_iter()
            .partition(|key| key.kind() == kind);
        self.device.registrations.release(&released);
        self.held = kept;
    }

    /// Created at first draw they would stall the export there, up to a second on DX12 (film burn
    /// at 4K). Their time is `pipelineCompileMs`, traced against frame 0.
    pub(crate) fn prepare_project_pipelines(
        &self,
        snapshot: &EngineProject,
        metrics: &mut ExportMetrics,
    ) {
        let RendererBackend::Gpu(renderer) = &self.renderer else {
            return;
        };
        // What an earlier request created is not this export's.
        renderer.take_pipeline_creations();
        let builtins = snapshot
            .effects()
            .into_iter()
            .filter(|(id, version)| self.builtin_effects.contains(&((*id).to_owned(), *version)))
            .map(|(id, version)| alpha2_render::EffectId::new(id.to_owned(), version))
            .collect::<Vec<_>>();
        // The project was validated, so each is registered; a refusal would only defer its
        // pipeline to first draw.
        let _ = renderer.warmup(&builtins);
        metrics.record_pipelines(0, &renderer.take_pipeline_creations());
    }

    /// Covers each composition a clip shows or draws as its source, and each transition, as
    /// [`EngineProject::effects`] does.
    pub fn validate_project_effects(
        &self,
        snapshot: &EngineProject,
    ) -> Result<(), HostPipelineError> {
        for (id, version) in snapshot.effects() {
            self.require_effect(id, version)?;
        }
        Ok(())
    }

    pub fn require_effect(&self, id: &str, version: u32) -> Result<(), HostPipelineError> {
        let key = (id.to_owned(), version);
        if self.builtin_effects.contains(&key) {
            return Ok(());
        }
        if let Some(registered) = self.runtime_effects.get(&key) {
            return match &registered.rejected {
                None => Ok(()),
                Some(reason) if reason == CPU_RUNTIME_EFFECT => Err(HostPipelineError::coded(
                    "EFFECT_ERROR",
                    format!(
                        "effect {id}@{version} is a runtime WGSL effect, which has no CPU \
                         implementation, and this host renders on the CPU (no hardware GPU, or \
                         --renderer cpu); remove the effect, or render on a GPU adapter with \
                         --renderer gpu (a software adapter such as lavapipe works, much slower, \
                         once ALPHA2_GPU_ADAPTER pins it)"
                    ),
                )),
                Some(reason) => Err(HostPipelineError::coded(
                    "EFFECT_ERROR",
                    format!(
                        "project requires effect {id}@{version}, but its shader registration \
                         failed: {reason}"
                    ),
                )),
            };
        }
        Err(HostPipelineError::coded(
            "EFFECT_ERROR",
            format!("project requires unregistered effect {id}@{version}"),
        ))
    }
}
