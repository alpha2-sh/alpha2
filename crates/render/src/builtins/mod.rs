//! Built-in effects, transitions and generators as data, one module per catalog group.

use alpha2_gpu::CapabilityTier;
use alpha2_shaders::{
    CHROMA_KEY_BODY, EFFECT_HELPERS, EXPANDED_EFFECT, FOCUS_COMBINE, GAUSSIAN_BLUR,
    GL_TRANSITION_ENTRY, GLOW_COMBINE, GLOW_THRESHOLD, LUT_3D_BODY, SHADOW_COMBINE, SHADOW_OFFSET,
    TRANSITION_HELPERS, UNSHARP_COMBINE,
};

use crate::{
    EffectDef, EffectId, EffectKind, EffectResourceKind, InputSpec, ParamSpec, ParamType,
    ParamUnit, ParamValue, Renderer, ResourceSpec, ShaderDiagnostics,
};

mod effects;
mod generators;
mod transitions;

pub(crate) use effects::blur::{
    directional_blur_definition, tilt_shift_definition, unsharp_mask_definition,
};
pub(crate) use effects::stylize::drop_shadow_definition;

/// Stable identifier of the built-in chroma-key effect.
pub const CHROMA_KEY_ID: &str = "alpha2.effect.chroma-key";

/// Stable identifier of the atomic Gaussian-blur effect.
pub const GAUSSIAN_BLUR_ID: &str = "alpha2.effect.gaussian-blur";

/// Internal stable identifier of one separable Gaussian-blur pass.
pub(crate) const GAUSSIAN_BLUR_PASS_ID: &str = "alpha2.internal.gaussian-blur-pass";

/// Stable identifier of the built-in glow effect.
pub const GLOW_ID: &str = "alpha2.effect.glow";

/// Internal stable identifier of glow's threshold pass.
pub(crate) const GLOW_THRESHOLD_ID: &str = "alpha2.internal.glow-threshold";

/// Internal stable identifier of glow's two-input combining pass.
pub(crate) const GLOW_COMBINE_ID: &str = "alpha2.internal.glow-combine";

/// Stable identifier of the built-in directional (one-axis Gaussian) blur.
pub(crate) const DIRECTIONAL_BLUR_ID: &str = "alpha2.effect.directional-blur";

/// Stable identifier of the built-in unsharp mask.
pub(crate) const UNSHARP_MASK_ID: &str = "alpha2.effect.unsharp-mask";

/// Internal stable identifier of unsharp mask's two-input combining pass.
pub(crate) const UNSHARP_COMBINE_ID: &str = "alpha2.internal.unsharp-combine";

/// Stable identifier of the built-in tilt-shift.
pub(crate) const TILT_SHIFT_ID: &str = "alpha2.effect.tilt-shift";

/// Internal identifier of tilt-shift's pass mixing the source and its two blurs.
pub(crate) const FOCUS_COMBINE_ID: &str = "alpha2.internal.focus-combine";

/// Stable identifier of the built-in drop shadow.
pub(crate) const DROP_SHADOW_ID: &str = "alpha2.effect.drop-shadow";

/// Internal stable identifier of drop shadow's offset pass.
pub(crate) const SHADOW_OFFSET_ID: &str = "alpha2.internal.shadow-offset";

/// Internal stable identifier of drop shadow's two-input combining pass.
pub(crate) const SHADOW_COMBINE_ID: &str = "alpha2.internal.shadow-combine";

/// `EffectDef::license` of the effects Alpha2 itself wrote.
pub(crate) const ALPHA2_EFFECT_LICENSE: &str = "MIT; Copyright Alpha2 contributors";

/// Stable identifier of the resource-backed 3D LUT effect.
pub const LUT_3D_ID: &str = "alpha2.effect.lut-3d";

