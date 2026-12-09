use crate::{
    Color, EffectId, EffectParams, EffectResources, EffectRuntime, ParamValue, RenderSize,
};

use crate::graph::{EffectInputs, GraphLayer, RenderCacheKey};

pub(crate) fn transient_source_key(graph: u32, index: usize) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"transient-source");
    hash.u32(graph);
    hash.u64(index as u64);
    RenderCacheKey(hash.finish())
}

#[cfg(test)]
pub(crate) fn effect_cache_key(
    tag: &[u8],
    size: RenderSize,
    effect: &EffectId,
    inputs: &[RenderCacheKey],
    params: &EffectParams,
    runtime: EffectRuntime,
) -> RenderCacheKey {
    effect_cache_key_with_resources(
        tag,
        size,
        effect,
        inputs,
        params,
        &EffectResources::new(),
        runtime,
    )
}

pub(crate) fn effect_cache_key_with_resources(
    tag: &[u8],
    size: RenderSize,
    effect: &EffectId,
    inputs: &[RenderCacheKey],
    params: &EffectParams,
    resources: &EffectResources,
    runtime: EffectRuntime,
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(tag);
    hash.size(size);
    hash.string(effect.as_str());
    hash.u32(effect.version());
    for input in inputs {
        hash.u128(input.value());
    }
    for (name, value) in params.sorted_values() {
        hash.string(name);
        hash.param(value);
    }
    for (name, id) in resources.iter() {
        hash.string(name);
        hash.string(id);
    }
    hash.u64(runtime.time.ticks().cast_unsigned());
    hash.f32(runtime.progress);
    hash.f32(runtime.ratio);
    // Absent at scale 1 so keys drawn at the project's size keep their values.
    if runtime.scale.to_bits() != 1.0_f32.to_bits() {
        hash.bytes(b"scale");
        hash.f32(runtime.scale);
    }
    RenderCacheKey(hash.finish())
}

/// One key for an effect node's named inputs: each name and its node's key, in name order.
pub(crate) fn named_inputs_key(
    inputs: &EffectInputs<'_>,
    keys: &[RenderCacheKey],
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"named-inputs");
    hash.u64(inputs.len() as u64);
    for (name, node) in inputs.iter() {
        hash.string(name);
        hash.u128(keys[node.index()].value());
    }
    RenderCacheKey(hash.finish())
}

pub(crate) fn composite_cache_key(
    size: RenderSize,
    layers: &[GraphLayer],
    background: Option<Color>,
    keys: &[RenderCacheKey],
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"composite");
    hash.size(size);
    if let Some(background) = background {
        hash.bytes(b"over");
        for component in [
            background.red,
            background.green,
            background.blue,
            background.alpha,
        ] {
            hash.u64(component.to_bits());
        }
    }
    for layer in layers {
        hash.u128(keys[layer.source.index()].value());
        hash.visual(layer.visual);
        hash.f32(layer.blend_mode.shader_value());
    }
    RenderCacheKey(hash.finish())
}

pub(crate) fn sum_cache_key(
    size: RenderSize,
    source: RenderCacheKey,
    placements: &[crate::LayerTransform],
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"sum");
    hash.size(size);
    hash.u128(source.value());
    hash.u64(placements.len() as u64);
    for placement in placements {
        hash.visual(*placement);
    }
    RenderCacheKey(hash.finish())
}

pub(crate) fn bounded_cache_key(
    size: RenderSize,
    source: RenderCacheKey,
    bounds: crate::composite::PixelRect,
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"bounded");
    hash.size(size);
    hash.u128(source.value());
    for edge in [bounds.x, bounds.y, bounds.width, bounds.height] {
        hash.u64(u64::from(edge));
    }
    RenderCacheKey(hash.finish())
}

pub(crate) fn compact_result_key(key: RenderCacheKey) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"compact");
    hash.u128(key.value());
    RenderCacheKey(hash.finish())
}

/// A vector node's key: the scene's (which covers its content and canvas) plus the graph size.
pub(crate) fn vector_cache_key(size: RenderSize, scene: u128) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"vector");
    hash.size(size);
    hash.u128(scene);
    RenderCacheKey(hash.finish())
}

/// A node's result-cache key: its structural key plus per-pass renderer settings. Quality,
/// effect definitions and resources are excluded; changing them clears the cache.
pub(crate) fn renderer_node_key(structural: RenderCacheKey, blend_space: f32) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"result");
    hash.u128(structural.value());
    hash.f32(blend_space);
    RenderCacheKey(hash.finish())
}

