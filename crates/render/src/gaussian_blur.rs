//! Built-in effects a render graph draws as several internal passes.
//!
//! Gaussians are separable and compose in quadrature, so a blur of any width is a chain of
//! narrow one-axis passes reading at most [`PASS_REACH`] taps per side. The first pass samples
//! every texel; later passes space taps by the blur accumulated so far, over a picture already
//! smooth at that scale, so no gaps appear. Each pass widens the blur about four times.

use std::f32::consts::SQRT_2;
use std::sync::LazyLock;

use crate::{
    EffectDef, EffectId, EffectInputs, EffectParams, EffectResources, EffectRuntime, GraphError,
    ParamValue, RenderError, RenderGraph, RenderNodeId, RenderSize,
    builtins::{
        DIRECTIONAL_BLUR_ID, DROP_SHADOW_ID, ENLARGE_ID, FOCUS_COMBINE_ID, GAUSSIAN_BLUR_ID,
        GAUSSIAN_BLUR_PASS_ID, GLINT_ID, GLOW_COMBINE_ID, GLOW_ID, GLOW_THRESHOLD_ID,
        OUTLINE_COMBINE_ID, OUTLINE_FILL_ID, OUTLINE_ID, REDUCE_ID, SHADOW_COMBINE_ID,
        SHADOW_OFFSET_ID, TILT_SHIFT_ID, UNSHARP_COMBINE_ID, UNSHARP_MASK_ID,
        directional_blur_definition, drop_shadow_definition, gaussian_blur_definition,
        glint_definition, glow_definition, tilt_shift_definition, unsharp_mask_definition,
    },
};

/// Taps one blur pass reads on either side of its centre.
pub(crate) const PASS_REACH: f32 = 12.0;

/// Widest standard deviation of one pass, in taps; the reach covers three.
pub(crate) const MAX_PASS_SIGMA_TAPS: f32 = PASS_REACH / 3.0;

const REDUCTIONS: [(u8, f32); 3] = [(8, 43.2), (4, 21.6), (2, 10.8)];

const MOST_REDUCED_GAIN: f32 = 2.0;

pub(crate) const MOST_REDUCING_TAPS: f32 = 16.0;

pub(crate) const MARGIN: u32 = 13;

/// More than any canvas needs; a 4320-pixel deviation takes six.
const MAX_PASSES_PER_AXIS: usize = 16;

/// Definitions expanded built-ins are checked against, built once.
static GAUSSIAN_BLUR: LazyLock<EffectDef> = LazyLock::new(gaussian_blur_definition);
static GLOW: LazyLock<EffectDef> = LazyLock::new(glow_definition);
static DIRECTIONAL_BLUR: LazyLock<EffectDef> = LazyLock::new(directional_blur_definition);
static UNSHARP_MASK: LazyLock<EffectDef> = LazyLock::new(unsharp_mask_definition);
static TILT_SHIFT: LazyLock<EffectDef> = LazyLock::new(tilt_shift_definition);
static DROP_SHADOW: LazyLock<EffectDef> = LazyLock::new(drop_shadow_definition);
static GLINT: LazyLock<EffectDef> = LazyLock::new(glint_definition);

/// Standard deviation in pixels of the built-in blur of `radius`: half the radius, as a
/// fraction of the shorter side.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn blur_sigma_pixels(radius: f32, size: crate::RenderSize) -> f32 {
    radius * 0.5 * size.width.min(size.height) as f32
}

fn cascade(sigma_pixels: f32) -> Vec<(f32, f32)> {
    let mut passes = Vec::new();
    let mut blurred = 0.0_f32;
    let mut spacing = 1.0_f32;
    while passes.len() + 2 <= MAX_PASSES_PER_AXIS {
        let widest = MAX_PASS_SIGMA_TAPS * spacing;
        let remaining = (sigma_pixels * sigma_pixels - blurred * blurred)
            .max(0.0)
            .sqrt();
        if remaining <= widest {
            passes.push((remaining, spacing));
            break;
        }
        if remaining <= widest * SQRT_2 {
            passes.extend([(remaining / SQRT_2, spacing); 2]);
            break;
        }
        passes.push((widest, spacing));
        blurred = libm::hypotf(blurred, widest);
        spacing = blurred;
    }
    passes
}