/// The gl-transitions commit the ports come from.
pub(crate) const GL_TRANSITIONS_BASE: &str = "https://github.com/gl-transitions/gl-transitions/blob/902218a1b63773ac0d0d9f491951da3392365bfe/transitions/";

/// Returns fresh definitions for every public built-in clip effect.
#[must_use]
pub fn builtin_effect_definitions() -> Vec<EffectDef> {
    builtin_effect_groups()
        .into_iter()
        .flat_map(|(_, definitions)| definitions)
        .collect()
}

/// The public built-in effects by catalog group, in catalog order.
pub(crate) fn builtin_effect_groups() -> Vec<(&'static str, Vec<EffectDef>)> {
    vec![
        ("Color", effects::color::definitions()),
        ("Keying", effects::keying::definitions()),
        ("Blur & Sharpen", effects::blur::definitions()),
        ("Stylize", effects::stylize::definitions()),
        ("Distort", effects::distort::definitions()),
    ]
}

/// Transitions that mix the two pictures at each pixel's own place and add nothing, for every
/// parameter value, so a matte or mask may apply to each side. A render test checks the list.
pub const COVERAGE_COMMUTING_TRANSITIONS: [&str; 38] = [
    "alpha2.transition.fade",
    "alpha2.transition.circle-open",
    "alpha2.transition.angular",
    "alpha2.transition.directional-wipe",
    "alpha2.transition.radial",
    "alpha2.transition.hsv-fade",
    "alpha2.transition.wipe-up",
    "alpha2.transition.wipe-down",
    "alpha2.transition.wipe-left",
    "alpha2.transition.wipe-right",
    "alpha2.transition.window-blinds",
    "alpha2.transition.window-slice",
    "alpha2.transition.wind",
    "alpha2.transition.pinwheel",
    "alpha2.transition.heart",
    "alpha2.transition.horizontal-open",
    "alpha2.transition.horizontal-close",
    "alpha2.transition.vertical-open",
    "alpha2.transition.vertical-close",
    "alpha2.transition.squares-wire",
    "alpha2.transition.gradient-wipe",
    "alpha2.transition.color-phase",
    "alpha2.transition.fade-grayscale",
    "alpha2.transition.polka-dots-curtain",
    "alpha2.transition.block-dissolve",
    "alpha2.transition.random-squares",
    "alpha2.transition.perlin",
    "alpha2.transition.overexposure",
    "alpha2.transition.burn",
    "alpha2.transition.crosshatch",
    "alpha2.transition.random-noise",
    "alpha2.transition.box",
    "alpha2.transition.chessboard",
    "alpha2.transition.bow-tie",
    "alpha2.transition.bow-tie-horizontal",
    "alpha2.transition.bow-tie-vertical",
    "alpha2.transition.polar-function",
    "alpha2.transition.shape-wipe",
];

/// Returns fresh, data-only definitions for all built-in transitions.
#[must_use]
pub fn builtin_transition_definitions() -> Vec<EffectDef> {
    builtin_transition_groups()
        .into_iter()
        .flat_map(|(_, definitions)| definitions)
        .collect()
}

/// The built-in transitions by catalog group, in catalog order.
pub(crate) fn builtin_transition_groups() -> Vec<(&'static str, Vec<EffectDef>)> {
    vec![
        ("Classic", transitions::classic::definitions()),
        ("Wipes", transitions::wipes::definitions()),
        ("Stylized", transitions::stylized::definitions()),
        ("Shapes", transitions::shapes::definitions()),
        ("3D", transitions::three_d::definitions()),
        ("Zoom & Blur", transitions::zoom_blur::definitions()),
        ("Glitch", transitions::glitch::definitions()),
    ]
}

