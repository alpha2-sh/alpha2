use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::sync::{Arc, PoisonError, RwLockReadGuard, RwLockWriteGuard};

use alpha2_gpu::CapabilityTier;

use crate::effect::EffectKey;
use crate::gpu_errors::{
    Answer, CreationErrorScopes, CreationFailure, PipelineSlot, ScopeErrors, create_checked,
};
use crate::loop_bound::{BUDGET, MAX_LOOP_ITERATIONS, blank_comments, bound_for_loops};
use crate::uniform::{PARAM_SLOT_BYTES, RUNTIME_UNIFORM_WORDS, param_uniform_bytes};

use crate::{
    DiagnosticSeverity, EffectDef, EffectId, EffectKind, EffectResourceKind, InputSpec, ParamSpec,
    ParamType, ParamUnit, ParamValue, Renderer, ResourceSpec, ShaderDiagnostic, ShaderDiagnostics,
    UniformField, UniformLayout,
};

/// Effects a host may register; built-ins do not count.
const MAX_REGISTERED_EFFECTS: usize = 256;
const MAX_WGSL_BODY_BYTES: usize = 32 * 1024;
const MAX_WGSL_NESTING: usize = 64;
/// Most `vec4f`-sized elements one array may hold, counts multiplied through nested arrays.
/// Software adapters compile a dynamically indexed array in time that grows faster than its size,
/// and this one compiles and draws in under a second there.
const MAX_ARRAY_SLOTS: u64 = 128;
/// Most array types a body may write.
const MAX_ARRAY_TYPES: usize = 32;
/// Operator characters one statement may hold.
///
/// naga recurses once per operand of a flat chain like `x+x+...+x`; about 2,500 operands
/// overflow a 1 MiB stack (Windows main thread, wasm32) and abort the process. Engine bodies
/// stay under 32. DXC needs more at this limit, hence `COMPILE_STACK`.
const MAX_WGSL_STATEMENT_OPERATORS: usize = 256;
/// Identifier prefix of everything the generated wrapper declares.
const RESERVED_PREFIX: &str = "alpha2_";
const MAX_EFFECT_RESOURCES: usize = 8;
/// Most named inputs an effect declares. Source pair, resources and inputs must also fit the
/// device's sampled textures per stage (16 on WebGL2-class limits), checked at registration.
pub const MAX_EFFECT_INPUTS: usize = 8;
/// First named input's binding, after every possible resource slot so inputs never shift other
/// bindings.
#[allow(clippy::cast_possible_truncation)]
const INPUT_BINDING_BASE: u32 = FIRST_RESOURCE_BINDING + 2 * MAX_EFFECT_RESOURCES as u32;
const FIRST_RESOURCE_BINDING: u32 = 4;
#[allow(clippy::cast_possible_truncation)]
pub(crate) const MAX_EFFECT_BINDINGS: usize = INPUT_BINDING_BASE as usize + MAX_EFFECT_INPUTS;
/// `ResourceMetadata_<name>`: `domain_min` and `domain_max`, two `vec4f`.
const RESOURCE_METADATA_BYTES: usize = 32;

/// Mirrors `cpu::half::store_nearest`; some devices' own half conversion truncates.
const STORED_RESULT: &str = "override alpha2_stored_half: bool = true;
fn alpha2_stored(value: vec4f) -> vec4f {
    if !alpha2_stored_half { return value; }
    let bits = bitcast<vec4u>(value);
    let rounded = (bits + 0x0fffu + ((bits >> vec4u(13u)) & vec4u(1u))) & vec4u(0xffffe000u);
    let subnormal = round(value * 16777216.0) * (1.0 / 16777216.0);
    return select(subnormal, bitcast<vec4f>(rounded), abs(value) >= vec4f(1.0 / 16384.0));
}";

/// Stack size for effect shader and pipeline compiles. naga recurses per nested statement and
/// DXC per operand, which needs about 1.5 MiB at [`MAX_WGSL_STATEMENT_OPERATORS`]; a caller's
/// thread may have 1 MiB or less.
#[cfg(not(target_arch = "wasm32"))]
const COMPILE_STACK: usize = 8 << 20;

/// Runs `make` on a thread of [`COMPILE_STACK`] bytes. Error scopes are per thread, so `make`
/// pushes and pops its own.
#[cfg(not(target_arch = "wasm32"))]
fn on_compile_stack<T: Send>(make: impl FnOnce() -> T + Send) -> std::io::Result<T> {
    std::thread::scope(|scope| {
        let compile = std::thread::Builder::new()
            .name("alpha2 shader compile".to_owned())
            .stack_size(COMPILE_STACK)
            .spawn_scoped(scope, make)?;
        Ok(compile
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

#[cfg(target_arch = "wasm32")]
#[expect(
    clippy::unnecessary_wraps,
    reason = "matches native thread-spawn Result signature"
)]
fn on_compile_stack<T>(make: impl FnOnce() -> T) -> std::io::Result<T> {
    Ok(make())
}

/// A runtime effect created on the device, awaiting the device's verdict.
///
/// Made by [`Renderer::compile_effect`], awaited with [`PendingEffect::compiled`], added by
/// [`Renderer::register_compiled`]. It borrows nothing from the renderer, so the renderer stays
/// usable while a browser's shader compiler answers.
pub struct PendingEffect {
    compiled: CompiledEffect,
    compilation: Answer<wgpu::CompilationInfo>,
    body_lines: usize,
    shader_errors: ScopeErrors,
    pipeline_errors: ScopeErrors,
}

impl std::fmt::Debug for PendingEffect {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PendingEffect")
            .field("id", &self.compiled.id)
            .finish_non_exhaustive()
    }
}

impl PendingEffect {
    /// Waits for the device's verdict on the shader and pipeline.
    ///
    /// # Errors
    /// The shader's diagnostics if it failed, else the pipeline creation errors.
    pub async fn compiled(self) -> Result<CompiledEffect, ShaderDiagnostics> {
        let mut diagnostics = compilation_diagnostics(self.compilation.await, self.body_lines);
        let shader_errors = self.shader_errors.await;
        if !diagnostics.has_error() {
            diagnostics
                .messages
                .extend(shader_errors.into_iter().map(|error| ShaderDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    message: error.to_string(),
                    line: None,
                    column: None,
                }));
        }
        // A pipeline from a failed shader fails too; report the shader's diagnostics.
        if diagnostics.has_error() {
            return Err(diagnostics);
        }
        let errors = self.pipeline_errors.await;
        if !errors.is_empty() {
            return Err(ShaderDiagnostics {
                messages: errors
                    .into_iter()
                    .map(|error| ShaderDiagnostic {
                        severity: DiagnosticSeverity::Error,
                        message: error.to_string(),
                        line: None,
                        column: None,
                    })
                    .collect(),
            });
        }
        Ok(self.compiled)
    }
}

