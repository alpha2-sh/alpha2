//! Sources the engine draws itself: fills, gradients, shapes, and text.

use crate::{
    ClipEffect, GeneratorIssue, LayoutNode, MAX_TEXT_CONTENT_BYTES, MAX_TEXT_GENERATOR_FONT_SIZE,
    ShapeItem, TextStyle, Vec2, tagged,
};
use serde::{Deserialize, Serialize};

/// Most stops in one gradient.
pub const MAX_GRADIENT_STOPS: usize = 16;

/// A straight (not premultiplied), sRGB-encoded color with alpha, each component in `0..=1`.
///
/// Read from the object or CSS hex (`"#rgb"`, `"#rgba"`, `"#rrggbb"`, `"#rrggbbaa"`, any
/// case). Always written back as the object, since components need not be multiples of 1/255.
#[derive(Copy, Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(rename = "Rgba", transform = crate::schema::with_hex_form)
)]
#[serde(remote = "Self", deny_unknown_fields)]
pub struct Rgba {
    /// Red component.
    pub red: f32,
    /// Green component.
    pub green: f32,
    /// Blue component.
    pub blue: f32,
    /// Coverage.
    pub alpha: f32,
}

impl Rgba {
    /// Creates a color from sRGB-encoded components and alpha.
    #[must_use]
    pub const fn new(red: f32, green: f32, blue: f32, alpha: f32) -> Self {
        Self {
            red,
            green,
            blue,
            alpha,
        }
    }

    pub(crate) fn is_valid(self) -> bool {
        [self.red, self.green, self.blue, self.alpha]
            .iter()
            .all(|value| (0.0..=1.0).contains(value))
    }

    /// The color a CSS hex string names, if it is one.
    #[must_use]
    pub fn from_hex(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?.as_bytes();
        let nibble = |index: usize| char::from(digits[index]).to_digit(16);
        let component = |value: u32| u8::try_from(value).ok().map(|byte| f32::from(byte) / 255.0);
        let channels = match digits.len() {
            3 | 4 => (0..digits.len())
                .map(|index| component(nibble(index)? * 17))
                .collect::<Option<Vec<_>>>()?,
            6 | 8 => (0..digits.len() / 2)
                .map(|index| component(nibble(index * 2)? * 16 + nibble(index * 2 + 1)?))
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        Some(Self::new(
            channels[0],
            channels[1],
            channels[2],
            channels.get(3).copied().unwrap_or(1.0),
        ))
    }
}

/// Reads a hex string or the object.
struct RgbaVisitor;

impl<'de> serde::de::Visitor<'de> for RgbaVisitor {
    type Value = Rgba;

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a color: the {red, green, blue, alpha} object or a CSS hex string")
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Rgba, E> {
        Rgba::from_hex(value).ok_or_else(|| {
            E::custom(format!(
                "invalid color \"{value}\": write #rgb, #rgba, #rrggbb, or #rrggbbaa"
            ))
        })
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Rgba, A::Error> {
        Rgba::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(RgbaVisitor)
    }
}

impl Serialize for Rgba {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

/// The picture of a generated source.
///
/// A generated picture has the canvas's size and aspect. Positions are normalized, `(0, 0)`
/// top-left to `(1, 1)` bottom-right, and lengths are fractions of the shorter side, so the
/// picture is the same at any render resolution. A fill never changes over time; text
/// changes only through its style's animators; shapes, layouts and effects may change.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "Generator"))]
#[serde(
    remote = "Self",
    tag = "type",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Generator {
    /// Paint over the whole picture.
    Fill {
        /// What covers the picture.
        paint: Paint,
    },
    /// Shapes drawn from an ordered content tree, as an After Effects or Lottie shape layer draws
    /// them. Every value in the tree may be keyframed in picture time.
    Shapes {
        /// The content tree, front first. See [`ShapeItem`].
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_SHAPE_ITEMS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_SHAPE_ITEMS)))]
        items: Vec<ShapeItem>,
    },
    /// Text on a transparent picture, laid out and placed by its style as caption cues are, and
    /// drawn with the host's registered fonts.
    Text {
        /// The text, a string or runs; `\n` starts a line. Non-empty, at most
        /// [`MAX_TEXT_CONTENT_BYTES`] bytes. Run times are picture time.
        text: crate::TextContent,
        /// How it looks and where it lies. The font size is at most
        /// [`MAX_TEXT_GENERATOR_FONT_SIZE`].
        #[serde(default)]
        style: Box<TextStyle>,
    },
    /// Boxes laid out by CSS flexbox around their text and shapes, with the engine's fonts. Any
    /// value in the tree may be keyframed in picture time. See [`LayoutNode`].
    Layout {
        /// The root box: the whole picture.
        root: Box<LayoutNode>,
    },
    /// A generator effect drawn over the whole picture: a built-in generator of
    /// `schema/effects.v1.json` or one the host registers.
    Effect {
        /// The versioned generator and its parameters, which may be keyframed in picture time
        /// and take no data.
        effect: ClipEffect,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShapesFields {
    #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_SHAPE_ITEMS }>")]
    items: Vec<ShapeItem>,
}

impl<'de> tagged::Tagged<'de> for Generator {
    const TAG: &'static str = "type";

    fn read_fields<A: serde::de::MapAccess<'de>>(
        variant: &str,
        fields: &mut A,
    ) -> Option<Result<Self, A::Error>> {
        (variant == "shapes")
            .then(|| tagged::fields(fields).map(|ShapesFields { items }| Self::Shapes { items }))
    }

    fn read_buffered<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::deserialize(deserializer)
    }
}