/// Returns fresh, data-only definitions for all built-in generators.
///
/// Every generator places its pattern alike: `offset` moves it by fractions of the picture's
/// shorter side and `rotation` turns it clockwise about its origin, the picture's centre moved
/// by `offset`. None reads the time.
///
/// The noise generators draw opaque greys as sRGB-encoded values, `scale` cells across the
/// shorter side; 360 degrees of `evolution` is one step through the noise. `fractal-noise` sums
/// up to `complexity` layers of value noise, the last weighted by the fraction, each with cells
/// `sub_scaling` times the size and `sub_influence` times the weight of the one before, so a
/// smaller `sub_scaling` draws finer detail; `stretch` widens the pattern along its own axes,
/// and `contrast` and `brightness` apply about mid grey. `cellular-noise` scatters one point
/// per cell, up to `jitter` of the way from the cell's centre to its sides, and draws the
/// distance to the nearest point, the difference between the two nearest (dark along the
/// borders between cells), or one grey per point.
///
/// The pattern generators draw squares `size` of the shorter side each, antialiased over each
/// pixel. `checkerboard` alternates `color_a` and `color_b`, with `color_a` below and right of
/// the pattern's origin. `grid` draws lines `line_width` of the shorter side wide in `color`,
/// centred on the squares' borders, over `background`.
#[must_use]
pub fn builtin_generator_definitions() -> Vec<EffectDef> {
    builtin_generator_groups()
        .into_iter()
        .flat_map(|(_, definitions)| definitions)
        .collect()
}

pub(crate) fn builtin_generator_groups() -> Vec<(&'static str, Vec<EffectDef>)> {
    vec![
        ("Noise", generators::noise_definitions()),
        ("Patterns", generators::pattern_definitions()),
    ]
}