/// A compiled runtime effect, ready for [`Renderer::register_compiled`] on the same renderer.
pub struct CompiledEffect {
    device: wgpu::Device,
    id: EffectId,
    effect: RegisteredEffect,
}

impl std::fmt::Debug for CompiledEffect {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompiledEffect")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl CompiledEffect {
    /// The identity the effect registers under.
    #[must_use]
    pub const fn id(&self) -> &EffectId {
        &self.id
    }
}

/// The pipelines of a built-in effect, created and awaiting the device's verdict.
///
/// Made by [`Renderer::prepare_effect`]. It borrows nothing from the renderer, which may draw or be
/// dropped meanwhile.
pub struct PendingPipelines(Vec<(crate::Shared<RegisteredEffect>, EffectPipeline, ScopeErrors)>);

impl std::fmt::Debug for PendingPipelines {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("PendingPipelines")
            .field(&self.0.len())
            .finish()
    }
}

impl PendingPipelines {
    /// Waits for the device's verdict and keeps what it accepted for the draws to come. A draw
    /// creates what it refused again, and reports the error.
    pub async fn settled(self) {
        for (effect, pipeline, errors) in self.0 {
            if errors.await.is_empty() {
                effect.pipeline.keep(pipeline);
            }
        }
    }
}

/// Entries are shared so a frame keeps drawing with an effect another thread unregisters.
#[derive(Debug, Default)]
pub(crate) struct EffectRegistry {
    entries: HashMap<EffectId, crate::Shared<RegisteredEffect>>,
    builtins: HashSet<EffectId>,
    internal: HashSet<EffectId>,
}

