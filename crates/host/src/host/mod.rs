mod cache;
mod conform;
mod export;
mod prepare;
mod report;
mod requests;

use std::collections::{HashMap, HashSet};

use crate::config::VideoDecodePolicy;
use crate::renderer_backend::RendererBackend;
use alpha2_engine::TextTextures;
#[cfg(all(target_os = "windows", feature = "hwdevice"))]
use alpha2_native_gpu::SharedD3D12Context;
#[cfg(all(target_os = "macos", feature = "hwdevice"))]
use alpha2_native_gpu::SharedMetalContext;
#[cfg(all(target_os = "linux", feature = "hwdevice"))]
use alpha2_native_gpu::SharedVulkanContext;
use alpha2_render::Renderer;

pub(crate) use cache::hold_host_binary;
#[cfg(test)]
pub(crate) use cache::{INJECT_UNREADABLE_BINARY, add_adapter_identity};
#[cfg(test)]
pub use conform::PANIC_IN_CONFORM;
pub(crate) use conform::{SourceRead, media_selections, request_media};
pub use conform::{conform_hardware, conform_media};
#[cfg(test)]
pub use export::{
    CAPTURE_ENCODED_AUDIO, INJECT_CLEANUP_FAILURE, INJECT_SLOW_RENDER, INJECT_SOFTWARE_FRAMES,
};
#[cfg(feature = "hwencode")]
pub(crate) use export::{cancelled_export, encoder_teardown};
pub(crate) use export::{finish_loudness, loudness_without_audio, normalize_export_audio};
pub use prepare::RuntimeEffect;
pub(crate) use report::{effective_range_json, publish_json};
pub(crate) use requests::{PreparedRequest, existing_output, written_path};

const MAX_REPORTED_FONT_FAMILIES: usize = 1024;

/// One renderer on one device, shared by every request the host runs.
pub struct HostDevice {
    pub renderer: crate::renderer_backend::RendererBackend,
    /// Set when `auto` found no hardware GPU or the GPU host could not start.
    pub renderer_reason: Option<String>,
    pub builtin_effects: HashSet<(String, u32)>,
    pub decode_policy: VideoDecodePolicy,
    /// Why `auto` decode runs in software, reported with every export.
    pub hardware_decode_unavailable: Option<String>,
    /// Cloned into each request, since `FFmpeg`'s device reference is not shared between threads.
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    shared_vulkan: std::sync::Mutex<Option<SharedVulkanContext>>,
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    shared_metal: std::sync::Mutex<Option<SharedMetalContext>>,
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    shared_d3d12: std::sync::Mutex<Option<SharedD3D12Context>>,
    pub encode_adapters: crate::adapter_choice::EncodeAdapterNotes,
    /// `None` on a host that renders on the CPU.
    pub adapter_choice: Option<crate::adapter_choice::AdapterChoiceReport>,
    pub gpu_log: std::sync::Arc<alpha2_gpu::GpuDiagnosticLog>,
    /// Request contexts alive on this device.
    requests: std::sync::atomic::AtomicUsize,
    /// The result-cache budget each rendering request asked for, by its cache scope; the
    /// renderer's budget is their sum.
    cache_budgets: std::sync::Mutex<HashMap<u64, u64>>,
    reported_texture_budget: std::sync::Mutex<Option<(u64, u64)>>,
    /// Runtime effects and effect resources, held by the requests that use them.
    pub(crate) registrations: crate::registrations::Registrations,
    plugin_gpu: alpha2_host_plugins::GpuProbe,
    plugin_worker_pool: alpha2_host_plugins::WorkerPool,
    pub(crate) refuted_covers: crate::cover_check::RefutedCovers,
    #[cfg(all(target_os = "linux", feature = "hwencode"))]
    vulkan_encoded: std::sync::Mutex<Option<crate::smaller_export::LargestEncoded>>,
    #[cfg(all(target_os = "linux", feature = "hwencode"))]
    pub(crate) standing: crate::gpu_standing::GpuStanding,
    /// Blocks this device's drop forever when a test asks, as on a device that never goes idle.
    #[cfg(test)]
    _drop_stall: crate::teardown::injected::DropStall,
}

#[derive(Clone)]
pub(crate) struct PluginState {
    gpu: alpha2_host_plugins::GpuProbe,
    pub(crate) workers: alpha2_host_plugins::WorkerPool,
}

