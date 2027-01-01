use std::collections::BTreeMap;

use alpha2_model::{EffectValue, LAYOUT_CONTENT_FIELDS, Rgba};

use crate::ComposeError;
use crate::compile::Context;
use crate::spec::{
    Align, Anim, BoxChild, BoxNode, ConicPaint, EffectUse, Fit, Geometry, Gradient, Group,
    LengthToken, LinearPaint, Node, PaintChoice, RadialPaint, Shape, Size, SolidColor, Stop,
    ThemeColor, ThemeLength, ThemeToken,
};

use super::anim::map_anim;
use super::{
    AnimPrim, BoxContent, BoxKid, BoxTree, Content, EffectPrim, GeneratorContent, GeometryPrim,
    GroupPrim, PaintPrim, Prim, ShapeContent, StackPrim, StrokePrim, TransformPrim, TrimPrim,
    Visual, inset_sides,
};

fn is_sized_by_its_place(visual: &Visual) -> bool {
    matches!(&visual.content, Content::Shape(shape) if shape.has_circle())
}

fn set_by_the_box(field: &str) -> bool {
    LAYOUT_CONTENT_FIELDS.contains(&field) || ["position", "inset", "type"].contains(&field)
}

fn own_field_for(node: &Node, item_field: &str) -> Option<&'static str> {
    let (own, written) = match (node, item_field) {
        (Node::Text(text), "font_size") => ("font_size", text.font_size.is_some()),
        (Node::Text(text), "font_family") => ("font_family", text.font_family.is_some()),
        (Node::Text(text), "fill") => ("color", text.color.is_some()),
        (Node::Text(text), "text_align") => ("align", text.align.is_some()),
        (Node::Text(text), "strokes") => ("strokes", !text.strokes.is_empty()),
        (Node::Text(text), "shadows") => ("shadows", !text.shadows.is_empty()),
        (Node::Text(text), "line_clamp") => ("max_lines", text.max_lines.is_some()),
        (Node::Text(text), "font_size_fit") => ("fit", text.fit.is_some()),
        (Node::Text(text), "text_animators") => ("reveal", text.reveal.is_some()),
        (Node::Text(text), "background") => ("background", text.background.is_some()),
        (Node::Color(fill), "background") => ("color", fill.color.is_some()),
        (Node::Box(inner), "background") => ("background", inner.background.is_some()),
        (Node::Box(inner), "border") => ("border", inner.border.is_some()),
        _ => return None,
    };
    written.then_some(own)
}

fn instead_of_item_field(field: &str) -> Option<&'static str> {
    Some(match field {
        "opacity" => "use the node's own `opacity`, or put it in a `group`",
        "translate" | "scale" | "rotation_degrees" | "blend_mode" => "put it in a `group`",
        "clip_path" => "put it in a `mask`",
        "background" | "border" | "padding" | "overflow" => "put it in a box of its own",
        "align_content"
        | "align_items"
        | "column_gap"
        | "display"
        | "flex_direction"
        | "flex_wrap"
        | "gap"
        | "grid_auto_columns"
        | "grid_auto_flow"
        | "grid_auto_rows"
        | "grid_template_columns"
        | "grid_template_rows"
        | "justify_content"
        | "justify_items"
        | "row_gap" => "it arranges a box's children",
        "embolden"
        | "fill"
        | "font_family"
        | "font_size"
        | "font_size_fit"
        | "font_synthesis_weight"
        | "font_weight"
        | "letter_spacing"
        | "line_clamp"
        | "line_height"
        | "shadows"
        | "strokes"
        | "text_align"
        | "text_animator_grouping"
        | "text_animator_pivot"
        | "text_animators" => "it is for text",
        _ => return None,
    })
}