impl EffectRegistry {
    /// Refuses `id` when already registered or the host's share is full. Built-ins do not count.
    fn check_room(&self, id: &EffectId) -> Result<(), ShaderDiagnostics> {
        if self.entries.contains_key(id) {
            return Err(ShaderDiagnostics::error(format!(
                "effect {} version {} is already registered",
                id.as_str(),
                id.version()
            )));
        }
        if self.entries.len() - self.builtins.len() >= MAX_REGISTERED_EFFECTS {
            return Err(ShaderDiagnostics::error(format!(
                "effect registry is full (maximum {MAX_REGISTERED_EFFECTS})"
            )));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct RegisteredEffect {
    pub(crate) definition: Arc<EffectDef>,
    pub(crate) uniform_layout: UniformLayout,
    reads_time: bool,
    /// Worst-case per-pixel cost of one invocation.
    pub(crate) cost: crate::effect_cost::EffectCost,
    pub(crate) pass_id: u64,
    /// Created at registration for host effects, and on first draw or warmup for built-ins.
    pipeline: PipelineSlot<EffectPipeline>,
}

#[derive(Debug)]
pub(crate) struct EffectPipeline {
    _shader: wgpu::ShaderModule,
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::RenderPipeline,
}

impl Renderer {
    /// Validates, compiles and registers a runtime effect: [`Self::compile_effect`],
    /// [`PendingEffect::compiled`], then [`Self::register_compiled`].
    ///
    /// Holds the renderer until the device answers; a host that needs the renderer meanwhile calls
    /// the three steps itself.
    ///
    /// # Errors
    /// Returns schema or WGSL diagnostics without mutating the registry.
    pub async fn register_effect(
        &self,
        definition: EffectDef,
    ) -> Result<EffectId, ShaderDiagnostics> {
        let compiled = self.compile_effect(definition)?.compiled().await?;
        self.register_compiled(compiled)
    }

    /// Validates a runtime effect and creates its shader module and pipeline without waiting for
    /// the verdict.
    ///
    /// All error scopes open and close within this call, so overlapping registrations never share
    /// one.
    ///
    /// # Errors
    /// Schema diagnostics, a duplicate id or a full registry, without touching the device.
    pub fn compile_effect(
        &self,
        definition: EffectDef,
    ) -> Result<PendingEffect, ShaderDiagnostics> {
        let id = self.check_registration(&definition)?;
        let device = self.gpu.device();
        let format = self.intermediate_format();
        let body_lines = definition.wgsl_body.split('\n').count();
        let (compilation, shader_errors, pipeline, pipeline_errors) = on_compile_stack(|| {
            let shader_scope = CreationErrorScopes::push(device);
            let shader = effect_shader(device, &definition);
            let compilation: Answer<wgpu::CompilationInfo> =
                Box::pin(shader.get_compilation_info());
            let shader_errors = shader_scope.pop();
            let pipeline_scope = CreationErrorScopes::push(device);
            let pipeline = effect_pipeline(
                device,
                &definition,
                shader,
                format,
                &self.linear_sampler.layout,
            );
            (compilation, shader_errors, pipeline, pipeline_scope.pop())
        })
        .map_err(|error| {
            ShaderDiagnostics::error(format!("failed to spawn shader compile thread: {error}"))
        })?;
        Ok(PendingEffect {
            compiled: CompiledEffect {
                device: device.clone(),
                id,
                effect: RegisteredEffect {
                    pipeline: PipelineSlot::from(pipeline),
                    ..registered_effect(definition)
                },
            },
            compilation,
            body_lines,
            shader_errors,
            pipeline_errors,
        })
    }

    /// Validates and registers a built-in without touching the device; its pipeline is made on
    /// first draw or [`Self::warmup`]. Compiling every built-in up front costs seconds on a
    /// software adapter.
    ///
    /// # Errors
    /// Schema diagnostics, a duplicate id or a full registry.
    pub(crate) fn register_lazily(
        &self,
        definition: EffectDef,
    ) -> Result<EffectId, ShaderDiagnostics> {
        let id = self.check_registration(&definition)?;
        let mut effects = self.effects_mut();
        effects.check_room(&id)?;
        effects.entries.insert(
            id.clone(),
            crate::Shared::new(registered_effect(definition)),
        );
        Ok(id)
    }

    /// The registry, read; registration and removal take it briefly to write.
    pub(crate) fn effects(&self) -> RwLockReadGuard<'_, EffectRegistry> {
        self.effects.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn effects_mut(&self) -> RwLockWriteGuard<'_, EffectRegistry> {
        self.effects.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pre-device registration checks; returns the identity to register under.
    fn check_registration(&self, definition: &EffectDef) -> Result<EffectId, ShaderDiagnostics> {
        validate_definition(definition)?;
        self.validate_parameter_uniform(definition)?;
        self.validate_texture_bindings(definition)?;
        if definition.tier_min == CapabilityTier::TierA
            && self.gpu.capabilities().tier == CapabilityTier::TierB
        {
            return Err(ShaderDiagnostics::error(
                "effect requires capability tier A on a tier B adapter",
            ));
        }
        let id = EffectId::new(definition.id.clone(), definition.version);
        self.effects().check_room(&id)?;
        Ok(id)
    }

    pub(crate) fn effect_pipeline<'a>(
        &self,
        effect: &'a RegisteredEffect,
    ) -> Result<&'a EffectPipeline, crate::RenderError> {
        if let Some(pipeline) = effect.pipeline.get() {
            return Ok(pipeline);
        }
        let EffectDef { id, version, .. } = &*effect.definition;
        let create = || {
            let device = self.gpu.device();
            let format = self.intermediate_format();
            // Scopes are per thread, so the compile thread pushes its own.
            on_compile_stack(|| {
                let shader = create_checked(device, || self.lazy_effect_shader(effect))?;
                create_checked(device, || {
                    effect_pipeline(
                        device,
                        &effect.definition,
                        shader,
                        format,
                        &self.linear_sampler.layout,
                    )
                })
            })
            .map_err(|error| CreationFailure {
                kind: alpha2_gpu::GpuErrorKind::Internal,
                message: error.to_string().into(),
            })?
        };
        effect
            .pipeline
            .get_or_create(&format!("effect {id} version {version}"), || {
                crate::diagnostics::timed_pipeline_creation(
                    &self.diagnostics,
                    || id.clone(),
                    create,
                )
            })
    }

    fn lazy_effect_shader(&self, effect: &RegisteredEffect) -> wgpu::ShaderModule {
        let device = self.gpu.device();
        #[cfg(test)]
        if self
            .fail_next_pipeline
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            // A module without the entry points the pipeline names.
            return device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("alpha2 test module without entry points"),
                source: wgpu::ShaderSource::Wgsl("fn unused() {}".into()),
            });
        }
        effect_shader(device, &effect.definition)
    }

    /// Adds an effect this renderer compiled.
    ///
    /// # Errors
    /// Refuses an effect from another device, one registered meanwhile, or a full registry.
    pub fn register_compiled(
        &self,
        compiled: CompiledEffect,
    ) -> Result<EffectId, ShaderDiagnostics> {
        if compiled.device != *self.gpu.device() {
            return Err(ShaderDiagnostics::error(format!(
                "effect {} version {} was compiled on another GPU device",
                compiled.id.as_str(),
                compiled.id.version()
            )));
        }
        let mut effects = self.effects_mut();
        effects.check_room(&compiled.id)?;
        effects
            .entries
            .insert(compiled.id.clone(), crate::Shared::new(compiled.effect));
        Ok(compiled.id)
    }

    /// Refuses parameter uniforms some alpha2 runtime cannot bind.
    ///
    /// Each parameter is one 16-byte slot. The cap is the WebGL2 limit every alpha2 device
    /// requests, so an effect that registers anywhere registers everywhere. Past it the pipeline
    /// still compiles but every frame's bind group fails.
    fn validate_parameter_uniform(&self, definition: &EffectDef) -> Result<(), ShaderDiagnostics> {
        let limit = self
            .limits
            .max_uniform_buffer_binding_size
            .min(wgpu::Limits::downlevel_webgl2_defaults().max_uniform_buffer_binding_size);
        let bytes = u64::try_from(param_uniform_bytes(definition.params.len())).unwrap_or(u64::MAX);
        if bytes > limit {
            let most = limit / u64::try_from(PARAM_SLOT_BYTES).unwrap_or(u64::MAX);
            return Err(ShaderDiagnostics::error(format!(
                "effect declares {} parameters, a {bytes}-byte uniform past the {limit}-byte \
                 limit every alpha2 runtime binds (at most {most} parameters)",
                definition.params.len()
            )));
        }
        Ok(())
    }

    /// Refuses definitions needing more sampled textures per stage than the WebGL2 limit (16) every
    /// alpha2 device requests: source pair, each resource and each named input take one.
    fn validate_texture_bindings(&self, definition: &EffectDef) -> Result<(), ShaderDiagnostics> {
        let textures = 2 + definition.resources.len() + definition.inputs.len();
        let limit =
            usize::try_from(self.limits.max_sampled_textures_per_shader_stage.min(
                wgpu::Limits::downlevel_webgl2_defaults().max_sampled_textures_per_shader_stage,
            ))
            .unwrap_or(usize::MAX);
        if textures > limit {
            return Err(ShaderDiagnostics::error(format!(
                "effect samples {textures} textures (its source pair, {} resources, and {} \
                 named inputs), past this device's {limit} per shader stage",
                definition.resources.len(),
                definition.inputs.len()
            )));
        }
        Ok(())
    }

    /// The generated host uniform layout of a registered effect.
    #[must_use]
    pub fn effect_uniform_layout(&self, id: &EffectId) -> Option<UniformLayout> {
        self.effects()
            .entries
            .get(id)
            .map(|entry| entry.uniform_layout.clone())
    }

    /// The definition of a registered effect.
    #[must_use]
    pub fn effect_definition(&self, id: &EffectId) -> Option<Arc<EffectDef>> {
        self.effects()
            .entries
            .get(id)
            .map(|entry| Arc::clone(&entry.definition))
    }

    /// Whether `id`'s output can change with frame time alone; `true` for unknown effects.
    ///
    /// Derived from the WGSL of every pass: a body that never names `time`, `time_ticks` or
    /// `runtime` cannot read it. Callers may pass any time to an effect answering `false`, so its
    /// result can be reused across frames.
    #[must_use]
    pub fn effect_reads_time(&self, id: &EffectId) -> bool {
        if let Some(passes) = crate::gaussian_blur::expanded_passes(id.as_str()) {
            return passes
                .iter()
                .any(|pass| self.effect_reads_time(&EffectId::from_static(pass, 1)));
        }
        self.effects()
            .entries
            .get(id)
            .is_none_or(|entry| entry.reads_time)
    }

    /// Whether an exact effect version is registered.
    #[must_use]
    pub fn is_effect_registered(&self, id: &EffectId) -> bool {
        self.effects().entries.contains_key(id)
    }

    /// Whether a project document may reference the effect.
    #[must_use]
    pub fn is_effect_project_visible(&self, id: &EffectId) -> bool {
        let effects = self.effects();
        effects.entries.contains_key(id) && !effects.internal.contains(id)
    }

    /// The registered identity a project reference to `id`@`version` draws with, if the project
    /// may reference it.
    #[must_use]
    pub fn project_effect_id(&self, id: &str, version: u32) -> Option<EffectId> {
        let key: &dyn EffectKey = &(id, version);
        let effects = self.effects();
        effects
            .entries
            .get_key_value(key)
            .map(|(id, _)| id)
            .filter(|id| !effects.internal.contains(*id))
            .cloned()
    }

    /// Whether `id` is an engine built-in rather than a host-registered runtime effect.
    #[must_use]
    pub fn is_builtin_effect(&self, id: &EffectId) -> bool {
        self.effects().builtins.contains(id)
    }

    /// Removes one runtime effect and releases its GPU resources once no frame draws with it.
    pub fn unregister_effect(&self, id: &EffectId) -> bool {
        let removed = {
            let mut effects = self.effects_mut();
            !effects.builtins.contains(id) && effects.entries.remove(id).is_some()
        };
        if removed {
            self.clear_result_cache_for(crate::CacheInvalidation::Effects);
        }
        removed
    }

    /// Removes every host-registered runtime effect.
    pub fn clear_effects(&self) {
        {
            let mut effects = self.effects_mut();
            let EffectRegistry {
                entries, builtins, ..
            } = &mut *effects;
            entries.retain(|id, _| builtins.contains(id));
        }
        self.clear_result_cache_for(crate::CacheInvalidation::Effects);
    }

    /// Starts creating the pipelines a built-in effect (and its passes) still lacks, for a host with
    /// time to spare before the effect is drawn. `None` when none is missing or the effect is not
    /// registered.
    pub fn prepare_effect(&self, effect: &EffectId) -> Option<PendingPipelines> {
        let passes = crate::gaussian_blur::expanded_passes(effect.as_str()).unwrap_or_default();
        let device = self.gpu.device();
        let format = self.intermediate_format();
        let pending: Vec<_> = std::iter::once(effect.clone())
            .chain(passes.iter().map(|pass| EffectId::from_static(pass, 1)))
            .filter_map(|id| self.effects().get(&id))
            .filter(|registered| registered.pipeline.get().is_none())
            .filter_map(|registered| {
                let created = crate::diagnostics::timed_pipeline_creation(
                    &self.diagnostics,
                    || registered.definition.id.clone(),
                    || {
                        on_compile_stack(|| {
                            let scopes = CreationErrorScopes::push(device);
                            let pipeline = effect_pipeline(
                                device,
                                &registered.definition,
                                self.lazy_effect_shader(&registered),
                                format,
                                &self.linear_sampler.layout,
                            );
                            (pipeline, scopes.pop())
                        })
                    },
                );
                let (pipeline, errors) = created.ok()?;
                Some((registered, pipeline, errors))
            })
            .collect();
        (!pending.is_empty()).then_some(PendingPipelines(pending))
    }

    /// Confirms the effects are registered and creates pending built-in pipelines (including their
    /// passes) so the first frame does not wait on the compiler.
    ///
    /// # Errors
    /// Names the first unregistered effect, or the first pipeline whose creation failed.
    pub fn warmup(&self, effects: &[EffectId]) -> Result<(), ShaderDiagnostics> {
        let create = |effect: &EffectId, registered: &RegisteredEffect| {
            self.effect_pipeline(registered)
                .map(|_| ())
                .map_err(|error| {
                    ShaderDiagnostics::error(format!(
                        "effect {} version {}: {error}",
                        effect.as_str(),
                        effect.version()
                    ))
                })
        };
        for effect in effects {
            let Some(registered) = self.effects().get(effect) else {
                return Err(ShaderDiagnostics::error(format!(
                    "effect {} version {} is not registered",
                    effect.as_str(),
                    effect.version()
                )));
            };
            create(effect, &registered)?;
            for pass in crate::gaussian_blur::expanded_passes(effect.as_str()).unwrap_or_default() {
                let pass = EffectId::from_static(pass, 1);
                if let Some(registered) = self.effects().get(&pass) {
                    create(&pass, &registered)?;
                }
            }
        }
        Ok(())
    }
}

