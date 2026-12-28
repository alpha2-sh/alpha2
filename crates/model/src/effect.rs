use std::collections::BTreeMap;

use crate::{Animated, EffectResourceId, Interpolation};

use serde::{Deserialize, Serialize};

/// Blend mode, from W3C Compositing and Blending Level 1 (CSS `mix-blend-mode`) with the
/// specification's formulas, plus `plus-lighter` from Level 2.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ClipBlendMode {
    /// Preserve source color and apply source-over coverage.
    #[default]
    Normal,
    /// Multiply source and backdrop components.
    Multiply,
    /// Inverse-multiply source and backdrop components.
    Screen,
    /// Multiply dark backdrop regions and screen light regions.
    Overlay,
    /// The darker of source and backdrop, per channel.
    Darken,
    /// The lighter of source and backdrop, per channel.
    Lighten,
    /// Brighten the backdrop to reflect the source.
    ColorDodge,
    /// Darken the backdrop to reflect the source.
    ColorBurn,
    /// Multiply or screen, depending on the source.
    HardLight,
    /// Darken or lighten, depending on the source: a diffused hard light.
    SoftLight,
    /// The absolute difference of source and backdrop.
    Difference,
    /// Like difference, with lower contrast.
    Exclusion,
    /// The source's hue with the backdrop's saturation and luminosity.
    Hue,
    /// The source's saturation with the backdrop's hue and luminosity.
    Saturation,
    /// The source's hue and saturation with the backdrop's luminosity.
    Color,
    /// The source's luminosity with the backdrop's hue and saturation.
    Luminosity,
    /// Source and backdrop added, premultiplied color and alpha each clamped to 1 (Add or Linear
    /// Dodge in design tools). It replaces source-over rather than blending inside it.
    PlusLighter,
}

/// Serializable value supplied to one runtime effect parameter.
#[derive(Copy, Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum EffectValue {
    /// One finite scalar.
    Float(
        /// The scalar.
        f32,
    ),
    /// Two finite components, normally in normalized coordinates.
    Vec2(
        /// The components, `[x, y]`.
        [f32; 2],
    ),
    /// Four finite components that are not a color, such as per-channel thresholds; they
    /// keyframe component by component.
    Vec4(
        /// The four components.
        [f32; 4],
    ),
    /// Straight (not premultiplied), sRGB-encoded RGBA in `0..=1`, as a color picker shows it.
    Color(
        /// Red, green, blue and alpha.
        [f32; 4],
    ),
    /// Index into an effect definition's enum choices.
    Enum(
        /// The choice's index, from 0.
        u32,
    ),
    /// Boolean toggle.
    Bool(
        /// Whether the toggle is on.
        bool,
    ),
}

impl EffectValue {
    /// Whether keyframes of this type interpolate. `Enum` and `Bool` keyframes only hold.
    #[must_use]
    pub const fn interpolates(&self) -> bool {
        matches!(
            self,
            Self::Float(_) | Self::Vec2(_) | Self::Vec4(_) | Self::Color(_)
        )
    }

    /// Whether `other` is the same type of value.
    #[must_use]
    pub fn same_type(&self, other: &Self) -> bool {
        core::mem::discriminant(self) == core::mem::discriminant(other)
    }

    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Float(value) => value.is_finite(),
            Self::Vec2(values) => values.iter().all(|value| value.is_finite()),
            Self::Vec4(values) => values.iter().all(|value| value.is_finite()),
            Self::Color(values) => values
                .iter()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value)),
            Self::Enum(_) | Self::Bool(_) => true,
        }
    }
}

/// One versioned effect invocation: a composition's effect or transition node, a timeline
/// transition, or an effect generator.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ClipEffect {
    /// Stable effect definition identifier. Ids under `alpha2.` name built-ins
    /// (`schema/effects.v1.json`): validation checks such an invocation's version, kind,
    /// parameters, inputs and resources against its definition. At most 256 bytes.
    pub id: String,
    /// Exact effect definition version required by the project.
    pub version: u32,
    /// Named parameter values, constant or keyframed. Omitted entries use definition defaults.
    /// A name has at most 256 bytes.
    ///
    /// Keyframe times are composition times in a composition node, timeline times in a
    /// timeline transition and picture times in a generator, whose parameters take no data. A
    /// parameter's keyframes share one value type, and `enum` and `bool` keyframes only hold.
    /// Interpolated overshoot is clamped to the parameter's range; an authored value outside it
    /// is an error.
    #[serde(default)]
    pub params: BTreeMap<String, Animated<EffectValue>>,
    /// Named external resources matched against the effect definition. A name has at most 256
    /// bytes.
    #[serde(default)]
    pub resources: BTreeMap<String, EffectResourceId>,
}

impl ClipEffect {
    pub(crate) fn is_valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= crate::MAX_ID_BYTES
            && self.version > 0
            && self
                .params
                .iter()
                .all(|(name, value)| valid_binding_name(name) && valid_param(value))
            && self
                .resources
                .iter()
                .all(|(name, id)| valid_binding_name(name) && !id.as_str().is_empty())
    }
}

/// Whether `name` can name a parameter, resource or named input: an ASCII letter or `_`,
/// then letters, digits or `_`, at most [`crate::MAX_ID_BYTES`] of them.
pub(crate) fn valid_binding_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && name.len() <= crate::MAX_ID_BYTES
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub(crate) fn valid_param(animation: &Animated<EffectValue>) -> bool {
    match animation {
        Animated::Data(_) => true,
        Animated::Split { channels } => {
            matches!(channels.len(), 2 | 4)
                && crate::animation::valid_channels(channels, 2..=4, |_| true)
        }
        Animated::Constant { value } => value.is_valid(),
        Animated::Keyframes {
            keyframes,
            before,
            after,
        } => {
            let Some(first) = keyframes.first() else {
                return false;
            };
            crate::animation::valid_keyframes(keyframes, *before, *after)
                && keyframes.iter().all(|keyframe| {
                    keyframe.value.is_valid()
                        && keyframe.value.same_type(&first.value)
                        && (first.value.interpolates()
                            || keyframe.interpolation == Interpolation::Hold)
                })
        }
    }
}