impl<'de> Deserialize<'de> for Generator {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        tagged::read(deserializer)
    }
}

impl Serialize for Generator {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

/// A color or gradient.
///
/// Gradients interpolate premultiplied stops in linear light, so a gradient between two colors
/// passes through their physical mix and a stop fading to transparent does not darken its
/// neighbor. A bare color is read as a solid paint; paints are written back tagged.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(rename = "Paint", transform = crate::schema::with_color_form)
)]
#[serde(
    remote = "Self",
    tag = "type",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Paint {
    /// One color.
    Solid {
        /// The color.
        color: Rgba,
    },
    /// Colors along the line from `start` to `end`, constant across it.
    LinearGradient {
        /// Where offset 0 lies.
        start: Vec2,
        /// Where offset 1 lies. Distinct from `start`.
        end: Vec2,
        /// Two to [`MAX_GRADIENT_STOPS`] stops.
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_GRADIENT_STOPS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_GRADIENT_STOPS)))]
        stops: Vec<GradientStop>,
        /// What lies beyond the first and last offsets.
        #[serde(default)]
        spread: Spread,
    },
    /// Colors along the radius of a circle.
    RadialGradient {
        /// Where offset 0 lies.
        center: Vec2,
        /// The distance of offset 1 from the center, as a fraction of the picture's shorter side.
        /// Positive.
        radius: f32,
        /// Two to [`MAX_GRADIENT_STOPS`] stops.
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_GRADIENT_STOPS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_GRADIENT_STOPS)))]
        stops: Vec<GradientStop>,
        /// What lies beyond the first and last offsets.
        #[serde(default)]
        spread: Spread,
    },
    /// Colors around a point: offsets 0 to 1 are one clockwise turn.
    ConicGradient {
        /// The point the gradient turns around.
        center: Vec2,
        /// Where offset 0 lies, in degrees clockwise from straight up.
        #[serde(default)]
        angle_degrees: f32,
        /// Two to [`MAX_GRADIENT_STOPS`] stops.
        #[serde(deserialize_with = "crate::bounded::seq::<_, _, { crate::MAX_GRADIENT_STOPS }>")]
        #[cfg_attr(feature = "schema", schemars(length(max = crate::MAX_GRADIENT_STOPS)))]
        stops: Vec<GradientStop>,
    },
}

impl<'de> Deserialize<'de> for Paint {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        // Only the presence of a tag tells the two forms apart.
        let value = crate::bounded::unique_value(deserializer)?;
        if value.get("type").is_some() {
            Self::deserialize(value).map_err(D::Error::custom)
        } else {
            <Rgba as Deserialize>::deserialize(value)
                .map(|color| Self::Solid { color })
                .map_err(D::Error::custom)
        }
    }
}

impl Serialize for Paint {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

/// One color of a gradient.
#[derive(Copy, Clone, Debug, Deserialize, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GradientStop {
    /// Position along the gradient, in `0..=1`, not before the previous stop.
    pub offset: f32,
    /// Color at that position.
    pub color: Rgba,
}

/// What a linear or radial gradient shows outside its first and last stops.
#[derive(Copy, Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Spread {
    /// The end colors continue.
    #[default]
    Pad,
    /// The gradient starts again.
    Repeat,
    /// The gradient runs back and forth.
    Reflect,
}

impl Generator {
    /// Whether this is a fill whose paint is opaque everywhere, which covers the whole frame.
    #[must_use]
    pub fn is_opaque_fill(&self) -> bool {
        let Self::Fill { paint } = self else {
            return false;
        };
        match paint {
            Paint::Solid { color } => color.alpha >= 1.0,
            Paint::LinearGradient { stops, .. }
            | Paint::RadialGradient { stops, .. }
            | Paint::ConicGradient { stops, .. } => {
                stops.iter().all(|stop| stop.color.alpha >= 1.0)
            }
        }
    }