fn default_plugin_gpu_probe() -> alpha2_host_plugins::GpuProbe {
    alpha2_host_plugins::GpuProbe::lazy(|| {
        let info = pollster::block_on(alpha2_gpu::probe_plugin_gpu(None));
        alpha2_host_plugins::GpuEnvironment::from_parts(
            info.allowed,
            info.adapter_class.into(),
            info.backend.into(),
        )
    })
}

impl HostDevice {
    /// Probed host GPU capability summary for native plugins, cached after the first call.
    pub fn plugin_gpu(&self) -> alpha2_host_plugins::GpuEnvironment {
        self.plugin_gpu.get()
    }

    #[must_use]
    pub fn plugin_gpu_probe(&self) -> alpha2_host_plugins::GpuProbe {
        self.plugin_gpu.clone()
    }

    /// Clones the shared pool of idle native plugin workers.
    #[must_use]
    pub fn plugin_worker_pool(&self) -> alpha2_host_plugins::WorkerPool {
        self.plugin_worker_pool.clone()
    }

    #[cfg(all(target_os = "linux", feature = "hwencode"))]
    pub(crate) fn plugins(&self) -> PluginState {
        PluginState {
            gpu: self.plugin_gpu_probe(),
            workers: self.plugin_worker_pool(),
        }
    }

    pub(crate) fn adopt_plugins(&mut self, plugins: PluginState) {
        self.plugin_gpu = plugins.gpu;
        self.plugin_worker_pool = plugins.workers;
    }

    #[cfg(all(target_os = "linux", feature = "hwencode"))]
    pub(crate) fn vulkan_encoded(&self) -> Option<crate::smaller_export::LargestEncoded> {
        *self
            .vulkan_encoded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(all(target_os = "linux", feature = "hwencode"))]
    pub(crate) fn note_vulkan_encoded(&self, encoded: crate::smaller_export::LargestEncoded) {
        let mut largest = self
            .vulkan_encoded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *largest = Some(encoded.and(*largest));
    }

    /// Stops and reaps every idle native plugin worker held by this device.
    pub fn shutdown_plugin_workers(&self) {
        self.plugin_worker_pool.shutdown();
    }
}

/// One request's state over a shared [`HostDevice`], which it dereferences to. Per-export state
/// is set when an export begins and cleared when it ends.
pub struct Host {
    device: std::sync::Arc<HostDevice>,
    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    pub shared_vulkan: Option<SharedVulkanContext>,
    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    pub shared_metal: Option<SharedMetalContext>,
    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    pub shared_d3d12: Option<SharedD3D12Context>,
    /// The runtime effects this request defined, as [`Host::hold_definitions`] took them.
    pub runtime_effects: HashMap<(String, u32), RuntimeEffect>,
    /// What this request holds of [`HostDevice::registrations`].
    held: Vec<crate::registrations::Key>,
    /// Behind a lock because export stages borrow the host from several threads; only the render
    /// loop takes it.
    pub texts: std::sync::Mutex<TextTextures>,
    pub provider_files: alpha2_host_pipeline::providers::ProviderFiles,
    /// The current request's remote sources, read until it ends.
    pub remote: Option<crate::remote_media::RemoteInputs>,
    /// As the current export's conform probed them; `None` when not conformed here, so the decode
    /// plan probes the files itself.
    pub conformed_video_frames: Option<HashMap<String, crate::assets::VideoFrameSize>>,
    pub opaque_sources: HashMap<alpha2_media::SourceId, alpha2_eval::OpaqueSource>,
    pub render_cache: Option<(
        crate::render_cache::RenderCacheRequest,
        crate::render_cache::Snapshot,
    )>,
    pub input_policy: crate::config::VideoInputPolicy,
    pub strategy: crate::config::ExportStrategy,
    pub paced: Option<crate::proxy_request::PacedPictures>,
    pub failure: crate::failure::FailureContext,
    pub memory: crate::memory::MemoryPolicy,
    /// What the response to the current request carries besides its header.
    pub reply_attachments: Vec<alpha2_host_protocol::host_frames::Attachment>,
    /// The current request's result-cache scope, new at each [`Self::begin_request`].
    pub(crate) cache_scope: u64,
}

impl std::ops::Deref for Host {
    type Target = HostDevice;

    fn deref(&self) -> &HostDevice {
        &self.device
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.device.registrations.release(&self.held);
        self.release_result_cache();
        let before = self
            .device
            .requests
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        // The last request out leaves an idle host holding no frames: nothing carries over to the
        // next request, which would release it at its start anyway.
        if before == 1 {
            self.device.renderer.clear_result_cache();
            self.device.renderer.release_idle_memory();
            self.release_idle_decode_copies();
        }
    }
}