/// The farthest a Gaussian of `sigma_pixels` (as [`RenderGraph::add_gaussian_pixels`] and
/// [`RenderGraph::add_shadow`] draw it) moves color along one axis, in pixels.
#[must_use]
pub fn gaussian_reach_pixels(sigma_pixels: f32) -> f32 {
    if sigma_pixels.is_nan() || sigma_pixels <= 0.0 {
        return 0.0;
    }
    if !sigma_pixels.is_finite() {
        return f32::INFINITY;
    }
    let full = cascade_reach(cascade(sigma_pixels));
    let reduced = reduction(sigma_pixels, 1.0).map_or(0.0, |factor| {
        (cascade_reach(reduced_cascade(sigma_pixels, factor)) + 4.0) * f32::from(factor)
    });
    full.max(reduced)
}

fn cascade_reach(passes: Vec<(f32, f32)>) -> f32 {
    passes
        .into_iter()
        .map(|(pass, spacing)| (pass_reach_taps(pass / spacing) * spacing).ceil() + 1.0)
        .sum()
}

fn reduction(sigma_pixels: f32, gain: f32) -> Option<u8> {
    REDUCTIONS
        .into_iter()
        .find(|(_, least_sigma)| sigma_pixels >= *least_sigma && gain <= MOST_REDUCED_GAIN)
        .map(|(factor, _)| factor)
}

fn reduced_cascade(sigma_pixels: f32, factor: u8) -> Vec<(f32, f32)> {
    let factor = f32::from(factor);
    let linear_spline = (factor * factor + 0.5) / 6.0;
    let quadratic_spline = factor * factor / 4.0;
    let mut added = linear_spline + quadratic_spline;
    let mut passes = Vec::new();
    for (pass, spacing) in cascade(sigma_pixels) {
        let variance = pass * pass;
        let taken = added.min(variance);
        added -= taken;
        if taken < variance {
            let sigma = (variance - taken).sqrt() / factor;
            passes.push((sigma, (spacing / factor).max(1.0)));
        }
    }
    passes
}

pub(crate) fn pass_reach_taps(sigma_taps: f32) -> f32 {
    (sigma_taps * 3.0).ceil().min(PASS_REACH)
}

/// Internal effects an expanded built-in draws with; `None` for other effects.
pub(crate) fn expanded_passes(effect: &str) -> Option<&'static [&'static str]> {
    match effect {
        GAUSSIAN_BLUR_ID => Some(&[GAUSSIAN_BLUR_PASS_ID, REDUCE_ID, ENLARGE_ID]),
        DIRECTIONAL_BLUR_ID => Some(&[GAUSSIAN_BLUR_PASS_ID]),
        GLINT_ID => Some(&[GLOW_THRESHOLD_ID, GAUSSIAN_BLUR_PASS_ID, GLOW_COMBINE_ID]),
        GLOW_ID => Some(&[
            GLOW_THRESHOLD_ID,
            GAUSSIAN_BLUR_PASS_ID,
            REDUCE_ID,
            ENLARGE_ID,
            GLOW_COMBINE_ID,
        ]),
        UNSHARP_MASK_ID => Some(&[
            GAUSSIAN_BLUR_PASS_ID,
            REDUCE_ID,
            ENLARGE_ID,
            UNSHARP_COMBINE_ID,
        ]),
        TILT_SHIFT_ID => Some(&[
            GAUSSIAN_BLUR_PASS_ID,
            REDUCE_ID,
            ENLARGE_ID,
            FOCUS_COMBINE_ID,
        ]),
        DROP_SHADOW_ID => Some(&[
            SHADOW_OFFSET_ID,
            GAUSSIAN_BLUR_PASS_ID,
            REDUCE_ID,
            ENLARGE_ID,
            SHADOW_COMBINE_ID,
        ]),
        OUTLINE_ID => Some(&[OUTLINE_FILL_ID, OUTLINE_COMBINE_ID]),
        _ => crate::placed_generator::placed_passes(effect),
    }
}