impl EffectRegistry {
    pub(crate) fn get(&self, id: &EffectId) -> Option<crate::Shared<RegisteredEffect>> {
        self.entries.get(id).cloned()
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn mark_builtin(&mut self, id: EffectId) {
        debug_assert!(self.entries.contains_key(&id));
        self.builtins.insert(id);
    }

    pub(crate) fn mark_internal(&mut self, id: EffectId) {
        debug_assert!(self.entries.contains_key(&id));
        self.internal.insert(id);
    }
}

/// A registry entry for `definition`, pipeline not yet created.
pub(crate) fn registered_effect(definition: EffectDef) -> RegisteredEffect {
    RegisteredEffect {
        uniform_layout: uniform_layout(&definition.params),
        reads_time: body_reads_time(&definition.wgsl_body),
        cost: crate::effect_cost::invocation_cost(&blank_comments(&definition.wgsl_body)),
        pass_id: pass_id(&definition),
        definition: Arc::new(definition),
        pipeline: PipelineSlot::default(),
    }
}

fn pass_id(definition: &EffectDef) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    definition.id.hash(&mut hasher);
    definition.version.hash(&mut hasher);
    definition.wgsl_body.hash(&mut hasher);
    hasher.finish()
}

fn effect_shader(device: &wgpu::Device, definition: &EffectDef) -> wgpu::ShaderModule {
    device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(&definition.id),
        source: wgpu::ShaderSource::Wgsl(build_shader(definition).into()),
    })
}

fn effect_pipeline(
    device: &wgpu::Device,
    definition: &EffectDef,
    shader: wgpu::ShaderModule,
    format: wgpu::TextureFormat,
    sampler_layout: &wgpu::BindGroupLayout,
) -> EffectPipeline {
    let bind_group_layout = runtime_bind_group_layout(
        device,
        &definition.params,
        &definition.resources,
        &definition.inputs,
    );
    let pipeline = runtime_pipeline(
        device,
        [&bind_group_layout, sampler_layout],
        &shader,
        format,
    );
    EffectPipeline {
        _shader: shader,
        bind_group_layout,
        pipeline,
    }
}

fn runtime_bind_group_layout(
    device: &wgpu::Device,
    params: &[ParamSpec],
    resources: &[ResourceSpec],
    inputs: &[InputSpec],
) -> wgpu::BindGroupLayout {
    let mut entries = vec![
        runtime_texture_entry(0, wgpu::TextureViewDimension::D2),
        runtime_texture_entry(1, wgpu::TextureViewDimension::D2),
        // Bind at exact struct sizes so a shader reading past them fails to compile instead of
        // reading the next arena slot.
        runtime_uniform_entry(PARAMS_BINDING, param_uniform_bytes(params.len()), true),
        runtime_uniform_entry(
            RUNTIME_BINDING,
            RUNTIME_UNIFORM_WORDS * size_of::<f32>(),
            true,
        ),
    ];
    for (index, resource) in resources.iter().enumerate() {
        let binding = resource_binding(index);
        let dimension = match resource.kind {
            EffectResourceKind::Lut3d => wgpu::TextureViewDimension::D3,
        };
        entries.push(runtime_texture_entry(binding, dimension));
        entries.push(runtime_uniform_entry(
            binding + 1,
            RESOURCE_METADATA_BYTES,
            false,
        ));
    }
    for index in 0..inputs.len() {
        entries.push(runtime_texture_entry(
            input_binding(index),
            wgpu::TextureViewDimension::D2,
        ));
    }
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("alpha2 runtime effect layout"),
        entries: &entries,
    })
}