#[cfg(feature = "hwdevice")]
fn clone_shared<T: Clone>(shared: &std::sync::Mutex<Option<T>>) -> Option<T> {
    shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

impl Host {
    /// A new request's context on `device`.
    pub fn for_request(device: std::sync::Arc<HostDevice>) -> Self {
        device
            .requests
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        #[cfg(all(target_os = "linux", feature = "hwdevice"))]
        let shared_vulkan = clone_shared(&device.shared_vulkan);
        #[cfg(all(target_os = "macos", feature = "hwdevice"))]
        let shared_metal = clone_shared(&device.shared_metal);
        #[cfg(all(target_os = "windows", feature = "hwdevice"))]
        let shared_d3d12 = clone_shared(&device.shared_d3d12);
        Self {
            device,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan,
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal,
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12,
            runtime_effects: HashMap::new(),
            held: Vec::new(),
            texts: std::sync::Mutex::new(TextTextures::new()),
            provider_files: alpha2_host_pipeline::providers::ProviderFiles::default(),
            remote: None,
            conformed_video_frames: None,
            opaque_sources: HashMap::new(),
            render_cache: None,
            input_policy: crate::config::VideoInputPolicy::Auto,
            strategy: crate::config::ExportStrategy::Render,
            paced: None,
            failure: crate::failure::FailureContext::default(),
            memory: crate::memory::MemoryPolicy::default(),
            reply_attachments: Vec::new(),
            cache_scope: crate::frames::next_cache_scope(),
        }
    }

    pub fn device(&self) -> &std::sync::Arc<HostDevice> {
        &self.device
    }

    /// For setting up the device before a second request shares it.
    ///
    /// # Panics
    /// When another request context holds the device.
    pub fn device_mut(&mut self) -> &mut HostDevice {
        std::sync::Arc::get_mut(&mut self.device)
            .expect("the device is set up before another request shares it")
    }

    #[cfg(not(any(
        all(target_os = "linux", feature = "hwdevice"),
        all(target_os = "macos", feature = "hwdevice"),
        all(target_os = "windows", feature = "hwdevice")
    )))]
    pub fn new(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12: std::sync::Mutex::new(None),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
            plugin_gpu: default_plugin_gpu_probe(),
            plugin_worker_pool: alpha2_host_plugins::WorkerPool::new(),
            refuted_covers: crate::cover_check::RefutedCovers::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            vulkan_encoded: std::sync::Mutex::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            standing: crate::gpu_standing::GpuStanding::default(),
        }))
    }

    #[cfg(all(target_os = "macos", feature = "hwdevice"))]
    pub fn new_with_metal(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_metal: Option<SharedMetalContext>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_metal: std::sync::Mutex::new(shared_metal),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
            plugin_gpu: default_plugin_gpu_probe(),
            plugin_worker_pool: alpha2_host_plugins::WorkerPool::new(),
            refuted_covers: crate::cover_check::RefutedCovers::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            vulkan_encoded: std::sync::Mutex::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            standing: crate::gpu_standing::GpuStanding::default(),
        }))
    }

    #[cfg(all(target_os = "windows", feature = "hwdevice"))]
    pub fn new_with_d3d12(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_d3d12: Option<SharedD3D12Context>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_d3d12: std::sync::Mutex::new(shared_d3d12),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
            plugin_gpu: default_plugin_gpu_probe(),
            plugin_worker_pool: alpha2_host_plugins::WorkerPool::new(),
            refuted_covers: crate::cover_check::RefutedCovers::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            vulkan_encoded: std::sync::Mutex::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            standing: crate::gpu_standing::GpuStanding::default(),
        }))
    }

    #[cfg(all(target_os = "linux", feature = "hwdevice"))]
    pub fn new_with_vulkan(
        renderer: Renderer,
        registered: HashSet<(String, u32)>,
        shared_vulkan: Option<SharedVulkanContext>,
        decode_policy: VideoDecodePolicy,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: crate::renderer_backend::RendererBackend::Gpu(Box::new(renderer)),
            renderer_reason: None,
            builtin_effects: registered,
            decode_policy,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            shared_vulkan: std::sync::Mutex::new(shared_vulkan),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
            plugin_gpu: default_plugin_gpu_probe(),
            plugin_worker_pool: alpha2_host_plugins::WorkerPool::new(),
            refuted_covers: crate::cover_check::RefutedCovers::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            vulkan_encoded: std::sync::Mutex::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            standing: crate::gpu_standing::GpuStanding::default(),
        }))
    }

    /// `reason` says why the CPU was chosen, as results and capabilities report.
    pub fn new_cpu(
        renderer: alpha2_render::CpuRenderer,
        registered: HashSet<(String, u32)>,
        reason: String,
    ) -> Self {
        Self::new_cpu_with_gpu_probe(renderer, registered, reason, default_plugin_gpu_probe())
    }

    pub(crate) fn new_cpu_with_gpu_probe(
        renderer: alpha2_render::CpuRenderer,
        registered: HashSet<(String, u32)>,
        reason: String,
        plugin_gpu: alpha2_host_plugins::GpuProbe,
    ) -> Self {
        Self::for_request(std::sync::Arc::new(HostDevice {
            renderer: RendererBackend::Cpu(Box::new(renderer)),
            renderer_reason: Some(reason),
            builtin_effects: registered,
            decode_policy: VideoDecodePolicy::Software,
            hardware_decode_unavailable: None,
            encode_adapters: crate::adapter_choice::EncodeAdapterNotes::default(),
            adapter_choice: None,
            #[cfg(all(target_os = "linux", feature = "hwdevice"))]
            shared_vulkan: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "macos", feature = "hwdevice"))]
            shared_metal: std::sync::Mutex::new(None),
            #[cfg(all(target_os = "windows", feature = "hwdevice"))]
            shared_d3d12: std::sync::Mutex::new(None),
            gpu_log: std::sync::Arc::default(),
            #[cfg(test)]
            _drop_stall: crate::teardown::injected::DropStall,
            requests: std::sync::atomic::AtomicUsize::new(0),
            cache_budgets: std::sync::Mutex::default(),
            reported_texture_budget: std::sync::Mutex::default(),
            registrations: crate::registrations::Registrations::default(),
            plugin_gpu,
            plugin_worker_pool: alpha2_host_plugins::WorkerPool::new(),
            refuted_covers: crate::cover_check::RefutedCovers::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            vulkan_encoded: std::sync::Mutex::default(),
            #[cfg(all(target_os = "linux", feature = "hwencode"))]
            standing: crate::gpu_standing::GpuStanding::default(),
        }))
    }

    pub(crate) fn gpu_renderer(&self) -> &Renderer {
        self.renderer
            .gpu()
            .expect("a GPU-only path runs only on a host that draws with a GPU")
    }

    pub(crate) fn watch_submissions(&self) {
        if let Some(renderer) = self.renderer.gpu() {
            let _ = renderer.poll(wgpu::PollType::Poll);
        }
    }

    /// Frees what decoding on the GPU leaves behind: D3D12VA's idle copy targets, which a resident
    /// host would otherwise keep at the last export's frame sizes, and the surfaces in the Metal
    /// texture cache. Returns the bytes of the copy targets; the cache does not say its own.
    #[cfg_attr(
        not(any(
            all(target_os = "windows", feature = "hwdecode"),
            all(target_os = "macos", feature = "hwdevice")
        )),
        allow(clippy::unused_self)
    )]
    pub(super) fn release_idle_decode_copies(&self) -> u64 {
        #[cfg(all(target_os = "windows", feature = "hwdecode"))]
        if let Some(d3d12) = &self.shared_d3d12 {
            return d3d12.release_idle_copies();
        }
        #[cfg(all(target_os = "macos", feature = "hwdevice"))]
        if let Some(metal) = &self.shared_metal {
            metal.flush_imports();
        }
        0
    }

    pub(crate) fn unmatched_font_families(&self) -> Vec<String> {
        static REPORTED: std::sync::Mutex<std::collections::BTreeSet<String>> =
            std::sync::Mutex::new(std::collections::BTreeSet::new());
        let families = self
            .texts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unmatched_font_families();
        let mut reported = REPORTED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for family in &families {
            if reported.len() < MAX_REPORTED_FONT_FAMILIES && reported.insert(family.clone()) {
                alpha2_os::diagnostic!(
                    "alpha2-host: no supplied font has the family \"{}\"; text uses the \
                     fallback order",
                    alpha2_os::one_line(family)
                );
            }
        }
        families
    }

    /// Whether no other request context is alive on the device, so state the device shares is
    /// this request's alone.
    pub(super) fn alone(&self) -> bool {
        self.requests.load(std::sync::atomic::Ordering::Acquire) <= 1
    }
}