/// The key [`crate::Renderer::graph_cache_key`] returns: structural key plus every pixel-affecting
/// renderer setting (blend space, applied quality, intermediate format), since an external
/// cache has no invalidation hook.
pub(crate) fn renderer_cache_key(
    structural: RenderCacheKey,
    blend_space: f32,
    quality: crate::RenderQualityControls,
    intermediate: wgpu::TextureFormat,
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"renderer");
    hash.u128(structural.value());
    hash.f32(blend_space);
    hash.u32(quality.max_filter_samples);
    hash.string(match intermediate {
        wgpu::TextureFormat::Rgba16Float => "rgba16float",
        _ => "rgba8unorm",
    });
    RenderCacheKey(hash.finish())
}

/// The key [`crate::CpuRenderer`] returns: like [`renderer_cache_key`], with CPU storage and
/// version instead of an intermediate format. CPU output is machine-independent.
pub(crate) fn cpu_renderer_cache_key(
    structural: RenderCacheKey,
    blend_space: f32,
    quality: crate::RenderQualityControls,
) -> RenderCacheKey {
    let mut hash = StableHash::new();
    hash.bytes(b"renderer");
    hash.u128(structural.value());
    hash.f32(blend_space);
    hash.u32(quality.max_filter_samples);
    hash.string("cpu/rgba16float/2");
    RenderCacheKey(hash.finish())
}

struct StableHash([u64; 2]);

impl StableHash {
    const fn new() -> Self {
        Self([0xcbf2_9ce4_8422_2325, 0x6c62_272e_07bb_0142])
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        for byte in bytes {
            self.mix(*byte);
        }
    }

    fn string(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.bytes(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        for byte in value.to_le_bytes() {
            self.mix(byte);
        }
    }

    fn u128(&mut self, value: u128) {
        for byte in value.to_le_bytes() {
            self.mix(byte);
        }
    }

    fn mix(&mut self, byte: u8) {
        self.0[0] ^= u64::from(byte);
        self.0[0] = self.0[0].wrapping_mul(0x0000_0100_0000_01b3);
        self.0[1] ^= u64::from(byte).wrapping_add(0x9d);
        self.0[1] = self.0[1].wrapping_mul(0x9e37_79b1_85eb_ca87);
    }

    fn f32(&mut self, value: f32) {
        self.u32(value.to_bits());
    }

    fn size(&mut self, size: RenderSize) {
        self.u32(size.width);
        self.u32(size.height);
    }

    fn visual(&mut self, visual: crate::LayerTransform) {
        self.f32(visual.position[0]);
        self.f32(visual.position[1]);
        self.f32(visual.anchor[0]);
        self.f32(visual.anchor[1]);
        self.f32(visual.scale[0]);
        self.f32(visual.scale[1]);
        self.f32(visual.rotation_degrees);
        self.f32(visual.opacity);
    }

    fn param(&mut self, value: &ParamValue) {
        match value {
            ParamValue::Float(value) => {
                self.u32(0);
                self.f32(*value);
            }
            ParamValue::Vec2(values) => {
                self.u32(1);
                for value in values {
                    self.f32(*value);
                }
            }
            ParamValue::Vec4(values) => {
                self.u32(5);
                for value in values {
                    self.f32(*value);
                }
            }
            ParamValue::Color(values) => {
                self.u32(2);
                for value in values {
                    self.f32(*value);
                }
            }
            ParamValue::Enum(value) => {
                self.u32(3);
                self.u32(*value);
            }
            ParamValue::Bool(value) => {
                self.u32(4);
                self.u32(u32::from(*value));
            }
        }
    }

    const fn finish(self) -> u128 {
        ((self.0[0] as u128) << 64) | self.0[1] as u128
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_keys_sort_named_parameters_and_include_runtime() {
        let effect = EffectId::new("test".to_owned(), 1);
        let size = RenderSize::new(16, 9).expect("non-zero size");
        let first = EffectParams::new()
            .with("b", ParamValue::Float(2.0))
            .with("a", ParamValue::Float(1.0));
        let second = EffectParams::new()
            .with("a", ParamValue::Float(1.0))
            .with("b", ParamValue::Float(2.0));
        let input = [RenderCacheKey::source(7)];
        let key = effect_cache_key(
            b"effect",
            size,
            &effect,
            &input,
            &first,
            EffectRuntime::default(),
        );
        assert_eq!(
            key,
            effect_cache_key(
                b"effect",
                size,
                &effect,
                &input,
                &second,
                EffectRuntime::default(),
            )
        );
        assert_ne!(
            key,
            effect_cache_key(
                b"effect",
                size,
                &effect,
                &input,
                &second,
                EffectRuntime {
                    time: alpha2_time::MediaTime::from_ticks(1),
                    ..EffectRuntime::default()
                },
            )
        );
    }
}