impl RenderGraph<'_> {
    /// Adds `effect` as its internal passes when it is an expanded built-in; `None` otherwise.
    pub(crate) fn add_expanded_effect(
        &mut self,
        effect: &EffectId,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Option<Result<RenderNodeId, GraphError>> {
        match effect.as_str() {
            GAUSSIAN_BLUR_ID => Some(self.add_gaussian_blur(source, params, runtime)),
            GLOW_ID => Some(self.add_glow(source, params, runtime)),
            DIRECTIONAL_BLUR_ID => Some(self.add_directional_blur(source, params, runtime)),
            UNSHARP_MASK_ID => Some(self.add_unsharp_mask(source, params, runtime)),
            TILT_SHIFT_ID => Some(self.add_tilt_shift(source, params, runtime)),
            DROP_SHADOW_ID => Some(self.add_drop_shadow(source, params, runtime)),
            GLINT_ID => Some(self.add_glint(source, params, runtime)),
            OUTLINE_ID => self
                .add_outline_in_passes(source, params, runtime)
                .transpose(),
            _ => None,
        }
    }

    fn add_gaussian_blur(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [radius] = checked_params(&GAUSSIAN_BLUR, params, ["radius"])?;
        self.add_gaussian_cascade(source, blur_sigma_pixels(radius, self.size), 1.0, runtime)
    }

    #[allow(clippy::cast_precision_loss)]
    fn add_drop_shadow(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [color, opacity, angle, distance, softness, shadow_only] = checked_values(
            &DROP_SHADOW,
            params,
            [
                "color",
                "opacity",
                "angle",
                "distance",
                "softness",
                "shadow_only",
            ],
        )?;
        let (
            ParamValue::Float(opacity),
            ParamValue::Float(angle),
            ParamValue::Float(distance),
            ParamValue::Float(softness),
        ) = (opacity, angle, distance, softness)
        else {
            return Err(RenderError::InvalidEffectParams.into());
        };
        // Counter-clockwise on screen with y down; distance in shorter sides, offset in uv.
        let radians = angle.to_radians();
        let unit = self.unit_pixels();
        let (unit_over_width, unit_over_height) = (
            unit / self.size.width as f32,
            unit / self.size.height as f32,
        );
        let offset = [
            libm::cosf(radians) * distance * unit_over_width,
            -libm::sinf(radians) * distance * unit_over_height,
        ];
        let soft = self.add_shadow_passes(
            source,
            offset,
            softness * 0.5 * unit,
            color,
            opacity,
            runtime,
        )?;
        self.add_transition(
            EffectId::from_static(SHADOW_COMBINE_ID, 1),
            source,
            soft,
            EffectParams::new().with("shadow_only", shadow_only),
            EffectRuntime {
                progress: 0.5,
                ..runtime
            },
        )
    }

    /// The shadow of `source`'s alpha alone, offset by `offset_pixels` (+x right, +y down) and
    /// blurred by `sigma_pixels`, in straight sRGB `color` whose alpha is the opacity.
    ///
    /// Uses the drop-shadow effect's passes so text shadows match it, on the CPU too. A
    /// non-positive deviation leaves the shadow sharp.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` is earlier, or
    /// [`RenderError::InvalidEffectParams`] for an out-of-range color.
    #[allow(clippy::cast_precision_loss)]
    pub fn add_shadow(
        &mut self,
        source: RenderNodeId,
        offset_pixels: [f32; 2],
        sigma_pixels: f32,
        color: [f32; 4],
    ) -> Result<RenderNodeId, GraphError> {
        if !color.iter().all(|value| (0.0..=1.0).contains(value))
            || !offset_pixels.iter().all(|value| value.is_finite())
        {
            return Err(RenderError::InvalidEffectParams.into());
        }
        let offset = [
            offset_pixels[0] / self.size.width as f32,
            offset_pixels[1] / self.size.height as f32,
        ];
        let runtime = EffectRuntime::default();
        if sigma_pixels > 0.0 {
            return self.add_shadow_passes(
                source,
                offset,
                sigma_pixels,
                ParamValue::Color(color),
                1.0,
                runtime,
            );
        }
        self.add_internal_effect(
            SHADOW_OFFSET_ID,
            source,
            EffectParams::new()
                .with("offset", ParamValue::Vec2(offset))
                .with("color", ParamValue::Color(color))
                .with("opacity", ParamValue::Float(1.0)),
            runtime,
            self.size,
        )
    }

    /// The drop shadow's first two passes: `source` alpha offset by `offset` (uv) in `color` at
    /// `opacity`, blurred by `sigma_pixels`.
    fn add_shadow_passes(
        &mut self,
        source: RenderNodeId,
        offset: [f32; 2],
        sigma_pixels: f32,
        color: ParamValue,
        opacity: f32,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let shadow = self.add_internal_effect(
            SHADOW_OFFSET_ID,
            source,
            EffectParams::new()
                .with("offset", ParamValue::Vec2(offset))
                .with("color", color)
                .with("opacity", ParamValue::Float(opacity)),
            runtime,
            self.size,
        )?;
        self.add_gaussian_cascade(shadow, sigma_pixels, 1.0, runtime)
    }

    fn add_glow(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [threshold, intensity, radius, knee] =
            checked_params(&GLOW, params, ["threshold", "intensity", "radius", "knee"])?;
        let [color] = checked_values(&GLOW, params, ["color"])?;
        let bright = self.add_internal_effect(
            GLOW_THRESHOLD_ID,
            source,
            EffectParams::new()
                .with("threshold", ParamValue::Float(threshold))
                .with("knee", ParamValue::Float(knee.min(2.0 * threshold))),
            runtime,
            self.size,
        )?;
        let bloom = self.add_gaussian(bright, radius * 0.5, intensity, runtime)?;
        self.add_transition(
            EffectId::from_static(GLOW_COMBINE_ID, 1),
            source,
            bloom,
            EffectParams::new()
                .with("intensity", ParamValue::Float(intensity))
                .with("color", color),
            EffectRuntime {
                progress: 0.5,
                ..runtime
            },
        )
    }

    #[expect(clippy::cast_precision_loss, reason = "a few arm pairs")]
    fn add_glint(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [threshold, knee, length, angle, intensity] = checked_params(
            &GLINT,
            params,
            ["threshold", "knee", "length", "angle", "intensity"],
        )?;
        let [arms, color] = checked_values(&GLINT, params, ["arms", "color"])?;
        let ParamValue::Enum(arms) = arms else {
            return Err(RenderError::InvalidEffectParams.into());
        };
        let bright = self.add_internal_effect(
            GLOW_THRESHOLD_ID,
            source,
            EffectParams::new()
                .with("threshold", ParamValue::Float(threshold))
                .with("knee", ParamValue::Float(knee.min(2.0 * threshold))),
            runtime,
            self.size,
        )?;
        let pairs = arms + 1;
        let sigma_pixels = length * 0.5 * self.unit_pixels();
        let mut node = source;
        for pair in 0..pairs {
            let radians = (angle + pair as f32 * 180.0 / pairs as f32).to_radians();
            let direction = screen_direction(radians);
            let streak = self.add_gaussian_axis(bright, sigma_pixels, direction, runtime)?;
            node = self.add_transition(
                EffectId::from_static(GLOW_COMBINE_ID, 1),
                node,
                streak,
                EffectParams::new()
                    .with("intensity", ParamValue::Float(intensity))
                    .with("color", color.clone()),
                EffectRuntime {
                    progress: 0.5,
                    ..runtime
                },
            )?;
        }
        Ok(node)
    }

    /// One axis of a Gaussian, `angle` degrees counter-clockwise on screen.
    #[allow(clippy::cast_precision_loss)]
    fn add_directional_blur(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [length, angle] = checked_params(&DIRECTIONAL_BLUR, params, ["length", "angle"])?;
        // libm keeps the CPU renderer's graph identical on every target.
        let radians = angle.to_radians();
        let direction = screen_direction(radians);
        let sigma_pixels = length * 0.5 * self.unit_pixels();
        self.add_gaussian_axis(source, sigma_pixels, direction, runtime)
    }

    fn add_unsharp_mask(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [amount, radius, threshold] =
            checked_params(&UNSHARP_MASK, params, ["amount", "radius", "threshold"])?;
        let blurred = self.add_gaussian(source, radius * 0.5, amount, runtime)?;
        self.add_transition(
            EffectId::from_static(UNSHARP_COMBINE_ID, 1),
            source,
            blurred,
            EffectParams::new()
                .with("amount", ParamValue::Float(amount))
                .with("threshold", ParamValue::Float(threshold)),
            EffectRuntime {
                progress: 0.5,
                ..runtime
            },
        )
    }

    /// A quarter-`blur` blur, and a half-`blur` one built from it (Gaussians add in quadrature),
    /// mixed into the source by distance from the band.
    fn add_tilt_shift(
        &mut self,
        source: RenderNodeId,
        params: &EffectParams,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let [blur, position, angle, focus, falloff] = checked_params(
            &TILT_SHIFT,
            params,
            ["blur", "position", "angle", "focus", "falloff"],
        )?;
        let (narrow, wide) = (blur * 0.25, blur * 0.5);
        let soft = self.add_gaussian(source, narrow, 1.0, runtime)?;
        let rest = (wide * wide - narrow * narrow).max(0.0).sqrt();
        let blurred = self.add_gaussian(soft, rest, 1.0, runtime)?;
        self.add_effect_with_inputs(
            EffectId::from_static(FOCUS_COMBINE_ID, 1),
            source,
            EffectInputs::new()
                .with("soft", soft)
                .with("blurred", blurred),
            EffectParams::new()
                .with("position", ParamValue::Float(position))
                .with("angle", ParamValue::Float(angle))
                .with("focus", ParamValue::Float(focus))
                .with("falloff", ParamValue::Float(falloff)),
            EffectResources::new(),
            runtime,
        )
    }

    /// The output's shorter side in pixels, the unit of these effects' lengths, so portrait and
    /// landscape blur alike.
    #[allow(clippy::cast_precision_loss)]
    fn unit_pixels(&self) -> f32 {
        self.size.width.min(self.size.height) as f32
    }

    fn add_gaussian(
        &mut self,
        source: RenderNodeId,
        sigma: f32,
        gain: f32,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        self.add_gaussian_cascade(source, sigma * self.unit_pixels(), gain, runtime)
    }

    /// Adds a Gaussian blur of `sigma_pixels` on both axes, drawn like the built-in blur within the
    /// filter-sample budget. Used for mask feathering. A non-finite or non-positive deviation
    /// returns `source`.
    ///
    /// # Errors
    /// [`GraphError::InvalidDependency`] unless `source` is earlier.
    pub fn add_gaussian_pixels(
        &mut self,
        source: RenderNodeId,
        sigma_pixels: f32,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        if source.graph != self.id || source.index >= self.nodes.len() {
            return Err(GraphError::InvalidDependency);
        }
        if sigma_pixels.is_nan() || sigma_pixels <= 0.0 || !sigma_pixels.is_finite() {
            return Ok(source);
        }
        self.add_gaussian_cascade(source, sigma_pixels, 1.0, runtime)
    }

    fn add_gaussian_cascade(
        &mut self,
        source: RenderNodeId,
        sigma_pixels: f32,
        gain: f32,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let factor = reduction(sigma_pixels, gain).filter(|_| !self.blurs_at_full_size);
        let full = self.extent(source);
        if let Some(factor) = factor {
            let passes = reduced_cascade(sigma_pixels, factor);
            let picture = self.add_reduced(source, factor, runtime)?;
            let extent = self.extent(picture);
            let across = self.add_gaussian_passes(picture, &passes, [1.0, 0.0], runtime, extent)?;
            let blurred = self.add_gaussian_passes(across, &passes, [0.0, 1.0], runtime, extent)?;
            return self.add_enlarged(blurred, factor, full, runtime);
        }
        let passes = cascade(sigma_pixels);
        let wider = if passes.len() > 1 {
            self.with_margin(full)
        } else {
            full
        };
        let across = self.add_gaussian_passes(source, &passes, [1.0, 0.0], runtime, wider)?;
        let (last, first) = passes.split_last().ok_or(GraphError::InvalidDependency)?;
        let down = self.add_gaussian_passes(across, first, [0.0, 1.0], runtime, wider)?;
        self.add_gaussian_passes(down, &[*last], [0.0, 1.0], runtime, full)
    }

    fn with_margin(&self, extent: RenderSize) -> RenderSize {
        let wider = RenderSize {
            width: extent.width + 2 * MARGIN,
            height: extent.height + 2 * MARGIN,
        };
        if wider.width.max(wider.height) <= self.longest_side {
            wider
        } else {
            extent
        }
    }

    fn add_reduced(
        &mut self,
        source: RenderNodeId,
        factor: u8,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let full = self.extent(source);
        let across = RenderSize {
            width: full.width.div_ceil(u32::from(factor)) + 2 * MARGIN,
            height: full.height,
        };
        let both = RenderSize {
            height: full.height.div_ceil(u32::from(factor)) + 2 * MARGIN,
            ..across
        };
        let taps = 2.0 * f32::from(factor);
        let node = self.add_internal_effect(
            REDUCE_ID,
            source,
            EffectParams::new()
                .with(
                    "scale",
                    ParamValue::Vec2([share(across.width, factor, full.width), 1.0]),
                )
                .with(
                    "origin",
                    ParamValue::Vec2([-share(MARGIN, factor, full.width), 0.0]),
                )
                .with(
                    "reach",
                    ParamValue::Vec2([share(1, factor, full.width), 0.0]),
                )
                .with("taps", ParamValue::Float(taps)),
            runtime,
            across,
        )?;
        self.add_internal_effect(
            REDUCE_ID,
            node,
            EffectParams::new()
                .with(
                    "scale",
                    ParamValue::Vec2([1.0, share(both.height, factor, full.height)]),
                )
                .with(
                    "origin",
                    ParamValue::Vec2([0.0, -share(MARGIN, factor, full.height)]),
                )
                .with(
                    "reach",
                    ParamValue::Vec2([0.0, share(1, factor, full.height)]),
                )
                .with("taps", ParamValue::Float(taps)),
            runtime,
            both,
        )
    }

    fn add_enlarged(
        &mut self,
        source: RenderNodeId,
        factor: u8,
        to: RenderSize,
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let from = self.extent(source);
        let scale = [
            share(from.width, factor, to.width).recip(),
            share(from.height, factor, to.height).recip(),
        ];
        self.add_internal_effect(
            ENLARGE_ID,
            source,
            EffectParams::new()
                .with("scale", ParamValue::Vec2(scale))
                .with(
                    "origin",
                    ParamValue::Vec2([share(MARGIN, 1, from.width), share(MARGIN, 1, from.height)]),
                )
                .with(
                    "texel",
                    ParamValue::Vec2([share(1, 1, from.width), share(1, 1, from.height)]),
                ),
            runtime,
            to,
        )
    }

    /// One-axis Gaussian of `sigma_pixels` along unit `direction` (y down) as a cascade; one
    /// identity pass at zero. Tap spacing is in pixels along `direction`, so diagonal blurs match
    /// upright ones.
    pub(crate) fn add_gaussian_axis(
        &mut self,
        source: RenderNodeId,
        sigma_pixels: f32,
        direction: [f32; 2],
        runtime: EffectRuntime,
    ) -> Result<RenderNodeId, GraphError> {
        let extent = self.extent(source);
        self.add_gaussian_passes(source, &cascade(sigma_pixels), direction, runtime, extent)
    }

    #[allow(clippy::cast_precision_loss)]
    fn add_gaussian_passes(
        &mut self,
        source: RenderNodeId,
        passes: &[(f32, f32)],
        direction: [f32; 2],
        runtime: EffectRuntime,
        to: RenderSize,
    ) -> Result<RenderNodeId, GraphError> {
        let mut node = source;
        for &(pass, spacing) in passes {
            let from = self.extent(node);
            let step = [
                direction[0] * spacing / from.width as f32,
                direction[1] * spacing / from.height as f32,
            ];
            node = self.add_internal_effect(
                GAUSSIAN_BLUR_PASS_ID,
                node,
                EffectParams::new()
                    .with(
                        "scale",
                        ParamValue::Vec2([
                            share(to.width, 1, from.width),
                            share(to.height, 1, from.height),
                        ]),
                    )
                    .with(
                        "origin",
                        ParamValue::Vec2([
                            centered(to.width, from.width),
                            centered(to.height, from.height),
                        ]),
                    )
                    .with("step", ParamValue::Vec2(step))
                    .with("sigma", ParamValue::Float(pass / spacing)),
                runtime,
                to,
            )?;
        }
        Ok(node)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "pixels of one picture as a share of another"
)]
fn centered(to: u32, from: u32) -> f32 {
    ((f64::from(from) - f64::from(to)) / 2.0 / f64::from(from)) as f32
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a uniform holds half the digits"
)]
fn share(blocks: u32, side: u8, pixels: u32) -> f32 {
    (f64::from(blocks) * f64::from(side) / f64::from(pixels)) as f32
}

