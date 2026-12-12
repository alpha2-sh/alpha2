/// The capability class exposed to renderer code.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum CapabilityTier {
    /// Full WebGPU-capable adapter.
    TierA,
    /// Conservative downlevel adapter.
    TierB,
}

/// Internal compositing texture format.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum IntermediateFormat {
    /// Half-float RGBA storage (the format does not specify a transfer curve).
    Rgba16Float,
    /// Normalized RGBA fallback.
    Rgba8Unorm,
}

/// Adapter facts relevant to rendering decisions.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Capabilities {
    /// Compatibility classification.
    pub tier: CapabilityTier,
    /// Chosen intermediate format.
    pub intermediate_format: IntermediateFormat,
    /// Platform adapter name.
    pub adapter_name: String,
    /// Maximum 2D texture dimension.
    pub max_texture_dimension_2d: u32,
    /// Whether render-pass GPU timestamp queries were enabled on the device.
    pub timestamp_queries: bool,
    /// Backend selected by wgpu.
    pub backend: String,
    /// Adapter driver name.
    pub driver: String,
    /// Adapter driver detail/version when exposed by the platform.
    pub driver_info: String,
    /// Whether the adapter rasterizes on the CPU (lavapipe, llvmpipe, `SwiftShader`, WARP),
    /// where shaders pay full cost per pixel regardless of skipped branches.
    pub software_rasterizer: bool,
    /// Whether the adapter's textures are in system memory (an integrated GPU or a software
    /// rasterizer) instead of memory of its own.
    pub shares_system_memory: bool,
    /// The DX12 shader compiler (`FXC`, `DXC <path>`, ...); empty on other backends.
    pub shader_compiler: String,
}

impl Capabilities {
    /// Creates an explicit capability snapshot for policy simulation and tests.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tier: CapabilityTier,
        intermediate_format: IntermediateFormat,
        adapter_name: impl Into<String>,
        max_texture_dimension_2d: u32,
        timestamp_queries: bool,
        backend: impl Into<String>,
        driver: impl Into<String>,
        driver_info: impl Into<String>,
        shader_compiler: impl Into<String>,
    ) -> Self {
        Self {
            tier,
            intermediate_format,
            adapter_name: adapter_name.into(),
            max_texture_dimension_2d,
            timestamp_queries,
            backend: backend.into(),
            driver: driver.into(),
            driver_info: driver_info.into(),
            software_rasterizer: false,
            shares_system_memory: false,
            shader_compiler: shader_compiler.into(),
        }
    }

    /// One line naming the device: `<adapter> (<backend>, driver <driver> <driver_info>,
    /// <compiler>)`, empty parts left out.
    #[must_use]
    pub fn summary(&self) -> String {
        let driver = [self.driver.as_str(), self.driver_info.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let mut parts = vec![self.backend.clone()];
        if !driver.is_empty() {
            parts.push(format!("driver {driver}"));
        }
        if !self.shader_compiler.is_empty() {
            parts.push(self.shader_compiler.clone());
        }
        format!("{} ({})", self.adapter_name, parts.join(", "))
    }

    /// Device facts reflect what the device was opened with; format facts come from the adapter.
    pub(crate) fn from_device(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        let info = adapter.get_info();
        let shader_compiler = if info.backend == wgpu::Backend::Dx12 {
            crate::dx12_shader_compiler().to_string()
        } else {
            String::new()
        };
        let half_float = adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float);
        let software_rasterizer = software_adapter(&info);
        let shares_system_memory = software_rasterizer || shares_system_memory(info.device_type);
        Self {
            tier: tier_for(&adapter.get_downlevel_capabilities()),
            intermediate_format: intermediate_format_for(half_float),
            adapter_name: info.name,
            max_texture_dimension_2d: device.limits().max_texture_dimension_2d,
            timestamp_queries: device.features().contains(wgpu::Features::TIMESTAMP_QUERY),
            backend: format!("{:?}", info.backend),
            driver: info.driver,
            driver_info: info.driver_info,
            software_rasterizer,
            shares_system_memory,
            shader_compiler,
        }
    }
}