    /// The names of the generator node inputs a layout's image boxes show.
    #[must_use]
    pub fn image_inputs(&self) -> std::collections::BTreeSet<&str> {
        let mut names = std::collections::BTreeSet::new();
        if let Self::Layout { root } = self {
            root.for_each_image(|_, image| {
                names.insert(image.input.as_str());
            });
        }
        names
    }

    pub(crate) fn for_each_font_family(&self, found: &mut impl FnMut(&str)) {
        match self {
            Self::Text { text, style } => text
                .font_families(style.font_family.as_deref())
                .for_each(found),
            Self::Layout { root } => root.for_each_font_family(None, found),
            Self::Fill { .. } | Self::Shapes { .. } | Self::Effect { .. } => {}
        }
    }

    pub(crate) fn check_image_inputs(
        &self,
        inputs: Option<&std::collections::BTreeMap<String, Option<crate::NodeId>>>,
    ) -> Result<(), GeneratorIssue> {
        let Self::Layout { root } = self else {
            return Ok(());
        };
        let mut found = None;
        root.for_each_image(|at, image| {
            if found.is_some() {
                return;
            }
            found = match inputs {
                None => Some(crate::LayoutIssue::new(
                    format!("{at}.image"),
                    crate::LayoutProblem::ImageWithoutInputs,
                )),
                Some(inputs) if !inputs.contains_key(&image.input) => {
                    Some(crate::LayoutIssue::new(
                        format!("{at}.image.input"),
                        crate::LayoutProblem::UnknownImageInput,
                    ))
                }
                Some(_) => None,
            };
        });
        found.map_or(Ok(()), |issue| Err(GeneratorIssue::Layout(issue)))
    }

    /// Whether every field is in range, as a project needs it to be.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }

    /// Checks every field. A shapes or layout generator's problem names where in its tree it
    /// lies, and an effect under [`crate::BUILTIN_EFFECT_PREFIX`] is checked against its built-in
    /// generator. A layout's pixel font sizes are checked only by [`Self::validate_on`], which
    /// knows the canvas.
    ///
    /// # Errors
    /// Returns the first problem, if any.
    pub fn validate(&self) -> Result<(), GeneratorIssue> {
        self.validate_canvas(None)
    }

    /// [`Self::validate`] for a generator drawn on a `width` by `height` canvas, which a layout's
    /// pixel lengths refer to.
    ///
    /// # Errors
    /// Returns the first problem, if any.
    pub fn validate_on(&self, width: u32, height: u32) -> Result<(), GeneratorIssue> {
        self.validate_canvas(Some((width, height)))
    }

    fn validate_canvas(&self, canvas: Option<(u32, u32)>) -> Result<(), GeneratorIssue> {
        let valid = match self {
            Self::Fill { paint } => paint.is_valid(),
            Self::Shapes { items } => {
                return crate::shapes::validate_shape_items(items).map_err(GeneratorIssue::Shape);
            }
            Self::Layout { root } => return crate::layout::validate_layout(root, canvas),
            Self::Effect { effect } => {
                if !effect.is_valid() {
                    return Err(GeneratorIssue::Invalid);
                }
                return crate::effect_spec::check_builtin(
                    effect,
                    crate::EffectKind::Generator,
                    None,
                )
                .map_err(|problem| GeneratorIssue::Effect {
                    id: effect.id.clone(),
                    problem,
                });
            }
            Self::Text { text, style } => {
                if !(text.is_valid(MAX_TEXT_CONTENT_BYTES)
                    && style.is_valid(MAX_TEXT_GENERATOR_FONT_SIZE))
                {
                    return Err(GeneratorIssue::Invalid);
                }
                return match text.invalid_run_style(crate::text_animation::FontSelection::of(style))
                {
                    Some(run) => Err(GeneratorIssue::TextRun { run }),
                    None => Ok(()),
                };
            }
        };
        valid.then_some(()).ok_or(GeneratorIssue::Invalid)
    }
}

impl Paint {
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::Solid { color } => color.is_valid(),
            Self::LinearGradient {
                start, end, stops, ..
            } => finite(*start) && finite(*end) && start != end && valid_stops(stops),
            Self::RadialGradient {
                center,
                radius,
                stops,
                ..
            } => finite(*center) && radius.is_finite() && *radius > 0.0 && valid_stops(stops),
            Self::ConicGradient {
                center,
                angle_degrees,
                stops,
            } => finite(*center) && angle_degrees.is_finite() && valid_stops(stops),
        }
    }
}

fn finite(value: Vec2) -> bool {
    value.x.is_finite() && value.y.is_finite()
}

fn valid_stops(stops: &[GradientStop]) -> bool {
    (2..=MAX_GRADIENT_STOPS).contains(&stops.len())
        && stops
            .iter()
            .all(|stop| (0.0..=1.0).contains(&stop.offset) && stop.color.is_valid())
        && stops
            .windows(2)
            .all(|pair| pair[0].offset <= pair[1].offset)
}