/// `definition`'s named parameters from `params` with defaults filled in, checked as a pass
/// would, of any type.
pub(crate) fn checked_values<const N: usize>(
    definition: &EffectDef,
    params: &EffectParams,
    names: [&str; N],
) -> Result<[ParamValue; N], GraphError> {
    crate::runtime_effect::validate_params(&definition.params, params)?;
    let mut values = std::array::from_fn(|_| ParamValue::Float(0.0));
    for (value, name) in values.iter_mut().zip(names) {
        let spec = definition
            .params
            .iter()
            .find(|spec| spec.name == name)
            .ok_or(RenderError::InvalidEffectParams)?;
        *value = params.get(name).unwrap_or(&spec.default).clone();
    }
    Ok(values)
}

/// `definition`'s named float parameters from `params` with defaults filled in, checked as a
/// pass would.
pub(crate) fn checked_params<const N: usize>(
    definition: &EffectDef,
    params: &EffectParams,
    names: [&str; N],
) -> Result<[f32; N], GraphError> {
    crate::runtime_effect::validate_params(&definition.params, params)?;
    let mut values = [0.0; N];
    for (value, name) in values.iter_mut().zip(names) {
        let spec = definition
            .params
            .iter()
            .find(|spec| spec.name == name)
            .ok_or(RenderError::InvalidEffectParams)?;
        let ParamValue::Float(supplied) = params.get(name).unwrap_or(&spec.default) else {
            return Err(RenderError::InvalidEffectParams.into());
        };
        *value = *supplied;
    }
    Ok(values)
}