const fn shares_system_memory(device_type: wgpu::DeviceType) -> bool {
    matches!(
        device_type,
        wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::Cpu
    )
}

/// Software rasterizer names: wgpu-hal's GL list plus WARP, which browsers reach through ANGLE
/// as "Microsoft Basic Render Driver" and wgpu-hal does not flag.
const SOFTWARE_RENDERER_NAMES: [&str; 4] = [
    "mesa offscreen",
    "swiftshader",
    "llvmpipe",
    "microsoft basic render",
];

/// Whether `info` is a software adapter: `DeviceType::Cpu` or a name matched by
/// [`software_renderer_name`].
#[must_use]
pub fn software_adapter(info: &wgpu::AdapterInfo) -> bool {
    info.device_type == wgpu::DeviceType::Cpu || software_renderer_name(&info.name)
}

/// Whether a renderer or adapter name (including a browser's unmasked WebGL renderer string)
/// is a software rasterizer's, ignoring case.
#[must_use]
pub fn software_renderer_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    SOFTWARE_RENDERER_NAMES
        .iter()
        .any(|software| name.contains(software))
}

/// Hardware class of the GPU adapter available to plugins.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum PluginAdapterClass {
    /// Discrete desktop GPU.
    Discrete,
    /// Apple Silicon unified-memory GPU.
    AppleUnified,
    /// Integrated desktop GPU.
    Integrated,
    /// Mobile GPU.
    Mobile,
    /// No eligible hardware GPU adapter.
    #[default]
    None,
}

/// Native graphics backend of the GPU adapter available to plugins.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum PluginGpuBackend {
    /// Vulkan backend.
    Vulkan,
    /// Metal backend.
    Metal,
    /// Direct3D 12 backend.
    Dx12,
    /// No supported native GPU backend.
    #[default]
    None,
}

/// Classification of the best hardware GPU adapter available to plugins.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct PluginGpuInfo {
    /// Whether a hardware GPU adapter with a supported backend is available.
    pub allowed: bool,
    /// Hardware class of the chosen adapter.
    pub adapter_class: PluginAdapterClass,
    /// Native backend of the chosen adapter.
    pub backend: PluginGpuBackend,
}

/// Classifies a single `wgpu` adapter for plugin GPU acceleration.
#[must_use]
pub fn classify_plugin_gpu(info: &wgpu::AdapterInfo) -> PluginGpuInfo {
    if software_adapter(info) {
        return PluginGpuInfo::default();
    }
    let backend = match info.backend {
        wgpu::Backend::Vulkan => PluginGpuBackend::Vulkan,
        wgpu::Backend::Metal => PluginGpuBackend::Metal,
        wgpu::Backend::Dx12 => PluginGpuBackend::Dx12,
        _ => PluginGpuBackend::None,
    };
    if backend == PluginGpuBackend::None {
        return PluginGpuInfo::default();
    }
    let adapter_class = if cfg!(target_os = "android") {
        PluginAdapterClass::Mobile
    } else if cfg!(all(target_vendor = "apple", target_arch = "aarch64")) {
        PluginAdapterClass::AppleUnified
    } else {
        match info.device_type {
            wgpu::DeviceType::DiscreteGpu => PluginAdapterClass::Discrete,
            wgpu::DeviceType::IntegratedGpu
            | wgpu::DeviceType::VirtualGpu
            | wgpu::DeviceType::Other => PluginAdapterClass::Integrated,
            wgpu::DeviceType::Cpu => PluginAdapterClass::None,
        }
    };
    PluginGpuInfo {
        allowed: adapter_class != PluginAdapterClass::None,
        adapter_class,
        backend,
    }
}

/// Classifies the best eligible hardware adapter in `infos` for plugin GPU acceleration.
#[must_use]
pub fn classify_plugin_gpu_from_adapters(infos: &[wgpu::AdapterInfo]) -> PluginGpuInfo {
    let mut best: Option<(u8, PluginGpuInfo)> = None;
    for info in infos {
        let classified = classify_plugin_gpu(info);
        if !classified.allowed {
            continue;
        }
        let rank = crate::high_performance_rank(info.device_type);
        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
            best = Some((rank, classified));
        }
    }
    best.map_or_else(PluginGpuInfo::default, |(_, info)| info)
}

