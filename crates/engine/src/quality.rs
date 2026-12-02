use alpha2_model::ProjectSettings;
use alpha2_render::RenderSize;

use crate::EngineError;

// Must match the model's canvas limit so any accepted canvas renders at full scale.
const _: () = assert!(
    alpha2_model::MAX_CANVAS_DIMENSION == RenderSize::MAX_DIMENSION
        && alpha2_model::MAX_CANVAS_PIXELS == RenderSize::MAX_PIXELS
);

/// Runtime quality controls shared by real-time playback and export.
#[derive(Copy, Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct QualityProfile {
    /// Output scale relative to project dimensions.
    pub resolution_scale: f32,
    /// Maximum sampling work available to a filter pass.
    pub max_filter_samples: u32,
    /// Soft budget available to reusable GPU textures.
    pub texture_budget_bytes: u64,
    /// Most shutter samples a layer marked for motion blur is averaged from: `None` for as many
    /// as the project's shutter allows, otherwise at most this many, rounded down to a power of
    /// two. Below two no layer is averaged, and a frame is drawn as if nothing were marked.
    pub shutter_samples: Option<u32>,
}

impl Default for QualityProfile {
    fn default() -> Self {
        Self::export()
    }
}

impl QualityProfile {
    /// Largest supported multiplier for project dimensions.
    pub const MAX_RESOLUTION_SCALE: f32 = 8.0;
    /// Largest per-pass filter sampling budget
    /// ([`alpha2_render::RenderQualityControls::MAX_FILTER_SAMPLES`]). Tier B applies less.
    pub const MAX_FILTER_SAMPLES: u32 = alpha2_render::RenderQualityControls::MAX_FILTER_SAMPLES;
    /// Largest accepted [`Self::shutter_samples`].
    pub const MAX_SHUTTER_SAMPLES: u32 = alpha2_model::MAX_SHUTTER_SAMPLES;
    /// The shutter samples of [`Self::preview`].
    pub const PREVIEW_SHUTTER_SAMPLES: u32 = 8;
    /// Smallest useful reusable-texture pool budget.
    pub const MIN_TEXTURE_BUDGET_BYTES: u64 = 1024 * 1024;
    /// Largest accepted reusable-texture pool budget.
    pub const MAX_TEXTURE_BUDGET_BYTES: u64 = 64 * 1024 * 1024 * 1024;

    /// Full-resolution deterministic export defaults.
    #[must_use]
    pub const fn export() -> Self {
        Self {
            resolution_scale: 1.0,
            max_filter_samples: 64,
            texture_budget_bytes: 512 * 1024 * 1024,
            shutter_samples: None,
        }
    }

    /// Responsive half-resolution playback defaults.
    #[must_use]
    pub const fn preview() -> Self {
        Self {
            resolution_scale: 0.5,
            max_filter_samples: 32,
            texture_budget_bytes: 256 * 1024 * 1024,
            shutter_samples: Some(Self::PREVIEW_SHUTTER_SAMPLES),
        }
    }

    /// This profile with `scale` as its dimension multiplier (checked by [`Self::validate`]).
    #[must_use]
    pub const fn with_resolution_scale(mut self, scale: f32) -> Self {
        self.resolution_scale = scale;
        self
    }

    /// This profile averaging marked layers from at most `samples` shutter samples (checked by
    /// [`Self::validate`]); `None` leaves the project's.
    #[must_use]
    pub const fn with_shutter_samples(mut self, samples: Option<u32>) -> Self {
        self.shutter_samples = samples;
        self
    }

    /// Applies [`Self::shutter_samples`] to an evaluated frame before it is drawn.
    pub fn cap_shutter(self, frame: &mut alpha2_eval::FrameDesc<'_>) {
        if let Some(samples) = self.shutter_samples {
            frame.shutter = frame.shutter.and_then(|shutter| shutter.capped(samples));
        }
    }

    /// Checks that all controls are finite and within runtime-safe bounds.
    ///
    /// # Errors
    /// Returns [`EngineError::InvalidQualityProfile`] for out-of-range values.
    pub fn validate(self) -> Result<(), EngineError> {
        if self.resolution_scale.is_finite()
            && self.resolution_scale > 0.0
            && self.resolution_scale <= Self::MAX_RESOLUTION_SCALE
            && (1..=Self::MAX_FILTER_SAMPLES).contains(&self.max_filter_samples)
            && (Self::MIN_TEXTURE_BUDGET_BYTES..=Self::MAX_TEXTURE_BUDGET_BYTES)
                .contains(&self.texture_budget_bytes)
            && self
                .shutter_samples
                .is_none_or(|samples| samples <= Self::MAX_SHUTTER_SAMPLES)
        {
            Ok(())
        } else {
            Err(EngineError::InvalidQualityProfile)
        }
    }