pub(crate) const PARAMS_BINDING: u32 = 2;
pub(crate) const RUNTIME_BINDING: u32 = 3;

pub(crate) fn resource_binding(index: usize) -> u32 {
    FIRST_RESOURCE_BINDING + u32::try_from(index).unwrap_or(0) * 2
}

pub(crate) fn input_binding(index: usize) -> u32 {
    INPUT_BINDING_BASE + u32::try_from(index).unwrap_or(0)
}

fn runtime_texture_entry(
    binding: u32,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension,
            multisampled: false,
        },
        count: None,
    }
}

fn runtime_uniform_entry(
    binding: u32,
    bytes: usize,
    has_dynamic_offset: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset,
            min_binding_size: u64::try_from(bytes)
                .ok()
                .and_then(std::num::NonZeroU64::new),
        },
        count: None,
    }
}

fn runtime_pipeline(
    device: &wgpu::Device,
    [bind_group_layout, sampler_layout]: [&wgpu::BindGroupLayout; 2],
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("alpha2 runtime effect pipeline layout"),
        bind_group_layouts: &[Some(bind_group_layout), Some(sampler_layout)],
        immediate_size: 0,
    });
    let stored_half = f64::from(u8::from(format == wgpu::TextureFormat::Rgba16Float));
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("alpha2 runtime effect pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("alpha2_vs"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("alpha2_fs"),
            targets: &[Some(format.into())],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("alpha2_stored_half", stored_half)],
                ..wgpu::PipelineCompilationOptions::default()
            },
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub(crate) fn uniform_layout(params: &[ParamSpec]) -> UniformLayout {
    let fields = params
        .iter()
        .enumerate()
        .map(|(index, param)| UniformField {
            name: param.name.clone(),
            offset: u32::try_from(index).expect("parameter count fits u32") * 16,
            size: 16,
        })
        .collect::<Vec<_>>();
    UniformLayout {
        size: u32::try_from(param_uniform_bytes(params.len())).expect("parameter uniform fits u32"),
        fields,
    }
}

/// Whether an effect body can read the frame time.
///
/// `time()` and `time_ticks()` read the `runtime` uniform, and WGSL can reach none of them
/// without naming it, so a body lacking all three as words cannot. Anything else counts as
/// reading it (comments and shadowing included): a false `true` only redraws. A word is a run
/// of letters, digits and underscores.
pub(crate) fn body_reads_time(body: &str) -> bool {
    body.split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .any(|word| matches!(word, "time" | "time_ticks" | "runtime"))
}