/// Half float when `Rgba16Float` can be rendered to, blended, filtered and copied, otherwise
/// 8-bit, since vector layers blend into the intermediate. The tier is irrelevant: tier B GL
/// adapters with blendable half-float color buffers still get half float.
fn intermediate_format_for(half_float: wgpu::TextureFormatFeatures) -> IntermediateFormat {
    let required = wgpu::TextureUsages::RENDER_ATTACHMENT
        | wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC;
    if half_float.allowed_usages.contains(required)
        && half_float.flags.contains(
            wgpu::TextureFormatFeatureFlags::FILTERABLE
                | wgpu::TextureFormatFeatureFlags::BLENDABLE,
        )
    {
        IntermediateFormat::Rgba16Float
    } else {
        IntermediateFormat::Rgba8Unorm
    }
}

/// Tier A for full WebGPU, tier B for downlevel adapters.
fn tier_for(downlevel: &wgpu::DownlevelCapabilities) -> CapabilityTier {
    if downlevel.is_webgpu_compliant() {
        CapabilityTier::TierA
    } else {
        CapabilityTier::TierB
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{TextureFormatFeatureFlags as Flags, TextureUsages as Usages};

    fn half_float(allowed_usages: Usages, flags: Flags) -> wgpu::TextureFormatFeatures {
        wgpu::TextureFormatFeatures {
            allowed_usages,
            flags,
        }
    }

    #[test]
    fn half_float_is_the_intermediate_only_where_it_renders_blends_filters_and_copies() {
        let required = Usages::RENDER_ATTACHMENT | Usages::TEXTURE_BINDING | Usages::COPY_SRC;
        let flags = Flags::FILTERABLE | Flags::BLENDABLE;
        assert_eq!(
            intermediate_format_for(half_float(required | Usages::COPY_DST, flags)),
            IntermediateFormat::Rgba16Float
        );
        for missing in [
            Usages::RENDER_ATTACHMENT,
            Usages::TEXTURE_BINDING,
            Usages::COPY_SRC,
        ] {
            assert_eq!(
                intermediate_format_for(half_float(required - missing, flags)),
                IntermediateFormat::Rgba8Unorm,
                "without {missing:?}"
            );
        }
        for missing in [Flags::FILTERABLE, Flags::BLENDABLE] {
            assert_eq!(
                intermediate_format_for(half_float(required, flags - missing)),
                IntermediateFormat::Rgba8Unorm,
                "without {missing:?}"
            );
        }
        // No half float at all, as a WebGL2 context without a float colour buffer.
        assert_eq!(
            intermediate_format_for(half_float(Usages::empty(), Flags::empty())),
            IntermediateFormat::Rgba8Unorm
        );
    }

    #[test]
    fn integrated_and_software_adapters_share_system_memory() {
        use wgpu::DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};
        assert!(shares_system_memory(IntegratedGpu));
        assert!(shares_system_memory(Cpu));
        for own in [DiscreteGpu, VirtualGpu, Other] {
            assert!(!shares_system_memory(own), "{own:?}");
        }
    }

    #[test]
    fn software_adapters_are_named_by_type_or_renderer() {
        let info = |name: &str, device_type| wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: wgpu::Backend::Gl,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };
        assert!(software_adapter(&info("", wgpu::DeviceType::Cpu)));
        assert!(software_adapter(&info(
            "ANGLE (Microsoft, Microsoft Basic Render Driver (0x0000008C) Direct3D11 vs_5_0 \
             ps_5_0, D3D11)",
            wgpu::DeviceType::Other
        )));
        assert!(software_adapter(&info(
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), \
             SwiftShader driver)",
            wgpu::DeviceType::Other
        )));
        assert!(!software_adapter(&info(
            "ANGLE (AMD, AMD Radeon Graphics (0x0000164E) Direct3D11 vs_5_0 ps_5_0, D3D11)",
            wgpu::DeviceType::Other
        )));
        assert!(!software_adapter(&info(
            "Intel(R) UHD Graphics",
            wgpu::DeviceType::IntegratedGpu
        )));
    }

    #[test]
    fn the_tier_follows_webgpu_compliance_alone() {
        assert_eq!(
            tier_for(&wgpu::DownlevelCapabilities::default()),
            CapabilityTier::TierA
        );
        let mut downlevel = wgpu::DownlevelCapabilities::default();
        downlevel
            .flags
            .remove(wgpu::DownlevelFlags::COMPUTE_SHADERS);
        assert_eq!(tier_for(&downlevel), CapabilityTier::TierB);
        let shader_model = wgpu::DownlevelCapabilities {
            shader_model: wgpu::ShaderModel::Sm4,
            ..Default::default()
        };
        assert_eq!(tier_for(&shader_model), CapabilityTier::TierB);
    }

    fn adapter_info(
        name: &str,
        device_type: wgpu::DeviceType,
        backend: wgpu::Backend,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_owned(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    #[test]
    fn plugin_gpu_refuses_software_adapters_and_unsupported_backends() {
        let disallowed = [
            adapter_info("CPU", wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan),
            adapter_info(
                "llvmpipe (LLVM 15.0.7, 256 bits)",
                wgpu::DeviceType::Other,
                wgpu::Backend::Vulkan,
            ),
            adapter_info(
                "SwiftShader Device (Subzero)",
                wgpu::DeviceType::Other,
                wgpu::Backend::Vulkan,
            ),
            adapter_info(
                "Microsoft Basic Render Driver",
                wgpu::DeviceType::Other,
                wgpu::Backend::Dx12,
            ),
            adapter_info(
                "Hardware GL Adapter",
                wgpu::DeviceType::DiscreteGpu,
                wgpu::Backend::Gl,
            ),
        ];
        for info in &disallowed {
            assert_eq!(
                classify_plugin_gpu(info),
                PluginGpuInfo::default(),
                "{}",
                info.name
            );
        }
        assert_eq!(
            classify_plugin_gpu_from_adapters(&disallowed),
            PluginGpuInfo::default()
        );
        assert_eq!(
            classify_plugin_gpu_from_adapters(&[]),
            PluginGpuInfo::default()
        );
    }

    #[test]
    fn plugin_gpu_prefers_discrete_over_integrated_and_keeps_first_on_tie() {
        let expected_discrete = if cfg!(target_os = "android") {
            PluginAdapterClass::Mobile
        } else if cfg!(all(target_vendor = "apple", target_arch = "aarch64")) {
            PluginAdapterClass::AppleUnified
        } else {
            PluginAdapterClass::Discrete
        };
        let expected_integrated = if cfg!(target_os = "android") {
            PluginAdapterClass::Mobile
        } else if cfg!(all(target_vendor = "apple", target_arch = "aarch64")) {
            PluginAdapterClass::AppleUnified
        } else {
            PluginAdapterClass::Integrated
        };

        let integrated_dx12 = adapter_info(
            "Integrated GPU",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Dx12,
        );
        let integrated_vk = adapter_info(
            "Integrated GPU Vulkan",
            wgpu::DeviceType::IntegratedGpu,
            wgpu::Backend::Vulkan,
        );
        let discrete_vk = adapter_info(
            "Discrete GPU",
            wgpu::DeviceType::DiscreteGpu,
            wgpu::Backend::Vulkan,
        );
        let software_vk = adapter_info("llvmpipe", wgpu::DeviceType::Cpu, wgpu::Backend::Vulkan);

        assert_eq!(
            classify_plugin_gpu_from_adapters(
                &[software_vk, integrated_dx12.clone(), discrete_vk,]
            ),
            PluginGpuInfo {
                allowed: true,
                adapter_class: expected_discrete,
                backend: PluginGpuBackend::Vulkan,
            }
        );
        assert_eq!(
            classify_plugin_gpu_from_adapters(&[integrated_dx12, integrated_vk]),
            PluginGpuInfo {
                allowed: true,
                adapter_class: expected_integrated,
                backend: PluginGpuBackend::Dx12,
            }
        );
    }
}