    /// Resolves scaled project dimensions, rounding to the nearest pixel.
    ///
    /// # Errors
    /// Returns [`EngineError`] for an invalid profile or unrepresentable size.
    pub fn render_size(self, settings: &ProjectSettings) -> Result<RenderSize, EngineError> {
        self.validate()?;
        let width = scaled_dimension(settings.width, self.resolution_scale)?;
        let height = scaled_dimension(settings.height, self.resolution_scale)?;
        RenderSize::new(width, height).map_err(EngineError::from)
    }

    /// The 4:2:0 export size: the [render size](Self::render_size), which must be even. Export
    /// entry points check this before rendering so the error names the nearest even size.
    ///
    /// # Errors
    /// Returns [`EngineError::OddExportDimensions`], or what
    /// [`Self::render_size`] returns.
    pub fn export_size(self, settings: &ProjectSettings) -> Result<RenderSize, EngineError> {
        let size = self.render_size(settings)?;
        if size.width % 2 != 0 || size.height % 2 != 0 {
            let even = |value: u32| match value {
                1 => 2,
                odd if odd % 2 != 0 => odd - 1,
                even => even,
            };
            return Err(EngineError::OddExportDimensions {
                width: size.width,
                height: size.height,
                suggested: (even(size.width), even(size.height)),
            });
        }
        Ok(size)
    }

    /// Captures project, adapter, driver, backend, and quality facts for a benchmark.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the profile cannot resolve output dimensions.
    pub fn benchmark_metadata(
        self,
        project: impl Into<String>,
        settings: &ProjectSettings,
        renderer: &alpha2_render::Renderer,
    ) -> Result<alpha2_render::BenchmarkMetadata, EngineError> {
        let size = self.render_size(settings)?;
        Ok(alpha2_render::BenchmarkMetadata {
            project: project.into(),
            alpha2_version: env!("CARGO_PKG_VERSION"),
            adapter: renderer.diagnostics().adapter,
            dimensions: (size.width, size.height),
            resolution_scale: self.resolution_scale,
            max_filter_samples: self.max_filter_samples,
            texture_budget_bytes: self.texture_budget_bytes,
        })
    }
}

fn scaled_dimension(value: u32, scale: f32) -> Result<u32, EngineError> {
    let scaled = f64::from(value) * f64::from(scale);
    if scaled.is_finite() && scaled <= f64::from(u32::MAX) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Ok((scaled.round() as u32).max(1))
    } else {
        Err(EngineError::OutOfRange)
    }
}

#[cfg(test)]
mod tests {
    use alpha2_time::FrameRate;

    use super::*;

    #[test]
    fn quality_scales_dimensions_and_rejects_zero() {
        let settings = ProjectSettings::new(
            1920,
            1080,
            FrameRate::new(30, 1).expect("valid rate"),
            48_000,
        )
        .expect("valid settings");
        assert_eq!(
            QualityProfile::preview()
                .render_size(&settings)
                .expect("valid size"),
            RenderSize::new(960, 540).expect("valid size")
        );
        assert_eq!(
            QualityProfile {
                resolution_scale: 0.0,
                ..QualityProfile::default()
            }
            .validate(),
            Err(EngineError::InvalidQualityProfile)
        );
        assert_eq!(
            QualityProfile {
                texture_budget_bytes: 1,
                ..QualityProfile::default()
            }
            .validate(),
            Err(EngineError::InvalidQualityProfile)
        );
    }

    #[test]
    fn a_preview_scale_sizes_the_render_and_is_validated() {
        let settings = |width, height| {
            ProjectSettings::new(
                width,
                height,
                FrameRate::new(30, 1).expect("valid rate"),
                48_000,
            )
            .expect("valid settings")
        };
        let size = |scale: f32, width, height| {
            QualityProfile::preview()
                .with_resolution_scale(scale)
                .render_size(&settings(width, height))
                .map(|size| (size.width, size.height))
        };
        assert_eq!(size(0.5, 1280, 720), Ok((640, 360)));
        assert_eq!(size(1.0, 1280, 720), Ok((1280, 720)));
        // An odd document rounds to the nearest pixel.
        assert_eq!(size(0.5, 1281, 721), Ok((641, 361)));
        assert_eq!(size(0.25, 1282, 722), Ok((321, 181)));
        for scale in [0.0, -1.0, 8.5, f32::NAN, f32::INFINITY] {
            assert_eq!(
                QualityProfile::preview()
                    .with_resolution_scale(scale)
                    .validate(),
                Err(EngineError::InvalidQualityProfile),
                "{scale}"
            );
        }
        assert_eq!(
            QualityProfile::preview()
                .with_resolution_scale(QualityProfile::MAX_RESOLUTION_SCALE)
                .validate(),
            Ok(())
        );
    }
}