pub(crate) fn build_shader(definition: &EffectDef) -> String {
    let param_fields = if definition.params.is_empty() {
        "    _padding: vec4f,\n".to_owned()
    } else {
        definition
            .params
            .iter()
            .fold(String::new(), |mut output, param| {
                writeln!(
                    output,
                    "    {}: {},",
                    param.name,
                    wgsl_type(param.param_type)
                )
                .expect("writing to a String cannot fail");
                output
            })
    };
    let uniform_fields =
        (0..definition.params.len().max(1)).fold(String::new(), |mut output, index| {
            writeln!(output, "    slot_{index}: vec4u,").expect("writing to a String cannot fail");
            output
        });
    let param_values = if definition.params.is_empty() {
        "vec4f(0.0)".to_owned()
    } else {
        definition
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| uniform_value(index, param.param_type))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let call = match definition.kind {
        EffectKind::Effect => "effect(input.uv, sample_src(input.uv))",
        EffectKind::Transition => "alpha2_transition(input.uv)",
        EffectKind::Generator => "generate(input.uv)",
    };
    let transition_wrapper = match definition.kind {
        EffectKind::Effect | EffectKind::Generator => "",
        EffectKind::Transition => {
            r"fn alpha2_transition(uv: vec2f) -> vec4f {
    if (progress() <= 0.0) { return from_color(uv); }
    if (progress() >= 1.0) { return to_color(uv); }
    return transition(uv);
}"
        }
    };
    let resource_declarations = resource_declarations(&definition.resources);
    let input_declarations = input_declarations(&definition.inputs);
    format!(
        r"{body}
@group(0) @binding(0) var source_a: texture_2d<f32>;
@group(0) @binding(1) var source_b: texture_2d<f32>;
@group(1) @binding(0) var source_sampler: sampler;
struct EffectParams {{
{param_fields}}};
struct EffectParamUniforms {{
{uniform_fields}}};
@group(0) @binding({PARAMS_BINDING}) var<uniform> param_uniforms: EffectParamUniforms;
var<private> params: EffectParams;
var<private> {BUDGET}: u32;
struct RuntimeValues {{ resolution_time: vec4f, transition: vec4f, ticks: vec4u, }};
@group(0) @binding({RUNTIME_BINDING}) var<uniform> runtime: RuntimeValues;
{resource_declarations}{input_declarations}

fn sample_src(uv: vec2f) -> vec4f {{ return textureSampleLevel(source_a, source_sampler, uv, 0.0); }}
fn from_color(uv: vec2f) -> vec4f {{ return textureSampleLevel(source_a, source_sampler, uv, 0.0); }}
fn to_color(uv: vec2f) -> vec4f {{ return textureSampleLevel(source_b, source_sampler, uv, 0.0); }}
fn resolution() -> vec2f {{ return runtime.resolution_time.xy; }}
fn time() -> f32 {{ return runtime.resolution_time.z; }}
fn time_ticks() -> vec2u {{ return runtime.ticks.xy; }}
fn progress() -> f32 {{ return runtime.transition.x; }}
fn ratio() -> f32 {{ return runtime.transition.y; }}
fn render_scale() -> f32 {{ return runtime.resolution_time.w; }}
fn render_scale_fixed() -> u32 {{ return runtime.ticks.z; }}
fn max_filter_samples() -> f32 {{ return runtime.transition.z; }}
fn load_params() -> EffectParams {{ return EffectParams({param_values}); }}

{transition_wrapper}

struct VertexOutput {{ @builtin(position) position: vec4f, @location(0) uv: vec2f, }};
@vertex fn alpha2_vs(@builtin(vertex_index) index: u32) -> VertexOutput {{
    var p = array<vec2f, 3>(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    var u = array<vec2f, 3>(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    return VertexOutput(vec4f(p[index], 0.0, 1.0), u[index]);
}}
{STORED_RESULT}
@fragment fn alpha2_fs(input: VertexOutput) -> @location(0) vec4f {{
    params = load_params();
    {BUDGET} = {MAX_LOOP_ITERATIONS}u;
    return alpha2_stored({call});
}}
",
        // Registration already delimited loops; this covers definitions that skipped it.
        body =
            bound_for_loops(&definition.wgsl_body).unwrap_or_else(|_| definition.wgsl_body.clone()),
        resource_declarations = resource_declarations,
        input_declarations = input_declarations,
        transition_wrapper = transition_wrapper,
    )
}

fn resource_declarations(resources: &[ResourceSpec]) -> String {
    resources
        .iter()
        .enumerate()
        .map(|(index, resource)| match resource.kind {
            EffectResourceKind::Lut3d => format!(
                "struct ResourceMetadata_{} {{ domain_min: vec4f, domain_max: vec4f, }};\n\
                 @group(0) @binding({}) var resource_{}: texture_3d<f32>;\n\
                 @group(0) @binding({}) var<uniform> resource_{}_metadata: ResourceMetadata_{};\n\
                 fn sample_{}(rgb: vec3f) -> vec3f {{\n\
                     let edge = f32(textureDimensions(resource_{}).x);\n\
                     let normalized = clamp((rgb - resource_{}_metadata.domain_min.xyz) /\n\
                         (resource_{}_metadata.domain_max.xyz - resource_{}_metadata.domain_min.xyz),\n\
                         vec3f(0.0), vec3f(1.0));\n\
                     let coord = (normalized * (edge - 1.0) + 0.5) / edge;\n\
                     return textureSampleLevel(resource_{}, source_sampler, coord, 0.0).rgb;\n\
                 }}",
                resource.name,
                resource_binding(index),
                resource.name,
                resource_binding(index) + 1,
                resource.name,
                resource.name,
                resource.name,
                resource.name,
                resource.name,
                resource.name,
                resource.name,
                resource.name,
            ),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Per-input wrapper declarations: texture, sampling helper and size. Empty without inputs.
fn input_declarations(inputs: &[InputSpec]) -> String {
    inputs
        .iter()
        .enumerate()
        .fold(String::new(), |mut output, (index, input)| {
            let name = &input.name;
            write!(
                output,
                "\n@group(0) @binding({binding}) var input_{name}: texture_2d<f32>;\n\
                 fn sample_{name}(uv: vec2f) -> vec4f {{ return textureSampleLevel(input_{name}, source_sampler, uv, 0.0); }}\n\
                 fn size_{name}() -> vec2f {{ return vec2f(textureDimensions(input_{name})); }}",
                binding = input_binding(index),
            )
            .expect("writing to a String cannot fail");
            output
        })
}

fn uniform_value(index: usize, param_type: ParamType) -> String {
    match param_type {
        ParamType::Float => format!("bitcast<f32>(param_uniforms.slot_{index}.x)"),
        ParamType::Vec2 => format!("bitcast<vec2f>(param_uniforms.slot_{index}.xy)"),
        ParamType::Vec4 | ParamType::Color => {
            format!("bitcast<vec4f>(param_uniforms.slot_{index})")
        }
        ParamType::Enum | ParamType::Bool => format!("param_uniforms.slot_{index}.x"),
    }
}

fn wgsl_type(param_type: ParamType) -> &'static str {
    match param_type {
        ParamType::Float => "f32",
        ParamType::Vec2 => "vec2f",
        ParamType::Vec4 | ParamType::Color => "vec4f",
        ParamType::Enum | ParamType::Bool => "u32",
    }
}

/// What registration learns about a runtime effect before any device sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedEffect {
    /// The WGSL module the device would compile: the body, its loops bounded, in the wrapper.
    pub module: String,
    /// Functions the body declares.
    pub functions: usize,
    /// The most function bodies one invocation of any of them runs once calls are inlined.
    pub calls: u64,
    /// The invocation's cost in units of the registration cap.
    pub cost_units: u64,
}

/// Checks `definition` as registration does before the device compiles it: the schema, the
/// lexical rules of the body, its calls and its cost. Device limits (uniform size, texture
/// bindings) and the compile itself are not checked.
///
/// # Errors
/// The diagnostics registration would return.
pub fn check_effect(definition: &EffectDef) -> Result<CheckedEffect, ShaderDiagnostics> {
    validate_definition(definition)?;
    let code = blank_comments(&definition.wgsl_body);
    let (calls, _) = crate::call_budget::invocation_calls(&code)?;
    Ok(CheckedEffect {
        module: build_shader(definition),
        functions: crate::call_budget::declarations(&code).len(),
        calls,
        cost_units: crate::effect_cost::invocation_cost(&code).units(),
    })
}

fn validate_definition(definition: &EffectDef) -> Result<(), ShaderDiagnostics> {
    if !valid_identifier(&definition.id) {
        return Err(ShaderDiagnostics::error(
            "effect id must contain only ASCII letters, digits, '-', '_', or '.'",
        ));
    }
    if definition.version == 0 {
        return Err(ShaderDiagnostics::error("effect version must be non-zero"));
    }
    validate_wgsl_body(&definition.wgsl_body)?;
    if !definition.inputs.is_empty() && definition.kind != EffectKind::Effect {
        return Err(ShaderDiagnostics::error(
            "only effects declare named inputs; a transition samples from and to, and a \
             generator samples nothing",
        ));
    }
    if definition.inputs.len() > MAX_EFFECT_INPUTS {
        return Err(ShaderDiagnostics::error(format!(
            "effect declares more than {MAX_EFFECT_INPUTS} named inputs"
        )));
    }
    let mut names = std::collections::HashSet::new();
    for param in &definition.params {
        validate_param(param)?;
        if !names.insert(param.name.as_str()) {
            return Err(ShaderDiagnostics::error(format!(
                "duplicate parameter name {}",
                param.name
            )));
        }
    }
    if let Some(name) = &definition.time_scale
        && !definition
            .params
            .iter()
            .any(|param| param.name == *name && matches!(param.default, ParamValue::Float(_)))
    {
        return Err(ShaderDiagnostics::error(format!(
            "time_scale names no float parameter: {name}"
        )));
    }
    if definition.resources.len() > MAX_EFFECT_RESOURCES {
        return Err(ShaderDiagnostics::error(format!(
            "effect declares more than {MAX_EFFECT_RESOURCES} resources"
        )));
    }
    let mut resource_names = std::collections::HashSet::new();
    // Resource declarations share module scope with the wrapper's names and each other.
    let mut declared = std::collections::HashSet::new();
    for resource in &definition.resources {
        let generated = resource_declarations_of(&resource.name);
        if !valid_wgsl_identifier(&resource.name)
            || names.contains(resource.name.as_str())
            || !resource_names.insert(resource.name.as_str())
            || !generated
                .iter()
                .all(|name| valid_wgsl_identifier(name) && declared.insert(name.clone()))
        {
            return Err(ShaderDiagnostics::error(format!(
                "invalid or duplicate effect resource name {}",
                resource.name
            )));
        }
    }
    // An input's names share the module scope with the resources'.
    let mut input_names = std::collections::HashSet::new();
    for input in &definition.inputs {
        let generated = input_declarations_of(&input.name);
        if !valid_wgsl_identifier(&input.name)
            || names.contains(input.name.as_str())
            || resource_names.contains(input.name.as_str())
            || !input_names.insert(input.name.as_str())
            || !generated
                .iter()
                .all(|name| valid_wgsl_identifier(name) && declared.insert(name.clone()))
        {
            return Err(ShaderDiagnostics::error(format!(
                "invalid or duplicate effect input name {}",
                input.name
            )));
        }
    }
    Ok(())
}

/// Module-scope names [`build_shader`] declares for input `name`. This is also what refuses
/// `src`, since `sample_src` is the prelude's.
fn input_declarations_of(name: &str) -> [String; 3] {
    [
        format!("input_{name}"),
        format!("sample_{name}"),
        format!("size_{name}"),
    ]
}

/// Module-scope names [`build_shader`] declares for resource `name`.
fn resource_declarations_of(name: &str) -> [String; 4] {
    [
        format!("resource_{name}"),
        format!("resource_{name}_metadata"),
        format!("sample_{name}"),
        format!("ResourceMetadata_{name}"),
    ]
}

fn validate_wgsl_body(body: &str) -> Result<(), ShaderDiagnostics> {
    if body.len() > MAX_WGSL_BODY_BYTES {
        return Err(ShaderDiagnostics::error(format!(
            "WGSL body exceeds {MAX_WGSL_BODY_BYTES} bytes"
        )));
    }
    if body
        .chars()
        .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(ShaderDiagnostics::error(
            "WGSL body contains unsupported control characters",
        ));
    }
    // Only code is checked; comments may contain anything.
    let code = blank_comments(body);
    // The cost analysis reads ASCII identifiers and blankspace only.
    if !code.is_ascii() {
        return Err(ShaderDiagnostics::error(
            "a runtime effect's code is ASCII; comments may hold any text",
        ));
    }
    if let Some(identifier) = identifiers(&code).find(|word| word.starts_with(RESERVED_PREFIX)) {
        return Err(ShaderDiagnostics::error(format!(
            "WGSL identifier {identifier} is reserved: names starting with {RESERVED_PREFIX} belong to the generated wrapper"
        )));
    }
    if code.split([';', '{', '}']).any(|statement| {
        statement.bytes().filter(|byte| is_operator(*byte)).count() > MAX_WGSL_STATEMENT_OPERATORS
    }) {
        return Err(ShaderDiagnostics::error(format!(
            "a WGSL statement has more than {MAX_WGSL_STATEMENT_OPERATORS} operators; split it with `let`"
        )));
    }
    check_nesting(&code)?;
    check_arrays(&code)?;

    let forbidden = [
        "@binding",
        "@compute",
        "@group",
        "atomic",
        "diagnostic",
        "enable",
        "loop",
        "override",
        "requires",
        "var<storage",
        "var<uniform",
        "var<workgroup",
        "while",
    ];
    for token in code.split(|character: char| {
        !(character.is_ascii_alphanumeric() || matches!(character, '_' | '@' | '<'))
    }) {
        if forbidden.contains(&token) {
            return Err(ShaderDiagnostics::error(format!(
                "WGSL token {token} is not allowed in a runtime effect"
            )));
        }
    }
    bound_for_loops(body)?;
    crate::call_budget::check_invocation_calls(&code)?;
    crate::effect_cost::check_invocation_cost(&code).map(drop)
}

/// Refuses an array without a literal count, of elements other than scalars, vectors, matrices
/// and arrays, past [`MAX_ARRAY_SLOTS`] elements, or one array type too many.
fn check_arrays(code: &str) -> Result<(), ShaderDiagnostics> {
    let arrays = crate::effect_cost::array_types(code);
    if arrays.len() > MAX_ARRAY_TYPES {
        return Err(ShaderDiagnostics::error(format!(
            "a runtime effect writes at most {MAX_ARRAY_TYPES} array types"
        )));
    }
    for array in arrays {
        let text = &code[array.span.clone()];
        if !array.templated {
            return Err(ShaderDiagnostics::error(
                "write a runtime effect's arrays with their element type and count, as \
                 `array<T, N>(...)`",
            ));
        }
        let Some(slots) = array.slots else {
            return Err(ShaderDiagnostics::error(format!(
                "`{text}` needs an integer literal count and elements that are scalars, \
                 vectors, matrices or arrays"
            )));
        };
        if slots > MAX_ARRAY_SLOTS {
            return Err(ShaderDiagnostics::error(format!(
                "`{text}` holds more than {MAX_ARRAY_SLOTS} vectors; put a large table in a \
                 resource texture"
            )));
        }
    }
    Ok(())
}

/// Refuses unbalanced delimiters and nesting past [`MAX_WGSL_NESTING`], where each arm of an
/// `else if` chain nests one level deeper than the one before, as naga lowers it.
fn check_nesting(code: &str) -> Result<(), ShaderDiagnostics> {
    let unbalanced = || ShaderDiagnostics::error("WGSL body has unbalanced delimiters");
    let too_deep = |chained: bool| {
        ShaderDiagnostics::error(if chained {
            format!(
                "an `else if` chain nests past {MAX_WGSL_NESTING} levels; use `switch` or \
                 early returns"
            )
        } else {
            format!("WGSL nesting exceeds {MAX_WGSL_NESTING} levels")
        })
    };
    // Open delimiters with their depth, and the chain length of an `if` body.
    let mut open: Vec<(u8, usize, Option<usize>)> = Vec::new();
    // An `if` whose body opens at this delimiter count, and its chain length.
    let mut pending_if: Option<(usize, usize)> = None;
    // The chain length of the `if` body that closed last, while only `else` may follow it.
    let mut closed_chain: Option<usize> = None;
    let mut after_else = false;
    let bytes = code.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if crate::loop_bound::is_identifier_byte(byte) {
            let end = index
                + bytes[index..]
                    .iter()
                    .take_while(|byte| crate::loop_bound::is_identifier_byte(**byte))
                    .count();
            let word = &code[index..end];
            index = end;
            if word == "else" && closed_chain.is_some() && !after_else {
                after_else = true;
                continue;
            }
            if word == "if" {
                let chain = if after_else {
                    closed_chain.map_or(1, |chain| chain + 1)
                } else {
                    1
                };
                pending_if = Some((open.len(), chain));
            }
            closed_chain = None;
            after_else = false;
            continue;
        }
        closed_chain = None;
        after_else = false;
        index += 1;
        match byte {
            b'{' | b'(' | b'[' => {
                let chain = pending_if
                    .filter(|(at, _)| byte == b'{' && *at == open.len())
                    .map(|(_, chain)| chain);
                if chain.is_some() {
                    pending_if = None;
                }
                let depth = open.last().map_or(0, |(_, depth, _)| *depth) + chain.unwrap_or(1);
                if depth > MAX_WGSL_NESTING {
                    return Err(too_deep(chain.is_some_and(|chain| chain > 1)));
                }
                open.push((byte, depth, chain));
            }
            b'}' | b')' | b']' => {
                let Some((opened, _, chain)) = open.pop() else {
                    return Err(unbalanced());
                };
                if !matches!((opened, byte), (b'{', b'}') | (b'(', b')') | (b'[', b']')) {
                    return Err(unbalanced());
                }
                closed_chain = chain;
            }
            _ => {}
        }
    }
    if open.is_empty() {
        Ok(())
    } else {
        Err(unbalanced())
    }
}