/// Returns the data-only definition of the built-in chroma-key effect.
///
/// `key_color` is compared against straight sRGB-encoded color, as a color picker shows the
/// screen. With `distance_mode` `rgb`, pixels within `threshold` are removed, a `softness` band
/// is partly transparent and `spill_suppression` desaturates it; `chroma` compares only chroma,
/// so the key survives shadows.
#[must_use]
pub fn chroma_key_definition() -> EffectDef {
    EffectDef {
        id: CHROMA_KEY_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: vec![
            color("key_color", [0.0, 1.0, 0.0, 1.0]),
            float("threshold", 0.35, 0.0, 3.0_f32.sqrt()),
            float("softness", 0.1, f32::EPSILON, 1.0),
            float("spill_suppression", 0.2, 0.0, 1.0),
            choice("distance_mode", 0, &["rgb", "chroma"]),
        ],
        resources: Vec::new(),
        wgsl_body: effect_body(CHROMA_KEY_BODY),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

/// Returns the data-only definition of the built-in Gaussian blur.
///
/// Standard deviation is half the `radius`, a fraction of the shorter side. The graph draws it
/// as separable passes ([`crate::RenderGraph::add_effect`]); its own body is never drawn.
#[must_use]
pub fn gaussian_blur_definition() -> EffectDef {
    EffectDef {
        id: GAUSSIAN_BLUR_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: vec![float_step("radius", 0.012, 0.0, 1.0, 0.001).describe(
            "Twice the standard deviation of the blur, as a fraction of the picture's shorter \
             side; 0 leaves the picture as it is.",
        )],
        resources: Vec::new(),
        wgsl_body: effect_body(EXPANDED_EFFECT),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: Some(
            "Blurs the picture with a Gaussian of the same width in every direction.".into(),
        ),
    }
}

pub(crate) fn gaussian_blur_pass_definition() -> EffectDef {
    EffectDef {
        id: GAUSSIAN_BLUR_PASS_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: vec![
            vec2("step", [0.0, 0.0]),
            float_step(
                "sigma",
                1.0,
                0.0,
                crate::gaussian_blur::MAX_PASS_SIGMA_TAPS,
                0.001,
            ),
        ],
        resources: Vec::new(),
        wgsl_body: effect_body(GAUSSIAN_BLUR),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

/// Returns the data-only definition of the built-in glow.
///
/// Straight color above `threshold` is blurred with `radius` and added back scaled by
/// `intensity`. Drawn as internal passes; its own body is never drawn.
#[must_use]
pub fn glow_definition() -> EffectDef {
    EffectDef {
        id: GLOW_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: vec![
            float("threshold", 0.6, 0.0, 1.0),
            float("intensity", 0.8, 0.0, 3.0),
            float("radius", 0.012, 0.0, 0.06),
        ],
        resources: Vec::new(),
        wgsl_body: effect_body(EXPANDED_EFFECT),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

fn glow_threshold_definition() -> EffectDef {
    EffectDef {
        id: GLOW_THRESHOLD_ID.into(),
        ..simple_effect(
            "glow-threshold",
            GLOW_THRESHOLD,
            vec![float("threshold", 0.6, 0.0, 1.0)],
        )
    }
}

// Two inputs make it a transition to the registry; drawn at progress 0.5, which it ignores.
fn glow_combine_definition() -> EffectDef {
    EffectDef {
        id: GLOW_COMBINE_ID.into(),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params: vec![float("intensity", 0.8, 0.0, 3.0)],
        resources: Vec::new(),
        wgsl_body: effect_body(GLOW_COMBINE),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

fn unsharp_combine_definition() -> EffectDef {
    EffectDef {
        id: UNSHARP_COMBINE_ID.into(),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params: vec![
            float("amount", 1.0, 0.0, 5.0),
            float("threshold", 0.0, 0.0, 1.0),
        ],
        resources: Vec::new(),
        wgsl_body: effect_body(UNSHARP_COMBINE),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

fn focus_combine_definition() -> EffectDef {
    EffectDef {
        id: FOCUS_COMBINE_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: vec![
            InputSpec {
                name: "soft".into(),
            },
            InputSpec {
                name: "blurred".into(),
            },
        ],
        params: vec![
            float("position", 0.5, 0.0, 1.0),
            degrees("angle", 0.0, -90.0, 90.0),
            float("focus", 0.15, 0.0, 1.0),
            float_step("falloff", 0.25, 0.001, 1.0, 0.005),
        ],
        resources: Vec::new(),
        wgsl_body: effect_body(FOCUS_COMBINE),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

fn shadow_offset_definition() -> EffectDef {
    EffectDef {
        id: SHADOW_OFFSET_ID.into(),
        ..simple_effect(
            "shadow-offset",
            SHADOW_OFFSET,
            vec![
                vec2("offset", [0.0, 0.0]),
                color("color", [0.0, 0.0, 0.0, 1.0]),
                float("opacity", 0.6, 0.0, 1.0),
            ],
        )
    }
}

fn shadow_combine_definition() -> EffectDef {
    EffectDef {
        id: SHADOW_COMBINE_ID.into(),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params: vec![boolean("shadow_only", false)],
        resources: Vec::new(),
        wgsl_body: effect_body(SHADOW_COMBINE),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

/// Returns the data-only definition of the resource-backed 3D LUT effect.
#[must_use]
pub fn lut_3d_definition() -> EffectDef {
    EffectDef {
        id: LUT_3D_ID.into(),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params: vec![float("strength", 1.0, 0.0, 1.0)],
        resources: vec![ResourceSpec {
            name: "lut".into(),
            kind: EffectResourceKind::Lut3d,
        }],
        wgsl_body: effect_body(LUT_3D_BODY),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

/// The passes the engine inserts itself, hidden from the effect catalog.
pub(crate) fn internal_effect_definitions() -> Vec<EffectDef> {
    let mut definitions = vec![
        gaussian_blur_pass_definition(),
        glow_threshold_definition(),
        glow_combine_definition(),
        shadow_offset_definition(),
        shadow_combine_definition(),
        unsharp_combine_definition(),
        focus_combine_definition(),
        crate::masking::track_matte_definition(),
        crate::generator::generator_definition(),
    ];
    definitions.extend(crate::masking::mask_combine_definitions());
    definitions.extend(crate::masking::key_mix_definitions());
    definitions
}

impl Renderer {
    fn register_builtin_definition(
        &mut self,
        definition: EffectDef,
    ) -> Result<EffectId, ShaderDiagnostics> {
        let id = self.register_lazily(definition)?;
        self.effects_mut().mark_builtin(id.clone());
        Ok(id)
    }

    /// Registers the full built-in catalog; pipelines are made on first draw or [`Self::warmup`].
    /// Built-ins cannot be removed through the host-effect methods.
    ///
    /// # Errors
    /// Returns diagnostics from the first definition that fails.
    pub fn register_builtins(&mut self) -> Result<Vec<EffectId>, ShaderDiagnostics> {
        for definition in internal_effect_definitions() {
            let internal = self.register_builtin_definition(definition)?;
            self.effects_mut().mark_internal(internal);
        }
        let mut definitions = builtin_effect_definitions();
        definitions.extend(builtin_transition_definitions());
        definitions.extend(builtin_generator_definitions());
        let mut ids = Vec::with_capacity(definitions.len());
        for definition in definitions {
            ids.push(self.register_builtin_definition(definition)?);
        }
        Ok(ids)
    }

    /// Registers the built-in chroma-key effect.
    ///
    /// # Errors
    /// Returns schema diagnostics when registration fails.
    pub fn register_builtin_chroma_key(&mut self) -> Result<EffectId, ShaderDiagnostics> {
        self.register_builtin_definition(chroma_key_definition())
    }

    /// Registers the public Gaussian blur and its internal pass.
    ///
    /// # Errors
    /// Returns schema diagnostics when registration fails.
    pub fn register_builtin_gaussian_blur(&mut self) -> Result<EffectId, ShaderDiagnostics> {
        let internal = self.register_builtin_definition(gaussian_blur_pass_definition())?;
        self.effects_mut().mark_internal(internal);
        self.register_builtin_definition(gaussian_blur_definition())
    }

    /// Registers the built-in 3D LUT effect.
    ///
    /// # Errors
    /// Returns schema diagnostics when registration fails.
    pub fn register_builtin_lut_3d(&mut self) -> Result<EffectId, ShaderDiagnostics> {
        self.register_builtin_definition(lut_3d_definition())
    }

    /// Registers all built-in transition definitions.
    ///
    /// # Errors
    /// Diagnostics from the first failure; earlier definitions stay registered.
    pub fn register_builtin_transitions(&mut self) -> Result<Vec<EffectId>, ShaderDiagnostics> {
        let definitions = builtin_transition_definitions();
        let mut ids = Vec::with_capacity(definitions.len());
        for definition in definitions {
            ids.push(self.register_builtin_definition(definition)?);
        }
        Ok(ids)
    }
}

impl EffectDef {
    pub(crate) fn describe(mut self, text: &str) -> Self {
        self.description = Some(text.into());
        self
    }
}

impl ParamSpec {
    pub(crate) fn describe(mut self, text: &str) -> Self {
        self.description = Some(text.into());
        self
    }
}

pub(crate) fn effect_body(body: &str) -> String {
    format!("{EFFECT_HELPERS}\n{body}")
}

/// A public effect Alpha2 wrote, `alpha2.effect.<name>`.
pub(crate) fn simple_effect(name: &str, body: &str, params: Vec<ParamSpec>) -> EffectDef {
    EffectDef {
        id: format!("alpha2.effect.{name}"),
        version: 1,
        kind: EffectKind::Effect,
        inputs: Vec::new(),
        params,
        resources: Vec::new(),
        wgsl_body: effect_body(body),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

/// A port of gl-transitions file `source` by `author`, `alpha2.transition.<name>`.
pub(crate) fn transition(
    name: &str,
    body: &str,
    source: &str,
    author: &str,
    params: Vec<ParamSpec>,
) -> EffectDef {
    EffectDef {
        id: format!("alpha2.transition.{name}"),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params,
        resources: Vec::new(),
        wgsl_body: format!("{TRANSITION_HELPERS}\n{GL_TRANSITION_ENTRY}\n{body}"),
        tier_min: CapabilityTier::TierB,
        license: Some(format!(
            "MIT; Author: {author}; Source: {GL_TRANSITIONS_BASE}{source}"
        )),
        description: None,
    }
}

/// A transition Alpha2 wrote, `alpha2.transition.<name>`; its body defines `transition` over
/// top-left uv.
pub(crate) fn original_transition(name: &str, body: &str, params: Vec<ParamSpec>) -> EffectDef {
    EffectDef {
        id: format!("alpha2.transition.{name}"),
        version: 1,
        kind: EffectKind::Transition,
        inputs: Vec::new(),
        params,
        resources: Vec::new(),
        wgsl_body: format!("{TRANSITION_HELPERS}\n{body}"),
        tier_min: CapabilityTier::TierB,
        license: Some(ALPHA2_EFFECT_LICENSE.into()),
        description: None,
    }
}

pub(crate) fn float(name: &str, default: f32, min: f32, max: f32) -> ParamSpec {
    let span = max - min;
    let step = if span > 50.0 {
        1.0
    } else if span <= 0.1 {
        0.001
    } else {
        0.01
    };
    float_step(name, default, min, max, step)
}

pub(crate) fn float_step(name: &str, default: f32, min: f32, max: f32, step: f32) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Float,
        default: ParamValue::Float(default),
        min: Some(min),
        max: Some(max),
        step: Some(step),
        unit: ParamUnit::Normalized,
        enum_values: Vec::new(),
        description: None,
    }
}

pub(crate) fn degrees(name: &str, default: f32, min: f32, max: f32) -> ParamSpec {
    ParamSpec {
        unit: ParamUnit::Degrees,
        step: Some(1.0),
        ..float(name, default, min, max)
    }
}

pub(crate) fn vec2(name: &str, default: [f32; 2]) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Vec2,
        default: ParamValue::Vec2(default),
        min: None,
        max: None,
        step: None,
        unit: ParamUnit::Normalized,
        enum_values: Vec::new(),
        description: None,
    }
}

pub(crate) fn vec2_range(
    name: &str,
    default: [f32; 2],
    min: f32,
    max: f32,
    step: f32,
) -> ParamSpec {
    ParamSpec {
        min: Some(min),
        max: Some(max),
        step: Some(step),
        ..vec2(name, default)
    }
}

pub(crate) fn color(name: &str, default: [f32; 4]) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Color,
        default: ParamValue::Color(default),
        min: None,
        max: None,
        step: None,
        unit: ParamUnit::Color,
        enum_values: Vec::new(),
        description: None,
    }
}

/// Four independent progress thresholds, one per channel, in `0..=1`.
pub(crate) fn thresholds(name: &str, default: [f32; 4]) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Vec4,
        default: ParamValue::Vec4(default),
        min: Some(0.0),
        max: Some(1.0),
        step: Some(0.01),
        unit: ParamUnit::Normalized,
        enum_values: Vec::new(),
        description: None,
    }
}

pub(crate) fn choice(name: &str, default: u32, values: &[&str]) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Enum,
        default: ParamValue::Enum(default),
        min: None,
        max: None,
        step: None,
        unit: ParamUnit::Enum,
        enum_values: values.iter().map(|value| (*value).into()).collect(),
        description: None,
    }
}

pub(crate) fn boolean(name: &str, default: bool) -> ParamSpec {
    ParamSpec {
        name: name.into(),
        param_type: ParamType::Bool,
        default: ParamValue::Bool(default),
        min: None,
        max: None,
        step: None,
        unit: ParamUnit::Bool,
        enum_values: Vec::new(),
        description: None,
    }
}
