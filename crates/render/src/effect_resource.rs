use std::collections::HashMap;
use std::fmt;

use half::f16;
use wgpu::util::DeviceExt;

use crate::{EffectResourceKind, RenderError, Renderer};

/// Canonical RGB samples for one cubic 3D lookup table.
#[derive(Clone, Debug, PartialEq)]
pub struct Lut3dData {
    /// Equal width, height, and depth of the cube.
    pub edge_length: u32,
    /// Per-channel input-domain lower bound declared by the file.
    pub domain_min: [f32; 3],
    /// Per-channel input-domain upper bound declared by the file.
    pub domain_max: [f32; 3],
    /// RGB samples in blue-major, green-middle, red-fastest order.
    pub values: Vec<[f32; 3]>,
}

impl Lut3dData {
    /// Parses the portable 3D subset of the Adobe/Resolve `.cube` format.
    ///
    /// Accepts `TITLE`, comments, per-channel domains, `LUT_3D_INPUT_RANGE`, CRLF, and a leading
    /// UTF-8 BOM (browsers strip it, `std::fs::read_to_string` keeps it). 1D tables are rejected
    /// rather than misread.
    ///
    /// # Errors
    /// Returns a line-oriented diagnostic for malformed or unsupported input.
    pub fn from_cube(text: &str) -> Result<Self, LutParseError> {
        let mut edge = None;
        let mut domain_min = [0.0; 3];
        let mut domain_max = [1.0; 3];
        let mut values = Vec::new();
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.split('#').next().unwrap_or_default().trim();
            if line.is_empty() || line.starts_with("TITLE") {
                continue;
            }
            let fields = line.split_whitespace().collect::<Vec<_>>();
            match fields[0] {
                "LUT_3D_SIZE" if fields.len() == 2 => {
                    let parsed = fields[1]
                        .parse::<u32>()
                        .map_err(|_| LutParseError::new(line_number, "invalid LUT_3D_SIZE"))?;
                    if parsed < 2 {
                        return Err(LutParseError::new(
                            line_number,
                            "LUT_3D_SIZE must be at least two",
                        ));
                    }
                    edge = Some(parsed);
                }
                "LUT_1D_SIZE" => {
                    return Err(LutParseError::new(
                        line_number,
                        "one-dimensional .cube tables are not supported",
                    ));
                }
                "DOMAIN_MIN" if fields.len() == 4 => {
                    domain_min = parse_triplet(&fields[1..], line_number)?;
                }
                "DOMAIN_MAX" if fields.len() == 4 => {
                    domain_max = parse_triplet(&fields[1..], line_number)?;
                }
                "LUT_3D_INPUT_RANGE" if fields.len() == 3 => {
                    let min = parse_component(fields[1], line_number)?;
                    let max = parse_component(fields[2], line_number)?;
                    domain_min = [min; 3];
                    domain_max = [max; 3];
                }
                directive if directive.chars().next().is_some_and(char::is_alphabetic) => {
                    return Err(LutParseError::new(
                        line_number,
                        format!("unsupported .cube directive {directive}"),
                    ));
                }
                _ if fields.len() == 3 => values.push(parse_sample_triplet(&fields, line_number)?),
                _ => {
                    return Err(LutParseError::new(
                        line_number,
                        "expected an RGB sample or supported .cube directive",
                    ));
                }
            }
        }
        let edge = edge.ok_or_else(|| LutParseError::new(0, "missing LUT_3D_SIZE"))?;
        let expected = usize::try_from(edge)
            .ok()
            .and_then(|value| value.checked_pow(3))
            .ok_or_else(|| LutParseError::new(0, "LUT size is too large"))?;
        if values.len() != expected {
            return Err(LutParseError::new(
                0,
                format!("expected {expected} RGB samples, found {}", values.len()),
            ));
        }
        if !valid_domain(domain_min, domain_max) {
            return Err(LutParseError::new(
                0,
                ".cube input domain minimum must be below its maximum by a finite, normal span",
            ));
        }
        Ok(Self {
            edge_length: edge,
            domain_min,
            domain_max,
            values,
        })
    }

    pub(crate) fn is_valid(&self, maximum: u32) -> bool {
        self.edge_length >= 2
            && self.edge_length <= maximum
            && usize::try_from(self.edge_length)
                .ok()
                .and_then(|value| value.checked_pow(3))
                .is_some_and(|expected| expected == self.values.len())
            && self
                .values
                .iter()
                .flatten()
                .all(|value| fits_a_half(*value))
            && valid_domain(self.domain_min, self.domain_max)
    }
}