/// Identifiers in `code`; words starting with a letter or `_`, so number suffixes are excluded.
fn identifiers(code: &str) -> impl Iterator<Item = &str> {
    code.split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .filter(|word| word.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_'))
}

/// Characters that can deepen an expression. Overcounts (`1.0`, `vec4<f32>`), which only
/// lowers the effective limit.
const fn is_operator(byte: u8) -> bool {
    matches!(
        byte,
        b'+' | b'-'
            | b'*'
            | b'/'
            | b'%'
            | b'&'
            | b'|'
            | b'^'
            | b'!'
            | b'~'
            | b'<'
            | b'>'
            | b'='
            | b'.'
            | b'['
    )
}

fn validate_param(param: &ParamSpec) -> Result<(), ShaderDiagnostics> {
    if !valid_wgsl_identifier(&param.name) {
        return Err(ShaderDiagnostics::error(format!(
            "invalid WGSL parameter name {}",
            param.name
        )));
    }
    let compatible = matches!(
        (&param.param_type, &param.default, &param.unit),
        (
            ParamType::Float,
            ParamValue::Float(_),
            ParamUnit::Normalized | ParamUnit::Degrees
        ) | (ParamType::Vec2, ParamValue::Vec2(_), ParamUnit::Normalized)
            | (ParamType::Vec4, ParamValue::Vec4(_), ParamUnit::Normalized)
            | (ParamType::Color, ParamValue::Color(_), ParamUnit::Color)
            | (ParamType::Enum, ParamValue::Enum(_), ParamUnit::Enum)
            | (ParamType::Bool, ParamValue::Bool(_), ParamUnit::Bool)
    );
    if !compatible {
        return Err(ShaderDiagnostics::error(format!(
            "parameter {} has incompatible type, default, and unit",
            param.name
        )));
    }
    if !finite_value(&param.default)
        || param.min.is_some_and(|value| !value.is_finite())
        || param.max.is_some_and(|value| !value.is_finite())
        || param
            .step
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
        || matches!((param.min, param.max), (Some(min), Some(max)) if min > max)
    {
        return Err(ShaderDiagnostics::error(format!(
            "parameter {} has an invalid numeric range",
            param.name
        )));
    }
    if !matches!(
        param.param_type,
        ParamType::Float | ParamType::Vec2 | ParamType::Vec4
    ) && (param.min.is_some() || param.max.is_some() || param.step.is_some())
    {
        return Err(ShaderDiagnostics::error(format!(
            "only float, vec2, or vec4 parameter {} may declare a numeric range",
            param.name
        )));
    }
    if matches!(
        param.param_type,
        ParamType::Float | ParamType::Vec2 | ParamType::Vec4
    ) && !value_in_range(&param.default, param.min, param.max)
    {
        return Err(ShaderDiagnostics::error(format!(
            "parameter {} default is outside its numeric range",
            param.name
        )));
    }
    if let ParamValue::Color(values) = &param.default
        && !values.iter().all(|value| (0.0..=1.0).contains(value))
    {
        return Err(ShaderDiagnostics::error(format!(
            "color parameter {} default must be inside 0..=1",
            param.name
        )));
    }
    if param.param_type == ParamType::Enum && param.enum_values.is_empty() {
        return Err(ShaderDiagnostics::error(format!(
            "enum parameter {} requires named values",
            param.name
        )));
    }
    if let ParamValue::Enum(value) = &param.default
        && usize::try_from(*value).map_or(true, |index| index >= param.enum_values.len())
    {
        return Err(ShaderDiagnostics::error(format!(
            "enum parameter {} default is out of range",
            param.name
        )));
    }
    Ok(())
}

fn value_in_range(value: &ParamValue, min: Option<f32>, max: Option<f32>) -> bool {
    let in_range = |value: &f32| {
        min.is_none_or(|minimum| *value >= minimum) && max.is_none_or(|maximum| *value <= maximum)
    };
    match value {
        ParamValue::Float(value) => in_range(value),
        ParamValue::Vec2(values) => values.iter().all(in_range),
        ParamValue::Vec4(values) => values.iter().all(in_range),
        _ => true,
    }
}

fn finite_value(value: &ParamValue) -> bool {
    match value {
        ParamValue::Float(value) => value.is_finite(),
        ParamValue::Vec2(values) => values.iter().all(|value| value.is_finite()),
        ParamValue::Vec4(values) | ParamValue::Color(values) => {
            values.iter().all(|value| value.is_finite())
        }
        ParamValue::Enum(_) | ParamValue::Bool(_) => true,
    }
}

fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_wgsl_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && !value.starts_with(RESERVED_PREFIX)
        && !matches!(
            value,
            "params"
                | "resolution"
                | "time"
                | "time_ticks"
                | "progress"
                | "ratio"
                | "render_scale"
                | "render_scale_fixed"
                | "sample_src"
                | "from_color"
                | "to_color"
                | "load_params"
                | "max_filter_samples"
                | "source_a"
                | "source_b"
                | "source_sampler"
                | "param_uniforms"
                | "runtime"
                | "EffectParams"
        )
}

fn compilation_diagnostics(info: wgpu::CompilationInfo, body_lines: usize) -> ShaderDiagnostics {
    ShaderDiagnostics {
        messages: info
            .messages
            .into_iter()
            .map(|message| {
                let severity = match message.message_type {
                    wgpu::CompilationMessageType::Error => DiagnosticSeverity::Error,
                    wgpu::CompilationMessageType::Warning => DiagnosticSeverity::Warning,
                    wgpu::CompilationMessageType::Info => DiagnosticSeverity::Info,
                };
                let in_body = message.location.filter(|location| {
                    usize::try_from(location.line_number).is_ok_and(|line| line <= body_lines)
                });
                ShaderDiagnostic {
                    severity,
                    message: message.message.trim().to_owned(),
                    line: in_body.map(|location| location.line_number),
                    column: in_body.map(|location| location.line_position),
                }
            })
            .collect(),
    }
}

#[cfg(test)]
#[path = "registry_tests.rs"]
mod tests;