// `f32` turns in degrees miss the axes by at most a few units in the last place.
fn screen_direction(radians: f32) -> [f32; 2] {
    [libm::cosf(radians), -libm::sinf(radians)]
        .map(|part| if part.abs() < 1.0e-6 { 0.0 } else { part })
}

#[cfg(test)]
mod tests {
    use super::{DIRECTIONAL_BLUR_ID, RenderGraph, checked_values};
    use crate::graph::RenderNode;
    use crate::{
        EffectId, EffectParams, EffectRuntime, ParamValue, RenderSize, chroma_key_definition,
    };

    fn blur_steps(angle: f32) -> Vec<[f32; 2]> {
        let mut graph = RenderGraph::new(RenderSize::new(1920, 1080).expect("size"));
        let solid = EffectId::from_static("alpha2.generator.solid", 1);
        let source = graph.add_generator(solid, EffectParams::new(), EffectRuntime::default());
        let params = EffectParams::new()
            .with("length", ParamValue::Float(0.05))
            .with("angle", ParamValue::Float(angle));
        let blur = EffectId::from_static(DIRECTIONAL_BLUR_ID, 1);
        graph
            .add_effect(blur, source, params, EffectRuntime::default())
            .expect("blur");
        let steps = graph.nodes.iter().filter_map(|node| match node {
            RenderNode::Effect { params, .. } => match params.get("step") {
                Some(ParamValue::Vec2(step)) => Some(*step),
                _ => None,
            },
            _ => None,
        });
        steps.collect()
    }