fn fits_a_half(value: f32) -> bool {
    f16::from_f32(value).is_finite()
}

fn valid_domain(min: [f32; 3], max: [f32; 3]) -> bool {
    min.iter().zip(max).all(|(min, max)| {
        let span = max - min;
        min.is_finite() && max.is_finite() && span.is_finite() && span >= f32::MIN_POSITIVE
    })
}

fn parse_triplet(fields: &[&str], line: usize) -> Result<[f32; 3], LutParseError> {
    let mut output = [0.0; 3];
    for (target, field) in output.iter_mut().zip(fields) {
        *target = parse_component(field, line)?;
    }
    Ok(output)
}

fn parse_sample_triplet(fields: &[&str], line: usize) -> Result<[f32; 3], LutParseError> {
    let sample = parse_triplet(fields, line)?;
    if sample.iter().all(|value| fits_a_half(*value)) {
        Ok(sample)
    } else {
        Err(LutParseError::new(
            line,
            "RGB sample outside the half-float range (largest magnitude 65504)",
        ))
    }
}

fn parse_component(field: &str, line: usize) -> Result<f32, LutParseError> {
    field
        .parse::<f32>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| LutParseError::new(line, "invalid finite RGB component"))
}

/// Diagnostic returned while parsing `.cube` text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LutParseError {
    line: usize,
    message: String,
}

impl LutParseError {
    fn new(line: usize, message: impl Into<String>) -> Self {
        Self {
            line,
            message: message.into(),
        }
    }
}

impl fmt::Display for LutParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            formatter.write_str(&self.message)
        } else {
            write!(formatter, ".cube line {}: {}", self.line, self.message)
        }
    }
}

impl std::error::Error for LutParseError {}

#[derive(Debug)]
pub(crate) struct RegisteredEffectResource {
    pub(crate) kind: EffectResourceKind,
    pub(crate) texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
    pub(crate) metadata: wgpu::Buffer,
}

/// Entries are shared so a frame keeps drawing with a resource another thread replaces.
pub(crate) type EffectResourceRegistry = HashMap<String, crate::Shared<RegisteredEffectResource>>;

