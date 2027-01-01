use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::error::HostPipelineError;
use crate::protocol::EffectRequest;
use crate::render_cache::BakedFrame;
use crate::renderer_backend::RendererBackend;
use alpha2_engine::{EngineProject, Exporter, TextTextures};
use alpha2_native::ffmpeg_runtime_identity;
use alpha2_time::MediaTime;
use serde_json::{Value, json};

use super::Host;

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

struct KeyedFiles {
    identity: crate::render_cache::SnapshotIdentity,
    files: crate::render_cache::StampedFiles,
}

impl KeyedFiles {
    fn add_file(&mut self, label: &str, path: &Path) {
        self.files.add(path);
        self.identity.add_file(label, path, self.files.stamp(path));
    }

    fn add_source(&mut self, label: &str, source: &alpha2_host_media::remote::SourceLocation) {
        match source {
            alpha2_host_media::remote::SourceLocation::File(path) => self.add_file(label, path),
            alpha2_host_media::remote::SourceLocation::Remote(object) => {
                self.identity.add_object(label, object);
            }
        }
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
        files: crate::render_cache::StampedFiles,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Option<String> {
        match self.render_cache_snapshot(
            files,
            project,
            assets,
            providers,
            effect_assets,
            font_files,
            effects,
        ) {
            Ok(snapshot) => {
                self.render_cache = Some((request, snapshot));
                None
            }
            Err(reason) => {
                alpha2_os::diagnostic!("alpha2 native export: render cache unused ({reason})");
                Some(reason)
            }
        }
    }

    /// See [`crate::render_cache`].
    #[allow(clippy::too_many_arguments)]
    fn render_cache_snapshot(
        &self,
        files: crate::render_cache::StampedFiles,
        project: &str,
        assets: &HashMap<String, alpha2_host_media::remote::SourceLocation>,
        providers: &alpha2_host_pipeline::providers::ProviderFiles,
        effect_assets: &HashMap<String, PathBuf>,
        font_files: &[PathBuf],
        effects: &[EffectRequest],
    ) -> Result<crate::render_cache::Snapshot, String> {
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
        let mut keyed = KeyedFiles { identity, files };
        let mut sources = assets.iter().collect::<Vec<_>>();
        sources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, source) in sources {
            keyed.identity.add("asset", id.as_bytes());
            keyed.add_source("file", source);
        }
        let mut files = effect_assets.iter().collect::<Vec<_>>();
        files.sort();
        for (id, path) in files {
            keyed.identity.add("effect-asset", id.as_bytes());
            keyed.add_file("file", path);
        }
        let mut sequences = providers.frames.iter().collect::<Vec<_>>();
        sequences.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in sequences {
            keyed.identity.add("sequence", id.as_bytes());
            for file in files {
                match file {
                    Some(path) => keyed.add_file("frame", path),
                    None => keyed.identity.add("gap", &[]),
                }
            }
        }
        let mut resources = providers.resources.iter().collect::<Vec<_>>();
        resources.sort_by(|a, b| a.0.cmp(b.0));
        for (id, files) in resources {
            keyed.identity.add("resources", id.as_bytes());
            let mut files = files.iter().collect::<Vec<_>>();
            files.sort_by(|a, b| a.0.cmp(b.0));
            for (locator, source) in files {
                keyed.identity.add("locator", locator.as_bytes());
                keyed.add_source("resource", source);
            }
        }
        for font in font_files {
            keyed.add_file("font", font);
        }
        // Only the request's own runtime effects; nothing an earlier request registered survives.
        let KeyedFiles {
            mut identity,
            files,
        } = keyed;
        identity.add("effects", format!("{effects:?}").as_bytes());
        Ok(crate::render_cache::Snapshot {
            identity: identity.finish(),
            files,
        })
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
    pub(super) planned: std::collections::VecDeque<(MediaTime, Option<(String, bool)>)>,
}

impl CacheReads {
    /// Plans up to [`crate::render_cache::READ_AHEAD_FRAMES`] frames after `time`. A frame whose
    /// intent cannot be worked out ends the plan; it fails when the export reaches it.
    fn plan(
        &mut self,
        cache: &mut crate::render_cache::RenderCache,
        exporter: &Exporter,
        snapshot: &EngineProject,
        texts: &Mutex<TextTextures>,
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
            let Ok(intent) = frame_cache_intent(snapshot, texts, upcoming) else {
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
    texts: &Mutex<TextTextures>,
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
        None => cache_key(
            cache,
            frame_cache_intent(snapshot, texts, time)?,
            time,
            exporter,
        ),
    };
    if let Some((key, _)) = &key {
        cache.request(key);
    }
    reads.plan(cache, exporter, snapshot, texts, time);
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
    texts: &Mutex<TextTextures>,
    time: MediaTime,
) -> Result<alpha2_model::CacheIntent, HostPipelineError> {
    let frame = snapshot
        .evaluate(time)
        .map_err(HostPipelineError::from_error)?;
    texts
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .note_font_families(&frame);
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

enum HostBinary {
    Open(std::fs::File),
    Hashed(Result<[u8; 32], String>),
}

impl HostBinary {
    fn open(path: &Path) -> Result<Self, String> {
        std::fs::File::open(path)
            .map(Self::Open)
            .map_err(|error| unreadable_binary(&error))
    }

    fn digest(&mut self) -> Result<[u8; 32], String> {
        let digest = match self {
            Self::Open(file) => sha256_of(file).map_err(|error| unreadable_binary(&error)),
            Self::Hashed(digest) => return digest.clone(),
        };
        *self = Self::Hashed(digest.clone());
        digest
    }
}

fn unreadable_binary(error: &std::io::Error) -> String {
    format!("the running executable cannot be read: {error}")
}

fn host_binary() -> Result<&'static Mutex<HostBinary>, String> {
    static BINARY: OnceLock<Result<Mutex<HostBinary>, String>> = OnceLock::new();
    BINARY
        .get_or_init(|| {
            #[cfg(target_os = "linux")]
            let path = PathBuf::from("/proc/self/exe");
            #[cfg(not(target_os = "linux"))]
            let path = std::env::current_exe().map_err(|error| unreadable_binary(&error))?;
            HostBinary::open(&path).map(Mutex::new)
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(crate) fn hold_host_binary() -> Result<(), String> {
    host_binary().map(|_| ())
}

fn host_binary_digest() -> Result<[u8; 32], String> {
    #[cfg(test)]
    if INJECT_UNREADABLE_BINARY.with(std::cell::Cell::get) {
        return Err("injected: the running executable cannot be read".to_owned());
    }
    host_binary()?
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .digest()
}

/// Streamed, since freeing one buffer the size of the binary raises glibc's mmap threshold for
/// the rest of the process.
fn sha256_of(file: &mut std::fs::File) -> std::io::Result<[u8; 32]> {
    use sha2::Digest;
    use std::io::Read;
    let mut hasher = sha2::Sha256::new();
    let mut chunk = vec![0_u8; 64 * 1024];
    loop {
        crate::heartbeat::beat_request();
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

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    fn sha256(bytes: &[u8]) -> [u8; 32] {
        sha2::Sha256::digest(bytes).into()
    }

    #[test]
    fn the_executable_is_read_at_first_use() {
        let directory = alpha2_test_support::scratch_dir("binary-first-use");
        let path = directory.join("host");
        std::fs::write(&path, b"first build").expect("write");
        let mut binary = HostBinary::open(&path).expect("open");
        std::fs::write(&path, b"other bytes").expect("write");
        assert_eq!(binary.digest(), Ok(sha256(b"other bytes")));
        std::fs::write(&path, b"third bytes").expect("write");
        assert_eq!(binary.digest(), Ok(sha256(b"other bytes")));
    }

    #[test]
    fn a_replaced_executable_keeps_its_digest() {
        let directory = alpha2_test_support::scratch_dir("binary-replaced");
        let path = directory.join("host");
        let upgrade = directory.join("upgrade");
        std::fs::write(&path, b"this build").expect("write");
        std::fs::write(&upgrade, b"the next build").expect("write");
        let mut binary = HostBinary::open(&path).expect("open");
        std::fs::rename(&upgrade, &path).expect("rename");
        assert_eq!(binary.digest(), Ok(sha256(b"this build")));
    }
}