    #[test]
    fn right_angles_blur_along_one_axis() {
        for (angle, across) in [
            (0.0, 1),
            (90.0, 0),
            (180.0, 1),
            (270.0, 0),
            (-90.0, 0),
            (360.0, 1),
        ] {
            let steps = blur_steps(angle);
            assert!(steps.len() > 1);
            for step in steps {
                assert!(step[across].to_bits() << 1 == 0, "{angle}: {step:?}");
                assert!(step[1 - across].abs() > 0.0, "{angle}: {step:?}");
            }
        }
        for step in blur_steps(0.01) {
            assert!(step.iter().all(|part| part.abs() > 0.0), "{step:?}");
        }
    }

    #[test]
    fn checked_values_fill_defaults_and_refuse_a_wrong_type() {
        let definition = chroma_key_definition();
        let supplied = EffectParams::new()
            .with("key_color", ParamValue::Color([0.2, 0.4, 0.6, 1.0]))
            .with("distance_mode", ParamValue::Enum(1));
        let [key, mode, softness] = checked_values(
            &definition,
            &supplied,
            ["key_color", "distance_mode", "softness"],
        )
        .expect("valid parameters");
        assert_eq!(key, ParamValue::Color([0.2, 0.4, 0.6, 1.0]));
        assert_eq!(mode, ParamValue::Enum(1));
        assert_eq!(softness, ParamValue::Float(0.1));
        let wrong = EffectParams::new().with("key_color", ParamValue::Float(1.0));
        assert!(checked_values(&definition, &wrong, ["key_color"]).is_err());
        assert!(checked_values(&definition, &EffectParams::new(), ["missing"]).is_err());
    }
}
