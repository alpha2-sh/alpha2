use std::collections::HashMap;
use std::path::PathBuf;

use crate::error::HostPipelineError;
use crate::protocol::EffectRequest;
use crate::render_cache::BakedFrame;
use crate::renderer_backend::RendererBackend;
use alpha2_engine::{EngineProject, Exporter};
use alpha2_native::ffmpeg_runtime_identity;
use alpha2_render::RenderSize;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::Host;

/// A repeated frame (a still, a held title) is found whole, and the clips under a changing frame
/// are found when only what is over them changed.
const EXPORT_RESULT_CACHE_FRAMES: u64 = 4;

pub(crate) fn result_cache_budget(size: RenderSize, format: wgpu::TextureFormat) -> u64 {
    let texel = u64::from(format.block_copy_size(None).unwrap_or(8));
    EXPORT_RESULT_CACHE_FRAMES * u64::from(size.width) * u64::from(size.height) * texel
}

pub(super) fn result_cache_json(
    before: &alpha2_render::ResultCacheStats,
    after: &alpha2_render::ResultCacheStats,
) -> Value {
    json!({
        "budgetBytes": after.budget_bytes,
        "hits": after.hits - before.hits,
        "misses": after.misses - before.misses,
        "ineligible": after.ineligible - before.ineligible,
        "inserts": after.inserts - before.inserts,
        "evictions": after.evictions - before.evictions,
        "skippedNodes": after.skipped_nodes - before.skipped_nodes,
    })
}

/// Includes the DX12 shader compiler, since DXC and FXC compile one pipeline to different bytes.
pub(crate) fn add_adapter_identity(
    identity: &mut crate::render_cache::SnapshotIdentity,
    adapter: &crate::renderer_backend::AdapterIdentity,
) {
    for (label, value) in [
        ("adapter", &adapter.name),
        ("backend", &adapter.backend),
        ("driver", &adapter.driver),
        ("driver-info", &adapter.driver_info),
        ("shader-compiler", &adapter.shader_compiler),
    ] {
        identity.add(label, value.as_bytes());
    }
}

impl Host {
    /// Adds this request's result-cache budget to the renderer's, which holds every running
    /// request's, and clears the cache when no other request could be using it.
    pub(crate) fn reserve_result_cache(&self, bytes: u64) {
        if self.alone() {
            self.renderer.clear_result_cache();
        }
        let mut budgets = self
            .cache_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budgets.insert(self.cache_scope, bytes);
        self.renderer
            .set_result_cache_budget(budgets.values().copied().fold(0, u64::saturating_add));
    }

    pub(super) fn release_result_cache(&self) {
        let mut budgets = self
            .cache_budgets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if budgets.remove(&self.cache_scope).is_some() && !budgets.is_empty() {
            self.renderer
                .set_result_cache_budget(budgets.values().copied().fold(0, u64::saturating_add));
        }
    }

    /// A cache this host cannot key is not used; the returned reason is what the result reports.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_render_cache(
        &mut self,
        request: crate::render_cache::RenderCacheRequest,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Option<String> {
        match self.render_cache_identity(
            project,
            assets,
            providers,
            effect_assets,
            font_files,
            effects,
        ) {
            Ok(identity) => {
                self.render_cache = Some((request, identity));
                None
            }
            Err(reason) => {
                alpha2_os::diagnostic!("alpha2 native export: render cache unused ({reason})");
                Some(reason)
            }
        }
    }

    /// See [`crate::render_cache`].
    fn render_cache_identity(
        &self,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Result<[u8; 32], String> {
        let mut identity = crate::render_cache::SnapshotIdentity::default();
        identity.add("binary", &host_binary_digest()?);
        let ffmpeg = ffmpeg_runtime_identity();
        identity.add("ffmpeg", ffmpeg.version.as_bytes());
        identity.add("ffmpeg-configuration", ffmpeg.configuration.as_bytes());
        // CPU pictures are the same on every machine and thread count, so only the renderer's
        // version is keyed and a cache can be shared.
        let adapter = match &self.renderer {
            RendererBackend::Cpu(_) => crate::renderer_backend::AdapterIdentity {
                name: "alpha2 CPU renderer".to_owned(),
                ..self.renderer.adapter()
            },
            RendererBackend::Gpu(_) => self.renderer.adapter(),
        };
        add_adapter_identity(&mut identity, &adapter);
        identity.add(
            "intermediate",
            format!("{:?}", self.renderer.intermediate_format()).as_bytes(),
        );
        identity.add("decode", self.decode_policy.as_str().as_bytes());
        identity.add("project", project.as_bytes());
        let mut sources = assets.iter().collect::<Vec<_>>();
        sources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, source) in sources {
            identity.add("asset", id.as_bytes());
            identity.add_source("file", source);
        }
        let mut files = effect_assets.iter().collect::<Vec<_>>();
        files.sort();
        for (id, path) in files {
            identity.add("effect-asset", id.as_bytes());
            identity.add_file("file", path);
        }
        let mut sequences = providers.frames.iter().collect::<Vec<_>>();
        sequences.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in sequences {
            identity.add("sequence", id.as_bytes());
            for file in files {
                match file {
                    Some(path) => identity.add_file("frame", path),
                    None => identity.add("gap", &[]),
                }
            }
        }
        let mut resources = providers.resources.iter().collect::<Vec<_>>();
        resources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in resources {
            identity.add("resources", id.as_bytes());
            let mut files = files.iter().collect::<Vec<_>>();
            files.sort_by(|a, b| a.0.cmp(b.0));
            for (locator, source) in files {
                identity.add("locator", locator.as_bytes());
                identity.add_source("resource", source);
            }
        }
        for font in font_files {
            identity.add_file("font", font);
        }
        // Only the request's own runtime effects; nothing an earlier request registered survives.
        identity.add("effects", format!("{effects:?}").as_bytes());
        Ok(identity.finish())
    }
}