impl Renderer {
    /// Uploads or replaces one filterable 3D LUT resource; on failure the registry is unchanged.
    ///
    /// # Errors [`RenderError::InvalidEffectResource`] for an invalid id, shape, sample (one past
    /// the half-float range, 65504) or domain (a span that is not finite or is subnormal) or a
    /// device-incompatible edge length, and [`RenderError::Gpu`] when the device cannot create the
    /// texture (native only; a browser reports it as an uncaptured error).
    pub fn register_lut3d(
        &self,
        id: impl Into<String>,
        data: &Lut3dData,
    ) -> Result<(), RenderError> {
        let id = id.into();
        if id.is_empty() || !data.is_valid(self.limits.max_texture_dimension_3d) {
            return Err(RenderError::InvalidEffectResource);
        }
        let mut bytes = Vec::with_capacity(data.values.len() * 8);
        for rgb in &data.values {
            for value in [rgb[0], rgb[1], rgb[2], 1.0] {
                bytes.extend_from_slice(&f16::from_f32(value).to_bits().to_le_bytes());
            }
        }
        let (texture, error) = crate::gpu_errors::capture_creation(self.gpu.device(), || {
            self.gpu.device().create_texture_with_data(
                self.gpu.queue(),
                &wgpu::TextureDescriptor {
                    label: Some(&format!("alpha2 LUT resource {id}")),
                    size: wgpu::Extent3d {
                        width: data.edge_length,
                        height: data.edge_length,
                        depth_or_array_layers: data.edge_length,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::Rgba16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &bytes,
            )
        });
        if let Some(kind) = error {
            return Err(RenderError::Gpu { kind });
        }
        let view = crate::pool::default_view(&texture);
        let mut metadata_bytes = Vec::with_capacity(32);
        for value in [
            data.domain_min[0],
            data.domain_min[1],
            data.domain_min[2],
            0.0,
            data.domain_max[0],
            data.domain_max[1],
            data.domain_max[2],
            0.0,
        ] {
            metadata_bytes.extend_from_slice(&value.to_le_bytes());
        }
        let metadata = self
            .gpu
            .device()
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&format!("alpha2 LUT metadata {id}")),
                contents: &metadata_bytes,
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let bind_groups = &self.retirement.bind_groups;
        bind_groups.adopt_texture(&texture);
        bind_groups.adopt_buffer(&metadata);
        let replaced = self.effect_resources_mut().insert(
            id,
            crate::Shared::new(RegisteredEffectResource {
                kind: EffectResourceKind::Lut3d,
                texture,
                view,
                metadata,
            }),
        );
        self.forget_effect_resources(replaced);
        // Results reference resources by id, and its pixels may have changed.
        self.clear_result_cache_for(crate::CacheInvalidation::EffectResources);
        Ok(())
    }

    /// Removes one uploaded resource, clearing cached results; returns whether it existed.
    pub fn unregister_effect_resource(&self, id: &str) -> bool {
        let removed = self.effect_resources_mut().remove(id);
        let existed = removed.is_some();
        self.forget_effect_resources(removed);
        if existed {
            self.clear_result_cache_for(crate::CacheInvalidation::EffectResources);
        }
        existed
    }

    /// Removes all uploaded effect resources and clears the cached results.
    pub fn clear_effect_resources(&self) {
        let removed = std::mem::take(&mut *self.effect_resources_mut());
        self.forget_effect_resources(removed.into_values());
        self.clear_result_cache_for(crate::CacheInvalidation::EffectResources);
    }

    pub(crate) fn effect_resource(
        &self,
        id: &str,
    ) -> Option<crate::Shared<RegisteredEffectResource>> {
        self.effect_resources
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    fn forget_effect_resources(
        &self,
        resources: impl IntoIterator<Item = crate::Shared<RegisteredEffectResource>>,
    ) {
        for resource in resources {
            self.retirement
                .bind_groups
                .release_texture(&resource.texture);
            self.retirement
                .bind_groups
                .release_buffer(&resource.metadata);
        }
    }

    fn effect_resources_mut(&self) -> std::sync::RwLockWriteGuard<'_, EffectResourceRegistry> {
        self.effect_resources
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_three_dimensional_cube() {
        let data = Lut3dData::from_cube(
            "TITLE \"identity\"\nLUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1\n\
             0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
        )
        .expect("valid cube");
        assert_eq!(data.edge_length, 2);
        assert_triplet_eq(data.domain_min, [0.0; 3]);
        assert_eq!(data.values.len(), 8);
        assert_triplet_eq(data.values[7], [1.0, 1.0, 1.0]);
    }

    #[test]
    fn accepts_non_unit_domains_and_rejects_invalid_cubes() {
        let ranged = Lut3dData::from_cube(
            "LUT_3D_SIZE 2\nDOMAIN_MIN -1 -0.5 0\nDOMAIN_MAX 1 1.5 2\n\
             0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
        )
        .expect("per-channel domains are supported");
        assert_triplet_eq(ranged.domain_min, [-1.0, -0.5, 0.0]);
        assert_triplet_eq(ranged.domain_max, [1.0, 1.5, 2.0]);
        assert!(
            Lut3dData::from_cube("LUT_3D_SIZE 2\nDOMAIN_MIN 2 2 2\nDOMAIN_MAX 1 1 1\n").is_err()
        );
        assert!(Lut3dData::from_cube("LUT_3D_SIZE 2\n0 0 0\n").is_err());
    }

    #[test]
    fn a_cube_written_with_a_byte_order_mark_or_crlf_parses_as_without() {
        // Browsers strip a leading BOM and `fs::read_to_string` keeps it, so the parser must too.
        let body = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let plain = Lut3dData::from_cube(body).expect("valid cube");
        for text in [
            format!("\u{feff}{body}"),
            format!("\u{feff}TITLE \"bom\"\n{body}"),
            format!("\u{feff}# written by a Windows tool\n{body}"),
            body.replace('\n', "\r\n"),
            format!("\u{feff}{}", body.replace('\n', "\r\n")),
        ] {
            assert_eq!(Lut3dData::from_cube(&text), Ok(plain.clone()), "{text:?}");
        }
        // Only a leading BOM is skipped; elsewhere it is not whitespace.
        let inner = Lut3dData::from_cube(&body.replace("0 0 1\n", "\u{feff}0 0 1\n"))
            .expect_err("a mark inside the file is not text the parser knows");
        assert_eq!(inner.line, 6);
    }

    #[test]
    fn a_cube_refuses_one_dimensional_tables_and_unknown_directives_by_line() {
        let one_dimensional = Lut3dData::from_cube("TITLE \"1d\"\nLUT_1D_SIZE 2\n0 0 0\n1 1 1\n")
            .expect_err("a 1D table is a different transform");
        assert_eq!(one_dimensional.line, 2);
        assert!(one_dimensional.to_string().contains("one-dimensional"));
        let unknown = Lut3dData::from_cube("LUT_3D_SIZE 2\nLUT_3D_SHAPER 4\n")
            .expect_err("an unknown directive is refused, not skipped");
        assert_eq!(unknown.line, 2);
        assert!(unknown.to_string().contains("LUT_3D_SHAPER"));
    }

    const CORNERS: &str = "0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";

    #[test]
    fn a_cube_sample_past_the_half_float_range_is_refused_by_line() {
        let far = format!(
            "LUT_3D_SIZE 2\n{}",
            CORNERS.replacen("1 0 0", "100000 0 0", 1)
        );
        let error = Lut3dData::from_cube(&far).expect_err("a sample past 65504");
        assert_eq!(error.line, 3);
        assert!(error.to_string().contains("65504"), "{error}");
        let limit = format!(
            "LUT_3D_SIZE 2\n{}",
            CORNERS.replacen("1 0 0", "65504 0 0", 1)
        );
        let parsed = Lut3dData::from_cube(&limit).expect("a sample at 65504");
        assert!(parsed.is_valid(u32::MAX));
        assert!(
            crate::CpuRenderer::new(1)
                .register_lut3d("limit", &parsed)
                .is_ok()
        );
    }

    #[test]
    fn a_wide_domain_is_kept_and_a_degenerate_span_is_refused() {
        let cube = |min: &str, max: &str| {
            format!(
                "LUT_3D_SIZE 2\nDOMAIN_MIN {min} {min} {min}\nDOMAIN_MAX {max} {max} {max}\n{CORNERS}"
            )
        };
        let wide = Lut3dData::from_cube(&cube("0", "100000")).expect("a domain past 65504");
        assert!(wide.is_valid(u32::MAX));
        let renderer = crate::CpuRenderer::new(1);
        for (min, max) in [(-3.0e38_f32, 3.0e38_f32), (0.0, 1.0e-40)] {
            assert!(
                Lut3dData::from_cube(&cube(&min.to_string(), &max.to_string())).is_err(),
                "{min} {max}"
            );
            let lut = Lut3dData {
                domain_min: [min; 3],
                domain_max: [max; 3],
                ..wide.clone()
            };
            assert!(!lut.is_valid(u32::MAX), "{min} {max}");
            assert_eq!(
                renderer.register_lut3d("degenerate", &lut),
                Err(RenderError::InvalidEffectResource)
            );
        }
    }

    fn assert_triplet_eq(actual: [f32; 3], expected: [f32; 3]) {
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(actual, expected)| (*actual - expected).abs() <= f32::EPSILON)
        );
    }
}