impl Context<'_> {
    pub(super) fn lower_group(&mut self, group: &Group, path: &str) -> Result<Prim, ComposeError> {
        let opacity = group
            .opacity
            .as_ref()
            .map(|opacity| {
                Self::anim(&format!("{path}.opacity"), opacity, |value| {
                    (0.0..=1.0).contains(value)
                })
            })
            .transpose()?;
        let transform = group.transform.clone().unwrap_or_default();
        let at = format!("{path}.transform");
        let transform = TransformPrim {
            position: transform
                .position
                .as_ref()
                .map(|position| {
                    Self::anim(&format!("{at}.position"), position, |value| {
                        value.iter().all(|part| part.is_finite())
                    })
                })
                .transpose()?,
            scale: transform
                .scale
                .as_ref()
                .map(|scale| {
                    Self::anim(&format!("{at}.scale"), scale, |value| {
                        value.is_finite() && *value > 0.0
                    })
                })
                .transpose()?,
            rotation: transform
                .rotation
                .as_ref()
                .map(|rotation| {
                    Self::anim(&format!("{at}.rotation"), rotation, |value| {
                        value.is_finite()
                    })
                })
                .transpose()?,
            anchor: match transform.anchor {
                Some(anchor) if anchor.iter().all(|part| part.is_finite()) => anchor,
                Some(_) => return Err(Self::error(&format!("{at}.anchor"), "an anchor is finite")),
                None => [0.5, 0.5],
            },
            motion_blur: transform.motion_blur,
        };
        let effects = group
            .effects
            .iter()
            .enumerate()
            .map(|(index, effect)| self.lower_effect(effect, &format!("{path}.effects[{index}]")))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Prim::Group(Box::new(GroupPrim {
            stack: StackPrim {
                head: Self::head(path, group.id.as_ref(), group.at, group.duration)?,
                children: self.lower_children(&group.children, &format!("{path}.children"))?,
                inset: inset_sides(group.inset),
                grid: None,
            },
            opacity,
            blend: group.blend.unwrap_or_default(),
            effects,
            transform,
        })))
    }

    pub(super) fn lower_shape(&mut self, shape: &Shape, path: &str) -> Result<Prim, ComposeError> {
        if shape.shapes.is_empty() {
            return Err(Self::error(
                &format!("{path}.shapes"),
                "a shape has at least one outline",
            ));
        }
        let geometry = shape
            .shapes
            .iter()
            .enumerate()
            .map(|(index, geometry)| Self::geometry(geometry, &format!("{path}.shapes[{index}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let stroke = shape
            .stroke
            .as_ref()
            .map(|stroke| {
                let at = format!("{path}.stroke");
                if !stroke
                    .dash
                    .iter()
                    .all(|length| length.is_finite() && *length >= 0.0)
                {
                    return Err(Self::error(
                        &format!("{at}.dash"),
                        "dash lengths are not negative",
                    ));
                }
                if stroke.dash.len() > alpha2_model::MAX_DASH_ENTRIES {
                    return Err(Self::error(
                        &format!("{at}.dash"),
                        format!(
                            "{} dash lengths; a dash pattern has at most {}",
                            stroke.dash.len(),
                            alpha2_model::MAX_DASH_ENTRIES
                        ),
                    ));
                }
                if !stroke.dash.is_empty() && !stroke.dash.iter().any(|length| *length > 0.0) {
                    return Err(Self::error(
                        &format!("{at}.dash"),
                        "a dash pattern has a positive length",
                    ));
                }
                Ok(StrokePrim {
                    paint: match &stroke.paint {
                        Some(paint) => self.paint(paint, &format!("{at}.paint"))?,
                        None => PaintPrim::Solid(self.theme.text),
                    },
                    width: Self::anim(&format!("{at}.width"), &stroke.width, |width| {
                        width.is_finite() && *width >= 0.0
                    })?,
                    dash: stroke.dash.clone(),
                    cap: stroke.cap.unwrap_or_default(),
                    join: stroke.join.unwrap_or_default(),
                })
            })
            .transpose()?;
        let fill = match &shape.fill {
            Some(paint) => Some(self.paint(paint, &format!("{path}.fill"))?),
            None if stroke.is_none() => Some(PaintPrim::Solid(self.theme.accent)),
            None => None,
        };
        let trim = shape
            .trim
            .as_ref()
            .map(|trim| {
                let at = format!("{path}.trim");
                let part = |field: &str, anim: Option<&Anim<f32>>, default: f32| {
                    anim.map_or(Ok(AnimPrim::Value(default)), |anim| {
                        Self::anim(&format!("{at}.{field}"), anim, |value| value.is_finite())
                    })
                };
                Ok::<_, ComposeError>(TrimPrim {
                    start: part("start", trim.start.as_ref(), 0.0)?,
                    end: part("end", trim.end.as_ref(), 1.0)?,
                    offset: part("offset", trim.offset.as_ref(), 0.0)?,
                })
            })
            .transpose()?;
        Ok(Prim::Visual(Box::new(Visual {
            head: Self::head(path, shape.id.as_ref(), shape.at, shape.duration)?,
            inset: inset_sides(shape.inset),
            fit: Fit::Fill,
            align: Align::Center,
            opacity: Self::unit(path, "opacity", shape.opacity, 1.0)?,
            fade_in: 0,
            fade_out: 0,
            zoom: None,
            motion_blur: false,
            content: Content::Shape(Box::new(ShapeContent {
                geometry,
                fill,
                stroke,
                trim,
            })),
        })))
    }

    #[allow(clippy::cast_precision_loss)]
    fn polystar_points(points: u32, path: &str) -> Result<u32, ComposeError> {
        if (alpha2_model::MIN_POLYSTAR_POINTS..=alpha2_model::MAX_POLYSTAR_POINTS)
            .contains(&(points as f32))
        {
            Ok(points)
        } else {
            Err(Self::error(
                &format!("{path}.points"),
                format!(
                    "from {} to {} points",
                    alpha2_model::MIN_POLYSTAR_POINTS,
                    alpha2_model::MAX_POLYSTAR_POINTS
                ),
            ))
        }
    }

    /// Lowers one outline, its omitted values defaulted.
    pub(super) fn geometry(geometry: &Geometry, path: &str) -> Result<GeometryPrim, ComposeError> {
        let point = |field: &str, anim: Option<&Anim<[f32; 2]>>, default: [f32; 2]| {
            anim.map_or(Ok(AnimPrim::Value(default)), |anim| {
                Self::anim(&format!("{path}.{field}"), anim, |value| {
                    value.iter().all(|part| part.is_finite())
                })
            })
        };
        let size = |anim: Option<&Anim<[f32; 2]>>| {
            anim.map_or(Ok(AnimPrim::Value([1.0, 1.0])), |anim| {
                Self::anim(&format!("{path}.size"), anim, |value| {
                    value.iter().all(|part| part.is_finite() && *part >= 0.0)
                })
            })
        };
        let length = |field: &str, anim: Option<&Anim<f32>>, default: f32| {
            anim.map_or(Ok(AnimPrim::Value(default)), |anim| {
                Self::anim(&format!("{path}.{field}"), anim, |value| {
                    value.is_finite() && *value >= 0.0
                })
            })
        };
        let turn = |anim: Option<&Anim<f32>>| {
            anim.map_or(Ok(AnimPrim::Value(0.0)), |anim| {
                Self::anim(&format!("{path}.rotation"), anim, |value| value.is_finite())
            })
        };
        Ok(match geometry {
            Geometry::Rect {
                center,
                size: extent,
                corner_radius,
                rotation,
            } => GeometryPrim::Rect {
                center: point("center", center.as_ref(), [0.5, 0.5])?,
                size: size(extent.as_ref())?,
                corner: length("corner_radius", corner_radius.as_ref(), 0.0)?,
                rotation: turn(rotation.as_ref())?,
            },
            Geometry::Ellipse {
                center,
                size: extent,
                rotation,
            } => GeometryPrim::Ellipse {
                center: point("center", center.as_ref(), [0.5, 0.5])?,
                size: size(extent.as_ref())?,
                rotation: turn(rotation.as_ref())?,
            },
            Geometry::Circle { center, radius } => GeometryPrim::Circle {
                center: point("center", center.as_ref(), [0.5, 0.5])?,
                half_diagonals: length("radius", radius.as_ref(), 0.5)?,
            },
            Geometry::Polygon {
                center,
                points: count,
                radius,
                roundness,
                rotation,
            } => GeometryPrim::Polystar {
                kind: alpha2_model::PolystarKind::Polygon,
                center: point("center", center.as_ref(), [0.5, 0.5])?,
                points: Self::polystar_points(*count, path)?,
                outer: length("radius", radius.as_ref(), 0.5)?,
                inner: AnimPrim::Value(0.0),
                roundness: length("roundness", roundness.as_ref(), 0.0)?,
                rotation: turn(rotation.as_ref())?,
            },
            Geometry::Star {
                center,
                points: count,
                outer_radius,
                inner_radius,
                rotation,
            } => GeometryPrim::Polystar {
                kind: alpha2_model::PolystarKind::Star,
                center: point("center", center.as_ref(), [0.5, 0.5])?,
                points: Self::polystar_points(*count, path)?,
                outer: length("outer_radius", outer_radius.as_ref(), 0.5)?,
                inner: length("inner_radius", inner_radius.as_ref(), 0.25)?,
                roundness: AnimPrim::Value(0.0),
                rotation: turn(rotation.as_ref())?,
            },
            Geometry::Path { d } => GeometryPrim::Path(
                crate::svg_path::parse(d)
                    .map_err(|message| Self::error(&format!("{path}.d"), message))?,
            ),
        })
    }

    /// A theme color, or a color as written.
    pub(crate) fn solid(&self, color: &SolidColor) -> Rgba {
        match color {
            SolidColor::Color(color) => *color,
            SolidColor::Theme(theme) => self.theme_color(*theme),
        }
    }

    fn theme_color(&self, color: ThemeColor) -> Rgba {
        let mut picked = match color.token {
            ThemeToken::Text => self.theme.text,
            ThemeToken::Background => self.theme.background,
            ThemeToken::Surface => self.theme.surface,
            ThemeToken::Panel => self.theme.panel,
            ThemeToken::Accent => self.theme.accent,
        };
        picked.alpha *= color.alpha.unwrap_or(1.0).clamp(0.0, 1.0);
        picked
    }

    /// Lowers a paint, resolving theme colors and spacing gradient stops.
    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn paint(&self, paint: &PaintChoice, path: &str) -> Result<PaintPrim, ComposeError> {
        let stops = |gradient: &Gradient, kind: &str| {
            let set = [
                ("angle", gradient.angle.is_some(), kind != "radial"),
                ("center", gradient.center.is_some(), kind != "linear"),
                ("radius", gradient.radius.is_some(), kind == "radial"),
            ];
            if let Some((field, ..)) = set.iter().find(|(_, written, takes)| *written && !takes) {
                return Err(Self::error(
                    &format!("{path}.{kind}.{field}"),
                    format!("a {kind} gradient has no {field}"),
                ));
            }
            let at = format!("{path}.{kind}.stops");
            let count = gradient.stops.len();
            if !(2..=alpha2_model::MAX_GRADIENT_STOPS).contains(&count) {
                return Err(Self::error(
                    &at,
                    format!(
                        "a gradient has 2 to {} stops",
                        alpha2_model::MAX_GRADIENT_STOPS
                    ),
                ));
            }
            let mut previous = 0.0_f32;
            gradient
                .stops
                .iter()
                .enumerate()
                .map(|(index, stop)| {
                    let (offset, color) = match stop {
                        Stop::At(stop) => (stop.offset, self.solid(&stop.color)),
                        Stop::Even(color) => (index as f32 / (count - 1) as f32, self.solid(color)),
                    };
                    if !(previous..=1.0).contains(&offset) {
                        return Err(Self::error(
                            &format!("{at}[{index}].offset"),
                            "offsets are in 0..=1, each not before the one before",
                        ));
                    }
                    previous = offset;
                    Ok((offset, color))
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let center = |gradient: &Gradient| gradient.center.unwrap_or([0.5, 0.5]);
        Ok(match paint {
            PaintChoice::Color(color) => PaintPrim::Solid(*color),
            PaintChoice::Theme(theme) => PaintPrim::Solid(self.theme_color(*theme)),
            PaintChoice::Linear(LinearPaint { linear }) => PaintPrim::Linear {
                stops: stops(linear, "linear")?,
                angle: linear.angle.unwrap_or(180.0),
            },
            PaintChoice::Radial(RadialPaint { radial }) => PaintPrim::Radial {
                stops: stops(radial, "radial")?,
                center: center(radial),
                radius: radial.radius.unwrap_or(0.5),
            },
            PaintChoice::Conic(ConicPaint { conic }) => PaintPrim::Conic {
                stops: stops(conic, "conic")?,
                center: center(conic),
                angle: conic.angle.unwrap_or(0.0),
            },
        })
    }

    /// Lowers a box and sorts its children into nested boxes, layout leaves and other nodes.
    pub(super) fn box_tree(&mut self, node: &BoxNode, path: &str) -> Result<BoxTree, ComposeError> {
        if node.css.contains_key("image") {
            return Err(Self::image_box(path));
        }
        if let Some(field) = node.css.keys().find(|field| set_by_the_box(field)) {
            return Err(Self::error(
                &format!("{path}.{field}"),
                format!("a box sets `{field}` itself"),
            ));
        }
        let children = node
            .children
            .iter()
            .enumerate()
            .map(|(index, child)| self.box_kid(child, &format!("{path}.children[{index}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let mut css = node.css.clone();
        for (field, value) in &mut css {
            self.theme_lengths(value, &format!("{path}.{field}"))?;
        }
        Ok(BoxTree {
            path: path.to_owned(),
            id: node.id.clone(),
            css,
            background: node
                .background
                .as_ref()
                .map(|paint| self.paint(paint, &format!("{path}.background")))
                .transpose()?,
            border: node
                .border
                .as_ref()
                .map(|border| {
                    Ok::<_, ComposeError>((
                        serde_json::to_value(&border.width).expect("a size serializes"),
                        self.paint(&border.paint, &format!("{path}.border.paint"))?,
                    ))
                })
                .transpose()?,
            children,
        })
    }

    fn box_kid(&mut self, child: &BoxChild, at: &str) -> Result<BoxKid, ComposeError> {
        let mut item = child.item();
        if item.contains_key("image") {
            return Err(Self::image_box(&format!("{at}.box")));
        }
        if let Some(field) = item.keys().find(|field| set_by_the_box(field)) {
            return Err(Self::error(
                &format!("{at}.box.{field}"),
                format!("a box child's item fields place it; `{field}` is not one"),
            ));
        }
        for field in item.keys() {
            let own = match child.node() {
                Node::Box(inner) if inner.css.contains_key(field) => Some(field.as_str()),
                node => own_field_for(node, field),
            };
            if let Some(own) = own {
                return Err(Self::error(
                    &format!("{at}.box.{field}"),
                    format!("`{field}` would replace the node's own `{own}`; write one of them"),
                ));
            }
        }
        let node = match child {
            BoxChild::Placed(_) => format!("{at}.node"),
            BoxChild::Plain(_) => at.to_owned(),
        };
        let content = match child.node() {
            Node::Box(inner) => {
                if inner.at.is_some() || inner.duration.is_some() || inner.inset.is_some() {
                    return Err(Self::error(
                        &node,
                        "a box in a box shares its time and takes its place from its item \
                         fields, so it has no `at`, `duration` or `inset`",
                    ));
                }
                BoxContent::Tree(self.box_tree(inner, &node)?)
            }
            Node::Text(_) | Node::Shape(_) | Node::Color(_) => {
                match self.lower(child.node(), &node)? {
                    Prim::Visual(visual) if !is_sized_by_its_place(&visual) => {
                        if visual.inset.iter().any(|side| *side != 0.0) {
                            return Err(Self::error(
                                &format!("{node}.inset"),
                                "a node drawn by the box's layout takes its place from its \
                                 item fields (`box`), so it has no `inset`; use `box.margin`",
                            ));
                        }
                        if visual.motion_blur {
                            return Err(Self::error(
                                &format!("{node}.motion_blur"),
                                "a node drawn by the box's layout is rendered by the layout, \
                                 so it has no `motion_blur`",
                            ));
                        }
                        BoxContent::Native(visual)
                    }
                    other => BoxContent::Foreign(other, self.coverage_number()),
                }
            }
            other => BoxContent::Foreign(self.lower(other, &node)?, self.coverage_number()),
        };
        if matches!(content, BoxContent::Foreign(..))
            && let Some((field, instead)) = item
                .keys()
                .find_map(|field| Some((field, instead_of_item_field(field)?)))
        {
            return Err(Self::error(
                &format!("{at}.box.{field}"),
                format!(
                    "`{field}` does nothing for a picture in a box, whose `box` gives its size, \
                     place and corners; {instead}"
                ),
            ));
        }
        for (field, value) in &mut item {
            self.theme_lengths(value, &format!("{at}.box.{field}"))?;
        }
        Ok(BoxKid {
            path: at.to_owned(),
            item,
            content,
        })
    }

    fn image_box(path: &str) -> ComposeError {
        Self::error(
            &format!("{path}.image"),
            "a box shows a picture as a child node; an image box is a `layout` node's, which \
             names its pictures in `inputs`",
        )
    }

    /// A theme length, as a fraction of the picture's shorter side.
    fn theme_length(&self, length: &ThemeLength) -> f32 {
        let token = match length.token {
            LengthToken::Margin => self.theme.margin,
            LengthToken::TitleSize => self.theme.title_size,
            LengthToken::SubtitleSize => self.theme.subtitle_size,
            LengthToken::BodySize => self.theme.body_size,
            LengthToken::CaptionSize => self.theme.caption_size,
            LengthToken::LabelSize => self.theme.label_size,
        };
        token * length.scale.unwrap_or(1.0)
    }

    /// `size` in pixels, above zero.
    pub(super) fn size_px(&self, path: &str, size: &Size) -> Result<f32, ComposeError> {
        let pixels = match size {
            Size::Pixels(pixels) => *pixels,
            Size::Theme(length) => self.theme_px(self.theme_length(length)),
        };
        if pixels.is_finite() && pixels > 0.0 {
            Ok(pixels)
        } else {
            Err(Self::error(
                path,
                format!("{pixels} is not a size above zero in pixels"),
            ))
        }
    }

    pub(super) fn font_fits(
        &self,
        path: &str,
        px: f32,
        most: f32,
        what: &str,
    ) -> Result<(), ComposeError> {
        if px / self.short_side() <= most {
            return Ok(());
        }
        let tenths = |px: f32| (px * 10.0).round() / 10.0;
        Err(Self::error(
            path,
            format!(
                "{} px is over the {} px {what} may have",
                tenths(px),
                tenths(most * self.short_side())
            ),
        ))
    }

    /// `value` with each theme length in it, `{"$theme": "margin", "scale": 2}`, replaced by its
    /// fraction of the picture's shorter side.
    fn theme_lengths(&self, value: &mut serde_json::Value, path: &str) -> Result<(), ComposeError> {
        match value {
            serde_json::Value::Object(object) if object.contains_key("$theme") => {
                let length: ThemeLength =
                    crate::de::from_value(value.clone()).map_err(|error| {
                        Self::error(&crate::de::join(path, &error.path), error.message)
                    })?;
                *value = serde_json::json!(self.theme_length(&length));
            }
            serde_json::Value::Object(object) => {
                for (field, inner) in object {
                    self.theme_lengths(inner, &format!("{path}.{field}"))?;
                }
            }
            serde_json::Value::Array(items) => {
                for (index, inner) in items.iter_mut().enumerate() {
                    self.theme_lengths(inner, &format!("{path}[{index}]"))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn lower_effect(
        &mut self,
        effect: &EffectUse,
        path: &str,
    ) -> Result<EffectPrim, ComposeError> {
        let id = effect_id(&effect.effect);
        let spec = alpha2_model::builtin_effect(&id);
        if spec.is_none() && id.starts_with(alpha2_model::BUILTIN_EFFECT_PREFIX) {
            return Err(Self::error(
                &format!("{path}.effect"),
                format!(
                    "\"{}\" is not a built-in effect; schema/effects.v1.json lists them",
                    effect.effect
                ),
            ));
        }
        if let Some(spec) = spec
            && spec.kind != alpha2_model::EffectKind::Effect
        {
            let kind = if spec.kind == alpha2_model::EffectKind::Generator {
                "generator"
            } else {
                "transition"
            };
            return Err(Self::error(
                &format!("{path}.effect"),
                format!("\"{}\" is a {kind}, not an effect", effect.effect),
            ));
        }
        let mut params = BTreeMap::new();
        let mut inputs = BTreeMap::new();
        for (name, value) in &effect.params {
            let at = format!("{path}.{name}");
            if spec.is_some_and(|spec| spec.inputs.contains(name)) {
                let node: Node = crate::de::from_value(value.clone()).map_err(|error| {
                    Self::error(&crate::de::join(&at, &error.path), error.message)
                })?;
                let role = "an effect's picture";
                inputs.insert(name.clone(), self.lower_picture(&node, &at, role)?);
                continue;
            }
            params.insert(
                name.clone(),
                Self::lower_param(spec, &effect.effect, name, value, &at)?,
            );
        }
        if let Some(spec) = spec
            && let Some(missing) = spec.inputs.iter().find(|name| !inputs.contains_key(*name))
        {
            return Err(Self::error(
                path,
                format!(
                    "{} needs its image input {missing} as a node",
                    effect.effect
                ),
            ));
        }
        Ok(EffectPrim {
            path: path.to_owned(),
            version: effect
                .version
                .or_else(|| spec.map(|spec| spec.version))
                .unwrap_or(1),
            id,
            params,
            inputs,
        })
    }

    fn lower_param(
        spec: Option<&alpha2_model::EffectSpec>,
        shown: &str,
        name: &str,
        value: &serde_json::Value,
        at: &str,
    ) -> Result<AnimPrim<EffectValue>, ComposeError> {
        let param = match spec {
            Some(spec) => Some(spec.param(name).ok_or_else(|| {
                let names = spec
                    .params
                    .iter()
                    .map(|param| param.name.as_str())
                    .chain(spec.inputs.iter().map(String::as_str))
                    .collect::<Vec<_>>();
                Self::error(
                    at,
                    format!(
                        "{shown} has no parameter {name}; it takes {}",
                        if names.is_empty() {
                            "none".to_owned()
                        } else {
                            names.join(", ")
                        }
                    ),
                )
            })?),
            None => None,
        };
        let anim: Anim<serde_json::Value> = crate::de::from_value(value.clone())
            .map_err(|error| Self::error(&crate::de::join(at, &error.path), error.message))?;
        let typed =
            map_anim(&anim, |value| effect_value(param, value)).ok_or_else(|| {
                match param.filter(|param| param.param_type == alpha2_model::EffectParamType::Enum)
                {
                    Some(param) => Self::error(
                        at,
                        format!("{name} is one of: {}", param.enum_values.join(", ")),
                    ),
                    None => Self::error(at, "a value of the parameter's type"),
                }
            })?;
        Self::anim(at, &typed, |value| {
            param.is_none_or(|param| param.accepts(value))
        })
    }

    pub(super) fn lower_generator(
        generator: &EffectUse,
        path: &str,
    ) -> Result<GeneratorContent, ComposeError> {
        let id = generator_id(&generator.effect);
        let spec = alpha2_model::builtin_effect(&id);
        if spec.is_none() && id.starts_with(alpha2_model::BUILTIN_EFFECT_PREFIX) {
            return Err(Self::error(
                &format!("{path}.effect"),
                format!(
                    "\"{}\" is not a built-in generator; schema/effects.v1.json lists them",
                    generator.effect
                ),
            ));
        }
        if spec.is_some_and(|spec| spec.kind != alpha2_model::EffectKind::Generator) {
            return Err(Self::error(
                &format!("{path}.effect"),
                format!("\"{}\" is not a generator", generator.effect),
            ));
        }
        let params = generator
            .params
            .iter()
            .map(|(name, value)| {
                let at = format!("{path}.{name}");
                Ok((
                    name.clone(),
                    Self::lower_param(spec, &generator.effect, name, value, &at)?,
                ))
            })
            .collect::<Result<_, ComposeError>>()?;
        Ok(GeneratorContent {
            version: generator
                .version
                .or_else(|| spec.map(|spec| spec.version))
                .unwrap_or(1),
            id,
            params,
        })
    }
}

/// A built-in's full id from its short name; a name with a dot is already an id.
pub(crate) fn effect_id(name: &str) -> String {
    if name.contains('.') {
        name.to_owned()
    } else {
        format!("{}effect.{name}", alpha2_model::BUILTIN_EFFECT_PREFIX)
    }
}

pub(crate) fn generator_id(name: &str) -> String {
    if name.contains('.') {
        name.to_owned()
    } else {
        format!("{}generator.{name}", alpha2_model::BUILTIN_EFFECT_PREFIX)
    }
}

/// A parameter value from what a spec writes for it: a number, a list of numbers, a color as hex
/// or the color object, a boolean, or an enum choice by name. Without a definition the value's
/// JSON type decides.
#[allow(clippy::cast_possible_truncation)]
fn effect_value(
    param: Option<&alpha2_model::EffectParamSpec>,
    value: &serde_json::Value,
) -> Option<EffectValue> {
    use alpha2_model::EffectParamType as Type;
    let numbers = |count: usize| {
        let values = value.as_array()?;
        (values.len() == count)
            .then(|| {
                values
                    .iter()
                    .map(|value| value.as_f64().map(|value| value as f32))
            })?
            .collect::<Option<Vec<f32>>>()
    };
    let Some(param) = param else {
        return match value {
            serde_json::Value::Number(number) => Some(EffectValue::Float(number.as_f64()? as f32)),
            serde_json::Value::Bool(flag) => Some(EffectValue::Bool(*flag)),
            serde_json::Value::Array(values) if values.len() == 2 => {
                Some(EffectValue::Vec2(numbers(2)?.try_into().ok()?))
            }
            serde_json::Value::Array(values) if values.len() == 4 => {
                Some(EffectValue::Vec4(numbers(4)?.try_into().ok()?))
            }
            _ => None,
        };
    };
    Some(match param.param_type {
        Type::Float => EffectValue::Float(value.as_f64()? as f32),
        Type::Vec2 => EffectValue::Vec2(numbers(2)?.try_into().ok()?),
        Type::Vec4 => EffectValue::Vec4(numbers(4)?.try_into().ok()?),
        Type::Color => {
            let color: Rgba = serde_json::from_value(value.clone()).ok()?;
            EffectValue::Color([color.red, color.green, color.blue, color.alpha])
        }
        Type::Enum => EffectValue::Enum(
            u32::try_from(
                param
                    .enum_values
                    .iter()
                    .position(|choice| Some(choice.as_str()) == value.as_str())?,
            )
            .ok()?,
        ),
        Type::Bool => EffectValue::Bool(value.as_bool()?),
    })
}