pub(super) enum CacheLookup {
    Hit(Box<BakedFrame>),
    /// Rendered, and baked under this key (pinned or not) when the cache takes it.
    Miss(Option<(String, bool)>),
}

/// Planned ahead so the cache reader reads them while the export handles earlier frames; the key
/// is `None` for a frame a bypassed clip keeps live.
#[derive(Default)]
pub(super) struct CacheReads {
    planned: std::collections::VecDeque<(MediaTime, Option<(String, bool)>)>,
}

impl CacheReads {
    /// Plans up to [`crate::render_cache::READ_AHEAD_FRAMES`] frames after `time`. A frame whose
    /// intent cannot be worked out ends the plan; it fails when the export reaches it.
    fn plan(
        &mut self,
        cache: &mut crate::render_cache::RenderCache,
        exporter: &Exporter,
        snapshot: &EngineProject,
        time: MediaTime,
    ) {
        let ahead = u32::try_from(crate::render_cache::READ_AHEAD_FRAMES).unwrap_or(u32::MAX);
        let Ok(upcoming) = exporter.upcoming_times(ahead.saturating_add(1)) else {
            return;
        };
        for upcoming in upcoming.into_iter().filter(|upcoming| *upcoming > time) {
            if self
                .planned
                .back()
                .is_some_and(|(planned, _)| *planned >= upcoming)
            {
                continue;
            }
            let Ok(intent) = frame_cache_intent(snapshot, upcoming) else {
                break;
            };
            self.planned
                .push_back((upcoming, cache_key(cache, intent, upcoming, exporter)));
        }
        for (_, key) in &self.planned {
            if let Some((key, _)) = key {
                cache.request(key);
            }
        }
    }
}

/// `None` for a frame kept live.
fn cache_key(
    cache: &crate::render_cache::RenderCache,
    intent: alpha2_model::CacheIntent,
    time: MediaTime,
    exporter: &Exporter,
) -> Option<(String, bool)> {
    (intent != alpha2_model::CacheIntent::Bypass).then(|| {
        (
            cache.key(time, exporter.frame_rate()),
            intent == alpha2_model::CacheIntent::Pin,
        )
    })
}

pub(super) fn render_cache_lookup(
    cache: Option<&mut crate::render_cache::RenderCache>,
    reads: &mut CacheReads,
    exporter: &Exporter,
    snapshot: &EngineProject,
    time: MediaTime,
) -> Result<CacheLookup, HostPipelineError> {
    let Some(cache) = cache else {
        return Ok(CacheLookup::Miss(None));
    };
    if reads
        .planned
        .front()
        .is_some_and(|(planned, _)| *planned != time)
    {
        reads.planned.clear();
    }
    let key = match reads.planned.pop_front() {
        Some((_, key)) => key,
        None => cache_key(cache, frame_cache_intent(snapshot, time)?, time, exporter),
    };
    if let Some((key, _)) = &key {
        cache.request(key);
    }
    reads.plan(cache, exporter, snapshot, time);
    let Some((key, pinned)) = key else {
        cache.bypass();
        return Ok(CacheLookup::Miss(None));
    };
    Ok(match cache.read(&key) {
        Some(frame) => CacheLookup::Hit(Box::new(frame)),
        None => CacheLookup::Miss(Some((key, pinned))),
    })
}

/// A bypassed clip keeps the frame live; a pinned one pins it.
fn frame_cache_intent(
    snapshot: &EngineProject,
    time: MediaTime,
) -> Result<alpha2_model::CacheIntent, HostPipelineError> {
    let frame = snapshot
        .evaluate(time)
        .map_err(HostPipelineError::from_error)?;
    let intents = frame.visual.iter().map(|clip| clip.cache);
    Ok(
        if intents
            .clone()
            .any(|intent| intent == alpha2_model::CacheIntent::Bypass)
        {
            alpha2_model::CacheIntent::Bypass
        } else if intents
            .clone()
            .any(|intent| intent == alpha2_model::CacheIntent::Pin)
        {
            alpha2_model::CacheIntent::Pin
        } else {
            alpha2_model::CacheIntent::Auto
        },
    )
}

/// A rebuilt host may render differently, so its frames never meet another build's.
///
/// Read at startup, before an upgrade can replace the file; on Linux through `/proc/self/exe`,
/// which survives the path being replaced. An unreadable binary leaves the render cache unused,
/// since a digest of nothing would be every unreadable build's.
///
/// # Errors
/// Why the running executable cannot be read.
pub(crate) fn host_binary_digest() -> Result<[u8; 32], String> {
    static DIGEST: std::sync::OnceLock<Result<[u8; 32], String>> = std::sync::OnceLock::new();
    #[cfg(test)]
    if INJECT_UNREADABLE_BINARY.with(std::cell::Cell::get) {
        return Err("injected: the running executable cannot be read".to_owned());
    }
    DIGEST
        .get_or_init(|| {
            #[cfg(target_os = "linux")]
            let file = std::fs::File::open("/proc/self/exe");
            #[cfg(not(target_os = "linux"))]
            let file = std::env::current_exe().and_then(std::fs::File::open);
            file.and_then(sha256_of)
                .map_err(|error| format!("the running executable cannot be read: {error}"))
        })
        .clone()
}

/// Streamed, since freeing one buffer the size of the binary raises glibc's mmap threshold for
/// the rest of the process.
fn sha256_of(mut file: std::fs::File) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    use std::io::Read;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(hasher.finalize().into()),
            Ok(read) => hasher.update(&chunk[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static INJECT_UNREADABLE_BINARY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
